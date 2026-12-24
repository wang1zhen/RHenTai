use super::{
    AppState, busy, card, confirm, failure_box, heading, muted, notice_box, site_label, warning_box,
};
use crate::backend::Session;
use crate::failure::{Failure, Outcome};
use crate::session::parse_pasted;
use crate::settings::{Appearance, Fit, Settings};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::*,
    input::{Input, InputState},
    scroll::ScrollableElement,
    *,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rhentai_core::site::SiteKind;

pub struct SettingsView {
    app: Entity<AppState>,
    cookies: Entity<InputState>,
    /// What is running, shown next to the account buttons.
    working: Option<SharedString>,
    signing_in: bool,
    failure: Option<Failure>,
    notice: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let cookies = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("ipb_member_id=…; ipb_pass_hash=…; igneous=…")
        });
        Self {
            _subscriptions: vec![cx.observe(&app, |_, _, cx| cx.notify())],
            app,
            cookies,
            working: None,
            signing_in: false,
            failure: None,
            notice: None,
        }
    }

    /// Runs account or library work and reports the outcome; one at a time.
    fn work<T: 'static>(
        &mut self,
        label: impl Into<SharedString>,
        work: impl Future<Output = Outcome<T>> + 'static,
        done: impl FnOnce(T) -> Option<String> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.working = Some(label.into());
        self.failure = None;
        self.notice = None;
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                this.signing_in = false;
                match result {
                    Ok(value) => this.notice = done(value).map(Into::into),
                    Err(failure) => this.failure = Some(failure),
                }
                this.app.update(cx, |app, cx| app.refresh_session(cx));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let work = self
            .app
            .read(cx)
            .backend
            .run(|backend| backend.sign_in_window());
        self.signing_in = true;
        self.work(
            "请在打开的窗口中登录，并勾选 Remember me。",
            work,
            |session| session.map(|_| "登录成功。".into()),
            cx,
        );
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parsed = parse_pasted(&self.cookies.read(cx).value());
        match parsed {
            Err(failure) => {
                self.failure = Some(failure);
                self.notice = None;
                cx.notify();
            }
            Ok(cookies) => {
                self.cookies
                    .update(cx, |state, cx| state.set_value("", window, cx));
                let work = self
                    .app
                    .read(cx)
                    .backend
                    .run(move |backend| backend.sign_in(cookies));
                self.work(
                    "正在保存登录…",
                    work,
                    |_: Session| Some("Cookie 已保存。可用下方按钮确认账号能否访问站点。".into()),
                    cx,
                );
            }
        }
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        let work = self.app.read(cx).backend.run(|backend| backend.sign_out());
        self.work("正在退出…", work, |_| Some("已退出登录。".into()), cx);
    }

    fn check(&mut self, site: SiteKind, cx: &mut Context<Self>) {
        let work = self
            .app
            .read(cx)
            .backend
            .run(move |backend| backend.check_site(site));
        let name = site_label(site);
        self.work(
            format!("正在检查 {name}…"),
            work,
            move |count| Some(format!("{name} 可以访问，读到 {count} 个画廊。")),
            cx,
        );
    }

    fn choose_library(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择书库目录".into()),
        });
        let backend = self.app.read(cx).backend.clone();
        let work = async move {
            let paths = chosen
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or_else(|| Failure::new("无法打开系统的目录选择窗口。"))?;
            let Some(root) = paths.and_then(|paths| paths.into_iter().next()) else {
                return Ok(false);
            };
            backend
                .run(move |backend| backend.choose_library(root))
                .await?;
            Ok(true)
        };
        self.work(
            "正在切换书库…",
            work,
            |changed| changed.then(|| "书库已切换。原书库的文件没有移动。".into()),
            cx,
        );
    }

    fn account(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let session = &self.app.read(cx).session;
        let status = &session.status;
        let idle = self.working.is_none();
        let state = match (status.authenticated, status.has_ex_access) {
            (true, true) => "已登录，账号带有 ExHentai 凭证。",
            (true, false) => "已登录，尚未取得 ExHentai 凭证。",
            _ => "未登录。",
        };
        card(cx)
            .child(heading("账号"))
            .child(
                div()
                    .id("account-state")
                    .role(Role::Status)
                    .aria_label(state)
                    .child(state)
                    .test_support(),
            )
            .children(
                session
                    .warning
                    .clone()
                    .map(|warning| warning_box(warning, cx)),
            )
            .children(self.failure.as_ref().map(|failure| failure_box(failure, cx)))
            .children(self.notice.clone().map(|notice| notice_box(notice, cx)))
            .children(self.working.clone().map(busy))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("sign-in")
                            .primary()
                            .label(if status.authenticated {
                                "重新登录"
                            } else {
                                "打开登录窗口"
                            })
                            .disabled(!idle)
                            .on_click(cx.listener(|this, _, _, cx| this.sign_in(cx))),
                    )
                    .when(self.signing_in, |this| {
                        this.child(Button::new("cancel-sign-in").label("取消登录").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.app.read(cx).backend.cancel_sign_in()
                            }),
                        ))
                    })
                    .children([SiteKind::Eh, SiteKind::Ex].map(|site| {
                        Button::new(("check", site as u64))
                            .label(format!("检查 {}", site_label(site)))
                            .disabled(!idle)
                            .on_click(cx.listener(move |this, _, _, cx| this.check(site, cx)))
                    }))
                    .when(status.authenticated || session.stored, |this| {
                        let view = cx.entity();
                        this.child(
                            Button::new("sign-out")
                                .label(if status.authenticated {
                                    "退出登录"
                                } else {
                                    "清除已保存的登录"
                                })
                                .disabled(!idle)
                                .on_click(move |_, window, cx| {
                                    let view = view.clone();
                                    confirm(
                                        window,
                                        cx,
                                        "退出登录",
                                        "将删除本机保存的登录信息，并暂停未完成的下载。书库不受影响。",
                                        "确认退出",
                                        true,
                                        move |_, cx| view.update(cx, |this, cx| this.sign_out(cx)),
                                    );
                                }),
                        )
                    }),
            )
            .child(muted(
                "登录窗口打不开时，可以粘贴浏览器中的 Cookie，各项用分号隔开。Cookie 等同于密码，不要发给别人。",
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.cookies).aria_label("登录 Cookie")),
                    )
                    .child(
                        Button::new("use-cookies")
                            .label("用 Cookie 登录")
                            .disabled(!idle)
                            .on_click(cx.listener(|this, _, window, cx| this.paste(window, cx))),
                    ),
            )
    }

    fn options<T: Copy + PartialEq + 'static>(
        &self,
        title: &'static str,
        current: T,
        options: &[(&'static str, T)],
        apply: fn(&mut Settings, T),
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<T> {
        h_flex()
            .gap_2()
            .child(div().w(px(110.)).child(title))
            .children(options.iter().map(|&(label, value)| {
                let on = value == current;
                Button::new(SharedString::from(format!("{title}：{label}")))
                    .label(label)
                    .accessibility_label(format!("{title}：{label}"))
                    .selected(on)
                    .map(|button| if on { button.primary() } else { button })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.app.update(cx, |app, cx| {
                            app.change_settings(|settings| apply(settings, value), cx)
                        });
                    }))
            }))
    }

    fn preferences(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let settings = self.app.read(cx).settings.clone();
        card(cx)
            .child(heading("显示与阅读"))
            .child(self.options(
                "外观",
                settings.appearance,
                &[
                    ("跟随系统", Appearance::System),
                    ("浅色", Appearance::Light),
                    ("深色", Appearance::Dark),
                ],
                |s, value| s.appearance = value,
                cx,
            ))
            .child(self.options(
                "页面布局",
                settings.double_page,
                &[("单页", false), ("双页", true)],
                |s, value| s.double_page = value,
                cx,
            ))
            .child(self.options(
                "双页时封面",
                settings.cover_alone,
                &[("单独显示", true), ("与第 2 页并排", false)],
                |s, value| s.cover_alone = value,
                cx,
            ))
            .child(self.options(
                "阅读方向",
                settings.right_to_left,
                &[("从左到右", false), ("从右到左", true)],
                |s, value| s.right_to_left = value,
                cx,
            ))
            .child(self.options(
                "页面缩放",
                settings.fit,
                &[("适应高度", Fit::Height), ("适应宽度", Fit::Width)],
                |s, value| s.fit = value,
                cx,
            ))
            .child(muted(
                "阅读器快捷键：← → 翻页，空格 / PageDown 先滚动再翻页，Home / End 首尾页，F 全屏，Esc 返回。点击画面左右两侧也可翻页。",
                cx,
            ))
    }

    fn storage(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let backend = &self.app.read(cx).backend;
        let root = backend.library_root().display().to_string();
        card(cx)
            .id("storage")
            .child(heading("书库位置"))
            .child(root)
            .children(
                backend
                    .library_problem()
                    .map(|problem| warning_box(problem, cx)),
            )
            .child(
                h_flex().child(
                    Button::new("choose-library")
                        .icon(IconName::FolderOpen)
                        .label("选择书库目录")
                        .disabled(self.working.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.choose_library(cx))),
                ),
            )
            .child(muted(
                "请选择空目录或已有的 RHenTai 书库。切换不会移动或删除原书库的文件。",
                cx,
            ))
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .p_5()
            .gap_4()
            .overflow_y_scrollbar()
            .child(self.account(cx))
            .child(self.preferences(cx))
            .child(self.storage(cx))
            .child(
                card(cx)
                    .child(heading("关于"))
                    .child(concat!("RHenTai ", env!("CARGO_PKG_VERSION")))
                    .child(muted(
                        "WTFPL。第三方许可见安装包内的 THIRD-PARTY-NOTICES 目录。",
                        cx,
                    )),
            )
    }
}
