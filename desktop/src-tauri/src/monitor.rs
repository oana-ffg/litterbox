//! Watches free space, warns, and keeps scans up to date.
use crate::{
    notify, scanner,
    state::{self, App, Area, lock},
    tray,
};
use anyhow::Result;
use litterbox_core::{
    DAY, alerts,
    alerts::Alert,
    changes, human, now,
    settings::{Schedule, Settings},
    snapshot,
    volumes::{self, Volume},
};
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::Duration,
};
use tauri::{AppHandle, Manager};

const INTERVAL: Duration = Duration::from_secs(60);
/// A drive that could not be scanned is not tried again right away.
const RETRY: i64 = 6 * 3600;

pub fn start(app: &AppHandle, wake: Receiver<()>) {
    let app = app.clone();
    std::thread::spawn(move || {
        loop {
            state::settle(&app, Area::Monitor, check(&app));
            match wake.recv_timeout(INTERVAL) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => (),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
}

fn check(app: &AppHandle) -> Result<()> {
    let state = app.state::<App>();
    let settings = Settings::load(&state.store)?;
    let volumes = volumes::list()?;
    alerts::record(&state.store, &volumes, now())?;
    tray::show(app, &volumes, &settings)?;
    let mut reported = alerts::reported(&state.store)?;
    let before = reported.clone();
    let mut delivered = true;
    for alert in alerts::evaluate(&mut reported, &volumes, &settings) {
        let (title, body) = message(&state, &alert);
        delivered &=
            state::settle(app, Area::Notification, notify::send(app, &title, &body)).is_some();
    }
    if delivered && reported != before {
        alerts::save_reported(&state.store, &reported)?;
    }
    state::emit(app, "space", ());
    if lock(&state.scan).is_none()
        && let Some(volume) = due(&state, &volumes, &settings)?
    {
        scanner::start(app, volume, true, |app, _| {
            // Another drive may be waiting for its turn.
            wake_up(app);
        })?;
    }
    Ok(())
}

pub fn wake_up(app: &AppHandle) {
    if app.state::<App>().wake.send(()).is_err() {
        eprintln!("LitterBox: the monitor stopped");
    }
}

fn message(state: &App, alert: &Alert) -> (String, String) {
    let title = format!("{} is almost full", alert.name);
    let mut body = format!("{} left ({:.0}%).", human(alert.free), alert.free_percent);
    // The warning matters more than its details, so it is sent without them when they fail.
    match grown(state, &alert.mount) {
        Ok(Some(grown)) => body += &format!(" {grown}"),
        Ok(None) => (),
        Err(error) => eprintln!("LitterBox: cannot say what grew: {error:#}"),
    }
    (title, body)
}

fn grown(state: &App, mount: &str) -> Result<Option<String>> {
    let Some(explained) = state.explained(mount)? else {
        return Ok(None);
    };
    let changes = changes::since(&state.store, &explained.view, 7, &explained.knowledge)?;
    let largest = changes.and_then(|changes| changes.items.into_iter().find(|item| item.delta > 0));
    Ok(largest.map(|change| {
        format!(
            "{} ({}) grew the most: {}.",
            change.owner,
            change.title,
            human(change.delta.unsigned_abs())
        )
    }))
}

/// The next watched drive whose scan is too old.
fn due<'v>(state: &App, volumes: &'v [Volume], settings: &Settings) -> Result<Option<&'v Volume>> {
    static TRIED: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);
    let interval = match settings.schedule {
        Schedule::Daily => DAY,
        Schedule::Weekly => 7 * DAY,
        Schedule::Off => return Ok(None),
    };
    let now = now();
    for volume in volumes.iter().filter(|volume| settings.watches(volume)) {
        let last = snapshot::history(&state.store, &volume.mount)?.pop();
        if last.is_some_and(|last| now - last < interval) {
            continue;
        }
        let mut tried = lock(&TRIED);
        let tried = tried.get_or_insert_default();
        if tried.get(&volume.mount).is_none_or(|at| now - at >= RETRY) {
            tried.insert(volume.mount.clone(), now);
            return Ok(Some(volume));
        }
    }
    Ok(None)
}
