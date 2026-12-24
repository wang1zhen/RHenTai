//! A small HTTPS imitation of the gallery site that records what the application asks for.
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const COOKIES: &str = "ipb_member_id=100; ipb_pass_hash=SYNTHETIC_SESSION";
pub const TITLE: &str = "Fixture book";
const PAGES: u32 = 3;

#[derive(Default)]
pub struct State {
    /// `METHOD path?query` in order of arrival.
    pub requests: Vec<String>,
    pub problems: Vec<String>,
    pub ratings: Vec<u64>,
    pub comments: Vec<String>,
    pub favorite: Option<String>,
    pub favorite_writes: usize,
    /// Pages whose next image download fails once.
    pub break_image: Option<u32>,
}

pub struct Site {
    pub origin: String,
    pub certificate: PathBuf,
    pub state: Arc<Mutex<State>>,
    online: Arc<AtomicBool>,
}

/// Distinct, visibly different pages: a coloured frame around a grey field.
pub fn page_png(page: u32) -> Vec<u8> {
    let color = [[200, 60, 60], [60, 160, 60], [60, 90, 200]][(page as usize - 1) % 3];
    let image = image::RgbImage::from_fn(600, 840, |x, y| {
        let edge = x < 40 || y < 40 || x >= 560 || y >= 800;
        image::Rgb(if edge { color } else { [225, 225, 220] })
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

impl Site {
    pub fn start(directory: &Path) -> Self {
        let key = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let certificate = directory.join("fixture.pem");
        std::fs::write(&certificate, key.cert.pem()).unwrap();
        let private = PrivatePkcs8KeyDer::from(key.signing_key.serialize_der());
        let config =
            ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![key.cert.der().clone()], private.into())
                .unwrap();
        let config = Arc::new(config);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("https://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let online = Arc::new(AtomicBool::new(true));
        let site = Self {
            origin: origin.clone(),
            certificate,
            state: state.clone(),
            online: online.clone(),
        };
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if !online.load(Ordering::SeqCst) {
                    state.lock().unwrap().requests.push("OFFLINE".into());
                    continue;
                }
                let (config, state, origin) = (config.clone(), state.clone(), origin.clone());
                std::thread::spawn(move || {
                    let _ = answer(stream, config, &state, &origin);
                });
            }
        });
        site
    }

    /// From now on connections are dropped, and even attempting one is recorded.
    pub fn go_offline(&self) {
        self.online.store(false, Ordering::SeqCst);
    }

    pub fn count(&self, wanted: impl Fn(&str) -> bool) -> usize {
        let state = self.state.lock().unwrap();
        state.requests.iter().filter(|line| wanted(line)).count()
    }
}

fn answer(
    stream: TcpStream,
    config: Arc<ServerConfig>,
    state: &Mutex<State>,
    origin: &str,
) -> std::io::Result<()> {
    let connection = ServerConnection::new(config).map_err(std::io::Error::other)?;
    let mut reader = BufReader::new(StreamOwned::new(connection, stream));
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let (mut length, mut cookie) = (0usize, String::new());
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? <= 2 {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "cookie" => cookie = value.trim().to_owned(),
                _ => {}
            }
        }
    }
    let mut body = vec![0; length.min(20_000)];
    reader.read_exact(&mut body)?;
    let body = String::from_utf8_lossy(&body).into_owned();

    let (status, kind, content) = {
        let mut state = state.lock().unwrap();
        state.requests.push(format!("{method} {target}"));
        if method == "POST" && !cookie.contains("ipb_pass_hash=SYNTHETIC_SESSION") {
            state
                .problems
                .push(format!("write without a session: {target}"));
        }
        if target.starts_with("/img/") && !cookie.is_empty() {
            state.problems.push("image request carried cookies".into());
        }
        respond(&mut state, &method, &target, &body, origin)
    };
    let stream = reader.get_mut();
    write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        content.len()
    )?;
    stream.write_all(&content)?;
    stream.conn.send_close_notify();
    stream.flush()
}

