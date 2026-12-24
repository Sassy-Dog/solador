//! Opt-in native smoke harness. Uses the production window-state registration
//! with a blank webview: no cockpit polling, credentials or user settings.
//! Run using the recipe in app/README.md; not part of headless `cargo test`.

#[path = "../src/window_fit.rs"]
#[allow(dead_code)] // The page's command, which this blank window never calls.
mod window_fit;
#[path = "../src/window_state.rs"]
mod window_state;

use std::time::Duration;
use tauri::Manager;

/// Autosize's listener and fit on a real window. `set_size` from here stands in
/// for the operator's drag: both arrive as the same event, but only a hand on
/// the window's edge proves the drag itself (app/README.md's checklist).
fn autosize(window: &tauri::WebviewWindow) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let settle = || std::thread::sleep(Duration::from_millis(1200));
    let height = || {
        let scale = window.scale_factor().unwrap();
        window.inner_size().unwrap().to_logical::<f64>(scale).height
    };
    let near = |got: f64, want: f64, what: &str| {
        assert!((got - want).abs() < 1.0, "{what}: {got}, not {want}");
    };
    let resize = |width: f64, height: f64| {
        window
            .set_size(tauri::LogicalSize::new(width, height))
            .unwrap();
        settle();
    };
    resize(700.0, 520.0);

    let turned_off = Arc::new(AtomicUsize::new(0));
    let following = window_fit::Autosize::new(true);
    following.watch(window, {
        let turned_off = Arc::clone(&turned_off);
        move || {
            turned_off.fetch_add(1, Ordering::SeqCst);
        }
    });
    // The page's numbers for a window that should end up `want` tall.
    let fit = |want: f64| {
        let now = height();
        assert!(window_fit::fit(window, &following, want, now, true).unwrap());
        settle();
    };

    fit(600.0);
    near(height(), 600.0, "the fit's height");
    assert!(following.is_on(), "the app's own fit turned autosize off");
    resize(760.0, 600.0);
    assert!(following.is_on(), "a width change turned autosize off");
    // A width drag held past the fit goes back to the height it began at.
    std::thread::sleep(Duration::from_secs(5));
    resize(800.0, 520.0);
    assert!(following.is_on(), "a held width drag turned autosize off");
    resize(760.0, 640.0);
    assert!(!following.is_on(), "a height change left autosize on");
    assert_eq!(turned_off.load(Ordering::SeqCst), 1);
    assert!(
        !window_fit::fit(window, &following, 500.0, height(), true).unwrap(),
        "an automatic fit ran with autosize off"
    );
    near(height(), 640.0, "the height set by hand");

    following.set(window, true);
    fit(500.0);
    assert!(following.is_on());
    window.maximize().unwrap();
    settle();
    assert!(!following.is_on(), "maximizing left autosize on");
    window.unmaximize().unwrap();
    settle();

    // Near the bottom of the screen, a taller fit moves the window up.
    following.set(window, true);
    fit(450.0);
    let monitor = window.current_monitor().unwrap().unwrap();
    let scale = monitor.scale_factor();
    let area = monitor.work_area();
    let top = area.position.to_logical::<f64>(scale);
    let bottom = top.y + area.size.to_logical::<f64>(scale).height;
    window
        .set_position(tauri::LogicalPosition::new(top.x + 120.0, bottom - 460.0))
        .unwrap();
    settle();
    fit(650.0);
    near(height(), 650.0, "the taller fit");
    let frame = window.outer_position().unwrap().to_logical::<f64>(scale).y
        + window.outer_size().unwrap().to_logical::<f64>(scale).height;
    assert!(frame <= bottom + 1.0, "bottom {frame} is past {bottom}");

    // Taller than the screen: as tall as it goes, and still on.
    fit(9000.0);
    settle();
    near(
        window.outer_size().unwrap().to_logical::<f64>(scale).height,
        bottom - top.y,
        "the fit to content taller than the screen",
    );
    assert!(following.is_on(), "filling the screen turned autosize off");
    fit(500.0);
    near(height(), 500.0, "the fit after filling the screen");
    assert!(following.is_on());
    // Maximizing goes back to that same height, and is still the operator's.
    window.maximize().unwrap();
    settle();
    assert!(
        !following.is_on(),
        "maximizing to the last height left autosize on"
    );

    // Turned on while maximized, it leaves that state first and stays on.
    assert!(
        window.is_maximized().unwrap(),
        "the window is not maximized"
    );
    following.set(window, true);
    settle();
    assert!(
        !window.is_maximized().unwrap(),
        "autosize on left the window maximized"
    );
    fit(450.0);
    near(height(), 450.0, "the fit after turning on while maximized");
    assert!(
        following.is_on(),
        "leaving the maximized state turned it off"
    );
}

