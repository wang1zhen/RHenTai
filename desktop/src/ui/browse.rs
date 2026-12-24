use super::{
    AppState, Choice, busy, card, choice, detail::DetailView, failure_box, heading, images::cover,
    muted, notice_box, shell::Navigate, shell::Section, site_label,
};
use crate::backend::ImageSource;
use crate::failure::Failure;
use crate::i18n::{tr, trf};
use crate::translation::{Suggestion, complete};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::*,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement,
    searchable_list::SearchableVec,
    select::{Select, SelectEvent, SelectState},
    *,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rhentai_core::library::shelf::Visit;
use rhentai_core::site::{
    FavoritesListRequest, GalleryListItem, GalleryListPage, GalleryListRequest, ListSource,
    SiteKind, TopPeriod,
};
use std::collections::BTreeMap;

pub const CATEGORIES: [(&str, u32); 10] = [
    ("Doujinshi", 2),
    ("Manga", 4),
    ("Artist CG", 8),
    ("Game CG", 16),
    ("Western", 512),
    ("Non-H", 256),
    ("Image Set", 32),
    ("Cosplay", 64),
    ("Asian Porn", 128),
    ("Misc", 1),
];

/// The site takes the categories to hide, so showing one means excluding the other nine.
fn excluded(selected: u32) -> Option<u32> {
    (selected != 0).then_some(1023 ^ selected)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    List(ListSource),
    Favorites,
}

const SEARCH: Tab = Tab::List(ListSource::Search);

