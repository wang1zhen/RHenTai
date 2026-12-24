use super::{AppState, busy, card, confirm, failure_box, heading, muted, site_label, warning_box};
use crate::failure::Failure;
use crate::i18n::{tr, trf};
use gpui_kit::component::{button::*, progress::Progress, scroll::ScrollableElement, *};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rhentai_core::library::download::{LibraryService, LibraryStatus, TaskView};
use rhentai_core::site::SiteError;
use std::time::Duration;

pub struct DownloadsView {
    app: Entity<AppState>,
    tasks: Option<Vec<TaskView>>,
    status: Option<LibraryStatus>,
    failure: Option<Failure>,
    action_failure: Option<Failure>,
    polling: Option<Task<()>>,
}

fn state_label(state: &str) -> &'static str {
    match state {
        "queued" => tr("排队中"),
        "scanning" => tr("正在读取页列表"),
        "downloading" => tr("下载中"),
        "paused" => tr("已暂停"),
        "failed" => tr("失败"),
        "finalizing" => tr("正在入库"),
        "pausing" => tr("正在暂停"),
        "canceling" => tr("正在取消"),
        "blocked" => tr("取消受阻，可重试"),
        "stopping" => tr("正在停止"),
        _ => tr("未知状态"),
    }
}

/// Reasons the core records with a task or the library, in the user's language.
pub fn reason(text: &str) -> String {
    if let Some((page, rest)) = text
        .strip_prefix("Page ")
        .and_then(|rest| rest.split_once(": "))
    {
        return trf!("第 {} 页：{}", page, reason(rest));
    }
    // The error code in front is for logs.
    let text = match text.split_once(": ") {
        Some((code, rest)) if code.bytes().all(|b| b.is_ascii_alphanumeric()) => rest,
        _ => text,
    };
    match text {
        "Paused by user" => tr("已手动暂停。"),
        "A local file operation could not complete; files were preserved. Retry after resolving the disk or permission error" => {
            tr("有文件操作没有完成，文件已保留。请先解决磁盘或权限问题再重试。")
        }
        "Session changed; continue explicitly after checking the account" => {
            tr("账号已变更，请确认后继续。")
        }
        "Application stopped; continue explicitly" => tr("应用上次已关闭，点「继续」恢复下载。"),
        "Download stopped; continue explicitly" => tr("下载已停止，点「继续」恢复。"),
        "Download did not finish; retry explicitly" => tr("下载没有完成，请重试。"),
        "Download paused; check login, site restrictions or disk access" => {
            tr("下载已暂停，请检查登录状态、站点限制或磁盘。")
        }
        "Page could not be downloaded or verified; retry explicitly" => {
            tr("有页面无法下载或校验，请重试。")
        }
        "Local finalization failed; retry explicitly"
        | "Local finalization was interrupted; retry to recover" => tr("入库没有完成，请重试。"),
        "Local finalization could not complete; files were preserved. Retry after resolving the disk error" => {
            tr("入库没有完成，文件已保留。请先解决磁盘问题再重试。")
        }
        "Download state could not be read or saved. Downloads are stopped; fix library storage and restart the app" => {
            tr("下载状态无法读写，下载已停止。请检查书库所在磁盘后重启应用。")
        }
        "Library recovery was incomplete; affected files were preserved. Retry or cancel the affected task" => {
            tr("部分任务没有恢复成功，文件已保留。请重试或取消对应任务。")
        }
        "Unindexed gallery directories were preserved; they were not imported or deleted" => {
            tr("书库中有未登记的画廊目录，已原样保留，没有导入或删除。")
        }
        other => other,
    }
    .into()
}

