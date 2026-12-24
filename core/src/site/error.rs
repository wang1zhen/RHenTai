use crate::{redact_sensitive, ErrorCode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default)]
    pub uncertain_outcome: bool,
}

impl SiteError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: redact_sensitive(&message.into()),
            uncertain_outcome: false,
        }
    }

    pub fn uncertain(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: redact_sensitive(&message.into()),
            uncertain_outcome: true,
        }
    }
}

/// Checks an upstream HTML or plain-text response body (along with status code and content-type)
/// for known E-Hentai / ExHentai error conditions before attempting structural DOM parsing.
pub fn classify_upstream_html(
    status: u16,
    content_type: Option<&str>,
    body: &str,
) -> Result<(), SiteError> {
    let trimmed = body.trim();

    // 1. Empty / blank body or Sad Panda image response on an HTML page
    if trimmed.is_empty() {
        return Err(SiteError::new(
            ErrorCode::ExAccessDenied,
            "Upstream returned an empty response (Sad Panda / ExHentai access denied or login required)",
        ));
    }

    if let Some(ct) = content_type {
        let ct_lower = ct.to_ascii_lowercase();
        if ct_lower.starts_with("image/") {
            return Err(SiteError::new(
                ErrorCode::ExAccessDenied,
                "Upstream returned an image instead of HTML (Sad Panda / ExHentai access denied)",
            ));
        }
    }

    // 2. IP ban / temporary restriction
    if trimmed.starts_with("Your IP address has been")
        || trimmed.starts_with("This IP address has been")
        || body.contains("Your IP address has been temporarily banned")
        || body.contains("This IP address has been temporarily locked")
    {
        return Err(SiteError::new(
            ErrorCode::IpBanned,
            format!("Upstream IP restriction: {}", first_line_preview(trimmed)),
        ));
    }

    // 3. Quota / image viewing limit exceeded
    if trimmed.starts_with("You have exceeded your image viewing limits")
        || body.contains("You have exceeded your image viewing limits")
        || body.contains("https://ehgt.org/g/509.gif")
        || body.contains("https://exhentai.org/img/509.gif")
        || body.contains("/g/509.gif")
        || body.contains("/img/509.gif")
    {
        return Err(SiteError::new(
            ErrorCode::QuotaExceeded,
            "Image viewing quota or bandwidth limit exceeded (509)",
        ));
    }

    // 4. Captcha / Cloudflare challenge
    if body.contains("The captcha was not entered correctly")
        || body.contains("cf-chl-bypass")
        || body.contains("Just a moment...") && body.contains("challenge-platform")
        || body.contains("Attention Required! | Cloudflare")
        || (status == 403 && body.to_ascii_lowercase().contains("cloudflare"))
    {
        return Err(SiteError::new(
            ErrorCode::CaptchaRequired,
            "Upstream requires CAPTCHA or interactive challenge verification",
        ));
    }

    // 5. Login required / session expired
    if body.contains("This page requires you to log on")
        || body.contains("You must be logged in to view this page")
        || body.contains("Please log in to view")
        || (body.contains("ipb_login_submit") && body.contains("PassWord"))
        || (body.contains("name=\"UserName\"") && body.contains("name=\"PassWord\""))
    {
        return Err(SiteError::new(
            ErrorCode::AuthRequired,
            "Authentication is required or current session cookies have expired",
        ));
    }

    // 6. Content warning page
    if body.contains("<h1>Content Warning</h1>")
        || body.contains("This gallery has been flagged as")
            && body.contains("View Gallery")
            && body.contains("Never Warn Me Again")
    {
        return Err(SiteError::new(
            ErrorCode::ContentWarning,
            "Gallery is gated behind an offensive content warning page",
        ));
    }

    // 7. Gallery removed / expunged / copyright claim / non-existent
    if body.contains("This gallery has been removed or is unavailable")
        || body.contains("This gallery is unavailable due to a copyright claim")
        || body.contains("Key missing, or incorrect key provided")
        || (status == 404 && body.contains("has been removed"))
    {
        return Err(SiteError::new(
            ErrorCode::GalleryUnavailable,
            extract_gallery_unavailable_reason(body),
        ));
    }

    // 8. Explicit HTTP error status
    if status == 401 {
        return Err(SiteError::new(
            ErrorCode::AuthRequired,
            "Upstream returned HTTP 401 Unauthorized",
        ));
    }
    if status == 403 {
        return Err(SiteError::new(
            ErrorCode::ExAccessDenied,
            "Upstream returned HTTP 403 Forbidden (permission denied)",
        ));
    }
    if status == 404 {
        return Err(SiteError::new(
            ErrorCode::GalleryUnavailable,
            "Upstream returned HTTP 404 Not Found",
        ));
    }
    if status == 429 {
        return Err(SiteError::new(
            ErrorCode::RateLimited,
            "Upstream returned HTTP 429 Too Many Requests",
        ));
    }
    if status >= 500 {
        return Err(SiteError::new(
            ErrorCode::NetworkError,
            format!("Upstream returned HTTP {}", status),
        ));
    }

    if body.contains("Page load has been aborted due to a fatal error") {
        return Err(SiteError::new(
            ErrorCode::NetworkError,
            "Upstream reported: Page load has been aborted due to a fatal error",
        ));
    }

    Ok(())
}

fn extract_gallery_unavailable_reason(body: &str) -> String {
    if let Some(idx) = body.find("This gallery is unavailable due to a copyright claim") {
        let rest = &body[idx..];
        let end = rest.find('<').unwrap_or_else(|| {
            rest.char_indices()
                .nth(160)
                .map_or(rest.len(), |(index, _)| index)
        });
        return rest[..end].trim().to_string();
    }
    if body.contains("This gallery has been removed or is unavailable") {
        return "This gallery has been removed or is unavailable.".to_string();
    }
    if body.contains("Key missing, or incorrect key provided") {
        return "Gallery key missing or incorrect key provided.".to_string();
    }
    "Gallery is unavailable or has been removed.".to_string()
}

fn first_line_preview(s: &str) -> String {
    let line = s.lines().next().unwrap_or(s);
    if let Some((end, _)) = line.char_indices().nth(160) {
        format!("{}...", &line[..end])
    } else {
        line.to_string()
    }
}