fn periods() -> [(&'static str, TopPeriod); 4] {
    [
        (tr("昨天"), TopPeriod::Yesterday),
        (tr("近一月"), TopPeriod::Month),
        (tr("近一年"), TopPeriod::Year),
        (tr("全部时间"), TopPeriod::All),
    ]
}

impl Tab {
    /// Whether the site applies the search text and categories to this list.
    fn searchable(self) -> bool {
        self.filtered() || self == Tab::Favorites
    }
    fn filtered(self) -> bool {
        matches!(self, Tab::List(ListSource::Search | ListSource::Watched))
    }
    fn is_top(self) -> bool {
        matches!(self, Tab::List(ListSource::Top(_)))
    }
}

#[derive(Clone)]
pub enum Cursor {
    Next(String),
    Previous(String),
}

/// What was searched for. Paging and retrying repeat it, whatever the form shows by then.
#[derive(Clone)]
struct Search {
    site: SiteKind,
    query: Option<String>,
    tab: Tab,
    favcat: Option<u8>,
    cats: Option<u32>,
}

pub struct BrowseView {
    app: Entity<AppState>,
    query: Entity<InputState>,
    tab: Tab,
    suggestions: Vec<Suggestion>,
    /// Galleries picked for downloading together; `None` outside that mode.
    picked: Option<BTreeMap<u64, String>>,
    notice: Option<SharedString>,
    /// Bits of the categories to show; none means all.
    categories: u32,
    folder: Entity<SelectState<SearchableVec<Choice<Option<u8>>>>>,
    /// Results and the site they came from.
    listing: Option<(SiteKind, GalleryListPage)>,
    searched: Option<Search>,
    account: u64,
    detail: Option<(Entity<DetailView>, Subscription)>,
    failure: Option<Failure>,
    cursor: Option<Cursor>,
    loading: Option<Task<()>>,
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Navigate> for BrowseView {}

fn folders(names: &[String]) -> SearchableVec<Choice<Option<u8>>> {
    let mut choices = vec![choice(None, tr("全部收藏"))];
    choices.extend((0..10u8).map(|slot| choice(Some(slot), folder_name(names, slot))));
    SearchableVec::new(choices)
}

pub fn folder_name(names: &[String], slot: u8) -> String {
    names
        .get(slot as usize)
        .filter(|name| !name.is_empty())
        .cloned()
        .unwrap_or_else(|| trf!("收藏夹 {}", slot))
}

impl BrowseView {
    pub fn new(app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("关键词或 namespace:tag")));
        let folder =
            cx.new(|cx| SelectState::new(folders(&[]), Some(IndexPath::default()), window, cx));
        let images = app.read(cx).images.clone();
        let subscriptions =
            vec![
                cx.subscribe_in(&query, window, |this, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::PressEnter { .. } => this.search_text(window, cx),
                        InputEvent::Change => this.suggest(cx),
                        _ => {}
                    }
                }),
                cx.subscribe_in(
                    &folder,
                    window,
                    |this, _, _: &SelectEvent<SearchableVec<Choice<Option<u8>>>>, window, cx| {
                        this.search(window, cx)
                    },
                ),
                cx.observe(&images, |_, _, cx| cx.notify()),
                cx.observe_in(&app, window, |this, app, window, cx| {
                    let account = app.read(cx).session.account;
                    if this.account != account {
                        this.account = account;
                        this.account_changed(window, cx);
                    }
                    cx.notify();
                }),
            ];
        let account = app.read(cx).session.account;
        Self {
            app,
            query,
            tab: SEARCH,
            suggestions: Vec::new(),
            picked: None,
            notice: None,
            categories: 0,
            folder,
            listing: None,
            searched: None,
            account,
            detail: None,
            failure: None,
            cursor: None,
            loading: None,
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    /// Results, favorites and open galleries belong to the account that loaded them.
    fn account_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.listing = None;
        self.searched = None;
        self.loading = None;
        self.rename_folders(Vec::new(), window, cx);
        if !self.writing(cx) {
            self.detail = None;
        }
        // Signed-out users see a welcome card; nothing is requested on their behalf.
        if self.app.read(cx).session.status.authenticated {
            self.search(window, cx);
        } else {
            self.tab = SEARCH;
        }
    }

    /// A list that cannot be searched gives way to the search.
    fn search_text(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.tab.searchable() {
            self.tab = SEARCH;
        }
        self.search(window, cx);
    }

    fn suggest(&mut self, cx: &mut Context<Self>) {
        let app = self.app.read(cx);
        self.suggestions = match &app.translations {
            Some(names) if app.settings.translate_tags => {
                names.suggest(&self.query.read(cx).value())
            }
            _ => Vec::new(),
        };
        cx.notify();
    }

    fn writing(&self, cx: &App) -> bool {
        self.detail
            .as_ref()
            .is_some_and(|(detail, _)| detail.read(cx).writing())
    }

    /// Searches for what the form says.
    fn search(&mut self, window: &Window, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value().trim().to_owned();
        let search = Search {
            site: self.app.read(cx).settings.site,
            query: (!query.is_empty()).then_some(query),
            tab: self.tab,
            favcat: self.folder.read(cx).selected_value().copied().flatten(),
            cats: excluded(self.categories),
        };
        self.fetch(search, None, window, cx);
    }

    fn fetch(
        &mut self,
        search: Search,
        cursor: Option<Cursor>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.searched = Some(search.clone());
        self.suggestions.clear();
        self.picked = None;
        self.notice = None;
        let Search {
            site,
            query,
            tab,
            favcat,
            cats,
        } = search;
        let (next, prev) = match cursor.clone() {
            Some(Cursor::Next(next)) => (Some(next), None),
            Some(Cursor::Previous(prev)) => (None, Some(prev)),
            None => (None, None),
        };
        let work = self.app.read(cx).backend.read(move |backend| async move {
            let client = backend.client();
            let Tab::List(source) = tab else {
                let found = client
                    .fetch_favorites(FavoritesListRequest {
                        site,
                        favcat,
                        query,
                        next,
                        prev,
                    })
                    .await?;
                let mut names = vec![String::new(); 10];
                for category in found.categories {
                    if let Some(name) = names.get_mut(category.favcat as usize) {
                        *name = category.name;
                    }
                }
                return Ok((found.page, Some(names)));
            };
            let page = client
                .fetch_gallery_list(GalleryListRequest {
                    source,
                    site,
                    query,
                    page: None,
                    next,
                    prev,
                    cats,
                })
                .await?;
            Ok((page, None))
        });
        if !self.writing(cx) {
            self.detail = None;
        }
        self.failure = None;
        self.cursor = cursor;
        // Replacing the task drops the previous one, so a slow older answer can never win.
        self.loading = Some(cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.loading = None;
                // The site may have granted or refreshed credentials along the way.
                this.app.update(cx, |app, cx| app.refresh_session(cx));
                match result {
                    Ok((page, names)) => {
                        // Rankings always come from E-Hentai.
                        let site = if tab.is_top() { SiteKind::Eh } else { site };
                        this.listing = Some((site, page));
                        this.scroll.set_offset(point(px(0.), px(0.)));
                        if let Some(names) = names {
                            this.rename_folders(names, window, cx);
                        }
                    }
                    Err(failure) => {
                        this.failure = Some(failure);
                        this.listing = None;
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn rename_folders(&mut self, names: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.app.read(cx).favorite_names == names {
            return;
        }
        let selected = self.folder.read(cx).selected_value().copied().flatten();
        self.folder.update(cx, |folder, cx| {
            folder.set_items(folders(&names), window, cx);
            folder.set_selected_value(&selected, window, cx);
        });
        self.app.update(cx, |app, cx| {
            app.favorite_names = names;
            cx.notify();
        });
    }

    fn set_site(&mut self, site: SiteKind, window: &Window, cx: &mut Context<Self>) {
        if self.app.read(cx).settings.site == site {
            return;
        }
        self.app
            .update(cx, |app, cx| app.change_settings(|s| s.site = site, cx));
        if self.tab.is_top() {
            // Rankings exist on E-Hentai only.
            self.tab = SEARCH;
        }
        self.search(window, cx);
    }

    fn set_tab(&mut self, tab: Tab, window: &Window, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.tab = tab;
            self.search(window, cx);
        }
    }

    fn pick(&mut self, item: &GalleryListItem, cx: &mut Context<Self>) {
        if let Some(picked) = &mut self.picked {
            if picked.remove(&item.gid).is_none() {
                picked.insert(item.gid, item.token.clone());
            }
            cx.notify();
        }
    }

    fn pick_all(&mut self, cx: &mut Context<Self>) {
        if let (Some(picked), Some((_, listing))) = (&mut self.picked, &self.listing) {
            picked.extend(
                listing
                    .items
                    .iter()
                    .map(|item| (item.gid, item.token.clone())),
            );
            cx.notify();
        }
    }

    fn download_picked(&mut self, cx: &mut Context<Self>) {
        let (Some(picked), Some((site, _))) = (self.picked.take(), &self.listing) else {
            return;
        };
        let site = *site;
        let work = self.app.read(cx).backend.library(move |service| {
            let mut added = 0;
            let mut refused = None;
            for (gid, token) in picked {
                match service.enqueue(site, gid, &token) {
                    Ok(_) => added += 1,
                    // Usually already in the library; the others can still be added.
                    Err(error) if error.code == rhentai_core::ErrorCode::LibraryError => {
                        refused = Some(error)
                    }
                    Err(error) => return Err(error),
                }
            }
            Ok((added, refused))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((added, refused)) => {
                        this.notice = Some(trf!("已把 {} 个画廊加入下载队列。", added).into());
                        this.failure = refused.map(Into::into);
                    }
                    Err(failure) => this.failure = Some(failure),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Opens a gallery that is not part of the current list.
    pub fn open_visit(&mut self, visit: &Visit, window: &mut Window, cx: &mut Context<Self>) {
        if !self.writing(cx) {
            self.open_gallery(
                visit.site,
                visit.gid,
                visit.token.clone(),
                visit.title.clone(),
                window,
                cx,
            );
        }
    }

    fn open(
        &mut self,
        site: SiteKind,
        item: &GalleryListItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.picked.is_some() {
            self.pick(item, cx);
            return;
        }
        self.open_gallery(
            site,
            item.gid,
            item.token.clone(),
            item.title.clone(),
            window,
            cx,
        );
    }

    fn open_gallery(
        &mut self,
        site: SiteKind,
        gid: u64,
        token: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app = self.app.clone();
        let detail = cx.new(|cx| DetailView::new(app, site, gid, token, title, window, cx));
        let subscription = cx.subscribe_in(
            &detail,
            window,
            move |this, detail, event: &super::detail::Event, window, cx| match event {
                super::detail::Event::Back
                | super::detail::Event::Search(_)
                | super::detail::Event::Open(_)
                    if detail.read(cx).writing() => {}
                super::detail::Event::Back => {
                    this.detail = None;
                    cx.notify();
                }
                super::detail::Event::Search(text) => {
                    let text = text.clone();
                    this.tab = SEARCH;
                    this.categories = 0;
                    this.query
                        .update(cx, |query, cx| query.set_value(text, window, cx));
                    this.search(window, cx);
                }
                super::detail::Event::Open(version) => {
                    this.open_gallery(
                        site,
                        version.gid,
                        version.token.clone(),
                        version.title.clone(),
                        window,
                        cx,
                    );
                }
                super::detail::Event::Read(book, page) => {
                    cx.emit(Navigate::Read(book.clone(), *page));
                }
            },
        );
        self.detail = Some((detail, subscription));
        cx.notify();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let site = self.app.read(cx).settings.site;
        let toggle = |id: &'static str, on: bool| {
            Button::new(id)
                .label(id)
                .selected(on)
                .map(|button| if on { button.primary() } else { button })
        };
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .children([SiteKind::Eh, SiteKind::Ex].map(|kind| {
                        toggle(site_label(kind), site == kind).on_click(
                            cx.listener(move |this, _, window, cx| this.set_site(kind, window, cx)),
                        )
                    }))
                    .child(div().w_4())
                    .children(
                        [
                            (tr("画廊"), SEARCH),
                            (tr("热门"), Tab::List(ListSource::Popular)),
                            (tr("订阅"), Tab::List(ListSource::Watched)),
                            (
                                tr("排行榜"),
                                Tab::List(ListSource::Top(TopPeriod::Yesterday)),
                            ),
                            (tr("站点收藏"), Tab::Favorites),
                        ]
                        .map(|(label, tab)| {
                            let on = self.tab == tab || (self.tab.is_top() && tab.is_top());
                            toggle(label, on).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.set_tab(tab, window, cx)
                                }),
                            )
                        }),
                    )
                    .child(
                        div().flex_1().min_w(px(220.)).child(
                            Input::new(&self.query)
                                .cleanable(true)
                                .aria_label(tr("搜索")),
                        ),
                    )
                    .child(
                        Button::new("search")
                            .primary()
                            .icon(IconName::Search)
                            .label(tr("搜索"))
                            .accessibility_label(tr("开始搜索"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.search_text(window, cx)),
                            ),
                    ),
            )
            .when(!self.suggestions.is_empty(), |this| {
                this.child(
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .children(self.suggestions.iter().map(|found| {
                            let suggestion = found.clone();
                            Button::new(SharedString::from(format!(
                                "suggest-{}:{}",
                                found.namespace, found.tag
                            )))
                            .small()
                            .outline()
                            .label(format!(
                                "{} · {}:{}",
                                found.name, found.namespace, found.tag
                            ))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.query.update(cx, |query, cx| {
                                        let text = complete(&query.value(), &suggestion);
                                        query.set_value(text, window, cx);
                                        query.focus(window, cx);
                                    });
                                    this.suggestions.clear();
                                    cx.notify();
                                },
                            ))
                        })),
                )
            })
            .child(if self.tab == Tab::Favorites {
                h_flex().child(
                    div()
                        .w(px(220.))
                        .child(Select::new(&self.folder).accessibility_label(tr("收藏分类筛选"))),
                )
            } else if self.tab.is_top() {
                h_flex().gap_1().children(periods().map(|(label, period)| {
                    let tab = Tab::List(ListSource::Top(period));
                    toggle(label, self.tab == tab).small().on_click(
                        cx.listener(move |this, _, window, cx| this.set_tab(tab, window, cx)),
                    )
                }))
            } else if !self.tab.filtered() {
                h_flex()
            } else {
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(CATEGORIES.map(|(name, bit)| {
                        let on = self.categories & bit != 0;
                        Button::new(name)
                            .small()
                            .label(name)
                            .selected(on)
                            .map(|button| if on { button.primary() } else { button })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.categories ^= bit;
                                this.search(window, cx);
                            }))
                    }))
                    .when(self.categories != 0, |this| {
                        this.child(
                            Button::new("all-categories")
                                .small()
                                .ghost()
                                .label(tr("显示全部分类"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.categories = 0;
                                    this.search(window, cx);
                                })),
                        )
                    })
            })
    }

    fn tile(
        &self,
        site: SiteKind,
        item: &GalleryListItem,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let images = self.app.read(cx).images.clone();
        let source = ImageSource::Site(item.thumb_url.clone());
        let clicked = item.clone();
        let mut facts = vec![item.category.clone()];
        facts.extend(item.page_count.map(|pages| trf!("{} 页", pages)));
        if item.rating > 0. {
            facts.push(format!("★ {:.1}", item.rating));
        }
        let picked = self
            .picked
            .as_ref()
            .is_some_and(|picked| picked.contains_key(&item.gid));
        v_flex()
            .id(("gallery", item.gid))
            .when(picked, |this| this.bg(cx.theme().selection))
            .role(Role::Button)
            .aria_label(item.title.clone())
            .tab_index(0)
            .w(px(184.))
            .p_2()
            .gap_1()
            .rounded(px(10.))
            .cursor_pointer()
            .hover(|style| style.bg(cx.theme().accent))
            .focus_visible(|style| style.bg(cx.theme().accent))
            .on_click(cx.listener(move |this, _, window, cx| this.open(site, &clicked, window, cx)))
            .child(cover(&images, source, "", px(168.), px(236.), cx))
            .child(
                div()
                    .h(px(40.))
                    .text_sm()
                    .line_height(px(20.))
                    .line_clamp(2)
                    .child(item.title.clone()),
            )
            .child(muted(facts.join(" · "), cx).truncate())
            .children(
                item.favorite_name
                    .clone()
                    .map(|name| muted(format!("♥ {name}"), cx).truncate()),
            )
            .test_support()
    }
}

