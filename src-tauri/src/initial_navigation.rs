use std::io::Read;
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::Manager;

const INFO_LIMIT: usize = 64 * 1024;
const LOAD_DEADLINE: Duration = Duration::from_secs(20);

#[derive(Clone)]
struct Pending {
    generation: u64,
    window: String,
    url: String,
    name: Option<String>,
}

#[derive(Default)]
struct NavigationState {
    generation: u64,
    reserved: Option<(u64, String)>,
    pending: Option<Pending>,
    recovering: Option<u64>,
    watchdog_armed: bool,
}

#[derive(Clone, Serialize)]
pub struct Recovery {
    pub url: String,
    pub name: Option<String>,
    pub reason: &'static str,
}

static STATE: Mutex<NavigationState> = Mutex::new(NavigationState {
    generation: 0,
    reserved: None,
    pending: None,
    recovering: None,
    watchdog_armed: false,
});

fn parse_base(raw: &str) -> Result<tauri::Url, &'static str> {
    let mut url = tauri::Url::parse(raw).map_err(|_| "address")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("address");
    }
    if !url.path().ends_with('/') {
        url.set_path(&format!("{}/", url.path()));
    }
    Ok(url)
}

#[derive(Debug, PartialEq, Eq)]
enum ProbeOutcome {
    Identified,
    AuthenticationRequired,
}

fn identity(base: &tauri::Url) -> Result<ProbeOutcome, &'static str> {
    let info = base.join("info").map_err(|_| "address")?;
    let agent = crate::http_client::agent(Duration::from_secs(5));
    // Disable automatic redirects: no response from a different service can certify this address.
    let mut response = agent
        .get(info.as_str())
        .config()
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .call()
        .map_err(|e| {
            log::warn!("[Initial navigation] Server /info request failed: {e}");
            match e {
                ureq::Error::StatusCode(_) => "server",
                _ => "connection",
            }
        })?;
    match response.status().as_u16() {
        401 | 403 => return Ok(ProbeOutcome::AuthenticationRequired),
        301 | 302 | 303 | 307 | 308 => {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or("server")?;
            let target = info.join(location).map_err(|_| "server")?;
            if !matches!(target.scheme(), "http" | "https")
                || !target.username().is_empty()
                || target.password().is_some()
            {
                return Err("server");
            }
            return Ok(ProbeOutcome::AuthenticationRequired);
        }
        200 => {}
        _ => return Err("server"),
    }
    if response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok())
        .is_some_and(|length| length > INFO_LIMIT)
    {
        return Err("server");
    }
    let mut bytes = Vec::new();
    response
        .body_mut()
        .with_config()
        .limit((INFO_LIMIT + 1) as u64)
        .reader()
        .read_to_end(&mut bytes)
        .map_err(|_| "server")?;
    if bytes.len() > INFO_LIMIT {
        return Err("server");
    }
    let data: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "server")?;
    if !data.get("server_id").is_some_and(|v| v.is_string())
        || !data.get("server_version").is_some_and(|v| v.is_string())
        || data
            .get("schema_version")
            .is_none_or(|v| v.as_u64().is_none())
    {
        return Err("server");
    }
    Ok(ProbeOutcome::Identified)
}

fn selected_page_loaded(base: &tauri::Url, current: &tauri::Url) -> bool {
    current.origin() == base.origin()
        && (current.path().starts_with(base.path())
            || current.path() == base.path().trim_end_matches('/'))
}

/// The address to save once `current` shows the server picked at `base`, or `None` on any other page.
fn connected_address(base: &tauri::Url, current: &tauri::Url) -> Option<tauri::Url> {
    let mut address = base.clone();
    // An address typed without a scheme starts with http, which the server can redirect to https.
    if current.scheme() == "https" {
        address.set_scheme("https").ok()?;
    }
    selected_page_loaded(&address, current).then_some(address)
}

fn visible_document_matches(current: &tauri::Url, document_origin: &str) -> bool {
    matches!(current.scheme(), "http" | "https")
        && current.origin().ascii_serialization() == document_origin
}

