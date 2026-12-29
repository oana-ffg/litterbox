//! Choices made in the app's settings.
use crate::{store::Store, volumes::Volume};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const FILE: &str = "settings.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Schedule {
    Daily,
    Weekly,
    Off,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AskWith {
    Copy,
    T3,
    Copilot,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Warn when this percentage of a drive is still free.
    pub warn_at: Vec<u8>,
    /// Drives, by mount point, where the choice differs from the default.
    pub watch: BTreeMap<String, bool>,
    pub schedule: Schedule,
    pub ask_with: AskWith,
    /// `owner/name` of the repository whose T3 project gets the questions.
    pub t3_repository: String,
    /// Lets agents clear safe items from the command line without a click in the app.
    pub agents_may_clean: bool,
    pub update_automatically: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            warn_at: vec![20, 10],
            watch: BTreeMap::new(),
            schedule: Schedule::Daily,
            ask_with: AskWith::Copy,
            t3_repository: String::new(),
            agents_may_clean: false,
            update_automatically: true,
        }
    }
}

impl Settings {
    pub fn load(store: &Store) -> Result<Self> {
        store.read(FILE)
    }
    /// Changes only the given settings, so windows with older values cannot undo other choices.
    /// Drives in `watch` that are not mentioned stay as they are.
    pub fn change(store: &Store, changes: Map<String, Value>) -> Result<()> {
        let _lock = store.exclusive()?;
        let mut all = serde_json::to_value(Self::load(store)?)?;
        for (name, value) in changes {
            let setting = all
                .get_mut(&name)
                .with_context(|| format!("There is no setting called {name}"))?;
            match (setting, value) {
                (Value::Object(old), Value::Object(new)) => old.extend(new),
                (setting, value) => *setting = value,
            }
        }
        let settings: Self = serde_json::from_value(all).context("This setting is not valid")?;
        anyhow::ensure!(
            settings
                .warn_at
                .iter()
                .all(|level| (1..=90).contains(level)),
            "Warnings must be between 1% and 90%"
        );
        store.write(FILE, &settings)
    }
    pub fn watches(&self, volume: &Volume) -> bool {
        self.watch
            .get(&volume.mount)
            .copied()
            .unwrap_or_else(|| volume.watched_by_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn changes_only_what_was_changed() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store {
            folder: temp.path().into(),
        };
        let change =
            |changes: Value| Settings::change(&store, changes.as_object().unwrap().clone());
        change(json!({ "agents_may_clean": true, "watch": { "/": false } })).unwrap();
        change(json!({ "agents_may_clean": false })).unwrap();
        change(json!({ "watch": { "/Volumes/X": true } })).unwrap();
        assert!(change(json!({ "warn_at": [0] })).is_err());
        assert!(change(json!({ "typo": 1 })).is_err());
        let settings = Settings::load(&store).unwrap();
        assert!(!settings.agents_may_clean);
        assert_eq!(settings.watch.len(), 2);
        assert_eq!(settings.warn_at, [20, 10]);
    }
}