impl Render for BrowseView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((detail, _)) = &self.detail {
            return div().size_full().child(detail.clone()).into_any_element();
        }
        let signed_in = self.app.read(cx).session.status.authenticated;
        let loading = self.loading.is_some();
        let tiles: Vec<_> = self
            .listing
            .iter()
            .flat_map(|(site, listing)| listing.items.iter().map(|item| (*site, item)))
            .map(|(site, item)| self.tile(site, item, cx).into_any_element())
            .collect();
        let pager = self.listing.as_ref().map(|(_, listing)| {
            let step = |id: &'static str, cursor: Option<Cursor>, cx: &mut Context<Self>| {
                Button::new(id)
                    .label(id)
                    .disabled(cursor.is_none() || loading)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(search) = this.searched.clone() {
                            this.fetch(search, cursor.clone(), window, cx);
                        }
                    }))
            };
            h_flex()
                .gap_2()
                .child(step(
                    tr("上一页"),
                    listing.prev_cursor.clone().map(Cursor::Previous),
                    cx,
                ))
                .child(step(
                    tr("下一页"),
                    listing.next_cursor.clone().map(Cursor::Next),
                    cx,
                ))
                .children(listing.total_text.clone().map(|text| muted(text, cx)))
                .child(div().flex_1())
                .map(|this| match &self.picked {
                    None => this.child(Button::new("pick").label(tr("多选下载")).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.picked = Some(BTreeMap::new());
                            this.notice = None;
                            cx.notify();
                        }),
                    )),
                    Some(picked) => this
                        .child(
                            Button::new("pick-all")
                                .label(tr("全选本页"))
                                .on_click(cx.listener(|this, _, _, cx| this.pick_all(cx))),
                        )
                        .child(
                            Button::new("download-picked")
                                .primary()
                                .label(trf!("下载所选（{}）", picked.len()))
                                .accessibility_label(tr("下载所选"))
                                .disabled(picked.is_empty())
                                .on_click(cx.listener(|this, _, _, cx| this.download_picked(cx))),
                        )
                        .child(Button::new("stop-picking").label(tr("退出多选")).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.picked = None;
                                cx.notify();
                            }),
                        )),
                })
        });
        let welcome = !signed_in && self.listing.is_none() && !loading && self.failure.is_none();
        v_flex()
            .size_full()
            .p_5()
            .gap_3()
            .child(self.toolbar(cx))
            .children(self.failure.as_ref().map(|failure| {
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(failure_box(failure, cx)))
                    .child(Button::new("retry").label(tr("重试")).on_click(cx.listener(
                        |this, _, window, cx| {
                            if let Some(search) = this.searched.clone() {
                                this.fetch(search, this.cursor.clone(), window, cx);
                            }
                        },
                    )))
            }))
            .children(self.notice.clone().map(|notice| notice_box(notice, cx)))
            .when(loading, |this| this.child(busy(tr("正在读取站点…"))))
            .when(welcome, |this| {
                this.child(
                    card(cx)
                        .max_w(px(560.))
                        .child(heading(tr("欢迎使用 RHenTai")))
                        .child(tr("登录后可以访问 ExHentai、站点收藏、评分和评论。不登录也能直接搜索 E-Hentai，或离线阅读本地书库。"))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(Button::new("go-login").primary().label(tr("去登录")).on_click(
                                    cx.listener(|_, _, _, cx| {
                                        cx.emit(Navigate::To(Section::Settings))
                                    }),
                                ))
                                .child(Button::new("anonymous").label(tr("直接浏览")).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.search(window, cx)
                                    }),
                                )),
                        ),
                )
            })
            .when(tiles.is_empty() && self.listing.is_some(), |this| {
                this.child(muted(tr("没有找到画廊。"), cx))
            })
            .child(
                div()
                    .id("results")
                    .flex_1()
                    .min_h_0()
                    .track_scroll(&self.scroll)
                    .overflow_y_scroll()
                    .vertical_scrollbar(&self.scroll)
                    .when(loading, |this| this.opacity(0.5))
                    .child(h_flex().items_start().flex_wrap().gap_2().children(tiles)),
            )
            .children(pager)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{CATEGORIES, excluded};

    #[test]
    fn choosing_categories_excludes_the_others() {
        assert_eq!(excluded(0), None);
        assert_eq!(excluded(2), Some(1021));
        assert_eq!(excluded(6), Some(1017));
        assert_eq!(CATEGORIES.iter().map(|c| c.1).sum::<u32>(), 1023);
    }
}
