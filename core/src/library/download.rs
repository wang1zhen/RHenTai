use super::{invalid, DownloadTask, GalleryMetadata, LibraryStore, Result, TaskState};
use crate::site::{GalleryDetailRequest, GalleryPageRequest, SiteClient, SiteError, SiteKind};
use crate::ErrorCode;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{watch, Notify, Semaphore};
use tokio::task::JoinSet;

#[derive(Clone)]
enum Pending {
    None,
    Pause(String),
    Cancel,
}
struct Current {
    id: String,
    phase: &'static str,
    pending: Pending,
}
struct State {
    ready: bool,
    warning: Option<String>,
    current: Option<Current>,
    unindexed: usize,
    queue_pause: Option<String>,
    blocked_cleanup: HashSet<String>,
    blocked_finalize: HashSet<String>,
}
struct Shared {
    store: Arc<LibraryStore>,
    client: Arc<SiteClient>,
    state: Mutex<State>,
    notify: Notify,
    cancel: watch::Sender<u64>,
    activity: watch::Sender<u64>,
    decode: Arc<Semaphore>,
    closed: AtomicBool,
}

/// The actor owns no Arc<LibraryService>; dropping the service can always stop its independent shared actor.
pub struct LibraryService {
    shared: Arc<Shared>,
    actor: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[derive(Debug, Serialize)]
pub struct LibraryStatus {
    pub ready: bool,
    pub warning: Option<String>,
    pub busy: bool,
    pub pending_deletions: usize,
    pub unindexed_directories: usize,
}
#[derive(Debug, Serialize)]
pub struct TaskView {
    pub id: String,
    pub site: SiteKind,
    pub gid: u64,
    pub token: String,
    pub title: String,
    pub page_count: u32,
    pub verified_pages: u32,
    pub state: String,
    pub error: Option<String>,
}

impl LibraryService {
    /// Must be called inside the process's persistent Tokio runtime.
    pub fn open(root: &Path, client: Arc<SiteClient>) -> Result<Self> {
        let store = Arc::new(LibraryStore::open(root)?);
        let (cancel, _) = watch::channel(0);
        let (activity, _) = watch::channel(0);
        let shared = Arc::new(Shared {
            store,
            client,
            state: Mutex::new(State {
                ready: false,
                warning: None,
                current: None,
                unindexed: 0,
                queue_pause: None,
                blocked_cleanup: HashSet::new(),
                blocked_finalize: HashSet::new(),
            }),
            notify: Notify::new(),
            cancel,
            activity,
            decode: Arc::new(Semaphore::new(1)),
            closed: AtomicBool::new(false),
        });
        let actor = tokio::spawn(actor(Arc::clone(&shared)));
        Ok(Self {
            shared,
            actor: Mutex::new(Some(actor)),
        })
    }

