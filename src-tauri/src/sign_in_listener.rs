//! Receives the answer of a sign-in that the web app opens in the system browser.
//!
//! The browser returns to a listener on the loopback interface, as RFC 8252 (section 7.3)
//! describes for native apps. It answers one sign-in and closes. What the browser returns
//! with is handed to the web app and must never reach a log line.

use std::net::Ipv4Addr;
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri_plugin_opener::OpenerExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, JoinSet};

use crate::i18n;

const RETURN_PATH: &str = "/auth/callback";
/// How long the server keeps a started sign-in.
const LISTENER_LIFETIME: Duration = Duration::from_secs(10 * 60);
/// Browsers send the cookies of every other service on this host along.
const MAX_REQUEST_BYTES: usize = 64 * 1024;
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(100);
const RETURN_PAGE: &str = include_str!("../resources/sign-in-return.html");

static CURRENT: ListenerSlot = ListenerSlot::new();

/// What the browser returned with: a one-time code, or why the sign-in was refused.
// No Debug, which keeps the code out of formatted messages.
#[derive(Default, Serialize)]
pub struct SignInReturn {
    state: String,
    code: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

/// Listen for the return of a sign-in and give the address the browser has to return to.
/// A listener that is still open closes.
#[tauri::command]
pub async fn start_sign_in_listener(app: tauri::AppHandle) -> Result<String, String> {
    CURRENT
        .start(LISTENER_LIFETIME, move || crate::raise_app_window(&app))
        .await
        .map_err(|error| {
            log::warn!("[Sign-in] Could not listen on the loopback interface: {error}");
            "Could not listen for the sign-in".into()
        })
}

/// Open the page of a sign-in in the system browser.
#[tauri::command]
pub fn open_sign_in_page(app: tauri::AppHandle, url: &str) -> Result<(), String> {
    let url = parse_web_url(url).ok_or("Only http and https addresses can be opened")?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|error| error.to_string())
}

/// Wait for the browser to return to an address that `start_sign_in_listener` gave.
/// Resolves without a result once that listener is closed.
#[tauri::command]
pub async fn wait_for_sign_in_return(return_url: String) -> Option<SignInReturn> {
    CURRENT.wait(&return_url).await
}

/// Close the listener of an address, unless another one replaced it.
#[tauri::command]
pub async fn stop_sign_in_listener(return_url: String) {
    CURRENT.stop(&return_url).await;
}

struct Listener {
    return_url: String,
    task: JoinHandle<()>,
    // taken by the wait for it
    answer: Option<oneshot::Receiver<SignInReturn>>,
}

impl Listener {
    async fn close(self) {
        self.task.abort();
        // the port is free once the task is gone
        let _ = self.task.await;
    }
}

/// Holds the one listener that is open at a time.
struct ListenerSlot(Mutex<Option<Listener>>);

impl ListenerSlot {
    const fn new() -> Self {
        Self(Mutex::new(None))
    }

    async fn start(
        &self,
        lifetime: Duration,
        on_return: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<String> {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let return_url = format!("http://{}{RETURN_PATH}", socket.local_addr()?);
        let (sender, answer) = oneshot::channel();
        let task = tokio::spawn(async move {
            if let Ok(answer) = tokio::time::timeout(lifetime, accept_return(socket)).await {
                let _ = sender.send(answer);
                on_return();
            }
        });
        let previous = self.0.lock().unwrap().replace(Listener {
            return_url: return_url.clone(),
            task,
            answer: Some(answer),
        });
        if let Some(previous) = previous {
            previous.close().await;
        }
        Ok(return_url)
    }

    async fn wait(&self, return_url: &str) -> Option<SignInReturn> {
        let answer = self
            .0
            .lock()
            .unwrap()
            .as_mut()
            .filter(|listener| listener.return_url == return_url)?
            .answer
            .take()?;
        answer.await.ok()
    }

    async fn stop(&self, return_url: &str) {
        let listener = self
            .0
            .lock()
            .unwrap()
            .take_if(|listener| listener.return_url == return_url);
        if let Some(listener) = listener {
            listener.close().await;
        }
    }
}

/// Serve requests until one is the return of a sign-in.
async fn accept_return(socket: TcpListener) -> SignInReturn {
    // Browsers open connections ahead that stay silent, so one never holds up the others.
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = socket.accept() => match accepted {
                Ok((stream, _)) => {
                    connections.spawn(answer_request(stream));
                }
                Err(_) => tokio::time::sleep(ACCEPT_RETRY_DELAY).await,
            },
            Some(finished) = connections.join_next() => {
                if let Ok(Some(answer)) = finished {
                    return answer;
                }
            }
        }
    }
}

