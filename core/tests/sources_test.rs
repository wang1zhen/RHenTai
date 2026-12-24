//! Lists other than the search, GitHub requests, and proxies, over real local connections.
#![cfg(feature = "test-http-origin")]
use rhentai_core::site::{
    parse_gallery_detail_html, parse_proxy, GalleryListRequest, ListSource, Proxy, SiteClient,
    SiteClientConfig, SiteKind, StoredCookie, TopPeriod,
};
use rhentai_core::ErrorCode;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Answers every connection from `respond` and records request heads.
fn serve(
    respond: impl Fn(&str) -> (u16, String) + Send + 'static,
) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let seen = heads.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut head = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            while reader.read_line(&mut head).unwrap_or(0) > 2 {}
            seen.lock().unwrap().push(head.clone());
            let target = head.split_whitespace().nth(1).unwrap_or("").to_owned();
            let (status, body) = respond(&target);
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (address, heads)
}

fn client(address: &str, proxy: Proxy) -> SiteClient {
    SiteClient::new(SiteClientConfig {
        proxy,
        test_origin: Some(format!("http://{address}").parse().unwrap()),
        min_html_interval: Duration::ZERO,
        read_max_retries: 0,
        ..Default::default()
    })
    .unwrap()
}

fn listing(pages: &str) -> String {
    format!(
        r#"<table class="ptt"><tr>{pages}</tr></table><table class="itg gltc"><tr><td class="cn">Manga</td><td><a href="https://e-hentai.org/g/42/abcdef0123/"><div class="glink">Book</div></a></td></tr></table>"#
    )
}

fn request(source: ListSource, next: Option<&str>) -> GalleryListRequest {
    GalleryListRequest {
        source,
        site: SiteKind::Eh,
        query: Some("ignored where it means nothing".into()),
        page: None,
        next: next.map(Into::into),
        prev: None,
        cats: None,
    }
}

#[tokio::test]
async fn popular_watched_and_rankings_use_their_own_pages() {
    let (address, heads) = serve(|target| {
        let pages = match target {
            "/toplist.php?tl=15" => {
                r##"<td class="ptds"><a href="#">1</a></td><td><a href="#">2</a></td>"##
            }
            "/toplist.php?tl=15&p=1" => {
                r##"<td><a href="#">1</a></td><td class="ptds"><a href="#">2</a></td>"##
            }
            _ => "",
        };
        (200, listing(pages))
    });
    let client = client(&address, Proxy::Direct);
    let popular = client
        .fetch_gallery_list(request(ListSource::Popular, None))
        .await
        .unwrap();
    assert_eq!(popular.items.len(), 1);
    assert_eq!((popular.next_cursor, popular.prev_cursor), (None, None));

    let top = ListSource::Top(TopPeriod::Yesterday);
    let first = client.fetch_gallery_list(request(top, None)).await.unwrap();
    assert_eq!(first.next_cursor.as_deref(), Some("1"));
    assert_eq!(first.prev_cursor, None);
    let last = client
        .fetch_gallery_list(request(top, Some("1")))
        .await
        .unwrap();
    assert_eq!(last.next_cursor, None);
    assert_eq!(last.prev_cursor.as_deref(), Some("0"));

    // Without an account the watched list is refused before anything is sent.
    let before = heads.lock().unwrap().len();
    let denied = client
        .fetch_gallery_list(request(ListSource::Watched, None))
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::AuthRequired);
    assert_eq!(heads.lock().unwrap().len(), before);
    client
        .set_cookies(
            ["ipb_member_id", "ipb_pass_hash"]
                .map(|name| StoredCookie {
                    name: name.into(),
                    value: "synthetic".into(),
                    domain: "e-hentai.org".into(),
                    path: "/".into(),
                    secure: true,
                    host_only: false,
                    expiration_date: None,
                })
                .to_vec(),
        )
        .unwrap();
    client
        .fetch_gallery_list(request(ListSource::Watched, None))
        .await
        .unwrap();
    let targets: Vec<_> = heads
        .lock()
        .unwrap()
        .iter()
        .map(|head| head.split_whitespace().nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(targets[0], "/popular");
    assert!(targets.last().unwrap().starts_with("/watched?f_search="));
}

