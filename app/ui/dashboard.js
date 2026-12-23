// The overview receives finished rows, scopes, attention, and copy from Rust.
// Tile edits are persisted before they appear; polling never replaces a draft
// form. Existing detailed renderers remain the destination for deeper work.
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
  let previewTimer = null, previewVersion = 0;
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
  // A success sits in the open inspector (a fixed sheet), else directly under
  // the toolbar, which is sticky, so it stays visible when Apply scrolls to
  // the saved tile. It is not a live region: status() already announces it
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
      iconButton(L("fitHeight"), "fitHeight", "M4 3h16M4 21h16M12 7v10M9 10l3-3 3 3M9 14l3 3 3-3"),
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
    inspector.setAttribute("aria-label", L("configure"));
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
  // (label and source), carrying this tile's own source and scope so a press
  // never falls back to an open Configure's draft. Placed beside the warnings,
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
  function ownerHead(group, sections) {
    const head = node("div", sections ? "db-owner db-item-tabular" : "db-owner");
    head.dataset.owner = group.owner;
    head.title = [group.owner, group.totalsText].join(" · ");
    const name = node("span", "db-row-label");
    const dot = colored("span", "db-dot", "", group.color);
    dot.setAttribute("aria-hidden", "true");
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
    } else head.append(node("span", "db-owner-totals", group.totalsText));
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
        box.append(ownerHead(group, true));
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
      card.append(ownerHead(group, false));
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
      cards.append(card);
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
        control.disabled = busy || active?.kind === "configure";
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
      el.dataset.options = JSON.stringify([t.rowLimit, t.runnerView, t.selectedRepos, t.showDisk]);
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
        const byOwner = t.ownerGroups?.length && t.rows.length;
        if (t.sortColumns?.length && t.rows.length && !byOwner) rows.append(repoHeader(t));
        if (!t.rows.length) {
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
    // Enters editing and opens the tile's inspector, as its Configure button does.
    configure: (id) => configureTile(id),
  };
  function configureTile(id) {
    // The guard Edit and the Configure button carry: no editing in the sample
    // preview (nothing saves there), none during a save.
    if (busy || !window.__TAURI__) return;
    editing = true;
    render(true);
    openInspector({ kind: "configure", id });
  }
  // Whether Settings' cadence index can open `id`'s Configure now (#858).
  function canConfigure(id) {
    return !!model && !busy && !!window.__TAURI__ && !!tile(id);
  }
  // Opens `id`'s Configure with cadence `key` focused and in view, from wherever
  // the operator is: a Full view first returns to the overview, as Edit does. An
  // unapplied Configure edit asks before it is discarded, like any other exit.
  async function openCadence(id, key) {
    if (!canConfigure(id)) return false;
    const via = button("", "cadence-open", id);
    via.dataset.cadence = key;
    if (configureUnapplied()) {
      askDiscard(via);
      return true;
    }
    return openCadenceNow(id, key);
  }
  async function openCadenceNow(id, key) {
    if (!canConfigure(id)) return false;
    if (mode === "full") await showOverview();
    editing = true;
    render(true);
    openInspector({ kind: "configure", id, cadence: key });
    return true;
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
    q('[data-action="fitHeight"]').disabled = !window.__TAURI__;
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
    if (mode === "overview") updateTiles(force);
    if (force && active?.kind === "configure") {
      updatePlacementChoices();
      paintPlacement();
    }
    if (active?.kind === "configure") {
      const draft = formTile(), choices = q(".db-repo-choices");
      if (choices && draft) fillRepoChoices(choices, source(draft.source), draft.selectedRepos);
      if (draft) fillGroupLabels(q("[data-group-labels]"), source(draft.source));
      if (draft) fillContainerRules(q("[data-container-rules]"), source(draft.source));
      if (draft) for (const box of root.querySelectorAll("[data-cadence]"))
        fillCadence(box, source(draft.source)?.cadences?.find((c) => c.id === box.dataset.cadence));
      if (draft) fillMachineAlerts(q("[data-machine-alerts]"), source(draft.source));
      if (draft) fillBillingAlerts(q("[data-billing-alerts]"), source(draft.source));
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
  function setModel(next) {
    model = next;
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
      const configChanged =
        model && JSON.stringify(next.layout) !== JSON.stringify(model.layout);
      if (configChanged && !force) history = [];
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
  function selectField(name, label, choices, value) {
    const wrap = node("div", "db-field"),
      lab = node("label", "", label),
      input = node("select");
    wrap.dataset.field = name;
    input.name = name;
    input.id = `dashboard-${name}`;
    lab.htmlFor = input.id;
    for (const choice of choices) {
      const option = node("option", "", choice.label);
      option.value = choice.value;
      option.selected = choice.value === value;
      input.append(option);
    }
    wrap.append(lab, input);
    return wrap;
  }
  // A view setting from `configure.<field>`: a select when Rust gives options,
  // a number within Rust's range otherwise. Rust's help sits under it.
  function configField(name, def, t) {
    let wrap;
    if (def.options) {
      wrap = selectField(name, def.label, def.options.map((o) => ({ value: o.id, label: o.label })), String(t[name]));
    } else {
      wrap = node("div", "db-field");
      const lab = node("label", "", def.label), input = node("input");
      wrap.dataset.field = name;
      input.name = name;
      input.id = `dashboard-${name}`;
      input.type = "number";
      input.min = def.min;
      input.max = def.max;
      input.step = 1;
      input.value = t[name] ?? "";
      lab.htmlFor = input.id;
      wrap.append(lab, input);
    }
    wrap.append(node("p", "db-sub", def.help));
    return wrap;
  }
  function fillRepoChoices(choices, s, selected = []) {
    const ids = new Set(s.rows.map(r => r.id));
    const options = [...s.rows.map(r => ({id:r.id, label:r.id})), ...selected.filter(id => !ids.has(id)).map(id => ({id, label:`${id} · ${L("missingScope")}`}))];
    const signature = JSON.stringify(options);
    if (choices.signature === signature) return;
    const focused = choices.contains(document.activeElement) ? document.activeElement.value : null;
    choices.signature = signature;
    choices.replaceChildren();
    for (const repo of options) {
      const label = node("label"), input = node("input");
      input.type = "checkbox";
      input.name = "selectedRepos";
      input.value = repo.id;
      input.checked = selected.includes(repo.id);
      input.disabled = busy;
      label.append(input, node("span", "", repo.label));
      choices.append(label);
      if (repo.id === focused) input.focus({preventScroll:true});
    }
  }
  // The runner group labels are shared by every GitHub Runners view, not this tile:
  // every control is a plain button and the input has no name, so formTile()
  // never reads the list into the draft, and each edit saves on the click.
  // Only the list and the seen labels are repainted, so a poll cannot clear
  // what is being typed.
  // A rule's Delete and a label's Remove ask first (#854): the first press turns
  // the button into Rust's confirm wording, the second sends, and focus leaving
  // it puts the first wording back. The armed key lives here, not on the
  // button, so a forced repaint rebuilds the button still armed (and puts focus
  // back on it); `repainting` keeps the blur a rebuild may fire from disarming.
  let armedRemove = null, repainting = false;
  function removeButton(label, confirmLabel, action, key, disabled) {
    const armed = armedRemove === key && !disabled,
      b = button(armed ? confirmLabel : label, action);
    b.dataset.removeKey = key;
    b.dataset.rest = label;
    b.dataset.confirm = confirmLabel;
    b.dataset.armed = String(armed);
    return b;
  }
  // An armed button survives a repaint only while it holds focus: one that lost
  // focus some other way is disarmed here rather than left armed out of sight.
  function repaintKeepingArmed(box, prefix, rebuild) {
    const ours = armedRemove?.startsWith(prefix),
      held = ours && document.activeElement?.dataset?.removeKey === armedRemove;
    if (ours && !held) armedRemove = null;
    repainting = true;
    try { rebuild(); } finally { repainting = false; }
    if (held) {
      const armed = box.querySelector('[data-armed="true"]');
      if (armed) armed.focus({ preventScroll: true });
      else armedRemove = null;
    }
  }
  function setRemoveArmed(b, armed) {
    armedRemove = armed ? b.dataset.removeKey : null;
    b.dataset.armed = String(armed);
    const title = b.getAttribute("aria-label")?.slice(b.textContent.length) ?? "";
    text(b, armed ? b.dataset.confirm : b.dataset.rest);
    b.setAttribute("aria-label", `${b.textContent}${title}`);
    // WebKit does not focus a clicked button; the blur that disarms needs it.
    if (armed) b.focus({ preventScroll: true });
  }
  function fillGroupLabels(box, s) {
    const g = s?.groupLabels;
    if (!box || !g) return;
    const disabled = busy || !window.__TAURI__;
    const signature = JSON.stringify([g, disabled]);
    if (box.signature === signature) return;
    box.signature = signature;
    if (!box.childElementCount) {
      const field = node("div", "db-field db-group-label-field"),
        label = node("label"),
        input = node("input"),
        add = button("", "group-label-add");
      input.type = "text";
      input.id = "dashboard-group-label";
      input.autocomplete = "off";
      input.spellcheck = false;
      label.htmlFor = input.id;
      // Not the draft's: typing a label is not a reason to re-ask the preview.
      input.addEventListener("input", (event) => {
        event.stopPropagation();
        syncGroupLabelAdd(box);
      });
      input.addEventListener("keydown", (event) => {
        if (event.key !== "Enter") return;
        event.preventDefault();
        if (!add.disabled) add.click();
      });
      const entry = node("div", "db-group-label-entry");
      entry.append(input, add);
      field.append(label, entry);
      box.append(node("legend"), node("p", "db-sub db-group-labels-first"),
        node("ol", "db-group-label-rows"), node("p", "db-sub db-group-labels-empty"), field,
        node("div", "db-group-label-seen"), node("p", "db-sub db-group-labels-help"),
        node("p", "db-muted db-group-labels-shared"));
    }
    box.dataset.disabled = String(disabled);
    text(box.querySelector("legend"), g.heading);
    text(box.querySelector(".db-group-labels-first"), g.firstMatch);
    text(box.querySelector(".db-group-label-field label"), g.inputLabel);
    text(box.querySelector('[data-action="group-label-add"]'), g.addLabel);
    text(box.querySelector(".db-group-labels-help"), g.help);
    text(box.querySelector(".db-group-labels-shared"), g.shared);
    const empty = box.querySelector(".db-group-labels-empty");
    text(empty, g.empty);
    empty.hidden = g.rows.length > 0;
    repaintKeepingArmed(box, "label:", () => box.querySelector(".db-group-label-rows").replaceChildren(...g.rows.map((row) => {
      const item = node("li", "db-group-label");
      item.dataset.groupLabel = row.label;
      const controls = [
        ["↑", "up", g.upLabel, row.first],
        ["↓", "down", g.downLabel, row.last],
      ].map(([symbol, direction, name, edge]) => {
        const b = button(symbol, "group-label-move");
        b.dataset.label = row.label;
        b.dataset.direction = direction;
        b.setAttribute("aria-label", `${name} ${row.label}`);
        b.disabled = disabled || edge;
        return b;
      });
      const remove = actionLabel(removeButton(g.removeLabel, g.removeConfirmLabel, "group-label-remove",
        `label:${row.label}`, disabled), row.label);
      remove.dataset.label = row.label;
      remove.disabled = disabled;
      item.append(node("span", "db-group-label-name", row.label),
        node("span", "db-muted db-group-label-carriers", row.carriers), ...controls, remove);
      return item;
    })));
    const seen = box.querySelector(".db-group-label-seen");
    seen.hidden = !g.seen.length;
    seen.replaceChildren(node("span", "db-muted", g.seenLabel), ...g.seen.map((label) => {
      const chip = button(label, "group-label-seen", null, "db-label-chip");
      chip.dataset.label = label;
      chip.disabled = disabled;
      return chip;
    }));
    syncGroupLabelAdd(box);
  }
  // The container group rules are shared by every Containers view, not this
  // tile (#613): the same shape as the runner group labels above. Every control
  // is a plain control with no name, so formTile() never reads a rule into the
  // draft, and each edit saves on the change, through Rust, outside Apply.
  // Rows are addressed by index in the persisted list, which is also the order
  // the rule engine matches in.
  function fillContainerRules(box, s) {
    const r = s?.ruleEditor;
    if (!box || !r) return;
    const disabled = busy || !window.__TAURI__;
    const signature = JSON.stringify([r, disabled]);
    if (box.signature === signature) return;
    box.signature = signature;
    if (!box.childElementCount) {
      // Typing in a rule is not a reason to re-ask the tile preview.
      box.addEventListener("input", (event) => event.stopPropagation());
      box.append(node("legend"), node("p", "db-sub db-rules-first"), node("div", "db-rule-head"), node("div", "db-rule-rows"),
        node("p", "db-sub db-rules-empty"), node("div", "db-rule-actions"),
        node("p", "db-sub db-rules-help"), node("p", "db-muted db-rules-shared"));
    }
    box.dataset.disabled = String(disabled);
    text(box.querySelector("legend"), r.heading);
    text(box.querySelector(".db-rules-first"), r.firstMatch);
    text(box.querySelector(".db-rules-help"), r.help);
    text(box.querySelector(".db-rules-shared"), r.shared);
    const empty = box.querySelector(".db-rules-empty");
    text(empty, L("noContainerRules"));
    empty.hidden = r.rows.length > 0;
    // One header over every rule, in Rust's words; the columns it names are the
    // grid every row lines up on. The arrow, move and Delete columns have no
    // header text, and the whole row is hidden when there are no rules.
    const head = box.querySelector(".db-rule-head");
    head.hidden = r.rows.length === 0;
    head.setAttribute("aria-hidden", "true");
    head.replaceChildren(...[r.actionLabel, r.patternLabel, "", r.labelLabel, r.expectedLabel, r.hostLabel, "", "", ""]
      .map((label) => node("span", "", label)));
    const field = (control, title, field) => {
      control.title = title;
      control.setAttribute("aria-label", title);
      control.dataset.field = field;
      control.disabled = disabled;
      return control;
    };
    const textField = (value, placeholder, title, name) => {
      const input = node("input");
      input.type = "text";
      input.value = value;
      input.placeholder = placeholder;
      input.autocomplete = "off";
      input.spellcheck = false;
      return field(input, title, name);
    };
    const picker = (choices, value, title, name) => {
      const el = node("select");
      for (const choice of choices) {
        const option = node("option", "", choice.label);
        option.value = choice.value;
        option.selected = choice.value === value;
        el.append(option);
      }
      return field(el, title, name);
    };
    repaintKeepingArmed(box, "rule:", () => box.querySelector(".db-rule-rows").replaceChildren(...r.rows.map((rule) => {
      const row = node("div", "db-rule-row");
      row.dataset.containerRule = String(rule.index);
      const set = (name, control) => control.addEventListener("change", async () => {
        const selector = `[data-container-rule="${rule.index}"] [data-field="${name}"]`, typed = control.value;
        const saved = await containerRuleChange("container_rule_set", { index: rule.index, field: name, value: typed }, selector);
        // A refused count keeps what was typed beside Rust's refusal, so the
        // operator sees which value it was about; the saved one is repainted
        // by the next change of the list. Every other field repaints saved.
        const again = !saved && name === "expected" && q(selector);
        if (again && again.value !== typed) again.value = typed;
      });
      const action = picker(r.actions, rule.action, r.actionLabel, "action");
      const pattern = textField(rule.pattern, r.patternPrompt, r.patternLabel, "pattern");
      set("action", action);
      set("pattern", pattern);
      const controls = [action, pattern];
      // Whether a rule has an aggregate to name or count is Rust's
      // `collapseOnly`, not a comparison against an action string typed here.
      if (rule.collapseOnly) {
        const label = textField(rule.label, r.labelPrompt, r.labelLabel, "label");
        // A text field, not type="number": empty means "no expectation", and
        // Rust decides what the string means.
        const expected = textField(rule.expected, r.expectedPrompt, r.expectedLabel, "expected");
        set("label", label);
        set("expected", expected);
        controls.push(node("span", "db-rule-arrow", r.arrow), label, expected);
      } else {
        // Hide and Expect have no aggregate to name or count: empty cells keep
        // the columns lined up with the rows that do.
        for (let spacer = 0; spacer < 3; spacer++) controls.push(node("span", "db-rule-spacer"));
      }
      const host = picker(rule.hostOptions, rule.host, r.hostLabel, "host");
      set("host", host);
      const remove = actionLabel(removeButton(r.deleteLabel, r.deleteConfirmLabel, "container-rule-remove",
        `rule:${rule.index}`, disabled), r.heading);
      remove.dataset.index = String(rule.index);
      remove.disabled = disabled;
      const moves = [
        ["↑", "up", r.moveUpLabel, rule.first],
        ["↓", "down", r.moveDownLabel, rule.last],
      ].map(([symbol, direction, name, edge]) => {
        const b = button(symbol, "container-rule-move");
        b.dataset.index = String(rule.index);
        b.dataset.direction = direction;
        b.setAttribute("aria-label", [name, rule.pattern].filter(Boolean).join(" "));
        b.disabled = disabled || edge;
        return b;
      });
      row.append(...controls, host, ...moves, remove);
      return row;
    })));
    const add = button(r.addLabel, "container-rule-add");
    add.disabled = disabled;
    box.querySelector(".db-rule-actions").replaceChildren(add);
  }
  // Each of the source's poll cadences is shared by every tile of it and the
  // Full view (#614), so it is not part of the tile: the input has no name
  // (formTile() never reads it) and sits outside any form, so the tile's Apply
  // neither validates nor sends it. It saves on its own button through Rust,
  // which refuses a below-floor value in its own words. The input is built once
  // and its text is left alone while the saved value is unchanged, so a poll's
  // repaint, or a refusal, never clears what is being typed. A source fed by
  // two polls (Usage) has one box per cadence, each keyed by `data-cadence`.
  function fillCadence(box, c) {
    if (!box || !c) return;
    const disabled = busy || !window.__TAURI__;
    if (!box.childElementCount) {
      // Typing a cadence is not an edit of the tile, so not a reason to re-ask the preview.
      box.addEventListener("input", (event) => event.stopPropagation());
      const input = node("input");
      input.type = "text";
      input.autocomplete = "off";
      input.spellcheck = false;
      input.setAttribute("form", "dashboard-cadence-no-form");
      input.addEventListener("keydown", (event) => {
        if (event.key === "Enter") { event.preventDefault(); box.querySelector('[data-action="cadence-apply"]')?.click(); }
      });
      const line = node("div", "db-cadence-line");
      const apply = button(c.applyLabel, "cadence-apply");
      line.append(input, apply, button(c.resetLabel, "cadence-reset"));
      const label = node("label", "db-cadence-label");
      // Its text no longer collides with the tile's "Apply" (#852), but two
      // cadences can share a Configure, so its accessible name still adds the
      // cadence it saves: "Save cadence now Claude and Codex plan limits".
      // Both halves are visible text on screen.
      apply.id = `dashboard-cadence-apply-${c.id}`;
      label.id = `dashboard-cadence-label-${c.id}`;
      apply.setAttribute("aria-labelledby", `${apply.id} ${label.id}`);
      box.append(node("legend"), label, line,
        node("p", "db-sub db-cadence-status"), node("p", "db-sub db-cadence-help"),
        node("p", "db-muted db-cadence-shared"));
    }
    const input = box.querySelector("input");
    const saved = JSON.stringify([c.id, c.valueText, c.configured]);
    if (box.saved !== saved) {
      box.saved = saved;
      input.value = c.valueText;
    }
    input.id = `dashboard-cadence-${c.id}`;
    box.querySelector("label").htmlFor = input.id;
    text(box.querySelector("legend"), c.heading);
    text(box.querySelector("label"), c.label);
    text(box.querySelector(".db-cadence-status"), c.status);
    text(box.querySelector(".db-cadence-help"), c.help);
    text(box.querySelector(".db-cadence-shared"), c.shared);
    input.disabled = disabled;
    box.querySelector('[data-action="cadence-apply"]').disabled = disabled;
    box.querySelector('[data-action="cadence-reset"]').disabled = disabled || !c.configured;
  }
  // The one place that says what a cadence box's "saved value" is, so a change
  // to how it is typed (#860) is a one-place edit.
  function cadenceUnsaved(box) {
    const input = box.querySelector("input");
    if (!input || !box.saved) return false;
    const typed = input.value.trim();
    // An emptied box is nothing typed: that is how the hold is let go.
    return !!typed && typed !== JSON.parse(box.saved)[1];
  }
  // The first shared control in the open Configure holding a value that is not
  // saved: a cadence, a machine's limits, or text left in the group-label box.
  // The tile's Apply reads none of them, so it must not pretend to have saved
  // them (#852). `anchor` and `scope` place Rust's sentence inside the section.
  function unsavedShared() {
    const box = q(".db-inspector");
    if (!box) return null;
    for (const c of box.querySelectorAll("[data-cadence]"))
      if (cadenceUnsaved(c))
        return { anchor: `#${CSS.escape(c.querySelector("input").id)}`, scope: `[data-cadence="${CSS.escape(c.dataset.cadence)}"]` };
    for (const m of box.querySelectorAll(".db-machine-block"))
      if (m.unsaved?.()) {
        const scope = `[data-machine="${CSS.escape(m.dataset.machine)}"]`;
        return { anchor: `${scope} [data-machine-apply]`, scope };
      }
    if (box.querySelector("#dashboard-group-label")?.value.trim())
      return { anchor: "#dashboard-group-label", scope: "[data-group-labels]" };
    return null;
  }
  // The billing alerts are shared by every Actions billing tile, Detail and Full
  // view, not this tile (#770): the controls are named nowhere and sit outside
  // any form, so formTile() never reads them and the tile's Apply neither
  // validates nor sends them. Each saves on its own `change` through Rust, which
  // judges every value and refuses in its own words, so nothing here knows a
  // threshold. The inputs are built once and their text is left alone while the
  // saved values are unchanged, so a poll's repaint, or a refusal, never clears
  // what is being typed.
  function fillBillingAlerts(box, s) {
    const g = s?.billingAlerts;
    if (!box || !g) return;
    const disabled = busy || !window.__TAURI__;
    if (!box.childElementCount) {
      // Typing a value is not an edit of the tile, so not a reason to re-ask the preview.
      box.addEventListener("input", (event) => event.stopPropagation());
      const fields = node("div", "db-billing-fields");
      for (const f of g.fields) {
        const field = node("div", "db-field"), label = node("label"), input = node("input");
        input.type = f.kind;
        if (f.step) input.step = f.step;
        input.id = `dashboard-billing-${f.id}`;
        input.dataset.field = f.id;
        input.autocomplete = "off";
        input.spellcheck = false;
        input.setAttribute("form", "dashboard-billing-no-form");
        label.htmlFor = input.id;
        input.addEventListener("change", () => {
          const alerts = {};
          for (const el of box.querySelectorAll("input"))
            alerts[el.dataset.field] = el.type === "number" ? el.valueAsNumber : el.value;
          billingAlertsChange({ alerts }, `#${CSS.escape(input.id)}`);
        });
        field.append(label, input);
        fields.append(field);
      }
      box.append(node("legend"), node("p", "db-muted db-billing-shared"), fields,
        node("p", "db-sub db-billing-help"));
    }
    const saved = JSON.stringify(g.fields.map((f) => [f.id, f.value]));
    for (const f of g.fields) {
      const input = box.querySelector(`input[data-field="${CSS.escape(f.id)}"]`);
      text(input.previousElementSibling, f.label);
      if (box.saved !== saved) input.value = String(f.value);
      input.disabled = disabled;
    }
    box.saved = saved;
    text(box.querySelector("legend"), g.heading);
    text(box.querySelector(".db-billing-shared"), g.shared);
    text(box.querySelector(".db-billing-help"), g.help);
  }
  // A hint, not the validation: Rust trims, refuses blanks and duplicates, in
  // its own words.
  function syncGroupLabelAdd(box) {
    const input = box.querySelector("#dashboard-group-label");
    input.disabled = box.dataset.disabled === "true";
    box.querySelector('[data-action="group-label-add"]').disabled =
      input.disabled || input.value.trim() === "";
  }
  // The machine alert limits and the volume list are shared by every Machines
  // tile, Detail and the Full view, not this tile (#612): nothing here is
  // named, so formTile() never reads it into the draft, and each edit saves on
  // its own click through Rust. Each editor is its own block, repainted only
  // when its own data changes, so saving one machine never discards another's
  // half-typed limits. A render that changes neither the set nor the order of
  // blocks moves no node, so a poll cannot clear what is being typed or take
  // focus from it (#747). When blocks or a volume list do change, a focused
  // limit field, volume checkbox, shared-defaults checkbox, Apply or Reset is
  // focused again in the block with the same `data-machine` key (`keepFocus`),
  // but only if it still exists and is enabled after the change: a removed
  // mount or machine, or a control the rebuild disables, is not. A rebuilt
  // block keeps focus, not unsaved typed text (`machineBlock` rebuilds from
  // the saved value). Busy only disables controls (the buttons, the volume
  // checkboxes and the limit fields); it never rebuilds an input.
  function keepFocus(scope, change) {
    const had = scope.contains(document.activeElement) ? document.activeElement : null;
    const key = had?.closest("[data-machine]")?.dataset.machine;
    change();
    if (!had || document.activeElement === had) return;
    if (had.isConnected) return had.focus({ preventScroll: true });
    // A rebuilt block: find the same control again inside the block with the
    // same `data-machine` key, by the id of a limit field, the mount of a
    // volume checkbox, or the marker of the shared-defaults checkbox, Apply
    // or Reset.
    const block = scope.dataset?.machine === key ? scope
      : scope.querySelector(`[data-machine="${CSS.escape(key)}"]`);
    const selector = had.id ? `#${CSS.escape(had.id)}`
      : had.dataset.mount !== undefined ? `input[data-mount="${CSS.escape(had.dataset.mount)}"]`
      : had.matches(".db-machine-inherit input") ? ".db-machine-inherit input"
      : had.dataset.machineApply !== undefined ? "[data-machine-apply]"
      : had.dataset.machineReset !== undefined ? "[data-machine-reset]"
      : null;
    if (selector) block?.querySelector(selector)?.focus({ preventScroll: true });
  }
  function fillMachineAlerts(box, s) {
    const g = s?.machineAlerts;
    if (!box || !g) return;
    const disabled = busy || !window.__TAURI__;
    if (!box.childElementCount) {
      box.append(node("legend"), node("p", "db-muted db-machine-alerts-shared"),
        node("div", "db-machine-blocks"));
    }
    text(box.querySelector("legend"), g.heading);
    text(box.querySelector(".db-machine-alerts-shared"), g.shared);
    const wanted = [
      { key: "defaults", title: g.defaults.heading, alerts: g.defaults, volumes: null },
      ...(s.rows || []).filter((row) => g.byHost[row.id]).map((row) => ({
        key: row.id, title: row.label, alerts: g.byHost[row.id], volumes: row,
      })),
    ];
    const blocks = box.querySelector(".db-machine-blocks");
    const existing = new Map([...blocks.children].map((el) => [el.dataset.machine, el]));
    const next = wanted.map((entry) => {
      // A block's signature covers only what it renders on its own: the
      // shared defaults ride on every machine's editor, but a machine's
      // limits change only when it saves, or while it follows the defaults
      // (and then they are refreshed in place below). So saving the shared
      // limits never rebuilds, and never reverts, another machine's draft.
      const a = entry.alerts;
      const signature = JSON.stringify([entry.title, a.hostId, a.inherited, a.inherited ? null : a.fields]);
      // The volume list has its own signature: a tick, or a mount a poll adds
      // or removes, repaints the list and never the limits being typed above it.
      const volumeSignature = entry.volumes && volumesSignature(entry.volumes);
      let block = existing.get(entry.key);
      if (block?.signature === signature) {
        block.refreshDefaults(a);
        if (entry.volumes && block.volumeSignature !== volumeSignature) {
          keepFocus(block, () => block.querySelector(".db-machine-volumes")
            .replaceWith(machineVolumes(entry.volumes)));
          block.volumeSignature = volumeSignature;
        }
        return block;
      }
      block = machineBlock(entry);
      block.signature = signature;
      block.volumeSignature = volumeSignature;
      return block;
    });
    // replaceChildren removes and re-inserts a kept block too, and a removed
    // node that held focus hands it to <body>: only call it when the set or
    // the order changed.
    const current = [...blocks.children];
    if (next.length !== current.length || next.some((b, i) => b !== current[i]))
      keepFocus(blocks, () => blocks.replaceChildren(...next));
    for (const control of box.querySelectorAll("button, .db-machine-volume input"))
      control.disabled = disabled;
    for (const input of box.querySelectorAll(".db-machine-fields input"))
      input.disabled = disabled || !!input.closest(".db-machine-block")
        ?.querySelector(".db-machine-inherit input")?.checked;
  }
  function machineBlock({ key, title, alerts: g, volumes }) {
    const block = node("div", "db-machine-block");
    block.dataset.machine = key;
    block.alertDefaults = g.defaults;
    block.append(node("h4", "", title), node("p", "db-sub", g.help));
    const inherit = g.shared ? null : document.createElement("input");
    const inputs = new Map();
    const fields = node("div", "db-machine-fields");
    if (inherit) {
      inherit.type = "checkbox";
      inherit.checked = g.inherited;
      const label = node("label", "db-machine-inherit");
      label.append(inherit, node("span", "", g.useDefaultsLabel));
      block.append(label);
    }
    for (const entry of g.fields) {
      const field = node("div", "db-field"), label = node("label", "", entry.label),
        input = node("input");
      input.type = "number";
      input.min = g.min;
      input.max = g.max;
      input.step = "1";
      input.required = true;
      input.value = String(entry.value);
      input.id = `dashboard-machine-${key}-${entry.id}`;
      // No form owns it: these limits are not the tile's, so they take no
      // part in the tile Apply's validation or in formTile()'s FormData. The
      // block's own reportValidity() gates the limits.
      input.setAttribute("form", "dashboard-limits-no-form");
      label.htmlFor = input.id;
      input.disabled = !!inherit?.checked;
      inputs.set(entry.id, input);
      field.append(label, input);
      fields.append(field);
    }
    // Typing a limit is not an edit of the tile: keep it out of the preview.
    block.addEventListener("input", (event) => event.stopPropagation());
    let draft = Object.fromEntries(g.fields.map((entry) => [entry.id, String(entry.value)]));
    // Called when the shared defaults (or this machine's own saved state)
    // change under a block that is kept in place. A ticked box always shows
    // the current defaults, and a block that follows them forgets the draft it
    // was built with, so unticking prefills the new ones.
    // Whether what is typed differs from what is saved (the tile's Apply
    // refuses to leave it behind, #852). A ticked box shows the defaults, not
    // a value of its own, so only the box itself can differ then.
    block.unsaved = () => {
      if (inherit && inherit.checked !== g.inherited) return true;
      if (inherit?.checked) return false;
      // An emptied field is nothing typed, so clearing an invalid limit lets go.
      return g.fields.some((entry) => {
        const input = inputs.get(entry.id), typed = input.value.trim();
        // Unparseable text reads as "" but is typed, not emptied.
        return input.validity.badInput || (typed !== "" && typed !== String(entry.value));
      });
    };
    block.refreshDefaults = (next) => {
      const before = block.alertDefaults;
      block.alertDefaults = next.defaults;
      if (inherit && !inherit.checked) return;
      // Only a draft entry still equal to the old defaults follows them; one
      // the operator typed is theirs and survives. A block built from a saved
      // override has no prefilled entries: an override that happens to equal a
      // default is still the override, so its draft is left alone.
      if (g.inherited)
        for (const k of Object.keys(next.defaults))
          if (draft[k] === String(before[k])) draft[k] = String(next.defaults[k]);
      if (inherit) for (const [k, input] of inputs) input.value = String(next.defaults[k]);
    };
    inherit?.addEventListener("input", () => {
      if (inherit.checked) draft = Object.fromEntries([...inputs].map(([k, input]) => [k, input.value]));
      for (const [k, input] of inputs) {
        input.value = inherit.checked ? String(block.alertDefaults[k]) : draft[k];
        input.disabled = inherit.checked;
      }
    });
    const save = (thresholds, selector) => machineAlertsChange({ hostId: g.hostId, thresholds }, selector);
    const apply = node("button", "", g.saveLabel);
    apply.type = "button";
    apply.dataset.machineApply = key;
    apply.addEventListener("click", () => {
      if ([...inputs.values()].some((input) => !input.reportValidity())) return;
      save(inherit?.checked ? null : Object.fromEntries([...inputs].map(([k, input]) => [k, input.valueAsNumber])),
        `[data-machine="${CSS.escape(key)}"] [data-machine-apply]`);
    });
    const actions = node("div", "db-form-actions");
    actions.append(apply);
    if (g.shared) {
      const reset = node("button", "", g.resetLabel);
      reset.type = "button";
      reset.dataset.machineReset = "";
      reset.addEventListener("click", () => save(null, "[data-machine-reset]"));
      actions.append(reset);
    }
    block.append(fields, node("p", "db-sub", g.rangeHelp), actions);
    if (volumes) block.append(machineVolumes(volumes));
    return block;
  }
  function volumesSignature(volumes) {
    return JSON.stringify([(volumes.volumes || []).map((v) => v.mount), volumes.hiddenVolumes || []]);
  }
  function machineVolumes(volumes) {
    const mounts = new Set([...(volumes.volumes || []).map((v) => v.mount), ...(volumes.hiddenVolumes || [])]);
    const hidden = new Set(volumes.hiddenVolumes || []);
    const list = node("div", "db-machine-volumes");
    list.append(node("h5", "", L("hiddenVolumes")));
    if (!mounts.size) list.append(node("p", "db-sub", L("hiddenVolumesNone")));
    for (const mount of [...mounts].sort()) {
      const row = node("label", "db-machine-volume"), box = document.createElement("input");
      box.type = "checkbox";
      box.checked = !hidden.has(mount);
      box.dataset.action = "volume-hidden";
      box.dataset.id = volumes.id;
      box.dataset.mount = mount;
      box.dataset.origin = "configure";
      box.addEventListener("change", () => {
        // Rust owns the answer: the list repaints from what it saved.
        box.dataset.hidden = String(!box.checked);
        setVolumeHidden(box).then(() => {
          // A refused save changes no list, so no repaint puts the tick back.
          const now = source("hosts")?.rows.find((r) => r.id === volumes.id)?.hiddenVolumes || [];
          if (box.isConnected) box.checked = !now.includes(mount);
        });
      });
      row.append(box, node("span", "db-machine-mount", mount));
      list.append(row);
    }
    list.append(node("p", "db-sub", L("hiddenVolumesHelp")));
    return list;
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
  // Configure is a fixed side sheet (dashboard.css), sitting under the sticky
  // toolbar. The bar can grow (its actions wrap at a narrow width), so the
  // sheet's top is the bar's measured bottom rather than a constant.
  function pinSheet(box) {
    const bar = q(".db-chrome");
    box.style.setProperty("--sheet-top", `${Math.max(0, Math.round(bar?.getBoundingClientRect().bottom ?? 0))}px`);
  }
  // The sheet docks on the side away from its tile (#886): right by default, left
  // when the tile would sit under a right-docked sheet and sits clear of a
  // left-docked one. Measured once, as the sheet opens, from the rendered boxes
  // (painting; the columns themselves stay Rust's and the grid's), and never
  // recomputed, so a repaint, a scroll or a Width change cannot flip it. A draft
  // has no tile on screen and keeps the right edge, as does a sheet that is
  // full width or a tile that fits clear of neither side.
  function dockSheet(box, tileEl) {
    delete box.dataset.dock;
    if (!tileEl) return;
    const sheet = box.getBoundingClientRect(), tileBox = tileEl.getBoundingClientRect();
    if (!sheet.width || !tileBox.width || sheet.left <= 0) return;
    if (tileBox.right > sheet.left + 0.5 && tileBox.left >= sheet.width) box.dataset.dock = "left";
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
    delete box.dataset.dock;
    box.replaceChildren();
    const head = node("div", "db-inspector-head"),
      copy = node("div");
    copy.append(node("h3"), node("p", "db-sub"));
    head.append(copy, button(L("close"), "close"));
    box.append(head, node("div", "db-inspector-body"));
    if (next.kind === "configure") {
      const t = next.draft || tile(next.id),
        s = source(t.source);
      // The sheet is headed with the tile's own title, so two tiles of one
      // source are told apart; the verb and the source's hint ride underneath.
      text(copy.children[0], t.title);
      text(copy.children[1], `${L(next.draft ? "add" : "configure")} · ${s.hint}`);
      const form = node("form");
      form.id = "dashboardForm";
      const fields = node("div", "db-fields db-every-view");
      const name = node("div", "db-field"),
        label = node("label", "", L("name")),
        input = node("input");
      input.name = "title";
      name.dataset.field = "title";
      input.id = "dashboard-title";
      input.type = "text";
      input.maxLength = 64;
      input.required = true;
      input.value = t.title;
      label.htmlFor = input.id;
      name.append(label, input);
      fields.append(name);
      const scopes = s.scopes.slice();
      if (!scopes.some((c) => c.value === t.scope))
        scopes.push({ value: t.scope, label: L("missingScope") });
      fields.append(selectField("scope", L("scope"), scopes, t.scope));
      if (t.source === "ghWorkflows") {
        const repos = node("fieldset", "db-repo-selection");
        repos.append(node("legend", "", L("selectedRepos")), node("p", "db-sub", L("reposHint")));
        const choices = node("div", "db-repo-choices");
        fillRepoChoices(choices, s, t.selectedRepos);
        repos.append(choices);
        fields.append(repos);
      }
      // The settings every tile of this source shares are built apart and
      // laid out after the tile's own controls and its Apply.
      const shared = node("div", "db-fields db-shared-settings");
      if (t.source === "hosts") {
        const alerts = node("fieldset", "db-machine-alerts");
        alerts.dataset.machineAlerts = "";
        fillMachineAlerts(alerts, s);
        shared.append(alerts);
      }
      if (t.source === "actionsBilling") {
        const billing = node("fieldset", "db-billing-alerts");
        billing.dataset.billingAlerts = "";
        fillBillingAlerts(billing, s);
        shared.append(billing);
      }
      if (t.source === "ghRunners") {
        const groupLabels = node("fieldset", "db-group-labels");
        groupLabels.dataset.groupLabels = "";
        fillGroupLabels(groupLabels, s);
        shared.append(groupLabels);
      }
      for (const c of source(t.source)?.cadences || []) {
        const cadence = node("fieldset", "db-cadence");
        cadence.dataset.cadence = c.id;
        fillCadence(cadence, c);
        shared.append(cadence);
      }
      if (t.source === "containers") {
        const rules = node("fieldset", "db-rules");
        rules.dataset.containerRules = "";
        fillContainerRules(rules, s);
        shared.append(rules);
      }
      // One page per view, named and ordered by Rust (`configure.pages`, the
      // View menu's list behind "This tile"). Every page is in the form, so
      // Apply saves the tile's own settings whichever page is showing.
      const cfg = model.configure || { pages: [], pageFields: {} };
      const pageId = cfg.pages.some((p) => p.id === next.page) ? next.page : cfg.ownPage;
      // A source whose view pages hold two or fewer fields in all (Rust's
      // `singlePageSources`) has no switch: its view fields sit on the tile's page.
      const single = (cfg.singlePageSources || []).includes(t.source);
      const switcher = node("div", "db-view-switch db-config-switch");
      switcher.setAttribute("role", "group");
      switcher.setAttribute("aria-label", cfg.switchLabel);
      if (!single)
        for (const page of cfg.pages) {
          const choose = button(page.label, "configure-page", page.id);
          choose.setAttribute("aria-pressed", String(page.id === pageId));
          switcher.append(choose);
        }
      const pages = node("div", "db-config-pages");
      for (const page of cfg.pages) {
        const body = node("div", "db-fields db-config-page");
        body.dataset.page = page.id;
        body.hidden = !single && page.id !== pageId;
        if (single && page.id !== cfg.ownPage) body.append(node("p", "db-config-subhead", page.label));
        if (page.id === cfg.ownPage) {
          const bp = activeBreakpointInfo();
          body.append(
            selectField("presentation", L("presentation"), ["summary", "detailed"].map((v) => ({ value: v, label: L(v) })), t.presentation),
            selectField("width", `${L("width")} (${bp.label})`, TILE_WIDTHS.map((v) => ({ value: v, label: L(v) })), tileWidthFor(t, bp.id)),
            selectField("rowSpan", L("rowSpan"), [{ value: "1", label: L("rowSpan1") }, { value: "2", label: L("rowSpan2") }], String(t.rowSpan || 1)),
          );
          const placement = selectField("position", L("position"), [], "");
          body.append(placement);
          if (["ghWorkflows", "ghRunners"].includes(t.source))
            body.append(selectField("rowLimit", L("rowLimit"), ["auto", "5", "10", "20", "50", "all"].map(value => ({value, label:L(value) || value})), t.rowLimit || "auto"));
          if (t.source === "hosts")
            body.append(selectField("showDisk", L("showDisk"), [{value:"true", label:L("diskShown")}, {value:"false", label:L("diskHidden")}], String(t.showDisk !== false)));
          if (t.source === "ghRunners")
            body.append(selectField("runnerView", L("runnerView"), ["list", "grouped"].map(value => ({value, label:L(value)})), t.runnerView));
          // On this page, not one view's: the tile and its Full view both use it.
          if (cfg.repoLayout?.sources?.includes(t.source))
            body.append(configField("repoLayout", cfg.repoLayout, t));
        } else {
          for (const f of cfg.pageFields[page.id] || []) {
            if (f.sources && !f.sources.includes(t.source)) continue;
            body.append(configField(f.field, cfg[f.field], t));
          }
        }
        pages.append(body);
      }
      const every = node("div", "db-every-view-group");
      every.append(node("p", "db-sub", cfg.everyViewHeading), fields);
      const pagesBox = node("div", "db-config-pagesbox");
      pagesBox.append(...(single ? [] : [switcher]), node("p", "db-sub", cfg.applyNote), pages);
      const actions = node("div", "db-form-actions");
      actions.append(
        button(L(next.draft ? "add" : "apply"), "apply", null, "db-primary"),
        button(L("manage"), "manage", t.source),
        node("span", "db-muted", L("scopeNote")),
      );
      if (!next.draft) actions.insertBefore(button(L("duplicate"), "duplicate", t.id), actions.children[1]);
      form.append(every, pagesBox, actions);
      // Order of the sheet: the tile's own settings, Apply and Remove tile, the
      // placement and tile previews (they answer the fields above), and last
      // what every tile of the source shares.
      const sheetBody = box.querySelector(".db-inspector-body");
      sheetBody.append(form);
      if (!next.draft) {
        const removal = node("div", "db-removal");
        removal.append(button(L("remove"), "remove", t.id, "db-remove"), node("p", "db-sub", L("removeNote")));
        sheetBody.append(removal);
      }
      updatePlacementChoices(next.position || (next.draft ? "end" : "current"));
      const placementPreview = node("section", "db-placement-preview");
      placementPreview.setAttribute("aria-label", L("placementPreview"));
      placementPreview.append(
        node("h3", "", L("placementPreview")),
        node("p", "db-sub", L("placementHint")),
        node("ol", "db-placement-grid"),
        node("p", "db-placement-error"),
      );
      placementPreview.querySelector(".db-placement-error").setAttribute("role", "status");
      box.querySelector(".db-inspector-body").append(placementPreview);
      const preview = node("section", "db-preview");
      preview.setAttribute("aria-label", L("tilePreview"));
      preview.append(node("h3", "", L("tilePreview")), node("p", "db-sub", next.draft ? L("previewHint") : s.title), node("div", "db-preview-grid"));
      box.querySelector(".db-inspector-body").append(preview);
      if (shared.children.length) {
        const group = node("section", "db-shared-group");
        group.append(node("h3", "db-sub", cfg.sharedHeading.replace("{source}", () => s.title)), shared);
        sheetBody.append(group);
      }
      form.addEventListener("input", schedulePreview);
      schedulePreview();
      // What the form holds as opened, to tell an edit from an untouched one.
      active.baseline = formSnapshot(form);
      // The sheet is fixed, so focusing must not scroll the page; the tile
      // being configured comes into view only if it is not already.
      pinSheet(box);
      dockSheet(box, next.draft ? null : tiles.get(t.id));
      // Edit from a Full view opens on that view's own field when there is no
      // page to switch to.
      const target = single && next.page && next.page !== cfg.ownPage
        ? q(`.db-config-page[data-page="${CSS.escape(next.page)}"]`)?.querySelector("input:not(:disabled), select:not(:disabled)")
        : null;
      (target || input).focus({ preventScroll: !target });
      if (!next.draft) tiles.get(t.id)?.scrollIntoView({ block: "nearest" });
      // Opened from Settings' cadence index: that cadence's input, focused in
      // code (WebKit does not focus a clicked button) and scrolled into view,
      // since it sits far down the sheet.
      const cadence = next.cadence && q(`#dashboard-cadence-${CSS.escape(next.cadence)}`);
      if (cadence) {
        cadence.focus({ preventScroll: true });
        cadence.scrollIntoView({ block: "center" });
      }
    } else if (next.kind === "catalog") {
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
    card.dataset.options = JSON.stringify([t.rowLimit, t.runnerView, t.selectedRepos, t.showDisk]);
    const head = node("header", "db-tile-head");
    head.append(tileHeading(t, heading, false));
    const content = node("div", "db-tile-content");
    content.tabIndex = 0;
    content.setAttribute("role", "region");
    content.setAttribute("aria-label", t.title);
    const rows = node("div", "db-tile-rows");
    const byOwner = t.ownerGroups?.length && t.rows.length;
    if (t.sortColumns?.length && t.rows.length && !byOwner) rows.append(repoHeader(t, false));
    if (!t.rows.length) rows.append(node("p", "db-sub", t.empty));
    if (byOwner) paintOwners(rows, t, false);
    else if (t.costCard) paintCostCard(rows, t, false);
    else for (const row of t.rows) rows.append(makeRow(row, t, t.presentation === "detailed", false));
    if (t.moreCount) rows.append(node("p", "db-sub", t.moreLabel));
    content.append(rows);
    card.append(head, content);
    card.append(node("footer", "db-tile-footer", t.footer));
    return card;
  }
  // The per-tile view settings the form holds. A setting that does not apply to
  // this source has no field, so the tile keeps its own value.
  function viewSettings(fields) {
    const out = {};
    for (const name of ["coreRowSpan", "rowGapPx"]) {
      const value = fields.get(name);
      if (value !== null && value !== "") out[name] = Number(value);
    }
    for (const name of ["hostOverflow", "detailView", "runnerFullView", "repoLayout"]) {
      const value = fields.get(name);
      if (value !== null) out[name] = value;
    }
    return out;
  }
  // Every named control of the tile's form, Position included, which formTile()
  // does not carry. The shared controls sit outside the form on purpose.
  function formSnapshot(form) {
    return JSON.stringify([...new FormData(form)].map(([k, v]) => [k, String(v)]));
  }
  // The open Configure holds an edit of the tile that no Apply has saved.
  function configureUnapplied() {
    const form = q("#dashboardForm");
    return !busy && active?.kind === "configure" && !!form && active.baseline != null &&
      formSnapshot(form) !== active.baseline;
  }
  // Leaving an edited Configure by a user action asks first, inside the
  // inspector. `via` is the control that was pressed; it is kept as a detached
  // copy and pressed again once the operator has chosen.
  const GUARDED_EXITS = new Set(["close", "edit", "configure", "add", "duplicate", "preset",
    "catalog", "hidden", "attention", "attentionAll",
    // Everything else that replaces the sheet or closes it through save():
    // the edit strip's buttons, Undo, and the openers that stay clickable in
    // edit mode. The strip's drag handle cannot replay a drop, so its drop is
    // refused while a Configure is edited (pointerup), as `sort` is.
    "earlier", "later", "width", "hide", "undo", "row", "runner-group", "details",
    // Settings' cadence index opening a Configure over this one.
    "cadence-open"]);
  // A press that leaves the sheet: not a link-out, and not a view menu item
  // that opens nothing.
  function leavesConfigure(b, action) {
    if (action === "row" && source(b.dataset.source)?.rows.find((r) => r.id === b.dataset.id)?.approvalUrl) return false;
    return GUARDED_EXITS.has(action) || action.startsWith("view-");
  }
  function askDiscard(via) {
    const box = q(".db-inspector");
    box.querySelector(".db-discard")?.remove();
    const t = active.draft || tile(active.id);
    const prompt = node("div", "db-discard"), message = node("p", "", L("discardPrompt").replace("{title}", () => t.title)),
      actions = node("div", "db-form-actions"), apply = button(L(active.draft ? "add" : "apply"), "discard-apply", null, "db-primary");
    message.id = "dashboard-discard-message";
    prompt.setAttribute("role", "alertdialog");
    prompt.setAttribute("aria-labelledby", message.id);
    prompt.exit = via.cloneNode(false);
    // The copy is detached: keep what the handlers read from its tile.
    const owner = via.closest("[data-tile]")?.dataset.tile;
    if (owner) prompt.exit.dataset.fromTile = owner;
    // Undo has no Apply: saving the edit would push the layout Undo is about
    // to pop, and the replayed Undo would revert the very edit just applied.
    const undoing = via.dataset.action === "undo", discard = button(L("discard"), "discard-confirm");
    actions.append(...(undoing ? [discard] : [apply, discard]));
    prompt.append(message, actions);
    box.querySelector(".db-inspector-head").after(prompt);
    (undoing ? discard : apply).focus({ preventScroll: true });
    // The sheet scrolls on its own; the question must not sit above its fold.
    prompt.scrollIntoView({ block: "nearest" });
    if (via.closest(".db-view-menu")) closeViewMenu();
  }
  function dismissDiscard() {
    const prompt = q(".db-discard");
    if (!prompt) return false;
    prompt.remove();
    q("#dashboard-title")?.focus({ preventScroll: true });
    return true;
  }
  function formTile() {
    const form = q("#dashboardForm");
    if (!form || active?.kind !== "configure") return null;
    const original = active.draft || tile(active.id);
    if (!original) return null;
    const fields = new FormData(form);
    const bp = activeBreakpointInfo();
    const updated = { ...original, title: String(fields.get("title")).trim(), scope: fields.get("scope"), presentation: fields.get("presentation"),
      rowSpan: Number(fields.get("rowSpan") || original.rowSpan || 1),
      rowLimit: fields.get("rowLimit") || original.rowLimit || "auto",
      runnerView: fields.get("runnerView") || original.runnerView,
      showDisk: original.source === "hosts" ? fields.get("showDisk") !== "false" : true,
      ...viewSettings(fields),
      selectedRepos: original.source === "ghWorkflows" ? fields.getAll("selectedRepos") : (original.selectedRepos || []),
    };
    if (original.widths) updated.widths = { ...original.widths };
    setTileWidthFor(updated, bp.id, fields.get("width"));
    return updated;
  }
  function updatePlacementChoices(selected = q("#dashboard-position")?.value) {
    const select = q("#dashboard-position");
    if (!select) return;
    const choices = active.draft ? [] : [{ value: "current", label: L("positionCurrent") }];
    choices.push({ value: "start", label: L("positionStart") }, { value: "end", label: L("positionEnd") });
    for (const t of model.layout.tiles.filter(t => !t.hidden && t.id !== active.id))
      choices.push({ value: `after:${t.id}`, label: L("positionAfter").replace("{title}", () => t.title) });
    if (!choices.some(choice => choice.value === selected))
      choices.push({ value: selected, label: L("positionMissing") });
    // Polls must not disturb a native picker while it is open.
    const signature = JSON.stringify(choices);
    if (select.dataset.choices === signature) return;
    select.dataset.choices = signature;
    select.replaceChildren(...choices.map(choice => {
      const option = node("option", "", choice.label);
      option.value = choice.value;
      option.selected = choice.value === selected;
      return option;
    }));
  }
  function placedLayout(draft) {
    return positioned(copyLayout(), draft, q("#dashboard-position").value);
  }
  // `layout` with tile `t` at `position`: "current", "start", "end", or
  // "after:<id>" for a tile still on the dashboard.
  function positioned(layout, t, position) {
    const original = layout.tiles.findIndex((x) => x.id === t.id);
    if (position === "current" && original >= 0) {
      layout.tiles[original] = t;
      return layout;
    }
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
  function paintPlacement() {
    const grid = q(".db-placement-grid"), draft = formTile();
    if (!grid || !draft) return;
    const select = q("#dashboard-position"), error = q(".db-placement-error");
    try {
      const proposed = placedLayout(draft);
      select.setCustomValidity("");
      error.textContent = "";
      const bp = activeBreakpointInfo();
      grid.replaceChildren(...proposed.tiles.filter(t => !t.hidden).map(t => {
        const item = node("li", "db-placement-tile");
        const w = tileWidthFor(t, bp.id);
        item.dataset.placementTile = t.id;
        item.dataset.width = w;
        item.dataset.rowSpan = String(t.rowSpan || 1);
        if (t.id === draft.id) item.setAttribute("aria-current", "true");
        const spanText = Number(t.rowSpan) === 2 ? `${L(w)} · ${L("rowSpan2")}` : L(w);
        item.append(node("strong", "db-placement-title", t.title || source(t.source).title), node("span", "db-sub", spanText));
        return item;
      }));
    } catch (e) {
      grid.replaceChildren();
      error.textContent = e.message;
      select.setCustomValidity(e.message);
    }
  }
  // The preview sits above the shared group and fills after the sheet opens, so
  // it pushes a cadence input opened from Settings down the sheet. WebKit has
  // no scroll anchoring to hold it; put it back if it still has focus.
  function keepCadenceInView() {
    const input = active?.kind === "configure" && active.cadence &&
      q(`#dashboard-cadence-${CSS.escape(active.cadence)}`);
    if (input && document.activeElement === input) input.scrollIntoView({ block: "nearest" });
  }
  function schedulePreview() {
    paintPlacement();
    clearTimeout(previewTimer);
    const version = ++previewVersion;
    const target = q(".db-preview-grid");
    if (!target) return;
    if (!target.childElementCount) target.append(node("p", "db-sub", L("previewLoading")));
    target.setAttribute("aria-busy", "true");
    previewTimer = setTimeout(async () => {
      const draft = formTile();
      if (!draft) return;
      try {
        const next = await callRust("dashboard_preview", { tile: { ...draft, title: draft.title || source(draft.source).title }, width: layoutWidth() });
        if (version !== previewVersion || !target.isConnected) return;
        if (!next || !Array.isArray(next.rows)) throw new Error();
        target.replaceChildren(previewCard(next));
      } catch {
        if (version === previewVersion && target.isConnected) target.replaceChildren(node("p", "db-sub", L("previewFailed")));
      } finally {
        if (version === previewVersion) {
          target.removeAttribute("aria-busy");
          keepCadenceInView();
        }
      }
    }, 150);
  }
  function selectedRows(s) {
    if (active.row) return s.rows.filter((r) => r.id === active.row);
    if (active.group) return s.rows.filter((r) => r.groupId === active.group.id);
    const t = active.tile && tile(active.tile);
    if (!t) return s.rows;
    return s.rows.filter(r => !t.selectedRepos?.length || t.selectedRepos.includes(r.id)).filter(
      (r) =>
        t.scope === "all" ||
        (t.scope === "attention" && r.attention) ||
        t.scope === `item:${r.id}` ||
        r.scopes.includes(t.scope),
    );
  }
  // The Detail's own Table/List: its tile's `detailView`. A Detail with no tile
  // behind it (a source in trouble, shown by the trouble panel) shows a table.
  function detailOwner(inspector) {
    return inspector.tile ?? inspector.fromTile ?? null;
  }
  function detailViewOf(inspector) {
    const owner = detailOwner(inspector);
    return (owner && tile(owner)?.detailView) || "table";
  }
  function fillDetails() {
    const box = q(".db-inspector"),
      s = source(active.source);
    if (!s) return;
    const rows = selectedRows(s);
    const view = detailViewOf(active);
    box.dataset.detailView = view;
    for (const control of box.querySelectorAll('[data-action="detail-view"]')) {
      control.setAttribute("aria-pressed", String(control.dataset.id === view));
      control.disabled = busy;
    }
    const selected = active.tile && model.tiles.find(t => t.id === active.tile);
    const group = active.group && s.groups?.find(g => g.id === active.group.id);
    const title = active.group ? group?.label || active.group.label : active.row ? rows[0]?.label || s.title : s.title;
    // A split group says what put its runners there; a plain one has no match.
    const subtitle = active.group ? [group?.value, group?.detail, group?.match].filter(Boolean).join(" · ") : s.trailing || "";
    const empty = (active.group ? s.message || s.emptyGroupMessage : selected?.empty || s.message) || L("missingReading");
    const signature = JSON.stringify([view, rows, s.detailColumns, s.warnings, s.message, title, subtitle, empty]);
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
    const previousTable = body.querySelector('.db-table-scroll');
    const focusTable = focused === previousTable && !!previousTable;
    if (previousTable) active.tableScroll = previousTable.scrollLeft;
    body.tabIndex = 0;
    body.setAttribute("role", "region");
    body.setAttribute("aria-label", s.title);
    const notes = warnings(s.warnings);
    notes.hidden = !s.warnings?.length;
    body.replaceChildren(notes);
    if (s.message && rows.length) body.append(node("p", "db-detail-copy", s.message));
    active.expanded ||= new Set(active.row ? [active.row] : []);
    body.dataset.detailState = JSON.stringify([view, [...active.expanded]]);
    const list = view === "table" ? detailTable(rows, s) : node("div", "db-detail-grid");
    let listOwner = null;
    for (const row of view === "list" ? rows : []) {
      // Repos: each owner's repos under its name, in Rust's owner order.
      if (row.owner && row.owner !== listOwner) {
        listOwner = row.owner;
        list.append(node("h4", "db-detail-owner", row.owner));
      }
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
    if (!rows.length)
      list.append(node("p", "db-muted", empty));
    body.append(list);
    if (view === "table") list.scrollLeft = active.tableScroll || 0;
    if (focusRow) {
      const candidates = [...list.querySelectorAll(`[data-resource="${CSS.escape(focusRow)}"]`)];
      const selector = focusAction ? `[data-action="${CSS.escape(focusAction)}"]${focusMetric ? `[data-metric="${CSS.escape(focusMetric)}"]` : ""}` : 'summary, [data-action="detail-toggle"]';
      const target = candidates.map(row => row.querySelector(selector)).find(Boolean);
      (target || box.querySelector('[data-action="close"]')).focus({preventScroll:true});
    } else if (focusTable) list.focus({preventScroll:true});
  }
  function detailTable(rows, s) {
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
        const heading = node("tr", "db-detail-owner-row"), cell = node("th", "db-detail-owner", row.owner);
        cell.colSpan = columns.length;
        cell.scope = "colgroup";
        heading.append(cell);
        body.append(heading);
      }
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
    clearTimeout(previewTimer);
    previewVersion++;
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
  async function saveNow(change, { message, name = null, undo = false, keep = false, quiet = false, retry = false } = {}) {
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
      setModel(saved);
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
  const wholeTile = (change, name) => enqueue(null, () => saveNow(change, { name, keep: true, quiet: true }));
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
  function duplicateTile(id) {
    const original = tile(id);
    // A hidden tile is nobody's neighbour, so its copy goes last.
    return addTile({ ...original, title: (original.title + L("duplicateSuffix")).slice(0, 64) },
      original.hidden ? "end" : `after:${id}`);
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
  // Shares setVolumeHidden's guard: a poll already in flight carries the list
  // from before this save, so it is discarded whatever its timing. The tile
  // draft is left as it is — the list is not the tile's — and the preview is
  // asked again, because a regrouping changes what the tile would show.
  // `fallback` names where focus goes when `selector` is gone or disabled —
  // a label moved to an end disables the arrow that moved it.
  function groupLabelChange(command, args, selector, fallback = null) {
    return sharedListChange(command, args, selector, fallback,
      { scope: "[data-group-labels]", failed: "groupLabelsFailed", home: "#dashboard-group-label" });
  }
  // The container rules save the same way (#613).
  function containerRuleChange(command, args, selector, fallback = null) {
    return sharedListChange(command, args, selector, fallback,
      { scope: "[data-container-rules]", failed: "containerRulesFailed", home: '[data-action="container-rule-add"]' });
  }
  // The billing alerts save the same way (#770).
  function billingAlertsChange(args, selector) {
    return sharedListChange("actions_billing_save_alerts", args, selector, null,
      { scope: "[data-billing-alerts]", failed: "billingAlertsFailed", home: selector });
  }
  // The poll cadence saves the same way (#614).
  function cadenceChange(command, args, selector) {
    return sharedListChange(command, args, selector, null,
      { scope: "[data-cadence]", failed: "cadenceFailed", home: selector });
  }
  // Machine limits save the same way: new limits change the colours the tile
  // would show, so the preview is asked again.
  function machineAlertsChange(args, selector) {
    return sharedListChange("machine_save_alerts", args, selector, null,
      { scope: "[data-machine-alerts]", failed: "machineAlertsFailed", home: null, within: null });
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
  async function sharedListChange(command, args, selector, fallback, { scope, failed, home, within = scope }) {
    if (!window.__TAURI__) return false;
    const inspector = active,
      restoreFocus = !!document.activeElement?.closest(scope);
    const { ok, error } = await sharedChange(null, command, args, failed);
    if (active === inspector) {
      if (ok) schedulePreview();
      else if (mode === "overview") status(error, true, selector, within ?? undefined);
      if (restoreFocus && document.activeElement === document.body)
        [selector, fallback, home]
          .map((s) => s && q(`${s}:not(:disabled)`))
          .find(Boolean)?.focus({ preventScroll: true });
    }
    return ok;
  }
  // Shows one page of the open Configure and marks its button pressed.
  function showConfigurePage(id) {
    // A single-page source has no switch: every field is already showing.
    if (active?.kind !== "configure" || !q(".db-config-switch")?.children.length) return;
    active.page = id;
    for (const choose of q(".db-config-switch")?.children || [])
      choose.setAttribute("aria-pressed", String(choose.dataset.id === id));
    for (const page of q(".db-config-pages")?.children || []) page.hidden = page.dataset.page !== id;
  }
  function copyLayout() {
    return structuredClone(model.layout);
  }
  // Resolves true when the tile was saved.
  async function apply() {
    const form = q("#dashboardForm");
    if (!form || busy) return false;
    // Every Configure page is in the form, the others hidden. A hidden control
    // cannot show its bubble, so the page that owns the first invalid one is
    // shown before the check reports.
    const invalid = form.querySelector(":invalid");
    const invalidPage = invalid?.closest(".db-config-page")?.dataset.page;
    if (invalidPage) showConfigurePage(invalidPage);
    if (!form.reportValidity()) return false;
    const draft = formTile();
    if (!draft) {
      status(L("missingScope"), true);
      return false;
    }
    // A typed shared value is not the tile's: saving the tile would close the
    // Configure over it without a word.
    const unsaved = unsavedShared();
    if (unsaved) {
      status(L("unappliedShared"), true, unsaved.anchor, unsaved.scope);
      q(unsaved.anchor)?.focus({ preventScroll: true });
      // The sheet scrolls on its own: bring the sentence into view in it.
      feedbackNotice?.scrollIntoView({ block: "nearest" });
      return false;
    }
    const position = q("#dashboard-position").value;
    const name = active.draft ? undoWords("undoAdded", draft.id) : null;
    // save() closes the inspector, so what it remembers is read first.
    const fromFull = active?.kind === "configure" ? active.fromFull : null;
    if (await save((layout) => positioned(layout, draft, position), { name })) {
      if (fromFull) {
        // Back on the Full view Edit came from, which has no edit mode.
        editing = fromFull.editing;
        await tileFull(draft.id);
        // tileFull starts like any action, by clearing the status.
        status(L("saved"));
        return true;
      }
      const savedTile = tiles.get(draft.id);
      savedTile?.scrollIntoView({ block: "nearest" });
      savedTile?.querySelector('[data-action="configure"]')?.focus({ preventScroll: true });
      return true;
    }
    return false;
  }
  function add(id, duplicate = false) {
    const original = duplicate ? tile(id) : null,
      s = source(original?.source || id);
    const newTile = original
      ? {
          ...original,
          id: crypto.randomUUID(),
          title: (original.title + L("duplicateSuffix")).slice(0, 64),
          hidden: false,
        }
      : { ...s.defaultTile, id: crypto.randomUUID() };
    openInspector({ kind: "configure", id: newTile.id, draft: newTile, position: original ? `after:${original.id}` : "end" });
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
    if (!b || (!event.discarded && !root.contains(b) && !appChrome?.contains(b))) return;
    const action = b.dataset.action,
      id = b.dataset.id;
    if (!event.discarded && leavesConfigure(b, action) && configureUnapplied()) {
      askDiscard(b);
      return;
    }
    if (action === "discard-apply" || action === "discard-confirm") {
      const exit = b.closest(".db-discard")?.exit;
      if (!exit) return;
      // Apply saves and closes the Configure; only a saved tile moves on.
      if (action === "discard-apply" && !(await apply())) return;
      await handleAction({ target: exit, discarded: true });
      return;
    }
    if (action === "settings") {
      // settings.js opens Settings from this button.
      return;
    }
    if (action === "cadence-open") {
      // The replay of Settings' cadence link, once an edited Configure is
      // discarded or applied.
      await openCadenceNow(id, b.dataset.cadence);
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
      // The body has no height of its own (no 100vh, no overflow), so its box
      // is exactly the tiles plus the same padding as the sides.
      // scrollHeight would never shrink below the viewport. Rust moves the
      // window by the gap between the two, so the title bar never has to be
      // known here.
      try {
        await callRust("window_fit_height", {
          contentHeight: Math.ceil(document.body.getBoundingClientRect().height),
          viewportHeight: document.documentElement.clientHeight,
        });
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
      const draft = formTile();
      const sourceId = b.dataset.source || draft?.source || id;
      const scope = b.dataset.scope || draft?.scope || (active?.row ? `item:${active.row}` : (active?.tile && tile(active.tile)?.scope)) || "all";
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
    if (action === "cadence-apply" || action === "cadence-reset") {
      const box = b.closest("[data-cadence]");
      if (!box) return;
      const panel = box.dataset.cadence, selector = `[data-cadence="${panel}"] [data-action="${action}"]`;
      if (action === "cadence-reset") {
        await cadenceChange("panel_interval_clear", { panel }, selector);
      } else {
        // The typed text goes to Rust as typed: Rust reads the duration and says
        // why it cannot (#860), so nothing here parses, trims or defaults it.
        const saved = await cadenceChange("panel_interval_save", { panel, text: box.querySelector("input").value }, selector);
        // A save that stored the same seconds in another spelling ("2m" for
        // "2 minutes") leaves Rust's words unchanged, so the box is told to take
        // them back: the typed alias is not left holding the tile's Apply. A
        // refusal skips this, so what was typed stays.
        if (saved && box.isConnected) {
          const c = model.sources.flatMap((s) => s.cadences || []).find((x) => x.id === panel);
          box.saved = null;
          fillCadence(box, c);
        }
      }
      return;
    }
    if (action === "container-rule-add") {
      await containerRuleChange("container_rule_add", {}, '[data-action="container-rule-add"]',
        "[data-container-rule]:last-of-type [data-field=\"pattern\"]");
      return;
    }
    if (action === "container-rule-move") {
      // The rule's index changes by one, so focus follows it: the same arrow
      // in its new row, or the other arrow when the move landed on an end.
      const up = b.dataset.direction === "up",
        moved = `[data-container-rules] [data-container-rule="${Number(b.dataset.index) + (up ? -1 : 1)}"] [data-action="container-rule-move"]`;
      await containerRuleChange("container_rule_move", { index: Number(b.dataset.index), up },
        `${moved}[data-direction="${b.dataset.direction}"]`, `${moved}[data-direction="${up ? "down" : "up"}"]`);
      return;
    }
    if ((action === "container-rule-remove" || action === "group-label-remove") && b.dataset.armed === "false") {
      // The first press only asks; the second (still focused) sends.
      setRemoveArmed(b, true);
      return;
    }
    if (action === "container-rule-remove" || action === "group-label-remove") armedRemove = null;
    if (action === "container-rule-remove") {
      await containerRuleChange("container_rule_remove", { index: Number(b.dataset.index) },
        '[data-action="container-rule-add"]');
      return;
    }
    if (action === "group-label-add") {
      // The field clears before the round trip and gets the text back only
      // if the save fails.
      const input = q("#dashboard-group-label"), label = input.value;
      input.value = "";
      const saved = await groupLabelChange("runner_group_label_add", { label }, "#dashboard-group-label");
      if (!saved && input.isConnected && !input.value) {
        input.value = label;
        syncGroupLabelAdd(input.closest("[data-group-labels]"));
      }
      return;
    }
    if (action.startsWith("group-label-")) {
      const label = b.dataset.label,
        selector = `[data-group-labels] [data-action="${action}"][data-label="${CSS.escape(label)}"]` +
          (b.dataset.direction ? `[data-direction="${b.dataset.direction}"]` : "");
      if (action === "group-label-seen")
        await groupLabelChange("runner_group_label_add", { label }, selector);
      if (action === "group-label-remove")
        await groupLabelChange("runner_group_label_remove", { label }, selector);
      if (action === "group-label-move")
        await groupLabelChange("runner_group_label_move", { label, up: b.dataset.direction === "up" }, selector,
          `[data-group-labels] [data-group-label="${CSS.escape(label)}"] button`);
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
      const change = (layout) => { layout.tiles.find((t) => t.id === owner).detailView = id; };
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
    if (action === "sort") {
      if (active?.kind === "configure") return;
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
        // Edit in a tile's Full view opens that tile's Configure on its Full
        // view page; the tile and its Configure live on the overview.
        const opened = fullTile?.id, wasEditing = editing;
        await showOverview();
        editing = true;
        if (opened && tile(opened)) {
          render(true);
          // Remembered so Apply can go back: the Full view this Configure
          // was opened from, and the editing state to put back with it.
          openInspector({ kind: "configure", id: opened, page: model.configure?.editFromFullPage, fromFull: { editing: wasEditing } });
          return;
        }
      }
      else editing = !editing;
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
      if (preset) {
        const draft = { ...preset.tile, id: crypto.randomUUID() };
        openInspector({ kind: "configure", id: draft.id, draft, position: "end" });
      }
      return;
    }
    if (action === "configure-page") {
      showConfigurePage(id);
      return;
    }
    if (action === "configure") {
      configureTile(id);
      return;
    }
    if (action === "overview") {
      await showOverview();
      return;
    }
    if (action === "apply") {
      await apply();
      return;
    }
    if (action === "add" && active?.kind === "trouble") {
      // The trouble panel's Add tile: a draft is only editable in edit mode.
      editing = true;
      render(true);
    }
    if (action === "add" || action === "duplicate") {
      await add(id, action === "duplicate");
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
  root.addEventListener("submit", (e) => {
    if (e.target.id === "dashboardForm") {
      // WebKit can submit implicitly when Return commits a native picker.
      // Saving is an explicit Add/Apply button action, including keyboard use.
      e.preventDefault();
    }
  });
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
  // WebKit clears focus on a mousedown over a button, even the one holding it,
  // which would disarm the armed button before its click lands. Refusing the
  // default keeps focus there; only an armed button, so the first press is as
  // before (#854).
  root.addEventListener("mousedown", (e) => {
    const b = e.target?.closest?.("[data-remove-key]");
    if (b?.dataset.armed === "true") e.preventDefault();
  });
  // Focus leaving an armed Delete / Remove puts its first wording back (#854).
  root.addEventListener("focusout", (e) => {
    const b = e.target;
    if (repainting || b?.dataset?.armed !== "true") return;
    if (armedRemove === b.dataset.removeKey) armedRemove = null;
    if (b.isConnected) setRemoveArmed(b, false);
  });
  root.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || !active) return;
    // Escape on the discard question keeps the edit.
    if (dismissDiscard()) return;
    if (configureUnapplied()) {
      askDiscard(button("", "close"));
      return;
    }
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
    // save() closes the sheet, so an edited Configure refuses the drop, as sort does.
    if (!from || !to || from === to || !editing || busy || configureUnapplied()) return;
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
      refresh(true).then(() => {
        const draft = formTile();
        if (!draft) return;
        const select = q("#dashboard-scope"), s = source(draft.source);
        const choices = s.scopes.slice();
        if (!choices.some(c => c.value === draft.scope)) choices.push({value:draft.scope, label:L("missingScope")});
        select.replaceChildren(...choices.map(c => {
          const option = node("option", "", c.label);
          option.value = c.value;
          option.selected = c.value === draft.scope;
          return option;
        }));
        schedulePreview();
      });
    }
  });
  window.soladorDashboard = {
    // Settings' read-only cadence index opens a tile's Configure through these.
    canConfigure,
    openCadence,
    // The open GitHub Runners tile's Full view Table/List, and the shortcut that
    // writes the same per-tile value Configure's Full view page does.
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
