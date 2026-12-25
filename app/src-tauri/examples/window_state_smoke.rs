//! Opt-in native smoke harness. Uses the production window-state registration
//! with a blank webview: no cockpit polling, credentials or user settings.
//! Run using the recipe in app/README.md; not part of headless `cargo test`.

#[path = "../src/window_fit.rs"]
#[allow(dead_code)] // The page's command, which this blank window never calls.
mod window_fit;
#[path = "../src/window_state.rs"]
mod window_state;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::Manager;

/// `scripts/window-state-smoke.py` clears this one's state on Windows.
const IDENTIFIER: &str = "app.solador.window-state-smoke";

fn settle() {
    std::thread::sleep(Duration::from_millis(1200));
}

fn height(window: &tauri::WebviewWindow) -> f64 {
    let scale = window.scale_factor().unwrap();
    window.inner_size().unwrap().to_logical::<f64>(scale).height
}

fn near(got: f64, want: f64, what: &str) {
    assert!((got - want).abs() < 1.0, "{what}: {got}, not {want}");
}

fn resize(window: &tauri::WebviewWindow, width: f64, height: f64) {
    window
        .set_size(tauri::LogicalSize::new(width, height))
        .unwrap();
    settle();
}

/// Autosize on and watching the window, with how often it turned itself off.
fn follow(window: &tauri::WebviewWindow) -> (window_fit::Autosize, Arc<AtomicUsize>) {
    let turned_off = Arc::new(AtomicUsize::new(0));
    let following = window_fit::Autosize::new(true);
    following.watch(window, {
        let turned_off = Arc::clone(&turned_off);
        move || {
            turned_off.fetch_add(1, Ordering::SeqCst);
        }
    });
    (following, turned_off)
}

/// The page's automatic fit, with its numbers for a window that should end up
/// `want` tall. Answers whether it was fitted.
fn ask(window: &tauri::WebviewWindow, following: &window_fit::Autosize, want: f64) -> bool {
    let fitted = window_fit::fit(window, following, want, height(window), true).unwrap();
    settle();
    fitted
}

/// What the green button and the menu do. `set_fullscreen` says the window has
/// left full screen before macOS has moved it.
#[cfg(target_os = "macos")]
fn toggle_full_screen(window: &tauri::WebviewWindow, _on: bool) {
    use objc2::{msg_send, runtime::AnyObject};
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            let window = target.ns_window().unwrap().cast::<AnyObject>();
            // SAFETY: a live NSWindow, on the main thread, and an action method.
            let () = unsafe { msg_send![window, toggleFullScreen: None::<&AnyObject>] };
        })
        .unwrap();
}

#[cfg(not(target_os = "macos"))]
fn toggle_full_screen(window: &tauri::WebviewWindow, on: bool) {
    window.set_fullscreen(on).unwrap();
}

