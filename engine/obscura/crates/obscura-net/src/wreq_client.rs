#[cfg(feature = "stealth")]
use std::collections::HashMap;
#[cfg(feature = "stealth")]
use std::error::Error;
#[cfg(feature = "stealth")]
use std::sync::Arc;
#[cfg(feature = "stealth")]
use std::time::Duration;

#[cfg(feature = "stealth")]
use futures_util::StreamExt;
#[cfg(feature = "stealth")]
use tokio::sync::RwLock;
#[cfg(feature = "stealth")]
use url::Url;

#[cfg(feature = "stealth")]
use crate::stealth_platform::StealthPlatform;
#[cfg(feature = "stealth")]
use crate::stealth_platform::BrowserFamily;

pub const STEALTH_USER_AGENT: &str = StealthPlatform::Windows.user_agent();
pub const STEALTH_NAVIGATOR_PLATFORM: &str = StealthPlatform::Windows.navigator_platform();
pub const STEALTH_UA_PLATFORM: &str = StealthPlatform::Windows.ua_platform();
pub const STEALTH_UA_PLATFORM_VERSION: &str = StealthPlatform::Windows.ua_platform_version();
#[cfg(feature = "stealth")]
use crate::client::{
    client_hints, cors_required, env_allows_private_network, error_chain, request_error, fetch_file_url, is_forbidden_ip,
    redirect_taints_origin, request_fetch_site, request_origin_header, request_referrer, response_too_large,
    same_site_context, serialized_request_origin, validate_cors_response, validate_request_mode,
    validate_url, CallbackRegistry, InFlightGuard, ObscuraNetError, RequestInfo, RequestMode,
    BodyReadFailure, ResourceRequest, Response, SsrfGuardResolver,
};
#[cfg(feature = "stealth")]
use crate::cookies::{CookieJar, SameSiteContext};

/// The wreq half of [`SsrfGuardResolver`]. `validate_url` only inspects the
/// host *string*, so on its own it lets a public name that resolves inward
/// straight through — the reqwest client closes that with a `dns_resolver`, and
/// until this impl existed the stealth client did not, which made `--stealth` a
/// downgrade in protection rather than only a change of fingerprint. The
/// deny-set is shared, so the two transports cannot drift apart.
#[cfg(feature = "stealth")]
impl wreq::dns::Resolve for SsrfGuardResolver {
    fn resolve(&self, name: wreq::dns::Name) -> wreq::dns::Resolving {
        let allow = self.allow_private || env_allows_private_network();
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| -> Box<dyn Error + Send + Sync> { Box::new(e) })?
                .collect();
            if !allow {
                if let Some(bad) = addrs.iter().find(|sa| is_forbidden_ip(sa.ip())) {
                    return Err(ObscuraNetError::Blocked(format!(
                        "SSRF blocked: '{}' resolves to forbidden address {}",
                        host,
                        bad.ip()
                    )).into());
                }
            }
            let iter: wreq::dns::Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

#[cfg(feature = "stealth")]
fn tracker_blocking_enabled(value: Option<&str>) -> bool {
    !matches!(
        value.map(str::trim),
        Some(value) if matches!(value.to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off")
    )
}

#[cfg(feature = "stealth")]
fn is_tracker_blocked(url: &Url, block_trackers: bool) -> bool {
    block_trackers && url.host_str().is_some_and(crate::blocklist::is_blocked)
}

#[cfg(feature = "stealth")]
fn wreq_response_header_value<'a>(
    headers: &'a wreq::header::HeaderMap,
    name: &'static str,
    url: &Url,
) -> Result<Option<&'a str>, ObscuraNetError> {
    let mut values = headers.get_all(name).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(ObscuraNetError::Cors(format!(
            "{} returned multiple {} headers",
            url, name
        )));
    }
    first.to_str().map(Some).map_err(|_| {
        ObscuraNetError::Cors(format!("{} returned an invalid {} header", url, name))
    })
}

#[cfg(feature = "stealth")]
fn validate_wreq_cors_response(
    request: &ResourceRequest,
    target: &Url,
    serialized_origin: &str,
    headers: &wreq::header::HeaderMap,
) -> Result<(), ObscuraNetError> {
    if !cors_required(request, target) {
        return Ok(());
    }
    let allow_origin =
        wreq_response_header_value(headers, "access-control-allow-origin", target)?;
    let allow_credentials =
        wreq_response_header_value(headers, "access-control-allow-credentials", target)?;
    validate_cors_response(
        request,
        target,
        serialized_origin,
        allow_origin,
        allow_credentials,
    )
}

#[cfg(feature = "stealth")]
async fn read_wreq_body_limited(
    response: wreq::Response,
    url: &Url,
    limit: usize,
) -> Result<Vec<u8>, ObscuraNetError> {
    let mut body = Vec::new();
    read_wreq_body_into(response, url, limit, &mut body).await.map_err(|failure| failure.error)?;
    Ok(body)
}

#[cfg(feature = "stealth")]
async fn read_wreq_body_into(
    response: wreq::Response,
    url: &Url,
    limit: usize,
    body: &mut impl crate::client::BodySink,
) -> Result<(), BodyReadFailure> {
    if response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .is_some_and(|length| length > limit as u64)
    {
        return Err(BodyReadFailure::failed(response_too_large(url, limit)));
    }

    let capacity = response
        .content_length()
        .and_then(|length| usize::try_from(length).ok())
        .unwrap_or(0)
        .min(limit);
    let stream = response.bytes_stream();
    futures_util::pin_mut!(stream);
    body.reserve(capacity);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| {
            BodyReadFailure {
                timeout: error.is_timeout(),
                error: ObscuraNetError::Network(format!("Failed to read body: {}", error_chain(&error))),
            }
        })?;
        if chunk.len() > limit.saturating_sub(body.len()) {
            return Err(BodyReadFailure::failed(response_too_large(url, limit)));
        }
        body.push(&chunk).await;
    }
    Ok(())
}

#[cfg(feature = "stealth")]
async fn send_get_with_connection_reset_retry(
    request: wreq::RequestBuilder,
    url: &Url,
) -> Result<wreq::Response, wreq::Error> {
    let retry = request.try_clone();
    match request.send().await {
        Err(error) if error.is_connection_reset() => {
            let Some(retry) = retry else {
                return Err(error);
            };
            tracing::debug!(%url, "retrying GET after connection reset");
            retry.send().await
        }
        result => result,
    }
}

/// rbrowser: sends `request` on the network runtime, as the rustls client does (see
/// `client::net_runtime`): hyper drives a connection on the runtime that opened it, so a page
/// thread busy in layout, or blocked in a synchronous XHR, would stall every request on it.
#[cfg(feature = "stealth")]
async fn send_on_net_runtime(request: wreq::RequestBuilder, url: &Url, retry_reset: bool)
    -> Result<Result<wreq::Response, wreq::Error>, ObscuraNetError>
{
    let task_url = url.clone();
    crate::client::on_net_runtime(async move {
        if retry_reset { send_get_with_connection_reset_retry(request, &task_url).await } else { request.send().await }
    })
    .await
    .map_err(|e| ObscuraNetError::Network(format!("request task failed: {e}")))
}

/// rbrowser: `RequestBuilder::headers` replaces what is set under the same names.
#[cfg(feature = "stealth")]
fn header_map<'a>(headers: impl Iterator<Item = (&'a String, &'a String)>) -> Result<wreq::header::HeaderMap, ObscuraNetError> {
    let invalid = |name: &str| ObscuraNetError::Network(format!("invalid request header '{name}'"));
    let mut map = wreq::header::HeaderMap::new();
    for (name, value) in headers {
        map.insert(
            wreq::header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| invalid(name))?,
            wreq::header::HeaderValue::from_str(value).map_err(|_| invalid(name))?,
        );
    }
    Ok(map)
}

/// rbrowser: certificate store of the wreq transport. Without one wreq trusts only the Mozilla
/// roots; Chrome on Windows also trusts the Windows ROOT store (company CAs) and completes a
/// chain the server sent without its intermediate. So: Mozilla roots, the Windows ROOT store,
/// intermediates fetched by [`fetch_missing_intermediates`], and SSL_CERT_FILE/SSL_CERT_DIR on top
/// (they used to replace the Mozilla roots here, which broke every public site).
#[cfg(feature = "stealth")]
static FETCHED_INTERMEDIATES: std::sync::Mutex<Vec<Vec<u8>>> = std::sync::Mutex::new(Vec::new());
#[cfg(feature = "stealth")]
static CHAIN_REPAIR_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
#[cfg(feature = "stealth")]
fn fetched_generation() -> usize {
    FETCHED_INTERMEDIATES.lock().map(|list| list.len()).unwrap_or(0)
}
#[cfg(feature = "stealth")]
static CHAIN_REPAIR_TRIED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[cfg(feature = "stealth")]
fn windows_root_certs() -> &'static [Vec<u8>] {
    static ROOTS: std::sync::OnceLock<Vec<Vec<u8>>> = std::sync::OnceLock::new();
    ROOTS.get_or_init(|| {
        #[cfg(windows)]
        { rustls_native_certs::load_native_certs().certs.into_iter().map(|cert| cert.to_vec()).collect() }
        #[cfg(not(windows))]
        { Vec::new() }
    })
}