impl DownloadsView {
    pub fn new(app: Entity<AppState>, _: &mut Context<Self>) -> Self {
        Self {
            app,
            tasks: None,
            status: None,
            failure: None,
            action_failure: None,
            polling: None,
        }
    }

    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.polling = visible.then(|| {
            let backend = self.app.read(cx).backend.clone();
            cx.spawn(async move |this, cx| {
                loop {
                    let result = backend.downloads().await;
                    let updated = this.update(cx, |this, cx| {
                        match result {
                            Ok((tasks, status)) => {
                                this.tasks = Some(tasks);
                                this.status = Some(status);
                                this.failure = None;
                            }
                            Err(failure) => this.failure = Some(failure),
                        }
                        cx.notify();
                    });
                    if updated.is_err() {
                        return;
                    }
                    cx.background_executor().timer(Duration::from_secs(1)).await;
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

    fn row(&self, task: &TaskView, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let button = |name: &'static str, label: &'static str| {
            Button::new(SharedString::from(format!("{name}-{}", task.id)))
                .label(label)
                .accessibility_label(trf!("{}：{}", label, task.title))
        };
        let state = task.state.as_str();
        let id = task.id.clone();
        // An error next to this state means that adding the book failed and waits for a retry.
        let resumable =
            matches!(state, "paused" | "failed") || (state == "finalizing" && task.error.is_some());
        let percent = if task.page_count == 0 {
            0.
        } else {
            task.verified_pages as f32 * 100. / task.page_count as f32
        };
        card(cx)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(task.title.clone()),
                    )
                    .child(muted(
                        format!("{} · {}", site_label(task.site), state_label(state)),
                        cx,
                    )),
            )
            .child(
                Progress::new(SharedString::from(format!("progress-{}", task.id))).value(percent),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        muted(trf!("{} / {} 页", task.verified_pages, task.page_count), cx)
                            .flex_1(),
                    )
                    .when(
                        matches!(state, "queued" | "scanning" | "downloading"),
                        |this| {
                            let id = id.clone();
                            this.child(button("pause", tr("暂停")).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let id = id.clone();
                                    this.act(move |service| service.pause(&id), cx);
                                },
                            )))
                        },
                    )
                    .when(resumable, |this| {
                        let id = id.clone();
                        let label = match state {
                            "paused" => tr("继续"),
                            "finalizing" => tr("重试入库"),
                            _ => tr("重试"),
                        };
                        this.child(button("resume", label).primary().on_click(cx.listener(
                            move |this, _, _, cx| {
                                let id = id.clone();
                                this.act(move |service| service.resume(&id), cx);
                            },
                        )))
                    })
                    .when(state == "canceling", |this| {
                        let id = id.clone();
                        this.child(button("clean", tr("重试清理")).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let id = id.clone();
                                this.act(move |service| service.cancel(&id), cx);
                            },
                        )))
                    })
                    .when(
                        matches!(
                            state,
                            "queued" | "scanning" | "downloading" | "paused" | "failed" | "blocked"
                        ),
                        |this| {
                            let view = cx.entity();
                            this.child(button("cancel", tr("取消下载")).on_click(
                                move |_, window, cx| {
                                    let (view, id) = (view.clone(), id.clone());
                                    confirm(
                                        window,
                                        cx,
                                        tr("取消下载"),
                                        tr("将删除这个任务已下载的页面，无法恢复。"),
                                        tr("取消并删除"),
                                        true,
                                        move |_, cx| {
                                            let id = id.clone();
                                            view.update(cx, |this, cx| {
                                                this.act(move |service| service.cancel(&id), cx)
                                            });
                                        },
                                    );
                                },
                            ))
                        },
                    ),
            )
            .when_some(task.error.as_deref(), |this, error| {
                this.child(muted(reason(error), cx))
            })
    }
}

impl Render for DownloadsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = self
            .tasks
            .iter()
            .flatten()
            .map(|task| self.row(task, cx).into_any_element())
            .collect();
        let empty = self.tasks.as_ref().is_some_and(Vec::is_empty);
        v_flex()
            .size_full()
            .p_5()
            .gap_3()
            .overflow_y_scrollbar()
            .child(heading(tr("下载队列")))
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
            .children(
                self.status
                    .as_ref()
                    .and_then(|status| status.warning.as_deref())
                    .map(|text| warning_box(reason(text), cx)),
            )
            .when(self.tasks.is_none() && self.failure.is_none(), |this| {
                this.child(busy(tr("正在读取…")))
            })
            .when(empty, |this| {
                this.child(muted(
                    tr("没有下载任务。在画廊详情页点「下载到本地」即可加入；完成后会出现在本地书库。"),
                    cx,
                ))
            })
            .children(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::reason;

    #[test]
    fn recorded_reasons_are_translated_with_their_prefixes() {
        let text =
            "Page 3: NetworkError: Page could not be downloaded or verified; retry explicitly";
        assert_eq!(reason(text), "第 3 页：有页面无法下载或校验，请重试。");
        let text = "AuthRequired: Download paused; check login, site restrictions or disk access";
        assert!(reason(text).starts_with("下载已暂停"));
        assert_eq!(reason("Paused by user"), "已手动暂停。");
    }
}
