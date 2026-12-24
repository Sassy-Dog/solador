// The Repos and GitHub Runners panels. Same discipline as the cockpit,
// Settings and the Containers panel: every string, colour, column width and
// count arrives from Rust (`app/src-tauri/src/github/`), and this file does
// layout, wiring, and nothing else.
//
// In particular there is no formatting here. The "—" that means "we could not
// find out" and the dimmed "0" that means "there are none" are two different
// Rust decisions arriving as two different `{text, color}` pairs; deriving
// either one from a number in JS would put a second implementation of that
// distinction on the other side of the IPC boundary, where no Rust test can
// see it.
//
// Nothing below uses `innerHTML`. Repo names, runner names and status words
// come from the GitHub API, and a webview parses markup — building rows with
// createElement + textContent means they reach the DOM as text and cannot
// reach it as markup at all, which is stronger than escaping them.
//
// Wrapped in an IIFE, and that is load-bearing: classic scripts share one
// global scope, so a top-level `function render()` here would silently REPLACE
// app.js's and every host card would stop painting (settings.js learned this
// the hard way). The only names crossing the boundary are the two app.js
// exposes — `callRust` and `settingsOpen` — plus the test hook at the bottom.
(function () {

/** How often both panels ask Rust for a fresh payload.
 *
 *  Deliberately faster than the Rust-side poll (the store's
 *  `panel_intervals.github`, 30s and up): the payloads are not static between
 *  fetches. The Repos panel's LONGEST column is elapsed-since-start, so a
 *  running job has to tick up, and the Runners footer goes stale on a clock
 *  this side never sees move. Asking every 10s costs one lock and one JSON
 *  build; not asking makes a running job look frozen. */
const REFRESH_MS = 10000;

/** How often to ask while a panel is still filling in.
 *
 *  Rust answers from whatever its poll loop has so far, and its first pass lands
 *  seconds after launch — so on the settled cadence a correct "loading…" still
 *  sat on the cockpit for up to ten seconds after the data was already there.
 *  The panels say when they are waiting (`payload.loading`), and this backs off
 *  the moment they stop. Costs a handful of extra no-op calls, at startup only. */
const LOADING_REFRESH_MS = 1000;

const $g = (id) => document.getElementById(id);

function node(tag, cls, text) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined && text !== null) n.textContent = text;
  return n;
}

/**
 * Reserves a column's footprint, in points, from Rust's figure.
 *
 * A *width*, never a minimum: these columns are the panel's whole legibility,
 * and one that grows to fit its own text drags every column right of it out of
 * line on exactly the rows that are interesting (#206). A payload with no
 * figure leaves the element to the stylesheet rather than to a number invented
 * here.
 */
function reserveWidth(el, width) {
  if (width !== null && width !== undefined) el.style.width = width + "px";
}

/** A right-aligned fixed-width cell. Rust owns the width, in points. */
function cellNode(cls, cell) {
  const el = node("span", cls, cell.text);
  el.style.color = cell.color;
  if (cell.title) el.title = cell.title;
  reserveWidth(el, cell.width);
  return el;
}

/**
 * The single "this panel has nothing to show yet" line — no token, or no
 * fetch has landed. Rust decides which sentence it is; there is no copy of
 * either one here.
 */
function messageNode(message) {
  return node("p", "gh-message", message.text);
}

// MARK: - Repos

function repoHeader(columns) {
  const el = node("div", "gh-row gh-head");
  // Aligns the header labels with the rows' status dots, which the header
  // has no equivalent of.
  el.appendChild(node("span", "dot gh-dot-spacer"));
  const [repo, ...fixed] = columns;
  const name = node("span", "gh-repo-name", repo.label);
  reserveWidth(name, repo.width);
  el.appendChild(name);
  for (const column of fixed) {
    const cell = node("span", "gh-cell", column.label);
    reserveWidth(cell, column.width);
    el.appendChild(cell);
  }
  // Trailing, not between the name and the cells: the block reads as one unit
  // at the row's start, and the slack collects at the panel's edge — which is
  // where a second column goes when the panel is wide enough for one.
  el.appendChild(node("span", "grow"));
  return el;
}

