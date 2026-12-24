use serde::{Deserialize, Serialize};
use url::Url;

/// Which E-Hentai site mode is targeted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SiteKind {
    #[default]
    Eh,
    Ex,
}

impl SiteKind {
    pub fn host(self) -> &'static str {
        match self {
            SiteKind::Eh => "e-hentai.org",
            SiteKind::Ex => "exhentai.org",
        }
    }

    pub fn api_host(self) -> &'static str {
        match self {
            SiteKind::Eh => "api.e-hentai.org",
            SiteKind::Ex => "exhentai.org",
        }
    }

    pub fn base_url(self) -> &'static str {
        match self {
            SiteKind::Eh => "https://e-hentai.org",
            SiteKind::Ex => "https://exhentai.org",
        }
    }

    pub fn api_url(self) -> &'static str {
        match self {
            SiteKind::Eh => "https://api.e-hentai.org/api.php",
            SiteKind::Ex => "https://exhentai.org/api.php",
        }
    }
}

/// Fixed network request purpose used to enforce strict host & scheme allowlists
/// and prevent arbitrary URL requests or credential leakage to CDN hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestPurpose {
    /// HTML page or form submission on E-Hentai / ExHentai (`e-hentai.org`, `exhentai.org`).
    SiteHtml,
    /// JSON API endpoint (`api.e-hentai.org/api.php`, `exhentai.org/api.php`).
    SiteApi,
    /// Image or thumbnail binary fetch (CDN / hath.network / ehgt.org / s.exhentai.org).
    /// Must NEVER include site authentication cookies.
    ImageAsset,
    /// Release information and tag translations. Never carries cookies.
    GitHub,
}

/// Validates whether a target URL is permitted for the given `RequestPurpose`.
/// In default production builds, only `https` and allowlisted hosts for the specific purpose
/// are permitted.
pub fn validate_url_for_purpose(
    url: &Url,
    purpose: RequestPurpose,
    #[cfg(feature = "test-http-origin")] test_origin: Option<&Url>,
) -> Result<(), String> {
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URLs with embedded credentials are forbidden".to_string());
    }

    #[cfg(feature = "test-http-origin")]
    if let Some(allowed_test) = test_origin {
        if is_matching_test_origin(url, allowed_test) {
            return Ok(());
        }
    }

    if url.scheme() != "https" {
        return Err(format!(
            "Disallowed URL scheme '{}': only https is permitted",
            url.scheme()
        ));
    }

    if let Some(port) = url.port() {
        if port != 443 {
            return Err(format!("Disallowed non-standard HTTPS port {}", port));
        }
    }

    let host = url
        .host_str()
        .ok_or_else(|| "URL is missing host".to_string())?
        .to_ascii_lowercase();

    let allowed = match purpose {
        RequestPurpose::SiteHtml => matches!(host.as_str(), "e-hentai.org" | "exhentai.org"),
        RequestPurpose::SiteApi => {
            matches!(
                host.as_str(),
                "api.e-hentai.org" | "e-hentai.org" | "exhentai.org"
            ) && url.path() == "/api.php"
        }
        RequestPurpose::ImageAsset => is_allowed_image_host(&host),
        RequestPurpose::GitHub => matches!(
            host.as_str(),
            "github.com"
                | "api.github.com"
                | "release-assets.githubusercontent.com"
                | "objects.githubusercontent.com"
        ),
    };

    if !allowed {
        return Err(format!(
            "Host '{}' (path '{}') is not allowlisted for {:?}",
            host,
            url.path(),
            purpose
        ));
    }

    Ok(())
}

pub fn is_allowed_auth_cookie_domain(domain: &str) -> bool {
    let clean = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    matches!(
        clean.as_str(),
        "e-hentai.org" | "exhentai.org" | "forums.e-hentai.org"
    )
}

pub fn is_auth_cookie_target_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "e-hentai.org" | "api.e-hentai.org" | "exhentai.org"
    )
}

/// ExHentai's own sign-on endpoint: a visitor without a current `igneous` cookie is redirected here,
/// and the forum sends the browser back to ExHentai with fresh cookies. Exact host and path only.
pub(crate) fn is_ex_handoff_endpoint(
    url: &Url,
    #[cfg(feature = "test-http-origin")] test_origin: Option<&Url>,
) -> bool {
    #[cfg(feature = "test-http-origin")]
    if test_origin.is_some_and(|t| is_matching_test_origin(url, t)) {
        return url.path() == "/remoteapi.php";
    }
    is_plain_https(url)
        && url.host_str() == Some("forums.e-hentai.org")
        && url.path() == "/remoteapi.php"
}