fn main() {
    let mode = std::env::args()
        .nth(1)
        .expect("write, read, maximize, unmaximize, minimize or autosize");
    assert!(matches!(
        mode.as_str(),
        "write" | "read" | "maximize" | "unmaximize" | "minimize" | "autosize"
    ));
    let scratch = std::path::PathBuf::from(
        std::env::var_os("SOLADOR_WINDOW_SMOKE_DIR").expect("scratch directory"),
    );
    assert!(scratch.is_absolute());
    let mut context = tauri::generate_context!();
    context.config_mut().identifier = "app.solador.window-state-smoke".into();
    context.config_mut().app.windows[0].url =
        tauri::WebviewUrl::External("about:blank".parse().unwrap());
    let result_path = scratch.join(format!("{mode}.json"));
    let monitor_index: usize = std::env::args()
        .nth(2)
        .unwrap_or("0".into())
        .parse()
        .unwrap();
    let quit = std::env::args().nth(3).as_deref() == Some("quit");
    window_state::configure(tauri::Builder::default())
        .setup(move |app| {
            // HOME/APPDATA must point inside scratch, protecting real state.
            let config_dir = app.path().app_config_dir()?;
            assert!(
                config_dir.starts_with(&scratch),
                "isolated config required: {config_dir:?}"
            );
            let window = app.get_webview_window("main").expect("main window");
            let monitors = window.available_monitors()?;
            std::fs::write(
                scratch.join("monitors.json"),
                serde_json::to_vec(&monitors)?,
            )?;
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(500));
                if mode == "write" {
                    let monitor = &monitors[monitor_index];
                    let origin = monitor.position().to_logical::<f64>(monitor.scale_factor());
                    window
                        .set_position(tauri::LogicalPosition::new(
                            origin.x + 120.0,
                            origin.y + 150.0,
                        ))
                        .unwrap();
                    std::thread::sleep(Duration::from_millis(500));
                    window
                        .set_size(tauri::LogicalSize::new(700.0, 500.0))
                        .unwrap();
                    std::thread::sleep(Duration::from_millis(500));
                }
                if mode == "maximize" {
                    window.maximize().unwrap();
                    std::thread::sleep(Duration::from_millis(500));
                } else if mode == "unmaximize" {
                    window.unmaximize().unwrap();
                    std::thread::sleep(Duration::from_millis(500));
                } else if mode == "minimize" {
                    window.minimize().unwrap();
                    std::thread::sleep(Duration::from_millis(500));
                }
                if mode == "autosize" {
                    autosize(&window);
                }
                let size = window.inner_size().unwrap();
                let position = window.outer_position().unwrap();
                let logical = size.to_logical::<f64>(window.scale_factor().unwrap());
                if mode == "write" {
                    assert!((logical.width - 700.0).abs() < 1.0);
                    assert!((logical.height - 500.0).abs() < 1.0);
                }
                std::fs::write(
                    result_path,
                    serde_json::to_vec(&serde_json::json!({
                        "width": size.width, "height": size.height,
                        "x": position.x, "y": position.y,
                        "visible": window.is_visible().unwrap(),
                        "maximized": window.is_maximized().unwrap(),
                        "minimized": window.is_minimized().unwrap(),
                        "scale": window.scale_factor().unwrap(),
                    }))
                    .unwrap(),
                )
                .unwrap();
                if quit {
                    window.app_handle().exit(0);
                } else {
                    window.close().unwrap();
                }
            });
            Ok(())
        })
        .run(context)
        .expect("native smoke app");
}
