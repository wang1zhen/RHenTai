//! Isolated sign-in window. It runs in its own process because GPUI has no web view, keeps every
//! cookie in memory, and prints the resulting session once to the parent's pipe. Nothing is logged.
#![cfg_attr(windows, windows_subsystem = "windows")]

use serde_json::json;
use std::io::Write;
use std::time::{Duration, Instant};
use tao::{
    dpi::LogicalSize,
    event::{Event, StartCause, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    window::WindowBuilder,
};
use url::Url;
use wry::{NewWindowResponse, ProxyConfig, ProxyEndpoint, WebViewBuilder};

const LOGIN_URL: &str = "https://forums.e-hentai.org/index.php?act=Login&CODE=00";
const POLL: Duration = Duration::from_millis(700);
const NAMES: [&str; 7] = [
    "ipb_member_id",
    "ipb_pass_hash",
    "igneous",
    "sk",
    "hath_perks",
    "nw",
    "sl",
];

/// Site pages plus Cloudflare's verification frame. The web view does not say which frame is
/// navigating, so the frame's host has to be listed or the verification can never finish.
fn navigation_allowed(target: &str) -> bool {
    let Ok(url) = Url::parse(target) else {
        return false;
    };
    match url.scheme() {
        "about" => matches!(url.path(), "blank" | "srcdoc"),
        "https" => {
            url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && matches!(
                    url.host_str(),
                    Some(
                        "forums.e-hentai.org"
                            | "e-hentai.org"
                            | "exhentai.org"
                            | "challenges.cloudflare.com"
                    )
                )
        }
        _ => false,
    }
}

/// The application's proxy. macOS always uses the system's: wry's own support needs macOS 14.
fn proxy(address: &str) -> Option<ProxyConfig> {
    let url = Url::parse(address).ok()?;
    let endpoint = ProxyEndpoint {
        host: url.host_str()?.to_owned(),
        port: url.port_or_known_default()?.to_string(),
    };
    match url.scheme() {
        "http" => Some(ProxyConfig::Http(endpoint)),
        "socks5" | "socks5h" => Some(ProxyConfig::Socks5(endpoint)),
        _ => None,
    }
}

fn site_domain(domain: &str) -> Option<String> {
    let clean = domain.trim_start_matches('.').to_ascii_lowercase();
    matches!(
        clean.as_str(),
        "e-hentai.org" | "exhentai.org" | "forums.e-hentai.org"
    )
    .then_some(clean)
}

/// The session as JSON once both identity cookies exist, otherwise nothing.
fn session(cookies: &[wry::cookie::Cookie<'static>]) -> Option<String> {
    let mut found = Vec::new();
    for cookie in cookies {
        let Some(domain) = cookie.domain().and_then(site_domain) else {
            continue;
        };
        let value = cookie.value().trim();
        if !NAMES.contains(&cookie.name())
            || value.is_empty()
            || matches!(value, "0" | "deleted" | "mystery")
        {
            continue;
        }
        found.push(json!({
            "name": cookie.name(),
            "value": value,
            "domain": domain,
            "path": cookie.path().unwrap_or("/"),
            "secure": true,
            "host_only": false,
            "expiration_date": cookie.expires_datetime().map(|at| at.unix_timestamp()),
        }));
    }
    let has = |name: &str| found.iter().any(|cookie| cookie["name"] == name);
    (has("ipb_member_id") && has("ipb_pass_hash")).then(|| json!({ "cookies": found }).to_string())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title(
            std::env::var("RHENTAI_LOGIN_TITLE")
                .unwrap_or_else(|_| "RHenTai 登录 — 请勾选 Remember me".into()),
        )
        .with_inner_size(LogicalSize::new(960.0, 720.0))
        .build(&event_loop)?;
    let mut builder = WebViewBuilder::new()
        .with_incognito(true)
        .with_navigation_handler(|url| navigation_allowed(&url))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_url(LOGIN_URL);
    if !cfg!(target_os = "macos")
        && let Ok(address) = std::env::var("RHENTAI_LOGIN_PROXY")
    {
        // Opening the window without the chosen proxy would reveal the connection.
        builder = builder.with_proxy_config(proxy(&address).ok_or("unusable proxy")?);
    }
    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(&window)?;
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().ok_or("no window container")?)?
    };

    event_loop.run(move |event, _, control_flow| {
        match event {
            Event::NewEvents(StartCause::Init | StartCause::ResumeTimeReached { .. }) => {
                if let Some(line) = webview.cookies().ok().as_deref().and_then(session) {
                    let mut out = std::io::stdout();
                    let sent = writeln!(out, "{line}").and_then(|()| out.flush());
                    std::process::exit(if sent.is_ok() { 0 } else { 1 });
                }
                *control_flow = ControlFlow::WaitUntil(Instant::now() + POLL);
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *control_flow = ControlFlow::Exit,
            _ => {}
        }
        // The window must outlive the web view inside it.
        let _ = &window;
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wry::cookie::Cookie;

    fn cookie(name: &'static str, value: &'static str, domain: &'static str) -> Cookie<'static> {
        Cookie::build((name, value))
            .domain(domain)
            .path("/")
            .build()
    }

    #[test]
    fn the_proxy_of_the_application_is_understood() {
        assert!(matches!(
            proxy("socks5h://127.0.0.1:1080"),
            Some(ProxyConfig::Socks5(at)) if at.host == "127.0.0.1" && at.port == "1080"
        ));
        assert!(matches!(
            proxy("http://localhost:8080/"),
            Some(ProxyConfig::Http(_))
        ));
        assert!(proxy("ftp://localhost:1").is_none());
    }

    #[test]
    fn navigation_stays_on_the_sign_in_sites() {
        for url in [
            LOGIN_URL,
            "https://exhentai.org/",
            "https://challenges.cloudflare.com/turnstile/x",
            "about:blank",
        ] {
            assert!(navigation_allowed(url), "{url}");
        }
        for url in [
            "http://e-hentai.org/",
            "https://e-hentai.org.evil.test/",
            "https://user@e-hentai.org/",
            "https://e-hentai.org:444/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "nonsense",
        ] {
            assert!(!navigation_allowed(url), "{url}");
        }
    }

    #[test]
    fn a_session_needs_both_identity_cookies_and_keeps_only_known_ones() {
        let member = cookie("ipb_member_id", "7", ".e-hentai.org");
        let hash = cookie("ipb_pass_hash", "abc", ".e-hentai.org");
        assert!(session(std::slice::from_ref(&member)).is_none());
        assert!(session(&[member.clone(), cookie("ipb_pass_hash", "0", "e-hentai.org")]).is_none());
        assert!(session(&[member.clone(), cookie("ipb_pass_hash", "x", "evil.test")]).is_none());
        let line = session(&[
            member,
            hash,
            cookie("tracker", "secret", ".e-hentai.org"),
            cookie("igneous", "mystery", ".exhentai.org"),
        ])
        .unwrap();
        assert!(line.contains("\"domain\":\"e-hentai.org\""));
        assert!(!line.contains("tracker") && !line.contains("igneous"));
    }
}