fn launcher_dev_url(config: &tauri::Config) -> Option<&tauri::Url> {
    if tauri::is_dev() {
        config.build.dev_url.as_ref()
    } else {
        None
    }
}

fn launcher_urls(dev_url: Option<&tauri::Url>) -> Vec<String> {
    let mut urls = [
        "tauri://localhost",
        "tauri://localhost/",
        "tauri://localhost/index.html",
        "http://tauri.localhost/",
        "http://tauri.localhost/index.html",
        "https://tauri.localhost/",
        "https://tauri.localhost/index.html",
    ]
    .map(str::to_owned)
    .to_vec();
    if let Some(base) = dev_url.filter(|base| {
        matches!(base.scheme(), "http" | "https")
            && base.username().is_empty()
            && base.password().is_none()
            && base.query().is_none()
            && base.fragment().is_none()
    }) {
        urls.push(base.to_string());
        if base.path().ends_with('/') {
            urls.extend(base.join("index.html").ok().map(String::from));
        }
    }
    urls
}

fn launcher_url(url: &tauri::Url, dev_url: Option<&tauri::Url>) -> bool {
    launcher_urls(dev_url)
        .iter()
        .any(|allowed| allowed == url.as_str())
}

pub(crate) fn recovery_script(
    recovery: &Recovery,
    config: &tauri::Config,
) -> serde_json::Result<String> {
    recovery_script_for_urls(recovery, &launcher_urls(launcher_dev_url(config)))
}

fn recovery_script_for_urls(recovery: &Recovery, urls: &[String]) -> serde_json::Result<String> {
    let urls = serde_json::to_string(urls)?;
    let recovery = serde_json::to_string(recovery)?;
    Ok(format!(
        "if (window === window.top && {urls}.includes(location.href)) window.__MA_INITIAL_RECOVERY__ = {recovery};"
    ))
}

fn reserve(state: &mut NavigationState, window: &str) -> u64 {
    state.generation += 1;
    state.reserved = Some((state.generation, window.to_owned()));
    state.pending = None;
    state.recovering = None;
    state.watchdog_armed = false;
    state.generation
}

fn owns(state: &NavigationState, generation: u64, window: &str) -> bool {
    state
        .reserved
        .as_ref()
        .is_some_and(|(id, label)| *id == generation && label == window)
}

fn cancel_token(state: &mut NavigationState, generation: u64, window: &str) -> bool {
    if !owns(state, generation, window) {
        return false;
    }
    state.reserved = None;
    state.pending = None;
    state.recovering = None;
    state.watchdog_armed = false;
    true
}

#[tauri::command]
pub fn reserve_initial_navigation(window: tauri::WebviewWindow) -> Result<u64, String> {
    if !matches!(window.label(), "main" | "launcher") {
        match window.url() {
            Ok(url) => {
                let scheme = match url.scheme() {
                    "tauri" => "tauri",
                    "http" => "http",
                    "https" => "https",
                    _ => "other",
                };
                let host = match url.host_str() {
                    Some("localhost") => "localhost",
                    Some("tauri.localhost") => "tauri.localhost",
                    Some(_) => "other",
                    None => "none",
                };
                let path = match url.path() {
                    "/" => "root",
                    "/index.html" => "index",
                    _ => "other",
                };
                log::warn!(
                    "[Initial navigation] Launcher origin rejected: label={}, scheme={scheme}, host={host}, port={:?}, path={path}",
                    if matches!(window.label(), "main" | "launcher") { "launcher" } else { "other" },
                    url.port()
                );
            }
            Err(_) => {
                log::warn!("[Initial navigation] Launcher origin rejected: window URL unavailable");
            }
        }
        return Err("address".into());
    }
    Ok(reserve(&mut STATE.lock().unwrap(), window.label()))
}

