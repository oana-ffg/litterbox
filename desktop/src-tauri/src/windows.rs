//! The main window and the small panel under the tray icon.
use crate::state::{self, App, Area};
use anyhow::{Context, Result};
use litterbox_core::request;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{
    AppHandle, LogicalSize, Manager, PhysicalPosition, Rect, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

pub const MAIN: &str = "main";
const PANEL: &str = "panel";
const PANEL_WIDTH: f64 = 340.0;
/// Space between the panel and the edge of the screen or the icon, in logical pixels.
const MARGIN: f64 = 6.0;

pub fn open_main(app: &AppHandle) -> Result<()> {
    if let Some(panel) = app.get_webview_window(PANEL) {
        panel.hide()?;
    }
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Regular)?;
    let window = match app.get_webview_window(MAIN) {
        Some(window) => window,
        None => WebviewWindowBuilder::new(app, MAIN, WebviewUrl::default())
            .title("LitterBox")
            .inner_size(1080.0, 760.0)
            .min_inner_size(760.0, 520.0)
            .build()?,
    };
    window.unminimize()?;
    window.show()?;
    window.set_focus()?;
    deliver_request(app)
}

/// Nobody is looking at the app.
pub fn closed(app: &AppHandle) -> Result<bool> {
    let panel = match app.get_webview_window(PANEL) {
        Some(panel) => panel.is_visible()?,
        None => false,
    };
    Ok(!panel && app.get_webview_window(MAIN).is_none())
}

/// Passes on what the command line asked to show.
fn deliver_request(app: &AppHandle) -> Result<()> {
    if app.state::<App>().store.path(request::FILE).exists() {
        // The window takes the request when it is ready for it.
        state::emit(app, "request", ());
    }
    Ok(())
}

/// Leaves the Dock when the last window is closed.
pub fn main_closed(app: &AppHandle) -> Result<()> {
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Accessory)?;
    #[cfg(not(target_os = "macos"))]
    let _ = app;
    Ok(())
}

struct Shown {
    icon: Rect,
    hidden: Option<Instant>,
}
static PANEL_STATE: Mutex<Option<Shown>> = Mutex::new(None);

pub fn toggle_panel(app: &AppHandle, icon: Rect) -> Result<()> {
    let window = match app.get_webview_window(PANEL) {
        Some(window) => window,
        None => create_panel(app)?,
    };
    if window.is_visible()? {
        window.hide()?;
        return Ok(());
    }
    {
        let mut shown = state::lock(&PANEL_STATE);
        // Clicking the icon takes focus from an open panel, which hides it just before this.
        let closing = shown
            .as_ref()
            .and_then(|shown| shown.hidden)
            .is_some_and(|hidden| hidden.elapsed() < Duration::from_millis(300));
        *shown = Some(Shown { icon, hidden: None });
        if closing {
            return Ok(());
        }
    }
    place(&window, icon)?;
    window.show()?;
    window.set_focus()?;
    state::changed(app);
    Ok(())
}

fn create_panel(app: &AppHandle) -> Result<WebviewWindow> {
    let window = WebviewWindowBuilder::new(app, PANEL, WebviewUrl::default())
        .title("LitterBox")
        .inner_size(PANEL_WIDTH, 420.0)
        .resizable(false)
        .decorations(false)
        .transparent(cfg!(target_os = "macos"))
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .visible(false)
        .build()?;
    let (app, panel) = (app.clone(), window.clone());
    window.on_window_event(move |event| {
        if let WindowEvent::Focused(false) = event {
            if let Some(shown) = &mut *state::lock(&PANEL_STATE) {
                shown.hidden = Some(Instant::now());
            }
            state::settle(
                &app,
                Area::Window,
                panel.hide().context("Cannot hide the panel"),
            );
        }
    });
    Ok(window)
}

/// Fits the panel to its contents.
pub fn resize_panel(app: &AppHandle, height: f64) -> Result<()> {
    let window = app
        .get_webview_window(PANEL)
        .context("The panel is not open")?;
    window.set_size(LogicalSize::new(PANEL_WIDTH, height.clamp(120.0, 720.0)))?;
    let icon = state::lock(&PANEL_STATE).as_ref().map(|shown| shown.icon);
    icon.map_or(Ok(()), |icon| place(&window, icon))
}

/// Centers the panel on the icon, below it at the top of the screen and above it otherwise.
fn place(window: &WebviewWindow, icon: Rect) -> Result<()> {
    let scale = window.scale_factor()?;
    let position = icon.position.to_physical::<f64>(scale);
    let size = icon.size.to_physical::<f64>(scale);
    let monitor = window
        .monitor_from_point(position.x, position.y)?
        .or(window.primary_monitor()?)
        .context("Cannot find the screen")?;
    let area = monitor.work_area();
    let (left, top) = (f64::from(area.position.x), f64::from(area.position.y));
    let (width, height) = (f64::from(area.size.width), f64::from(area.size.height));
    let own = window.outer_size()?;
    let (own_width, own_height) = (f64::from(own.width), f64::from(own.height));
    let margin = MARGIN * scale;
    let x = position.x + size.width / 2.0 - own_width / 2.0;
    let x = x.min(left + width - own_width - margin).max(left + margin);
    let y = if position.y + size.height / 2.0 < top + height / 2.0 {
        position.y + size.height + margin
    } else {
        position.y - own_height - margin
    };
    let y = y.min(top + height - own_height - margin).max(top);
    window.set_position(PhysicalPosition::new(x.round() as i32, y.round() as i32))?;
    Ok(())
}
