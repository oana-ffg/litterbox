//! System notifications.
use anyhow::Result;
use tauri::AppHandle;

#[cfg(target_os = "macos")]
pub fn send(_: &AppHandle, title: &str, body: &str) -> Result<()> {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
        UNUserNotificationCenter,
    };
    use std::{
        sync::{
            atomic::{AtomicU32, Ordering},
            mpsc,
        },
        time::Duration,
    };

    // Outside an app bundle, macOS ends the process instead of returning an error.
    let bundled = std::env::current_exe()?
        .ancestors()
        .any(|path| path.extension().is_some_and(|end| end == "app"));
    anyhow::ensure!(bundled, "Notifications only work in the installed app");
    let describe = |error: *mut NSError| {
        // SAFETY: macOS passes null or a valid error to completion handlers.
        unsafe { error.as_ref() }.map(|error| error.localizedDescription().to_string())
    };
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let (answer, answered) = mpsc::channel();
    let block = RcBlock::new(move |granted: Bool, error: *mut NSError| {
        // The receiver is gone after a timeout, which was already reported.
        let _ = answer.send((granted.as_bool(), describe(error)));
    });
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
        &block,
    );
    // The first time, macOS waits for an answer.
    let (granted, error) = answered
        .recv_timeout(Duration::from_secs(120))
        .map_err(|_| {
            anyhow::anyhow!("Allow notifications for LitterBox to be warned about low space")
        })?;
    if !granted {
        let reason = error.map(|error| format!(" ({error})")).unwrap_or_default();
        anyhow::bail!(
            "Notifications are off. Turn them on for LitterBox in System Settings{reason}"
        );
    }
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    content.setSound(Some(
        &objc2_user_notifications::UNNotificationSound::defaultSound(),
    ));
    // A notification replaces an earlier one with the same ID.
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let id = NSString::from_str(&format!("space-{}-{count}", litterbox_core::now()));
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&id, &content, None);
    let (answer, answered) = mpsc::channel();
    let block = RcBlock::new(move |error: *mut NSError| {
        let _ = answer.send(describe(error));
    });
    center.addNotificationRequest_withCompletionHandler(&request, Some(&block));
    match answered.recv_timeout(Duration::from_secs(20)) {
        Ok(None) => Ok(()),
        Ok(Some(error)) => anyhow::bail!("macOS did not show a notification: {error}"),
        Err(_) => anyhow::bail!("macOS did not confirm the notification"),
    }
}

#[cfg(windows)]
pub fn send(app: &AppHandle, title: &str, body: &str) -> Result<()> {
    use anyhow::Context;
    use tauri_winrt_notification::Toast;
    // Windows knows this name from the shortcut that the installer makes.
    Toast::new(&app.config().identifier)
        .title(title)
        .text1(body)
        .show()
        .context("Windows did not show a notification")
}