#[tauri::command]
pub async fn begin_initial_navigation(
    window: tauri::WebviewWindow,
    generation: u64,
    url: String,
    name: Option<String>,
) -> Result<String, String> {
    if !matches!(window.label(), "main" | "launcher")
        || !owns(&STATE.lock().unwrap(), generation, window.label())
    {
        return Err("cancelled".into());
    }
    let base = parse_base(&url).map_err(|error| {
        log::warn!(
            "[Initial navigation] Address validation rejected: bytes={}, control={}, whitespace={}, query_marker={}, fragment_marker={}",
            url.len(),
            url.chars().any(char::is_control),
            url.chars().any(char::is_whitespace),
            url.contains('?'),
            url.contains('#')
        );
        error.to_owned()
    })?;
    let canonical = base.to_string();
    let check = tauri::async_runtime::spawn_blocking(move || identity(&base))
        .await
        .map_err(|_| "connection")?;
    let outcome = check.map_err(str::to_owned)?;
    if outcome == ProbeOutcome::AuthenticationRequired {
        log::info!("[Initial navigation] Server requests browser authentication; identity not verified by native preflight");
    }
    let pending = {
        let mut state = STATE.lock().unwrap();
        if !owns(&state, generation, window.label()) {
            return Err("cancelled".into());
        }
        let pending = Pending {
            generation,
            window: window.label().to_owned(),
            url: canonical.clone(),
            name,
        };
        state.pending = Some(pending.clone());
        state.watchdog_armed = true;
        pending
    };
    let app = window.app_handle().clone();
    let window_for_timeout = window.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(LOAD_DEADLINE).await;
        for attempt in 0..2 {
            let should_recover = {
                let mut state = STATE.lock().unwrap();
                if state.watchdog_armed
                    && owns(&state, pending.generation, &pending.window)
                    && state
                        .pending
                        .as_ref()
                        .is_some_and(|p| p.generation == pending.generation)
                {
                    state.recovering = Some(pending.generation);
                    true
                } else {
                    false
                }
            };
            if should_recover {
                let recovery = Recovery {
                    url: pending.url.clone(),
                    name: pending.name.clone(),
                    reason: "timeout",
                };
                let replacement = crate::replace_with_launcher(
                    &app,
                    Some(window_for_timeout.clone()),
                    Some(&recovery),
                    |old| {
                        let mut state = STATE.lock().unwrap();
                        if state.recovering != Some(pending.generation)
                            || !state.watchdog_armed
                            || !owns(&state, pending.generation, &pending.window)
                            || state
                                .pending
                                .as_ref()
                                .is_none_or(|p| p.generation != pending.generation)
                            || *old != window_for_timeout
                        {
                            return false;
                        }
                        cancel_state(&mut state);
                        true
                    },
                );
                match replacement {
                    Ok(_) => return,
                    Err(e) => {
                        let mut state = STATE.lock().unwrap();
                        if state.recovering == Some(pending.generation) {
                            state.recovering = None;
                        }
                        drop(state);
                        log::error!(
                            "[Launcher] Could not restore launcher after initial load timeout: {e}"
                        );
                        if attempt == 1 {
                            use tauri_plugin_dialog::DialogExt;
                            app.dialog()
                                .message(crate::i18n::tr(
                                    "desktop.launcher.launcher_restore_failed_message",
                                ))
                                .title(crate::i18n::tr("desktop.launcher.connection_failed"))
                                .blocking_show();
                        }
                    }
                }
            }
            if attempt == 0 {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    });
    Ok(canonical)
}

#[tauri::command]
pub fn cancel_initial_navigation(window: tauri::WebviewWindow, generation: u64) {
    if matches!(window.label(), "main" | "launcher") {
        cancel_token(&mut STATE.lock().unwrap(), generation, window.label());
    }
}

#[tauri::command]
pub fn acknowledge_initial_navigation(window: tauri::WebviewWindow, document_origin: String) {
    let Ok(current) = window.url() else { return };
    if !visible_document_matches(&current, &document_origin) {
        return;
    }
    if window
        .app_handle()
        .get_webview_window(window.label())
        .is_none_or(|active| active != window)
    {
        return;
    }
    let mut state = STATE.lock().unwrap();
    let Some(pending) = state.pending.as_ref() else {
        return;
    };
    if pending.window != window.label() || !owns(&state, pending.generation, window.label()) {
        return;
    }
    state.watchdog_armed = false;
    state.recovering = None;
    let pending = state.pending.as_ref().unwrap();
    let Ok(base) = tauri::Url::parse(&pending.url) else {
        return;
    };
    // A sign-in page disarms the timeout, but retains the selected address for a later return.
    let Some(address) = connected_address(&base, &current).map(String::from) else {
        return;
    };
    let result = crate::settings::update_settings(|settings| {
        crate::settings::save_connected_server(settings, &address, pending.name.as_deref());
        settings.last_server_url = Some(address.clone());
        settings.last_server_name.clone_from(&pending.name);
    });
    if let Err(e) = result {
        log::error!("[Launcher] Could not save connected server: {e}");
    } else {
        state.pending = None;
        state.reserved = None;
    }
}