#[cfg(feature = "stealth")]
fn stealth_cert_store(extra_roots: &[Vec<u8>]) -> Result<wreq::tls::trust::CertStore, wreq::Error> {
    let fetched = FETCHED_INTERMEDIATES.lock().map(|list| list.clone()).unwrap_or_default();
    let mut builder = wreq::tls::trust::CertStore::builder()
        .add_der_certs(webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().map(|cert| cert.as_ref()))
        .add_der_certs(windows_root_certs())
        .add_der_certs(extra_roots)
        .add_der_certs(&fetched);
    #[cfg(test)]
    { builder = builder.add_der_certs(tests::TEST_ROOTS.lock().unwrap().clone().iter()); }
    if crate::client::custom_cert_store_requested(
        std::env::var_os("SSL_CERT_FILE").as_deref(),
        std::env::var_os("SSL_CERT_DIR").as_deref(),
    ) {
        builder = builder.set_default_paths();
    }
    builder.build()
}

/// A handshake that failed because no trusted issuer was found (a missing intermediate or an
/// unknown root), not an expired or misnamed certificate.
#[cfg(feature = "stealth")]
fn is_unknown_issuer(error: &wreq::Error) -> bool {
    let text = error_chain(error).to_ascii_lowercase();
    text.contains("certificate_verify_failed")
        && !text.contains("expired") && !text.contains("hostname") && !text.contains("not yet valid")
}

/// The caIssuers URL of a certificate's Authority Information Access extension. Found by its
/// OID (1.3.6.1.5.5.7.48.2) followed by a URI general name, which avoids an ASN.1 parser.
#[cfg(feature = "stealth")]
fn ca_issuers_url(der: &[u8]) -> Option<Url> {
    const OID: [u8; 10] = [0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x02];
    let mut rest = der;
    while let Some(at) = rest.windows(OID.len()).position(|window| window == OID) {
        rest = &rest[at + OID.len()..];
        if rest.len() < 2 || rest[0] != 0x86 || rest[1] >= 0x80 {
            continue;
        }
        let len = rest[1] as usize;
        let url = rest.get(2..2 + len).and_then(|bytes| std::str::from_utf8(bytes).ok()).and_then(|text| Url::parse(text).ok());
        // Plain http only, as Chrome fetches them: an https URL could need the chain being repaired.
        if let Some(url) = url.filter(|url| url.scheme() == "http") {
            return Some(url);
        }
    }
    None
}

/// Fetches the intermediates a server left out, the way Chrome does, by following the caIssuers
/// URLs from the leaf upwards. A fetched certificate is kept only if it signed the one below it
/// and is not self-signed: it is then one more candidate issuer for BoringSSL's chain building,
/// which still has to end at a trusted root, so it can never make an untrusted chain pass.
/// Returns whether a new intermediate was added. Runs at most once per host and process.
#[cfg(feature = "stealth")]
async fn fetch_missing_intermediates(
    url: &Url, proxy_url: Option<&str>, allow_private_network: bool, platform: StealthPlatform, family: BrowserFamily,
) -> bool {
    use btls::x509::X509;
    let Some(host) = url.host_str() else { return false };
    let key = format!("{host}:{}", url.port_or_known_default().unwrap_or(443));
    {
        let Ok(mut tried) = CHAIN_REPAIR_TRIED.lock() else { return false };
        if tried.contains(&key) || tried.len() >= 4096 {
            return false;
        }
        tried.push(key);
    }
    // Only to read the certificate the server presents: no cookies, no body, nothing but HEAD /.
    // Same handshake as the page's requests, so the origin sees no other ClientHello.
    let mut builder = wreq::Client::builder()
        .emulation(emulation(platform, family))
        .tls_cert_verification(false)
        .tls_info(true)
        .timeout(Duration::from_secs(10))
        .dns_resolver(Arc::new(SsrfGuardResolver::new(allow_private_network)))
        .redirect(wreq::redirect::Policy::none());
    if let Some(proxy) = proxy_url.and_then(|proxy| crate::client::stealth_proxy(proxy).ok()) {
        builder = builder.proxy(proxy);
    }
    let Ok(probe) = builder.build() else { return false };
    let mut origin = url.clone();
    origin.set_path("/");
    origin.set_query(None);
    origin.set_fragment(None);
    let leaf = match probe.head(origin.as_str()).send().await {
        Ok(response) => response.extensions().get::<wreq::tls::TlsInfo>().and_then(|info| info.peer_certificate().map(<[u8]>::to_vec)),
        Err(_) => None,
    };
    let Some(mut child) = leaf.and_then(|der| X509::from_der(&der).ok()) else { return false };
    let mut added = false;
    for _ in 0..3 {
        let Some(issuer_url) = child.to_der().ok().and_then(|der| ca_issuers_url(&der)) else { break };
        if validate_url(&issuer_url, allow_private_network).is_err() {
            break;
        }
        let Ok(response) = probe.get(issuer_url.as_str()).send().await else { break };
        let Ok(body) = read_wreq_body_limited(response, &issuer_url, 64 * 1024).await else { break };
        let Some(parent) = X509::from_der(&body).ok().or_else(|| X509::from_pem(&body).ok()) else { break };
        let signed_child = parent.public_key().ok().is_some_and(|key| child.verify(&key).unwrap_or(false));
        let self_signed = parent.issued(&parent).is_ok();
        if !signed_child || self_signed {
            break;
        }
        let Ok(der) = parent.to_der() else { break };
        if let Ok(mut list) = FETCHED_INTERMEDIATES.lock() {
            if !list.contains(&der) && list.len() < 256 {
                list.push(der);
                added = true;
            }
        }
        child = parent;
    }
    added
}

/// rbrowser: the handshake, HTTP/2 settings and default headers of a browser.
#[cfg(feature = "stealth")]
fn emulation(platform: StealthPlatform, family: BrowserFamily) -> wreq_util::Emulation {
    wreq_util::Emulation::builder()
        .profile(match family {
            BrowserFamily::Chrome => wreq_util::Profile::Chrome145,
            BrowserFamily::Edge => wreq_util::Profile::Edge148,
            BrowserFamily::Firefox => wreq_util::Profile::Firefox151,
        })
        .platform(platform.wreq())
        .build()
}

#[cfg(feature = "stealth")]
pub struct StealthHttpClient {
    client: Result<wreq::Client, ObscuraNetError>,
    /// rbrowser: `client` rebuilt with intermediates fetched for a server's incomplete chain, and
    /// how many fetched intermediates the current client (rebuilt or not) was built with.
    rebuilt: std::sync::Mutex<(Option<wreq::Client>, usize)>,
    proxy_url: Option<String>,
    allow_private_network: bool,
    /// Lets `fetch_file_url` read local files. Off by default.
    pub allow_file_access: bool,
    pub block_trackers: bool,
    pub cookie_jar: Arc<CookieJar>,
    pub extra_headers: RwLock<HashMap<String, String>>,
    pub in_flight: Arc<std::sync::atomic::AtomicU32>,
    platform: StealthPlatform,
    family: BrowserFamily,
    user_agent: Option<String>,
    user_agent_hints: Option<(String, String)>,
}

/// Scripted fetch exposes these headers before consuming the bounded body.
#[cfg(feature = "stealth")]
pub struct StealthResponseHeaders {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: futures_util::future::BoxFuture<'static, Result<Vec<u8>, ObscuraNetError>>,
    /// rbrowser: lets `Response.body` take the chunks of `body` as they arrive.
    pub stream: crate::client::BodyStreamSlot,
}

#[cfg(feature = "stealth")]
impl StealthHttpClient {
    pub fn new(cookie_jar: Arc<CookieJar>) -> Self {
        Self::with_proxy(cookie_jar, None, false)
    }

    /// As [`Self::with_proxy_and_platform`] with the default (Windows) identity.
    pub fn with_proxy(
        cookie_jar: Arc<CookieJar>,
        proxy_url: Option<&str>,
        allow_private_network: bool,
    ) -> Self {
        Self::with_proxy_and_platform(
            cookie_jar,
            proxy_url,
            allow_private_network,
            StealthPlatform::default(),
        )
    }

    /// Builds the client with the Chrome145 emulation of `platform`.
    pub fn with_proxy_and_platform(
        cookie_jar: Arc<CookieJar>,
        proxy_url: Option<&str>,
        allow_private_network: bool,
        platform: StealthPlatform,
    ) -> Self {
        let generation = fetched_generation();
        Self {
            client: Self::build_client(proxy_url, allow_private_network, platform, BrowserFamily::Chrome),
            rebuilt: std::sync::Mutex::new((None, generation)),
            proxy_url: proxy_url.map(str::to_owned),
            allow_private_network,
            allow_file_access: false,
            block_trackers: tracker_blocking_enabled(
                std::env::var("OBSCURA_BLOCK_TRACKERS").ok().as_deref(),
            ),
            cookie_jar,
            extra_headers: RwLock::new(HashMap::new()),
            in_flight: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            platform,
            family: crate::BrowserFamily::Chrome,
            user_agent: None,
            user_agent_hints: None,
        }
    }