    pub fn store(&self) -> &Arc<LibraryStore> {
        &self.shared.store
    }
    pub fn status(&self) -> Result<LibraryStatus> {
        self.storage_result((|| {
            let state = self
                .shared
                .state
                .lock()
                .map_err(|_| invalid("Download state lock failed"))?;
            Ok(LibraryStatus {
                ready: state.ready && !self.shared.closed.load(Ordering::SeqCst),
                warning: state.warning.clone().or_else(|| state.queue_pause.clone()),
                busy: state.current.is_some(),
                pending_deletions: self.shared.store.pending_deletions()?.len(),
                unindexed_directories: state.unindexed,
            })
        })())
    }
    pub fn can_switch(&self) -> Result<bool> {
        self.storage_result((|| {
            let state = self
                .shared
                .state
                .lock()
                .map_err(|_| invalid("Download state lock failed"))?;
            if self.is_closed() {
                let stopped = self
                    .actor
                    .lock()
                    .map_err(|_| invalid("Download worker lock failed"))?
                    .as_ref()
                    .is_none_or(|actor| actor.is_finished());
                return Ok(state.current.is_none() && stopped);
            }
            Ok(state.ready
                && !self.shared.closed.load(Ordering::SeqCst)
                && state.current.is_none()
                && self.shared.store.tasks()?.iter().all(|task| {
                    !task.cancel_requested
                        && (matches!(task.state, TaskState::Paused | TaskState::Failed)
                            || (task.state == TaskState::Finalizing
                                && state.blocked_finalize.contains(&task.id)))
                }))
        })())
    }
    pub fn tasks(&self) -> Result<Vec<TaskView>> {
        self.storage_result((|| {
            let state = self
                .shared
                .state
                .lock()
                .map_err(|_| invalid("Download state lock failed"))?;
            self.shared
                .store
                .tasks()?
                .into_iter()
                .map(|task| {
                    let current = state
                        .current
                        .as_ref()
                        .filter(|current| current.id == task.id);
                    let display_state = if task.cancel_requested {
                        "canceling".into()
                    } else if self.is_closed() {
                        if current.is_some() {
                            "stopping".into()
                        } else {
                            "blocked".into()
                        }
                    } else if let Some(current) = current {
                        match current.pending {
                            Pending::Pause(_) => "pausing".into(),
                            Pending::Cancel => "canceling".into(),
                            Pending::None => current.phase.into(),
                        }
                    } else {
                        task.state.as_str().into()
                    };
                    Ok(TaskView {
                        id: task.id,
                        site: task.site,
                        gid: task.gid,
                        token: task.token,
                        title: task.metadata.as_ref().map_or_else(
                            || format!("Gallery {}", task.gid),
                            |metadata| metadata.title.clone(),
                        ),
                        page_count: task
                            .metadata
                            .as_ref()
                            .map_or(0, |metadata| metadata.page_count),
                        verified_pages: task.verified_pages,
                        state: display_state,
                        error: task.error,
                    })
                })
                .collect()
        })())
    }
    pub fn enqueue(&self, site: SiteKind, gid: u64, token: &str) -> Result<String> {
        self.storage_result((|| {
            let state = self
                .shared
                .state
                .lock()
                .map_err(|_| invalid("Download state lock failed"))?;
            self.check_open()?;
            let id = self.shared.store.create_task(site, gid, token)?;
            if let Some(reason) = &state.queue_pause {
                if self.shared.store.tasks()?.iter().any(|task| {
                    task.id == id && task.state == TaskState::Queued && !task.cancel_requested
                }) {
                    self.shared
                        .store
                        .task_state(&id, TaskState::Paused, Some(reason))?;
                }
            }
            self.shared.notify.notify_one();
            Ok(id)
        })())
    }
    pub fn resume(&self, id: &str) -> Result<()> {
        self.storage_result((|| {
            let mut state = self
                .shared
                .state
                .lock()
                .map_err(|_| invalid("Download state lock failed"))?;
            if self.shared.closed.load(Ordering::SeqCst)
                || state
                    .current
                    .as_ref()
                    .is_some_and(|current| current.id == id)
            {
                return Err(invalid("Download is still running or stopping"));
            }
            let task = self
                .shared
                .store
                .tasks()?
                .into_iter()
                .find(|task| task.id == id)
                .ok_or_else(|| invalid("Download task does not exist"))?;
            if task.cancel_requested {
                return Err(invalid("Download cancellation is pending"));
            }
            if task.state == TaskState::Finalizing {
                state.blocked_finalize.remove(id);
            } else {
                self.shared.store.task_state(id, TaskState::Queued, None)?;
            }
            state.queue_pause = None;
            self.shared.notify.notify_one();
            Ok(())
        })())
    }
    pub fn pause(&self, id: &str) -> Result<()> {
        self.storage_result((|| {
        let mut state = self
            .shared
            .state
            .lock()
            .map_err(|_| invalid("Download state lock failed"))?;
        let task = self
            .shared
            .store
            .tasks()?
            .into_iter()
            .find(|task| task.id == id)
            .ok_or_else(|| invalid("Download task does not exist"))?;
        if task.cancel_requested || task.state == TaskState::Finalizing {
            return Err(invalid("Task is finalizing or canceling; its committed file location cannot be changed by pause"));
        }
        if state
            .current
            .as_ref()
            .is_some_and(|current| current.id == id && current.phase == "finalizing")
        {
            return Err(invalid(
                "Finalization is already committing locally; wait for completion",
            ));
        }
        if let Some(current) = state.current.as_mut().filter(|current| current.id == id) {
            current.pending = Pending::Pause("Paused by user".into());
            interrupt(&self.shared);
        }
        self.shared
            .store
            .task_state(id, TaskState::Paused, Some("Paused by user"))?;
        self.shared.notify.notify_one();
        Ok(())
        })())
    }
    pub fn cancel(&self, id: &str) -> Result<()> {
        self.storage_result((|| {
            let mut state = self
                .shared
                .state
                .lock()
                .map_err(|_| invalid("Download state lock failed"))?;
            if state
                .current
                .as_ref()
                .is_some_and(|current| current.id == id && current.phase == "finalizing")
            {
                return Err(invalid(
                    "Finalization is already committing; remove the completed book afterwards",
                ));
            }
            self.shared.store.request_cancel(id)?;
            if let Some(current) = state.current.as_mut().filter(|current| current.id == id) {
                current.pending = Pending::Cancel;
                interrupt(&self.shared);
            }
            state.blocked_cleanup.remove(id);
            self.shared.notify.notify_one();
            Ok(())
        })())
    }
    pub fn remove_book(&self, id: &str) -> Result<()> {
        self.storage_result((|| {
            let mut state = self
                .shared
                .state
                .lock()
                .map_err(|_| invalid("Download state lock failed"))?;
            self.shared.store.request_remove_book(id)?;
            state.blocked_cleanup.remove(id);
            self.shared.notify.notify_one();
            Ok(())
        })())
    }