/// Enter or leave full screen, and wait out the animation.
fn full_screen(window: &tauri::WebviewWindow, on: bool) {
    toggle_full_screen(window, on);
    for _ in 0..50 {
        if window.is_fullscreen().unwrap() == on {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    // On the way in, macOS says so before the animation, not after it.
    std::thread::sleep(Duration::from_secs(1));
    settle();
    assert_eq!(window.is_fullscreen().unwrap(), on, "full screen");
}

/// Its size and place, in points.
fn bounds(window: &tauri::WebviewWindow) -> [f64; 4] {
    let scale = window.scale_factor().unwrap();
    let size = window.inner_size().unwrap().to_logical::<f64>(scale);
    let place = window.outer_position().unwrap().to_logical::<f64>(scale);
    [size.width, size.height, place.x, place.y]
}

/// Full screen and back leaves the window where it was.
fn round_trip(window: &tauri::WebviewWindow, what: &str) {
    let before = bounds(window);
    full_screen(window, true);
    full_screen(window, false);
    let after = bounds(window);
    for (after, before) in after.into_iter().zip(before) {
        near(after, before, what);
    }
}

/// Autosize through full screen and back, where the window's height is the
/// screen's and neither the app's nor the operator's.
fn fullscreen(window: &tauri::WebviewWindow) {
    resize(window, 700.0, 520.0);
    let normal = bounds(window);
    window.maximize().unwrap();
    settle();
    round_trip(window, "the maximized window after full screen");
    assert!(
        window.is_maximized().unwrap(),
        "full screen undid the maximized state"
    );
    window.unmaximize().unwrap();
    settle();
    for (after, before) in bounds(window).into_iter().zip(normal) {
        near(after, before, "unmaximized after full screen");
    }

    let (following, turned_off) = follow(window);
    assert!(ask(window, &following, 500.0));
    near(height(window), 500.0, "the fit before full screen");
    let before = bounds(window);

    full_screen(window, true);
    let filled = height(window);
    assert!(filled > 600.0, "full screen is only {filled} tall");
    assert!(
        following.is_on(),
        "entering full screen turned autosize off"
    );
    assert!(
        !ask(window, &following, 450.0),
        "an automatic fit ran in full screen"
    );
    let by_hand = window_fit::fit(window, &following, 450.0, filled, false);
    assert_eq!(by_hand, Err("exit full screen first".to_owned()));
    near(height(window), filled, "the height in full screen");

    full_screen(window, false);
    assert!(following.is_on(), "leaving full screen turned autosize off");
    for (after, before) in bounds(window).into_iter().zip(before) {
        near(after, before, "the window after full screen");
    }
    assert!(ask(window, &following, 600.0));
    near(height(window), 600.0, "the fit after full screen");
    assert!(following.is_on());
    // Still listening, so a height change is still the operator's.
    resize(window, 700.0, 540.0);
    assert!(
        !following.is_on(),
        "a height change after full screen left it on"
    );
    assert_eq!(turned_off.load(Ordering::SeqCst), 1);

    // Turned on in full screen, it stays there and fits on the way out.
    full_screen(window, true);
    following.set(window, true);
    settle();
    assert!(
        window.is_fullscreen().unwrap(),
        "autosize on left full screen"
    );
    assert!(!ask(window, &following, 450.0));
    full_screen(window, false);
    assert!(ask(window, &following, 450.0));
    near(
        height(window),
        450.0,
        "the fit after turning on in full screen",
    );
    assert!(following.is_on());
}

/// Autosize when the window is moved to each other display and back.
fn displays(window: &tauri::WebviewWindow, monitors: &[tauri::Monitor]) {
    assert!(monitors.len() > 1, "needs a second display");
    let (following, turned_off) = follow(window);
    let go = |monitor: &tauri::Monitor| {
        let origin = monitor.position().to_logical::<f64>(monitor.scale_factor());
        window
            .set_position(tauri::LogicalPosition::new(
                origin.x + 120.0,
                origin.y + 60.0,
            ))
            .unwrap();
        settle();
        let now = window.current_monitor().unwrap().unwrap();
        assert_eq!(now.position(), monitor.position(), "the display moved to");
    };
    let home = &monitors[0];
    for other in &monitors[1..] {
        go(home);
        assert!(ask(window, &following, 500.0));
        near(height(window), 500.0, "the fit on the first display");
        for (monitor, want) in [(other, 560.0), (home, 480.0)] {
            go(monitor);
            assert!(following.is_on(), "changing display turned autosize off");
            assert!(ask(window, &following, want));
            near(height(window), want, "the fit on the display moved to");
            round_trip(window, "the window after full screen on another display");
            assert!(following.is_on(), "full screen there turned autosize off");
        }
    }
    // On the last display too, a height change is the operator's.
    go(&monitors[monitors.len() - 1]);
    settle();
    let width = window
        .inner_size()
        .unwrap()
        .to_logical::<f64>(window.scale_factor().unwrap())
        .width;
    resize(window, width, 540.0);
    assert!(
        !following.is_on(),
        "a height change on another display left autosize on"
    );
    assert_eq!(turned_off.load(Ordering::SeqCst), 1);
}

/// Autosize's listener and fit on a real window. `set_size` from here stands in
/// for the operator's drag: both arrive as the same event, but only a hand on
/// the window's edge proves the drag itself (app/README.md's checklist).
fn autosize(window: &tauri::WebviewWindow) {
    let height = || height(window);
    let resize = |width: f64, height: f64| resize(window, width, height);
    resize(700.0, 520.0);
    let (following, turned_off) = follow(window);
    let fit = |want: f64| assert!(ask(window, &following, want));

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
    // A failed assert ends the run at once, rather than leaving the window open.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        report(panic);
        std::process::exit(101);
    }));
    let mode = std::env::args().nth(1).expect(
        "write, read, maximize, unmaximize, minimize, autosize, fullscreen, displays or full",
    );
    assert!(matches!(
        mode.as_str(),
        "write"
            | "read"
            | "maximize"
            | "unmaximize"
            | "minimize"
            | "autosize"
            | "fullscreen"
            | "displays"
            | "full"
    ));
    let scratch = std::path::PathBuf::from(
        std::env::var_os("SOLADOR_WINDOW_SMOKE_DIR").expect("scratch directory"),
    );
    assert!(scratch.is_absolute());
    let mut context = tauri::generate_context!();
    context.config_mut().identifier = IDENTIFIER.into();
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
            // Real state is protected by a config directory inside scratch.
            // Windows takes no such directory from the environment, so there it
            // is this harness's own identifier that keeps the app's apart.
            let config_dir = app.path().app_config_dir()?;
            assert!(
                config_dir.starts_with(&scratch)
                    || (cfg!(windows) && config_dir.ends_with(IDENTIFIER)),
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
                } else if mode == "fullscreen" {
                    fullscreen(&window);
                } else if mode == "displays" {
                    displays(&window, &monitors);
                } else if mode == "full" {
                    // Closed or quit from there.
                    full_screen(&window, true);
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
