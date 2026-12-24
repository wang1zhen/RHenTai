use super::{
    AppState, busy, card, confirm, failure_box, heading, images::cover, muted, shell::Navigate,
    site_label,
};
use crate::backend::{ImageSource, LIBRARY_PAGE};
use crate::failure::Failure;
use crate::i18n::{tr, trf};
use crate::pages::Book;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::*,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement,
    *,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rhentai_core::library::gallery_id;
use rhentai_core::library::shelf::{HistoryEntry, Visit};
use rhentai_core::site::SiteKind;

/// Galleries opened before, newest first.
pub struct HistoryView {
    app: Entity<AppState>,
    query: Entity<InputState>,
    entries: Option<Vec<HistoryEntry>>,
    offset: u32,
    failure: Option<Failure>,
    loading: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Navigate> for HistoryView {}

impl HistoryView {
    pub fn new(app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(tr("按标题搜索")));
        let images = app.read(cx).images.clone();
        Self {
            _subscriptions: vec![
                cx.subscribe(&query, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.offset = 0;
                        this.reload(cx);
                    }
                }),
                cx.observe(&images, |_, _, cx| cx.notify()),
            ],
            app,
            query,
            entries: None,
            offset: 0,
            failure: None,
            loading: None,
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let text = self.query.read(cx).value().trim().to_owned();
        let work = self.app.read(cx).backend.history(text, self.offset);
        self.loading = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = None;
                match result {
                    Ok(entries) => {
                        this.entries = Some(entries);
                        this.failure = None;
                    }
                    Err(failure) => {
                        this.entries = None;
                        this.failure = Some(failure);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn forget(&mut self, only: Option<(SiteKind, u64)>, cx: &mut Context<Self>) {
        let backend = self.app.read(cx).backend.clone();
        let work = backend.library(move |service| service.store().forget_history(only));
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if only.is_none() {
                    this.offset = 0;
                }
                this.reload(cx);
                this.failure = result.err();
            });
        })
        .detach();
    }

    /// Reads the downloaded copy when there is one.
    fn resume(&mut self, visit: &Visit, cx: &mut Context<Self>) {
        let visit = visit.clone();
        let id = gallery_id(visit.site, visit.gid, &visit.token);
        let backend = self.app.read(cx).backend.clone();
        let local = backend.library(move |service| {
            // "Not downloaded" is an answer here, not a problem with the library.
            Ok(id.and_then(|id| service.store().book(&id)).ok())
        });
        cx.spawn(async move |this, cx| {
            let found = local.await.ok().flatten();
            let _ = this.update(cx, |_, cx| {
                let book = match found {
                    Some(manifest) => Book::local(&manifest.id, &manifest.metadata),
                    None => Book::resume(&visit),
                };
                cx.emit(Navigate::Read(book, None));
            });
        })
        .detach();
    }

    fn row(&self, entry: &HistoryEntry, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let images = self.app.read(cx).images.clone();
        let visit = entry.visit.clone();
        let title = visit.title.clone();
        let key = (visit.site, visit.gid);
        let button = |name: &'static str, label: &'static str| {
            Button::new(SharedString::from(format!("{name}-{:?}-{}", key.0, key.1)))
                .label(label)
                .accessibility_label(trf!("{}：{}", label, title))
        };
        let progress = match entry.progress {
            _ if entry.finished => tr("已读完").to_owned(),
            Some(page) => trf!("读到第 {} / {} 页", page, visit.page_count),
            None => tr("还没有阅读").to_owned(),
        };
        let (read, open) = (visit.clone(), visit.clone());
        card(cx)
            .flex_row()
            .id(SharedString::from(format!("visit-{:?}-{}", key.0, key.1)))
            .child(cover(
                &images,
                ImageSource::Site(visit.thumb_url.clone()),
                "",
                px(64.),
                px(90.),
                cx,
            ))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(visit.title.clone()),
                    )
                    .child(muted(
                        format!(
                            "{} · {} · {progress}",
                            site_label(visit.site),
                            visit.category
                        ),
                        cx,
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                button("resume", tr("继续阅读"))
                                    .primary()
                                    .icon(IconName::BookOpen)
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.resume(&read, cx)),
                                    ),
                            )
                            .child(button("open", tr("打开画廊")).on_click(cx.listener(
                                move |_, _, _, cx| cx.emit(Navigate::Open(open.clone())),
                            )))
                            .child(button("forget", tr("移除记录")).on_click(
                                cx.listener(move |this, _, _, cx| this.forget(Some(key), cx)),
                            )),
                    ),
            )
    }
}

impl Render for HistoryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = self
            .entries
            .iter()
            .flatten()
            .map(|entry| self.row(entry, cx).into_any_element())
            .collect();
        let count = rows.len() as u32;
        let view = cx.entity();
        v_flex()
            .size_full()
            .p_5()
            .gap_3()
            .child(heading(tr("阅读历史")))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().flex_1().child(
                            Input::new(&self.query)
                                .cleanable(true)
                                .aria_label(tr("搜索历史")),
                        ),
                    )
                    .child(
                        Button::new("clear-history")
                            .label(tr("清空历史"))
                            .disabled(count == 0)
                            .on_click(move |_, window, cx| {
                                let view = view.clone();
                                confirm(
                                    window,
                                    cx,
                                    tr("清空历史"),
                                    tr("将删除全部浏览记录。阅读进度和本地书籍不受影响。"),
                                    tr("确认清空"),
                                    true,
                                    move |_, cx| view.update(cx, |this, cx| this.forget(None, cx)),
                                );
                            }),
                    ),
            )
            .children(
                self.failure
                    .as_ref()
                    .map(|failure| failure_box(failure, cx)),
            )
            .when(self.entries.is_none() && self.failure.is_none(), |this| {
                this.child(busy(tr("正在读取…")))
            })
            .when(self.entries.is_some() && count == 0, |this| {
                this.child(muted(
                    if self.app.read(cx).settings.record_history {
                        tr("没有记录。打开过的画廊会出现在这里。")
                    } else {
                        tr("没有记录。记录历史已在设置中关闭。")
                    },
                    cx,
                ))
            })
            .child(
                div().flex_1().min_h_0().child(
                    v_flex()
                        .size_full()
                        .gap_2()
                        .overflow_y_scrollbar()
                        .children(rows),
                ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("previous")
                            .label(tr("上一页"))
                            .disabled(self.offset == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.offset = this.offset.saturating_sub(LIBRARY_PAGE);
                                this.reload(cx);
                            })),
                    )
                    .child(
                        Button::new("next")
                            .label(tr("下一页"))
                            .disabled(count < LIBRARY_PAGE)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.offset += LIBRARY_PAGE;
                                this.reload(cx);
                            })),
                    )
                    .child(muted(trf!("第 {} 页", self.offset / LIBRARY_PAGE + 1), cx)),
            )
    }
}
