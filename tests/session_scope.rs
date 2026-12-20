#![allow(dead_code, unused_imports, unused_macros)]
//! Session ownership tests without opening a GUI or starting a core.
#[path = "../src/session.rs"]
mod session;
#[path = "../src/mods/scoped_module.rs"]
mod scoped_module;
#[path = "../src/session_assets.rs"]
mod session_assets;
#[path = "../src/session_profiles.rs"]
mod session_profiles;
#[cfg(target_os = "macos")]
#[path = "../src/session_host.rs"]
mod session_host;
