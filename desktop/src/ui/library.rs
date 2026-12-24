use super::{
    AppState, Choice, busy, card, choice, confirm, downloads::reason, failure_box, heading,
    images::cover, muted, notice_box, shell::Navigate, site_label, warning_box,
};
use crate::backend::{ImageSource, LIBRARY_PAGE};
use crate::failure::{Failure, Outcome};
use crate::i18n::{tr, trf};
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
use rhentai_core::ErrorCode;
use rhentai_core::library::LocalBook;
use rhentai_core::library::download::{LibraryService, LibraryStatus};
use rhentai_core::library::shelf::{BookQuery, Order, ReadState, Visit, flat_tags};
use rhentai_core::site::{GalleryDetailRequest, GalleryVersion, SiteError};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

type Tags = SearchableVec<Choice<Option<String>>>;
type Orders = SearchableVec<Choice<Order>>;
type States = SearchableVec<Choice<Option<ReadState>>>;

pub struct LibraryView {
    app: Entity<AppState>,
    query: Entity<InputState>,
    tag: Entity<SelectState<Tags>>,
    creator: Entity<SelectState<Tags>>,
    state: Entity<SelectState<States>>,
    order: Entity<SelectState<Orders>>,
    new_name: Entity<InputState>,
    tags: Vec<String>,
    creators: Vec<String>,
    /// The tags and creators the filters currently offer.
    offered: (Vec<String>, Vec<String>),
    /// Newer uploads found for books, by book ID.
    newer: BTreeMap<String, GalleryVersion>,
    /// What is running, and how it ended.
    working: Option<(SharedString, Task<()>)>,
    notice: Option<SharedString>,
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
    let mut choices = vec![choice(None, tr("全部标签"))];
    choices.extend(
        tags.iter()
            .map(|tag| choice(Some(tag.clone()), tag.clone())),
    );
    SearchableVec::new(choices)
}

fn creator_choices(tags: &[String]) -> Tags {
    let mut choices = vec![choice(None, tr("全部作者和社团"))];
    choices.extend(tags.iter().map(|tag| {
        let name = tag.split_once(':').map_or(tag.as_str(), |(_, name)| name);
        choice(Some(tag.clone()), name.to_owned())
    }));
    SearchableVec::new(choices)
}

