// The entire frontend. No npm, no bundler, no framework: `viewmodel` has
// already decided every string and colour, so this only paints.

const $ = (id) => document.getElementById(id);
// Every field hook inside a card is a class, not an id -- with N host cards on
// the page an id would be duplicated N times and `getElementById` would answer
// with whichever card rendered first, silently painting one host's numbers
// onto another's card.
const f = (card, name) => card.querySelector("." + name);

// Host names, CPU models, mount paths and process names arrive from a REMOTE
// agent. A webview parses markup, and in Tauri the DOM can call `invoke`, so an
// unescaped `<img onerror=...>` would reach the Rust command surface.
const esc = (v) =>
  String(v).replace(/[&<>"']/g, (ch) =>
    ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[ch]));

/**
 * The one way this frontend talks to Rust.
 *
 * `fixture` is the offline fallback (`cargo run -p solador-app -- --dump*`):
 * the same payload shape the command returns, so that path can't diverge from
 * the real one. See app/README.md's smoke test for why every fixture must be
 * deleted before exercising the IPC boundary by hand. A command with no
 * fixture (every mutation) simply does nothing outside Tauri -- a settings
 * edit has nowhere to go in a plain browser, and pretending otherwise would
 * show a saved-looking form that saved nothing.
 */
const callRaw = async (command, args, fixture) => {
  if (window.__TAURI__) return await window.__TAURI__.core.invoke(command, args);
  if (!fixture) return null;
  return await (await fetch(fixture)).json();
};

// The panels' read commands. A tile's Full view (dashboard.js) is decided once,
// here, rather than in each renderer: a reading that comes back after the view
// it was asked for has gone (Escape, or another tile) is dropped as `null`,
// which every renderer already treats as "paint nothing", and a reading asked
// for a tile tells the dashboard that tile's first response has landed.
const PANEL_READS = new Set(["cockpit", "repos", "runners", "containers", "services", "crons", "ai_usage", "usage", "azure_cost", "actions_billing", "openclaw"]);
const callRust = async (command, args, fixture) => {
  const dashboard = PANEL_READS.has(command) ? window.soladorDashboard : null;
  const view = dashboard?.fullGeneration?.();
  let payload;
  try {
    payload = await callRaw(command, args, fixture);
  } catch (e) {
    // A refused tile read says so in place of the loading line; the body stays hidden.
    if (dashboard && args?.tile !== undefined && dashboard.fullGeneration() === view) dashboard.tileFailed(args.tile);
    throw e;
  }
  if (!dashboard?.fullGeneration) return payload;
  if (dashboard.fullGeneration() !== view) return null;
  if (args?.tile !== undefined && payload) dashboard.tileResponse(args.tile, payload);
  return payload;
};

// Set by settings.js. While the Settings view is up the cockpit is off-screen,
// so re-rendering it would only measure a zero width; Rust keeps polling
// regardless, so nothing is missed. settings.js calls `refreshCockpit()` on
// close to repaint at the real width immediately rather than up to a tick late.
let settingsOpen = false;
// Overview reads the same backend caches; detailed renderers sleep until opened.
let overviewOpen = false;
// Whether the panel for dashboard source `source` should be reading now. A
// renderer asks this before every read: nothing while the overview is up, and
// in a tile's Full view only that tile's source. dashboard.js answers
// `fullSource`; before it has loaded there is no tile, so every panel reads
// once at boot.
const panelWanted = (source) => {
  if (overviewOpen) return false;
  const only = window.soladorDashboard?.fullSource?.() ?? null;
  return only === null || only === source;
};
// Whether the last `cockpit` call failed. dashboard.js says so on the overview,
// in Rust's words. A global plus an event, because the first call can answer
// before dashboard.js has loaded: it reads the flag once and listens after.
let cockpitFailed = false;
const setCockpitFailed = (failed, error) => {
  if (failed === cockpitFailed) return;
  cockpitFailed = failed;
  // Once per transition into failure, so a poll that keeps failing does not
  // write a line a second. The rejection is Rust's `Err(String)` or the
  // transport's; neither carries a credential.
  if (failed) console.error("cockpit failed:", String(error?.message ?? error));
  document.dispatchEvent(new CustomEvent("solador:cockpit", { detail: failed }));
};
// What the overview says when it cannot load: Rust's sentence, carried by the
// `cockpit` payload because a failed `dashboard_view` has no words of its own.
let overviewLoadFailed = "";
let refreshCockpit = async () => {};

