use super::{
    AppState, Choice, busy, card, choice, confirm, downloads::reason, failure_box, heading,
    images::cover, muted, shell::Navigate, site_label, warning_box,
};
use crate::backend::{ImageSource, LIBRARY_PAGE};
use crate::failure::Failure;
use crate::pages::Book;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::*,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    scroll::ScrollableElement,
    searchable_list::SearchableVec,
    select::{Select, SelectEvent, SelectState},
    *,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rhentai_core::library::LocalBook;
use rhentai_core::library::download::{LibraryService, LibraryStatus};
use rhentai_core::site::SiteError;
use std::path::PathBuf;
use std::time::Duration;

type Tags = SearchableVec<Choice<Option<String>>>;

pub struct LibraryView {
    app: Entity<AppState>,
    query: Entity<InputState>,
    tag: Entity<SelectState<Tags>>,
    new_name: Entity<InputState>,
    tags: Vec<String>,
    /// The tags the filter currently offers.
    offered: Vec<String>,
    offset: u32,
    /// The library shown; its filters mean nothing in another one.
    root: PathBuf,
    books: Option<Vec<LocalBook>>,
    status: Option<LibraryStatus>,
    failure: Option<Failure>,
    action_failure: Option<Failure>,
    polling: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Navigate> for LibraryView {}

fn tag_choices(tags: &[String]) -> Tags {
    let mut choices = vec![choice(None, "全部标签")];
    choices.extend(
        tags.iter()
            .map(|tag| choice(Some(tag.clone()), tag.clone())),
    );
    SearchableVec::new(choices)
}

impl LibraryView {
    pub fn new(app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("按标题搜索"));
        let new_name = cx.new(|cx| InputState::new(window, cx).placeholder("新标签名"));
        let tag =
            cx.new(|cx| SelectState::new(tag_choices(&[]), Some(IndexPath::default()), window, cx));
        let images = app.read(cx).images.clone();
        let subscriptions = vec![
            cx.subscribe(&query, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.restart(cx);
                }
            }),
            cx.subscribe(&tag, |this, _, _: &SelectEvent<Tags>, cx| this.restart(cx)),
            cx.observe(&images, |_, _, cx| cx.notify()),
        ];
        Self {
            app,
            query,
            tag,
            new_name,
            tags: Vec::new(),
            offered: Vec::new(),
            offset: 0,
            root: PathBuf::new(),
            books: None,
            status: None,
            failure: None,
            action_failure: None,
            polling: None,
            _subscriptions: subscriptions,
        }
    }

    fn selected_tag(&self, cx: &App) -> Option<String> {
        self.tag.read(cx).selected_value().cloned().flatten()
    }

    fn restart(&mut self, cx: &mut Context<Self>) {
        self.offset = 0;
        self.set_visible(true, cx);
    }

    /// While visible the list follows finished downloads and pending deletions.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        let backend = self.app.read(cx).backend.clone();
        if visible && self.root != backend.library_root() {
            self.root = backend.library_root();
            self.offset = 0;
            self.books = None;
        }
        self.polling = visible.then(|| {
            let (query, tag, offset) = (
                self.query.read(cx).value().trim().to_owned(),
                self.selected_tag(cx),
                self.offset,
            );
            cx.spawn(async move |this, cx| {
                loop {
                    let result = backend.books(query.clone(), tag.clone(), offset).await;
                    let updated = this.update(cx, |this, cx| {
                        match result {
                            Ok((books, tags, status)) => {
                                if books.is_empty() && this.offset > 0 {
                                    // The last book of this page is gone.
                                    this.offset = 0;
                                    this.set_visible(true, cx);
                                }
                                this.books = Some(books);
                                this.tags = tags;
                                this.status = Some(status);
                                this.failure = None;
                            }
                            Err(failure) => {
                                this.books = None;
                                this.failure = Some(failure);
                            }
                        }
                        cx.notify();
                    });
                    if updated.is_err() {
                        return;
                    }
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                }
            })
        });
    }

    fn act(
        &mut self,
        work: impl FnOnce(&LibraryService) -> Result<(), SiteError> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let work = self.app.read(cx).backend.library(work);
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.action_failure = result.err();
                this.set_visible(true, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn edit_tags(&mut self, book: &LocalBook, window: &mut Window, cx: &mut Context<Self>) {
        let text = book.tags.join("\n");
        let input = cx.new(|cx| TextareaState::new(window, cx).default_value(text));
        let (view, id, title) = (cx.entity(), book.id.clone(), book.metadata.title.clone());
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, id, input) = (view.clone(), id.clone(), input.clone());
            let save = Button::new("save-tags")
                .primary()
                .label("保存标签")
                .on_click({
                    let input = input.clone();
                    move |_, window, cx| {
                        let tags: Vec<String> = input
                            .read(cx)
                            .value()
                            .lines()
                            .map(|line| line.trim().to_owned())
                            .filter(|line| !line.is_empty())
                            .collect();
                        let id = id.clone();
                        view.update(cx, |this, cx| {
                            this.act(move |service| service.store().set_tags(&id, &tags), cx)
                        });
                        window.close_dialog(cx);
                    }
                });
            dialog
                .title("编辑标签")
                .child(div().text_sm().child(title.clone()))
                .child(
                    div().h(px(160.)).child(
                        Textarea::new(&input)
                            .h(relative(1.))
                            .aria_label("本地标签（每行一个）"),
                    ),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("cancel-tags")
                                .label("取消")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(save),
                )
        });
    }

    fn select_all_tags(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tag
            .update(cx, |state, cx| state.set_selected_value(&None, window, cx));
        self.offset = 0;
    }

    fn tag_tools(&self, tag: String, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        let renamed = tag.clone();
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(muted(format!("标签「{tag}」"), cx))
            .child(
                div()
                    .w(px(180.))
                    .child(Input::new(&self.new_name).aria_label("新标签名")),
            )
            .child(
                Button::new("rename-tag")
                    .label("重命名或合并")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let new = this.new_name.read(cx).value().trim().to_owned();
                        if new.is_empty() {
                            this.action_failure = Some(Failure::new("请先输入新标签名。"));
                            cx.notify();
                            return;
                        }
                        let old = renamed.clone();
                        this.new_name
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        this.select_all_tags(window, cx);
                        this.act(move |service| service.store().rename_tag(&old, &new), cx);
                    })),
            )
            .child(
                Button::new("delete-tag")
                    .label("删除标签")
                    .on_click(move |_, window, cx| {
                        let (view, tag) = (view.clone(), tag.clone());
                        confirm(
                            window,
                            cx,
                            "删除标签",
                            format!("将从所有书中移除标签「{tag}」，书籍文件不受影响。"),
                            "确认删除",
                            true,
                            move |window, cx| {
                                let tag = tag.clone();
                                view.update(cx, |this, cx| {
                                    this.select_all_tags(window, cx);
                                    this.act(move |service| service.store().delete_tag(&tag), cx);
                                });
                            },
                        );
                    }),
            )
    }

    fn row(&self, book: &LocalBook, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let images = self.app.read(cx).images.clone();
        let source = ImageSource::Book {
            id: book.id.clone(),
            page: 1,
        };
        let title = book.metadata.title.clone();
        let button = |name: &'static str, label: &'static str| {
            Button::new(SharedString::from(format!("{name}-{}", book.id)))
                .label(label)
                .accessibility_label(format!("{label}：{title}"))
        };
        let (read, edit, view, id) = (book.clone(), book.clone(), cx.entity(), book.id.clone());
        card(cx)
            .flex_row()
            .id(SharedString::from(format!("book-{}", book.id)))
            .role(Role::Article)
            .aria_label(title.clone())
            .child(cover(&images, source, "", px(84.), px(118.), cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .line_clamp(2)
                            .child(title.clone()),
                    )
                    .child(muted(
                        format!(
                            "{} · {} · {} 页",
                            site_label(book.metadata.site),
                            book.metadata.category,
                            book.metadata.page_count
                        ),
                        cx,
                    ))
                    .when(!book.tags.is_empty(), |this| {
                        this.child(muted(format!("标签：{}", book.tags.join("、")), cx))
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                button("read", "阅读")
                                    .primary()
                                    .icon(IconName::BookOpen)
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(Navigate::Read(Book::local(&read), None))
                                    })),
                            )
                            .child(button("tags", "编辑标签").on_click(cx.listener(
                                move |this, _, window, cx| this.edit_tags(&edit, window, cx),
                            )))
                            .child(button("delete", "删除").on_click(move |_, window, cx| {
                                let (view, id) = (view.clone(), id.clone());
                                confirm(
                                    window,
                                    cx,
                                    "删除本地书籍",
                                    format!("将从磁盘删除「{title}」的全部页面，无法恢复。站点收藏不受影响。"),
                                    "确认删除",
                                    true,
                                    move |_, cx| {
                                        let id = id.clone();
                                        view.update(cx, |this, cx| {
                                            this.act(move |service| service.remove_book(&id), cx)
                                        });
                                    },
                                );
                            })),
                    ),
            )
            .test_support()
    }

    fn offer_tags(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.offered == self.tags {
            return;
        }
        self.offered = self.tags.clone();
        let selected = self.selected_tag(cx);
        let items = tag_choices(&self.tags);
        self.tag.update(cx, |state, cx| {
            state.set_items(items, window, cx);
            state.set_selected_value(&selected, window, cx);
        });
        if self.selected_tag(cx) != selected {
            // The tag no longer exists, for example after switching libraries.
            self.select_all_tags(window, cx);
            self.restart(cx);
        }
    }
}

