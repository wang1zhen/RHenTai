#![cfg(feature = "test-http-origin")]

mod fixtures;

use fixtures::{
    COMMENT_POST_ERROR_TOO_SHORT_HTML, FAVORITES_PAGE_HTML,
    FAVORITE_POPUP_APPLIED_CAT3_FORM_WITH_ALERT_SCRIPT_HTML,
    FAVORITE_POPUP_CLOSE_SCRIPT_WITH_FAILURE_TEXT_HTML, FAVORITE_POPUP_EXPLICIT_ERROR_HTML,
    FAVORITE_POPUP_HELPER_CLOSE_FUNCTION_HTML, FAVORITE_POPUP_OPENER_ALERT_FAILURE_SCRIPT_HTML,
    FAVORITE_POPUP_SUCCESS_HTML, FAVORITE_POPUP_UNKNOWN_OPENER_CALL_SCRIPT_HTML,
    FAVORITE_POPUP_UNKNOWN_TEXT_HTML, GALLERY_DETAIL_AFTER_APPENDED_COMMENT_HTML,
    GALLERY_DETAIL_AFTER_NEW_COMMENT_HTML, GALLERY_DETAIL_BEFORE_APPENDED_COMMENT_HTML,
    GALLERY_DETAIL_RATED_WITH_COMMENTS, GALLERY_LIST_COMPACT_PAGE_1, IMAGE_VIEWER_PAGE_HTML,
};
use rhentai_core::site::{
    CommentPostRequest, FavoritesListRequest, FavoritesRemoveRequest, FavoritesSetRequest,
    GalleryDetailRequest, GalleryListRequest, GalleryPageRequest, RatingSubmitRequest,
    RequestPurpose, SiteClient, SiteClientConfig, SiteKind, StoredCookie,
};
use rhentai_core::ErrorCode;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use url::Url;

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path_and_query: String,
    headers: HashMap<String, String>,
    body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ServerFavoriteEntry {
    favcat: Option<u8>,
    note: String,
}

struct MockServerState {
    recorded: Mutex<Vec<RecordedRequest>>,
    flaky_get_attempts: AtomicUsize,
    write_comment_attempts: AtomicUsize,
    write_rating_attempts: AtomicUsize,
    fav_post_attempts: AtomicUsize,
    fav_get_attempts: AtomicUsize,
    /// Actual server-side persisted favorite state per `(gid, token)`.
    /// Independent `GET /gallerypopups.php?gid=...&t=...&act=addfav` renders from this state.
    fav_store: Mutex<HashMap<(u64, String), ServerFavoriteEntry>>,
    fav_post_mode: Mutex<String>,
    fav_get_mode: Mutex<String>,
    detail_get_mode: Mutex<String>,
    // Controllable async barriers for deterministic session race tests
    detail_barrier_enabled: Mutex<bool>,
    detail_entered: Arc<Notify>,
    detail_release: Arc<Notify>,
    rating_barrier_enabled: Mutex<bool>,
    rating_entered: Arc<Notify>,
    rating_release: Arc<Notify>,
    fav_get_barrier_enabled: Mutex<bool>,
    fav_get_entered: Arc<Notify>,
    fav_get_release: Arc<Notify>,
}

enum MockReply {
    Standard(&'static str, String, String),
    PartialBodyThenTimeout {
        status_line: &'static str,
        extra_headers: String,
        declared_len: usize,
        partial_chunk: &'static [u8],
        sleep_ms: u64,
    },
    PartialBodyThenDisconnect {
        status_line: &'static str,
        extra_headers: String,
        declared_len: usize,
        partial_chunk: &'static [u8],
    },
}

async fn spawn_mock_site_server() -> (Url, Arc<MockServerState>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = Url::parse(&format!("http://127.0.0.1:{}", addr.port())).unwrap();

    let mut initial_fav_store = HashMap::new();
    initial_fav_store.insert(
        (3000101, "a1b2c3d4e5".to_string()),
        ServerFavoriteEntry {
            favcat: Some(1),
            note: "old note".to_string(),
        },
    );

    let state = Arc::new(MockServerState {
        recorded: Mutex::new(Vec::new()),
        flaky_get_attempts: AtomicUsize::new(0),
        write_comment_attempts: AtomicUsize::new(0),
        write_rating_attempts: AtomicUsize::new(0),
        fav_post_attempts: AtomicUsize::new(0),
        fav_get_attempts: AtomicUsize::new(0),
        fav_store: Mutex::new(initial_fav_store),
        fav_post_mode: Mutex::new("apply_and_close_script".to_string()),
        fav_get_mode: Mutex::new("from_server_state".to_string()),
        detail_get_mode: Mutex::new("default".to_string()),
        detail_barrier_enabled: Mutex::new(false),
        detail_entered: Arc::new(Notify::new()),
        detail_release: Arc::new(Notify::new()),
        rating_barrier_enabled: Mutex::new(false),
        rating_entered: Arc::new(Notify::new()),
        rating_release: Arc::new(Notify::new()),
        fav_get_barrier_enabled: Mutex::new(false),
        fav_get_entered: Arc::new(Notify::new()),
        fav_get_release: Arc::new(Notify::new()),
    });

    let server_state = Arc::clone(&state);
    let handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let st = Arc::clone(&server_state);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let mut total_read = 0usize;
                let header_end = loop {
                    let n = match stream.read(&mut buf[total_read..]).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    total_read += n;
                    if let Some(pos) = find_double_crlf(&buf[..total_read]) {
                        break pos;
                    }
                    if total_read >= buf.len() {
                        return;
                    }
                };

                let header_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let mut lines = header_str.lines();
                let req_line = lines.next().unwrap_or("");
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let path_and_query = parts.next().unwrap_or("").to_string();

                let mut headers = HashMap::new();
                let mut content_length = 0usize;
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        let key = k.trim().to_ascii_lowercase();
                        let val = v.trim().to_string();
                        if key == "content-length" {
                            content_length = val.parse::<usize>().unwrap_or(0);
                        }
                        headers.insert(key, val);
                    }
                }

                let body_start = header_end + 4;
                while total_read < body_start + content_length {
                    let n = match stream.read(&mut buf[total_read..]).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    total_read += n;
                }
                let body_end = (body_start + content_length).min(total_read);
                let body = String::from_utf8_lossy(&buf[body_start..body_end]).to_string();

                st.recorded.lock().unwrap().push(RecordedRequest {
                    method: method.clone(),
                    path_and_query: path_and_query.clone(),
                    headers: headers.clone(),
                    body: body.clone(),
                });

                let cookies = headers.get("cookie").cloned().unwrap_or_default();
                match route_mock_request(&st, &method, &path_and_query, &cookies, &body).await {
                    MockReply::Standard(status_line, extra_headers, resp_body) => {
                        let response = format!(
                            "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n{}",
                            status_line,
                            resp_body.len(),
                            extra_headers,
                            resp_body
                        );
                        let _ = stream.write_all(response.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    }
                    MockReply::PartialBodyThenTimeout {
                        status_line,
                        extra_headers,
                        declared_len,
                        partial_chunk,
                        sleep_ms,
                    } => {
                        let head = format!(
                            "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n",
                            status_line, declared_len, extra_headers
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(partial_chunk).await;
                        let _ = stream.flush().await;
                        tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
                    }
                    MockReply::PartialBodyThenDisconnect {
                        status_line,
                        extra_headers,
                        declared_len,
                        partial_chunk,
                    } => {
                        let head = format!(
                            "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n",
                            status_line, declared_len, extra_headers
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(partial_chunk).await;
                        let _ = stream.flush().await;
                        drop(stream);
                    }
                }
            });
        }
    });

    (origin, state, handle)
}

fn find_double_crlf(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|w| w == b"\r\n\r\n")
}

fn render_favorite_popup_form_html(gid: u64, token: &str, entry: &ServerFavoriteEntry) -> String {
    let mut radios = String::new();
    for cat in 0..=9u8 {
        let checked = if entry.favcat == Some(cat) {
            " checked=\"checked\""
        } else {
            ""
        };
        radios.push_str(&format!(
            "    <input type=\"radio\" name=\"favcat\" value=\"{}\"{} /> Favorites {}\n",
            cat, checked, cat
        ));
    }
    if entry.favcat.is_some() {
        radios.push_str(
            "    <input type=\"radio\" name=\"favcat\" value=\"favdel\" /> Delete from Favorites\n",
        );
    }
    let apply_val = if entry.favcat.is_some() {
        "Apply Changes"
    } else {
        "Add to Favorites"
    };
    format!(
        "<!DOCTYPE html>\n<html>\n<body>\n<form id=\"galpop\" method=\"post\" action=\"https://e-hentai.org/gallerypopups.php?gid={}&amp;t={}&amp;act=addfav\">\n  <div class=\"nosel\">\n{}  </div>\n  <div>\n    <textarea name=\"favnote\">{}</textarea>\n    <input type=\"submit\" name=\"apply\" value=\"{}\" />\n    <input type=\"hidden\" name=\"update\" value=\"1\" />\n  </div>\n</form>\n</body>\n</html>\n",
        gid, token, radios, entry.note, apply_val
    )
}