// Panels poll on their own timers and skip the work while Settings is up, so
// closing it used to leave every one of them stale for a full slow-cadence
// tick. `refreshCockpit` only repaints the host cards -- the panels are
// separate. Each registers here; `closeSettings` brings them all current at
// once, which is what makes a setting you just saved visible immediately
// rather than up to ten seconds later still showing its own setup
// instruction.
const PANEL_REFRESHERS = [];
const registerPanelRefresh = (fn) => PANEL_REFRESHERS.push(fn);
// allSettled, not all: one panel whose provider is down must not stop the rest
// from repainting.
const refreshPanels = async () => {
  await Promise.allSettled(PANEL_REFRESHERS.map((fn) => fn()));
};

// Preferences → Show the window size: a pill next to the top-right controls in
// the active top bar (the icons in `.db-chrome .db-actions`, or Done in
// Settings). Rust decides whether it shows and names it (`windowSize` on
// `dashboard_view` and on the Preferences tab, `null` when off); the numbers
// are measured here, the one place that can. Not a live region: a resize drag
// would read a number per frame aloud.
let windowSizeEl = null;
let windowSizeLabel = "";

/** The readout's text: the window the operator is resizing, in CSS px — the
 *  number the `@media` rules compare against. The overview's `dashboard`
 *  container queries and the `width` sent to Rust's layout are narrower by the
 *  body's padding on both sides (`--page-gap`) and, where one shows, a
 *  classic scrollbar's width, so a breakpoint described in this number is
 *  converted, not re-measured. */
function windowSizeText() {
  return `${innerWidth} × ${innerHeight}`;
}

function paintWindowSizeText() {
  if (!windowSizeEl || windowSizeEl.hidden) return;
  const text = windowSizeText();
  windowSizeEl.textContent = text;
  windowSizeEl.setAttribute("aria-label", `${windowSizeLabel}: ${text}`);
}

/** Places the readout next to the top-right controls of whichever bar is up. */
function mountWindowSize() {
  if (!windowSizeEl) return;
  if (settingsOpen) {
    const close = $("settingsClose");
    if (close && windowSizeEl.nextElementSibling !== close) close.before(windowSizeEl);
    return;
  }
  const actions = document.querySelector(".db-chrome .db-actions");
  if (actions) {
    const firstBtn = actions.querySelector("button");
    if (firstBtn) {
      if (windowSizeEl.nextElementSibling !== firstBtn) firstBtn.before(windowSizeEl);
    } else if (windowSizeEl.parentElement !== actions) {
      actions.append(windowSizeEl);
    }
    return;
  }
  if (!windowSizeEl.isConnected) document.body.append(windowSizeEl);
}

/** `spec` is Rust's `{label}`, or null to take the readout away. */
function paintWindowSize(spec) {
  if (!spec) {
    if (windowSizeEl) windowSizeEl.hidden = true;
    return;
  }
  if (!windowSizeEl) {
    windowSizeEl = document.createElement("div");
    windowSizeEl.className = "window-size";
    windowSizeEl.setAttribute("role", "note");
  }
  mountWindowSize();
  windowSizeLabel = spec.label;
  windowSizeEl.title = spec.label;
  windowSizeEl.hidden = false;
  paintWindowSizeText();
}
addEventListener("resize", paintWindowSizeText);
document.addEventListener("solador:settings", mountWindowSize);

const CHARTS = new Map();

// Per-paint unique gradient ids: `url(#id)` resolves document-wide, so every
// svg must reference only its own defs or a repaint of one chart could orphan
// another's fill.
let gradSeq = 0;

// A `style-src 'self'` CSP (no 'unsafe-inline') blocks `<style>` elements
// outright, even an empty one created before its content is set — Tauri's
// nonce injection only stamps <style> tags already present in the built
// HTML, and this one is built at runtime. A *constructable* stylesheet is
// exempt: it's reachable only via script, the same trust boundary CSP's
// script-src already governs, so style-src doesn't re-gate it.
const coreLadderSheet = new CSSStyleSheet();
document.adoptedStyleSheets = [...document.adoptedStyleSheets, coreLadderSheet];

