//! One GUI host per installed executable. All requests use a private, short
//! Unix socket; per-session control sockets remain independent entry points.
use crate::session::Session;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    hash::{Hash, Hasher},
    io::{BufRead, BufReader, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Serialize, Deserialize)]
pub struct Spec {
    home: PathBuf,
    environment: Vec<(OsString, OsString)>,
}
impl Spec {
    pub fn capture(session: &Session) -> Self {
        Self {
            home: session.app_home().to_path_buf(),
            environment: session.environment().into_iter().collect(),
        }
    }
    pub fn session(self) -> Arc<Session> {
        Arc::new(Session::new(
            self.home,
            self.environment.into_iter().collect(),
        ))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Operation {
    Open {
        session: Spec,
    },
    Windows,
    Close {
        session: String,
        home: Option<PathBuf>,
    },
}

pub struct Envelope {
    pub operation: Operation,
    pub reply: Option<std::sync::mpsc::Sender<Value>>,
}

pub struct Lease {
    _lock: File,
    path: PathBuf,
    stop: Arc<std::sync::atomic::AtomicBool>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = std::fs::remove_file(&self.path);
    }
}

pub struct Host {
    pub lease: Lease,
    pub sender: async_channel::Sender<Envelope>,
    pub receiver: async_channel::Receiver<Envelope>,
}

fn socket() -> std::io::Result<PathBuf> {
    if let Some(path) = std::env::var_os("HERDR_APP_HOST_SOCKET").filter(|p| !p.is_empty()) {
        return Ok(path.into());
    }
    let uid = unsafe { libc::geteuid() };
    let base = PathBuf::from(format!("/tmp/herdr-app-{uid}"));
    let mut hash = std::hash::DefaultHasher::new();
    std::env::current_exe()?.canonicalize()?.hash(&mut hash);
    let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    crate::session::resolve_home(&home).hash(&mut hash);
    Ok(base.join(format!("{:016x}.sock", hash.finish())))
}

fn private_parent(path: &Path) -> std::io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("host socket has no parent"))?;
    match std::fs::DirBuilder::new().mode(0o700).create(parent) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    validate_parent(path)
}

fn validate_parent(path: &Path) -> std::io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("host socket has no parent"))?;
    let meta = std::fs::symlink_metadata(parent)?;
    if !meta.is_dir()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.permissions().mode() & 0o077 != 0
    {
        return Err(std::io::Error::other(
            "GUI host socket parent must be a private directory owned by this user",
        ));
    }
    Ok(())
}

fn exchange(path: &Path, operation: &Operation) -> anyhow::Result<Value> {
    // Serialize before connecting: a captured environment is substantially
    // larger than a window-list request and must be sent as one bounded frame.
    let mut frame = serde_json::to_vec(operation)?;
    frame.push(b'\n');
    anyhow::ensure!(
        frame.len() <= 4 * 1024 * 1024,
        "GUI host request is too large"
    );
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all(&frame)?;
    let mut line = String::new();
    BufReader::new(stream)
        .take(4 * 1024 * 1024)
        .read_line(&mut line)?;
    let reply: Value = serde_json::from_str(&line)?;
    if let Some(error) = reply.get("error") {
        anyhow::bail!("{}", error.as_str().unwrap_or("GUI host request failed"));
    }
    Ok(reply)
}

pub fn available() -> bool {
    socket().is_ok_and(|path| validate_parent(&path).is_ok() && UnixStream::connect(path).is_ok())
}

pub fn query(operation: &Operation) -> anyhow::Result<Value> {
    let path = socket()?;
    validate_parent(&path)?;
    exchange(&path, operation)
}

/// None means the running host accepted the session. The lifetime lock makes
/// simultaneous first launches converge on one host without unlink/bind races.
pub fn claim(session: &Session) -> anyhow::Result<Option<Host>> {
    claim_at(&socket()?, Spec::capture(session))
}

fn claim_at(path: &Path, spec: Spec) -> anyhow::Result<Option<Host>> {
    private_parent(path)?;
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path.with_extension("lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::WouldBlock {
            return Err(error.into());
        }
        // The winner may still be binding its socket. Never start another GUI
        // on a timeout; surface the error and keep the live host untouched.
        let operation = Operation::Open { session: spec };
        for _ in 0..30 {
            match UnixStream::connect(path) {
                Ok(_) => {
                    exchange(path, &operation)?;
                    return Ok(None);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    std::thread::sleep(Duration::from_millis(100))
                }
                Err(e) => return Err(e.into()),
            }
        }
        anyhow::bail!(
            "the GUI host owns its lock but has not opened its socket; no second GUI was started"
        );
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if !meta.file_type().is_socket() || meta.uid() != unsafe { libc::geteuid() } {
            anyhow::bail!("refusing to replace a non-socket or another user's GUI host socket");
        }
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    listener.set_nonblocking(true)?;
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopping = stop.clone();
    let (sender, receiver) = async_channel::unbounded();
    let requests = sender.clone();
    std::thread::Builder::new()
        .name("herdr-gui-host".into())
        .spawn(move || {
            while !stopping.load(std::sync::atomic::Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let sender = requests.clone();
                        std::thread::spawn(move || serve(stream, sender));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(25))
                    }
                    Err(_) => break,
                }
            }
        })?;
    Ok(Some(Host {
        lease: Lease {
            _lock: lock,
            path: path.into(),
            stop,
        },
        sender,
        receiver,
    }))
}

