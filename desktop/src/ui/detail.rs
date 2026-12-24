use super::{
    AppState, Choice,
    browse::folder_name,
    busy, card, choice, confirm, failure_box, heading,
    images::{cover, sprite},
    muted, notice_box, site_label,
};
use crate::backend::{Backend, ImageSource};
use crate::failure::{Failure, Outcome};
use crate::i18n::{tr, trf};
use crate::pages::Book;
use crate::translation::tag_query;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::*,
    input::{Input, InputState, Textarea, TextareaState},
    scroll::ScrollableElement,
    searchable_list::SearchableVec,
    select::{Select, SelectState},
    *,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rhentai_core::library::shelf::{Visit, flat_tags};
use rhentai_core::site::{
    CommentPostRequest, FavoritesRemoveRequest, FavoritesSetRequest, GalleryDetail,
    GalleryDetailRequest, GalleryVersion, RatingSubmitRequest, SiteKind,
};
use std::future::Future;
use std::sync::Arc;

pub enum Event {
    Back,
    Search(String),
    Open(GalleryVersion),
    Read(Book, Option<u32>),
}

pub struct DetailView {
    app: Entity<AppState>,
    site: SiteKind,
    gid: u64,
    token: String,
    title: String,
    detail: Option<GalleryDetail>,
    folder: Entity<SelectState<SearchableVec<Choice<u8>>>>,
    note: Entity<InputState>,
    /// Half stars, so options compare exactly.
    rating: Entity<SelectState<SearchableVec<Choice<u8>>>>,
    comment: Entity<TextareaState>,
    failure: Option<Failure>,
    notice: Option<SharedString>,
    loading: Option<Task<()>>,
    /// A write in progress; no second one may start meanwhile.
    writing: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Event> for DetailView {}

impl DetailView {
    pub fn new(
        app: Entity<AppState>,
        site: SiteKind,
        gid: u64,
        token: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let names = app.read(cx).favorite_names.clone();
        let folders = (0..10u8).map(|slot| choice(slot, folder_name(&names, slot)));
        let folders = SearchableVec::new(folders.collect::<Vec<_>>());
        let stars = (1..=10u8).rev().map(|half| choice(half, stars(half)));
        let stars = SearchableVec::new(stars.collect::<Vec<_>>());
        let folder = cx.new(|cx| SelectState::new(folders, Some(IndexPath::default()), window, cx));
        let rating = cx.new(|cx| SelectState::new(stars, Some(IndexPath::new(2)), window, cx));
        let note = cx.new(|cx| InputState::new(window, cx).placeholder(tr("可留空")));
        let comment = cx.new(|cx| TextareaState::new(window, cx).placeholder(tr("至少 10 个字符")));
        let images = app.read(cx).images.clone();
        let mut this = Self {
            _subscriptions: vec![cx.observe(&images, |_, _, cx| cx.notify())],
            app,
            site,
            gid,
            token,
            title,
            detail: None,
            folder,
            note,
            rating,
            comment,
            failure: None,
            notice: None,
            loading: None,
            writing: false,
        };
        this.load(0, window, cx);
        this
    }

    /// Leaving now would hide whether the change reached the site and invite a second one.
    pub fn writing(&self) -> bool {
        self.writing
    }

