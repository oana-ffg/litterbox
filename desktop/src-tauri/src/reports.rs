//! Sends the problems people report to the developer, and nothing they did not see first.
//! The service is described in the protocol of `firefun-issue-intake`.
use crate::{
    state::{App, lock},
    updates,
};
use anyhow::{Context, Result, bail, ensure};
use litterbox_core::{human, now, places, settings::Settings, volumes};
use reqwest::{StatusCode, blocking::Client};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    sync::{Mutex, MutexGuard, TryLockError},
    time::{Duration, Instant},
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

/// The restart after an update would take a report along that could not be sent.
fn ensure_staying(app: &AppHandle) -> Result<()> {
    ensure!(
        !updates::status(app).installing,
        "LitterBox is updating and restarts in a moment. Report the problem after that"
    );
    Ok(())
}

pub fn details(app: &AppHandle) -> Result<Details> {
    ensure_staying(app)?;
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

/// One report at a time, and none while an update replaces the app. Holds when the service wants to
/// hear from this computer again.
static DELIVERY: Mutex<Option<Instant>> = Mutex::new(None);

/// Waits for a report that is on its way, and keeps others back.
pub fn hold() -> MutexGuard<'static, Option<Instant>> {
    lock(&DELIVERY)
}
fn try_hold() -> Option<MutexGuard<'static, Option<Instant>>> {
    match DELIVERY.try_lock() {
        Ok(held) => Some(held),
        Err(TryLockError::Poisoned(held)) => Some(held.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}
pub fn sending() -> bool {
    try_hold().is_none()
}

pub fn send(app: &AppHandle, report: &Report) -> Result<()> {
    ensure_staying(app)?;
    let mut wait = try_hold().context("LitterBox is updating. Send the report afterwards")?;
    if let Some(left) = wait.and_then(|until| until.checked_duration_since(Instant::now())) {
        bail!("The report was not sent. {}", later(left.as_secs()));
    }
    let sent = deliver(app, report)?;
    let Err((status, refusal)) = sent else {
        return Ok(());
    };
    let mut text = format!("The report was not sent ({status})");
    if !refusal.message.is_empty() {
        text += &format!(": {}", refusal.message);
    }
    // This only holds for the same report, so another one may go right away.
    if refusal.error != "duplicate_report"
        && let Some(seconds) = refusal.retry_after_seconds
    {
        *wait = Instant::now().checked_add(Duration::from_secs(seconds));
        text += &format!(" {}", later(seconds));
    }
    bail!(text)
}

fn later(seconds: u64) -> String {
    match seconds.div_ceil(60) {
        0 | 1 => "Try again in a minute.".into(),
        minutes => format!("Try again in {minutes} minutes."),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OwnerTokenLookup {
    Absent,
    Present(String),
    Failed,
}

/// `Err` inside when the service answered and did not take the report.
fn deliver(app: &AppHandle, report: &Report) -> Result<Result<(), (StatusCode, Refusal)>> {
    let version = app.package_info().version.to_string();
    deliver_to(SERVICE, true, &version, report, read_os_owner_token())
}

fn deliver_to(
    base: &str,
    https_only: bool,
    version: &str,
    report: &Report,
    owner_token: OwnerTokenLookup,
) -> Result<Result<(), (StatusCode, Refusal)>> {
    let client = Client::builder()
        .https_only(https_only)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut refusal = Refusal::default();
    let bearer = match owner_token {
        OwnerTokenLookup::Absent => None,
        OwnerTokenLookup::Present(raw) => {
            let Some(token) = validate_owner_token(&raw) else {
                bail!("Could not read the local reporter token from the system credential store");
            };
            Some(format!("Bearer {token}"))
        }
        OwnerTokenLookup::Failed => {
            bail!("Could not read the local reporter token from the system credential store");
        }
    };
    // The service may reject a challenge that got too old, and a new one is free.
    for _ in 0..2 {
        let answer = client
            .get(format!("{base}/challenge"))
            .send()
            .context("Cannot reach the report service. Try again later")?;
        let status = answer.status();
        if !status.is_success() {
            return Ok(Err((status, answer.json().unwrap_or_default())));
        }
        let Challenge { token, difficulty } = answer
            .json()
            .context("The report service gave an unexpected answer. Try again later")?;
        let mut request = client.post(format!("{base}/reports"));
        if let Some(auth) = &bearer {
            request = request.header(reqwest::header::AUTHORIZATION, auth);
        }
        let answer = request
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
            return Ok(Ok(()));
        }
        let status = answer.status();
        // Something in between may answer with a page instead.
        refusal = answer.json().unwrap_or_default();
        if refusal.error != "invalid_challenge" {
            return Ok(Err((status, refusal)));
        }
    }
    Ok(Err((StatusCode::BAD_REQUEST, refusal)))
}

fn validate_owner_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() || !trimmed.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return None;
    }
    Some(trimmed.to_owned())
}

