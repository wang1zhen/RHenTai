use crate::site::error::SiteError;
use crate::site::parser::{
    extract_user_comment_snapshot_html, inspect_favorites_post_response_for_rejection,
    parse_favorite_popup_form_html, parse_favorites_page_html, parse_gallery_comments_html,
    parse_gallery_detail_html, parse_gallery_list_html, parse_image_page_html,
    parse_rating_response_body, validate_comment_post_response_html,
    verify_favorite_popup_state_matches, FavoritesPage, GalleryComment, GalleryDetail,
    GalleryImagePage, GalleryListPage, RatingSubmitResult,
};
use crate::site::policy::{
    is_ex_handoff_endpoint, is_ex_site_url, validate_url_for_purpose, CookieJar, RequestPurpose,
    SessionStatusSnapshot, SiteKind, StoredCookie,
};
use crate::{redact_sensitive, ErrorCode};
use reqwest::header::{
    HeaderMap, HeaderValue, CONTENT_TYPE, COOKIE, LOCATION, ORIGIN, REFERER, USER_AGENT,
};
use reqwest::redirect::Policy as RedirectPolicy;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Mutex as AsyncMutex;
use url::Url;

pub const DEFAULT_MAX_HTML_BYTES: usize = 4 * 1024 * 1024; // 4 MiB
pub const DEFAULT_MAX_API_BYTES: usize = 1024 * 1024; // 1 MiB
pub const DEFAULT_MAX_REDIRECT_HOPS: usize = 5;
pub const DEFAULT_MIN_HTML_INTERVAL: Duration = Duration::from_millis(150);
pub const DEFAULT_READ_MAX_RETRIES: usize = 2;
const MAX_TRANSLATION_BYTES: usize = 32 * 1024 * 1024;
const RELEASES: &str = "https://github.com/wang1zhen/RHenTai/releases/";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Release {
    pub tag_name: String,
    /// The page to download it from.
    pub html_url: String,
}

/// How requests leave this computer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proxy {
    /// The operating system's setting on Windows and macOS, and `HTTPS_PROXY` and similar anywhere.
    #[default]
    System,
    Direct,
    /// `http://host:port` or `socks5://host:port`.
    Custom(String),
}

/// Normalizes a proxy address. Host names are always resolved by the proxy, so a SOCKS address
/// becomes `socks5h`.
pub fn parse_proxy(text: &str) -> Result<Url, SiteError> {
    let invalid = |message: &str| SiteError::new(ErrorCode::InvalidRequest, message);
    let text = text.trim();
    let text = if text.contains("://") {
        text.to_owned()
    } else {
        format!("http://{text}")
    };
    let text = match text.strip_prefix("socks5://") {
        Some(rest) => format!("socks5h://{rest}"),
        None => text,
    };
    let url = Url::parse(&text).map_err(|_| invalid("Invalid proxy address"))?;
    if !matches!(url.scheme(), "http" | "socks5h") {
        return Err(invalid("Only http and socks5 proxies are supported"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("Proxy credentials are not supported"));
    }
    if url.host_str().is_none_or(str::is_empty)
        || (url.scheme() == "socks5h" && url.port().is_none())
        || !matches!(url.path(), "" | "/")
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid("A proxy address needs a host and a port"));
    }
    Ok(url)
}

#[derive(Debug, Clone)]
pub struct SiteClientConfig {
    pub proxy: Proxy,
    pub max_html_bytes: usize,
    pub max_api_bytes: usize,
    pub max_redirect_hops: usize,
    pub min_html_interval: Duration,
    pub read_max_retries: usize,
    pub request_timeout: Duration,
    #[cfg(feature = "test-http-origin")]
    pub test_origin: Option<Url>,
    #[cfg(feature = "test-http-origin")]
    pub test_root_certificate: Option<reqwest::Certificate>,
}