    /// Used before changing credentials. No new network work may outlive this acknowledgment.
    pub async fn pause_for_session_change(&self) -> Result<()> {
        let mut activity = self.shared.activity.subscribe();
        self.storage_result(
            self.pause_all("Session changed; continue explicitly after checking the account"),
        )?;
        loop {
            let network_active = self
                .shared
                .state
                .lock()
                .map_err(|_| invalid("Download state lock failed"))?
                .current
                .as_ref()
                .is_some_and(|current| {
                    current.phase != "finalizing" && current.phase != "canceling"
                });
            if !network_active {
                return Ok(());
            }
            if self.is_closed() {
                return Err(invalid(
                    "Download worker is unavailable; session pause could not be confirmed",
                ));
            }
            activity
                .changed()
                .await
                .map_err(|_| invalid("Download worker stopped unexpectedly"))?;
        }
    }

    fn pause_all(&self, reason: &str) -> Result<()> {
        let mut state = self
            .shared
            .state
            .lock()
            .map_err(|_| invalid("Download state lock failed"))?;
        interrupt(&self.shared);
        if let Some(current) = state
            .current
            .as_mut()
            .filter(|current| current.phase != "finalizing" && current.phase != "canceling")
        {
            if !matches!(current.pending, Pending::Cancel) {
                current.pending = Pending::Pause(reason.into());
            }
        }
        for task in self.shared.store.tasks()? {
            if task.state == TaskState::Queued && !task.cancel_requested {
                self.shared
                    .store
                    .task_state(&task.id, TaskState::Paused, Some(reason))?;
            }
        }
        self.shared.notify.notify_one();
        Ok(())
    }
    pub fn shutdown(&self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        interrupt(&self.shared);
        if self
            .pause_all("Application stopped; continue explicitly")
            .is_err()
        {
            if let Ok(mut state) = self.shared.state.lock() {
                database_failure(&self.shared, &mut state);
            }
        }
        self.shared.notify.notify_one();
    }
    pub async fn close(&self) -> Result<()> {
        self.shutdown();
        let actor = self
            .actor
            .lock()
            .map_err(|_| invalid("Download worker lock failed"))?
            .take();
        if let Some(actor) = actor {
            actor
                .await
                .map_err(|_| invalid("Download worker did not stop cleanly"))?;
        }
        self.shared.store.release();
        Ok(())
    }
    fn check_open(&self) -> Result<()> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(invalid("Library is shutting down"));
        }
        Ok(())
    }
    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::SeqCst)
    }
    pub fn storage_result<T>(&self, result: Result<T>) -> Result<T> {
        if let Err(error) = &result {
            if !self.is_closed() {
                if let Ok(mut state) = self.shared.state.lock() {
                    failure_policy(&self.shared, &mut state, error);
                }
            }
        }
        result
    }
}
impl Drop for LibraryService {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        interrupt(&self.shared);
        self.shared.notify.notify_one();
    }
}

