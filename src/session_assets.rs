//! Keep identical relative icon paths in different session homes distinct in
//! GPUI's process-wide image and SVG caches. Resolve the root before a loader
//! moves to a background thread; never consult focus while reading the file.
use gpui::{AssetSource, SharedString};
use gpui_shell::AppAssets;
use std::{borrow::Cow, path::PathBuf, sync::Mutex};

pub struct SessionAssets {
    fallback: AppAssets,
    roots: Mutex<Vec<(u64, AppAssets)>>,
}

impl SessionAssets {
    pub fn new(home: PathBuf) -> Self {
        Self {
            fallback: AppAssets::new(home),
            roots: Mutex::new(Vec::new()),
        }
    }
}

impl AssetSource for SessionAssets {
    fn cache_key(&self, path: &str) -> SharedString {
        let session = crate::session::current();
        let home = session.app_home().to_path_buf();
        let path = AppAssets::cache_key(path);
        let mut roots = self.roots.lock().unwrap();
        let id = roots
            .iter()
            .position(|(id, _)| *id == session.id())
            .unwrap_or_else(|| {
                let id = roots.len();
                roots.push((session.id(), AppAssets::new(home)));
                id
            });
        format!("herdr-session/{id}/{path}").into()
    }

    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if let Some(key) = path.strip_prefix("herdr-session/") {
            let (id, relative) = key
                .split_once('/')
                .ok_or_else(|| anyhow::anyhow!("invalid session asset key"))?;
            let id: usize = id.parse()?;
            let root = self
                .roots
                .lock()
                .unwrap()
                .get(id)
                .map(|(_, assets)| assets.clone())
                .ok_or_else(|| anyhow::anyhow!("unknown session asset root"))?;
            return root.load(relative);
        }
        // GPUI also asks for shared bundled fonts before any window exists.
        self.fallback.load(path)
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        self.fallback.list(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, sync::Arc};

    #[test]
    fn same_icon_name_keeps_its_root_after_switching_windows() {
        let base = std::env::temp_dir().join(format!(
            "herdr-session-assets-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let a = base.join("a");
        let b = base.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("icon.svg"), b"session-a").unwrap();
        std::fs::write(b.join("icon.svg"), b"session-b").unwrap();
        let assets = SessionAssets::new(a.clone());
        let a = Arc::new(crate::session::Session::new(a, BTreeMap::new()));
        let b = Arc::new(crate::session::Session::new(b, BTreeMap::new()));
        let key_a = {
            let _a = a.enter();
            assets.cache_key("icon.svg")
        };
        let _b = b.enter();
        let key_b = assets.cache_key("icon.svg");
        assert_ne!(key_a, key_b);
        assert_eq!(assets.load(&key_a).unwrap().unwrap().as_ref(), b"session-a");
        assert_eq!(assets.load(&key_b).unwrap().unwrap().as_ref(), b"session-b");
        assert!(assets.load(&assets.cache_key("../a/icon.svg")).is_err());
        let reopened = Arc::new(crate::session::Session::new(
            a.app_home().to_path_buf(),
            BTreeMap::new(),
        ));
        let _reopened = reopened.enter();
        let fresh_key = assets.cache_key("icon.svg");
        assert_ne!(
            fresh_key, key_a,
            "reopened windows must not reuse stale image cache entries"
        );
        assert_eq!(fresh_key, assets.cache_key("./icon.svg"));
        std::fs::remove_dir_all(base).unwrap();
    }
}
