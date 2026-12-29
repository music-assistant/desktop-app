use rustls_platform_verifier::ConfigVerifierExt;
use std::sync::Once;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::{
    connect_async_tls_with_config, Connector, MaybeTlsStream, WebSocketStream,
};
use ureq::tls::{RootCerts, TlsConfig};

/// Install AWS-LC before the updater can select Ring as the process default.
pub fn init_tls() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        rustls::crypto::aws_lc_rs::default_provider()
            .install_default()
            .expect("TLS provider already installed before Companion startup");
    });
}

pub async fn connect_websocket(
    url: &str,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, String> {
    let connector = if url.starts_with("wss://") {
        init_tls();
        let config = rustls::ClientConfig::with_platform_verifier()
            .map_err(|e| format!("Could not configure WebSocket TLS: {e}"))?;
        Connector::Rustls(config.into())
    } else {
        Connector::Plain
    };
    connect_async_tls_with_config(url, None, false, Some(connector))
        .await
        .map(|(stream, _)| stream)
        .map_err(|e| format!("WebSocket connection failed: {e}"))
}

/// Build a native HTTP agent using the operating system's certificate verifier.
pub fn agent(timeout: Duration) -> ureq::Agent {
    init_tls();
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .new_agent()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_provider_supports_hybrid_key_exchange() {
        init_tls();
        let provider = rustls::crypto::CryptoProvider::get_default().unwrap();
        assert!(provider
            .kx_groups
            .iter()
            .any(|group| group.name() == rustls::NamedGroup::X25519MLKEM768));
    }

    #[tokio::test]
    async fn plain_websocket_still_connects_without_tls() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/sendspin", listener.local_addr().unwrap());
        let server = async {
            let (socket, _) = listener.accept().await.unwrap();
            tokio_tungstenite::accept_async(socket).await.unwrap()
        };
        let (client, _server) = tokio::join!(connect_websocket(&url), server);
        assert!(matches!(
            client.unwrap().get_ref(),
            MaybeTlsStream::Plain(_)
        ));
    }

    #[test]
    fn agent_uses_platform_certificate_verification_and_requested_timeout() {
        let timeout = Duration::from_secs(7);
        let agent = agent(timeout);
        let config = agent.config();
        assert!(matches!(
            config.tls_config().root_certs(),
            RootCerts::PlatformVerifier
        ));
        assert_eq!(config.timeouts().global, Some(timeout));
    }
}