#[tokio::test]
async fn github_requests_reveal_no_account_and_accept_only_this_projects_releases() {
    let (address, heads) = serve(|target| {
        match target {
        "/repos/wang1zhen/RHenTai/releases/latest" => (
            200,
            r#"{"tag_name":"v9.0.0","html_url":"https://github.com/wang1zhen/RHenTai/releases/tag/v9.0.0"}"#.into(),
        ),
        _ => (200, "{}".into()),
    }
    });
    let client = client(&address, Proxy::Direct);
    let release = client.latest_release().await.unwrap().unwrap();
    assert_eq!(release.tag_name, "v9.0.0");
    assert_eq!(client.tag_translations().await.unwrap(), b"{}");
    for head in heads.lock().unwrap().iter() {
        let head = head.to_ascii_lowercase();
        assert!(!head.contains("cookie:") && head.contains("user-agent: rhentai/"));
    }

    let (address, _) = serve(|_| {
        let elsewhere = r#"{"tag_name":"v9","html_url":"https://evil.example/x"}"#;
        (200, elsewhere.into())
    });
    let client = self::client(&address, Proxy::Direct);
    assert!(client.latest_release().await.is_err());
    let (address, _) = serve(|_| (404, String::new()));
    let client = self::client(&address, Proxy::Direct);
    assert!(client.latest_release().await.unwrap().is_none());
}

#[tokio::test]
async fn a_custom_proxy_receives_every_request_and_can_be_changed_while_running() {
    let (site, direct) = serve(|_| (200, listing("")));
    let (proxy, proxied) = serve(|_| (200, listing("")));
    let client = client(&site, Proxy::Custom(proxy));
    let popular = || client.fetch_gallery_list(request(ListSource::Popular, None));
    popular().await.unwrap();
    assert_eq!(proxied.lock().unwrap().len(), 1);
    assert_eq!(direct.lock().unwrap().len(), 0);
    client.set_proxy(&Proxy::Direct).unwrap();
    popular().await.unwrap();
    assert_eq!(proxied.lock().unwrap().len(), 1);
    assert_eq!(direct.lock().unwrap().len(), 1);
    // A bad address keeps the working connection.
    assert!(client
        .set_proxy(&Proxy::Custom("ftp://x:1".into()))
        .is_err());
    popular().await.unwrap();
    assert_eq!(direct.lock().unwrap().len(), 2);
    assert_eq!(client.proxy(), Some(Proxy::Direct));
    client.block_network().unwrap();
    assert!(popular().await.is_err());
    assert_eq!(client.proxy(), None);
    assert_eq!(direct.lock().unwrap().len(), 2);
}

#[test]
fn proxy_addresses_are_normalized_and_checked() {
    let normal = |text: &str| parse_proxy(text).map(|url| url.to_string());
    assert_eq!(
        normal(" 127.0.0.1:7890 ").unwrap(),
        "http://127.0.0.1:7890/"
    );
    assert!(normal("socks5://localhost:1080")
        .unwrap()
        .starts_with("socks5h://localhost:1080"));
    for bad in [
        "",
        "ftp://host:1",
        "http://user:secret@host:1",
        "socks5://host",
        "http://host:1/path",
        "http://host:99999",
    ] {
        assert!(normal(bad).is_err(), "{bad}");
    }
}

#[test]
fn newer_uploads_are_listed_with_the_gallery() {
    let html = r#"<h1 id="gn">Book</h1><table id="gdd"><tr><td class="gdt1">Length:</td><td class="gdt2">1 page</td></tr></table>
        <div id="gnd">There are newer versions of this gallery available:<br>
        <a href="https://e-hentai.org/g/43/0123456789/">Book v2</a>, added 2026-01-01</div>
        <div id="gdt"><a href="https://e-hentai.org/s/0123456789/42-1"><img src="https://ehgt.org/a.jpg"></a></div>"#;
    let parsed =
        parse_gallery_detail_html(html, 200, Some("text/html"), 42, "abcdef0123", SiteKind::Eh)
            .unwrap();
    let newer = &parsed.detail.newer_versions;
    assert_eq!(newer.len(), 1);
    assert_eq!((newer[0].gid, newer[0].title.as_str()), (43, "Book v2"));
}