    fn load(&mut self, thumb_page: u32, window: &Window, cx: &mut Context<Self>) {
        let request = GalleryDetailRequest {
            gid: self.gid,
            token: self.token.clone(),
            site: self.site,
            thumb_page: Some(thumb_page),
        };
        let work = self.app.read(cx).backend.read(move |backend| async move {
            Ok(backend.client().fetch_gallery_detail(request).await?)
        });
        self.failure = None;
        self.loading = Some(cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.loading = None;
                match result {
                    Ok(detail) => {
                        if this.detail.is_none() {
                            this.remember(&detail, cx);
                            this.adopt(&detail, window, cx);
                        }
                        this.detail = Some(detail);
                    }
                    Err(failure) => this.failure = Some(failure),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Adds the gallery to the history and brings the tags of a downloaded copy up to date.
    fn remember(&self, detail: &GalleryDetail, cx: &mut Context<Self>) {
        let app = self.app.read(cx);
        let visit = app.settings.record_history.then(|| Visit {
            site: self.site,
            gid: self.gid,
            token: self.token.clone(),
            title: detail.title.clone(),
            category: detail.category.clone(),
            thumb_url: detail.cover_url.clone(),
            page_count: detail.page_count,
        });
        let (site, gid, token) = (self.site, self.gid, self.token.clone());
        let tags = flat_tags(&detail.tags);
        // Neither is worth an error message here; a broken library reports itself elsewhere.
        drop(app.backend.library(move |service| {
            if let Some(visit) = visit {
                service.store().record_visit(&visit)?;
            }
            service.store().refresh_site_tags(site, gid, &token, &tags)
        }));
    }

    /// Starts the form controls from what the site already has.
    fn adopt(&mut self, detail: &GalleryDetail, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(slot) = detail.favorite_slot {
            self.folder.update(cx, |folder, cx| {
                folder.set_selected_value(&slot, window, cx)
            });
        }
        if let Some(rating) = detail.rating_user {
            let half = (rating * 2.).round().clamp(1., 10.) as u8;
            self.rating
                .update(cx, |state, cx| state.set_selected_value(&half, window, cx));
        }
    }

    /// Runs one confirmed change on the site. It is never repeated automatically.
    fn write<T: Send + 'static, F>(
        &mut self,
        done: &'static str,
        work: impl FnOnce(Arc<Backend>) -> F + 'static,
        apply: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) where
        F: Future<Output = Outcome<T>> + Send + 'static,
    {
        if self.writing {
            return;
        }
        self.writing = true;
        self.failure = None;
        self.notice = None;
        let work = self.app.read(cx).backend.run(work);
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.writing = false;
                match result {
                    Ok(value) => {
                        apply(this, value, window, cx);
                        this.notice = Some(done.into());
                    }
                    Err(failure) => this.failure = Some(failure),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save_favorite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&slot) = self.folder.read(cx).selected_value() else {
            return;
        };
        let request = FavoritesSetRequest {
            gid: self.gid,
            token: self.token.clone(),
            favcat: slot,
            note: Some(self.note.read(cx).value().to_string()),
            site: self.site,
        };
        let view = cx.entity();
        confirm(
            window,
            cx,
            tr("保存站点收藏"),
            tr("将写入站点收藏，替换原有的分类和备注。备注留空会清除原备注。"),
            tr("确认保存"),
            false,
            move |window, cx| {
                let request = request.clone();
                view.update(cx, |this, cx| {
                    this.write(
                        tr("站点收藏已保存。"),
                        |b| async move { Ok(b.client().set_favorite(request).await?) },
                        move |this, _, _, _| {
                            if let Some(detail) = &mut this.detail {
                                detail.favorite_slot = Some(slot);
                            }
                        },
                        window,
                        cx,
                    )
                });
            },
        );
    }

    fn remove_favorite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let request = FavoritesRemoveRequest {
            gid: self.gid,
            token: self.token.clone(),
            site: self.site,
        };
        let view = cx.entity();
        confirm(
            window,
            cx,
            tr("移除站点收藏"),
            tr("将从站点收藏中移除这个画廊，不影响本地文件。"),
            tr("确认移除"),
            true,
            move |window, cx| {
                let request = request.clone();
                view.update(cx, |this, cx| {
                    this.write(
                        tr("已从站点收藏移除。"),
                        |b| async move { Ok(b.client().remove_favorite(request).await?) },
                        |this, _, _, _| {
                            if let Some(detail) = &mut this.detail {
                                detail.favorite_slot = None;
                                detail.favorite_name = None;
                            }
                        },
                        window,
                        cx,
                    )
                });
            },
        );
    }

    fn submit_rating(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&half) = self.rating.read(cx).selected_value() else {
            return;
        };
        let request = RatingSubmitRequest {
            gid: self.gid,
            token: self.token.clone(),
            rating: f64::from(half) / 2.,
            site: self.site,
        };
        let view = cx.entity();
        confirm(
            window,
            cx,
            tr("提交评分"),
            trf!("将向 {} 提交 {} 评分。", site_label(self.site), stars(half)),
            tr("确认提交"),
            false,
            move |window, cx| {
                let request = request.clone();
                view.update(cx, |this, cx| {
                    this.write(
                        tr("评分已提交。"),
                        |b| async move { Ok(b.client().submit_gallery_rating(request).await?) },
                        |this, result, _, _| {
                            if let Some(detail) = &mut this.detail {
                                detail.rating_avg = result.rating_avg;
                                detail.rating_count = result.rating_cnt;
                                detail.rating_user = Some(result.rating_usr);
                            }
                        },
                        window,
                        cx,
                    )
                });
            },
        );
    }

