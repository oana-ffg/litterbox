//! Watches free space, warns, and keeps scans up to date.
use crate::{
    notify, scanner,
    state::{self, App, Area, lock},
    tray,
};
use anyhow::Result;
use litterbox_core::{
    DAY, alerts,
    alerts::{Alert, Reported},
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
        let mut levels = None;
        loop {
            state::settle(&app, Area::Monitor, check(&app, &mut levels));
            match wake.recv_timeout(INTERVAL) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => (),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
}

/// Which warnings were shown. Kept here as well as in a file, so a full drive that cannot save it
/// does not warn every minute.
struct Levels {
    reported: Reported,
    saved: Reported,
}

fn check(app: &AppHandle, levels: &mut Option<Levels>) -> Result<()> {
    let state = app.state::<App>();
    let settings = Settings::load(&state.store)?;
    let volumes = volumes::list()?;
    let levels = match levels {
        Some(levels) => levels,
        None => {
            let saved = alerts::reported(&state.store)?;
            levels.insert(Levels {
                reported: saved.clone(),
                saved,
            })
        }
    };
    // Warnings come first. Nothing that fails afterwards may hold them back.
    let warned = warn(app, &volumes, &settings, levels);
    alerts::record(&state.store, &volumes, now())?;
    warned?;
    tray::show(app, &volumes, &settings)?;
    state::emit(app, "space", ());
    if lock(&state.scan).is_none()
        && let Some(volume) = due(&state, &volumes, &settings)?
    {
        // Another drive may be waiting for its turn afterwards.
        scanner::start(app, volume, true, wake_up)?;
    }
    Ok(())
}

fn warn(
    app: &AppHandle,
    volumes: &[Volume],
    settings: &Settings,
    Levels { reported, saved }: &mut Levels,
) -> Result<()> {
    let state = app.state::<App>();
    let before = reported.clone();
    let alerts = alerts::evaluate(reported, volumes, settings);
    let mut problem = None;
    for alert in &alerts {
        let (title, body) = message(&state, alert);
        if let Err(error) = notify::send(app, &title, &body) {
            problem = Some(error);
            // Try this one again next time.
            match before.get(&alert.volume.id) {
                Some(level) => reported.insert(alert.volume.id.clone(), *level),
                None => reported.remove(&alert.volume.id),
            };
        }
    }
    if problem.is_some() || !alerts.is_empty() {
        state::settle(app, Area::Notification, problem.map_or(Ok(()), Err));
    }
    if reported != saved {
        alerts::save_reported(&state.store, reported)?;
        saved.clone_from(reported);
    }
    Ok(())
}

pub fn wake_up(app: &AppHandle) {
    if app.state::<App>().wake.send(()).is_err() {
        eprintln!("LitterBox: the monitor stopped");
    }
}

fn message(state: &App, alert: &Alert) -> (String, String) {
    let volume = &alert.volume;
    let title = format!("{} is almost full", volume.name);
    let mut body = format!(
        "{} left ({:.0}%).",
        human(volume.free),
        volume.free_percent()
    );
    // The warning matters more than its details, so it is sent without them when they fail.
    match grown(state, volume) {
        Ok(Some(grown)) => body += &format!(" {grown}"),
        Ok(None) => (),
        Err(error) => eprintln!("LitterBox: cannot say what grew: {error:#}"),
    }
    (title, body)
}

fn grown(state: &App, volume: &Volume) -> Result<Option<String>> {
    let Some(explained) = state.explained(volume)? else {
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
        let last = snapshot::history(&state.store, volume)?.pop();
        if last.is_some_and(|last| now - last < interval) {
            continue;
        }
        let mut tried = lock(&TRIED);
        let tried = tried.get_or_insert_default();
        if tried.get(&volume.id).is_none_or(|at| now - at >= RETRY) {
            // An agent may be scanning, or an update is just finishing. Then this waits its turn.
            if state.store.try_busy()?.is_none() {
                return Ok(None);
            }
            tried.insert(volume.id.clone(), now);
            return Ok(Some(volume));
        }
    }
    Ok(None)
}