    fn build_client(
        proxy_url: Option<&str>,
        allow_private_network: bool,
        platform: StealthPlatform,
        family: BrowserFamily,
    ) -> Result<wreq::Client, ObscuraNetError> {
        let proxy = proxy_url.map(crate::client::stealth_proxy).transpose()?;
        let mut builder = wreq::Client::builder()
            .emulation(emulation(platform, family))
            // Read a folded header line (obs-fold) as Chrome does instead of
            // failing the response. Set after `emulation()`, which overwrites
            // `http1_options`; the Chrome profile leaves them unset.
            .http1_options(
                wreq::http1::Http1Options::builder()
                    .allow_obsolete_multiline_headers_in_responses(true)
                    .build(),
            )
            .timeout(Duration::from_secs(30))
            // SSRF guard: reject hostnames that resolve to a private/loopback
            // IP. Use the same opt-in as the `validate_url` calls below so
            // `--allow-private-network` reaches this transport (#793); the
            // resolver still honours OBSCURA_ALLOW_PRIVATE_NETWORK on its own.
            .dns_resolver(Arc::new(SsrfGuardResolver::new(allow_private_network)))
            .redirect(wreq::redirect::Policy::none());

        // Honor SSL_CERT_FILE / SSL_CERT_DIR in the stealth client too (measured against a Brazilian
        // government portal behind an ICP-Brasil intermediate). `tls_cert_store`, not `tls_options`:
        // `emulation()` overwrites `tls_options` wholesale, which would discard the Chrome fingerprint.
        // rbrowser: the store is always set, see `stealth_cert_store`.
        match stealth_cert_store(&[]) {
            Ok(store) => builder = builder.tls_cert_store(store),
            Err(error) => tracing::warn!(%error, "certificate store failed to build; continuing with the default roots"),
        }

        if let Some(proxy) = proxy {
            builder = builder.proxy(proxy);
        }

        builder
            .build()
            .map_err(|err| ObscuraNetError::Network(format!("failed to build wreq stealth client: {err}")))
    }

    pub(crate) fn client(&self) -> Result<wreq::Client, ObscuraNetError> {
        if let Some(client) = self.rebuilt.lock().ok().and_then(|rebuilt| rebuilt.0.clone()) {
            return Ok(client);
        }
        self.client.clone()
    }

    fn generation(&self) -> usize {
        self.rebuilt.lock().map(|rebuilt| rebuilt.1).unwrap_or(0)
    }

    /// rbrowser: fetches the intermediates `url`'s server left out and rebuilds the client with them.
    /// False if there is nothing new to retry with. `sent_with`: the generation the failed request had.
    async fn repair_chain(&self, url: &Url, sent_with: usize) -> Result<bool, ObscuraNetError> {
        // One repair at a time: a request that failed while another repaired the chain,
        // or a client built before that, retries with what was fetched meanwhile.
        let _repair = CHAIN_REPAIR_LOCK.lock().await;
        if fetched_generation() <= sent_with {
            let proxy = self.proxy_url.clone();
            let (task_url, allow, platform, family) = (url.clone(), self.allow_private_network, self.platform, self.family);
            let added = crate::client::on_net_runtime(async move {
                fetch_missing_intermediates(&task_url, proxy.as_deref(), allow, platform, family).await
            }).await.unwrap_or(false);
            if !added {
                return Ok(false);
            }
        }
        if self.generation() < fetched_generation() {
            let generation = fetched_generation();
            let rebuilt = Self::build_client(self.proxy_url.as_deref(), self.allow_private_network, self.platform, self.family)?;
            if let Ok(mut slot) = self.rebuilt.lock() {
                *slot = (Some(rebuilt), generation);
            }
        }
        Ok(true)
    }

    /// rbrowser: a WebSocket handshake with the chain repair of [`Self::send`].
    pub(crate) async fn send_websocket(
        &self, url: &Url, build: impl Fn(&wreq::Client) -> wreq::ws::WebSocketRequestBuilder,
    ) -> Result<wreq::ws::WebSocketResponse, ObscuraNetError> {
        let sent_with = self.generation();
        let result = match build(&self.client()?).send().await {
            Err(error) if is_unknown_issuer(&error) => {
                let mut origin = url.clone();
                let _ = origin.set_scheme("https"); // the repair probes the server with a HEAD request
                if !self.repair_chain(&origin, sent_with).await? {
                    return Err(ObscuraNetError::Network(error.to_string()));
                }
                build(&self.client()?).send().await
            }
            result => result,
        };
        result.map_err(|error| ObscuraNetError::Network(error.to_string()))
    }

    /// Sends on the network runtime. A handshake that fails for want of an issuer is retried
    /// once after fetching the intermediates the server left out (see
    /// [`fetch_missing_intermediates`]), on a client rebuilt with them.
    async fn send(&self, request: wreq::RequestBuilder, url: &Url, retry_reset: bool)
        -> Result<wreq::Response, ObscuraNetError>
    {
        let copy = request.try_clone();
        let sent_with = self.generation();
        match send_on_net_runtime(request, url, retry_reset).await? {
            Err(error) if is_unknown_issuer(&error) => {
                let Some(copy) = copy else { return Err(request_error(url, &error)) };
                if !self.repair_chain(url, sent_with).await? {
                    return Err(request_error(url, &error));
                }
                let client = self.client()?;
                let (_, request) = copy.build_split();
                let request = request.map_err(|e| request_error(url, &e))?;
                crate::client::on_net_runtime(async move { client.execute(request).await })
                    .await
                    .map_err(|e| ObscuraNetError::Network(format!("request task failed: {e}")))?
                    .map_err(|e| request_error(url, &e))
            }
            result => result.map_err(|e| request_error(url, &e)),
        }
    }

    /// The OS family the emulation profile claims.
    pub fn platform(&self) -> StealthPlatform {
        self.platform
    }

    /// Overrides the emulation's User-Agent for every request (`--user-agent`),
    /// with `sec-ch-ua`/`sec-ch-ua-platform` derived from it. `None` keeps the
    /// Chrome145 emulation UA and hints of the chosen platform untouched.
    /// rbrowser: an Edge or Firefox User-Agent also gets that browser's handshake.
    pub fn with_user_agent(mut self, user_agent: Option<String>) -> Self {
        let family = user_agent.as_deref().map_or(BrowserFamily::Chrome, BrowserFamily::from_user_agent);
        if family != self.family {
            self.family = family;
            self.rebuilt = std::sync::Mutex::new((None, fetched_generation()));
            self.client = Self::build_client(self.proxy_url.as_deref(), self.allow_private_network, self.platform, family);
        }
        self.user_agent_hints = user_agent.as_deref().and_then(client_hints);
        self.user_agent = user_agent;
        self
    }

