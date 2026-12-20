// Windows: a window app, no console of its own (see `attach_console`).
#![cfg_attr(windows, windows_subsystem = "windows")]

mod bench;
mod commands;
mod control;
mod core_bin;
mod files;
mod hc;
mod keys;
mod layout;
mod layout_sync;
mod links;
mod model;
mod mirror;
mod mirror_sync;
mod place;
mod persist;
#[cfg(target_os = "macos")]
mod macos;
mod mods;
mod mod_files;
mod process_cwd;
mod programs;
mod remote_shell;
mod settings;
mod session;
mod session_ui;
mod session_assets;
#[cfg(target_os = "macos")]
mod session_profiles;
#[cfg(target_os = "macos")]
mod session_host;
#[cfg(target_os = "macos")]
mod session_manager;
mod setup;
mod sound;
mod spawn;
mod sprites;
mod telemetry;
mod feedback;
mod terminal;
mod update;
mod update_notes;
mod vt;
mod win32_keys;
mod window;

use gpui::*;

const HELP: &str = "\
herdr-app: the Herdr desktop app. With no arguments it opens the window.

Usage:
  herdr-app                        open the window
  herdr-app ls                     spaces, their tabs and terminals, in the open window
  herdr-app do <command> [args]    run a command: --name api --argv '[\"pi\"]', or one JSON object
  herdr-app feedback <text>        draft feedback for the person to review and send
  herdr-app commands               every command, its arguments, what it does
  herdr-app status                 what the window shows, and any errors
  herdr-app shot [file.png]        save the last window frame (default: herdr-shot.png)
  herdr-app check <mod folder>     load a mod once and report what's wrong
  herdr-app --skill                Agent Skill: driving the window, and where hc fits
  herdr-app --version

macOS session windows (one GUI process / Dock item):
  herdr-app --open-session [name]  open or focus a named session (default: default)
  herdr-app --session-windows      read the host's session/window list as JSON
  herdr-app --close-session <name> close its GUI window, keeping core terminals alive

The terminals run in herdr-core (`hc`), which keeps them alive when the
window closes. `hc --help`: start, read, wait on and talk to terminals and
agents. The app shows them and arranges them in spaces and tabs.

Home: ~/.config/herdr-app (HERDR_APP_HOME picks another).
";

/// A Windows window app has no console: answers to `herdr-app ls` and the
/// like go to the terminal it was started from. Output already piped (agents,
/// scripts) keeps its pipes.
#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE};
    // Attaching would point the output at the console instead of the pipe or file.
    let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if out.is_null() || out == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

fn raise_existing() -> bool {
    #[cfg(target_os = "macos")]
    if session_host::available() { return false; }
    control::raise_running()
}

