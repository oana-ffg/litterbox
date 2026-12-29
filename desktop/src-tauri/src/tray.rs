//! The icon in the menu bar or next to the clock.
use crate::{monitor, scanner, state, state::Area, windows};
use anyhow::{Context, Result};
use litterbox_core::{human, settings::Settings, volumes, volumes::Volume};
use tauri::{
    AppHandle,
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

const ID: &str = "litterbox";

pub fn create(app: &AppHandle) -> Result<()> {
    let item = |id, text| MenuItem::with_id(app, id, text, true, None::<&str>);
    let menu = Menu::with_items(
        app,
        &[
            &item("open", "Open LitterBox")?,
            &item("scan", "Scan now")?,
            &PredefinedMenuItem::separator(app)?,
            &item("quit", "Quit LitterBox")?,
        ],
    )?;
    let tray = TrayIconBuilder::with_id(ID);
    #[cfg(target_os = "macos")]
    let tray = tray.icon_templated(Image::from_bytes(include_bytes!(
        "../icons/tray-template.png"
    ))?);
    #[cfg(not(target_os = "macos"))]
    let tray = tray.icon(Image::from_bytes(include_bytes!("../icons/tray.png"))?);
    tray.tooltip("LitterBox")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            let result = match event.id().as_ref() {
                "open" => windows::open_main(app),
                "scan" => scan(app),
                "quit" => {
                    app.exit(0);
                    Ok(())
                }
                _ => Ok(()),
            };
            state::settle(app, Area::Window, result);
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                rect,
                ..
            } = event
            {
                let app = tray.app_handle();
                state::settle(app, Area::Window, windows::toggle_panel(app, rect));
            }
        })
        .build(app)?;
    Ok(())
}

fn scan(app: &AppHandle) -> Result<()> {
    let volumes = volumes::list()?;
    let volume = state::startup(&volumes).context("Cannot find the startup drive")?;
    scanner::start(app, volume, false, |app, _| monitor::wake_up(app))
}

/// Puts free space in the tooltip, and next to the icon when a drive is low.
pub fn show(app: &AppHandle, volumes: &[Volume], settings: &Settings) -> Result<()> {
    let tray = app.tray_by_id(ID).context("The menu bar icon is missing")?;
    let watched: Vec<&Volume> = volumes
        .iter()
        .filter(|volume| settings.watches(volume))
        .collect();
    let lines: Vec<String> = watched
        .iter()
        .map(|volume| format!("{}: {} free", volume.name, human(volume.free)))
        .collect();
    // Windows cuts longer tooltips off.
    tray.set_tooltip(Some(lines.join("\n").chars().take(127).collect::<String>()))?;
    let highest = settings.warn_at.iter().max().copied().unwrap_or_default();
    let low = watched
        .iter()
        .filter(|volume| volume.free_percent() <= f64::from(highest))
        .min_by(|a, b| a.free_percent().total_cmp(&b.free_percent()));
    tray.set_title(low.map(|volume| human(volume.free)))?;
    Ok(())
}
