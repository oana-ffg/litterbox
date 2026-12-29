//! What the windows can ask for.
use crate::{
    login, monitor, scanner,
    state::{self, App, Area, Explained, ScanStatus, lock},
    windows,
};
use anyhow::{Context, Result};
use litterbox_core::{
    alerts,
    changes::{self, Changes},
    cleanup::{self, Outcome, Running},
    investigate, places,
    report::{Explanation, Item, Report},
    request::{self, OpenRequest},
    settings::Settings,
    trash::{self, Trashed},
    volumes::{self, Volume},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_opener::OpenerExt;

type Answer<T> = std::result::Result<T, String>;

/// Runs slow work away from the windows' thread.
async fn work<T: Send + 'static>(job: impl FnOnce() -> Result<T> + Send + 'static) -> Answer<T> {
    tauri::async_runtime::spawn_blocking(job)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("{error:#}"))
}

#[derive(Serialize)]
pub struct Drive {
    #[serde(flatten)]
    volume: Volume,
    free_percent: f64,
    watched: bool,
    scanned_at: Option<i64>,
    /// Days until the last warning level is reached.
    days_left: Option<u32>,
    /// What can be cleared now without a review.
    ready: u64,
    trash: u64,
}
#[derive(Serialize)]
pub struct Overview {
    windows: bool,
    full_access: bool,
    drives: Vec<Drive>,
    scan: Option<ScanStatus>,
    problems: BTreeMap<Area, String>,
    warn_at: Vec<u8>,
}

#[tauri::command]
pub async fn overview(app: AppHandle) -> Answer<Overview> {
    work(move || {
        let state = app.state::<App>();
        let settings = Settings::load(&state.store)?;
        let samples = alerts::samples(&state.store)?;
        let floor = settings.warn_at.iter().min().copied().unwrap_or(10);
        let mut drives = Vec::new();
        for volume in volumes::list()? {
            let explained = state.explained(&volume.mount)?;
            let items = explained
                .as_ref()
                .map_or(&[][..], |explained| &explained.view.report.items);
            let sum = |keep: &dyn Fn(&&Item) -> bool| {
                items.iter().filter(keep).map(|item| item.freeable).sum()
            };
            let history = samples.get(&volume.mount).map_or(&[][..], Vec::as_slice);
            drives.push(Drive {
                free_percent: volume.free_percent(),
                watched: settings.watches(&volume),
                scanned_at: explained
                    .as_ref()
                    .map(|explained| explained.view.report.scanned_at),
                days_left: alerts::days_left(history, volume.total / 100 * u64::from(floor)),
                ready: sum(&|item| item.suggested),
                trash: sum(&|item| item.kind == litterbox_core::catalog::Kind::Trash),
                volume,
            });
        }
        let scan = lock(&state.scan).as_ref().map(|scan| scan.status.clone());
        Ok(Overview {
            windows: cfg!(windows),
            full_access: places::full_disk_access(),
            drives,
            scan,
            problems: lock(&state.problems).clone(),
            warn_at: settings.warn_at,
        })
    })
    .await
}

fn explained(app: &AppHandle, mount: &str) -> Result<Arc<Explained>> {
    app.state::<App>()
        .explained(mount)?
        .context("This drive was not scanned yet")
}

#[tauri::command]
pub async fn report(app: AppHandle, mount: String) -> Answer<serde_json::Value> {
    work(move || {
        let explained = explained(&app, &mount)?;
        let report: &Report = &explained.view.report;
        Ok(serde_json::to_value(report)?)
    })
    .await
}

fn explain_path(app: &AppHandle, path: &str) -> Result<Explanation> {
    let volumes = volumes::list()?;
    let volume = volumes::containing(&volumes, path).context("This drive is not connected")?;
    let explained = explained(app, &volume.mount)?;
    let found = explained.view.explain(path, &explained.knowledge);
    found.context("This was not in the last scan. It is new, gone, or smaller than 4 MB")
}

#[tauri::command]
pub async fn explain(app: AppHandle, path: String) -> Answer<Explanation> {
    work(move || explain_path(&app, &path)).await
}

