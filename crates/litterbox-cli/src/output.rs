//! Plain-text output for people.
use litterbox_core::{
    DAY,
    catalog::Safety,
    changes::Changes,
    cleanup::Outcome,
    human, now,
    report::{Explanation, Item, Report},
    trash::Trashed,
    volumes::VolumeKind,
};
use serde::Serialize;
use std::fmt::Write;

#[derive(Serialize)]
pub struct Status<'a> {
    pub mount: &'a str,
    pub name: &'a str,
    pub kind: VolumeKind,
    pub total: u64,
    pub free: u64,
    pub free_percent: f64,
    pub scanned_at: Option<i64>,
    pub days_until_10_percent: Option<u32>,
}
#[derive(Serialize)]
pub struct Win<'a> {
    pub mount: &'a str,
    #[serde(flatten)]
    pub item: &'a Item,
}
#[derive(Serialize)]
pub struct Trash<'a> {
    pub mount: &'a str,
    pub items: Vec<Trashed>,
}

pub fn age(time: i64) -> String {
    match now() - time {
        ..120 => "just now".into(),
        seconds @ ..7200 => format!("{} minutes ago", seconds / 60),
        seconds @ ..172_800 => format!("{} hours ago", seconds / 3600),
        seconds => format!("{} days ago", seconds / DAY),
    }
}

pub fn status(drives: &[Status]) {
    for drive in drives {
        let mut line = format!(
            "{}: {} free of {} ({:.0}%)",
            drive.name,
            human(drive.free),
            human(drive.total),
            drive.free_percent
        );
        if let Some(days) = drive.days_until_10_percent {
            write!(line, ", about {days} days until 10%").expect("writing to a string works");
        }
        match drive.scanned_at {
            Some(time) => println!("{line}, scanned {}", age(time)),
            None => println!("{line}, never scanned"),
        }
    }
}

fn safety(safety: Safety) -> &'static str {
    match safety {
        Safety::Safe => "safe to clear",
        Safety::Check => "check first",
        Safety::Keep => "keep",
        Safety::System => "system",
    }
}

pub fn report(report: &Report, top: usize) {
    println!(
        "{}: {} used, {} free of {}. Scanned {}.",
        report.name,
        human(report.used),
        human(report.free),
        human(report.total),
        age(report.scanned_at)
    );
    if !report.complete_access {
        println!("Without Full Disk Access, personal folders are missing from this scan.");
    }
    for owner in report.owners.iter().take(top) {
        println!("\n{:>9}  {}", human(owner.size), owner.name);
        for item in report
            .items
            .iter()
            .filter(|item| item.owner == owner.name)
            .take(6)
        {
            println!(
                "{:>9}    {} [{}] {}",
                human(item.size),
                item.title,
                safety(item.safety),
                item.path
            );
        }
    }
    println!();
    for part in &report.reserved {
        println!("{:>9}  {}", human(part.size), part.title);
    }
    println!(
        "{:>9}  Not visible to LitterBox: protected files, snapshots and file system overhead",
        human(report.unexplained)
    );
}

pub fn explanation(found: &Explanation, scanned_at: i64) {
    let Explanation { item, .. } = found;
    println!(
        "{}: {} (scanned {})",
        found.path,
        human(found.size),
        age(scanned_at)
    );
    if found.freeable < found.size / 100 * 95 {
        println!(
            "Deleting it would free only {}, because other files share its storage.",
            human(found.freeable)
        );
    }
    if let Some(note) = &found.note {
        println!(
            "Note by {}, {}: {}. {}",
            note.by,
            age(note.at),
            note.title,
            note.what
        );
    }
    let place = if found.is_item { "" } else { "Part of " };
    println!(
        "{place}{}: {} [{}]\n{}",
        item.owner,
        item.title,
        safety(item.safety),
        item.what
    );
    for line in [&item.effect, &item.tip].into_iter().flatten() {
        println!("{line}");
    }
    println!();
    for entry in found.entries.iter().take(25) {
        let title = entry
            .title
            .as_ref()
            .map(|title| format!("  ({title})"))
            .unwrap_or_default();
        println!("{:>9}  {}{title}", human(entry.size), entry.name);
    }
    let rest: u64 = found.entries.iter().skip(25).map(|entry| entry.size).sum();
    if rest + found.smaller > 0 {
        println!("{:>9}  Everything else", human(rest + found.smaller));
    }
}

