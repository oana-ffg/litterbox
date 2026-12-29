#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod login;
mod monitor;
mod notify;
mod reports;
mod scanner;
mod state;
mod tray;
mod updates;
mod windows;

use litterbox_core::store::Store;
use state::{App, Area};
use std::sync::mpsc;
use tauri::{Manager, RunEvent, WindowEvent};

/// Starts the app without opening a window.
const BACKGROUND: &str = "--background";

fn main() {
    let builder = tauri::Builder::default()
        // Must be first, so a second launch only reaches the running app.
        .plugin(tauri_plugin_single_instance::init(|app, arguments, _| {
            if !arguments.iter().any(|argument| argument == BACKGROUND) {
                state::settle(app, Area::Window, windows::open_main(app));
            }
        }))
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_opener::init());
    #[cfg(windows)]
    let builder = builder.plugin(
        tauri_plugin_autostart::Builder::new()
            .args([BACKGROUND])
            .build(),
    );
    builder
        .setup(|app| {
            let app = app.handle();
            let (wake, woken) = mpsc::channel();
            app.manage(App::new(Store::open()?, wake));
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory)?;
            tray::create(app)?;
            monitor::start(app, woken);
            if !std::env::args().any(|argument| argument == BACKGROUND) && !started_by_login() {
                windows::open_main(app)?;
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::overview,
            commands::report,
            commands::explain,
            commands::changes,
            commands::wins,
            commands::clear,
            commands::put_back,
            commands::trash,
            commands::start_scan,
            commands::cancel_scan,
            commands::preferences,
            commands::change_settings,
            commands::set_start_at_login,
            commands::install_command,
            commands::ask,
            commands::reveal,
            commands::open_privacy_settings,
            commands::take_request,
            commands::open_main,
            commands::resize_panel,
            commands::dismiss_problem,
            commands::check_for_update,
            commands::install_update,
            commands::report_details,
            commands::send_report,
            commands::copy_text,
            commands::open_issues,
        ])
        .build(tauri::generate_context!())
        .expect("LitterBox could not start")
        .run(|app, event| match event {
            // Everything started, so an update may say that it worked.
            RunEvent::Ready => updates::start(app),
            // Closing the window keeps the app in the tray. Quit passes an exit code.
            RunEvent::ExitRequested {
                code: None, api, ..
            } => api.prevent_exit(),
            // The form would be gone before it is known whether the report arrived.
            RunEvent::WindowEvent {
                label,
                event: WindowEvent::CloseRequested { api, .. },
                ..
            } if label == windows::MAIN && reports::sending() => api.prevent_close(),
            RunEvent::WindowEvent {
                label,
                event: WindowEvent::Destroyed,
                ..
            } if label == windows::MAIN => {
                state::settle(app, Area::Window, windows::main_closed(app));
            }
            #[cfg(target_os = "macos")]
            RunEvent::Reopen { .. } => {
                state::settle(app, Area::Window, windows::open_main(app));
            }
            _ => (),
        });
}

/// Windows passes [`BACKGROUND`] instead.
#[cfg(windows)]
fn started_by_login() -> bool {
    false
}
/// Login Items cannot pass arguments, but the event that starts the app says so.
#[cfg(target_os = "macos")]
fn started_by_login() -> bool {
    use objc2_foundation::NSAppleEventManager;
    const PROPERTY_DATA: u32 = u32::from_be_bytes(*b"prdt");
    const LAUNCHED_AS_LOGIN_ITEM: u32 = u32::from_be_bytes(*b"lgit");
    NSAppleEventManager::sharedAppleEventManager()
        .currentAppleEvent()
        .and_then(|event| event.paramDescriptorForKeyword(PROPERTY_DATA))
        .is_some_and(|reason| reason.enumCodeValue() == LAUNCHED_AS_LOGIN_ITEM)
}