fn interrupt(shared: &Shared) {
    shared
        .cancel
        .send_modify(|revision| *revision = revision.wrapping_add(1));
}
fn changed(shared: &Shared) {
    shared
        .activity
        .send_modify(|revision| *revision = revision.wrapping_add(1));
}

#[derive(Debug)]
enum JobError {
    Stopped,
    Site(SiteError),
    Page(u32, SiteError),
}
impl From<SiteError> for JobError {
    fn from(error: SiteError) -> Self {
        Self::Site(error)
    }
}
type JobResult<T> = std::result::Result<T, JobError>;

#[derive(Clone)]
struct RunGuard {
    cancel: watch::Receiver<u64>,
    revision: u64,
    client: Arc<SiteClient>,
    account: u64,
}
impl RunGuard {
    fn check(&self) -> JobResult<()> {
        if *self.cancel.borrow() != self.revision {
            return Err(JobError::Stopped);
        }
        if self.client.account_revision() != self.account {
            return Err(JobError::Site(SiteError::new(
                ErrorCode::AuthRequired,
                "Session changed during download",
            )));
        }
        Ok(())
    }
    async fn wait<T>(&self, future: impl Future<Output = Result<T>>) -> JobResult<T> {
        self.check()?;
        let mut cancel = self.cancel.clone();
        tokio::select! {
            biased;
            _ = cancel.changed() => Err(JobError::Stopped),
            value = future => { self.check()?; value.map_err(JobError::Site) }
        }
    }
}

enum Work {
    Cleanup(String),
    Finalize(DownloadTask),
    Download(DownloadTask, u64),
}

fn database_failure(shared: &Shared, state: &mut State) {
    state.warning = Some("Download state could not be read or saved. Downloads are stopped; fix library storage and restart the app".into());
    shared.closed.store(true, Ordering::SeqCst);
    interrupt(shared);
    shared.notify.notify_one();
}

fn persist_task_state(
    shared: &Shared,
    state: &mut State,
    id: &str,
    task_state: TaskState,
    reason: &str,
) {
    if shared
        .store
        .task_state(id, task_state, Some(reason))
        .is_err()
    {
        database_failure(shared, state);
    }
}

fn failure_policy(shared: &Shared, state: &mut State, error: &SiteError) {
    if error.code == ErrorCode::DatabaseError {
        database_failure(shared, state);
        return;
    }
    if shared.closed.load(Ordering::SeqCst) || !needs_attention(error.code) {
        return;
    }
    let reason = safe_error(error);
    state.queue_pause = Some(reason.clone());
    if let Some(current) = state
        .current
        .as_mut()
        .filter(|current| current.phase != "finalizing" && current.phase != "canceling")
    {
        if !matches!(current.pending, Pending::Cancel) {
            current.pending = Pending::Pause(reason.clone());
        }
        interrupt(shared);
    }
    let queued = match shared.store.tasks() {
        Ok(tasks) => tasks,
        Err(_) => {
            database_failure(shared, state);
            return;
        }
    };
    for task in queued {
        if shared.closed.load(Ordering::SeqCst) {
            break;
        }
        if task.state == TaskState::Queued && !task.cancel_requested {
            persist_task_state(shared, state, &task.id, TaskState::Paused, &reason);
        }
    }
}

fn job_error(error: &JobError) -> Option<&SiteError> {
    match error {
        JobError::Site(error) | JobError::Page(_, error) => Some(error),
        JobError::Stopped => None,
    }
}

fn failure_priority(error: &JobError) -> u8 {
    match job_error(error) {
        Some(error) if error.code == ErrorCode::DatabaseError => 3,
        Some(error) if needs_attention(error.code) => 2,
        Some(_) => 1,
        None => 0,
    }
}

fn retain_failure(current: &mut Option<JobError>, incoming: JobError) -> bool {
    if current
        .as_ref()
        .is_none_or(|previous| failure_priority(&incoming) > failure_priority(previous))
    {
        *current = Some(incoming);
        true
    } else {
        false
    }
}

