# RHenTai

A desktop reader for E-Hentai / ExHentai galleries with an offline library. Everything is Rust; the interface uses [GPUI](https://gpui.rs) through GPUI Kit.

- Browse and search EH/EX, popular galleries, rankings and watched tags; read details, tags and comments.
- Tag names in Chinese and tag suggestions for Chinese words, from the EhTagTranslation data you can download in the settings.
- Site favorites, ratings and comments. Every write asks first and is never repeated automatically.
- Reader with single pages, double pages or continuous scrolling, left-to-right or right-to-left, with remembered position and a history to continue from.
- Resumable, verified downloads into a local library that works without a network or account.
- Library sorted and filtered by artist, reading status and your own tags; search for newer uploads of your books; export as CBZ.
- HTTP and SOCKS5 proxies. Interface in Chinese and English.

## Install

Download the package for your system from the [releases](https://github.com/wang1zhen/RHenTai/releases). The packages are unsigned, so Windows and macOS warn before the first start.

- **Linux** (x86-64, glibc 2.35 or newer): unpack anywhere and run `bin/rhentai`. It needs WebKitGTK 4.1 for the sign-in window and a Vulkan driver. On Arch Linux, `makepkg -si` in `packaging/aur/` builds and installs a package.
- **Windows**: unpack and run `rhentai.exe`.
- **macOS**: unpack and move `RHenTai.app` to Applications.

## Run from source

Rust is pinned in `rust-toolchain.toml` and installed by rustup on first use. Linux also needs WebKitGTK 4.1, GTK 3, D-Bus, xkbcommon and XCB development files, plus a Vulkan driver.

```bash
cargo build              # builds the application and its sign-in window
cargo run -p rhentai     # start; needs the sign-in window built above
```

`RHENTAI_DATA_DIR=/absolute/path` uses a separate profile, so you can try things without touching your real library.

## Check and package

```bash
scripts/check.sh              # format, lints, all tests, interface test
scripts/e2e.sh                # only the interface test (Linux, needs xvfb and lavapipe)
scripts/package.py --smoke    # package into release/next/ and start the result once
```

The interface test drives the real application through its accessibility tree against a local HTTPS imitation of the site. It never contacts EH/EX and never touches your profile or keyring. Its `e2e` feature cannot be compiled into a release build.

`package.py` builds for the machine it runs on: a `tar.gz` with a `bin`/`share` layout on Linux, a portable `zip` on Windows, and a zipped `.app` on macOS. Each package contains the license texts of all linked crates; a matching source archive is written beside it. Packages are unsigned. Linux packages need the build machine's glibc version or newer. Pushing a tag `v<version>` lets CI build all packages and publish them as a release.

## Layout

| Path | Contents |
| --- | --- |
| `core/` | Site access, HTML parsing, cookie and URL policy, downloads, SQLite library |
| `desktop/` | The application: `backend.rs` (runtime, session, library location), `ui/` (views) |
| `login/` | Sign-in window. GPUI has no web view, so this runs as a separate process |
| `packaging/`, `scripts/` | Package metadata, checks and packaging |

## How it behaves

**Session.** The sign-in window keeps cookies in memory and hands only the known session cookies to the application through a pipe. The application stores them encrypted (XChaCha20-Poly1305) with a key in the system keyring. Without a keyring the session lasts until the application closes, and the settings page says so. Cookies are never written unencrypted. Pasting cookies is a fallback when the sign-in window cannot open.

**Network limits.** Requests only go to known site and image hosts over HTTPS, and image requests carry no account cookies. A chosen proxy is used for everything the application requests; the sign-in window uses it too, except on macOS, where it follows the system. GitHub is contacted only for tag translations and update checks, when you ask or after you turn on the check at start; those requests contain nothing about you. ExHentai renews its credentials through one fixed address, `https://forums.e-hentai.org/remoteapi.php`; only a page request to EX may be redirected there, and only once.

**Library.** Pages are verified and written atomically. Downloads interrupted by a restart or account change stay paused until you continue them. Only one RHenTai can open a library at a time. The first start of version 1.0 upgrades the library's database and keeps the old one beside it as `rhentai.sqlite3.v1.bak`; earlier versions cannot open an upgraded library. A directory that holds other files is refused, and unknown gallery directories are left alone. Switching libraries never moves or deletes files. After a database error downloads stop until restart. AVIF is not supported.

**Data location.** `~/.config/rhentai` on Linux, `%APPDATA%\rhentai` on Windows, `~/Library/Application Support/rhentai` on macOS. This is the same place the earlier Electron version used, so its library is found automatically; signing in again is required.

## License

WTFPL; see `LICENSE`. There is no warranty. Third-party code keeps its own terms, so pass on the notices inside a package together with it; see `NOTICE`. Website content and downloaded books are not covered by this license.
