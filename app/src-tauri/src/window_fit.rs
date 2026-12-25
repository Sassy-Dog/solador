//! The toolbar's "Fit window to tiles", and Autosize: resize the main window's height so the
//! webview shows exactly its content, keeping the width.
//!
//! An app-defined command rather than the JS window API on purpose: the
//! frontend is granted no `core:window:*` permission to resize with (the only
//! window grants are macOS's two drag-region ones, `capabilities/
//! macos-titlebar.json`), and widening that ACL for one resize is not worth the
//! argument. The fitted size
//! is persisted like any other resize, because the window-state module
//! captures every `Resized` event.
//!
//! The resize is relative: the window changes by the difference between the
//! content and the webview's own viewport, both measured by the page. Tauri's
//! title-bar accounting cannot be used for an absolute size. On macOS
//! `inner_size` and `outer_size` both report the frame, title bar included,
//! and `set_size` sets that frame. Asking for the content height as an
//! absolute size cut 28pt off the bottom of the tiles.
//!
//! Autosize is the same fit asked for by the page whenever its content's
//! height settles, for as long as the window's height stays the app's own.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri::{LogicalPosition, LogicalSize, Monitor, State, WebviewWindow, WindowEvent};

/// `tauri.conf.json`'s `minHeight` for the main window. The OS clamps to it
/// anyway; restating it keeps the requested size equal to the one we get, and
/// a test holds the two equal.
const MIN_HEIGHT: f64 = 400.0;

/// The window height, in logical points, that turns a `viewport`-tall webview
/// into a `content`-tall one, clamped to what the window can be. A `max`
/// below `min` (a monitor shorter than the window's floor) yields `min`: the
/// floor is the window's, so the monitor cannot lower it.
fn fitted_height(current: f64, content: f64, viewport: f64, min: f64, max: f64) -> f64 {
    (current + content.ceil() - viewport).min(max).max(min)
}

/// How far the height may drift from the fitted one before it counts as the
/// operator's own: a corner drag meant for the width often slips a point or two.
const SLIP: f64 = 4.0;

/// How long after a fit a height the system gave instead is taken as the fit's.
const SETTLES: Duration = Duration::from_millis(300);

/// The same, after leaving the maximized or full-screen state, which animates.
const SETTLES_ANIMATED: Duration = Duration::from_secs(1);

/// How long the height from before a fit still counts as the app's own at an
/// unchanged width. In a resize that changes the width it counts for as long as
/// it is kept.
const BEFORE_COUNTS: Duration = Duration::from_secs(5);

/// How many heights from before fits are kept.
const KEPT: usize = 4;

/// The height the app last set, and what else may still read as its own.
struct Fitted {
    height: f64,
    /// The width the window had at its last fit or resize.
    width: f64,
    /// The heights before the latest fits, oldest first: a width drag held
    /// across them goes back to the one it began at. Only [`KEPT`] of them, so
    /// a drag held across more fits than that has lost that height.
    before: Vec<(f64, Instant)>,
    /// The display it was fitted on ([`display`]).
    monitor: Option<String>,
    settling_until: Option<Instant>,
}

impl Fitted {
    /// A fit from `current` to `height`. One that `resizes` nothing only reports
    /// where the window settled, and makes no height count for longer.
    fn next(
        previous: Option<&Self>,
        height: f64,
        current: (f64, f64),
        monitor: Option<String>,
        resizes: bool,
        now: Instant,
        settles: Duration,
    ) -> Self {
        let (width, current) = current;
        let mut before = previous.map_or_else(Vec::new, |fitted| fitted.before.clone());
        if resizes {
            before.retain(|(height, _)| (height - current).abs() >= 0.5);
            before.push((current, now + BEFORE_COUNTS));
            before.drain(..before.len().saturating_sub(KEPT));
        }
        Self {
            height,
            width,
            before,
            monitor,
            settling_until: if resizes {
                Some(now + settles)
            } else {
                previous.and_then(|fitted| fitted.settling_until)
            },
        }
    }