struct ActorExit(Arc<Shared>);
impl Drop for ActorExit {
    fn drop(&mut self) {
        if !self.0.closed.swap(true, Ordering::SeqCst) {
            if let Ok(mut state) = self.0.state.try_lock() {
                state.warning = Some(
                    "Download worker stopped unexpectedly. Restart the app before continuing"
                        .into(),
                );
            }
        }
        interrupt(&self.0);
        changed(&self.0);
    }
}

async fn actor(shared: Arc<Shared>) {
    let _exit = ActorExit(Arc::clone(&shared));
    let store = Arc::clone(&shared.store);
    let recovered = tokio::task::spawn_blocking(move || {
        let result = store.recover_finalizing();
        (result, store.unindexed_count())
    })
    .await;
    if let Ok(mut state) = shared.state.lock() {
        if !matches!(recovered, Ok((Ok(()), Ok(_)))) {
            state.warning = Some("Library recovery was incomplete; affected files were preserved. Retry or cancel the affected task".into());
        }
        if let Ok((recovery, count)) = &recovered {
            for error in [recovery.as_ref().err(), count.as_ref().err()]
                .into_iter()
                .flatten()
            {
                failure_policy(&shared, &mut state, error);
            }
        }
        if let Ok((_, Ok(count))) = recovered {
            state.unindexed = count;
            if count > 0 && state.warning.is_none() {
                state.warning = Some("Unindexed gallery directories were preserved; they were not imported or deleted".into());
            }
        }
        if let Ok(tasks) = shared.store.tasks() {
            for task in tasks {
                if task.state == TaskState::Finalizing {
                    state.blocked_finalize.insert(task.id);
                }
            }
        }
        state.ready = true;
    }
    changed(&shared);
    loop {
        let notified = shared.notify.notified();
        let work = {
            let Ok(mut state) = shared.state.lock() else {
                return;
            };
            if shared.closed.load(Ordering::SeqCst) {
                return;
            }
            let tasks = match shared.store.tasks() {
                Ok(tasks) => tasks,
                Err(_) => {
                    database_failure(&shared, &mut state);
                    Vec::new()
                }
            };
            let deletions = match shared.store.pending_deletions() {
                Ok(deletions) => deletions,
                Err(_) => {
                    database_failure(&shared, &mut state);
                    Vec::new()
                }
            };
            let work = if shared.closed.load(Ordering::SeqCst) {
                None
            } else {
                deletions
                    .into_iter()
                    .find(|(id, _)| !state.blocked_cleanup.contains(id))
                    .map(|(id, _)| Work::Cleanup(id))
                    .or_else(|| {
                        if state.queue_pause.is_some() {
                            return None;
                        }
                        tasks
                            .iter()
                            .find(|task| {
                                task.state == TaskState::Finalizing
                                    && !task.cancel_requested
                                    && !state.blocked_finalize.contains(&task.id)
                            })
                            .cloned()
                            .map(Work::Finalize)
                    })
                    .or_else(|| {
                        tasks
                            .into_iter()
                            .find(|task| task.state == TaskState::Queued && !task.cancel_requested)
                            .map(|task| Work::Download(task, *shared.cancel.borrow()))
                    })
            };
            if let Some(ref work) = work {
                let (id, phase) = match work {
                    Work::Cleanup(id) => (id, "canceling"),
                    Work::Finalize(task) => (&task.id, "finalizing"),
                    Work::Download(task, _) => (&task.id, "scanning"),
                };
                state.current = Some(Current {
                    id: id.clone(),
                    phase,
                    pending: Pending::None,
                });
            }
            work
        };
        let Some(work) = work else {
            if shared.closed.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
            continue;
        };
        changed(&shared);
        match work {
            Work::Cleanup(id) => {
                let store = Arc::clone(&shared.store);
                let cleanup_id = id.clone();
                let result =
                    tokio::task::spawn_blocking(move || store.recover_deletion(&cleanup_id)).await;
                if !matches!(result, Ok(Ok(()))) {
                    if let Ok(mut state) = shared.state.lock() {
                        state.blocked_cleanup.insert(id.clone());
                        state.warning = Some("A local file operation could not complete; files were preserved. Retry after resolving the disk or permission error".into());
                        match &result {
                            Ok(Err(error)) => failure_policy(&shared, &mut state, error),
                            Err(_) => database_failure(&shared, &mut state),
                            _ => {}
                        }
                    }
                }
            }
            Work::Finalize(task) => {
                let store = Arc::clone(&shared.store);
                let id = task.id.clone();
                let result =
                    tokio::task::spawn_blocking(move || store.recover_one_finalizing(&id)).await;
                if !matches!(result, Ok(Ok(()))) {
                    if let Ok(mut state) = shared.state.lock() {
                        state.blocked_finalize.insert(task.id.clone());
                        state.warning = Some("Local finalization could not complete; files were preserved. Retry after resolving the disk error".into());
                        if matches!(&result, Ok(Err(error)) if error.code != ErrorCode::DatabaseError)
                        {
                            persist_task_state(
                                &shared,
                                &mut state,
                                &task.id,
                                task.state,
                                "Local finalization failed; retry explicitly",
                            );
                        }
                        match &result {
                            Ok(Err(error)) => failure_policy(&shared, &mut state, error),
                            Err(_) => database_failure(&shared, &mut state),
                            _ => {}
                        }
                    }
                }
            }
            Work::Download(task, revision) => {
                let guard = RunGuard {
                    cancel: shared.cancel.subscribe(),
                    revision,
                    client: Arc::clone(&shared.client),
                    account: shared.client.account_revision(),
                };
                let outcome = download_gallery(Arc::clone(&shared), &task, guard).await;
                if let Ok(mut state) = shared.state.lock() {
                    let fault = outcome.as_ref().err().and_then(job_error).cloned();
                    if fault
                        .as_ref()
                        .is_some_and(|error| error.code == ErrorCode::DatabaseError)
                    {
                        failure_policy(&shared, &mut state, fault.as_ref().unwrap());
                    } else {
                        let pending = state
                            .current
                            .as_ref()
                            .map(|current| current.pending.clone())
                            .unwrap_or(Pending::None);
                        let tasks = match shared.store.tasks() {
                            Ok(tasks) => tasks,
                            Err(_) => {
                                database_failure(&shared, &mut state);
                                Vec::new()
                            }
                        };
                        let remaining = tasks.into_iter().find(|value| value.id == task.id);
                        if let Some(remaining) = remaining {
                            if remaining.state == TaskState::Finalizing {
                                state.blocked_finalize.insert(task.id.clone());
                                persist_task_state(
                                    &shared,
                                    &mut state,
                                    &task.id,
                                    TaskState::Finalizing,
                                    "Local finalization was interrupted; retry to recover",
                                );
                            } else if remaining.cancel_requested
                                || matches!(pending, Pending::Cancel)
                            {
                                // Keep the durable deletion intent; cleanup is selected before any subsequent network task.
                            } else {
                                let (task_state, message) = match (pending, outcome) {
                                    (Pending::Pause(reason), _) => (TaskState::Paused, reason),
                                    (_, Err(JobError::Site(error))) => (
                                        if needs_attention(error.code) {
                                            TaskState::Paused
                                        } else {
                                            TaskState::Failed
                                        },
                                        safe_error(&error),
                                    ),
                                    (_, Err(JobError::Page(page, error))) => (
                                        if needs_attention(error.code) {
                                            TaskState::Paused
                                        } else {
                                            TaskState::Failed
                                        },
                                        format!("Page {page}: {}", safe_error(&error)),
                                    ),
                                    (_, Err(JobError::Stopped)) => (
                                        TaskState::Paused,
                                        "Download stopped; continue explicitly".into(),
                                    ),
                                    _ => (
                                        TaskState::Failed,
                                        "Download did not finish; retry explicitly".into(),
                                    ),
                                };
                                persist_task_state(
                                    &shared, &mut state, &task.id, task_state, &message,
                                );
                            }
                        }
                        if let Some(error) = fault {
                            failure_policy(&shared, &mut state, &error);
                        }
                    }
                }
            }
        }
        if let Ok(mut state) = shared.state.lock() {
            state.current = None;
        }
        changed(&shared);
    }
}

