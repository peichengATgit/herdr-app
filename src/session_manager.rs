//! The macOS GUI owns windows; each window owns a session context and core.
use crate::{
    session::Session,
    session_host::{self, Envelope, Host, Operation},
    session_profiles,
};
use gpui::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

struct OpenWindow {
    session: Arc<Session>,
    window: AnyWindowHandle,
}
struct Windows {
    _lease: session_host::Lease,
    sender: async_channel::Sender<Envelope>,
    template: Arc<Session>,
    windows: BTreeMap<PathBuf, OpenWindow>,
}
impl Global for Windows {}

pub fn hosted(cx: &App) -> bool {
    cx.has_global::<Windows>()
}

pub fn record(window: AnyWindowHandle, cx: &mut App) {
    if !hosted(cx) {
        return;
    }
    let session = crate::session::current();
    let title = format!("Herdr — {}", session_profiles::name(&session));
    let _ = window.update(cx, |_, window, _| window.set_window_title(&title));
    cx.global_mut::<Windows>().windows.insert(
        session.app_home().to_path_buf(),
        OpenWindow { session, window },
    );
}

pub fn snapshot(cx: &App) -> Value {
    let Some(state) = cx.try_global::<Windows>() else {
        return json!({"version":1,"sessions":[],"windows":[]});
    };
    let active = cx.active_window().map(|w| w.window_id());
    let mut known = session_profiles::known(&state.template);
    let mut windows = Vec::new();
    for entry in state.windows.values() {
        let name = session_profiles::name(&entry.session);
        let env = entry.session.environment();
        let value = |key: &str| {
            env.get(std::ffi::OsStr::new(key))
                .filter(|v| !v.is_empty())
                .cloned()
        };
        let core_home = value("HERDR_HOME").map(PathBuf::from).unwrap_or_else(|| {
            value("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    value("HOME")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("/"))
                        .join(".config")
                })
                .join("herdr-core")
        });
        let core_home = core_home
            .canonicalize()
            .or_else(|_| std::path::absolute(&core_home))
            .unwrap_or(core_home);
        let core_session = value("HC_SESSION")
            .and_then(|v| v.into_string().ok())
            .unwrap_or_else(|| "default".into());
        known.remove(&name);
        windows.push(json!({"session":name,"app_home":entry.session.app_home(),"core_home":core_home,"core_session":core_session,"pid":std::process::id(),"active":active == Some(entry.window.window_id())}));
    }
    windows.sort_by_cached_key(|window| {
        let name = window["session"].as_str().unwrap_or_default();
        (name.to_ascii_lowercase(), name.to_owned())
    });
    let mut sessions: Vec<_> = known.into_iter().collect();
    sessions.sort_by_cached_key(|name| (name.to_ascii_lowercase(), name.clone()));
    json!({"version":1,"sessions":sessions,"windows":windows})
}

pub fn open_named(name: &str, cx: &mut App) -> Result<(), String> {
    let state = cx.try_global::<Windows>().ok_or("GUI host is not ready")?;
    let session = session_profiles::named(name, &state.template)?;
    state
        .sender
        .try_send(Envelope {
            operation: Operation::Open {
                session: session_host::Spec::capture(&session),
            },
            reply: None,
        })
        .map_err(|e| e.to_string())
}

fn existing(session: &Session, cx: &mut App) -> bool {
    let window = cx
        .global::<Windows>()
        .windows
        .get(session.app_home())
        .map(|entry| entry.window);
    if let Some(window) = window {
        if window
            .update(cx, |_, window, cx| {
                window.activate_window();
                cx.activate(true);
            })
            .is_ok()
        {
            return true;
        }
        cx.global_mut::<Windows>()
            .windows
            .remove(session.app_home());
    }
    false
}