impl Render for LibraryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.offer_tags(window, cx);
        let count = self.books.as_ref().map_or(0, Vec::len) as u32;
        let rows: Vec<_> = self
            .books
            .iter()
            .flatten()
            .map(|book| self.row(book, cx).into_any_element())
            .collect();
        let mut notes = Vec::new();
        if let Some(status) = &self.status {
            notes.extend(status.warning.as_deref().map(reason));
            if status.pending_deletions > 0 {
                notes.push(format!("{} 本书正在等待删除。", status.pending_deletions));
            }
            if status.unindexed_directories > 0 {
                notes.push(format!(
                    "书库中有 {} 个未登记的画廊目录，已原样保留。",
                    status.unindexed_directories
                ));
            }
        }
        let filtered =
            self.selected_tag(cx).is_some() || !self.query.read(cx).value().trim().is_empty();
        v_flex()
            .size_full()
            .p_5()
            .gap_3()
            .child(heading("本地书库"))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().flex_1().child(
                            Input::new(&self.query)
                                .cleanable(true)
                                .aria_label("搜索书库"),
                        ),
                    )
                    .child(
                        div()
                            .w(px(200.))
                            .child(Select::new(&self.tag).accessibility_label("按本地标签筛选")),
                    ),
            )
            .children(self.selected_tag(cx).map(|tag| self.tag_tools(tag, cx)))
            .children(
                self.failure
                    .as_ref()
                    .map(|failure| failure_box(failure, cx)),
            )
            .children(
                self.action_failure
                    .as_ref()
                    .map(|failure| div().id("action").child(failure_box(failure, cx))),
            )
            .when(!notes.is_empty(), |this| {
                this.child(warning_box(notes.join(" "), cx))
            })
            .when(self.books.is_none() && self.failure.is_none(), |this| {
                this.child(busy("正在读取…"))
            })
            .when(self.books.is_some() && rows.is_empty(), |this| {
                this.child(muted(
                    if filtered {
                        "没有符合条件的书。"
                    } else {
                        "书库还是空的。下载完成的画廊会出现在这里，断网也能阅读。"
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
                        Button::new("上一页")
                            .label("上一页")
                            .disabled(self.offset == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.offset = this.offset.saturating_sub(LIBRARY_PAGE);
                                this.set_visible(true, cx);
                            })),
                    )
                    .child(
                        Button::new("下一页")
                            .label("下一页")
                            .disabled(count < LIBRARY_PAGE)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.offset += LIBRARY_PAGE;
                                this.set_visible(true, cx);
                            })),
                    )
                    .child(muted(
                        format!("第 {} 页", self.offset / LIBRARY_PAGE + 1),
                        cx,
                    )),
            )
    }
}