fn field(form: &str, name: &str) -> Option<String> {
    url::form_urlencoded::parse(form.as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

fn link(page: u32) -> String {
    format!("https://e-hentai.org/s/{page:010x}/42-{page}")
}

fn listing(origin: &str) -> String {
    format!(
        r#"<html><p class="searchtext">Found 1 result</p><table class="itg gltc"><tr><td class="cn">Manga</td><td><a href="https://e-hentai.org/g/42/abcdef0123/"><div class="glink">{TITLE}</div></a><img src="{origin}/img/1.png"><div>{PAGES} pages</div></td></tr></table></html>"#
    )
}

fn detail(state: &State, origin: &str) -> String {
    let thumbs: String = (1..=PAGES)
        .map(|page| {
            let link = link(page);
            format!(r#"<a href="{link}"><img src="{origin}/img/{page}.png"></a>"#)
        })
        .collect();
    let mut text = "An earlier synthetic comment.".to_owned();
    for comment in &state.comments {
        text.push_str("<br><br>");
        text.push_str(comment);
    }
    let average = state.ratings.last().map_or(4., |half| *half as f64 / 2.);
    format!(
        r#"<html><h1 id="gn">{TITLE}</h1><div id="gd1"><div style="background:url({origin}/img/1.png)"></div></div><div id="gdc"><div class="cs">Manga</div></div><table id="gdd"><tr><td class="gdt1">Length:</td><td class="gdt2">{PAGES} pages</td></tr><tr><td class="gdt1">Language:</td><td class="gdt2">Chinese</td></tr></table><div id="taglist"><table><tr><td class="tc">female:</td><td><div id="td_female:big_hat"><a>big hat</a></div></td></tr></table></div><div id="rating_image" class="ir" style="background-position:-16px -1px"></div><span id="rating_label">Average: {average}</span><span id="rating_count">1</span><div id="gnd">There are newer versions of this gallery available:<br><a href="https://e-hentai.org/g/43/abcdef0123/">{TITLE} 2</a>, added 2026-12-01</div><div id="gdt">{thumbs}</div><div id="cdiv"><div class="c1"><div class="c2"><div class="c3">Posted on 1 October 2026, 12:00 by: <a href="https://forums.e-hentai.org/index.php?showuser=100">Synthetic account</a></div><div class="c4"><a onclick="edit_comment(1)">Edit</a></div><div class="c5"><span>0</span></div></div><div class="c6" id="comment_1">{text}</div></div></div><script>var gid = 42; var token = "abcdef0123"; var apiuid = 100; var apikey = "fixture-api-key";</script></html>"#
    )
}

fn respond(
    state: &mut State,
    method: &str,
    target: &str,
    body: &str,
    origin: &str,
) -> (u16, &'static str, Vec<u8>) {
    let html = |text: String| (200, "text/html", text.into_bytes());
    let (path, _query) = target.split_once('?').unwrap_or((target, ""));
    if let Some(page) = path
        .strip_prefix("/img/")
        .and_then(|name| name.strip_suffix(".png"))
        .and_then(|page| page.parse().ok())
    {
        if state.break_image == Some(page) {
            state.break_image = None;
            return (404, "text/html", Vec::new());
        }
        return (200, "image/png", page_png(page));
    }
    if let Some(page) = path
        .strip_prefix("/s/")
        .and_then(|rest| rest.rsplit_once('-'))
        .and_then(|(_, page)| page.parse::<u32>().ok())
    {
        let turn = |id: &str, page: u32| format!(r#"<a id="{id}" href="{}">x</a>"#, link(page));
        let mut turns = String::new();
        if page < PAGES {
            turns += &turn("next", page + 1);
        }
        if page > 1 {
            turns += &turn("prev", page - 1);
        }
        return html(format!(
            r#"<html><div id="i2"><div class="sn"><div><span>{page}</span>/<span>{PAGES}</span></div></div></div><img id="img" src="{origin}/img/{page}.png" style="width:600px;height:840px">{turns}</html>"#
        ));
    }
    match (method, path) {
        ("GET", "/") => html(listing(origin)),
        ("GET", "/popular" | "/watched" | "/toplist.php") => html(listing(origin)),
        ("GET", "/g/42/abcdef0123/") => html(detail(state, origin)),
        ("GET", "/g/43/abcdef0123/") => html(format!(
            r#"<html><h1 id="gn">{TITLE} 2</h1><table id="gdd"><tr><td class="gdt1">Length:</td><td class="gdt2">1 page</td></tr></table><div id="gdt"><a href="https://e-hentai.org/s/0000000001/43-1"><img src="{origin}/img/1.png"></a></div><script>var gid = 43; var token = "abcdef0123"; var apiuid = 100; var apikey = "fixture-api-key";</script></html>"#
        )),
        ("GET", "/repos/wang1zhen/RHenTai/releases/latest") => {
            html(r#"{"tag_name":"v99.0.0","html_url":"https://github.com/wang1zhen/RHenTai/releases/tag/v99.0.0"}"#.into())
        }
        ("GET", path) if path.contains("EhTagTranslation") => html(
            r#"{"data":[{"namespace":"female","data":{"big hat":{"name":"大帽子"}}}]}"#.into(),
        ),
        ("POST", "/g/42/abcdef0123/") => {
            state
                .comments
                .push(field(body, "commenttext_new").unwrap_or_default());
            html(detail(state, origin))
        }
        ("GET", "/gallerypopups.php") => {
            let radios: String = (0..10)
                .map(|slot| {
                    let on = state.favorite.as_deref() == Some(slot.to_string().as_str());
                    let checked = if on { " checked" } else { "" };
                    format!(r#"<input type="radio" name="favcat" value="{slot}"{checked}>"#)
                })
                .collect();
            let delete = state
                .favorite
                .as_ref()
                .map(|_| r#"<input type="radio" name="favcat" value="favdel">"#)
                .unwrap_or_default();
            html(format!(
                r#"<html><form id="galpop">{radios}{delete}<textarea name="favnote"></textarea></form></html>"#
            ))
        }
        ("POST", "/gallerypopups.php") => {
            state.favorite = field(body, "favcat").filter(|slot| slot != "favdel");
            state.favorite_writes += 1;
            html("<html>Received.</html>".into())
        }
        ("GET", "/favorites.php") => {
            let folders: String = (0..10)
                .map(|slot| format!(r#"<div class="fp"><div>0</div><div>Shelf {slot}</div></div>"#))
                .collect();
            let books = match state.favorite {
                Some(_) => listing(origin),
                None => r#"<p class="ip">There are no galleries in this favorite</p>"#.into(),
            };
            html(format!("<html>{folders}{books}</html>"))
        }
        ("POST", "/api.php") => {
            let request: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let half = request["rating"].as_u64().unwrap_or(0);
            state.ratings.push(half);
            let stars = half as f64 / 2.;
            let answer = serde_json::json!({
                "rating_avg": stars, "rating_usr": stars, "rating_cnt": 1
            });
            (200, "application/json", answer.to_string().into_bytes())
        }
        _ => {
            state
                .problems
                .push(format!("unexpected request: {method} {target}"));
            (404, "text/html", Vec::new())
        }
    }
}