#[tauri::command]
pub async fn changes(app: AppHandle, mount: String, days: u32) -> Answer<Option<Changes>> {
    work(move || {
        let explained = explained(&app, &mount)?;
        changes::since(
            &app.state::<App>().store,
            &explained.view,
            days,
            &explained.knowledge,
        )
    })
    .await
}

#[derive(Serialize)]
pub struct Win {
    #[serde(flatten)]
    item: Item,
    mount: String,
    /// Why it cannot be cleared at the moment.
    blocked: Option<String>,
}

#[tauri::command]
pub async fn wins(app: AppHandle) -> Answer<Vec<Win>> {
    work(move || {
        let running = Running::now()?;
        let mut wins = Vec::new();
        for explained in app.state::<App>().all_explained()? {
            wins.extend(cleanup::wins(&explained.view).into_iter().map(|item| Win {
                blocked: running.blocking(item),
                mount: explained.view.report.mount.clone(),
                item: item.clone(),
            }));
        }
        Ok(wins)
    })
    .await
}

#[derive(Deserialize)]
pub struct Discarded {
    mount: String,
    paths: Vec<String>,
}

/// Clears items and permanently deletes things from the Trash.
#[tauri::command]
pub async fn clear(
    app: AppHandle,
    paths: Vec<String>,
    trash: Vec<Discarded>,
) -> Answer<Vec<Outcome>> {
    work(move || {
        let state = app.state::<App>();
        let mut outcomes = Vec::new();
        let mut touched = BTreeSet::new();
        {
            let _busy = state.store.busy()?;
            for Discarded { mount, paths } in trash {
                outcomes.extend(trash::purge(&state::volume(&mount)?, &paths)?);
                touched.insert(mount);
            }
            for explained in state.all_explained()? {
                let view = &explained.view;
                let own: Vec<String> = paths
                    .iter()
                    .filter(|path| view.item(path).is_some())
                    .cloned()
                    .collect();
                if !own.is_empty() {
                    touched.insert(view.report.mount.clone());
                    let done = |outcome: &Outcome| state::emit(&app, "cleared", outcome);
                    outcomes.extend(cleanup::clear(view, &own, &explained.knowledge, done)?);
                }
            }
        }
        rescan(&app, touched.into_iter().collect());
        Ok(outcomes)
    })
    .await
}

/// Scans drives one after the other, so the numbers match again after clearing things.
fn rescan(app: &AppHandle, mut mounts: Vec<String>) {
    let Some(mount) = mounts.pop() else {
        return monitor::wake_up(app);
    };
    let started = state::volume(&mount)
        .and_then(|volume| scanner::start(app, &volume, false, move |app, _| rescan(app, mounts)));
    state::settle(app, Area::Scan, started);
}

#[derive(Serialize)]
pub struct DriveTrash {
    mount: String,
    name: String,
    items: Vec<Trashed>,
    error: Option<String>,
}

#[tauri::command]
pub async fn trash() -> Answer<Vec<DriveTrash>> {
    work(move || {
        let drives = volumes::list()?.into_iter().map(|volume| {
            let (items, error) = match trash::list(&volume) {
                Ok(items) => (items, None),
                Err(error) => (Vec::new(), Some(format!("{error:#}"))),
            };
            DriveTrash {
                mount: volume.mount,
                name: volume.name,
                items,
                error,
            }
        });
        Ok(drives.collect())
    })
    .await
}

#[tauri::command]
pub async fn start_scan(app: AppHandle, mount: String) -> Answer<()> {
    work(move || {
        let volume = state::volume(&mount)?;
        scanner::start(&app, &volume, false, |app, _| monitor::wake_up(app))
    })
    .await
}

#[tauri::command]
pub async fn cancel_scan(app: AppHandle) -> Answer<()> {
    work(move || scanner::cancel(&app)).await
}

#[derive(Serialize)]
pub struct Preferences {
    #[serde(flatten)]
    settings: Settings,
    start_at_login: bool,
    /// Where the `litterbox` command is installed.
    command: Option<String>,
}

#[tauri::command]
pub async fn preferences(app: AppHandle) -> Answer<Preferences> {
    work(move || {
        Ok(Preferences {
            settings: Settings::load(&app.state::<App>().store)?,
            start_at_login: login::enabled(&app)?,
            command: command_file()?
                .exists()
                .then(command_file)
                .transpose()?
                .map(|path| path.display().to_string()),
        })
    })
    .await
}

