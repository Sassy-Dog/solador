// The Settings surface. Same discipline as the cockpit: every string here
// arrives from Rust (`app/src-tauri/src/settings.rs`) and this file does
// layout, wiring, and nothing else. A label typed into this file is a label
// that can drift from the original app without a test noticing.
//
// Nothing below uses `innerHTML`: the whole surface is built with
// createElement + textContent, so host names, mount paths and repo slugs (all
// of which come from a remote agent or from user input) reach the DOM as text
// and cannot reach it as markup. That is stronger than escaping, and it is why
// `esc()` appears nowhere in this file.
//
// It also adds no ACL surface. Every command it calls is app-defined, which
// Tauri's ACL permits without a grant. Settings does not use the repository
// Actions URL permission granted to the cockpit's opener plugin.
//
// Wrapped in an IIFE, and that is not decoration: classic scripts share one
// global scope, so a top-level `function render()` here would silently REPLACE
// app.js's `render()` and every host card would stop painting. (It did.) The
// only names crossing the boundary are the three app.js exposes -- `callRust`,
// `settingsOpen`, `refreshCockpit` -- plus the one test hook at the bottom.
(function () {

const S = {
  /** The last `settings_view` payload. Null until Settings is first opened. */
  view: null,
  /** Finders for where focus lands after the next render (`focusAfter`). */
  landFocus: null,
  /** The page on screen, by the id Rust's list gives it (`view.nav`): an app
   *  page, `sources`, `add-source`, or `source:` and a row's id. Set by
   *  `showPage`, and by the two mutations that add or remove a source. */
  page: "sources",
  /** The source being edited, or null on a page that edits none. */
  editor: null,
  route: null,
  /** What was asked of `settings_view` for `route`, so it can be asked again. */
  routeAsk: null,
  /** A source's draft (`startWalk`): its steps while it is being added, its
   *  page's fields and ticks after (`form`). Everything the operator chose so
   *  far lives here and nowhere else until Finish or Save, so leaving has
   *  nothing to undo. Dropped with the editor; the key, if one was typed, goes
   *  with it. */
  walk: null,
  /** Slugs of the watched repos whose Configure is open (#862). Held here, not
   *  in the DOM, because every save re-renders the card and the disclosure is
   *  built fresh; keyed by slug. Two things close an entry: `apply()` drops any
   *  slug the new payload no longer lists anywhere (deleted or untracked), and
   *  the account picker drops its own, because a re-homed repo is still listed
   *  (on another account or unattributed) and a payload-wide prune cannot see
   *  it leave. Cleared wherever `search` is. */
  openRepos: new Set(),
  status: "",
  /** Why Rust refused what a field on this page asked for, by the field's or
   *  the host's id, shown beside it (`mutate`). */
  refused: {},
  /** A replacement token being typed on a host's page, or null while its field
   *  is shut. Held here because no render carries a password field. Dropped by
   *  Save and by leaving. */
  hostToken: null,
  /** Host id -> its last Test result line. Survives a re-render. */
  tests: new Map(),
  /** The last `settings_probe_status_vendor` answer, or `null` before anything
   *  has been probed. Held here like `tests` is: which host you last probed is
   *  a *view* state, not something the store remembers.
   *
   *  Rust's shape, unchanged — `{baseUrl, components, reason}`, where
   *  `components` is a non-empty list or `null` and `reason` is the finding or
   *  `null`. This file never fills either in. */
  probe: null,
  /** A status page's "Change component..." in progress: `{id, probe}`, where
   *  `id` is the stored row being changed and `probe` is Rust's
   *  `settings_probe_status_vendor` answer for that row's stored address (or
   *  `null` while it has not answered). Kept apart from `probe` so a change
   *  never leaves the Add form half-filled and an Add never shows a picker on
   *  a row. */
  change: null,
  /** Host pairing (#448), by scope: `"add"` for the Add Host form, a host id
   *  for that host's edit form. Each is `{address, port, answer, trusted}` --
   *  `answer` is Rust's `settings_probe_host_certificate` payload verbatim, and
   *  `address`/`port` are what was typed when it was fetched, so an answer is
   *  only ever shown beside the endpoint it was read from. `trusted` is the
   *  Trust click and nothing else. Held here like `probe` is: a *view* state,
   *  never persisted by this file -- the store hears about a fingerprint only
   *  in the arguments of Add / Save, and only a trusted one. */
  pair: {},
  /** Host ids whose last Test said the certificate changed, so **Re-pair**
   *  appears the moment that is known rather than at the next Settings
   *  payload. Rust's `certificateChanged`, remembered per host. */
  repair: new Set(),
  /** Host ids whose last Test said the cockpit refused to send the token over
   *  plain HTTP (#449): an unpaired host off loopback and the tailnet. Lets the
   *  edit form explain itself and point at pairing the moment Test knows,
   *  as `repair` does. Rust's `plainRefused`, remembered per host. */
  unpaired: new Set(),
  /** The repos screen's search, keyed by account id: `{summary, query,
   *  answer, seq, active}`. `summary` is `"pending"` while the discovery walk
   *  runs, then Rust's `settings_discover_repos` payload verbatim (`reason` set
   *  when it failed); `answer` is the newest `settings_search_repos` payload
   *  painted; `seq` numbers the requests so a reply that lands after a newer
   *  one is dropped; `active` is the arrow-key row. Held here like `probe` is —
   *  a *view* state, never persisted — and it is what puts the box and its
   *  results back after a mutation re-renders the card. */
  search: {},
};

const $s = (id) => document.getElementById(id);

function node(tag, cls, text) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined && text !== null) n.textContent = text;
  return n;
}

function button(label, cls) {
  const b = node("button", "btn " + cls, label);
  b.type = "button";
  return b;
}

/** A labelled control. Real `<label for>`, so the form is navigable and the
 *  Playwright suite can address a field by the name Rust gave it. */
function field(id, labelText, input) {
  const wrap = node("div", "field");
  const label = node("label", "lbl", labelText);
  label.htmlFor = id;
  input.id = id;
  wrap.append(label, input);
  return wrap;
}

function textInput(value, type = "text") {
  const input = node("input", "input");
  input.type = type;
  // Every Settings text field is an identifier or a short name (hostnames,
  // slugs, IPs, tokens, URLs) — none is prose — so WebKit's system text-input
  // behaviour (autocapitalize, autocorrect, spellcheck) is opted out for all
  // of them here, once, rather than per field (#435). `autocorrect` is a
  // WebKit extension with no IDL property, so it is set as an attribute.
  input.autocapitalize = "off";
  input.setAttribute("autocorrect", "off");
  input.spellcheck = false;
  const initial = value === undefined || value === null ? "" : String(value);
  input.value = initial;
  // Also the default, so `value !== defaultValue` means "typed and not yet
  // applied" — the one distinction `unappliedEdits` runs on.
  input.defaultValue = initial;
  return input;
}

function numberInput(value, min, max) {
  const input = textInput(value, "number");
  if (min !== undefined) input.min = String(min);
  if (max !== undefined) input.max = String(max);
  return input;
}

function select(options, value, { saveOnChange = false } = {}) {
  const sel = node("select", "input");
  for (const option of options) {
    const opt = node("option", null, option.label);
    opt.value = String(option.value);
    sel.appendChild(opt);
  }
  sel.value = String(value);
  sel.dataset.initialValue = sel.value;
  if (saveOnChange) sel.dataset.saveOnChange = "true";
  return sel;
}

function checkbox(checked) {
  const input = node("input", "toggle");
  input.type = "checkbox";
  input.checked = !!checked;
  return input;
}

function help(text) {
  return node("p", "help", text);
}

/** A one-button action row. */
function actionRow(...controls) {
  const row = node("div", "row");
  row.append(...controls);
  return row;
}

function group(heading) {
  const box = node("section", "group");
  if (heading) box.appendChild(node("h2", "group-hdr", heading));
  return box;
}

// MARK: talking to Rust

/** Typed-but-unapplied edits, as `[id, value]` pairs.
 *
 *  Every Apply-gated field would otherwise be silently wiped by ANY other
 *  mutation's re-render — the classic being an org ID typed and then lost to
 *  the adjacent credential's Save, while the status line says "Saved.".
 *  Passwords are excluded on principle: a credential is cleared the moment it
 *  is handed to Rust, and nothing may carry one across a render. */
function unappliedEdits() {
  const edits = [];
  for (const el of document.querySelectorAll("#settings input[id], #settings select[id]")) {
    // A tile's page saves each field itself.
    if (el.closest("#tilePage")) continue;
    if (el.type === "password") continue;
    if (el.type === "checkbox") {
      if (el.dataset.applyGated === "true" && el.checked !== el.defaultChecked) edits.push([el.id, el.checked]);
      continue;
    }
    // Immediate saves must render Rust's answer, including a refused change.
    if (el.dataset.saveOnChange === "true") continue;
    const initial = el.tagName === "SELECT" ? el.dataset.initialValue : el.defaultValue;
    if (el.value !== initial) edits.push([el.id, el.value]);
  }
  return edits;
}

/** Puts unapplied edits back into the freshly rendered fields. The `input`
 *  event re-runs listeners that derive state from the value (e.g. an Add
 *  button's disabled-ness) — but never `change`, which is what mutations hang
 *  off, and a restore must not save anything. */
function restoreEdits(edits) {
  for (const [id, value] of edits) {
    const el = document.getElementById(id);
    if (!el || el.type === "password") continue;
    if (el.type === "checkbox") el.checked = value;
    else el.value = value;
    el.dispatchEvent(new Event("input"));
  }
}

function renderKeepingEdits() {
  const edits = unappliedEdits();
  render();
  restoreEdits(edits);
}

/** Applies a mutation's `{status, settings}` answer. The frontend never
 *  patches its own copy -- it re-renders from what was actually persisted, so
 *  it cannot show an edit that failed to save. Edits not yet handed to Rust
 *  are the one exception: they ride across the render (`unappliedEdits`),
 *  because losing them is not truth, it is data loss -- a submitted field is
 *  cleared by its own handler and so never rides. */
async function apply(result) {
  if (!result) return;
  const edits = unappliedEdits();
  const expanded = Array.from(document.querySelectorAll("#settingsBody .connection-advanced"), el => el.open);
  // A field being typed in keeps its focus and caret across the render: the
  // answer may be another page's save, or a tick made by Enter in the search.
  const focused = document.activeElement;
  const refocus = focused?.matches?.("#settingsBody input[id]") ? focused.id : null;
  const caret = refocus && focused.selectionStart;
  S.view = result.settings;
  S.status = result.status || "";
  const listed = new Set([
    ...S.view.accounts.rows.flatMap(row => row.repos),
    ...S.view.accounts.unattributed,
  ].map(repo => repo.slug));
  for (const slug of S.openRepos) if (!listed.has(slug)) S.openRepos.delete(slug);
  render();
  restoreEdits(edits);
  document.querySelectorAll("#settingsBody .connection-advanced").forEach((el, index) => { el.open = expanded[index] || false; });
  settleQuestion();
  const again = refocus && document.getElementById(refocus);
  if (again && !again.disabled) {
    again.focus({ preventScroll: true });
    // A number field and a checkbox have no caret.
    if (caret !== null) again.setSelectionRange(caret, caret);
  }
  landFocus();
}

/** Where keyboard focus goes after the next mutation's render.
 *
 *  A button that re-renders its own card is gone when the answer lands, and
 *  WebKit (the macOS app's engine; the `@webkit` Playwright specs cover its DOM
 *  behaviour, the smoke rows the native shell) also
 *  clears focus on a mousedown over a button, so neither engine can be trusted
 *  to leave it anywhere useful: it would fall back to `body`. An action that
 *  removes or replaces its own control sets this to a function that finds the
 *  deliberate place in the NEW page (the row's new state, the next sibling, or
 *  the list's heading), tried in order. Consumed by one render. */
function focusAfter(...finders) {
  S.landFocus = finders;
}

function landFocus() {
  const finders = S.landFocus;
  S.landFocus = null;
  for (const find of finders || []) {
    const target = find();
    if (!target) continue;
    // A heading is not focusable until it is told it may be, programmatically.
    if (target.tabIndex < 0 && !target.hasAttribute("tabindex")) target.tabIndex = -1;
    target.focus();
    return;
  }
}

/** Runs a command that saves, and redraws from its answer. `submitted` are the
 *  fields it saved. `refusedAs` keeps a refusal's reason for the field that
 *  shows it. `settled` sees the answer before the redraw. */
async function mutate(command, args, submitted = [], { refusedAs = null, settled = () => {} } = {}) {
  const submittedValues = submitted.map(input => [input,
    input.type === "checkbox" ? input.checked : input.value]);
  const previous = new Set(S.view.connections.rows.map(row => row.id));
  const editor = S.editor;
  let result;
  try { result = await callRust(command, args); }
  catch {
    // No render is coming, so the landing this action asked for must not wait
    // for an unrelated save's.
    S.landFocus = null;
    S.status = S.view.connections.saveFailed;
    $s("settingsStatus").textContent = S.status;
    return;
  }
  if (refusedAs) {
    delete S.refused[refusedAs];
    if (result?.saved === false) S.refused[refusedAs] = result.status;
  }
  settled(result);
  let created;
  if (result?.settings && editor && S.editor === editor && !editor.entityId) {
    created = result.settings.connections.rows.find(row =>
      row.kind === editor.kind && !previous.has(row.id));
    if (created) {
      S.page = `source:${created.id}`;
      S.editor = { ...created };
    }
  }
  if (result?.saved) {
    for (const [input, value] of submittedValues) {
      if (input.type === "checkbox") input.defaultChecked = value;
      else input.defaultValue = value;
    }
  }
  apply(result);
  if (created) revealCurrent();
}

// MARK: rendering

/** Whether the list and the page take turns. The same width as app.css's. */
const narrow = matchMedia("(max-width:800px)");

const currentItem = () => $s("settingsTabs").querySelector('[aria-current="page"]');

/** Scrolls the list, and only the list, to the marked entry when it is out of
 *  sight: the page can be opened from somewhere other than the list. Measures,
 *  so it does nothing while Settings or the list is hidden. */
function revealCurrent() {
  const list = $s("settingsTabs"), item = currentItem();
  if (!item) return;
  const box = list.getBoundingClientRect(), at = item.getBoundingClientRect();
  if (at.top < box.top || at.bottom > box.bottom) list.scrollTop += at.top - box.top - box.height / 2;
}

/** In a narrow window, which of the two is on screen: `list` or `page`. */
function showPane(pane) {
  $s("settings").dataset.pane = pane;
}

/** How far down the open page was when the list took its place. */
let pageScroll = 0;

function focusHeading() {
  const heading = $s("settingsBody").querySelector("h2");
  if (!heading) return;
  heading.tabIndex = -1;
  heading.focus({ preventScroll: true });
}

/** Whether choosing `page` in the list means the page already open, as it is.
 *  Not All sources, which drops its filter, nor an editor that is not the
 *  source's own page (an account's steps go back to its card), nor a source
 *  being removed, which goes back to its first step. In a narrow window the
 *  list covers a page still being filled in, so Add source counts. */
function alreadyOpen(page) {
  if (page !== S.page || page === "sources") return false;
  if (page === "add-source") return narrow.matches;
  if (!page.startsWith("source:")) return true;
  if (S.walk && !S.walk.form && !S.walk.picked.size) return false;
  return Boolean(editorFor(page)?.walk) === Boolean(S.editor?.walk);
}

/** One entry of the list. Its words, badge and status are Rust's. */
function navItem(item) {
  const b = button("", "nav-item");
  b.dataset.page = item.page;
  b.title = item.title;
  b.setAttribute("aria-current", item.page === S.page ? "page" : "false");
  b.appendChild(node("span", "nav-title", item.title));
  if (item.status?.attention) {
    const dot = node("span", "nav-dot");
    dot.setAttribute("role", "img");
    dot.setAttribute("aria-label", item.status.text);
    dot.style.color = item.status.color;
    b.appendChild(dot);
  }
  if (item.note) b.appendChild(node("span", "nav-note", item.note));
  // Real text, not a dot, so a screen reader reads "About Update".
  if (item.badge) b.appendChild(node("span", "nav-badge", item.badge));
  // Where the page takes the list's place, focus goes to what the page is;
  // beside it, focus stays on the list (whose entries a render replaces).
  const land = () => {
    if (narrow.matches) focusHeading();
    else currentItem()?.focus({ preventScroll: true });
  };
  b.addEventListener("click", () => {
    if (alreadyOpen(item.page)) {
      dismissQuestion();
      const covered = narrow.matches && $s("settings").dataset.pane === "list";
      showPane("page");
      if (covered) scrollTo(0, pageScroll);
      land();
      return;
    }
    visit(item.page, {}, land);
  });
  return b;
}

/** The list of every page (`settings::nav_section`), painted as Rust sent it. */
function renderNav() {
  const { nav } = S.view;
  const bar = $s("settingsTabs");
  bar.setAttribute("aria-label", nav.label);
  bar.replaceChildren(...nav.groups.map(navGroup));
  $s("settingsBack").textContent = nav.backLabel;
}

function navGroup(group) {
  const box = node("section", "nav-group");
  box.dataset.group = group.id;
  box.append(node("h2", "nav-heading", group.heading), ...group.items.map(navItem));
  for (const section of group.sections) {
    const part = node("div", "nav-section");
    part.append(node("h3", "nav-subheading", section.heading), ...section.items.map(navItem));
    box.appendChild(part);
  }
  return box;
}

const isTilePage = (page) => page.startsWith("tile:") || page.startsWith("tile-type:");

/** Repaints the Tiles group entry by entry. A name saved by leaving its field
 *  comes back while the press that left it is still down on an entry: one that
 *  was replaced, or moved, would never get its click. */