async fn download_gallery(
    shared: Arc<Shared>,
    task: &DownloadTask,
    guard: RunGuard,
) -> JobResult<()> {
    shared
        .store
        .task_state(&task.id, TaskState::Scanning, None)?;
    let store = Arc::clone(&shared.store);
    let id = task.id.clone();
    tokio::task::spawn_blocking(move || store.recover_task_pages(&id))
        .await
        .map_err(|_| invalid("Download recovery worker failed"))??;
    guard.check()?;
    let first = guard
        .wait(shared.client.fetch_gallery_detail(GalleryDetailRequest {
            gid: task.gid,
            token: task.token.clone(),
            site: task.site,
            thumb_page: Some(0),
        }))
        .await?;
    if first.page_count == 0
        || first.page_count > 100_000
        || first.total_thumb_pages > first.page_count
    {
        return Err(invalid("Invalid gallery page count").into());
    }
    let metadata = GalleryMetadata::from_detail(task.site, &first);
    let mut tokens = BTreeMap::new();
    for thumb in first.thumbnails {
        tokens.insert(thumb.page_number, thumb.page_token);
    }
    for page in 1..first.total_thumb_pages.max(1) {
        let detail = guard
            .wait(shared.client.fetch_gallery_detail(GalleryDetailRequest {
                gid: task.gid,
                token: task.token.clone(),
                site: task.site,
                thumb_page: Some(page),
            }))
            .await?;
        if detail.page_count != metadata.page_count {
            return Err(invalid("Gallery changed during scan").into());
        }
        for thumb in detail.thumbnails {
            tokens.insert(thumb.page_number, thumb.page_token);
        }
    }
    guard.check()?;
    shared
        .store
        .register_pages(&task.id, &metadata, &tokens.into_iter().collect::<Vec<_>>())?;
    shared
        .store
        .task_state(&task.id, TaskState::Downloading, None)?;
    if let Ok(mut state) = shared.state.lock() {
        if let Some(current) = state.current.as_mut() {
            current.phase = "downloading";
        }
    }
    changed(&shared);
    let task = DownloadTask {
        metadata: Some(metadata),
        ..task.clone()
    };
    let pages = shared
        .store
        .pages(&task.id)?
        .into_iter()
        .filter(|page| page.verified.is_none())
        .collect::<Vec<_>>();
    let mut waiting = pages.into_iter();
    let mut jobs = JoinSet::new();
    for _ in 0..3 {
        if let Some(page) = waiting.next() {
            jobs.spawn(page_job(
                Arc::clone(&shared),
                task.clone(),
                page,
                guard.clone(),
            ));
        }
    }
    let mut failure = None;
    while let Some(result) = jobs.join_next().await {
        let result =
            result.unwrap_or_else(|_| Err(JobError::Site(invalid("Download page worker failed"))));
        if let Err(error) = result {
            if retain_failure(&mut failure, error) {
                interrupt(&shared);
            }
        } else if failure.is_none() {
            if let Some(page) = waiting.next() {
                jobs.spawn(page_job(
                    Arc::clone(&shared),
                    task.clone(),
                    page,
                    guard.clone(),
                ));
            }
        }
    }
    if let Some(error) = failure {
        return Err(error);
    }
    guard.check()?;
    {
        let mut state = shared
            .state
            .lock()
            .map_err(|_| invalid("Download state lock failed"))?;
        guard.check()?;
        if let Some(current) = state.current.as_mut() {
            current.phase = "finalizing";
        }
    }
    changed(&shared);
    let store = Arc::clone(&shared.store);
    let id = task.id.clone();
    tokio::task::spawn_blocking(move || store.finalize(&id))
        .await
        .map_err(|_| invalid("Finalization worker failed"))??;
    Ok(())
}

