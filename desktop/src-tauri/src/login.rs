//! Starting with the computer.
use anyhow::Result;
use tauri::AppHandle;

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use objc2_service_management::{SMAppService, SMAppServiceStatus};

    pub fn enabled(_: &AppHandle) -> Result<bool> {
        // SAFETY: both calls only read the app's registration.
        Ok(unsafe { SMAppService::mainAppService().status() } == SMAppServiceStatus::Enabled)
    }
    /// Adds the app itself to Login Items, without a launch agent.
    pub fn set(_: &AppHandle, enabled: bool) -> Result<()> {
        // SAFETY: registers or removes only this app.
        let result = unsafe {
            let service = SMAppService::mainAppService();
            if enabled {
                service.registerAndReturnError()
            } else {
                service.unregisterAndReturnError()
            }
        };
        result.map_err(|error| anyhow::anyhow!("macOS refused: {}", error.localizedDescription()))
    }
}
#[cfg(windows)]
mod platform {
    use super::*;
    use tauri_plugin_autostart::ManagerExt;

    pub fn enabled(app: &AppHandle) -> Result<bool> {
        Ok(app.autolaunch().is_enabled()?)
    }
    pub fn set(app: &AppHandle, enabled: bool) -> Result<()> {
        let launch = app.autolaunch();
        let result = if enabled {
            launch.enable()
        } else {
            launch.disable()
        };
        Ok(result?)
    }
}
pub use platform::{enabled, set};