function paintTilesGroup(group) {
  const box = $s("settingsTabs").querySelector(`[data-group="${CSS.escape(group.id)}"]`);
  const old = new Map([...box.querySelectorAll(".nav-item")].map((b) => [b.dataset.page, b]));
  window.soladorFields.arrange(box, box.querySelector(".nav-heading"), group.items.map((item) => {
    const b = old.get(item.page);
    if (!b) return navItem(item);
    b.title = b.querySelector(".nav-title").textContent = item.title;
    const note = b.querySelector(".nav-note");
    if (note?.textContent !== (item.note ?? undefined)) {
      note?.remove();
      if (item.note) b.append(node("span", "nav-note", item.note));
    }
    return b;
  }));
}

/** A reading or a save while a tile's page is open. The dashboard sends the
 *  same Tiles group Settings does, so the list follows a rename or a new tile
 *  without asking for all of Settings again. */
function tileReading(model) {
  const { groups } = S.view.nav;
  const at = groups.findIndex((g) => g.id === model.tilesGroup.id);
  if (JSON.stringify(groups[at]) !== JSON.stringify(model.tilesGroup)) {
    groups[at] = model.tilesGroup;
    paintTilesGroup(model.tilesGroup);
  }
  paintUndo();
  if (!isTilePage(S.page)) return;
  const items = model.tilesGroup.items.map((item) => item.page);
  if (items.includes(S.page)) { window.soladorTileSettings.repaint(); return; }
  // Its tile has gone, or its type now has a tile: the page that took its place,
  // else the first in the group.
  showPage(window.soladorTileSettings.successor(items) || items[0] || "sources");
  focusHeading();
}

/** Undo for the last change to the dashboard, on every page. */
function paintUndo() {
  const name = window.soladorDashboard?.undoName() ?? null, undo = $s("settingsUndo");
  undo.hidden = name === null;
  undo.textContent = name ?? "";
}
$s("settingsUndo").addEventListener("click", async () => {
  const { ok, error } = await window.soladorDashboard.undo({ keep: true, quiet: true });
  $s("settingsStatus").textContent = S.status = ok ? "" : error || "";
  // The button goes once there is nothing left to undo.
  if (settingsOpen && document.activeElement === document.body) focusHeading();
});

/** Refresh rates -> the read-only index of every poll cadence (#858). Rust names
 *  the rows, the wording and each link; this paints them. Nothing here edits a
 *  cadence: a link opens the page of the tile it feeds, at its field. */
function cadenceIndexGroup(c) {
  const box = group(c.heading);
  box.classList.add("cadence-index");
  box.append(help(c.help));
  const rows = node("ul", "cadence-rows");
  for (const row of c.rows) {
    const item = node("li", "cadence-row");
    item.dataset.cadence = row.id;
    item.append(node("span", "lbl cadence-name", row.name), node("span", "help cadence-status", row.status));
    for (const link of row.links) {
      const open = button(link.label, "open-tile");
      open.setAttribute("aria-label", link.ariaLabel);
      open.dataset.page = link.page;
      open.addEventListener("click", () => goTo(link.page, { focus: link.focus }));
      item.append(open);
    }
    if (row.note) item.append(node("span", "help cadence-note", row.note));
    rows.append(item);
  }
  box.append(rows, help(c.hostNote));
  return box;
}

/** Window → Show the window size. Saves on `change`, like the crash box:
 *  it changes only what is painted, so there is no draft to hold. The readout
 *  itself is painted by `render`, from whatever Rust answered. */
function windowSizeGroup(w) {
  const box = group(w.heading);
  const toggle = checkbox(w.value);
  toggle.addEventListener("change", () =>
    mutate("settings_set_show_window_size", { enabled: toggle.checked })
  );
  box.appendChild(field("general-window-size", w.label, toggle));
  box.appendChild(help(w.help));
  return box;
}

/** Window → Layout Breakpoints: editable CSS-px cutoffs separating
 *  Compact, Standard and Wide overview tiers. Rust validates range and gap. */
function layoutBreakpointsGroup(bp) {
  const box = group(bp.heading);
  const compact = numberInput(bp.compactMaxPx, bp.minPx, bp.maxPx);
  const wide = numberInput(bp.wideMinPx, bp.minPx, bp.maxPx);
  box.appendChild(field("general-bp-compact", bp.compactLabel, compact));
  box.appendChild(field("general-bp-wide", bp.wideLabel, wide));
  const saveBtn = button(bp.saveLabel, "primary");
  saveBtn.addEventListener("click", () => {
    const compactMaxPx = Number(compact.value);
    const wideMinPx = Number(wide.value);
    if (!Number.isInteger(compactMaxPx) || !Number.isInteger(wideMinPx)) {
      S.status = `Failed: Breakpoints must be whole numbers between ${bp.minPx} and ${bp.maxPx} px.`;
      $s("settingsStatus").textContent = S.status;
      return;
    }
    mutate("settings_set_layout_breakpoints", { compactMaxPx, wideMinPx }, [compact, wide]);
  });
  const resetBtn = button(bp.resetLabel);
  resetBtn.addEventListener("click", () =>
    mutate(
      "settings_set_layout_breakpoints",
      { compactMaxPx: bp.defaultCompactPx, wideMinPx: bp.defaultWidePx },
      [compact, wide],
    )
  );
  box.appendChild(actionRow(saveBtn, resetBtn));
  box.appendChild(help(bp.help));
  return box;
}

/** The crash-reporting opt-in.
 *
 *  Its own group, and it saves on `change` rather than waiting for the Apply
 *  button above — like the Portfolio and Hosts checkboxes, and for a stronger
 *  reason than either: consent is not a draft. Someone who unticks this box and
 *  closes the window has withdrawn permission, and an unpressed Apply is not a
 *  defensible reason to keep reporting. (Checkboxes are excluded from
 *  `unappliedEdits` for exactly this reason — there is no such thing as an
 *  unapplied one.)
 *
 *  The status line is Rust's sentence, not a string built here: "on" and "is
 *  actually reporting" are different facts, and only Rust knows the second. */
function crashReportingGroup(c) {
  const box = group(c.heading);
  const toggle = checkbox(c.value);
  toggle.addEventListener("change", () =>
    mutate("settings_set_crash_reporting", { enabled: toggle.checked })
  );
  box.appendChild(field("general-crash-reporting", c.label, toggle));
  box.appendChild(node("p", "help crash-status", c.status));
  box.appendChild(help(c.help));
  return box;
}

/**
 * The pairing step (#448): fetch the certificate an address presents, show its
 * fingerprint, and let the operator **Trust** it.
 *
 * This file decides nothing. Rust fetched the certificate without trusting it
 * and worded what it found; the operator compares the fingerprint with what
 * `solador-agent tls-fingerprint` printed on the host; and only the Trust click
 * marks it. Nothing here is persisted -- `trusted()` is what the caller puts in
 * the arguments of Add / Save, and an untrusted answer is never sent.
 *
 * An answer belongs to the address and port it was read from: editing either
 * drops it, so a fingerprint fetched from one machine can never be trusted
 * against another.
 *
 * `onChange` is not called while the block first paints, so a caller may
 * construct this before the controls it updates exist.
 */
function pairing(t, scope, addressInput, portInput, { checkLabel, onChange = () => {} } = {}) {
  const labels = t.pair;
  const box = node("div", "pairing stack");
  const check = button(checkLabel || labels.checkLabel, "pair-check");
  const message = node("p", "help pair-message", "");
  const found = node("div", "stack pair-found");

  /** The stored answer, if it was read from what is typed now. */
  const current = () => {
    const entry = S.pair[scope];
    const same = entry && entry.address === addressInput.value.trim() &&
      entry.port === portInput.value.trim();
    return same ? entry : null;
  };

  const paint = (notify) => {
    found.replaceChildren();
    const entry = current();
    message.textContent = entry ? entry.answer.message : "";
    if (entry && entry.answer.status === "tls") {
      const fingerprint = node("code", "pair-fingerprint", entry.answer.fingerprint);
      fingerprint.tabIndex = 0;
      found.append(node("span", "lbl", labels.fingerprintLabel), fingerprint);
      if (entry.trusted) {
        found.appendChild(node("p", "help pair-trusted", labels.trustedLabel));
      } else {
        const trust = button(labels.trustLabel, "pair-trust primary");
        trust.addEventListener("click", () => {
          entry.trusted = true;
          paint(true);
        });
        found.appendChild(actionRow(trust));
      }
    }
    if (notify) onChange();
  };

  check.addEventListener("click", async () => {
    check.disabled = true;
    message.textContent = labels.checkingLabel;
    const address = addressInput.value.trim();
    const port = portInput.value.trim();
    const answer = await callRust("settings_probe_host_certificate", { address, port });
    check.disabled = false;
    // Null is the offline path (no Tauri and no fixture for this command).
    if (!answer) {
      message.textContent = "";
      return;
    }
    S.pair[scope] = { address, port, answer, trusted: false };
    paint(true);
  });
  for (const input of [addressInput, portInput]) {
    input.addEventListener("input", () => {
      // Dropped in place rather than by re-rendering, which would rebuild the
      // field under the caret and eat the rest of the word.
      if (S.pair[scope] && !current()) {
        delete S.pair[scope];
        paint(true);
      }
    });
  }
  paint(false);
  box.append(actionRow(check), help(labels.help), message, found);
  return {
    node: box,
    /** The fingerprint the operator trusted for what is typed now, or null. */
    trusted() {
      const entry = current();
      return entry && entry.trusted && entry.answer.status === "tls"
        ? entry.answer.fingerprint
        : null;
    },
    /** A certificate was found for what is typed and has not been trusted. */
    pending() {
      const entry = current();
      return !!entry && entry.answer.status === "tls" && !entry.trusted;
    },
  };
}

function hostsTab(t, options = {}) {
  const list = group(options.edit ? null : t.heading);
  if (t.rows.length === 0) {
    list.appendChild(help(t.empty));
  }
  for (const host of t.rows) {
    const row = node("div", "host-row");
    row.dataset.host = host.id;

    if (options.edit) row.appendChild(hostDetails(t, host));

    const head = node("div", "row");
    const names = node("div", "stack");
    names.append(node("span", "host-name", host.name), node("span", "dim", host.endpoint));
    // Where this host's agent stands against the newest verified release (#489),
    // persistent, without pressing Test. The state's name, the sentence and the
    // colour are all Rust's (`viewmodel::agent_release`); the colour goes on
    // through the CSSOM because a `style=""` attribute is blocked by the CSP.
    names.appendChild(agentReleaseLine(host.agentRelease));
    // Which plans its agent reports, or why it can't. Rust's sentence
    // (`plan_usage::host_line`), and no line at all for a host that reports none.
    if (host.plans) names.appendChild(node("span", "dim plan-limits", host.plans));
    // The pin, in full, where the operator can compare it with the host.
    if (host.pinned) {
      const pinned = node("span", "dim pinned-line", t.pair.pinnedLabel + ": ");
      pinned.appendChild(node("code", "pair-fingerprint pinned-fingerprint", host.fingerprint));
      names.appendChild(pinned);
    }
    // Its own line under the buttons, not a slot in `names`: the sentence gets
    // the row's whole width, and when it wraps nothing above it moves.
    const result = node("span", "result", S.tests.get(host.id) || "");
    head.append(names);
    head.appendChild(
      node("span", host.tokenStored ? "badge-ok" : "badge-dim",
        host.tokenStored ? t.tokenStoredLabel : t.noTokenLabel)
    );

    const test = button(t.testLabel, "test");
    test.addEventListener("click", async () => {
      result.textContent = t.testingLabel;
      const answer = await callRust("settings_test_host", { id: host.id });
      if (!answer) return;
      S.tests.set(answer.id, answer.result);
      result.textContent = answer.result;
      // The certificate-changed finding is what offers Re-pair; repaint only
      // when it flips, so an ordinary Test never rebuilds the form.
      const flagged = !!answer.certificateChanged;
      const refused = !!answer.plainRefused;
      if (flagged !== S.repair.has(answer.id) || refused !== S.unpaired.has(answer.id)) {
        if (flagged) S.repair.add(answer.id);
        else S.repair.delete(answer.id);
        if (refused) S.unpaired.add(answer.id);
        else S.unpaired.delete(answer.id);
        renderKeepingEdits();
      }
    });

    const enabled = checkbox(host.enabled);
    enabled.setAttribute("aria-label", S.view.connections.monitorLabel);
    enabled.addEventListener("change", () =>
      mutate("settings_set_host_enabled", { id: host.id, enabled: enabled.checked })
    );

    const monitor = node("label", "connection-toggle");
    monitor.append(enabled, node("span", null, S.view.connections.monitorLabel));
    head.append(test);
    row.prepend(head, result);
    row.appendChild(monitor);
    list.appendChild(row);
  }

  const boxes = options.addOnly ? [] : [list];

  if (options.edit) {
    return boxes;
  }
  const add = group(t.add.heading);
  const name = textInput("");
  const address = textInput("");
  const port = textInput(t.add.portDefault);
  const token = textInput("", "password");
  // Built before `submit` exists on purpose: it does not call back while it
  // first paints, and `syncAdd` below runs once everything does.
  const pair = pairing(t, "add", address, port, { onChange: () => syncAdd() });
  // The editor's names (#864); the example and hint ride as placeholders.
  name.placeholder = t.add.namePlaceholder;
  address.placeholder = t.add.addressPlaceholder;
  const names = S.view.connections;
  add.append(
    field("host-name", names.hostNameLabel, name),
    field("host-address", names.hostAddressLabel, address),
    field("host-port", names.hostPortLabel, port),
    field("host-token", t.add.tokenLabel, token),
    pair.node
  );

  const submit = button(t.add.buttonLabel, "add");
  // A certificate that was found and not trusted holds Add back: adding the
  // host anyway would poll a TLS agent over plain HTTP and show it as
  // unreachable, which is the failure the pairing step exists to prevent.
  const syncAdd = () => {
    submit.disabled = name.value.trim() === "" || address.value.trim() === "" || pair.pending();
  };
  name.addEventListener("input", syncAdd);
  address.addEventListener("input", syncAdd);
  syncAdd();
  submit.addEventListener("click", () => {
    const args = {
      name: name.value,
      address: address.value,
      port: port.value,
      token: token.value,
    };
    // Only a fingerprint the operator trusted for THIS address and port is
    // ever sent; an unpaired host sends no key at all and stays plain HTTP.
    const trusted = pair.trusted();
    if (trusted) args.tlsFingerprint = trusted;
    // Dropped before the round-trip, not after: the token has no reason to
    // outlive the call, and a rejected save must not leave it sitting in the
    // DOM. The other three reset so the form comes back empty rather than
    // riding the re-render as unapplied edits.
    token.value = "";
    name.value = "";
    address.value = "";
    port.value = t.add.portDefault;
    delete S.pair.add;
    mutate("settings_add_host", args);
  });
  add.append(actionRow(submit), help(t.add.help));
  boxes.push(add);
  return boxes;
}

/** A Remove that asks first (#819): the button, and the hidden confirm that
 *  carries Rust's consequence sentence. Only the confirm's Remove calls
 *  `onProceed`; Cancel shuts the box and sends nothing. The untrack confirm's
 *  shape, since both sit in a row rather than over the page. */
function removeControl(label, prompt, onProceed) {
  const remove = button(label, "remove-ask");
  const confirm = node("div", "stack");
  confirm.dataset.confirm = "remove";
  confirm.hidden = true;
  const proceed = button(label, "remove-proceed");
  proceed.addEventListener("click", onProceed);
  const cancel = button(S.view.connections.cancelLabel, "remove-cancel");
  cancel.addEventListener("click", () => {
    confirm.hidden = true;
    remove.disabled = false;
  });
  remove.addEventListener("click", () => {
    confirm.hidden = false;
    remove.disabled = true;
    // The safe button, as `navigate()`'s confirm does: Enter twice must not
    // delete the host.
    cancel.focus();
  });
  confirm.append(node("p", "confirm", prompt), actionRow(proceed, cancel));
  return { remove, confirm };
}

