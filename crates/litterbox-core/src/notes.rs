//! What agents found out about folders the catalog does not know.
use crate::{catalog::Safety, store::Store};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const FILE: &str = "notes.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub title: String,
    pub what: String,
    /// The author's opinion. It never makes a folder clearable in LitterBox.
    pub safety: Option<Safety>,
    pub by: String,
    pub at: i64,
}
pub type Notes = BTreeMap<String, Note>;

pub fn load(store: &Store) -> Result<Notes> {
    store.read(FILE)
}
pub fn save(store: &Store, path: &str, note: Note) -> Result<()> {
    ensure!(
        !note.title.trim().is_empty() && !note.what.trim().is_empty(),
        "A note needs a title and an explanation"
    );
    change(store, |notes| {
        notes.insert(path.into(), note);
    })
}
pub fn remove(store: &Store, path: &str) -> Result<()> {
    let mut found = false;
    change(store, |notes| found = notes.remove(path).is_some())?;
    ensure!(found, "There is no note for {path}");
    Ok(())
}
fn change(store: &Store, edit: impl FnOnce(&mut Notes)) -> Result<()> {
    let _lock = store.exclusive()?;
    let mut notes = load(store)?;
    edit(&mut notes);
    store.write(FILE, &notes)
}