async fn answer_request(mut stream: TcpStream) -> Option<SignInReturn> {
    let request = read_request_head(&mut stream).await?;
    let answer = parse_return(&request);
    let response = if answer.is_some() {
        return_page_response()
    } else {
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()
    };
    // the sign-in goes on in the app, also when the browser is gone before its page
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
    answer
}

async fn read_request_head(stream: &mut TcpStream) -> Option<String> {
    let mut request = Vec::new();
    let mut chunk = [0; 4096];
    while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
        let count = stream.read(&mut chunk).await.ok()?;
        if count == 0 || request.len() + count > MAX_REQUEST_BYTES {
            return None;
        }
        request.extend_from_slice(&chunk[..count]);
    }
    String::from_utf8(request).ok()
}

fn parse_return(request: &str) -> Option<SignInReturn> {
    let target = request.strip_prefix("GET ")?.split(' ').next()?;
    let url = tauri::Url::parse(&format!("http://{}{target}", Ipv4Addr::LOCALHOST)).ok()?;
    if url.path() != RETURN_PATH {
        return None;
    }
    let mut answer = SignInReturn::default();
    for (name, value) in url.query_pairs() {
        let value = value.into_owned();
        match name.as_ref() {
            "state" => answer.state = value,
            "code" => answer.code = Some(value),
            "error" => answer.error = Some(value),
            "error_description" => answer.error_description = Some(value),
            _ => {}
        }
    }
    // without these it is no sign-in, and the listener is still needed for the real one
    (!answer.state.is_empty() && (answer.code.is_some() || answer.error.is_some()))
        .then_some(answer)
}