function hostDetails(t, host) {
  const labels = S.view.connections;
  const box = node("div", "host-details stack");
  const fields = node("div", "connection-fields");
  const name = textInput(host.name);
  const address = textInput(host.address);
  const port = textInput(host.port);
  const token = textInput("", "password");
  token.autocomplete = "new-password";
  token.value = S.hostToken || "";
  token.addEventListener("input", () => { S.hostToken = token.value; });
  fields.append(field("host-edit-name", labels.hostNameLabel, name),
    field("host-edit-address", labels.hostAddressLabel, address),
    field("host-edit-port", labels.hostPortLabel, port));
  const replace = button(host.tokenStored ? labels.replaceLabel : labels.addCredentialLabel, "host-replace-token");
  const credential = field("host-edit-token", t.add.tokenLabel, token);
  credential.hidden = S.hostToken === null;
  // The field carries its own label, so the caption goes with the button
  // rather than reading "Agent token" twice.
  const caption = actionRow(node("span", "lbl", t.add.tokenLabel), replace);
  caption.hidden = !credential.hidden;
  replace.addEventListener("click", () => {
    S.hostToken = "";
    credential.hidden = false;
    caption.hidden = true;
    token.focus();
  });
  // Pairing (#448). An unpaired host can be paired; a paired host's pin is
  // replaced only after the cockpit has said its certificate changed -- the
  // operator does not re-pair a healthy host, and a healthy host cannot be
  // talked out of its pin by a stray click.
  const changed = host.certificateChanged || S.repair.has(host.id);
  let pair = null;
  if (!host.pinned || changed) {
    pair = pairing(t, host.id, address, port, {
      checkLabel: host.pinned ? t.pair.repairLabel : t.pair.checkLabel,
    });
  }
  const save = button(labels.saveLabel, "host-save primary");
  save.addEventListener("click", () => {
    const args = { id: host.id, name: name.value, address: address.value, port: port.value, token: token.value };
    // Present only when the operator trusted a fingerprint here: absent leaves
    // the pin exactly as it is, so a rename can never touch it.
    const trusted = pair && pair.trusted();
    if (trusted) args.tlsFingerprint = trusted;
    // Sent, so gone from here. A refused one leaves its field open to retype.
    token.value = "";
    if (S.hostToken !== null) S.hostToken = "";
    mutate("settings_save_host", args, [name, address, port], {
      refusedAs: host.id,
      settled: result => {
        if (result?.saved === false) return;
        S.hostToken = null;
        delete S.pair[host.id];
        S.repair.delete(host.id);
        S.unpaired.delete(host.id);
      },
    });
  });
  box.append(fields);
  if (pair) {
    if (changed) box.appendChild(help(t.pair.repairHelp));
    // An unpaired host the cockpit will not put the token on plain HTTP for
    // (#449): say why it is not being polled, right above the step that fixes it.
    if (!host.pinned && (host.plainRefused || S.unpaired.has(host.id))) {
      box.appendChild(node("p", "help pair-unpaired", t.pair.unpairedHelp));
    }
    box.appendChild(pair.node);
  }
  // Remove sits with Save, not beside Test: the destructive button is not
  // next to the diagnostic one (#819).
  const { remove, confirm } = removeControl(t.removeLabel, host.removePrompt, () => {
    S.tests.delete(host.id);
    mutate("settings_remove_host", { id: host.id });
  });
  const refused = S.refused[host.id] ? [node("p", "help walk-problem", S.refused[host.id])] : [];
  box.append(caption, credential, ...refused, actionRow(save, remove), confirm);
  return box;
}

/** One repo's Configure… disclosure: watched workflows, the account picker,
 *  and Delete. Built up-front and toggled with `.hidden` — the delete-confirm
 *  precedent, applied to a form. */
function repoConfig(t, account, repo) {
  const box = node("div", "stack hidden-row");
  box.hidden = !S.openRepos.has(repo.slug);
  box.dataset.disclosure = "configure";
  const workflows = textInput(repo.workflows);
  workflows.disabled = !repo.enabled;
  // `change`, not `input`: a per-keystroke save re-renders under the caret.
  // `saveOnChange`: the re-render paints Rust's normalised list, not the typed
  // text `unappliedEdits` would otherwise carry across it.
  workflows.dataset.saveOnChange = "true";
  workflows.addEventListener("change", () =>
    mutate("settings_set_repo_workflows", { slug: repo.slug, workflows: workflows.value })
  );
  box.appendChild(field(`repo-workflows-${repo.slug}`, t.workflowsLabel, workflows));
  if (t.accountOptions.length > 0) {
    const picker = select(t.accountOptions, account ? account.id : "", { saveOnChange: true });
    picker.addEventListener("change", () => {
      // Re-homing is the exit `apply()`'s prune cannot see: close it here.
      S.openRepos.delete(repo.slug);
      mutate("settings_set_repo_account", { slug: repo.slug, accountId: picker.value || null });
    });
    box.appendChild(field(`repo-account-${repo.slug}`, t.accountLabel, picker));
  }
  const remove = button(t.deleteLabel, "repo-delete");
  remove.addEventListener("click", () => {
    mutate("settings_remove_repo", { slug: repo.slug });
  });
  box.appendChild(actionRow(remove));
  return box;
}

/** One tracked repo: a compact line, with everything editable behind
 *  Configure…. `account` is null in the unattributed section. */
function repoRow(t, account, repo) {
  const row = node("div", "repo-row");
  row.dataset.repo = repo.slug;
  const head = node("div", "row");
  head.append(node("span", "slug", repo.slug));
  if (repo.accountMissing) head.appendChild(node("span", "badge-dim", t.missingAccountLabel));
  head.appendChild(node("span", "grow"));
  const enabled = checkbox(repo.enabled);
  enabled.setAttribute("aria-label", t.pollLabel);
  enabled.addEventListener("change", () =>
    mutate("settings_set_repo_enabled", { slug: repo.slug, enabled: enabled.checked })
  );
  const polled = node("label", "connection-toggle");
  polled.append(enabled, node("span", null, t.pollLabel));
  const config = repoConfig(t, account, repo);
  const configure = button(t.configureLabel, "configure");
  configure.addEventListener("click", () => {
    config.hidden = !config.hidden;
    if (config.hidden) S.openRepos.delete(repo.slug);
    else S.openRepos.add(repo.slug);
  });
  head.append(polled, configure);
  row.append(head, config);
  return row;
}

/** A slug with the matched part in bold. `matchStart`/`matchEnd` are Rust's
 *  char offsets; `Array.from` walks the same code points, and the pieces go
 *  in as text nodes, never markup. */
function matchedSlug(entry) {
  const slug = node("span", "slug");
  const start = entry.matchStart;
  const end = entry.matchEnd;
  if (typeof start !== "number" || typeof end !== "number") {
    slug.textContent = entry.slug;
    return slug;
  }
  const chars = Array.from(entry.slug);
  slug.append(
    chars.slice(0, start).join(""),
    node("b", null, chars.slice(start, end).join("")),
    chars.slice(end).join("")
  );
  return slug;
}

/** One search result: a checkbox over "this account watches it".
 *
 *  The checkbox and the *watching* badge read the LIVE view (`account.repos`),
 *  never the answer — an answer is a snapshot, and painting its `tracked`
 *  after a toggle round-trip would show the state from before the click.
 *  Everything else on the row (grants, another account's claim, the untrack
 *  consequence) is the answer's. */
function searchRow(t, account, entry) {
  const row = node("div", "search-row");
  row.dataset.pick = entry.slug;
  const head = node("div", "row");
  const tracked = account.repos.some(
    (repo) => repo.slug.toLowerCase() === entry.slug.toLowerCase()
  );
  // The answer's `trackedBy` is a snapshot from before any move; the live view
  // is what says whether this account fetches the repo now. Read only while it
  // does not, so the row repaints as "watching" the moment a move saves.
  const fetchedBy = tracked ? null : entry.trackedBy;
  const box = checkbox(tracked);
  box.setAttribute("aria-label", entry.slug);
  head.append(box, matchedSlug(entry));
  if (tracked) head.appendChild(node("span", "badge-ok", t.watchingLabel));
  if (entry.archived) head.appendChild(node("span", "badge-dim", t.archivedLabel));
  if (!entry.granted) head.appendChild(node("span", "badge-dim", t.notGrantedLabel));
  let fetchHere = null;
  if (fetchedBy) {
    // Two nodes, never a template literal: a composed sentence here would be
    // this file writing copy Rust did not.
    head.append(node("span", "dim", t.fetchedByLabel), node("span", "dim", fetchedBy));
    box.disabled = true;
    // The one place another account's repo can be moved to this one without
    // leaving the search: the same command as the per-repo picker.
    fetchHere = button(t.fetchHereLabel, "fetch-here");
    fetchHere.addEventListener("click", () => {
      const live = () => searchPick(account.id, entry.slug);
      // The row's new state: the box it now owns, or (the move refused) the
      // button that asked.
      focusAfter(
        () => live()?.querySelector(".toggle:not(:disabled)"),
        () => live()?.querySelector(".fetch-here")
      );
      mutate("settings_set_repo_account", { slug: entry.slug, accountId: account.id });
    });
  }
  head.appendChild(node("span", "grow"));
  if (fetchHere) head.appendChild(fetchHere);

  // The untrack consequence is Rust's sentence, shown verbatim before the
  // remove goes through — the account-delete confirm, one row down.
  const confirm = node("div", "stack");
  confirm.dataset.confirm = "untrack";
  confirm.hidden = true;
  const setTracked = (want) =>
    mutate("settings_set_repo_tracked", { id: account.id, slug: entry.slug, tracked: want });
  box.addEventListener("change", () => {
    if (!box.checked && entry.untrackPrompt) {
      box.checked = true;
      box.disabled = true;
      confirm.hidden = false;
      return;
    }
    setTracked(box.checked);
  });
  const proceed = button(t.untrackLabel, "untrack-proceed");
  proceed.addEventListener("click", () => setTracked(false));
  const cancel = button(t.cancelLabel, "untrack-cancel");
  cancel.addEventListener("click", () => {
    confirm.hidden = true;
    box.disabled = false;
  });
  confirm.append(node("p", "confirm", entry.untrackPrompt || ""), actionRow(proceed, cancel));
  row.append(head, confirm);
  return row;
}

/** One rendered search row of an account's results, by slug. Compared as data
 *  rather than spliced into a selector, so a slug never needs escaping. */
function searchPick(accountId, slug) {
  const rows = document.querySelectorAll(`[data-search-results="${accountId}"] .search-row`);
  return Array.from(rows).find((row) => row.dataset.pick === slug) || null;
}

/** What sits under the search box for the newest answer: the rows, then how
 *  many matched, how many more there are, and Add by name. Nothing for an
 *  empty box: the watched list above already covers that case. */
function searchResults(t, account) {
  const state = S.search[account.id];
  const answer = state?.answer;
  if (!answer || !state.query.trim()) return [];
  const out = (answer.results || []).map((entry) => searchRow(t, account, entry));
  out.forEach((row, index) => {
    if (index === state.active) row.dataset.active = "true";
  });
  if (answer.reason) out.push(node("p", "confirm", answer.reason));
  if (answer.countLabel) out.push(node("span", "result search-count", answer.countLabel));
  if (answer.moreLabel) out.push(node("span", "dim search-more", answer.moreLabel));
  if (answer.addByName) {
    const add = button(answer.addByName.label, "repo-add");
    add.addEventListener("click", () => {
      // Submitted, so the box empties before the round trip, as the retired
      // slug field did: the repo it named is in the watched list next.
      state.query = "";
      state.answer = null;
      state.active = -1;
      mutate("settings_add_repo", { slug: answer.addByName.slug, accountId: account.id });
    });
    out.push(actionRow(add));
  }
  return out;
}

/** Repaints one account's results in place — never the whole card, which
 *  would take the caret out of the box on every keystroke. Reads the account
 *  from the live view, so a reply that lands after a mutation paints the
 *  checkboxes as they are now. */
function paintSearch(accountId) {
  const results = document.querySelector(`[data-search-results="${accountId}"]`);
  const t = S.view.accounts;
  const account = t.rows.find((row) => row.id === accountId);
  if (!results || !account) return;
  results.replaceChildren(...searchResults(t, account));
}

/** Moves the arrow-key highlight, starting at the first row. */
function moveActive(accountId, step) {
  const state = S.search[accountId];
  const rows = document.querySelectorAll(`[data-search-results="${accountId}"] .search-row`);
  if (!state || rows.length === 0) return;
  state.active = state.active < 0 ? 0 : Math.min(rows.length - 1, Math.max(0, state.active + step));
  rows.forEach((row, index) => {
    if (index === state.active) row.dataset.active = "true";
    else delete row.dataset.active;
  });
  rows[state.active].scrollIntoView({ block: "nearest" });
}

/** The walk behind the search, once per opening of the account: the list
 *  stays in Rust, and this file keeps only its summary. A reply for an
 *  account the operator has since left paints nothing. */
async function discoverRepos(accountId) {
  const state = S.search[accountId];
  let summary = null;
  try {
    summary = await callRust("settings_discover_repos", { id: accountId });
  } catch {
    summary = null;
  }
  if (S.search[accountId] !== state) return;
  // Every outcome Rust knows of comes back as a payload with its own
  // `reason`; only a refused call has none, and it says so rather than
  // leaving the pending line up.
  state.summary = summary && typeof summary === "object"
    ? summary
    : { reason: S.view.accounts.discoverFailedLabel };
  const t = S.view.accounts;
  const account = t.rows.find((row) => row.id === accountId);
  if (!account) return;
  // In place, like the results: a whole-card render here would pull the
  // caret out of whatever the operator started typing while the walk ran.
  document.querySelector(`[data-repo-search="${accountId}"]`)?.replaceWith(repoSearch(t, account));
  document.querySelector(`[data-discovered-orgs="${accountId}"]`)?.replaceWith(discoveredOrgs(t, account));
}

/** Add a repo: one box searched as the operator types, over everything the
 *  account's token can read (Rust's `settings_search_repos`). Disabled until
 *  the walk answers, with the pending line under it; then the walk's own
 *  count, or its reason when it failed — the box stays open then, because a
 *  full owner/name can still be added by name. */
function repoSearch(t, account) {
  const state = S.search[account.id];
  const box = node("div", "stack repo-search");
  box.dataset.repoSearch = account.id;
  const input = textInput(state.query);
  input.placeholder = t.searchPlaceholder;
  // A query is not an edit: `unappliedEdits` skips it (no unsaved prompt,
  // no restore), and `S.search` is what puts it back after a render.
  input.dataset.saveOnChange = "true";
  const pending = state.summary === "pending";
  input.disabled = pending;
  box.appendChild(field(`repo-search-${account.id}`, t.searchLabel, input));
  if (pending) {
    box.appendChild(node("span", "result repo-search-note", t.discoverPendingLabel));
  } else if (state.summary.reason) {
    box.appendChild(node("p", "confirm", state.summary.reason));
  } else {
    box.appendChild(node("span", "result repo-search-note", state.summary.totalLabel));
    if (state.summary.truncatedNote) box.appendChild(help(state.summary.truncatedNote));
  }
  const results = node("div", "stack search-results");
  results.dataset.searchResults = account.id;
  results.append(...searchResults(t, account));
  box.appendChild(results);

  input.addEventListener("input", async () => {
    state.query = input.value;
    state.active = -1;
    const seq = ++state.seq;
    if (!input.value.trim()) {
      state.answer = null;
      paintSearch(account.id);
      return;
    }
    let answer;
    try {
      answer = await callRust("settings_search_repos", { id: account.id, query: input.value });
    } catch {
      return;
    }
    // Only the newest request paints, and only while the box still says what
    // it asked: a slow reply for "cl" never lands on top of "claims".
    if (S.search[account.id] !== state || seq !== state.seq || answer?.query !== state.query) return;
    state.answer = answer;
    paintSearch(account.id);
  });
  input.addEventListener("keydown", (event) => {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      moveActive(account.id, event.key === "ArrowDown" ? 1 : -1);
    } else if (event.key === "Enter") {
      const active = document.querySelector(
        `[data-search-results="${account.id}"] .search-row[data-active="true"] .toggle`
      );
      if (!active) return;
      event.preventDefault();
      // The click a pointer would make, so the untrack two-step still applies.
      active.click();
    } else if (event.key === "Escape") {
      event.preventDefault();
      input.value = "";
      state.query = "";
      state.answer = null;
      state.active = -1;
      paintSearch(account.id);
    }
  });
  return box;
}

/** The organizations the walk derived that this account doesn't watch yet,
 *  offered beside the ones it does. Which are watched reads the live view
 *  (`account.orgs`), so a Watch click stops the offer on the next render, and
 *  an Unwatch on the card above puts an org back on offer; who else watches one
 *  is the walk's. An organization the token cannot list is never offered, so
 *  one dropped here is re-added only through the account's steps. */
function discoveredOrgs(t, account) {
  const box = node("div", "stack");
  box.dataset.discoveredOrgs = account.id;
  const summary = S.search[account.id]?.summary;
  const watched = (name) => account.orgs.some((org) => org.toLowerCase() === name.toLowerCase());
  const offered = (summary && summary !== "pending" && summary.orgs || []).filter((org) => !watched(org.name));
  box.hidden = offered.length === 0;
  for (const org of offered) {
    const orgRow = node("div", "row");
    orgRow.dataset.discoveredOrg = org.name;
    orgRow.append(node("span", "result", org.name));
    if (org.selectedBy) {
      orgRow.append(node("span", "dim", t.watchedByLabel), node("span", "dim", org.selectedBy));
    } else {
      orgRow.appendChild(node("span", "grow"));
      const watch = button(t.orgAddButtonLabel, "org-watch");
      watch.addEventListener("click", () =>
        mutate("settings_set_account_org", { id: account.id, org: org.name, selected: true })
      );
      orgRow.appendChild(watch);
    }
    box.appendChild(orgRow);
  }
  return box;
}

/** One GitHub account's page: its name and token with their Save, then the
 *  repos it fetches and the organizations it watches, which save on each press.
 *  The token goes with Save alone, so ticking a repo never sends or drops one
 *  being typed. */