fn cancel_state(state: &mut NavigationState) {
    state.generation += 1;
    state.reserved = None;
    state.pending = None;
    state.recovering = None;
    state.watchdog_armed = false;
}

pub fn forget_selected_server() -> Result<(), String> {
    let mut state = STATE.lock().unwrap();
    cancel_state(&mut state);
    crate::settings::update_settings(|settings| {
        settings.last_server_url = None;
        settings.last_server_name = None;
    })
}

fn launcher_document(window: &tauri::WebviewWindow) -> bool {
    if !matches!(window.label(), "main" | "launcher") {
        log::warn!("[Saved servers] Request rejected: not a launcher window");
        return false;
    }
    match window.url() {
        Ok(url) if launcher_url(&url, launcher_dev_url(window.app_handle().config())) => {}
        Ok(url) => {
            log::warn!(
                "[Saved servers] Request rejected: not the bundled launcher URL (scheme={}, has_query={}, has_fragment={})",
                url.scheme(),
                url.query().is_some(),
                url.fragment().is_some()
            );
            return false;
        }
        Err(_) => {
            log::warn!("[Saved servers] Request rejected: window URL unavailable");
            return false;
        }
    }
    let registered = window
        .app_handle()
        .get_webview_window(window.label())
        .is_some_and(|active| active == *window);
    if !registered {
        log::warn!("[Saved servers] Request rejected: launcher window not registered");
    }
    registered
}

#[tauri::command]
pub fn get_saved_servers(
    window: tauri::WebviewWindow,
) -> Result<Vec<crate::settings::SavedServer>, String> {
    if !launcher_document(&window) {
        return Err("Not a launcher document".into());
    }
    Ok(crate::settings::get_settings().saved_servers)
}

#[tauri::command]
pub fn remove_saved_server(
    window: tauri::WebviewWindow,
    url: String,
) -> Result<Vec<crate::settings::SavedServer>, String> {
    if !launcher_document(&window) {
        return Err("Not a launcher document".into());
    }
    let mut updated = Vec::new();
    crate::settings::update_settings(|settings| {
        crate::settings::remove_saved_server_entry(settings, &url);
        updated.clone_from(&settings.saved_servers);
    })?;
    Ok(updated)
}

