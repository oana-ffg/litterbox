//! Sends the problems people report to the developer, and nothing they did not see first.
//! The service is described in the protocol of `firefun-issue-intake`.
use crate::state::{App, lock};
use anyhow::{Context, Result, bail, ensure};
use litterbox_core::{human, now, places, settings::Settings, volumes};
use reqwest::{StatusCode, blocking::Client};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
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
        // Damaged files are a reason to report something, so they may not get in the way.
        diagnostics: diagnostics(app).unwrap_or_else(|error| {
            format!("Not available{}\n", error_codes(&format!("{error:#}")))
        }),
    })
}

/// Only sizes and choices, and where problems are. Messages can hold names and paths, so they stay out.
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
    for (area, problem) in &*lock(&state.problems) {
        writeln!(text, "Problem: {area:?}{}", error_codes(problem))?;
    }
    Ok(text)
}

/// The system's error numbers in a message, which say a lot and give nothing away.
fn error_codes(message: &str) -> String {
    let codes = message.split("(os error ").skip(1).filter_map(|rest| {
        let (code, _) = rest.split_once(')')?;
        code.parse::<i32>().ok()
    });
    codes.map(|code| format!(", os error {code}")).collect()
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

static SENDING: AtomicBool = AtomicBool::new(false);

pub fn sending() -> bool {
    SENDING.load(Ordering::Relaxed)
}

pub fn send(app: &AppHandle, report: &Report) -> Result<()> {
    SENDING.store(true, Ordering::Relaxed);
    let result = deliver(app, report);
    SENDING.store(false, Ordering::Relaxed);
    result
}

fn deliver(app: &AppHandle, report: &Report) -> Result<()> {
    let client = Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let version = app.package_info().version.to_string();
    let mut refusal = Refusal::default();
    // The service may reject a challenge that got too old, and a new one is free.
    for _ in 0..2 {
        let answer = client
            .get(format!("{SERVICE}/challenge"))
            .send()
            .context("Cannot reach the report service. Try again later")?;
        let status = answer.status();
        if !status.is_success() {
            return Err(refused(status, &answer.json().unwrap_or_default()));
        }
        let Challenge { token, difficulty } = answer
            .json()
            .context("The report service gave an unexpected answer. Try again later")?;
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
        if refusal.error != "invalid_challenge" {
            return Err(refused(status, &refusal));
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
    fn keeps_only_error_numbers_from_messages() {
        let message = "Cannot read /Users/sam/My (os error x)/a: Permission denied (os error 13)";
        assert_eq!(error_codes(message), ", os error 13");
        assert_eq!(
            error_codes("Sam's Records was disconnected during the scan"),
            ""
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