function accountPage(t, account, entry) {
  const card = group(account.label);
  card.dataset.account = account.id;

  const head = node("div", "row");
  head.append(
    node("span", "dim", account.vendorLabel),
    node("span", "grow"),
    // Three answers: a store that would not answer is neither of the others.
    account.unread
      ? node("span", "badge-dim", t.notReadLabel)
      : node("span", account.stored ? "badge-ok" : "badge-dim",
        account.stored ? t.tokenStoredLabel : t.noTokenLabel)
  );
  const enabled = checkbox(account.enabled);
  enabled.setAttribute("aria-label", S.view.connections.monitorLabel);
  enabled.addEventListener("change", () =>
    mutate("settings_set_account_enabled", { id: account.id, enabled: enabled.checked })
  );

  const monitor = node("label", "connection-toggle");
  monitor.append(enabled, node("span", null, S.view.connections.monitorLabel));

  // The repos this account fetches, under one heading per owner the way the
  // Repos tile groups them (Rust's `repoGroups`), everything editable behind
  // the per-row Configure…; then the search that adds more.
  const repos = node("div", "stack");
  repos.dataset.repos = account.id;
  repos.appendChild(node("span", "lbl", t.reposHeading));
  if (account.repos.length === 0) {
    repos.appendChild(node("span", "result", t.noReposLabel));
  }
  for (const owner of account.repoGroups) {
    const heading = node("span", "repo-owner", owner.label);
    heading.dataset.owner = owner.owner;
    repos.appendChild(heading);
    for (const repo of owner.repos) repos.appendChild(repoRow(t, account, repo));
  }
  // Opening the account is what starts its walk — once: the state outlives
  // every re-render until the operator leaves the page.
  if (!S.search[account.id]) {
    S.search[account.id] = { summary: "pending", query: "", answer: null, seq: 0, active: -1 };
    discoverRepos(account.id);
  }
  repos.appendChild(repoSearch(t, account));
  repos.appendChild(help(t.reposHelp));

  // Runner organizations: the stored selection, each with an Unwatch, and the
  // organizations the discovery derived that this account doesn't watch yet,
  // offered with a Watch.
  const orgs = node("div", "stack");
  orgs.dataset.orgs = account.id;
  const orgsHeading = node("span", "lbl", t.orgsHeading);
  orgsHeading.dataset.orgsHeading = account.id;
  orgs.appendChild(orgsHeading);
  if (account.orgs.length === 0) {
    orgs.appendChild(node("span", "result", t.noOrgsLabel));
  }
  for (const org of account.orgs) {
    const orgRow = node("div", "row");
    orgRow.dataset.org = org;
    orgRow.append(node("span", "result", org), node("span", "grow"));
    const unwatch = button(t.orgRemoveButtonLabel, "org-unwatch");
    unwatch.addEventListener("click", () => {
      const names = account.orgs;
      const at = names.indexOf(org);
      const unwatchOf = (name) => () =>
        Array.from(document.querySelectorAll(`[data-orgs="${account.id}"] [data-org]`))
          .find((row) => row.dataset.org === name)?.querySelector(".org-unwatch");
      // Focus stays in the list: the org that took this one's place, else the
      // one before it, else (the list is empty) the heading above it. The org
      // itself first, for a refusal that left it where it was.
      focusAfter(
        unwatchOf(org),
        ...(at >= 0 ? [unwatchOf(names[at + 1]), unwatchOf(names[at - 1])] : []),
        () => document.querySelector(`[data-orgs-heading="${account.id}"]`)
      );
      mutate("settings_set_account_org", { id: account.id, org, selected: false });
    });
    orgRow.appendChild(unwatch);
    orgs.appendChild(orgRow);
  }
  orgs.append(discoveredOrgs(t, account), addOrg(t, account));

  card.append(sourcePage(entry, { before: [head, monitor], after: [repos, orgs] }));
  return card;
}

/** The box that watches an organization the token's repos did not suggest. It
 *  saves at once, as Watch does; one Rust refuses stays, with the reason. */
function addOrg(t, account) {
  const input = textInput("");
  const wrap = field("account-org", t.orgAddLabel, input);
  if (S.refused["account-org"]) wrap.appendChild(node("p", "help walk-problem", S.refused["account-org"]));
  const add = button(t.orgAddButtonLabel, "org-add");
  const submit = async () => {
    const org = input.value.trim();
    if (add.disabled) return;
    if (!org) { input.focus(); return; }
    add.disabled = true;
    focusAfter(() => $s("account-org"));
    await mutate("settings_set_account_org", { id: account.id, org, selected: true }, [input], { refusedAs: "account-org" });
    // Still here when the call failed and nothing was redrawn.
    add.disabled = false;
  };
  add.addEventListener("click", submit);
  input.addEventListener("keydown", event => { if (event.key === "Enter") submit(); });
  const box = node("div", "org-add-box");
  box.append(wrap, add);
  return box;
}

/** The repos no account fetches: each with its own Configure…, and above them
 *  "Fetch all with…", which moves every one of them onto the account the
 *  operator picks. The picker starts on Rust's placeholder, and the button
 *  stays off until an account is chosen, even when there is only one: this file
 *  never picks the owner. Rust decides which repos move, not this list. */
function unattributedGroup(t) {
  const orphans = group(t.unattributedHeading);
  const heading = orphans.querySelector(".group-hdr");
  heading.dataset.unattributedHeading = "true";
  if (t.unattributed.length === 0) {
    orphans.appendChild(help(t.unattributedEmptyLabel));
    return orphans;
  }
  if (t.fetchAllOptions.length > 0) {
    const picker = select(t.fetchAllOptions, "");
    picker.id = "fetch-all-account";
    picker.setAttribute("aria-label", t.accountLabel);
    const fetchAll = button(t.fetchAllLabel, "fetch-all");
    const sync = () => { fetchAll.disabled = !picker.value; };
    // `input` as well as `change`: a render restores a carried pick by
    // dispatching `input`, and the button has to follow it.
    picker.addEventListener("change", sync);
    picker.addEventListener("input", sync);
    sync();
    fetchAll.addEventListener("click", () => {
      if (!picker.value) return;
      // The list empties (every repo moves), so focus lands on its heading; a
      // refusal leaves the list and the button where they were.
      focusAfter(
        () => document.querySelector("[data-unattributed-heading]"),
      );
      mutate("settings_set_repos_account", { accountId: picker.value });
    });
    orphans.appendChild(actionRow(picker, fetchAll));
  }
  for (const repo of t.unattributed) orphans.appendChild(repoRow(t, null, repo));
  orphans.appendChild(help(t.unattributedHelp));
  return orphans;
}

/** One watched status page: its name, its address, the component it is watched
 *  through, and the two controls that pause or remove it. */
function vendorRow(t, vendor) {
  const row = node("div", "vendor-row");
  row.dataset.vendor = vendor.id;

  const head = node("div", "row");
  const names = node("div", "stack");
  names.append(node("span", "host-name", vendor.label), node("span", "dim", vendor.baseUrl));
  const component = node("div", "row");
  // The component's name as it was when it was picked, beside its own label --
  // assembled as two nodes rather than one string, because a template literal
  // here is this file writing a sentence Rust did not.
  component.append(node("span", "result", t.componentLabel), node("span", "result", vendor.component));
  names.appendChild(component);
  head.append(names, node("span", "grow"));

  const enabled = checkbox(vendor.enabled);
  enabled.setAttribute("aria-label", S.view.connections.monitorLabel);
  enabled.addEventListener("change", () =>
    mutate("settings_set_status_vendor_enabled", { id: vendor.id, enabled: enabled.checked })
  );
  const { remove, confirm } = removeControl(t.removeLabel, vendor.removePrompt, () =>
    mutate("settings_remove_status_vendor", { id: vendor.id })
  );
  const monitor = node("label", "connection-toggle");
  monitor.append(enabled, node("span", null, S.view.connections.monitorLabel));

  // Probes the address already stored: nothing is retyped. The answer is held
  // under this row's id (`S.change`), never in the Add form's `S.probe`.
  const change = button(t.change.label, "vendor-change");
  change.addEventListener("click", async () => {
    change.disabled = true;
    change.textContent = t.change.probingLabel;
    const answer = await callRust("settings_probe_status_vendor", { baseUrl: vendor.baseUrl });
    // Null is the offline path: leave the row as it was.
    if (!answer) {
      change.disabled = false;
      change.textContent = t.change.label;
      return;
    }
    S.change = { id: vendor.id, probe: answer };
    render();
  });
  head.append(change, remove);

  row.append(head, confirm, monitor);
  return row;
}

/**
 * A status page's change form: the picker over the components its stored
 * address published, and its name, both prefilled from the stored row. Saving
 * sends the row's `id`, so Rust replaces that row rather than adding one. As in
 * the Add form, a failed probe shows Rust's sentence and offers nothing to pick.
 */
function vendorChange(t, vendor, probe) {
  const form = node("div", "stack vendor-change-form");
  const cancel = button(t.change.cancelLabel, "vendor-change-cancel");
  cancel.addEventListener("click", () => {
    S.change = null;
    render();
  });

  if (probe.reason) form.appendChild(node("p", "reason", probe.reason));
  if (probe.components) {
    const choices = probe.components.map((c) => ({ value: c.id, label: c.name }));
    // The component being watched now, when the page still lists it; otherwise
    // the first, since nothing is chosen for the operator beyond what is stored.
    const current = choices.find((c) => c.value === vendor.componentId);
    const picker = select(choices, (current || choices[0]).value);
    const name = textInput(vendor.label);
    form.append(
      field("vendor-change-component", t.change.componentSelectLabel, picker),
      field("vendor-change-name", t.change.nameLabel, name)
    );
    const save = button(t.change.saveLabel, "vendor-change-save");
    const syncSave = () => {
      save.disabled = name.value.trim() === "";
    };
    name.addEventListener("input", syncSave);
    syncSave();
    save.addEventListener("click", () => {
      const chosen = probe.components.find((c) => c.id === picker.value);
      const args = {
        id: vendor.id,
        // The address is the row's own; Rust keeps the stored one on a change.
        baseUrl: vendor.baseUrl,
        label: name.value,
        componentId: chosen ? chosen.id : "",
        componentLabel: chosen ? chosen.name : "",
      };
      S.change = null;
      mutate("settings_save_status_vendor", args);
    });
    form.appendChild(actionRow(save, cancel));
  } else {
    form.appendChild(actionRow(cancel));
  }
  return form;
}

/**
 * The Services tab: the status pages this cockpit watches, and the two-step
 * form that adds another.
 *
 * Two steps because a vendor is not a URL — it is a URL plus the one component
 * this stack depends on, and those ids are opaque (`k8w3r06qmzrp`) and
 * published nowhere a person would look. Step one asks the host; step two is a
 * picker over what it answered.
 *
 * Step two is built from `S.probe` and from nothing else, so it is reachable
 * only after a probe came back with components. A failed probe renders Rust's
 * sentence for what it found and leaves no picker at all: an empty picker would
 * be this file turning "we could not look" into "this page has no components",
 * which are different facts with different fixes.
 */
function servicesTab(t, options = {}) {
  const list = group(t.heading);
  if (t.rows.length === 0) list.appendChild(help(t.empty));
  for (const vendor of t.rows) list.appendChild(vendorRow(t, vendor));
  if (options.edit) {
    const vendor = t.rows.find((row) => S.change && row.id === S.change.id);
    if (vendor) list.appendChild(vendorChange(t, vendor, S.change.probe));
    return [list];
  }

  const add = group(t.add.heading);
  // Refilled from the answer rather than from a copy this file keeps:
  // normalised when the probe validated it, exactly as typed when it did not,
  // so a rejected address is still on screen to be corrected.
  const url = textInput(S.probe ? S.probe.baseUrl : "");
  add.appendChild(field("vendor-url", t.add.urlLabel, url));

  const probe = button(t.add.probeLabel, "probe");
  const probing = node("p", "help", "");
  // Everything the probe produced, in one container so it can be dropped
  // without a re-render (see the `input` listener below).
  const found = node("div", "stack");

  const runProbe = async () => {
    probe.disabled = true;
    probing.textContent = t.add.probingLabel;
    const answer = await callRust("settings_probe_status_vendor", { baseUrl: url.value });
    // Null is the offline path (no Tauri and no fixture for this command).
    // Leave the form as it was rather than clearing what was typed.
    if (!answer) {
      probe.disabled = false;
      probing.textContent = "";
      return;
    }
    S.probe = answer;
    render();
  };
  probe.addEventListener("click", runProbe);
  url.addEventListener("keydown", (e) => {
    if (e.key === "Enter") runProbe();
  });
  url.addEventListener("input", () => {
    if (!S.probe || url.value.trim() === S.probe.baseUrl) return;
    // A component list belongs to the address it was read from. Editing the
    // address after an answer would otherwise let the old host's component be
    // stored against the new host's URL — a row polling something nobody
    // chose. Dropped in place rather than by re-rendering, which would rebuild
    // the field under the caret and eat the rest of the word.
    S.probe = null;
    found.replaceChildren();
  });
  add.append(actionRow(probe), probing, help(t.add.help), found);

  // Rust's own sentence for what it found, verbatim and never merged with
  // another: "couldn't reach that host" and "that page is JSON but lists no
  // components" send an operator to two different fixes.
  if (S.probe && S.probe.reason) found.appendChild(node("p", "reason", S.probe.reason));

  if (S.probe && S.probe.components) {
    const options = S.probe.components.map((c) => ({ value: c.id, label: c.name }));
    const picker = select(options, options[0].value);
    const name = textInput("");
    found.append(
      field("vendor-component", t.add.componentSelectLabel, picker),
      help(t.add.componentHelp),
      field("vendor-name", t.add.nameLabel, name)
    );

    const save = button(t.add.saveLabel, "add");
    // A hint, not the validation: Rust re-checks all four fields and refuses
    // the save with its own reason.
    const syncSave = () => {
      save.disabled = name.value.trim() === "";
    };
    name.addEventListener("input", syncSave);
    syncSave();
    save.addEventListener("click", () => {
      const chosen = S.probe.components.find((c) => c.id === picker.value);
      const args = {
        // The address the components were actually read from, not the field --
        // the two are kept equal by the `input` listener above, and this is the
        // one that is true by construction.
        baseUrl: S.probe.baseUrl,
        label: name.value,
        // Both halves of the component or neither. A missing pair is sent as
        // empty strings and refused by Rust, rather than invented here.
        componentId: chosen ? chosen.id : "",
        componentLabel: chosen ? chosen.name : "",
      };
      // Reset at submit, like the Add Host form: a submitted field must not
      // ride the re-render as an unapplied edit.
      name.value = "";
      S.probe = null;
      mutate("settings_save_status_vendor", args);
    });
    found.appendChild(actionRow(save));
  }

  return options.addOnly ? [add] : [list, add];
}

/**
 * OpenClaw's live half: the status row and the Device Pairing block, painted
 * below the source's steps (the gateway URL and the optional bearer token are
 * the steps; see `walkEditor`).
 *
 * This is the only part of Settings built from *live* session state, which is
 * why every mutation re-renders from the `{status, settings}` answer like the
 * rest of the surface -- saving a URL restarts the session, and the status row
 * has to show what that produced.
 */
function openclawPairing(t) {
  const pairing = group(t.pairingHeading);

  const status = node("div", "row");
  status.dataset.row = "status";
  const statusValue = node("span", "result", t.status.text);
  statusValue.style.color = t.status.color;
  status.append(node("span", "lbl", t.statusLabel), node("span", "grow"), statusValue);
  pairing.appendChild(status);

  if (t.deviceId) {
    const device = node("div", "row");
    device.dataset.row = "device";
    // Selectable: the operator reads this fingerprint off the screen and
    // matches it against the gateway's device list.
    const value = node("span", "link-url", t.deviceId);
    device.append(node("span", "lbl", t.deviceLabel), node("span", "grow"), value);
    pairing.appendChild(device);
  } else {
    // Not an empty Device ID row: no key has been minted, and a blank value
    // would claim an identity that does not exist.
    pairing.appendChild(help(t.noDeviceLabel));
  }

  if (t.pairing) {
    const block = node("div", "stack");
    block.dataset.row = "pairing";
    block.appendChild(help(t.pairing.explanation));
    if (t.pairing.command) {
      const command = node("code", "oc-command", t.pairing.command);
      block.appendChild(command);
    }
    // The gateway's own remediation text, shown verbatim when it sent any.
    if (t.pairing.hint) block.appendChild(help(t.pairing.hint));
    const retry = button(t.pairing.retryLabel, "retry");
    retry.addEventListener("click", () => mutate("settings_openclaw_retry", {}));
    block.appendChild(actionRow(retry));
    pairing.appendChild(block);
  }

  return pairing;
}

/** How often the About page re-asks Rust where the update stands.
 *
 *  Only while that tab is open, and only in Tauri. The check itself runs once
 *  at launch and once per press of the button below -- this timer is a *read*,
 *  not a poll of the release server, and it exists because a download that
 *  takes thirty seconds must not leave the group frozen on "Downloading...".
 *  Rust never pushes: there is not one `emit` in the shell, and an updater is
 *  no reason to introduce the first. */
const UPDATE_POLL_MS = 1500;
let updateTimer = null;

/** Repaints the Updates group from one of the three `update_*` answers.
 *
 *  All three return the SAME shape the settings payload carries at
 *  `about.updates`, so this is a patch of one branch rather than a second
 *  rendering path. `null` means there was nobody to ask (a plain browser, the
 *  Playwright suite with no stub for this command) -- and then nothing is
 *  painted, because a state Rust never produced would be this file inventing
 *  one. */
async function callUpdate(command) {
  const updates = await callRust(command);
  if (!updates || !S.view) return;
  // Cheap identity check: this runs on a timer, and rebuilding the tab's DOM
  // every 1.5s would fight a click that is mid-press.
  if (JSON.stringify(S.view.about.updates) === JSON.stringify(updates)) return;
  S.view.about.updates = updates;
  // A manual re-check can find (or clear) an offer mid-session; the list's
  // badge follows the same payload, in Rust's words.
  const about = S.view.nav.groups.flatMap((g) => g.items).find((i) => i.page === "about");
  if (about && (about.badge ?? null) !== (updates.badge ?? null)) {
    about.badge = updates.badge ?? null;
    renderNav();
  }
  if (S.page === "about") renderBody();
}

function startUpdatePolling() {
  stopUpdatePolling();
  updateTimer = setInterval(() => {
    if (settingsOpen && S.page === "about") callUpdate("update_status");
  }, UPDATE_POLL_MS);
}

function stopUpdatePolling() {
  if (updateTimer === null) return;
  clearInterval(updateTimer);
  updateTimer = null;
}

