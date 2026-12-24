use super::{
    AppState, busy, card, confirm, failure_box, heading, muted, notice_box, site_label, warning_box,
};
use crate::backend::Session;
use crate::failure::{Failure, Outcome};
use crate::i18n::{self, Language};
use crate::i18n::{tr, trf};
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
use rhentai_core::site::{Proxy, SiteKind};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq)]
enum Card {
    Network,
    Tags,
    About,
}

pub struct SettingsView {
    app: Entity<AppState>,
    cookies: Entity<InputState>,
    proxy: Entity<InputState>,
    /// The outcome of proxy, translation and update actions, by card.
    result: Option<(Card, Outcome<SharedString>)>,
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
        let address = match &app.read(cx).settings.proxy {
            Proxy::Custom(address) => address.clone(),
            _ => String::new(),
        };
        let proxy = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("socks5://127.0.0.1:1080")
                .default_value(address)
        });
        Self {
            _subscriptions: vec![cx.observe(&app, |_, _, cx| cx.notify())],
            app,
            cookies,
            proxy,
            result: None,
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
            tr("请在打开的窗口中登录，并勾选 Remember me。"),
            work,
            |session| session.map(|_| tr("登录成功。").into()),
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
                    tr("正在保存登录…"),
                    work,
                    |_: Session| {
                        Some(tr("Cookie 已保存。可用下方按钮确认账号能否访问站点。").into())
                    },
                    cx,
                );
            }
        }
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        let work = self.app.read(cx).backend.run(|backend| backend.sign_out());
        self.work(
            tr("正在退出…"),
            work,
            |_| Some(tr("已退出登录。").into()),
            cx,
        );
    }

    fn check(&mut self, site: SiteKind, cx: &mut Context<Self>) {
        let work = self
            .app
            .read(cx)
            .backend
            .run(move |backend| backend.check_site(site));
        let name = site_label(site);
        self.work(
            trf!("正在检查 {}…", name),
            work,
            move |count| Some(trf!("{} 可以访问，读到 {} 个画廊。", name, count)),
            cx,
        );
    }

    fn choose_library(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("选择书库目录").into()),
        });
        let backend = self.app.read(cx).backend.clone();
        let work = async move {
            let paths = chosen
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or_else(|| Failure::new(tr("无法打开系统的目录选择窗口。")))?;
            let Some(root) = paths.and_then(|paths| paths.into_iter().next()) else {
                return Ok(false);
            };
            backend
                .run(move |backend| backend.choose_library(root))
                .await?;
            Ok(true)
        };
        self.work(
            tr("正在切换书库…"),
            work,
            |changed| changed.then(|| tr("书库已切换。原书库的文件没有移动。").into()),
            cx,
        );
    }

    fn account(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let session = &self.app.read(cx).session;
        let status = &session.status;
        let idle = self.working.is_none();
        let state = match (status.authenticated, status.has_ex_access) {
            (true, true) => tr("已登录，账号带有 ExHentai 凭证。"),
            (true, false) => tr("已登录，尚未取得 ExHentai 凭证。"),
            _ => tr("未登录。"),
        };
        card(cx)
            .child(heading(tr("账号")))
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
                                tr("重新登录")
                            } else {
                                tr("打开登录窗口")
                            })
                            .disabled(!idle)
                            .on_click(cx.listener(|this, _, _, cx| this.sign_in(cx))),
                    )
                    .when(self.signing_in, |this| {
                        this.child(Button::new("cancel-sign-in").label(tr("取消登录")).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.app.read(cx).backend.cancel_sign_in()
                            }),
                        ))
                    })
                    .children([SiteKind::Eh, SiteKind::Ex].map(|site| {
                        Button::new(("check", site as u64))
                            .label(trf!("检查 {}", site_label(site)))
                            .disabled(!idle)
                            .on_click(cx.listener(move |this, _, _, cx| this.check(site, cx)))
                    }))
                    .when(status.authenticated || session.stored, |this| {
                        let view = cx.entity();
                        this.child(
                            Button::new("sign-out")
                                .label(if status.authenticated {
                                    tr("退出登录")
                                } else {
                                    tr("清除已保存的登录")
                                })
                                .disabled(!idle)
                                .on_click(move |_, window, cx| {
                                    let view = view.clone();
                                    confirm(
                                        window,
                                        cx,
                                        tr("退出登录"),
                                        tr("将删除本机保存的登录信息，并暂停未完成的下载。书库不受影响。"),
                                        tr("确认退出"),
                                        true,
                                        move |_, cx| view.update(cx, |this, cx| this.sign_out(cx)),
                                    );
                                }),
                        )
                    }),
            )
            .child(muted(
                tr("登录窗口打不开时，可以粘贴浏览器中的 Cookie，各项用分号隔开。Cookie 等同于密码，不要发给别人。"),
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.cookies).aria_label(tr("登录 Cookie"))),
                    )
                    .child(
                        Button::new("use-cookies")
                            .label(tr("用 Cookie 登录"))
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
            .child(div().w(px(130.)).flex_none().child(title))
            .children(options.iter().map(|&(label, value)| {
                let on = value == current;
                Button::new(SharedString::from(trf!("{}：{}", title, label)))
                    .label(label)
                    .accessibility_label(trf!("{}：{}", title, label))
                    .selected(on)
                    .map(|button| if on { button.primary() } else { button })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.app.update(cx, |app, cx| {
                            app.change_settings(|settings| apply(settings, value), cx);
                            app.load_translations(cx);
                        });
                        cx.refresh_windows();
                    }))
            }))
    }

    fn preferences(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let settings = self.app.read(cx).settings.clone();
        card(cx)
            .child(heading(tr("显示与阅读")))
            .child(self.options(
                tr("语言"),
                settings.language,
                &[
                    (tr("系统语言"), Language::System),
                    // Each language is written in itself.
                    ("\u{4e2d}\u{6587}", Language::Chinese),
                    ("English", Language::English),
                ],
                |s, value| {
                    s.language = value;
                    i18n::select(value);
                },
                cx,
            ))
            .child(self.options(
                tr("外观"),
                settings.appearance,
                &[
                    (tr("跟随系统"), Appearance::System),
                    (tr("浅色"), Appearance::Light),
                    (tr("深色"), Appearance::Dark),
                ],
                |s, value| s.appearance = value,
                cx,
            ))
            .child(self.options(
                tr("页面布局"),
                (settings.continuous, settings.double_page && !settings.continuous),
                &[
                    (tr("单页"), (false, false)),
                    (tr("双页"), (false, true)),
                    (tr("连续滚动"), (true, false)),
                ],
                |s, (continuous, double)| {
                    s.continuous = continuous;
                    s.double_page = double;
                },
                cx,
            ))
            .child(self.options(
                tr("双页时封面"),
                settings.cover_alone,
                &[(tr("单独显示"), true), (tr("与第 2 页并排"), false)],
                |s, value| s.cover_alone = value,
                cx,
            ))
            .child(self.options(
                tr("阅读方向"),
                settings.right_to_left,
                &[(tr("从左到右"), false), (tr("从右到左"), true)],
                |s, value| s.right_to_left = value,
                cx,
            ))
            .child(self.options(
                tr("页面缩放"),
                settings.fit,
                &[(tr("适应高度"), Fit::Height), (tr("适应宽度"), Fit::Width)],
                |s, value| s.fit = value,
                cx,
            ))
            .child(self.options(
                tr("阅读历史"),
                settings.record_history,
                &[(tr("记录"), true), (tr("不记录"), false)],
                |s, value| s.record_history = value,
                cx,
            ))
            .child(muted(tr("更改语言后，少数文字在下次启动时更新。"), cx))
            .child(muted(
                tr("阅读器快捷键：← → 翻页，空格 / PageDown 先滚动再翻页，Home / End 首尾页，F 全屏，Esc 返回。点击画面左右两侧也可翻页。"),
                cx,
            ))
    }

    fn finish(&mut self, card: Card, result: Outcome<SharedString>, cx: &mut Context<Self>) {
        self.result = Some((card, result));
        cx.notify();
    }

    fn outcome(&self, card: Card, cx: &mut Context<Self>) -> Option<AnyElement> {
        match self.result.as_ref()? {
            (at, _) if *at != card => None,
            (_, Ok(notice)) => Some(notice_box(notice.clone(), cx).into_any_element()),
            (_, Err(failure)) => Some(failure_box(failure, cx).into_any_element()),
        }
    }

    fn use_proxy(&mut self, proxy: Proxy, cx: &mut Context<Self>) {
        let result = self.app.read(cx).backend.client().set_proxy(&proxy);
        let result = match result {
            Ok(()) => {
                self.app.update(cx, |app, cx| {
                    app.change_settings(|settings| settings.proxy = proxy, cx)
                });
                Ok(tr("连接方式已更改，对之后的请求生效。").into())
            }
            Err(_) => Err(Failure::new(tr(
                "代理地址无效。请用 http://主机:端口 或 socks5://主机:端口，不支持用户名和密码。",
            ))),
        };
        self.finish(Card::Network, result, cx);
    }

    fn network(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let current = self.app.read(cx).settings.proxy.clone();
        let button = |id: &'static str, label: &'static str, on: bool| {
            Button::new(id)
                .label(label)
                .accessibility_label(trf!("网络：{}", label))
                .selected(on)
                .map(|button| if on { button.primary() } else { button })
        };
        let blocked = self.app.read(cx).backend.client().proxy().is_none();
        card(cx)
            .id("network")
            .child(heading(tr("网络")))
            .when(blocked, |this| {
                this.child(warning_box(tr("保存的连接设置无法读取，已停止联网。请选择连接方式。"), cx))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        button("proxy-system", tr("跟随系统代理"), current == Proxy::System).on_click(
                            cx.listener(|this, _, _, cx| this.use_proxy(Proxy::System, cx)),
                        ),
                    )
                    .child(
                        button("proxy-direct", tr("直接连接"), current == Proxy::Direct).on_click(
                            cx.listener(|this, _, _, cx| this.use_proxy(Proxy::Direct, cx)),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.proxy).aria_label(tr("代理地址"))),
                    )
                    .child(
                        button(
                            "proxy-custom",
                            tr("使用此代理"),
                            !blocked && matches!(current, Proxy::Custom(_)),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let address = this.proxy.read(cx).value().trim().to_owned();
                            this.use_proxy(Proxy::Custom(address), cx)
                        })),
                    ),
            )
            .children(self.outcome(Card::Network, cx))
            .child(muted(
                if cfg!(target_os = "macos") {
                    tr("代理用于浏览、图片和下载。登录窗口始终使用系统代理。")
                } else if cfg!(windows) {
                    tr("代理用于浏览、图片、下载和登录窗口。选择直接连接时，登录窗口仍跟随系统。")
                } else {
                    tr("代理用于浏览、图片、下载和登录窗口。系统代理指 HTTPS_PROXY 等环境变量。选择直接连接时，登录窗口仍跟随系统。")
                },
                cx,
            ))
    }

    fn download_translations(&mut self, cx: &mut Context<Self>) {
        let work = self
            .app
            .read(cx)
            .backend
            .run(|backend| backend.download_translations());
        self.working = Some(tr("正在下载标签翻译…").into());
        self.result = None;
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                let result = result.map(|names| {
                    let count = names.count;
                    this.app.update(cx, |app, cx| {
                        app.translations = Some(Arc::new(names));
                        cx.notify();
                    });
                    trf!("已下载 {} 个标签的翻译。", count).into()
                });
                this.finish(Card::Tags, result, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn tags(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let app = self.app.read(cx);
        let on = app.settings.translate_tags;
        let loaded = app.translations.is_some();
        let state = match &app.translations {
            Some(names) => trf!("已载入 {} 个标签的翻译。", names.count),
            None if on => tr("还没有下载翻译数据。").to_owned(),
            None => tr("标签翻译已关闭。").to_owned(),
        };
        card(cx)
            .id("tags")
            .child(heading(tr("标签翻译")))
            .child(state)
            .child(self.options(
                tr("中文标签"),
                on,
                &[(tr("显示"), true), (tr("不显示"), false)],
                |s, value| s.translate_tags = value,
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("download-translations")
                            .label(if loaded { tr("更新翻译") } else { tr("下载翻译") })
                            .disabled(self.working.is_some() || !on)
                            .on_click(cx.listener(|this, _, _, cx| this.download_translations(cx))),
                    )
                    .when(loaded, |this| {
                        this.child(Button::new("remove-translations").label(tr("删除翻译")).on_click(
                            cx.listener(|this, _, _, cx| {
                                let removed = this.app.read(cx).backend.remove_translations();
                                if removed.is_ok() {
                                    this.app.update(cx, |app, cx| {
                                        app.translations = None;
                                        cx.notify();
                                    });
                                }
                                let result = removed.map(|()| tr("标签翻译已删除。").into());
                                this.finish(Card::Tags, result, cx);
                            }),
                        ))
                    })
                    .child(
                        Button::new("translations-source")
                            .ghost()
                            .label(tr("查看来源"))
                            .on_click(|_, _, cx| {
                                cx.open_url("https://github.com/EhTagTranslation/Database")
                            }),
                    ),
            )
            .children(self.outcome(Card::Tags, cx))
            .child(muted(
                tr("数据来自 EhTagTranslation 项目，许可为 CC BY-NC-SA 3.0，从 GitHub 下载约 5 MB。载入后，画廊页显示中文标签，搜索时可用中文选择标签。"),
                cx,
            ))
    }

    fn about(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let app = self.app.read(cx);
        let release = app.newer.clone();
        card(cx)
            .id("about")
            .child(heading(tr("关于")))
            .child(concat!("RHenTai ", env!("CARGO_PKG_VERSION")))
            .child(self.options(
                tr("启动时检查更新"),
                app.settings.check_updates,
                &[(tr("开启"), true), (tr("关闭"), false)],
                |s, value| s.check_updates = value,
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("check-updates").label(tr("检查更新")).on_click(
                        cx.listener(|this, _, _, cx| {
                            let work = this.app.update(cx, |app, cx| app.check_updates(cx));
                            cx.spawn(async move |this, cx| {
                                let result = work.await.map(|found| {
                                    if found {
                                        tr("有新版本可以下载。").into()
                                    } else {
                                        tr("已是最新版本。").into()
                                    }
                                });
                                let _ = this
                                    .update(cx, |this, cx| this.finish(Card::About, result, cx));
                            })
                            .detach();
                        }),
                    ))
                    .children(release.map(|release| {
                        Button::new("open-release")
                            .primary()
                            .label(tr("打开下载页"))
                            .on_click(move |_, _, cx| cx.open_url(&release.html_url))
                    })),
            )
            .children(self.outcome(Card::About, cx))
            .child(muted(
                tr("WTFPL。第三方许可见安装包内的 THIRD-PARTY-NOTICES 目录。"),
                cx,
            ))
    }

    fn storage(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let backend = &self.app.read(cx).backend;
        let root = backend.library_root().display().to_string();
        card(cx)
            .id("storage")
            .child(heading(tr("书库位置")))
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
                        .label(tr("选择书库目录"))
                        .disabled(self.working.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.choose_library(cx))),
                ),
            )
            .child(muted(
                tr("请选择空目录或已有的 RHenTai 书库。切换不会移动或删除原书库的文件。"),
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
            .child(self.network(cx))
            .child(self.tags(cx))
            .child(self.about(cx))
    }
}
