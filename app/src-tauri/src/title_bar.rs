//! The window's title bar, as the page has to know it.
//!
//! On macOS the window is configured with `titleBarStyle: "Overlay"` and a
//! hidden title (`tauri.conf.json`), so the traffic lights sit over the app's
//! own toolbar and that toolbar is the title bar. The page has to clear the
//! lights, and the bar has to be draggable, so the page asks once at boot. It
//! cannot tell macOS from Windows itself, and layout is decided in Rust
//! (`viewmodel::cockpit::title_bar`).
//!
//! A command of its own rather than a field on `dashboard_view`: it takes no
//! lock and cannot fail, so a first `dashboard_view` that fails still knows
//! the bar. With no model there is no toolbar, so that failure's notice sits
//! under an empty bar of its own (`dashboardLoadBar`, dashboard.js) that clears
//! the lights and drags the window.
//!
//! Dragging uses Tauri's own `data-tauri-drag-region` handling, which calls the
//! window plugin's `start_dragging` and `internal_toggle_maximize`. Those two
//! permissions are granted by `capabilities/macos-titlebar.json`, which applies
//! on macOS only. On Windows the native title bar stays, and the page is granted
//! no window permission at all.

use serde_json::{json, Value};
use tauri::WebviewWindow;

/// The title bar the page draws under the system's window controls, or
/// `titleBar: null` where the native title bar stays.
#[tauri::command]
pub fn window_chrome(window: WebviewWindow) -> Value {
    let fullscreen = window.is_fullscreen().unwrap_or(false);
    chrome(cfg!(target_os = "macos"), fullscreen)
}

fn chrome(macos: bool, fullscreen: bool) -> Value {
    let title_bar = viewmodel::cockpit::title_bar(macos, fullscreen)
        .map(|bar| json!({ "height": bar.height, "inset": bar.inset }));
    json!({ "titleBar": title_bar })
}

#[cfg(test)]
mod tests {
    use super::*;
    use viewmodel::cockpit::TRAFFIC_LIGHT_INSET;

    /// The width of macOS's three window buttons from the first one's left
    /// edge: three 14pt buttons 23pt apart, measured from a screenshot of this
    /// window on macOS 27.2. A release that spaces them wider would need the
    /// inset widened; the smoke checklist's title-bar row is what would show it.
    const TRAFFIC_LIGHTS_WIDTH: f64 = 60.0;

    fn window_config() -> Value {
        let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let window = conf["app"]["windows"][0].clone();
        assert_eq!(window["label"], "main");
        window
    }

    #[test]
    fn macos_answers_the_bar_and_the_inset_and_elsewhere_null() {
        assert_eq!(
            chrome(true, false),
            json!({ "titleBar": { "height": 40.0, "inset": 84.0 } })
        );
        assert_eq!(
            chrome(true, true),
            json!({ "titleBar": { "height": 40.0, "inset": 0.0 } })
        );
        assert_eq!(chrome(false, false), json!({ "titleBar": null }));
        assert_eq!(chrome(false, true), json!({ "titleBar": null }));
    }

    #[test]
    fn the_window_overlays_its_title_bar_and_hides_the_title() {
        let window = window_config();
        assert_eq!(window["titleBarStyle"], "Overlay");
        assert_eq!(window["hiddenTitle"], true);
        // The title still names the window in Mission Control, the Window menu
        // and Windows' own title bar.
        assert_eq!(window["title"], "Solador");
    }

    /// The page's inset and the config's light position are two numbers for
    /// one fact: a light moved right of the inset would sit on the logo.
    ///
    /// Only the horizontal half can be held here. `trafficLightPosition.y` is
    /// not the lights' top edge: AppKit keeps the buttons' own offset inside
    /// their container, and on macOS 27.2 a `y` of 22 put their top at 13pt,
    /// centred in the bar. Where they land vertically is the manual smoke
    /// checklist's row in `app/README.md`, not a claim this test can make.
    #[test]
    fn the_traffic_lights_end_inside_the_inset() {
        let position = &window_config()["trafficLightPosition"];
        let x = position["x"].as_f64().expect("trafficLightPosition.x");
        assert!(position["y"].as_f64().is_some(), "trafficLightPosition.y");
        assert!(
            x + TRAFFIC_LIGHTS_WIDTH < TRAFFIC_LIGHT_INSET,
            "lights end at {}pt, inside a {TRAFFIC_LIGHT_INSET}pt inset",
            x + TRAFFIC_LIGHTS_WIDTH
        );
    }

    /// The drag capability grants exactly what Tauri's drag-region script
    /// calls, on macOS only, for the main window only. Anything more must be
    /// argued in `app/README.md` first, as `default.json`'s one line is.
    #[test]
    fn the_title_bar_capability_grants_only_dragging_on_macos() {
        let capability: Value =
            serde_json::from_str(include_str!("../capabilities/macos-titlebar.json")).unwrap();
        assert_eq!(capability["platforms"], json!(["macOS"]));
        assert_eq!(capability["windows"], json!(["main"]));
        assert_eq!(
            capability["permissions"],
            json!([
                "core:window:allow-start-dragging",
                "core:window:allow-internal-toggle-maximize"
            ])
        );
    }
}