/**
 * Opens a repo row's GitHub Actions page in the user's real browser.
 *
 * `row.url` is Rust's (`github::actions_url`) and is never built here: the
 * granted ACL scope in `src-tauri/capabilities/default.json` admits exactly
 * two URL shapes (`github::actions_url` and `github::run_url`), so a URL
 * composed in this file would be a second author of the strings the webview is
 * trusted with. It is passed straight
 * through, unmodified.
 *
 * `plugin:opener|open_url` is the raw IPC spelling of the opener plugin's
 * command. Using it rather than `window.__TAURI__.opener.openUrl` keeps this
 * file on the same single seam as every other call the app makes — `invoke`,
 * which the Playwright suite already stubs and records — instead of a second
 * injected global that offline (and under test) is not there at all.
 */
function openRepo(url) {
  if (!window.__TAURI__ || !url) return;
  // A rejected scope surfaces here as a rejected promise. Swallowed on
  // purpose: `NSWorkspace.open` is a discard in the original too, and a cockpit panel
  // is the wrong place to report that a click went nowhere.
  window.__TAURI__.core.invoke("plugin:opener|open_url", { url }).catch(() => {});
}

/** `keep`: the cell indices a card shows (`repoCards.fields`); null keeps all. */
function repoRowNode(row, nameWidth, keep = null) {
  const el = node("div", "gh-row");
  const dot = node("span", "dot");
  dot.style.background = row.dotColor;
  // The pulse means "a human must approve this" — Rust decides which rows get
  // it, so a colour alone never has to carry two meanings.
  if (row.blinking) dot.classList.add("blink");
  const name = node("span", "gh-repo-name", row.name);
  // The same reservation the header uses. Without it the name is the only
  // shrinkable thing in the row, so in a narrow column the seven fixed cells
  // squeeze it to nothing.
  reserveWidth(name, nameWidth);
  el.append(dot, name);
  for (const cell of keep ? keep.map((i) => row.cells[i]) : row.cells) el.appendChild(cellNode("gh-cell", cell));
  el.appendChild(node("span", "grow"));

  // The original panel's `onTapGesture` + `NSWorkspace.open`. A `div` is not a
  // link, so the affordances a real one would carry are spelled out: a role
  // and a Rust-authored accessible name (the row's own text is seven numbers),
  // a tab stop, and Enter — a click-only target is a target a keyboard cannot
  // reach.
  if (row.url) {
    el.classList.add("gh-row-link");
    el.setAttribute("role", "link");
    el.setAttribute("aria-label", row.linkLabel);
    el.tabIndex = 0;
    el.addEventListener("click", () => openRepo(row.url));
    el.addEventListener("keydown", (e) => {
      if (e.key === "Enter") openRepo(row.url);
    });
  }
  return el;
}

/** The last payload rendered, so a column-count change can re-split without
 *  waiting for the next poll. */
let lastRepos = null;

/** Column-major chunks: `[1..6]` over 2 columns reads 1,2,3 | 4,5,6 — down one
 *  column and on to the next, the order the list is already sorted in. */
function chunk(items, columns) {
  const perColumn = Math.ceil(items.length / columns);
  const out = [];
  for (let i = 0; i < items.length; i += perColumn) out.push(items.slice(i, i + perColumn));
  return out;
}

/**
 * Paints the GitHub-availability verdict beside a panel's title.
 *
 * Every string and the colour are Rust's (`availability_chip`) — this file does
 * not know what "GH outage" means and must not learn. `textContent`, never
 * `innerHTML`: the detail can quote a Statuspage incident body, and those carry
 * raw markup.
 */
function renderAvailability(id, chip) {
  const el = $g(id);
  el.textContent = chip ? chip.label : "";
  el.title = chip ? chip.detail : "";
  // CSSOM, never a `style=""` attribute -- `style-src 'self'` blocks it.
  el.style.color = chip ? chip.color : "";
  el.hidden = !chip;
}