fn signed(delta: i64) -> String {
    format!(
        "{}{}",
        if delta < 0 { "-" } else { "+" },
        human(delta.unsigned_abs())
    )
}

pub fn changes(changes: &Changes) {
    println!(
        "Used space changed by {} since {}.\n",
        signed(changes.used_delta),
        age(changes.from)
    );
    for change in changes.items.iter().take(30) {
        let place = change.mostly_in.as_ref().unwrap_or(&change.path);
        println!(
            "{:>9}  {}: {}  {place}",
            signed(change.delta),
            change.owner,
            change.title
        );
    }
}

pub fn wins(drive: &str, items: &[&Item]) {
    let total: u64 = items
        .iter()
        .filter(|item| item.suggested)
        .map(|item| item.freeable)
        .sum();
    println!("{drive}: {} is safe to clear now.", human(total));
    // One line per kind of item, because there can be hundreds of build folders.
    let mut groups: Vec<(&Item, bool, Vec<&Item>)> = Vec::new();
    for item in items {
        match groups
            .iter_mut()
            .find(|(first, ready, _)| first.rule == item.rule && *ready == item.suggested)
        {
            Some((.., members)) => members.push(item),
            None => groups.push((item, item.suggested, vec![item])),
        }
    }
    let sum = |members: &[&Item]| members.iter().map(|item| item.freeable).sum::<u64>();
    groups.sort_by_key(|(_, ready, members)| (!ready, std::cmp::Reverse(sum(members))));
    for (first, _, members) in &groups {
        let state = if first.recent {
            "in use recently"
        } else {
            safety(first.safety)
        };
        let size = human(sum(members));
        if let [only] = members.as_slice() {
            println!(
                "{size:>9}  [{state}] {}: {}  {}",
                only.owner, only.title, only.path
            );
            continue;
        }
        println!(
            "{size:>9}  [{state}] {}: {} ({} folders)",
            first.owner,
            first.group,
            members.len()
        );
        for item in members.iter().take(5) {
            println!("{:>9}    {}", human(item.freeable), item.path);
        }
    }
}

pub fn plan(items: &[&Item]) {
    println!("Nothing was changed. With --apply, this would move to the Trash:");
    for item in items {
        let effect = item.effect.as_deref().unwrap_or_default();
        println!(
            "{:>9}  {}: {}  {}\n           {effect}",
            human(item.freeable),
            item.owner,
            item.title,
            item.path
        );
    }
}

pub fn outcomes(outcomes: &[Outcome]) {
    for outcome in outcomes {
        let size = human(outcome.trashed);
        match &outcome.error {
            None => println!("{size:>9}  {}", outcome.title),
            Some(error) => println!("{size:>9}  {}: {error}", outcome.title),
        }
    }
    let trashed = outcomes.iter().map(|outcome| outcome.trashed).sum();
    println!("{} moved to the Trash.", human(trashed));
    if trashed > 0 {
        let known = outcomes.iter().filter(|outcome| outcome.trash.is_some());
        println!(
            "It uses space until the Trash is emptied. The app can put back {}.",
            human(known.map(|outcome| outcome.trashed).sum())
        );
    }
}

pub fn trash(drives: &[Trash]) {
    for drive in drives.iter().filter(|drive| !drive.items.is_empty()) {
        println!(
            "{}: {}",
            drive.mount,
            human(drive.items.iter().map(|item| item.size).sum())
        );
        for item in drive.items.iter().take(20) {
            println!(
                "{:>9}  {}  ({})",
                human(item.size),
                item.name,
                item.trashed_at.map_or("no date".into(), age)
            );
        }
    }
}
