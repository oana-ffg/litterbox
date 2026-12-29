//! What the windows can ask for.
use crate::{
    login, monitor, reports, scanner,
    state::{self, App, Area, Explained, ScanStatus, lock},
    updates, windows,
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
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::{AppHandle, Manager, State, WebviewWindow};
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
    app: updates::Status,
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
            let explained = state.explained(&volume)?;
            let items = explained
                .as_ref()
                .map_or(&[][..], |explained| &explained.view.report.items);
            let sum = |keep: &dyn Fn(&&Item) -> bool| {
                items.iter().filter(keep).map(|item| item.freeable).sum()
            };
            let history = samples.get(&volume.id).map_or(&[][..], Vec::as_slice);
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
            app: updates::status(&app),
        })
    })
    .await
}

fn explained(app: &AppHandle, mount: &str) -> Result<Arc<Explained>> {
    app.state::<App>()
        .explained(&state::volume(mount)?)?
        .context("This drive was not scanned yet")
}

#[tauri::command]
pub async fn report(app: AppHandle, mount: String) -> Answer<Value> {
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

/// What a person chose to clear on one drive.
#[derive(Deserialize)]
pub struct Plan {
    mount: String,
    items: Vec<cleanup::Choice>,
    trash: Vec<trash::Choice>,
}

/// Moves items to the Trash and permanently deletes things that already were in it.
#[tauri::command]
pub async fn clear(
    app: AppHandle,
    window: WebviewWindow,
    plans: Vec<Plan>,
) -> Answer<Vec<Outcome>> {
    change_drives(app, window, plans, clear_drive).await
}

/// Puts things in the Trash back where they were.
#[tauri::command]
pub async fn put_back(
    app: AppHandle,
    window: WebviewWindow,
    plans: Vec<Plan>,
) -> Answer<Vec<Outcome>> {
    change_drives(app, window, plans, |app, plan, outcomes| {
        let volume = state::volume(&plan.mount)?;
        let store = &app.state::<App>().store;
        outcomes.extend(trash::restore(store, &volume, &plan.trash));
        Ok(())
    })
    .await
}

async fn change_drives(
    app: AppHandle,
    window: WebviewWindow,
    plans: Vec<Plan>,
    change: fn(&AppHandle, &Plan, &mut Vec<Outcome>) -> Result<()>,
) -> Answer<Vec<Outcome>> {
    if window.label() != windows::MAIN {
        return Err("Only the main window can clear things".into());
    }
    work(move || {
        let busy = app.state::<App>().store.busy()?;
        let mut outcomes = Vec::new();
        for plan in &plans {
            // One drive that fails must not hide what happened on the others.
            if let Err(error) = change(&app, plan, &mut outcomes) {
                outcomes.push(Outcome::failed(&plan.mount, &plan.mount, &error));
            }
        }
        drop(busy);
        rescan(&app, plans.into_iter().map(|plan| plan.mount).collect());
        Ok(outcomes)
    })
    .await
}

fn clear_drive(app: &AppHandle, plan: &Plan, outcomes: &mut Vec<Outcome>) -> Result<()> {
    if !plan.trash.is_empty() {
        outcomes.extend(trash::purge(&state::volume(&plan.mount)?, &plan.trash));
    }
    if !plan.items.is_empty() {
        let explained = explained(app, &plan.mount)?;
        let done = |outcome: &Outcome| state::emit(app, "cleared", outcome);
        outcomes.extend(cleanup::clear(
            &explained.view,
            &plan.items,
            &explained.knowledge,
            &app.state::<App>().store,
            done,
        ));
    }
    Ok(())
}

/// Scans drives one after the other, so the numbers match again after clearing things.
fn rescan(app: &AppHandle, mut mounts: Vec<String>) {
    while let Some(mount) = mounts.pop() {
        let rest = mounts.clone();
        let started = state::volume(&mount)
            .and_then(|volume| scanner::start(app, &volume, false, move |app| rescan(app, rest)));
        let waiting = started.is_ok();
        state::settle(app, Area::Scan, started);
        if waiting {
            return;
        }
    }
    monitor::wake_up(app);
}

#[derive(Serialize)]
pub struct DriveTrash {
    mount: String,
    name: String,
    items: Vec<Trashed>,
    error: Option<String>,
}

#[tauri::command]
pub async fn trash(app: AppHandle) -> Answer<Vec<DriveTrash>> {
    work(move || {
        let store = &app.state::<App>().store;
        let drives = volumes::list()?.into_iter().map(|volume| {
            let (items, error) = match trash::list(store, &volume) {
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
        scanner::start(&app, &volume, false, monitor::wake_up)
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
pub async fn change_settings(app: AppHandle, changes: Map<String, Value>) -> Answer<()> {
    work(move || {
        Settings::change(&app.state::<App>().store, changes)?;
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
/// Refuses to replace a command that something else installed.
fn ensure_own(file: &Path, own: impl Fn(&Path) -> std::io::Result<bool>) -> Result<()> {
    match own(file) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(true) => Ok(()),
        Ok(false) => anyhow::bail!("Another program already has a command with this name"),
        Err(error) => Err(error.into()),
    }
}
#[cfg(unix)]
fn link_command(cli: &Path, file: &Path) -> Result<()> {
    ensure_own(file, |file| {
        Ok(file.symlink_metadata()?.is_symlink()
            && std::fs::read_link(file)?.ends_with("Contents/MacOS/litterbox"))
    })?;
    if file.is_symlink() {
        std::fs::remove_file(file)?;
    }
    Ok(std::os::unix::fs::symlink(cli, file)?)
}
/// Links need administrator rights on Windows, so this writes one script for PowerShell and cmd,
/// and one for Git Bash.
#[cfg(windows)]
fn link_command(cli: &Path, file: &Path) -> Result<()> {
    let cli = cli.display().to_string();
    let scripts = [
        (file.with_extension("cmd"), ["@\"", &cli, "\" %*\r\n"]),
        (
            file.to_path_buf(),
            [
                "#!/bin/sh\nexec '",
                &cli.replace('\'', r"'\''"),
                "' \"$@\"\n",
            ],
        ),
    ];
    for (script, [start, _, end]) in &scripts {
        ensure_own(script, |file| {
            if !file.symlink_metadata()?.is_file() {
                return Ok(false);
            }
            let contents = std::fs::read(file)?;
            let installed = std::str::from_utf8(&contents)
                .ok()
                .and_then(|text| text.strip_prefix(start)?.strip_suffix(end));
            Ok(installed
                .is_some_and(|cli| cli.ends_with(r"\litterbox.exe") && !cli.contains(['\n', '"'])))
        })?;
    }
    for (script, contents) in scripts {
        std::fs::write(script, contents.concat())?;
    }
    Ok(())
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
            investigate::bundled(&scanner::cli()?)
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
pub async fn check_for_update(app: AppHandle) -> Answer<()> {
    work(move || updates::check(&app)).await
}

/// Installs the new version and starts it.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Answer<()> {
    work(move || updates::install(&app, true)).await
}

#[tauri::command]
pub async fn report_details(app: AppHandle) -> Answer<reports::Details> {
    work(move || reports::details(&app)).await
}

#[tauri::command]
pub async fn send_report(app: AppHandle, report: reports::Report) -> Answer<()> {
    work(move || reports::send(&app, &report)).await
}

#[tauri::command]
pub async fn copy_text(app: AppHandle, text: String) -> Answer<()> {
    work(move || Ok(app.clipboard().write_text(text)?)).await
}

#[tauri::command]
pub async fn open_issues() -> Answer<()> {
    work(|| {
        let page = concat!(env!("CARGO_PKG_REPOSITORY"), "/issues");
        open::that_detached(page).context("Cannot open your browser")
    })
    .await
}

#[tauri::command]
pub fn dismiss_problem(app: AppHandle, state: State<App>, area: String) {
    lock(&state.problems).retain(|known, _| !format!("{known:?}").eq_ignore_ascii_case(&area));
    state::changed(&app);
}