    /// [`judge`] a resize, and keep what the next one is compared with.
    fn resized(
        &mut self,
        (width, height): (f64, f64),
        monitor: Option<&str>,
        maximized: bool,
        now: Instant,
    ) -> Change {
        let change = judge(Some(self), (width, height), monitor, maximized, now);
        match change {
            // Back at an earlier height in a drag, which may pass through the
            // width it was fitted at again before it ends.
            Change::Ours if (height - self.height).abs() > SLIP => {
                for (before, until) in &mut self.before {
                    if (height - *before).abs() <= SLIP {
                        *until = now + BEFORE_COUNTS;
                    }
                }
            }
            Change::Ours => {}
            Change::Settling => self.height = height,
            Change::Dragged | Change::NewDisplay => return change,
        }
        self.width = width;
        change
    }

    /// The window left full screen, and its size may take a moment to settle.
    /// No drag is held across that, so the heights before it stop counting:
    /// one of them would hide the height the window settles at.
    fn left_full_screen(&mut self, now: Instant) {
        self.before.clear();
        self.settling_until = Some(now + SETTLES_ANIMATED);
    }

    /// The window moved, which is all that arrives between two displays of one
    /// scale. Still at the fitted height, it takes the fit along; at any other,
    /// the resize that comes with it decides.
    fn moved_to(&mut self, height: f64, monitor: Option<String>) {
        if (height - self.height).abs() <= SLIP {
            self.monitor = monitor;
        }
    }
}

#[derive(Debug, PartialEq)]
enum Change {
    Ours,
    /// The app's own resize, still arriving: adopt this height.
    Settling,
    Dragged,
    NewDisplay,
}

/// Whose height is this? Compared with the fitted height and never with the
/// previous event's, so a slow drag adds up. `maximized` alone decides nothing:
/// macOS says it of any window that fills the screen, a fitted one included.
fn judge(
    fitted: Option<&Fitted>,
    (width, height): (f64, f64),
    monitor: Option<&str>,
    maximized: bool,
    now: Instant,
) -> Change {
    let Some(fitted) = fitted else {
        return Change::Ours;
    };
    if fitted.monitor.as_deref() != monitor {
        return Change::NewDisplay;
    }
    let near = |own: f64| (height - own).abs() <= SLIP;
    // The operator's drag holds the height it began at, so a width drag held
    // across a fit puts that height back with its next step, however long it
    // stood still: the width that step changes is what gives it away.
    let widened = (width - fitted.width).abs() >= 0.5;
    let went_back = !maximized
        && fitted
            .before
            .iter()
            .any(|(before, until)| (widened || now < *until) && near(*before));
    if near(fitted.height) || went_back {
        Change::Ours
    } else if fitted.settling_until.is_some_and(|until| now < until) {
        Change::Settling
    } else {
        Change::Dragged
    }
}

/// Where the window's top goes so that its bottom stays on screen, never above
/// the work area's own top.
fn top_on_screen(top: f64, frame_height: f64, area_top: f64, area_height: f64) -> f64 {
    top.min((area_top + area_height - frame_height).max(area_top))
}

/// An automatic fit needs autosize on and a window on screen; one asked for by
/// hand always goes ahead and says what stopped it.
fn may_fit(auto: bool, on: bool, minimized: bool, fullscreen: bool) -> bool {
    !auto || (on && !minimized && !fullscreen)
}

/// Whether the window follows its content, and the height it was last given.
/// The store holds the setting; this is its live copy, so a resize event can be
/// judged without the store.
#[derive(Clone, Default)]
pub struct Autosize(Arc<Mutex<Following>>);

#[derive(Default)]
struct Following {
    on: bool,
    fitted: Option<Fitted>,
    fullscreen: bool,
}

impl Autosize {
    pub fn new(on: bool) -> Self {
        let autosize = Self::default();
        autosize.lock().on = on;
        autosize
    }