function paint(el) {
  const spec = CHARTS.get(el);
  if (!spec) return;
  const w = Math.max(1, Math.round(el.clientWidth));
  const h = Math.max(1, Math.round(el.clientHeight));
  const { series, lo, hi, grid, pxPerSample, retained } = spec;
  const visible = Math.min(retained, Math.max(2, Math.floor(w / pxPerSample)));
  const parts = [];
  const defs = [];
  if (grid) {
    for (const fr of [0, 0.5, 1]) {
      const y = (fr * 100).toFixed(2);
      parts.push(`<line x1="0" y1="${y}" x2="${w}" y2="${y}" stroke="var(--line)" stroke-width="0.5" vector-effect="non-scaling-stroke"/>`);
    }
  }
  for (const sr of series) {
    const all = sr.values || [];
    if (all.length < 2) continue;
    const win = all.slice(Math.max(0, all.length - visible));
    const span = Math.max(hi - lo, 1e-4);
    // Parity with the original (Sparkline): the newest sample is pinned at the
    // right edge and points step left by a FIXED step derived from the
    // window this width can show — a filling history grows in from the
    // right at constant density instead of stretching across the full
    // width and then snapping to a slide once the buffer fills. When
    // win.length === visible the two formulas agree exactly.
    const step = visible > 1 ? w / (visible - 1) : 0;
    const pts = win.map((v, i) => {
      const y = 100 - Math.min(Math.max((v - lo) / span, 0), 1) * 100;
      const x = w - (win.length - 1 - i) * step;
      return `${x.toFixed(2)},${y.toFixed(2)}`;
    }).join(" ");
    // Parity with the original (Sparkline): a 0.28 -> 0 fade of the series colour
    // under the line. userSpaceOnUse over the full 0..100 viewBox height,
    // because the original's LinearGradient spans the whole chart frame — the
    // default objectBoundingBox would compress the fade into a flat line's
    // own few-pixel extent and paint it as a solid band.
    const gid = `spark-fade-${gradSeq++}`;
    defs.push(`<linearGradient id="${gid}" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="0" y2="100"><stop offset="0" stop-color="${esc(sr.color)}" stop-opacity="0.28"/><stop offset="1" stop-color="${esc(sr.color)}" stop-opacity="0"/></linearGradient>`);
    const x0 = (w - (win.length - 1) * step).toFixed(2);
    parts.push(`<polygon points="${x0},100 ${pts} ${w},100" fill="url(#${gid})"/>`);
    parts.push(`<polyline points="${pts}" fill="none" stroke="${esc(sr.color)}" stroke-width="1.5" vector-effect="non-scaling-stroke" stroke-linejoin="round"/>`);
  }
  // x in real pixels, y normalised: a wider chart shows MORE TIME, not a
  // stretched line. A symmetric viewBox is what causes stretching.
  el.innerHTML = `<svg viewBox="0 0 ${w} 100" preserveAspectRatio="none" width="${w}" height="${h}" role="img" aria-label="metric history, ${visible} samples"><defs>${defs.join("")}</defs>${parts.join("")}</svg>`;
}

const chartObserver = new ResizeObserver((es) => { for (const e of es) paint(e.target); });

function spark(el, series, lo, hi, capacity, grid = true) {
  if (el.dataset.h) el.style.height = Number(el.dataset.h) + "px";
  CHARTS.set(el, { series, lo, hi, grid, pxPerSample: window.__PX || 4, retained: capacity });
  paint(el);
  chartObserver.observe(el);
}

/** Drops every chart inside `root` from the bookkeeping the observer holds. */
function forgetCharts(root) {
  for (const el of root.querySelectorAll(".plot")) {
    CHARTS.delete(el);
    chartObserver.unobserve(el);
  }
}

/**
 * Rust computes which column counts leave a full last row; CSS distributes.
 *
 * One sheet for the whole page, so the rules are keyed by core count: two
 * hosts with different core counts need different ladders, and the container
 * query alone can't tell their `.cores` grids apart. `core_column_ladder` is a
 * pure function of the core count, so one rung set per distinct count is
 * exactly right — no per-card sheet needed.
 */
function installCoreLadders(hosts) {
  const rules = [];
  const seen = new Set();
  for (const h of hosts) {
    const n = (h.cores || []).length;
    if (!h.coreLadder || seen.has(n)) continue;
    seen.add(n);
    // Rust-generated today, not user text, but this is still the one
    // string->CSS sink with no `esc()` between it and the source: coerce to
    // integers rather than trust the shape of the JSON.
    for (const r of h.coreLadder) {
      // Guarded, not coerced: Number(undefined)|0 is 0, and a rung from a
      // stale payload without `height` must fall back to the --core-block-h
      // base, not collapse the grid to 0px.
      const rungH = Number(r.height);
      const height = Number.isFinite(rungH) && rungH > 0 ? `;height:${rungH | 0}px` : "";
      rules.push(`@container cores (min-width: ${Number(r.minWidth) | 0}px){.cores[data-n="${n | 0}"]{grid-template-columns:repeat(${Number(r.cols) | 0},1fr)${height}}}`);
    }
  }
  coreLadderSheet.replaceSync(rules.join("\n"));
}

/** `volumeSlots` is the payload's cross-card number, not this host's — a card
 *  cannot see its neighbours, so the count of tiles it reserves has to arrive
 *  from above. `0` (stacked, or tabs) means reserve nothing. */
