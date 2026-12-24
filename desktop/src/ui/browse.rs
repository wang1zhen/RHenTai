use super::{
    AppState, Choice, busy, card, choice, detail::DetailView, failure_box, heading, images::cover,
    muted, shell::Navigate, shell::Section, site_label,
};
use crate::backend::ImageSource;
use crate::failure::Failure;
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
use rhentai_core::site::{
    FavoritesListRequest, GalleryListItem, GalleryListPage, GalleryListRequest, SiteKind,
};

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
    favorites: bool,
    favcat: Option<u8>,
    cats: Option<u32>,
}

pub struct BrowseView {
    app: Entity<AppState>,
    query: Entity<InputState>,
    favorites: bool,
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
    let mut choices = vec![choice(None, "全部收藏")];
    choices.extend((0..10u8).map(|slot| choice(Some(slot), folder_name(names, slot))));
    SearchableVec::new(choices)
}

pub fn folder_name(names: &[String], slot: u8) -> String {
    names
        .get(slot as usize)
        .filter(|name| !name.is_empty())
        .cloned()
        .unwrap_or_else(|| format!("收藏夹 {slot}"))
}

impl BrowseView {
    pub fn new(app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("关键词或 namespace:tag"));
        let folder =
            cx.new(|cx| SelectState::new(folders(&[]), Some(IndexPath::default()), window, cx));
        let images = app.read(cx).images.clone();
        let subscriptions = vec![
            cx.subscribe_in(&query, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.search(window, cx);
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
            favorites: false,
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
            self.favorites = false;
        }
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
            favorites: self.favorites,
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
        let Search {
            site,
            query,
            favorites,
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
            if favorites {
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
                Ok((found.page, Some(names)))
            } else {
                let page = client
                    .fetch_gallery_list(GalleryListRequest {
                        site,
                        query,
                        page: None,
                        next,
                        prev,
                        cats,
                    })
                    .await?;
                Ok((page, None))
            }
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
        self.search(window, cx);
    }

    fn set_favorites(&mut self, favorites: bool, window: &Window, cx: &mut Context<Self>) {
        if self.favorites != favorites {
            self.favorites = favorites;
            self.search(window, cx);
        }
    }

    fn open(
        &mut self,
        site: SiteKind,
        item: &GalleryListItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (app, gid, token) = (self.app.clone(), item.gid, item.token.clone());
        let title = item.title.clone();
        let detail = cx.new(|cx| DetailView::new(app, site, gid, token, title, window, cx));
        let subscription = cx.subscribe_in(
            &detail,
            window,
            |this, detail, event: &super::detail::Event, window, cx| match event {
                super::detail::Event::Back | super::detail::Event::Search(_)
                    if detail.read(cx).writing() => {}
                super::detail::Event::Back => {
                    this.detail = None;
                    cx.notify();
                }
                super::detail::Event::Search(text) => {
                    let text = text.clone();
                    this.favorites = false;
                    this.categories = 0;
                    this.query
                        .update(cx, |query, cx| query.set_value(text, window, cx));
                    this.search(window, cx);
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
                    .child(toggle("画廊", !self.favorites).on_click(
                        cx.listener(|this, _, window, cx| this.set_favorites(false, window, cx)),
                    ))
                    .child(toggle("站点收藏", self.favorites).on_click(
                        cx.listener(|this, _, window, cx| this.set_favorites(true, window, cx)),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(220.))
                            .child(Input::new(&self.query).cleanable(true).aria_label("搜索")),
                    )
                    .child(
                        Button::new("search")
                            .primary()
                            .icon(IconName::Search)
                            .label("搜索")
                            .accessibility_label("开始搜索")
                            .on_click(cx.listener(|this, _, window, cx| this.search(window, cx))),
                    ),
            )
            .child(if self.favorites {
                h_flex().child(
                    div()
                        .w(px(220.))
                        .child(Select::new(&self.folder).accessibility_label("收藏分类筛选")),
                )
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
                                .label("显示全部分类")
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
        facts.extend(item.page_count.map(|pages| format!("{pages} 页")));
        if item.rating > 0. {
            facts.push(format!("★ {:.1}", item.rating));
        }
        v_flex()
            .id(("gallery", item.gid))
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
                    "上一页",
                    listing.prev_cursor.clone().map(Cursor::Previous),
                    cx,
                ))
                .child(step(
                    "下一页",
                    listing.next_cursor.clone().map(Cursor::Next),
                    cx,
                ))
                .children(listing.total_text.clone().map(|text| muted(text, cx)))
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
                    .child(Button::new("retry").label("重试").on_click(cx.listener(
                        |this, _, window, cx| {
                            if let Some(search) = this.searched.clone() {
                                this.fetch(search, this.cursor.clone(), window, cx);
                            }
                        },
                    )))
            }))
            .when(loading, |this| this.child(busy("正在读取站点…")))
            .when(welcome, |this| {
                this.child(
                    card(cx)
                        .max_w(px(560.))
                        .child(heading("欢迎使用 RHenTai"))
                        .child("登录后可以访问 ExHentai、站点收藏、评分和评论。不登录也能直接搜索 E-Hentai，或离线阅读本地书库。")
                        .child(
                            h_flex()
                                .gap_2()
                                .child(Button::new("go-login").primary().label("去登录").on_click(
                                    cx.listener(|_, _, _, cx| {
                                        cx.emit(Navigate::To(Section::Settings))
                                    }),
                                ))
                                .child(Button::new("anonymous").label("直接浏览").on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.search(window, cx)
                                    }),
                                )),
                        ),
                )
            })
            .when(tiles.is_empty() && self.listing.is_some(), |this| {
                this.child(muted("没有找到画廊。", cx))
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