/** Render the small Markdown subset used in release notes as safe DOM nodes.
 * URLs remain selectable text, like About's other URLs; no HTML is interpreted
 * and unsupported Markdown remains readable text. */
function releaseNotes(markdown) {
  const notes = node("div", "update-notes");
  const inline = (parent, value) => {
    const tokens = /https?:\/\/[^\s<]+|`([^`\n]+)`|\*\*([^*\n]+)\*\*|(?<![\p{L}\p{N}_])__([^_\n]+)__(?![\p{L}\p{N}_])|\*([^*\n]+)\*|(?<![\p{L}\p{N}_])_([^_\n]+)_(?![\p{L}\p{N}_])|\[([^\[\]\n]+)\]\(([^()\n]+)\)/gu;
    let end = 0;
    for (const match of value.matchAll(tokens)) {
      parent.append(document.createTextNode(value.slice(end, match.index)));
      if (match[1]) parent.append(node("code", "", match[1]));
      else if (match[2] || match[3]) parent.append(node("strong", "", match[2] || match[3]));
      else if (match[4] || match[5]) parent.append(node("em", "", match[4] || match[5]));
      else parent.append(document.createTextNode(match[6] ? `${match[6]} (${match[7]})` : match[0]));
      end = match.index + match[0].length;
    }
    parent.append(document.createTextNode(value.slice(end)));
  };
  let paragraph = null, lists = [], fence = null, code = null, headingLevel = null;
  for (const line of markdown.replace(/\r\n?/g, "\n").split("\n")) {
    if (fence) {
      const close = line.trim();
      if (close.length >= fence.length && [...close].every(char => char === fence[0])) {
        fence = null;
      } else code.append(document.createTextNode((code.childNodes.length ? "\n" : "") + line));
      continue;
    }
    const fenced = line.match(/^\s{0,3}(`{3,}|~{3,})/);
    if (fenced) {
      paragraph = null;
      lists = [];
      fence = fenced[1];
      const pre = node("pre");
      code = node("code");
      pre.append(code);
      notes.append(pre);
      continue;
    }
    if (!line.trim()) { paragraph = null; continue; }
    const heading = line.match(/^\s{0,3}(#{1,6})\s+(.+?)\s*$/);
    if (heading) {
      // About and Updates already establish the page hierarchy.
      headingLevel ??= heading[1].length;
      const title = node(`h${Math.min(6, Math.max(3, 3 + heading[1].length - headingLevel))}`);
      inline(title, heading[2].replace(/\s+#+\s*$/, ""));
      notes.append(title);
      paragraph = null;
      lists = [];
      continue;
    }
    const item = line.match(/^(\s*)(?:([-+*])|(\d+)[.)])\s+(.+)$/);
    if (item) {
      const indent = item[1].replace(/\t/g, "    ").length, tag = item[3] ? "ol" : "ul";
      while (lists.length && (lists.at(-1).indent > indent ||
        (lists.at(-1).indent === indent && lists.at(-1).tag !== tag))) lists.pop();
      if (!lists.length || lists.at(-1).indent < indent) {
        const list = node(tag);
        if (tag === "ol") list.start = Number(item[3]);
        (lists.at(-1)?.item || notes).append(list);
        lists.push({indent, tag, list});
      }
      const entry = node("li");
      inline(entry, item[4]);
      lists.at(-1).list.append(entry);
      lists.at(-1).item = entry;
      paragraph = null;
      continue;
    }
    if (lists.length && /^\s+/.test(line)) {
      inline(lists.at(-1).item, " " + line.trim());
      continue;
    }
    lists = [];
    if (!paragraph) { paragraph = node("p"); notes.append(paragraph); }
    inline(paragraph, (paragraph.childNodes.length ? " " : "") + line.trim());
  }
  return notes;
}

/** The Updates group: one sentence, whatever notes came with the offer, and
 *  the buttons Rust said to draw.
 *
 *  Neither button is ever rendered disabled. Rust sends a label or `null`, and
 *  `null` means the control must not exist -- a greyed-out "Install" invites a
 *  click that does nothing, and both moments it is withheld (before the first
 *  check has settled, and while a download is running) are moments where the
 *  honest answer is "not yet", not "no". */
function updatesGroup(u) {
  const box = group(u.heading);
  box.dataset.group = "updates";
  const status = node("p", "update-status", u.status.text);
  status.tabIndex = 0;
  // Rust's colour, assigned through the CSSOM -- a `style=""` attribute is
  // blocked by `style-src 'self'`. Green/amber/red mean what they mean on the
  // cards, and this file does not choose between them.
  status.style.color = u.status.color;
  const notes = node("div", "update-notes-slot");
  if (u.notes) notes.tabIndex = 0;
  if (u.notes) notes.appendChild(releaseNotes(u.notes));

  const controls = [];
  if (u.installLabel) {
    const install = button(u.installLabel, "install-update");
    install.addEventListener("click", () => callUpdate("update_install"));
    controls.push(install);
  }
  if (u.checkLabel) {
    const check = button(u.checkLabel, "check-updates");
    check.addEventListener("click", () => callUpdate("update_check"));
    controls.push(check);
  }
  const actions = actionRow(...controls);
  actions.classList.add("update-controls");
  box.appendChild(actions);

  box.append(status, help(u.help), notes);
  return box;
}

function aboutTab(t) {
  const box = group(null);
  box.append(
    node("h2", "about-name", t.name),
    node("p", "dim", t.version),
    node("p", "about-tagline", t.tagline)
  );
  // Each link is a real button named by Rust's label; pressing it sends only
  // the INDEX to `open_about_link`, and Rust opens the URL it holds at that
  // index. The URL beside it stays selectable text, never an anchor, so the
  // cockpit's own webview can never navigate away from the app.
  t.links.forEach((link, index) => {
    const row = node("div", "link-row");
    const open = node("button", "link-label link-open", link.label);
    open.type = "button";
    open.addEventListener("click", async () => {
      try { await callRust("open_about_link", { index }); }
      catch (error) { $s("settingsStatus").textContent = String(error); }
    });
    row.append(open, node("span", "link-url", link.url));
    box.appendChild(row);
  });
  box.appendChild(node("p", "dim", t.copyright));
  return [box, updatesGroup(t.updates)];
}

function advanced(...content) {
  return disclosure("connection-advanced", S.view.connections.advancedLabel, ...content);
}

function disclosure(className, summary, ...content) {
  const details = node("details", className);
  details.append(node("summary", null, summary), ...content);
  return details;
}

/** Whether leaving now would lose something. `ticks` counts parts ticked in a
 *  source's steps too, which only Escape asks about; a source's page always
 *  counts its own. */
const unsaved = (ticks) => unappliedEdits().length > 0 ||
    // A tile's page saves as it goes: only a refused value is left to lose.
    (isTilePage(S.page) && window.soladorTileSettings.refused()) ||
    Array.from(document.querySelectorAll('#settings input[type="password"]')).some(el => el.value) ||
    // A key typed in a walk lives in `walk.secret` once its step is left, and
    // so does a value typed into one of its inputs.
    Boolean(S.walk?.secret) || walkInputsEdited(S.walk) ||
    (S.walk?.form && S.walk.forgetKey) || (ticks || S.walk?.form) && walkPicksEdited(S.walk);

/** While the unsaved question is up, whether it was asked with `ticks`. */
let asking = null;

function dismissQuestion() {
  asking = null;
  $s("settingsConfirm").hidden = true;
  $s("settingsConfirm").replaceChildren();
}

/** Takes the question down once there is nothing left to lose: the change was
 *  undone, or saved, with the question still up. */
function settleQuestion() {
  if (asking && !unsaved(asking.ticks)) dismissQuestion();
}

/** The last control used on the page, for focus to go back to. */
let lastUsed = null;

// Navigation never serializes a draft or a password. Keep the current DOM
// alive until the operator either returns to it or explicitly discards it.
function navigate(next, { ticks = false } = {}) {
  // What is typed in a tile's field is saved on the way out, and Rust may
  // refuse it.
  if (isTilePage(S.page)) window.soladorTileSettings.commit().then(() => leave(next, ticks));
  else leave(next, ticks);
}

function leave(next, ticks) {
  if (!unsaved(ticks)) { dismissQuestion(); next(); return; }
  // The question sits above the page it is about, which the list may be hiding.
  showPane("page");
  const labels = S.view.connections;
  const box = $s("settingsConfirm");
  const heading = node("h2", "group-hdr", labels.unsavedHeading);
  const keep = button(labels.keepLabel, "primary");
  const discard = button(labels.discardLabel, "discard");
  asking = { ticks };
  keep.addEventListener("click", () => {
    dismissQuestion();
    if (lastUsed?.isConnected) lastUsed.focus();
    else focusHeading();
  });
  discard.addEventListener("click", () => { dismissQuestion(); next(); });
  box.replaceChildren(heading, help(labels.unsavedHelp), actionRow(keep, discard));
  box.hidden = false;
  box.setAttribute("role", "alert");
  keep.focus();
}

/** The row a `source:` page is for, or undefined once it is gone. */
const sourceRow = (page) => S.view.connections.rows.find((row) => `source:${row.id}` === page);

/** What a source's page edits. A saved account's page is its card (repos, pause,
 *  organizations); the card's own "Token and organizations…" opens the steps. */
function editorFor(page) {
  const row = sourceRow(page);
  if (!row) return null;
  return row.kind === "account" ? { ...row, walk: undefined, card: true } : { ...row };
}

/** Puts a page on screen, dropping everything typed or fetched on the last one.
 *  `editor` names what an id alone cannot: a blank form, an account's steps. */
function showPage(page, { route = null, editor = null } = {}) {
  S.page = page;
  S.editor = editor || editorFor(page);
  S.route = route;
  S.walk = null;
  S.probe = null;
  S.change = null;
  S.search = {};
  S.openRepos = new Set();
  S.refused = {};
  S.hostToken = null;
  S.status = "";
  showPane("page");
  render();
  if (settingsOpen) scrollTo(0, 0);
  revealCurrent();
}

/** The page last asked for: an earlier one still waiting for a reading is
 *  dropped. */
let going = null;

/** `showPage` and then `land`, asking first when something on this page is
 *  unsaved. */
function visit(page, options, land) {
  navigate(async () => {
    const asked = (going = {});
    // A tile's page saves without Settings' own payload, which the other pages
    // are painted from (Refresh rates lists what was just changed there).
    if (isTilePage(S.page) && !isTilePage(page)) {
      let view = null;
      try { view = await callRust("settings_view", {}, "sample-settings.json"); }
      catch (error) { console.error("settings_view failed:", String(error?.message ?? error)); }
      // Settings closed, or another page chosen, while this was read.
      if (going !== asked || !settingsOpen) return;
      if (view) S.view = view;
    }
    showPage(page, options);
    land();
  });
}

/** Opens a page from a button on this one. What was pressed goes with it, so
 *  focus moves to `options.focus` or the heading; a source's steps then move it
 *  on to the control to use first. */
function goTo(page, options = {}) {
  visit(page, options, () => focusSetting(options.focus));
}

/** Moves to one setting of a tile's page, by its field's id or as
 *  `cadence:<key>`; to the page's heading without one. */
function focusSetting(setting) {
  const at = setting && document.getElementById(`tile-${setting.replace(":", "-")}`);
  if (!at) { focusHeading(); return; }
  at.focus({ preventScroll: true });
  at.scrollIntoView({ block: "center" });
}

/** Opens `entry`'s editor on the page it belongs to: its own once it is saved,
 *  Add source until then. The filtered list it was opened from is kept. */
function openConnection(entry) {
  const saved = S.view.connections.rows.find((row) =>
    entry.entityId ? row.id === entry.id : row.kind === entry.kind && !row.entityId);
  const page = entry.kind === "unattributed" ? "sources" : saved ? `source:${saved.id}` : "add-source";
  // An added source with one configuration has a page of its own, whichever
  // list it was chosen from.
  goTo(page, { route: S.route, editor: saved && !entry.entityId ? null : { ...entry } });
}

// A host's agent-release line (#489), painted the same in the host's editor and
// on its Sources row (#865). The state's name, the sentence and the colour are
// all Rust's (`viewmodel::agent_release`); the colour goes on through the CSSOM
// because a `style=""` attribute is blocked by the CSP.
function agentReleaseLine(release) {
  const line = node("span", "agent-release", release.text);
  line.dataset.state = release.state;
  line.style.color = release.color;
  return line;
}

function connectionButton(entry, cls) {
  const b = button("", cls);
  b.dataset.connection = entry.id || entry.kind;
  b.dataset.kind = entry.kind;
  const text = node("span", "connection-copy");
  text.append(node("span", "connection-title", entry.title));
  if (entry.identity) text.appendChild(node("span", "connection-identity", entry.identity));
  text.appendChild(node("span", "connection-feeds", entry.feeds));
  // A host's row ends with where its agent stands against the newest release;
  // only a host row carries one.
  if (entry.agentRelease) text.appendChild(agentReleaseLine(entry.agentRelease));
  b.append(text);
  if (entry.status) {
    const state = node("span", "connection-state", entry.status.text);
    state.style.color = entry.status.color;
    b.appendChild(state);
  }
  // A row opens its own page; a catalog option that is not saved yet has no
  // page and opens its blank steps.
  b.addEventListener("click", () => {
    if (entry.id) goTo(`source:${entry.id}`, { route: S.route });
    else openConnection(entry);
  });
  return b;
}

function connectionsTab(t) {
  const matchesKind = entry => !S.route?.kinds?.length || S.route.kinds.includes(entry.kind);
  // A route that names rows (the overview's "Sources · N" chip) lists those
  // rows and nothing else, whatever their kind.
  const matches = entry => matchesKind(entry) && (!S.route?.rows || S.route.rows.includes(entry.id));
  const rows = t.rows.filter(matches);
  const adding = S.page === "add-source";
  const heading = node("div", "connection-heading row");
  const title = node("div", "stack");
  title.append(node("h2", null, adding ? t.catalogHeading : S.route?.heading || t.heading),
    help(adding ? t.catalogHelp : S.route?.help || t.summary));
  heading.append(title, node("span", "grow"));
  if (S.route) {
    const all = button(t.allLabel, "all-connections");
    all.addEventListener("click", () => goTo("sources"));
    heading.append(all);
  }
  if (adding) {
    const catalog = node("div", "connection-catalog");
    for (const entry of t.catalog.filter(matchesKind)) {
      // Providers have one persisted configuration; the catalog opens that
      // same editor, while accounts/hosts/status pages can be added again.
      const existing = t.rows.find(row => row.kind === entry.kind && !row.entityId);
      catalog.appendChild(connectionButton(existing || entry, "connection-option"));
    }
    return [heading, catalog];
  }
  const add = button(t.addLabel, "primary connection-add");
  add.addEventListener("click", () => goTo("add-source", { route: S.route }));
  heading.appendChild(add);
  const list = node("div", "connection-list");
  if (S.route) {
    // A tile's own Manage source list: one tile, so a heading would repeat the
    // page's own.
    for (const entry of rows) list.appendChild(connectionButton(entry, "connection-row"));
  } else {
    // Rust decides the groups, their words and their order; this paints them.
    const byId = new Map(t.rows.map(row => [row.id, row]));
    for (const group of t.groups) {
      const section = node("div", "connection-group");
      section.dataset.group = group.id;
      section.appendChild(node("h3", null, group.heading));
      for (const id of group.rows) {
        if (byId.has(id)) section.appendChild(connectionButton(byId.get(id), "connection-row"));
      }
      if (section.childElementCount > 1) list.appendChild(section);
    }
    // A row no group names is still a source: it is painted after the groups,
    // under no heading, rather than dropped from the page.
    const grouped = new Set(t.groups.flatMap(group => group.rows));
    for (const entry of rows) {
      if (!grouped.has(entry.id)) list.appendChild(connectionButton(entry, "connection-row"));
    }
  }
  if (!rows.length) list.appendChild(help(S.route?.empty || t.empty));
  const page = [heading, list];
  if (S.view.accounts.unattributed.length && !S.route?.rows && matchesKind({kind:"account"})) {
    const orphaned = button(t.unattributedLabel, "connection-orphans");
    orphaned.addEventListener("click", () => openConnection({ kind: "unattributed", title: t.unattributedLabel }));
    page.push(orphaned);
  }
  page.push(help(t.layoutHelp));
  return page;
}

// MARK: a source's steps

/** The first draft of a source's steps, or of its page (`form`), from what is on
 *  now. A source with one part has nothing to ask, so that part starts picked. */
function startWalk(entry, { form = false } = {}) {
  const { parts } = entry.walk;
  // What each part's inputs hold now, so leaving can tell an edit from a
  // reopened step, and a value is shown before it is ever sent.
  const inputs = Object.fromEntries(
    parts.flatMap(part => (part.inputs || []).map(input => [input.id, input.value])),
  );
  // A source whose parts are all set up together (GitHub's token and
  // organizations) has nothing to pick: the alternative to Finish is Remove.
  const fixed = entry.walk.pick === false;
  const on = parts.filter(part => fixed || part.on || parts.length === 1).map(part => part.id);
  return {
    kind: entry.kind,
    form,
    // The page's own: the tile sources whose offer was unticked, the details
    // left open, the question Save or Remove is asking (`{removing, from}`),
    // and whether a save is waiting for its answer.
    noTile: new Set(),
    open: new Set(),
    ask: null,
    saving: false,
    // Whether `refusal` is about Remove rather than Save.
    refusedRemoval: false,
    // The row these steps are for, so a draft is never carried onto another
    // account's steps: `null` for a source with one configuration and for an
    // account that has no row until Finish.
    entity: entry.entityId ?? null,
    pick: !fixed,
    picked: new Set(on),
    pickedStart: new Set(on),
    // Rust says so when a source can exist with every part off (Sentry's token
    // alone); otherwise a source is added when one of its parts is on.
    added: entry.walk.added ?? parts.some(part => part.on),
    index: 0,
    secret: "",
    // Two intents, never a credential (#911): forget the stored key, and the
    // address the operator confirmed the stored key may be sent to. The
    // confirmation is for that address alone: editing the address clears it.
    forgetKey: false,
    reuseUrl: "",
    inputs,
    inputsStart: { ...inputs },
    addTile: true,
    // Whether Ready's offer to remove the tiles a save leaves with no source is
    // ticked; it starts ticked, and only `finishWalk` sends it.
    dropTiles: true,
    // What Next refused: a key's own sentence, and each blank required input's
    // by id. `refusal` is Finish's, which Rust worded.
    problem: "",
    problems: {},
    refusal: "",
  };
}

/** Forgets what Next and Finish last refused; a step moved to has none. */
function clearWalkProblems(walk) {
  walk.problem = "";
  walk.problems = {};
  walk.refusal = "";
}

/** Whether `part` asks for nothing an earlier picked part has not already asked:
 *  it has a key or typed values, and every one of them is on an earlier step.
 *  Sentry's two parts share one token and one slug, so they are asked once,
 *  on whichever part is picked first. A part with neither (a plan opt-in) is
 *  never covered, because its step is the consent itself. */
function walkCovered(part, earlier) {
  const inputs = part.inputs || [];
  if (!part.secret && !inputs.length) return false;
  return (!part.secret || earlier.some(item => item.secret)) &&
    inputs.every(input => earlier.some(item => (item.inputs || []).some(seen => seen.id === input.id)));
}

/** The picked parts a step asks for on behalf of, by the id of the step: each
 *  part `walkCovered` folds away is asked on the first earlier step that shares
 *  its key or an input (else the first earlier step), so its help is shown
 *  there rather than dropped with its step. */
function walkFolded(parts, walk) {
  const picked = pickedParts(parts, walk);
  const folded = {};
  picked.forEach((part, index) => {
    const earlier = picked.slice(0, index);
    if (!walkCovered(part, earlier)) return;
    const hosts = earlier.filter((item, at) => !walkCovered(item, earlier.slice(0, at)));
    const shares = item => (part.secret && item.secret) ||
      (part.inputs || []).some(input => (item.inputs || []).some(seen => seen.id === input.id));
    const host = hosts.find(shares) || hosts[0];
    if (host) (folded[host.id] ||= []).push(part);
  });
  return folded;
}

/** What is asked, in order: which parts (when there is a choice), one step per
 *  part picked that has something left to ask, then Ready. A tick changes this
 *  list, so it is derived rather than stored. */
function walkSteps(parts, walk) {
  const picked = pickedParts(parts, walk);
  return [
    ...(parts.length > 1 && walk.pick ? ["pick"] : []),
    ...picked.filter((part, index) => !walkCovered(part, picked.slice(0, index))).map(part => part.id),
    "ready",
  ];
}

const pickedParts = (parts, walk) => parts.filter(part => walk.picked.has(part.id));

/** The address a picked part would send its stored key to, when that is not the
 *  address saved: `""` when nothing needs confirming. Rust words the warning
 *  (`secret.reuse`) and enforces it; this only says when to show it. A key that
 *  is forgotten or replaced is not reused. */
function walkReuseAddress(parts, walk) {
  for (const part of pickedParts(parts, walk)) {
    const reuse = part.secret?.reuse;
    if (!reuse || !part.secret.stored || walk.forgetKey || walk.secret.trim() !== "") continue;
    const now = String(walk.inputs[reuse.input] ?? "").trim();
    if (now !== "" && now !== String(walk.inputsStart[reuse.input] ?? "").trim()) return now;
  }
  return "";
}

/** Whether Finish may be offered before Ready: the source is already added,
 *  something is picked (a removal goes through its Ready step, which names it),
 *  no tile is on offer to add or to remove (Ready is where the operator accepts
 *  or declines one, and Finish would otherwise do it unasked), and every picked part has what
 *  it needs. A key is stored or typed, every
 *  required input is filled, and a part that asks for nothing (a plan
 *  opt-in) was already on, because its step is the consent. Rust's Finish is
 *  still the only validation; a refusal keeps the steps open. */
function walkCanFinish(entryWalk, walk) {
  const { parts, tile } = entryWalk;
  if (!walk.added || !walk.picked.size) return false;
  if (walkTileOffers(parts, tile, walk).length) return false;
  // Ready is where a stored key's reuse at a new address is confirmed.
  if (walkReuseAddress(parts, walk)) return false;
  // Ready is also where a tile a save leaves with no source is offered for
  // removal, ticked: Finish here would take it unasked.
  if (walkTileRemovals(entryWalk, walk).length) return false;
  return pickedParts(parts, walk).every(part => {
    const inputs = part.inputs || [];
    if (!part.secret && !inputs.length) return part.on;
    const keyed = !part.secret || !part.secret.missing || part.secret.stored || walk.secret.trim() !== "";
    return keyed && inputs.filter(input => input.required)
      .every(input => String(walk.inputs[input.id] ?? "").trim() !== "");
  });
}

/** Whether a typed value differs from what the steps opened with. */
const walkInputsEdited = walk =>
  Boolean(walk) && Object.keys(walk.inputs).some(id => walk.inputs[id] !== walk.inputsStart[id]);

/** Whether the ticked parts differ from what the draft opened with. In the
 *  steps a removal (nothing ticked) is not work to lose: it is one press to ask
 *  for again. */
const walkPicksEdited = walk => Boolean(walk) && (walk.form || walk.picked.size > 0) &&
  (walk.picked.size !== walk.pickedStart.size || [...walk.picked].some(id => !walk.pickedStart.has(id)));

/** One typed, non-secret value. It lives in the draft, so it survives Back and
 *  Next, and goes to Rust only at Finish. A blank one Next refused carries
 *  Rust's sentence under it. */
function walkInput(item, walk, onEnter, onEdit = () => {}) {
  const input = item.number ? numberInput(walk.inputs[item.id], 0) : textInput(walk.inputs[item.id]);
  if (item.placeholder) input.placeholder = item.placeholder;
  // Rates are fractional; the default step of 1 would flag 0.106 invalid.
  if (item.number) input.step = "any";
  input.addEventListener("input", () => {
    walk.inputs[item.id] = input.value;
    // A confirmation is for the address it was given for.
    if (walk.reuseUrl && walk.reuseUrl !== input.value.trim()) walk.reuseUrl = "";
    onEdit();
  });
  input.addEventListener("keydown", event => { if (event.key === "Enter") onEnter(); });
  const wrap = field(`walk-${item.id}`, item.label, input);
  if (walk.problems[item.id]) wrap.appendChild(node("p", "help walk-problem", walk.problems[item.id]));
  return wrap;
}

/** A part's last read, as Rust worded it: `{text, attention, detail?}`. A part
 *  that has not been read has no `lastRead` at all, and nothing is painted. */
function lastReadNode(item, className) {
  if (!item.lastRead) return null;
  const line = node("span", `${className}${item.lastRead.attention ? " walk-problem" : ""}`);
  line.dataset.lastRead = item.id;
  line.append(node("span", "walk-lastread-text", item.lastRead.text));
  if (item.lastRead.detail) line.append(" ", node("span", "walk-lastread-detail", item.lastRead.detail));
  return line;
}

/** One part's tick, with its summary, its last read and what blocks it. */
function partTick(part, walk, onChange) {
  const row = node("label", "walk-pick");
  row.dataset.part = part.id;
  const box = checkbox(walk.picked.has(part.id));
  box.addEventListener("change", () => {
    if (box.checked) walk.picked.add(part.id);
    else walk.picked.delete(part.id);
    // A blocked part is tickable only while it is ticked: unticking it blocks it at once.
    if (part.blockedBy) box.disabled = !box.checked;
    onChange();
  });
  const copy = node("span", "walk-pick-copy");
  copy.append(node("span", "walk-pick-title", part.title), node("span", "walk-pick-summary", part.summary));
  const lastRead = lastReadNode(part, "walk-pick-lastread");
  if (lastRead) copy.appendChild(lastRead);
  // Rust says a part cannot be picked until another source is set up. A part
  // that is already on can still be unticked, and the button leads to the
  // source it names, with Rust's words.
  const blocker = part.blockedBy
    && S.view.connections.catalog.find(item => item.kind === part.blockedBy.kind && item.walk);
  if (blocker) {
    box.disabled = !walk.picked.has(part.id);
    const go = button(part.blockedBy.label, "walk-pick-blocked");
    go.dataset.blockedBy = part.blockedBy.kind;
    go.addEventListener("click", event => {
      event.preventDefault();
      openConnection(blocker);
    });
    copy.appendChild(go);
  }
  row.append(box, copy);
  return row;
}

function walkPickStep(parts, walk, onChange) {
  const list = node("div", "walk-picks");
  list.append(...parts.map(part => partTick(part, walk, onChange)));
  return [list];
}

/** The key and the plain inputs `part` asks for, on a step or a page. */
function partFields(part, walk, onEnter, onEdit) {
  const content = [];
  if (part.secret) {
    const input = textInput("", "password");
    input.value = walk.secret;
    input.placeholder = part.secret.placeholder;
    input.dataset.walkFocus = "true";
    input.addEventListener("input", () => { walk.secret = input.value; onEdit(); });
    input.addEventListener("keydown", event => { if (event.key === "Enter") onEnter(); });
    content.push(field("walk-secret", part.secret.label, input));
    if (part.secret.help) content.push(help(part.secret.help));
    if (part.secret.stored) content.push(node("p", "help walk-stored", part.secret.storedLabel));
    // Only while a key is stored. Forgetting and typing a replacement are
    // alternatives, so ticking it empties and locks the field.
    if (part.secret.stored && part.secret.forget) {
      const forget = node("label", "walk-forget");
      const box = checkbox(walk.forgetKey);
      box.dataset.walkForget = "true";
      const lock = () => { input.disabled = box.checked; };
      box.addEventListener("change", () => {
        walk.forgetKey = box.checked;
        if (box.checked) { walk.secret = ""; input.value = ""; }
        lock();
        onEdit();
      });
      lock();
      forget.append(box, node("span", null, part.secret.forget.label));
      content.push(forget, help(part.secret.forget.help));
    }
    if (walk.problem) content.push(node("p", "help walk-problem", walk.problem));
  }
  for (const item of (part.inputs || []).filter(item => !item.advanced)) {
    content.push(walkInput(item, walk, onEnter, onEdit));
  }
  if (part.inputsHelp) content.push(help(part.inputsHelp));
  return content;
}

/** The inputs `part` keeps behind Advanced options, if it has any. */
function partAdvanced(part, walk, onEnter, onEdit) {
  const extra = (part.inputs || []).filter(item => item.advanced);
  if (!extra.length) return [];
  const more = advanced(
    ...extra.map(item => walkInput(item, walk, onEnter, onEdit)),
    ...(part.advancedHelp ? [help(part.advancedHelp)] : []),
  );
  // A value changed or refused in here is open when it is drawn again, or it
  // would be hidden.
  more.open = extra.some(item => walk.problems[item.id] || walk.inputs[item.id] !== walk.inputsStart[item.id]);
  return [more];
}

/** What `parts` still need: the key's own sentence, and each blank required
 *  input's by its id. Rust wrote them all; an optional key has none. */
function partProblems(parts, walk) {
  const keyless = parts.find(part => part.secret?.missing && !part.secret.stored && !walk.secret.trim());
  return {
    problem: keyless ? keyless.secret.missing : "",
    problems: Object.fromEntries(parts.flatMap(part => part.inputs || [])
      .filter(item => item.required && String(walk.inputs[item.id] ?? "").trim() === "")
      .map(item => [item.id, item.required])),
  };
}

/** One part. Its status only ever comes from a source that is already on: a
 *  first walk has read nothing, because reading is what Finish consents to. */
function walkPartStep(part, walk, labels, onEnter, onEdit = () => {}, folded = []) {
  const content = [];
  const rest = [];
  // A part that has a `need` leads with it and keeps the rest of its help
  // behind a details; one that has none (it asks for nothing) shows its help.
  const lead = item => {
    if (!item.need) return content.push(help(item.help));
    content.push(node("p", "walk-need", item.need));
    if (item.help) rest.push(help(item.help));
  };
  lead(part);
  // A part folded into this step asks for the same key and inputs, but has its
  // own requirement (a token the account itself owns), so its need is shown too.
  for (const other of folded) {
    content.push(node("p", "help walk-also", labels.alsoFor.replace("{title}", other.title)));
    lead(other);
  }
  if (part.on && part.status) content.push(node("p", "help walk-status", part.status));
  // The same line the pick row shows, for each part this step carries; a part
  // folded in is named, since the step is not about it alone.
  for (const item of [part, ...folded]) {
    const lastRead = lastReadNode(item, "walk-lastread");
    if (!lastRead) continue;
    const line = node("p", "help walk-lastread-row");
    if (item !== part) line.append(node("strong", "walk-lastread-title", `${item.title}: `));
    line.appendChild(lastRead);
    content.push(line);
  }
  content.push(...partFields(part, walk, onEnter, onEdit));
  if (rest.length) content.push(disclosure("walk-more", labels.moreLabel, ...rest));
  content.push(...partAdvanced(part, walk, onEnter, onEdit));
  return content;
}

/** The Check button on a source's steps: Rust wakes the loops that read it and
 *  answers with each part's line, `{id, title, line: {text, attention, detail?,
 *  note?}}`, and a `summary`. Every word is Rust's. The answer lives on the
 *  draft, so it goes with the steps when they close, and a refreshed payload
 *  rides back with it (`apply`), which is what puts the fresh read on the
 *  parts' own `lastRead` lines. The row's status is configuration and does
 *  not move. */
function walkCheck(entry, walk) {
  const labels = S.view.connections.walkLabels;
  const box = node("div", "walk-check");
  const press = button(labels.checkLabel, "walk-check-button");
  press.addEventListener("click", async () => {
    press.disabled = true;
    press.textContent = labels.checkingLabel;
    try {
      const result = await callRust("settings_check_source", { kind: walk.kind });
      if (!result) return;
      walk.check = result.check ? { kind: walk.kind, ...result.check } : null;
      await apply(result);
    } finally {
      press.disabled = false;
      press.textContent = labels.checkLabel;
    }
  });
  const row = node("div", "row walk-check-row");
  row.append(press, node("span", "help walk-check-help", labels.checkHelp));
  box.appendChild(row);
  const check = walk.check?.kind === walk.kind ? walk.check : null;
  if (check) {
    const result = node("div", "walk-check-result");
    result.setAttribute("aria-live", "polite");
    result.appendChild(node("p", "help walk-check-summary", check.summary));
    for (const part of check.parts) {
      const line = node("p", `help walk-check-line${part.line.attention ? " walk-problem" : ""}`);
      line.dataset.check = part.id;
      line.append(node("strong", "walk-check-title", `${part.title}: `), part.line.text);
      if (part.line.detail) line.append(" ", part.line.detail);
      if (part.line.note) line.append(" ", part.line.note);
      result.appendChild(line);
    }
    box.appendChild(result);
  }
  return box;
}

/** The tiles Ready offers: one for each picked part that has none, by tile
 *  source. A part may name its own tile; the rest use the source's. */
function walkTileOffers(parts, tile, walk) {
  const offers = [];
  for (const part of pickedParts(parts, walk)) {
    const offer = part.tile || tile;
    if (!offer.present && !offers.some(seen => seen.source === offer.source)) offers.push(offer);
  }
  return offers;
}

/** The tiles Ready offers to remove: the candidates Rust named (the tiles only
 *  this source feeds) whose tile source no picked part still feeds. Removing
 *  the source offers every candidate; unticking parts offers only a tile source
 *  a part that was on when the steps opened fed, since a part that was already
 *  off is not being unticked. Only a source that is already added has a tile to
 *  take back. */
function walkTileRemovals(entryWalk, walk) {
  if (!walk.added) return [];
  const sourceOf = part => (part.tile || entryWalk.tile).source;
  const fed = new Set(pickedParts(entryWalk.parts, walk).map(sourceOf));
  const was = new Set(entryWalk.parts.filter(part => part.on).map(sourceOf));
  const removing = !walk.picked.size;
  return (entryWalk.removeTiles || []).filter(item => !fed.has(item.source) && (removing || was.has(item.source)));
}

/** The tick that removes `removals` with the save, in Rust's sentence: one tick
 *  covers every tile, and Rust's noun names each. */
function walkRemoveTick(removals, walk, labels) {
  const offer = node("label", "walk-tile walk-remove-tile");
  const box = checkbox(walk.dropTiles);
  box.addEventListener("change", () => { walk.dropTiles = box.checked; });
  const nouns = removals.map(item => item.noun).join(labels.removeTilesJoin);
  offer.append(box, node("span", null, labels.removeTiles.replace("{tiles}", nouns)));
  return offer;
}

/** A stored key about to go to an address it was not saved for: Rust's warning,
 *  and a box that confirms this address only. Nothing otherwise. */
function reuseConfirm(parts, walk, onChange) {
  const address = walkReuseAddress(parts, walk);
  if (walk.reuseUrl !== address) walk.reuseUrl = "";
  if (!address) return [];
  const { reuse } = pickedParts(parts, walk).find(part => part.secret?.reuse).secret;
  const confirm = node("label", "walk-reuse");
  const box = checkbox(walk.reuseUrl === address);
  box.dataset.walkReuse = "true";
  box.addEventListener("change", () => { walk.reuseUrl = box.checked ? address : ""; onChange(); });
  confirm.append(box, node("span", null, reuse.label));
  return [node("p", "help walk-problem walk-reuse-warning", reuse.warning), confirm];
}

/** Whether a stored key's new address still waits for that confirmation. */
const reuseUnconfirmed = (parts, walk) => walkReuseAddress(parts, walk) !== walk.reuseUrl;

function walkReadyStep(entryWalk, walk, labels) {
  const { parts, tile } = entryWalk;
  const removals = walkTileRemovals(entryWalk, walk);
  if (!walk.picked.size) {
    const content = [help(entryWalk.removeHelp || labels.removeHelp)];
    // A removal says what happens to the tile either way: the tick, or Rust's
    // sentence for why there is none to offer.
    if (removals.length) content.push(walkRemoveTick(removals, walk, labels));
    else if (entryWalk.removeKeeps) content.push(help(entryWalk.removeKeeps));
    return content;
  }
  const summary = node("ul", "walk-summary");
  for (const part of parts) {
    const on = walk.picked.has(part.id);
    // A part that was on and is now unticked is turned off by Finish; one that
    // never was has nothing to say beyond "not set up".
    const turnsOff = !on && part.on;
    summary.appendChild(node("li", on ? null : turnsOff ? "walk-off walk-turns-off" : "walk-off",
      on ? `\u2713 ${part.ready}`
        : `\u2014 ${part.ready}: ${turnsOff ? labels.turnsOff : labels.notSetUp}`));
  }
  const content = [help(labels.readyHelp), summary];
  content.push(...reuseConfirm(parts, walk, render));
  const offers = walkTileOffers(parts, tile, walk);
  if (offers.length) {
    const offer = node("label", "walk-tile");
    const box = checkbox(walk.addTile);
    box.addEventListener("change", () => { walk.addTile = box.checked; });
    // One tick covers every tile offered; the sentence names each.
    const text = offers.length === 1
      ? offers[0].label
      : `Add ${offers.map(item => item.noun).join(" and ")}`;
    offer.append(box, node("span", null, text));
    content.push(offer);
  }
  if (removals.length) content.push(walkRemoveTick(removals, walk, labels));
  return content;
}

/** Hands a draft to Rust in one call, the only one that writes a source. `null`
 *  when the call itself failed, with the status line saying so. */
async function sendSource(entry, walk) {
  const { parts } = entry.walk;
  const picked = pickedParts(parts, walk);
  // The two intents of a key, sent only when chosen and never the key itself.
  const forgetKey = walk.forgetKey && picked.some(part => part.secret?.stored && part.secret.forget);
  const reuseUrl = reuseUnconfirmed(parts, walk) ? "" : walk.reuseUrl;
  // The tiles Rust named that this save leaves with no source, unless declined.
  const removeTiles = walk.dropTiles ? walkTileRemovals(entry.walk, walk).map(item => item.id) : [];
  // Only a picked part's inputs are sent; an unpicked part's are forgotten.
  const inputs = Object.fromEntries(
    picked.flatMap(part => (part.inputs || []).map(input => [input.id, walk.inputs[input.id]])),
  );
  // A page turns parts on one at a time, so it names the ones whose tile to add.
  const tilesFor = walk.form
    ? pageTileOffers(entry.walk, walk).filter(offer => !walk.noTile.has(offer.tile.source)).map(offer => offer.part)
    : [];
  try {
    return await callRust("settings_save_source", {
      kind: walk.kind,
      // The account this draft is for; absent from a source with one
      // configuration, and null for an account Finish creates.
      ...("row" in entry.walk ? { row: entry.walk.row } : {}),
      parts: picked.map(part => part.id),
      secret: picked.some(part => part.secret) && walk.secret ? walk.secret : null,
      // Left out for a source with none, so its call is the one it always was.
      ...(Object.keys(inputs).length ? { inputs } : {}),
      addTile: walk.form ? tilesFor.length > 0 : walk.addTile,
      ...(tilesFor.length ? { addTilesFor: tilesFor } : {}),
      // Sent only when there is something to remove, as `inputs` is, so every
      // call that offers none is the call it always was.
      ...(removeTiles.length ? { removeTiles } : {}),
      ...(forgetKey ? { forgetKey: true } : {}),
      ...(reuseUrl ? { reuseUrl } : {}),
    });
  } catch {
    S.status = S.view.connections.saveFailed;
    return null;
  }
}

/** The steps' Finish. A refusal leaves them open with the choices and the key
 *  intact. */
async function finishWalk(entry, control) {
  const walk = S.walk;
  control.disabled = true;
  // What Next or an earlier Finish refused is stale once Finish is tried again.
  clearWalkProblems(walk);
  const picked = pickedParts(entry.walk.parts, walk);
  const previous = new Set(S.view.connections.rows.map(row => row.id));
  const result = await sendSource(entry, walk);
  if (!result) {
    control.disabled = false;
    // Repaint so the walk shows no refusal beside the failure. The operator may
    // be on another page by now, with something typed there.
    renderKeepingEdits();
    return;
  }
  if (!result.saved) walk.refusal = result.status || "";
  // A page of rows chosen by Rust (the overview's setup chip) is Rust's to
  // choose again: the saved row may no longer belong on it.
  const fresh = result.saved && S.walk === walk && S.route?.rows && S.routeAsk
    ? await callRust("settings_view", { route: S.routeAsk }, "sample-settings.json") : null;
  // Only while these steps are still on screen: an operator who has gone to
  // another page stays there, with what they typed.
  if (result.saved && S.walk === walk) {
    S.walk = null;
    S.page = "sources";
    S.editor = null;
    if (fresh?.connectionRoute) S.route = fresh.connectionRoute;
    // An account that is still there lands on its card, where its repos are
    // tracked; a removal lands on the list.
    if (picked.length && "row" in entry.walk) {
      const rows = result.settings.connections.rows;
      const saved = walk.entity
        ? rows.find(row => row.entityId === walk.entity)
        : rows.find(row => row.kind === walk.kind && !previous.has(row.id));
      if (saved) {
        S.page = `source:${saved.id}`;
        S.editor = { ...saved, walk: undefined, card: true };
      }
    }
  }
  apply(result);
  if (result.saved) revealCurrent();
}

/** The steps of a source that has any. A source with one configuration has
 *  its steps on the catalog entry, which its row and Add source both open; a
 *  source with rows (GitHub) carries its own `walk` on each row, filled from
 *  that row, and Add source opens the catalog's blank one. */
function walkEditor(entry) {
  const labels = S.view.connections.walkLabels;
  const { parts } = entry.walk;
  // One draft per row: steps opened on another account start from that one.
  if (S.walk && S.walk.entity !== (entry.entityId ?? null)) S.walk = null;
  S.walk ||= startWalk(entry);
  const walk = S.walk;
  const steps = walkSteps(parts, walk);
  const step = steps[walk.index];
  const part = parts.find(item => item.id === step);

  const progress = node("p", "walk-step");
  const paintProgress = () => {
    progress.textContent = labels.step
      .replace("{title}", entry.title)
      .replace("{n}", walk.index + 1)
      .replace("{total}", walkSteps(parts, walk).length);
  };
  paintProgress();

  const advance = () => {
    const { problem, problems } = partProblems(part ? [part] : [], walk);
    clearWalkProblems(walk);
    if (problem || Object.keys(problems).length) {
      walk.problem = problem;
      walk.problems = problems;
      render();
      return;
    }
    walk.index += 1;
    render();
  };

  // A removal is the Ready step of an added source with nothing picked.
  const removing = step === "ready" && !walk.picked.size;
  const forward = step === "ready"
    ? button(removing ? labels.removeFinishLabel : labels.finishLabel, "primary walk-finish")
    : button(labels.nextLabel, "primary walk-next");
  forward.dataset.walkFocus = "true";
  if (step === "ready") forward.addEventListener("click", () => finishWalk(entry, forward));
  else forward.addEventListener("click", advance);
  // An added source may have everything unticked: that is how it is removed.
  // Ready's Finish waits for the operator to confirm a stored key's new address.
  const unconfirmed = () => step === "ready" && reuseUnconfirmed(parts, walk);
  const allowForward = () => {
    forward.disabled = (step === "pick" && !walk.picked.size && !walk.added) || unconfirmed();
  };
  allowForward();

  // Finish beside Next, once an added source's picked parts already have
  // everything they need; it sends what Ready's Finish would.
  const early = button(labels.finishLabel, "walk-finish-early");
  early.addEventListener("click", () => finishWalk(entry, early));
  const allowEarly = () => { early.hidden = step === "ready" || !walkCanFinish(entry.walk, walk); };
  allowEarly();

  const heading = step === "pick" ? labels.pickHeading
    : step !== "ready" ? part.title
    : walk.picked.size ? labels.readyHeading : labels.removeTitle.replace("{title}", entry.walk.removeName ?? entry.title);
  const content = step === "pick"
    ? walkPickStep(parts, walk, () => { paintProgress(); allowForward(); allowEarly(); })
    : step === "ready" ? walkReadyStep(entry.walk, walk, labels)
    : walkPartStep(part, walk, labels, advance, allowEarly, walkFolded(parts, walk)[part.id] || []);

  const cancel = button(labels.cancelLabel, "walk-cancel");
  cancel.addEventListener("click", () => goTo("sources"));
  const actions = node("div", "row walk-actions");
  actions.appendChild(cancel);
  // A one-part source's steps are just Ready once Remove clears the picks.
  if (walk.added && walk.index === 0 && step !== "ready") {
    const remove = button(labels.removeLabel, "discard walk-remove");
    remove.addEventListener("click", () => {
      walk.picked.clear();
      walk.secret = "";
      clearWalkProblems(walk);
      walk.index = walkSteps(parts, walk).length - 1;
      render();
    });
    actions.appendChild(remove);
  }
  // An existing account's repos are tracked on its card, not in these steps.
  if (entry.walk.cardLabel && walk.index === 0 && step !== "ready") {
    const card = button(entry.walk.cardLabel, "walk-card");
    card.addEventListener("click", () => openConnection({ ...entry, walk: undefined, card: true }));
    actions.appendChild(card);
  }
  actions.appendChild(node("span", "grow"));
  if (walk.index > 0) {
    const back = button(labels.backLabel, "walk-back");
    back.addEventListener("click", () => {
      clearWalkProblems(walk);
      walk.index -= 1;
      render();
    });
    actions.appendChild(back);
  }
  actions.append(early, forward);

  const page = node("div", "walk");
  page.dataset.step = step;
  // Finish's refusal, where Finish is: the top bar's status line is too small
  // and too far to be the only place it is said.
  const refusal = walk.refusal ? [node("p", "help walk-problem", walk.refusal)] : [];
  const check = entry.walk.checkable && step !== "ready" ? [walkCheck(entry, walk)] : [];
  page.append(progress, node("h2", null, heading), ...check, ...content, ...refusal, actions);
  // A render replaces the page, so keyboard focus would fall back to the top.
  // Only if nothing in the new page has taken it since: the frame can land after
  // the operator (or a fast test) has already clicked into another field, and
  // moving focus then sends what they are typing into the wrong input.
  requestAnimationFrame(() => {
    // The heading is only where focus waits for this.
    const at = document.activeElement;
    if (page.contains(at) && at !== page.querySelector("h2")) return;
    // Chosen from the list, where the operator may be moving on by keyboard.
    if ($s("settingsTabs").contains(document.activeElement)) return;
    // From the heading, the page stays at its top: the control may be far down.
    page.querySelector("[data-walk-focus]")?.focus({ preventScroll: page.contains(at) });
  });
  // OpenClaw's status and Device Pairing are live session state, not a step:
  // they sit below the steps whichever step is open.
  return entry.kind === "openclaw" ? [page, openclawPairing(S.view.openclaw)] : [page];
}

// MARK: an added source's page

/** The tiles the page offers to add: one for each part being turned on that has
 *  none, as `{part, tile}`. A part that was already on offers nothing, because
 *  its tile was taken off the overview on purpose. */
function pageTileOffers(entryWalk, walk) {
  const offers = [];
  for (const part of pickedParts(entryWalk.parts, walk)) {
    const tile = part.tile || entryWalk.tile;
    if (part.on || tile.present || offers.some(seen => seen.tile.source === tile.source)) continue;
    offers.push({ part: part.id, tile });
  }
  return offers;
}

/** What more than one part asks for: a key, and inputs by id. The page asks for
 *  those once, above the parts. A source with one part asks for everything
 *  there, since it has no parts to put them under. */
function sharedFields(parts) {
  const all = parts.length === 1;
  const many = has => all || parts.filter(has).length > 1;
  const key = many(part => part.secret);
  const ids = new Set(parts.flatMap(part => part.inputs || []).map(input => input.id)
    .filter(id => many(part => (part.inputs || []).some(input => input.id === id))));
  return { key, ids };
}

/** `part` with only the fields asked above the parts, or only its own. */
function fieldsOf(part, shared, above) {
  const inputs = (part.inputs || []).filter(input => shared.ids.has(input.id) === above);
  return {
    ...part,
    secret: shared.key === above ? part.secret : null,
    inputs,
    // About the key as much as the inputs, so it is said where the key is.
    inputsHelp: (part.secret ? shared.key === above : inputs.length) ? part.inputsHelp : null,
  };
}

const asks = part => Boolean(part.secret) || part.inputs.length > 0;

/** Redraws the page for a tick, and puts focus back where it was. */
function redrawPage(selector) {
  render();
  document.querySelector(selector)?.focus({ preventScroll: true });
}

/** The page's draft, started from what is saved unless one is in progress. */
function draftOf(entry) {
  if (S.walk && !(S.walk.form && S.walk.entity === (entry.entityId ?? null))) S.walk = null;
  return (S.walk ||= startWalk(entry, { form: true }));
}

/** An added source on one page: what it needs, what it reads, one Save. A
 *  GitHub account puts its own controls around that: `before` it, and `after`,
 *  which parts Save from Remove. */
function sourcePage(entry, { before = [], after = [] } = {}) {
  const t = S.view.connections, labels = t.walkLabels, words = t.sourcePage;
  // Parts that are always on have no tick, so one with nothing to ask is not
  // shown (an account's organizations are listed under it).
  const parts = entry.walk.pick === false
    ? entry.walk.parts.filter(part => part.secret || part.inputs?.length) : entry.walk.parts;
  const walk = draftOf(entry);
  const shared = sharedFields(parts);
  // Nothing to fill in or tick, nothing to save.
  const save = parts.length > 1 || asks(fieldsOf(parts[0], shared, true))
    ? button(t.saveLabel, "primary source-save") : null;
  const submit = () => { if (!save.disabled) saveSource(entry); };
  save?.addEventListener("click", submit);
  const split = after.length > 0;
  const page = pageFrame(entry, split ? null : save);
  page.append(...before);
  const reuse = node("div", "source-reuse");
  reuse.setAttribute("aria-live", "polite");
  let reuseFor = null;
  // Redrawn beside the field being typed in, never the field itself.
  const edited = () => {
    const address = walkReuseAddress(parts, walk);
    if (address !== reuseFor) reuse.replaceChildren(...reuseConfirm(parts, walk, edited));
    reuseFor = address;
    if (save) save.disabled = reuseUnconfirmed(parts, walk);
  };

  const remembered = (key, details) => {
    details.open ||= walk.open.has(key);
    details.addEventListener("toggle", () => details.open ? walk.open.add(key) : walk.open.delete(key));
    return details;
  };
  // What a part requires, and the rest of its help behind a details; a part
  // that asks for nothing says its help outright, because Save consents to it.
  const lead = (part) => part.need
    ? { said: node("p", "walk-need", part.need), more: part.help ? [help(part.help)] : [] }
    : { said: help(part.help), more: [] };
  const fields = (asked, key) => {
    const at = asked.secret || asked.inputs.length ? partFields(asked, walk, submit, edited) : [];
    return [...at, ...partAdvanced(asked, walk, submit, edited).map(more => remembered(`${key}-advanced`, more))];
  };

  const using = pickedParts(parts, walk).filter(part => parts.length === 1 || asks(fieldsOf(part, shared, true)));
  if (using.length) {
    const setup = node("section", "source-setup");
    if (asks(fieldsOf(using[0], shared, true))) setup.appendChild(node("h3", null, words.setupHeading));
    const more = [];
    using.forEach((part, index) => {
      if (index) setup.appendChild(node("p", "help walk-also", labels.alsoFor.replace("{title}", part.title)));
      const { said, more: rest } = lead(part);
      setup.appendChild(said);
      more.push(...rest);
    });
    // A source with one part has no tick to put these beside.
    if (parts.length === 1) {
      if (parts[0].on && parts[0].status) setup.appendChild(node("p", "help walk-status", parts[0].status));
      const lastRead = lastReadNode(parts[0], "walk-lastread");
      if (lastRead) setup.appendChild(lastRead);
    }
    // Each shared field once, from the first part that asks for it.
    const seen = new Set();
    const inputs = using.flatMap(part => fieldsOf(part, shared, true).inputs)
      .filter(input => !seen.has(input.id) && seen.add(input.id));
    const first = fieldsOf(using[0], shared, true);
    setup.append(...fields({ ...first, secret: using.map(part => fieldsOf(part, shared, true).secret).find(Boolean), inputs }, "setup"));
    setup.appendChild(reuse);
    if (more.length) setup.appendChild(remembered("setup", disclosure("walk-more", labels.moreLabel, ...more)));
    page.appendChild(setup);
  }

  if (parts.length > 1) {
    const list = node("section", "source-parts");
    list.appendChild(node("h3", null, words.partsHeading));
    const offers = pageTileOffers(entry.walk, walk);
    for (const part of parts) {
      const box = node("div", "source-part");
      box.dataset.part = part.id;
      box.appendChild(partTick(part, walk, () => {
        // A key no ticked part asks for is dropped, not kept out of sight.
        if (!pickedParts(parts, walk).some(item => item.secret)) {
          walk.secret = "";
          walk.forgetKey = false;
        }
        clearWalkProblems(walk);
        redrawPage(`.walk-pick[data-part="${part.id}"] input`);
      }));
      if (walk.picked.has(part.id)) {
        const own = fieldsOf(part, shared, false);
        const inside = node("div", "source-part-body");
        // Said above already when the part uses what is asked there.
        if (!using.includes(part)) {
          const { said, more } = lead(part);
          inside.appendChild(said);
          if (part.on && part.status) inside.appendChild(node("p", "help walk-status", part.status));
          inside.append(...fields(own, part.id));
          if (more.length) inside.appendChild(remembered(part.id, disclosure("walk-more", labels.moreLabel, ...more)));
        } else {
          inside.append(...fields(own, part.id));
        }
        const offer = offers.find(item => item.part === part.id)?.tile;
        if (offer) {
          const add = node("label", "walk-tile");
          const tick = checkbox(!walk.noTile.has(offer.source));
          tick.addEventListener("change", () => tick.checked ? walk.noTile.delete(offer.source) : walk.noTile.add(offer.source));
          add.append(tick, node("span", null, words.addTile.replace("{tile}", offer.noun)));
          inside.appendChild(add);
        }
        if (inside.childElementCount) box.appendChild(inside);
      }
      list.appendChild(box);
    }
    page.appendChild(list);
  }

  if (split) {
    const own = node("div", "source-actions");
    if (walk.refusal && !walk.refusedRemoval) own.appendChild(node("p", "help walk-problem", walk.refusal));
    own.appendChild(actionRow(save));
    page.append(own, ...after, pageActions(entry, null, { refusal: walk.refusedRemoval }));
  } else page.appendChild(pageActions(entry, save));
  edited();
  return page;
}

/** What holds a source's page: one attribute locks every field while a save is
 *  on its way, and a change to any of them takes down a question that no longer
 *  describes what Save would do. */
function pageFrame(entry, save = null) {
  const walk = draftOf(entry);
  const page = node("fieldset", "source-page");
  page.disabled = walk.saving;
  const changed = event => {
    // An edit put back after a render does not bubble, and is not a change.
    if (!walk.ask || !event.bubbles || event.target.closest(".source-ask")) return;
    walk.ask = null;
    page.querySelector(".source-actions:has(> .source-ask)").replaceWith(pageActions(entry, save));
  };
  // On the way down, before a tick redraws the page.
  for (const type of ["input", "change"]) page.addEventListener(type, changed, true);
  return page;
}

/** Save and Remove, under whatever Rust refused; or the question one of them
 *  is asking, in their place. `save` is null on a page with nothing to save. */
function pageActions(entry, save, { refusal = true } = {}) {
  const walk = draftOf(entry);
  const box = node("div", "source-actions");
  if (walk.ask) {
    box.appendChild(askBeforeSave(entry, walk.ask));
    return box;
  }
  if (refusal && walk.refusal) box.appendChild(node("p", "help walk-problem", walk.refusal));
  const remove = button(S.view.connections.walkLabels.removeLabel, "discard source-remove");
  remove.addEventListener("click", () => {
    clearWalkProblems(walk);
    askFirst(walk, { removing: true, from: ".source-remove" });
  });
  box.appendChild(actionRow(...(save ? [save] : []), remove));
  return box;
}

function askFirst(walk, ask) {
  walk.ask = ask;
  render();
  // The safe answer, so a second Enter does not go through with it.
  document.querySelector(".source-ask-no").focus();
}

/** The one question before a part is turned off or a source removed, with the
 *  tile that would be left with nothing to show. */
function askBeforeSave(entry, { removing, from }) {
  const { walkLabels: labels, sourcePage: words, cancelLabel } = S.view.connections;
  const walk = draftOf(entry);
  const box = node("div", "source-ask");
  box.setAttribute("role", "alert");
  const off = entry.walk.parts.filter(part => part.on && !walk.picked.has(part.id));
  const removals = walkTileRemovals(entry.walk, removing ? removalOf(walk) : walk);
  box.append(
    node("h3", null, removing
      ? labels.removeTitle.replace("{title}", entry.walk.removeName ?? entry.title)
      : words.turnOffTitle.replace("{parts}", off.map(part => part.title).join(labels.removeTilesJoin))),
    help(removing ? entry.walk.removeHelp || labels.removeHelp : words.turnOffHelp),
  );
  if (removals.length) box.appendChild(walkRemoveTick(removals, walk, labels));
  else if (removing && entry.walk.removeKeeps) box.appendChild(help(entry.walk.removeKeeps));
  const yes = button(removing ? labels.removeFinishLabel : words.turnOffLabel, "discard source-ask-yes");
  yes.addEventListener("click", () => sendPage(entry, removing));
  const no = button(cancelLabel, "source-ask-no");
  no.addEventListener("click", () => {
    walk.ask = null;
    redrawPage(from);
  });
  box.appendChild(actionRow(yes, no));
  return box;
}

/** `walk` as a removal: nothing picked, so nothing typed is sent. */
const removalOf = walk => ({ ...walk, picked: new Set(), secret: "", forgetKey: false });

/** The page's Save: refuses what is blank, asks before anything is turned off,
 *  and otherwise sends. */
function saveSource(entry) {
  const walk = S.walk;
  const { parts } = entry.walk;
  clearWalkProblems(walk);
  Object.assign(walk, partProblems(pickedParts(parts, walk), walk));
  if (walk.problem || Object.keys(walk.problems).length) {
    render();
    const field = document.querySelector(".source-page .field:has(.walk-problem)");
    (walk.problem ? $s("walk-secret") : field.querySelector("input")).focus();
    return;
  }
  const removing = !walk.picked.size;
  if (removing || parts.some(part => part.on && !walk.picked.has(part.id))) {
    askFirst(walk, { removing, from: ".source-save" });
    return;
  }
  sendPage(entry, false);
}

/** Sends the page. It stays open: a saved draft starts again from what Rust
 *  kept, and a refused one keeps everything but the key. A removed source's
 *  page goes with its row (`render`). */
async function sendPage(entry, removing) {
  const walk = S.walk;
  if (walk.saving) return;
  walk.saving = true;
  const page = document.querySelector(".source-page");
  page.disabled = true;
  const result = await sendSource(entry, removing ? removalOf(walk) : walk);
  walk.saving = false;
  walk.ask = null;
  // Handed to Rust, so gone from here, whatever the answer.
  walk.secret = "";
  if (S.walk === walk) {
    if (result?.saved) {
      S.walk = null;
      // Saved, so not an edit to carry across the render.
      for (const input of page.querySelectorAll('input[id^="walk-"]')) input.defaultValue = input.value;
    } else if (result) {
      walk.refusal = result.status || "";
      walk.refusedRemoval = removing;
    }
    // The buttons were locked, so they dropped focus; unless it has gone
    // elsewhere since.
    const at = document.activeElement;
    if (at === document.body || page.contains(at)) {
      focusAfter(...[...(removing ? [".source-remove"] : [".source-save"]), "#settingsBody h2"].map(find => () => document.querySelector(find)));
    }
  }
  if (result) { apply(result); return; }
  renderKeepingEdits();
  landFocus();
}

/** An added This machine's page: Rust's help, the Monitor toggle, saved at once
 *  as a host's is, and Remove. */
function localEditor(t, current) {
  const entry = t.catalog.find(item => item.kind === "local" && item.walk);
  const page = pageFrame(entry);
  const enabled = checkbox(current.enabled);
  enabled.setAttribute("aria-label", t.monitorLabel);
  enabled.addEventListener("change", () =>
    mutate("settings_set_local_enabled", { enabled: enabled.checked })
  );
  const monitor = node("label", "connection-toggle");
  monitor.append(enabled, node("span", null, t.monitorLabel));
  page.append(help(current.help), monitor, pageActions(entry, null));
  return [page];
}

function connectionEditor() {
  const t = S.view.connections;
  const entry = S.editor;
  const current = entry.id ? t.rows.find(row => row.id === entry.id) : null;
  // An account's card is where its repos are tracked; every other editor of a
  // source with steps is the steps. A row that carries its own steps (an
  // account's) opens those, and a source with one configuration opens the
  // catalog's.
  // An added This machine is the exception: its row opens a small editor, since
  // a toggle that saves at once does not belong inside steps saved at Finish.
  const stepped = current && entry.kind === "local" ? null
    : current?.walk ? current
    : t.catalog.find(item => item.kind === entry.kind && item.walk);
  const paged = stepped && current;
  if (stepped && !paged) return walkEditor(stepped);
  const heading = node("div", "connection-heading row");
  const title = node("div", "stack");
  title.append(node("h2", null, current?.title || entry.title),
    help(current?.feeds || entry.feeds));
  heading.append(title, node("span", "grow"));
  if (current?.status) {
    const status = node("span", "connection-state", current.status.text);
    status.style.color = current.status.color;
    heading.appendChild(status);
  }
  let content = [];
  if (paged && entry.kind !== "account") {
    content = [
      ...(stepped.walk.checkable ? [walkCheck(stepped, draftOf(stepped))] : []),
      sourcePage(stepped),
      ...(entry.kind === "openclaw" ? [openclawPairing(S.view.openclaw)] : []),
    ];
  } else if (entry.kind === "account") {
    const account = S.view.accounts.rows.find(a => a.id === entry.entityId);
    content = [accountPage(S.view.accounts, account, stepped)];
  } else if (entry.kind === "host") {
    const hosts = S.view.hosts;
    content = hostsTab({ ...hosts, rows: hosts.rows.filter(h => h.id === entry.entityId) },
      { edit: !!entry.entityId, addOnly: !entry.entityId });
  } else if (entry.kind === "vendor") {
    const services = S.view.services;
    content = servicesTab({ ...services, rows: services.rows.filter(v => v.id === entry.entityId) },
      { edit: !!entry.entityId, addOnly: !entry.entityId });
  } else if (entry.kind === "unattributed") {
    content = [unattributedGroup(S.view.accounts)];
  } else if (entry.kind === "local" && current) {
    content = localEditor(t, current);
  }
  return [heading, ...content];
}

function renderBody() {
  const body = $s("settingsBody");
  const tile = isTilePage(S.page);
  // Already up: it keeps itself current, and a rebuild would drop typed text.
  if (tile && body.dataset.tilePage === S.page) return;
  body.dataset.tilePage = tile ? S.page : "";
  window.soladorDashboard?.watch(tileReading, tile);
  if (tile) {
    body.dataset.page = "tile";
    body.replaceChildren(...window.soladorTileSettings.build(S.page));
    return;
  }
  const { general } = S.view;
  const pages = {
    refresh: () => [cadenceIndexGroup(general.cadences)],
    window: () => [windowSizeGroup(general.windowSize), layoutBreakpointsGroup(general.layoutBreakpoints)],
    privacy: () => [crashReportingGroup(general.crashReporting)],
    about: () => aboutTab(S.view.about),
  };
  body.dataset.page = S.page.startsWith("source:") ? "source" : S.page;
  const build = pages[S.page] || (S.editor ? connectionEditor : () => connectionsTab(S.view.connections));
  body.replaceChildren(...build());
}

function render() {
  // A removal answers with a list that no longer has this source: its page is
  // gone with it, and a stale editor cannot stay behind.
  if (S.page.startsWith("source:") && !sourceRow(S.page)) {
    S.page = "sources";
    S.editor = null;
    S.walk = null;
  }
  $s("settingsTitle").textContent = S.view.title;
  $s("settingsClose").textContent = S.view.closeLabel;
  $s("settingsStatus").textContent = S.status;
  // Every answer carries it, whichever tab is open, so ticking the box shows
  // the readout at once; the overview's reads take over once Settings closes.
  paintWindowSize(S.view.general?.windowSize?.readout ?? null);
  paintUndo();
  renderNav();
  renderBody();
  // A field that went with the last page may hold a key.
  if (!lastUsed?.isConnected) lastUsed = null;
}

// MARK: open / close

/** How far down the view behind Settings was, for when it comes back. */
let overviewScroll = 0;

/** The tile whose page Settings was opened at, to go back to. */
let openedFor = null;

/** Opens Settings at a route Rust resolves (`{source, scope}`), at a page and
 *  one of its settings (`{page, focus}`), or at All sources. */
async function openSettings(asked) {
  const route = typeof asked?.source === "string" ? asked : null;
  const chooseRoute = () => {
    // A certificate offered for trust must not outlive the visit that fetched
    // it. `showPage` drops a probe's answer for the same reason.
    S.pair = {};
    S.repair = new Set();
    S.unpaired = new Set();
    S.routeAsk = route;
    if (asked?.page) { showPage(asked.page); return; }
    const resolved = route ? S.view.connectionRoute : null;
    const target = resolved?.editor;
    const { rows, catalog, unattributedLabel } = S.view.connections;
    const matches = item => item.kind === target.kind && (!target.entityId || item.entityId === target.entityId);
    // One source means its page; several, or none this route can name, means
    // All sources filtered to them.
    const row = target && rows.find(matches);
    if (row) showPage(`source:${row.id}`, { route: resolved });
    else if (target?.kind === "unattributed") {
      showPage("sources", { route: resolved, editor: { kind: target.kind, title: unattributedLabel } });
    } else {
      const blank = target && !target.entityId && catalog.find(matches);
      if (blank) showPage("add-source", { route: resolved, editor: { ...blank } });
      else showPage("sources", { route: resolved });
    }
    // The gear asks for no page in particular.
    if (!route) showPane("list");
  };
  if (settingsOpen) {
    navigate(async () => {
      if (route) S.view = await callRust("settings_view", { route }, "sample-settings.json");
      chooseRoute();
    });
    return;
  }
  // Offline (no Tauri), the same dumped-fixture path the cockpit uses, so the
  // surface can be opened in a plain browser and by the Playwright suite.
  const view = await callRust("settings_view", route ? { route } : {}, "sample-settings.json");
  if (!view) return;
  S.view = view;
  chooseRoute();
  openedFor = asked?.page?.startsWith("tile:") ? asked.page.slice("tile:".length) : null;
  overviewScroll = scrollY;
  settingsOpen = true;
  // dashboard.js hides whichever view is on screen; this file does not know
  // which that is.
  document.dispatchEvent(new CustomEvent("solador:settings", { detail: true }));
  $s("settings").hidden = false;
  scrollTo(0, 0);
  revealCurrent();
  if (asked?.page) focusSetting(asked.focus);
  // The group renders from the payload above; this keeps it current while a
  // download runs. Stopped again on close, so a cockpit nobody is configuring
  // has no timer of its own.
  startUpdatePolling();
}

async function finishCloseSettings() {
  settingsOpen = false;
  stopUpdatePolling();
  $s("settings").hidden = true;
  // Closing must remove a discarded password, not merely hide its input.
  S.walk = null;
  lastUsed = null;
  $s("settingsBody").replaceChildren();
  $s("settingsBody").dataset.tilePage = "";
  window.soladorDashboard?.watch(null);
  dismissQuestion();
  // ...and puts it back.
  document.dispatchEvent(new CustomEvent("solador:settings", { detail: false }));
  // Before the reads below: a slow one must not move a page already in use.
  scrollTo(0, overviewScroll);
  if (openedFor) window.soladorDashboard.returnTo(openedFor);
  // Repaint at the real width now rather than up to a poll interval late: the
  // cockpit measured zero while it was hidden.
  await refreshCockpit();
  // ...and the panels, which keep their own timers. Without this a credential
  // or address saved a second ago leaves its panel still displaying the setup
  // instruction that asked for it.
  await refreshPanels();
}

function closeSettings() {
  navigate(finishCloseSettings);
}

// Escape leaves Settings, asking first as Done does; on that question it keeps
// the edit. On `window`, so the dashboard's own Escape has already run and seen
// Settings open: one press must not also close the Full view underneath.
window.addEventListener("keydown", (event) => {
  if (event.key !== "Escape" || event.repeat || event.defaultPrevented || event.isComposing || !settingsOpen) return;
  const question = $s("settingsConfirm");
  // Unlike Done or Cancel, Escape is easily pressed by accident, so ticks made in
  // a source's steps count as unsaved too.
  if (question.hidden) navigate(finishCloseSettings, { ticks: true });
  else question.querySelector(".primary").click();
});

// The toolbar's Settings button is the overview's (dashboard.js builds it), so
// it is found by its action rather than bound at load.
document.addEventListener("click", (event) => {
  if (event.target.closest('.db-chrome [data-action="settings"]')) openSettings();
});
$s("settingsClose").addEventListener("click", closeSettings);
// The page stays as it is behind the list, typed text included: only choosing
// another page leaves it, and that asks.
$s("settingsBack").addEventListener("click", () => {
  pageScroll = scrollY;
  showPane("list");
  currentItem()?.focus();
});

$s("settingsBody").addEventListener("focusin", (event) => { lastUsed = event.target; });
// After the control's own handler, which may re-render the steps it is in.
for (const type of ["input", "change"]) $s("settings").addEventListener(type, settleQuestion);

window.soladorSettings = {
  open: openSettings,
  /** A tile's page asks for another: the one just added, say. */
  goTo,
  settleQuestion,
};

// Test-only introspection, matching app.js's `window.__SOLADOR_TEST__`:
// read-only, and no production behaviour depends on it.
window.__SOLADOR_SETTINGS_TEST__ = { open: openSettings, close: closeSettings, page: () => S.page };

})();
