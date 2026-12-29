//! Sends the problems people report to the developer, and nothing they did not see first.
//! The service is described in the protocol of `firefun-issue-intake`.
use crate::state::{App, lock};
use anyhow::{Context, Result, bail, ensure};
use litterbox_core::{human, now, places, settings::Settings, volumes};
use regex_lite::Regex;
use reqwest::{StatusCode, blocking::Client};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{fmt::Write, time::Duration};
use sysinfo::System;
use tauri::{AppHandle, Manager};

const SERVICE: &str = "https://issue-intake.firefungames.workers.dev/v1";

/// What the form shows, and what is sent with a report.
#[derive(Serialize)]
pub struct Details {
    version: String,
    system: String,
    diagnostics: String,
}

#[derive(Deserialize)]
pub struct Report {
    /// Stays the same when the same report is sent again, so it arrives once.
    id: String,
    message: String,
    reply_to: String,
    /// Exactly as the form showed them, or nothing.
    diagnostics: Option<String>,
}

pub fn details(app: &AppHandle) -> Result<Details> {
    Ok(Details {
        version: app.package_info().version.to_string(),
        system: litterbox_core::system(),
        diagnostics: diagnostics(app)?,
    })
}

/// Only sizes, choices, and problems without paths or names.
fn diagnostics(app: &AppHandle) -> Result<String> {
    let state = app.state::<App>();
    let settings = Settings::load(&state.store)?;
    let volumes = volumes::list()?;
    let mut text = format!(
        "Access to all files: {}\nWarnings at: {:?}%\nBackground scans: {:?}\nAgent: {:?}\nAgents may clear: {}\nAutomatic updates: {}\n",
        places::full_disk_access(),
        settings.warn_at,
        settings.schedule,
        settings.ask_with,
        settings.agents_may_clean,
        settings.update_automatically,
    );
    for volume in &volumes {
        let scan = match state.explained(volume)? {
            Some(explained) => {
                let report = &explained.view.report;
                format!(
                    "scanned {} hours ago, {} items, {} unexplained, {} unreadable",
                    (now() - report.scanned_at) / 3600,
                    report.items.len(),
                    human(report.unexplained),
                    report.unread.len(),
                )
            }
            None => "never scanned".into(),
        };
        writeln!(
            text,
            "Drive ({:?}): {} of {} free, {scan}",
            volume.kind,
            human(volume.free),
            human(volume.total),
        )?;
    }
    let mut names: Vec<String> = volumes.into_iter().map(|volume| volume.name).collect();
    names.extend(
        ["USER", "USERNAME"]
            .iter()
            .filter_map(|name| std::env::var(name).ok()),
    );
    names.extend(System::host_name());
    for (area, problem) in &*lock(&state.problems) {
        writeln!(text, "Problem ({area:?}): {}", redact(problem, &names))?;
    }
    Ok(text)
}

/// Removes paths and names from a message. Paths can contain anything, so all that follows the
/// start of one goes too, except for the reason at the end.
fn redact(message: &str, names: &[String]) -> String {
    let path = Regex::new(r"[/~\\]|[A-Za-z]:\\").expect("this pattern is valid");
    let mut text = String::new();
    for line in message.lines() {
        match path.find(line) {
            None => text += line,
            Some(found) => {
                text += &line[..found.start()];
                text += "[path]";
                let reason = line[found.start()..].rsplit_once(": ");
                if let Some((_, reason)) = reason.filter(|(_, reason)| !path.is_match(reason)) {
                    text += ": ";
                    text += reason;
                }
            }
        }
        text.push(' ');
    }
    for name in names.iter().filter(|name| !name.trim().is_empty()) {
        let name = Regex::new(&format!("(?i){}", regex_lite::escape(name.trim())));
        text = name
            .expect("an escaped name is a valid pattern")
            .replace_all(&text, "[name]")
            .into_owned();
    }
    text.trim_end().into()
}