// MARK: - Repos by owner
//
// Rust groups the repos (`owners`: name order, each with its dot colour, its
// totals sentence, its totals as cells under the columns, its rows and
// whether it spans) and orders the cards (`cardOrder`); the cockpit payload
// says how many cards share a row at this width and which columns a card
// keeps (`repoCards`, on the panel's dataset). Nothing here decides any of it.

/** An owner's header row in Sections: its totals sit under their columns.
 *  `.gh-owner`, never `.gh-row`, so a repo-row selector never counts it. */
function ownerHeaderRow(owner, columns, continued = false) {
  const el = node("div", "gh-owner");
  el.dataset.owner = owner.owner;
  // A column that starts mid-owner says whose rows it continues.
  if (continued) el.dataset.continued = "true";
  if (owner.totalsText) el.title = `${owner.owner} · ${owner.totalsText}`;
  const dot = node("span", "dot");
  dot.style.background = owner.dotColor;
  const name = node("span", "gh-repo-name", owner.owner);
  reserveWidth(name, (columns[0] || {}).width);
  const arrow = continued ? null : window.soladorDashboard?.ownerArrow?.(owner);
  if (arrow) el.append(arrow);
  el.append(dot, name);
  for (const cell of owner.cells) el.appendChild(cellNode("gh-cell", cell));
  el.appendChild(node("span", "grow"));
  return el;
}

/** Each owner's rows, in Rust's order, by `rowIds`. */
function rowsByOwner(payload) {
  const byId = new Map((payload.rows || []).map((r) => [r.repo, r]));
  return new Map(payload.owners.map((o) => [o, o.minimized ? [] : o.rowIds.map((id) => byId.get(id)).filter(Boolean)]));
}

/** Sections: today's column split over the owner headers and their rows. */
function ownerSections(payload, cols) {
  const nameWidth = (payload.columns[0] || {}).width;
  const items = [];
  for (const [owner, rows] of rowsByOwner(payload)) {
    items.push({ owner });
    for (const row of rows) items.push({ owner, row });
  }
  return chunk(items, Math.min(cols, Math.max(1, items.length))).map((group) => {
    const column = node("div", "gh-col");
    column.appendChild(repoHeader(payload.columns));
    if (group[0].row) column.appendChild(ownerHeaderRow(group[0].owner, payload.columns, true));
    for (const item of group)
      column.appendChild(item.row ? repoRowNode(item.row, nameWidth) : ownerHeaderRow(item.owner, payload.columns));
    return column;
  });
}

/** One owner's card: its header, then its rows in `split` tables. */
function ownerCard(owner, rows, columns, keep, split) {
  const card = node("section", "gh-card");
  card.dataset.owner = owner.owner;
  if (owner.spans) card.dataset.span = "true";
  const head = node("div", "gh-card-head");
  const dot = node("span", "dot");
  dot.style.background = owner.dotColor;
  head.append(dot, node("span", "gh-owner-name", owner.owner), node("span", "grow"), node("span", "gh-owner-totals", owner.totalsText || ""));
  const arrow = window.soladorDashboard?.ownerArrow?.(owner);
  if (arrow) head.prepend(arrow);
  if (owner.minimized) {
    card.append(head);
    return card;
  }
  const body = node("div", "gh-card-cols");
  // CSSOM, never a `style=""` attribute -- `style-src 'self'` blocks it.
  body.style.setProperty("--split", String(split));
  const nameWidth = (columns[0] || {}).width;
  for (const group of chunk(rows, Math.min(split, Math.max(1, rows.length)))) {
    const column = node("div", "gh-col");
    column.appendChild(repoHeader(columns));
    for (const row of group) column.appendChild(repoRowNode(row, nameWidth, keep));
    body.appendChild(column);
  }
  card.append(head, body);
  return card;
}

/** Cards: one per owner in `cardOrder`. A spanning owner splits its rows into
 *  `cardCols` tables; the small owners' row takes no more columns than it has
 *  owners (`repo_owners::card_columns`, the overview's rule), so a sole owner
 *  fills the panel rather than a fraction of it. */