    fn post_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.comment.read(cx).value().trim().to_owned();
        if text.chars().count() < 10 {
            self.failure = Some(Failure::new(tr("评论至少需要 10 个字符。")));
            cx.notify();
            return;
        }
        let request = CommentPostRequest {
            gid: self.gid,
            token: self.token.clone(),
            comment_text: text,
            site: self.site,
        };
        let view = cx.entity();
        confirm(
            window,
            cx,
            tr("发布评论"),
            tr("评论会公开发布到站点，发布后不能直接删除，并可能追加到你的上一条评论。"),
            tr("确认发布"),
            false,
            move |window, cx| {
                let request = request.clone();
                view.update(cx, |this, cx| {
                    this.write(
                        tr("评论已发布。"),
                        |b| async move { Ok(b.client().post_gallery_comment(request).await?) },
                        |this, comments, window, cx| {
                            if let Some(detail) = &mut this.detail {
                                detail.comments = comments;
                            }
                            this.comment
                                .update(cx, |state, cx| state.set_value("", window, cx));
                        },
                        window,
                        cx,
                    )
                });
            },
        );
    }

    fn download(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (site, gid, token) = (self.site, self.gid, self.token.clone());
        self.write(
            tr("已加入下载队列，可在「下载队列」查看进度。"),
            move |backend| async move {
                backend
                    .library(move |service| service.enqueue(site, gid, &token))
                    .await
            },
            |_, _, _, _| {},
            window,
            cx,
        );
    }

    fn read(&mut self, page: Option<u32>, cx: &mut Context<Self>) {
        if let Some(detail) = &self.detail {
            cx.emit(Event::Read(Book::online(self.site, detail), page));
        }
    }