#[derive(Deserialize)]
struct Challenge {
    token: String,
    difficulty: u32,
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Refusal {
    error: String,
    message: String,
    retry_after_seconds: Option<u64>,
}

pub fn send(app: &AppHandle, report: &Report) -> Result<()> {
    let client = Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let version = app.package_info().version.to_string();
    let mut refusal = Refusal::default();
    // The service may reject a challenge that got too old, and a new one is free.
    for _ in 0..2 {
        let answer = client.get(format!("{SERVICE}/challenge")).send();
        let answer = answer
            .and_then(|answer| answer.error_for_status()?.json())
            .context("Cannot reach the report service. Try again later");
        let Challenge { token, difficulty } = answer?;
        let answer = client
            .post(format!("{SERVICE}/reports"))
            .json(&json!({
                "reportId": report.id,
                "challengeNonce": solve(&token, difficulty)?,
                "challengeToken": token,
                "project": "litterbox",
                "appVersion": version,
                "os": litterbox_core::system(),
                "message": report.message,
                "replyTo": report.reply_to,
                "includeLogs": report.diagnostics.is_some(),
                "logs": report.diagnostics,
            }))
            .send()
            .context("It is not certain that the report arrived. Send it again; it arrives once")?;
        if answer.status().is_success() {
            return Ok(());
        }
        let status = answer.status();
        // Something in between may answer with a page instead.
        refusal = answer.json().unwrap_or_default();
        match (status, refusal.error.as_str()) {
            // The very same report arrived before.
            (_, "duplicate_report") => return Ok(()),
            (_, "invalid_challenge") => (),
            _ => return Err(refused(status, &refusal)),
        }
    }
    Err(refused(StatusCode::BAD_REQUEST, &refusal))
}

fn refused(status: StatusCode, refusal: &Refusal) -> anyhow::Error {
    let mut text = format!("The report was not sent ({status})");
    if !refusal.message.is_empty() {
        text += &format!(": {}", refusal.message);
    }
    if let Some(seconds) = refusal.retry_after_seconds {
        text += &format!(" Try again in {} minutes.", seconds.div_ceil(60));
    }
    anyhow::anyhow!(text)
}

/// Finds a number that makes the hash start with enough zero bits. It takes a computer a moment, and
/// keeps the service from being flooded.
fn solve(token: &str, difficulty: u32) -> Result<String> {
    ensure!(
        difficulty <= 24,
        "The report service asks for too much work"
    );
    let start = Sha256::new_with_prefix(format!("{token}:"));
    for number in 0..u32::MAX {
        let nonce = number.to_string();
        let hash = start.clone().chain_update(&nonce).finalize();
        let first = u32::from_be_bytes(hash[..4].try_into().expect("a hash has 32 bytes"));
        if first.leading_zeros() >= difficulty {
            return Ok(nonce);
        }
    }
    bail!("Cannot prepare the report")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_hold_no_paths_or_names() {
        let names = ["Sam's Backup".to_string(), "sam".into(), String::new()];
        let clean = |message| redact(message, &names);
        assert_eq!(
            clean("Cannot read /Users/sam/My: secret/plan.txt: Permission denied (os error 13)"),
            "Cannot read [path]: Permission denied (os error 13)"
        );
        assert_eq!(
            clean(r"Cannot open C:\Users\sam\x y.txt"),
            "Cannot open [path]"
        );
        assert_eq!(
            clean(r"Cannot open \\server\share: gone"),
            "Cannot open [path]: gone"
        );
        assert_eq!(clean("Cannot move ~/a: to /b/c"), "Cannot move [path]");
        assert_eq!(
            clean("sam's backup is not connected"),
            "[name] is not connected"
        );
        assert_eq!(clean("First\n/private/thing\nlast"), "First [path] last");
        assert_eq!(
            clean("A scan is already running"),
            "A scan is already running"
        );
    }

    #[test]
    fn solves_what_the_service_asks() {
        let nonce = solve("token", 12).unwrap();
        let hash = Sha256::digest(format!("token:{nonce}"));
        assert!(hash[0] == 0 && hash[1] < 16, "{hash:?}");
        assert!(solve("token", 25).is_err());
    }
}