#[cfg(target_os = "macos")]
fn read_os_owner_token() -> OwnerTokenLookup {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new("/usr/bin/security")
        .args([
            "find-generic-password",
            "-s",
            "com.firefungames.issue-intake",
            "-a",
            "owner-token",
            "-w",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return OwnerTokenLookup::Failed;
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.code() == Some(44) {
                    return OwnerTokenLookup::Absent;
                }
                if !status.success() {
                    return OwnerTokenLookup::Failed;
                }
                let mut buf = Vec::new();
                if let Some(mut out) = child.stdout.take()
                    && out.read_to_end(&mut buf).is_err()
                {
                    return OwnerTokenLookup::Failed;
                }
                let Ok(text) = String::from_utf8(buf) else {
                    return OwnerTokenLookup::Failed;
                };
                return match validate_owner_token(&text) {
                    Some(token) => OwnerTokenLookup::Present(token),
                    None => OwnerTokenLookup::Failed,
                };
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return OwnerTokenLookup::Failed;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return OwnerTokenLookup::Failed,
        }
    }
}

#[cfg(windows)]
fn read_os_owner_token() -> OwnerTokenLookup {
    #[repr(C)]
    struct CredentialW {
        flags: u32,
        cred_type: u32,
        target_name: *mut u16,
        comment: *mut u16,
        last_written: [u32; 2],
        credential_blob_size: u32,
        credential_blob: *mut u8,
        persist: u32,
        attribute_count: u32,
        attributes: *mut std::ffi::c_void,
        target_alias: *mut u16,
        user_name: *mut u16,
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn CredReadW(
            target_name: *const u16,
            cred_type: u32,
            flags: u32,
            credential: *mut *mut CredentialW,
        ) -> i32;
        fn CredFree(buffer: *mut std::ffi::c_void);
    }
    let target: Vec<u16> = "com.firefungames.issue-intake"
        .encode_utf16()
        .chain([0])
        .collect();
    let mut ptr: *mut CredentialW = std::ptr::null_mut();
    if unsafe { CredReadW(target.as_ptr(), 1, 0, &mut ptr) } == 0 {
        return if std::io::Error::last_os_error().raw_os_error() == Some(1168) {
            OwnerTokenLookup::Absent
        } else {
            OwnerTokenLookup::Failed
        };
    }
    if ptr.is_null() {
        return OwnerTokenLookup::Failed;
    }
    let mut bytes = unsafe {
        let cred = &*ptr;
        let size = cred.credential_blob_size as usize;
        let data = if cred.credential_blob.is_null() || size == 0 || size > 4096 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(cred.credential_blob, size).to_vec()
        };
        CredFree(ptr.cast());
        data
    };
    let result = decode_windows_token_bytes(&bytes);
    bytes.fill(0);
    match result {
        Some(token) => OwnerTokenLookup::Present(token),
        None => OwnerTokenLookup::Failed,
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn read_os_owner_token() -> OwnerTokenLookup {
    OwnerTokenLookup::Absent
}

#[cfg(any(windows, test))]
fn decode_windows_token_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    if bytes.len().is_multiple_of(2) {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| u16::from_le_bytes(pair))
            .collect();
        if let Ok(text) = String::from_utf16(&units)
            && let Some(valid) = validate_owner_token(&text)
        {
            return Some(valid);
        }
    }
    if !bytes.contains(&0)
        && let Ok(text) = std::str::from_utf8(bytes)
    {
        return validate_owner_token(text);
    }
    None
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

    #[test]
    fn attaches_owner_token_only_to_report_post_and_validates_format() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut captured = Vec::new();
            let challenge_body = "{\"token\":\"t\",\"difficulty\":0}";
            let receipt_body = "{\"ok\":true,\"reportId\":\"id\"}";
            let replies = [
                format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{challenge_body}",
                    challenge_body.len()
                ),
                format!(
                    "HTTP/1.1 201 Created\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{receipt_body}",
                    receipt_body.len()
                ),
            ];
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                captured.push(String::from_utf8_lossy(&buf[..n]).into_owned());
                stream.write_all(reply.as_bytes()).unwrap();
            }
            captured
        });
        let report = Report {
            id: "11111111-1111-4111-8111-111111111111".into(),
            message: "Test".into(),
            reply_to: String::new(),
            diagnostics: None,
        };
        let res = deliver_to(
            &format!("http://{addr}/v1"),
            false,
            "0.2.0",
            &report,
            OwnerTokenLookup::Present("litter_owner_tok\n".into()),
        )
        .unwrap();
        assert!(res.is_ok());
        let seen = server.join().unwrap();
        assert!(!seen[0].to_ascii_lowercase().contains("authorization:"));
        assert!(
            seen[1]
                .to_ascii_lowercase()
                .contains("authorization: bearer litter_owner_tok\r\n")
        );

        // Credential lookup failure must abort before any network request.
        let cred_err = deliver_to(
            "http://127.0.0.1:0/v1",
            false,
            "0.2.0",
            &report,
            OwnerTokenLookup::Failed,
        )
        .err()
        .expect("expected credential error");
        assert!(cred_err.to_string().contains("system credential store"));
        assert_eq!(validate_owner_token("bad token"), None);
        let utf16: Vec<u8> = "win_tok"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(
            decode_windows_token_bytes(&utf16).as_deref(),
            Some("win_tok")
        );
    }
}