impl LibraryView {
    pub fn new(app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(tr("按标题搜索")));
        let new_name = cx.new(|cx| InputState::new(window, cx).placeholder(tr("新标签名")));
        let tag =
            cx.new(|cx| SelectState::new(tag_choices(&[]), Some(IndexPath::default()), window, cx));
        let first = Some(IndexPath::default());
        let creator = cx.new(|cx| SelectState::new(creator_choices(&[]), first, window, cx));
        let states = SearchableVec::new(vec![
            choice(None, tr("全部状态")),
            choice(Some(ReadState::Unread), tr("未读")),
            choice(Some(ReadState::Reading), tr("在读")),
            choice(Some(ReadState::Finished), tr("已读完")),
        ]);
        let state = cx.new(|cx| SelectState::new(states, first, window, cx));
        let orders = SearchableVec::new(vec![
            choice(Order::Added, tr("最近下载")),
            choice(Order::Read, tr("最近阅读")),
            choice(Order::Title, tr("按标题")),
        ]);
        let order = cx.new(|cx| SelectState::new(orders, first, window, cx));
        let images = app.read(cx).images.clone();
        let subscriptions = vec![
            cx.subscribe(&query, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.restart(cx);
                }
            }),
            cx.subscribe(&tag, |this, _, _: &SelectEvent<Tags>, cx| this.restart(cx)),
            cx.subscribe(&creator, |this, _, _: &SelectEvent<Tags>, cx| {
                this.restart(cx)
            }),
            cx.subscribe(&state, |this, _, _: &SelectEvent<States>, cx| {
                this.restart(cx)
            }),
            cx.subscribe(&order, |this, _, _: &SelectEvent<Orders>, cx| {
                this.restart(cx)
            }),
            cx.observe(&images, |_, _, cx| cx.notify()),
        ];
        Self {
            app,
            query,
            tag,
            creator,
            state,
            order,
            new_name,
            tags: Vec::new(),
            creators: Vec::new(),
            offered: Default::default(),
            newer: BTreeMap::new(),
            working: None,
            notice: None,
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

    fn book_query(&self, cx: &App) -> BookQuery {
        BookQuery {
            text: self.query.read(cx).value().trim().to_owned(),
            tag: self.selected_tag(cx),
            site_tag: self.creator.read(cx).selected_value().cloned().flatten(),
            state: self.state.read(cx).selected_value().copied().flatten(),
            order: self
                .order
                .read(cx)
                .selected_value()
                .copied()
                .unwrap_or_default(),
            offset: self.offset,
        }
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
            self.newer.clear();
        }
        self.polling = visible.then(|| {
            let query = self.book_query(cx);
            cx.spawn(async move |this, cx| {
                loop {
                    let result = backend.books(query.clone()).await;
                    let updated = this.update(cx, |this, cx| {
                        match result {
                            Ok(shelf) => {
                                if shelf.books.is_empty() && this.offset > 0 {
                                    // The last book of this page is gone.
                                    this.offset = 0;
                                    this.set_visible(true, cx);
                                }
                                this.books = Some(shelf.books);
                                this.tags = shelf.tags;
                                this.creators = shelf.creators;
                                this.status = Some(shelf.status);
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

    /// Asks where to put it, then writes the book there as one file.
    fn export(&mut self, id: String, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("选择导出目录").into()),
        });
        let backend = self.app.read(cx).backend.clone();
        let task = cx.spawn(async move |this, cx| {
            let work = async {
                let paths = chosen
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .ok_or_else(|| Failure::new(tr("无法打开系统的目录选择窗口。")))?;
                let Some(directory) = paths.and_then(|paths| paths.into_iter().next()) else {
                    return Ok(None);
                };
                backend
                    .run(move |backend| backend.export(id, directory))
                    .await
                    .map(Some)
            };
            let result: Outcome<Option<PathBuf>> = work.await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                match result {
                    Ok(Some(path)) => {
                        this.notice = Some(trf!("已导出到 {}", path.display()).into());
                        cx.reveal_path(&path);
                    }
                    Ok(None) => {}
                    Err(failure) => this.action_failure = Some(failure),
                }
                cx.notify();
            });
        });
        self.start(tr("正在导出…").into(), task, cx);
    }

    fn start(&mut self, label: SharedString, task: Task<()>, cx: &mut Context<Self>) {
        self.working = Some((label, task));
        self.notice = None;
        self.action_failure = None;
        cx.notify();
    }

    /// Reads the site page of every book shown, one after the other.
    fn check_versions(&mut self, cx: &mut Context<Self>) {
        let books: Vec<_> = self
            .books
            .iter()
            .flatten()
            .map(|book| (book.id.clone(), book.metadata.clone()))
            .collect();
        let backend = self.app.read(cx).backend.clone();
        let total = books.len();
        let task = cx.spawn(async move |this, cx| {
            let mut found = 0;
            let mut skipped = 0;
            let mut failure = None;
            for (index, (id, book)) in books.into_iter().enumerate() {
                let (site, gid, token) = (book.site, book.gid, book.token);
                let request = GalleryDetailRequest {
                    gid,
                    token: token.clone(),
                    site,
                    thumb_page: None,
                };
                let work = backend.read(move |backend| async move {
                    let detail = backend.client().fetch_gallery_detail(request).await?;
                    let tags = flat_tags(&detail.tags);
                    backend
                        .library(move |service| {
                            service.store().refresh_site_tags(site, gid, &token, &tags)
                        })
                        .await?;
                    Ok(detail.newer_versions)
                });
                let result: Outcome<Vec<GalleryVersion>> = work.await;
                match result {
                    Ok(versions) => {
                        found += u32::from(!versions.is_empty());
                        let _ = this.update(cx, |this, _| match versions.into_iter().last() {
                            Some(version) => _ = this.newer.insert(id, version),
                            None => _ = this.newer.remove(&id),
                        });
                    }
                    // These concern one gallery or site and say nothing about the others.
                    Err(error)
                        if matches!(
                            error.code,
                            Some(
                                ErrorCode::GalleryUnavailable
                                    | ErrorCode::AuthRequired
                                    | ErrorCode::ExAccessDenied
                                    | ErrorCode::ContentWarning
                            )
                        ) =>
                    {
                        skipped += 1
                    }
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
                let updated = this.update(cx, |this, cx| {
                    if let Some((label, _)) = &mut this.working {
                        *label = trf!("正在检查新版本（{} / {}）…", index + 1, total).into();
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                if failure.is_none() {
                    this.notice = Some(SharedString::from(if skipped == 0 {
                        trf!("检查完毕，{} 本书有新版本。", found)
                    } else {
                        trf!("检查完毕，{} 本书有新版本，{} 本无法访问。", found, skipped)
                    }));
                }
                this.action_failure = failure;
                cx.notify();
            });
        });
        self.start(tr("正在检查新版本…").into(), task, cx);
    }

    fn edit_tags(&mut self, book: &LocalBook, window: &mut Window, cx: &mut Context<Self>) {
        let text = book.tags.join("\n");
        let input = cx.new(|cx| TextareaState::new(window, cx).default_value(text));
        let (view, id, title) = (cx.entity(), book.id.clone(), book.metadata.title.clone());
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, id, input) = (view.clone(), id.clone(), input.clone());
            let save = Button::new("save-tags")
                .primary()
                .label(tr("保存标签"))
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
                .title(tr("编辑标签"))
                .child(div().text_sm().child(title.clone()))
                .child(
                    div().h(px(160.)).child(
                        Textarea::new(&input)
                            .h(relative(1.))
                            .aria_label(tr("本地标签（每行一个）")),
                    ),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("cancel-tags")
                                .label(tr("取消"))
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
            .child(muted(trf!("标签「{}」", tag), cx))
            .child(
                div()
                    .w(px(180.))
                    .child(Input::new(&self.new_name).aria_label(tr("新标签名"))),
            )
            .child(
                Button::new("rename-tag")
                    .label(tr("重命名或合并"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let new = this.new_name.read(cx).value().trim().to_owned();
                        if new.is_empty() {
                            this.action_failure = Some(Failure::new(tr("请先输入新标签名。")));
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
            .child(Button::new("delete-tag").label(tr("删除标签")).on_click(
                move |_, window, cx| {
                    let (view, tag) = (view.clone(), tag.clone());
                    confirm(
                        window,
                        cx,
                        tr("删除标签"),
                        trf!("将从所有书中移除标签「{}」，书籍文件不受影响。", tag),
                        tr("确认删除"),
                        true,
                        move |window, cx| {
                            let tag = tag.clone();
                            view.update(cx, |this, cx| {
                                this.select_all_tags(window, cx);
                                this.act(move |service| service.store().delete_tag(&tag), cx);
                            });
                        },
                    );
                },
            ))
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
                .accessibility_label(trf!("{}：{}", label, title))
        };
        let (read, edit, view, id) = (book.clone(), book.clone(), cx.entity(), book.id.clone());
        let exported = id.clone();
        let data = &book.metadata;
        let gallery = Visit {
            site: data.site,
            gid: data.gid,
            token: data.token.clone(),
            title: data.title.clone(),
            category: data.category.clone(),
            thumb_url: String::new(),
            page_count: data.page_count,
        };
        let newer = self.newer.get(&book.id).map(|version| Visit {
            gid: version.gid,
            token: version.token.clone(),
            title: version.title.clone(),
            ..gallery.clone()
        });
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
                        trf!("{} · {} · {} 页 · {}",
                            site_label(book.metadata.site),
                            book.metadata.category,
                            book.metadata.page_count,
                            match (book.state, book.page) {
                                (ReadState::Finished, _) => tr("已读完").to_owned(),
                                (ReadState::Reading, Some(page)) => trf!("读到第 {} 页", page),
                                _ => tr("未读").to_owned(),
                            }
                        ),
                        cx,
                    ))
                    .when(!book.tags.is_empty(), |this| {
                        this.child(muted(trf!("标签：{}", book.tags.join(tr("、"))), cx))
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                button("read", tr("阅读"))
                                    .primary()
                                    .icon(IconName::BookOpen)
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(Navigate::Read(Book::local(&read.id, &read.metadata), None))
                                    })),
                            )
                            .child(button("tags", tr("编辑标签")).on_click(cx.listener(
                                move |this, _, window, cx| this.edit_tags(&edit, window, cx),
                            )))
                            .child(
                                button("open", tr("打开画廊")).on_click(cx.listener(
                                    move |_, _, _, cx| cx.emit(Navigate::Open(gallery.clone())),
                                )),
                            )
                            .child(
                                button("export", tr("导出 CBZ"))
                                    .disabled(self.working.is_some())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.export(exported.clone(), cx)
                                    })),
                            )
                            .children(newer.map(|visit| {
                                button("newer", tr("有新版本")).primary().on_click(cx.listener(
                                    move |_, _, _, cx| cx.emit(Navigate::Open(visit.clone())),
                                ))
                            }))
                            .child(button("delete", tr("删除")).on_click(move |_, window, cx| {
                                let (view, id) = (view.clone(), id.clone());
                                confirm(
                                    window,
                                    cx,
                                    tr("删除本地书籍"),
                                    trf!("将从磁盘删除「{}」的全部页面，无法恢复。站点收藏不受影响。", title),
                                    tr("确认删除"),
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
        let wanted = (self.tags.clone(), self.creators.clone());
        if self.offered == wanted {
            return;
        }
        self.offered = wanted;
        let creator = self.creator.read(cx).selected_value().cloned().flatten();
        let items = creator_choices(&self.creators);
        let kept = creator.filter(|creator| self.creators.contains(creator));
        let lost = kept.is_none() && self.book_query(cx).site_tag.is_some();
        self.creator.update(cx, |state, cx| {
            state.set_items(items, window, cx);
            state.set_selected_value(&kept, window, cx);
        });
        if lost {
            self.restart(cx);
        }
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
                notes.push(trf!("{} 本书正在等待删除。", status.pending_deletions));
            }
            if status.unindexed_directories > 0 {
                notes.push(trf!(
                    "书库中有 {} 个未登记的画廊目录，已原样保留。",
                    status.unindexed_directories
                ));
            }
        }
        let query = self.book_query(cx);
        let filtered = query.tag.is_some()
            || query.site_tag.is_some()
            || query.state.is_some()
            || !query.text.is_empty();
        let filter = |width: f32| div().w(px(width)).flex_none();
        v_flex()
            .size_full()
            .p_5()
            .gap_3()
            .child(heading(tr("本地书库")))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().flex_1().child(
                            Input::new(&self.query)
                                .cleanable(true)
                                .aria_label(tr("搜索书库")),
                        ),
                    )
                    .child(
                        Button::new("check-versions")
                            .icon(IconName::RefreshCw)
                            .label(tr("检查新版本"))
                            .accessibility_label(tr("检查本页各书的新版本"))
                            .disabled(rows.is_empty() || self.working.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.check_versions(cx))),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        filter(130.).child(
                            Select::new(&self.state).accessibility_label(tr("按阅读状态筛选")),
                        ),
                    )
                    .child(
                        filter(220.).child(
                            Select::new(&self.creator).accessibility_label(tr("按作者筛选")),
                        ),
                    )
                    .child(
                        filter(200.).child(
                            Select::new(&self.tag).accessibility_label(tr("按本地标签筛选")),
                        ),
                    )
                    .child(
                        filter(130.)
                            .child(Select::new(&self.order).accessibility_label(tr("排序"))),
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
            .children(self.notice.clone().map(|notice| notice_box(notice, cx)))
            .children(self.working.as_ref().map(|(label, _)| busy(label.clone())))
            .when(!notes.is_empty(), |this| {
                this.child(warning_box(notes.join(" "), cx))
            })
            .when(self.books.is_none() && self.failure.is_none(), |this| {
                this.child(busy(tr("正在读取…")))
            })
            .when(self.books.is_some() && rows.is_empty(), |this| {
                this.child(muted(
                    if filtered {
                        tr("没有符合条件的书。")
                    } else {
                        tr("书库还是空的。下载完成的画廊会出现在这里，断网也能阅读。")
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
                                this.set_visible(true, cx);
                            })),
                    )
                    .child(
                        Button::new("next")
                            .label(tr("下一页"))
                            .disabled(count < LIBRARY_PAGE)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.offset += LIBRARY_PAGE;
                                this.set_visible(true, cx);
                            })),
                    )
                    .child(muted(trf!("第 {} 页", self.offset / LIBRARY_PAGE + 1), cx)),
            )
    }
}
