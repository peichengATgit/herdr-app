//! Session-owned paths and environment. GUI windows may share a process, but
//! must never share mutable session state or change the process environment.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    ffi::{OsStr, OsString},
    marker::PhantomData,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex, OnceLock},
    thread::LocalKey,
};

#[derive(Debug)]
pub struct Session {
    id: u64,
    app_home: PathBuf,
    environment: BTreeMap<OsString, OsString>,
    core: Mutex<Option<PathBuf>>,
}

impl Session {
    /// Capture startup once; later windows supply their own explicit values.
    /// In particular, never use set_var when switching the active window.
    pub fn inherited() -> Self {
        let environment: BTreeMap<_, _> = std::env::vars_os().collect();
        let nonempty = |key: &str| {
            environment
                .get(OsStr::new(key))
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let app_home = nonempty("HERDR_APP_HOME").unwrap_or_else(|| {
            nonempty("XDG_CONFIG_HOME")
                .unwrap_or_else(|| home.join(".config"))
                .join("herdr-app")
        });
        Self::new(app_home, environment)
    }

    pub fn new(app_home: PathBuf, mut environment: BTreeMap<OsString, OsString>) -> Self {
        let app_home = resolve_home(&app_home);
        environment.insert("HERDR_APP_HOME".into(), app_home.as_os_str().to_owned());
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            app_home,
            environment,
            core: Mutex::new(None),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn environment(&self) -> BTreeMap<OsString, OsString> {
        self.environment.clone()
    }

    pub fn app_home(&self) -> &std::path::Path {
        &self.app_home
    }

    pub fn core(&self) -> PathBuf {
        self.core
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| PathBuf::from("hc"))
    }

    pub fn use_core(&self, core: PathBuf) {
        *self.core.lock().unwrap() = Some(core);
    }

    /// Commands get the owning session's captured environment, even when a
    /// worker runs after focus has moved to another window.
    pub fn configure(&self, command: &mut std::process::Command) {
        command.env_clear().envs(&self.environment);
        if let Some(core) = self.core.lock().unwrap().as_ref() {
            if let Some(parent) = core.parent() {
                let mut dirs = vec![parent.to_path_buf()];
                if let Some(path) = self.environment.get(OsStr::new("PATH")) {
                    dirs.extend(std::env::split_paths(path).filter(|p| p != parent));
                }
                if let Ok(path) = std::env::join_paths(dirs) {
                    command.env("PATH", path);
                }
            }
        }
    }

    /// A future can migrate between executor threads. Enter only for each poll
    /// and restore before yielding, rather than holding thread state over await.
    pub fn future<F: std::future::Future>(
        self: Arc<Self>,
        future: F,
    ) -> impl std::future::Future<Output = F::Output> {
        let mut future = Box::pin(future);
        std::future::poll_fn(move |cx| {
            let _session = self.enter();
            future.as_mut().poll(cx)
        })
    }

    pub fn enter(self: &Arc<Self>) -> Guard {
        remember(self);
        let previous = CURRENT.with(|slot| slot.replace(Some(self.clone())));
        Guard {
            previous,
            _main_thread: PhantomData,
        }
    }
}

pub fn resolve_home(path: &std::path::Path) -> PathBuf {
    path.canonicalize()
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Before startup (login PATH discovery), use the process environment without
/// constructing a context. Afterwards every read belongs to its selected owner.
pub fn active() -> Option<Arc<Session>> {
    CURRENT
        .with_borrow(Clone::clone)
        .or_else(|| STARTUP.get().cloned())
}
pub fn var_os(key: &str) -> Option<OsString> {
    match active() {
        Some(session) => session.environment.get(OsStr::new(key)).cloned(),
        None => std::env::var_os(key),
    }
}
pub fn var(key: &str) -> Result<String, std::env::VarError> {
    var_os(key)
        .ok_or(std::env::VarError::NotPresent)?
        .into_string()
        .map_err(std::env::VarError::NotUnicode)
}

static STARTUP: OnceLock<Arc<Session>> = OnceLock::new();
static SESSIONS: OnceLock<Mutex<HashMap<PathBuf, std::sync::Weak<Session>>>> = OnceLock::new();
fn remember(session: &Arc<Session>) {
    SESSIONS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(session.app_home.clone(), Arc::downgrade(session));
}
pub fn all() -> Vec<Arc<Session>> {
    SESSIONS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .values()
        .filter_map(std::sync::Weak::upgrade)
        .collect()
}
thread_local! { static CURRENT: RefCell<Option<Arc<Session>>> = const { RefCell::new(None) }; }

pub fn initialize(session: Arc<Session>) {
    remember(&session);
    STARTUP
        .set(session)
        .expect("session startup initialized twice");
}

pub fn current() -> Arc<Session> {
    CURRENT.with_borrow(|slot| slot.clone()).unwrap_or_else(|| {
        STARTUP
            .get_or_init(|| Arc::new(Session::inherited()))
            .clone()
    })
}

/// Not Send: a guard must restore the same thread it entered, including unwind.
pub struct Guard {
    previous: Option<Arc<Session>>,
    _main_thread: PhantomData<Rc<()>>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        CURRENT.with(|slot| *slot.borrow_mut() = self.previous.take());
    }
}

type Values<T> = RefCell<HashMap<PathBuf, Rc<T>>>;

/// Like LocalKey, but one value per session on each thread. Clone the Rc out
/// before calling user code so nested access (including another session) works.
pub struct Local<T: 'static> {
    values: fn() -> &'static LocalKey<Values<T>>,
    init: fn() -> T,
}

