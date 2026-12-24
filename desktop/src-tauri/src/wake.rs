use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use tauri::{AppHandle, Wry};
use tokio::sync::mpsc;

use crate::sessions::{self, Sessions};

const AWAKE_POLL: Duration = Duration::from_secs(30);
/// Backstop while asleep: the watcher wakes the tray sooner when it runs, so this only
/// bounds how long a missed folder change can leave the server down. 30s, not 5 minutes:
/// a session opened while asleep used to wait the whole backstop before the popover had data.
const ASLEEP_POLL: Duration = Duration::from_secs(30);
/// A session start writes its file in a few steps; one check after they settle is enough.
const SETTLE: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Awake,
    Asleep,
}

static AWAKE: AtomicBool = AtomicBool::new(false);

fn is_awake() -> bool {
    AWAKE.load(Ordering::Relaxed)
}

/// Unknown keeps the current mode, so a failed check never makes the icon flicker.
/// The very first check falls back to awake, which is how the tray always started.
fn next_mode(current: Option<Mode>, sessions: Sessions) -> Mode {
    match sessions {
        Sessions::Open(_) => Mode::Awake,
        Sessions::NoneOpen => Mode::Asleep,
        Sessions::Unknown => current.unwrap_or(Mode::Awake),
    }
}

/// Only a check that found open sessions gives a number: an unsure check shows none
/// rather than a count left over from an earlier check.
fn shown_count(sessions: Sessions) -> Option<usize> {
    match sessions {
        Sessions::Open(count) => Some(count),
        Sessions::NoneOpen => Some(0),
        Sessions::Unknown => None,
    }
}

/// Without a running watcher nothing would wake the tray early, so it polls as if awake.
fn poll_interval(mode: Mode, watching: bool) -> Duration {
    match mode {
        Mode::Asleep if watching => ASLEEP_POLL,
        _ => AWAKE_POLL,
    }
}

/// Wake while a Claude Code session is open and sleep while none is: the session folder is
/// watched for changes, with a slow poll as a backstop.
pub fn start(app: &AppHandle<Wry>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { run(app).await });
}

async fn run(app: AppHandle<Wry>) {
    let (changed, mut changes) = mpsc::channel(1);
    let mut watch = FolderWatch::new(changed);
    let mut mode = None;
    loop {
        watch.follow_sessions_folder();
        let sessions = check_sessions().await;
        let next = next_mode(mode, sessions);
        switch(&app, mode, next, shown_count(sessions)).await;
        mode = Some(next);
        let backstop = poll_interval(next, watch.is_running());
        wait_for_change(&mut changes, backstop).await;
    }
}

async fn check_sessions() -> Sessions {
    tokio::task::spawn_blocking(sessions::check_sessions)
        .await
        .unwrap_or(Sessions::Unknown)
}

async fn switch(app: &AppHandle<Wry>, current: Option<Mode>, next: Mode, count: Option<usize>) {
    crate::tray::show_mode(app, next == Mode::Awake, count);
    if current == Some(next) {
        return;
    }
    match next {
        Mode::Awake => wake_up(app).await,
        Mode::Asleep => go_to_sleep().await,
    }
}

async fn wake_up(app: &AppHandle<Wry>) {
    log::info!("A Claude Code session is open; waking up");
    AWAKE.store(true, Ordering::Relaxed);
    crate::server::set_health_checks(true);
    start_dashboard(app).await;
}

fn enter_sleep() {
    AWAKE.store(false, Ordering::Relaxed);
    crate::server::set_health_checks(false);
}

/// The mode flips under the server's start lock: a click after this sees the tray asleep and
/// starts the server once the stop is done, so sleep never stops a server a click started.
async fn go_to_sleep() {
    log::info!("No Claude Code session is open; going to sleep");
    crate::server::stop_for_sleep(enter_sleep).await;
}

async fn start_dashboard(app: &AppHandle<Wry>) {
    if let Err(error) = crate::server::start_dashboard_server(app).await {
        log::error!("Failed to start dashboard server: {}", error);
        crate::tray::show_startup_error(app, &error.to_string());
    }
}

/// Start the dashboard while asleep, because the user is about to look at it.
/// It still stays off when the user stopped it on purpose.
///
/// Also when awake but the server is not answering: a click used to do nothing in that
/// state, leaving the popover on "Server down" until the health monitor's next round.
pub async fn dashboard_on_demand(app: &AppHandle<Wry>) {
    if !is_awake() || !crate::server::check_server_health().await.unwrap_or(false) {
        start_dashboard(app).await;
    }
}