#[tauri::command]
pub async fn save_settings(app: AppHandle, settings: Settings) -> Answer<()> {
    work(move || {
        settings.save(&app.state::<App>().store)?;
        monitor::wake_up(&app);
        state::changed(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn set_start_at_login(app: AppHandle, enabled: bool) -> Answer<()> {
    work(move || login::set(&app, enabled)).await
}

fn command_file() -> Result<PathBuf> {
    let home = std::env::home_dir().context("Cannot find your home folder")?;
    Ok(home.join(".local").join("bin").join("litterbox"))
}

/// Makes `litterbox` available to terminals and agents.
#[tauri::command]
pub async fn install_command() -> Answer<()> {
    work(|| {
        let (cli, file) = (scanner::cli()?, command_file()?);
        let folder = file
            .parent()
            .context("Cannot find the folder for commands")?;
        std::fs::create_dir_all(folder)
            .with_context(|| format!("Cannot create {}", folder.display()))?;
        link_command(&cli, &file).with_context(|| format!("Cannot create {}", file.display()))
    })
    .await
}
#[cfg(unix)]
fn link_command(cli: &Path, file: &Path) -> std::io::Result<()> {
    if file.is_symlink() {
        std::fs::remove_file(file)?;
    }
    std::os::unix::fs::symlink(cli, file)
}
/// Links need administrator rights on Windows, so this writes one script for PowerShell and cmd,
/// and one for Git Bash.
#[cfg(windows)]
fn link_command(cli: &Path, file: &Path) -> std::io::Result<()> {
    std::fs::write(
        file.with_extension("cmd"),
        format!("@\"{}\" %*\r\n", cli.display()),
    )?;
    std::fs::write(
        file,
        format!("#!/bin/sh\nexec '{}' \"$@\"\n", cli.display()),
    )
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Asked {
    Copied,
    Opened,
}

/// Asks an agent about a folder, or about a whole drive when `path` is its mount point.
#[tauri::command]
pub async fn ask(app: AppHandle, path: String) -> Answer<Asked> {
    work(move || {
        let state = app.state::<App>();
        let cli = if command_file()?.exists() {
            "litterbox".into()
        } else {
            format!("\"{}\"", scanner::cli()?.display())
        };
        let drive = volumes::list()?
            .into_iter()
            .find(|volume| volume.mount == path);
        let prompt = match drive {
            Some(volume) => {
                investigate::about_drive(&explained(&app, &volume.mount)?.view.report, &cli)
            }
            None => investigate::about_path(&explain_path(&app, &path)?, &cli),
        };
        let Some(link) = investigate::link(&prompt, &Settings::load(&state.store)?) else {
            app.clipboard().write_text(prompt)?;
            return Ok(Asked::Copied);
        };
        #[cfg(windows)]
        let opened = open::that_detached(link);
        #[cfg(not(windows))]
        let opened = open::that(link);
        opened.context(
            "Cannot open the agent app. Is it installed? You can choose another one in Settings",
        )?;
        Ok(Asked::Opened)
    })
    .await
}

#[tauri::command]
pub async fn reveal(app: AppHandle, path: String) -> Answer<()> {
    work(move || Ok(app.opener().reveal_item_in_dir(path)?)).await
}

#[tauri::command]
pub async fn open_privacy_settings() -> Answer<()> {
    work(|| {
        let page = "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";
        open::that(page).context("Cannot open System Settings")
    })
    .await
}

/// What the command line asked to show, once.
#[tauri::command]
pub async fn take_request(app: AppHandle) -> Answer<Option<OpenRequest>> {
    work(move || request::take(&app.state::<App>().store)).await
}

#[tauri::command]
pub fn open_main(app: AppHandle) -> Answer<()> {
    windows::open_main(&app).map_err(|error| format!("{error:#}"))
}

#[tauri::command]
pub fn resize_panel(app: AppHandle, height: f64) -> Answer<()> {
    windows::resize_panel(&app, height).map_err(|error| format!("{error:#}"))
}

#[tauri::command]
pub fn dismiss_problem(app: AppHandle, state: State<App>, area: String) {
    lock(&state.problems).retain(|known, _| !format!("{known:?}").eq_ignore_ascii_case(&area));
    state::changed(&app);
}