    /// Browser-generated requests use the same identity as navigation.
    pub async fn user_agent(&self) -> String {
        self.extra_headers.read().await.iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("user-agent"))
            .map(|(_, value)| value.as_str())
            .or(self.user_agent.as_deref())
            .unwrap_or(self.platform.user_agent()).to_string()
    }

    pub async fn fetch(&self, url: &Url) -> Result<Response, ObscuraNetError> {
        self.fetch_with_callbacks(url, None).await
    }

    pub async fn fetch_with_callbacks(
        &self,
        url: &Url,
        callbacks: Option<&CallbackRegistry>,
    ) -> Result<Response, ObscuraNetError> {
        self.fetch_with_profile(url, ResourceRequest::navigation(), callbacks)
            .await
    }

    pub async fn fetch_resource_with_callbacks(
        &self,
        url: &Url,
        request: ResourceRequest,
        callbacks: Option<&CallbackRegistry>,
    ) -> Result<Response, ObscuraNetError> {
        self.fetch_with_profile(url, request, callbacks).await
    }

    /// Continue an intercepted subresource with request-local overrides.
    pub async fn fetch_resource_request_with_callbacks(
        &self, url: &Url, request: ResourceRequest, method: &str,
        body: Option<Vec<u8>>, headers: Option<HashMap<String, String>>,
        callbacks: Option<&CallbackRegistry>,
    ) -> Result<Response, ObscuraNetError> {
        self.fetch_request(url, request, callbacks, method, body, headers).await
    }

    async fn fetch_with_profile(
        &self,
        url: &Url,
        request: ResourceRequest,
        callbacks: Option<&CallbackRegistry>,
    ) -> Result<Response, ObscuraNetError> {
        self.fetch_request(url, request, callbacks, "GET", None, None).await
    }

    /// Continue a navigation without changing another page's headers or pool.
    pub async fn fetch_navigation_request(
        &self, url: &Url, method: &str, body: Option<Vec<u8>>,
        headers: Option<HashMap<String, String>>, callbacks: Option<&CallbackRegistry>,
    ) -> Result<Response, ObscuraNetError> {
        self.fetch_navigation_request_from_document(url, method, body, headers, None, callbacks).await
    }

    /// Fetch a navigation with an optional owning document, retaining it across redirects.
    pub async fn fetch_navigation_request_from_document(
        &self, url: &Url, method: &str, body: Option<Vec<u8>>,
        headers: Option<HashMap<String, String>>, initiator: Option<&Url>,
        callbacks: Option<&CallbackRegistry>,
    ) -> Result<Response, ObscuraNetError> {
        let request = initiator.map(ResourceRequest::navigation_from_document)
            .unwrap_or_else(ResourceRequest::navigation);
        self.fetch_request(url, request, callbacks, method, body, headers).await
    }

    async fn fetch_request(
        &self, url: &Url, request: ResourceRequest, callbacks: Option<&CallbackRegistry>,
        method: &str, mut body: Option<Vec<u8>>, mut request_headers: Option<HashMap<String, String>>,
    ) -> Result<Response, ObscuraNetError> {
        let mut method = wreq::Method::from_bytes(method.as_bytes())
            .map_err(|error| ObscuraNetError::Network(error.to_string()))?;
        validate_url(url, self.allow_private_network)?;
        validate_request_mode(&request, url)?;
        let document_request = crate::DocumentRequest::claim(request.resource_type);
        if url.scheme() == "file" {
            return fetch_file_url(url, request.max_response_bytes, self.allow_file_access).await;
        }

        let mut current_url = url.clone();

        if is_tracker_blocked(&current_url, self.block_trackers) {
            tracing::debug!("Blocked tracker: {}", current_url);
            return Ok(Response {
                status: 0,
                url: current_url,
                headers: HashMap::new(),
                body: Vec::new(),
                redirected_from: Vec::new(),
            });
        }

        let mut redirects = Vec::new();
        let mut redirect_tainted = false;
        let mut referrer = request.referrer.clone().or_else(|| request.initiator.clone());
        let mut request_callback_fired = false;

        // Follow up to 20 redirects (Fetch spec + the reqwest path): 0..=20 makes
        // 21 requests, so the 20th hop is followed and only the 21st fails.
        for _ in 0..=20 {
            validate_request_mode(&request, &current_url)?;
            let mut req = self.client()?.request(method.clone(), current_url.as_str());

            req = req
                .header("accept", self.family.accept(request.accept()))
                .header("sec-fetch-site", request_fetch_site(&request, &current_url, redirect_tainted))
                .header("sec-fetch-mode", request.mode.header_value())
                .header("sec-fetch-dest", request.destination());
            if request.mode == RequestMode::Navigate {
                req = req
                    .header("upgrade-insecure-requests", "1")
                    .header("sec-fetch-user", "?1");
            }
            let referer = request_referrer(referrer.as_ref(), &current_url);
            if let Some(referer) = &referer {
                req = req.header("referer", referer);
            }
            let request_origin = serialized_request_origin(&request, redirect_tainted);

            let cookie_header = if request.sends_credentials_to(&current_url) {
                self.cookie_jar.get_cookie_header_in_context(
                    &current_url,
                    same_site_context(
                        &request,
                        &current_url,
                        matches!(method, wreq::Method::GET | wreq::Method::HEAD),
                    ),
                )
            } else {
                String::new()
            };
            if !cookie_header.is_empty() {
                req = req.header("Cookie", &cookie_header);
            }

            let extra_headers = self.extra_headers.read().await;
            let supplied = request_headers.as_ref();
            let effective_headers = supplied.unwrap_or(&extra_headers);
            let header_ua = effective_headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("user-agent")).map(|(_, v)| v.as_str());
            if let Some(ua) = header_ua.or(self.user_agent.as_deref()) {
                let computed_hints = header_ua.and_then(client_hints);
                req = req.header("user-agent", ua);
                if let Some((sec_ch_ua, sec_ch_ua_platform)) = computed_hints.as_ref().or(self.user_agent_hints.as_ref()) {
                    if !effective_headers.keys().any(|name| name.eq_ignore_ascii_case("sec-ch-ua")) {
                        req = req.header("sec-ch-ua", sec_ch_ua.as_str());
                    }
                    if !effective_headers.keys().any(|name| name.eq_ignore_ascii_case("sec-ch-ua-platform")) {
                        req = req.header("sec-ch-ua-platform", sec_ch_ua_platform.as_str());
                    }
                }
            }
            // rbrowser: `header()` appends; a supplied header replaces the default of its name.
            req = req.headers(header_map(effective_headers.iter()
                .filter(|(k, _)| !k.eq_ignore_ascii_case("user-agent") && !k.eq_ignore_ascii_case("origin")))?);
            if let Some(origin) = request_origin_header(&request, &current_url, &request_origin, matches!(method, wreq::Method::GET | wreq::Method::HEAD)) {
                req = req.header("origin", origin);
            }

            let request_info = RequestInfo {
                url: current_url.clone(),
                method: method.to_string(),
                headers: effective_headers.clone(),
                resource_type: request.resource_type,
            };

            if let Some(bytes) = &body {
                if method == wreq::Method::POST && !effective_headers.keys().any(|name| name.eq_ignore_ascii_case("content-type")) {
                    req = req.header("content-type", "application/x-www-form-urlencoded");
                }
                req = req.body(bytes.clone());
            }
            drop(extra_headers);
            if !request_callback_fired {
                if let Some(callbacks) = callbacks {
                    callbacks.fire_request(&request_info).await;
                }
                request_callback_fired = true;
            }

            let in_flight = InFlightGuard::new(&self.in_flight);
            let resp = self.send(req, &current_url, method == wreq::Method::GET).await?;

            let status = resp.status();
            validate_wreq_cors_response(
                &request,
                &current_url,
                &request_origin,
                resp.headers(),
            )?;

            if request.sends_credentials_to(&current_url) {
                for val in resp.headers().get_all("set-cookie") {
                    self.cookie_jar.set_cookie(&crate::client::header_text(val.as_bytes()), &current_url);
                }
            }

            let mut response_headers: HashMap<String, String> = HashMap::new();
            for (k, v) in resp.headers().iter() {
                crate::client::merge_response_header(
                    &mut response_headers,
                    k.as_str().to_lowercase(),
                    crate::client::header_text(v.as_bytes()),
                );
            }

            if status.is_redirection() {
                if let Some(location) = resp.headers().get("location") {
                    let mut next_url = current_url.join(&crate::client::header_text(location.as_bytes())).map_err(|e| {
                        ObscuraNetError::Network(format!("Invalid redirect URL: {}", e))
                    })?;
                    // rbrowser: a redirect keeps the fragment unless it brings its own.
                    if next_url.fragment().is_none() {
                        next_url.set_fragment(current_url.fragment());
                    }
                    validate_url(&next_url, self.allow_private_network)?;
                    validate_request_mode(&request, &next_url)?;
                    referrer = referer.as_deref().map(Url::parse).transpose()
                        .map_err(|error| ObscuraNetError::Network(format!("Invalid redirect referrer: {error}")))?;
                    redirect_tainted |=
                        redirect_taints_origin(&request, &current_url, &next_url);
                    if next_url.origin() != current_url.origin() {
                        if let Some(headers) = request_headers.as_mut() {
                            // rbrowser: the same credentials as a scripted fetch drops.
                            headers.retain(|name, _| !matches!(name.to_ascii_lowercase().as_str(),
                                "authorization" | "proxy-authorization" | "cookie"));
                        }
                    }
                    redirects.push(current_url.clone());
                    current_url = next_url;
                    if (status.as_u16() == 303 && method != wreq::Method::GET && method != wreq::Method::HEAD)
                        || (matches!(status.as_u16(), 301 | 302) && method == wreq::Method::POST) {
                        method = wreq::Method::GET; body = None;
                        if let Some(headers) = request_headers.as_mut() {
                            headers.retain(|name, _| !matches!(name.to_ascii_lowercase().as_str(),
                                "content-type" | "content-encoding" | "content-language" | "content-location" | "content-length"));
                        }
                    }
                    continue;
                }
            }

            let response = Response {
                url: current_url,
                status: status.as_u16(),
                headers: response_headers,
                body: Vec::new(),
                redirected_from: redirects,
            };
            let mut captured = document_request.response(response, method.as_str(), referer.as_deref().unwrap_or(""));
            // rbrowser: read on the network runtime, appended here (see read_body_on_net_runtime).
            let read = {
                let response = captured.get_mut();
                let (url, limit) = (response.url.clone(), request.max_response_bytes);
                crate::client::read_body_on_net_runtime(&mut response.body, move |mut sink| async move {
                    read_wreq_body_into(resp, &url, limit, &mut sink).await
                })
                .await
            };
            if let Err(failure) = read {
                captured.failed(failure.timeout);
                return Err(failure.error);
            }
            captured.complete();
            drop(in_flight);
            if let Some(callbacks) = callbacks {
                callbacks.fire_response(&request_info, captured.get()).await;
            }
            return Ok(captured.finish());
        }

        Err(ObscuraNetError::TooManyRedirects(url.to_string()))
    }

    /// One request with no redirect following, for scripted fetch()/XHR. The
    /// caller supplies the Fetch credentials decision for this redirect hop,
    /// while this method preserves the Chrome transport fingerprint.
    pub async fn send_single(
        &self,
        method: &str,
        url: &Url,
        headers: &HashMap<String, String>,
        body: &[u8],
        send_cookies: bool,
        store_cookies: bool,
    ) -> Result<Response, ObscuraNetError> {
        self.send_single_with_context(
            method,
            url,
            headers,
            body,
            send_cookies.then_some(SameSiteContext::SameSite),
            store_cookies,
        )
        .await
    }

    /// One request with an explicit cookie site context. Scripted fetch/XHR
    /// uses this so Strict and Lax cookies cannot leak cross-site.
    pub async fn send_single_with_context(
        &self,
        method: &str,
        url: &Url,
        headers: &HashMap<String, String>,
        body: &[u8],
        cookie_context: Option<SameSiteContext>,
        store_cookies: bool,
    ) -> Result<Response, ObscuraNetError> {
        let response = self.send_single_headers_with_context(
            method, url, headers, body, cookie_context, store_cookies, 64 * 1024 * 1024,
        ).await?;
        Ok(Response {
            url: url.clone(), status: response.status, headers: response.headers,
            body: response.body.await?, redirected_from: Vec::new(),
        })
    }

    /// Preserve request policy and cookie handling while deferring body reads.
    pub async fn send_single_headers_with_context(
        &self,
        method: &str,
        url: &Url,
        headers: &HashMap<String, String>,
        body: &[u8],
        cookie_context: Option<SameSiteContext>,
        store_cookies: bool,
        max_body_bytes: usize,
    ) -> Result<StealthResponseHeaders, ObscuraNetError> {
        if is_tracker_blocked(url, self.block_trackers) {
            tracing::debug!("Blocked tracker: {}", url);
            return Ok(StealthResponseHeaders {
                status: 0,
                headers: HashMap::new(),
                body: Box::pin(async { Ok(Vec::new()) }),
                stream: Arc::new(std::sync::Mutex::new(crate::client::BodyStream { done: true, ..Default::default() })),
            });
        }

        let req_method = method
            .parse::<wreq::Method>()
            .map_err(|e| ObscuraNetError::Network(format!("invalid method '{}': {}", method, e)))?;
        let mut req = self.client()?.request(req_method, url.as_str());

        if let Some(context) = cookie_context {
            let cookie_header = self.cookie_jar.get_cookie_header_in_context(url, context);
            if !cookie_header.is_empty() {
                req = req.header("cookie", &cookie_header);
            }
        }
        let extra_headers = self.extra_headers.read().await;
        let header_ua = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("user-agent")).map(|(_, v)| v.as_str())
            .or_else(|| extra_headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("user-agent")).map(|(_, v)| v.as_str()));
        if let Some(ua) = header_ua.or(self.user_agent.as_deref()) {
            let computed_hints = header_ua.and_then(client_hints);
            req = req.header("user-agent", ua);
            if let Some((sec_ch_ua, sec_ch_ua_platform)) = computed_hints.as_ref().or(self.user_agent_hints.as_ref()) {
                if !headers.keys().chain(extra_headers.keys()).any(|name| name.eq_ignore_ascii_case("sec-ch-ua")) {
                    req = req.header("sec-ch-ua", sec_ch_ua.as_str());
                }
                if !headers.keys().chain(extra_headers.keys()).any(|name| name.eq_ignore_ascii_case("sec-ch-ua-platform")) {
                    req = req.header("sec-ch-ua-platform", sec_ch_ua_platform.as_str());
                }
            }
        }
        // rbrowser: `header()` appends; the request's own headers replace the extra ones, and both the defaults.
        for supplied in [&*extra_headers, headers] {
            req = req.headers(header_map(supplied.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("user-agent")))?);
        }
        if let Some((_, accept)) = headers.iter().find(|(k, v)| k.eq_ignore_ascii_case("accept") && self.family.accept(v) != v.as_str()) {
            req = req.headers(header_map([(&"accept".to_string(), &self.family.accept(accept).to_string())].into_iter())?);
        }
        drop(extra_headers);
        if !body.is_empty() {
            req = req.body(body.to_vec());
        }

        let in_flight = InFlightGuard::new(&self.in_flight);
        // rbrowser: the client's 30 s include the body, which cut off streamed answers and long
        // downloads. Here they bound the wait for the headers; internal loads bound the body themselves.
        let req = req.timeout(Duration::from_secs(24 * 60 * 60));
        let resp = tokio::time::timeout(Duration::from_secs(30), self.send(req, url, false)).await
            .map_err(|_| ObscuraNetError::Network(format!("{url}: operation timed out")))??;

        let status = resp.status();
        if store_cookies {
            for val in resp.headers().get_all("set-cookie") {
                self.cookie_jar.set_cookie(&crate::client::header_text(val.as_bytes()), url);
            }
        }
        // rbrowser: repeated header lines combine, as for documents; the last one used to win.
        let mut response_headers = HashMap::new();
        for (k, v) in resp.headers() {
            crate::client::merge_response_header(
                &mut response_headers, k.as_str().to_lowercase(), crate::client::header_text(v.as_bytes()),
            );
        }
        let body_url = url.clone();
        let stream = crate::client::BodyStreamSlot::default();
        let sink = crate::client::StreamingSink(stream.clone());
        Ok(StealthResponseHeaders {
            status: status.as_u16(),
            headers: response_headers,
            stream,
            body: Box::pin(async move {
                let _in_flight = in_flight;
                // rbrowser: read on the network runtime, as the rustls path does. Polled from
                // the page thread, an HTTP/1.1 body advances one chunk per wake-up of that thread,
                // so a streamed video segment arrived at ~16 KB/s while layout or script ran.
                crate::client::on_net_runtime(async move {
                    let mut sink = sink;
                    read_wreq_body_into(resp, &body_url, max_body_bytes, &mut sink).await.map_err(|failure| failure.error)?;
                    Ok(sink.take_kept())
                })
                    .await
                    .map_err(|e| ObscuraNetError::Network(format!("body task failed: {e}")))?
            }),
        })
    }

    pub async fn set_extra_headers(&self, headers: HashMap<String, String>) {
        *self.extra_headers.write().await = headers;
    }

    pub fn active_requests(&self) -> u32 {
        self.in_flight.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn is_network_idle(&self) -> bool {
        self.active_requests() == 0
    }
}

