// The toolbar's Fit window to tiles, the menu beside it, and Autosize. This file
// measures the page and asks; Rust (`window_fit.rs`) resizes the window, and
// turns Autosize off when its height is changed by hand.
(function () {
  // The height has to hold this long, so a passing change moves nothing: longer
  // than one reading, or shortly after a press, a key or a resize, just a moment.
  const STEADY_MS = 1250, STEADY_ACTED_MS = 250, ACTED_MS = 1000;
  // How many readings in a row the page has to be shorter than the space its
  // tiles hold (layout-stability.js) before that space is given back.
  const SHORT_READINGS = 4;
  // At launch the window keeps its height until every source has a first
  // reading, or it would shrink to the loading tiles and grow back.
  const LAUNCH_MS = 10000;
  let on = false, ready = false, firstSeen = null;
  let timer = null, actedAt = -Infinity, shortReadings = 0;
  // The heights last asked about. The same ones are never asked twice, so a
  // height the screen cannot give is not asked for forever.
  let asked = null;
  let group = null, fitButton = null, arrow = null, menu = null, autoItem = null;
  let say = () => {}, turn = async () => {};

  function measure() {
    return {
      // The body has no height of its own (no 100vh, no overflow), so its box
      // is exactly the tiles plus the same padding as the sides. scrollHeight
      // would never shrink below the viewport. Rust moves the window by the gap
      // between the two, so the title bar never has to be known here.
      contentHeight: Math.ceil(document.body.getBoundingClientRect().height),
      viewportHeight: document.documentElement.clientHeight,
    };
  }
  const fitOnce = () => callRust("window_fit_height", { ...measure(), auto: false });

  function schedule() {
    clearTimeout(timer);
    const acted = performance.now() - actedAt < ACTED_MS;
    timer = on ? setTimeout(follow, acted ? STEADY_ACTED_MS : STEADY_MS) : null;
  }
  async function follow() {
    timer = null;
    if (!on || settingsOpen) return;
    const now = measure();
    // Rust still has to hear the height to keep, to know a drag from it.
    if (!ready) now.contentHeight = now.viewportHeight;
    // A larger display may give what the last one could not.
    const key = `${now.contentHeight} ${now.viewportHeight} ${screen.availHeight}`;
    if (key === asked) return;
    // Also when the page already fits: Rust has to know the height to keep, or a
    // later change of width there would read as a drag.
    asked = key;
    try {
      // `false`: full screen or minimized. Ask again once it is back.
      if (await callRust("window_fit_height", { ...now, auto: true }) === false) asked = null;
    } catch (error) {
      console.error("autosize failed:", String(error?.message ?? error));
    }
  }

  function show(enabled) {
    if (enabled !== on) {
      on = enabled;
      shortReadings = 0;
      asked = null;
      schedule();
    }
    // The stylesheet's caps that are shares of the window's height come off.
    document.documentElement.toggleAttribute("data-autosize", on);
    fitButton?.setAttribute("aria-pressed", String(on));
    autoItem?.setAttribute("aria-checked", String(on));
  }
  function acted() {
    actedAt = performance.now();
  }
  function giveBackSpace() {
    if (!on || !ready || settingsOpen) { shortReadings = 0; return; }
    const spare = document.body.getBoundingClientRect().height - window.soladorLayout.naturalHeight();
    shortReadings = spare > 1 ? shortReadings + 1 : 0;
    if (shortReadings < SHORT_READINGS) return;
    shortReadings = 0;
    window.soladorLayout.release();
  }
  /** A reading arrived. Off without being asked here means the height was
   *  changed by hand. */
  function paint(model) {
    firstSeen ??= performance.now();
    if (!ready)
      ready = !model.sources.some((s) => s.loading) || performance.now() - firstSeen > LAUNCH_MS;
    const dropped = on && !model.autosize;
    show(Boolean(model.autosize) && Boolean(window.__TAURI__));
    if (dropped) say(model.labels.autosizeOff);
    // Not `schedule`: a reading a second must not keep putting the wait off.
    if (on && !timer) schedule();
    // After this reading is painted, not before.
    requestAnimationFrame(giveBackSpace);
  }

  function close(refocus = false) {
    if (menu.hidden) return;
    menu.hidden = true;
    arrow.setAttribute("aria-expanded", "false");
    if (refocus) arrow.focus({ preventScroll: true });
  }
  function open() {
    menu.hidden = false;
    arrow.setAttribute("aria-expanded", "true");
    menu.firstElementChild.focus({ preventScroll: true });
  }
  function item(role, label, act) {
    const b = document.createElement("button");
    b.type = "button";
    b.setAttribute("role", role);
    b.tabIndex = -1;
    b.textContent = label;
    b.addEventListener("click", () => {
      close(true);
      act();
    });
    return b;
  }
  function onKey(e) {
    const items = [...menu.children], at = items.indexOf(e.target);
    if (menu.hidden) return;
    if (e.key === "Escape") {
      // Only the menu: Escape would also leave a Full view.
      e.stopPropagation();
      e.preventDefault();
      close(true);
    } else if (e.key === "Tab") {
      close(true);
    } else if (e.key === "Home" || e.key === "End") {
      e.preventDefault();
      items[e.key === "Home" ? 0 : items.length - 1].focus({ preventScroll: true });
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const step = e.key === "ArrowDown" ? 1 : -1;
      const from = at < 0 ? (step > 0 ? -1 : 0) : at;
      items[(from + step + items.length) % items.length].focus({ preventScroll: true });
    }
  }

  /**
   * The control for the toolbar: `fit` and `more` are its two buttons, `labels`
   * Rust's words. `tell(message)` puts a line under the toolbar, and
   * `change(on)` saves Autosize, resolving whether it was saved.
   */
  function mount({ fit, more, labels, tell, change }) {
    say = tell;
    turn = change;
    fitButton = fit;
    arrow = more;
    menu = document.createElement("div");
    menu.className = "db-fit-menu";
    menu.id = "db-fit-menu";
    menu.setAttribute("role", "menu");
    menu.setAttribute("aria-label", labels.fitMenu);
    menu.hidden = true;
    autoItem = item("menuitemcheckbox", labels.autosize, async () => {
      autoItem.disabled = true;
      const wanted = !on;
      if (await turn(wanted)) {
        // Asked for now, so it does not wait for the launch readings.
        ready = true;
        show(wanted);
      }
      autoItem.disabled = false;
    });
    menu.append(item("menuitem", labels.fitNow, () => fitButton.click()), autoItem);
    arrow.setAttribute("aria-haspopup", "menu");
    arrow.setAttribute("aria-expanded", "false");
    arrow.setAttribute("aria-controls", menu.id);
    arrow.addEventListener("click", () => (menu.hidden ? open() : close(true)));
    group = document.createElement("div");
    group.className = "db-fit";
    group.append(fit, arrow, menu);
    group.addEventListener("keydown", onKey);
    show(on);
    return group;
  }

  // On macOS a press on the toolbar's empty space starts a window drag and never
  // becomes a click, so the press itself closes the menu.
  document.addEventListener("pointerdown", (e) => {
    if (menu && !group.contains(e.target)) close();
  });
  new ResizeObserver(schedule).observe(document.body);
  for (const type of ["pointerdown", "pointerup", "keydown"]) addEventListener(type, acted, true);
  addEventListener("resize", () => {
    acted();
    schedule();
  });

  window.soladorAutosize = { mount, paint, fitOnce };
})();