fn serve(mut stream: UnixStream, sender: async_channel::Sender<Envelope>) {
    // BSD sockets can inherit the listener's nonblocking flag. A request may
    // arrive in fragments: wait for its newline rather than discarding a
    // partially delivered session environment on WouldBlock.
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    if BufReader::new(&stream)
        .take(4 * 1024 * 1024)
        .read_line(&mut line)
        .is_err()
    {
        return;
    }
    let reply = match serde_json::from_str::<Operation>(&line) {
        Ok(operation) => {
            let (tx, rx) = std::sync::mpsc::channel();
            if sender
                .send_blocking(Envelope {
                    operation,
                    reply: Some(tx),
                })
                .is_err()
            {
                json!({"error":"GUI host is closing"})
            } else {
                rx.recv_timeout(Duration::from_secs(25))
                    .unwrap_or_else(|_| json!({"error":"GUI host did not answer"}))
            }
        }
        Err(e) => json!({"error":format!("invalid GUI host request: {e}")}),
    };
    let _ = serde_json::to_writer(&mut stream, &reply);
    let _ = stream.write_all(b"\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn scratch(label: &str) -> PathBuf {
        PathBuf::from(format!(
            "/tmp/herdr-host-{}-{}-{label}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }
    fn spec(name: &str) -> Spec {
        Spec::capture(&Session::new(
            PathBuf::from(format!("/tmp/profile-{name}")),
            BTreeMap::from([("HC_SESSION".into(), name.into())]),
        ))
    }

    #[test]
    fn a_second_launch_forwards_to_the_existing_host() {
        let root = scratch("forward");
        let path = root.join("host.sock");
        let host = claim_at(&path, spec("first")).unwrap().unwrap();
        let client_path = path.clone();
        let client =
            std::thread::spawn(move || claim_at(&client_path, spec("second")).unwrap().is_none());
        let Envelope { operation, reply } = host.receiver.recv_blocking().unwrap();
        let Operation::Open { session } = operation else {
            panic!("expected open")
        };
        assert_eq!(
            session.session().app_home(),
            Path::new("/tmp/profile-second")
        );
        reply.unwrap().send(json!({"ok":true})).unwrap();
        assert!(client.join().unwrap());
        drop(host);
        assert!(!path.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fragmented_frames_wait_for_the_complete_request() {
        let root = scratch("fragment");
        let path = root.join("host.sock");
        let host = claim_at(&path, spec("first")).unwrap().unwrap();
        let client_path = path.clone();
        let client = std::thread::spawn(move || -> std::io::Result<String> {
            let mut stream = UnixStream::connect(client_path)?;
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            stream.write_all(b"{")?;
            std::thread::sleep(Duration::from_millis(100));
            stream.write_all(b"\"command\":\"windows\"}\n")?;
            let mut reply = String::new();
            BufReader::new(stream).read_line(&mut reply)?;
            Ok(reply)
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let request = loop {
            if let Ok(request) = host.receiver.try_recv() {
                break Some(request);
            }
            if std::time::Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        if let Some(request) = request {
            assert!(matches!(request.operation, Operation::Windows));
            request.reply.unwrap().send(json!({"ok":true})).unwrap();
        } else {
            panic!("host discarded a fragmented request");
        }
        assert_eq!(
            serde_json::from_str::<Value>(&client.join().unwrap().unwrap()).unwrap()["ok"],
            true
        );
        drop(host);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn protocol_preserves_non_utf8_environment_values() {
        use std::os::unix::ffi::OsStringExt;
        let session = Session::new(
            "/tmp/profile-env".into(),
            BTreeMap::from([("BYTE_VALUE".into(), OsString::from_vec(vec![255, 254]))]),
        );
        let encoded = serde_json::to_vec(&Spec::capture(&session)).unwrap();
        let decoded: Spec = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.session().environment(), session.environment());
    }

    #[test]
    fn a_non_socket_is_never_removed_to_claim_the_host() {
        let root = scratch("file");
        let path = root.join("host.sock");
        private_parent(&path).unwrap();
        std::fs::write(&path, "keep this file").unwrap();
        assert!(claim_at(&path, spec("first")).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep this file");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_symlink_cannot_supply_the_private_socket_directory() {
        let root = scratch("link");
        let target = scratch("target");
        std::fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&target, &root).unwrap();
        assert!(private_parent(&root.join("host.sock")).is_err());
        std::fs::remove_file(root).unwrap();
        std::fs::remove_dir(target).unwrap();
    }
}