fn close(name: &str, home: Option<&std::path::Path>, cx: &mut App) -> Value {
    let home = home.map(crate::session::resolve_home);
    let home = home.as_deref();
    let entries: Vec<_> = cx
        .global::<Windows>()
        .windows
        .values()
        .filter(|entry| {
            session_profiles::name(&entry.session) == name
                && home.is_none_or(|home| home == entry.session.app_home())
        })
        .map(|entry| (entry.session.clone(), entry.window))
        .collect();
    for (session, window) in entries {
        let _session = session.enter();
        if let Some(main) = window.downcast::<crate::window::AppWindow>() {
            let _ = main.update(cx, |this, window, cx| {
                this.drain_documents(window, cx);
                this.close_mods_now(
                    std::time::Instant::now() + std::time::Duration::from_millis(250),
                    window,
                    cx,
                );
                crate::place::save(window, cx);
                crate::mods::finish_shared();
                window.remove_window();
            });
        } else {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
        cx.global_mut::<Windows>()
            .windows
            .remove(session.app_home());
    }
    json!({"ok":true})
}

struct Prepared {
    core: Result<Arc<crate::hc::Core>, crate::setup::Need>,
    fresh: bool,
}
fn prepare(session: Arc<Session>) -> Result<Option<Prepared>, String> {
    let _session = session.enter();
    if crate::control::raise_running() {
        return Ok(None);
    }
    let fresh = !crate::settings::path().exists();
    let person = crate::settings::load_person();
    let configured = person.as_ref().ok().and_then(|p| p.core.as_deref());
    let core = match crate::core_bin::find(configured) {
        None => Err(crate::setup::Need::Install),
        Some(bin) => {
            crate::core_bin::use_core(bin);
            match crate::hc::Core::connect() {
                Ok(core) => crate::hc::check(&core.hello)
                    .map(|()| core)
                    .map_err(crate::setup::Need::Fix),
                Err(e) => {
                    tracing::warn!("session core did not connect: {e:#}");
                    Err(crate::setup::Need::Install)
                }
            }
        }
    };
    crate::mods::write_workspace().map_err(|e| e.to_string())?;
    Ok(Some(Prepared { core, fresh }))
}

fn finish_open(session: Arc<Session>, prepared: Prepared, cx: &mut App) {
    let _session = session.enter();
    crate::mods::reset_session();
    crate::settings::reset_session();
    crate::programs::reset_session();
    crate::place::reset_session();
    crate::settings::load_home_fonts(cx);
    if prepared.fresh {
        let width = cx
            .primary_display()
            .map(|d| f32::from(d.bounds().size.width));
        let zoom = crate::settings::first_zoom(width);
        if zoom != 1.0 {
            let _ = crate::settings::write_person(&crate::settings::Person {
                zoom,
                ..Default::default()
            });
        }
    }
    let person = crate::settings::load_person();
    crate::telemetry::set_setting(crate::settings::telemetry_setting(&person));
    let requests = crate::mods::install_policy();
    if let Some(tx) = crate::mods::request_sender() {
        crate::control::listen(tx);
    }
    prepare_profile();
    let window = match prepared.core {
        Ok(core) => crate::open_main(core, requests, cx),
        Err(need) => crate::setup::open(need, requests, cx),
    };
    record(window, cx);
}

pub fn prepare_profile() {
    let session = crate::session::current();
    // Named profiles keep the launcher's stable remote namespace. Existing
    // shared defaults and saved machine connections always take precedence.
    let name = session_profiles::name(&session);
    if name != "default" && crate::mods::shared("herdr-gui.remote-session").is_none() {
        use sha2::{Digest, Sha256};
        let identity = format!("{}:{name}", session.app_home().display());
        let hash = format!("{:x}", Sha256::digest(identity.as_bytes()));
        crate::mods::set_shared(
            "herdr-gui.remote-session".into(),
            json!(format!("gui_{}", &hash[..16])),
        );
    }
}

pub fn init(host: Host, initial: AnyWindowHandle, cx: &mut App) {
    let Host {
        lease,
        sender,
        receiver,
    } = host;
    cx.set_global(Windows {
        _lease: lease,
        sender,
        template: crate::session::current(),
        windows: BTreeMap::new(),
    });
    record(initial, cx);
    cx.on_window_closed(|cx, id| {
        if cx.has_global::<Windows>() {
            cx.global_mut::<Windows>()
                .windows
                .retain(|_, entry| entry.window.window_id() != id);
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok(Envelope { operation, reply }) = receiver.recv().await {
            let result = match operation {
                Operation::Windows => cx.update(|cx| snapshot(cx)),
                Operation::Close { session, home } => {
                    cx.update(|cx| close(&session, home.as_deref(), cx))
                }
                Operation::Open { session } => {
                    let session = session.session();
                    if cx.update(|cx| existing(&session, cx)) {
                        json!({"ok":true,"pid":std::process::id()})
                    } else {
                        let owner = session.clone();
                        match cx
                            .background_executor()
                            .spawn(async move { prepare(owner) })
                            .await
                        {
                            Ok(Some(core)) => {
                                cx.update(|cx| finish_open(session, core, cx));
                                json!({"ok":true,"pid":std::process::id()})
                            }
                            Ok(None) => json!({"ok":true,"external":true}),
                            Err(error) => json!({"error":error}),
                        }
                    }
                }
            };
            if let Some(reply) = reply {
                let _ = reply.send(result);
            } else if let Some(error) = result.get("error") {
                tracing::warn!("GUI session action: {error}");
            }
        }
    })
    .detach();
}

pub fn reopen(cx: &mut App) {
    let Some(state) = cx.try_global::<Windows>() else {
        return;
    };
    if state.windows.is_empty() {
        if let Err(error) = open_named("default", cx) {
            tracing::warn!("reopen: {error}");
        }
        return;
    }
    let stack = cx.window_stack().unwrap_or_else(|| cx.windows());
    let window = stack
        .into_iter()
        .find(|w| state.windows.values().any(|entry| entry.window == *w))
        .or_else(|| state.windows.values().next().map(|entry| entry.window));
    if let Some(window) = window {
        let _ = window.update(cx, |_, window, cx| {
            window.activate_window();
            cx.activate(true);
        });
    }
}
