//! Choices made in the app's settings.
use crate::{store::Store, volumes::Volume};
use anyhow::Result;
use serde::{Deserialize, Serialize};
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
        }
    }
}

impl Settings {
    pub fn load(store: &Store) -> Result<Self> {
        store.read(FILE)
    }
    pub fn save(&self, store: &Store) -> Result<()> {
        anyhow::ensure!(
            self.warn_at.iter().all(|level| (1..=90).contains(level)),
            "Warnings must be between 1% and 90%"
        );
        store.write(FILE, self)
    }
    pub fn watches(&self, volume: &Volume) -> bool {
        self.watch
            .get(&volume.mount)
            .copied()
            .unwrap_or_else(|| volume.watched_by_default())
    }
}