fn return_page_response() -> String {
    let page = RETURN_PAGE
        .replace("{lang}", &i18n::bundle().locale.replace('_', "-"))
        .replace(
            "{title}",
            &escape_html(&i18n::tr("desktop.sign_in_return.title")),
        )
        .replace(
            "{message}",
            &escape_html(&i18n::tr("desktop.sign_in_return.message")),
        );
    format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; img-src data:\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         Connection: close\r\n\r\n{page}",
        page.len()
    )
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn parse_web_url(url: &str) -> Option<tauri::Url> {
    tauri::Url::parse(url)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    const LONG: Duration = Duration::from_secs(60);

    async fn send(return_url: &str, request_line: &str) -> std::io::Result<String> {
        let url = tauri::Url::parse(return_url).unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", url.port().unwrap())).await?;
        stream
            .write_all(format!("{request_line} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes())
            .await?;
        let mut response = String::new();
        stream.read_to_string(&mut response).await?;
        Ok(response)
    }

    async fn is_closed(return_url: &str) -> bool {
        let port = tauri::Url::parse(return_url).unwrap().port().unwrap();
        TcpStream::connect(("127.0.0.1", port)).await.is_err()
    }

    #[tokio::test]
    async fn hands_over_the_query_of_one_request() {
        let slot = ListenerSlot::new();
        let returns = Arc::new(AtomicUsize::new(0));
        let counter = returns.clone();
        let url = slot
            .start(LONG, move || {
                counter.fetch_add(1, Ordering::SeqCst);
            })
            .await
            .unwrap();
        assert!(url.starts_with("http://127.0.0.1:") && url.ends_with("/auth/callback"));

        let response = send(&url, "GET /auth/callback?code=a%2Bb&state=w.1")
            .await
            .unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(response.contains("Go back to the Music Assistant app"));
        assert!(!response.contains("a%2Bb") && !response.contains("w.1"));
        assert!(!response.contains("<script"));

        let answer = slot.wait(&url).await.expect("the sign-in returned");
        assert_eq!(answer.code.as_deref(), Some("a+b"));
        assert_eq!(answer.state, "w.1");
        assert!(answer.error.is_none());
        assert!(is_closed(&url).await, "a second request was not refused");
        assert_eq!(returns.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn hands_over_why_a_sign_in_was_refused() {
        let slot = ListenerSlot::new();
        let url = slot.start(LONG, || {}).await.unwrap();

        send(
            &url,
            "GET /auth/callback?error=idp_refused&error_description=Not+allowed&state=w.1",
        )
        .await
        .unwrap();

        let answer = slot.wait(&url).await.expect("the sign-in returned");
        assert!(answer.code.is_none());
        assert_eq!(answer.error.as_deref(), Some("idp_refused"));
        assert_eq!(answer.error_description.as_deref(), Some("Not allowed"));
    }

    #[tokio::test]
    async fn other_requests_get_a_404_and_leave_it_open() {
        let slot = ListenerSlot::new();
        let url = slot.start(LONG, || {}).await.unwrap();
        // a connection the browser opens ahead and never uses
        let port = tauri::Url::parse(&url).unwrap().port().unwrap();
        let _silent = TcpStream::connect(("127.0.0.1", port)).await.unwrap();

        for request in [
            "GET /favicon.ico",
            "GET /auth/callback/other?code=x&state=w.1",
            "POST /auth/callback?code=x&state=w.1",
            "HEAD /auth/callback?code=x&state=w.1",
            "GET /auth/callback",
            "GET /auth/callback?code=x",
            "GET /auth/callback?state=w.1",
        ] {
            let response = send(&url, request).await.unwrap();
            assert!(response.starts_with("HTTP/1.1 404 "), "{request}");
        }

        send(&url, "GET /auth/callback?code=real&state=w.1")
            .await
            .unwrap();
        let answer = slot.wait(&url).await.expect("the sign-in returned");
        assert_eq!(answer.code.as_deref(), Some("real"));
    }

    #[tokio::test]
    async fn a_connection_that_closes_does_not_hold_up_the_return() {
        let slot = ListenerSlot::new();
        let url = slot.start(LONG, || {}).await.unwrap();
        let port = tauri::Url::parse(&url).unwrap().port().unwrap();
        let silent = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut browser = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        browser
            .write_all(b"GET /auth/callback?code=real&state=w.1 HTTP/1.1\r\n")
            .await
            .unwrap();

        // the silent connection goes while the return is still on its way
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(silent);
        tokio::time::sleep(Duration::from_millis(50)).await;
        browser.write_all(b"Host: 127.0.0.1\r\n\r\n").await.unwrap();

        let answer = tokio::time::timeout(Duration::from_secs(5), slot.wait(&url))
            .await
            .expect("the return was held up")
            .expect("the sign-in returned");
        assert_eq!(answer.code.as_deref(), Some("real"));
    }

    #[tokio::test]
    async fn closes_after_its_lifetime() {
        let slot = ListenerSlot::new();
        let url = slot
            .start(Duration::from_millis(50), || {
                panic!("nothing returned");
            })
            .await
            .unwrap();

        let answer = tokio::time::timeout(Duration::from_secs(5), slot.wait(&url))
            .await
            .expect("the listener stayed open");
        assert!(answer.is_none());
        assert!(is_closed(&url).await);
    }

    #[tokio::test]
    async fn a_new_start_closes_the_one_before() {
        let slot = ListenerSlot::new();
        let first = slot.start(LONG, || {}).await.unwrap();
        let (waited, second) = tokio::join!(slot.wait(&first), async {
            slot.start(LONG, || {}).await.unwrap()
        });

        assert!(waited.is_none());
        assert!(is_closed(&first).await, "the first listener is still open");
        // the first sign-in cleans up late
        slot.stop(&first).await;
        assert!(!is_closed(&second).await);
    }

    #[tokio::test]
    async fn stop_closes_it() {
        let slot = ListenerSlot::new();
        let url = slot.start(LONG, || {}).await.unwrap();

        slot.stop(&url).await;

        assert!(is_closed(&url).await);
        assert!(slot.wait(&url).await.is_none());
    }

    #[test]
    fn only_web_addresses_can_be_opened() {
        for url in ["https://id.example.com/authorize?a=b", "http://10.0.0.2/"] {
            assert!(parse_web_url(url).is_some(), "{url}");
        }
        for url in ["file:///etc/passwd", "javascript:alert(1)", "ssh://a", "a"] {
            assert!(parse_web_url(url).is_none(), "{url}");
        }
    }

    #[test]
    fn only_remote_pages_in_the_app_windows_are_granted_the_commands() {
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/sign-in.json")).unwrap();
        assert_eq!(
            capability["windows"],
            serde_json::json!(["main", "launcher"])
        );
        assert_eq!(capability["local"], serde_json::json!(false));
        for other in [
            include_str!("../capabilities/default.json"),
            include_str!("../capabilities/launcher.json"),
        ] {
            assert!(!other.contains("sign-in"));
        }
    }
}