function ownerCards(payload, cardCols, fields) {
  const wrap = node("div", "gh-cards");
  const small = payload.owners.filter((o) => !o.spans).length;
  wrap.style.setProperty("--card-cols", String(Math.min(cardCols, Math.max(1, small))));
  // The fixed columns a card keeps, by Rust's labels; an unknown field list
  // (no cockpit payload yet) keeps every column rather than inventing a cut.
  const fixed = payload.columns.slice(1);
  const keep = fields.length ? fixed.flatMap((c, i) => (fields.includes(c.label) ? [i] : [])) : fixed.map((_, i) => i);
  const columns = [payload.columns[0], ...keep.map((i) => fixed[i])];
  const rows = rowsByOwner(payload);
  for (const index of payload.cardOrder || payload.owners.map((_, i) => i)) {
    const owner = payload.owners[index];
    if (owner) wrap.appendChild(ownerCard(owner, rows.get(owner), columns, keep, owner.spans ? cardCols : 1));
  }
  return wrap;
}

let shutOwners = "";

function renderRepos(payload) {
  const pending = window.soladorDashboard?.minimizingOwners?.();
  for (const owner of payload.owners || []) if (pending?.has(owner.minimizeKey)) owner.minimized = true;
  lastRepos = payload;
  $g("reposTitle").textContent = window.soladorDashboard?.tileHeading?.("ghWorkflows") || payload.title;
  renderAvailability("reposAvailability", payload.availability);
  $g("reposTrailing").textContent = payload.trailing || "";

  const children = [];
  if (payload.message) {
    children.push(messageNode(payload.message));
  } else {
    // Each column is a table in its own right — its own header, its own
    // right-flush numeric block. Unlike the runner list (one flex column) this
    // cannot be CSS multi-column: balancing has no way to repeat a header per
    // column.
    const panel = $g("reposPanel");
    const cols = Math.max(1, Number(panel.dataset.cols) | 0);
    const rows = payload.rows || [];
    const nameWidth = (payload.columns[0] || {}).width;
    if (payload.owners?.length && payload.layout === "cards") {
      const cardCols = Math.max(1, Number(panel.dataset.cardCols) | 0);
      const fields = (panel.dataset.cardFields || "").split(",").filter(Boolean);
      children.push(ownerCards(payload, cardCols, fields));
    } else if (payload.owners?.length) {
      children.push(...ownerSections(payload, cols));
    } else {
      for (const group of chunk(rows, Math.min(cols, Math.max(1, rows.length)))) {
        const column = node("div", "gh-col");
        column.appendChild(repoHeader(payload.columns));
        for (const row of group) column.appendChild(repoRowNode(row, nameWidth));
        children.push(column);
      }
    }
  }
  const body = $g("reposBody");
  body.dataset.layout = !payload.message && payload.owners?.length ? payload.layout : "";
  // The arrow that was pressed keeps the keyboard when the panel is rebuilt.
  const held = body.contains(document.activeElement) ? document.activeElement.dataset.item : null;
  body.replaceChildren(...children);
  if (held) body.querySelector(`.db-minimize[data-item="${CSS.escape(held)}"]`)?.focus({ preventScroll: true });
  // The space the rows took goes with them, not four readings later.
  const shut = (payload.owners || []).filter((o) => o.minimized).map((o) => o.minimizeKey).join(" ");
  if (shut !== shutOwners) window.soladorLayout?.release();
  shutOwners = shut;

  // Which accounts contributed nothing this pass, and which repos no account
  // claims. Same element and same rules as the Runners panel's: in the header
  // so a degraded panel does not grow taller and drag its row-mates with it,
  // ellipsised in a narrow card with the whole message on `title`, and absent
  // entirely when there is nothing wrong.
  const stale = $g("reposStale");
  stale.textContent = payload.footer ? payload.footer.text : "";
  stale.title = payload.footer ? payload.footer.text : "";
  stale.style.color = payload.footer ? payload.footer.color : "";
  stale.hidden = !payload.footer;

  // The reassurance line, and only once there is something to be reassured
  // about: no token means no claim about anyone's health.
  const health = $g("reposHealth");
  health.textContent = payload.health ? payload.health.text : "";
  health.style.color = payload.health ? payload.health.color : "";
  health.hidden = !payload.health;

  $g("reposPanel").hidden = false;
}

