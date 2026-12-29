//! rbrowser: page WebSocket connections. The handshake and the socket run on the network runtime;
//! the page reads events from a bounded channel and writes commands to an unbounded one, so a busy
//! page thread never stalls the socket and a slow page applies back pressure to the server.

use crate::client::{is_forbidden_ip, ObscuraNetError};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use std::sync::Arc;
use tokio::sync::mpsc;
use url::Url;

/// What the page sends.
#[derive(Debug)]
pub enum WsCommand {
    Text(String),
    Binary(Vec<u8>),
    /// Code 0 sends a close frame without a status code.
    Close(u16, String),
}

/// What the page receives.
#[derive(Debug, PartialEq)]
pub enum WsEvent {
    Text(String),
    Binary(Vec<u8>),
    /// The connection ended; `clean` is false when it ended without a close handshake (code 1006).
    Closed { code: u16, reason: String, clean: bool },
}

/// The opening handshake as the page asks for it.
pub struct WsHandshake {
    pub url: Url,
    pub origin: String,
    pub protocols: Vec<String>,
    pub cookie: String,
    pub user_agent: String,
    pub accept_language: String,
    pub allow_private_network: bool,
    pub proxy: Option<String>,
}

pub struct WsConnection {
    pub protocol: String,
    pub set_cookies: Vec<String>,
    pub commands: mpsc::UnboundedSender<WsCommand>,
    pub events: mpsc::Receiver<WsEvent>,
}

const EVENT_QUEUE: usize = 256;

/// The headers Chrome adds to a WebSocket handshake (no Sec-Fetch-*, Accept or client hints); the
/// socket library adds Host, Upgrade, Connection and the Sec-WebSocket-Key/Version.
/// shortcut: no Sec-WebSocket-Extensions (permessage-deflate is not negotiated) and the order is
/// the library's; add both if a site fingerprints the handshake.
fn handshake_headers(handshake: &WsHandshake) -> Vec<(&'static str, String)> {
    let mut headers = vec![
        ("Pragma", "no-cache".to_string()),
        ("Cache-Control", "no-cache".to_string()),
        ("User-Agent", handshake.user_agent.clone()),
        ("Origin", handshake.origin.clone()),
        ("Accept-Encoding", "gzip, deflate, br, zstd".to_string()),
        ("Accept-Language", handshake.accept_language.clone()),
    ];
    headers.retain(|(_, value)| !value.is_empty());
    if !handshake.cookie.is_empty() {
        headers.push(("Cookie", handshake.cookie.clone()));
    }
    if !handshake.protocols.is_empty() {
        headers.push(("Sec-WebSocket-Protocol", handshake.protocols.join(", ")));
    }
    headers
}

/// Connects with rustls and the engine's certificate verification. Must run on a Tokio runtime
/// with I/O; the socket task is spawned on the current runtime.
pub async fn connect_rustls(handshake: WsHandshake) -> Result<WsConnection, ObscuraNetError> {
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue};
    // shortcut: no proxy tunnel on this transport; refusing keeps the socket off the direct route.
    if handshake.proxy.is_some() {
        return Err(ObscuraNetError::Network("WebSocket through a proxy needs the Chrome-like transport".into()));
    }
    let url = &handshake.url;
    let secure = url.scheme() == "wss";
    let host = url.host_str().ok_or_else(|| ObscuraNetError::Network("WebSocket URL has no host".into()))?;
    let port = url.port_or_known_default().unwrap_or(if secure { 443 } else { 80 });
    let addrs: Vec<_> = tokio::net::lookup_host((host.trim_matches(|c| c == '[' || c == ']'), port)).await
        .map_err(|error| ObscuraNetError::Network(error.to_string()))?.collect();
    let allow = handshake.allow_private_network || crate::client::env_allows_private_network();
    if !allow && addrs.iter().any(|addr| is_forbidden_ip(addr.ip())) {
        return Err(ObscuraNetError::Blocked(format!("WebSocket to private address of {host} is not allowed")));
    }
    let tcp = tokio::net::TcpStream::connect(addrs.as_slice()).await
        .map_err(|error| ObscuraNetError::Network(error.to_string()))?;
    let mut request = url.as_str().into_client_request()
        .map_err(|error| ObscuraNetError::Network(error.to_string()))?;
    for (name, value) in handshake_headers(&handshake) {
        if let Ok(value) = HeaderValue::from_str(&value) {
            request.headers_mut().insert(name, value);
        }
    }
    let error = |error: tokio_tungstenite::tungstenite::Error| ObscuraNetError::Network(error.to_string());
    if secure {
        let mut config = crate::tls::client_config().unwrap_or_else(webpki_config);
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let name = rustls::pki_types::ServerName::try_from(host.trim_matches(|c| c == '[' || c == ']').to_string())
            .map_err(|error| ObscuraNetError::Network(error.to_string()))?;
        let tls = tokio_rustls::TlsConnector::from(Arc::new(config)).connect(name, tcp).await
            .map_err(|error| ObscuraNetError::Network(error.to_string()))?;
        let (socket, response) = tokio_tungstenite::client_async(request, tls).await.map_err(error)?;
        Ok(spawn_tungstenite(socket, &response))
    } else {
        let (socket, response) = tokio_tungstenite::client_async(request, tcp).await.map_err(error)?;
        Ok(spawn_tungstenite(socket, &response))
    }
}