fn main() {
    #[cfg(target_os = "macos")]
    core_bin::fill_path();
    let args: Vec<String> = std::env::args().collect();
    let initial_session = std::sync::Arc::new(session::Session::inherited());
    #[cfg(target_os = "macos")]
    let initial_session = if args.get(1).is_some_and(|s| s == "--open-session") {
        if args.len() > 3 { eprintln!("usage: herdr-app --open-session [name]"); std::process::exit(2); }
        session_profiles::named(args.get(2).map(String::as_str).unwrap_or("default"), &initial_session)
            .unwrap_or_else(|error| { eprintln!("herdr-app: {error}"); std::process::exit(2) })
    } else { initial_session };
    session::initialize(initial_session);
    #[cfg(target_os = "macos")]
    match args.get(1).map(String::as_str) {
        Some("--capabilities") => { println!("{{\"session_host\":1}}"); return; }
        Some("--session-windows" | "--close-session") => {
            let operation = if args[1] == "--session-windows" {
                session_host::Operation::Windows
            } else {
                let Some(name) = args.get(2) else { eprintln!("usage: herdr-app --close-session <name>"); std::process::exit(2); };
                let home = match &args[3..] {
                    [] => None,
                    [flag, home] if flag == "--home" => Some(std::path::PathBuf::from(home)),
                    _ => { eprintln!("usage: herdr-app --close-session <name> [--home <path>]"); std::process::exit(2); }
                };
                session_host::Operation::Close { session: name.clone(), home }
            };
            match session_host::query(&operation) {
                Ok(value) => println!("{value}"),
                Err(error) => { eprintln!("herdr-app: {error}"); std::process::exit(1); }
            }
            return;
        }
        _ => (),
    }
    let session_launch = cfg!(target_os = "macos") && args.get(1).is_some_and(|s| s == "--open-session");
    #[cfg(windows)]
    if args.len() > 1 {
        attach_console();
    }
    // `herdr-app check <mod>` / `herdr-app types <mod>`: gpui-shell's own checker, with Herdr's module installed.
    if matches!(args.get(1).map(String::as_str), Some("check" | "types")) {
        mods::install_check_policy();
        gpui_shell::host::main_with_components(gpui_shell::FrozenComponentRegistry::default());
        return;
    }
    if matches!(args.get(1).map(String::as_str), Some("do" | "status" | "ls" | "commands" | "feedback" | "shot")) {
        std::process::exit(control::client(&args[1..]));
    }
    // Anything else from a shell answers in the shell; only a bare launch opens the window.
    match args.get(1).map(String::as_str) {
        // Already open on this home: that window comes to the front.
        None if raise_existing() => return,
        Some("--open-session") if session_launch && raise_existing() => return,
        None => {}
        Some("--open-session") if session_launch => {}
        Some("-h" | "--help" | "help") => return print!("{HELP}"),
        Some("--skill") => return print!("{}", include_str!("SKILL.md")),
        Some("-V" | "--version" | "version") => return println!("herdr-app {}", env!("CARGO_PKG_VERSION")),
        Some(other) => {
            eprint!("herdr-app: unknown argument {other:?}\n\n{HELP}");
            std::process::exit(2);
        }
    }

    #[cfg(target_os = "macos")]
    let host = match session_host::claim(&session::current()) {
        Ok(Some(host)) => host,
        Ok(None) => return,
        Err(error) => { eprintln!("herdr-app: {error:#}"); std::process::exit(1); }
    };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("HERDR_APP_LOG")
                .unwrap_or_else(|_| "warn,herdr_app=info,gpui_shell=info".into()),
        )
        .init();

    if update::apply_on_startup() {
        return;
    }

    telemetry::clock();
    // A first start sizes the app to the screen and the system's text size.
    let fresh = !settings::path().exists();
    // The core people installed; without one, the setup screen installs it.
    let person = settings::load_person();
    let configured = person.as_ref().ok().and_then(|p| p.core.clone());
    let core: Result<std::sync::Arc<hc::Core>, setup::Need> = match core_bin::find(configured.as_deref()) {
        None => Err(setup::Need::Install),
        Some(bin) => {
            core_bin::use_core(bin);
            match hc::Core::connect() {
                // One that can't serve this app gets the screen that fixes it.
                Ok(core) => hc::check(&core.hello).map(|()| core).map_err(setup::Need::Fix),
                Err(e) => {
                    eprintln!("herdr-app: {e:#}");
                    Err(setup::Need::Install)
                }
            }
        }
    };
    #[cfg(target_os = "macos")]
    core_bin::install_cli_link();
    if core.is_ok() {
        update::after_update();
    }
    update::start();
    telemetry::start(settings::telemetry_setting(&person));
    bench::start();
    if let Err(e) = mods::write_workspace() {
        eprintln!("herdr-app: cannot write {}: {e}", mods::app_dir().display());
    }

    let application = gpui_platform::application()
        .with_assets(session_assets::SessionAssets::new(mods::app_dir()));
    #[cfg(target_os = "macos")]
    application.on_reopen(session_manager::reopen);
    application.run(move |cx| {
            let fonts = settings::BUNDLED_FONTS.iter().map(|f| std::borrow::Cow::Borrowed(*f)).collect();
            if let Err(e) = cx.text_system().add_fonts(fonts) {
                tracing::warn!("bundled fonts not loaded: {e:#}");
            }
            settings::note_fonts(cx.text_system().all_font_names());
            settings::load_home_fonts(cx);
            mods::init(cx);
            // Not restarted for it: the update goes in when the app quits.
            cx.on_app_quit(|cx| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
                // Where the window was, for the next start (a quit never asks the window).
                for w in cx.windows() {
                    if let Some(w) = w.downcast::<window::AppWindow>() {
                        let _ = w.update(cx, |this, window, cx| {
                            this.drain_documents(window, cx);
                            this.close_mods_now(deadline, window, cx);
                            place::save(window, cx);
                            mods::finish_shared();
                        });
                    }
                }
                mods::finish_shared();
                telemetry::quit();
                update::apply();
                async {}
            })
            .detach();
            #[cfg(target_os = "macos")]
            macos::init(cx);
            if fresh {
                let width = cx.primary_display().map(|d| f32::from(d.bounds().size.width));
                let zoom = settings::first_zoom(width);
                if zoom != 1.0 {
                    let _ = settings::write_person(&settings::Person { zoom, ..Default::default() });
                }
            }
            let requests = mods::install_policy();
            if let Some(tx) = mods::request_sender() {
                control::listen(tx);
            }
            #[cfg(target_os = "macos")]
            session_manager::prepare_profile();
            let initial = match core {
                Ok(core) => open_main(core, requests, cx),
                Err(need) => setup::open(need, requests, cx),
            };
            #[cfg(target_os = "macos")]
            session_manager::init(host, initial, cx);
            #[cfg(not(target_os = "macos"))]
            let _ = initial;
        });
}

/// The main window, on a connected core.
pub fn open_main(core: std::sync::Arc<hc::Core>, requests: async_channel::Receiver<mods::Request>, cx: &mut App) -> AnyWindowHandle {
            let (window_bounds, display_id) = place::initial(cx);
            let options = WindowOptions {
                window_bounds: Some(window_bounds),
                display_id,
                // macOS: always see-through, so a layout can draw its own title bar
                // live; the app drags the window (window/titlebar.rs).
                titlebar: Some(TitlebarOptions {
                    title: Some("Herdr".into()),
                    // Windows: hidden for good (it can't change live); the app draws it.
                    appears_transparent: cfg!(any(target_os = "macos", windows)),
                    traffic_light_position: cfg!(target_os = "macos").then(|| point(px(12.0), px(7.0))),
                }),
                app_owns_titlebar_drag: cfg!(target_os = "macos"),
                // Linux: open with the title bar the shipped layouts draw. Turning the
                // system's off on the first render, while KWin maps the window, shrinks
                // it to 20x20; turning it on later (a "system" layout) is fine.
                window_decorations: Some(WindowDecorations::Client),
                // Herdr Dev and other side-by-side builds get their own dock icon.
                app_id: Some(std::env::var("HERDR_APP_ID").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "herdr-app".into())),
                ..Default::default()
            };
            let opened = cx.open_window(options, |window, cx| {
                session_ui::install(window);
                cx.new(|cx| {
                    session_ui::observe_activation(window, cx);
                    window::AppWindow::new(core, requests, window, cx)
                })
            })
                .expect("cannot open the Herdr window");
            cx.activate(true);
            let opened = opened.into();
            #[cfg(target_os = "macos")]
            session_manager::record(opened, cx);
            opened
}