impl<T> Local<T> {
    pub const fn new(values: fn() -> &'static LocalKey<Values<T>>, init: fn() -> T) -> Self {
        Self { values, init }
    }
    pub fn remove_current(&self) {
        let key = current().app_home.clone();
        (self.values)().with(|map| {
            map.borrow_mut().remove(&key);
        });
    }
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let key = current().app_home.clone();
        // Initialization may itself read another session-local store.
        let existing = (self.values)().with(|map| map.borrow().get(&key).cloned());
        let value = existing.unwrap_or_else(|| {
            let value = Rc::new((self.init)());
            (self.values)().with(|map| map.borrow_mut().entry(key).or_insert(value).clone())
        });
        f(&value)
    }
}

impl<T> Local<RefCell<T>> {
    pub fn with_borrow<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.with(|v| f(&v.borrow()))
    }
    pub fn with_borrow_mut<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        self.with(|v| f(&mut v.borrow_mut()))
    }
}

/// Session-local counterpart of thread_local!, preserving the existing access
/// API so ownership can be audited independently of state consumers.
macro_rules! session_local {
    ($( $(#[$attr:meta])* $vis:vis static $name:ident: $ty:ty = $init:expr; )*) => {$ (
        $(#[$attr])*
        $vis static $name: $crate::session::Local<$ty> = $crate::session::Local::new(|| {
            std::thread_local! {
                static VALUES: std::cell::RefCell<std::collections::HashMap<std::path::PathBuf, std::rc::Rc<$ty>>> =
                    std::cell::RefCell::new(std::collections::HashMap::new());
            }
            &VALUES
        }, || $init);
    )*};
}
pub(crate) use session_local;

#[cfg(test)]
mod tests {
    use super::*;

    fn session(name: &str) -> Arc<Session> {
        Arc::new(Session::new(
            PathBuf::from(format!("/scratch/{name}")),
            BTreeMap::from([
                ("HC_SESSION".into(), name.into()),
                ("HERDR_HOME".into(), format!("/core/{name}").into()),
                ("TMPDIR".into(), "/tmp/herdr-user/".into()),
                ("PATH".into(), "/usr/bin:/bin".into()),
            ]),
        ))
    }

    session_local! { static STATE: RefCell<Vec<String>> = RefCell::new(Vec::new()); }

    #[test]
    fn nested_windows_restore_their_own_state() {
        let a = session("state-a");
        let b = session("state-b");
        let _a = a.enter();
        STATE.with_borrow_mut(|s| s.push("a".into()));
        STATE.with(|state_a| {
            let _b = b.enter();
            STATE.with_borrow_mut(|s| s.push("b".into()));
            assert_eq!(*state_a.borrow(), ["a"]);
            assert_eq!(current().app_home(), b.app_home());
        });
        assert_eq!(current().app_home(), a.app_home());
        STATE.with_borrow(|s| assert_eq!(s, &["a"]));
    }

    #[test]
    fn reopening_a_profile_resets_only_its_own_store() {
        let a = session("reset-a");
        let b = session("reset-b");
        let _a = a.enter();
        STATE.with_borrow_mut(|state| state.push("old a".into()));
        {
            let _b = b.enter();
            STATE.with_borrow_mut(|state| state.push("keep b".into()));
        }
        STATE.remove_current();
        STATE.with_borrow(|state| assert!(state.is_empty()));
        let _b = b.enter();
        STATE.with_borrow(|state| assert_eq!(state, &["keep b"]));
    }

    #[test]
    fn unwind_restores_the_previous_session() {
        let a = session("unwind-a");
        let b = session("unwind-b");
        let _a = a.enter();
        let _ = std::panic::catch_unwind(|| {
            let _b = b.enter();
            panic!("test unwind");
        });
        assert_eq!(current().app_home(), a.app_home());
    }

    #[test]
    fn a_future_keeps_its_session_when_polled_on_different_threads() {
        use std::task::{Context, Poll, Waker};
        let owner = session("future-owner");
        let expected = owner.app_home().to_path_buf();
        let result_path = expected.clone();
        let mut yielded = false;
        let mut future = Box::pin(owner.future(std::future::poll_fn(move |_| {
            assert_eq!(current().app_home(), expected);
            if !yielded {
                yielded = true;
                Poll::Pending
            } else {
                Poll::Ready(current().app_home().to_path_buf())
            }
        })));
        let (mut future, first) = std::thread::spawn(move || {
            let before = current().app_home().to_path_buf();
            let result = future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()));
            assert_eq!(current().app_home(), before);
            (future, result)
        })
        .join()
        .unwrap();
        assert!(first.is_pending());
        let second = std::thread::spawn(move || {
            let before = current().app_home().to_path_buf();
            let result = future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()));
            assert_eq!(current().app_home(), before);
            result
        })
        .join()
        .unwrap();
        assert_eq!(second, Poll::Ready(result_path));
    }

    #[test]
    #[cfg(unix)]
    fn worker_keeps_the_originating_session_after_focus_changes() {
        let a = session("worker-a");
        let b = session("worker-b");
        a.use_core(PathBuf::from("/core-a/bin/hc"));
        b.use_core(PathBuf::from("/core-b/bin/hc"));
        let _a = a.enter();
        let owner = current();
        let _b = b.enter();
        let result = std::thread::spawn(move || {
            let _owner = owner.enter();
            let mut command = std::process::Command::new("/usr/bin/env");
            current().configure(&mut command);
            String::from_utf8(command.output().unwrap().stdout).unwrap()
        })
        .join()
        .unwrap();
        assert!(result.contains("HC_SESSION=worker-a\n"));
        assert!(result.contains("HERDR_HOME=/core/worker-a\n"));
        assert!(result.contains("HERDR_APP_HOME=/scratch/worker-a\n"));
        assert!(result.contains("TMPDIR=/tmp/herdr-user/\n"));
        assert!(result.contains("PATH=/core-a/bin:/usr/bin:/bin\n"));
        assert!(!result.contains("worker-b"));
        assert_eq!(current().core(), PathBuf::from("/core-b/bin/hc"));
    }
}

