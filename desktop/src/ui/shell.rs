use super::{
    AppState, browse::BrowseView, downloads::DownloadsView, history::HistoryView,
    library::LibraryView, reader::ReaderView, settings::SettingsView, theme,
};
use crate::i18n::{tr, trf};
use crate::pages::Book;
use gpui_kit::assets::IconName;
use gpui_kit::component::{button::*, *};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rhentai_core::library::shelf::Visit;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Browse,
    History,
    Downloads,
    Library,
    Settings,
}

/// Requests a view sends to the window.
pub enum Navigate {
    To(Section),
    Read(Book, Option<u32>),
    Open(Visit),
}

pub struct Shell {
    app: Entity<AppState>,
    section: Section,
    browse: Entity<BrowseView>,
    history: Entity<HistoryView>,
    downloads: Entity<DownloadsView>,
    library: Entity<LibraryView>,
    settings: Entity<SettingsView>,
    reader: Option<(Entity<ReaderView>, Subscription)>,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    pub fn new(app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        theme::apply(app.read(cx).settings.appearance, window, cx);
        let browse = cx.new(|cx| BrowseView::new(app.clone(), window, cx));
        let history = cx.new(|cx| HistoryView::new(app.clone(), window, cx));
        let downloads = cx.new(|cx| DownloadsView::new(app.clone(), cx));
        let library = cx.new(|cx| LibraryView::new(app.clone(), window, cx));
        let settings = cx.new(|cx| SettingsView::new(app.clone(), window, cx));
        let mut appearance = app.read(cx).settings.appearance;
        let subscriptions = vec![
            cx.subscribe_in(&browse, window, Self::navigate),
            cx.subscribe_in(&library, window, Self::navigate),
            cx.subscribe_in(&history, window, Self::navigate),
            cx.observe_window_appearance(window, |this, window, cx| {
                theme::apply(this.app.read(cx).settings.appearance, window, cx);
            }),
            cx.observe_in(&app, window, move |_, app, window, cx| {
                let wanted = app.read(cx).settings.appearance;
                if wanted != appearance {
                    appearance = wanted;
                    theme::apply(wanted, window, cx);
                }
                cx.notify();
            }),
        ];

        let restore = app.read(cx).backend.run(|backend| backend.restore());
        cx.spawn_in(window, async move |this, cx| {
            let _ = restore.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.app.update(cx, |app, cx| app.refresh_session(cx));
            });
        })
        .detach();

        app.update(cx, |app, cx| {
            app.load_translations(cx);
            if app.settings.check_updates {
                app.check_updates(cx).detach();
            }
        });

        Self {
            app,
            section: Section::Browse,
            browse,
            history,
            downloads,
            library,
            settings,
            reader: None,
            _subscriptions: subscriptions,
        }
    }

    fn navigate<V>(
        &mut self,
        _: &Entity<V>,
        event: &Navigate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            Navigate::To(section) => self.show(*section, cx),
            Navigate::Open(visit) => {
                self.show(Section::Browse, cx);
                self.browse
                    .update(cx, |view, cx| view.open_visit(visit, window, cx));
            }
            Navigate::Read(book, page) => {
                let (book, page) = (book.clone(), *page);
                let reader = cx.new(|cx| ReaderView::new(self.app.clone(), book, page, window, cx));
                let subscription = cx.subscribe_in(
                    &reader,
                    window,
                    |this, _, _: &super::reader::Close, window, cx| {
                        this.reader = None;
                        if window.is_fullscreen() {
                            window.toggle_fullscreen();
                        }
                        // Shows the new reading position.
                        this.show(this.section, cx);
                        cx.notify();
                    },
                );
                self.reader = Some((reader, subscription));
                cx.notify();
            }
        }
    }

    fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        if section == Section::History {
            self.history.update(cx, |view, cx| view.reload(cx));
        }
        self.downloads.update(cx, |view, cx| {
            view.set_visible(section == Section::Downloads, cx)
        });
        self.library.update(cx, |view, cx| {
            view.set_visible(section == Section::Library, cx)
        });
        cx.notify();
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((reader, _)) = &self.reader {
            return div().size_full().child(reader.clone()).into_any_element();
        }
        let items = [
            (Section::Browse, tr("浏览与站点收藏"), IconName::Search),
            (Section::History, tr("阅读历史"), IconName::Clock),
            (Section::Downloads, tr("下载队列"), IconName::Download),
            (Section::Library, tr("本地书库"), IconName::Library),
            (Section::Settings, tr("账号与设置"), IconName::Settings),
        ];
        let session = &self.app.read(cx).session.status;
        let account = match (session.authenticated, session.has_ex_access) {
            (true, true) => tr("已登录（含 EX）"),
            (true, false) => tr("已登录"),
            _ => tr("未登录"),
        };
        let navigation = v_flex()
            .w(px(200.))
            .h_full()
            .flex_none()
            .p_3()
            .gap_1()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(
                div()
                    .px_2()
                    .pb_3()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .text_color(cx.theme().primary)
                    .child("RHenTai"),
            )
            .children(items.map(|(section, label, icon)| {
                Button::new(label)
                    .w_full()
                    .accessibility_label(label)
                    .child(
                        h_flex()
                            .w(px(156.))
                            .gap_2()
                            .child(Icon::new(icon))
                            .child(label),
                    )
                    .map(|button| {
                        if section == self.section {
                            button.primary()
                        } else {
                            button.ghost()
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.show(section, cx)))
            }))
            .child(div().flex_1())
            .children(self.app.read(cx).newer.clone().map(|release| {
                Button::new("newer-release")
                    .primary()
                    .label(trf!("有新版本 {}", release.tag_name))
                    .on_click(move |_, _, cx| cx.open_url(&release.html_url))
            }))
            .child(super::muted(account, cx).px_2());
        let content = match self.section {
            Section::Browse => self.browse.clone().into_any_element(),
            Section::History => self.history.clone().into_any_element(),
            Section::Downloads => self.downloads.clone().into_any_element(),
            Section::Library => self.library.clone().into_any_element(),
            Section::Settings => self.settings.clone().into_any_element(),
        };
        h_flex()
            .size_full()
            .items_start()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(navigation)
            .child(div().flex_1().min_w_0().h_full().child(content))
            .into_any_element()
    }
}