function render(card, d, volumeSlots) {
  const r = document.documentElement.style;
  for (const [k, v] of Object.entries(d.theme)) {
    r.setProperty("--" + (k === "netUp" ? "netup" : k), v);
  }
  window.__PX = d.pxPerSample;
  r.setProperty("--core-block-h", d.coreBlockHeight + "px");

  f(card, "hostName").textContent = d.hostName;
  f(card, "cpuModel").textContent = d.cpuModel;
  f(card, "cpuValue").textContent = d.cpuValue;
  f(card, "cpuValue").style.color = d.cpuValueColor;
  const th = f(card, "thermal");
  th.textContent = d.thermalText;
  th.style.color = d.thermalColor;
  th.style.background = d.thermalColor + "22";

  spark(f(card, "cpuChart"), [{ values: d.cpuHistory, color: d.theme.cpu }], 0, 100, d.capacity);

  // No `style=""` here: a `style-src 'self'` CSP blocks inline style
  // attributes just as it blocks `<style>` elements. The value's colour is
  // data-driven (usage-dependent), so it's set below via `.style.color` on
  // the created node — the CSSOM setter, unlike the attribute, is exempt.
  //
  // Rebuild the cell markup only when the core count itself changes (a real
  // host doesn't grow/shrink cores between polls, so in practice this means
  // "once per card"). Every OTHER poll used to replace all 16 cells'
  // innerHTML unconditionally, discarding the old `.plot` nodes while CHARTS
  // (a strong Map) and chartObserver kept holding onto them — ~32 detached
  // nodes leaked per poll, indefinitely, in an app meant to run full-screen
  // forever. The count is tracked per card (`data-n`), not in one module-level
  // variable: with N cards a shared counter matches on the first card and
  // then skips the rebuild every other card needs.
  const coresEl = card.querySelector(".cores");
  if (String(d.cores.length) !== coresEl.dataset.n) {
    forgetCharts(coresEl);
    coresEl.innerHTML = d.cores.map((c) =>
      `<div class="core"><div class="cap">${esc(c.label)}<b></b></div><div class="plot"></div></div>`
    ).join("");
    coresEl.dataset.n = d.cores.length;
  }
  coresEl.querySelectorAll(".core").forEach((el, i) => {
    const core = d.cores[i];
    const val = el.querySelector(".cap b");
    val.textContent = core.value;
    val.style.color = core.valueColor;
    spark(el.querySelector(".plot"), [{ values: core.history, color: core.hue }], 0, 100, d.capacity, false);
  });

  f(card, "memValue").textContent = d.memValue;
  spark(f(card, "memChart"), [{ values: d.memHistory, color: d.theme.mem }], 0, 100, d.capacity);
  f(card, "swapText").textContent = d.swapText;
  f(card, "pressureText").textContent = d.pressureText;
  f(card, "pressureText").style.color = d.pressureColor;

  f(card, "gpuValue").textContent = d.gpuValue;
  f(card, "gpuValue").style.color = d.gpuValueColor;
  spark(f(card, "gpuChart"), [{ values: d.gpuHistory, color: d.theme.gpu }], 0, 100, d.capacity);
  f(card, "vramText").textContent = d.vramText;

  f(card, "diskRead").textContent = d.diskRead;
  f(card, "diskWrite").textContent = d.diskWrite;
  f(card, "diskAxis").textContent = d.diskAxis;
  spark(f(card, "diskChart"), [
    { values: d.diskReadHistory, color: d.theme.read },
    { values: d.diskWriteHistory, color: d.theme.write },
  ], 0, d.diskMax, d.capacity);

  f(card, "netDown").textContent = d.netDown;
  f(card, "netUp").textContent = d.netUp;
  f(card, "netAxis").textContent = d.netAxis;
  spark(f(card, "netChart"), [
    { values: d.netDownHistory, color: d.theme.net },
    { values: d.netUpHistory, color: d.theme.netUp },
  ], 0, d.netMax, d.capacity);

  f(card, "volumeCount").textContent = d.volumeCount;
  // Same CSP constraint as the core cells above: fraction-driven width and
  // tint are set via CSSOM after creation, never as a `style=""` attribute.
  const volsEl = f(card, "volumes");
  // Reserved slots keep this block the same height as its neighbours': the
  // cards in a row are equal width, so an equal tile *count* gives them the
  // same auto-fit column count and therefore the same number of rows. The
  // padding tiles carry the real tile's markup — a non-breaking space in
  // `.mount` so the line box exists — which is what makes the two measure
  // identically without a height constant to keep in step with the CSS.
  const pad = Math.max(0, (Number(volumeSlots) | 0) - d.volumes.length);
  volsEl.innerHTML = d.volumes.map((v) =>
    `<div class="vol"><div class="top"><span class="mount">${esc(v.mount)}</span><span class="detail"></span></div><div class="bar"><span></span></div></div>`
  ).join("") + `<div class="vol pad" aria-hidden="true"><div class="top"><span class="mount">&nbsp;</span><span class="detail"></span></div><div class="bar"><span></span></div></div>`.repeat(pad);
  // `:not(.pad)` is load-bearing: the reserved tiles have no entry in
  // `d.volumes`, so a bare `.vol` walk would index past its end and throw.
  volsEl.querySelectorAll(".vol:not(.pad)").forEach((el, i) => {
    const v = d.volumes[i];
    const detail = el.querySelector(".detail");
    detail.textContent = v.detail;
    detail.style.color = v.tint;
    const fill = el.querySelector(".bar > span");
    fill.style.width = (v.fraction * 100).toFixed(1) + "%";
    fill.style.background = v.tint;
  });

  const procs = (list) => list.map((p) =>
    `<div class="proc"><span>${esc(p.name)}</span><span class="v">${esc(p.value)}</span></div>`
  ).join("");
  f(card, "topCpu").innerHTML = procs(d.topCpu);
  f(card, "topRam").innerHTML = procs(d.topRam);
}

