//! The `litterbox` command. People can use it, but it is mostly for AI agents.
mod output;

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use litterbox_core::{
    alerts,
    catalog::Safety,
    changes, cleanup, notes,
    notes::Note,
    now,
    report::{Item, Knowledge, View},
    request::{self, OpenRequest},
    scan::Progress,
    settings::Settings,
    snapshot,
    store::Store,
    trash,
    volumes::{self, Volume},
};
use serde::Serialize;
#[cfg(windows)]
use std::path::PathBuf;
use std::{
    path::Path,
    process::{Command, ExitCode},
    sync::{Arc, Mutex, MutexGuard, Once, PoisonError, atomic::Ordering},
    time::Duration,
};

/// Finds out what fills your drives, explains it, and clears what is safe to clear.
///
/// Answers come from the last saved scan, so they are instant. Every answer says how old that
/// scan is; add --fresh to scan first. Only `clean --apply` changes anything on your drives: it moves
/// things to the Trash.
#[derive(Parser)]
#[command(version, max_term_width = 100)]
struct Cli {
    /// Print JSON. Sizes are bytes and times are Unix seconds.
    #[arg(long, global = true)]
    json: bool,
    /// Scan the drive before answering. Takes about half a minute.
    #[arg(long, global = true)]
    fresh: bool,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Show free space on every drive, with a forecast
    Status,
    /// Scan a drive and save the result
    Scan {
        /// Mount point, name or drive letter [default: the startup drive]
        drive: Option<String>,
        /// Use low priority, for scans nobody is waiting for
        #[arg(long)]
        background: bool,
        /// Print progress as JSON lines
        #[arg(long)]
        progress: bool,
    },
    /// Show what uses the space on a drive, grouped by owner
    Report {
        drive: Option<String>,
        /// Number of owners to print; --json always has everything
        #[arg(long, default_value_t = 20)]
        top: usize,
    },
    /// Explain a folder or file and list the largest things in it
    Explain { path: String },
    /// Show what grew and shrank since an earlier scan
    Changes {
        drive: Option<String>,
        /// Compare with the scan from about this many days ago
        #[arg(long, default_value_t = 7)]
        days: u32,
    },
    /// List what can be cleared, drive by drive
    Wins {
        /// Mount point, name or drive letter [default: every drive that was scanned]
        drive: Option<String>,
    },
    /// Move items from `wins` to the Trash. Only shows what would happen unless --apply is given
    Clean {
        /// Paths from `wins`
        paths: Vec<String>,
        /// Take everything that is safe and not in use
        #[arg(long, conflicts_with = "paths")]
        safe: bool,
        /// Really clear them. Needs "Agents may clear safe items" in the app's settings
        #[arg(long)]
        apply: bool,
    },
    /// List what is in the Trash of every drive
    Trash,
    /// Save what a folder or file is, so LitterBox can show it
    Note {
        path: String,
        /// A short name
        #[arg(long, required_unless_present = "remove")]
        title: Option<String>,
        /// What it is and what made it, in a sentence or two
        #[arg(long, required_unless_present = "remove")]
        what: Option<String>,
        /// Whether it can go
        #[arg(long)]
        safety: Option<NoteSafety>,
        /// Who is writing this
        #[arg(long, required_unless_present = "remove")]
        by: Option<String>,
        /// Delete the note instead
        #[arg(long, conflicts_with_all = ["title", "what", "safety", "by"])]
        remove: bool,
    },
    /// Open the app, optionally with items ticked for a person to review and clear
    Open {
        /// Paths from `wins` to tick
        #[arg(long, num_args = 1..)]
        select: Vec<String>,
        /// A folder to show
        #[arg(long)]
        browse: Option<String>,
    },
    /// Install a new version after the app quit. The app runs this itself
    #[cfg(windows)]
    #[command(hide = true)]
    FinishUpdate {
        folder: PathBuf,
        setup: PathBuf,
        /// Open the window afterwards
        #[arg(long)]
        window: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum NoteSafety {
    Safe,
    Check,
    Keep,
}

fn main() -> ExitCode {
    match run(&Cli::parse()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("litterbox: {error:#}");
            ExitCode::FAILURE
        }
    }
}

struct Session {
    store: Store,
    volumes: Vec<Volume>,
}

impl Session {
    fn volume(&self, name: Option<&str>) -> Result<&Volume> {
        match name {
            Some(name) => volumes::find(&self.volumes, name),
            None => self
                .volumes
                .iter()
                .find(|volume| volume.kind == volumes::VolumeKind::Startup)
                .context("Cannot find the startup drive"),
        }
    }
    fn view(&self, volume: &Volume, knowledge: &Knowledge, fresh: bool) -> Result<View> {
        if fresh {
            scan(&self.store, volume, false, false)?;
        }
        let snapshot = snapshot::latest(&self.store, volume)?.with_context(|| {
            format!(
                "{} was never scanned here. Run: litterbox scan \"{}\"",
                volume.name, volume.mount
            )
        })?;
        Ok(View::new(snapshot, knowledge))
    }
    /// Every drive that has a saved scan.
    fn views(&self, knowledge: &Knowledge, fresh: bool) -> Result<Vec<View>> {
        let mut views = Vec::new();
        for volume in &self.volumes {
            if fresh && !snapshot::history(&self.store, volume)?.is_empty() {
                scan(&self.store, volume, false, false)?;
            }
            if let Some(snapshot) = snapshot::latest(&self.store, volume)? {
                views.push(View::new(snapshot, knowledge));
            }
        }
        ensure!(
            !views.is_empty(),
            "No drive was scanned yet. Run: litterbox scan"
        );
        Ok(views)
    }
}

fn print_json(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn run(cli: &Cli) -> Result<ExitCode> {
    // Nothing about the drives may keep the app from starting again.
    #[cfg(windows)]
    if let Commands::FinishUpdate {
        folder,
        setup,
        window,
    } = &cli.command
    {
        litterbox_core::update::finish(&Store::open()?, folder, setup, *window)?;
        return Ok(ExitCode::SUCCESS);
    }
    let context = Session {
        store: Store::open()?,
        volumes: volumes::list()?,
    };
    let store = &context.store;
    let mut code = ExitCode::SUCCESS;
    match &cli.command {
        Commands::Status => {
            let samples = alerts::samples(store)?;
            let mut drives = Vec::new();
            for volume in &context.volumes {
                let history = samples.get(&volume.id).map_or(&[][..], Vec::as_slice);
                drives.push(output::Status {
                    mount: &volume.mount,
                    name: &volume.name,
                    kind: volume.kind,
                    total: volume.total,
                    free: volume.free,
                    free_percent: volume.free_percent(),
                    scanned_at: snapshot::history(store, volume)?.pop(),
                    days_until_10_percent: alerts::days_left(history, volume.total / 10),
                });
            }
            if cli.json {
                print_json(&drives)?
            } else {
                output::status(&drives)
            }
        }
        Commands::Scan {
            drive,
            background,
            progress,
        } => {
            let volume = context.volume(drive.as_deref())?;
            scan(store, volume, *background, *progress)?;
            if !progress {
                let view = context.view(volume, &Knowledge::load(store)?, false)?;
                if cli.json {
                    print_json(&view.report)?
                } else {
                    output::report(&view.report, 20)
                }
            }
        }
        Commands::Report { drive, top } => {
            let volume = context.volume(drive.as_deref())?;
            let view = context.view(volume, &Knowledge::load(store)?, cli.fresh)?;
            if cli.json {
                print_json(&view.report)?
            } else {
                output::report(&view.report, *top)
            }
        }
        Commands::Explain { path } => {
            let path = absolute(path)?;
            let volume = volumes::containing(&context.volumes, &path)
                .with_context(|| format!("{path} is not on a drive LitterBox knows"))?;
            let knowledge = Knowledge::load(store)?;
            let view = context.view(volume, &knowledge, cli.fresh)?;
            let found = view.explain(&path, &knowledge).with_context(|| {
                format!(
                    "{path} was not in the scan from {}. It is new, or smaller than 4 MB. Try --fresh",
                    output::age(view.report.scanned_at)
                )
            })?;
            if cli.json {
                #[derive(Serialize)]
                struct Answer<'a> {
                    scanned_at: i64,
                    #[serde(flatten)]
                    found: &'a litterbox_core::report::Explanation,
                }
                print_json(&Answer {
                    scanned_at: view.report.scanned_at,
                    found: &found,
                })?;
            } else {
                output::explanation(&found, view.report.scanned_at);
            }
        }
        Commands::Changes { drive, days } => {
            let volume = context.volume(drive.as_deref())?;
            let knowledge = Knowledge::load(store)?;
            let view = context.view(volume, &knowledge, cli.fresh)?;
            let changes = changes::since(store, &view, *days, &knowledge)?
                .context("There is only one scan so far, so there is nothing to compare with")?;
            if cli.json {
                print_json(&changes)?
            } else {
                output::changes(&changes)
            }
        }
        Commands::Wins { drive } => {
            let knowledge = Knowledge::load(store)?;
            let views = match drive {
                Some(drive) => {
                    vec![context.view(context.volume(Some(drive))?, &knowledge, cli.fresh)?]
                }
                None => context.views(&knowledge, cli.fresh)?,
            };
            let mut drives = Vec::new();
            for view in &views {
                let mut items = cleanup::wins(view);
                items.sort_by_key(|item| (!item.suggested, std::cmp::Reverse(item.freeable)));
                drives.push((&view.report, items));
            }
            if cli.json {
                let all = drives.iter().flat_map(|(report, items)| {
                    let mount = &report.mount;
                    items.iter().map(move |item| output::Win { mount, item })
                });
                print_json(&all.collect::<Vec<_>>())?
            } else {
                for (report, items) in &drives {
                    output::wins(&report.name, items);
                }
            }
        }
        Commands::Clean { paths, safe, apply } => {
            code = clean(&context, cli, paths, *safe, *apply)?;
        }
        Commands::Trash => {
            let mut drives = Vec::new();
            for volume in &context.volumes {
                drives.push(output::Trash {
                    mount: &volume.mount,
                    items: trash::list(store, volume)?,
                });
            }
            if cli.json {
                print_json(&drives)?
            } else {
                output::trash(&drives)
            }
        }
        Commands::Note {
            path, remove: true, ..
        } => notes::remove(store, &absolute(path)?)?,
        Commands::Note {
            path,
            title,
            what,
            safety,
            by,
            ..
        } => {
            let text = |value: &Option<String>| value.clone().unwrap_or_default();
            let safety = safety.map(|safety| match safety {
                NoteSafety::Safe => Safety::Safe,
                NoteSafety::Check => Safety::Check,
                NoteSafety::Keep => Safety::Keep,
            });
            let path = absolute(path)?;
            ensure!(Path::new(&path).exists(), "{path} does not exist");
            let note = Note {
                title: text(title),
                what: text(what),
                safety,
                by: text(by),
                at: now(),
            };
            notes::save(store, &path, note)?;
        }
        Commands::Open { select, browse } => {
            let select = select
                .iter()
                .map(|path| absolute(path))
                .collect::<Result<_>>()?;
            let browse = browse.as_deref().map(absolute).transpose()?;
            request::send(store, &OpenRequest { select, browse })?;
            open_app()?;
        }
        #[cfg(windows)]
        Commands::FinishUpdate { .. } => unreachable!("handled before looking at any drive"),
    }
    Ok(code)
}

fn absolute(path: &str) -> Result<String> {
    let path = std::path::absolute(path).with_context(|| format!("Cannot read the path {path}"))?;
    let mut text = path.to_string_lossy().into_owned();
    // Windows also accepts `c:\`, but scans say `C:\`.
    if cfg!(windows) && text.as_bytes().get(1) == Some(&b':') {
        text[..1].make_ascii_uppercase();
    }
    let trimmed = text.trim_end_matches(['/', '\\']);
    // `/` and `C:\` keep their separator.
    let root = path.parent().is_none();
    Ok(if root { text } else { trimmed.into() })
}

/// The scan that Ctrl-C stops. Without one, Ctrl-C ends the program as usual.
static SCANNING: Mutex<Option<Arc<Progress>>> = Mutex::new(None);

struct Interruptible;
impl Interruptible {
    fn new(progress: &Arc<Progress>) -> Result<Self> {
        static HANDLER: Once = Once::new();
        let mut installed = Ok(());
        HANDLER.call_once(|| {
            installed = ctrlc::set_handler(|| match &*scanning() {
                Some(progress) => progress.cancelled.store(true, Ordering::Relaxed),
                None => std::process::exit(130),
            });
        });
        installed.context("Cannot listen for Ctrl-C")?;
        *scanning() = Some(Arc::clone(progress));
        Ok(Self)
    }
}
impl Drop for Interruptible {
    fn drop(&mut self) {
        *scanning() = None;
    }
}
fn scanning() -> MutexGuard<'static, Option<Arc<Progress>>> {
    SCANNING.lock().unwrap_or_else(PoisonError::into_inner)
}

