use gpui::*;
use std::time::Duration;

mod dock_model;
use dock_model::DockSnapshot;

actions!(
    herdr,
    [Quit, Hide, HideOthers, ShowAll, Settings, NewDockWindow]
);

#[derive(Clone, Debug, PartialEq, Action)]
#[action(no_json)]
struct OpenDockSession {
    session: String,
}

pub fn init(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Settings, cx| {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, _, _| {
                crate::mods::request(crate::mods::Request::Run {
                    name: "app.settings".into(),
                    args: serde_json::Value::Null,
                })
            });
        }
    });
    cx.set_menus([Menu::new("Herdr").items([
        MenuItem::action("Settings", Settings),
        MenuItem::separator(),
        MenuItem::os_submenu("Services", SystemMenuType::Services),
        MenuItem::separator(),
        MenuItem::action("Hide Herdr", Hide),
        MenuItem::action("Hide Others", HideOthers),
        MenuItem::action("Show All", ShowAll),
        MenuItem::separator(),
        MenuItem::action("Quit Herdr", Quit),
    ])]);
    init_dock(cx);
}

fn dock_items(snapshot: &DockSnapshot) -> Vec<MenuItem> {
    let mut items = Vec::new();
    if !snapshot.sessions.is_empty() {
        items.push(MenuItem::action("Sessions", NoAction).disabled(true));
        for session in &snapshot.sessions {
            items.push(MenuItem::action(
                session.clone(),
                OpenDockSession {
                    session: session.clone(),
                },
            ));
        }
        items.push(MenuItem::separator());
    }
    if !snapshot.windows.is_empty() {
        items.push(MenuItem::action("Windows", NoAction).disabled(true));
        for window in &snapshot.windows {
            items.push(
                MenuItem::action(
                    window.session.clone(),
                    OpenDockSession {
                        session: window.session.clone(),
                    },
                )
                .checked(window.active && window.pid == std::process::id()),
            );
        }
        items.push(MenuItem::separator());
    }
    items.push(MenuItem::action("New Window…", NewDockWindow));
    items
}

fn ask_window_name() -> Option<String> {
    use std::process::{Command, Stdio};
    const SCRIPT: &str = r#"on run argv
        set dialogReply to display dialog (item 1 of argv) default answer "" buttons {"Cancel", "Open"} default button "Open" with title "Herdr — New Window"
        return text returned of dialogReply
    end run"#;
    let mut prompt = "Session name (leave blank for default):".to_owned();
    loop {
        let output = Command::new("/usr/bin/osascript")
            .args(["-e", SCRIPT, "--", &prompt])
            .stdin(Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr);
            if !error.contains("-128") {
                tracing::warn!("New Window dialog: {error}");
            }
            return None;
        }
        let name = String::from_utf8(output.stdout).ok()?.trim().to_owned();
        let name = if name.is_empty() {
            "default".to_owned()
        } else {
            name
        };
        match crate::session_profiles::validate(&name) {
            Ok(()) => return Some(name),
            Err(error) => prompt = format!("{error}\nSession name (leave blank for default):"),
        }
    }
}

fn init_dock(cx: &mut App) {
    cx.on_action(|_: &NewDockWindow, cx| {
        cx.spawn(async move |cx| {
            if let Some(name) = cx
                .background_executor()
                .spawn(async { ask_window_name() })
                .await
            {
                cx.update(|cx| {
                    if let Err(error) = crate::session_manager::open_named(&name, cx) {
                        tracing::warn!("New Window: {error}");
                    }
                });
            }
        })
        .detach();
    });
    cx.on_action(|action: &OpenDockSession, cx| {
        if let Err(error) = crate::session_manager::open_named(&action.session, cx) {
            tracing::warn!("Dock session: {error}");
        }
    });
    // The model belongs to this GUI host; no launcher installation or process
    // scan is needed to discover all of its windows.
    cx.spawn(async move |cx| {
        let mut previous = None;
        loop {
            cx.update(|cx| {
                let snapshot = serde_json::to_vec(&crate::session_manager::snapshot(cx))
                    .ok()
                    .and_then(|bytes| DockSnapshot::parse(&bytes));
                if snapshot != previous {
                    let items = snapshot.as_ref().map(dock_items).unwrap_or_default();
                    cx.set_dock_menu(items);
                    previous = snapshot;
                }
            });
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
        }
    })
    .detach();
}

pub fn action(name: &str) -> Option<Box<dyn Action>> {
    match name {
        "app.quit" => Some(Box::new(Quit)),
        "app.hide" => Some(Box::new(Hide)),
        "app.hide_others" => Some(Box::new(HideOthers)),
        "app.show_all" => Some(Box::new(ShowAll)),
        "app.settings" => Some(Box::new(Settings)),
        _ => None,
    }
}
