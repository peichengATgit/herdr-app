//! Read-only menu data from the optional herdr-gui launcher.
use serde::Deserialize;

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub(super) struct DockWindow {
    pub session: String,
    pub pid: u32,
    #[serde(default)]
    pub active: bool,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub(super) struct DockSnapshot {
    version: u32,
    pub sessions: Vec<String>,
    pub windows: Vec<DockWindow>,
}

impl DockSnapshot {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let snapshot: Self = serde_json::from_slice(bytes).ok()?;
        (snapshot.version == 1).then_some(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_session_and_window_sections_and_rejects_incompatible_helpers() {
        let snapshot = DockSnapshot::parse(
            br#"{"version":1,"sessions":["saved"],"windows":[{"session":"work","pid":42}]}"#,
        )
        .unwrap();
        assert_eq!(snapshot.sessions, ["saved"]);
        assert_eq!(snapshot.windows[0].session, "work");
        for bad in [
            br#"{"version":2,"sessions":[],"windows":[]}"#.as_slice(),
            b"{}",
            b"not JSON",
        ] {
            assert!(DockSnapshot::parse(bad).is_none());
        }
    }
}