fn scan(store: &Store, volume: &Volume, background: bool, lines: bool) -> Result<()> {
    let _busy = store.busy()?;
    let progress = Arc::new(Progress::default());
    let _interruptible = Interruptible::new(&progress)?;
    let places = litterbox_core::places::Places::current()?;
    let result = std::thread::scope(|scope| {
        let worker = scope.spawn(|| snapshot::take(volume, &places, background, &progress));
        while !worker.is_finished() {
            if lines {
                let (files, bytes) = (
                    progress.files.load(Ordering::Relaxed),
                    progress.bytes.load(Ordering::Relaxed),
                );
                println!("{}", serde_json::json!({ "files": files, "bytes": bytes }));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        worker.join()
    });
    let snapshot = result.map_err(|_| anyhow::anyhow!("The scan crashed"))??;
    snapshot::save(store, &snapshot)
}

fn clean(
    context: &Session,
    cli: &Cli,
    paths: &[String],
    safe: bool,
    apply: bool,
) -> Result<ExitCode> {
    ensure!(
        safe || !paths.is_empty(),
        "Name the paths to clear, or use --safe"
    );
    let knowledge = Knowledge::load(&context.store)?;
    let views = context.views(&knowledge, cli.fresh)?;
    let paths = paths
        .iter()
        .map(|path| absolute(path))
        .collect::<Result<Vec<_>>>()?;
    let mut chosen: Vec<(&View, Vec<&Item>)> = Vec::new();
    for view in &views {
        let wins = cleanup::wins(view).into_iter();
        chosen.push((
            view,
            wins.filter(|item| {
                if safe {
                    item.suggested
                } else {
                    paths.contains(&item.path)
                }
            })
            .collect(),
        ));
    }
    let known: Vec<&Item> = chosen
        .iter()
        .flat_map(|(_, items)| items)
        .copied()
        .collect();
    if let Some(path) = paths
        .iter()
        .find(|path| !known.iter().any(|item| item.path == **path))
    {
        bail!("{path} is not in `litterbox wins`, so LitterBox cannot clear it");
    }
    if !apply {
        if cli.json {
            print_json(&known)?
        } else {
            output::plan(&known)
        }
        return Ok(ExitCode::SUCCESS);
    }
    cleanup::agent_may_clear(&Settings::load(&context.store)?, &known)?;
    let _busy = context.store.busy()?;
    let mut outcomes = Vec::new();
    for (view, items) in &chosen {
        let choices: Vec<cleanup::Choice> = items.iter().map(|item| (*item).into()).collect();
        let cleared = cleanup::clear(view, &choices, &knowledge, &context.store, |_| ());
        outcomes.extend(cleared);
    }
    if cli.json {
        print_json(&outcomes)?
    } else {
        output::outcomes(&outcomes)
    }
    let failed = outcomes.iter().any(|outcome| outcome.error.is_some());
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// The app is next to this program, also when it was started through a symlink.
fn open_app() -> Result<()> {
    let own = std::env::current_exe()?.canonicalize()?;
    let folder = own.parent().context("Cannot find the app")?;
    #[cfg(target_os = "macos")]
    let mut command = {
        let bundle = folder
            .ancestors()
            .find(|path| path.extension().is_some_and(|end| end == "app"));
        let mut command = Command::new("/usr/bin/open");
        command.arg(bundle.context("This copy of litterbox is not part of the app")?);
        command
    };
    #[cfg(not(target_os = "macos"))]
    let mut command = {
        let app = folder.join("litterbox-desktop.exe");
        ensure!(
            app.exists(),
            "This copy of litterbox is not part of the app"
        );
        Command::new(app)
    };
    #[cfg(target_os = "macos")]
    ensure!(command.status()?.success(), "Cannot open the app");
    #[cfg(not(target_os = "macos"))]
    command.spawn().context("Cannot open the app")?;
    Ok(())
}