pub(crate) fn is_ex_site_url(
    url: &Url,
    #[cfg(feature = "test-http-origin")] test_origin: Option<&Url>,
) -> bool {
    #[cfg(feature = "test-http-origin")]
    if test_origin.is_some_and(|t| is_matching_test_origin(url, t)) {
        return url.path() != "/remoteapi.php";
    }
    is_plain_https(url) && url.host_str() == Some("exhentai.org")
}

fn is_plain_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

pub fn is_allowed_image_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    lower == "ehgt.org"
        || lower.ends_with(".ehgt.org")
        || lower == "s.exhentai.org"
        || lower.ends_with(".hath.network")
        || lower == "e-hentai.org"
        || lower == "exhentai.org"
}

#[cfg(feature = "test-http-origin")]
pub fn is_matching_test_origin(url: &Url, allowed_test: &Url) -> bool {
    url.scheme() == allowed_test.scheme()
        && url.host_str() == allowed_test.host_str()
        && url.port_or_known_default() == allowed_test.port_or_known_default()
        && matches!(url.host_str(), Some("127.0.0.1") | Some("localhost"))
}

/// Allowed session cookie names accepted from login / session updates.
pub const ALLOWED_SESSION_COOKIE_NAMES: &[&str] = &[
    "ipb_member_id",
    "ipb_pass_hash",
    "igneous",
    "sk",
    "hath_perks",
    "nw",
    "sl",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    #[serde(default = "default_cookie_path")]
    pub path: String,
    #[serde(default = "default_true")]
    pub secure: bool,
    #[serde(default)]
    pub host_only: bool,
    /// Optional expiration timestamp as UNIX epoch seconds (`None` = session cookie).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "expirationDate"
    )]
    pub expiration_date: Option<i64>,
}

fn default_cookie_path() -> String {
    "/".to_string()
}

fn default_true() -> bool {
    true
}

fn current_unix_timestamp_secs() -> i64 {
    cookie::time::OffsetDateTime::now_utc().unix_timestamp()
}

fn is_cookie_expired_at(expiration_date: Option<i64>, now_epoch_secs: i64) -> bool {
    match expiration_date {
        Some(exp) => exp <= now_epoch_secs,
        None => false,
    }
}

/// Non-sensitive summary of the current in-memory session state.
/// Never includes raw cookie values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStatusSnapshot {
    pub authenticated: bool,
    pub has_ex_access: bool,
    pub cookie_names: Vec<String>,
    pub domains: Vec<String>,
    #[serde(default)]
    pub generation: u64,
}

/// Policy-enforced in-memory cookie jar.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CookieJar {
    cookies: Vec<StoredCookie>,
}