pub fn spawn_dashboard_on_demand(app: &AppHandle<Wry>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { dashboard_on_demand(&app).await });
}

async fn wait_for_change(changes: &mut mpsc::Receiver<()>, backstop: Duration) {
    tokio::select! {
        _ = changes.recv() => settle(changes).await,
        _ = tokio::time::sleep(backstop) => {}
    }
}

async fn settle(changes: &mut mpsc::Receiver<()>) {
    tokio::time::sleep(SETTLE).await;
    while changes.try_recv().is_ok() {}
}

/// The session folder when it exists, else `~/.claude` until the folder appears, else nothing.
/// Claude's folders are never created here.
fn watch_target(
    sessions: Option<PathBuf>,
    claude: Option<PathBuf>,
    is_dir: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    [sessions, claude]
        .into_iter()
        .flatten()
        .find(|dir| is_dir(dir))
}

/// A folder and when it was created, so a folder deleted and made again is told apart.
#[derive(Clone, Debug, PartialEq)]
struct FolderKey {
    path: PathBuf,
    created: Option<SystemTime>,
}

fn folder_key(path: PathBuf) -> FolderKey {
    let created = std::fs::metadata(&path).and_then(|m| m.created()).ok();
    FolderKey { path, created }
}

fn needs_rebuild(current: Option<&FolderKey>, failed: bool, target: Option<&FolderKey>) -> bool {
    failed || current != target
}

/// While `~/.claude` is watched, only a change to its `sessions` folder matters.
fn is_sessions_change(paths: &[PathBuf], watching_sessions: bool) -> bool {
    let sessions = Path::new(".claude").join("sessions");
    watching_sessions
        || paths
            .iter()
            .any(|path| path.ancestors().any(|dir| dir.ends_with(&sessions)))
}

struct Watched {
    key: FolderKey,
    failed: Arc<AtomicBool>,
    _watcher: RecommendedWatcher,
}

struct FolderWatch {
    changed: mpsc::Sender<()>,
    watched: Option<Watched>,
}

impl FolderWatch {
    fn new(changed: mpsc::Sender<()>) -> Self {
        Self {
            changed,
            watched: None,
        }
    }

    fn has_failed(&self) -> bool {
        self.watched
            .as_ref()
            .is_some_and(|w| w.failed.load(Ordering::Relaxed))
    }

    fn is_running(&self) -> bool {
        self.watched.is_some() && !self.has_failed()
    }

    fn follow_sessions_folder(&mut self) {
        let target = watch_target(
            sessions::sessions_dir(),
            sessions::claude_dir(),
            Path::is_dir,
        )
        .map(folder_key);
        let current = self.watched.as_ref().map(|w| &w.key);
        if !needs_rebuild(current, self.has_failed(), target.as_ref()) {
            return;
        }
        self.watched = None;
        self.watched = target.and_then(|key| self.watch(key));
    }

    fn watch(&self, key: FolderKey) -> Option<Watched> {
        let failed = Arc::new(AtomicBool::new(false));
        let handler = event_handler(
            self.changed.clone(),
            Arc::clone(&failed),
            key.path.ends_with("sessions"),
        );
        let mut watcher = notify::recommended_watcher(handler)
            .map_err(|error| log::warn!("Could not watch for sessions: {}", error))
            .ok()?;
        watcher
            .watch(&key.path, RecursiveMode::NonRecursive)
            .map_err(|error| log::warn!("Could not watch {}: {}", key.path.display(), error))
            .ok()?;
        Some(Watched {
            key,
            failed,
            _watcher: watcher,
        })
    }
}

