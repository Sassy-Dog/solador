// The overview receives finished rows, scopes, attention, and copy from Rust.
// Tile edits are persisted before they appear; polling never replaces what
// is being typed. Existing detailed renderers remain the destination for deeper work.
(function () {
  const root = document.getElementById("dashboardOverview");
  const fullView = document.getElementById("fullView");
  // Each source's panel title, which a tile's Full view names after the tile.
  const sourceTitles = {
    hosts: "hostsTitle",
    containers: "containersTitle",
    ghWorkflows: "reposTitle",
    ghRunners: "runnersTitle",
    aiUsage: "aiUsageTitle",
    usage: "usageTitle",
    azureCost: "azureTitle",
    actionsBilling: "actionsBillingTitle",
    services: "servicesTitle",
    sentryCrons: "cronsTitle",
    openclawAgents: "openclawTitle",
  };
  let model = null,
    editing = false,
    busy = false,
    pending = false,
    active = null;
  // "overview", or "full": a tile's Full view, which is the only other screen.
  let mode = "overview";
  // The open tile of a tile's Full view, whose id its source's command is
  // sent. Set exactly while mode is "full".
  let fullTile = null; // {id, source, loaded, failed, empty}
  // Bumped whenever a tile's Full view opens or closes; app.js's callRust drops
  // a panel reading that comes back under another value than it was asked at.
  let fullGeneration = 0;
  let viewMenu = null; // tile id
  let coveredTitle = null, fullNoteEl = null, fullStateEl = null;
  let history = [],
    dragged = null,
    initialized = false;
  let pointerDrag = null;
  // {x, y} of the click that moved a tile with the mouse; null when unarmed (#888).
  let stripGuard = null;
  let loadFailed = false, viewFailureLogged = false;
  let acknowledgementVersion = 0;
  // The press on an overview button: {button, key, reads}, or null (#957).
  let press = null;
  // The most reads one press holds (about 5s), so a release that no event
  // reports cannot leave old readings on screen.
  const PRESS_HOLD_READS = 5;
  // Whether this read's repaint waits for the press. A button that has gone or
  // is disabled has no click left to protect.
  function pressHolds() {
    if (!press || !press.button.isConnected || press.button.disabled) return false;
    return ++press.reads <= PRESS_HOLD_READS;
  }
  let appChrome = null, feedback = null, feedbackNotice = null;
  // A success message, painted for sighted users. Deliberately not `feedback`:
  // that is an error, and paintCockpitFailure yields to it.
  let note = null, noteNotice = null;
  const tiles = new Map();
  const q = (selector) => root.querySelector(selector) ||
    (appChrome?.matches(selector) ? appChrome : appChrome?.querySelector(selector));
  const text = (el, value) => {
    el.textContent = value ?? "";
    return el;
  };
  function node(tag, cls, value) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (value != null) text(el, value);
    return el;
  }
  const L = (key) => model?.labels?.[key] ?? "";
  function button(label, action, id, cls = "") {
    const b = node("button", cls, label);
    b.type = "button";
    b.dataset.action = action;
    if (id) b.dataset.id = id;
    return b;
  }
  function iconButton(label, action, path, existing = null) {
    const b = existing || button("", action, null, "db-icon");
    b.replaceChildren();
    b.className = "db-icon";
    b.dataset.action = action;
    b.setAttribute("aria-label", label);
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    const shape = document.createElementNS(svg.namespaceURI, "path");
    shape.setAttribute("d", path);
    svg.append(shape);
    const tooltip = node("span", "db-tooltip", label);
    tooltip.setAttribute("role", "tooltip");
    b.append(svg, tooltip);
    return b;
  }
  function paintFeedback() {
    const anchor = feedback?.anchor && q(feedback.anchor);
    // A toolbar control's failure sits under the toolbar, which both views
    // share; every other failure belongs to the overview.
    const inChrome = anchor && appChrome?.contains(anchor);
    const target = feedback && (inChrome ? appChrome : mode === "overview" && (feedback.anchor
      ? (feedback.scope && (anchor?.closest(feedback.scope) || q(feedback.scope)))
        || anchor?.closest(".db-warning-control, .db-volumes, .db-metric, .db-machine-block") || anchor
      : active ? q(".db-inspector") : appChrome));
    if (!target) { feedbackNotice?.remove(); return; }
    // Only status() announces the outcome. Polls may replace the surrounding
    // readings, so this visual notice must not itself be a live alert.
    feedbackNotice ||= node("p", "db-action-error");
    if (feedbackNotice.textContent !== feedback.message) text(feedbackNotice, feedback.message);
    if (target === appChrome) {
      if (target.nextElementSibling !== feedbackNotice) target.after(feedbackNotice);
    } else if (feedbackNotice.parentElement !== target) target.append(feedbackNotice);
  }
  // A success sits in the open inspector, else directly under the toolbar,
  // which is sticky, so it stays visible wherever the page is. It is not a live region: status() already announces it
  // through .db-live-note.
  function paintNote() {
    const target = note && (mode === "overview" && active ? q(".db-inspector") : appChrome);
    const pad = document.documentElement.style;
    if (!target) { noteNotice?.remove(); pad.removeProperty("--note-height"); return; }
    noteNotice ||= node("p", "db-action-note");
    // The toolbar's own height, which grows when its actions wrap.
    if (target === appChrome) noteNotice.style.setProperty("--note-top", `${appChrome.offsetHeight}px`);
    if (noteNotice.textContent !== note.message) text(noteNotice, note.message);
    if (target === appChrome) {
      if (target.nextElementSibling !== noteNotice) target.after(noteNotice);
    } else if (noteNotice.parentElement !== target) target.append(noteNotice);
    // Under the toolbar the note covers the band below it, so scrolled-into-view
    // content stops below the note too (app.css `scroll-padding-top`).
    if (target === appChrome) pad.setProperty("--note-height", `${noteNotice.offsetHeight}px`);
    else pad.removeProperty("--note-height");
  }
  // `scope` names a shared section whose notice belongs to the section itself,
  // whichever control inside it failed (never inside a button, input or select).
  function status(message, error = false, anchor = null, scope = null) {
    const el = q(".db-live-note");
    if (!el) return;
    if (el.textContent !== message) text(el, message);
    feedback = error && message ? {message, anchor, scope} : null;
    note = !error && message ? {message} : null;
    paintFeedback();
    paintNote();
  }
  function source(id) {
    return model.sources.find((s) => s.id === id);
  }
  function tile(id) {
    return model.layout.tiles.find((t) => t.id === id);
  }
  // The tile as Rust painted it, hidden ones included.
  function projected(id) {
    return [...model.tiles, ...(model.hiddenTiles || [])].find((t) => t.id === id);
  }
  // What a panel's command is sent: the open tile, for that tile's source only.
  function tileArgs(sourceId) {
    return fullTile?.source === sourceId ? { tile: fullTile.id } : {};
  }
  // The open tile's name, for the panel of that tile's source; null otherwise.
  function fullTileTitle(sourceId) {
    if (fullTile?.source !== sourceId) return null;
    return model?.tiles.find((t) => t.id === fullTile.id)?.title ?? null;
  }
  // The tile's name over its panel, Rust's scope note under the header row, and
  // under that the one sentence the body is waiting on: Rust's loading line
  // until this tile's own first reading lands (or `labels.tileReadFailed` once
  // a read for it was refused), then Rust's reason when the scope
  // kept nothing. A Machines tile whose `cockpit` read is failing says so
  // (`labels.cockpitFailed`) instead of promising a reading that is not coming.
  // No sentence is written here.
  function paintTileHeading() {
    const t = fullTile && model.tiles.find((x) => x.id === fullTile.id);
    const title = t && document.getElementById(sourceTitles[t.source]);
    if (!title) return;
    if (title.textContent !== t.title) text(title, t.title);
    const header = title.parentElement;
    if (!t.fullNote) {
      fullNoteEl?.remove();
    } else {
      fullNoteEl ||= node("p", "db-full-note");
      if (fullNoteEl.textContent !== t.fullNote) text(fullNoteEl, t.fullNote);
      if (header.nextElementSibling !== fullNoteEl) header.after(fullNoteEl);
    }
    const failed = t.source === "hosts" ? cockpitFailed : fullTile.failed;
    const waiting = failed ? L(t.source === "hosts" ? "cockpitFailed" : "tileReadFailed") : t.fullLoading;
    const state = fullTile.loaded ? fullTile.empty : waiting;
    if (!state) {
      fullStateEl?.remove();
      return;
    }
    fullStateEl ||= node("p", "db-full-state");
    if (fullStateEl.textContent !== state) text(fullStateEl, state);
    const after = t.fullNote ? fullNoteEl : header;
    if (after.nextElementSibling !== fullStateEl) after.after(fullStateEl);
  }
  // This tile's own first reading has landed (app.js's callRust). One for a
  // tile that is no longer open is not this view's.
  function tileResponse(tileId, payload) {
    if (fullTile?.id !== tileId) return;
    fullTile.loaded = true;
    fullTile.empty = payload.tileEmpty ?? null;
    fullView.removeAttribute("data-tile-loading");
    paintTileHeading();
  }
  // A read for tile `tileId` was refused (app.js's callRust), under the view it
  // was asked for. No panel renderer paints a failure (each keeps its last good
  // body), so the loading rule stays: the body stays hidden and Rust's
  // `labels.tileReadFailed` replaces the loading line. A later success
  // supersedes it: `tileResponse` marks the tile loaded, and a loaded tile's
  // line is its own `tileEmpty`, never this one. Machines is not handled here:
  // its line is `cockpitFailed`, from `setCockpitFailed` (#656).
  function tileFailed(tileId) {
    if (fullTile?.id !== tileId || fullTile.loaded || fullTile.source === "hosts") return;
    fullTile.failed = true;
    paintTileHeading();
  }
  // The tile whose row gap is on the page: the open Full view's, if any.
  function spacingTile(m) {
    return fullTile ? m.tiles.find((t) => t.id === fullTile.id) : undefined;
  }
  function leaveTile() {
    if (coveredTitle) text(coveredTitle.el, coveredTitle.text);
    coveredTitle = null;
    fullNoteEl?.remove();
    fullStateEl?.remove();
    fullView.removeAttribute("data-tile-loading");
    fullTile = null;
    fullGeneration++;
  }
  function colored(tag, cls, value, color) {
    const el = node(tag, cls, value);
    if (color) el.style.color = color;
    return el;
  }
  function actionLabel(b, title) {
    b.setAttribute("aria-label", `${b.textContent} ${title}`);
    return b;
  }
  function acknowledgementBadge(metric, compact = false) {
    const acknowledgement = metric?.acknowledgement;
    if (!acknowledgement?.badge) return null;
    const badge = node("span", "db-acknowledged", compact ? "✓" : acknowledgement.badge);
    badge.title = acknowledgement.help;
    if (compact) {
      badge.setAttribute("role", "img");
      badge.setAttribute("aria-label", `${metric.label}: ${acknowledgement.badge}`);
    }
    return badge;
  }
  // A note Rust marks `noteShown` (a reset emptied the meter, and the note is
  // the only reason), where Detail paints the figure in place of the meter.
  function shownNote(metric) {
    return metric?.noteShown && metric.note ? node("p", "db-meter-note", metric.note) : null;
  }
  function warningControls(row) {
    const controls = node("div", "db-warning-controls");
    for (const metric of row.metrics || []) {
      const acknowledgement = metric.acknowledgement;
      if (!acknowledgement?.available) continue;
      const field = node("div", "db-warning-control");
      const control = button(acknowledgement.actionLabel, "acknowledge-warning", row.id);
      control.dataset.metric = acknowledgement.metric;
      control.disabled = busy || !window.__TAURI__;
      const help = node("p", "db-sub", acknowledgement.help);
      help.id = `db-warning-${row.id}-${acknowledgement.metric}`;
      control.setAttribute("aria-describedby", help.id);
      field.append(control, help);
      controls.append(field);
    }
    controls.hidden = !controls.childElementCount;
    return controls;
  }
  function fitControl() {
    const more = iconButton(L("fitMenu"), "fitMenu", "m7 10 5 5 5-5");
    more.classList.add("db-fit-more");
    return window.soladorAutosize.mount({
      fit: iconButton(L("fitHeight"), "fitHeight", "M4 3h16M4 21h16M12 7v10M9 10l3-3 3 3M9 14l3 3 3-3"),
      more,
      labels: model.labels,
      // In the page it takes room, so it goes away by itself.
      tell(message) {
        status(message);
        setTimeout(() => { if (note?.message === message) status(""); }, 6000);
      },
      async change(enabled) {
        // A reading asked for before the save still says the old state.
        acknowledgementVersion++;
        try {
          await callRust("window_set_autosize", { enabled });
          model.autosize = enabled;
          status("");
          return true;
        } catch (e) {
          status(String(e), true, '[data-action="fitHeight"]');
          return false;
        } finally {
          acknowledgementVersion++;
        }
      },
    });
  }
  function makeChrome() {
    const chrome = node("header", "db-chrome");
    appChrome = chrome;
    markTitleBar(chrome);
    // The way back from a tile's Full view; shown only there.
    const back = button("", "overview", null, "db-back");
    const arrow = node("span", "", "←");
    arrow.setAttribute("aria-hidden", "true");
    back.append(arrow, node("span", "", L("back")));
    back.hidden = true;
    // Attention chips live right in the top bar on the overview: one fixed-
    // height row whose overflow scrolls sideways rather than growing the bar,
    // so tiles below never shift when sources start or stop needing attention.
    const attention = node("div", "db-attention");
    attention.setAttribute("role", "region");
    attention.setAttribute("aria-label", L("attention"));
    const items = node("div", "db-attention-items");
    items.tabIndex = 0;
    items.setAttribute("aria-label", L("attention"));
    const more = button("", "attentionAll", null, "db-attention-more");
    more.hidden = true;
    more.setAttribute("aria-controls", "dashboardInspector");
    attention.append(items, more);
    const actions = node("div", "db-actions");
    if (!window.__TAURI__)
      actions.append(node("span", "db-sample", L("preview")));
    actions.append(
      iconButton(L("add"), "catalog", "M12 5v14M5 12h14"),
      iconButton(L("undo"), "undo", "M9 4 4 9l5 5M4 9h10a6 6 0 0 1 0 12h-3"),
      fitControl(),
      iconButton(L("edit"), "edit", "M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7M16 3a2.12 2.12 0 0 1 3 3l-9 9-4 1 1-4ZM14 5l3 3"),
      iconButton(L("settings"), "settings", "m9 3-.5 2-2 1L4.5 5.5l-2 3.5L4 10.5v3L2.5 15l2 3.5 2-.5 2 1 .5 2h4l.5-2 2-1 2 .5 2-3.5-1.5-1.5v-3L19.5 9l-2-3.5-2 .5-2-1-.5-2ZM14.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 0 1 7 0Z"),
    );
    chrome.append(back, attention, actions);
    const editbar = node("div", "db-editbar");
    editbar.append(
      node("span", "db-editbar-hint", L("editHint")),
      button("", "hidden", null, "db-hidden-count"),
    );
    const inspector = node("section", "db-inspector");
    inspector.id = "dashboardInspector";
    inspector.hidden = true;
    inspector.setAttribute("aria-labelledby", "dashboardInspectorTitle");
    const grid = node("main", "db-grid");
    grid.setAttribute("aria-label", L("subtitle"));
    const live = node("span", "db-live-note");
    live.setAttribute("role", "status");
    live.setAttribute("aria-live", "polite");
    root.replaceChildren(chrome, editbar, inspector, grid, live);
    mountWindowSize();
    // Which chips are clipped is DOM geometry, so the only thing decided here
    // is the count; Rust sent the order, the sentence and the list.
    new ResizeObserver(syncOverflow).observe(attention);
    initialized = true;
  }
  const TILE_WIDTHS = ["tiny", "small", "medium", "large", "xlarge", "wide"];
  function normalizeWidth(raw) {
    if (raw === "full") return "wide";
    return TILE_WIDTHS.includes(raw) ? raw : "small";
  }
  // The width the dashboard has, or had: hidden behind Settings it measures
  // zero, so the side margins last measured are taken off the window's width.
  let sideMargins = 0;
  function layoutWidth() {
    const width = root.clientWidth || fullView.clientWidth;
    if (width) sideMargins = innerWidth - width;
    return width || innerWidth - sideMargins;
  }
  function activeBreakpointInfo() {
    const bp = model?.breakpoints;
    const compactMaxPx = Number(bp?.compactMaxPx) || 800;
    const wideMinPx = Number(bp?.wideMinPx) || 1360;
    const width = layoutWidth();
    const id = width < compactMaxPx ? "compact" : width >= wideMinPx ? "wide" : "standard";
    const tier = bp?.tiers?.find((t) => t.id === id);
    const label = tier?.label || (id === "compact" ? "Compact" : id === "wide" ? "Wide" : "Standard");
    const range =
      tier?.range ||
      (id === "compact"
        ? `< ${compactMaxPx} px`
        : id === "wide"
          ? `≥ ${wideMinPx} px`
          : `${compactMaxPx}–${wideMinPx - 1} px`);
    return { id, label, range, compactMaxPx, wideMinPx };
  }
  function tileWidthFor(layoutTile, bpId) {
    const explicit = layoutTile?.widths?.[bpId];
    if (explicit && (TILE_WIDTHS.includes(explicit) || explicit === "full")) {
      return normalizeWidth(explicit);
    }
    const base = normalizeWidth(layoutTile?.width);
    if (bpId === "compact") {
      return ["large", "xlarge", "wide"].includes(base) ? "wide" : "medium";
    }
    return base;
  }
  function setTileWidthFor(layoutTile, bpId, size) {
    const normalized = normalizeWidth(size);
    if (bpId === "standard") {
      layoutTile.width = normalized;
      if (layoutTile.widths && "standard" in layoutTile.widths) {
        delete layoutTile.widths.standard;
        if (!Object.keys(layoutTile.widths).length) delete layoutTile.widths;
      }
      return;
    }
    layoutTile.widths = { ...(layoutTile.widths || {}), [bpId]: normalized };
  }
  let lastBreakpointId = null;
  function updateEditHint() {
    const hint = q(".db-editbar-hint");
    if (!hint || !model) return;
    const bp = activeBreakpointInfo();
    const suffix = L("editBreakpoint")
      ? L("editBreakpoint").replace("{label}", bp.label).replace("{range}", bp.range)
      : "";
    text(hint, suffix ? `${L("editHint")} ${suffix}` : L("editHint"));
  }
  function warnings(values, wrap = node("div", "db-warnings")) {
    const signature = JSON.stringify(values || []);
    if (wrap.warningSignature === signature) return wrap;
    wrap.warningSignature = signature;
    wrap.replaceChildren();
    wrap.removeAttribute("tabindex");
    wrap.removeAttribute("title");
    if (values?.length) {
      wrap.tabIndex = 0;
      wrap.setAttribute("role", "note");
      wrap.title = values.map(v => v.text).join(" · ");
    }
    for (const v of values || [])
      wrap.append(colored("p", "db-warning", v.text, v.color));
    return wrap;
  }
  // The header's route from a warning to its source: Rust's `warningAction`
  // (label and source), carrying this tile's own source and scope. Placed beside the warnings,
  // outside the clipped line. Repainted with them; absent when Rust sent null.
  function warningLink(t, subtitle) {
    subtitle.querySelector(".db-warning-action")?.remove();
    const a = t.warningAction;
    const own = tile(t.id);
    if (!a || !own) return;
    const b = button(a.label, a.action, t.id, "db-warning-action");
    b.dataset.source = a.source;
    b.dataset.scope = own.scope;
    subtitle.append(b);
  }
  // The options that change a tile's size, as a number per combination: the
  // selected repos are among them, and an attribute must not name one that is
  // minimized. `layout-stability.js` only compares it.
  const optionKeys = new Map();
  function optionsKey(t) {
    const options = JSON.stringify([t.rowLimit, t.runnerView, t.selectedRepos, t.showDisk]);
    if (!optionKeys.has(options)) optionKeys.set(options, String(optionKeys.size));
    return optionKeys.get(options);
  }
  // The arrow that minimizes a tile (`item` null) or one of its sections, in
  // Rust's words. Null where Rust sent none: the section has no arrow.
  function minimizeArrow(t, item, state) {
    if (!state.minimizeLabel) return null;
    const b = button("", "minimize", t.id, "db-minimize");
    if (item !== null) b.dataset.item = item;
    b.setAttribute("aria-label", state.minimizeLabel);
    b.setAttribute("aria-expanded", String(!state.minimized));
    return b;
  }
  function tileHeading(t, tag, link = true) {
    const heading = node("div", "db-tile-heading");
    const context = `${t.scopeLabel} · ${L(t.presentation)}`;
    heading.title = context;
    const subtitle = node("div", "db-tile-subtitle");
    const note = node("p", "db-tile-note", context);
    // Default unscoped Summary tiles omit the repetitive "All resources · Summary"
    // text; custom scopes or Detailed tiles keep a compact inline note beside the
    // title, and warnings replace it on the same line so rows never shift.
    if (t.scopeLabel === "All resources" && t.presentation === "summary") {
      note.hidden = true;
    }
    subtitle.append(note, warnings(t.warnings));
    if (link) warningLink(t, subtitle);
    const title = node(tag, "db-tile-title", t.title);
    title.setAttribute("aria-description", context);
    heading.append(title, subtitle);
    return heading;
  }
  // The Copilot card's billing halves (Rust's `halves`): GitHub's term and the
  // dollars on one line, whose bill it is and what was used under it, so the
  // tile's width can never cut the dollars off. One builder for the overview
  // card and for Detail's table and list, or `null` for a row with none.
  function halvesNode(row) {
    if (!row.halves?.length) return null;
    const halves = node("div", "db-halves");
    for (const half of row.halves) {
      const part = node("div", "db-half");
      part.dataset.half = half.id;
      const line = node("div", "db-half-line");
      line.append(node("span", "db-half-label", half.label), colored("span", "db-half-value", half.value, half.valueColor));
      part.append(line);
      if (half.owner) part.append(node("p", "db-half-owner", half.owner));
      if (half.note) part.append(node("p", "db-half-note", half.note));
      halves.append(part);
    }
    return halves;
  }
  // Rust's sentence on where a plan card's figures are from when they are not
  // the plan read's (Claude Code's status line, while Anthropic refuses the
  // read), as one note line in the style of a half's note; `null` for a row
  // with none. One builder for the overview card and for Detail's list and
  // table, and the words are Rust's.
  function sourceNote(row) {
    return row.source ? node("p", "db-source-note", row.source) : null;
  }
  // `cardCounts`: in a Repos owner card, the count slots Rust names for a card
  // (null everywhere else). The status word is not a card column; the dot
  // carries it there, and the accessible name below still says it.
  function makeRow(row, t, detail = false, interactive = true, cardCounts = null) {
    const wrap = node(
      "div",
      row.metrics?.length || row.halves?.length ? "db-host" : "db-compact-row",
    );
    const b = interactive ? button("", row.grouped ? "runner-group" : "row", row.id, "db-item") : node("div", "db-item");
    if (row.grouped) wrap.classList.add("db-runner-group");
    b.dataset.source = t.source;
    b.dataset.tileId = t.id;
    const name = node("span", "db-row-label"),
      dot = node("span", "db-dot");
    dot.setAttribute("aria-hidden", "true");
    dot.style.color = row.color;
    if (row.blinking) dot.classList.add("db-dot-blink");
    name.append(dot, node("span", "db-item-name", row.label));
    b.append(name);
    const shownCounts = cardCounts ? (row.counts || []).filter(c => cardCounts.includes(c.header)) : row.counts;
    if (shownCounts?.length) {
      // Values and singular/plural labels come verbatim from Rust. CSS
      // shows only the numbers beneath shared column headers at every
      // width; the accessible row name below keeps the full count labels.
      const counts = node("span", "db-row-counts");
      b.classList.add("db-item-tabular");
      shownCounts.forEach((c, i) => {
        if (i) counts.append(" · ");
        const cell = node("span", "db-count");
        cell.dataset.header = c.header;
        // Rust's words for what the bare number hides (who opened the PRs).
        if (c.title) cell.title = c.title;
        cell.append(node("strong", "", c.value), " ", node("span", "", c.label));
        counts.append(cell);
      });
      b.append(counts);
    }
    if (!cardCounts) b.append(colored("span", "db-value", row.value, row.valueColor));
    // A `—` row's reason is Rust's own `reason` key, set only where a `—`
    // has one (#925): muted, ellipsised text on the summary card's one line.
    // The detailed presentation already paints `detail` as its description.
    if (!cardCounts && !detail && row.reason) {
      b.classList.add("db-item-reasoned");
      b.append(node("span", "db-value-reason", row.reason));
    }
    b.title = [row.label, row.value, row.detail].filter(Boolean).join(" · ");
    if (shownCounts?.length) b.setAttribute("aria-label", [row.label, ...shownCounts.map(c => c.title || `${c.value} ${c.label}`), row.value].join(" · "));
    wrap.append(b);
    if (row.minimizeKey) {
      wrap.className = "db-host db-section";
      const arrow = interactive && minimizeArrow(t, row.minimizeKey, row);
      if (arrow) wrap.prepend(arrow);
      if (row.minimized) return wrap;
    }
    if (row.metrics?.length) {
      const stats = node("div", "db-host-stats");
      for (const m of row.metrics) {
        // The meter itself is meter.js's, shared with the Usage panel.
        const { metric, label, reading } = window.soladorMeter.metricNode(m, row.label);
        // An acknowledged warning is a ✓ beside its value, not a line of its
        // own: it lasts as long as the warning, which can be all day.
        const badge = acknowledgementBadge(m, true);
        if (badge) reading.append(" ", badge);
        // Beside the mount it hides, so the percentage keeps the right edge
        // every other reading on the card uses.
        if (m.mount && interactive) {
          const hide = volumeButton(row, m.mount, true);
          hide.dataset.origin = "tile";
          label.insertBefore(hide, reading);
        }
        stats.append(metric);
      }
      wrap.append(stats);
    }
    // Under the meters, when the figures are not the plan read's.
    const sourced = sourceNote(row);
    if (sourced) wrap.append(sourced);
    // Under the seat meter, when the card has halves.
    const halves = halvesNode(row);
    if (halves) wrap.append(halves);
    const description = detail ? row.detail : row.compactDetail;
    if (detail || t.source === "sentryCrons") {
      const copy = node("p", "db-sub db-row-description", description || "");
      copy.title = description || "";
      wrap.append(copy);
    }
    if (detail && row.details) {
      const metrics = node("div", "db-extra-metrics");
      for (const m of row.details) {
        const r = node("div", "db-row");
        r.append(
          node("span", "db-muted", m.label),
          node("span", "", m.value ?? "—"),
        );
        metrics.append(r);
      }
      wrap.append(metrics);
    }
    return wrap;
  }
  // A Repos tile's owners, as Rust grouped them (`ownerGroups`): each owner's
  // header, the tile's shown rows that belong to it — Rust already ordered
  // `rows` owner by owner — and that owner's own more line. Which owners share
  // a row, which spans and how many columns it splits into are Rust's
  // (`cardOrder`, `cardColumns`, `splitColumns`); nothing here decides them.
  function hasOwners(t) {
    return Boolean(t.ownerGroups?.length && (t.rows.length || t.ownerGroups.some((g) => g.minimized)));
  }
  function ownerRows(t, group) {
    return t.rows.filter((r) => r.owner === group.owner);
  }
  // Column-major, the way the Repos panel splits a long list (`chunk` in
  // github.js): down one column and on to the next, in the tile's order.
  function columnsOf(items, columns) {
    const per = Math.max(1, Math.ceil(items.length / columns));
    const out = [];
    for (let i = 0; i < items.length; i += per) out.push(items.slice(i, i + per));
    return out;
  }
  function ownerHead(t, group, sections, interactive) {
    const head = node("div", sections ? "db-owner db-item-tabular" : "db-owner");
    head.dataset.owner = group.owner;
    // Rust sends no totals for an owner it does not name, which has no tooltip.
    if (group.totalsText) head.title = [group.owner, group.totalsText].join(" · ");
    const name = node("span", "db-row-label");
    const dot = colored("span", "db-dot", "", group.color);
    dot.setAttribute("aria-hidden", "true");
    const arrow = interactive && minimizeArrow(t, group.minimizeKey, group);
    if (arrow) name.append(arrow);
    name.append(dot, node("span", "db-owner-name", group.owner));
    head.append(name);
    if (sections) {
      // The totals sit under the columns they total; READY has none.
      const counts = node("span", "db-row-counts");
      group.counts.forEach((c, i) => {
        if (i) counts.append(" · ");
        const cell = node("span", "db-count");
        cell.dataset.header = c.header;
        cell.append(node("strong", "", c.value));
        counts.append(cell);
      });
      head.append(counts, node("span", "db-value", group.runningLabel || ""));
    } else head.append(node("span", "db-owner-totals", group.totalsText || ""));
    return head;
  }
  function ownerMore(t, group, interactive) {
    if (!group.moreLabel) return null;
    return interactive
      ? button(group.moreLabel, "details", t.id, "db-more db-owner-more db-plain")
      : node("p", "db-sub db-owner-more", group.moreLabel);
  }
  function costSparkline(trend) {
    const pts = trend?.points;
    if (!Array.isArray(pts) || pts.length < 2) return null;
    const wrap = node("div", "db-cost-chart");
    const ns = "http://www.w3.org/2000/svg";
    const W = 240, H = 36, padY = 2;
    const max = Math.max(Number(trend.max) || 0, ...pts, 0.01);
    const svg = document.createElementNS(ns, "svg");
    svg.setAttribute("class", "db-cost-svg");
    svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
    svg.setAttribute("preserveAspectRatio", "none");
    svg.setAttribute("role", "img");
    svg.setAttribute("aria-label", trend.caption || trend.label || "Daily spend");
    const avg = Number(trend.avg);
    if (Number.isFinite(avg) && avg > 0) {
      const avgY = H - padY - (avg / max) * (H - padY * 2);
      const line = document.createElementNS(ns, "line");
      line.setAttribute("x1", "0");
      line.setAttribute("x2", String(W));
      line.setAttribute("y1", avgY.toFixed(1));
      line.setAttribute("y2", avgY.toFixed(1));
      line.setAttribute("class", "db-cost-avg");
      svg.append(line);
    }
    const n = pts.length;
    const gap = n > 24 ? 1.5 : 2.5;
    const barW = Math.max(2, (W - gap * (n - 1)) / n);
    const color = trend.color || "#3fc8d4";
    const dates = trend.dates || [];
    for (let i = 0; i < n; i++) {
      const v = Math.max(0, Number(pts[i]) || 0);
      const h = Math.max(2, (v / max) * (H - padY * 2));
      const x = i * (barW + gap);
      const y = H - padY - h;
      const rect = document.createElementNS(ns, "rect");
      rect.setAttribute("x", x.toFixed(1));
      rect.setAttribute("y", y.toFixed(1));
      rect.setAttribute("width", barW.toFixed(1));
      rect.setAttribute("height", h.toFixed(1));
      rect.setAttribute("rx", "1.5");
      rect.setAttribute("fill", color);
      rect.setAttribute("fill-opacity", v >= max * 0.99 ? "1" : i === n - 1 ? "0.9" : "0.62");
      const title = document.createElementNS(ns, "title");
      title.textContent = dates[i] ? `${dates[i]} · $${v.toFixed(2)}` : `$${v.toFixed(2)}`;
      rect.append(title);
      svg.append(rect);
    }
    wrap.append(svg);
    if (trend.caption) wrap.append(node("p", "db-cost-caption", trend.caption));
    return wrap;
  }
  function paintCostCard(box, t, interactive = true) {
    const c = t.costCard;
    if (!c) return;
    const card = node("div", "db-host db-cost-card");
    const head = interactive
      ? button("", "row", "mtd", "db-item db-cost-head")
      : node("div", "db-item db-cost-head");
    head.dataset.source = t.source;
    head.dataset.tileId = t.id;
    const name = node("span", "db-row-label");
    const dot = node("span", "db-dot");
    dot.setAttribute("aria-hidden", "true");
    dot.style.color = c.dotColor || c.valueColor;
    name.append(dot, node("span", "db-item-name", c.label));
    const val = colored("span", "db-cost-total", c.value, c.valueColor);
    head.append(name, val);
    card.append(head);
    if (c.caption) {
      card.append(colored("p", "db-cost-rollover", c.caption, c.captionColor));
    }
    if (c.meter) {
      const meters = node("div", "db-host-stats db-cost-meter");
      meters.append(window.soladorMeter.metricNode(c.meter, t.title).metric);
      card.append(meters);
    }
    if (c.stats?.length) {
      const stats = node("div", "db-cost-stats");
      for (const s of c.stats) {
        const item = node("div", "db-cost-stat");
        item.append(
          node("span", "db-cost-stat-label", s.label),
          colored("strong", "db-cost-stat-value", s.value, s.color),
        );
        stats.append(item);
      }
      card.append(stats);
    }
    const chart = costSparkline(c.dailyTrend);
    if (chart) card.append(chart);
    box.append(card);
  }
  function paintOwners(box, t, interactive) {
    const detailed = t.presentation === "detailed";
    const sections = t.repoLayout === "sections";
    box.dataset.layout = sections ? "sections" : "cards";
    if (sections) {
      box.append(repoHeader(t, interactive));
      for (const group of t.ownerGroups) {
        box.append(ownerHead(t, group, true, interactive));
        if (group.minimized) continue;
        for (const row of ownerRows(t, group)) box.append(makeRow(row, t, detailed, interactive));
        const more = ownerMore(t, group, interactive);
        if (more) box.append(more);
      }
      return;
    }
    const cards = node("div", "db-owner-cards");
    // CSSOM, never a `style=""` attribute: `style-src 'self'` blocks it.
    cards.style.setProperty("--owner-cols", String(t.cardColumns || 1));
    for (const index of t.cardOrder || []) {
      const group = t.ownerGroups[index];
      if (!group) continue;
      const card = node("section", "db-owner-card");
      card.dataset.owner = group.owner;
      if (group.spans) card.dataset.span = "true";
      card.append(ownerHead(t, group, false, interactive));
      cards.append(card);
      if (group.minimized) continue;
      const columns = node("div", "db-owner-cols");
      columns.style.setProperty("--split", String(group.splitColumns || 1));
      for (const part of columnsOf(ownerRows(t, group), group.splitColumns || 1)) {
        const column = node("div", "db-owner-col");
        column.append(repoHeader(t, interactive, t.cardCounts));
        for (const row of part) column.append(makeRow(row, t, detailed, interactive, t.cardCounts));
        columns.append(column);
      }
      card.append(columns);
      const more = ownerMore(t, group, interactive);
      if (more) card.append(more);
    }
    box.append(cards);
  }
  // `cardCounts` as in makeRow: a card's head carries only those counts, and
  // no Status heading because a card has no status column.
  function repoHeader(t, interactive = true, cardCounts = null) {
    const header = node("div", "db-repo-head db-item-tabular");
    const counts = node("span", "db-row-counts");
    for (const [index, column] of (t.sortColumns || []).entries()) {
      if (cardCounts && index > 0 && !cardCounts.includes(column.header)) continue;
      const selected = column.key === t.sortBy;
      const control = interactive ? button("", "sort", t.id, "db-sort") : node("span", "db-sort");
      control.dataset.column = column.key;
      control.setAttribute("aria-label", `${column.label}${selected ? ` · ${L(t.sortDescending ? "descending" : "ascending")}` : ""}`);
      if (interactive) {
        control.setAttribute("aria-pressed", String(selected));
        control.disabled = busy;
      }
      const indicator = node("strong", "", selected ? (t.sortDescending ? "↓" : "↑") : "");
      indicator.setAttribute("aria-hidden", "true");
      control.append(indicator, node("span", "", column.label));
      if (index === 0) {
        const name = node("span", "db-row-label");
        name.append(control);
        header.append(name, counts);
      } else if (column.key === "status") {
        const status = node("span", "db-value");
        status.append(control);
        header.append(status);
      } else {
        if (counts.children.length) counts.append(" · ");
        control.classList.add("db-count");
        // Rust names the slot (`header`), so the DEP column's CSS width holds
        // though it sorts by `dependabot`.
        control.dataset.header = column.header ?? column.key.toUpperCase();
        counts.append(control);
      }
    }
    return header;
  }
  function updateTiles(force = false) {
    const grid = q(".db-grid"),
      ids = new Set(model.tiles.map((t) => t.id)),
      bp = activeBreakpointInfo();
    lastBreakpointId = bp.id;
    updateEditHint();
    for (const [id, el] of tiles)
      if (!ids.has(id)) {
        el.remove();
        tiles.delete(id);
        // An open View menu belongs to its tile: with the tile gone nothing
        // else would clear it, and the same id coming back would reopen it.
        if (viewMenu === id) viewMenu = null;
      }
    const empty = grid.querySelector(".db-empty");
    if (empty) empty.remove();
    if (!model.tiles.length) grid.append(node("p", "db-empty", L("empty")));
    model.tiles.forEach((t, index) => {
      let el = tiles.get(t.id),
        fresh = !el;
      if (!el) {
        el = node("article", "db-tile");
        el.dataset.tile = t.id;
        el.append(
          node("div", "db-tools"),
          node("header", "db-tile-head"),
          node("div", "db-tile-content"),
          node("footer", "db-tile-footer"),
        );
        tiles.set(t.id, el);
      }
      if (grid.children[index] !== el)
        grid.insertBefore(el, grid.children[index] || null);
      const stored = tile(t.id);
      const effectiveWidth = stored ? tileWidthFor(stored, bp.id) : normalizeWidth(t.width);
      el.dataset.width = effectiveWidth;
      el.dataset.rowSpan = String(t.rowSpan || 1);
      el.dataset.source = t.source;
      el.dataset.presentation = t.presentation;
      el.dataset.options = optionsKey(t);
      el.dataset.scope = t.scopeLabel;
      el.setAttribute("aria-label", t.title);
      el.classList.toggle("db-editable", editing);
      if (!editing) stripGuard = null;
      const tools = el.querySelector(".db-tools");
      tools.hidden = !editing;
      if (force || fresh) {
        const handle = node("span", "db-drag", `⠿ ${L("move")}`);
        tools.replaceChildren(handle);
        for (const [action, key, symbol, disabled] of [
          ["earlier", "earlier", "←", index === 0],
          ["later", "later", "→", index === model.tiles.length - 1],
          ["hide", "hide", L("hide"), false],
        ]) {
          const b = button(symbol, action, t.id);
          b.setAttribute("aria-label", `${L(key)} ${t.title}`);
          b.disabled = disabled || busy;
          tools.append(b);
        }
        // The width toggle reads and saves the active breakpoint's width
        // (`Compact`, `Standard`, or `Wide`). Compact buttons show fractions
        // (`1/4`..`Full`) with full labels in `title`.
        const sizes = node("span", "db-width");
        sizes.setAttribute("role", "group");
        sizes.setAttribute("aria-label", `${L("width")} ${t.title}`);
        for (const size of TILE_WIDTHS) {
          const w = button(L(`${size}Short`) || L(size), "width", t.id);
          w.dataset.width = size;
          w.title = L(size);
          w.setAttribute("aria-pressed", String(effectiveWidth === size));
          w.disabled = busy;
          sizes.append(w);
        }
        tools.append(sizes);
        const heading = tileHeading(t, "h2");
        const config = actionLabel(
          button(L("configure"), "configure", t.id),
          t.title,
        );
        config.hidden = !editing;
        config.disabled = busy;
        el.querySelector(".db-tile-head").replaceChildren(heading, config);
      }
      paintMinimized(el, t);
      if (force || fresh || (!editing && !dragged)) {
        warnings(t.warnings, el.querySelector(".db-tile-head .db-warnings"));
        warningLink(t, el.querySelector(".db-tile-head .db-tile-subtitle"));
        const content = el.querySelector(".db-tile-content");
        content.tabIndex = 0;
        content.setAttribute("role", "region");
        content.setAttribute("aria-label", t.title);
        let rows = content.querySelector(":scope > .db-tile-rows");
        if (!rows) {
          rows = node("div", "db-tile-rows");
          content.append(rows);
        }
        rows.replaceChildren();
        delete rows.dataset.layout;
        const byOwner = hasOwners(t);
        if (t.sortColumns?.length && t.rows.length && !byOwner) rows.append(repoHeader(t));
        if (!t.rows.length && !byOwner) {
          rows.append(node("p", "db-sub", t.empty));
          if (t.emptyAction) {
            const action = button(L(t.emptyAction === "configure" ? "editScope" : "manage"), t.emptyAction, t.id, "db-empty-action");
            action.dataset.source = t.source;
            action.dataset.scope = tile(t.id).scope;
            rows.append(action);
          }
        }
        if (byOwner) paintOwners(rows, t, true);
        else if (t.costCard) paintCostCard(rows, t, true);
        else for (const row of t.rows)
          rows.append(makeRow(row, t, t.presentation === "detailed"));
        if (t.moreCount) {
          const more = button(t.moreLabel, "details", t.id, "db-more db-plain");
          rows.append(more);
        }
        paintFooter(el, t);
      }
    });
  }
  // A tile's arrow, and its one line while minimized: the footer's count moves
  // up beside the title, and the rest of the tile is hidden.
  function paintMinimized(el, t) {
    const heading = el.querySelector(".db-tile-heading");
    const old = heading.querySelector(":scope > .db-minimize"), arrow = minimizeArrow(t, null, t);
    // Kept while it says the same, so a press or focus on it survives a reading.
    if (old?.ariaLabel !== arrow?.ariaLabel) {
      const focused = old && old === document.activeElement;
      old?.remove();
      if (arrow) heading.prepend(arrow);
      if (focused) arrow?.focus({ preventScroll: true });
    }
    el.toggleAttribute("data-minimized", Boolean(t.minimized));
    el.querySelector(".db-tile-content").hidden = Boolean(t.minimized);
    el.querySelector(".db-tile-footer").hidden = Boolean(t.minimized);
    let summary = heading.querySelector(".db-tile-summary");
    if (!t.minimized) summary?.remove();
    else {
      if (!summary) heading.append(summary = node("span", "db-tile-summary"));
      text(summary, t.footer);
    }
  }
  // The space a tile held goes with what was minimized, its row's neighbours'
  // included: each keeps the others at the old row's height.
  let minimizedPainted = null;
  function releaseMinimized() {
    const now = JSON.stringify(model.tiles.map((t) => [t.id, t.minimized,
      [...(t.ownerGroups || []), ...t.rows].filter((s) => s.minimized).map((s) => s.minimizeKey)]));
    if (minimizedPainted !== null && minimizedPainted !== now) window.soladorLayout.release();
    minimizedPainted = now;
  }
  // A tile's footer: its count and the View button. An open View menu is part
  // of it, so the 1s repaint that rebuilds the footer rebuilds the menu too;
  // render's focus restore finds the same item again by its data-action.
  function paintFooter(el, t) {
    const footer = el.querySelector(".db-tile-footer");
    footer.replaceChildren(node("span", "", t.footer));
    const views = (t.views || []).filter((v) => VIEW_ACTIONS[v.id]);
    if (!views.length) {
      if (viewMenu === t.id) viewMenu = null;
      return;
    }
    const open = viewMenu === t.id;
    const trigger = button(L("view"), "views", t.id, "db-plain db-view-button");
    trigger.setAttribute("aria-haspopup", "menu");
    trigger.setAttribute("aria-expanded", String(open));
    trigger.id = "db-view-button-" + t.id;
    footer.append(trigger);
    if (!open) return;
    // The WAI-ARIA menu button pattern: the button names the menu it controls
    // (only while the menu exists, so the reference never dangles), the menu is
    // labelled by the button, and items are reached by arrow keys rather than
    // Tab, so each carries a roving tabindex of -1.
    const menu = node("div", "db-view-menu");
    menu.id = "db-view-menu-" + t.id;
    trigger.setAttribute("aria-controls", menu.id);
    menu.setAttribute("role", "menu");
    menu.setAttribute("aria-labelledby", trigger.id);
    for (const v of views) {
      const item = button(v.label, "view-" + v.id, t.id);
      item.setAttribute("role", "menuitem");
      item.tabIndex = -1;
      menu.append(item);
    }
    footer.append(menu);
  }
  function closeViewMenu(refocus = false) {
    const id = viewMenu;
    if (!id) return;
    viewMenu = null;
    const el = tiles.get(id);
    const t = model.tiles.find((x) => x.id === id);
    if (el && t) paintFooter(el, t);
    if (refocus)
      el?.querySelector(".db-view-button")?.focus({ preventScroll: true });
  }
  function toggleViewMenu(id) {
    if (viewMenu === id) {
      closeViewMenu(true);
      return;
    }
    closeViewMenu();
    const el = tiles.get(id);
    const t = model.tiles.find((x) => x.id === id);
    if (!el || !t) return;
    viewMenu = id;
    paintFooter(el, t);
    el.querySelector('.db-view-menu [role="menuitem"]')?.focus({ preventScroll: true });
  }
  function openTileDetail(id) {
    const t = tile(id);
    openInspector({ kind: "details", source: t.source, tile: id });
  }
  // What each view id Rust names opens. An id with no entry here is not
  // painted: the frontend never offers a view it cannot open.
  const VIEW_ACTIONS = {
    detail: (id) => openTileDetail(id),
    full: (id) => tileFull(id),
    configure: (id) => openTilePage(id),
  };
  // Settings, at the page of tile `id`. There is none in the sample preview,
  // where nothing saves.
  function openTilePage(id) {
    if (window.__TAURI__) window.soladorSettings.open({ page: `tile:${id}` });
  }
  // The gear is on screen in the overview and in a tile's Full view, so both
  // render paths paint it. Rust says an update is waiting (`updateAvailable`)
  // and supplies the words; this only sets attributes (no rebuild), and the
  // dot is CSS and decorative.
  function paintGear() {
    const gear = q('[data-action="settings"]');
    gear.hidden = !L("settings");
    const gearLabel = model.updateAvailable ? L("settingsUpdate") : L("settings");
    if (gearLabel) {
      gear.setAttribute("aria-label", gearLabel);
      const tip = gear.querySelector(".db-tooltip");
      if (tip && tip.textContent !== gearLabel) tip.textContent = gearLabel;
    }
    if (model.updateAvailable) gear.dataset.updateWaiting = "true";
    else delete gear.dataset.updateWaiting;
  }
  function render(force = false) {
    if (settingsOpen) { unpainted = true; return; }
    unpainted = false;
    // First, before any early return: the readout floats over the Full view
    // too, and an unforced render there is the only read it gets.
    paintWindowSize(model.windowSize);
    // A tile's Full view never outlives its tile: hidden or removed, the
    // overview comes back, never the panel under a name it no longer has.
    // A missing tile has no views, so its Detail (and the Full view button
    // there) closes too.
    if (fullTile && !model.tiles.some((t) => t.id === fullTile.id)) {
      if (active && (active.tile ?? active.fromTile) === fullTile.id) closeInspector();
      showOverview().then(() => status(L("tileGone"), true));
      return;
    }
    // In details mode only a forced render repaints; the unforced one is the
    // overview's 1s read in a tile's Full view, which does the check above and
    // the tile's heading and nothing else, so the open panel (Runners above
    // all, via updateView) is not rebuilt under the pointer every second.
    if (mode !== "overview" && !force) {
      if (initialized) paintGear();
      paintTileHeading();
      return;
    }
    // Live readings may change while someone tabs through row buttons. Restore
    // the same logical control if painting replaced its DOM node.
    const focused = root.contains(document.activeElement)
      ? document.activeElement
      : null;
    const focusTile = focused?.closest("[data-tile]")?.dataset.tile;
    const focusData = focused?.dataset.action ? { ...focused.dataset } : null;
    if (!initialized) makeChrome();
    // The Settings button exists from the first model on: its label is Rust's
    // (`labels.settings`) and it rides this payload, so it needs neither the
    // `cockpit` poll nor the Full view's DOM.
    paintGear();
    const view = mode === "overview" ? root : fullView;
    if (appChrome.parentElement !== view) view.prepend(appChrome);
    root.hidden = settingsOpen || mode !== "overview";
    fullView.hidden = settingsOpen || mode === "overview";
    overviewOpen = mode === "overview";
    const attention = q(".db-attention-items");
    attention.replaceChildren();
    for (const item of model.attention) {
      const b = button("", "attention", item.source), dot = node("span", "db-dot");
      dot.style.color = item.color;
      dot.setAttribute("aria-hidden", "true");
      b.title = item.label;
      b.append(dot, node("span", "db-attention-label", item.label));
      attention.append(b);
    }
    syncAttention();
    if (!model.attention.length) {
      const quietText = model.sources.some(s => s.loading) ? L("loading") : L("quiet");
      const quiet = node("span", "db-muted db-attention-quiet", quietText);
      quiet.title = quietText;
      attention.append(quiet);
    }
    q(".db-attention").hidden = mode !== "overview";
    syncOverflow();
    if (active?.kind === "attentionAll") fillAttentionAll();
    const edit = q('[data-action="edit"]');
    const editLabel = editing && mode === "overview" ? L("done") : L("edit");
    edit.setAttribute("aria-label", editLabel);
    edit.setAttribute("aria-pressed", String(editing && mode === "overview"));
    text(edit.querySelector(".db-tooltip"), editLabel);
    q('[data-action="edit"]').disabled = busy || !window.__TAURI__;
    for (const name of ["fitHeight", "fitMenu"])
      q(`[data-action="${name}"]`).disabled = !window.__TAURI__;
    q('[data-action="overview"]').hidden = mode !== "full";
    q('[data-action="catalog"]').hidden = !editing || mode !== "overview";
    q('[data-action="undo"]').hidden = !editing || mode !== "overview";
    q('[data-action="catalog"]').disabled = busy;
    q('[data-action="undo"]').disabled = busy || !history.length;
    q(".db-editbar").hidden = !editing;
    text(
      q(".db-hidden-count"),
      L("hiddenCount").replace("{count}", () => model.layout.tiles.filter((t) => t.hidden).length),
    );
    q(".db-hidden-count").disabled = busy;
    if (mode === "overview") {
      updateTiles(force);
      releaseMinimized();
    }
    syncChip();
    if (active?.kind === "details") fillDetails();
    if (active?.kind === "hidden") fillHidden();
    paintFeedback();
    paintNote();
    if (mode !== "overview") window.soladorGitHub?.updateView();
    paintTileHeading();
    if (focused && !focused.isConnected && focusData && document.activeElement === document.body) {
      const scope = focusTile
        ? root.querySelector(`[data-tile="${CSS.escape(focusTile)}"]`)
        : root;
      const replacement = [
        ...(scope?.querySelectorAll("button[data-action]") || []),
      ].find((button) =>
        Object.entries(focusData).every(
          ([key, value]) => button.dataset[key] === value,
        ),
      );
      replacement?.focus({ preventScroll: true });
    }
  }
  // A failed `cockpit` call (app.js) costs the Machines Full view its cards,
  // not the overview, which reads its own rows. The overview stays up and
  // says so in the sentence Rust wrote (`labels.cockpitFailed`). Painted when
  // the call fails or recovers, and again after anything that clears the
  // status line while it still holds.
  function paintCockpitFailure() {
    if (!model || !q(".db-live-note")) return;
    const words = L("cockpitFailed");
    // Never over another message: the next pass repaints it once that is gone.
    if (cockpitFailed) { if (!feedback) status(words, true, ".db-chrome"); }
    else if (feedback?.message === words) status("");
  }
  // The same event carries Rust's overview sentence arriving: a notice already
  // up with the transport's text takes it at once.
  function repaintLoadError() {
    const notice = document.getElementById("dashboardLoadError");
    if (notice && overviewLoadFailed && notice.textContent !== overviewLoadFailed)
      text(notice, overviewLoadFailed);
  }
  document.addEventListener("solador:cockpit", () => {
    paintCockpitFailure();
    if (fullTile && model) paintTileHeading();
    repaintLoadError();
  });
  // A tile's settings page asks to hear of every reading and every save. While
  // one does, the overview is read behind Settings too, but not repainted: it is
  // hidden there, and every measurement it repaints by would be zero.
  let watcher = null, watcherReads = false, unpainted = false;
  // Minimized here and not saved yet: a reading that knows nothing of the click
  // is painted with it. Opening waits for Rust, which holds the hidden rows.
  const minimizing = new Map();
  function markMinimized(id, item, on) {
    const t = projected(id);
    const at = item === null ? t : [...(t?.ownerGroups || []), ...(t?.rows || [])].find((s) => s.minimizeKey === item);
    if (at) at.minimized = on;
  }
  const layoutDiffers = (next) => JSON.stringify(next.layout) !== JSON.stringify(model.layout);
  // `own` is a save of the layout made here, which Undo can take back.
  function setModel(next, { own = false } = {}) {
    // Something else saved the layout, a source with its tile for one: undoing
    // past that would take it back too.
    if (!own && model && layoutDiffers(next)) history = [];
    model = next;
    // Also while Settings covers it, or an edit and then a removal there would
    // leave Detail on the tile from before both.
    if (active) keepDetailTile();
    for (const { id, item } of minimizing.values()) markMinimized(id, item, true);
    window.soladorAutosize.paint(model);
    watcher?.(model);
  }
  // `covered` reads although Settings is over the dashboard.
  async function refresh(force = false, covered = false) {
    if (pending || busy || (settingsOpen && !covered)) return;
    pending = true;
    const version = acknowledgementVersion;
    try {
      const next = await callRust(
        "dashboard_view",
        { width: layoutWidth() },
        "sample-dashboard.json",
      );
      if (busy || version !== acknowledgementVersion) return;
      if (!next?.layout?.tiles || !Array.isArray(next.sources) || !next.labels)
        return;
      if (model && next.layout.revision < model.layout.revision) return;
      const configChanged = model && layoutDiffers(next);
      setModel(next);
      viewFailureLogged = false;
      // The operator's spacing, from the first model on: a tile's Full view
      // has its row gap whether or not `cockpit` has answered.
      applySpacing(Number(next.spacing), spacingTile(next)?.rowGapPx);
      // The unforced 1s repaint waits for a press to end (`pressHolds`); the
      // next tick paints what this one held.
      if (force || configChanged || !pressHolds())
        render(force || configChanged);
      if (loadFailed) {
        status("");
        loadFailed = false;
      }
      const error = document.getElementById("dashboardLoadError");
      if (error) error.remove();
      document.getElementById("dashboardLoadBar")?.remove();
      paintCockpitFailure();
    } catch (error) {
      // Once per transition into failure, as `cockpit`'s is (app.js).
      if (!viewFailureLogged) {
        viewFailureLogged = true;
        console.error("dashboard_view failed:", String(error?.message ?? error));
      }
      if (busy || version !== acknowledgementVersion) return;
      if (initialized) {
        loadFailed = true;
        status(L("loadFailed"), true, ".db-chrome");
      } else if (mode === "overview") {
        // A transport failure cannot receive its message from the failed IPC,
        // so the sentence is the one the `cockpit` payload carries (Rust's
        // `OVERVIEW_LOAD_FAILED`); the failure's own text is the last resort.
        const words = overviewLoadFailed || String(error?.message ?? error);
        let notice = document.getElementById("dashboardLoadError");
        if (!notice) {
          notice = node("p", "dashboard-load-error");
          notice.id = "dashboardLoadError";
          notice.setAttribute("role", "alert");
          fullView.prepend(notice);
          // The window's top bar, which the toolbar would have been: with no
          // model there is no toolbar, and on macOS the traffic lights would
          // sit over this sentence with nothing left to drag the window by.
          // Empty, because every word on the real bar comes from the model
          // that failed to arrive.
          const bar = node("div", "db-chrome");
          bar.id = "dashboardLoadBar";
          bar.setAttribute("aria-hidden", "true");
          markTitleBar(bar);
          fullView.prepend(bar);
        }
        if (notice.textContent !== words) text(notice, words);
      }
    } finally {
      pending = false;
    }
  }
  // Where a chip leads is Rust's call (`dashboard::chip_target`): a tile's
  // Detail, a trouble panel built for the chip, or Settings at a route Rust
  // names (the "Sources · N" chip). Nothing here decides which.
  function openChip(source, auto = false) {
    const target = model.attention.find((a) => a.source === source)?.target;
    if (target?.settings) {
      if (!auto) window.soladorSettings.open(target.settings);
    } else if (target?.tile)
      openInspector({ kind: "details", source, tile: target.tile, attention: source }, auto);
    else if (target?.trouble)
      openInspector({ kind: "trouble", source, trouble: target.trouble, attention: source }, auto);
  }
  // The panel an open chip shows follows the next reading: the tile that was
  // its target may have been hidden or re-scoped since, and the items move.
  function syncChip() {
    if (!active?.attention) return;
    const target = model.attention.find((a) => a.source === active.attention)?.target;
    if (target?.tile) {
      if (active.kind !== "details" || active.tile !== target.tile) openChip(active.attention, true);
    } else if (target?.trouble) {
      if (active.kind !== "trouble") openChip(active.attention, true);
      else {
        active.trouble = target.trouble;
        paintTrouble();
      }
    } else if (active.kind === "trouble") {
      // Rust no longer reports the trouble, so the panel about it has nothing
      // left to say (and no words of its own to say so with). A chip that led
      // to a tile's Detail stays: that is still a valid Detail of the tile.
      const inside = q(".db-inspector").contains(document.activeElement);
      closeInspector(true);
      if (inside) q('[data-action="edit"]').focus({ preventScroll: true });
    }
  }
  function paintTrouble() {
    const box = q(".db-inspector"), t = active.trouble;
    const signature = JSON.stringify(t);
    if (active.signature === signature) return;
    active.signature = signature;
    text(box.querySelector("h3"), t.title);
    text(box.querySelector(".db-inspector-head .db-sub"), t.intro);
    box.setAttribute("aria-label", t.title);
    const body = box.querySelector(".db-inspector-body");
    const focused = body.contains(document.activeElement) ? { ...document.activeElement.dataset } : null;
    const items = node("ul", "db-trouble-items");
    for (const item of t.items) {
      const li = node("li", "db-trouble-item");
      li.append(colored("strong", "", item.label, item.color));
      if (item.value) li.append(node("span", "db-sub", item.value));
      items.append(li);
    }
    const actions = node("div", "db-form-actions");
    for (const link of t.tiles) actions.append(button(link.label, "details", link.id));
    if (t.add) actions.append(button(t.add.label, "add", t.add.source, "db-primary"));
    if (t.manage) actions.append(button(t.manage.label, "manage", t.manage.source));
    body.replaceChildren(items, actions);
    // Focus that was inside the body stays inside the panel: the matching
    // button if it survived, else the first remaining action, else Close.
    if (focused) {
      const buttons = [...body.querySelectorAll("button[data-action]")];
      const same = focused.action
        ? buttons.find((b) => b.dataset.action === focused.action && b.dataset.id === focused.id)
        : null;
      (same || buttons[0] || box.querySelector('[data-action="close"]'))?.focus({ preventScroll: true });
    }
  }
  function openInspector(next, auto = false) {
    // A reading that re-opens a chip (`auto`) is not the user acting: it keeps the
    // status line, and moves focus only if it was inside the inspector.
    const refocus = !auto || q(".db-inspector").contains(document.activeElement);
    if (!auto) status("");
    active = next;
    syncAttention();
    const box = q(".db-inspector");
    box.hidden = false;
    box.dataset.kind = next.kind;
    box.replaceChildren();
    const head = node("div", "db-inspector-head"),
      copy = node("div");
    copy.append(node("h3"), node("p", "db-sub"));
    copy.children[0].id = "dashboardInspectorTitle";
    head.append(copy, button(L("close"), "close"));
    box.append(head, node("div", "db-inspector-body"));
    if (next.kind === "catalog") {
      text(copy.children[0], L("catalog"));
      text(copy.children[1], L("catalogHint"));
      const body = box.querySelector(".db-inspector-body");
      const presets = node("section", "db-catalog-section"), choices = node("div", "db-catalog");
      presets.append(node("h3", "", L("presets")), node("p", "db-sub", L("presetsHint")), choices);
      for (const preset of model.presets || []) {
        const choose = button("", "preset", preset.id);
        choose.append(node("strong", "", preset.tile.title), node("span", "db-sub", preset.hint));
        choices.append(choose);
      }
      const all = node("section", "db-catalog-section"), catalog = node("div", "db-catalog");
      all.append(node("h3", "", L("allSources")), catalog);
      for (const s of model.sources) {
        const choose = button("", "add", s.id);
        choose.append(node("strong", "", s.title), node("span", "db-sub", s.hint));
        catalog.append(choose);
      }
      body.append(presets, all, button(L("hiddenTiles"), "hidden", null, "db-library-link"));
      choices.querySelector("button")?.focus({ preventScroll: true });
    } else if (next.kind === "hidden") {
      text(copy.children[0], L("hiddenTiles"));
      text(copy.children[1], L("hiddenHint"));
      const library = node("div", "db-hidden-library");
      const list = node("div", "db-hidden-list");
      list.setAttribute("aria-label", L("hiddenTiles"));
      library.append(list, node("div", "db-hidden-preview"));
      box.querySelector(".db-inspector-body").append(library);
      fillHidden();
      (list.querySelector('[aria-pressed="true"]') || box.querySelector('[data-action="close"]')).focus({ preventScroll: true });
    } else if (next.kind === "attentionAll") {
      fillAttentionAll();
      if (refocus) box.querySelector('[data-action="close"]').focus({ preventScroll: true });
    } else if (next.kind === "trouble") {
      paintTrouble();
      if (refocus) box.querySelector('[data-action="close"]').focus({ preventScroll: true });
    } else {
      const tools = node("div", "db-inspector-tools"), views = node("div", "db-view-switch");
      views.setAttribute("role", "group");
      views.setAttribute("aria-label", L("detailView"));
      views.append(button(L("table"), "detail-view", "table"), button(L("detailList"), "detail-view", "list"));
      tools.append(views, head.lastElementChild);
      head.append(tools);
      // Detail opens its tile's Full view. Every Detail carries its tile
      // (`tile`, or `fromTile` from a row); a trouble panel with no tile has no
      // Detail to open one from.
      const owner = next.tile ?? next.fromTile;
      const actions = node("div", "db-form-actions");
      if (owner) actions.append(button(L("fullView"), "tileFull", owner));
      actions.append(button(L("manage"), "manage", next.source));
      box.append(actions);
      fillDetails();
      if (refocus) box.querySelector('[data-action="close"]').focus({ preventScroll: true });
    }
    box.setAttribute("aria-label", copy.children[0].textContent);
  }
  function fillHidden() {
    const hidden = model.hiddenTiles || [];
    const list = q(".db-hidden-list"), target = q(".db-hidden-preview");
    const bp = activeBreakpointInfo();
    const widthOf = (t) => tileWidthFor(tile(t.id) || t, bp.id);
    if (!hidden.some(t => t.id === active.id)) active.id = hidden[0]?.id;
    const choices = hidden.map(t => [t.id, t.title, source(t.source).title, t.scopeLabel, widthOf(t), t.presentation]);
    const signature = JSON.stringify([choices, active.id]);
    if (active.listSignature !== signature) {
      active.listSignature = signature;
      list.replaceChildren();
      for (const t of hidden) {
        const choose = button("", "hidden-preview", t.id);
        choose.setAttribute("aria-pressed", String(t.id === active.id));
        choose.append(node("strong", "", t.title), node("span", "db-sub", `${source(t.source).title} · ${t.scopeLabel}`), node("span", "db-sub", `${L(widthOf(t))} · ${L(t.presentation)}`));
        list.append(choose);
      }
    }
    const selected = hidden.find(t => t.id === active.id);
    const previewSignature = JSON.stringify(selected);
    if (active.previewSignature === previewSignature && target.childElementCount) return;
    active.previewSignature = previewSignature;
    if (!selected) {
      target.replaceChildren(node("p", "db-sub", L("hiddenEmpty")));
      return;
    }
    // Refresh readings without replacing the Restore/Remove controls under focus.
    let grid = target.querySelector(".db-preview-grid");
    if (!grid || target.dataset.tileId !== selected.id) {
      target.dataset.tileId = selected.id;
      grid = node("div", "db-preview-grid");
      const actions = node("div", "db-form-actions");
      actions.append(actionLabel(button(L("restore"), "restore", selected.id, "db-primary"), selected.title), actionLabel(button(L("remove"), "remove", selected.id, "db-remove"), selected.title));
      target.replaceChildren(node("h3", "", L("tilePreview")), grid, actions, node("p", "db-sub db-removal-note", L("removeNote")));
    }
    grid.replaceChildren(previewCard(selected));
    target.querySelectorAll("button").forEach(b => {
      actionLabel(b, selected.title);
      b.disabled = busy;
    });
  }
  function previewCard(t, heading = "h3") {
    const card = node("article", "db-preview-tile");
    const bp = activeBreakpointInfo();
    card.dataset.width = tileWidthFor(t, bp.id);
    card.dataset.rowSpan = String(t.rowSpan || 1);
    card.dataset.source = t.source;
    card.dataset.presentation = t.presentation;
    card.dataset.scope = t.scopeLabel;
    card.dataset.options = optionsKey(t);
    const head = node("header", "db-tile-head");
    head.append(tileHeading(t, heading, false));
    const content = node("div", "db-tile-content");
    content.tabIndex = 0;
    content.setAttribute("role", "region");
    content.setAttribute("aria-label", t.title);
    const rows = node("div", "db-tile-rows");
    const byOwner = hasOwners(t);
    if (t.sortColumns?.length && t.rows.length && !byOwner) rows.append(repoHeader(t, false));
    if (!t.rows.length && !byOwner) rows.append(node("p", "db-sub", t.empty));
    if (byOwner) paintOwners(rows, t, false);
    else if (t.costCard) paintCostCard(rows, t, false);
    else for (const row of t.rows) rows.append(makeRow(row, t, t.presentation === "detailed", false));
    if (t.moreCount) rows.append(node("p", "db-sub", t.moreLabel));
    content.append(rows);
    card.append(head, content);
    card.append(node("footer", "db-tile-footer", t.footer));
    return card;
  }
  // `layout` with tile `t` at `position`: "start", "end", or
  // "after:<id>" for a tile still on the dashboard.
  function positioned(layout, t, position) {
    layout.tiles = layout.tiles.filter((x) => x.id !== t.id);
    let index = position === "start" ? 0 : layout.tiles.length;
    if (position.startsWith("after:")) {
      const anchor = layout.tiles.findIndex((x) => x.id === position.slice(6) && !x.hidden);
      if (anchor < 0) throw new Error(L("positionUnavailable"));
      index = anchor + 1;
    } else if (position !== "start" && position !== "end") {
      throw new Error(L("positionUnavailable"));
    }
    layout.tiles.splice(index, 0, t);
    return layout;
  }
  function selectedRows(s) {
    if (active.row) return s.rows.filter((r) => r.id === active.row);
    if (active.group) return s.rows.filter((r) => r.groupId === active.group.id);
    const t = active.tile && active.layoutTile;
    if (!t) return s.rows;
    return s.rows.filter(r => !t.selectedRepos?.length || t.selectedRepos.includes(r.id)).filter(
      (r) =>
        t.scope === "all" ||
        (t.scope === "attention" && r.attention) ||
        t.scope === `item:${r.id}` ||
        r.scopes.includes(t.scope),
    );
  }
  // The Detail's own Table/List: its tile's `detailView`, or a removed tile's
  // last one. A Detail with no tile
  // behind it (a source in trouble, shown by the trouble panel) shows a table.
  function detailOwner(inspector) {
    return inspector.tile ?? inspector.fromTile ?? null;
  }
  function detailViewOf(inspector) {
    const owner = detailOwner(inspector);
    return (owner && tile(owner)?.detailView) || inspector.layoutTile?.detailView || "table";
  }
  // Once its tile is removed, Detail goes on showing only what the tile last
  // showed. A hidden tile is still sent.
  function keepDetailTile() {
    active.from = projected(detailOwner(active)) ?? active.from;
    active.layoutTile = tile(detailOwner(active)) ?? active.layoutTile;
  }
  function fillDetails() {
    const box = q(".db-inspector"),
      s = source(active.source);
    if (!s) return;
    keepDetailTile();
    const from = active.from, selected = active.tile && from;
    const kept = selectedRows(s);
    // One repo's Detail closes when its owner is minimized in the tile it is from.
    if (active.row && kept.some((r) => detailGroup(from, r.owner)?.minimized)) {
      closeInspector(true);
      return;
    }
    const view = detailViewOf(active);
    box.dataset.detailView = view;
    for (const control of box.querySelectorAll('[data-action="detail-view"]')) {
      control.setAttribute("aria-pressed", String(control.dataset.id === view));
      control.disabled = busy;
    }
    const rows = kept.filter((r) => !detailGroup(selected, r.owner)?.minimized);
    const sourceWarnings = from?.detailWarnings ?? s.warnings;
    const group = active.group && s.groups?.find(g => g.id === active.group.id);
    const title = active.group ? group?.label || active.group.label : active.row ? rows[0]?.label || s.title : s.title;
    // A split group says what put its runners there; a plain one has no match.
    const subtitle = active.group ? [group?.value, group?.detail, group?.match].filter(Boolean).join(" · ") : s.trailing || "";
    const empty = (active.group ? s.message || s.emptyGroupMessage : selected?.empty || s.message) || L("missingReading");
    const signature = JSON.stringify([view, rows, s.detailColumns, sourceWarnings, s.message, title, subtitle, empty,
      selected?.ownerGroups?.map((g) => [g.owner, g.color, g.totalsText, g.minimized, g.minimizeLabel])]);
    if (active.signature === signature) return;
    active.signature = signature;
    text(box.querySelector("h3"), title);
    text(box.querySelector(".db-inspector-head .db-sub"), subtitle);
    box.setAttribute("aria-label", title);
    const body = box.querySelector(".db-inspector-body");
    const focused = body.contains(document.activeElement) ? document.activeElement : null;
    const focusRow = focused?.closest('[data-resource]')?.dataset.resource;
    const focusAction = focused?.dataset.action;
    const focusMetric = focused?.dataset.metric;
    const focusItem = focused?.dataset.item ?? "";
    const previousTable = body.querySelector('.db-table-scroll');
    const focusTable = focused === previousTable && !!previousTable;
    if (previousTable) active.tableScroll = previousTable.scrollLeft;
    body.tabIndex = 0;
    body.setAttribute("role", "region");
    body.setAttribute("aria-label", s.title);
    const notes = warnings(sourceWarnings);
    notes.hidden = !sourceWarnings?.length;
    body.replaceChildren(notes);
    if (s.message && rows.length) body.append(node("p", "db-detail-copy", s.message));
    active.expanded ||= new Set(active.row ? [active.row] : []);
    body.dataset.detailState = JSON.stringify([view, [...active.expanded]]);
    const list = view === "table" ? detailTable(kept, s, selected) : node("div", "db-detail-grid");
    let listOwner = null;
    for (const row of view === "list" ? kept : []) {
      // Repos: each owner's repos under its name, in Rust's owner order.
      const group = detailGroup(selected, row.owner);
      if (row.owner && row.owner !== listOwner) {
        listOwner = row.owner;
        list.append(detailOwnerHead("h4", selected, row.owner, group));
      }
      if (group?.minimized) continue;
      const item = node("details", "db-detail-resource"),
        summary = node("summary"), head = node("div", "db-row db-detail-title");
      item.dataset.resource = row.id;
      item.open = active.expanded.has(row.id);
      head.append(
        node("strong", "", row.label),
        colored("span", "", row.value, row.valueColor),
      );
      summary.append(head);
      if (row.explanation || row.detail)
        summary.append(node("p", "db-detail-copy", row.explanation || row.detail));
      const primary = node("dl", "db-detail-primary");
      const field = m => {
        const pair = node("div", "db-detail-field");
        const value = m.chips === undefined ? colored("dd", "", m.value ?? "—", m.color) : node("dd");
        if (m.chips !== undefined) value.append(labelChips(m.chips, m.value));
        pair.append(node("dt", "db-muted", m.header ?? m.label), value);
        const badge = acknowledgementBadge(m, true);
        if (badge) pair.lastElementChild.append(" ", badge);
        const why = shownNote(m);
        if (why) pair.lastElementChild.append(why);
        return pair;
      };
      for (const m of [...(row.metrics || []), ...(row.counts || [])]) primary.append(field(m));
      if (primary.childElementCount) summary.append(primary);
      const listSource = sourceNote(row);
      if (listSource) summary.append(listSource);
      summary.append(node("span", "db-detail-disclosure", L("expandDetails")));
      const extra = node("div", "db-detail-extra"), metrics = node("dl", "db-detail-fields");
      for (const m of row.details || []) metrics.append(field(m));
      if (metrics.childElementCount) extra.append(metrics);
      const listHalves = halvesNode(row);
      if (listHalves) extra.append(listHalves);
      extra.append(...volumeSection(row));
      extra.append(warningControls(row));
      const actions = node("div", "db-detail-actions");
      item.addEventListener("toggle", () => {
        if (!item.isConnected || active?.kind !== "details") return;
        if (item.open) active.expanded.add(row.id);
        else active.expanded.delete(row.id);
        body.dataset.detailState = JSON.stringify([view, [...active.expanded]]);
      });
      if (row.url) {
        const open = button(L("openRepo"), "openRepo", row.id);
        open.dataset.source = s.id;
        actions.append(open);
      }
      const manage = button(L("manage"), "manage-resource", s.id);
      manage.dataset.scope = `item:${row.id}`;
      actions.append(manage);
      extra.append(actions);
      item.append(summary, extra);
      list.append(item);
    }
    if (!kept.length)
      list.append(node("p", "db-muted", empty));
    body.append(list);
    if (view === "table") list.scrollLeft = active.tableScroll || 0;
    if (focusRow) {
      const candidates = [...list.querySelectorAll(`[data-resource="${CSS.escape(focusRow)}"]`)];
      const selector = focusAction ? `[data-action="${CSS.escape(focusAction)}"]${focusMetric ? `[data-metric="${CSS.escape(focusMetric)}"]` : ""}` : 'summary, [data-action="detail-toggle"]';
      const target = candidates.map(row => row.querySelector(selector)).find(Boolean);
      (target || box.querySelector('[data-action="close"]')).focus({preventScroll:true});
    } else if (focusAction === "minimize") {
      list.querySelector(`.db-minimize[data-item="${CSS.escape(focusItem)}"]`)?.focus({preventScroll:true});
    } else if (focusTable) list.focus({preventScroll:true});
  }
  // A Repos tile's group for a source row's owner. A minimized one may not be
  // named, so Rust says where it is (`heldOwners`).
  function detailGroup(t, owner) {
    if (!t?.ownerGroups || !owner) return null;
    return t.ownerGroups[t.heldOwners?.[owner]] ?? t.ownerGroups.find((g) => g.owner === owner) ?? null;
  }
  function detailOwnerHead(tag, t, owner, group) {
    const head = node(tag, "db-detail-owner"), arrow = group && minimizeArrow(t, group.minimizeKey, group);
    if (arrow) head.append(arrow);
    if (!group?.minimized) {
      head.append(owner);
      return head;
    }
    const dot = colored("span", "db-dot", "", group.color);
    dot.setAttribute("aria-hidden", "true");
    head.append(dot, node("span", "", group.owner));
    if (group.totalsText) head.append(" ", node("span", "db-muted db-detail-owner-totals", group.totalsText));
    return head;
  }
  function detailTable(rows, s, selected) {
    const wrap = node("div", "db-table-scroll"), table = node("table", "db-detail-table");
    wrap.tabIndex = 0;
    wrap.setAttribute("role", "region");
    wrap.setAttribute("aria-label", `${s.title} · ${L("table")}`);
    const columns = s.detailColumns || [], head = node("thead"), headings = node("tr"), body = node("tbody");
    fixedColumns(table, columns.map(column => column.width));
    for (const column of columns) {
      const cell = node("th", column.numeric ? "db-numeric" : "", column.label);
      cell.scope = "col";
      headings.append(cell);
    }
    head.append(headings);
    let owner = null;
    rows.forEach((row, index) => {
      if (row.owner && row.owner !== owner) {
        owner = row.owner;
        const heading = node("tr", "db-detail-owner-row"), cell = detailOwnerHead("th", selected, row.owner, detailGroup(selected, row.owner));
        cell.colSpan = columns.length;
        cell.scope = "colgroup";
        heading.append(cell);
        body.append(heading);
      }
      if (detailGroup(selected, row.owner)?.minimized) return;
      const tr = node("tr", "db-detail-resource");
      tr.dataset.resource = row.id;
      const expanded = active.expanded.has(row.id), extraId = `db-resource-extra-${index}`;
      for (const column of columns) {
        const cell = node(column.key === "name" ? "th" : "td", column.numeric ? "db-numeric" : "");
        let title = null;
        if (column.key === "name") {
          cell.scope = "row";
          const toggle = button("", "detail-toggle", row.id, "db-table-toggle");
          toggle.setAttribute("aria-expanded", String(expanded));
          toggle.setAttribute("aria-controls", extraId);
          toggle.title = [row.label, row.explanation || row.detail].filter(Boolean).join(" · ");
          const arrow = node("span", "db-table-arrow", expanded ? "⌄" : "›"), dot = colored("span", "db-dot", "", row.color);
          arrow.setAttribute("aria-hidden", "true");
          dot.setAttribute("aria-hidden", "true");
          toggle.append(arrow, dot, node("span", "db-table-name", row.label));
          cell.append(toggle);
          // The hover title is the name alone, as before the note was here.
          title = cell.textContent;
          // Under the name, where the row's meters are columns: visible
          // without expanding the row.
          const tableSource = sourceNote(row);
          if (tableSource) cell.append(tableSource);
        } else if (column.key === "value") {
          cell.append(colored("span", "", row.value, row.valueColor));
        } else if (column.key === "context") {
          const context = node("span", "db-table-context", row.explanation || row.detail || "—");
          context.title = context.textContent;
          cell.append(context);
        } else {
          const field = row[column.section]?.find(m => (m.header ?? m.label) === column.label);
          if (field?.chips !== undefined) {
            cell.append(labelChips(field.chips, field.value));
            // Chips carry no separators in textContent; Rust's joined text does.
            title = field.value;
          } else cell.append(colored("span", "", field?.value ?? "—", field?.color));
          const badge = acknowledgementBadge(field, true);
          if (badge) cell.append(" ", badge);
          // The hover title is the figure, not the figure run into its note.
          title ??= cell.textContent;
          const why = shownNote(field);
          if (why) cell.append(why);
        }
        cell.title = title ?? cell.textContent;
        tr.append(cell);
      }
      const more = node("tr", "db-table-extra");
      more.id = extraId;
      more.hidden = !expanded;
      more.dataset.resource = row.id;
      const cell = node("td"), content = node("div", "db-detail-extra");
      cell.colSpan = columns.length;
      if (row.explanation || row.detail) content.append(node("p", "db-detail-copy", row.explanation || row.detail));
      const tableHalves = halvesNode(row);
      if (tableHalves) content.append(tableHalves);
      content.append(...volumeSection(row));
      content.append(warningControls(row));
      const actions = node("div", "db-detail-actions");
      if (row.url) {
        const open = button(L("openRepo"), "openRepo", row.id);
        open.dataset.source = s.id;
        actions.append(open);
      }
      const manage = button(L("manage"), "manage-resource", s.id);
      manage.dataset.scope = `item:${row.id}`;
      actions.append(manage);
      content.append(actions);
      cell.append(content);
      more.append(cell);
      body.append(tr, more);
    });
    table.append(head, body);
    wrap.append(table);
    return wrap;
  }
  // The machine's visible volumes, each with Hide, then the hidden ones with
  // Unhide. Hidden mounts are listed even while the machine is down: undoing
  // a hide must not wait for it to answer. The wrapper is where paintFeedback
  // puts a failed Hide's message, never inside the button itself.
  function volumeSection(row) {
    const parts = [];
    if (row.volumes?.length) parts.push(volumeTable(row));
    const hidden = row.hiddenVolumes || [];
    if (hidden.length) {
      const list = node("div", "db-hidden-volumes");
      for (const mount of hidden) {
        const line = node("p", "db-hidden-volume");
        line.append(node("span", "db-muted", `${L("hiddenVolume")}:`), " ", node("span", "", mount));
        line.append(volumeButton(row, mount, false));
        list.append(line);
      }
      parts.push(list);
    }
    if (!parts.length) return [];
    const section = node("div", "db-volumes");
    section.append(...parts);
    return [section];
  }
  function volumeButton(row, mount, hide) {
    const control = button(L(hide ? "hideVolume" : "unhideVolume"), "volume-hidden", row.id, "db-volume-action");
    control.dataset.mount = mount;
    control.dataset.hidden = String(hide);
    control.title = hide ? L("hideVolumeHelp") : `${L("unhideVolume")} ${mount}`;
    control.setAttribute("aria-label", `${L(hide ? "hideVolume" : "unhideVolume")} ${mount}`);
    control.disabled = busy || !window.__TAURI__;
    return control;
  }
  function volumeTable(source) {
    const wrap = node("div", "db-table-scroll"), table = node("table", "db-detail-table db-volume-table");
    const head = node("thead"), headings = node("tr"), body = node("tbody");
    fixedColumns(table, [260, 115, 115, 75, 80]);
    for (const key of ["volume", "used", "total", "use", ""]) {
      const cell = node("th", key === "volume" || !key ? "" : "db-numeric", key ? L(key) : "");
      cell.scope = "col";
      headings.append(cell);
    }
    head.append(headings);
    for (const volume of source.volumes) {
      const row = node("tr"), name = node("th", "", volume.mount);
      name.scope = "row";
      row.append(name);
      for (const key of ["used", "total", "percent"])
        row.append(colored("td", "db-numeric", volume[key] ?? "—", volume.tint));
      const action = node("td");
      action.append(volumeButton(source, volume.mount, true));
      row.append(action);
      body.append(row);
    }
    table.append(head, body);
    wrap.append(table);
    return wrap;
  }
  function closeInspector(auto = false) {
    active = null;
    if (!auto) status("");
    syncAttention();
    q(".db-inspector").hidden = true;
    q(".db-inspector").replaceChildren();
  }
  function syncAttention() {
    for (const chip of (appChrome || root).querySelectorAll('.db-attention-items [data-action="attention"]')) {
      // A chip that opens Settings has no inspector to control or to be open.
      if (model.attention.find((a) => a.source === chip.dataset.id)?.target?.settings) {
        chip.removeAttribute("aria-controls");
        chip.removeAttribute("aria-expanded");
        continue;
      }
      chip.setAttribute("aria-controls", "dashboardInspector");
      chip.setAttribute("aria-expanded", String(active?.attention === chip.dataset.id));
    }
    q(".db-attention-more")?.setAttribute("aria-expanded", String(active?.kind === "attentionAll"));
  }
  // The `+N more` button appears only when the row is cut off, and N is the
  // number of chips whose box reaches past its edge. The button takes room
  // from the row, so the count is taken again once it is shown.
  function syncOverflow() {
    const row = q(".db-attention-items"), more = q(".db-attention-more");
    if (!row || !more || q(".db-attention")?.hidden) return;
    const clipped = () => {
      const edge = row.getBoundingClientRect().right;
      return [...row.querySelectorAll(":scope > button")]
        .filter((b) => b.getBoundingClientRect().right > edge + 0.5).length;
    };
    more.hidden = true;
    if (!clipped()) return;
    more.hidden = false;
    text(more, L("attentionMore").replace("{count}", () => 0));
    const count = clipped();
    text(more, L("attentionMore").replace("{count}", () => count));
    more.hidden = count === 0;
  }
  function fillAttentionAll() {
    const box = q(".db-inspector"), t = model.attentionAll;
    const items = (t?.items || []).filter((i) => model.attention.some((a) => a.source === i.source));
    const signature = JSON.stringify(t);
    if (active.signature === signature) return;
    active.signature = signature;
    text(box.querySelector("h3"), t.title);
    text(box.querySelector(".db-inspector-head .db-sub"), t.intro);
    box.setAttribute("aria-label", t.title);
    const body = box.querySelector(".db-inspector-body");
    const list = node("div", "db-attention-all");
    for (const item of items) {
      const b = button("", "attention", item.source), dot = node("span", "db-dot");
      dot.style.color = item.color;
      dot.setAttribute("aria-hidden", "true");
      b.append(dot, node("span", "db-attention-label", item.label));
      list.append(b);
    }
    body.replaceChildren(list);
  }
  // Everything that writes goes through one queue: one save at a time, first in
  // first out, so a change made during a slow save waits instead of being
  // dropped. Asking again for the same `key` replaces the change still waiting,
  // and both callers get its answer; one already being saved is left to finish.
  // A null key never replaces: adding, removing or moving goes by position.
  const waiting = [];
  let draining = false;
  function enqueue(key, run) {
    return new Promise((settle) => {
      const same = key === null ? null : waiting.find((job) => job.key === key);
      if (same) {
        same.run = run;
        same.settle.push(settle);
        return;
      }
      waiting.push({ key, run, settle: [settle] });
      drain();
    });
  }
  async function drain() {
    if (draining) return;
    draining = true;
    while (waiting.length) {
      const job = waiting.shift();
      let answer;
      try { answer = await job.run(); }
      catch (error) { answer = { ok: false, error: words(error) }; }
      for (const settle of job.settle) settle(answer);
    }
    draining = false;
  }
  const words = (error) => (typeof error === "string" ? error : error?.message) || L("failed");
  // What Undo is called once a change is saved, in Rust's words. The tile goes
  // by the name it has now, or, once removed, by the one it had.
  const shownTitle = (id) => ([...model.tiles, ...(model.hiddenTiles || [])].find((t) => t.id === id) || tile(id))?.title;
  const undoWords = (key, id, field = "") => ({ key, id, field, title: shownTitle(id) });
  const undoField = (id) => (model.configure?.sections || [])
    .flatMap((section) => section.fields).find((field) => field.id === id)?.undoName ?? "";
  function undoName() {
    if (!history.length) return null;
    const { name } = history.at(-1);
    return name ? L(name.key).replace("{title}", () => shownTitle(name.id) ?? name.title ?? "").replace("{field}", () => name.field)
      : L("undo");
  }
  // `change` is applied to the layout when its turn comes, never to a copy taken
  // when it was asked for: that copy would put back whatever was saved ahead of
  // it. It edits the layout it is given, or returns another in its place.
  async function save(change, options) {
    return (await enqueue(null, () => saveNow(change, options))).ok;
  }
  async function saveNow(change, { message, name = null, undo = false, keep = false, quiet = false, retry = false, copiedFrom = null } = {}) {
    if (!window.__TAURI__) {
      if (!quiet) status(L("noSave"), true);
      return { ok: false, error: L("noSave") };
    }
    const layout = copyLayout();
    let next;
    try { next = change(layout) || layout; }
    catch (error) {
      if (!quiet) status(words(error), true);
      return { ok: false, error: words(error) };
    }
    busy = true;
    const inspector = active, savedMode = mode;
    render(true);
    q(".db-inspector")
      .querySelectorAll("button,input,select")
      .forEach((el) => (el.disabled = true));
    const before = structuredClone(model.layout);
    try {
      const saved = await callRust("dashboard_save", {
        layout: next,
        expectedRevision: before.revision,
        copiedFrom,
        width: layoutWidth(),
      });
      if (
        !saved?.layout?.tiles ||
        !Array.isArray(saved.sources) ||
        !Number.isSafeInteger(saved.layout.revision)
      )
        throw new Error(L("failed"));
      if (undo) history.pop();
      else {
        history.push({ layout: before, name });
        if (history.length > 20) history.shift();
      }
      setModel(saved, { own: true });
      busy = false;
      if (!keep) closeInspector();
      else {
        if (active) active.signature = null;
        q(".db-inspector").querySelectorAll("button,input,select").forEach(el => { el.disabled = false; });
      }
      render(true);
      if (!quiet) status(message || L("saved"));
      return { ok: true };
    } catch (error) {
      busy = false;
      q(".db-inspector")
        .querySelectorAll("button,input,select")
        .forEach((el) => (el.disabled = false));
      // A read already on its way would make this one return at once.
      if (retry) while (pending) await new Promise((resolve) => setTimeout(resolve, 20));
      await refresh(false, true);
      // The layout moved on under a change to one setting: that change still
      // means the same on the new one, so it is made there, once.
      if (retry && model.layout.revision !== before.revision)
        return saveNow(change, { message, name, keep, quiet });
      render(true);
      if (!quiet && active === inspector && mode === savedMode)
        status(words(error), true);
      return { ok: false, error: words(error) };
    }
  }
  // What a settings page (`tile:<id>` or `tile-type:<source>`) shows, or null
  // when there is no reading yet or its tile is gone.
  function settingsPage(page) {
    if (!model) return null;
    const words = model.configure;
    if (page.startsWith("tile-type:")) {
      const from = source(page.slice("tile-type:".length));
      return from ? { words, source: from, tile: null, labels: model.labels } : null;
    }
    const t = tile(page.slice("tile:".length)), from = t && source(t.source);
    if (!from) return null;
    const bp = activeBreakpointInfo(), width = tileWidthFor(t, bp.id);
    const order = model.layout.tiles, others = order.filter((x) => !x.hidden && x.id !== t.id);
    const before = order.slice(0, order.indexOf(t)).filter((x) => !x.hidden).at(-1);
    const scopes = from.scopes.some((s) => s.value === t.scope) ? from.scopes
      : [...from.scopes, { value: t.scope, label: L("missingScope") }];
    const repos = [...from.rows.map((r) => ({ value: r.id, label: r.id })),
      ...t.selectedRepos.filter((id) => !from.rows.some((r) => r.id === id))
        .map((id) => ({ value: id, label: `${id} · ${L("missingScope")}` }))];
    return {
      words, source: from, tile: t, labels: model.labels,
      card: { ...[...model.tiles, ...(model.hiddenTiles || [])].find((x) => x.id === t.id), width: t.width, widths: t.widths },
      // The share of the dashboard the tile takes, for the preview's size.
      span: { tiny: 3, small: 4, medium: 6, large: 8, xlarge: 9, wide: 12 }[width] * layoutWidth() / 12,
      sizeLabel: bp.label,
      values: { ...t, width, position: before ? `after:${before.id}` : "start" },
      choices: {
        scope: scopes, selectedRepos: repos,
        position: [{ value: "start", label: L("positionStart") },
          ...others.map((x) => ({ value: `after:${x.id}`, label: L("positionAfter").replace("{title}", () => x.title) }))],
      },
    };
  }
  // One setting of one tile, for its settings page: `{ok}`, or `{ok, error}` in
  // Rust's words. `value` is what the field holds, never clamped here.
  function editTile(id, field, value) {
    return enqueue(`tile:${id}:${field}`, () => {
      const at = activeBreakpointInfo().id;
      return saveNow((layout) => {
        const t = layout.tiles.find((x) => x.id === id);
        if (!t) throw new Error(L("tileGone"));
        if (field === "width") setTileWidthFor(t, at, value);
        else if (field === "position") return positioned(layout, t, value);
        else t[field] = value;
      }, { name: undoWords("undoNamed", id, undoField(field)), keep: true, quiet: true, retry: true });
    });
  }
  // What a tile's page does to the whole tile. Each answers `{ok, error}` and
  // leaves saying so to the page.
  const wholeTile = (change, name, copiedFrom = null) => enqueue(null, () => saveNow(change, { name, keep: true, quiet: true, copiedFrom }));
  const removeTile = (id) => wholeTile((layout) => {
    layout.tiles = layout.tiles.filter((t) => t.id !== id);
  }, undoWords("undoRemoved", id));
  const setTileHidden = (id, hidden) => wholeTile((layout) => {
    const t = layout.tiles.find((x) => x.id === id);
    if (!t) throw new Error(L("tileGone"));
    t.hidden = hidden;
  }, undoWords(hidden ? "undoHidden" : "undoShown", id));
  // Adds `t` at `position`; the answer carries the new tile's id.
  async function addTile(t, position) {
    const added = { ...structuredClone(t), id: crypto.randomUUID(), hidden: false };
    const answer = await wholeTile((layout) => positioned(layout, added, position), undoWords("undoAdded", added.id));
    return { ...answer, id: added.id };
  }
  // Adds a tile from the dashboard's own list and opens its page.
  async function add(t) {
    const { ok, error, id } = await addTile(t, "end");
    if (!ok) { status(error, true); return; }
    closeInspector();
    openTilePage(id);
  }
  // Copies the tile as it is when the copy is made, after any save ahead of it.
  async function duplicateTile(id) {
    const copy = crypto.randomUUID();
    const answer = await wholeTile((layout) => {
      const t = layout.tiles.find((x) => x.id === id);
      if (!t) throw new Error(L("tileGone"));
      // A hidden tile is nobody's neighbour, so its copy goes last.
      return positioned(layout, { ...structuredClone(t), id: copy, hidden: false, title: (t.title + L("duplicateSuffix")).slice(0, 64) },
        t.hidden ? "end" : `after:${id}`);
    }, undoWords("undoAdded", copy), id);
    return { ...answer, id: copy };
  }
  // Puts back the layout from before the last change. The history is dropped
  // when the layout changes elsewhere, so this never undoes someone else's edit.
  function undoLast(options = {}) {
    return enqueue(null, async () => {
      const last = history.at(-1);
      if (!last) return { ok: false, error: null };
      return saveNow(() => structuredClone(last.layout), { ...options, undo: true });
    });
  }
  function minimize(control) {
    if (!window.__TAURI__) return;
    const { id, item = null } = control.dataset, on = control.getAttribute("aria-expanded") === "true";
    const key = JSON.stringify([id, item]), click = { id, item };
    // A reading already on its way is from before this click, and another may
    // be from before its save: neither is painted.
    acknowledgementVersion++;
    status("");
    if (on) {
      minimizing.set(key, click);
      markMinimized(id, item, true);
      render(true);
      window.soladorGitHub?.minimize();
    }
    return enqueue(null, async () => {
      const settle = () => { if (minimizing.get(key) === click) minimizing.delete(key); };
      try {
        const saved = await callRust("dashboard_minimize", { tile: id, item, minimized: on, width: layoutWidth() });
        if (!saved?.layout?.tiles || !Array.isArray(saved.sources) || !saved.labels) throw new Error(L("failed"));
        settle();
        setModel(saved);
        return { ok: true };
      } catch (error) {
        settle();
        if (on && !minimizing.has(key)) markMinimized(id, item, false);
        status(words(error), true);
        return { ok: false, error: words(error) };
      } finally {
        acknowledgementVersion++;
        render(true);
        window.soladorGitHub?.reloadRepos();
      }
    });
  }
  async function acknowledgeWarning(control) {
    const row = source("hosts")?.rows.find(row => row.id === control.dataset.id);
    const acknowledgement = row?.metrics?.find(metric => metric.acknowledgement?.metric === control.dataset.metric)?.acknowledgement;
    if (!acknowledgement?.available || !window.__TAURI__) return;
    const acknowledged = !acknowledgement.acknowledged;
    return enqueue(null, () => acknowledgeNow(control, row, acknowledgement, acknowledged));
  }
  async function acknowledgeNow(control, row, acknowledgement, acknowledged) {
    const inspector = active, restoreFocus = document.activeElement === control;
    let answer = { ok: true };
    status("");
    // A poll already in flight may contain the old acknowledgement at the same
    // layout revision. Discard it even if it completes after this save.
    acknowledgementVersion++;
    busy = true;
    if (active) active.signature = null;
    render(true);
    try {
      const saved = await callRust("machine_acknowledge_warning", {
        hostId: row.id, metric: acknowledgement.metric, acknowledged,
        width: layoutWidth(),
      });
      if (!saved?.layout?.tiles || !Array.isArray(saved.sources) || !saved.labels)
        throw new Error(L("warningAcknowledgementFailed"));
      setModel(saved);
      status(L(acknowledged ? "warningAcknowledged" : "warningAcknowledgementCleared"));
    } catch (error) {
      answer = { ok: false, error: words(error) };
      if (active === inspector && mode === "overview")
        status((typeof error === "string" ? error : error?.message) || L("warningAcknowledgementFailed"), true,
          `[data-action="acknowledge-warning"][data-id="${CSS.escape(row.id)}"][data-metric="${CSS.escape(acknowledgement.metric)}"]`);
    } finally {
      busy = false;
      if (active) active.signature = null;
      render(true);
      if (restoreFocus && active === inspector && mode === "overview" && !settingsOpen && document.activeElement === document.body)
        q(`[data-action="acknowledge-warning"][data-id="${CSS.escape(row.id)}"][data-metric="${CSS.escape(acknowledgement.metric)}"]`)?.focus({preventScroll:true});
    }
    return answer;
  }
  // Shares acknowledgeWarning's guard: a poll already in flight carries the
  // volume list from before this save, so it is discarded whatever its timing.
  async function setVolumeHidden(control) {
    const row = source("hosts")?.rows.find(row => row.id === control.dataset.id);
    const mount = control.dataset.mount, hidden = control.dataset.hidden === "true";
    if (!row || !mount || !window.__TAURI__) return;
    return enqueue(`volume:${row.id}:${mount}`, () => volumeNow(control, row, mount, hidden));
  }
  async function volumeNow(control, row, mount, hidden) {
    const inspector = active, restoreFocus = document.activeElement === control;
    let answer = { ok: true };
    // Hide and Unhide for one mount share this selector, so focus follows the
    // volume to whichever list it lands in.
    // The tile's strip and Detail can both offer Hide for one mount; the
    // origin keeps feedback and focus with the control that was pressed.
    const origin = control.dataset.origin ? `[data-origin="${CSS.escape(control.dataset.origin)}"]` : ":not([data-origin])";
    const selector = `[data-action="volume-hidden"][data-id="${CSS.escape(row.id)}"][data-mount="${CSS.escape(mount)}"]${origin}`;
    status("");
    acknowledgementVersion++;
    busy = true;
    if (active) active.signature = null;
    render(true);
    try {
      const saved = await callRust("machine_set_volume_hidden", {
        hostId: row.id, mount, hidden, width: layoutWidth(),
      });
      if (!saved?.layout?.tiles || !Array.isArray(saved.sources) || !saved.labels)
        throw new Error(L("volumeHideFailed"));
      setModel(saved);
      status(L(hidden ? "volumeHidden" : "volumeUnhidden"));
    } catch (error) {
      answer = { ok: false, error: words(error) };
      if (active === inspector && mode === "overview")
        status((typeof error === "string" ? error : error?.message) || L("volumeHideFailed"), true, selector);
    } finally {
      busy = false;
      if (active) active.signature = null;
      render(true);
      if (restoreFocus && active === inspector && mode === "overview" && !settingsOpen && document.activeElement === document.body)
        q(selector)?.focus({preventScroll:true});
    }
    return answer;
  }
  // One change to what every tile of a source shares, saved apart from the
  // layout and outside Undo. A poll already in flight carries the values from
  // before it, so that reading is discarded whatever its timing. `args` may be a
  // function of the sources, for a change made over what Rust holds by then.
  function sharedChange(key, command, args, failed) {
    return enqueue(key, async () => {
      status("");
      acknowledgementVersion++;
      busy = true;
      render(true);
      try {
        const sent = typeof args === "function" ? args(model.sources) : args;
        const next = await callRust(command, { ...sent, width: layoutWidth() });
        if (!next?.layout?.tiles || !Array.isArray(next.sources) || !next.labels)
          throw new Error(L(failed));
        setModel(next);
        return { ok: true };
      } catch (error) {
        return { ok: false, error: (typeof error === "string" ? error : error?.message) || L(failed) };
      } finally {
        busy = false;
        render(true);
      }
    });
  }
  function copyLayout() {
    return structuredClone(model.layout);
  }
  async function showOverview() {
    const left = fullTile?.id;
    leaveTile();
    status("");
    mode = "overview";
    window.soladorGitHub.setRunnerGroup(null);
    fullView.removeAttribute("data-full-source");
    fullView.removeAttribute("data-full-tile");
    overviewOpen = true;
    root.hidden = false;
    fullView.hidden = true;
    render(true);
    await refresh(true);
    render(true);
    // Back on the tile that was open, unless it has gone.
    const back = left && root.querySelector(`[data-tile="${CSS.escape(left)}"] .db-tile-footer .db-view-button`);
    (back || q('[data-action="edit"]')).focus({preventScroll:true});
    paintCockpitFailure();
  }
  async function tileFull(tileId, runnerGroup = null) {
    // Only a tile on the overview has views; a hidden or removed one has none.
    const t = model.tiles.find((x) => x.id === tileId);
    if (!t) {
      status(L("tileGone"), true);
      return;
    }
    // Kept before the tile's name can reach it: setRunnerGroup repaints the
    // runners panel below, ahead of render.
    const title = document.getElementById(sourceTitles[t.source]);
    coveredTitle = title && { el: title, text: title.textContent };
    fullGeneration++;
    fullTile = { id: t.id, source: t.source, loaded: false, failed: false, empty: null };
    // The panel still holds the rows it last painted, for another tile. They
    // stay hidden until this tile's own reading replaces them.
    fullView.dataset.tileLoading = "";
    status("");
    mode = "full";
    window.soladorGitHub.setRunnerGroup(runnerGroup);
    overviewOpen = false;
    // The one panel this tile's Full view shows; the stylesheet hides the rest.
    fullView.dataset.fullSource = t.source;
    // Two tiles of one source paint into the same body, so the Full view is keyed on the tile.
    fullView.dataset.fullTile = t.id;
    root.hidden = true;
    fullView.hidden = false;
    render(true);
    for (const [source, id] of Object.entries(PANEL_SECTIONS))
      document.getElementById(id).toggleAttribute("data-full-active", source === t.source);
    await refreshCockpit();
    await refreshPanels();
    fullView.focus({ preventScroll: true });
  }
  async function handleAction(event) {
    const b = event.target.closest("button[data-action]");
    if (!b || (!root.contains(b) && !fullView.contains(b) && !appChrome?.contains(b))) return;
    const action = b.dataset.action,
      id = b.dataset.id;
    if (action === "settings") {
      // settings.js opens Settings from this button.
      return;
    }
    if (action === "close") {
      closeInspector();
      q('[data-action="edit"]').focus({ preventScroll: true });
      return;
    }
    if (action === "attentionAll") {
      if (active?.kind === "attentionAll") closeInspector();
      else openInspector({ kind: "attentionAll" });
      return;
    }
    if (action === "attention") {
      if (active?.attention === id) closeInspector();
      else openChip(id);
      return;
    }
    if (action === "row") {
      // A repo waiting on approval opens GitHub at the URL Rust composed for
      // it, byte for byte; every other row opens Detail.
      const target = source(b.dataset.source)?.rows.find((r) => r.id === id)?.approvalUrl;
      if (target) {
        try {
          await callRust("plugin:opener|open_url", { url: target });
        } catch (e) {
          status(String(e), true);
        }
        return;
      }
      // `fromTile`, not `tile`: `tile` changes which rows Detail selects.
      openInspector({ kind: "details", source: b.dataset.source, row: id, fromTile: b.closest("[data-tile]")?.dataset.tile ?? b.dataset.fromTile });
      return;
    }
    if (action === "runner-group") {
      const group = model.tiles.find(t => t.id === b.dataset.tileId)?.rows.find(r => r.id === id);
      if (group) openInspector({ kind: "details", source: b.dataset.source, group: {id, label:group.label}, fromTile: b.closest("[data-tile]")?.dataset.tile ?? b.dataset.fromTile });
      return;
    }
    if (action === "details") {
      openTileDetail(id);
      return;
    }
    if (action === "views") {
      toggleViewMenu(id);
      return;
    }
    if (action.startsWith("view-")) {
      const open = VIEW_ACTIONS[action.slice(5)];
      closeViewMenu();
      if (open) await open(id);
      return;
    }
    if (action === "fitHeight") {
      try {
        await window.soladorAutosize.fitOnce();
        status("");
      } catch (e) {
        status(String(e), true, '[data-action="fitHeight"]');
      }
      return;
    }
    if (action === "tileFull") {
      await tileFull(id, active?.group ?? null);
      return;
    }
    if (action === "manage" || action === "manage-resource") {
      const sourceId = b.dataset.source || id;
      const scope = b.dataset.scope || (active?.row ? `item:${active.row}` : (active?.tile && tile(active.tile)?.scope)) || "all";
      window.soladorSettings.open({ source: sourceId, scope });
      return;
    }
    if (action === "openRepo") {
      const r = source(b.dataset.source)?.rows.find((r) => r.id === id);
      if (r?.url) {
        try {
          await callRust("plugin:opener|open_url", { url: r.url });
        } catch (e) {
          status(String(e), true);
        }
      }
      return;
    }
    if (busy) return;
    if (action === "acknowledge-warning") {
      await acknowledgeWarning(b);
      return;
    }
    if (action === "volume-hidden") {
      await setVolumeHidden(b);
      return;
    }
    if (action === "detail-toggle") {
      if (active?.kind !== "details") return;
      if (active.expanded.has(id)) active.expanded.delete(id);
      else active.expanded.add(id);
      active.signature = null;
      fillDetails();
      return;
    }
    if (action === "detail-view") {
      if (active?.kind !== "details" || !["table", "list"].includes(id)) return;
      const owner = detailOwner(active);
      if (!owner || detailViewOf(active) === id) return;
      const inspector = active, restoreFocus = document.activeElement === b;
      const change = (layout) => {
        const t = layout.tiles.find((x) => x.id === owner);
        if (!t) throw new Error(L("tileGone"));
        t.detailView = id;
      };
      if (window.__TAURI__)
        await save(change, { keep: true, name: undoWords("undoNamed", owner, undoField("detailView")) });
      else { change(model.layout); fillDetails(); }
      // Disabling a focused control during persistence sends focus to body.
      // Restore it only if the user stayed here and did not focus another control.
      if (restoreFocus && active === inspector && mode === "overview" && !settingsOpen &&
          b.isConnected && !b.disabled && document.activeElement === document.body)
        b.focus({preventScroll:true});
      return;
    }
    if (action === "minimize") return void minimize(b);
    if (action === "sort") {
      const column = b.dataset.column;
      await save((layout) => {
        const selected = layout.tiles.find(t => t.id === id);
        selected.sortDescending = selected.sortBy === column ? !selected.sortDescending : column !== "name" && column !== "status";
        selected.sortBy = column;
      }, { name: undoWords("undoSorted", id) });
      q(`[data-tile="${CSS.escape(id)}"] [data-action="sort"][data-column="${CSS.escape(column)}"]`)?.focus({preventScroll:true});
      return;
    }
    if (action === "edit") {
      if (mode === "full") {
        // A tile's Full view is edited on its settings page; closing that comes
        // back to the view.
        if (fullTile) openTilePage(fullTile.id);
        return;
      }
      editing = !editing;
      closeInspector();
      render(true);
      q('[data-action="edit"]').focus({preventScroll:true});
      return;
    }
    if (action === "catalog") {
      openInspector({ kind: "catalog" });
      return;
    }
    if (action === "hidden") {
      openInspector({ kind: "hidden" });
      return;
    }
    if (action === "hidden-preview") {
      active.id = id;
      render();
      return;
    }
    if (action === "preset") {
      const preset = model.presets?.find(p => p.id === id);
      if (preset) await add(preset.tile);
      return;
    }
    if (action === "configure") {
      openTilePage(id);
      return;
    }
    if (action === "overview") {
      await showOverview();
      return;
    }
    if (action === "add") {
      await add(source(id).defaultTile);
      return;
    }
    if (action === "undo") {
      await undoLast();
      return;
    }
    const t = tile(id);
    if (!t) return;
    if (action === "remove") {
      const fromLibrary = active?.kind === "hidden";
      const removed = await save((layout) => { layout.tiles = layout.tiles.filter(t => t.id !== id); },
        { message: L("removed"), name: undoWords("undoRemoved", id) });
      if (removed) {
        if (fromLibrary) {
          openInspector({ kind: "hidden" });
          // Opening an inspector clears the status; the removal still happened.
          status(L("removed"));
        } else {
          q(".db-chrome").scrollIntoView({ block: "start" });
          q('[data-action="undo"]').focus({ preventScroll: true });
        }
      }
      return;
    }
    if (action === "hide" || action === "restore") {
      const hide = action === "hide";
      if (await save((layout) => { layout.tiles.find((t) => t.id === id).hidden = hide; },
        { message: L(hide ? "hideSaved" : "restored"), name: undoWords(hide ? "undoHidden" : "undoShown", id) })) {
        if (hide) {
          q(".db-chrome").scrollIntoView({ block: "start" });
          q(".db-hidden-count").focus({ preventScroll: true });
        }
        else {
          tiles.get(id)?.scrollIntoView({ block: "nearest" });
          tiles.get(id)?.querySelector('[data-action="configure"]')?.focus({ preventScroll: true });
        }
      }
      return;
    }
    if (action === "earlier" || action === "later") {
      const swap = (layout) => {
        const visible = layout.tiles.filter((t) => !t.hidden),
          index = visible.findIndex((t) => t.id === id),
          other = visible[index + (action === "earlier" ? -1 : 1)];
        if (index < 0 || !other) return false;
        const a = layout.tiles.indexOf(visible[index]),
          b = layout.tiles.indexOf(other);
        [layout.tiles[a], layout.tiles[b]] = [layout.tiles[b], layout.tiles[a]];
        return true;
      };
      if (!swap(copyLayout())) return;
      if (!(await save((layout) => { swap(layout); }, { name: undoWords("undoMoved", id) }))) return;
      // A mouse press (detail >= 1; Enter and Space arrive with 0) leaves the
      // pointer where it was while the tile slides away, so what now sits
      // under it is a neighbour's strip. Guard the strip until the pointer
      // moves (#888).
      if (event.detail > 0) stripGuard = { x: event.clientX, y: event.clientY };
      // save() rebuilt every strip: look the arrow up again. Focus stays on
      // the pressed arrow so repeated presses keep moving this one tile; at
      // either end that arrow is disabled, so the other one takes it.
      const el = tiles.get(id);
      const pressed = el?.querySelector(`[data-action="${action}"]`);
      const opposite = el?.querySelector(`[data-action="${action === "earlier" ? "later" : "earlier"}"]`);
      el?.scrollIntoView({ block: "nearest" });
      (pressed && !pressed.disabled ? pressed : opposite)?.focus({ preventScroll: true });
      return;
    }
    if (action === "width") {
      const size = b.dataset.width;
      const bp = activeBreakpointInfo();
      if (!TILE_WIDTHS.includes(size) || tileWidthFor(t, bp.id) === size) return;
      if (await save((layout) => setTileWidthFor(layout.tiles.find((t) => t.id === id), bp.id, size),
        { name: undoWords("undoNamed", id, undoField("width")) })) {
        tiles.get(id)?.querySelector(`[data-action="width"][data-width="${size}"]`)?.focus({ preventScroll: true });
      }
    }
  }
  // Moved means 2px or more: a click's coordinates are whole numbers where a
  // pointermove's can be fractional, so exact equality would disarm on a
  // pointer that never moved.
  const pointerMoved = (e) => Math.hypot(e.clientX - stripGuard.x, e.clientY - stripGuard.y) >= 2;
  // Mouse clicks on an edit strip are ignored after a mouse-initiated arrow
  // move, until the pointer's coordinates move from the arming click's
  // (#888). Capture phase, so handleAction never sees them. A keyboard
  // activation (detail 0) is never blocked. The state is module-level because
  // every repaint replaces the strip's elements.
  root.addEventListener("click", (e) => {
    if (!stripGuard || e.detail === 0) return;
    if (!editing || pointerMoved(e)) {
      stripGuard = null;
      return;
    }
    if (!e.target.closest?.(".db-tools")) return;
    e.preventDefault();
    e.stopImmediatePropagation();
  }, true);
  // pointermove, not mousemove, and compared by coordinates: the browser sends
  // a synthetic move when the repaint slides content under a stationary
  // pointer, which carries the same clientX/clientY and must not disarm.
  document.addEventListener("pointermove", (e) => {
    if (stripGuard && pointerMoved(e)) stripGuard = null;
  });
  root.addEventListener("click", handleAction);
  fullView.addEventListener("click", handleAction);
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && pointerDrag) clearDrag();
  });
  // The press the repaint waits for (#957): a button replaced between press and
  // release never gets its click. Followed by events, not `:active`, which
  // WebKit leaves matching when focus moves off a button held with Space.
  // Delegated, so it covers buttons that repaints replace. Ending it here still
  // lets the click fire: the click follows in the same task, and a repaint
  // needs a later one.
  function startPress(target, key) {
    const b = target.closest?.("button");
    if (b && root.contains(b)) press = { button: b, key, reads: 0 };
  }
  const endPress = () => { press = null; };
  document.addEventListener("pointerdown", (e) => {
    if (e.button === 0 && e.isPrimary) startPress(e.target, false);
  }, true);
  // Space clicks on release; Enter clicks on the press, so it needs no hold.
  document.addEventListener("keydown", (e) => {
    if (e.key === " " && !e.repeat) startPress(e.target, true);
  }, true);
  document.addEventListener("keyup", (e) => { if (e.key === " ") endPress(); }, true);
  for (const type of ["pointerup", "pointercancel", "contextmenu"])
    document.addEventListener(type, endPress, true);
  // Focus leaving ends a Space press only: WebKit clears a focused button's
  // focus on a mouse press, which is still a press (#854).
  document.addEventListener("focusout", (e) => {
    if (press?.key && e.target === press.button) endPress();
  }, true);
  // The window losing focus (a native dialog, another app) may take the release.
  addEventListener("blur", endPress);
  // Escape leaves a tile's Full view, from anywhere in it or with nothing
  // focused. A menu with its own Escape (the runners' Forget) sits outside it.
  document.addEventListener("keydown", (e) => {
    // Not a held key's repeat: the press that closed Settings over this view
    // must not go on to close the view.
    if (e.key !== "Escape" || e.repeat || !fullTile || settingsOpen) return;
    if (e.target === document.body || fullView.contains(e.target)) showOverview();
  });
  // The View menu. Registered ahead of the inspector's Escape so that Escape
  // with a menu open closes the menu and nothing else.
  root.addEventListener("keydown", (e) => {
    if (!viewMenu) return;
    const footer = tiles.get(viewMenu)?.querySelector(".db-tile-footer");
    if (!footer?.contains(e.target)) return;
    const items = [...footer.querySelectorAll('.db-view-menu [role="menuitem"]')];
    const at = items.indexOf(e.target);
    if (e.key === "Escape") {
      e.stopImmediatePropagation();
      e.preventDefault();
      closeViewMenu(true);
    } else if (e.key === "Tab") {
      // Close first, then focus the View button the repaint attached, so the
      // browser's Tab moves on from View rather than from <body>. Focusing View
      // before closing would focus a button the repaint then detaches.
      closeViewMenu(true);
    } else if ((e.key === "Home" || e.key === "End") && items.length) {
      e.preventDefault();
      items[e.key === "Home" ? 0 : items.length - 1].focus({ preventScroll: true });
    } else if ((e.key === "ArrowDown" || e.key === "ArrowUp") && items.length) {
      e.preventDefault();
      const step = e.key === "ArrowDown" ? 1 : -1;
      const from = at < 0 ? (step > 0 ? -1 : 0) : at;
      items[(from + step + items.length) % items.length].focus({ preventScroll: true });
    }
  });
  // On macOS the toolbar is the window's drag region, and Tauri's drag script
  // swallows the mousedown there, so pressing the bar's empty space never
  // becomes a click. Pressing it still closes the menu, as a click would.
  document.addEventListener("pointerdown", (e) => {
    if (!viewMenu || !e.target.closest?.("[data-tauri-drag-region]")) return;
    if (e.target.closest("button, a, input, select, textarea")) return;
    closeViewMenu();
  });
  // A click anywhere but the open menu or its button closes it.
  document.addEventListener("click", (e) => {
    if (!viewMenu) return;
    const footer = tiles.get(viewMenu)?.querySelector(".db-tile-footer");
    // composedPath, not target: choosing View repaints the footer, which
    // detaches the very button that was clicked.
    if (footer && e.composedPath().includes(footer)) return;
    closeViewMenu();
  });
  root.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || !active) return;
    closeInspector();
    q('[data-action="edit"]').focus({ preventScroll: true });
  });
  function clearDrag() {
    pointerDrag = null;
    dragged = null;
    root
      .querySelectorAll(".db-dragover")
      .forEach((el) => el.classList.remove("db-dragover"));
  }
  function dragTarget(e) {
    const el = document
      .elementFromPoint(e.clientX, e.clientY)
      ?.closest("[data-tile]");
    return el && root.contains(el) ? el : null;
  }
  // Pointer capture keeps the handle reliable in the native webview, whose
  // OS drag session does not consistently deliver HTML drag/drop events.
  root.addEventListener("pointerdown", (e) => {
    const handle = e.target.closest(".db-drag");
    if (!editing || busy || !handle || e.button !== 0 || !e.isPrimary) return;
    pointerDrag = {
      pointerId: e.pointerId,
      id: handle.closest("[data-tile]").dataset.tile,
      x: e.clientX,
      y: e.clientY,
    };
    handle.setPointerCapture(e.pointerId);
    e.preventDefault();
  });
  root.addEventListener("pointermove", (e) => {
    if (!pointerDrag || pointerDrag.pointerId !== e.pointerId) return;
    if (Math.hypot(e.clientX - pointerDrag.x, e.clientY - pointerDrag.y) < 5)
      return;
    dragged = pointerDrag.id;
    root
      .querySelectorAll(".db-dragover")
      .forEach((el) => el.classList.remove("db-dragover"));
    const el = dragTarget(e);
    if (el && el.dataset.tile !== dragged) el.classList.add("db-dragover");
  });
  root.addEventListener("pointerup", async (e) => {
    if (!pointerDrag || pointerDrag.pointerId !== e.pointerId) return;
    const from = dragged,
      to = dragTarget(e)?.dataset.tile;
    clearDrag();
    if (!from || !to || from === to || !editing || busy) return;
    if (!tile(from) || !tile(to)) return;
    await save((layout) => {
      const fromIndex = layout.tiles.findIndex((t) => t.id === from),
        toIndex = layout.tiles.findIndex((t) => t.id === to);
      // Keep the destination's original position, so moving downward can reach
      // the end as well as moving upward can reach the beginning.
      const [moving] = layout.tiles.splice(fromIndex, 1);
      layout.tiles.splice(toIndex, 0, moving);
    }, { name: undoWords("undoMoved", from) });
  });
  root.addEventListener("pointercancel", clearDrag);
  root.addEventListener("lostpointercapture", clearDrag);
  // Settings hides whichever view is on screen and puts it back, without
  // knowing which that is: the overview, a tile's Full view or Solador's Full
  // view, with a model or without one.
  let beforeSettings = null;
  document.addEventListener("solador:settings", (event) => {
    if (event.detail) {
      beforeSettings = { root: root.hidden, fullView: fullView.hidden };
      root.hidden = true;
      fullView.hidden = true;
      // The note is hidden with the page, and nothing repaints it while Settings
      // is open; closing Settings repaints it (and this) through render.
      document.documentElement.style.removeProperty("--note-height");
    } else {
      if (beforeSettings) {
        root.hidden = beforeSettings.root;
        fullView.hidden = beforeSettings.fullView;
        beforeSettings = null;
        // The close button that held focus is hidden now: a tile's Full view
        // takes it back, or its Escape would have nothing to hear.
        if (fullTile && !fullView.hidden) fullView.focus({ preventScroll: true });
      }
      if (!model) return;
      if (unpainted) render(true);
      refresh(true);
    }
  });
  window.soladorDashboard = {
    // The Repos Full view's own arrows, for the tile it is open on.
    // Its owners minimized by a press that is not saved yet: a reading does not know.
    minimizingOwners: () => new Set([...minimizing.values()].filter((c) => c.id === fullTile?.id).map((c) => c.item)),
    ownerArrow: (group) => fullTile && minimizeArrow(fullTile, group.minimizeKey, group),
    // Settings has closed after opening at tile `id`'s page: back to that tile,
    // unless a Full view is what comes back.
    returnTo(id) {
      if (mode !== "overview") return;
      const el = model.tiles.some((t) => t.id === id) ? tiles.get(id) : null;
      el?.scrollIntoView({ block: "nearest" });
      (el?.querySelector(".db-view-button") || q('[data-action="edit"]')).focus({ preventScroll: true });
    },
    // The open GitHub Runners tile's Full view Table/List, and the shortcut that
    // writes the same per-tile value its settings page does.
    runnerFullView: () => (fullTile && tile(fullTile.id)?.runnerFullView) || "table",
    async setRunnerFullView(view) {
      if (!model || !fullTile || !tile(fullTile.id) || !["table", "list"].includes(view)) return false;
      const id = fullTile.id;
      if (window.__TAURI__)
        return save((layout) => { layout.tiles.find((t) => t.id === id).runnerFullView = view; },
          { keep: true, name: undoWords("undoNamed", id, undoField("runnerFullView")) });
      tile(id).runnerFullView = view;
      return true;
    },
    // Settings, while it is open: `watch` hears of every save, and with
    // `reading` the dashboard goes on being read behind it, for a tile's page.
    // `page` is what such a page shows; `previewCard` draws the tile as the
    // dashboard does.
    watch(hear, reading = false) {
      watcher = hear;
      watcherReads = reading;
      if (reading) refresh(false, true);
    },
    page: settingsPage,
    refreshRates: () => model?.refreshRates,
    previewCard,
    change: sharedChange,
    addTile,
    duplicateTile,
    removeTile,
    setTileHidden,
    // It saves one field at a time through these.
    editTile,
    undo: undoLast,
    undoName,
    // The panel renderers ask these for the open tile: the command's `tile`
    // argument, and the name their title shows.
    tileArgs,
    // The source whose Full view is open, which is the only panel to read.
    fullSource: () => fullTile?.source ?? null,
    tileHeading: fullTileTitle,
    fullGeneration: () => fullGeneration,
    tileResponse,
    tileFailed,
    // Whether tile `id` has left the overview, asked after a read for it was
    // refused: a fresh model decides, so a refusal for a tile that is still
    // here stays a failure and one for a tile that is gone is the dashboard's
    // own tile-gone path (`render`), not a `cockpit` failure.
    async tileGone(id) {
      // Let a read already in flight settle (it may predate the removal), then
      // read once more ourselves. Unforced is enough: a removed tile changes
      // the layout, which forces the render.
      while (pending) await new Promise((resolve) => setTimeout(resolve, 20));
      await refresh();
      return Boolean(model) && !model.tiles.some((t) => t.id === id);
    },
  };
  registerPanelRefresh(() => refresh(true));
  refresh(true);
  let resizeRefresh = null;
  addEventListener("resize", () => {
    if (mode !== "overview" || settingsOpen || !model) return;
    const bp = activeBreakpointInfo();
    if (bp.id !== lastBreakpointId) updateTiles(true);
    if (!window.__TAURI__) return;
    clearTimeout(resizeRefresh);
    resizeRefresh = setTimeout(() => {
      if (mode === "overview" && !settingsOpen) refresh();
    }, 150);
  });
  if (window.__TAURI__) {
    setInterval(() => {
      // A tile's Full view keeps reading the overview too: its name, its
      // note, and whether the tile is still there.
      if (watcherReads || ((mode === "overview" || fullTile) && !settingsOpen)) refresh(false, watcherReads);
    }, 1000);
  }
})();