/** One host's card: the connection badge, then either the error or the data. */
function drawCard(card, d, volumeSlots) {
  card.setAttribute("aria-label", d.hostName || d.error?.hostName || "");
  // The dot's colour and the "connecting"/"live"/"stale"/"failed" state
  // both come from Rust (`viewmodel::color`), never chosen here — same
  // discipline as every other colour in the card. `data-state` (not a
  // `style=""` attribute) is what the connection-state Playwright test
  // reads to confirm the transition happened.
  const dot = f(card, "connDot");
  const stale = f(card, "staleMsg");
  if (d.connection) {
    dot.style.background = d.connection.color;
    dot.dataset.state = d.connection.state;
    // Mirrored onto the card so a per-host state is addressable from the
    // outside without reaching into the header.
    card.dataset.state = d.connection.state;
  }

  const down = f(card, "card-down");
  if (d.error) {
    // Nothing worth plotting: still connecting, every attempt has failed, or
    // the host answered once and can no longer be reached. The cause, never
    // fabricated numbers — and never the *last* numbers either, which is what
    // the `.card[data-state]` rule below the header hides. Cards are reused
    // across polls to keep their chart history, so without that rule a host
    // that went down would sit there wearing the readings it had when it did.
    f(card, "hostName").textContent = d.error.hostName;
    f(card, "cpuValue").textContent = "—";
    f(card, "cpuModel").textContent = "";
    down.textContent = d.error.message;
    down.style.color = d.connection ? d.connection.color : "var(--red)";
    if (down.hidden) card.scrollTop = 0;
    down.hidden = false;
    stale.textContent = "";
    return;
  }
  down.textContent = "";
  down.hidden = true;
  f(card, "cpuModel").style.color = "";

  // A snapshot exists but the latest poll failed: this is real, still
  // rendered, data -- just not current. Say so plainly rather than let a
  // stale reading sit there looking exactly like a live one.
  if (d.connection && d.connection.state === "stale") {
    stale.textContent = d.connection.message;
    stale.style.color = d.connection.color;
  } else {
    stale.textContent = "";
    stale.style.color = "";
  }
  render(card, d, volumeSlots);
}

// Host id -> its card element. Cards are reused across polls so each card
// keeps its chart nodes (and their history) instead of being rebuilt from
// scratch every tick.
const CARDS = new Map();

/**
 * Which `<section>` each panel id owns.
 *
 * `hosts` is absent on purpose — it is the grid above this block, not a section.
 * Rust still sends its row; an id with no section here contributes nothing, and
 * a row that ends up empty is skipped rather than rendered as a gap.
 */
const PANEL_SECTIONS = {
  containers: "containersPanel",
  ghWorkflows: "reposPanel",
  ghRunners: "runnersPanel",
  aiUsage: "aiUsagePanel",
  usage: "usagePanel",
  azureCost: "azurePanel",
  actionsBilling: "actionsBillingPanel",
  services: "servicesPanel",
  sentryCrons: "cronsPanel",
  openclawAgents: "openclawPanel",
};

/**
 * Hands each panel the content-column count Rust derived for its width.
 *
 * Rust derives it from the window's width (`panel_columns`), so a resize
 * changes it and every `cockpit` answer re-applies it; the same count is a
 * no-op.
 *
 * The count lands as a custom property, which is enough on its own for the
 * panels whose split is pure CSS (Containers', the AI panels', Usage's, Azure
 * Cost's, Actions billing's, Services', Sentry Crons' and OpenClaw's grids).
 * Runners is handed a count but paints no split. A panel that has to rebuild
 * its DOM to re-split (Repos, whose columns each carry their own header) also
 * gets an event, so it re-renders now rather than at the far end of its own
 * 10s poll.
 */