// Capture ownership when scheduling work, not when it eventually runs.
// Poll-scoped entry restores the caller before every await can yield.
macro_rules! spawn_in {
    ($cx:expr, $window:expr, async move |$this:pat_param, $async_cx:ident| $body:expr) => {{
        let owner = $crate::session::current();
        $cx.spawn_in($window, async move |$this, $async_cx| {
            owner.future(async move { $body }).await
        })
    }};
}
pub(crate) use spawn_in;

macro_rules! spawn {
    ($cx:expr, async move |$this:pat_param, $async_cx:ident| $body:expr) => {{
        let owner = $crate::session::current();
        $cx.spawn(async move |$this, $async_cx| owner.future(async move { $body }).await)
    }};
    ($cx:expr, async |$this:pat_param, $async_cx:ident| $body:expr) => {
        $crate::session::spawn!($cx, async move |$this, $async_cx| $body)
    };
}
pub(crate) use spawn;

macro_rules! background {
    ($executor:expr, $future:expr) => {{
        let owner = $crate::session::current();
        $executor.spawn(owner.future($future))
    }};
}
pub(crate) use background;

pub fn thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> std::thread::JoinHandle<T> {
    let owner = current();
    std::thread::spawn(move || {
        let _owner = owner.enter();
        work()
    })
}

