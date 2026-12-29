//! What the app knows while it runs.
use crate::updates::Updates;
use anyhow::{Context, Result};
use litterbox_core::{
    report::{Knowledge, View},
    snapshot,
    store::Store,
    volumes::{self, Volume, VolumeKind},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap},
    process::Child,
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc::Sender},
    time::SystemTime,
};
use tauri::{AppHandle, Emitter, Manager};

/// A scan with the knowledge that explains it.
pub struct Explained {
    pub view: View,
    pub knowledge: Knowledge,
    scanned_at: i64,
    notes_changed: Option<SystemTime>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ScanStatus {
    pub mount: String,
    pub name: String,
    pub background: bool,
    pub files: u64,
    pub bytes: u64,
    /// Used space, to show how far along the scan is.
    pub expected: u64,
}
pub struct RunningScan {
    pub status: ScanStatus,
    /// `None` while the scan is starting.
    pub child: Option<Child>,
    pub cancelled: bool,
}

/// Areas that report problems. A later success in the same area clears its problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Area {
    Monitor,
    Notification,
    Scan,
    Update,
    UpdateCheck,
    Window,
}

pub struct App {
    pub store: Store,
    explained: Mutex<HashMap<String, Arc<Explained>>>,
    pub scan: Mutex<Option<RunningScan>>,
    pub problems: Mutex<BTreeMap<Area, String>>,
    pub updates: Updates,
    /// Wakes the monitor early.
    pub wake: Sender<()>,
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl App {
    pub fn new(store: Store, wake: Sender<()>) -> Self {
        Self {
            store,
            explained: Mutex::default(),
            scan: Mutex::default(),
            problems: Mutex::default(),
            updates: Updates::default(),
            wake,
        }
    }

    /// The newest scan of a drive, or `None` when it was never scanned.
    pub fn explained(&self, volume: &Volume) -> Result<Option<Arc<Explained>>> {
        let Some(scanned_at) = snapshot::history(&self.store, volume)?.pop() else {
            return Ok(None);
        };
        // Agents add notes and scan from the command line, so the files decide what is current.
        let notes_changed = std::fs::metadata(self.store.path("notes.json"))
            .and_then(|data| data.modified())
            .ok();
        let mut cache = lock(&self.explained);
        if let Some(known) = cache.get(&volume.id)
            && known.scanned_at == scanned_at
            && known.view.report.mount == volume.mount
            && known.notes_changed == notes_changed
        {
            return Ok(Some(Arc::clone(known)));
        }
        let Some(snapshot) = snapshot::load(&self.store, volume, scanned_at)? else {
            return Ok(None);
        };
        let knowledge = Knowledge::load(&self.store)?;
        let view = View::new(snapshot, &knowledge);
        let explained = Arc::new(Explained {
            view,
            knowledge,
            scanned_at,
            notes_changed,
        });
        cache.insert(volume.id.clone(), Arc::clone(&explained));
        Ok(Some(explained))
    }

    /// The newest scan of every connected drive.
    pub fn all_explained(&self) -> Result<Vec<Arc<Explained>>> {
        let volumes = volumes::list()?;
        volumes
            .iter()
            .filter_map(|volume| self.explained(volume).transpose())
            .collect()
    }
}

pub fn volume(mount: &str) -> Result<Volume> {
    let volumes = volumes::list()?;
    let found = volumes.into_iter().find(|volume| volume.mount == mount);
    found.with_context(|| format!("{mount} is not connected"))
}

pub fn startup(volumes: &[Volume]) -> Option<&Volume> {
    volumes
        .iter()
        .find(|volume| volume.kind == VolumeKind::Startup)
}

/// Tells the windows to load their data again.
pub fn changed(app: &AppHandle) {
    emit(app, "changed", ());
}

pub fn emit(app: &AppHandle, event: &str, payload: impl Serialize + Clone) {
    if let Err(error) = app.emit(event, payload) {
        eprintln!("LitterBox: cannot update the windows: {error}");
    }
}

/// Keeps the outcome of background work where the windows can show it.
pub fn settle<T>(app: &AppHandle, area: Area, result: Result<T>) -> Option<T> {
    let state = app.state::<App>();
    let (value, message) = match result {
        Ok(value) => (Some(value), None),
        Err(error) => (None, Some(format!("{error:#}"))),
    };
    let mut problems = lock(&state.problems);
    let before = match message {
        Some(message) => {
            eprintln!("LitterBox: {area:?}: {message}");
            problems.insert(area, message.clone()) == Some(message)
        }
        None => problems.remove(&area).is_none(),
    };
    drop(problems);
    if !before {
        changed(app);
    }
    value
}