    // Never held across a window call: a resize can deliver its event before
    // the call returns, and the handler takes this lock.
    fn lock(&self) -> MutexGuard<'_, Following> {
        self.0.lock().expect("autosize poisoned")
    }

    pub fn is_on(&self) -> bool {
        self.lock().on
    }

    /// Turn it on or off. The page asks for the first fit itself.
    pub fn set(&self, window: &WebviewWindow, on: bool) {
        {
            let mut following = self.lock();
            following.on = on;
            following.fitted = None;
        }
        // As with Fit now: a maximized window has no height of its own to follow.
        if on && window.is_maximized().unwrap_or(false) {
            if let Err(error) = window.unmaximize() {
                eprintln!("Could not leave the maximized state for autosize: {error}");
            }
        }
    }

    /// Turn autosize off when the window's height stops being the app's own,
    /// and tell the caller, who saves it.
    pub fn watch(&self, window: &WebviewWindow, turned_off: impl Fn() + Send + 'static) {
        let autosize = self.clone();
        let tracked = window.clone();
        window.on_window_event(move |event| match event {
            WindowEvent::Resized(_) if autosize.resized(&tracked) => turned_off(),
            WindowEvent::Moved(_) => autosize.moved(&tracked),
            _ => {}
        });
    }

    fn moved(&self, window: &WebviewWindow) {
        if !self.is_on() || window.is_minimized().unwrap_or(true) {
            return;
        }
        let monitor = window
            .current_monitor()
            .ok()
            .flatten()
            .as_ref()
            .map(display);
        let Ok((_, height)) = inner_size(window) else {
            return;
        };
        if let Some(fitted) = self.lock().fitted.as_mut() {
            fitted.moved_to(height, monitor);
        }
    }

    /// Whether this resize turned autosize off.
    fn resized(&self, window: &WebviewWindow) -> bool {
        if !self.is_on() || window.is_minimized().unwrap_or(true) {
            return false;
        }
        let fullscreen = window.is_fullscreen().unwrap_or(true);
        let monitor = window
            .current_monitor()
            .ok()
            .flatten()
            .as_ref()
            .map(display);
        let Ok((width, height)) = inner_size(window) else {
            return false;
        };
        let maximized = window.is_maximized().unwrap_or(false);
        let now = Instant::now();
        let mut following = self.lock();
        let left_fullscreen = following.fullscreen && !fullscreen;
        following.fullscreen = fullscreen;
        if fullscreen || !following.on {
            return false;
        }
        if left_fullscreen {
            if let Some(fitted) = following.fitted.as_mut() {
                fitted.left_full_screen(now);
            }
        }
        let Some(fitted) = following.fitted.as_mut() else {
            return false;
        };
        match fitted.resized((width, height), monitor.as_deref(), maximized, now) {
            Change::Ours | Change::Settling => false,
            // The page refits there; until it has, this is the height to keep.
            Change::NewDisplay => {
                following.fitted = Some(Fitted {
                    height,
                    width,
                    before: Vec::new(),
                    monitor,
                    settling_until: Some(now + SETTLES_ANIMATED),
                });
                false
            }
            Change::Dragged => {
                following.on = false;
                following.fitted = None;
                true
            }
        }
    }
}

/// A display as it is now: a new resolution or scale makes it another one.
fn display(monitor: &Monitor) -> String {
    let size = monitor.size();
    format!(
        "{:?} {}x{} @{}",
        monitor.name(),
        size.width,
        size.height,
        monitor.scale_factor()
    )
}

fn inner_size(window: &WebviewWindow) -> tauri::Result<(f64, f64)> {
    let scale = window.scale_factor()?;
    let size = window.inner_size()?.to_logical::<f64>(scale);
    Ok((size.width, size.height))
}

/// `auto` is Autosize asking; it answers whether the window was fitted, so a fit
/// skipped in full screen or while minimized is asked for again.
#[tauri::command]
pub fn window_fit_height(
    window: WebviewWindow,
    content_height: f64,
    viewport_height: f64,
    auto: bool,
    autosize: State<'_, Autosize>,
) -> Result<bool, String> {
    fit(&window, &autosize, content_height, viewport_height, auto)
        .map_err(|e| format!("Couldn't fit the window: {e}"))
}