pub struct Shared<T> {
    values: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<T>>>>>,
    init: fn() -> T,
}
impl<T> Shared<T> {
    pub const fn new(init: fn() -> T) -> Self {
        Self {
            values: OnceLock::new(),
            init,
        }
    }
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let key = current().app_home.clone();
        let values = self.values.get_or_init(Default::default);
        let existing = values.lock().unwrap().get(&key).cloned();
        let value = existing.unwrap_or_else(|| {
            let value = Arc::new(Mutex::new((self.init)()));
            values.lock().unwrap().entry(key).or_insert(value).clone()
        });
        let mut value = value.lock().unwrap();
        f(&mut value)
    }
}

#[cfg(test)]
mod shared_tests {
    use super::*;
    static COUNTS: Shared<u64> = Shared::new(|| 0);
    #[test]
    fn worker_threads_share_only_the_owning_profiles_state() {
        let a = Arc::new(Session::new("/scratch/shared-a".into(), BTreeMap::new()));
        let b = Arc::new(Session::new("/scratch/shared-b".into(), BTreeMap::new()));
        let _a = a.enter();
        COUNTS.with(|count| *count = 7);
        let worker_a = a.clone();
        std::thread::spawn(move || {
            {
                let _a = worker_a.enter();
                COUNTS.with(|count| *count += 1);
            }
            let _b = b.enter();
            COUNTS.with(|count| {
                assert_eq!(*count, 0);
                *count = 12;
            });
        })
        .join()
        .unwrap();
        COUNTS.with(|count| assert_eq!(*count, 8));
    }
}

#[cfg(test)]
mod environment_tests {
    use super::*;
    #[test]
    fn environment_reads_follow_the_selected_session_without_global_fallback() {
        let a = Arc::new(Session::new(
            "/scratch/env-a".into(),
            BTreeMap::from([
                ("PATH".into(), "/a/bin".into()),
                ("SHELL".into(), "/bin/sh".into()),
                ("ONLY_A".into(), "yes".into()),
            ]),
        ));
        let b = Arc::new(Session::new(
            "/scratch/env-b".into(),
            BTreeMap::from([
                ("PATH".into(), "/b/bin".into()),
                ("SHELL".into(), "/bin/zsh".into()),
            ]),
        ));
        let _a = a.enter();
        assert_eq!(var("PATH").unwrap(), "/a/bin");
        {
            let _b = b.enter();
            assert_eq!(var("SHELL").unwrap(), "/bin/zsh");
            assert!(var_os("ONLY_A").is_none());
        }
        assert_eq!(var("SHELL").unwrap(), "/bin/sh");
    }
    #[test]
    #[cfg(unix)]
    fn existing_home_aliases_resolve_to_the_same_session_key() {
        let root = std::env::temp_dir().join(format!(
            "herdr-home-alias-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let actual = root.join("actual");
        let alias = root.join("alias");
        std::fs::create_dir_all(&actual).unwrap();
        std::os::unix::fs::symlink(&actual, &alias).unwrap();
        let session = Session::new(actual.clone(), BTreeMap::new());
        assert_eq!(resolve_home(&alias), session.app_home());
        std::fs::remove_dir_all(root).unwrap();
    }
}