impl Default for SiteClientConfig {
    fn default() -> Self {
        Self {
            proxy: Proxy::System,
            max_html_bytes: DEFAULT_MAX_HTML_BYTES,
            max_api_bytes: DEFAULT_MAX_API_BYTES,
            max_redirect_hops: DEFAULT_MAX_REDIRECT_HOPS,
            min_html_interval: DEFAULT_MIN_HTML_INTERVAL,
            read_max_retries: DEFAULT_READ_MAX_RETRIES,
            request_timeout: Duration::from_secs(15),
            #[cfg(feature = "test-http-origin")]
            test_origin: None,
            #[cfg(feature = "test-http-origin")]
            test_root_certificate: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RatingContextKey {
    site: SiteKind,
    gid: u64,
    token: String,
}

/// Session-internal gallery rating context extracted from a gallery detail page.
/// Never serialized to the renderer or diagnostic logs.
#[derive(Debug, Clone)]
struct GalleryRatingContext {
    site: SiteKind,
    apiuid: u64,
    apikey: String,
    generation: u64,
    session_fingerprint: Vec<(String, String, String, String)>,
}

/// Unified, atomically-guarded session state combining the monotonic session generation,
/// the policy-enforced cookie jar, session-bound gallery rating contexts, and any pending
/// internal `session.cookies_updated` event.
/// Never held across network `.await` points.
struct SessionState {
    generation: u64,
    /// Changes only when the signed-in identity does, not when the site renews other credentials.
    account: u64,
    jar: CookieJar,
    rating_contexts: HashMap<RatingContextKey, GalleryRatingContext>,
    pending_cookie_sync_event: Option<InternalSessionCookiesUpdatedEvent>,
}

impl SessionState {
    fn new() -> Self {
        Self {
            generation: 0,
            account: 0,
            jar: CookieJar::new(),
            rating_contexts: HashMap::new(),
            pending_cookie_sync_event: None,
        }
    }
}

/// Minimal unified request-scoped session snapshot captured atomically before network dispatch.
/// Carries the session `generation` and `CookieJar` snapshot across redirects, read retries,
/// `Set-Cookie` writebacks, rating context storage, and post-write confirmations so in-flight
/// requests never read a mutated live jar mid-operation or pollute a newer session generation.
#[derive(Debug, Clone)]
struct RequestSessionContext {
    generation: u64,
    jar_snapshot: CookieJar,
    authenticated: bool,
    session_fingerprint: Vec<(String, String, String, String)>,
}

impl RequestSessionContext {
    fn from_state(state: &SessionState) -> Self {
        let jar_snapshot = state.jar.clone();
        let authenticated = jar_snapshot.status().authenticated;
        let session_fingerprint = jar_snapshot.session_fingerprint();
        Self {
            generation: state.generation,
            jar_snapshot,
            authenticated,
            session_fingerprint,
        }
    }

    fn cookie_header_for_url(
        &self,
        url: &Url,
        purpose: RequestPurpose,
        #[cfg(feature = "test-http-origin")] test_origin: Option<&Url>,
    ) -> Option<String> {
        self.jar_snapshot.cookie_header_for_url(
            url,
            purpose,
            #[cfg(feature = "test-http-origin")]
            test_origin,
        )
    }
}

/// Which list of the site to read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListSource {
    #[default]
    Search,
    /// A single page without search or paging.
    Popular,
    /// Galleries matching the account's watched tags.
    Watched,
    /// Rankings by period; these exist on E-Hentai only.
    Top(TopPeriod),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopPeriod {
    Yesterday,
    Month,
    Year,
    All,
}

impl TopPeriod {
    fn id(self) -> &'static str {
        match self {
            Self::Yesterday => "15",
            Self::Month => "13",
            Self::Year => "12",
            Self::All => "11",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GalleryListRequest {
    #[serde(default)]
    pub source: ListSource,
    #[serde(default)]
    pub site: SiteKind,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub prev: Option<String>,
    #[serde(default)]
    pub cats: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GalleryDetailRequest {
    pub gid: u64,
    pub token: String,
    #[serde(default)]
    pub site: SiteKind,
    #[serde(default)]
    pub thumb_page: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GalleryPageRequest {
    pub gid: u64,
    pub page_token: String,
    pub page: u32,
    #[serde(default)]
    pub site: SiteKind,
    #[serde(default)]
    pub reload_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommentListRequest {
    pub gid: u64,
    pub token: String,
    #[serde(default)]
    pub site: SiteKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommentPostRequest {
    pub gid: u64,
    pub token: String,
    #[serde(rename = "commentText", alias = "comment_text")]
    pub comment_text: String,
    #[serde(default)]
    pub site: SiteKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RatingSubmitRequest {
    pub gid: u64,
    pub token: String,
    /// Rating in 0.5 increments from 0.5 to 5.0
    pub rating: f64,
    #[serde(default)]
    pub site: SiteKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FavoritesListRequest {
    #[serde(default)]
    pub site: SiteKind,
    #[serde(default)]
    pub favcat: Option<u8>,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub prev: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FavoritesSetRequest {
    pub gid: u64,
    pub token: String,
    pub favcat: u8,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub site: SiteKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FavoritesRemoveRequest {
    pub gid: u64,
    pub token: String,
    #[serde(default)]
    pub site: SiteKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSetCookiesRequest {
    pub cookies: Vec<StoredCookie>,
}

/// Internal main-process-only event payload emitted when an upstream `Set-Cookie` header
/// mutates the in-memory `CookieJar` during a site request.
/// Must NEVER be forwarded to the renderer process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InternalSessionCookiesUpdatedEvent {
    pub generation: u64,
    pub status: SessionStatusSnapshot,
    pub cookies: Vec<StoredCookie>,
}

#[derive(Debug)]
struct HttpResponseData {
    status: u16,
    content_type: Option<String>,
    body: String,
}

pub struct SiteClient {
    http: RwLock<reqwest::Client>,
    /// How `http` connects; `None` while the network is blocked.
    proxy: RwLock<Option<Proxy>>,
    config: SiteClientConfig,
    session: Arc<Mutex<SessionState>>,
    rate_limiter: Arc<AsyncMutex<Option<Instant>>>,
}

impl SiteClient {
    pub fn new(config: SiteClientConfig) -> Result<Self, SiteError> {
        #[cfg(feature = "test-http-origin")]
        if config.test_root_certificate.is_some() {
            let permitted = config.test_origin.as_ref().is_some_and(|origin| {
                let loopback = match origin.host() {
                    Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                    Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                    _ => false,
                };
                origin.scheme() == "https"
                    && loopback
                    && origin.username().is_empty()
                    && origin.password().is_none()
            });
            if !permitted {
                return Err(SiteError::new(
                    ErrorCode::InvalidRequest,
                    "Test certificates require an explicit HTTPS loopback origin",
                ));
            }
        }
        let http = Self::build_http(&config, &config.proxy)?;

        Ok(Self {
            http: RwLock::new(http),
            proxy: RwLock::new(Some(config.proxy.clone())),
            config,
            session: Arc::new(Mutex::new(SessionState::new())),
            rate_limiter: Arc::new(AsyncMutex::new(None)),
        })
    }

    fn build_http(config: &SiteClientConfig, proxy: &Proxy) -> Result<reqwest::Client, SiteError> {
        let builder = Self::configured_http_builder(config);
        let builder = match proxy {
            Proxy::System => builder,
            Proxy::Direct => builder.no_proxy(),
            Proxy::Custom(address) => {
                builder
                    .no_proxy()
                    .proxy(reqwest::Proxy::all(parse_proxy(address)?).map_err(|_| {
                        SiteError::new(ErrorCode::InvalidRequest, "Invalid proxy address")
                    })?)
            }
        };
        builder.build().map_err(|e| {
            SiteError::new(
                ErrorCode::InternalError,
                format!("Failed to initialize HTTP client: {}", e),
            )
        })
    }

    /// Applies to every later request; the session and requests in flight are unaffected.
    pub fn set_proxy(&self, proxy: &Proxy) -> Result<(), SiteError> {
        let http = Self::build_http(&self.config, proxy)?;
        *self.http.write().unwrap() = http;
        *self.proxy.write().unwrap() = Some(proxy.clone());
        Ok(())
    }

    /// Lets every request fail until `set_proxy` succeeds, by sending them to a closed local port.
    pub fn block_network(&self) -> Result<(), SiteError> {
        let nowhere = Proxy::Custom("http://127.0.0.1:9".into());
        *self.http.write().unwrap() = Self::build_http(&self.config, &nowhere)?;
        *self.proxy.write().unwrap() = None;
        Ok(())
    }

    /// The connection in use, or `None` while the network is blocked.
    pub fn proxy(&self) -> Option<Proxy> {
        self.proxy.read().unwrap().clone()
    }

    fn http(&self) -> reqwest::Client {
        self.http.read().unwrap().clone()
    }

    fn configured_retry_policy() -> reqwest::retry::Builder {
        reqwest::retry::never()
    }

    fn configured_http_builder(config: &SiteClientConfig) -> reqwest::ClientBuilder {
        // Explicitly disable reqwest's built-in protocol NACK retry policy (`reqwest::retry::never()`).
        // Application-level bounded retries are strictly restricted to idempotent GET requests in `execute_get`.
        let builder = reqwest::Client::builder()
            .redirect(RedirectPolicy::none())
            .retry(Self::configured_retry_policy())
            .timeout(config.request_timeout)
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36");
        #[cfg(feature = "test-http-origin")]
        let builder = match &config.test_root_certificate {
            // Only the fixture CA is trusted; certificate and hostname verification stay enabled.
            Some(certificate) => builder.tls_certs_only([certificate.clone()]),
            None => builder,
        };
        builder
    }

    /// Atomically replaces session cookies, increments the session generation, and clears all
    /// cached gallery rating contexts. If cookie validation fails, neither generation nor rating
    /// contexts are mutated.
    pub fn set_cookies(
        &self,
        cookies: Vec<StoredCookie>,
    ) -> Result<SessionStatusSnapshot, SiteError> {
        let mut session = self.session.lock().unwrap();
        let mut status = session
            .jar
            .set_cookies(cookies)
            .map_err(|msg| SiteError::new(ErrorCode::InvalidRequest, msg))?;
        session.generation = session.generation.wrapping_add(1);
        session.account = session.account.wrapping_add(1);
        status.generation = session.generation;
        session.rating_contexts.clear();
        session.pending_cookie_sync_event = None;
        Ok(status)
    }

    /// Atomically clears session cookies, increments the session generation, and clears all
    /// cached gallery rating contexts.
    pub fn clear_session(&self) -> SessionStatusSnapshot {
        let mut session = self.session.lock().unwrap();
        session.jar.clear();
        session.generation = session.generation.wrapping_add(1);
        session.account = session.account.wrapping_add(1);
        session.rating_contexts.clear();
        session.pending_cookie_sync_event = None;
        let mut status = session.jar.status();
        status.generation = session.generation;
        status
    }

    /// Work bound to an account, such as a download, may continue while this stays the same.
    pub fn account_revision(&self) -> u64 {
        self.session.lock().unwrap().account
    }

    pub fn session_status(&self) -> SessionStatusSnapshot {
        let session = self.session.lock().unwrap();
        let mut status = session.jar.status();
        status.generation = session.generation;
        status
    }

    /// Drains any pending internal `session.cookies_updated` event produced by upstream `Set-Cookie`
    /// mutations since the last protocol turn, ensuring it still matches the live session generation.
    pub fn take_pending_cookie_sync_event(&self) -> Option<InternalSessionCookiesUpdatedEvent> {
        let mut session = self.session.lock().unwrap();
        let ev = session.pending_cookie_sync_event.take()?;
        if ev.generation == session.generation {
            Some(ev)
        } else {
            None
        }
    }

    /// Expose cookie lookup for tests and asset fetch boundary checks.
    pub fn cookie_header_for_url(&self, url: &Url, purpose: RequestPurpose) -> Option<String> {
        let session = self.session.lock().unwrap();
        session.jar.cookie_header_for_url(
            url,
            purpose,
            #[cfg(feature = "test-http-origin")]
            self.config.test_origin.as_ref(),
        )
    }

    /// Captures a consistent `RequestSessionContext` (`generation`, `CookieJar` snapshot,
    /// `authenticated`, `session_fingerprint`) without holding a lock across `.await`.
    fn capture_request_session_context(&self) -> RequestSessionContext {
        let session = self.session.lock().unwrap();
        RequestSessionContext::from_state(&session)
    }

    /// Verifies that the live session is still on `ctx.generation` and retains the same
    /// authentication fingerprint. For post-write confirmation steps (`is_post_write = true`),
    /// any generation or auth-fingerprint transition after write dispatch is surfaced as
    /// `WriteUncertain` (`uncertain_outcome = true`) because the write may have already been
    /// committed under the previous session generation.
    fn ensure_same_session_generation(
        &self,
        ctx: &RequestSessionContext,
        is_post_write: bool,
    ) -> Result<(), SiteError> {
        let session = self.session.lock().unwrap();
        if session.generation != ctx.generation
            || session.jar.session_fingerprint() != ctx.session_fingerprint
        {
            if is_post_write {
                return Err(SiteError::uncertain(
                    ErrorCode::WriteUncertain,
                    "Session changed or logged out while write operation was in flight; post-write outcome cannot be confirmed across session generations",
                ));
            }
            return Err(SiteError::new(
                ErrorCode::AuthRequired,
                "Session changed or logged out before request dispatch",
            ));
        }
        Ok(())
    }

    /// Applies `Set-Cookie` headers to both the request's local `RequestSessionContext` snapshot
    /// (for subsequent redirect hops within the same request) and the live `SessionState`,
    /// PROVIDED `session.generation == req_ctx.generation`.
    /// If the live session generation has advanced (`clear_session`, `set_cookies`, or auth change),
    /// the late response's `Set-Cookie` headers are NEVER applied to the live cookie jar.
    /// If an applied `Set-Cookie` mutates the live auth fingerprint (e.g., expiring `ipb_pass_hash`),
    /// the live session generation is atomically incremented and `rating_contexts` is cleared.
    fn apply_response_set_cookies(
        &self,
        req_ctx: &mut RequestSessionContext,
        url: &Url,
        set_cookies: Vec<&str>,
    ) -> Option<u64> {
        if set_cookies.is_empty() {
            return None;
        }

        // Update the request-scoped jar snapshot so same-request redirects see non-auth cookie updates
        req_ctx.jar_snapshot.update_from_response_headers(
            url,
            set_cookies.iter().copied(),
            #[cfg(feature = "test-http-origin")]
            self.config.test_origin.as_ref(),
        );
        req_ctx.authenticated = req_ctx.jar_snapshot.status().authenticated;
        req_ctx.session_fingerprint = req_ctx.jar_snapshot.session_fingerprint();

        let mut session = self.session.lock().unwrap();
        if session.generation != req_ctx.generation {
            // Stale response from an older session generation: never touch the current cookie jar.
            return None;
        }
        let before_cookies = session.jar.cookies_snapshot();
        let before_fp = session.jar.session_fingerprint();
        session.jar.update_from_response_headers(
            url,
            set_cookies,
            #[cfg(feature = "test-http-origin")]
            self.config.test_origin.as_ref(),
        );
        let after_cookies = session.jar.cookies_snapshot();
        let after_fp = session.jar.session_fingerprint();
        if before_fp != after_fp {
            session.generation = session.generation.wrapping_add(1);
            session.rating_contexts.clear();
            let identity = |fingerprint: &[(String, String, String, String)]| {
                let mut items = fingerprint.to_vec();
                items.retain(|item| item.0 != "igneous");
                items
            };
            if identity(&before_fp) != identity(&after_fp) {
                session.account = session.account.wrapping_add(1);
            }
        }
        if before_cookies != after_cookies {
            let mut status = session.jar.status();
            status.generation = session.generation;
            session.pending_cookie_sync_event = Some(InternalSessionCookiesUpdatedEvent {
                generation: session.generation,
                status,
                cookies: after_cookies,
            });
        }
        Some(session.generation)
    }

    /// Completes ExHentai's own sign-on round trip (`exhentai.org` -> `forums.e-hentai.org/remoteapi.php`
    /// -> `exhentai.org/?...` with fresh cookies), exactly as a browser would. Only those two locations
    /// are followed, so an account without EX permission still ends in `EX_ACCESS_DENIED`.
    async fn complete_ex_handoff(
        &self,
        req_ctx: &mut RequestSessionContext,
        endpoint: Url,
    ) -> Result<(), SiteError> {
        let denied = || {
            SiteError::new(
                ErrorCode::ExAccessDenied,
                "ExHentai did not accept this account's sign-on",
            )
        };
        #[cfg(feature = "test-http-origin")]
        let origin = self.config.test_origin.as_ref();
        let mut url = endpoint;
        for _ in 0..=self.config.max_redirect_hops {
            let mut headers = HeaderMap::new();
            if let Some(cookies) = req_ctx.cookie_header_for_url(
                &url,
                RequestPurpose::SiteHtml,
                #[cfg(feature = "test-http-origin")]
                origin,
            ) {
                if let Ok(value) = HeaderValue::from_str(&cookies) {
                    headers.insert(COOKIE, value);
                }
            }
            let resp = self
                .http()
                .get(url.clone())
                .headers(headers)
                .send()
                .await
                .map_err(|e| map_reqwest_error(e, false))?;
            let on_ex = is_ex_site_url(
                &url,
                #[cfg(feature = "test-http-origin")]
                origin,
            );
            if on_ex {
                let before = req_ctx.jar_snapshot.cookies_snapshot();
                let set_cookies: Vec<&str> = resp
                    .headers()
                    .get_all(reqwest::header::SET_COOKIE)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .collect();
                // This request caused the change itself, so it continues in the resulting generation.
                if let Some(generation) =
                    self.apply_response_set_cookies(req_ctx, &url, set_cookies)
                {
                    req_ctx.generation = generation;
                }
                if before != req_ctx.jar_snapshot.cookies_snapshot() {
                    return Ok(());
                }
            }
            if !resp.status().is_redirection() {
                return Err(denied());
            }
            let next = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|location| url.join(location).ok())
                .ok_or_else(denied)?;
            let permitted = is_ex_site_url(
                &next,
                #[cfg(feature = "test-http-origin")]
                origin,
            ) || is_ex_handoff_endpoint(
                &next,
                #[cfg(feature = "test-http-origin")]
                origin,
            );
            if !permitted {
                return Err(denied());
            }
            url = next;
        }
        Err(denied())
    }

    /// Stores a gallery rating context `(apiuid, apikey)` ONLY if:
    /// 1. The request was initiated under an authenticated session (`req_ctx.authenticated`), and
    /// 2. The live `SessionState` is STILL at `req_ctx.generation`, still authenticated, and has
    ///    the exact same `session_fingerprint`.
    ///    A delayed response from a prior session generation can never bind credentials into a new session.
    fn store_rating_context(
        &self,
        req_ctx: &RequestSessionContext,
        site: SiteKind,
        gid: u64,
        token: &str,
        apiuid: u64,
        apikey: String,
    ) {
        if !req_ctx.authenticated {
            return;
        }
        let mut session = self.session.lock().unwrap();
        if session.generation != req_ctx.generation {
            return;
        }
        if !session.jar.status().authenticated {
            return;
        }
        let current_fp = session.jar.session_fingerprint();
        if current_fp != req_ctx.session_fingerprint {
            return;
        }

        let key = RatingContextKey {
            site,
            gid,
            token: token.to_ascii_lowercase(),
        };
        session.rating_contexts.insert(
            key,
            GalleryRatingContext {
                site,
                apiuid,
                apikey,
                generation: req_ctx.generation,
                session_fingerprint: current_fp,
            },
        );
    }

    fn base_url_for(&self, site: SiteKind) -> Url {
        #[cfg(feature = "test-http-origin")]
        if let Some(ref origin) = self.config.test_origin {
            return origin.clone();
        }
        Url::parse(site.base_url()).expect("valid static site base url")
    }

    fn api_url_for(&self, site: SiteKind) -> Url {
        #[cfg(feature = "test-http-origin")]
        if let Some(ref origin) = self.config.test_origin {
            let mut u = origin.clone();
            u.set_path("/api.php");
            return u;
        }
        Url::parse(site.api_url()).expect("valid static site api url")
    }

    fn validate_url(&self, url: &Url, purpose: RequestPurpose) -> Result<(), SiteError> {
        validate_url_for_purpose(
            url,
            purpose,
            #[cfg(feature = "test-http-origin")]
            self.config.test_origin.as_ref(),
        )
        .map_err(|msg| SiteError::new(ErrorCode::ForbiddenUrl, msg))
    }

    async fn throttle_html(&self) {
        if self.config.min_html_interval.is_zero() {
            return;
        }
        let mut guard = self.rate_limiter.lock().await;
        if let Some(last) = *guard {
            let elapsed = last.elapsed();
            if elapsed < self.config.min_html_interval {
                tokio::time::sleep(self.config.min_html_interval - elapsed).await;
            }
        }
        *guard = Some(Instant::now());
    }

    /// Performs an idempotent GET under a unified `RequestSessionContext`, with manual per-hop
    /// redirect validation, Cookie scoping from the captured session snapshot, generation-guarded
    /// `Set-Cookie` updates, response size enforcement, and bounded retry on transient network / 5xx failures.
    async fn execute_get_with_session(
        &self,
        req_ctx: &mut RequestSessionContext,
        initial_url: Url,
        purpose: RequestPurpose,
        max_bytes: usize,
    ) -> Result<HttpResponseData, SiteError> {
        self.validate_url(&initial_url, purpose)?;

        let mut attempt = 0usize;
        let max_attempts = self.config.read_max_retries + 1;

        loop {
            attempt += 1;
            if purpose == RequestPurpose::SiteHtml {
                self.throttle_html().await;
            }

            match self
                .execute_get_once(req_ctx, initial_url.clone(), purpose, max_bytes, false)
                .await
            {
                Ok(resp) => {
                    if matches!(resp.status, 502..=504) && attempt < max_attempts {
                        tokio::time::sleep(Duration::from_millis(80 * attempt as u64)).await;
                        continue;
                    }
                    return Ok(resp);
                }
                Err(err) => {
                    let is_transient = err.code == ErrorCode::NetworkError
                        || err.code == ErrorCode::RequestTimeout;
                    if is_transient && attempt < max_attempts {
                        tokio::time::sleep(Duration::from_millis(80 * attempt as u64)).await;
                        continue;
                    }
                    return Err(err);
                }
            }
        }
    }

    /// Binary images use the same per-hop purpose validation, but never site cookies or Set-Cookie.
    pub async fn fetch_asset_bytes(&self, raw_url: &str) -> Result<Vec<u8>, SiteError> {
        self.fetch_binary_image(raw_url, false).await
    }

    pub async fn fetch_download_bytes(&self, raw_url: &str) -> Result<Vec<u8>, SiteError> {
        self.fetch_binary_image(raw_url, true).await
    }

    async fn fetch_binary_image(
        &self,
        raw_url: &str,
        download: bool,
    ) -> Result<Vec<u8>, SiteError> {
        let mut url = Url::parse(raw_url)
            .map_err(|_| SiteError::new(ErrorCode::ForbiddenUrl, "Invalid image URL"))?;
        for hop in 0..=self.config.max_redirect_hops {
            self.validate_url(&url, RequestPurpose::ImageAsset)?;
            if download && matches!(url.path(), "/g/509.gif" | "/img/509.gif") {
                return Err(SiteError::new(
                    ErrorCode::QuotaExceeded,
                    "Image viewing quota exceeded",
                ));
            }
            let response = self
                .http()
                .get(url.clone())
                .send()
                .await
                .map_err(|err| map_reqwest_error(err, false))?;
            if response.status().is_redirection() {
                if hop == self.config.max_redirect_hops {
                    return Err(SiteError::new(
                        ErrorCode::ForbiddenRedirect,
                        "Too many image redirects",
                    ));
                }
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(|| {
                        SiteError::new(ErrorCode::ForbiddenRedirect, "Image redirect has no target")
                    })?;
                url = url.join(location).map_err(|_| {
                    SiteError::new(ErrorCode::ForbiddenRedirect, "Invalid image redirect")
                })?;
                continue;
            }
            let status = response.status().as_u16();
            if download && status == 509 {
                return Err(SiteError::new(
                    ErrorCode::QuotaExceeded,
                    "Image viewing quota exceeded",
                ));
            }
            if !download && !response.status().is_success() {
                return Err(SiteError::new(
                    ErrorCode::NetworkError,
                    "Image request failed",
                ));
            }
            let content_type = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            let bytes = read_bounded_bytes(response, crate::assets::MAX_IMAGE_BYTES, false).await?;
            if download {
                if let Ok(body) = std::str::from_utf8(&bytes) {
                    if !body.trim().is_empty() {
                        crate::site::classify_upstream_html(status, None, body)?;
                    }
                }
                if !(200..300).contains(&status) {
                    let code = match status {
                        401 => ErrorCode::AuthRequired,
                        403 => ErrorCode::ExAccessDenied,
                        429 => ErrorCode::RateLimited,
                        509 => ErrorCode::QuotaExceeded,
                        500..=599 => ErrorCode::NetworkError,
                        _ => ErrorCode::GalleryUnavailable,
                    };
                    return Err(SiteError::new(code, "Download image request was rejected"));
                }
                if content_type.starts_with("text/") || content_type.contains("html") {
                    return Err(SiteError::new(
                        ErrorCode::GalleryUnavailable,
                        "Image URL returned a text page instead of image data",
                    ));
                }
            }
            crate::assets::image_mime(&bytes)?;
            return Ok(bytes);
        }
        unreachable!("bounded redirect loop always returns")
    }

    async fn execute_get_once(
        &self,
        req_ctx: &mut RequestSessionContext,
        initial_url: Url,
        purpose: RequestPurpose,
        max_bytes: usize,
        is_post_write_confirm: bool,
    ) -> Result<HttpResponseData, SiteError> {
        let mut current_url = initial_url.clone();
        let mut hops = 0usize;
        let mut handoff_done = false;

        let mark_if_write = |mut err: SiteError| -> SiteError {
            if is_post_write_confirm {
                err.uncertain_outcome = true;
            }
            err
        };

        loop {
            if is_post_write_confirm {
                self.ensure_same_session_generation(req_ctx, true)?;
            }

            self.validate_url(&current_url, purpose)
                .map_err(mark_if_write)?;

            let mut headers = HeaderMap::new();
            if let Some(cookie_str) = req_ctx.cookie_header_for_url(
                &current_url,
                purpose,
                #[cfg(feature = "test-http-origin")]
                self.config.test_origin.as_ref(),
            ) {
                if let Ok(hv) = HeaderValue::from_str(&cookie_str) {
                    headers.insert(COOKIE, hv);
                }
            }

            let resp = self
                .http()
                .get(current_url.clone())
                .headers(headers)
                .send()
                .await
                .map_err(|e| map_reqwest_error(e, is_post_write_confirm))?;

            // Capture Set-Cookie from trusted site responses, guarded by session generation
            let mut applied = None;
            if purpose != RequestPurpose::ImageAsset {
                let set_cookies: Vec<&str> = resp
                    .headers()
                    .get_all(reqwest::header::SET_COOKIE)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .collect();
                applied = self.apply_response_set_cookies(req_ctx, &current_url, set_cookies);
            }

            if is_post_write_confirm {
                self.ensure_same_session_generation(req_ctx, true)?;
            }

            let status = resp.status();
            if status.is_redirection() {
                hops += 1;
                if hops > self.config.max_redirect_hops {
                    return Err(mark_if_write(SiteError::new(
                        ErrorCode::ForbiddenRedirect,
                        format!(
                            "Exceeded maximum redirect hops ({})",
                            self.config.max_redirect_hops
                        ),
                    )));
                }
                let loc_header = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| {
                        mark_if_write(SiteError::new(
                            ErrorCode::ForbiddenRedirect,
                            format!(
                                "Redirect status {} missing Location header",
                                status.as_u16()
                            ),
                        ))
                    })?;

                // Check if redirect points to login page
                if loc_header.contains("forums.e-hentai.org") && loc_header.contains("act=Login") {
                    return Err(mark_if_write(SiteError::new(
                        ErrorCode::AuthRequired,
                        "Redirected to E-Hentai login page",
                    )));
                }

                let next_url = current_url.join(loc_header).map_err(|e| {
                    mark_if_write(SiteError::new(
                        ErrorCode::ForbiddenRedirect,
                        format!(
                            "Invalid redirect Location '{}': {}",
                            redact_sensitive(loc_header),
                            e
                        ),
                    ))
                })?;

                if !is_post_write_confirm
                    && purpose == RequestPurpose::SiteHtml
                    && is_ex_site_url(
                        &current_url,
                        #[cfg(feature = "test-http-origin")]
                        self.config.test_origin.as_ref(),
                    )
                    && is_ex_handoff_endpoint(
                        &next_url,
                        #[cfg(feature = "test-http-origin")]
                        self.config.test_origin.as_ref(),
                    )
                {
                    if !req_ctx.authenticated {
                        return Err(SiteError::new(
                            ErrorCode::AuthRequired,
                            "Sign in before opening ExHentai",
                        ));
                    }
                    if handoff_done {
                        return Err(SiteError::new(
                            ErrorCode::ExAccessDenied,
                            "ExHentai asked for sign-on again after completing it",
                        ));
                    }
                    handoff_done = true;
                    // EX may clear a stale credential in the very response that starts the
                    // sign-on; the fresh one must still be stored.
                    if let Some(generation) = applied {
                        req_ctx.generation = generation;
                    }
                    self.complete_ex_handoff(req_ctx, next_url).await?;
                    // The round trip lands on the EX home page; reload what was actually requested.
                    current_url = initial_url.clone();
                    hops = 0;
                    continue;
                }

                // Validate redirect target against the same purpose allowlist
                if let Err(reason) = validate_url_for_purpose(
                    &next_url,
                    purpose,
                    #[cfg(feature = "test-http-origin")]
                    self.config.test_origin.as_ref(),
                ) {
                    return Err(mark_if_write(SiteError::new(
                        ErrorCode::ForbiddenRedirect,
                        format!(
                            "Blocked unsafe redirect to '{}': {}",
                            next_url.host_str().unwrap_or(""),
                            reason
                        ),
                    )));
                }

                current_url = next_url;
                continue;
            }

            let content_type = resp
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());

            let body_bytes = read_bounded_bytes(resp, max_bytes, is_post_write_confirm).await?;
            let body = String::from_utf8_lossy(&body_bytes).into_owned();

            if is_post_write_confirm {
                self.ensure_same_session_generation(req_ctx, true)?;
                if status.as_u16() >= 500 {
                    return Err(SiteError::uncertain(
                        ErrorCode::NetworkError,
                        format!(
                            "Post-write confirmation GET returned HTTP {}",
                            status.as_u16()
                        ),
                    ));
                }
            }

            return Ok(HttpResponseData {
                status: status.as_u16(),
                content_type,
                body,
            });
        }
    }

    /// Performs a state-mutating POST request bound to `req_ctx`.
    /// NEVER retries automatically on timeout, connection drop, or HTTP 5xx, and marks
    /// post-dispatch failures (including response body read errors, confirmation GET failures,
    /// and mid-flight session generation changes) with `uncertain_outcome = true`.
    #[allow(clippy::too_many_arguments)]
    async fn execute_write_post(
        &self,
        req_ctx: &mut RequestSessionContext,
        url: Url,
        purpose: RequestPurpose,
        referer: Option<&Url>,
        origin_header: Option<&str>,
        body_kind: WriteBody<'_>,
        max_bytes: usize,
    ) -> Result<HttpResponseData, SiteError> {
        self.validate_url(&url, purpose)?;
        if purpose == RequestPurpose::SiteHtml {
            self.throttle_html().await;
        }

        // Before dispatching the network write, verify that the session generation has not changed
        // while waiting on the HTML rate limiter. Because the write has NOT been sent yet, a session
        // change here aborts cleanly before dispatch (`uncertain_outcome = false`).
        self.ensure_same_session_generation(req_ctx, false)?;

        let mut headers = HeaderMap::new();
        if let Some(cookie_str) = req_ctx.cookie_header_for_url(
            &url,
            purpose,
            #[cfg(feature = "test-http-origin")]
            self.config.test_origin.as_ref(),
        ) {
            if let Ok(hv) = HeaderValue::from_str(&cookie_str) {
                headers.insert(COOKIE, hv);
            }
        }
        if let Some(ref_url) = referer {
            if let Ok(hv) = HeaderValue::from_str(ref_url.as_str()) {
                headers.insert(REFERER, hv);
            }
        }
        if let Some(orig) = origin_header {
            if let Ok(hv) = HeaderValue::from_str(orig) {
                headers.insert(ORIGIN, hv);
            }
        }

        let mut req_builder = self.http().post(url.clone()).headers(headers);
        req_builder = match body_kind {
            WriteBody::Form(pairs) => req_builder.form(pairs),
            WriteBody::Json(val) => req_builder.json(val),
        };

        let resp = req_builder
            .send()
            .await
            .map_err(|e| map_reqwest_error(e, true))?;

        let set_cookies: Vec<&str> = resp
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        self.apply_response_set_cookies(req_ctx, &url, set_cookies);

        // Once the POST has been dispatched, if the session generation changed in flight
        // (or was invalidated by Set-Cookie), we must NOT confirm cross-generation success.
        self.ensure_same_session_generation(req_ctx, true)?;

        let status = resp.status();
        let status_code = status.as_u16();

        if status.is_redirection() {
            // HTTP 307 Temporary Redirect and 308 Permanent Redirect require preserving the POST
            // method and body. Replaying a write POST is forbidden, and downgrading 307/308 to GET
            // would silently discard the POST and fetch a stale page.
            if matches!(status_code, 307 | 308) {
                return Err(SiteError::uncertain(
                    ErrorCode::WriteUncertain,
                    format!(
                        "Upstream returned HTTP {} on write POST; refusing to replay POST or downgrade to GET",
                        status_code
                    ),
                ));
            }

            let loc = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    SiteError::uncertain(
                        ErrorCode::ForbiddenRedirect,
                        format!(
                            "Write response redirect status {} missing Location header",
                            status_code
                        ),
                    )
                })?;

            if loc.contains("forums.e-hentai.org") && loc.contains("act=Login") {
                return Err(SiteError::uncertain(
                    ErrorCode::AuthRequired,
                    "Write request redirected to E-Hentai login page",
                ));
            }

            let target = url.join(loc).map_err(|e| {
                SiteError::uncertain(
                    ErrorCode::ForbiddenRedirect,
                    format!("Invalid redirect Location on write response: {}", e),
                )
            })?;

            if let Err(reason) = validate_url_for_purpose(
                &target,
                purpose,
                #[cfg(feature = "test-http-origin")]
                self.config.test_origin.as_ref(),
            ) {
                return Err(SiteError::uncertain(
                    ErrorCode::ForbiddenRedirect,
                    format!("Blocked unsafe redirect on write response: {}", reason),
                ));
            }

            // Only 301, 302, and 303 on SiteHtml may follow the redirect target via a confirmation GET,
            // and the caller will still validate the confirmation page against the expected mutation state.
            if purpose == RequestPurpose::SiteHtml && matches!(status_code, 301..=303) {
                return self
                    .execute_get_once(req_ctx, target, purpose, max_bytes, true)
                    .await;
            }

            return Err(SiteError::uncertain(
                ErrorCode::ForbiddenRedirect,
                format!(
                    "Unsupported redirect status {} on {:?} write response",
                    status_code, purpose
                ),
            ));
        }

        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());

        let body_bytes = read_bounded_bytes(resp, max_bytes, true).await?;
        let body = String::from_utf8_lossy(&body_bytes).into_owned();

        self.ensure_same_session_generation(req_ctx, true)?;

        if status_code >= 500 {
            return Err(SiteError::uncertain(
                ErrorCode::NetworkError,
                format!("Upstream returned HTTP {} on write request", status_code),
            ));
        }

        Ok(HttpResponseData {
            status: status_code,
            content_type,
            body,
        })
    }

    /// Fetches a gallery list / search / bookshelf page on EH or EX.
    pub async fn fetch_gallery_list(
        &self,
        req: GalleryListRequest,
    ) -> Result<GalleryListPage, SiteError> {
        let mut req_ctx = self.capture_request_session_context();
        let site = match req.source {
            ListSource::Top(_) => SiteKind::Eh,
            _ => req.site,
        };
        if req.source == ListSource::Watched && !req_ctx.authenticated {
            return Err(SiteError::new(
                ErrorCode::AuthRequired,
                "Watched galleries need an account",
            ));
        }
        let mut url = self.base_url_for(site);
        url.set_path(match req.source {
            ListSource::Search => "/",
            ListSource::Popular => "/popular",
            ListSource::Watched => "/watched",
            ListSource::Top(_) => "/toplist.php",
        });
        if let ListSource::Top(period) = req.source {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("tl", period.id());
            if let Some(page) = req.next.or(req.prev).filter(|page| page != "0") {
                qp.append_pair("p", &page);
            }
        } else if req.source != ListSource::Popular {
            let mut qp = url.query_pairs_mut();
            if let Some(q) = req
                .query
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                qp.append_pair("f_search", q);
            }
            if let Some(cats) = req.cats {
                qp.append_pair("f_cats", &cats.to_string());
            }
            if let Some(next) = req.next.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                qp.append_pair("next", next);
            } else if let Some(prev) = req.prev.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                qp.append_pair("prev", prev);
            } else if let Some(page) = req.page.filter(|&p| p > 0) {
                qp.append_pair("page", &page.to_string());
            }
        }
        if url.query().is_some_and(|q| q.is_empty()) {
            url.set_query(None);
        }

        let resp = self
            .execute_get_with_session(
                &mut req_ctx,
                url,
                RequestPurpose::SiteHtml,
                self.config.max_html_bytes,
            )
            .await?;

        parse_gallery_list_html(&resp.body, resp.status, resp.content_type.as_deref())
    }

    /// The newest published release of this application, if there is one.
    pub async fn latest_release(&self) -> Result<Option<Release>, SiteError> {
        let url = self.github_url("https://api.github.com/repos/wang1zhen/RHenTai/releases/latest");
        let (status, bytes) = self.fetch_github(url, DEFAULT_MAX_API_BYTES).await?;
        if status == 404 {
            return Ok(None);
        }
        let release: Release = serde_json::from_slice(&bytes)
            .map_err(|_| SiteError::new(ErrorCode::ParseError, "Unexpected release data"))?;
        if !release.html_url.starts_with(RELEASES) {
            return Err(SiteError::new(
                ErrorCode::ForbiddenUrl,
                "The release points somewhere else",
            ));
        }
        Ok(Some(release))
    }

    /// The EhTagTranslation database as JSON. Its license forbids shipping it with the application.
    pub async fn tag_translations(&self) -> Result<Vec<u8>, SiteError> {
        let url = self.github_url(
            "https://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json",
        );
        let (status, bytes) = self.fetch_github(url, MAX_TRANSLATION_BYTES).await?;
        if status != 200 {
            return Err(SiteError::new(
                ErrorCode::NetworkError,
                "Tag translations are not available",
            ));
        }
        Ok(bytes)
    }

    fn github_url(&self, address: &str) -> Url {
        let url = Url::parse(address).expect("valid static address");
        #[cfg(feature = "test-http-origin")]
        if let Some(origin) = &self.config.test_origin {
            let mut local = origin.clone();
            local.set_path(url.path());
            return local;
        }
        url
    }

    /// Requests to GitHub carry no cookies and nothing about the user or the account.
    async fn fetch_github(
        &self,
        mut url: Url,
        max_bytes: usize,
    ) -> Result<(u16, Vec<u8>), SiteError> {
        for _ in 0..=self.config.max_redirect_hops {
            self.validate_url(&url, RequestPurpose::GitHub)?;
            let response = self
                .http()
                .get(url.clone())
                .header(USER_AGENT, concat!("RHenTai/", env!("CARGO_PKG_VERSION")))
                .timeout(Duration::from_secs(180))
                .send()
                .await
                .map_err(|error| map_reqwest_error(error, false))?;
            let status = response.status();
            if status.is_redirection() {
                url = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|location| url.join(location).ok())
                    .ok_or_else(|| {
                        SiteError::new(ErrorCode::ForbiddenRedirect, "Invalid redirect")
                    })?;
                continue;
            }
            if status.as_u16() == 404 {
                return Ok((404, Vec::new()));
            }
            if matches!(status.as_u16(), 403 | 429) {
                return Err(SiteError::new(
                    ErrorCode::RateLimited,
                    "GitHub limits anonymous requests",
                ));
            }
            if !status.is_success() {
                return Err(SiteError::new(
                    ErrorCode::NetworkError,
                    "GitHub request failed",
                ));
            }
            return Ok((
                status.as_u16(),
                read_bounded_bytes(response, max_bytes, false).await?,
            ));
        }
        Err(SiteError::new(
            ErrorCode::ForbiddenRedirect,
            "Too many redirects",
        ))
    }

    /// Fetches a gallery detail page (`/g/{gid}/{token}/?p={thumb_page}&hc=1`),
    /// caches `(apiuid, apikey)` internally for rating submissions bound to `(site, gid, token)`
    /// and the captured request session generation/fingerprint, and returns the sanitized detail.
    pub async fn fetch_gallery_detail(
        &self,
        req: GalleryDetailRequest,
    ) -> Result<GalleryDetail, SiteError> {
        validate_gid_token(req.gid, &req.token)?;

        let mut req_ctx = self.capture_request_session_context();
        let mut url = self.base_url_for(req.site);
        url.set_path(&format!("/g/{}/{}/", req.gid, req.token));
        {
            let mut qp = url.query_pairs_mut();
            if let Some(p) = req.thumb_page.filter(|&p| p > 0) {
                qp.append_pair("p", &p.to_string());
            }
            qp.append_pair("hc", "1");
        }

        let resp = self
            .execute_get_with_session(
                &mut req_ctx,
                url,
                RequestPurpose::SiteHtml,
                self.config.max_html_bytes,
            )
            .await?;

        let parsed = parse_gallery_detail_html(
            &resp.body,
            resp.status,
            resp.content_type.as_deref(),
            req.gid,
            &req.token,
            req.site,
        )?;

        if let (Some(apiuid), Some(apikey)) = (parsed.apiuid, parsed.apikey) {
            self.store_rating_context(&req_ctx, req.site, req.gid, &req.token, apiuid, apikey);
        }

        Ok(parsed.detail)
    }

    /// Fetches all non-permanently-hidden comments for a gallery via `GET /g/{gid}/{token}/?hc=1`.
    pub async fn fetch_gallery_comments(
        &self,
        req: CommentListRequest,
    ) -> Result<Vec<GalleryComment>, SiteError> {
        validate_gid_token(req.gid, &req.token)?;

        let mut req_ctx = self.capture_request_session_context();
        let mut url = self.base_url_for(req.site);
        url.set_path(&format!("/g/{}/{}/", req.gid, req.token));
        url.query_pairs_mut().append_pair("hc", "1");

        let resp = self
            .execute_get_with_session(
                &mut req_ctx,
                url,
                RequestPurpose::SiteHtml,
                self.config.max_html_bytes,
            )
            .await?;

        // Also opportunistically update rating context if detail page has inline script vars
        if let Ok(full_detail) = parse_gallery_detail_html(
            &resp.body,
            resp.status,
            resp.content_type.as_deref(),
            req.gid,
            &req.token,
            req.site,
        ) {
            if let (Some(apiuid), Some(apikey)) = (full_detail.apiuid, full_detail.apikey) {
                self.store_rating_context(&req_ctx, req.site, req.gid, &req.token, apiuid, apikey);
            }
            return Ok(full_detail.detail.comments);
        }

        parse_gallery_comments_html(&resp.body, resp.status, resp.content_type.as_deref())
    }

    /// Posts a new comment to `/g/{gid}/{token}/` (`commenttext_new`) with same-site Referer/Origin
    /// and session cookies.
    ///
    /// Invariants:
    /// 1. Enforces `>= 10` characters rule and authenticated session check before network dispatch.
    /// 2. Acquires a pre-POST detail snapshot (`GET /g/{gid}/{token}/?hc=1`) under the same
    ///    `RequestSessionContext` generation; if pre-read fails, returns that error without
    ///    blindly dispatching the `POST`.
    /// 3. Dispatches the comment `POST` at most once (never auto-retries on timeout/network drop).
    /// 4. Verifies that the post-write detail response (or `301`/`302`/`303` confirmation `GET`)
    ///    occurs within the same session generation and exhibits a positive comment delta
    ///    (new comment ID or appended text on an existing comment ID) under the current user's
    ///    trusted identity (`showuser={member_id}` or `.c4` `[Edit]` link).
    pub async fn post_gallery_comment(
        &self,
        req: CommentPostRequest,
    ) -> Result<Vec<GalleryComment>, SiteError> {
        validate_gid_token(req.gid, &req.token)?;

        let trimmed = req.comment_text.trim();
        if trimmed.chars().count() < 10 {
            return Err(SiteError::new(
                ErrorCode::CommentRejected,
                "Comment text is too short (must be at least 10 characters)",
            ));
        }
        if trimmed.len() > 10_000 {
            return Err(SiteError::new(
                ErrorCode::InvalidRequest,
                "Comment text exceeds maximum length (10,000 bytes)",
            ));
        }

        let mut req_ctx = self.capture_request_session_context();
        if !req_ctx.authenticated {
            return Err(SiteError::new(
                ErrorCode::AuthRequired,
                "Must be logged in with valid session cookies before posting a comment",
            ));
        }
        let member_id = req_ctx.jar_snapshot.member_id_for_site(req.site);

        // Step 1: Pre-POST read of the gallery detail page under the same session generation
        // to establish a trusted baseline snapshot of the current user's existing comments.
        // If this pre-read fails, we MUST NOT blindly submit the POST.
        let mut pre_url = self.base_url_for(req.site);
        pre_url.set_path(&format!("/g/{}/{}/", req.gid, req.token));
        pre_url.query_pairs_mut().append_pair("hc", "1");

        let pre_resp = self
            .execute_get_with_session(
                &mut req_ctx,
                pre_url,
                RequestPurpose::SiteHtml,
                self.config.max_html_bytes,
            )
            .await?;

        self.ensure_same_session_generation(&req_ctx, false)?;

        let baseline_snapshot = extract_user_comment_snapshot_html(
            &pre_resp.body,
            pre_resp.status,
            pre_resp.content_type.as_deref(),
            req.gid,
            &req.token,
            req.site,
            member_id.as_deref(),
        )?;

        // Step 2: Dispatch the state-mutating comment POST under the exact same session generation.
        let mut url = self.base_url_for(req.site);
        url.set_path(&format!("/g/{}/{}/", req.gid, req.token));
        let origin_str = format!("{}://{}", url.scheme(), url.authority());
        let form_pairs = [("commenttext_new", trimmed)];

        let resp = self
            .execute_write_post(
                &mut req_ctx,
                url.clone(),
                RequestPurpose::SiteHtml,
                Some(&url),
                Some(&origin_str),
                WriteBody::Form(&form_pairs),
                self.config.max_html_bytes,
            )
            .await?;

        self.ensure_same_session_generation(&req_ctx, true)?;

        // Step 3: Validate the response HTML against the pre-POST baseline snapshot.
        validate_comment_post_response_html(
            &resp.body,
            resp.status,
            resp.content_type.as_deref(),
            req.gid,
            &req.token,
            req.site,
            trimmed,
            member_id.as_deref(),
            &baseline_snapshot,
        )
    }

    /// Submits a gallery rating (`0.5..=5.0` stars -> integer `1..=10`) to `api.php`
    /// using the session-bound `(apiuid, apikey)` extracted from the gallery detail page
    /// for the matching `(req.site, req.gid, req.token)`.
    /// Captures the session generation, cookie snapshot, and rating context atomically under a
    /// single lock acquisition so credentials and cookies can never be mixed across generations.
    pub async fn submit_gallery_rating(
        &self,
        req: RatingSubmitRequest,
    ) -> Result<RatingSubmitResult, SiteError> {
        validate_gid_token(req.gid, &req.token)?;

        let scaled = req.rating * 2.0;
        if !(1.0..=10.0).contains(&scaled) || (scaled.fract()).abs() > 1e-6 {
            return Err(SiteError::new(
                ErrorCode::InvalidRequest,
                "Rating must be between 0.5 and 5.0 in 0.5 increments",
            ));
        }
        let rating_int = scaled.round() as u8;

        let key = RatingContextKey {
            site: req.site,
            gid: req.gid,
            token: req.token.to_ascii_lowercase(),
        };

        // Atomically capture both the RequestSessionContext and the matching GalleryRatingContext
        // from the same SessionState lock so rating credentials and Cookie headers are guaranteed
        // to come from the exact same session generation.
        let (mut req_ctx, ctx) = {
            let mut session = self.session.lock().unwrap();
            let req_ctx = RequestSessionContext::from_state(&session);
            if !req_ctx.authenticated {
                return Err(SiteError::new(
                    ErrorCode::AuthRequired,
                    "Must be logged in with valid session cookies before submitting a gallery rating",
                ));
            }

            let candidate = session.rating_contexts.get(&key).cloned();
            let valid_ctx = match candidate {
                Some(c)
                    if c.site == req.site
                        && c.generation == req_ctx.generation
                        && c.session_fingerprint == req_ctx.session_fingerprint =>
                {
                    Some(c)
                }
                Some(_) => {
                    session.rating_contexts.remove(&key);
                    None
                }
                None => None,
            };

            let valid_ctx = valid_ctx.ok_or_else(|| {
                SiteError::new(
                    ErrorCode::AuthRequired,
                    "Gallery rating credentials (apiuid/apikey) are not bound for this site and session; load gallery detail on the target site while logged in first",
                )
            })?;

            (req_ctx, valid_ctx)
        };

        let api_url = self.api_url_for(req.site);
        let mut referer_url = self.base_url_for(req.site);
        referer_url.set_path(&format!("/g/{}/{}/", req.gid, req.token));
        let origin_str = format!("{}://{}", referer_url.scheme(), referer_url.authority());

        let payload = json!({
            "method": "rategallery",
            "apiuid": ctx.apiuid,
            "apikey": ctx.apikey,
            "gid": req.gid,
            "token": req.token,
            "rating": rating_int,
        });

        let resp = self
            .execute_write_post(
                &mut req_ctx,
                api_url,
                RequestPurpose::SiteApi,
                Some(&referer_url),
                Some(&origin_str),
                WriteBody::Json(&payload),
                self.config.max_api_bytes,
            )
            .await?;

        self.ensure_same_session_generation(&req_ctx, true)?;

        parse_rating_response_body(&resp.body, resp.status, resp.content_type.as_deref()).map_err(
            |mut e| {
                e.uncertain_outcome = true;
                e
            },
        )
    }

    /// Fetches an image viewer page (`/s/{page_token}/{gid}-{page}`), optionally appending
    /// `?nl={reload_key}` for normal image reload when requested.
    pub async fn fetch_image_page(
        &self,
        req: GalleryPageRequest,
    ) -> Result<GalleryImagePage, SiteError> {
        if req.gid == 0 || req.page == 0 {
            return Err(SiteError::new(
                ErrorCode::InvalidRequest,
                "gid and page must be positive integers",
            ));
        }
        if req.page_token.len() != 10 || !req.page_token.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(SiteError::new(
                ErrorCode::InvalidRequest,
                "page_token must be a 10-character lowercase hex string",
            ));
        }

        let mut req_ctx = self.capture_request_session_context();
        let mut url = self.base_url_for(req.site);
        url.set_path(&format!("/s/{}/{}-{}", req.page_token, req.gid, req.page));
        if let Some(nl) = req
            .reload_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            url.query_pairs_mut().append_pair("nl", nl);
        }

        let resp = self
            .execute_get_with_session(
                &mut req_ctx,
                url,
                RequestPurpose::SiteHtml,
                self.config.max_html_bytes,
            )
            .await?;

        parse_image_page_html(
            &resp.body,
            resp.status,
            resp.content_type.as_deref(),
            req.gid,
            req.page,
        )
    }

    /// Fetches the user's favorites page (`favorites.php`) with 10 favorite categories and gallery items.
    pub async fn fetch_favorites(
        &self,
        req: FavoritesListRequest,
    ) -> Result<FavoritesPage, SiteError> {
        let mut req_ctx = self.capture_request_session_context();
        if !req_ctx.authenticated {
            return Err(SiteError::new(
                ErrorCode::AuthRequired,
                "Must be logged in to view site favorites",
            ));
        }
        if let Some(cat) = req.favcat {
            if cat > 9 {
                return Err(SiteError::new(
                    ErrorCode::InvalidRequest,
                    "favcat must be between 0 and 9",
                ));
            }
        }

        let mut url = self.base_url_for(req.site);
        url.set_path("/favorites.php");
        {
            let mut qp = url.query_pairs_mut();
            if let Some(cat) = req.favcat {
                qp.append_pair("favcat", &cat.to_string());
            }
            if let Some(q) = req
                .query
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                qp.append_pair("f_search", q);
            }
            if let Some(next) = req.next.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                qp.append_pair("next", next);
            } else if let Some(prev) = req.prev.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                qp.append_pair("prev", prev);
            }
        }
        if url.query().is_some_and(|q| q.is_empty()) {
            url.set_query(None);
        }

        let resp = self
            .execute_get_with_session(
                &mut req_ctx,
                url,
                RequestPurpose::SiteHtml,
                self.config.max_html_bytes,
            )
            .await?;

        parse_favorites_page_html(&resp.body, resp.status, resp.content_type.as_deref())
    }

    /// Adds or moves a gallery into favorite category `0..=9` via `POST /gallerypopups.php?gid={gid}&t={token}&act=addfav`,
    /// then performs an independent same-session `GET /gallerypopups.php?gid={gid}&t={token}&act=addfav`
    /// readback to verify that the gallery's persisted server-side favorite category and note match.
    pub async fn set_favorite(
        &self,
        req: FavoritesSetRequest,
    ) -> Result<serde_json::Value, SiteError> {
        validate_gid_token(req.gid, &req.token)?;
        if req.favcat > 9 {
            return Err(SiteError::new(
                ErrorCode::InvalidRequest,
                "favcat must be between 0 and 9",
            ));
        }

        let mut req_ctx = self.capture_request_session_context();
        if !req_ctx.authenticated {
            return Err(SiteError::new(
                ErrorCode::AuthRequired,
                "Must be logged in to modify favorites",
            ));
        }

        let mut url = self.base_url_for(req.site);
        url.set_path("/gallerypopups.php");
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("gid", &req.gid.to_string());
            qp.append_pair("t", &req.token);
            qp.append_pair("act", "addfav");
        }

        let origin_str = format!("{}://{}", url.scheme(), url.authority());
        let favcat_str = req.favcat.to_string();
        let note_str = req.note.as_deref().unwrap_or("").trim();
        let form_pairs = [
            ("favcat", favcat_str.as_str()),
            ("favnote", note_str),
            ("apply", "Add to Favorites"),
            ("update", "1"),
        ];

        let resp = self
            .execute_write_post(
                &mut req_ctx,
                url.clone(),
                RequestPurpose::SiteHtml,
                Some(&url),
                Some(&origin_str),
                WriteBody::Form(&form_pairs),
                self.config.max_html_bytes,
            )
            .await?;

        self.ensure_same_session_generation(&req_ctx, true)?;

        // Step 1: Inspect the POST response ONLY for explicit upstream rejection.
        // An echoed form or script in the POST response never proves server-side persistence.
        inspect_favorites_post_response_for_rejection(
            &resp.body,
            resp.status,
            resp.content_type.as_deref(),
        )?;

        // Step 2: Independent same-session GET readback of the gallery's current favorite state.
        self.confirm_favorite_popup_state_via_get(
            &mut req_ctx,
            url,
            Some(req.favcat),
            Some(note_str),
        )
        .await?;

        Ok(json!({
            "gid": req.gid,
            "token": req.token,
            "favcat": req.favcat,
            "updated": true
        }))
    }

    /// Removes a gallery from favorites (`favcat=favdel`) via `POST /gallerypopups.php?gid={gid}&t={token}&act=addfav`,
    /// then performs an independent same-session `GET /gallerypopups.php?gid={gid}&t={token}&act=addfav`
    /// readback to verify that the gallery is no longer favorited on the server.
    pub async fn remove_favorite(
        &self,
        req: FavoritesRemoveRequest,
    ) -> Result<serde_json::Value, SiteError> {
        validate_gid_token(req.gid, &req.token)?;

        let mut req_ctx = self.capture_request_session_context();
        if !req_ctx.authenticated {
            return Err(SiteError::new(
                ErrorCode::AuthRequired,
                "Must be logged in to remove favorites",
            ));
        }

        let mut url = self.base_url_for(req.site);
        url.set_path("/gallerypopups.php");
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("gid", &req.gid.to_string());
            qp.append_pair("t", &req.token);
            qp.append_pair("act", "addfav");
        }

        let origin_str = format!("{}://{}", url.scheme(), url.authority());
        let form_pairs = [
            ("favcat", "favdel"),
            ("favnote", ""),
            ("apply", "Apply Changes"),
            ("update", "1"),
        ];

        let resp = self
            .execute_write_post(
                &mut req_ctx,
                url.clone(),
                RequestPurpose::SiteHtml,
                Some(&url),
                Some(&origin_str),
                WriteBody::Form(&form_pairs),
                self.config.max_html_bytes,
            )
            .await?;

        self.ensure_same_session_generation(&req_ctx, true)?;

        // Step 1: Inspect the POST response ONLY for explicit upstream rejection.
        inspect_favorites_post_response_for_rejection(
            &resp.body,
            resp.status,
            resp.content_type.as_deref(),
        )?;

        // Step 2: Independent same-session GET readback of the gallery's current favorite state.
        self.confirm_favorite_popup_state_via_get(&mut req_ctx, url, None, Some(""))
            .await?;

        Ok(json!({
            "gid": req.gid,
            "token": req.token,
            "removed": true
        }))
    }

    /// Performs an independent post-write `GET /gallerypopups.php?gid={gid}&t={token}&act=addfav`
    /// under the exact same `RequestSessionContext` generation and verifies that the server's
    /// current `FavoritePopupState` matches `expected_favcat` and `expected_note`.
    /// Any readback failure, session generation change, script/error/unknown HTML, or state
    /// mismatch returns `WriteUncertain` (`uncertain_outcome = true`) without replaying the POST.
    async fn confirm_favorite_popup_state_via_get(
        &self,
        req_ctx: &mut RequestSessionContext,
        popup_url: Url,
        expected_favcat: Option<u8>,
        expected_note: Option<&str>,
    ) -> Result<(), SiteError> {
        self.throttle_html().await;
        self.ensure_same_session_generation(req_ctx, true)?;

        let get_resp = self
            .execute_get_once(
                req_ctx,
                popup_url,
                RequestPurpose::SiteHtml,
                self.config.max_html_bytes,
                true,
            )
            .await
            .map_err(|e| SiteError::uncertain(ErrorCode::WriteUncertain, e.message))?;

        self.ensure_same_session_generation(req_ctx, true)?;

        let state = parse_favorite_popup_form_html(
            &get_resp.body,
            get_resp.status,
            get_resp.content_type.as_deref(),
        )
        .map_err(|e| {
            SiteError::uncertain(
                ErrorCode::WriteUncertain,
                format!(
                    "Independent GET readback of favorites popup failed to produce a verifiable form#galpop state: {}",
                    e.message
                ),
            )
        })?;

        if !verify_favorite_popup_state_matches(&state, expected_favcat, expected_note) {
            return Err(SiteError::uncertain(
                ErrorCode::WriteUncertain,
                format!(
                    "Independent GET readback of favorites popup did not match requested mutation (current_favcat={:?}, has_favdel={}, expected_favcat={:?}, note_matched={})",
                    state.current_favcat,
                    state.has_favdel_option,
                    expected_favcat,
                    expected_note.is_none_or(|n| state.note == n.trim())
                ),
            ));
        }

        Ok(())
    }
}