async fn page_job(
    shared: Arc<Shared>,
    task: DownloadTask,
    page: super::TaskPage,
    guard: RunGuard,
) -> JobResult<()> {
    let number = page.page;
    download_page(shared, task, page, guard)
        .await
        .map_err(|error| match error {
            JobError::Site(error) => JobError::Page(number, error),
            other => other,
        })
}

async fn download_page(
    shared: Arc<Shared>,
    task: DownloadTask,
    page: super::TaskPage,
    guard: RunGuard,
) -> JobResult<()> {
    let mut image_page = guard
        .wait(shared.client.fetch_image_page(GalleryPageRequest {
            gid: task.gid,
            page_token: page.token.clone(),
            page: page.page,
            site: task.site,
            reload_key: None,
        }))
        .await?;
    check_page_identity(&image_page, &task, page.page)?;
    let mut refreshed = false;
    for attempt in 0..3 {
        let bytes = match guard
            .wait(shared.client.fetch_download_bytes(&image_page.image_url))
            .await
        {
            Ok(bytes) => bytes,
            Err(JobError::Site(error))
                if error.code == ErrorCode::GalleryUnavailable && !refreshed && attempt < 2 =>
            {
                refreshed = true;
                image_page = guard
                    .wait(shared.client.fetch_image_page(GalleryPageRequest {
                        gid: task.gid,
                        page_token: page.token.clone(),
                        page: page.page,
                        site: task.site,
                        reload_key: image_page.reload_key.clone(),
                    }))
                    .await?;
                check_page_identity(&image_page, &task, page.page)?;
                continue;
            }
            Err(JobError::Site(error))
                if matches!(
                    error.code,
                    ErrorCode::NetworkError | ErrorCode::RequestTimeout
                ) && attempt < 2 =>
            {
                guard
                    .wait(async {
                        tokio::time::sleep(Duration::from_millis(100 * (attempt + 1))).await;
                        Ok(())
                    })
                    .await?;
                continue;
            }
            Err(error) => return Err(error),
        };
        let permit = guard
            .wait(async {
                Arc::clone(&shared.decode)
                    .acquire_owned()
                    .await
                    .map_err(|_| invalid("Image decoder stopped"))
            })
            .await?;
        guard.check()?;
        // Never abandon a blocking filesystem commit: pause/cancel acknowledges only after these jobs drain.
        let store = Arc::clone(&shared.store);
        let id = task.id.clone();
        let check = guard.clone();
        return tokio::task::spawn_blocking(move || {
            let _permit = permit;
            check.check()?;
            let verified = super::image::validate(&bytes)?;
            check.check()?;
            store.save_verified_page(
                &id,
                &super::BookPage {
                    page: page.page,
                    image: verified,
                },
                &bytes,
            )?;
            Ok(())
        })
        .await
        .map_err(|_| invalid("Image validation worker failed"))?;
    }
    Err(invalid("Image retries exhausted").into())
}