    fn newer(
        &self,
        detail: &GalleryDetail,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let version = detail.newer_versions.last()?.clone();
        Some(
            card(cx)
                .child(tr("这个画廊有更新的版本。"))
                .child(muted(version.title.clone(), cx))
                .child(
                    h_flex().child(
                        Button::new("open-newer")
                            .label(tr("打开新版本"))
                            .disabled(self.writing)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(Event::Open(version.clone()))
                            })),
                    ),
                ),
        )
    }

    fn summary(&self, detail: &GalleryDetail, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let images = self.app.read(cx).images.clone();
        let mut facts = vec![
            site_label(self.site).to_owned(),
            detail.category.clone(),
            trf!("{} 页", detail.page_count),
        ];
        facts.extend(detail.language.clone());
        facts.extend(detail.file_size.clone());
        facts.push(detail.posted_at.clone());
        facts.retain(|fact| !fact.is_empty());
        let mut opinion = trf!(
            "★ {}（{} 人）",
            format!("{:.2}", detail.rating_avg),
            detail.rating_count
        );
        if let Some(mine) = detail.rating_user {
            opinion.push_str(&trf!(" · 我的评分 {}", mine));
        }
        opinion.push_str(&trf!(" · {} 次收藏", detail.favorite_count));
        h_flex()
            .items_start()
            .gap_4()
            .child(cover(
                &images,
                ImageSource::Site(detail.cover_url.clone()),
                tr("封面"),
                px(220.),
                px(310.),
                cx,
            ))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(heading(detail.title.clone()))
                    .children(detail.title_jpn.clone().map(|title| muted(title, cx)))
                    .child(muted(facts.join(" · "), cx))
                    .child(muted(opinion, cx))
                    .children(detail.uploader.clone().map(|uploader| {
                        let query = format!("uploader:\"{uploader}\"");
                        h_flex().gap_1().child(muted(tr("上传者"), cx)).child(
                            Button::new("uploader")
                                .small()
                                .link()
                                .label(uploader)
                                .disabled(self.writing)
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(Event::Search(query.clone()))
                                })),
                        )
                    }))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("read")
                                    .primary()
                                    .icon(IconName::BookOpen)
                                    .label(tr("开始阅读"))
                                    .on_click(cx.listener(|this, _, _, cx| this.read(None, cx))),
                            )
                            .child(
                                Button::new("download")
                                    .icon(IconName::Download)
                                    .label(tr("下载到本地"))
                                    .disabled(self.writing)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| {
                                            this.download(window, cx)
                                        }),
                                    ),
                            ),
                    )
                    .children(detail.tags.iter().map(|(namespace, tags)| {
                        h_flex()
                            .items_start()
                            .gap_2()
                            .child(muted(namespace.clone(), cx).w(px(80.)).flex_none().pt_1())
                            .child(h_flex().flex_1().min_w_0().flex_wrap().gap_1().children(
                                tags.iter().map(|tag| {
                                    let query = tag_query(namespace, tag);
                                    let name = self.app.read(cx).tag_name(namespace, tag);
                                    Button::new(SharedString::from(format!("{namespace}:{tag}")))
                                        .small()
                                        .map(|button| match name {
                                            Some(name) => button.label(name).tooltip(tag.clone()),
                                            None => button.label(tag.clone()),
                                        })
                                        .disabled(self.writing)
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(Event::Search(query.clone()))
                                        }))
                                }),
                            ))
                    })),
            )
    }

    fn account(&self, detail: &GalleryDetail, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        if !self.app.read(cx).session.status.authenticated {
            return card(cx).child(muted(tr("登录后可以收藏、评分和评论。"), cx));
        }
        let current = match detail.favorite_slot {
            Some(slot) => trf!(
                "当前已收藏：{}",
                folder_name(&self.app.read(cx).favorite_names, slot)
            ),
            None => tr("当前未收藏").into(),
        };
        card(cx)
            .child(muted(current, cx))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .w(px(180.))
                            .child(Select::new(&self.folder).accessibility_label(tr("收藏分类"))),
                    )
                    .child(
                        div()
                            .w(px(260.))
                            .child(Input::new(&self.note).aria_label(tr("收藏备注"))),
                    )
                    .child(
                        Button::new("save-favorite")
                            .label(tr("保存站点收藏"))
                            .disabled(self.writing)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save_favorite(window, cx)),
                            ),
                    )
                    .when(detail.favorite_slot.is_some(), |this| {
                        this.child(
                            Button::new("remove-favorite")
                                .label(tr("移除站点收藏"))
                                .disabled(self.writing)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.remove_favorite(window, cx)
                                })),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .w(px(180.))
                            .child(Select::new(&self.rating).accessibility_label(tr("我的评分"))),
                    )
                    .child(
                        Button::new("submit-rating")
                            .label(tr("提交评分"))
                            .disabled(self.writing)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.submit_rating(window, cx)),
                            ),
                    ),
            )
    }

    fn thumbnails(
        &self,
        detail: &GalleryDetail,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let images = self.app.read(cx).images.clone();
        let (page, pages) = (detail.current_thumb_page, detail.total_thumb_pages.max(1));
        let step = |id: &'static str, target: Option<u32>, cx: &mut Context<Self>| {
            Button::new(id)
                .small()
                .label(id)
                .disabled(target.is_none() || self.loading.is_some())
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(target) = target {
                        this.load(target, window, cx);
                    }
                }))
        };
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(heading(tr("预览")))
                    .child(step(tr("前一组预览"), page.checked_sub(1), cx))
                    .child(step(
                        tr("后一组预览"),
                        Some(page + 1).filter(|next| *next < pages),
                        cx,
                    ))
                    .child(muted(format!("{} / {pages}", page + 1), cx)),
            )
            .child(h_flex().items_start().flex_wrap().gap_3().children(
                detail.thumbnails.iter().map(|thumb| {
                    let number = thumb.page_number;
                    v_flex()
                        .id(("thumb", number as u64))
                        .role(Role::Button)
                        .aria_label(trf!("从第 {} 页开始阅读", number))
                        .tab_index(0)
                        .items_center()
                        .cursor_pointer()
                        .hover(|style| style.opacity(0.8))
                        .on_click(cx.listener(move |this, _, _, cx| this.read(Some(number), cx)))
                        .child(sprite(&images, thumb, cx))
                        .child(muted(number.to_string(), cx))
                        .test_support()
                }),
            ))
    }

    fn comments(&self, detail: &GalleryDetail, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let signed_in = self.app.read(cx).session.status.authenticated;
        v_flex()
            .gap_2()
            .child(heading(tr("评论")))
            .when(detail.comments.is_empty(), |this| {
                this.child(muted(tr("还没有评论。"), cx))
            })
            .children(detail.comments.iter().map(|comment| {
                let mut head = format!("{} · {}", comment.author, comment.posted_at);
                if comment.is_uploader {
                    head.push_str(tr(" · 上传者"));
                }
                if let Some(score) = &comment.score {
                    head.push_str(&format!(" · {score}"));
                }
                card(cx)
                    .id(("comment", comment.id))
                    .role(Role::Article)
                    .aria_label(comment.plain_text.clone())
                    .child(muted(head, cx))
                    .child(div().child(comment.plain_text.clone()))
                    .test_support()
            }))
            .when(signed_in, |this| {
                this.child(
                    div().h(px(96.)).child(
                        Textarea::new(&self.comment)
                            .h(relative(1.))
                            .aria_label(tr("发表评论")),
                    ),
                )
                .child(
                    h_flex().child(
                        Button::new("post-comment")
                            .label(tr("发布评论"))
                            .disabled(self.writing)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.post_comment(window, cx)),
                            ),
                    ),
                )
            })
    }
}