enum WriteBody<'a> {
    Form(&'a [(&'a str, &'a str)]),
    Json(&'a serde_json::Value),
}

fn validate_gid_token(gid: u64, token: &str) -> Result<(), SiteError> {
    if gid == 0 {
        return Err(SiteError::new(
            ErrorCode::InvalidRequest,
            "gid must be a positive integer",
        ));
    }
    if token.len() != 10 || !token.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(SiteError::new(
            ErrorCode::InvalidRequest,
            "token must be a 10-character hex string",
        ));
    }
    Ok(())
}

fn map_reqwest_error(err: reqwest::Error, is_write: bool) -> SiteError {
    let code = if err.is_timeout() {
        ErrorCode::RequestTimeout
    } else {
        ErrorCode::NetworkError
    };
    let msg = format!(
        "Network request failed: {}",
        redact_sensitive(&err.to_string())
    );
    if is_write {
        SiteError::uncertain(code, msg)
    } else {
        SiteError::new(code, msg)
    }
}

async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
    is_write: bool,
) -> Result<Vec<u8>, SiteError> {
    let make_size_err = |msg: String| {
        if is_write {
            SiteError::uncertain(ErrorCode::ResponseTooLarge, msg)
        } else {
            SiteError::new(ErrorCode::ResponseTooLarge, msg)
        }
    };

    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(make_size_err(format!(
                "Upstream Content-Length {} exceeds maximum {} bytes",
                len, max_bytes
            )));
        }
    }

    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| map_reqwest_error(e, is_write))?
    {
        if buf.len() + chunk.len() > max_bytes {
            return Err(make_size_err(format!(
                "Upstream response body exceeded maximum {} bytes",
                max_bytes
            )));
        }
        buf.extend_from_slice(&chunk);
    }

    Ok(buf)
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn production_http_builder_disables_internal_reqwest_retry() {
        let retry_policy = SiteClient::configured_retry_policy();
        let retry_debug = format!("{:?}", retry_policy);
        // reqwest::retry::never() sets `classifier: Never` and `budget: None` (as opposed to `classifier: ProtocolNacks`)
        assert!(
            retry_debug.contains("classifier: Never") && retry_debug.contains("budget: None"),
            "Expected reqwest::retry::Builder debug output to show Classifier::Never and budget: None, got: {}",
            retry_debug
        );

        let config = SiteClientConfig::default();
        let builder = SiteClient::configured_http_builder(&config);
        let builder_debug = format!("{:?}", builder);
        assert!(
            builder_debug.contains("redirect_policy: Policy(None)"),
            "Expected reqwest::ClientBuilder debug output to disable automatic redirects, got: {}",
            builder_debug
        );
    }
}