pub const DOCUMENT_READY_SCRIPT: &str = r"
if (window === window.top && /^https?:$/.test(location.protocol)) {
  let acknowledged = false;
  const acknowledge = () => {
    if (acknowledged || document.readyState === 'loading') return;
    acknowledged = true;
    window.__TAURI__?.core.invoke('acknowledge_initial_navigation', {
      documentOrigin: location.origin
    }).catch(() => {});
  };
  document.addEventListener('readystatechange', acknowledge);
  acknowledge();
}
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_server_commands_are_local_only_and_not_granted_to_remote_windows() {
        let local: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/initial-navigation.json")).unwrap();
        assert_eq!(local["local"], true);
        assert!(local.get("remote").is_none());
        for command in ["allow-get-saved-servers", "allow-remove-saved-server"] {
            assert!(local["permissions"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!(command)));
            for capability in [
                include_str!("../capabilities/default.json"),
                include_str!("../capabilities/launcher.json"),
                include_str!("../capabilities/desktop.json"),
            ] {
                assert!(!capability.contains(command));
            }
        }
    }

    fn serve(response: String, path: &str) -> Result<ProbeOutcome, &'static str> {
        use std::io::Write;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let expected_path = path.to_owned();
        let handle = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = [0_u8; 2048];
            let length = socket.read(&mut request).unwrap();
            assert!(String::from_utf8_lossy(&request[..length])
                .starts_with(&format!("GET {expected_path} HTTP/1.1")));
            socket.write_all(response.as_bytes()).unwrap();
        });
        let base = parse_base(&format!("http://{addr}/music/")).unwrap();
        let result = identity(&base);
        handle.join().unwrap();
        result
    }

    #[test]
    fn launcher_url_accepts_packaged_root_but_not_other_pages_or_origins() {
        for url in [
            "tauri://localhost",
            "tauri://localhost/",
            "tauri://localhost/index.html",
            "http://tauri.localhost/",
        ] {
            assert!(
                launcher_url(&tauri::Url::parse(url).unwrap(), None),
                "{url}"
            );
        }
        let dev = tauri::Url::parse("http://127.0.0.1:1431/").unwrap();
        assert!(!launcher_url(&dev, None));
        assert!(launcher_url(&dev, Some(&dev)));
        assert!(launcher_url(&dev.join("index.html").unwrap(), Some(&dev)));
        for url in [
            "tauri://other/",
            "http://other.localhost/",
            "https://localhost:1420/",
            "tauri://localhost/settings.html",
            "tauri://localhost/other/index.html",
            "https://example.org/",
            "http://localhost:1421/",
            "http://127.0.0.1:1430/",
            "http://127.0.0.1:1431/settings.html",
            "http://127.0.0.1:1431/?redirect=elsewhere",
            "http://tauri.localhost/?redirect=elsewhere",
            "tauri://localhost/#other",
        ] {
            assert!(
                !launcher_url(&tauri::Url::parse(url).unwrap(), Some(&dev)),
                "{url}"
            );
        }
    }

    #[test]
    fn timeout_recovery_and_saved_servers_share_the_configured_dev_pages() {
        let dev = tauri::Url::parse("http://127.0.0.1:1431/picker/").unwrap();
        let urls = launcher_urls(Some(&dev));
        let recovery = Recovery {
            url: "https://music.example/".into(),
            name: Some("Office \"MA\"".into()),
            reason: "timeout",
        };
        let script = recovery_script_for_urls(&recovery, &urls).unwrap();
        for (url, allowed) in [
            ("http://127.0.0.1:1431/picker/", true),
            ("http://127.0.0.1:1431/picker/index.html", true),
            ("http://127.0.0.1:1430/picker/", false),
            ("http://127.0.0.1:1431/", false),
            ("http://127.0.0.1:1431/picker/settings.html", false),
            ("http://127.0.0.1:1431/picker/#other", false),
            ("http://tauri.localhost:1431/", false),
        ] {
            assert_eq!(
                launcher_url(&tauri::Url::parse(url).unwrap(), Some(&dev)),
                allowed
            );
            assert_eq!(
                script.contains(&serde_json::to_string(url).unwrap()),
                allowed
            );
        }
        assert!(script.contains("window === window.top"));
        assert!(script.contains(".includes(location.href)"));
        assert!(script.contains(&serde_json::to_string(&recovery).unwrap()));
    }

    #[test]
    fn info_identity_requires_music_assistant_fields() {
        let valid = r#"{"server_id":"abc","server_version":"2.0","schema_version":28}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{valid}",
            valid.len()
        );
        assert_eq!(serve(response, "/music/info"), Ok(ProbeOutcome::Identified));
        for body in [
            "<html>Login</html>",
            r#"{"server_id":"abc","server_version":"2.0"}"#,
            r#"{"server_id":42,"server_version":"2.0","schema_version":28}"#,
        ] {
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            assert_eq!(serve(response, "/music/info"), Err("server"));
        }
    }

    #[test]
    fn info_identity_accepts_browser_auth_but_rejects_unsafe_redirects_and_oversized_bodies() {
        for status in ["401 Unauthorized", "403 Forbidden"] {
            let response =
                format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            assert_eq!(
                serve(response, "/music/info"),
                Ok(ProbeOutcome::AuthenticationRequired)
            );
        }
        for location in ["/login", "https://login.example.org/auth"] {
            let response = format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            assert_eq!(
                serve(response, "/music/info"),
                Ok(ProbeOutcome::AuthenticationRequired)
            );
        }
        for location in ["file:///etc/passwd", "https://user:pass@example.org/"] {
            let response = format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            assert_eq!(serve(response, "/music/info"), Err("server"));
        }
        let body = "x".repeat(INFO_LIMIT + 1);
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(serve(response, "/music/info"), Err("server"));
    }

    #[test]
    fn old_tokens_cannot_cancel_new_attempts() {
        let mut state = NavigationState::default();
        let first = reserve(&mut state, "main");
        let second = reserve(&mut state, "main");
        assert!(!cancel_token(&mut state, first, "main"));
        assert!(!cancel_token(&mut state, second, "launcher"));
        assert!(owns(&state, second, "main"));
        assert!(cancel_token(&mut state, second, "main"));
        assert!(!owns(&state, second, "main"));
    }

    #[test]
    fn explicit_switch_server_discards_prior_recovery() {
        let mut state = NavigationState::default();
        let generation = reserve(&mut state, "main");
        state.recovering = Some(generation);
        state.watchdog_armed = true;
        cancel_state(&mut state);
        assert!(!owns(&state, generation, "main"));
        assert!(state.pending.is_none());
        assert!(state.recovering.is_none());
        assert!(!state.watchdog_armed);
    }

    #[test]
    fn visible_redirect_does_not_certify_selected_server() {
        let base = parse_base("https://example.org/music/").unwrap();
        let login = tauri::Url::parse("https://login.example.net/auth?secret=hidden").unwrap();
        assert!(visible_document_matches(
            &login,
            "https://login.example.net"
        ));
        assert!(!selected_page_loaded(&base, &login));
        assert!(!visible_document_matches(&login, "https://example.org"));
        assert!(!selected_page_loaded(
            &base,
            &tauri::Url::parse("https://example.org/other").unwrap()
        ));
        assert!(selected_page_loaded(
            &base,
            &tauri::Url::parse("https://example.org/music/login").unwrap()
        ));
        assert!(selected_page_loaded(
            &base,
            &tauri::Url::parse("https://example.org/music").unwrap()
        ));
    }

    #[test]
    fn redirect_to_https_on_the_same_host_is_saved_as_the_selected_server() {
        for (picked, shown, saved) in [
            (
                "http://example.org/music",
                "https://example.org/music/login",
                Some("https://example.org/music/"),
            ),
            (
                "http://example.org:8095",
                "https://example.org:8095/",
                Some("https://example.org:8095/"),
            ),
            (
                "http://example.org",
                "http://example.org/",
                Some("http://example.org/"),
            ),
            ("http://example.org", "https://other.example.org/", None),
            ("http://example.org:8095", "https://example.org/", None),
            ("http://example.org/music", "https://example.org/auth", None),
            ("https://example.org", "http://example.org/", None),
        ] {
            let address = connected_address(
                &parse_base(picked).unwrap(),
                &tauri::Url::parse(shown).unwrap(),
            );
            assert_eq!(
                address.as_ref().map(tauri::Url::as_str),
                saved,
                "{picked} to {shown}"
            );
        }
    }

    #[test]
    fn reservation_discards_previous_pending_and_disarms_watchdog() {
        let mut state = NavigationState::default();
        let first = reserve(&mut state, "main");
        state.pending = Some(Pending {
            generation: first,
            window: "main".into(),
            url: "https://example.org/music/".into(),
            name: None,
        });
        state.watchdog_armed = true;
        let next = reserve(&mut state, "main");
        assert!(!owns(&state, first, "main"));
        assert!(owns(&state, next, "main"));
        assert!(state.pending.is_none());
        assert!(!state.watchdog_armed);
    }

    #[test]
    fn validates_address_and_preserves_prefix() {
        assert_eq!(
            parse_base("https://example.org/music")
                .unwrap()
                .join("info")
                .unwrap()
                .as_str(),
            "https://example.org/music/info"
        );
        for bad in [
            "file:///tmp",
            "https://u:p@example.org",
            "https://example.org/?token=x",
            "https://example.org/#secret",
            "not a url",
        ] {
            assert!(parse_base(bad).is_err(), "{bad}");
        }
    }
}