// MARK: - GitHub Runners

function statNode(stat) {
  const el = node("div", "gh-stat");
  el.appendChild(node("span", "lbl", stat.label));
  const value = node("span", "gh-stat-value", stat.value);
  value.style.color = stat.color;
  el.appendChild(value);
  return el;
}

/** The open context menu, if any — at most one, torn down before another
 *  opens and on any click, right-click or Escape outside it. */
let forgetMenu = null;

function closeForgetMenu() {
  if (!forgetMenu) return;
  forgetMenu.remove();
  forgetMenu = null;
}

/**
 * The one context menu this file owns: "Forget" over a remembered-absent
 * runner. `runners_forget` drops the name from the persisted roster and the
 * panel state, and the refresh right behind it repaints from that state — so
 * the row is gone now, not when the 10s poll gets around to it.
 */
function openForgetMenu(x, y, org, name, label) {
  closeForgetMenu();
  const menu = node("div", "ctx-menu");
  const item = node("button", "ctx-item", label);
  item.type = "button";
  item.addEventListener("click", async () => {
    closeForgetMenu();
    // A rejected invoke is swallowed like openRepo's: the row simply stays,
    // and the next right-click can try again. Org-qualified: a name two orgs
    // share is only forgotten where the operator clicked.
    await callRust("runners_forget", { org, name }).catch(() => {});
    await refresh();
  });
  menu.appendChild(item);
  // CSSOM, never a style="" attribute — `style-src 'self'` blocks it.
  menu.style.left = x + "px";
  menu.style.top = y + "px";
  document.body.appendChild(menu);
  item.focus();
  forgetMenu = menu;
}

// Any interaction that is not the menu itself dismisses it. The row's own
// contextmenu handler stops propagation, so opening never self-dismisses.
for (const type of ["click", "contextmenu"]) {
  document.addEventListener(type, (e) => {
    if (forgetMenu && !forgetMenu.contains(e.target)) closeForgetMenu();
  });
}
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") closeForgetMenu();
});

function runnerRowNode(row, forgetLabel, showOrgTags) {
  const el = node("div", "gh-row");
  // `data-kind` is what makes a registered row and a remembered-absent one
  // addressable from a test without reading their colours back.
  el.dataset.kind = row.kind;

  const dot = node("span", "dot");
  dot.style.background = row.dotColor;
  el.append(dot, node("span", "gh-runner-name", row.name));
  // The org tag paints only when Rust says it adds anything — with one org
  // watched it would restate the whole panel on every row.
  if (showOrgTags) el.appendChild(node("span", "dim", row.org));
  const labels = labelChips(row.labelChips, row.labelsText);
  labels.title = row.labelsText;
  el.append(labels, node("span", "grow"), node("span", "gh-runner-os", row.platform || row.os));

  // The status is the widest thing in the row that changes — "idle" one poll,
  // "recycling 40s" the next — so it is the one column that must be reserved
  // rather than measured. Sized by Rust for the longest word it can produce,
  // which is what holds the OS chips above in one line while a runner
  // recycles.
  const status = node("span", "gh-runner-status", row.status);
  status.style.color = row.statusColor;
  reserveWidth(status, row.statusWidth);
  el.appendChild(status);

  // The right-click "Forget" — only on a remembered-absent row, the only kind
  // with anything to forget. The label is Rust's (`forgetLabel`): this file
  // owns layout and wiring, not words.
  if (row.kind === "absent" && forgetLabel) {
    el.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      e.stopPropagation();
      openForgetMenu(e.clientX, e.clientY, row.org, row.name, forgetLabel);
    });
  }
  return el;
}

