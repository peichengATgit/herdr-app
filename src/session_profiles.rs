//! The native app and the optional launcher use the same profile directories.
use crate::session::Session;
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    path::PathBuf,
    sync::Arc,
};

pub fn name(session: &Session) -> String {
    let env = session.environment();
    env.get(OsStr::new("HERDR_SESSION"))
        .or_else(|| env.get(OsStr::new("HC_SESSION")))
        .and_then(|v| v.to_str())
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            session
                .app_home()
                .file_name()?
                .to_str()?
                .strip_prefix("herdr-app-")
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "default".into())
}

pub fn validate(name: &str) -> Result<(), String> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return Err("Session names use letters, digits, dashes and underscores.".into());
    }
    Ok(())
}

fn config_base(session: &Session) -> PathBuf {
    let basename = session
        .app_home()
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if basename == "herdr-app"
        || basename
            .strip_prefix("herdr-app-")
            .is_some_and(|name| validate(name).is_ok())
    {
        if let Some(parent) = session.app_home().parent() {
            return parent.to_path_buf();
        }
    }
    let env = session.environment();
    env.get(OsStr::new("XDG_CONFIG_HOME"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::home_dir()
                .unwrap_or_else(|| PathBuf::from("/"))
                .join(".config")
        })
}

pub fn named(name: &str, template: &Session) -> Result<Arc<Session>, String> {
    validate(name)?;
    let config = config_base(template);
    let suffix = if name == "default" {
        String::new()
    } else {
        format!("-{name}")
    };
    let app = config.join(format!("herdr-app{suffix}"));
    let mut env = template.environment();
    env.insert(
        "HERDR_HOME".into(),
        config.join(format!("herdr-core{suffix}")).into_os_string(),
    );
    env.insert("HC_SESSION".into(), OsString::from(name));
    env.insert("HERDR_SESSION".into(), OsString::from(name));
    Ok(Arc::new(Session::new(app, env)))
}

pub fn known(template: &Session) -> BTreeSet<String> {
    let mut result = BTreeSet::new();
    if let Ok(entries) = std::fs::read_dir(config_base(template)) {
        for entry in entries.flatten().filter(|e| e.path().is_dir()) {
            let file = entry.file_name();
            let file = file.to_string_lossy();
            let name = if file == "herdr-app" || file == "herdr-core" {
                Some("default")
            } else {
                file.strip_prefix("herdr-app-")
                    .or_else(|| file.strip_prefix("herdr-core-"))
            };
            if let Some(name) = name.filter(|s| validate(s).is_ok()) {
                result.insert(name.to_owned());
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn native_profiles_match_launcher_paths_and_keep_the_template_environment() {
        let template = Session::new(
            "/config/herdr-app-first".into(),
            BTreeMap::from([
                ("XDG_CONFIG_HOME".into(), "/config".into()),
                ("TMPDIR".into(), "/tmp/herdr-user/".into()),
            ]),
        );
        let work = named("work", &template).unwrap();
        assert_eq!(
            work.app_home(),
            std::path::absolute("/config/herdr-app-work").unwrap()
        );
        assert_eq!(name(&work), "work");
        let env = work.environment();
        let expected_core = work.app_home().parent().unwrap().join("herdr-core-work");
        assert_eq!(
            env.get(OsStr::new("HERDR_HOME")).unwrap().as_os_str(),
            expected_core.as_os_str()
        );
        assert_eq!(env.get(OsStr::new("TMPDIR")).unwrap(), "/tmp/herdr-user/");
        let default = named("default", &template).unwrap();
        assert_eq!(
            default.app_home(),
            std::path::absolute("/config/herdr-app").unwrap()
        );
        assert_eq!(name(&default), "default");
        assert_eq!(
            template.app_home(),
            std::path::absolute("/config/herdr-app-first").unwrap()
        );
    }

    #[test]
    fn session_names_cannot_escape_the_profile_directory() {
        for name in ["", "../escape", "hello/world", "a b", "a\nb", ".", "é"] {
            assert!(validate(name).is_err());
        }
        for name in ["default", "my-project_2", "WORK"] {
            assert!(validate(name).is_ok());
        }
    }
}