fn event_handler(
    changed: mpsc::Sender<()>,
    failed: Arc<AtomicBool>,
    watching_sessions: bool,
) -> impl Fn(notify::Result<notify::Event>) + Send + 'static {
    move |event| {
        let relevant = match event {
            Ok(event) => is_sessions_change(&event.paths, watching_sessions),
            Err(_) => {
                failed.store(true, Ordering::Relaxed);
                true
            }
        };
        if relevant {
            let _ = changed.try_send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_open_session_wakes_and_none_open_sleeps() {
        assert_eq!(
            next_mode(Some(Mode::Asleep), Sessions::Open(1)),
            Mode::Awake
        );
        assert_eq!(
            next_mode(Some(Mode::Awake), Sessions::NoneOpen),
            Mode::Asleep
        );
        assert_eq!(next_mode(None, Sessions::NoneOpen), Mode::Asleep);
        assert_eq!(next_mode(None, Sessions::Open(1)), Mode::Awake);
    }

    #[test]
    fn unknown_keeps_the_last_mode() {
        assert_eq!(
            next_mode(Some(Mode::Asleep), Sessions::Unknown),
            Mode::Asleep
        );
        assert_eq!(next_mode(Some(Mode::Awake), Sessions::Unknown), Mode::Awake);
    }

    #[test]
    fn the_count_is_the_number_of_open_sessions() {
        assert_eq!(shown_count(Sessions::Open(3)), Some(3));
        assert_eq!(shown_count(Sessions::Open(1)), Some(1));
    }

    #[test]
    fn no_open_session_gives_a_count_of_zero() {
        assert_eq!(shown_count(Sessions::NoneOpen), Some(0));
    }

    #[test]
    fn an_unsure_check_gives_no_count_instead_of_the_last_one() {
        assert_eq!(shown_count(Sessions::Unknown), None);
    }

    #[test]
    fn unknown_on_the_first_check_starts_awake() {
        assert_eq!(next_mode(None, Sessions::Unknown), Mode::Awake);
    }

    #[test]
    fn the_backstop_poll_is_slow_while_asleep() {
        assert_eq!(poll_interval(Mode::Awake, true), Duration::from_secs(30));
        assert_eq!(poll_interval(Mode::Asleep, true), Duration::from_secs(30));
    }

    #[test]
    fn without_a_watcher_the_poll_stays_fast_while_asleep() {
        assert_eq!(poll_interval(Mode::Asleep, false), Duration::from_secs(30));
    }

    fn key(path: &str, created_secs: u64) -> FolderKey {
        FolderKey {
            path: PathBuf::from(path),
            created: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(created_secs)),
        }
    }

    #[test]
    fn the_watcher_is_kept_while_the_same_folder_is_there() {
        let folder = key("/h/.claude/sessions", 1);
        assert!(!needs_rebuild(Some(&folder), false, Some(&folder)));
        assert!(!needs_rebuild(None, false, None));
    }

    #[test]
    fn the_watcher_is_rebuilt_when_missing_failed_moved_or_the_folder_was_recreated() {
        let folder = key("/h/.claude/sessions", 1);
        assert!(needs_rebuild(None, false, Some(&folder)));
        assert!(needs_rebuild(Some(&folder), true, Some(&folder)));
        assert!(needs_rebuild(
            Some(&key("/h/.claude", 1)),
            false,
            Some(&folder)
        ));
        assert!(needs_rebuild(
            Some(&key("/h/.claude/sessions", 2)),
            false,
            Some(&folder)
        ));
    }

    #[test]
    fn while_watching_the_claude_folder_only_session_changes_count() {
        let history = [PathBuf::from("/h/.claude/history.jsonl")];
        let sessions = [PathBuf::from("/h/.claude/sessions")];
        let file = [PathBuf::from("/h/.claude/sessions/1.json")];
        assert!(!is_sessions_change(&history, false));
        assert!(is_sessions_change(&sessions, false));
        assert!(is_sessions_change(&file, false));
        assert!(is_sessions_change(&history, true));
    }

    #[test]
    fn the_session_folder_is_watched_when_it_exists() {
        let sessions = PathBuf::from("/h/.claude/sessions");
        let claude = PathBuf::from("/h/.claude");
        let target = watch_target(Some(sessions.clone()), Some(claude), |_| true);
        assert_eq!(target, Some(sessions));
    }

    #[test]
    fn the_claude_folder_is_watched_until_the_session_folder_appears() {
        let sessions = PathBuf::from("/h/.claude/sessions");
        let claude = PathBuf::from("/h/.claude");
        let only_claude = |dir: &Path| dir == Path::new("/h/.claude");
        let target = watch_target(Some(sessions), Some(claude.clone()), only_claude);
        assert_eq!(target, Some(claude));
    }

    #[test]
    fn nothing_is_watched_without_a_claude_folder() {
        let target = watch_target(
            Some(PathBuf::from("/h/.claude/sessions")),
            Some(PathBuf::from("/h/.claude")),
            |_| false,
        );
        assert_eq!(target, None);
    }
}