fn stars(half: u8) -> String {
    trf!("{} 星", f32::from(half) / 2.)
}

impl Render for DetailView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = self.detail.as_ref().map(|detail| {
            v_flex()
                .gap_5()
                .children(self.newer(detail, cx))
                .child(self.summary(detail, cx))
                .child(self.account(detail, cx))
                .child(self.thumbnails(detail, cx))
                .child(self.comments(detail, cx))
        });
        v_flex()
            .size_full()
            .child(
                v_flex()
                    .px_5()
                    .pt_5()
                    .pb_2()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("back")
                                    .ghost()
                                    .icon(IconName::ArrowLeft)
                                    .label(tr("返回列表"))
                                    .disabled(self.writing)
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Back))),
                            )
                            .child(
                                Button::new("reload")
                                    .ghost()
                                    .icon(IconName::RefreshCw)
                                    .label(tr("刷新"))
                                    .disabled(self.loading.is_some())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let page = this
                                            .detail
                                            .as_ref()
                                            .map_or(0, |detail| detail.current_thumb_page);
                                        this.load(page, window, cx)
                                    })),
                            )
                            .when(self.loading.is_some(), |this| {
                                this.child(busy(tr("正在读取…")))
                            })
                            .when(self.writing, |this| this.child(busy(tr("正在提交…")))),
                    )
                    .children(
                        self.failure
                            .as_ref()
                            .map(|failure| failure_box(failure, cx)),
                    )
                    .children(self.notice.clone().map(|notice| notice_box(notice, cx))),
            )
            .child(
                div().flex_1().min_h_0().child(
                    v_flex()
                        .size_full()
                        .px_5()
                        .pb_5()
                        .overflow_y_scrollbar()
                        .when(body.is_none(), |this| {
                            this.child(heading(self.title.clone()))
                        })
                        .children(body),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::stars;

    #[test]
    fn ratings_are_shown_in_stars() {
        assert_eq!(stars(9), "4.5 星");
        assert_eq!(stars(10), "5 星");
    }
}