async fn route_mock_request(
    st: &MockServerState,
    method: &str,
    path_and_query: &str,
    cookies: &str,
    body: &str,
) -> MockReply {
    // 1. Gallery list / search
    if method == "GET" && path_and_query == "/remoteapi.php?ex=token" {
        return MockReply::Standard(
            "302 Found",
            "Location: /?poni=token\r\n".to_string(),
            String::new(),
        );
    }
    if method == "GET" && path_and_query == "/?poni=token" {
        return MockReply::Standard(
            "302 Found",
            "Location: /\r\nSet-Cookie: igneous=fresh; Domain=.exhentai.org; Path=/; Max-Age=3600\r\n"
                .to_string(),
            String::new(),
        );
    }
    if method == "GET" && (path_and_query == "/" || path_and_query.starts_with("/?f_search=")) {
        if path_and_query.contains("f_search=flaky") {
            let prev = st.flaky_get_attempts.fetch_add(1, Ordering::SeqCst);
            if prev == 0 {
                return MockReply::Standard(
                    "503 Service Unavailable",
                    "Content-Type: text/plain\r\n".to_string(),
                    "Temporary overload".to_string(),
                );
            }
        }
        if path_and_query.starts_with("/?f_search=ex_") {
            let denied = path_and_query.contains("ex_denied");
            if denied || !cookies.contains("igneous=fresh") {
                // A stale credential is cleared in the same response that starts the sign-on.
                let clear = if cookies.contains("igneous=stale") {
                    "Set-Cookie: igneous=; Domain=.exhentai.org; Path=/; Max-Age=0\r\n"
                } else {
                    ""
                };
                return MockReply::Standard(
                    "302 Found",
                    format!("Location: /remoteapi.php?ex=token\r\n{clear}"),
                    String::new(),
                );
            }
        }
        if path_and_query.contains("f_search=redirect_evil") {
            return MockReply::Standard(
                "302 Found",
                "Location: https://evil.example.com/phish\r\n".to_string(),
                String::new(),
            );
        }
        if path_and_query.contains("f_search=oversized") {
            return MockReply::Standard(
                "200 OK",
                "Content-Type: text/html\r\n".to_string(),
                "X".repeat(32 * 1024),
            );
        }
        if path_and_query.contains("f_search=expire_pass_hash") {
            return MockReply::Standard(
                "200 OK",
                "Content-Type: text/html; charset=utf-8\r\nSet-Cookie: ipb_pass_hash=deleted; Domain=.e-hentai.org; Path=/; Max-Age=0\r\n".to_string(),
                GALLERY_LIST_COMPACT_PAGE_1.to_string(),
            );
        }

        return MockReply::Standard(
            "200 OK",
            "Content-Type: text/html; charset=utf-8\r\n".to_string(),
            GALLERY_LIST_COMPACT_PAGE_1.to_string(),
        );
    }

    // 2. Gallery detail GET & comment POST + confirmation GET scenarios
    if path_and_query.starts_with("/g/3000101/a1b2c3d4e5/") {
        if method == "GET" {
            let use_barrier = *st.detail_barrier_enabled.lock().unwrap();
            if use_barrier {
                st.detail_entered.notify_waiters();
                st.detail_release.notified().await;
            }

            if path_and_query.contains("confirm_mode=timeout") {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            if path_and_query.contains("confirm_mode=503") {
                return MockReply::Standard(
                    "503 Service Unavailable",
                    "Content-Type: text/plain\r\n".to_string(),
                    "Confirmation GET failed".to_string(),
                );
            }
            if path_and_query.contains("confirm_mode=stale") {
                return MockReply::Standard(
                    "200 OK",
                    "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                    GALLERY_DETAIL_RATED_WITH_COMMENTS.to_string(),
                );
            }
            if path_and_query.contains("confirm_mode=ok") {
                return MockReply::Standard(
                    "200 OK",
                    "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                    GALLERY_DETAIL_AFTER_NEW_COMMENT_HTML.replace(
                        "This is a valid comment with more than 10 chars!",
                        "This is a valid comment with more than 10 chars! [trigger_303_confirm_ok]",
                    ),
                );
            }

            let detail_mode = st.detail_get_mode.lock().unwrap().clone();
            if detail_mode == "pre_read_503" {
                return MockReply::Standard(
                    "503 Service Unavailable",
                    "Content-Type: text/plain\r\n".to_string(),
                    "Pre-read failed".to_string(),
                );
            }
            if detail_mode == "before_append" {
                return MockReply::Standard(
                    "200 OK",
                    "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                    GALLERY_DETAIL_BEFORE_APPENDED_COMMENT_HTML.to_string(),
                );
            }
            if detail_mode == "already_has_new_comment" {
                return MockReply::Standard(
                    "200 OK",
                    "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                    GALLERY_DETAIL_AFTER_NEW_COMMENT_HTML.to_string(),
                );
            }
            if detail_mode == "delayed_account_a_set_cookie" {
                return MockReply::Standard(
                    "200 OK",
                    "Content-Type: text/html; charset=utf-8\r\nSet-Cookie: ipb_member_id=777001; Domain=.e-hentai.org; Path=/; Secure\r\nSet-Cookie: ipb_pass_hash=stale_account_a_hash; Domain=.e-hentai.org; Path=/; Secure\r\nSet-Cookie: sk=stale_account_a_sk; Domain=.e-hentai.org; Path=/; Secure\r\n"
                        .to_string(),
                    GALLERY_DETAIL_RATED_WITH_COMMENTS.to_string(),
                );
            }

            return MockReply::Standard(
                "200 OK",
                "Content-Type: text/html; charset=utf-8\r\nSet-Cookie: sk=updated_sk_token; Path=/; Secure\r\n"
                    .to_string(),
                GALLERY_DETAIL_RATED_WITH_COMMENTS.to_string(),
            );
        }
        if method == "POST" {
            st.write_comment_attempts.fetch_add(1, Ordering::SeqCst);
            if body.contains("trigger_timeout_comment") {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            if body.contains("trigger_partial_body_timeout") {
                return MockReply::PartialBodyThenTimeout {
                    status_line: "200 OK",
                    extra_headers: "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                    declared_len: 4096,
                    partial_chunk: b"<!DOCTYPE html><html><body>partial response...",
                    sleep_ms: 500,
                };
            }
            if body.contains("trigger_partial_body_disconnect") {
                return MockReply::PartialBodyThenDisconnect {
                    status_line: "200 OK",
                    extra_headers: "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                    declared_len: 4096,
                    partial_chunk: b"<!DOCTYPE html><html><body>truncated...",
                };
            }
            if body.contains("trigger_stale_detail") {
                return MockReply::Standard(
                    "200 OK",
                    "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                    GALLERY_DETAIL_RATED_WITH_COMMENTS.to_string(),
                );
            }
            if body.contains("comment+from+current+user") {
                return MockReply::Standard(
                    "200 OK",
                    "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                    GALLERY_DETAIL_BEFORE_APPENDED_COMMENT_HTML.to_string(),
                );
            }
            if body.contains("Appended+follow-up+note+after+initial+review") {
                return MockReply::Standard(
                    "200 OK",
                    "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                    GALLERY_DETAIL_AFTER_APPENDED_COMMENT_HTML.to_string(),
                );
            }
            if body.contains("trigger_rejected_comment") {
                return MockReply::Standard(
                    "200 OK",
                    "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                    COMMENT_POST_ERROR_TOO_SHORT_HTML.to_string(),
                );
            }
            if body.contains("trigger_307_redirect") {
                return MockReply::Standard(
                    "307 Temporary Redirect",
                    "Location: /g/3000101/a1b2c3d4e5/?confirm_mode=ok\r\n".to_string(),
                    String::new(),
                );
            }
            if body.contains("trigger_308_redirect") {
                return MockReply::Standard(
                    "308 Permanent Redirect",
                    "Location: /g/3000101/a1b2c3d4e5/?confirm_mode=ok\r\n".to_string(),
                    String::new(),
                );
            }
            if body.contains("trigger_303_confirm_timeout") {
                return MockReply::Standard(
                    "303 See Other",
                    "Location: /g/3000101/a1b2c3d4e5/?confirm_mode=timeout\r\n".to_string(),
                    String::new(),
                );
            }
            if body.contains("trigger_302_confirm_503") {
                return MockReply::Standard(
                    "302 Found",
                    "Location: /g/3000101/a1b2c3d4e5/?confirm_mode=503\r\n".to_string(),
                    String::new(),
                );
            }
            if body.contains("trigger_303_confirm_stale") {
                return MockReply::Standard(
                    "303 See Other",
                    "Location: /g/3000101/a1b2c3d4e5/?confirm_mode=stale\r\n".to_string(),
                    String::new(),
                );
            }
            if body.contains("trigger_303_confirm_ok") {
                return MockReply::Standard(
                    "303 See Other",
                    "Location: /g/3000101/a1b2c3d4e5/?confirm_mode=ok\r\n".to_string(),
                    String::new(),
                );
            }
            return MockReply::Standard(
                "200 OK",
                "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                GALLERY_DETAIL_AFTER_NEW_COMMENT_HTML.to_string(),
            );
        }
    }

    // 3. Rating API POST
    if method == "POST" && path_and_query == "/api.php" {
        st.write_rating_attempts.fetch_add(1, Ordering::SeqCst);
        let use_barrier = *st.rating_barrier_enabled.lock().unwrap();
        if use_barrier {
            st.rating_entered.notify_waiters();
            st.rating_release.notified().await;
        }
        let parsed: Value = serde_json::from_str(body).unwrap_or_else(|_| json!({}));
        if parsed["rating"] == json!(2) {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if parsed["rating"] == json!(3) {
            return MockReply::PartialBodyThenTimeout {
                status_line: "200 OK",
                extra_headers: "Content-Type: application/json\r\n".to_string(),
                declared_len: 512,
                partial_chunk: b"{\"rating_avg\":4.70,",
                sleep_ms: 500,
            };
        }
        return MockReply::Standard(
            "200 OK",
            "Content-Type: application/json\r\n".to_string(),
            r#"{"rating_avg":4.70,"rating_usr":4.5,"rating_cnt":57,"rating_irc":"irb"}"#
                .to_string(),
        );
    }

    // 4. Image page GET & reload
    if method == "GET" && path_and_query.starts_with("/s/2222222222/3000101-2") {
        return MockReply::Standard(
            "200 OK",
            "Content-Type: text/html; charset=utf-8\r\n".to_string(),
            IMAGE_VIEWER_PAGE_HTML.to_string(),
        );
    }

    // 5. Favorites list GET & popup POST + independent GET readback
    if method == "GET" && path_and_query.starts_with("/favorites.php") {
        return MockReply::Standard(
            "200 OK",
            "Content-Type: text/html; charset=utf-8\r\n".to_string(),
            FAVORITES_PAGE_HTML.to_string(),
        );
    }
    if path_and_query.starts_with("/gallerypopups.php") {
        let parsed_url = Url::parse(&format!("https://e-hentai.org{}", path_and_query)).unwrap();
        let mut gid = 0u64;
        let mut token = String::new();
        let mut act = String::new();
        for (k, v) in parsed_url.query_pairs() {
            match k.as_ref() {
                "gid" => gid = v.parse::<u64>().unwrap_or(0),
                "t" => token = v.into_owned(),
                "act" => act = v.into_owned(),
                _ => {}
            }
        }
        if act != "addfav" || gid == 0 || token.is_empty() {
            return MockReply::Standard(
                "404 Not Found",
                "Content-Type: text/plain\r\n".to_string(),
                "Invalid popup query".to_string(),
            );
        }

        if method == "POST" {
            st.fav_post_attempts.fetch_add(1, Ordering::SeqCst);
            let mut favcat_param = None;
            let mut favnote_param = String::new();
            for (k, v) in url::form_urlencoded::parse(body.as_bytes()) {
                match k.as_ref() {
                    "favcat" => favcat_param = Some(v.into_owned()),
                    "favnote" => favnote_param = v.trim().to_string(),
                    _ => {}
                }
            }

            let post_mode = st.fav_post_mode.lock().unwrap().clone();
            let should_apply = matches!(
                post_mode.as_str(),
                "apply_and_close_script" | "apply_and_echo_form"
            );
            if should_apply {
                let new_entry = match favcat_param.as_deref() {
                    Some("favdel") => ServerFavoriteEntry {
                        favcat: None,
                        note: String::new(),
                    },
                    Some(cat_str) => {
                        let cat = cat_str.parse::<u8>().unwrap_or(0);
                        ServerFavoriteEntry {
                            favcat: Some(cat),
                            note: favnote_param.clone(),
                        }
                    }
                    None => ServerFavoriteEntry {
                        favcat: None,
                        note: String::new(),
                    },
                };
                st.fav_store
                    .lock()
                    .unwrap()
                    .insert((gid, token.clone()), new_entry);
            }

            let html = match post_mode.as_str() {
                "apply_and_close_script" | "no_apply_close_script" => {
                    FAVORITE_POPUP_SUCCESS_HTML.to_string()
                }
                "apply_and_echo_form" => {
                    let entry = st
                        .fav_store
                        .lock()
                        .unwrap()
                        .get(&(gid, token.clone()))
                        .cloned()
                        .unwrap_or(ServerFavoriteEntry {
                            favcat: None,
                            note: String::new(),
                        });
                    render_favorite_popup_form_html(gid, &token, &entry)
                }
                "echo_form_with_alert_failure_no_apply" => {
                    FAVORITE_POPUP_APPLIED_CAT3_FORM_WITH_ALERT_SCRIPT_HTML.to_string()
                }
                "echo_requested_form_without_applying" => {
                    let fake_entry = match favcat_param.as_deref() {
                        Some("favdel") => ServerFavoriteEntry {
                            favcat: None,
                            note: String::new(),
                        },
                        Some(cat_str) => ServerFavoriteEntry {
                            favcat: cat_str.parse::<u8>().ok(),
                            note: favnote_param,
                        },
                        None => ServerFavoriteEntry {
                            favcat: None,
                            note: String::new(),
                        },
                    };
                    render_favorite_popup_form_html(gid, &token, &fake_entry)
                }
                "explicit_error" => FAVORITE_POPUP_EXPLICIT_ERROR_HTML.to_string(),
                "opener_alert_failure_script" => {
                    FAVORITE_POPUP_OPENER_ALERT_FAILURE_SCRIPT_HTML.to_string()
                }
                "unknown_opener_call_script" => {
                    FAVORITE_POPUP_UNKNOWN_OPENER_CALL_SCRIPT_HTML.to_string()
                }
                "helper_close_function" => FAVORITE_POPUP_HELPER_CLOSE_FUNCTION_HTML.to_string(),
                "close_script_with_failure_text" => {
                    FAVORITE_POPUP_CLOSE_SCRIPT_WITH_FAILURE_TEXT_HTML.to_string()
                }
                "unknown_text" => FAVORITE_POPUP_UNKNOWN_TEXT_HTML.to_string(),
                _ => FAVORITE_POPUP_SUCCESS_HTML.to_string(),
            };
            return MockReply::Standard(
                "200 OK",
                "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                html,
            );
        }

        if method == "GET" {
            st.fav_get_attempts.fetch_add(1, Ordering::SeqCst);
            let use_barrier = *st.fav_get_barrier_enabled.lock().unwrap();
            if use_barrier {
                st.fav_get_entered.notify_waiters();
                st.fav_get_release.notified().await;
            }

            let get_mode = st.fav_get_mode.lock().unwrap().clone();
            match get_mode.as_str() {
                "503" => {
                    return MockReply::Standard(
                        "503 Service Unavailable",
                        "Content-Type: text/plain\r\n".to_string(),
                        "Popup GET readback failed".to_string(),
                    );
                }
                "explicit_error" => {
                    return MockReply::Standard(
                        "200 OK",
                        "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                        FAVORITE_POPUP_EXPLICIT_ERROR_HTML.to_string(),
                    );
                }
                "unknown_text" => {
                    return MockReply::Standard(
                        "200 OK",
                        "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                        FAVORITE_POPUP_UNKNOWN_TEXT_HTML.to_string(),
                    );
                }
                "script_only" => {
                    return MockReply::Standard(
                        "200 OK",
                        "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                        FAVORITE_POPUP_SUCCESS_HTML.to_string(),
                    );
                }
                "opener_alert_failure_script" => {
                    return MockReply::Standard(
                        "200 OK",
                        "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                        FAVORITE_POPUP_OPENER_ALERT_FAILURE_SCRIPT_HTML.to_string(),
                    );
                }
                "form_with_alert_script" => {
                    return MockReply::Standard(
                        "200 OK",
                        "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                        FAVORITE_POPUP_APPLIED_CAT3_FORM_WITH_ALERT_SCRIPT_HTML.to_string(),
                    );
                }
                _ => {
                    let entry = st
                        .fav_store
                        .lock()
                        .unwrap()
                        .get(&(gid, token.clone()))
                        .cloned()
                        .unwrap_or(ServerFavoriteEntry {
                            favcat: None,
                            note: String::new(),
                        });
                    return MockReply::Standard(
                        "200 OK",
                        "Content-Type: text/html; charset=utf-8\r\n".to_string(),
                        render_favorite_popup_form_html(gid, &token, &entry),
                    );
                }
            }
        }
    }

    MockReply::Standard(
        "404 Not Found",
        "Content-Type: text/plain\r\n".to_string(),
        "Not found".to_string(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn site_client_executes_real_http_requests_binds_apikey_and_enforces_write_non_retry() {
    let (origin, server_state, server_handle) = spawn_mock_site_server().await;

    let config = SiteClientConfig {
        proxy: Default::default(),
        max_html_bytes: 16 * 1024, // 16 KiB to test response cap
        max_api_bytes: 8 * 1024,
        max_redirect_hops: 3,
        min_html_interval: Duration::from_millis(5),
        read_max_retries: 2,
        request_timeout: Duration::from_millis(180),
        test_origin: Some(origin.clone()),
        test_root_certificate: None,
    };

    let client = SiteClient::new(config).unwrap();

    // 1. Set session cookies for Account A (777001)
    let status = client
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777001".to_string(),
                domain: "e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "hash_secret_999".to_string(),
                domain: "e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();
    assert!(status.authenticated);

    // 2. Gallery list with bounded retry on transient 503
    let list_page = client
        .fetch_gallery_list(GalleryListRequest {
            source: Default::default(),
            site: SiteKind::Eh,
            query: Some("flaky".to_string()),
            page: None,
            next: None,
            prev: None,
            cats: None,
        })
        .await
        .expect("transient 503 should succeed on retry");
    assert_eq!(list_page.items.len(), 2);
    assert_eq!(
        server_state.flaky_get_attempts.load(Ordering::SeqCst),
        2,
        "GET should retry once after 503"
    );

    // 3. Reject unsafe redirect to non-allowlisted domain
    let redir_err = client
        .fetch_gallery_list(GalleryListRequest {
            source: Default::default(),
            site: SiteKind::Eh,
            query: Some("redirect_evil".to_string()),
            page: None,
            next: None,
            prev: None,
            cats: None,
        })
        .await
        .unwrap_err();
    assert_eq!(redir_err.code, ErrorCode::ForbiddenRedirect);

    // 4. Reject oversized response body
    let size_err = client
        .fetch_gallery_list(GalleryListRequest {
            source: Default::default(),
            site: SiteKind::Eh,
            query: Some("oversized".to_string()),
            page: None,
            next: None,
            prev: None,
            cats: None,
        })
        .await
        .unwrap_err();
    assert_eq!(size_err.code, ErrorCode::ResponseTooLarge);

    // 5. Rating before loading detail fails with AuthRequired (missing session-bound apikey)
    let early_rate_err = client
        .submit_gallery_rating(RatingSubmitRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            rating: 4.5,
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(early_rate_err.code, ErrorCode::AuthRequired);

    // 6. Fetch gallery detail (`?p=1&hc=1`), verifying query params and internal apikey binding
    let detail = client
        .fetch_gallery_detail(GalleryDetailRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            site: SiteKind::Eh,
            thumb_page: Some(1),
        })
        .await
        .expect("detail fetch should succeed");
    assert_eq!(detail.gid, 3000101);
    assert_eq!(detail.comments.len(), 3);

    // 7. Submit rating (4.5 stars -> integer 9), verifying JSON body and headers
    let rate_res = client
        .submit_gallery_rating(RatingSubmitRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            rating: 4.5,
            site: SiteKind::Eh,
        })
        .await
        .expect("rating submit should succeed after detail load");
    assert_eq!(rate_res.rating_avg, 4.70);
    assert_eq!(rate_res.rating_usr, 4.5);
    assert_eq!(rate_res.rating_cnt, 57);

    // Inspect recorded rating POST request
    {
        let recs = server_state.recorded.lock().unwrap();
        let rating_req = recs
            .iter()
            .find(|r| r.method == "POST" && r.path_and_query == "/api.php")
            .expect("rating POST must be recorded");
        let body_json: Value = serde_json::from_str(&rating_req.body).unwrap();
        assert_eq!(body_json["method"], "rategallery");
        assert_eq!(body_json["apiuid"], 889900);
        assert_eq!(body_json["apikey"], "synth_secret_apikey_778899");
        assert_eq!(body_json["gid"], 3000101);
        assert_eq!(body_json["token"], "a1b2c3d4e5");
        assert_eq!(body_json["rating"], 9);
        assert!(rating_req
            .headers
            .get("cookie")
            .unwrap()
            .contains("ipb_member_id=777001"));
    }

    // 8. Post comment (`commenttext_new`) and verify form body + Referer/Origin headers + new comment verification
    let updated_comments = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "This is a valid comment with more than 10 chars!".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .expect("comment post should succeed when response contains the user's new comment");
    assert_eq!(updated_comments.len(), 4);

    {
        let recs = server_state.recorded.lock().unwrap();
        let comment_req = recs
            .iter()
            .find(|r| r.method == "POST" && r.path_and_query == "/g/3000101/a1b2c3d4e5/")
            .expect("comment POST must be recorded");
        assert!(comment_req.body.starts_with("commenttext_new="));
        assert!(comment_req.headers.contains_key("referer"));
        assert!(comment_req.headers.contains_key("origin"));
    }

    // 9. Timed-out comment POST and rating POST are NEVER retried and return uncertain_outcome
    let attempts_before = server_state.write_comment_attempts.load(Ordering::SeqCst);
    let timeout_comment_err = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "trigger_timeout_comment_12345".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    let attempts_after = server_state.write_comment_attempts.load(Ordering::SeqCst);
    assert_eq!(
        attempts_after - attempts_before,
        1,
        "Timed-out comment POST must be sent at most once (no automatic retry)"
    );
    assert_eq!(timeout_comment_err.code, ErrorCode::RequestTimeout);
    assert!(timeout_comment_err.uncertain_outcome);

    let rate_attempts_before = server_state.write_rating_attempts.load(Ordering::SeqCst);
    let timeout_rate_err = client
        .submit_gallery_rating(RatingSubmitRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            rating: 1.0, // maps to integer 2 -> triggers 500ms sleep in mock server
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    let rate_attempts_after = server_state.write_rating_attempts.load(Ordering::SeqCst);
    assert_eq!(
        rate_attempts_after - rate_attempts_before,
        1,
        "Timed-out rating POST must be sent at most once (no automatic retry)"
    );
    assert!(timeout_rate_err.uncertain_outcome);

    // 10. Image viewer page + reload parameter (`?nl=...`)
    let page_info = client
        .fetch_image_page(GalleryPageRequest {
            gid: 3000101,
            page_token: "2222222222".to_string(),
            page: 2,
            site: SiteKind::Eh,
            reload_key: Some("98765-43210".to_string()),
        })
        .await
        .expect("image page fetch with reload key should succeed");
    assert_eq!(page_info.page_number, 2);
    {
        let recs = server_state.recorded.lock().unwrap();
        assert!(recs
            .iter()
            .any(|r| r.method == "GET"
                && r.path_and_query == "/s/2222222222/3000101-2?nl=98765-43210"));
    }

    // 11. Favorites list, set (favcat 0..9), and remove (`favcat=favdel`) with independent GET readback of server state
    let fav_list = client
        .fetch_favorites(FavoritesListRequest {
            site: SiteKind::Eh,
            favcat: Some(1),
            query: None,
            next: None,
            prev: None,
        })
        .await
        .expect("favorites list should succeed");
    assert_eq!(fav_list.categories.len(), 10);

    *server_state.fav_post_mode.lock().unwrap() = "apply_and_close_script".to_string();
    *server_state.fav_get_mode.lock().unwrap() = "from_server_state".to_string();
    let fav_set = client
        .set_favorite(FavoritesSetRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            favcat: 3,
            note: Some("synth note".to_string()),
            site: SiteKind::Eh,
        })
        .await
        .expect("set favorite should succeed when independent GET readback matches persisted server state");
    assert_eq!(fav_set["favcat"], json!(3));

    let fav_rm = client
        .remove_favorite(FavoritesRemoveRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .expect("remove favorite should succeed when independent GET readback confirms removal");
    assert_eq!(fav_rm["removed"], json!(true));

    {
        let recs = server_state.recorded.lock().unwrap();
        let fav_posts: Vec<&RecordedRequest> = recs
            .iter()
            .filter(|r| {
                r.method == "POST"
                    && r.path_and_query == "/gallerypopups.php?gid=3000101&t=a1b2c3d4e5&act=addfav"
            })
            .collect();
        let fav_gets: Vec<&RecordedRequest> = recs
            .iter()
            .filter(|r| {
                r.method == "GET"
                    && r.path_and_query == "/gallerypopups.php?gid=3000101&t=a1b2c3d4e5&act=addfav"
            })
            .collect();
        assert_eq!(fav_posts.len(), 2);
        assert_eq!(
            fav_gets.len(),
            2,
            "Each favorite write POST must be followed by an independent GET readback"
        );
        assert!(fav_posts[0].body.contains("favcat=3"));
        assert!(fav_posts[0].body.contains("favnote=synth+note"));
        assert!(fav_posts[1].body.contains("favcat=favdel"));
    }

    // 12. The rating key found in the page stays inside the client.
    let detail = client
        .fetch_gallery_detail(GalleryDetailRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".into(),
            site: SiteKind::Eh,
            thumb_page: None,
        })
        .await
        .unwrap();
    assert!(!format!("{detail:?}").contains("synth_secret_apikey_778899"));

    server_handle.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rating_context_is_scoped_to_site_and_cleared_on_session_switch_clear_or_set_cookie_expiry()
{
    let (origin, server_state, server_handle) = spawn_mock_site_server().await;

    let config = SiteClientConfig {
        proxy: Default::default(),
        max_html_bytes: 64 * 1024,
        max_api_bytes: 16 * 1024,
        max_redirect_hops: 3,
        min_html_interval: Duration::from_millis(2),
        read_max_retries: 1,
        request_timeout: Duration::from_millis(300),
        test_origin: Some(origin),
        test_root_certificate: None,
    };
    let client = SiteClient::new(config).unwrap();

    // 1. Login as Account A (777001) on EH and EX, then load EH gallery detail
    client
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777001".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "account_a_hash".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777001".to_string(),
                domain: ".exhentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "account_a_hash".to_string(),
                domain: ".exhentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "igneous".to_string(),
                value: "account_a_igneous".to_string(),
                domain: ".exhentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();

    client
        .fetch_gallery_detail(GalleryDetailRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            site: SiteKind::Eh,
            thumb_page: None,
        })
        .await
        .expect("EH detail load should succeed");

    // 2. Attempting to rate with `site: SiteKind::Ex` when only `SiteKind::Eh` detail was loaded
    // MUST fail without sending any rating POST (EH detail context cannot be misused by EX rating request)
    let rate_before_ex = server_state.write_rating_attempts.load(Ordering::SeqCst);
    let ex_mismatch_err = client
        .submit_gallery_rating(RatingSubmitRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            rating: 4.0,
            site: SiteKind::Ex,
        })
        .await
        .unwrap_err();
    assert_eq!(ex_mismatch_err.code, ErrorCode::AuthRequired);
    assert_eq!(
        server_state.write_rating_attempts.load(Ordering::SeqCst),
        rate_before_ex,
        "Misusing EH detail context for EX rating request must be blocked before network dispatch"
    );

    // 3. Switch session from Account A (777001) to Account B (777002) via `set_cookies`
    // WITHOUT reloading gallery detail -> rating MUST fail and never send Account A's apikey with Account B's cookies
    client
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777002".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "account_b_hash".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();

    let rate_before_switch = server_state.write_rating_attempts.load(Ordering::SeqCst);
    let switch_err = client
        .submit_gallery_rating(RatingSubmitRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            rating: 4.0,
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(switch_err.code, ErrorCode::AuthRequired);
    assert_eq!(
        server_state.write_rating_attempts.load(Ordering::SeqCst),
        rate_before_switch,
        "Account A's cached apikey must never be sent with Account B's cookies"
    );

    // 4. Reload detail as Account B, then `clear_session()` -> rating context is cleared
    client
        .fetch_gallery_detail(GalleryDetailRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            site: SiteKind::Eh,
            thumb_page: None,
        })
        .await
        .unwrap();
    let cleared_status = client.clear_session();
    assert!(!cleared_status.authenticated);
    let clear_err = client
        .submit_gallery_rating(RatingSubmitRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            rating: 4.0,
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(clear_err.code, ErrorCode::AuthRequired);

    // 5. Re-authenticate, load detail, then receive `Set-Cookie: ipb_pass_hash=deleted; Domain=.e-hentai.org; Path=/; Max-Age=0`
    // -> session becomes unauthenticated and rating context is cleared
    client
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777001".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "account_a_hash".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();
    client
        .fetch_gallery_detail(GalleryDetailRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            site: SiteKind::Eh,
            thumb_page: None,
        })
        .await
        .unwrap();

    // Trigger response with Set-Cookie expiring ipb_pass_hash
    client
        .fetch_gallery_list(GalleryListRequest {
            source: Default::default(),
            site: SiteKind::Eh,
            query: Some("expire_pass_hash".to_string()),
            page: None,
            next: None,
            prev: None,
            cats: None,
        })
        .await
        .unwrap();

    assert!(
        !client.session_status().authenticated,
        "Set-Cookie Max-Age=0 on ipb_pass_hash must flip session_status().authenticated to false"
    );
    let expired_rate_err = client
        .submit_gallery_rating(RatingSubmitRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            rating: 4.0,
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(expired_rate_err.code, ErrorCode::AuthRequired);

    server_handle.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn write_uncertainty_preserved_on_partial_body_timeout_disconnect_and_redirect_confirm_failure(
) {
    let (origin, server_state, server_handle) = spawn_mock_site_server().await;

    let config = SiteClientConfig {
        proxy: Default::default(),
        max_html_bytes: 64 * 1024,
        max_api_bytes: 16 * 1024,
        max_redirect_hops: 3,
        min_html_interval: Duration::from_millis(2),
        read_max_retries: 2,
        request_timeout: Duration::from_millis(180),
        test_origin: Some(origin),
        test_root_certificate: None,
    };
    let client = SiteClient::new(config).unwrap();

    client
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777001".to_string(),
                domain: "e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "hash_secret_999".to_string(),
                domain: "e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();

    client
        .fetch_gallery_detail(GalleryDetailRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            site: SiteKind::Eh,
            thumb_page: None,
        })
        .await
        .unwrap();

    // 1. Headers + partial body sent, then timeout while reading body:
    // POST count must be 1 and outcome must be uncertain (`OUTCOME_UNCERTAIN`)
    let before_partial_timeout = server_state.write_comment_attempts.load(Ordering::SeqCst);
    let partial_timeout_err = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "trigger_partial_body_timeout_comment".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(
        server_state.write_comment_attempts.load(Ordering::SeqCst) - before_partial_timeout,
        1,
        "POST must not be replayed on partial body timeout"
    );
    assert!(
        partial_timeout_err.uncertain_outcome,
        "Timeout while reading write response body after headers must preserve uncertain_outcome"
    );

    // Same for rating API POST (rating 1.5 -> integer 3 -> partial JSON body then timeout)
    let before_rate_partial = server_state.write_rating_attempts.load(Ordering::SeqCst);
    let rate_partial_err = client
        .submit_gallery_rating(RatingSubmitRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            rating: 1.5,
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(
        server_state.write_rating_attempts.load(Ordering::SeqCst) - before_rate_partial,
        1
    );
    assert!(rate_partial_err.uncertain_outcome);

    // 2. Headers + partial body sent, then connection dropped before Content-Length satisfied:
    // POST count must be 1 and outcome must be uncertain (`OUTCOME_UNCERTAIN`)
    let before_disconnect = server_state.write_comment_attempts.load(Ordering::SeqCst);
    let disconnect_err = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "trigger_partial_body_disconnect_comment".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(
        server_state.write_comment_attempts.load(Ordering::SeqCst) - before_disconnect,
        1
    );
    assert!(disconnect_err.uncertain_outcome);

    // 3. Write POST returns 303 See Other, and confirmation GET times out:
    // POST count must be 1 and error must preserve uncertain_outcome (`OUTCOME_UNCERTAIN`)
    let before_confirm_timeout = server_state.write_comment_attempts.load(Ordering::SeqCst);
    let confirm_timeout_err = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "trigger_303_confirm_timeout_comment".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(
        server_state.write_comment_attempts.load(Ordering::SeqCst) - before_confirm_timeout,
        1
    );
    assert!(confirm_timeout_err.uncertain_outcome);

    // 4. Write POST returns 302 Found, and confirmation GET returns 503:
    // POST count must be 1 and error must preserve uncertain_outcome (`OUTCOME_UNCERTAIN`)
    let before_confirm_503 = server_state.write_comment_attempts.load(Ordering::SeqCst);
    let confirm_503_err = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "trigger_302_confirm_503_comment".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(
        server_state.write_comment_attempts.load(Ordering::SeqCst) - before_confirm_503,
        1
    );
    assert!(confirm_503_err.uncertain_outcome);

    server_handle.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn favorites_and_comments_reject_unconfirmed_or_307_308_responses_over_http() {
    let (origin, server_state, server_handle) = spawn_mock_site_server().await;

    let config = SiteClientConfig {
        proxy: Default::default(),
        max_html_bytes: 64 * 1024,
        max_api_bytes: 16 * 1024,
        max_redirect_hops: 3,
        min_html_interval: Duration::from_millis(2),
        read_max_retries: 0,
        request_timeout: Duration::from_millis(300),
        test_origin: Some(origin),
        test_root_certificate: None,
    };
    let client = SiteClient::new(config).unwrap();

    client
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777001".to_string(),
                domain: "e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "hash_secret_999".to_string(),
                domain: "e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();

    // --- Item 2: Favorites HTTP verification (POST + independent GET readback against server state) ---
    // Server starts with persisted state: `(3000101, "a1b2c3d4e5") -> favcat = Some(1), note = "old note"`.

    // A1. Oracle counterexample: POST response echoes a matching `<form id="galpop">` (`favcat=3`, `note="synth note"`)
    // followed by `<script>window.opener.alert("Favorites update failed");window.close();</script>`,
    // while server state was NOT updated (remains `favcat=1`, `note="old note"`).
    // Independent GET readback sees `favcat=1` -> MUST return `WriteUncertain` (`uncertain_outcome = true`)
    // with exactly 1 POST + 1 independent GET (never replaying POST).
    *server_state.fav_post_mode.lock().unwrap() =
        "echo_form_with_alert_failure_no_apply".to_string();
    *server_state.fav_get_mode.lock().unwrap() = "from_server_state".to_string();
    let posts_before_a1 = server_state.fav_post_attempts.load(Ordering::SeqCst);
    let gets_before_a1 = server_state.fav_get_attempts.load(Ordering::SeqCst);
    let form_plus_alert_err = client
        .set_favorite(FavoritesSetRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            favcat: 3,
            note: Some("synth note".to_string()),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(form_plus_alert_err.code, ErrorCode::WriteUncertain);
    assert!(form_plus_alert_err.uncertain_outcome);
    assert_eq!(
        server_state.fav_post_attempts.load(Ordering::SeqCst) - posts_before_a1,
        1
    );
    assert_eq!(
        server_state.fav_get_attempts.load(Ordering::SeqCst) - gets_before_a1,
        1
    );

    // A2. POST response echoes a clean matching `<form id="galpop">` (no script at all!) for the requested
    // `set_favorite(favcat=3, note="synth note")` AND `remove_favorite()`, but the server state did NOT actually persist
    // (still `favcat=1, note="old note"`).
    // Because POST form echo cannot prove persistence, independent GET readback reads the stale server state
    // and MUST return `WriteUncertain` for both `set_favorite` and `remove_favorite`.
    *server_state.fav_post_mode.lock().unwrap() =
        "echo_requested_form_without_applying".to_string();
    let posts_before_a2 = server_state.fav_post_attempts.load(Ordering::SeqCst);
    let gets_before_a2 = server_state.fav_get_attempts.load(Ordering::SeqCst);
    let echoed_unpersisted_set_err = client
        .set_favorite(FavoritesSetRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            favcat: 3,
            note: Some("synth note".to_string()),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(echoed_unpersisted_set_err.code, ErrorCode::WriteUncertain);
    assert!(echoed_unpersisted_set_err.uncertain_outcome);

    let echoed_unpersisted_rm_err = client
        .remove_favorite(FavoritesRemoveRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(echoed_unpersisted_rm_err.code, ErrorCode::WriteUncertain);
    assert!(echoed_unpersisted_rm_err.uncertain_outcome);
    assert_eq!(
        server_state.fav_post_attempts.load(Ordering::SeqCst) - posts_before_a2,
        2
    );
    assert_eq!(
        server_state.fav_get_attempts.load(Ordering::SeqCst) - gets_before_a2,
        2
    );

    // B1. Explicit business rejection on POST (`p.br` "Favorites update failed: gallery is locked.")
    // fails immediately with `ParseError` (`uncertain_outcome = false`) and 0 GET readbacks.
    *server_state.fav_post_mode.lock().unwrap() = "explicit_error".to_string();
    let posts_before_b1 = server_state.fav_post_attempts.load(Ordering::SeqCst);
    let gets_before_b1 = server_state.fav_get_attempts.load(Ordering::SeqCst);
    let explicit_post_err = client
        .set_favorite(FavoritesSetRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            favcat: 3,
            note: None,
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(explicit_post_err.code, ErrorCode::ParseError);
    assert!(!explicit_post_err.uncertain_outcome);
    assert_eq!(
        server_state.fav_post_attempts.load(Ordering::SeqCst) - posts_before_b1,
        1
    );
    assert_eq!(
        server_state.fav_get_attempts.load(Ordering::SeqCst) - gets_before_b1,
        0,
        "Explicit POST rejection must not issue unnecessary GET readback"
    );

    // B2. Script-only or unknown POST responses where the server did NOT apply the mutation
    // -> independent GET readback sees stale state (`favcat=1`) -> `WriteUncertain`.
    for post_mode in [
        "opener_alert_failure_script",
        "unknown_opener_call_script",
        "no_apply_close_script",
        "helper_close_function",
        "close_script_with_failure_text",
        "unknown_text",
    ] {
        *server_state.fav_post_mode.lock().unwrap() = post_mode.to_string();
        *server_state.fav_get_mode.lock().unwrap() = "from_server_state".to_string();

        let set_err = client
            .set_favorite(FavoritesSetRequest {
                gid: 3000101,
                token: "a1b2c3d4e5".to_string(),
                favcat: 3,
                note: Some("synth note".to_string()),
                site: SiteKind::Eh,
            })
            .await
            .unwrap_err();
        assert_eq!(
            set_err.code,
            ErrorCode::WriteUncertain,
            "set_favorite must return WriteUncertain when server state is unapplied for post_mode {}",
            post_mode
        );
        assert!(set_err.uncertain_outcome);

        let rm_err = client
            .remove_favorite(FavoritesRemoveRequest {
                gid: 3000101,
                token: "a1b2c3d4e5".to_string(),
                site: SiteKind::Eh,
            })
            .await
            .unwrap_err();
        assert_eq!(
            rm_err.code,
            ErrorCode::WriteUncertain,
            "remove_favorite must return WriteUncertain when server state is unapplied for post_mode {}",
            post_mode
        );
        assert!(rm_err.uncertain_outcome);
    }

    // C. Legitimate server state updates confirmed by independent GET readback:
    // 1) Set `favcat=3, note="synth note"` -> server updates state -> independent GET reads `(Some(3), "synth note")` -> succeeds
    *server_state.fav_post_mode.lock().unwrap() = "apply_and_close_script".to_string();
    *server_state.fav_get_mode.lock().unwrap() = "from_server_state".to_string();
    let posts_before_c1 = server_state.fav_post_attempts.load(Ordering::SeqCst);
    let gets_before_c1 = server_state.fav_get_attempts.load(Ordering::SeqCst);
    let applied_set = client
        .set_favorite(FavoritesSetRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            favcat: 3,
            note: Some("synth note".to_string()),
            site: SiteKind::Eh,
        })
        .await
        .expect("legitimate favorite update confirmed by independent GET should succeed");
    assert_eq!(applied_set["updated"], json!(true));
    assert_eq!(applied_set["favcat"], json!(3));
    assert_eq!(
        server_state.fav_post_attempts.load(Ordering::SeqCst) - posts_before_c1,
        1
    );
    assert_eq!(
        server_state.fav_get_attempts.load(Ordering::SeqCst) - gets_before_c1,
        1
    );

    // 2) Category change (`favcat=7, note="synth note"`) -> server updates state -> independent GET confirms `Some(7)`
    let cat_change = client
        .set_favorite(FavoritesSetRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            favcat: 7,
            note: Some("synth note".to_string()),
            site: SiteKind::Eh,
        })
        .await
        .expect("category change to favcat=7 confirmed by independent GET should succeed");
    assert_eq!(cat_change["favcat"], json!(7));

    // 3) Attempting to clear note (`note: Some("")`) when server fails to update note (still holds `"synth note"`)
    // -> independent GET readback sees non-empty `"synth note"` -> MUST fail with `WriteUncertain`
    *server_state.fav_post_mode.lock().unwrap() =
        "echo_requested_form_without_applying".to_string();
    let clear_note_stale_err = client
        .set_favorite(FavoritesSetRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            favcat: 7,
            note: Some("".to_string()),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(clear_note_stale_err.code, ErrorCode::WriteUncertain);
    assert!(clear_note_stale_err.uncertain_outcome);

    // 4) Legitimate clearing of note (`note: Some("")`) when server updates note to `""` -> independent GET confirms empty textarea -> succeeds
    *server_state.fav_post_mode.lock().unwrap() = "apply_and_close_script".to_string();
    let clear_note_ok = client
        .set_favorite(FavoritesSetRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            favcat: 7,
            note: Some("".to_string()),
            site: SiteKind::Eh,
        })
        .await
        .expect("clearing favorite note to empty string should succeed when independent GET confirms empty textarea");
    assert_eq!(clear_note_ok["updated"], json!(true));

    // 5) Legitimate removal (`remove_favorite`) -> server updates state to `favcat=None, note=""` -> independent GET confirms no checked radio & no `favdel` -> succeeds
    let applied_rm = client
        .remove_favorite(FavoritesRemoveRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .expect(
            "remove_favorite should succeed when independent GET confirms gallery is unfavorited",
        );
    assert_eq!(applied_rm["removed"], json!(true));

    // D. Independent GET readback returning HTTP 503, explicit error HTML, unknown structure, script-only HTML,
    // or a matching form accompanied by `<script>window.opener.alert(...)</script>` MUST return `WriteUncertain`
    // with POST count = 1 (never replaying POST).
    for bad_get_mode in [
        "503",
        "explicit_error",
        "unknown_text",
        "script_only",
        "opener_alert_failure_script",
        "form_with_alert_script",
    ] {
        *server_state.fav_post_mode.lock().unwrap() = "apply_and_close_script".to_string();
        *server_state.fav_get_mode.lock().unwrap() = bad_get_mode.to_string();
        let posts_before_bad_get = server_state.fav_post_attempts.load(Ordering::SeqCst);
        let gets_before_bad_get = server_state.fav_get_attempts.load(Ordering::SeqCst);

        let err = client
            .set_favorite(FavoritesSetRequest {
                gid: 3000101,
                token: "a1b2c3d4e5".to_string(),
                favcat: 3,
                note: Some("synth note".to_string()),
                site: SiteKind::Eh,
            })
            .await
            .unwrap_err();
        assert_eq!(
            err.code,
            ErrorCode::WriteUncertain,
            "GET readback mode {} must fail with WriteUncertain",
            bad_get_mode
        );
        assert!(err.uncertain_outcome);
        assert_eq!(
            server_state.fav_post_attempts.load(Ordering::SeqCst) - posts_before_bad_get,
            1,
            "POST must never be replayed when independent GET readback fails ({})",
            bad_get_mode
        );
        assert_eq!(
            server_state.fav_get_attempts.load(Ordering::SeqCst) - gets_before_bad_get,
            1,
            "Independent GET readback after write POST must not loop/retry ({})",
            bad_get_mode
        );
    }
    *server_state.fav_get_mode.lock().unwrap() = "from_server_state".to_string();

    // --- Item 1: Comment post pre-read snapshot, delta verification & redirect semantics ---
    // A0. If pre-POST detail GET fails (503), `post_gallery_comment` MUST abort before sending any POST
    *server_state.detail_get_mode.lock().unwrap() = "pre_read_503".to_string();
    let before_preread_fail = server_state.write_comment_attempts.load(Ordering::SeqCst);
    let preread_err = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "This is a valid comment with more than 10 chars!".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(
        server_state.write_comment_attempts.load(Ordering::SeqCst),
        before_preread_fail,
        "Pre-read failure must never blindly dispatch the comment POST"
    );
    assert!(!preread_err.uncertain_outcome);
    *server_state.detail_get_mode.lock().unwrap() = "default".to_string();

    // A. Server returning unchanged old detail page fails with WriteUncertain (POST count = 1)
    let before_stale = server_state.write_comment_attempts.load(Ordering::SeqCst);
    let stale_err = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "trigger_stale_detail_comment".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(
        server_state.write_comment_attempts.load(Ordering::SeqCst) - before_stale,
        1
    );
    assert_eq!(stale_err.code, ErrorCode::WriteUncertain);
    assert!(stale_err.uncertain_outcome);

    // A2. Re-submitting identical text when pre-POST detail ALREADY had that user comment
    // and post-POST detail is unchanged MUST fail with WriteUncertain
    *server_state.detail_get_mode.lock().unwrap() = "already_has_new_comment".to_string();
    let dup_err = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "This is a valid comment with more than 10 chars!".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(dup_err.code, ErrorCode::WriteUncertain);
    assert!(dup_err.uncertain_outcome);

    // A3. Submitting a >=10-char substring of an existing user comment when the comment does not
    // change MUST fail with WriteUncertain
    *server_state.detail_get_mode.lock().unwrap() = "before_append".to_string();
    let substr_err = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "comment from current user".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(substr_err.code, ErrorCode::WriteUncertain);
    assert!(substr_err.uncertain_outcome);

    // B. Server appending to existing comment by current user (`before_append` -> `GALLERY_DETAIL_AFTER_APPENDED_COMMENT_HTML`) succeeds
    *server_state.detail_get_mode.lock().unwrap() = "before_append".to_string();
    let appended_comments = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "Appended follow-up note after initial review.".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .expect("appended comment by current user should succeed when pre/post delta matches");
    assert_eq!(appended_comments.len(), 3);
    *server_state.detail_get_mode.lock().unwrap() = "default".to_string();

    // C. Server returning explicit p.br rejection fails with CommentRejected
    let rejected_err = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "trigger_rejected_comment_123".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(rejected_err.code, ErrorCode::CommentRejected);
    assert!(!rejected_err.uncertain_outcome);

    // D. 307 and 308 redirects on write POST MUST NOT downgrade to GET or replay POST;
    // they return WriteUncertain with 0 confirmation GET requests (only 1 pre-read GET + 1 write POST = 2 requests)
    let recs_before_307 = server_state.recorded.lock().unwrap().len();
    let err_307 = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "trigger_307_redirect_comment".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    let recs_after_307 = server_state.recorded.lock().unwrap().len();
    assert_eq!(
        recs_after_307 - recs_before_307,
        2,
        "307 redirect on write POST must only record pre-read GET + 1 POST (no follow-up GET or replayed POST)"
    );
    assert_eq!(err_307.code, ErrorCode::WriteUncertain);
    assert!(err_307.uncertain_outcome);

    let recs_before_308 = server_state.recorded.lock().unwrap().len();
    let err_308 = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "trigger_308_redirect_comment".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    let recs_after_308 = server_state.recorded.lock().unwrap().len();
    assert_eq!(
        recs_after_308 - recs_before_308,
        2,
        "308 redirect on write POST must only record pre-read GET + 1 POST (no follow-up GET or replayed POST)"
    );
    assert_eq!(err_308.code, ErrorCode::WriteUncertain);
    assert!(err_308.uncertain_outcome);

    // E. 303 redirect to a stale detail page still fails validation with WriteUncertain
    let err_303_stale = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text: "trigger_303_confirm_stale_comment".to_string(),
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(err_303_stale.code, ErrorCode::WriteUncertain);
    assert!(err_303_stale.uncertain_outcome);

    // F. 303 redirect to an updated detail page containing the submitted comment succeeds
    let ok_303_comments = client
        .post_gallery_comment(CommentPostRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            comment_text:
                "This is a valid comment with more than 10 chars! [trigger_303_confirm_ok]"
                    .to_string(),
            site: SiteKind::Eh,
        })
        .await
        .expect("303 redirect followed by confirmation GET with matching comment should succeed");
    assert_eq!(ok_303_comments.len(), 4);

    server_handle.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn async_session_generation_races_do_not_pollute_cookie_jar_or_rating_contexts() {
    let (origin, server_state, server_handle) = spawn_mock_site_server().await;

    let config = SiteClientConfig {
        proxy: Default::default(),
        max_html_bytes: 64 * 1024,
        max_api_bytes: 16 * 1024,
        max_redirect_hops: 3,
        min_html_interval: Duration::from_millis(1),
        read_max_retries: 0,
        request_timeout: Duration::from_secs(2),
        test_origin: Some(origin.clone()),
        test_root_certificate: None,
    };
    let client = Arc::new(SiteClient::new(config).unwrap());

    // --- Race 1: Delayed Account A detail GET + Set-Cookie completing AFTER clear_session -> set_cookies(B) ---
    // Must NEVER bind Account A's apikey to Account B's session AND must NEVER overwrite Account B's cookies
    // (or restore Account A's cookies after logout).
    client
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777001".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "account_a_hash".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();

    *server_state.detail_get_mode.lock().unwrap() = "delayed_account_a_set_cookie".to_string();
    *server_state.detail_barrier_enabled.lock().unwrap() = true;

    let entered_wait = server_state.detail_entered.notified();
    let client_for_a = Arc::clone(&client);
    let detail_task_a = tokio::spawn(async move {
        client_for_a
            .fetch_gallery_detail(GalleryDetailRequest {
                gid: 3000101,
                token: "a1b2c3d4e5".to_string(),
                site: SiteKind::Eh,
                thumb_page: None,
            })
            .await
    });

    // Wait until Account A's detail GET is in flight inside the local server
    entered_wait.await;

    // While Account A's detail GET is suspended on the server:
    // 1) clear_session()
    // 2) set_cookies(Account B: 777002)
    client.clear_session();
    client
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777002".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "account_b_hash".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();

    // Release Account A's delayed response (which carries Account A's apiuid/apikey AND Set-Cookie headers)
    *server_state.detail_barrier_enabled.lock().unwrap() = false;
    server_state.detail_release.notify_waiters();

    let _ = detail_task_a.await.unwrap().expect("detail parse succeeds");

    // Verify Account B's cookie jar was NOT polluted by Account A's delayed Set-Cookie headers
    let current_cookie_header = client
        .cookie_header_for_url(&origin, RequestPurpose::SiteHtml)
        .expect("Account B cookies must be present");
    assert!(
        current_cookie_header.contains("ipb_member_id=777002"),
        "Account B member_id must remain intact"
    );
    assert!(
        current_cookie_header.contains("ipb_pass_hash=account_b_hash"),
        "Account B pass_hash must remain intact"
    );
    assert!(
        !current_cookie_header.contains("stale_account_a"),
        "Delayed Set-Cookie from Account A must never be applied to Account B's jar"
    );

    // Verify Account A's apiuid/apikey from the delayed detail response was NOT bound to Account B!
    let rate_before = server_state.write_rating_attempts.load(Ordering::SeqCst);
    let rate_err_b = client
        .submit_gallery_rating(RatingSubmitRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            rating: 4.5,
            site: SiteKind::Eh,
        })
        .await
        .unwrap_err();
    assert_eq!(rate_err_b.code, ErrorCode::AuthRequired);
    assert_eq!(
        server_state.write_rating_attempts.load(Ordering::SeqCst),
        rate_before,
        "Account A's delayed detail response must never bind rating context for Account B"
    );

    // --- Race 2: Delayed GET + Set-Cookie completing AFTER clear_session() (logout) ---
    // Must NEVER restore cookies into the logged-out jar.
    *server_state.detail_barrier_enabled.lock().unwrap() = true;
    let entered_logout_wait = server_state.detail_entered.notified();
    let client_for_logout = Arc::clone(&client);
    let delayed_b_task = tokio::spawn(async move {
        client_for_logout
            .fetch_gallery_detail(GalleryDetailRequest {
                gid: 3000101,
                token: "a1b2c3d4e5".to_string(),
                site: SiteKind::Eh,
                thumb_page: None,
            })
            .await
    });
    entered_logout_wait.await;

    // User logs out while GET is in flight
    let logged_out = client.clear_session();
    assert!(!logged_out.authenticated);

    *server_state.detail_barrier_enabled.lock().unwrap() = false;
    server_state.detail_release.notify_waiters();
    let _ = delayed_b_task.await.unwrap();

    assert!(
        !client.session_status().authenticated,
        "Delayed Set-Cookie from pre-logout request must never re-authenticate a cleared session"
    );
    assert!(
        client
            .cookie_header_for_url(&origin, RequestPurpose::SiteHtml)
            .is_none(),
        "Cleared cookie jar must remain empty after stale response finishes"
    );

    // --- Race 3: Rating submission vs concurrent session switch ---
    // 3a. Login as Account A, fetch detail to bind Account A's rating context.
    // Start rating POST with server barrier; while rating POST is in flight, switch to Account B.
    // Verify that the dispatched rating POST used Account A's cookies (same generation snapshot as Account A's apikey,
    // NEVER mixing Account A's apikey with Account B's cookies), and that because the session changed before
    // post-write completion, `submit_gallery_rating` returns `WriteUncertain` (`uncertain_outcome = true`)
    // rather than confirming cross-generation success.
    *server_state.detail_get_mode.lock().unwrap() = "default".to_string();
    client
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777001".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "account_a_hash".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();

    client
        .fetch_gallery_detail(GalleryDetailRequest {
            gid: 3000101,
            token: "a1b2c3d4e5".to_string(),
            site: SiteKind::Eh,
            thumb_page: None,
        })
        .await
        .unwrap();

    *server_state.rating_barrier_enabled.lock().unwrap() = true;
    let rating_entered_wait = server_state.rating_entered.notified();
    let client_for_rate = Arc::clone(&client);
    let rate_task = tokio::spawn(async move {
        client_for_rate
            .submit_gallery_rating(RatingSubmitRequest {
                gid: 3000101,
                token: "a1b2c3d4e5".to_string(),
                rating: 4.5,
                site: SiteKind::Eh,
            })
            .await
    });

    rating_entered_wait.await;

    // Switch session to Account B while Account A's rating POST is in flight
    client
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777002".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "account_b_hash".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();

    *server_state.rating_barrier_enabled.lock().unwrap() = false;
    server_state.rating_release.notify_waiters();

    let rate_race_err = rate_task.await.unwrap().expect_err(
        "rating POST that crossed a session generation change must not confirm success",
    );
    assert_eq!(rate_race_err.code, ErrorCode::WriteUncertain);
    assert!(rate_race_err.uncertain_outcome);

    // Verify the recorded `/api.php` request used Account A's cookies (same generation snapshot as Account A's apikey)
    {
        let recs = server_state.recorded.lock().unwrap();
        let last_rate_req = recs
            .iter()
            .rev()
            .find(|r| r.method == "POST" && r.path_and_query == "/api.php")
            .unwrap();
        let cookie_hdr = last_rate_req.headers.get("cookie").unwrap();
        assert!(cookie_hdr.contains("ipb_member_id=777001"));
        assert!(!cookie_hdr.contains("777002"));
    }

    // --- Race 4: Favorite mutation vs concurrent session change during independent GET readback ---
    // Start `set_favorite` as Account B (777002); when the independent GET readback hits the server barrier,
    // clear or switch the session -> `set_favorite` MUST return `WriteUncertain` (`uncertain_outcome = true`)
    // and never confirm cross-generation success or replay the POST.
    *server_state.fav_post_mode.lock().unwrap() = "apply_and_close_script".to_string();
    *server_state.fav_get_mode.lock().unwrap() = "from_server_state".to_string();
    *server_state.fav_get_barrier_enabled.lock().unwrap() = true;
    let fav_posts_before_race = server_state.fav_post_attempts.load(Ordering::SeqCst);
    let fav_gets_before_race = server_state.fav_get_attempts.load(Ordering::SeqCst);
    let fav_get_entered_wait = server_state.fav_get_entered.notified();
    let client_for_fav = Arc::clone(&client);
    let fav_race_task = tokio::spawn(async move {
        client_for_fav
            .set_favorite(FavoritesSetRequest {
                gid: 3000101,
                token: "a1b2c3d4e5".to_string(),
                favcat: 5,
                note: Some("race note".to_string()),
                site: SiteKind::Eh,
            })
            .await
    });

    fav_get_entered_wait.await;
    client.clear_session();
    *server_state.fav_get_barrier_enabled.lock().unwrap() = false;
    server_state.fav_get_release.notify_waiters();

    let fav_race_err = fav_race_task.await.unwrap().expect_err(
        "favorite mutation whose independent GET readback crossed a session generation change must not confirm success",
    );
    assert_eq!(fav_race_err.code, ErrorCode::WriteUncertain);
    assert!(fav_race_err.uncertain_outcome);
    assert_eq!(
        server_state.fav_post_attempts.load(Ordering::SeqCst) - fav_posts_before_race,
        1
    );
    assert_eq!(
        server_state.fav_get_attempts.load(Ordering::SeqCst) - fav_gets_before_race,
        1
    );

    server_handle.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_cookie_mutation_is_reported_once_for_saving() {
    let (origin, _server_state, server_handle) = spawn_mock_site_server().await;

    let config = SiteClientConfig {
        proxy: Default::default(),
        max_html_bytes: 64 * 1024,
        max_api_bytes: 16 * 1024,
        max_redirect_hops: 3,
        min_html_interval: Duration::from_millis(1),
        read_max_retries: 0,
        request_timeout: Duration::from_millis(300),
        test_origin: Some(origin),
        test_root_certificate: None,
    };
    let client = Arc::new(SiteClient::new(config).unwrap());
    client
        .set_cookies(
            serde_json::from_value(json!([
                {"name":"ipb_member_id","value":"777001","domain":".e-hentai.org","path":"/","secure":true,"host_only":false},
                {"name":"ipb_pass_hash","value":"account_a_hash","domain":".e-hentai.org","path":"/","secure":true,"host_only":false}
            ]))
            .unwrap(),
        )
        .unwrap();
    assert!(client.take_pending_cookie_sync_event().is_none());
    let _ = client
        .fetch_gallery_list(GalleryListRequest {
            source: Default::default(),
            site: SiteKind::Eh,
            query: Some("expire_pass_hash".into()),
            page: None,
            next: None,
            prev: None,
            cats: None,
        })
        .await;
    let event = client
        .take_pending_cookie_sync_event()
        .expect("a changed jar is reported");
    assert!(!event.status.authenticated);
    assert_eq!(event.cookies.len(), 1);
    assert_eq!(event.cookies[0].name, "ipb_member_id");
    assert!(client.take_pending_cookie_sync_event().is_none());

    server_handle.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ex_sign_on_round_trip_restores_expired_ex_cookies_and_reloads_the_requested_page() {
    let (origin, server, handle) = spawn_mock_site_server().await;
    let client = SiteClient::new(SiteClientConfig {
        test_origin: Some(origin),
        min_html_interval: Duration::ZERO,
        ..Default::default()
    })
    .unwrap();
    let list = |query: &str| GalleryListRequest {
        source: Default::default(),
        site: SiteKind::Ex,
        query: Some(query.to_string()),
        page: None,
        next: None,
        prev: None,
        cats: None,
    };

    let signed_out = client.fetch_gallery_list(list("ex_ok")).await.unwrap_err();
    assert_eq!(signed_out.code, ErrorCode::AuthRequired);

    let login = ["ipb_member_id", "ipb_pass_hash"].map(|name| StoredCookie {
        name: name.to_string(),
        value: "synthetic".to_string(),
        domain: "e-hentai.org".to_string(),
        path: "/".to_string(),
        secure: true,
        host_only: false,
        expiration_date: None,
    });
    let before = client.set_cookies(login.to_vec()).unwrap();
    assert!(!before.has_ex_access);

    let page = client.fetch_gallery_list(list("ex_ok")).await.unwrap();
    assert_eq!(page.items.len(), 2);
    let after = client.session_status();
    assert!(after.has_ex_access);
    // One observable change, so the host accepts and stores it as the next generation.
    let event = client.take_pending_cookie_sync_event().unwrap();
    assert_eq!(event.generation, before.generation + 1);
    assert!(event.cookies.iter().any(|c| c.name == "igneous"));

    let handoffs = || {
        let recorded = server.recorded.lock().unwrap();
        recorded
            .iter()
            .filter(|r| r.path_and_query.starts_with("/remoteapi.php"))
            .count()
    };
    assert_eq!(handoffs(), 1);
    client.fetch_gallery_list(list("ex_ok")).await.unwrap();
    assert_eq!(handoffs(), 1, "valid EX cookies need no second sign-on");

    let denied = client
        .fetch_gallery_list(list("ex_denied"))
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::ExAccessDenied);
    assert_eq!(handoffs(), 2, "a refused sign-on must not loop");

    let mut stale = login.to_vec();
    stale.push(StoredCookie {
        name: "igneous".to_string(),
        value: "stale".to_string(),
        domain: "exhentai.org".to_string(),
        ..login[0].clone()
    });
    let before = client.set_cookies(stale).unwrap();
    let account = client.account_revision();
    client.fetch_gallery_list(list("ex_ok")).await.unwrap();
    let after = client.session_status();
    assert!(after.has_ex_access, "the renewed credential must be kept");
    assert_ne!(after.generation, before.generation);
    // Downloads are bound to the account, which is still the same one.
    assert_eq!(client.account_revision(), account);
    client.clear_session();
    assert_ne!(client.account_revision(), account);
    handle.abort();
}
