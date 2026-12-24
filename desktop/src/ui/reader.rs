use super::{AppState, failure_box, muted};
use crate::failure::{Failure, Outcome};
use crate::i18n::{tr, trf};
use crate::pages::{Book, spread, turn};
use crate::picture::{Decoded, MAX_SIDE, Picture, decode};
use crate::settings::Fit;
use gpui_kit::Size;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::*,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement,
    spinner::Spinner,
    *,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use image::RgbaImage;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct Close;

const TOOLBAR: f32 = 52.;
const STEP: f32 = 120.;

enum Content {
    /// Original pixels, kept so a resized window can resample them.
    Still(Arc<RgbaImage>),
    Animated(Arc<Picture>),
}

enum Page {
    #[allow(dead_code)]
    Loading(Task<()>),
    Failed(Failure),
    Ready {
        content: Content,
        shown: Option<Arc<Picture>>,
        /// Device pixels being resampled to, and the work doing so.
        pending: Option<((u32, u32), Task<()>)>,
    },
}

pub struct ReaderView {
    app: Entity<AppState>,
    book: Arc<Book>,
    /// First page of the visible spread; 0 until the saved position is known.
    page: u32,
    pages: BTreeMap<u32, Page>,
    jump: Entity<InputState>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// The column of pages in continuous mode.
    list: ListState,
    /// What the heights in `list` were measured for.
    measured: Option<(Size<Pixels>, Fit)>,
    /// A page gone to directly stays current until the column is scrolled, even where the end of
    /// the book keeps it from reaching the top.
    asked: bool,
    /// The last page drawn in the column by the current frame.
    drawn: u32,
    /// Original sizes of pages seen, so the column keeps its shape after they are unloaded.
    known: BTreeMap<u32, (u32, u32)>,
    progress_failed: bool,
    /// The position to remember, and a lock so that the newest one is always written last.
    progress: Arc<(AtomicU32, Mutex<()>)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Close> for ReaderView {}

/// Size on screen for a page of `image` pixels, sharing `area` with `count - 1` others.
fn layout(image: (u32, u32), area: Size<Pixels>, count: usize, fit: Fit) -> Size<Pixels> {
    let (width, height) = (image.0.max(1) as f32, image.1.max(1) as f32);
    let across = f32::from(area.width) / count.max(1) as f32 / width;
    let scale = match fit {
        Fit::Width => across,
        Fit::Height => across.min(f32::from(area.height) / height),
    };
    size(px(width * scale), px(height * scale))
}

impl ReaderView {
    pub fn new(
        app: Entity<AppState>,
        book: Book,
        start: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let jump = cx.new(|cx| InputState::new(window, cx));
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let subscriptions = vec![
            cx.subscribe_in(
                &jump,
                window,
                |this, jump, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        if let Ok(page) = jump.read(cx).value().trim().parse::<u32>() {
                            this.go(page, window, cx);
                        }
                        this.show_number(window, cx);
                        this.focus.focus(window, cx);
                    }
                },
            ),
            cx.observe(&app, |_, _, cx| cx.notify()),
            cx.on_release(|this, cx| {
                for page in std::mem::take(&mut this.pages).into_values() {
                    release(page, cx);
                }
            }),
        ];
        let list = ListState::new(book.total as usize, ListAlignment::Top, px(600.));
        let view = cx.weak_entity();
        list.set_scroll_handler(move |_, _, cx| {
            let _ = view.update(cx, |this, cx| {
                this.asked = false;
                cx.notify();
            });
        });
        let mut this = Self {
            app,
            book: Arc::new(book),
            page: 0,
            pages: BTreeMap::new(),
            jump,
            focus,
            scroll: ScrollHandle::new(),
            list,
            measured: None,
            drawn: 0,
            asked: false,
            known: BTreeMap::new(),
            progress_failed: false,
            progress: Arc::default(),
            _subscriptions: subscriptions,
        };
        match start {
            Some(page) => this.go(page, window, cx),
            None => this.resume(window, cx),
        }
        this
    }

    fn resume(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (site, gid) = (self.book.site, self.book.gid);
        let saved = self
            .app
            .read(cx)
            .backend
            .library(move |service| service.store().progress(site, gid));
        cx.spawn_in(window, async move |this, cx| {
            let saved = saved.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.progress_failed = saved.is_err();
                this.go(saved.ok().flatten().unwrap_or(1), window, cx);
            });
        })
        .detach();
    }

    fn continuous(&self, cx: &App) -> bool {
        self.app.read(cx).settings.continuous
    }

    /// Whether pages are shown in pairs, and whether the cover is not.
    fn pairs(&self, cx: &App) -> (bool, bool) {
        let settings = &self.app.read(cx).settings;
        (
            settings.double_page && !settings.continuous,
            settings.cover_alone,
        )
    }

    fn spread(&self, cx: &App) -> (u32, Option<u32>) {
        let (double, alone) = self.pairs(cx);
        spread(self.page, self.book.total, double, alone)
    }

    fn go(&mut self, page: u32, window: &mut Window, cx: &mut Context<Self>) {
        let (double, alone) = self.pairs(cx);
        let (first, _) = spread(page, self.book.total, double, alone);
        if self.continuous(cx) {
            self.asked = true;
            self.list.scroll_to(ListOffset {
                item_ix: first as usize - 1,
                offset_in_item: px(0.),
            });
        }
        self.arrive(first, window, cx);
    }

    /// Follows the column after it was scrolled.
    fn track(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == 0 || self.asked {
            return;
        }
        let total = self.book.total;
        let end = self.list.viewport_bounds().bottom() + px(1.);
        let last = self.list.bounds_for_item(total as usize - 1);
        // A short last page never reaches the top.
        let page = if last.is_some_and(|last| last.bottom() <= end) {
            total
        } else {
            (self.list.logical_scroll_top().item_ix as u32 + 1).min(total)
        };
        if page != self.page {
            self.arrive(page, window, cx);
        }
    }

    /// Makes `first` the current page: loads what is near, unloads the rest, saves the position.
    fn arrive(&mut self, first: u32, window: &mut Window, cx: &mut Context<Self>) {
        let (double, alone) = self.pairs(cx);
        let continuous = self.continuous(cx);
        let total = self.book.total;
        let (_, second) = spread(first, total, double, alone);
        let moved = first != self.page;
        self.page = first;
        if moved {
            self.scroll.set_offset(point(px(0.), px(0.)));
        }

        let mut wanted = vec![first];
        wanted.extend(second);
        if let Some(next) = turn(first, true, total, double, alone) {
            let (a, b) = spread(next, total, double, alone);
            wanted.push(a);
            wanted.extend(b);
        }
        let keep = if continuous {
            wanted.extend((first + 2..=first + 3).filter(|page| *page <= total));
            first.saturating_sub(3)..=(first + 5).max(self.drawn + 1)
        } else {
            first.saturating_sub(2)..=first + 3
        };
        let (kept, dropped): (BTreeMap<_, _>, BTreeMap<_, _>) = std::mem::take(&mut self.pages)
            .into_iter()
            .partition(|(number, _)| keep.contains(number));
        self.pages = kept;
        for page in dropped.into_values() {
            release(page, cx);
        }
        for number in wanted {
            if !self.pages.contains_key(&number) {
                self.load(number, window, cx);
            }
        }

        self.show_number(window, cx);
        if moved {
            let (site, gid) = (self.book.site, self.book.gid);
            let finished = second.unwrap_or(first) >= total;
            let progress = self.progress.clone();
            progress.0.store(first, Ordering::SeqCst);
            let saved = self.app.read(cx).backend.library(move |service| {
                let _guard = progress.1.lock();
                let page = progress.0.load(Ordering::SeqCst);
                service.store().save_progress(site, gid, page, finished)
            });
            cx.spawn(async move |this, cx| {
                let failed = saved.await.is_err();
                let _ = this.update(cx, |this, cx| {
                    if this.progress_failed != failed {
                        this.progress_failed = failed;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn show_number(&self, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.page.to_string();
        self.jump
            .update(cx, |jump, cx| jump.set_value(number, window, cx));
    }

    fn load(&mut self, number: u32, window: &Window, cx: &mut Context<Self>) {
        let book = self.book.clone();
        // Dropped, and so stopped, as soon as the page is no longer near the visible one.
        let work = self.app.read(cx).backend.read(move |backend| async move {
            if !book.is_local() {
                // Pages skipped over quickly should not cost the account any image quota.
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            let bytes = book.fetch(backend, number).await?;
            tokio::task::spawn_blocking(move || decode(&bytes))
                .await
                .map_err(|_| Failure::new(tr("图片解码失败。")))?
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            let result: Outcome<Decoded> = work.await;
            let _ = this.update(cx, |this, cx| {
                let page = match result {
                    Ok(Decoded::Still(image)) => Page::Ready {
                        content: Content::Still(Arc::new(image)),
                        shown: None,
                        pending: None,
                    },
                    Ok(Decoded::Animated(frames)) => Page::Ready {
                        content: Content::Animated(Arc::new(Picture::animated(frames))),
                        shown: None,
                        pending: None,
                    },
                    Err(failure) => Page::Failed(failure),
                };
                match &page {
                    Page::Ready {
                        content: Content::Still(image),
                        ..
                    } => _ = this.known.insert(number, image.dimensions()),
                    Page::Ready {
                        content: Content::Animated(picture),
                        ..
                    } => _ = this.known.insert(number, (picture.width, picture.height)),
                    _ => {}
                }
                this.pages.insert(number, page);
                let index = number as usize - 1;
                this.list.remeasure_items(index..index + 1);
                cx.notify();
            });
        });
        self.pages.insert(number, Page::Loading(task));
    }

    fn turn(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (double, alone) = self.pairs(cx);
        let target = turn(self.page, forward, self.book.total, double, alone);
        if let Some(target) = target.filter(|_| self.page > 0) {
            self.go(target, window, cx);
        }
    }

    /// Turns toward a screen edge, honouring the reading direction.
    fn turn_toward(&mut self, right: bool, window: &mut Window, cx: &mut Context<Self>) {
        let forward = right != self.app.read(cx).settings.right_to_left;
        self.turn(forward, window, cx);
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let typing = self.jump.focus_handle(cx).contains_focused(window, cx);
        if typing {
            if key == "escape" {
                self.show_number(window, cx);
                self.focus.focus(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if event.keystroke.modifiers.modified() {
            return;
        }
        let page = f32::from(window.viewport_size().height) - TOOLBAR - STEP;
        match key {
            "escape" if window.is_fullscreen() => window.toggle_fullscreen(),
            "escape" => cx.emit(Close),
            "f11" | "f" => window.toggle_fullscreen(),
            "right" => self.turn_toward(true, window, cx),
            "left" => self.turn_toward(false, window, cx),
            "pageup" => self.advance(false, page, window, cx),
            "pagedown" => self.advance(true, page, window, cx),
            // Space also activates a focused button, so it only pages when none is focused.
            "space" if self.focus.is_focused(window) => self.advance(true, page, window, cx),
            "down" => _ = self.scroll_by(STEP, cx),
            "up" => _ = self.scroll_by(-STEP, cx),
            "home" => self.go(1, window, cx),
            "end" => self.go(self.book.total, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Scrolls within a tall page first, then turns.
    fn advance(&mut self, forward: bool, by: f32, window: &mut Window, cx: &mut Context<Self>) {
        if !self.scroll_by(if forward { by } else { -by }, cx) {
            self.turn(forward, window, cx);
        }
    }

    fn scroll_by(&mut self, by: f32, cx: &mut Context<Self>) -> bool {
        if self.continuous(cx) {
            self.asked = false;
            self.list.scroll_by(px(by));
            cx.notify();
            return true;
        }
        let offset = self.scroll.offset();
        let lowest = -self.scroll.max_offset().y.abs();
        let target = (offset.y - px(by)).clamp(lowest, px(0.));
        if (target - offset.y).abs() < px(1.) {
            return false;
        }
        self.scroll.set_offset(point(offset.x, target));
        cx.notify();
        true
    }

    /// Resamples loaded pages whose size on screen no longer matches what is prepared.
    fn resample(&mut self, area: Size<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let (double, alone) = self.pairs(cx);
        let fit = self.app.read(cx).settings.fit;
        let total = self.book.total;
        let ratio = window.scale_factor();
        for (&number, page) in &mut self.pages {
            let Page::Ready {
                content: Content::Still(image),
                shown,
                pending,
            } = page
            else {
                continue;
            };
            let count = 1 + usize::from(spread(number, total, double, alone).1.is_some());
            let place = layout(image.dimensions(), area, count, fit);
            let device = |length: Pixels, limit: u32| {
                ((f32::from(length) * ratio).round() as u32).clamp(1, limit)
            };
            let target = (
                device(place.width, image.width().min(MAX_SIDE)),
                device(place.height, image.height()),
            );
            let current = match (&pending, &shown) {
                (Some((target, _)), _) => Some(*target),
                (None, Some(shown)) => Some((shown.width, shown.height)),
                _ => None,
            };
            if current == Some(target) {
                continue;
            }
            // Dragging a window edge changes the size every frame; wait until it settles.
            let settle = shown.is_some();
            let image = image.clone();
            let task = cx.spawn(async move |this, cx| {
                if settle {
                    cx.background_executor()
                        .timer(Duration::from_millis(150))
                        .await;
                }
                let picture = cx
                    .background_executor()
                    .spawn(async move { Picture::scaled(&image, target.0, target.1) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(Page::Ready { shown, pending, .. }) = this.pages.get_mut(&number) {
                        *pending = None;
                        if let Some(old) = shown.replace(Arc::new(picture)) {
                            super::images::release(&old, cx);
                        }
                        cx.notify();
                    }
                });
            });
            *pending = Some((target, task));
        }
    }

    fn sheet(
        &self,
        number: u32,
        area: Size<Pixels>,
        count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fit = self.app.read(cx).settings.fit;
        let space = match self.known.get(&number) {
            Some(known) if self.continuous(cx) => layout(*known, area, 1, fit).height,
            _ => area.height,
        };
        let blank = || {
            div()
                .w(area.width / count as f32)
                .h(space)
                .flex()
                .items_center()
                .justify_center()
        };
        let (dimensions, picture) = match self.pages.get(&number) {
            Some(Page::Failed(failure)) => {
                return blank()
                    .child(
                        v_flex()
                            .id(("failed", number as u64))
                            .p_4()
                            .gap_3()
                            .items_center()
                            .child(failure_box(failure, cx))
                            .child(
                                Button::new(("retry", number as u64))
                                    .primary()
                                    .label(tr("重试"))
                                    .accessibility_label(trf!("重试第 {} 页", number))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        // The button disappears; keys must keep working.
                                        this.focus.focus(window, cx);
                                        this.load(number, window, cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .into_any_element();
            }
            Some(Page::Ready {
                content: Content::Animated(picture),
                ..
            }) => ((picture.width, picture.height), picture.clone()),
            Some(Page::Ready {
                content: Content::Still(image),
                shown: Some(picture),
                ..
            }) => (image.dimensions(), picture.clone()),
            _ => return blank().child(Spinner::new().large()).into_any_element(),
        };
        let place = layout(dimensions, area, count, fit);
        let scale = f32::from(place.height) / picture.height as f32;
        v_flex()
            .id(("page", number as u64))
            .role(Role::Image)
            .aria_label(trf!("第 {} 页", number))
            .flex_none()
            .w(place.width)
            .h(place.height)
            .children(picture.strips.iter().map(|(height, strip)| {
                img(strip.clone())
                    .id(("strip", strip.id.0))
                    .flex_none()
                    .w(place.width)
                    .h(px(*height as f32 * scale))
                    .object_fit(ObjectFit::Fill)
            }))
            .test_support()
            .into_any_element()
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let settings = &self.app.read(cx).settings;
        let toggle = |label: &'static str, on: bool| {
            Button::new(label)
                .label(label)
                .selected(on)
                .map(|button| if on { button.primary() } else { button })
        };
        let change = |edit: fn(&mut crate::settings::Settings)| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, window, cx| {
                this.app.update(cx, |app, cx| app.change_settings(edit, cx));
                this.go(this.page.max(1), window, cx);
                this.focus.focus(window, cx);
            })
        };
        let kind = if self.book.is_local() {
            tr("本地")
        } else {
            tr("在线")
        };
        h_flex()
            .h(px(TOOLBAR))
            .flex_none()
            .px_3()
            .gap_2()
            .bg(cx.theme().sidebar)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("close-reader")
                    .ghost()
                    .icon(IconName::ArrowLeft)
                    .label(tr("返回"))
                    .accessibility_label(tr("关闭阅读器"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Close))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(format!("{kind} · {}", self.book.title)),
            )
            .when(self.progress_failed, |this| {
                this.child(muted(tr("阅读进度没有保存"), cx))
            })
            .child(
                Button::new("previous")
                    .icon(IconName::ChevronLeft)
                    .accessibility_label(tr("上一页"))
                    .on_click(cx.listener(|this, _, window, cx| this.turn(false, window, cx))),
            )
            .child(
                div()
                    .w(px(64.))
                    .child(Input::new(&self.jump).aria_label(tr("跳转页码"))),
            )
            .child(muted(format!("/ {}", self.book.total), cx))
            .child(
                Button::new("next")
                    .icon(IconName::ChevronRight)
                    .accessibility_label(tr("下一页"))
                    .on_click(cx.listener(|this, _, window, cx| this.turn(true, window, cx))),
            )
            .child(
                toggle(tr("连续滚动"), settings.continuous)
                    .on_click(change(|s| s.continuous = !s.continuous)),
            )
            .when(!settings.continuous, |this| {
                this.child(
                    toggle(tr("双页"), settings.double_page)
                        .on_click(change(|s| s.double_page = !s.double_page)),
                )
            })
            .when(settings.double_page && !settings.continuous, |this| {
                this.child(
                    toggle(tr("封面单独"), settings.cover_alone)
                        .on_click(change(|s| s.cover_alone = !s.cover_alone)),
                )
            })
            .child(
                toggle(tr("从右到左"), settings.right_to_left)
                    .on_click(change(|s| s.right_to_left = !s.right_to_left)),
            )
            .child(
                toggle(tr("适应宽度"), settings.fit == Fit::Width).on_click(change(|s| {
                    s.fit = match s.fit {
                        Fit::Height => Fit::Width,
                        Fit::Width => Fit::Height,
                    };
                })),
            )
    }
}

fn release(page: Page, cx: &mut App) {
    if let Page::Ready { content, shown, .. } = page {
        if let Content::Animated(picture) = content {
            super::images::release(&picture, cx);
        }
        if let Some(picture) = shown {
            super::images::release(&picture, cx);
        }
    }
}

impl Focusable for ReaderView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ReaderView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let area = size(
            viewport.width,
            (viewport.height - px(TOOLBAR)).max(px(100.)),
        );
        let continuous = self.continuous(cx);
        if continuous {
            self.track(window, cx);
            let measure = Some((area, self.app.read(cx).settings.fit));
            if self.measured != measure {
                self.measured = measure;
                self.list.remeasure();
            }
            self.drawn = 0;
        }
        self.resample(area, window, cx);
        let sheets: Vec<_> = if self.page > 0 && continuous {
            Vec::new()
        } else if self.page == 0 {
            vec![Spinner::new().large().into_any_element()]
        } else {
            let (first, second) = self.spread(cx);
            let mut numbers = vec![first];
            numbers.extend(second);
            if self.app.read(cx).settings.right_to_left {
                numbers.reverse();
            }
            let count = numbers.len();
            numbers
                .into_iter()
                .map(|number| self.sheet(number, area, count, cx))
                .collect()
        };
        let column = list(
            self.list.clone(),
            cx.processor(move |this: &mut Self, index: usize, window, cx| {
                let number = index as u32 + 1;
                this.drawn = this.drawn.max(number);
                if !this.pages.contains_key(&number) {
                    this.load(number, window, cx);
                }
                h_flex()
                    .w_full()
                    .justify_center()
                    .child(this.sheet(number, area, 1, cx))
                    .into_any_element()
            }),
        )
        .size_full();
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .child(self.toolbar(cx))
            .child(
                div()
                    .id("stage")
                    .w_full()
                    .h(area.height)
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        let across = event.position().x / window.viewport_size().width;
                        this.focus.focus(window, cx);
                        if across < 0.4 {
                            this.turn_toward(false, window, cx);
                        } else if across > 0.6 {
                            this.turn_toward(true, window, cx);
                        }
                    }))
                    .map(|stage| {
                        if continuous && self.page > 0 {
                            return stage.child(column);
                        }
                        stage
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .vertical_scrollbar(&self.scroll)
                            .child(
                                h_flex()
                                    .w_full()
                                    .min_h(area.height)
                                    .items_center()
                                    .justify_center()
                                    .children(sheets),
                            )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Fit, layout, px, size};

    #[test]
    fn pages_fit_the_space_they_share() {
        let area = size(px(1000.), px(500.));
        let single = layout((1000, 1000), area, 1, Fit::Height);
        assert_eq!(single, size(px(500.), px(500.)));
        let wide = layout((4000, 1000), area, 1, Fit::Height);
        assert_eq!(wide, size(px(1000.), px(250.)));
        let half = layout((1000, 1000), area, 2, Fit::Width);
        assert_eq!(half, size(px(500.), px(500.)));
        let tall = layout((500, 5000), area, 1, Fit::Width);
        assert_eq!(tall, size(px(1000.), px(10000.)));
    }
}