let lastRunners = null, runnerGroup = null, runnerViewSaving = false;

function runnerViewControls(payload) {
  let controls = $g("runnersPanel").querySelector('.db-view-switch');
  if (!controls) {
    controls = node("div", "db-view-switch");
    controls.setAttribute("role", "group");
    controls.setAttribute("aria-label", payload.detailLabels.view);
    for (const view of ["table", "list"]) {
      const button = node("button", "btn", payload.detailLabels[view]);
      button.type = "button";
      button.dataset.view = view;
      button.addEventListener("click", async () => {
        if (runnerViewSaving || button.getAttribute('aria-pressed') === 'true') return;
        const focused = document.activeElement === button;
        runnerViewSaving = true;
        runnerViewControls(lastRunners);
        const saved = await window.soladorDashboard?.setRunnerFullView(view);
        runnerViewSaving = false;
        renderRunners(lastRunners);
        $g('runnersViewStatus').textContent = saved ? '' : payload.detailLabels.failed;
        if (focused && !settingsOpen && !overviewOpen && document.activeElement === document.body)
          button.focus({preventScroll:true});
      });
      controls.append(button);
    }
    $g("runnersPanel").querySelector('.panel-hdr').append(controls);
    const status = node('p', 'db-view-status');
    status.id = 'runnersViewStatus';
    status.setAttribute('role','status');
    $g('runnersPanel').append(status);
  }
  const view = window.soladorDashboard?.runnerFullView?.() || 'table';
  for (const button of controls.children) {
    button.setAttribute('aria-pressed', String(button.dataset.view === view));
    button.disabled = runnerViewSaving;
  }
  return view;
}

function runnerTable(rows, payload) {
  const wrap = node('div','db-table-scroll'), table = node('table','db-detail-table');
  wrap.tabIndex = 0;
  wrap.setAttribute('role','region');
  wrap.setAttribute('aria-label',`${payload.title} · ${payload.detailLabels.table}`);
  const head = node('thead'), headings = node('tr'), body = node('tbody');
  fixedColumns(table, payload.detailLabels.widths);
  for (const label of payload.detailLabels.columns) {
    const th = node('th','',label);
    th.scope = 'col';
    headings.append(th);
  }
  head.append(headings);
  for (const row of rows) {
    const tr = node('tr','gh-row');
    tr.dataset.kind = row.kind;
    tr.dataset.runner = JSON.stringify([row.org, row.name]);
    const name = node('th'), identity = node('div','gh-runner-identity'), dot = node('span','dot');
    name.scope = 'row';
    dot.style.background = row.dotColor;
    identity.append(dot, node('span','gh-runner-name',row.name));
    name.append(identity);
    const labels = node('td','gh-runner-labels');
    labels.append(labelChips(row.labelChips, row.labelsText));
    tr.append(name, node('td','',row.org), node('td','gh-runner-os',row.os), node('td','',row.architecture), labels);
    const status = node('td'), value = node('span','gh-runner-status',row.status);
    value.style.color = row.statusColor;
    value.title = row.status;
    status.append(value);
    tr.append(status);
    for (const cell of tr.children) cell.title = cell.textContent;
    // Chips carry no separators in textContent; Rust's joined text does.
    labels.title = row.labelsText;
    if (row.kind === 'absent' && payload.forgetLabel) {
      tr.tabIndex = 0;
      const open = (x,y) => openForgetMenu(x,y,row.org,row.name,payload.forgetLabel);
      tr.addEventListener('contextmenu', e=>{ e.preventDefault(); e.stopPropagation(); open(e.clientX,e.clientY); });
      tr.addEventListener('keydown', e=>{
        if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
          e.preventDefault(); const rect=tr.getBoundingClientRect(); open(rect.left,rect.bottom);
        }
      });
    }
    body.append(tr);
  }
  table.append(head,body);
  wrap.append(table);
  return wrap;
}