fn needs_attention(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::AuthRequired
            | ErrorCode::ExAccessDenied
            | ErrorCode::QuotaExceeded
            | ErrorCode::CaptchaRequired
            | ErrorCode::IpBanned
            | ErrorCode::RateLimited
            | ErrorCode::ContentWarning
            | ErrorCode::IoError
    )
}
fn check_page_identity(
    page: &crate::site::GalleryImagePage,
    task: &DownloadTask,
    expected: u32,
) -> Result<()> {
    if page.gid != task.gid
        || page.page_number != expected
        || task
            .metadata
            .as_ref()
            .is_none_or(|metadata| metadata.page_count != page.total_pages)
    {
        return Err(SiteError::new(
            ErrorCode::ParseError,
            "Image page does not match the requested gallery/page count",
        ));
    }
    Ok(())
}
fn safe_error(error: &SiteError) -> String {
    // Do not persist a raw remote URL, query, or server exception in download history.
    format!(
        "{:?}: {}",
        error.code,
        if needs_attention(error.code) {
            "Download paused; check login, site restrictions or disk access"
        } else {
            "Page could not be downloaded or verified; retry explicitly"
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_faults_are_not_hidden_by_cancelled_sibling_pages() {
        let mut failure = Some(JobError::Stopped);
        assert!(retain_failure(
            &mut failure,
            JobError::Page(2, SiteError::new(ErrorCode::IoError, "disk failure"))
        ));
        assert!(retain_failure(
            &mut failure,
            JobError::Page(1, SiteError::new(ErrorCode::DatabaseError, "commit failed"))
        ));
        assert!(!retain_failure(&mut failure, JobError::Stopped));
        assert!(!retain_failure(
            &mut failure,
            JobError::Site(SiteError::new(ErrorCode::NetworkError, "network failed"))
        ));
        assert!(matches!(
            failure,
            Some(JobError::Page(
                1,
                SiteError {
                    code: ErrorCode::DatabaseError,
                    ..
                }
            ))
        ));
    }
}