#[cfg(all(test, feature = "stealth"))]
mod tests {
    /// Roots the chain repair tests trust, in place of SSL_CERT_FILE (process-wide).
    use super::{ca_issuers_url, FETCHED_INTERMEDIATES};

    pub(super) static TEST_ROOTS: std::sync::Mutex<Vec<Vec<u8>>> = std::sync::Mutex::new(Vec::new());

    fn ca(issuer: Option<(&rcgen::Certificate, &rcgen::KeyPair)>) -> (rcgen::Certificate, rcgen::KeyPair) {
        let key = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        params.distinguished_name.push(rcgen::DnType::CommonName, format!("test ca {}", rand_suffix()));
        let cert = match issuer {
            Some((cert, issuer_key)) => params.signed_by(&key, cert, issuer_key).unwrap(),
            None => params.self_signed(&key).unwrap(),
        };
        (cert, key)
    }

    fn rand_suffix() -> u64 {
        use std::hash::{BuildHasher, Hasher};
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u8(0);
        hasher.finish()
    }

    /// An HTTPS server on 127.0.0.1 that sends only its leaf, whose caIssuers URL points at a
    /// plain HTTP server handing out `issuer_der`. Returns the HTTPS URL.
    async fn incomplete_chain_server(issuer: (&rcgen::Certificate, &rcgen::KeyPair), issuer_der: Vec<u8>) -> Url {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let aia = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let aia_url = format!("http://127.0.0.1:{}/ca.der", aia.local_addr().unwrap().port());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = aia.accept().await {
                let _ = stream.read(&mut [0u8; 4096]).await;
                let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", issuer_der.len());
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&issuer_der).await;
            }
        });
        let url = aia_url.as_bytes();
        let mut access = vec![0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x02, 0x86, url.len() as u8];
        access.extend_from_slice(url);
        let mut description = vec![0x30, access.len() as u8];
        description.extend(access);
        let mut extension = vec![0x30, description.len() as u8];
        extension.extend(description);
        let key = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap();
        params.custom_extensions.push(rcgen::CustomExtension::from_oid_content(&[1, 3, 6, 1, 5, 5, 7, 1, 1], extension));
        let leaf = params.signed_by(&key, issuer.0, issuer.1).unwrap();
        let config = tokio_rustls::rustls::ServerConfig::builder().with_no_client_auth()
            .with_single_cert(vec![leaf.der().clone()], tokio_rustls::rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()))
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(stream).await else { return };
                    let _ = tls.read(&mut [0u8; 4096]).await;
                    let _ = tls.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok").await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        Url::parse(&format!("https://127.0.0.1:{port}/page")).unwrap()
    }

    #[test]
    fn ca_issuers_url_is_read_from_the_aia_extension() {
        let mut der = vec![0x30, 0x00, 0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01, 0x86, 0x0e];
        der.extend_from_slice(b"http://ocsp.x/");
        der.extend_from_slice(&[0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x02, 0x86, 0x0f]);
        der.extend_from_slice(b"http://ca.x/i.c");
        assert_eq!(ca_issuers_url(&der).unwrap().as_str(), "http://ca.x/i.c");
        assert!(ca_issuers_url(&der[..30]).is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stealth_completes_a_chain_whose_intermediate_the_server_left_out() {
        let root = ca(None);
        let intermediate = ca(Some((&root.0, &root.1)));
        TEST_ROOTS.lock().unwrap().push(root.0.der().to_vec());
        let url = incomplete_chain_server((&intermediate.0, &intermediate.1), intermediate.0.der().to_vec()).await;
        let client = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true);
        let response = client.fetch(&url).await.expect("chain completed from the caIssuers URL");
        assert_eq!(response.body, b"ok");
        // Later requests use the rebuilt client and need no repair.
        assert_eq!(client.fetch(&url).await.unwrap().body, b"ok");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stealth_chain_repair_serves_concurrent_requests_and_older_clients() {
        let root = ca(None);
        let intermediate = ca(Some((&root.0, &root.1)));
        TEST_ROOTS.lock().unwrap().push(root.0.der().to_vec());
        let url = incomplete_chain_server((&intermediate.0, &intermediate.1), intermediate.0.der().to_vec()).await;
        let older = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true);
        let client = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true);
        let results = futures_util::future::join_all((0..5).map(|_| client.fetch(&url))).await;
        for result in results {
            assert_eq!(result.expect("every concurrent request completes the chain").body, b"ok");
        }
        assert_eq!(older.fetch(&url).await.expect("a client built before the repair").body, b"ok");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stealth_chain_repair_never_trusts_what_it_fetched() {
        // An intermediate under an untrusted root is only a candidate issuer, not an anchor.
        let root = ca(None);
        let intermediate = ca(Some((&root.0, &root.1)));
        let url = incomplete_chain_server((&intermediate.0, &intermediate.1), intermediate.0.der().to_vec()).await;
        let client = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true);
        assert!(client.fetch(&url).await.is_err(), "untrusted root behind a fetched intermediate");
        // A self-signed certificate behind the caIssuers URL is never added.
        let rogue = ca(None);
        let url = incomplete_chain_server((&rogue.0, &rogue.1), rogue.0.der().to_vec()).await;
        assert!(client.fetch(&url).await.is_err(), "self-signed issuer from the caIssuers URL");
        assert!(!FETCHED_INTERMEDIATES.lock().unwrap().contains(&rogue.0.der().to_vec()));
    }
    use std::io::{Read, Write};
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use url::Url;

    use super::{
        StealthHttpClient, is_tracker_blocked, send_get_with_connection_reset_retry,
        tracker_blocking_enabled,
    };
    use crate::client::{ObscuraNetError, SsrfGuardResolver};
    use crate::cookies::CookieJar;
    use crate::stealth_platform::StealthPlatform;
    use wreq::dns::{Name, Resolve};

    #[tokio::test]
    async fn stealth_typed_dns_policy_refusals_survive_transport_wrapping() {
        struct Resolver(bool);
        impl Resolve for Resolver {
            fn resolve(&self, _: Name) -> wreq::dns::Resolving {
                let blocked = self.0;
                Box::pin(async move {
                    let error = if blocked {
                        ObscuraNetError::Blocked("test resolver denied the destination".into())
                    } else {
                        ObscuraNetError::Network("SSRF blocked: untrusted error text".into())
                    };
                    Err(error.into())
                })
            }
        }
        for blocked in [true, false] {
            let mut client = StealthHttpClient::new(Arc::new(CookieJar::new()));
            client.client = Ok(wreq::Client::builder().no_proxy()
                .dns_resolver(Arc::new(Resolver(blocked))).build().unwrap());
            let error = client.fetch(&Url::parse("http://policy.example.test/").unwrap()).await.unwrap_err();
            assert_eq!(matches!(error, ObscuraNetError::Blocked(_)), blocked, "{error}");
        }
    }

    #[tokio::test]
    async fn stealth_user_agent_override_has_consistent_wire_hints_for_navigation_and_script_fetch() {
        let agents = [
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36",
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36",
        ];
        let hints = [
            "\"Not_A Brand\";v=\"8\", \"Chromium\";v=\"120\", \"Google Chrome\";v=\"120\"",
            "\"Chromium\";v=\"130\", \"Google Chrome\";v=\"130\", \"Not?A_Brand\";v=\"99\"",
            "\"Chromium\";v=\"140\", \"Not=A?Brand\";v=\"24\", \"Google Chrome\";v=\"140\"",
        ];
        let platforms = ["\"Windows\"", "\"macOS\"", "\"Linux\""];
        for scripted in [false, true] {
            for override_mode in 0..if scripted { 3 } else { 2 } {
                let extra = override_mode > 0;
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let url = Url::parse(&format!("http://{}/",listener.local_addr().unwrap())).unwrap();
                let server = std::thread::spawn(move || {
                    let (mut socket,_) = listener.accept().unwrap();
                    let mut request=Vec::new();let mut bytes=[0;4096];
                    while !request.windows(4).any(|part|part==b"\r\n\r\n") {
                        let n=Read::read(&mut socket,&mut bytes).unwrap();assert!(n>0);request.extend_from_slice(&bytes[..n]);
                    }
                    Write::write_all(&mut socket,b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
                    String::from_utf8(request).unwrap()
                });
                let client=StealthHttpClient::with_proxy(Arc::new(CookieJar::new()),None,true).with_user_agent(Some(agents[0].into()));
                if extra {client.extra_headers.write().await.insert("user-agent".into(),agents[1].into());}
                let request_headers = if override_mode == 2 { [("User-Agent".into(), agents[2].into())].into() } else { std::collections::HashMap::new() };
                let response=if scripted {client.send_single("GET",&url,&request_headers,&[],true,true).await.unwrap()}
                    else {client.fetch(&url).await.unwrap()};
                assert_eq!(response.status,200);
                let wire=server.join().unwrap();
                for (name, expected) in [
                    ("user-agent", agents[override_mode]),
                    ("sec-ch-ua", hints[override_mode]),
                    ("sec-ch-ua-platform", platforms[override_mode]),
                ] {
                    let values = wire.lines().filter_map(|line| line.split_once(':'))
                        .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                        .map(|(_, value)| value.trim()).collect::<Vec<_>>();
                    assert_eq!(values, vec![expected], "{name}: scripted={scripted}, override={override_mode}: {wire}");
                }
            }
        }
    }

    /// rbrowser: the vendored profiles hold the headers real browsers send.
    #[test]
    fn client_hints_match_real_browsers() {
        let real = include_str!("../../../vendor/wreq-util/src/emulate/profile/chrome.rs");
        for major in 140..=148 {
            for (brand, suffix) in [("Google Chrome", String::new()), ("Microsoft Edge", format!(" Edg/{major}.0.0.0"))] {
                let ua = format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36{suffix}");
                let (hint, platform) = crate::client::client_hints(&ua).unwrap();
                assert!(hint.contains(brand), "{major}: {hint}");
                // The table's older Edge rows are not what Edge sent (one lacks its closing quote).
                assert!(brand == "Microsoft Edge" && major < 147 || real.contains(&format!("r#\"{hint}\"#")), "{major}: {hint}");
                assert_eq!(platform, "\"Windows\"");
            }
        }
    }

    #[tokio::test]
    async fn edge_and_firefox_user_agents_get_that_browsers_headers() {
        let edge = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36 Edg/148.0.0.0";
        let firefox = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:151.0) Gecko/20100101 Firefox/151.0";
        for (ua, scripted) in [(edge, false), (edge, true), (firefox, false), (firefox, true)] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut bytes = [0; 4096];
                while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                    let n = Read::read(&mut socket, &mut bytes).unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&bytes[..n]);
                }
                Write::write_all(&mut socket, b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
                String::from_utf8(request).unwrap()
            });
            let client = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true).with_user_agent(Some(ua.into()));
            // What a page's iframe load passes on (ops.rs page_fetch_metadata).
            let accept = [("accept".to_string(), crate::stealth_platform::CHROME_ACCEPT_DOCUMENT.to_string())].into();
            if scripted { client.send_single("GET", &url, &accept, &[], true, true).await.unwrap(); } else { client.fetch(&url).await.unwrap(); }
            let wire = server.join().unwrap();
            let values = |name: &str| wire.lines().filter_map(|line| line.split_once(": "))
                .filter(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.to_string()).collect::<Vec<_>>();
            assert_eq!(values("user-agent"), [ua], "{wire}");
            assert_eq!(values("accept").len(), 1, "{wire}");
            let firefox = ua == firefox;
            assert_eq!(values("accept")[0].contains("signed-exchange"), !firefox, "{wire}");
            assert_eq!(values("accept-language"), [if firefox { "en-US,en;q=0.5" } else { "en-US,en;q=0.9" }], "{wire}");
            assert_eq!(wire.to_ascii_lowercase().contains("sec-ch-ua"), !firefox, "{wire}");
            assert_eq!(wire.contains("Microsoft Edge"), !firefox, "{wire}");
        }
    }

    #[tokio::test]
    async fn stealth_explicit_client_hints_override_generated_values() {
        for scripted in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut bytes = [0; 4096];
                while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                    let n = Read::read(&mut socket, &mut bytes).unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&bytes[..n]);
                }
                Write::write_all(&mut socket, b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
                String::from_utf8(request).unwrap()
            });
            let client = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true)
                .with_user_agent(Some("Mozilla/5.0 Chrome/120.0.0.0".into()));
            client.extra_headers.write().await.extend([
                ("sec-ch-ua".into(), "\"Custom\";v=\"1\"".into()),
                ("sec-ch-ua-platform".into(), "\"Custom OS\"".into()),
            ]);
            let request_headers = if scripted { [
                ("Sec-CH-UA".into(), "\"Request\";v=\"2\"".into()),
                ("Sec-CH-UA-Platform".into(), "\"Request OS\"".into()),
            ].into() } else { std::collections::HashMap::new() };
            let status = if scripted {
                client.send_single("GET", &url, &request_headers, &[], true, true).await.unwrap().status
            } else {
                client.fetch(&url).await.unwrap().status
            };
            assert_eq!(status, 200);
            let wire = server.join().unwrap();
            for (name, expected) in [
                ("sec-ch-ua", if scripted { "\"Request\";v=\"2\"" } else { "\"Custom\";v=\"1\"" }),
                ("sec-ch-ua-platform", if scripted { "\"Request OS\"" } else { "\"Custom OS\"" }),
            ] {
                let values = wire.lines().filter_map(|line| line.split_once(':'))
                    .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                    .map(|(_, value)| value.trim()).collect::<Vec<_>>();
                assert_eq!(values, vec![expected], "{name}: scripted={scripted}: {wire}");
            }
        }
    }

    // Mirrors client::ssrf_tests::resolver_blocks_hostname_that_resolves_to_loopback.
    // Both transports must agree: a host-string check alone cannot see that a
    // public name points inward, so the stealth client needs the same resolver.
    #[tokio::test]
    async fn stealth_resolver_blocks_hostname_that_resolves_to_loopback() {
        let resolver = SsrfGuardResolver::new(false);
        let res = resolver.resolve(Name::from("localtest.me")).await;
        assert!(res.is_err(), "localtest.me -> 127.0.0.1 must be blocked");
    }

    #[tokio::test]
    async fn stealth_resolver_does_not_block_public_host() {
        // Tolerate a no-network sandbox: only an actual SSRF rejection fails.
        let resolver = SsrfGuardResolver::new(false);
        match resolver.resolve(Name::from("example.com")).await {
            Ok(_) => {}
            Err(e) => assert!(
                !e.to_string().contains("SSRF blocked"),
                "example.com wrongly SSRF-blocked: {e}"
            ),
        }
    }

    const PLAIN_BODY: &str = "<!DOCTYPE html><html><body><p id=\"mark\">gzip ok</p></body></html>";

    #[test]
    fn tracker_blocking_environment_defaults_to_enabled() {
        for value in [
            None,
            Some(""),
            Some("1"),
            Some("true"),
            Some("yes"),
            Some("on"),
            Some("invalid"),
        ] {
            assert!(
                tracker_blocking_enabled(value),
                "{value:?} must leave tracker blocking enabled"
            );
        }
        for value in [
            Some("0"), Some("false"), Some(" NO "), Some("off"), Some(" FALSE "),
        ] {
            assert!(
                !tracker_blocking_enabled(value),
                "{value:?} must disable tracker blocking"
            );
        }
    }

    // The stealth transport delegates file:// to the shared loader, so it
    // inherits the same opt-in instead of reading local files unconditionally.
    #[tokio::test]
    async fn stealth_client_reads_file_urls_only_when_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("page.html");
        std::fs::write(&path, "local-secret").unwrap();
        let url = Url::from_file_path(&path).unwrap();

        let mut client = StealthHttpClient::new(Arc::new(CookieJar::new()));
        assert!(client.fetch(&url).await.is_err());
        client.allow_file_access = true;
        assert_eq!(client.fetch(&url).await.unwrap().body, b"local-secret");
    }

    #[test]
    fn tracker_blocking_respects_host_and_setting() {
        let url = Url::parse("https://www.google-analytics.com/collect").unwrap();

        assert!(is_tracker_blocked(&url, true));
        assert!(!is_tracker_blocked(&url, false));
        assert!(!is_tracker_blocked(
            &Url::parse("https://example.com/").unwrap(), true,
        ));
        assert!(!is_tracker_blocked(
            &Url::parse("file:///tmp/page.html").unwrap(), true,
        ));
    }

    #[test]
    fn tracker_blocking_constructor_reads_environment() {
        let client = StealthHttpClient::new(Arc::new(CookieJar::new()));
        let expected = tracker_blocking_enabled(
            std::env::var("OBSCURA_BLOCK_TRACKERS").ok().as_deref(),
        );
        assert_eq!(client.block_trackers, expected);
    }

    async fn assert_tracker_blocking_request(scripted: bool) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let mut client = StealthHttpClient::with_proxy(
            Arc::new(CookieJar::new()),
            Some(&proxy),
            true,
        );
        let url = Url::parse("http://www.google-analytics.com/collect").unwrap();
        let headers = std::collections::HashMap::new();

        client.block_trackers = true;
        let blocked = if scripted {
            client.send_single("GET", &url, &headers, &[], false, false)
                .await
        } else {
            client.fetch(&url).await
        }.expect("blocked tracker returns an empty response");
        assert_eq!(blocked.status, 0);
        assert!(blocked.body.is_empty());
        assert!(tokio::time::timeout(Duration::from_millis(50), listener.accept())
            .await.is_err());

        let server = tokio::spawn(async move {
            let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await.expect("request reaches local proxy").unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let mut buffer = [0u8; 1024];
                let count = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buffer))
                    .await.expect("request headers arrive").unwrap();
                assert_ne!(count, 0);
                request.extend_from_slice(&buffer[..count]);
            }
            assert!(String::from_utf8(request).unwrap().starts_with(
                "GET http://www.google-analytics.com/collect HTTP/1.1\r\n",
            ));
            stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .await.unwrap();
        });

        client.block_trackers = false;
        let allowed = if scripted {
            client.send_single("GET", &url, &headers, &[], false, false)
                .await
        } else {
            client.fetch(&url).await
        }.expect("disabled blocking allows the request");
        assert_eq!(allowed.status, 200);
        assert_eq!(allowed.body, b"ok");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn tracker_blocking_navigation_request() {
        assert_tracker_blocking_request(false).await;
    }

    #[tokio::test]
    async fn tracker_blocking_scripted_request() {
        assert_tracker_blocking_request(true).await;
    }

    // gzip (level 9) of PLAIN_BODY, hardcoded so the fixture needs no
    // compression dependency. A wrong byte fails the assert below.
    const GZIP_BODY: &[u8] = &[
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x03, 0xb3, 0x51,
        0x74, 0xf1, 0x77, 0x0e, 0x89, 0x0c, 0x70, 0x55, 0xc8, 0x28, 0xc9, 0xcd,
        0xb1, 0xb3, 0x81, 0x90, 0x49, 0xf9, 0x29, 0x95, 0x76, 0x36, 0x05, 0x0a,
        0x99, 0x29, 0xb6, 0x4a, 0xb9, 0x89, 0x45, 0xd9, 0x4a, 0x76, 0xe9, 0x55,
        0x99, 0x05, 0x0a, 0xf9, 0xd9, 0x36, 0xfa, 0x05, 0x76, 0x36, 0xfa, 0x10,
        0x69, 0x7d, 0xb0, 0x5a, 0x00, 0x80, 0x3d, 0x1c, 0x5f, 0x41, 0x00, 0x00,
        0x00,
    ];

    fn reset_fixture(respond_after_reset: bool) -> (u16, std::thread::JoinHandle<usize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let attempts = if respond_after_reset { 2 } else { 1 };
            for attempt in 0..attempts {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                    let read = stream.read(&mut buf).unwrap();
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&buf[..read]);
                }

                if attempt == 0 {
                    let socket = socket2::Socket::from(stream);
                    socket.set_linger(Some(Duration::ZERO)).unwrap();
                    drop(socket);
                } else {
                    stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
                        )
                        .unwrap();
                }
            }
            attempts
        });
        (port, server)
    }

    #[tokio::test]
    async fn stealth_get_recovers_from_connection_reset() {
        let (port, server) = reset_fixture(true);
        let client = wreq::Client::builder().no_proxy().build().unwrap();
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let response = send_get_with_connection_reset_retry(client.get(url.as_str()), &url)
            .await
            .expect("an idempotent GET should recover from one connection reset");

        assert_eq!(response.status(), wreq::StatusCode::OK);
        assert_eq!(response.text().await.unwrap(), "ok");
        assert_eq!(server.join().unwrap(), 2);
    }

    /// Answers each connection with the next response; returns the requests, one string each.
    fn serve(responses: Vec<Vec<u8>>) -> (Url, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        (url, std::thread::spawn(move || responses.into_iter().map(|response| {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut bytes = [0; 4096];
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let n = Read::read(&mut socket, &mut bytes).unwrap();
                assert!(n > 0);
                request.extend_from_slice(&bytes[..n]);
            }
            Write::write_all(&mut socket, &response).unwrap();
            String::from_utf8(request).unwrap()
        }).collect()))
    }

    #[tokio::test]
    async fn redirects_and_utf8_headers_behave_alike_on_both_clients() {
        for stealth in [false, true] {
            let ok = "HTTP/1.1 200 OK\r\nSet-Cookie: name=Jos\u{e9}\r\nX-Name: \u{e9}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let (target, target_server) = serve(vec![ok.into()]);
            let (source, source_server) = serve(vec![format!(
                "HTTP/1.1 302 Found\r\nLocation: {target}caf\u{e9}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into()]);
            let jar = Arc::new(CookieJar::new());
            let url = source.join("/start#part").unwrap();
            let supplied = [("Cookie".to_string(), "own=1".to_string()), ("Accept".to_string(), "text/x".to_string())];
            let supplied = Some(std::collections::HashMap::from(supplied));
            let response = if stealth {
                StealthHttpClient::with_proxy(jar.clone(), None, true).fetch_navigation_request(&url, "GET", None, supplied, None).await
            } else {
                crate::client::ObscuraHttpClient::with_full_options(jar.clone(), None, true)
                    .fetch_navigation_request(&url, "GET", None, supplied, None).await
            }.unwrap();
            assert_eq!(response.url.as_str(), format!("{target}caf%C3%A9#part"), "stealth={stealth}");
            assert_eq!(response.headers["x-name"], "\u{e9}");
            assert_eq!(jar.get_cookie_header(&target), "name=Jos\u{e9}");
            let first = source_server.join().unwrap().remove(0).to_ascii_lowercase();
            assert_eq!(first.matches("\r\naccept:").count(), 1, "supplied headers replace the defaults: {first}");
            assert!(first.contains("accept: text/x") && first.contains("cookie: own=1"), "{first}");
            let second = target_server.join().unwrap().remove(0).to_ascii_lowercase();
            assert!(!second.contains("cookie:"), "credentials must not cross origins: {second}");
        }
    }

    #[tokio::test]
    async fn scripted_responses_combine_headers_and_outlive_the_client_timeout() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.read(&mut [0u8; 4096]).await;
            socket.write_all(b"HTTP/1.1 200 OK\r\nVary: a\r\nVary: b\r\nLocation: /1\r\nLocation: /2\r\nContent-Length: 4\r\n\r\n").await.unwrap();
            tokio::time::sleep(Duration::from_millis(600)).await;
            socket.write_all(b"late").await.unwrap();
        });
        let mut client = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true);
        client.client = Ok(wreq::Client::builder().no_proxy().timeout(Duration::from_millis(200)).build().unwrap());
        let response = client
            .send_single_headers_with_context("GET", &url, &std::collections::HashMap::new(), &[], None, false, 1024)
            .await.unwrap();
        assert_eq!(response.headers["vary"], "a, b");
        assert_eq!(response.headers["location"], "/1");
        assert_eq!(response.body.await.unwrap(), b"late");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn websocket_handshake_completes_an_incomplete_chain() {
        let root = ca(None);
        let intermediate = ca(Some((&root.0, &root.1)));
        TEST_ROOTS.lock().unwrap().push(root.0.der().to_vec());
        let mut url = incomplete_chain_server((&intermediate.0, &intermediate.1), intermediate.0.der().to_vec()).await;
        url.set_scheme("wss").unwrap();
        let client = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true);
        let connected = client.send_websocket(&url, |client| client.websocket(url.as_str())).await;
        assert!(connected.is_ok(), "{:?}", connected.err()); // the server then answers 200, not 101
    }

    #[tokio::test]
    async fn stealth_post_does_not_retry_connection_reset() {
        let (port, server) = reset_fixture(false);
        let client = StealthHttpClient {
            client: Ok(wreq::Client::builder().no_proxy().build().unwrap()),
            rebuilt: std::sync::Mutex::new((None, 0)),
            proxy_url: None,
            allow_private_network: true,
            allow_file_access: false,
            block_trackers: true,
            cookie_jar: Arc::new(CookieJar::new()),
            extra_headers: tokio::sync::RwLock::new(std::collections::HashMap::new()),
            in_flight: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            platform: StealthPlatform::Windows,
            family: crate::BrowserFamily::Chrome,
            user_agent: None,
            user_agent_hints: None,
        };
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let error = client
            .send_single(
                "POST",
                &url,
                &std::collections::HashMap::new(),
                b"payload",
                false,
                false,
            )
            .await
            .expect_err("POST must not be retried after a connection reset");

        assert!(matches!(error, ObscuraNetError::Network(_)));
        assert_eq!(server.join().unwrap(), 1);
    }

    // See `navigation_accepts_a_folded_response_header` in client.rs: the
    // stealth transport must read a folded header as Chrome does.
    #[tokio::test]
    async fn stealth_client_accepts_a_folded_response_header() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
            let response = "HTTP/1.1 200 OK\r\nContent-Security-Policy: default-src 'self'\n  https://a.example\n  https://b.example\r\ncontent-length: 6\r\nconnection: close\r\n\r\nfolded";
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
        let client = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true);
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();

        let resp = client
            .fetch(&url)
            .await
            .expect("a folded header must not fail the response");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.text(), "folded");
    }

    #[tokio::test]
    async fn stealth_script_body_keeps_reading_while_the_page_thread_is_busy() {
        // A chunked body, consumed the way a page thread busy in layout does: a short poll,
        // then 100 ms of synchronous work. Read on the page thread it advanced one chunk per poll.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let listener = listener.into_std().unwrap();
            listener.set_nonblocking(false).unwrap();
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            let _ = std::io::Write::write_all(&mut stream, b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n");
            stream.set_nodelay(true).unwrap();
            let mut chunk = format!("{:x}\r\n", 16 * 1024).into_bytes();
            chunk.extend(std::iter::repeat_n(b'x', 16 * 1024));
            chunk.extend_from_slice(b"\r\n");
            for _ in 0..64 {
                let _ = std::io::Write::write_all(&mut stream, &chunk);
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = std::io::Write::write_all(&mut stream, b"0\r\n\r\n");
        });
        let client = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true);
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let response = client
            .send_single_headers_with_context("GET", &url, &std::collections::HashMap::new(), &[], None, false, 4 << 20)
            .await
            .unwrap();
        let mut body = response.body;
        // The server takes ~0.7 s; one poll per 50 ms turn needs ~15 turns if the body is read
        // independently, 64 if each turn moves one chunk.
        let mut polls = 0;
        let bytes = loop {
            polls += 1;
            assert!(polls <= 32, "body still unread after {polls} busy turns");
            if let Some(result) = futures_util::FutureExt::now_or_never(&mut body) {
                break result.unwrap();
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(bytes.len(), 64 * 16 * 1024);
    }

    #[test]
    fn stealth_document_body_keeps_reading_while_the_page_thread_is_busy() {
        let port = crate::client::serve_paced_chunked_body();
        let client = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true);
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let (turns, response) = crate::client::busy_turns_until_done(client.fetch(&url));
        assert_eq!(response.unwrap().body.len(), 64 * 16 * 1024);
        assert!(turns <= 30, "{turns} turns");
    }

    #[tokio::test]
    async fn stealth_network_error_names_the_cause() {
        // A port nobody listens on: the message must say the connection was
        // refused instead of only "error sending request", and must not be a
        // Debug dump of the error structs.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let client = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true);
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let message = client.fetch(&url).await.expect_err("nothing listens").to_string();
        assert!(message.to_lowercase().contains("refused"), "{message}");
        assert!(!message.contains("source: Some("), "{message}");
    }

    /// Serve one `Content-Encoding: gzip` response on an ephemeral port.
    async fn gzip_fixture() -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf).await;
                    let head = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-encoding: gzip\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        GZIP_BODY.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(GZIP_BODY).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        port
    }

    // The emulation profile advertises gzip, so origins compress. Without the
    // decoder the raw gzip bytes reach the HTML parser as document text.
    #[tokio::test]
    async fn stealth_client_decodes_gzip_response() {
        let port = gzip_fixture().await;
        let client = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true);
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();

        let resp = client.fetch(&url).await.expect("fixture must be reachable");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.text(), PLAIN_BODY, "gzip body must be decompressed");
    }

    // #793: the opt-in must reach the DNS resolver. `validate_url` already
    // honours it for the localhost host, so a hostname target exercises the
    // resolver itself; before the fix the resolver was pinned to block and
    // refused loopback hostnames even with the flag set. Only the allowed
    // leg is asserted: CI sets OBSCURA_ALLOW_PRIVATE_NETWORK, which also
    // lifts the default block.
    #[tokio::test]
    async fn stealth_client_honors_allow_private_network_for_loopback_hostnames() {
        let port = gzip_fixture().await;
        let client = StealthHttpClient::with_proxy(Arc::new(CookieJar::new()), None, true);
        let url = Url::parse(&format!("http://localhost:{port}/")).unwrap();

        let resp = client
            .fetch(&url)
            .await
            .expect("loopback hostname must be reachable with the opt-in");
        assert_eq!(resp.status, 200);
    }
}