function applyPanelColumns(columns) {
  for (const [id, count] of Object.entries(columns || {})) {
    const section = PANEL_SECTIONS[id] ? $(PANEL_SECTIONS[id]) : null;
    if (!section) continue;
    const cols = Math.max(1, Number(count) | 0);
    if (Number(section.dataset.cols) === cols) continue;
    section.dataset.cols = String(cols);
    // CSSOM, never a `style=""` attribute -- `style-src 'self'`.
    section.style.setProperty("--panel-cols", String(cols));
    section.dispatchEvent(new CustomEvent("panelcolumns", { detail: { columns: cols } }));
  }
}

/**
 * The Repos Full view's owner cards at this width (`repo_cards` in Rust): how
 * many share a row and which columns a card keeps. On the panel's dataset
 * beside `cols`, and the same `panelcolumns` event re-splits it at once.
 */
function applyRepoCards(cards) {
  const panel = $("reposPanel");
  if (!panel || !cards) return;
  const cols = String(Math.max(1, Number(cards.columns) | 0));
  const fields = (cards.fields || []).join(",");
  if (panel.dataset.cardCols === cols && panel.dataset.cardFields === fields) return;
  panel.dataset.cardCols = cols;
  panel.dataset.cardFields = fields;
  panel.dispatchEvent(new CustomEvent("panelcolumns", { detail: { columns: Number(panel.dataset.cols) || 1 } }));
}

// Which host the tab bar has selected, by id. Module-level so it survives every
// poll: the payload is rebuilt once a second, and a selection stored on the DOM
// would be reset by the next render.
let selectedHost = null;

/**
 * The host tab bar — the "Show as tabs" overflow mode.
 *
 * Applied, never decided: `hostTabs` is null unless
 * `viewmodel::cockpit::host_tabs` says the cards collapse (below the
 * side-by-side breakpoint, more than one host, and the preference set), and a
 * JS `columns <= 1 && hosts > 1` here would be that rule restated where no Rust
 * test can see it. The labels are the cards' own host names, from the same
 * payload.
 *
 * Returns the id of the one card that stays visible, or null when every card
 * does.
 */
function applyHostTabs(spec, grid) {
  const bar = $("hostTabs");
  if (!spec) {
    // Back to the stacked/gridded case: every card visible, no floor.
    bar.replaceChildren();
    bar.hidden = true;
    grid.style.minHeight = "";
    return null;
  }

  const tabs = spec.tabs || [];
  // A selection whose host has left the payload would hide every card. Fall
  // back to the first tab, which is this machine — always present.
  if (!tabs.some((t) => t.id === selectedHost)) {
    selectedHost = tabs.length ? tabs[0].id : null;
  }

  bar.replaceChildren();
  for (const t of tabs) {
    // createElement + textContent, not innerHTML: a host name comes from user
    // input and reaches the DOM as text, never as markup. Same rule as
    // settings.js.
    const b = document.createElement("button");
    b.type = "button";
    b.className = "btn tab";
    b.textContent = t.label;
    b.dataset.host = t.id;
    if (t.id === selectedHost) b.dataset.active = "true";
    // A tab bar shows one card and hides the rest, so a host that goes down
    // while you are looking at another one has nothing on screen but this
    // button. `alert` is Rust's verdict, not a state string re-read here, and
    // the colour comes with it — CSSOM, never a `style=""` attribute.
    if (t.alert) {
      b.dataset.alert = "true";
      if (t.color) b.style.color = t.color;
    }
    b.addEventListener("click", () => {
      selectedHost = t.id;
      // Repaint now rather than on the next poll: a tab that takes up to a
      // second to switch reads as a dead button.
      refreshCockpit();
    });
    bar.appendChild(b);
  }
  bar.hidden = tabs.length === 0;
  // The container's floor is Rust's (`HOST_TABS_MIN_HEIGHT`, mirroring
  // HostsPanel's `.frame(minHeight: 780)`): one card is on screen at a time, so
  // without it the grid is only ever as tall as whichever host you picked, and
  // every panel below jumps when you pick another. CSSOM, not a `style=""`
  // attribute — `style-src 'self'` blocks the attribute outright.
  grid.style.minHeight = Number(spec.minHeight) + "px";
  return selectedHost;
}

/**
 * The operator's spacing, over the stylesheet's pre-payload values: the gap
 * between cards (`--cockpit-gap`) and between rows inside one (`--row-gap`).
 *
 * Each is guarded because an absent key would set the property to the string
 * "NaNpx" -- a legal custom-property token, so `var(--row-gap)` resolves to it
 * and only fails at substitution time, leaving every list at `gap:normal`.
 * That renders 0 and looks deliberate. Saying nothing leaves app.css's value
 * standing, which is the honest answer to "we were not told".
 *
 * Two payloads call this with the same stored values: `dashboard_view`, which
 * the overview reads from its first frame whatever `cockpit` is doing (so a
 * tile's Full view has its row gap before any `cockpit` response), and
 * `cockpit`, which a Machines tile's Full view also reads.
 */