impl CookieJar {
    pub fn new() -> Self {
        Self {
            cookies: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.cookies.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    /// Returns a snapshot of the non-expired cookies currently held in the jar.
    pub fn cookies_snapshot(&self) -> Vec<StoredCookie> {
        let now = current_unix_timestamp_secs();
        self.cookies
            .iter()
            .filter(|c| {
                is_usable_cookie_value(&c.value) && !is_cookie_expired_at(c.expiration_date, now)
            })
            .cloned()
            .collect()
    }

    /// Normalizes a cookie domain and path and validates against the allowlist.
    fn normalize_domain_and_path(domain: &str, path: &str) -> Result<(String, String), String> {
        let normalized_domain = domain.trim().trim_start_matches('.').to_ascii_lowercase();
        if !is_allowed_auth_cookie_domain(&normalized_domain) {
            return Err(format!(
                "Cookie domain '{}' is not in the allowlist",
                domain
            ));
        }
        let trimmed_path = path.trim();
        let normalized_path = if trimmed_path.is_empty() || !trimmed_path.starts_with('/') {
            "/".to_string()
        } else {
            trimmed_path.to_string()
        };
        Ok((normalized_domain, normalized_path))
    }

    /// Removes a cookie matching the normalized `(name, domain, path)` identity.
    pub fn remove_cookie_identity(
        &mut self,
        name: &str,
        domain: &str,
        path: &str,
    ) -> Result<(), String> {
        let name = name.trim();
        if !ALLOWED_SESSION_COOKIE_NAMES.contains(&name) {
            return Err(format!("Cookie name '{}' is not in the allowlist", name));
        }
        let (normalized_domain, normalized_path) = Self::normalize_domain_and_path(domain, path)?;
        self.cookies.retain(|c| {
            !(c.name == name && c.domain == normalized_domain && c.path == normalized_path)
        });
        Ok(())
    }

    /// Sets or updates a cookie after validating and normalizing domain, path, and name allowlist.
    /// If the value represents a deletion sentinel (`""`, `"deleted"`, `"mystery"`) or has an
    /// already-expired `expiration_date`, removes only the cookie matching the normalized
    /// `(name, domain, path)` identity.
    pub fn upsert_cookie(&mut self, mut cookie: StoredCookie) -> Result<(), String> {
        let name = cookie.name.trim().to_string();
        if !ALLOWED_SESSION_COOKIE_NAMES.contains(&name.as_str()) {
            return Err(format!("Cookie name '{}' is not in the allowlist", name));
        }

        let (normalized_domain, normalized_path) =
            Self::normalize_domain_and_path(&cookie.domain, &cookie.path)?;

        let value = cookie.value.trim().to_string();
        let now = current_unix_timestamp_secs();
        if value.is_empty()
            || value == "deleted"
            || value == "mystery"
            || is_cookie_expired_at(cookie.expiration_date, now)
        {
            self.cookies.retain(|c| {
                !(c.name == name && c.domain == normalized_domain && c.path == normalized_path)
            });
            return Ok(());
        }

        cookie.name = name;
        cookie.value = value;
        cookie.domain = normalized_domain;
        cookie.path = normalized_path;

        if let Some(existing) = self
            .cookies
            .iter_mut()
            .find(|c| c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path)
        {
            *existing = cookie;
        } else {
            self.cookies.push(cookie);
        }
        Ok(())
    }

    /// Replaces cookies from an explicit `session.set_cookies` call.
    pub fn set_cookies(
        &mut self,
        incoming: Vec<StoredCookie>,
    ) -> Result<SessionStatusSnapshot, String> {
        let mut next = CookieJar::new();
        for c in incoming {
            next.upsert_cookie(c)?;
        }
        let now = current_unix_timestamp_secs();
        for auth_name in ["ipb_member_id", "ipb_pass_hash"] {
            let mut distinct_vals: Vec<&str> = next
                .cookies
                .iter()
                .filter(|c| {
                    c.name == auth_name
                        && is_usable_cookie_value(&c.value)
                        && !is_cookie_expired_at(c.expiration_date, now)
                })
                .map(|c| c.value.as_str())
                .collect();
            distinct_vals.sort_unstable();
            distinct_vals.dedup();
            if distinct_vals.len() > 1 {
                return Err(format!(
                    "Conflicting '{}' values across cookie domains/paths are not allowed",
                    auth_name
                ));
            }
        }
        self.cookies = next.cookies;
        Ok(self.status())
    }

    /// Processes `Set-Cookie` headers from a trusted response URL.
    /// Rejects cookies for other domains or cookies outside the name allowlist.
    /// Respects RFC 6265 `Max-Age` (taking precedence over `Expires`) and `Expires`,
    /// removing cookies matched by normalized `(name, domain, path)` when expired or deleted.
    pub fn update_from_response_headers<'a, I>(
        &mut self,
        response_url: &Url,
        set_cookie_headers: I,
        #[cfg(feature = "test-http-origin")] test_origin: Option<&Url>,
    ) where
        I: IntoIterator<Item = &'a str>,
    {
        let Some(resp_host) = response_url.host_str().map(|h| h.to_ascii_lowercase()) else {
            return;
        };

        #[cfg(feature = "test-http-origin")]
        let is_test = test_origin
            .map(|t| is_matching_test_origin(response_url, t))
            .unwrap_or(false);
        #[cfg(not(feature = "test-http-origin"))]
        let is_test = false;

        if !is_test && !is_auth_cookie_target_host(&resp_host) {
            return;
        };

        let now = cookie::time::OffsetDateTime::now_utc();
        let default_req_path = default_cookie_path_for_request(response_url.path());

        for header_val in set_cookie_headers {
            let Ok(parsed) = cookie::Cookie::parse(header_val) else {
                continue;
            };
            let name = parsed.name().trim().to_string();
            if !ALLOWED_SESSION_COOKIE_NAMES.contains(&name.as_str()) {
                continue;
            }
            let value = parsed.value().trim().to_string();
            let raw_path = parsed
                .path()
                .map(str::trim)
                .filter(|p| p.starts_with('/'))
                .unwrap_or(&default_req_path);
            let path = raw_path.to_string();
            let secure = parsed.secure().unwrap_or(response_url.scheme() == "https");

            let (domain, host_only) = if let Some(dom) = parsed.domain() {
                let clean_dom = dom.trim().trim_start_matches('.').to_ascii_lowercase();
                if !is_test && !domain_matches(&resp_host, &clean_dom) {
                    continue;
                }
                let effective_dom = if is_test && !is_allowed_auth_cookie_domain(&clean_dom) {
                    "e-hentai.org".to_string()
                } else {
                    clean_dom
                };
                (effective_dom, false)
            } else {
                let effective_dom = if is_test || resp_host == "api.e-hentai.org" {
                    "e-hentai.org".to_string()
                } else {
                    resp_host.clone()
                };
                (effective_dom, true)
            };

            let (is_expired, expiration_date) = if let Some(max_age) = parsed.max_age() {
                // RFC 6265 §5.3 step 3: If the attribute-list contains an attribute with an
                // attribute-name of "Max-Age", ignore "Expires" and check if delta-seconds <= 0.
                if max_age <= cookie::time::Duration::ZERO {
                    (true, None)
                } else {
                    let exp_ts = now.unix_timestamp().saturating_add(max_age.whole_seconds());
                    (false, Some(exp_ts))
                }
            } else if has_raw_cookie_attr(header_val, "max-age") {
                // Unparseable Max-Age attribute: ignore Max-Age and fall back to Expires if present
                (
                    is_expires_in_past(&parsed, header_val, now),
                    parsed.expires_datetime().map(|dt| dt.unix_timestamp()),
                )
            } else {
                (
                    is_expires_in_past(&parsed, header_val, now),
                    parsed.expires_datetime().map(|dt| dt.unix_timestamp()),
                )
            };

            if is_expired || value.is_empty() || value == "deleted" || value == "mystery" {
                let _ = self.remove_cookie_identity(&name, &domain, &path);
                continue;
            }

            let _ = self.upsert_cookie(StoredCookie {
                name,
                value,
                domain,
                path,
                secure,
                host_only,
                expiration_date,
            });
        }
    }

    /// Builds the `Cookie` header value for a request URL and purpose.
    /// Returns `None` if `purpose == RequestPurpose::ImageAsset` or if the host is not an
    /// authenticated site host.
    pub fn cookie_header_for_url(
        &self,
        url: &Url,
        purpose: RequestPurpose,
        #[cfg(feature = "test-http-origin")] test_origin: Option<&Url>,
    ) -> Option<String> {
        if purpose == RequestPurpose::ImageAsset {
            return None;
        }

        let host = url.host_str()?.to_ascii_lowercase();
        let path = if url.path().is_empty() {
            "/"
        } else {
            url.path()
        };
        let is_https = url.scheme() == "https";

        #[cfg(feature = "test-http-origin")]
        let is_test = test_origin
            .map(|t| is_matching_test_origin(url, t))
            .unwrap_or(false);
        #[cfg(not(feature = "test-http-origin"))]
        let is_test = false;

        let is_handoff = is_ex_handoff_endpoint(
            url,
            #[cfg(feature = "test-http-origin")]
            test_origin,
        );
        if !is_test && !is_handoff && !is_auth_cookie_target_host(&host) {
            return None;
        }

        let now = current_unix_timestamp_secs();
        let mut pairs = Vec::new();
        let mut seen_names = Vec::new();
        for c in &self.cookies {
            if !is_usable_cookie_value(&c.value) || is_cookie_expired_at(c.expiration_date, now) {
                continue;
            }

            // Enforce Secure attribute on non-HTTPS unless explicitly targeting the local test origin
            if c.secure && !is_https && !is_test {
                continue;
            }

            if !path_matches(path, &c.path) {
                continue;
            }

            let domain_ok = if is_test {
                true
            } else if c.host_only {
                host == c.domain
            } else {
                domain_matches(&host, &c.domain)
            };

            if domain_ok && !seen_names.contains(&c.name) {
                seen_names.push(c.name.clone());
                pairs.push(format!("{}={}", c.name, c.value));
            }
        }

        if pairs.is_empty() {
            None
        } else {
            Some(pairs.join("; "))
        }
    }

    pub fn status(&self) -> SessionStatusSnapshot {
        let now = current_unix_timestamp_secs();
        let mut names: Vec<String> = self
            .cookies
            .iter()
            .filter(|c| {
                is_usable_cookie_value(&c.value) && !is_cookie_expired_at(c.expiration_date, now)
            })
            .map(|c| c.name.clone())
            .collect();
        names.sort();
        names.dedup();

        let mut domains: Vec<String> = self
            .cookies
            .iter()
            .filter(|c| {
                is_usable_cookie_value(&c.value) && !is_cookie_expired_at(c.expiration_date, now)
            })
            .map(|c| c.domain.clone())
            .collect();
        domains.sort();
        domains.dedup();

        let has_eh_auth = self.has_site_auth_cookies("e-hentai.org", now);
        let has_ex_auth = self.has_site_auth_cookies("exhentai.org", now);
        let eh_has_any_ipb = self.has_any_ipb_cookie("e-hentai.org", now);
        let ex_has_any_ipb = self.has_any_ipb_cookie("exhentai.org", now);
        let eh_ok = !eh_has_any_ipb || has_eh_auth;
        let ex_ok = !ex_has_any_ipb || has_ex_auth;

        let has_igneous = self.cookies.iter().any(|c| {
            c.name == "igneous"
                && c.domain == "exhentai.org"
                && c.path == "/"
                && is_usable_cookie_value(&c.value)
                && !is_cookie_expired_at(c.expiration_date, now)
        });

        let authenticated = (has_eh_auth || has_ex_auth) && eh_ok && ex_ok;
        let has_ex_access = authenticated && has_igneous;

        SessionStatusSnapshot {
            authenticated,
            has_ex_access,
            cookie_names: names,
            domains,
            generation: 0,
        }
    }

    fn has_any_ipb_cookie(&self, site_domain: &str, now_epoch_secs: i64) -> bool {
        self.cookies.iter().any(|c| {
            c.domain == site_domain
                && matches!(c.name.as_str(), "ipb_member_id" | "ipb_pass_hash")
                && is_usable_cookie_value(&c.value)
                && !is_cookie_expired_at(c.expiration_date, now_epoch_secs)
        })
    }

    fn has_site_auth_cookies(&self, site_domain: &str, now_epoch_secs: i64) -> bool {
        let has_member = self.cookies.iter().any(|c| {
            c.name == "ipb_member_id"
                && c.domain == site_domain
                && c.path == "/"
                && is_usable_cookie_value(&c.value)
                && !is_cookie_expired_at(c.expiration_date, now_epoch_secs)
        });
        let has_pass = self.cookies.iter().any(|c| {
            c.name == "ipb_pass_hash"
                && c.domain == site_domain
                && c.path == "/"
                && is_usable_cookie_value(&c.value)
                && !is_cookie_expired_at(c.expiration_date, now_epoch_secs)
        });
        has_member && has_pass
    }

    /// Returns a deterministic fingerprint of the current authentication cookies
    /// (`ipb_member_id`, `ipb_pass_hash`, `igneous`) so session-scoped caches can detect
    /// any account/session mutation (including `Set-Cookie` updates or deletions).
    pub(crate) fn session_fingerprint(&self) -> Vec<(String, String, String, String)> {
        let now = current_unix_timestamp_secs();
        let mut items: Vec<(String, String, String, String)> = self
            .cookies
            .iter()
            .filter(|c| {
                matches!(
                    c.name.as_str(),
                    "ipb_member_id" | "ipb_pass_hash" | "igneous"
                ) && is_usable_cookie_value(&c.value)
                    && !is_cookie_expired_at(c.expiration_date, now)
            })
            .map(|c| {
                (
                    c.name.clone(),
                    c.domain.clone(),
                    c.path.clone(),
                    c.value.clone(),
                )
            })
            .collect();
        items.sort();
        items
    }

    /// Returns the `ipb_member_id` value for the given site (falling back to `e-hentai.org` if not set on `exhentai.org`).
    pub fn member_id_for_site(&self, site: SiteKind) -> Option<String> {
        let now = current_unix_timestamp_secs();
        let target_domain = site.host();
        self.cookies
            .iter()
            .find(|c| {
                c.name == "ipb_member_id"
                    && c.domain == target_domain
                    && c.path == "/"
                    && is_usable_cookie_value(&c.value)
                    && !is_cookie_expired_at(c.expiration_date, now)
            })
            .or_else(|| {
                self.cookies.iter().find(|c| {
                    c.name == "ipb_member_id"
                        && c.path == "/"
                        && is_usable_cookie_value(&c.value)
                        && !is_cookie_expired_at(c.expiration_date, now)
                })
            })
            .map(|c| c.value.clone())
    }
}

fn is_usable_cookie_value(val: &str) -> bool {
    let trimmed = val.trim();
    !trimmed.is_empty() && trimmed != "deleted" && trimmed != "mystery"
}

fn has_raw_cookie_attr(header_val: &str, attr_name_lower: &str) -> bool {
    for part in header_val.split(';').skip(1) {
        let key = part.split('=').next().unwrap_or("").trim();
        if key.eq_ignore_ascii_case(attr_name_lower) {
            return true;
        }
    }
    false
}

fn is_expires_in_past(
    parsed: &cookie::Cookie<'_>,
    header_val: &str,
    now: cookie::time::OffsetDateTime,
) -> bool {
    if let Some(exp_dt) = parsed.expires_datetime() {
        return exp_dt <= now;
    }
    // Check if an Expires attribute was provided with Unix epoch or pre-1970 year that cookie crate rejected
    for part in header_val.split(';').skip(1) {
        if let Some((k, v)) = part.split_once('=') {
            if k.trim().eq_ignore_ascii_case("expires") {
                let v_trim = v.trim();
                if v_trim == "0" || v_trim.starts_with('-') {
                    return true;
                }
            }
        }
    }
    false
}

/// Computes the default cookie path per RFC 6265 §5.1.4 from the request URI path.
fn default_cookie_path_for_request(uri_path: &str) -> String {
    if uri_path.is_empty() || !uri_path.starts_with('/') {
        return "/".to_string();
    }
    if uri_path == "/" {
        return "/".to_string();
    }
    match uri_path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(last_slash) => uri_path[..last_slash].to_string(),
    }
}