fn spawn_tungstenite<S>(
    socket: tokio_tungstenite::WebSocketStream<S>, response: &tokio_tungstenite::tungstenite::handshake::client::Response,
) -> WsConnection
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin + 'static,
{
    let header = |name: &str| response.headers().get_all(name).iter()
        .map(|value| crate::client::header_text(value.as_bytes())).collect::<Vec<_>>();
    let protocol = header("sec-websocket-protocol").into_iter().next().unwrap_or_default();
    spawn_pump(socket, protocol, header("set-cookie"), decode_tungstenite, encode_tungstenite)
}

/// Adds the certificates of a PEM bundle, or of one DER file; what does not parse is skipped.
fn add_root_file(roots: &mut rustls::RootCertStore, bytes: &[u8]) {
    use rustls::pki_types::{pem::PemObject, CertificateDer};
    let mut certificates: Vec<_> = CertificateDer::pem_slice_iter(bytes).flatten().collect();
    if certificates.is_empty() {
        certificates.push(CertificateDer::from(bytes.to_vec()));
    }
    roots.add_parsable_certificates(certificates);
}

fn webpki_config() -> rustls::ClientConfig {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    // rbrowser: SSL_CERT_FILE/SSL_CERT_DIR count for wss as they do for https.
    for path in crate::client::configured_root_paths() {
        add_root_file(&mut roots, &std::fs::read(path).unwrap_or_default());
    }
    rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(rustls::ALL_VERSIONS).expect("ring supports TLS 1.2 and 1.3")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

fn decode_tungstenite(message: tokio_tungstenite::tungstenite::Message) -> Option<WsEvent> {
    use tokio_tungstenite::tungstenite::Message;
    match message {
        Message::Text(text) => Some(WsEvent::Text(text.as_str().to_string())),
        Message::Binary(bytes) => Some(WsEvent::Binary(bytes.to_vec())),
        Message::Close(frame) => Some(WsEvent::Closed {
            code: frame.as_ref().map_or(1005, |frame| frame.code.into()),
            reason: frame.map(|frame| frame.reason.as_str().to_string()).unwrap_or_default(),
            clean: true,
        }),
        _ => None,
    }
}

fn encode_tungstenite(command: WsCommand) -> tokio_tungstenite::tungstenite::Message {
    use tokio_tungstenite::tungstenite::protocol::{frame::coding::CloseCode, CloseFrame};
    use tokio_tungstenite::tungstenite::Message;
    match command {
        WsCommand::Text(text) => Message::text(text),
        WsCommand::Binary(bytes) => Message::binary(bytes),
        WsCommand::Close(0, _) => Message::Close(None),
        WsCommand::Close(code, reason) => Message::Close(Some(CloseFrame { code: CloseCode::from(code), reason: reason.into() })),
    }
}

#[cfg(feature = "stealth")]
impl crate::wreq_client::StealthHttpClient {
    /// Connects through the Chrome-like client: its TLS handshake, certificate store, proxy and
    /// SSRF-guarded resolver.
    pub async fn connect_websocket(&self, handshake: WsHandshake) -> Result<WsConnection, ObscuraNetError> {
        let response = self.send_websocket(&handshake.url, |client| {
            // The client defaults are a navigation's (Sec-Fetch-Dest: document, Accept: text/html).
            let mut builder = client.websocket(handshake.url.as_str()).default_headers(false);
            for (name, value) in handshake_headers(&handshake) {
                if name != "Sec-WebSocket-Protocol" {
                    builder = builder.header(name, value);
                }
            }
            if !handshake.protocols.is_empty() {
                builder = builder.protocols(handshake.protocols.clone());
            }
            builder
        }).await?;
        let set_cookies = response.headers().get_all("set-cookie").iter()
            .map(|value| crate::client::header_text(value.as_bytes())).collect();
        let socket = response.into_websocket().await.map_err(|error| ObscuraNetError::Network(error.to_string()))?;
        let protocol = socket.protocol().and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
        Ok(spawn_pump(socket, protocol, set_cookies, decode_wreq, encode_wreq))
    }
}

#[cfg(feature = "stealth")]
fn decode_wreq(message: wreq::ws::message::Message) -> Option<WsEvent> {
    use wreq::ws::message::Message;
    match message {
        Message::Text(text) => Some(WsEvent::Text(text.as_str().to_string())),
        Message::Binary(bytes) => Some(WsEvent::Binary(bytes.to_vec())),
        Message::Close(frame) => Some(WsEvent::Closed {
            code: frame.as_ref().map_or(1005, |frame| frame.code.clone().into()),
            reason: frame.map(|frame| frame.reason.as_str().to_string()).unwrap_or_default(),
            clean: true,
        }),
        _ => None,
    }
}

#[cfg(feature = "stealth")]
fn encode_wreq(command: WsCommand) -> wreq::ws::message::Message {
    use wreq::ws::message::{CloseFrame, Message};
    match command {
        WsCommand::Text(text) => Message::text(text),
        WsCommand::Binary(bytes) => Message::binary(bytes),
        WsCommand::Close(0, _) => Message::Close(None),
        WsCommand::Close(code, reason) => Message::Close(Some(CloseFrame { code: code.into(), reason: reason.into() })),
    }
}

fn spawn_pump<S, M, E>(
    socket: S, protocol: String, set_cookies: Vec<String>,
    decode: fn(M) -> Option<WsEvent>, encode: fn(WsCommand) -> M,
) -> WsConnection
where
    S: Stream<Item = Result<M, E>> + Sink<M> + Send + Unpin + 'static,
    M: Send + 'static,
    E: Send + 'static,
{
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::channel(EVENT_QUEUE);
    tokio::spawn(pump(socket, command_rx, event_tx, decode, encode));
    WsConnection { protocol, set_cookies, commands: command_tx, events: event_rx }
}

async fn pump<S, M, E>(
    socket: S, mut commands: mpsc::UnboundedReceiver<WsCommand>, events: mpsc::Sender<WsEvent>,
    decode: fn(M) -> Option<WsEvent>, encode: fn(WsCommand) -> M,
) where
    S: Stream<Item = Result<M, E>> + Sink<M> + Unpin,
{
    let (mut sink, mut stream) = socket.split();
    let mut closed = false;
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) => {
                    if sink.send(encode(command)).await.is_err() {
                        break;
                    }
                }
                // The page is gone (navigation, tab closed): going away, as Chrome sends.
                None => {
                    let _ = sink.send(encode(WsCommand::Close(1001, String::new()))).await;
                    let _ = sink.close().await;
                    return;
                }
            },
            message = stream.next() => match message {
                Some(Ok(message)) => {
                    if let Some(event) = decode(message) {
                        // Keep reading after a close frame so the reply close is flushed.
                        closed |= matches!(event, WsEvent::Closed { .. });
                        if events.send(event).await.is_err() {
                            return;
                        }
                    }
                }
                Some(Err(_)) | None => break,
            },
        }
    }
    if !closed {
        let _ = events.send(WsEvent::Closed { code: 1006, reason: String::new(), clean: false }).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_files_are_read_as_pem_bundle_or_der() {
        let certificate = || {
            let key = rcgen::KeyPair::generate().unwrap();
            rcgen::CertificateParams::new(vec!["a.test".to_string()]).unwrap().self_signed(&key).unwrap()
        };
        let mut roots = rustls::RootCertStore::empty();
        add_root_file(&mut roots, (certificate().pem() + &certificate().pem()).as_bytes());
        assert_eq!(roots.len(), 2);
        add_root_file(&mut roots, certificate().der());
        assert_eq!(roots.len(), 3);
        add_root_file(&mut roots, b"not a certificate");
        assert_eq!(roots.len(), 3);
    }

    /// Echoes text and binary, records Origin/Cookie/protocols, answers "bye" with close 4001.
    async fn echo_server() -> (u16, tokio::sync::oneshot::Receiver<(String, String, String, String)>) {
        use tokio_tungstenite::tungstenite::{handshake::server::{Request, Response}, Message};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen_tx, seen_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut seen = None;
            let callback = |request: &Request, mut response: Response| {
                let get = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                seen = Some((get("origin"), get("cookie"), get("sec-websocket-protocol"), get("sec-fetch-dest") + &get("accept")));
                response.headers_mut().insert("sec-websocket-protocol", "chat".parse().unwrap());
                response.headers_mut().insert("set-cookie", "ws=1".parse().unwrap());
                Ok(response)
            };
            let mut socket = tokio_tungstenite::accept_hdr_async(tcp, callback).await.unwrap();
            seen_tx.send(seen.unwrap()).unwrap();
            while let Some(Ok(message)) = socket.next().await {
                match message {
                    Message::Text(text) if text.as_str() == "bye" => {
                        socket.close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                            code: 4001.into(), reason: "done".into(),
                        })).await.unwrap();
                    }
                    message @ (Message::Text(_) | Message::Binary(_)) => socket.send(message).await.unwrap(),
                    _ => {}
                }
            }
        });
        (port, seen_rx)
    }

    fn handshake(port: u16) -> WsHandshake {
        WsHandshake {
            url: Url::parse(&format!("ws://127.0.0.1:{port}/chat")).unwrap(),
            origin: "https://example.test".into(),
            protocols: vec!["chat".into(), "other".into()],
            cookie: "session=abc".into(),
            user_agent: "test".into(),
            accept_language: "en-US".into(),
            allow_private_network: true,
            proxy: None,
        }
    }

    async fn check_echo(mut connection: WsConnection, seen: tokio::sync::oneshot::Receiver<(String, String, String, String)>) {
        assert_eq!(connection.protocol, "chat");
        assert_eq!(connection.set_cookies, vec!["ws=1".to_string()]);
        let (origin, cookie, protocols, navigation_headers) = seen.await.unwrap();
        assert_eq!(navigation_headers, "", "a socket handshake is not a navigation");
        assert_eq!((origin.as_str(), cookie.as_str()), ("https://example.test", "session=abc"));
        assert_eq!(protocols.replace(' ', ""), "chat,other");
        connection.commands.send(WsCommand::Text("hi".into())).unwrap();
        connection.commands.send(WsCommand::Binary(vec![1, 2, 3])).unwrap();
        connection.commands.send(WsCommand::Text("bye".into())).unwrap();
        assert_eq!(connection.events.recv().await, Some(WsEvent::Text("hi".into())));
        assert_eq!(connection.events.recv().await, Some(WsEvent::Binary(vec![1, 2, 3])));
        assert_eq!(connection.events.recv().await,
            Some(WsEvent::Closed { code: 4001, reason: "done".into(), clean: true }));
        assert_eq!(connection.events.recv().await, None);
    }

    #[tokio::test]
    async fn rustls_socket_echoes_sends_headers_and_reports_the_server_close() {
        let (port, seen) = echo_server().await;
        check_echo(connect_rustls(handshake(port)).await.unwrap(), seen).await;
    }

    #[cfg(feature = "stealth")]
    #[tokio::test]
    async fn stealth_socket_echoes_sends_headers_and_reports_the_server_close() {
        let (port, seen) = echo_server().await;
        let client = crate::wreq_client::StealthHttpClient::with_proxy(Arc::new(crate::CookieJar::new()), None, true);
        check_echo(client.connect_websocket(handshake(port)).await.unwrap(), seen).await;
    }

    #[tokio::test]
    async fn rustls_socket_refuses_private_addresses_unless_allowed() {
        let handshake = |allow| WsHandshake {
            url: Url::parse("ws://localhost:9/").unwrap(), origin: String::new(), protocols: vec![],
            cookie: String::new(), user_agent: String::new(), accept_language: String::new(), allow_private_network: allow, proxy: None,
        };
        if crate::client::env_allows_private_network() {
            return;
        }
        assert!(matches!(connect_rustls(handshake(false)).await, Err(ObscuraNetError::Blocked(_))));
        // Allowed, the lookup passes and the connect to the discard port fails instead.
        assert!(matches!(connect_rustls(handshake(true)).await, Err(ObscuraNetError::Network(_))));
    }
}