function applySpacing(spacing, rowGapPx) {
  const style = document.documentElement.style;
  if (Number.isFinite(spacing)) style.setProperty("--cockpit-gap", spacing + "px");
  if (Number.isFinite(rowGapPx)) style.setProperty("--row-gap", rowGapPx + "px");
}

/**
 * The window's title bar, from Rust's `window_chrome` (`title_bar.rs`):
 * `{height, inset}` where macOS draws its traffic lights over the toolbar
 * (with `inset: 0` in native full screen, where macOS hides the lights), or
 * null where the native title bar stays. Asked at boot, and re-asked on resize
 * while in overlay mode so entering or leaving macOS full screen drops or
 * restores the traffic-light inset.
 *
 * Where there is one, the toolbar and Settings' heading row clear the lights
 * by `--titlebar-inset` and become the window's drag region. `"deep"` is
 * Tauri's own drag-region mode: the whole bar drags, while its buttons stay
 * buttons. The header is built by dashboard.js, possibly after this answers,
 * so it calls `markTitleBar` itself when it builds one.
 */
function applyTitleBar(bar) {
  if (!bar || !Number.isFinite(bar.height) || !Number.isFinite(bar.inset)) return;
  const root = document.documentElement;
  root.style.setProperty("--titlebar-height", bar.height + "px");
  root.style.setProperty("--titlebar-inset", bar.inset + "px");
  root.dataset.titlebar = "overlay";
  document.querySelectorAll(".db-chrome, #settings > .topbar").forEach(markTitleBar);
  // In macOS full screen (`inset === 0`), `tao` only clears `is_fullscreen()`
  // inside `windowDidExitFullScreen:` after the ~1s Space animation finishes —
  // after DOM `resize` has already fired (and with no `resize` at all when
  // exiting back to a full-size window). Poll `window_chrome` only while
  // full screen is active so leaving full screen always restores the inset,
  // with zero polling once windowed.
  if (bar.inset === 0) {
    if (!chromeFullscreenPoll) chromeFullscreenPoll = setInterval(refreshWindowChrome, 500);
  } else if (chromeFullscreenPoll) {
    clearInterval(chromeFullscreenPoll);
    chromeFullscreenPoll = null;
  }
}

function markTitleBar(el) {
  if (document.documentElement.dataset.titlebar === "overlay")
    el.setAttribute("data-tauri-drag-region", "deep");
}

let chromeInFlight = false;
let chromeDirty = false;
let chromeFullscreenPoll = null;
let chromeSettleTimers = [];
function refreshWindowChrome() {
  if (!window.__TAURI__) return;
  if (chromeInFlight) {
    chromeDirty = true;
    return;
  }
  chromeInFlight = true;
  chromeDirty = false;
  window.__TAURI__.core.invoke("window_chrome").then(
    (chrome) => applyTitleBar(chrome?.titleBar),
    // Not expected: the command takes no lock and cannot fail. Should it, the
    // toolbar keeps the plain layout rather than guessing a platform.
    (error) => console.error("window_chrome", error),
  ).finally(() => {
    chromeInFlight = false;
    if (chromeDirty) refreshWindowChrome();
  });
}

if (window.__TAURI__) {
  refreshWindowChrome();
  const recheckChrome = () => {
    if (document.documentElement.dataset.titlebar !== "overlay") return;
    refreshWindowChrome();
  };
  addEventListener("resize", () => {
    if (document.documentElement.dataset.titlebar !== "overlay") return;
    refreshWindowChrome();
    for (const id of chromeSettleTimers) clearTimeout(id);
    chromeSettleTimers = [400, 1000].map((ms) => setTimeout(refreshWindowChrome, ms));
  });
  addEventListener("focus", recheckChrome);
  document.addEventListener("visibilitychange", recheckChrome);
}

/**
 * The whole page, from one `cockpit` payload.
 *
 * The grid's column count is applied, never computed: `hostColumns` is
 * `viewmodel::cockpit::host_columns` — the same breakpoint math the original
 * cockpit uses — and re-deriving it here from `hostCardMinWidth` would be a
 * second implementation free to disagree with the tested one.
 */