fn domain_matches(request_host: &str, cookie_domain: &str) -> bool {
    if request_host == cookie_domain {
        return true;
    }
    if let Some(prefix) = request_host.strip_suffix(cookie_domain) {
        return prefix.ends_with('.');
    }
    false
}

fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    if cookie_path == "/" || request_path == cookie_path {
        return true;
    }
    if let Some(rest) = request_path.strip_prefix(cookie_path) {
        return cookie_path.ends_with('/') || rest.starts_with('/');
    }
    false
}

#[cfg(test)]
mod handoff_tests {
    use super::*;

    fn endpoint(url: &str) -> bool {
        is_ex_handoff_endpoint(
            &Url::parse(url).unwrap(),
            #[cfg(feature = "test-http-origin")]
            None,
        )
    }

    fn header(jar: &CookieJar, url: &str) -> Option<String> {
        jar.cookie_header_for_url(
            &Url::parse(url).unwrap(),
            RequestPurpose::SiteHtml,
            #[cfg(feature = "test-http-origin")]
            None,
        )
    }

    #[test]
    fn handoff_is_limited_to_the_exact_forum_endpoint_and_never_leaks_ex_cookies() {
        assert!(endpoint("https://forums.e-hentai.org/remoteapi.php?ex=abc"));
        for url in [
            "http://forums.e-hentai.org/remoteapi.php",
            "https://forums.e-hentai.org/index.php",
            "https://forums.e-hentai.org/remoteapi.php/x",
            "https://forums.e-hentai.org:8443/remoteapi.php",
            "https://u:p@forums.e-hentai.org/remoteapi.php",
            "https://forums.e-hentai.org.evil.test/remoteapi.php",
        ] {
            assert!(!endpoint(url), "{url}");
        }

        let mut jar = CookieJar::new();
        for (name, domain, host_only) in [
            ("ipb_member_id", "e-hentai.org", false),
            ("ipb_pass_hash", "e-hentai.org", false),
            ("sk", "e-hentai.org", true),
            ("igneous", "exhentai.org", false),
        ] {
            jar.upsert_cookie(StoredCookie {
                name: name.into(),
                value: "v".into(),
                domain: domain.into(),
                path: "/".into(),
                secure: true,
                host_only,
                expiration_date: None,
            })
            .unwrap();
        }
        assert_eq!(
            header(&jar, "https://forums.e-hentai.org/remoteapi.php?ex=abc").as_deref(),
            Some("ipb_member_id=v; ipb_pass_hash=v")
        );
        assert_eq!(header(&jar, "https://forums.e-hentai.org/index.php"), None);
    }
}