function setRunnerGroup(group) {
  runnerGroup = group;
  $g("runnersBody").dataset.detailState = group?.id || "all";
  if (lastRunners) renderRunners(lastRunners);
}

function renderRunners(payload) {
  const focusedRunner = document.activeElement?.closest('#runnersBody [data-runner]')?.dataset.runner;
  const previousScroll = $g('runnersBody').querySelector('.db-table-scroll');
  const scrollLeft = previousScroll?.scrollLeft || 0;
  const focusScroll = previousScroll && document.activeElement === previousScroll;
  const restoreFilterFocus = document.activeElement?.matches('#runnersBody .gh-runner-filter button');
  lastRunners = payload;
  const view = runnerViewControls(payload);
  $g('runnersBody').dataset.detailState = JSON.stringify([runnerGroup?.id || 'all', view]);
  const group = runnerGroup && payload.groups?.find(group => group.id === runnerGroup.id);
  $g("runnersTitle").textContent = window.soladorDashboard?.tileHeading?.("ghRunners") || payload.title;
  renderAvailability("runnersAvailability", payload.availability);
  $g("runnersTrailing").textContent = runnerGroup ? group?.value || "" : payload.trailing || "";

  const children = [];
  if (runnerGroup) {
    const filter = node("div", "gh-runner-filter");
    const clear = node("button", "btn", payload.allRunnersLabel);
    clear.type = "button";
    clear.addEventListener("click", () => {
      setRunnerGroup(null);
      $g("runnersTitle").tabIndex = -1;
      $g("runnersTitle").focus({preventScroll:true});
    });
    filter.append(node("strong", "", group?.label || runnerGroup.label), clear);
    children.push(filter);
    if (group) children.push(node("p", "gh-group-summary", group.detail));
    else if (!payload.message) children.push(messageNode({text:payload.emptyGroupMessage}));
    // What put these runners in the group; a plain group has no match line.
    if (group?.match) children.push(node("p", "gh-group-match", group.match));
  }
  if (payload.message) children.push(messageNode(payload.message));
  // Stats and chips share one row, so they share one wrapper — the line they
  // sit on is `.gh-header`'s, not two siblings' worth of block flow.
  const stats = runnerGroup ? [] : payload.stats || [];
  const chips = runnerGroup ? [] : payload.chips || [];
  if (stats.length || chips.length) {
    const header = node("div", "gh-header");
    if (stats.length) {
      const statsRow = node("div", "gh-stats");
      for (const stat of stats) statsRow.appendChild(statNode(stat));
      header.appendChild(statsRow);
    }
    if (chips.length) {
      const chipsRow = node("div", "gh-chips");
      for (const chip of chips) chipsRow.appendChild(node("span", "gh-chip", chip));
      header.appendChild(chipsRow);
    }
    children.push(header);
  }
  const rows = (payload.rows || []).filter(row => !runnerGroup || row.groupId === runnerGroup.id);
  const list = view === 'table' ? runnerTable(rows, payload) : node("div", "gh-list");
  for (const row of view === 'list' ? rows : [])
    list.appendChild(runnerRowNode(row, payload.forgetLabel, payload.showOrgTags));
  children.push(list);
  $g("runnersBody").replaceChildren(...children);
  if (view === 'table') {
    list.scrollLeft = scrollLeft;
    if (focusScroll) list.focus({preventScroll:true});
    if (focusedRunner) {
      const replacement = [...list.querySelectorAll('[data-runner]')].find(row=>row.dataset.runner === focusedRunner);
      if (replacement) {
        if (!replacement.hasAttribute('tabindex')) replacement.tabIndex = -1;
        replacement.focus({preventScroll:true});
      }
      else list.focus({preventScroll:true});
    }
  }
  if (restoreFilterFocus && runnerGroup)
    $g("runnersBody").querySelector('.gh-runner-filter button').focus({preventScroll:true});

  // A healthy, fresh panel renders no warning at all — the cockpit stays
  // glanceable, and a warning means something when it appears. It sits in the
  // header rather than under the body because a line below the content makes
  // the card taller the moment it degrades. Ellipsised in a
  // narrow panel, so `title` keeps the whole message reachable.
  const stale = $g("runnersStale");
  stale.textContent = payload.footer ? payload.footer.text : "";
  stale.title = payload.footer ? payload.footer.text : "";
  stale.style.color = payload.footer ? payload.footer.color : "";
  stale.hidden = !payload.footer;

  $g("runnersPanel").hidden = false;
}