function renderCockpit(p) {
  const grid = $("cockpit");
  // When the sentence first arrives, a notice already up with the transport's
  // text is repainted at once (dashboard.js listens), not at its next refresh.
  const words = p.overviewLoadFailed || "";
  if (words !== overviewLoadFailed) {
    overviewLoadFailed = words;
    document.dispatchEvent(new CustomEvent("solador:cockpit", { detail: cockpitFailed }));
  }
  const cols = Math.max(1, Number(p.hostColumns) | 0);
  grid.style.gridTemplateColumns = `repeat(${cols}, minmax(0, 1fr))`;

  // The Machines Full view's title is its tile's name.
  $("hostsTitle").textContent = window.soladorDashboard?.tileHeading?.("hosts") || "";

  applyPanelColumns(p.panelColumns);
  applyRepoCards(p.repoCards);

  installCoreLadders(p.hosts);

  // Cards for hosts that are gone must take their chart bookkeeping with
  // them: CHARTS is a strong Map and chartObserver holds its targets, so a
  // removed card that isn't pruned leaks every plot node it owned.
  const live = new Set(p.hosts.map((h) => h.id));
  for (const [id, el] of CARDS) {
    if (live.has(id)) continue;
    forgetCharts(el);
    el.remove();
    CARDS.delete(id);
  }

  // Null unless the cards collapsed into tabs, in which case exactly one of
  // them stays on the page.
  const shown = applyHostTabs(p.hostTabs, grid);

  p.hosts.forEach((h, i) => {
    let card = CARDS.get(h.id);
    if (!card) {
      card = $("cardTpl").content.firstElementChild.cloneNode(true);
      CARDS.set(h.id, card);
    }
    // Cheap and idempotent: a no-op while the order is stable, and a real
    // move the moment the payload reorders (a rename re-sorts the list).
    if (grid.children[i] !== card) grid.insertBefore(card, grid.children[i] || null);
    // Hidden, not removed: a card torn down on every tab switch would lose its
    // chart nodes and therefore its sparkline history, which is the one thing
    // the cockpit is worth looking at for. `drawCard` still runs, so the
    // off-screen cards keep recording and are current the moment they are
    // shown -- and their charts repaint from the ResizeObserver.
    card.hidden = shown !== null && h.id !== shown;
    drawCard(card, h, p.volumeSlots);
  });
}

// Test-only introspection (tests/frontend/layout.spec.js's leak-regression
// check). `renderCockpit` and `CHARTS` are otherwise unreachable from outside
// this closure -- this is what lets a test drive many renders directly and
// assert chart bookkeeping stays flat, instead of waiting on real poll ticks.
// Read-only, no production behaviour depends on it.
window.__SOLADOR_TEST__ = { render: renderCockpit, chartCount: () => CHARTS.size };

(async () => {
  // The width the host grid actually has, or the window's while the grid is
  // not laid out. Rust turns it into a column count; an unmeasured 0 stacks
  // there rather than assuming wide.
  const gridWidth = () => $("cockpit").clientWidth || document.documentElement.clientWidth;

  // A reading dropped because its view has gone arrives as null (`callRust`):
  // not a failure, and nothing to paint.
  const poll = async (args) => {
    const payload = await callRust("cockpit", args, "sample.json");
    if (payload) renderCockpit(payload);
    return Boolean(payload);
  };

  // A failed `cockpit` call is told to the overview, which says what failed in
  // Rust's words and stays on screen. It used to replace the whole page.
  const pollReporting = async () => {
    const args = { width: gridWidth(), ...(window.soladorDashboard?.tileArgs?.("hosts") ?? {}) };
    try {
      if (await poll(args)) setCockpitFailed(false);
    } catch (error) {
      // A read for a tile that has left the overview is refused by Rust and is
      // not a `cockpit` failure: the dashboard says the tile is gone. Whether
      // it has is the dashboard's state, never the refusal's wording.
      // Asked once, as the failure begins: a tile-scoped read, and not while
      // already failed, so a read that keeps failing adds no dashboard reads.
      if (args.tile !== undefined && !cockpitFailed && await window.soladorDashboard?.tileGone?.(args.tile)) return;
      setCockpitFailed(true, error);
    }
  };

  // The cards are read where they are shown (a Machines
  // tile's Full view), and while the last read failed, so that the overview's
  // sentence clears on its own once `cockpit` answers again.
  refreshCockpit = async () => {
    if (!panelWanted("hosts") && !cockpitFailed) return;
    await pollReporting();
  };

  await pollReporting();
  if (window.__TAURI__) {
    setInterval(async () => { if (!settingsOpen) await refreshCockpit(); }, 1000);
    // A resize changes the width Rust decides the column count from, so ask
    // again rather than waiting up to a full poll interval to resize.
    let pending = false;
    window.addEventListener("resize", () => {
      if (pending || settingsOpen) return;
      pending = true;
      requestAnimationFrame(async () => { pending = false; await refreshCockpit(); });
    });
  }
})();
