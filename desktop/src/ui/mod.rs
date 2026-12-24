pub mod browse;
pub mod detail;
pub mod downloads;
pub mod history;
pub mod images;
pub mod library;
pub mod reader;
pub mod settings;
pub mod shell;
pub mod theme;

use crate::backend::{Backend, Session};
use crate::failure::{Failure, Outcome};
use crate::i18n::{tr, trf};
use crate::settings::Settings;
use crate::translation::Translations;
use gpui_kit::assets::{IconName, icon_assets};
use gpui_kit::component::{
    button::ButtonVariant, dialog::DialogButtonProps, searchable_list::SearchableListItem,
    spinner::Spinner, *,
};
use gpui_kit::*;
use images::Images;
use rhentai_core::site::Release;
use std::sync::Arc;

/// State shared by every view.
pub struct AppState {
    pub backend: Arc<Backend>,
    pub images: Entity<Images>,
    pub settings: Settings,
    pub session: Session,
    /// Site-side favorite category names, known once the favorites page was read.
    pub favorite_names: Vec<String>,
    pub translations: Option<Arc<Translations>>,
    /// A release newer than this program, once one was found.
    pub newer: Option<Release>,
}

impl AppState {
    pub fn change_settings(&mut self, edit: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let mut settings = self.settings.clone();
        edit(&mut settings);
        if settings == self.settings {
            return;
        }
        self.settings = settings;
        if let Err(failure) = self.backend.save_settings(&self.settings) {
            self.session.warning = Some(failure.message);
        }
        cx.notify();
    }

    /// The Chinese name of a site tag, if known and wanted.
    pub fn tag_name(&self, namespace: &str, tag: &str) -> Option<SharedString> {
        self.translations
            .as_ref()
            .filter(|_| self.settings.translate_tags)
            .and_then(|names| names.name(namespace, tag))
            .map(|name| name.to_owned().into())
    }

    /// Reads downloaded translations in the background; without any, nothing changes.
    pub fn load_translations(&mut self, cx: &mut Context<Self>) {
        if !self.settings.translate_tags || self.translations.is_some() {
            return;
        }
        let work = self.backend.run(|backend| backend.load_translations());
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(names) => this.translations = names.map(Arc::new),
                    Err(failure) => this.session.warning = Some(failure.message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks GitHub for a newer release; the task returns whether there is one.
    pub fn check_updates(&mut self, cx: &mut Context<Self>) -> Task<Outcome<bool>> {
        let work = self.backend.run(|backend| backend.newer_release());
        cx.spawn(async move |this, cx| {
            let newer = work.await?;
            let found = newer.is_some();
            let _ = this.update(cx, |this, cx| {
                this.newer = newer;
                cx.notify();
            });
            Ok(found)
        })
    }

    pub fn refresh_session(&mut self, cx: &mut Context<Self>) {
        self.session = self.backend.session();
        cx.notify();
    }
}

/// An option in a drop-down list.
#[derive(Clone)]
pub struct Choice<T> {
    pub value: T,
    pub title: SharedString,
}

impl<T: Clone + PartialEq + 'static> SearchableListItem for Choice<T> {
    type Value = T;
    fn title(&self) -> SharedString {
        self.title.clone()
    }
    fn value(&self) -> &T {
        &self.value
    }
}

pub fn choice<T>(value: T, title: impl Into<SharedString>) -> Choice<T> {
    Choice {
        value,
        title: title.into(),
    }
}

pub fn confirm(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    action: impl Into<SharedString>,
    danger: bool,
    then: impl Fn(&mut Window, &mut App) + 'static,
) {
    let (title, text, action) = (title.into(), text.into(), action.into());
    let then = std::rc::Rc::new(then);
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let then = then.clone();
        dialog
            .title(title.clone())
            .description(text.clone())
            .button_props(
                DialogButtonProps::default()
                    .ok_text(action.clone())
                    .cancel_text(tr("取消"))
                    .show_cancel(true)
                    .ok_variant(if danger {
                        ButtonVariant::Danger
                    } else {
                        ButtonVariant::Primary
                    }),
            )
            .on_ok(move |_, window, cx| {
                then(window, cx);
                true
            })
    });
}

icon_assets!(
    ExtraIcons,
    [
        Download,
        Library,
        RefreshCw,
        FolderOpen,
        BookOpen,
        Clock,
        TriangleAlert
    ]
);

/// The component icons plus the few others this application uses.
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match ExtraIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => gpui_kit::assets::Assets.load(path),
        }
    }
    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}

pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_xl()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

pub fn card(cx: &App) -> Div {
    v_flex()
        .gap_3()
        .p_4()
        .rounded(px(12.))
        .bg(cx.theme().group_box)
        .border_1()
        .border_color(cx.theme().border)
}

fn message(
    id: &'static str,
    text: SharedString,
    color: Hsla,
    icon: IconName,
) -> impl IntoElement + use<> {
    h_flex()
        .id(id)
        .role(Role::Alert)
        .aria_label(text.clone())
        .gap_2()
        .items_start()
        .px_3()
        .py_2()
        .rounded(px(8.))
        .border_1()
        .border_color(color)
        .child(div().pt_1().child(Icon::new(icon).text_color(color)))
        .child(div().flex_1().min_w_0().child(text))
        .test_support()
}

pub fn failure_box(failure: &Failure, cx: &App) -> impl IntoElement + use<> {
    let text = match failure.code {
        Some(code) => trf!("{}（{}）", failure.message, format!("{code:?}")),
        None => failure.message.clone(),
    };
    message(
        "failure",
        text.into(),
        cx.theme().danger,
        IconName::TriangleAlert,
    )
}

pub fn warning_box<T: Into<SharedString>>(text: T, cx: &App) -> impl IntoElement + use<T> {
    message(
        "warning",
        text.into(),
        cx.theme().warning,
        IconName::TriangleAlert,
    )
}

pub fn notice_box<T: Into<SharedString>>(text: T, cx: &App) -> impl IntoElement + use<T> {
    message("notice", text.into(), cx.theme().primary, IconName::Check)
}

pub fn busy(text: impl Into<SharedString>) -> Div {
    h_flex().gap_2().child(Spinner::new()).child(text.into())
}

pub fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

pub fn site_label(site: rhentai_core::site::SiteKind) -> &'static str {
    match site {
        rhentai_core::site::SiteKind::Eh => "E-Hentai",
        rhentai_core::site::SiteKind::Ex => "ExHentai",
    }
}