let reposVersion = 0;

/** Something was minimized: the open Repos Full view shows it before it is
 *  saved. With no such view open, the rows of the last one are still in the
 *  page, out of sight, and go. */
function minimize() {
  reposVersion++;
  if (!lastRepos) return;
  if (panelWanted("ghWorkflows")) {
    renderRepos(lastRepos);
    return;
  }
  lastRepos = null;
  $g("reposBody").replaceChildren();
  for (const id of ["reposStale", "reposTrailing"]) {
    $g(id).textContent = "";
    $g(id).title = "";
  }
}

async function reloadRepos() {
  reposVersion++;
  if (panelWanted("ghWorkflows")) scheduleRefresh(await refresh());
}

async function refresh() {
  // Two sources share this file's timer: a tile's Full view reads only its own.
  const wantRepos = panelWanted("ghWorkflows"), wantRunners = panelWanted("ghRunners");
  if (!wantRepos && !wantRunners) return false;
  const asked = reposVersion;
  // Offline (no Tauri), the dumped-fixture path the cockpit, Settings and the
  // Containers panel all use, so these panels open in a plain browser and in
  // the Playwright suite.
  const [repos, runners] = await Promise.all([
    wantRepos ? callRust("repos", window.soladorDashboard?.tileArgs?.("ghWorkflows") ?? {}, "sample-repos.json").catch(() => null) : null,
    wantRunners ? callRust("runners", window.soladorDashboard?.tileArgs?.("ghRunners") ?? {}, "sample-runners.json").catch(() => null) : null,
  ]);
  // A failed poll leaves the last good panel on screen rather than blanking
  // it: Rust already retains last-known rows through a bad fetch, and wiping
  // the DOM here would undo that.
  // One asked for before an owner was minimized would show its repos again.
  if (repos && asked === reposVersion) renderRepos(repos);
  if (runners) renderRunners(runners);
  // A poll that threw is not "loading" — it is a failure, and retrying it every
  // second would be a busy loop against whatever just broke.
  return Boolean((repos && repos.loading) || (runners && runners.loading));
}

let refreshTimer = null;

/** Re-arms the poll at the cadence the last payload asked for. */
function scheduleRefresh(loading) {
  clearTimeout(refreshTimer);
  refreshTimer = setTimeout(tick, loading ? LOADING_REFRESH_MS : REFRESH_MS);
}

async function tick() {
  // While Settings is up the cockpit is off-screen, so skip the work — but
  // still re-arm, or closing Settings would find a dead timer.
  scheduleRefresh(settingsOpen ? false : await refresh());
}

// Repos rebuilds its DOM to re-split, so it cannot ride the custom property
// alone the way the runner list does — app.js fires this the moment Rust's
// count changes, which is a window resize away and 10s sooner than the poll.
$g("reposPanel").addEventListener("panelcolumns", () => {
  if (lastRepos) renderRepos(lastRepos);
});

refresh().then((loading) => {
  if (window.__TAURI__) scheduleRefresh(loading);
});

// Brought current when Settings closes, rather than waiting out this panel's
// own timer. Re-arms too, so a panel that turns out to be loading switches to
// the fast cadence immediately.
registerPanelRefresh(async () => scheduleRefresh(await refresh()));

// Test-only introspection, matching app.js's `window.__SOLADOR_TEST__`:
// read-only, and no production behaviour depends on it.
window.__SOLADOR_GITHUB_TEST__ = { renderRepos, renderRunners, refresh };
window.soladorGitHub = { setRunnerGroup, minimize, reloadRepos, updateView: () => { if (lastRunners) renderRunners(lastRunners); } };

})();