pub fn fit(
    window: &WebviewWindow,
    autosize: &Autosize,
    content: f64,
    viewport: f64,
    auto: bool,
) -> Result<bool, String> {
    for (name, value) in [("content", content), ("viewport", viewport)] {
        if !value.is_finite() || value <= 0.0 {
            return Err(format!(
                "the measured {name} height {value} is not a height"
            ));
        }
    }
    let fullscreen = window.is_fullscreen().map_err(|e| e.to_string())?;
    let minimized = window.is_minimized().map_err(|e| e.to_string())?;
    if !may_fit(auto, autosize.is_on(), minimized, fullscreen) {
        return Ok(false);
    }
    if fullscreen {
        return Err("exit full screen first".into());
    }
    // A maximized window has no height of its own to fit; the click asks for
    // one, so leave the maximized state rather than ignore the request. Not for
    // an automatic fit: macOS calls any window that fills the screen maximized,
    // one autosize itself made that tall included.
    let mut settles = SETTLES;
    if !auto && window.is_maximized().map_err(|e| e.to_string())? {
        window.unmaximize().map_err(|e| e.to_string())?;
        settles = SETTLES_ANIMATED;
    }
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let inner = window
        .inner_size()
        .map_err(|e| e.to_string())?
        .to_logical::<f64>(scale);
    let outer = window
        .outer_size()
        .map_err(|e| e.to_string())?
        .to_logical::<f64>(scale);
    let top = window
        .outer_position()
        .map_err(|e| e.to_string())?
        .to_logical::<f64>(scale);
    let monitor = window.current_monitor().map_err(|e| e.to_string())?;
    let area = monitor.as_ref().map(|monitor| {
        let area = monitor.work_area();
        let scale = monitor.scale_factor();
        (
            area.position.to_logical::<f64>(scale).y,
            area.size.to_logical::<f64>(scale).height,
        )
    });
    // The tallest window the monitor can show is its work area (menu bar and
    // Dock excluded), less whatever the platform counts outside `inner`. No
    // monitor answer means no ceiling we can name.
    let frame = outer.height - inner.height;
    let max = area.map_or(f64::INFINITY, |(_, height)| height - frame);
    let height = fitted_height(inner.height, content, viewport, MIN_HEIGHT, max);
    // The page also reports the height it settled at, which needs no resize.
    let resizes = !auto || (height - inner.height).abs() >= 0.5;
    {
        let mut following = autosize.lock();
        // Read again: a drag may have turned it off since this fit was asked for.
        if auto && !following.on {
            return Ok(false);
        }
        // macOS may send no resize once it has left full screen.
        following.fullscreen = false;
        following.fitted = Some(Fitted::next(
            following.fitted.as_ref(),
            height,
            (inner.width, inner.height),
            monitor.as_ref().map(display),
            resizes,
            Instant::now(),
            settles,
        ));
    }
    if !resizes {
        return Ok(true);
    }
    window
        .set_size(LogicalSize::new(inner.width, height))
        .map_err(|e| e.to_string())?;
    // Growing keeps the top where it is, which can push the bottom off screen.
    if let Some((area_top, area_height)) = area.filter(|_| height > inner.height) {
        let y = top_on_screen(top.y, height + frame, area_top, area_height);
        if y < top.y {
            window
                .set_position(LogicalPosition::new(top.x, y))
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_moves_by_the_gap_between_content_and_viewport() {
        // macOS: a 911pt frame holds an 883pt webview showing 680pt of tiles.
        assert_eq!(fitted_height(911.0, 680.0, 883.0, 400.0, 960.0), 708.0);
        // Content taller than the viewport grows the window.
        assert_eq!(fitted_height(600.0, 772.0, 572.0, 400.0, 960.0), 800.0);
        // Content is rounded up, so the last pixel row is never cut.
        assert_eq!(fitted_height(800.0, 612.2, 772.0, 400.0, 960.0), 641.0);
    }

    #[test]
    fn the_result_stays_within_the_window_s_range() {
        assert_eq!(fitted_height(900.0, 100.0, 872.0, 400.0, 960.0), 400.0);
        assert_eq!(fitted_height(600.0, 2000.0, 572.0, 400.0, 960.0), 960.0);
        assert_eq!(
            fitted_height(600.0, 2000.0, 572.0, 400.0, f64::INFINITY),
            2028.0
        );
    }

    #[test]
    fn a_monitor_shorter_than_the_floor_cannot_lower_it() {
        assert_eq!(fitted_height(600.0, 900.0, 572.0, 400.0, 300.0), 400.0);
    }

    fn fitted(height: f64) -> Fitted {
        Fitted {
            height,
            width: 700.0,
            before: vec![(1000.0, Instant::now() + BEFORE_COUNTS)],
            monitor: Some("A".into()),
            settling_until: None,
        }
    }

    #[test]
    fn a_height_near_the_fitted_one_is_ours() {
        let (at, now) = (fitted(800.0), Instant::now());
        for height in [800.0, 804.0, 796.0] {
            assert_eq!(
                judge(Some(&at), (700.0, height), Some("A"), false, now),
                Change::Ours
            );
        }
        // Against the fitted height, not the last one, so a slow drag adds up.
        for height in [805.0, 795.0, 700.0] {
            assert_eq!(
                judge(Some(&at), (700.0, height), Some("A"), false, now),
                Change::Dragged
            );
        }
    }

    #[test]
    fn heights_on_the_way_to_a_fit_are_ours() {
        let now = Instant::now();
        let at = Fitted {
            settling_until: Some(now + Duration::from_secs(1)),
            ..fitted(800.0)
        };
        assert_eq!(
            judge(Some(&at), (700.0, 1200.0), Some("A"), false, now),
            Change::Settling
        );
        let later = now + Duration::from_secs(2);
        assert_eq!(
            judge(Some(&at), (700.0, 1200.0), Some("A"), false, later),
            Change::Dragged
        );
    }

    /// A width drag held across a fit carries on from the size it began with.
    #[test]
    fn the_height_before_the_last_fit_is_ours() {
        let at = fitted(800.0);
        assert_eq!(
            judge(Some(&at), (700.0, 1000.0), Some("A"), false, Instant::now()),
            Change::Ours
        );
    }

    /// Minutes later, or by maximizing, that same height is the operator's.
    #[test]
    fn the_height_before_the_last_fit_stops_counting() {
        let (at, now) = (fitted(800.0), Instant::now());
        assert_eq!(
            judge(Some(&at), (700.0, 1000.0), Some("A"), true, now),
            Change::Dragged
        );
        let later = now + BEFORE_COUNTS + Duration::from_secs(1);
        assert_eq!(
            judge(Some(&at), (700.0, 1000.0), Some("A"), false, later),
            Change::Dragged
        );
        // A window autosize itself made fill the screen is "maximized" on macOS.
        assert_eq!(
            judge(Some(&at), (700.0, 800.0), Some("A"), true, later),
            Change::Ours
        );
    }

    /// Content taller than the screen is asked about twice while one drag is
    /// held, and a second drag can start right after the first.
    #[test]
    fn every_recent_height_counts_until_its_own_time_is_up() {
        let start = Instant::now();
        let after = |secs: f64| start + Duration::from_secs_f64(secs);
        let fit = |previous: Option<&Fitted>, from: f64, to: f64, at: Instant| {
            let resizes = from != to;
            Fitted::next(
                previous,
                to,
                (700.0, from),
                Some("A".into()),
                resizes,
                at,
                SETTLES,
            )
        };
        let is = |at: &Fitted, height: f64, now: Instant| {
            judge(Some(at), (700.0, height), Some("A"), false, now)
        };
        let first = fit(None, 600.0, 700.0, start);
        let reported = fit(Some(&first), 700.0, 700.0, after(1.0));
        assert_eq!(is(&reported, 600.0, after(2.0)), Change::Ours);
        let second = fit(Some(&reported), 700.0, 800.0, after(3.0));
        assert_eq!(is(&second, 600.0, after(4.0)), Change::Ours);
        assert_eq!(is(&second, 700.0, after(4.0)), Change::Ours);
        // Neither the report nor the second fit made the first height last longer.
        assert_eq!(is(&second, 600.0, after(5.5)), Change::Dragged);
        assert_eq!(is(&second, 700.0, after(5.5)), Change::Ours);
        assert_eq!(is(&second, 700.0, after(8.5)), Change::Dragged);
    }

    /// A width drag held still for any time goes back to the height it began
    /// at with its next step, and the width there is what gives it away.
    #[test]
    fn a_width_drag_held_past_a_fit_is_not_a_height_change() {
        let start = Instant::now();
        let monitor = || Some("A".to_owned());
        let first = Fitted::next(None, 700.0, (700.0, 600.0), monitor(), true, start, SETTLES);
        let long = start + BEFORE_COUNTS * 20;
        let dragged = |at: &Fitted, size| judge(Some(at), size, Some("A"), false, long);
        assert_eq!(dragged(&first, (720.0, 600.0)), Change::Ours);
        // A height change, with the width or without it, is still theirs.
        assert_eq!(dragged(&first, (720.0, 650.0)), Change::Dragged);
        assert_eq!(dragged(&first, (700.0, 600.0)), Change::Dragged);
        // Later fits do not forget it at once, and do in the end.
        let mut at = first;
        for (from, to) in [(700.0, 800.0), (800.0, 900.0), (900.0, 950.0)] {
            at = Fitted::next(Some(&at), to, (720.0, from), monitor(), true, long, SETTLES);
        }
        let later = long + SETTLES * 2;
        let dragged = |at: &Fitted| judge(Some(at), (740.0, 600.0), Some("A"), false, later);
        assert_eq!(dragged(&at), Change::Ours);
        let at = Fitted::next(
            Some(&at),
            500.0,
            (720.0, 950.0),
            monitor(),
            true,
            long,
            SETTLES,
        );
        assert_eq!(dragged(&at), Change::Dragged);
    }

    /// A resize as [`Autosize::resized`] takes it.
    fn step(at: &mut Fitted, size: (f64, f64), now: Instant) -> Change {
        at.resized(size, Some("A"), false, now)
    }

    /// A drag that has moved off the fitted width can pass back through it.
    #[test]
    fn a_held_width_drag_can_pass_back_through_the_fitted_width() {
        let start = Instant::now();
        let mut at = Fitted::next(
            None,
            700.0,
            (760.0, 600.0),
            Some("A".into()),
            true,
            start,
            SETTLES,
        );
        let held = start + Duration::from_secs(8);
        for (step_no, width) in [775.0, 770.0, 765.0, 755.0, 760.0].into_iter().enumerate() {
            let now = held + Duration::from_millis(16 * step_no as u64);
            assert_eq!(step(&mut at, (width, 600.0), now), Change::Ours, "{width}");
        }
        // The same size told twice is no change either.
        let now = held + Duration::from_millis(100);
        assert_eq!(step(&mut at, (760.0, 600.0), now), Change::Ours);
        assert_eq!(step(&mut at, (760.0, 640.0), now), Change::Dragged);
    }

    /// Once a width change is over, a later height change is judged like any.
    #[test]
    fn a_width_change_does_not_keep_the_old_heights_for_ever() {
        let start = Instant::now();
        let mut at = Fitted::next(
            None,
            700.0,
            (760.0, 600.0),
            Some("A".into()),
            true,
            start,
            SETTLES,
        );
        let soon = start + Duration::from_secs(1);
        assert_eq!(step(&mut at, (800.0, 700.0), soon), Change::Ours);
        let later = soon + BEFORE_COUNTS * 4;
        assert_eq!(step(&mut at, (800.0, 600.0), later), Change::Dragged);
    }

    #[test]
    fn a_report_without_a_resize_adopts_no_new_height() {
        let now = Instant::now();
        let monitor = || Some("A".to_owned());
        let reported = Fitted::next(None, 700.0, (700.0, 700.0), monitor(), false, now, SETTLES);
        assert_eq!(
            judge(Some(&reported), (700.0, 760.0), Some("A"), false, now),
            Change::Dragged
        );
        // One still arriving from the resize before it is.
        let fit = Fitted::next(None, 700.0, (700.0, 600.0), monitor(), true, now, SETTLES);
        let reported = Fitted::next(
            Some(&fit),
            700.0,
            (700.0, 700.0),
            monitor(),
            false,
            now,
            SETTLES,
        );
        assert_eq!(
            judge(Some(&reported), (700.0, 760.0), Some("A"), false, now),
            Change::Settling
        );
    }

    /// macOS can leave full screen at the size the window was created with, for
    /// the moment before the app puts its own back. That one may be a height
    /// from before an earlier fit too.
    #[test]
    fn the_height_put_back_after_full_screen_is_the_one_followed() {
        let start = Instant::now();
        let mut at = Fitted::next(
            None,
            480.0,
            (700.0, 500.0),
            Some("A".into()),
            true,
            start,
            SETTLES,
        );
        at.before.push((480.0, start));
        let left = start + BEFORE_COUNTS * 2;
        at.left_full_screen(left);
        assert_eq!(step(&mut at, (1024.0, 768.0), left), Change::Settling);
        let soon = left + Duration::from_millis(5);
        step(&mut at, (700.0, 480.0), soon);
        assert_eq!(at.height, 480.0);
        // So a move takes the fit along, and a height change there is theirs.
        at.moved_to(480.0, Some("B".into()));
        let later = left + SETTLES_ANIMATED * 2;
        assert_eq!(
            at.resized((700.0, 540.0), Some("B"), false, later),
            Change::Dragged
        );
    }

    /// Between displays of one scale only a move arrives, never a resize.
    #[test]
    fn a_move_to_another_display_takes_the_fit_along() {
        let mut at = fitted(800.0);
        at.moved_to(800.0, Some("B".into()));
        let now = Instant::now();
        assert_eq!(
            judge(Some(&at), (700.0, 700.0), Some("B"), false, now),
            Change::Dragged
        );
        // A height that is not the fit's is left for the resize to judge.
        let mut at = fitted(800.0);
        at.moved_to(600.0, Some("B".into()));
        assert_eq!(
            judge(Some(&at), (700.0, 600.0), Some("B"), false, now),
            Change::NewDisplay
        );
    }

    #[test]
    fn nothing_fitted_yet_is_never_a_drag() {
        assert_eq!(
            judge(None, (700.0, 640.0), Some("A"), false, Instant::now()),
            Change::Ours
        );
    }

    #[test]
    fn another_display_is_not_a_drag() {
        let at = fitted(800.0);
        assert_eq!(
            judge(Some(&at), (700.0, 600.0), Some("B"), false, Instant::now()),
            Change::NewDisplay
        );
    }

    #[test]
    fn a_window_that_would_pass_the_bottom_moves_up() {
        assert_eq!(top_on_screen(500.0, 700.0, 25.0, 1030.0), 355.0);
        assert_eq!(top_on_screen(100.0, 700.0, 25.0, 1030.0), 100.0);
        assert_eq!(top_on_screen(100.0, 1100.0, 25.0, 1030.0), 25.0);
        // Already above the top, on a display that ends lower: left alone.
        assert_eq!(top_on_screen(10.0, 300.0, 25.0, 1030.0), 10.0);
    }

    #[test]
    fn an_automatic_fit_needs_autosize_on_and_a_window_on_screen() {
        // auto, on, minimized, fullscreen
        assert!(may_fit(true, true, false, false));
        assert!(!may_fit(true, false, false, false));
        assert!(!may_fit(true, true, true, false));
        assert!(!may_fit(true, true, false, true));
        // Asked for by hand it always goes ahead: full screen has its own words.
        assert!(may_fit(false, false, false, true));
    }

    #[test]
    fn min_height_matches_the_window_config() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let window = &conf["app"]["windows"][0];
        assert_eq!(window["label"], "main");
        assert_eq!(window["minHeight"].as_f64(), Some(MIN_HEIGHT));
    }
}
