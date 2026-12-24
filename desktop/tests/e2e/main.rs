//! Drives the real application through its accessibility tree against a local HTTPS fixture.
//! Needs a display; `scripts/e2e.sh` provides a virtual one.
mod site;

use serde_json::Value;
use site::{COOKIES, Site, TITLE, page_png};
use std::io::{BufRead, BufReader, Lines, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

struct App {
    child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    shots: Option<PathBuf>,
}

impl App {
    fn start(site: &Site, profile: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rhentai"))
            .env("RHENTAI_DATA_DIR", profile)
            .env("RHENTAI_FIXTURE_ORIGIN", &site.origin)
            .env("RHENTAI_FIXTURE_CA", &site.certificate)
            .env("GPUI_KIT_DRIVER", "stdin")
            .env("GPUI_KIT_DRIVER_SIZE", "1200x800")
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut app = Self {
            child,
            input,
            output,
            shots: std::env::var_os("RHENTAI_E2E_SHOTS").map(PathBuf::from),
        };
        app.wait("label:账号与设置");
        app
    }

    fn send(&mut self, command: &str) -> Value {
        writeln!(self.input, "{command}").expect("the application is running");
        loop {
            let line = self.output.next().expect("a reply").unwrap();
            if let Ok(reply) = serde_json::from_str::<Value>(&line) {
                return reply;
            }
        }
    }

    fn find(&mut self, selector: &str) -> Vec<Value> {
        let reply = self.send(&format!("find {selector}"));
        reply["elements"].as_array().cloned().unwrap_or_default()
    }

    fn wait(&mut self, selector: &str) -> Value {
        self.until(selector, |found| !found.is_empty()).remove(0)
    }

    fn until(&mut self, selector: &str, good: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let found = self.find(selector);
            if good(&found) {
                return found;
            }
            if Instant::now() > deadline {
                self.shot("failure");
                let labels: Vec<_> = self
                    .find("role:button")
                    .iter()
                    .map(|button| button["label"].to_string())
                    .collect();
                panic!("timed out on {selector}: {found:?}\nbuttons: {labels:?}");
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }

    fn gone(&mut self, selector: &str) {
        self.until(selector, <[Value]>::is_empty);
    }

    fn click(&mut self, selector: &str) {
        self.wait(selector);
        let reply = self.send(&format!("click {selector}"));
        assert_eq!(reply["ok"], true, "{selector}: {reply}");
        self.send("frame");
    }

    fn write(&mut self, selector: &str, text: &str) {
        self.click(selector);
        let reply = self.send(&format!("type {text}"));
        assert_eq!(reply["ok"], true, "{reply}");
    }

    /// Turns the wheel over the page until the control can be clicked.
    fn scroll_to(&mut self, selector: &str, step: i32) {
        for _ in 0..30 {
            if self.wait(selector)["visible"] == true {
                return;
            }
            let reply = self.send(&format!("scroll 700 600 0 {step} pixel"));
            assert_eq!(reply["ok"], true, "{reply}");
            self.send("frame");
        }
        panic!("{selector} never came into view");
    }

    fn key(&mut self, key: &str) {
        assert_eq!(self.send(&format!("key {key}"))["ok"], true);
    }

    fn choose(&mut self, list: &str, option: &str) {
        self.click(&format!("label:{list}"));
        self.click(&format!("role:listitem label:{option}"));
    }

    fn shot(&mut self, name: &str) {
        if let Some(directory) = &self.shots {
            std::thread::sleep(Duration::from_millis(400));
            let _ = Command::new("import")
                .args(["-window", "root"])
                .arg(directory.join(format!("{name}.png")))
                .status();
        }
    }

    fn quit(mut self) {
        let _ = writeln!(self.input, "quit");
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the application did not exit");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_until(what: &str, mut good: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !good() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn browse_read_write_download_and_read_offline() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path().join("profile");
    let site = Site::start(directory.path());
    let mut app = App::start(&site, &profile);

    // Nothing is requested before the user asks for it.
    app.wait("label:直接浏览");
    app.shot("01-welcome");
    assert_eq!(site.count(|_| true), 0);

    // Sign in with pasted cookies.
    app.click("label:账号与设置");
    app.write("label:\"登录 Cookie\"", "ipb_member_id=100");
    app.click("label:\"用 Cookie 登录\"");
    app.wait("role:alert");
    app.write("label:\"登录 Cookie\"", &format!("; {COOKIES}"));
    app.click("label:\"用 Cookie 登录\"");
    app.wait("label:退出登录");
    app.click("label:\"检查 E-Hentai\"");
    app.until("role:alert", |found| {
        found
            .iter()
            .any(|item| item["label"].to_string().contains("可以访问"))
    });
    app.shot("02-settings");

    // Search, filter and open.
    app.click("label:浏览与站点收藏");
    app.click("label:Manga");
    wait_until("category filter", || {
        site.count(|line| line.contains("f_cats=1019")) == 1
    });
    app.write("label:搜索", TITLE);
    app.key("enter");
    wait_until("search", || {
        site.count(|line| line.contains("f_search=Fixture")) == 1
    });
    app.wait("label:\"Fixture book\"");
    app.shot("03-results");
    app.click("label:\"Fixture book\"");
    app.wait("label:开始阅读");
    app.wait("label:\"big hat\"");
    app.shot("04-detail");

    // Read online: keys, page jump, and recovery from a failed image.
    site.state.lock().unwrap().break_image = Some(3);
    app.click("label:开始阅读");
    app.wait("label:\"第 1 页\"");
    app.shot("05-reader");
    app.key("right");
    app.wait("label:\"第 2 页\"");
    app.gone("label:\"第 1 页\"");
    app.key("right");
    app.click("label:\"重试第 3 页\"");
    app.wait("label:\"第 3 页\"");
    app.key("right");
    app.wait("label:\"第 3 页\"");
    app.key("home");
    app.wait("label:\"第 1 页\"");
    app.click("label:双页");
    app.key("right");
    app.wait("label:\"第 2 页\"");
    app.wait("label:\"第 3 页\"");
    app.shot("06-double");
    app.click("label:从右到左");
    app.key("right");
    app.wait("label:\"第 1 页\"");
    app.key("left");
    app.wait("label:\"第 3 页\"");
    app.key("escape");
    app.wait("label:返回列表");

    // Each confirmed write reaches the site exactly once; a cancelled one never does.
    app.choose("我的评分", "\"4.5 星\"");
    app.click("label:提交评分");
    app.wait("label:确认提交");
    app.shot("07-confirm");
    app.click("label:取消");
    app.gone("label:确认提交");
    app.click("label:提交评分");
    app.click("label:确认提交");
    wait_until("rating", || site.state.lock().unwrap().ratings == [9]);
    app.choose("收藏分类", "\"收藏夹 2\"");
    app.click("label:保存站点收藏");
    app.click("label:确认保存");
    wait_until("favorite", || {
        site.state.lock().unwrap().favorite.as_deref() == Some("2")
    });
    app.wait("label:移除站点收藏");
    let comment = "A synthetic comment posted once.";
    app.scroll_to("label:发布评论", -400);
    app.write("label:发表评论", comment);
    app.click("label:发布评论");
    app.click("label:确认发布");
    wait_until("comment", || {
        site.state.lock().unwrap().comments == [comment]
    });
    app.until("role:article", |found| {
        found
            .iter()
            .any(|item| item["label"].to_string().contains(comment))
    });

    // Download, then check the files.
    app.scroll_to("label:下载到本地", 400);
    app.click("label:下载到本地");
    app.wait("role:alert");
    app.click("label:下载队列");
    app.shot("08-downloads");
    app.click("label:本地书库");
    app.wait("label:\"阅读：Fixture book\"");
    app.shot("09-library");
    let book = profile.join("library/galleries/eh-42-abcdef0123");
    for page in 1..=3 {
        let saved = std::fs::read(book.join(format!("{page:06}.png"))).unwrap();
        assert_eq!(saved, page_png(page));
    }
    let manifest = std::fs::read_to_string(book.join("gallery.json")).unwrap();
    for secret in [site.origin.as_str(), "SYNTHETIC_SESSION", "fixture-api-key"] {
        assert!(!manifest.contains(secret));
    }

    // The session survives a restart, encrypted.
    let stored = std::fs::read(profile.join("session.v2.enc")).unwrap();
    assert!(!stored.windows(17).any(|part| part == b"SYNTHETIC_SESSION"));
    app.quit();
    let mut app = App::start(&site, &profile);
    app.wait("label:\"Fixture book\"");
    app.click("label:账号与设置");
    app.click("label:退出登录");
    app.click("label:确认退出");
    app.wait("label:打开登录窗口");
    assert!(!profile.join("session.v2.enc").exists());

    // Offline: nothing below may even try to reach the site.
    site.go_offline();
    let before = site.count(|_| true);
    app.click("label:本地书库");
    app.click("label:\"阅读：Fixture book\"");
    // Double-page and direction were remembered, and so was the position.
    app.wait("label:\"第 2 页\"");
    app.wait("label:\"第 3 页\"");
    app.click("label:关闭阅读器");
    app.click("label:\"编辑标签：Fixture book\"");
    app.write("label:本地标签（每行一个）", "offline");
    app.click("label:保存标签");
    app.wait("label:按本地标签筛选");
    wait_for_tag(&mut app);
    app.shot("10-tags");
    app.click("label:删除标签");
    app.click("label:确认删除");
    app.gone("label:删除标签");
    app.click("label:\"删除：Fixture book\"");
    app.click("label:确认删除");
    app.gone("label:\"阅读：Fixture book\"");
    wait_until("files to be removed", || !book.exists());
    assert_eq!(site.count(|_| true), before);

    app.click("label:账号与设置");
    app.click("label:外观：浅色");
    app.shot("11-light");
    app.quit();

    let state = site.state.lock().unwrap();
    assert_eq!(state.problems, Vec::<String>::new());
    assert_eq!(state.favorite_writes, 1);
    assert_eq!(state.comments.len(), 1);
    assert_eq!(state.ratings.len(), 1);
}

fn wait_for_tag(app: &mut App) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        app.click("label:按本地标签筛选");
        if !app.find("role:listitem label:offline").is_empty() {
            app.click("role:listitem label:offline");
            app.wait("label:删除标签");
            return;
        }
        app.key("escape");
        assert!(Instant::now() < deadline, "the new tag never appeared");
        std::thread::sleep(Duration::from_millis(300));
    }
}
