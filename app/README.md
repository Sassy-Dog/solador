# Solador Cross-Platform Cockpit (`app/`)

The macOS/Windows cockpit: a [Tauri v2](https://v2.tauri.app) app opening on a
compact overview of **Machines**, **GitHub Repos**, **GitHub Runners**, **Service Health**
and **Sentry Crons**. **Edit dashboard** changes tile order, visibility, scope,
presentation and width. A tile stores its own title, so these are the names a
new layout, an added tile and a new tile's Full view start with: a saved tile
keeps the title it was saved with (an existing "Runners" or "Scheduled Jobs"
tile stays that until you rename it on its settings page; there is no migration). **Add tile** also offers Containers/VMs, Usage, Azure Cost, Actions billing
and OpenClaw. Each tile opens its readings in Detail, and Detail opens the tile's own
**Full view** (see [Dashboard tiles](#dashboard-tiles)); the toolbar's
**Overview** button (`labels.back`) or **Escape** returns from a Full view to the
overview. Sources and credentials remain
in **Settings**, backed by the OS credential store. Both views share one compact
toolbar, the window's top bar: a 40px band pinned to the top of the window,
without a background frame or divider, carrying the attention chips on the left
in the overview (or **Overview** in a tile's Full view) and the actions at the
top right (with the optional window-size readout next to them when enabled). On
macOS the bar *is* the title bar
(see [The title bar](#the-title-bar)): the traffic lights sit over its left end
and the window is dragged by it. On Windows the native title bar stays above
it. **Fit window to tiles**, **Edit dashboard** and
**Settings** are 28px outline icon buttons at the top right, with labels on hover or
keyboard focus. **Fit window to tiles** sets the window's height to the current
view's content and keeps its width; the arrow beside it opens **Fit now** and
**Autosize**, which keeps doing it (see Remembered window size and position), and the
icon stays highlighted while Autosize is on. Edit
dashboard stays highlighted while editing and its label becomes **Done editing**;
**Add tile** and **Undo** also appear as icons with tooltips. **Edit dashboard** in a
tile's Full view opens that tile's settings page instead, and **Done** there
returns to the Full view.
Actions wrap when space is tight, and the bar grows rather than clips. Settings'
heading row is the same bar: its logo where the overview's is, its heading, and
**Done**, centred in the band with the overview's side gap on either edge.

### Dashboard tiles

A tile is a saved view of a source. Duplicates can have independent names, scopes,
widths and Summary/Detailed presentations (the Presentation option reads Summary or Detailed and stores `detailed`;
Detail is the name of the view and its subheading on the settings page). Hiding a tile leaves its source
monitored, and **Needs Attention** covers every source, including ones with no
visible tile. Tiles keep their saved order as readings change; the Needs Attention chips are ordered by severity (below).
Summary rows use automatic caps, with an `N more` link for remaining
resources; omitted problems are named in that count. Each tile's footer ends in
a **View** button, which opens a small menu of the views Rust names for that tile
(`views` in the tile's JSON: **Detail**, **Full view**, **Configure**; Configure opens the tile's settings page, as the edit strip's button does, without turning editing on). The frontend paints only
the ids it can open, the menu survives the 1s repaint (which waits up to about
5s while an overview button is pressed, so the press is not lost to it), ArrowDown/ArrowUp move
(wrapping), **Escape** closes it with focus back on **View**, Tab closes it and
moves on past **View** exactly as Tab from **View** would, and a click outside or
choosing an item closes it. A resource scope that
disappears stays empty.

**Summary** keeps the tile compact with status and its key readings. **Detail**
adds context in the tile and opens a compact table by default: one resource per
row, shared column headers, aligned readings and status. **Table / List** switches
between that table and a vertical list; the preference is saved per source,
independent of its tiles. Old dashboards default to Table, and failed saves leave
the previous choice selected. Wide tables scroll horizontally within the view
at narrow widths, keeping all columns available without widening the page.
Column widths are fixed by the view definition, so changing readings, names or
status words do not move neighboring columns. Truncated cells retain their full
text on hover.
Expand a resource for explanations, volumes and actions; opening one specific
resource starts it expanded. Machine volumes use an alphabetized table of mount,
used, total and usage percentage in both views. This does not change the Full host card's fullest-first
ordering or which volume triggers attention. List shows key readings and context
immediately, with secondary fields on expansion. Expansion, table scroll position
and keyboard focus survive live reading updates, and collapsing a row releases the extra
height. Detail's **Full view** button opens that tile's Full view (below).

**A `—` row's reason is its own key.** A summary-card row paints `reason` (muted,
ellipsised, on the row's line; the full text stays in its `title`) and nothing
else: `detail` is not always a reason (a Usage row's is its provider id). Rust
sets `reason` only where a `—` has one, and today that is four producers:
Claude Code's rollups message (`dashboard.rs`), a cron whose incident start is
unreadable (`crons.rs`), the Actions billing `SPIKE CHECK` and `MACOS CHECK` rows
(`actions_billing.rs`, `unknown_row`) and a plan with no limit reported
(`PlanRow.reason` in `crates/viewmodel`) (#925); the frontend never compares a
value to `—`.

**A source's Needs Attention chip never opens a source-wide panel.** Rust decides where
each chip leads (`target` on the chip in `dashboard_view`; `chip_target` in
`dashboard.rs`). When exactly one visible tile of the source keeps every row
needing attention (its scope and repository selection are applied to the same
row ids `in_scope` uses), the chip opens that tile's Detail, filtered to the
tile's scope (its rows follow the scope; its warnings are the source's whole
list, as for every source). A hidden tile is never a target. Otherwise it opens
a **trouble panel**, tied to no tile, that lists the source's attention items and warnings
in Rust's words: with no visible tile it offers **Add tile** for the source
(which adds the tile and opens its page, as **Add tile** in edit mode does); with several tiles
it links to each tile's Detail; with one tile that does not keep every item it
links to that tile's Detail and says the tile does not show every item. Every
trouble panel also carries **Manage source** (`manage` in the panel: the source
id and Rust's label), the same action as a tile Detail's, which opens Settings
where `settings::connection_route` sends that source, so a source with no tile
still has a way to its setup. Chips still read every source, even one without a
tile. Rust orders the chips (`attention` in `dashboard_view`) red first, then
amber, then muted, in source order within a colour, and the row paints them in
that order; no chip label is ellipsized. When the row is cut off, a **+N more**
button follows it (N is the number of chips whose box reaches past the row's
edge, the one thing the frontend measures; the sentence is Rust's
`attentionMore` label) and opens a panel listing every chip (`attentionAll`),
each opening its own target. Clicking an active chip again
closes its panel; clicking a different chip switches sources. The active chip
is highlighted. An open chip follows the next reading: if its tile is hidden or
re-scoped it becomes the trouble panel, if the trouble panel's source gains a
covering tile it becomes that Detail, and the trouble panel's items refresh (if the
focused tile link or Add button is gone from the new reading, focus moves to the
panel's first remaining action, or its Close button when none is left). When
Rust stops reporting the source's trouble (its chip leaves the bar), an open
trouble panel closes, with focus moved to the Edit button if it was inside the
panel; the panel paints no sentence of its own for this. A chip's tile Detail
stays open, since it is still that tile's Detail. A change a reading makes this
way is not the user acting: it leaves the status line (a save error, say) as it
is and moves focus only when it was inside the panel.

**One chip is not a source's: `Sources · N`** (#871). It counts the rows on
Settings → Sources whose status needs attention (`status.attention`): `Token needed`,
a source's missing input (`Organization slug needed`, `Organization needed`,
`Cost export needed`), `Needs Actions billing`, `Re-pair needed`,
`Not paired — not polled`, `Not read` (the credential store did not answer at
the last fill), and OpenClaw's pending device pairing. It is amber. It opens Settings → Sources
at the route Rust names (`target.settings`, `{"source": "setup"}`), which lists
only those rows, by id and in the page's order, with no group headings (a heading
with no row under it would not be shown), and says `No source needs setup.` if
none is left by the time the page opens. **All sources** returns to the full
page. The chip is absent when N is 0, and **also absent until the credential
snapshot below is first filled**: unknown never renders as `Sources · 0`. The
count is `settings::setup_rows`, the same rows `connections_section` builds for
the page, over `App::stored_secrets`: an in-memory `StoredSecrets` snapshot,
filled once at launch and re-read by every `settings_payload` (Settings opening,
and every settings command's answer, which is how a source save or removal, a
host add, edit or removal and the rest refresh it), and by a host handed over on
the `solador-app host` channel. `dashboard_view` reads only that snapshot, the
store's settings and OpenClaw's live facts, **never the credential store**
(test `a_dashboard_refresh_reads_no_credential_store`). The accepted
trade-off: a credential changed outside the app, in Keychain Access say, is not
seen until Settings is next opened. The Settings gear does not carry the count.

**A tile's Full view.** From the tile's **View** menu, **Full view** opens it
directly; in Detail opened from a tile (its **View** menu, its
`N more` link, or one of its rows or runner groups), **Full view** opens the
source's full panel holding only the tile's rows: its scope and, on Repos, its
selected repositories. Machines keeps only the tile's cards, laid out for that
many. Each panel command takes the tile's id (`tile`) and Rust does the filtering
(`tile_scope`). The panel is titled with the tile's name. When the scope filters,
Rust's note sits under the header row, for example `Scope: Healthy repos.
Totals still cover all of GitHub Repos.`: header counts, trailing summaries and
freshness lines still describe the whole source. Machines has no totals, so its
note is the scope alone (`Scope: This machine.`), and a scope that keeps no remote
machine never shows `No hosts configured`: that line counts the hosts configured,
not the cards kept. A tile scoped to everything gets the source's panel
unchanged, with no note. Until the tile's own first reading arrives the body
is hidden and Rust's `fullLoading` line stands in for it, so the rows the panel
last held (another tile) never show under this tile's name (Machines' host
tabs too); a read the backend refuses keeps the body hidden and replaces the loading line
with Rust's `labels.tileReadFailed` (`tileFailed`, #656), because no renderer
paints a failure. A failing Machines read first asks `tileGone`, which closes
the view when the tile has left the overview; any other failing `cockpit` read
makes the line `cockpitFailed` instead, and the body also stays hidden;
a reading that lands after Escape, or after another tile opened, is dropped
(`callRust` in `app.js` compares a view counter, so no renderer does). A scope
that keeps nothing says why with the tile's own overview sentence, carried on
the reading as `tileEmpty` (`dashboard::scoped_empty`, the same `empty_state`
as the tile's `empty`). The two sentences the panel body already paints, the
source's loading line and its own message, are left to the body so the Full
view never says one twice (#656); every other sentence is carried, the scope's
own and the stock `No readings are available yet.`, which no panel paints for
a source with no message. A runner group selected in Detail
carries in as the panel's filter. The toolbar's **Overview** button (first in the toolbar, Full view only, with Rust's `labels.back`) and **Escape** both return to the overview with focus on that tile's **View** button, and the
panel gets its own title back. A tile hidden or removed while its Full view is
open sends the overview back within a second, with `That tile is no longer on the
overview.`, and closes the Detail opened from it; it never leaves the source-wide
panel under the tile's name. **Full view** pressed in the Detail of a tile that
has since left the overview answers with the same sentence and stays on the
overview.

**The overview and a tile's Full view stand on one page.** `#fullView` (formerly
`#cockpitView`) hosts every panel's section; a tile's Full view shows exactly one
of them and the toolbar is moved into it while it is on screen. There is no
longer a Full view of Solador itself (no all-panels page, no `?view=details`, no
`full` action, no `allPanels` icon, no top-bar Settings gear): the overview and a
tile's Full view are the only two ways to see a panel, and Settings opens from
the toolbar's button alone. By id (built from `getElementById` and `$()` in
`app.js`, `dashboard.js` and `settings.js`):

- `#fullView` itself: `dashboard.js` reads it once at load and uses it unguarded
  (visibility, `data-full-source`, `data-full-active`, `data-tile-loading`,
  focus, the load-failure notice).
- `#cockpit`, `#hostsTitle`, `#hostTabs` and the `#cardTpl` template: the
  Machines tile's Full view (`renderCockpit`) and `gridWidth` need them.
- Each panel's section and title ids (`containersPanel`/`containersTitle`,
  `reposPanel`, `runnersPanel`, `usagePanel`, `azurePanel`, `actionsBillingPanel`, `servicesPanel`,
  `cronsPanel`, `openclawPanel`, and their `…Title`): `PANEL_SECTIONS` in `app.js`
  and `sourceTitles` in `dashboard.js` map tiles to them, and each renderer writes
  to fixed ids inside.
- `#settings` and its children (`settingsBody`, `settingsClose`, `settingsTabs`,
  `settingsSide`, `settingsSearch`, `settingsFound`, `settingsResults`,
  `settingsTitle`, `settingsStatus`, `settingsConfirm`): Settings' own surface.

The cross-file JS seams (all globals or `window` members, since the scripts share
one scope):

- `panelWanted(source)` (`app.js`): every renderer's read gate, and
  `refreshCockpit`'s (`"hosts"`). It asks `soladorDashboard.fullSource()`.
- `applySpacing` (`app.js`), called by `renderCockpit` and by `dashboard.js`'s
  `refresh`; the gap it paints is the open Full view's own tile's `rowGapPx`.
- `cockpitFailed`, `setCockpitFailed` and the `solador:cockpit` event (`app.js`);
  `dashboard.js` paints `labels.cockpitFailed` from them and, on the same event,
  repaints `#dashboardLoadError` when `overviewLoadFailed` first arrives.
- `overviewLoadFailed` (`app.js`, from the `cockpit` payload): the text of
  `#dashboardLoadError`. **Hidden dependency:** it arrives only because the
  boot read, `await pollReporting()` at the end of `app.js`, calls `cockpit`
  unconditionally. Gating that read (on `panelWanted`, say) leaves the notice
  showing raw IPC text.
- `soladorDashboard` (`dashboard.js`): `fullSource`, `tileGone`, `tileArgs`,
  `tileHeading`, `tileResponse`, `tileFailed`, `fullGeneration`, `runnerFullView` /
  `setRunnerFullView`. `callRust`'s `PANEL_READS` filter uses `fullGeneration`,
  `tileResponse` and, for a refused tile read, `tileFailed`.
- `refreshCockpit` and `refreshPanels` (`app.js`), called by `settings.js` on
  close; `settingsOpen` and `overviewOpen` are the shared flags.

`overview-standalone.spec.js` runs the overview, Settings and a tile's Full view
with a `cockpit` that carries neither a Settings label nor spacing; it does not
(and cannot) run them without `#fullView`.

- **Settings** button: visible and labelled from `dashboard_view`
  (`labels.settings`, `settings::OPEN_LABEL`; while an update waits, its name
  and tooltip are `labels.settingsUpdate` instead), and built into the toolbar by
  `dashboard.js`; `settings.js` binds it by its action. Opening and closing
  Settings fires `solador:settings`, and `dashboard.js` hides whichever of the
  overview and `#fullView` is on screen, then puts it back (a tile's Full view
  gets focus back, so its Escape still works). Closing Settings repaints the
  open tile's Full view as well as the host cards.
- **`cockpit` fails:** the overview stays up and says
  `labels.cockpitFailed` (`dashboard::COCKPIT_LOAD_FAILED`) under the top bar. A Machines tile's Full view whose `cockpit` read failed shows the same
  Rust sentence in place of its loading line (#667), and the first success
  clears it and shows the cards. The overview reads its own rows. While the
  last read failed, `cockpit` keeps being retried even with the overview up. A
  read for a tile that has since left the overview is refused by
  Rust and is not a `cockpit` failure: the frontend asks the dashboard whether
  the tile is gone (once, as the failure begins; it waits out any `dashboard_view` already in flight, then reads one of its own, and never goes by the refusal's wording), and
  the dashboard's own `That tile is no longer on the overview.` stands. Each
  failure is logged once with `console.error` (`cockpit`, `dashboard_view`)
  when it begins.
- **`dashboard_view` fails** before the first model: a failed call has no words
  of its own, so the notice is the `cockpit` payload's `overviewLoadFailed`
  (`dashboard::OVERVIEW_LOAD_FAILED`), and the failure's own text only when
  that has not arrived yet (a notice already up takes the sentence the moment it
  arrives).
- **Spacing:** each tile carries its own `rowGapPx` (and `dashboard_view`
  `spacing` is the shared gap between tiles); `app.js`'s `applySpacing` paints
  `--cockpit-gap` and `--row-gap` from the first model, so a tile's Full view
  has its row gap whether or not `cockpit` has answered.
- **Polling:** each panel renderer asks `panelWanted(source)` (`app.js`) before
  it reads. Nothing reads while the overview is up; in a tile's Full view only
  that tile's source does (`soladorDashboard.fullSource`). `cockpit` is read the
  same way (`panelWanted("hosts")`): by a Machines tile's Full view (with its
  `tile`), not by the overview or another source's Full view, apart from
  retrying a failed read and the one read `app.js` makes at boot, before any
  view is open (see the hidden dependency above).
- **Width:** `gridWidth` is `#cockpit`'s width, or the window's while the grid
  is not laid out.
- **Focus:** opening a tile's Full view focuses `#fullView`; leaving it focuses
  that tile's **View** button.

**Machines** displays colored CPU and RAM utilization bars alongside the exact
readings, with configurable green/amber/red utilization thresholds. Fractions
come from the current numeric measurements, never from parsing display text.
Unavailable measurements leave an empty track and `—` instead of a zero reading.
Each machine sits in its own inset card, so one machine's Disk strip never reads
as the top of the next machine's meters.

Below CPU · RAM sit **GPU** (utilization) and **GPU memory** (used / total GB),
then one full-width **Disk** strip. GPU memory is labelled **VRAM**. Where the
producer says the figure is the GPU's share of system RAM (Apple Silicon:
`gpu.unifiedMemory`, agent ≥ 0.7.0), the RAM and VRAM meters both carry a
**Unified memory** tooltip; an older agent that does not say gets none. RAM and
VRAM totals read in whole GB (`9.8 / 64 GB`). Neither GPU meter is threshold-coloured: a GPU
pinned at 100% is what serving a local model looks like. A host with no GPU
keeps both slots with `—`, so the rows stay aligned. The Disk strip names the
**fullest visible** volume and uses the volume colours (amber at 85%, red at
95%), the same volume the status line names when it warns. Detail columns read
`GPU`, `GPU mem` and `Disk` whatever the tile label says. A Machines tile's
page has **Disk strip** (Show / Hide), saved per tile as `showDisk`: Hide
drops the strip from that tile only. The volumes still drive the status line,
the dot and attention, and Detail still lists them.

**Hiding volumes.** Hovering or focusing a machine's card on the Machines tile
shows a **Hide** beside the Disk strip's mount, which hides that volume; the strip
then names the next-fullest one. Each machine's expanded Detail lists its volumes
with a **Hide** button, and its hidden mounts beneath with **Unhide**. Those are
shortcuts. The list's one home is the Machines tile's page, under **Volumes
shown**, for the machine picked there (including **This machine**): every mount the
machine last reported as a checkbox, plus any hidden mount it no longer reports,
so it can still be unhidden. It lives there rather than in Sources because
hiding a volume changes what the Machines tile judges, not how the machine is
reached, and it sits beside the limits that judge the volumes that remain. A
hidden volume is still measured but leaves the Machines tile,
the Hosts panel cards, the Disk strip, the status line and attention. All three
(the strip's Hide, Detail's Hide / Unhide and the page's **Volumes shown**) go
through `machine_set_volume_hidden`, which writes `Host.hidden_volume_mounts` or
`Settings.local_hidden_volume_mounts` in `store.json` without reloading the poll
set, so a hide never costs a host its sparkline history (the original view's
`applyHiddenMounts()` vs `reload()`). The filter runs once per frame in the `cockpit` command's
`apply_machine_preferences` (`app/src-tauri/src/volumes.rs`), on `cockpit_with`'s
payload and before either view reads the cards.

Machines Detail also shows thermal pressure: Normal, Fair, Hot or Critical when
the host reports it, and `—` when unavailable, in both Table and List. Local and
remote Macs use the same OS reader (`crates/thermal`); remote Macs need an agent
with thermal collection enabled. Linux hosts do not currently report a pressure
state, and their temperatures are not converted into an assumed Normal state.

Set CPU and RAM warning/critical percentages on a Machines tile's page, under
**Machine alerts**: one table with a row for **All machines** and one per
machine, including **This machine**. Defaults are 70% warning and 90% critical for
both. Each percentage must be a whole number from 1 to 100, with warning below
critical; the thresholds are inclusive. A machine with no limits of its own shows
the shared ones, muted; typing in its row gives it its own four, and the row's
button makes it follow **All machines** again. Overrides follow stable machine
IDs and are removed when a remote host is deleted. A row saves as a whole when you
leave it (`machine_save_alerts`), because a warning and its critical limit are
judged together, and it stays outside the dashboard's undo history. A refused
row keeps its numbers, with Rust's reason under it. Settings → Sources
carries none of it any more: the machine's address, port, token and pairing stay
under Sources.

The limits apply on the next render without restarting or resetting history.
Overall CPU/RAM colors, the Machines row dot and the attention count use the same limits.
The CPU limits apply to **sustained** load (#545): CPU counts as over a threshold
only when the lowest of the last 60 samples (about a minute at the 1 s poll) is at
or above it, so a build or test run that crosses 70% for a few seconds raises
nothing. A host with fewer than 60 recorded samples (just added or the app just
launched) raises no CPU alert yet; the window counts successful samples, so an
outage does not reset it. The meter's fill and `%` always show the live sample.
A CPU/RAM breach alone leaves the row reading `Connected` (the meters carry it); a
thermal breach reads `Thermal: Hot` / `Thermal: Critical` and wins over it;
per-core colors, memory-pressure, thermal, disk-space and connection checks retain
their own meanings. The RAM thresholds apply to used memory divided by total
memory, and **only where the machine does not report the kernel's memory-pressure
level** (#544): a Mac keeps RAM full on purpose (compressed memory, caches), so a
Mac's RAM meter and attention follow `memory.pressureLevel` instead — normal is
green, warning amber, critical red — whatever the percentage. The meter's fill
stays used ÷ total either way, and the host card's `Pressure:` line reads the
level's word (`normal` / `warning` / `critical`). Linux, Windows and an agent
predating the field keep the thresholds. Invalid edits save nothing, and a disk write failure
restores the effective preferences and keeps what was typed.

For an expected CPU or RAM warning, open the machine's **Details** and choose
**Acknowledge CPU warning** or **Acknowledge RAM warning**. Both Table and List
offer the action in the machine's expanded details. It removes only that
machine/metric's **warning** from Needs Attention; the reading and machine dot
stay amber, and the overview meter carries a muted **✓** beside its value (as
Detail does), with an explanatory tooltip. It is never a line of text of its own,
because an acknowledged warning can last all day. **Critical always needs attention**, including
critical macOS memory pressure. Disk, thermal, connection and other metric
problems remain independent. Critical readings never carry the ✓.

Acknowledgements persist in `settings.machine_alerts.acknowledged_warnings`, keyed
by stable host ID and CPU/RAM, across restarts, normal readings and critical
episodes. They stay until **Clear CPU/RAM acknowledgement** is pressed in the same
details, including while the metric is normal or the machine is unavailable.
Returning from critical to warning reapplies the acknowledgement. Changing or
resetting thresholds does not clear it; deleting a remote host does. Saves are
applied only after persistence succeeds, and an in-flight dashboard read cannot
replace the newly saved state with an older acknowledgement.

**GitHub Repos** and **Runners** offer **Rows to show** on their pages: Automatic,
5, 10, 20, 50 or All, independent of Summary/Detailed presentation. All grows
the tile in the page scroll. Repos also has a checklist of repositories within
the tile's scope; leaving every checkbox clear includes all repos, including
new ones. Click Repo, Issues, Ready, PRs or Status to sort; click again to reverse.
Counts use raw numeric values, unknowns stay last in either direction, and ties
use repository identity. Status sorts Unreadable, Failed, Waiting (a run held at
an approval gate), Running, Healthy. A repo with any run in flight, on any branch
(an unrelated PR or Dependabot run included), reads Running, or Waiting at a gate,
even when its last main or PR run failed; it reads Failed again once nothing is
running. The panel header still counts the failure (`1 running · 1 failed`). A
Running repo leaves **Needs Attention** while its runs are in flight; a Waiting one
stays, because a human must act. Only a run queued past the stuck threshold keeps
a busy repo Failed. The column and direction are saved per tile; numeric columns
start descending, Repo and Status ascending.

An **Unreadable** repo says why. Its row carries `unreadableReason`, the
classified failure's own words (the runs fetch's `GitHubError::user_message()`,
the failed account's reason, or "no GitHub account is set for this repository"
for a repo no account owns), never a raw error string; the key is absent on every
readable row. The overview row's Detail reads `owner/name · reason` where a
readable repo reads `owner/name · longest running: …`; the row's hover title is
its name, status and that Detail joined by ` · `
(`toolkit · Unreadable · acme/toolkit · reason`).

Runners default to **By OS, architecture and group labels** (the shipped overview tile and any
GitHub Runners tile you add start there); **Individual runners** is one click away. A
saved tile that says `list`, or carries no choice, stays a list.
Each type shows busy / online (`2/3 busy`, or `none online`) in Summary, with
the full busy, idle, offline, recycling, missing and unknown breakdown on hover,
in Detail and in **Detailed** presentation. A type with a missing runner leads
with that instead (`1 missing`, in red), and keeps its load in its tooltip,
Detail and Detailed breakdown. Its
colour is its load, busy ÷ online: gray while nothing is busy, green, amber from
half busy, and red once no runner is free — every online runner busy, or none
online. Offline, recycling and missing runners are not capacity. A missing
runner also turns its type red, and is the only thing that raises Needs
Attention; a fully busy type never does. Grouping follows the tile's scope and
precedes its row limit. Selecting a group opens the inline **Detail** inspector,
just like selecting a machine, while keeping the dashboard visible. It shows
that group across the source with current counts and individual
members. Detail's **Full view** opens the tile's Full view with the selected group
as its filter; the tile's **View** → **Detail** opens all runners within its scope. The saved Runners Table/List
choice applies to both Detail and Full; List stays in one vertical column.
In Full, **All runners** clears the temporary filter, and returning to Overview
restores the inline Detail selection. Membership and counts follow live readings
in both views; a group with no remaining members says so instead of showing
other groups. Full runner rows include architecture and labels and retain the
absent runner's Forget action. A long group name wraps in a small tile rather
than being cut off.
Detail and Full show each runner's **labels** as chips, in a Labels column and
on each List row: the label that decided its group is highlighted, GitHub's own
(`self-hosted`, the OS, the architecture) are muted, and a remembered absence
whose labels were never recorded reads `— not recorded`. Chips lead with the
label that matched, then your own, then GitHub's. A List row wraps them; a table
cell keeps its row compact on one line, so a narrow cell gives up GitHub's
labels first (the OS and Architecture columns already say them), and its
tooltip names every label. The Labels column has a base width like every other
column, so it does not push **Status** out of a narrow Full view. A group opened in
Detail or Full names what put its runners there: `matched by runner-large`, or
for `other`, `carries none of your group labels` — with `· 2 not recorded`
appended when some of its runners' labels were never recorded, and `labels not
recorded` when none were.
Table supports the context-menu key or Shift+F10 on an absent runner as well as
right-click. Full panels share Detail's palette and heading style; focused Full
panels fit their rows rather than reserving an empty list area.
Architecture comes from GitHub's ARM64, X64 or ARM labels and survives in the
absence roster. Missing or conflicting labels render Unknown architecture.
**Runner group labels** split a type further, by labels your runners carry.
They are edited on any GitHub Runners tile's page, under **Group by labels**:
a shared setting, saved on the click, that applies everywhere runners appear —
every GitHub Runners tile and its Full view (see [Where a setting
lives](#where-a-setting-lives)). **A type splits only where a listed label
appears**: list `runner-large` and, if a Linux · X64 runner carries it, Linux ·
X64 becomes `LINUX · X64 · runner-large` and `LINUX · X64 · other`, while a type
where no runner carries it stays one plain `OS · ARCH` group with no `· other`.
The split is decided across every runner Solador knows — every organization,
registered runners and remembered absences — never per tile, so a group means
the same thing in a tile, its Detail and Full. A runner joins the group of the
first listed label it carries, matched ignoring ASCII case the way GitHub
matches `runs-on`; one carrying none is `other`. **Move up** / **Move down**
reorder the list, which is the order that first match reads. **Remove**
asks first: the first press turns the button into `Remove this label?`, the
second removes the label, and moving focus away puts `Remove` back and removes
nothing (the list is saved outside Undo, so nothing could bring it back). Nothing is listed
until you list it, and with nothing listed the types are exactly OS ·
architecture. Each listed label says how many runners carry it (`runners not
read yet` before the first read), so a typo that would put every runner in
`other` shows where it was typed, and labels your runners carry that are not
listed appear under **Seen on your runners**, one click from being added. Every
label survives in the absence roster too, so a recycling runner keeps its
group; a roster record from before labels were stored joins `other` (or the
plain group, where there is no split) until its next sighting, and keeps its
alarm — a missing runner still turns its group red.
The group is decided once per runner row in Rust (`groupId`, `groupLabel`,
`groupRank`), and the tile, Detail and Full all read it, so a group always
opens onto the runners it counted.
The existing source warnings accompany grouped counts too.
A **GitHub Repos** tile groups its repos **by owner** (the part of
`owner/name` before the slash, `viewmodel::repo_owners`), laid out as
its page's **Layout** says: **Cards** (the default, and what a store written
before the setting reads) gives each owner its own box, small owners sharing
a row and one showing more than 8 rows spanning the tile with its rows split
into columns (2 columns on a wide tile below 1340px overview width — including
1028px half-screen — and 3 columns at 1340px and above, so repo names stay
readable); **Sections** is one table with a header row per owner. Each
owner's header carries its dot and its totals (issues, PRs, Dependabot, and
how many are running) over every repo in the tile's scope, and the row limit
applies per owner, each with its own "N more" line. A row carries its backlog
on the row itself, in both presentations: numeric-only Issues, Ready, PRs and
Dep columns at every tile width, without repeated labels or dot separators.
When any card or split column is narrower than a small tile (a tiny tile, a
medium tile with two cards, or a spanning owner's two columns, across), every card in the tile
keeps Issues, PRs and Dep, and its dot alone carries the status. *Ready* is the repo's open issues
whose project-board Status is `Ready`. Counts come verbatim from the detailed
table's cells, so an unreadable count is the same `—` there. Hovering the PRs
count (here and in the full Repos panel) says how many Dependabot opened —
`7 open PRs · 5 from Dependabot` — and every Repos layout has a **DEP**
column right after PRS with that Dependabot count; an unreadable PR count has
no tooltip and reads `—` there. Repos Detail lists each owner's repos under
the owner's name. Numbers and their
column headers align to the right in fixed-width slots. The status column
is exactly as wide as the widest Repos status (`Unreadable`, 10ch), and a long
repo name ellipsizes before the counts give way. A repo with a run parked at a
deployment-protection gate reads `Waiting` (GitHub's own word) in the overview
row and its Detail (the full panel shows the dot, not a status word); the
overview dot pulses like the full panel's, the row's tooltip carries
`Approval needed` after the label and status, and **clicking the row opens GitHub**
instead of Detail: at the waiting run (where **Review deployments** is) when one
is waiting, at the repo's Actions page when several are. Rust composes both
URLs; every other row still opens Detail. Full count labels remain in
the accessible row name. Keeping counts on the same line makes the overview
compact at laptop widths; longer content
extends the page instead of creating a scrollbar inside the tile.

Live status changes keep the dashboard footprint stable without scrolling inside
its tiles. On the overview, the attention chips sit directly in the top bar
packed from the left at their own width, with no separate bar, heading or
subtitle. That chip row has a fixed height whether it holds nothing or
every source — overflow scrolls sideways rather than adding a row, and a
**+N more** button after the row counts the chips past its edge — so status
changes do not push the dashboard down. Tile warnings replace the scope/presentation
subtitle in the same fixed-height line, leaving only a 6px gap before the content.
The scope and presentation remain in the heading's accessible description and hover
title; long diagnostics are abbreviated visually, with complete accessible text and
their own hover title retained. Healthy tiles and previews reserve no separate
warning row. A tile on the overview that has warnings also carries a **Manage source** button
beside that line, outside its clipped text (`warningAction` from `tile_view`, label
and source from Rust, `null` when the tile has no warnings; the settings page's preview card paints the warnings without it): it opens the same
Settings route as every Manage source (`manage` with the tile's own source and
scope), the tile's source, not the editor a single warning names. A source that
failed with no rows says its sentence once on its tile (the empty-state line):
`tile_warnings_shown` leaves that red `message` out of the tile's warnings, while the
source's own `warnings`, the chip, Detail and Full view still carry it. Status values
use fixed columns, and machine metric slots show `—` while disconnected. Tile headings
capitalize each word, preserving brand/acronym casing, including saved names.

Tile bodies, hidden previews, the Detail inspector, full panels and host
cards grow to fit their content in the **page's** scroll. `layout-stability.js`
retains their largest measured height at the current width, so temporary empty
or failed polls do not collapse them; with Autosize on, a page that stays shorter
for four readings, an empty or failed one included, gives it back (see Remembered
window size and position). Minimum reservations are 196px for Machines,
144px for other summary tiles, 360px for detailed tiles/List inspectors, 200px for
list panels, 300px for Usage/Azure Cost/Actions billing/OpenClaw, and 960px for host cards. The
200px and 300px panel floors hold outside a tile's Full view; inside one a panel
fits its content (`dashboard.css` sets `min-height:0`) and keeps only what
`layout-stability.js` measured in that same tile's Full view. Opening or switching
a Full view releases any floor measured under another tile or none, in the mutation
callback, before the next frame or any other task can measure it, so a frame painted
while the app booted never sizes a Full view. Closing releases nothing: the hidden
body keeps its floor for that tile's next opening. A Full view is
keyed on its tile, so two tiles of one source do not share a floor; a tile keeps
its own floor until another tile's Full view opens. The release applies to host cards too, whose 960px
stylesheet floor still holds.
Table inspectors fit their rows without a minimum-height reservation.
These are floors, never clipping limits. The one exception is the hidden-tile
library's preview, which scrolls inside `min(440px, 55vh)` like the list beside
it (440px with Autosize on), so a tall tile's preview cannot push **Restore** and **Remove** off screen. New resources or a first larger reading
can expand the page; resizing or changing a tile’s source, scope, presentation,
row limit, repo selection, runner view, or a deliberate Detail expansion,
filter or view change resets its measured reservation.
Disconnected host cards hide old readings while retaining their occupied space.
Settings reserves space for probe results and status messages. A host's Test
result has its own line below the row's buttons and wraps across the row rather
than scrolling, so a long one moves nothing above it. About places
update buttons first with extra spacing, followed by the update status and help,
then release notes that fill the remaining space and grow with the page. Neither
the buttons nor the notes have an internal scrollbar. While the launch (or a
manual) check has an update waiting, Rust marks the Settings gear in the
overview and in a tile's Full view (`updateAvailable`, with the accessible name
in `labels.settingsUpdate`; the dot is decorative and absolutely placed, so the
toolbar's height does not change) and badges **About** in the settings list (`nav`'s `badge`,
read from `about.updates.badge`). An install in progress or applied clears both;
any other install failure (the pre-install re-check erroring, the download,
signature check, bundle replacement or installer launch failing, or no app
handle) brings them back, because the offer stands, but an install refused with
`the update is no longer offered` (the feed withdrew the version after the
launch check) ends the offer: no Install button, dot or badge. That refusal
stays in the status line until a check that finds nothing newer replaces it; a
check that errors keeps it, and a check that finds the version again keeps it
beside a restored Install button. When the check
runs is unchanged: once at launch, and on the button. Notes render Markdown
headings, bullet/numbered lists, emphasis and code as DOM elements. HTML remains
literal text, and link destinations remain selectable text alongside their labels,
like About's other URLs. Dashboard action successes
are announced to assistive technology and also painted, as a non-live
`.db-action-note`, in the open inspector (else directly under the sticky
toolbar, so a scroll to the saved tile cannot hide it) until the next action
clears it; failures appear
beside the relevant control or inspector, and reading failures under the top bar.
Browser regressions measure both status stability and fully visible
content at narrow, medium and wide window sizes.

In edit mode each tile's strip has **Move** (drag), the **←** / **→** arrows, a
**1/4** (Tiny) / **1/3** (Small) / **1/2** (Medium) / **2/3** (Large) / **3/4** (X-Large) / **Full** toggle (3, 4, 6, 8, 9 and 12 of the 12
grid columns) and **Hide**. Placement, width and
visibility edits save immediately, each as one Undo step. After an arrow press
focus stays on the same arrow of the moved tile (the other arrow once the tile
reaches the first or last place) and the tile is scrolled into view, so repeated
Enter or Space presses keep moving that one tile; a failed save moves nothing. A mouse pointer cannot follow the
tile, so after a mouse-initiated arrow move the strips ignore mouse clicks until the pointer has moved at least 2px
(the browser's synthetic move after the repaint does not count); keyboard presses are never ignored (#888). Width edits save for the active layout breakpoint (**Compact**, **Standard**, or **Wide** — cutoffs editable in Settings → **Window** → **Layout Breakpoints**, defaulting to `800 px` and `1360 px`), with Standard stored on `width` and Compact/Wide overrides in `widths`; below 560px every width fills the row. The settings page's **Width** edits the same active breakpoint and says which.
Everything else about a tile is on its settings page. **Undo** reverses successful edits in the current session.
Failed writes preserve the previous layout and what was typed. **Hidden tiles**
opens a library with each saved tile's scope, size and current preview. **Restore**
returns it to its saved position. **Remove tile** is on the tile's page and in
the hidden library; Undo restores its identity, scope, visibility and position.
Removing or hiding a tile keeps its sources and monitoring. Layout and sources are separate: the
optional `dashboard` store field holds tile identities, scopes and order, plus a
revision that rejects stale saves. Stores without it receive the default five
tiles. An intentionally empty layout stays empty. Existing sources,
credentials and preferences are retained. Layout settings from before tile views (core rows, row spacing, host overflow, Table/List) are copied onto tiles once, on upgrade; a value with no tile to apply to is dropped.

**Minimizing.** The arrow at the left of a tile's name, or of a box inside three
of them (a repo owner, a machine, an AI Usage card with meters), leaves only that
line: the dot, the name and the text already at its right. A minimized tile keeps
its name and its count line; its **View** button goes with the rest. The space goes
at once, and the window follows with Autosize on. Beside a taller tile a minimized
one shrinks where it is and leaves a gap. Alerts still count everything in it.
What is minimized is kept per tile (`Settings.minimized`, by tile id), apart from the layout: it survives a
relaunch, is not an Undo step, and is dropped at launch for a tile that no longer
exists, or when a source adds a new tile under the same id. A duplicate starts out as its original was. Something new under a minimized
owner is minimized with it. `minimize.rs` applies it to the finished
`dashboard_view` payload, so the scope, totals and order never depend on it.

A minimized owner's repos are left out of the tile, its Detail and its Full view, and
opening the owner in any of them opens it in all three. Under a tile minimized as a
whole every owner is minimized, with no arrow of its own. **Minimized owners show**
on the tile's page is **Name and totals**, or **Nothing**: the line then reads
`Minimized` beside its dot, with no totals and no tooltip, and nothing painted for
that tile carries the name (an owner is stored, and its arrow keyed, by a hash of it).
A tile's own warnings follow its own minimized owners, a name in a URL or a list
included. A word neither choice offers is refused when saved; in a hand-edited
`store.json` it reads as **Name and totals**. Text outside the tiles (the
panel a **GitHub Repos** alert opens, an approval notification) leaves a repo unnamed
when a visible Repos tile covers it and every one that does has it minimized
(`minimize::held_back`). **Still named:** the same repo in another Repos tile where
its owner is open; in an alert or a notification, a repo that no visible Repos tile
covers (the tile is hidden, or its checklist or scope leaves the repo out); repos and
accounts in Settings; the organization in the GitHub Runners tile; and the top repos
in the Actions billing tile.

**Add tile** offers Remote machines, Repos needing attention and Linux runners
as presets, followed by all tile types. Choosing one saves the tile at the end of
the dashboard and opens its settings page; **Undo** takes it back.
Presets use existing sources and retain unknown, waiting and failed readings.

`dashboard_view` composes the existing cached panel readings; it starts no new
pollers. Rust owns attention, scope filtering, truncation and the rendered text;
`viewmodel::dashboard` owns repository ordering and runner aggregation. The
frontend suite's `sample-dashboard-expanded.json` is dumped through the same
Rust projection (`--dump-dashboard <path> --expanded`) to exercise All, sorted
repos and grouped runners without recreating those rules in JavaScript.
`sample-dashboard-chips.json` (`--chips`) is Rust's view of a layout where each
source's attention chip leads somewhere different, so the chip tests assert
Rust's targets rather than recomputing them. It also carries the `Sources · N`
chip, counted over the rows `sample-settings.json` marks as needing setup.
`dashboard_save` validates and saves the whole layout, rolls memory back if the
atomic disk write fails, and returns the persisted overview. The frontend sends
one save at a time, in order, and rejects older revisions.

**A tile's settings page** is under **Tiles** in the Settings list, which has the
tiles on the dashboard in its order, then the hidden ones, then a page for each
type that has a source but no tile (**Not on dashboard**, with **Add to
dashboard**). Ways to it: that list, the tile's **View** → **Configure**,
**Configure** in the edit strip, and **Edit dashboard** in the tile's Full view.
Adding or duplicating a tile, and a search result, open it too.
**Done** or Escape goes back to the tile it was opened from, or to its Full view.

The page has the tile's name with **Duplicate tile**, **Hide** and **Remove tile**;
a preview that follows the live readings at the width the tile has on the
dashboard; **Display**, **Layout** and **Other views** (Detail and Full view);
**Refresh rate**, which says what the source's rate is and links to it under App; and
last **Every <source> tile**, which holds what all tiles of that type share: machine
alerts, volumes, billing alerts, group labels and container rules. Rust sends the sections, fields, choices and words
(`dashboard.rs`'s `page_sections`), so a field is offered only on the sources that
have it. `app/ui/tile-settings.js` paints the page, `tile-shared.js` its shared
section, and `fields.js` decides when a field saves (see **How a change is
saved**). A duplicate is saved after its original and its page opens. **Position**
moves the tile to the beginning or after another visible tile; a destination
that has gone is refused.
**Manage source** links resolve a host or repository's
saved owner; aggregate links show the relevant source types. Ambiguous or
removed owners stay a choice instead of silently selecting another account.
Empty filtered tiles offer **Choose scope** and retain their original scope.
Local sampling runs outside the lock used to read
cards; a slow volume lookup leaves the window responsive and marks readings
stale after five seconds without a completed sample.

The dashboard tests cover these rules with real Rust panel fixtures and temporary
stores. Browser tests cover editing, persistence through an IPC double, failed
saves, delayed reads, navigation and responsive layout under the app's CSP. They
do not exercise native Tauri IPC. Native checks can reuse saved credentials via
`./dev run` with a stable signing identity. `SOLADOR_STORE_DIR` isolates
settings only; it still uses the normal credential service. A separate credential
service is needed only for a deliberately credential-free run. Ad-hoc builds do
not preserve Keychain recognition across rebuilds. For a native smoke check, use
the scratch-store procedure below, then hide/restore a tile, duplicate Machines
with a Remote machines scope, relaunch, and verify the saved view. Open the
duplicate's **View** → **Detail** and its **Full view**: only its machines, under
its name and scope note; Escape returns to it. Open source settings, and confirm Overview
returns correctly. Click a **Needs Attention** chip for a source with one tile
(its Detail, in that tile's scope), for one with no tile (the trouble panel and
**Add tile**) and for one with two tiles (a link to each Detail); none of a
source's chips opens a source-wide panel. (The `Sources · N` chip opens Settings,
and has its own row in the extras below.) The full-panel smoke checklist starts from a tile's **View** →
**Full view**; the tile's Full view has its own row in the extras below. The macOS dashboard smoke
passed on 2026-09-18 with real IPC, a scratch store and an empty, isolated
credential service in the test build. It covered hide/restore, duplication and
independent scope, rename, width, presentation, arrow ordering, Undo, pointer
dragging, relaunch persistence, full-panel navigation and connection settings.
That run did not test authenticated providers. On 2026-09-19 a fresh, normally
signed build reused saved credentials without a Keychain prompt and displayed
live data in the overview and full panels. Windows remains unverified. The fix
for dragging a tile to the last position was checked in Chromium and WebKit on
2026-09-19; native dragging was not repeated. A further native check that day
verified scoped previews, width changes, Return without saving, the exact host
connection editor, and returning with the draft intact. Explicit Add followed
by Undo restored the original five tiles. No saved connection was changed and
no password prompt appeared. A paused-sampler regression test verifies window
reads stay available; the rebuilt native window also remained responsive during
the tile check. A further placement check verified the native dropdown, live
order preview, duplication beside the original, explicit insertion after
Runners, focus on the saved tile, and Undo back to the original layout. Return
in the position picker did not save the draft. See the recorded runs below.

### Where a setting lives

One rule decides where a control goes, so an operator looking for a setting
looks where it acts:

| # | If the setting… | It lives in… |
|---|---|---|
| 1 | changes what a tile shows | that tile's **settings page** (Settings → Tiles) |
| 2 | is about reaching a source (token, account, host, address, or the opt-in to read another program's sign-in) | **Settings → Sources** |
| 3 | is app-wide, or is how often a source is read (crash reporting, updates, refresh rates) | **Settings → App** |
| 4 | is shared by every tile of a type | the page of any tile of that type, under **Every <source> tile** |

In-place actions on an item, such as hiding a volume from the Disk strip or
acknowledging a warning in Detail, are shortcuts, not homes, and are not ruled
on here.

**How a change is saved.** A tile's page and **Refresh rates** have no Apply button:

| What | When it saves | How to go back |
|---|---|---|
| A menu or a tick | when it changes | **Undo** for the tile's own settings |
| Typed text or a number | on Enter, or when you leave the field | Escape puts the saved value back before it is sent; **Undo** after |
| A machine's four alert limits | when you leave the row | the row's button |
| Something shared by every tile of a type | the same way | its own reset or **Remove**; **Undo** does not cover it, and the section says so |
| A refresh rate | on Enter, or when you leave the field | **Use default**; **Undo** does not cover it |

A value Rust refuses stays in its field with Rust's reason under it, and the saved
value stays in force; nothing is clamped silently. The reason waits for a mouse
press in progress to end, so it never moves a button out from under the click.
Leaving the page saves what was still being typed, except a group label not yet added, which it asks about. If that is refused, Settings asks before dropping it. A
reading never changes a field that is being typed in, is on its way to Rust, or
was refused. Saves go one at a time and none is dropped. **Undo** sits in the top
bar, also in Settings, and names what it takes back (`Undo GitHub Repos width`).

**Worked example: runner group labels** (rule 4). The labels change what every
GitHub Runners tile and its Full view show, so they are on a GitHub Runners tile's
page, under **Every GitHub Runners tile** → **Group by labels**. They save on the
click (`runner_group_label_add` / `_move` / `_remove`).

**Where things are today**, and the follow-up that applies the pattern to what
does not fit it yet:

| Setting | Lives in | Fits? |
|---|---|---|
| Rows to show, repo checklist, Disk strip, runner view (and Repos sorting, by its column headers) | the tile's page, or the tile itself | rule 1 |
| Runner group labels | any GitHub Runners tile's page | rule 4 |
| Container Group Rules | any Containers tile's page (#613) | rule 4 |
| Accounts, tokens, hosts, providers | Settings → Sources | rule 2 |
| The Actions billing organization and its billing token (a fine-grained PAT of its own, never the GitHub account's) | Settings → Sources → **Actions billing** | rule 2 |
| Crash reporting, updates | Settings → **Privacy**, Settings → **About** | rule 3 |
| Window size readout (a `width × height` pill next to the top-right controls for describing breakpoints) | Settings → **Window** | rule 3 |
| The Actions billing spike multiple and floor, and the self-hosted repo list | any Actions billing tile's page (**Billing alerts**) (#770) | rule 4 |
| CPU/RAM thresholds, per-machine overrides, the hidden-volume list | any Machines tile's page (**Machine alerts**, **Volumes shown**); the Disk strip's and Detail's Hide / Unhide stay as shortcuts | rule 4 ([#612](https://github.com/Sassy-Dog/solador/issues/612)) |
| Refresh rate of Containers, GitHub (Repos and Runners), Services, AI Usage (local logs; API spend; plan limits), Usage (metered providers), Azure Cost, Actions billing and Sentry Crons | Settings → **Refresh rates**, all nine, each with its floor, the reason for it and the tiles it moves when there is more than one type. A tile's page says what its rate is, in that tile's words (AI Usage: "API spend and Copilot — also polls Neon, Sentry and Vercel for Usage"), with a **Change** link. Only a metered rate's help ends with the spend-decision sentence ([#614](https://github.com/Sassy-Dog/solador/issues/614), [#859](https://github.com/Sassy-Dog/solador/issues/859)) | rule 3 |
| Refresh Interval (it drove GitHub, Services and the Claude rollups together) | **split, not moved** ([#615](https://github.com/Sassy-Dog/solador/issues/615)): not one setting, because it drove two unrelated loops. Each source now has its own rate and its own floor; GitHub's one rate moves **both** the Repos and the GitHub Runners tile. A store that had chosen 30s or 5m is carried into all three on load. **Refresh rates** listed all nine read-only for a while ([#858](https://github.com/Sassy-Dog/solador/issues/858)) and now edits them | rule 3 |
| CPU core rows, Row spacing, host overflow, Detail / Full view Table-or-List | the tile's page → **Other views**, per tile | rule 1 ([#647](https://github.com/Sassy-Dog/solador/issues/647)) |

### Settings and sources

Settings opens on **Sources**, with one entry per GitHub account, remote
host, usage provider, Azure export, Actions billing org, OpenClaw gateway, custom status page and
each of the sources below that you have added. Entries are grouped under the
tile they feed (GitHub, Machines, Usage, AI Usage, Azure Cost, Actions Billing,
Service Health, OpenClaw), in that fixed order; Rust decides the headings and
the grouping, and a source that feeds several tiles is listed once, under its
first. A tile's **Manage source** list is not grouped. Each entry names the
panels it feeds. GitHub repos and runners share the account editor; Sentry usage and
scheduled jobs share Sentry's page. **Add source** lists every source there
is, and nothing is built in: a fresh store has no sources and reads nothing. A
store written before these existed reads This machine, Service health and Claude
Code's logs as on, because they were, and a stored Sentry token feeds both its
Usage section and Sentry Crons, as it did (`sentry_usage_enabled` and
`sentry_crons_enabled` read as on when the file has neither).

**Anthropic**, **OpenAI**, **Service health**, **Neon**,
**Sentry**, **Vercel**, **Azure Cost** and **Actions billing** are **added** through steps. **An added source is one page**
(`sourcePage` in `app/ui/settings.js`): its row, its entry in the settings list and a tile's **Manage source** all open it, and
Finish lands on it. The page reads the source's choices back: **Setup** holds what more than one part asks for (a source with one
part asks for everything there), **What to read** has a tick for each part with that part's own fields under it, and one
**Save changes** sends all of it. **This machine** has nothing to fill in, so its page is Rust's help, **Monitor this source** and
**Remove source**. Unticking **Monitor this source** pauses it on the spot (`settings_set_local_enabled`): the row stays in
Sources reading **Paused**, and the local card and `docker ps` stop. Removing it clears only the two flags that make This
machine a source (`local_monitoring_enabled` and `local_source_paused`) and keeps its hidden volumes, the container group
rules that match it and its alert override.
The removal question also settles the Machines tile in Rust's words: with no remote host still feeding it, it offers a
ticked **Also remove the Machines tile** (the tile goes with the source unless unticked); with one, it says the tile
stays, because another source still feeds it; with no Machines tile on the overview, it says `It has no tile on the overview.`

**The steps** are for a source being added. Anthropic asks what to set
up: **API key**, **Plan limits**, **Local usage**. OpenAI asks the first two.
Both feed the one **AI Usage** tile, so adding the second offers no second tile,
and an AI Usage tile's **Manage source** opens the source its scope names (an
`anthropic` or `openai` scope, or one row) or, for `all`, `attention` and `plans`,
a chooser listing both.
Each part picked gets one step (Sentry's two, and Copilot's two personal parts, share one), then **Ready** summarises what the source will
show and offers its tile unless it has one (a hidden tile counts). A source with
one part skips the question. Neon's one step asks for the organization API key
and its organization ID, with the two rates behind **Advanced options**;
Vercel's asks for the token and its team ID (blank is a personal account). The
Usage tile is what Ready offers for both. **Sentry** asks which parts: **Usage**
(the Usage tile's Sentry section) and **Scheduled jobs** (Sentry Crons). Both
read one `org:read` token and one organization slug, so the steps ask for them
once, on the first part picked, and the monthly error quota (Usage's alone) sits
behind **Advanced options**. The slug is required of a ticked part: a blank one
is refused at **Next**, at Finish and by **Save changes** with `Enter your Sentry organization slug.`
(unticking both parts removes the source and is never refused for a missing
slug). A store that already holds a token and no slug is neither refused nor
migrated: its panels still cannot read Sentry, and its row reads
`Organization slug needed` until a slug is entered. Picking one part leaves the other tile's feed off,
and Ready offers a tile for each part picked that has none (one tick covers
both).

**Azure Cost** asks which parts: **Cost export** (the storage account and the
container the daily export is written to) and **Monthly budget** (the amount the
Azure Cost tile draws the projected month against). It holds no key, because the
`az` CLI session signs each read and nothing is stored, and the export location
is two names rather than a credential, so both are plain preferences in
`store.json`. Both parts feed the one Azure Cost tile, which Ready offers unless
it has one. Every field is required of a ticked part: an empty storage account,
container or budget is refused with its own sentence before anything is written,
and a budget must be above zero. Unticking a part forgets its values. The row
reads `Cost export needed` in two cases, a budget with no export and half an export
(a storage account without a container, or the reverse), because either leaves
nothing to read.

**Actions billing** is one part: the organization's login and a **billing token** of its own. The token is a
fine-grained personal access token whose resource owner is the organization, with
Organization permissions → **Administration: Read** and nothing else, created by an
organization admin, because GitHub's billing endpoints require one. It is **not**
the GitHub account's token, which keeps its permissions unchanged, and it is stored
under its own credential-store item (`actions_billing_token`); the organization is a
plain preference (`actions_billing_org`). An empty organization or token is refused at
**Next**, under its field, with its own sentence (Finish validates the same
sentences before anything is written, but the steps cannot reach it with either
empty), and removing the source forgets both. The row reads `Organization needed` with only the token saved and
`Token needed` with only the organization saved. Ready offers the
one Actions billing tile. The walk is in [docs/github-setup.md](../docs/github-setup.md).

**Each part's last read** is a `lastRead` line on the source's page, painted
beside the part's tick (in **Setup** for a source with one part). The steps have
none: a source being added has not been read. A row's status stays
configuration only (`Configured`, `Token needed`), apart from OpenClaw's live
session state and a remote host's two live flags (see
[the bearer-token paragraph further down this section](#settings-and-sources)): the line is what the polling
loops last recorded, never a new request, so opening Settings reads nothing and
a **Plan limits** part's line stays behind its opt-in. Rust builds it
(`settings::last_read_line`) and the page only paints it: an error is the stored
`crates/fault` sentence as it is, in the problem colour, with the age of the last
good read beside it when there was one; a success is `Read OK` and its age. The
age is frozen when the payload is built: `settings_view` is fetched when Settings
opens and on navigation to a route, the payload comes back with a mutation's
reply, and a plain repaint (a tick on the page) reuses the cached payload, so the age is
as old as that payload and nothing refreshes it on a timer. A part with no
success or error recorded yet (never read, its first read still in flight, off,
or no credential) has **no** `lastRead` key. A re-read keeps the previous
record, so its last line stays. Copilot's Organization part, like Actions
billing's, drops it on the next pass after the Actions billing organization
changes; Personal and Billed to you drop theirs after the Copilot username
changes, on the first pass that can read their token; every other part keeps it
until the next read lands. A credential-store refusal is cleared
when the next read begins, except on Sentry Crons, which keeps it until that
read lands. A part with no key says nothing: unread is never painted as
OK. A part whose module keeps no
last read gets none either: GitHub's Token and Organizations, Azure's Monthly
budget, This machine and Service health. Neon's line reports a failure of its
consumption or its invoice read, and Actions billing's a failure of its usage or
its budget read. A read that answered but measured nothing shares its explanation
with a failure (`ProviderState::succeeded`'s `error`), so it paints as that
sentence beside the age of its last good read.

**A Plan limits part that is left to a host says so.** While a host's agent has a
current reading of the same plan, this machine does not read it
([the plans' own limits](#the-plans-own-limits)), so the part's status reads `On.
Its limits aren't requested from here while studio-mac has a current reading of
the same plan. Claude Code's account is still checked every minute.` Its
`lastRead` keeps the age of the last good read here, if there was one, and drops
a failure: only a refused keychain's stays, and a 429's while its wait is running
(`plan_usage::part_reads`).

**Check** (`settings_check_source`) is the one thing that makes those loops read
on request. A source that reads a vendor (Anthropic, OpenAI, GitHub Copilot,
Google Antigravity, Neon, Sentry, Vercel, Actions billing, Azure Cost) shows a
**Check** button at the top of its page while a part that a loop reads is on
(Anthropic and OpenAI's borrowed-sign-in plan opt-ins have no such loop, so
those two show none when only Plan limits is on; Google Antigravity invokes the
local `agy` CLI and is checkable); a source with nothing on, This machine,
Service health and a GitHub account show none. Pressing it wakes the loops that
read the source, forced past their cadence as a save does, and waits up to 15
seconds for that pass to finish. It reads what is **saved**, not what is typed
on the page (the button says so), keeps that typing, and writes nothing. The answer lists each part that is on with the
line its last read now shows (the same `lastRead` line, refreshed on the parts
beside it); a part that is off is not listed. If the pass had not finished in
time, the part says "still reading" in Rust's words and never an OK. There is no
second request path: the loops' own reads are the check, so every credential
rule they follow applies. The two plan opt-ins (Anthropic and OpenAI
Plan limits) are **not** woken, because they read another program's sign-in on
their own rate-limit schedule; their line is whatever was last recorded, with a
note saying so, or saying which host has the plan. A row's status stays configuration only, apart from OpenClaw's
live session state and a remote host's `Re-pair needed` / `Not paired — not
polled` (#857), which come from the polling state.

No key has a save button of its own. While a source is being added, keys and IDs are written at
**Finish**, so Back and Cancel leave no key, no ID and no tile. Nothing is applied until **Finish**, or a page's **Save changes**, which
sends everything in one `settings_save_source` call, so Cancel has nothing to
undo and no sign-in is read before the operator has finished saying they want it
(see [the plans' own limits](#the-plans-own-limits)). Whatever can refuse (no
key, a full dashboard) runs before the first write. The order is in
`crates/store/src/source_save.rs`, while the full-dashboard rule and its
sentence stay in `app/src-tauri/src/dashboard.rs` and reach it through
`SourceSaveEnv::tile_added`. Its `SOURCES` table describes each source as
**parts**: a part has an id and may hold a key (with the sentences that refuse a
missing or unreadable one, and the spend figure it feeds), a plan opt-in, a flag
and typed non-secret **inputs** (an organization or team ID, a rate). The inputs
travel as `settings_save_source`'s `inputs` and are checked with every other
refusal, then written under the same lock, in the same save, as the flags and
the tile; a failed save puts them back. What a later source still adds is a new
wake, spend or plan variant (an arm in the shell's `match`), and anything a
part cannot say: the typed key goes to the source's first key, so a source with
a different credential per account (GitHub) is keyed by a **row** as well as by
kind: `settings_save_source` takes the account's id as `row` (absent for an
account that does not exist yet, which is created at Finish under a freshly
minted id), the part's key is `KeyAt::Row`, resolved from the row, and an input
may write into the row (`Apply::Row`, GitHub's name and organizations) rather
than the settings. A save with no parts and a row is that account removed, with
its token; a row takes all of its parts or none, and anything between is refused
before the first write (unticking the token would delete it). An input
may be **required**: it carries the sentence refusing a ticked part that sends
it empty or not at all (Azure's export location and budget, Actions billing's organization, Sentry's
organization slug, Copilot's GitHub username, and a GitHub account's name), checked with every
other refusal and so before the first write. An unticked part is never refused
for it, because sending nothing is how a part is removed. Parts may share a key (Sentry's two parts name one
token) or an input id (its slug): a shared key is kept while any part that
names it is ticked and deleted only when none is, and a shared input likewise,
so unticking Usage keeps what Scheduled jobs still reads. Each ticked part
sets its own flag (`sentry_usage_enabled`, `sentry_crons_enabled`), and a part
may name its own tile source (Scheduled jobs adds a Sentry Crons tile). A refusal leaves the steps or the page open.

**Turning a part off, or removing the source, asks once.** **Remove source**, on a
source's page, puts one question in place of the buttons: `Remove {title}?`, what goes with it, **Remove** and **Cancel**
(`walkLabels.removeTitle` and `removeFinishLabel`). **Save changes** with a part that was on now unticked asks
`Turn off {parts}?` the same way (`sourcePage.turnOffTitle`), and with nothing left ticked it asks the removal question.
Focus lands on **Cancel**, which sends nothing and leaves the page as it was, and any edit to the page takes the question down.
**Escape** answers it as **Cancel** does. A save landing on a page of the same source that was left and opened again
before the answer refreshes it, unless something there has been typed or ticked since; a question only asked stays up.
A stored key and a part's typed IDs are cleared by a removal (or by turning the part off). **Removing a
source offers to remove its tile in the same save.** Rust names, on each walk
(`removeTiles`), the tiles on the overview, hidden ones included, that only this
source feeds: `store::source_save::fed_elsewhere` asks whether another added
source, a remote host (for Machines) or a status page (for Service health) still
feeds the tile source. "Added" is `source_added`, a predicate of its own beside
the save table, held to the Sources list's tests for a source's row by the
`the_save_and_the_sources_list_agree_on_which_sources_are_set_up` test, so
removing Anthropic while OpenAI is set up, or one of two GitHub accounts, offers
nothing. The question then shows a ticked **Also remove the tile(s)**
(`walkLabels.removeTiles`, with Rust's noun for each tile, joined by
`removeTilesJoin`) when the picked parts no longer feed a candidate's tile source.
Removing the source offers every candidate; unticking parts offers only a tile
source that a part which is saved as on fed (a part already off is
not being unticked, so opening Sentry with only Usage on offers no Sentry
Crons tile), which is how unticking Scheduled jobs offers its own tile and not
Usage's. When a removal has nothing to offer the question says why in Rust's sentence
(`removeKeeps`, singular or plural by the tile count: the source has no tile, or
another source still feeds it) instead of saying nothing. Turning a part **on** offers its tile under it, as a ticked `Also add {tile}`, when that part has none; a part that was
already on offers nothing, because its tile was taken off on purpose. `addTile` with `addTilesFor` (the parts whose tile stayed
ticked) adds, `removeTiles` (sent only when non-empty) removes a tile left with no source, one save can do both, and the save
refuses, before its first write, any id that is not such a tile, by the same rule (`Skipped — unknown tile.`). The accepted tiles go in the same
dashboard write as the tile the save may add, and an I/O failure puts them back
with the settings.

**Next refuses what Finish would**, at the step that asks, and **Save changes** refuses every blank at once, each under its own
field, with focus on the first. A part's step with no
key stored or typed shows that key's own sentence (`secret.missing`, the save
table's `PartKey::missing`) under the key field, and a blank required input shows
its `required` sentence under its field; the walk stays on the step either way.
Both are stamped onto the walk payload from the save table, so Next and Finish
refuse in the same words and none is authored in `app/ui`. When two picked parts
share a key and inputs (Copilot's Personal and Billed to you) the walk asks once,
on the first, and that step also shows each folded part's `need` under
`Also for {title}:` (`walkLabels.alsoFor`), because the folded part may need
something the first does not: Billed to you needs a token the account itself
owns. **A part can be blocked by another source.** Copilot's Organization part
reads Actions billing's token and organization, so while Actions billing is
known not to be set up Rust sends `blockedBy: {kind, label}` on it (`label` is
Rust's button text, "Set up Actions billing"; the part's summary says why).
The pick step and the page disable that part's checkbox unless it is ticked, so a part that
is on can still be unticked and is disabled the moment it is, and show the button, which opens that
source. A credential store that did not answer (`StoredKey::Unread`) is
unknown rather than missing and does not block. `store::source_save`'s
`Requires` still refuses the part when it is saved, as the guard. The walk does not return to Copilot
after Actions billing's Finish. **A step or a part leads with its requirement.** A part that asks for a credential
or has a prerequisite carries a `need` from Rust: one sentence naming the token
type, its resource owner and the one permission, or the one prerequisite. It is
painted first (`p.walk-need`), above the first field, and the rest of the
part's `help` (and each folded part's) sits in one collapsed **More about
this** details (`walkLabels.moreLabel`) after the fields. A part that asks for
nothing and needs nothing (This machine, Service health, Anthropic Local usage,
Azure's Monthly budget) has no `need` key and shows its whole help as before.
The two plan opt-ins put what the operator consents to in `need` (each
time it reads the plan, the saved sign-in is used for one read-only request to
the named vendor; it is never stored, refreshed or changed, and the account is
checked each minute, keeping only a one-way hash), so the consent is never behind the details; the
Settings plan toggle keeps its own help. A refusal from Rust (`saved: false`) is also drawn in the steps or on the page, wrapping
and amber, directly above the action row, as well as in the top bar's status
line; walking Back or Next, or saving again, clears it. **Advanced options** opens whenever an
advanced input differs from the value it opened with, so a refused rate is
not hidden behind a collapsed section.

**A save keeps the page open.** It starts again from what Rust kept, with a field being typed in keeping its focus and caret, and
a refused save keeps everything typed but the key, which has already been handed over. A finished source opens its page. One opened
from the overview's setup list goes back to that list once Rust no longer lists it, and stays open while Rust still does. A removed
source's page goes with its row. Cancel on the steps, Done and the settings list ask `Keep your changes?`
when a key or a value was typed, and on a page when a tick was changed too.

The entry's line says what is
set up, as `API key · Plan limits`. While the credential store won't answer,
the line says `API key not read` and the source stays a row, because that says
nothing about whether there is a key. Its **API key** part stays ticked, so a save
leaves any key alone, and unticking it is refused. Neon, Sentry and Vercel read the same
way: with the store silent they stay a row (reading `Not read`, as Anthropic's and OpenAI's do; one definition, `row_status_not_read`), their
page says the credential store didn’t answer, and a save goes through
without a typed key and keeps whatever key is there.
OpenClaw's row, which a stored bearer token alone keeps when no gateway URL is saved, reads `Not
read` the same way rather than as "no token", and so does its page, which says the
credential store didn’t answer and keeps whatever token is there. **OpenClaw is added through the steps**
(#867): one **Gateway** step with a required **Gateway URL** and an optional **Bearer token
(optional)**, then Ready, which offers the OpenClaw tile. The step, and the page after it,
leads with the requirement (the gateway’s `controlUi.allowedOrigins` must permit this host) and
keeps the pairing explanation behind **More about this**; the token’s own help says only what
the token is and how to drop it. An empty token is never refused and keeps a stored one; **Remove source** clears the
URL and deletes the bearer token but **keeps the device key**, which is the pairing identity and not
the source’s credential. A save wakes the OpenClaw session (`SourceWake::OpenClaw`) so a live socket
does not stay on the previous gateway, and answers `OpenClaw saved.` or `OpenClaw removed.`. The
URL’s validation is still the session’s (`upgrade_request`), so the save table adds no rule of its
own. OpenClaw has no **Check** button: its session is live, and the status row below
already says whether it is connected. That status row and the **Device Pairing** group (device ID,
the approve command, **Retry now**) are session state, not a setting, and are painted under the steps
and under the page. A blank token field on an edit keeps the saved token, so a save never
sends it somewhere the operator has not agreed to (#911). While a token is stored, the page
offers **Forget the saved token**: the save then deletes the bearer token in the same save, before the
session is woken, and the URL and the device key stay (ticking it empties and locks the token field,
and Rust refuses a forget beside a typed replacement). If the Gateway URL is changed and the blank
field would keep a stored token, the page shows Rust’s warning that the saved token would be sent to the
new address and **Save changes** stays disabled until **Send the saved token to this address** is ticked.
That confirmation is for the address it was given for: editing the URL again clears it. An unchanged
URL keeps its token without a question, and a typed replacement or a forget never reuses the old
token, so neither is asked. `settings_save_source` carries the two intents (`forgetKey`, `reuseUrl`),
never the token, and `store::source_save` refuses an unconfirmed new address before any write,
delete or wake, leaving the URL, the token and the device key as they were. **Remove source** also
drops the token, while the device key, and so the pairing, stays.
GitHub accounts are added through the steps: the **token** and the account's name, then the
**organizations** it watches (a comma-separated list), then Ready. Nothing is written before Finish, which lands
on the account's page, and Back and Cancel write nothing. A saved account's page has **Monitor this source**, its name and
token with their **Save changes**, its repos, its organizations and **Remove source** (see
[The Accounts tab](#the-accounts-tab)).
Two stay forms by design: **Remote host**,
because trusting the agent's certificate is a confirmation the steps should not
hide; and **Status page**, because it is one repeatable entry with nothing to
choose between.

Configuration badges describe the available evidence: **Configured** means setup
exists, not that the last network request succeeded. OpenClaw uses its live
session state. A remote host's row is the other live one: `Re-pair needed` or
`Not paired — not polled` when the polling state says so (#857). Host **Test**
reports the actual health probe. An open host also says which plans its agent
reports, and why one can't be read there: `Plan limits: Claude (Claude Code's
sign-in has expired — run it to refresh on the host), Codex`
(`plan_usage::host_line`, the `plans` of its `hosts_tab` row). The AI Usage tile
stays quiet about such a failure while another machine's figures are current, so
this is where to look for it. A host that reports no plan has no such line. Stored credentials
are shown as presence badges; an input appears only after **Replace…** or
**Add credential…**. Unsaved fields are protected when leaving an editor.

Remote hosts can be renamed or moved to another address/port without changing
their persisted id, token key, enabled state or hidden-volume selections.
Replacing a host token restarts only that host's client; ordinary renames retain
its history. Existing settings and credentials require no migration.

**Pairing a TLS agent** ([#448](https://github.com/Sassy-Dog/solador/issues/448)).
An agent serving TLS ([#447](https://github.com/Sassy-Dog/solador/issues/447))
presents a self-signed certificate, so there is no authority to ask whether it
is the right one; the operator is. In the Add Host form, or a host's edit form,
**Check certificate** (`settings_probe_host_certificate`) fetches the
certificate the address presents *without trusting it* and shows its SHA-256
fingerprint — the same string `solador-agent tls-fingerprint` prints, written by
[`crates/certpin`](../crates/certpin) on both sides. The operator compares the
two and presses **Trust**. Nothing is stored by the probe; the fingerprint is
in the arguments of Add / Save only after Trust (`tlsFingerprint`), only for the
address and port it was read from (editing either drops the answer), and never
typed in. `solador-app host pair` does take a typed `--fingerprint`, but only to
compare against: the app probes the address itself and stores what it found,
and only when the two are equal ([Adding a host from the command
line](#adding-a-host-from-the-command-line)). A found-but-untrusted certificate holds **Add Host** back — adding the
host anyway would poll a TLS agent over plain HTTP. "No TLS" (an agent
answering plain HTTP) and "couldn't reach" are findings too, each in its own
sentence, and neither offers Trust. A host that is never paired stays plain
HTTP, exactly as before — **on loopback and Tailscale only** (below).

**The bearer token is never sent over plain HTTP to an address that is not
loopback or Tailscale** ([#449](https://github.com/Sassy-Dog/solador/issues/449),
part 3). An agent may now listen on any interface, so an unpaired host at a LAN
or public address would otherwise be sent its token in the clear on every poll.
`agentclient` (`plain`) refuses: IPv4 `100.64.0.0/10` and IPv6
`fd7a:115c:a1e0::/48` minus its 4via6 prefix `fd7a:115c:a1e0:b1a::/64` (plus loopback, and an IPv4-mapped address judged as the
IPv4 it stands for) are the only destinations; a host name counts only if
*every* address it resolves to does, and the connection is made to those vetted
addresses — one resolution, so the check and the connect cannot disagree; a
name that does not resolve sends nothing. The unpaired client also follows no
redirect and uses no proxy, either of which would be a destination the check
never saw. The result is `Fault::PlainHttpRefused` — "unpaired, off-tailnet —
pair it in Settings" — **not** *Unreachable*: the card carries the
`plain-http-refused` kind, the Machines row reads "Not paired", the host's row in
Settings → Sources reads "Not paired — not polled" (#857), Test says
"not paired", the host's edit form explains why the host is not being polled
beside the same **Check certificate** → **Trust** flow, and the dashboard's "All
remote hosts unreachable" hint does not count it (nothing was tried, so nothing
was learned about the network). The first refused poll writes one line to
stderr naming the host and the refused addresses (#461); later refused polls
write nothing until the host leaves the state and is refused again. What
protects the token is therefore: a
paired host uses pinned TLS, and an unpaired host is only ever dialled over
plain HTTP on loopback or Tailscale. Hosts already on Tailscale keep working
exactly as before.

A paired host is dialled over `https://` and **never over `http://`**, and
`agentclient` accepts exactly the pinned certificate: no system roots, no
hostname check, one certificate (a chain is refused), and the handshake
signature is still verified with that certificate's key — so a copy without its
private key fails. All of it happens in the handshake, so the `Authorization`
header is never sent to an impostor. Two failures get their own words, never
*Unreachable*: **certificate changed** and **doesn't speak TLS yet**
(`Fault::CertificateChanged` / `Fault::NoTls`). On *certificate changed* the
host's edit form offers **Re-pair**, and its row in Settings → Sources reads
**Re-pair needed** (#857) — the same Check → compare → Trust flow,
replacing the pin on Save — and that, or `solador-app host pair --replace`
(which likewise pins only what the app's own probe found), is the only way a
pin changes: there is no one-click unpin, so going back to plain HTTP means deleting the host and adding
it again.

Settings tests cover source routing, credential replacement, unsaved drafts,
responsive layout and host edits with temporary stores. The macOS Settings
smoke check passed on 2026-09-19 using saved connections: the remote-host
health check succeeded, stored credentials remained available without a
password prompt, and Keep editing / Discard changes preserved the expected
draft and saved values. No saved connection was changed during that check.

It began as a walking skeleton (one host card, one command) beside a macOS-only
original macOS app. [#150](https://github.com/Sassy-Dog/solador/issues/150) took it to
panel parity across fourteen slices, and the original macOS app was subsequently
deleted — this is the app.

It is now *distributable*. `./dev build --release` produces a real
`Solador.app` — `cargo tauri build`, universal (arm64 + x86_64), stamped with
the CalVer and build number derived from git
([#303](https://github.com/Sassy-Dog/solador/issues/303)) — and
`./dev build --release --notarize` signs, notarizes and staples a `.dmg`
([#306](https://github.com/Sassy-Dog/solador/issues/306)) — a Mac needs the Developer ID identity, Apple's G2 intermediate and an
unlocked keychain first, which [docs/SECRETS.md](../docs/SECRETS.md#locally--the-notarized-build)
walks through, and the Apple wait is up to 60 minutes; the volume holds
`Solador.app` and an `Applications` shortcut to drag it onto, asserted from the
mounted image ([#539](https://github.com/Sassy-Dog/solador/issues/539)). Pushing a `v*` tag
runs that same build on CI against the `prd` environment
([#307](https://github.com/Sassy-Dog/solador/issues/307)) and attaches a
**draft** release; the run then publishes it, with no one to approve it, once
the signed update feed has verified
([#308](https://github.com/Sassy-Dog/solador/issues/308),
[#749](https://github.com/Sassy-Dog/solador/issues/749)). The release
train ([#15](https://github.com/Sassy-Dog/solador/issues/15)) is closed, and
the root [README](../README.md#download) is where a user is sent to download it.

`./dev run` remains the *development* loop: a debug build, re-signed locally so
the Keychain does not re-prompt on every launch.
If an installed development identity cannot be verified, or signing fails, the
launcher stops before opening the app. Retrying preserves the trusted identity
instead of silently launching an ad-hoc build against existing credentials.

> Notes below that compare a behaviour to "the original panel" or "the original's
> `X`" are **provenance**: they record which decision was ported and why,
> including where this app deliberately diverged. The original sources are no
> longer in the repository, so treat them as history rather than as something
> to go and read.

```
app/
├── src-tauri/            # Rust shell
│   ├── src/main.rs       # per-host poll tasks + the `#[tauri::command]` surface
│   ├── src/dashboard.rs  # compact views, tile scopes and attention
│   ├── src/settings.rs   # the Settings view-model and its pure rules
│   ├── src/panel.rs      # the refresh-health warning + progress bar every panel
│   │                     #   shares (`footer` in the payload, painted in the header)
│   ├── src/local.rs      # this machine's card: the sampler's poll state and
│   │                     #   the honest-unknown rendering
│   ├── src/containers/   # the Containers/VMs panel: local runtimes, grouping,
│   │                     #   presence, and every string it paints
│   ├── src/github/       # the Repos + GitHub Runners panels, and the local
│   │                     #   git scan behind their LOCAL/WT columns
│   ├── src/usage.rs      # the Usage and AI Usage views: Neon + Sentry
│   │                     #   + Vercel, Claude's rollups, one poller's state
│   ├── src/plan_usage.rs # the plans: the opt-in gate, each provider's
│   │                     #   schedule, and each plan's row and meters
│   ├── src/azure.rs      # the Azure Cost panel
│   ├── src/actions_billing.rs  # the Actions billing panel: two reads (plus the
│   │                     #   previous month's usage, as its own result, only when
│   │                     #   the 7-day window crosses a month start), two halves
│   │                     #   of state, the budget bar and the Billing alerts rows
│   ├── src/openclaw.rs   # the OpenClaw panel: the device-key store, the live
│   │                     #   session, and every string the panel paints
│   ├── capabilities/     # default.json — the webview's ACL (one grant; see
│   │                     #   "The one granted capability"); macos-titlebar.json
│   │                     #   — macOS only, the title bar's two drag grants (see
│   │                     #   "The title bar")
│   ├── src/title_bar.rs  # `window_chrome`: the title bar the page clears
│   └── tauri.conf.json   # window, CSP, `frontendDist: ../ui`
└── ui/                   # frontend: plain HTML/CSS/JS, no bundler
    ├── app.js            # the cockpit (host grid, host tabs, panel columns)
    ├── dashboard.js      # overview and persisted tile editing
    ├── settings.js       # the Settings view
    ├── containers.js     # the Containers/VMs panel
    ├── github.js         # the Repos + GitHub Runners panels
    ├── meter.js          # the one meter the Machines tile and the AI panels'
    │                     #   plans both paint
    ├── ai-sources.js     # the AI Usage panel
    ├── usage.js          # the Usage panel
    ├── azure.js          # the Azure Cost panel
    ├── actions-billing.js  # the Actions billing panel
    └── openclaw.js       # the OpenClaw panel
```

Every string and colour the frontend paints comes from Rust
([`crates/viewmodel`](../crates/viewmodel)); the frontend does layout and nothing
else. That split is why the panels are testable without a webview at all: a panel
is a function returning JSON, and the offline fixtures below are that same JSON
dumped to disk.

The shell sits at the top of the root Cargo workspace, alongside `agent/`:

| crate | what it owns |
|---|---|
| [`wire`](../crates/wire) | the agent's JSON contract (package `solador-wire`, imported as `wire`) |
| [`agentclient`](../crates/agentclient) | the HTTP client for `/v1/snapshot`, `/v1/containers`, `/v1/health`, `/v1/plans` — plain HTTP (only to loopback or Tailscale addresses, #449), or HTTPS pinned to one certificate for a paired host — and the certificate probe pairing starts from |
| [`agentrelease`](../crates/agentrelease) | the newest *verified* agent release (#489): fetches `agent-latest.json` + `.minisig` and verifies the exact bytes under the agent's compiled-in keys before decoding; app-only |
| [`certpin`](../crates/certpin) | the certificate fingerprint format (package `solador-certpin`), shared with the agent's `tls-fingerprint`; no dependencies |
| [`viewmodel`](../crates/viewmodel) | every string, colour and layout number the frontend paints |
| [`store`](../crates/store) | settings / hosts / repos / rules / roster JSON + the OS credential store |
| [`localhost`](../crates/localhost) | this machine's metrics; every field the platform can decline is an `Option` |
| [`github`](../crates/github) | the GitHub client (REST, plus one GraphQL walk for the board's Ready column): workflows, runners, roster/presence |
| [`usage`](../crates/usage) | Claude Code log rollups, Neon consumption, Sentry stats, Vercel spend, and Anthropic and OpenAI API spend (`api_spend`) |
| [`subscription`](../crates/subscription) | the Claude, Codex and Antigravity plans' limits (windows, and an Enterprise seat's spend cap) and the plan's name: reads Claude Code's and Codex's saved sign-in (read-only) against one undocumented usage endpoint each (plus the plan's name from `~/.claude.json`, and each tool's account IDs, kept only as a one-way hash), and runs the official Antigravity CLI (`agy usage --json`) using its own sign-in. A host's agent uses it too, for Claude and Codex, where that host opted in |
| [`copilotusage`](../crates/copilotusage) | the GitHub Copilot usage reader (#789): month-to-date AI credits (every GitHub product's, folded per product with at most three models across the report beneath their products; and premium requests, where the plan still bills them) for an organization or a person, from the Actions billing token or the personal token (Plan: read, for Billed to you). The billing API reports no plan pool, so those halves have no meter; the token owner's own plan or seat limit (`seat`, #797) comes from the undocumented `/copilot_internal/user` and is the Copilot card's (`copilot-plan`) meter. App-only: `agent/` never resolves it |
| [`azurecost`](../crates/azurecost) | the Cost Management export reader (SAS blob list + RFC4180 CSV) |
| [`actionsbilling`](../crates/actionsbilling) | the GitHub org billing reader (#768): month-to-date Actions minutes and net spend by SKU and repo, and the org's Actions budget, from a dedicated billing token. App-only: `agent/` never resolves it |
| [`openclaw`](../crates/openclaw) | the OpenClaw gateway client: WS protocol v3, Ed25519 identity, reducer |
| [`crashreport`](../crates/crashreport) | the opt-in crash reporter: the consent gate, the payload allow-list, the Sentry SDK |
| [`hostsetup`](../crates/hostsetup) | `solador-app host …`: the command mode, and the hand-off channel (a Unix socket, a Windows named pipe) the running app serves it on |
| [`buildversion`](../crates/buildversion) | a **build** dependency: publishes the git-derived CalVer as `SOLADOR_MARKETING_VERSION` — and, through a second entry point, the agent's own version for `agent/build.rs` (#390, #490) — so the plumbing around `scripts/get-version-info.sh` has one home |

`crashreport` is the **only** crate carrying the Sentry SDK, and only this shell
depends on it — `agent/`'s CI job is scoped `-p solador-agent` and must not
resolve any of it. It is unrelated to `usage`'s Sentry client, which *reads*
Sentry's API for two panels and reports nothing.

### Adding a host from the command line

`solador-app host …` is the app's own executable in a command mode
(`crates/hostsetup`), dispatched on the first line of `main()` — before the
store opens — when the first argument is `host` (or `help`/`--help`/`-h`), or
when it is invoked through a symlink named `solador` (on Windows, a copy or hard
link named `solador.exe`; the extension is ignored):

```bash
ln -s /Applications/Solador.app/Contents/MacOS/solador-app ~/.local/bin/solador
# Windows (PowerShell): New-Item -ItemType HardLink -Path solador.exe -Target <install folder>\solador-app.exe
solador host list                      # every host and the certificate it is pinned to; --json too
solador host add --ssh <agent-user>@<agent-host> --dry-run   # what it would change on the host, and the pairing
solador host add --ssh <agent-user>@<agent-host>             # do it
# The same pairing by hand, with the two values copied over ssh:
# <agent-user>@<agent-host> is the account the agent runs as: its env file is in that home.
ssh <agent-user>@<agent-host> 'grep ^SOLADOR_AGENT_TOKEN= ~/.config/solador-agent.env | cut -d= -f2-' \
  | solador host pair --address <address> --name <name> \
      --fingerprint "$(ssh <agent-user>@<agent-host> '~/.local/bin/solador-agent tls-fingerprint')" \
      --token-stdin
```

**It changes nothing itself; the running app does.** In command mode no store
is opened (its migration writes the file), no credential store is touched and no
window is created: every request goes to the open Solador over a local channel
(on Unix a socket, `<store dir>/run/cli.sock`; on Windows a named pipe, below), and the app writes through the same
`add_host_connection` / `save_host_connection` the Settings form uses, then
reloads its hosts. So the app stays the only writer of `store.json` and the
keychain item (no new keychain prompts, no clobbered store), and a host added
this way is indistinguishable from one added by hand. If Solador is not open the
command exits `4` and says so; there is no fallback writer. On Unix the socket's
directory is created `0700` and refused by both sides unless it belongs to this
user, and the server checks each peer's uid. On Windows the pipe is
`\\.\pipe\solador-handoff-<hash of the store directory>` (so `SOLADOR_STORE_DIR`
scratch instances get their own; the directory is made absolute and its case,
separators and trailing `\` are normalised before hashing, junctions and 8.3
names are not resolved), created with a DACL granting only this user's
SID, as the first instance — a process that took the name first makes the app
log one line and carry on without a hand-off, and a second Solador leaves the
first one's pipe alone — with remote clients rejected; the server drops a client
whose user SID is not this process's, and the command refuses a server whose
SID is not its own before it sends a request. Replies never contain a token.
Windows is tested in the `Windows workspace tests` job; `add --ssh` over a real
Windows `ssh.exe` is not yet observed.

**`pair` keeps Settings' rule that nothing is pinned by a probe alone.** The
comparison the operator makes by eye on the form — the fingerprint Check
certificate found against the one `solador-agent tls-fingerprint` printed — is
made by the app instead: it probes `--address`:`--port` itself, pins only if
what it finds equals `--fingerprint`, then sends the token over that pinned
connection to `/v1/health` and saves only if the agent accepts it. A mismatch,
an agent answering plain HTTP, and a refused token each save nothing and say
why. The token is read from stdin and never from an argument (`--token` is
refused, and so is a terminal on stdin, which would echo it). A host already at
that address — unpaired, or pinned to another certificate — or this certificate
already paired at another address (the tailnet IP you saved earlier, say), is
refused unless `--replace` is given, which re-pins or moves that one row;
pairing the same host again changes nothing, or only replaces its token. The
app decides that against its host list, waits on the probe and the health
check, then asks again under the store's lock before it writes: a host added
in Settings meanwhile is refused rather than duplicated. One write can half
land — the row saved, then the keychain refusing its token — and that says so
(and the row is polled) rather than claiming nothing changed.

**`add --ssh` is `pair` with the two copy-and-pastes done over ssh.** It reads
the agent's install as the ssh user, through a POSIX script the executable
embeds and sends on ssh's stdin (`crates/hostsetup/remote/host.sh`, so nothing
is left on the host but what a step writes), then sends the same `add` request
`pair` does, with the fingerprint and the token read there: the app still
probes the address itself and pins only on a match. The address it dials is
ssh's own `HostName` for the target (`ssh -G`) unless `--address` is given,
and must be given behind a ProxyJump or ProxyCommand. A cockpit off the
tailnet should pass the host's LAN address: a `HostName` can be a name only
the tailnet resolves. It changes the host only where a flag says it may:

- `--install`, when that user has no agent: `bootstrap.sh`, always fetched
  from `main` (`--ref` chooses the commit on `main` its installer comes from),
  with stdin closed so the installer generates the token on the host;
- `--bind-all`, when the agent listens only on an address this machine cannot
  dial (its tailnet IP, for a cockpit off the tailnet): agent/README.md's
  [Reaching a Tailscale host from the LAN too](../agent/README.md#reaching-a-tailscale-host-from-the-lan-too),
  steps 2 and 3, with the old bind printed as the way back. This is the only
  way the command asks for `0.0.0.0`; a plain `--install` on a host with no
  tailnet address gets the installer's own provisional wildcard
  (`SOLADOR_AGENT_BIND_AUTO=1`), and the command says so before it runs;
- `--enable-tls`, when TLS is off: an installer re-run, which also updates
  the agent to the newest release.

Everything else is refused before anything changes, naming what would get past
it: another user's agent on that host (`--ssh` as that user, or `pair` with
the two values read as that user when it has no ssh access, as a macOS
service user usually does; it never installs a second agent beside one), `SOLADOR_AGENT_REQUIRE_TAILNET=1` with a bind the
address misses (never removed, whatever the flags), a Mac user with no login
session (a fresh install there is a system daemon, set up by hand), a missing
`curl`, `bash` or `minisign` (it installs no packages). It never runs `sudo`:
a system daemon it rebinds can be restarted only by root, so it prints that
step and exits `3` — run it, then the same command again. It never rotates an
existing token, never accepts a host key or answers a prompt (`BatchMode=yes`,
`StrictHostKeyChecking=yes`: connect once by hand first; ssh gives up on a
host that does not connect within 15 s, or that goes silent for about 45 s
once connected), and prints the token nowhere. If a step ran and the
pairing then failed, the output says what changed on the host and how to undo
it. An agent that does not answer over TLS within 15 s of a step is that
failure, with the command to look at it, never an add; a connection that drops
during a step says the host may have changed, and `--dry-run` shows where it
stands.

Exit status: `0` done or already so, `1` refused or failed, `2` usage, `3` an
`add` owes a step only root can take on the host (printed), `4`
Solador isn't running — strictly, nothing answered the channel, so the sentence
also says to quit and reopen an app that is open (its hand-off failed to
start; the app logs why to stderr).

## The `cockpit` command

One command, called on every poll tick and on resize:

```js
await window.__TAURI__.core.invoke("cockpit", { width: gridWidth });
```

```jsonc
{
  "hosts": [ /* the local card, then one card per enabled host, each with its `id` */ ],
  "hostColumns": 2,        // viewmodel::cockpit::host_columns for `width`
  "hostCardMinWidth": 900, // …and the number it used, so the frontend can't
                           //    re-derive it and disagree
  "hostTabs": null,        // or {"minHeight": 780, "tabs": [{"id", "label"}, …]}
  "volumeSlots": 2,        // volume tiles each side-by-side card reserves
  "panelColumns": { "containers": 2, /* … */ },  // content columns each panel affords at the window's width
  "empty": null,           // or {"message": …} when no REMOTE host is configured
  "overviewLoadFailed": "Could not load the overview."  // what the page says when dashboard_view fails
}
```

The column count is decided in Rust, not by a CSS `repeat(auto-fit, minmax(900px,
1fr))`: that CSS would be a second implementation of
`CockpitBreakpoints.hostColumns`, free to disagree with the tested one. The
frontend passes the grid's measured width and applies the answer.

`hostTabs` is the **overflow mode**, and it is the same argument one layer down.
Below the side-by-side breakpoint the cards stack — every host stays visible,
which is the point of an always-on cockpit — unless the operator picks *Show as
tabs* on the Machines tile's page (**Other views** → **Full view**), and then one card shows at a time behind a bar.
Which of those happens is `viewmodel::cockpit::host_tabs`, and its three
conditions are `HostsPanel.content`'s: `columns <= 1`, more than one host, and
the preference set. A `columns <= 1 && hosts > 1` written in JS would be that
rule restated where no Rust test can see it, so the payload carries `null` or a
finished tab bar — one tab per card, in payload order (this machine leads the
bar exactly as it leads the grid), labelled with the card's own host name and
carrying the container's `minHeight`. That floor is `HostsPanel`'s
`.frame(minHeight: 780)`: with one card on screen the grid has nothing else
sizing it and would collapse to the height of the bar.

The frontend **hides** the other cards rather than removing them. A card torn
down on every tab switch would lose its chart nodes and therefore its sparkline
history, which is the one thing the card is worth looking at for; hidden cards
keep recording and are current the moment they are shown.

The panels below the grid are not arranged by this payload any more (#647):
a panel is laid out by its tile, and a tile's Full view fills the window with
one panel. `panelColumns` is `viewmodel::cockpit::panel_columns` over the
window's width for each panel, applied by `app.js` and never re-derived there.

**Where a warning goes.** A panel's `footer` — `panel::status_footer`'s
`{text, color}`, the amber `⚠ couldn't read runners … · last ok 2m ago` line —
is painted **in the panel header, beside the title** (`.panel-stale`), not under
the body where the original puts it. It used to be a `<p>` after
`.panel-body`, and that made the card a line taller the moment the panel
degraded; combined with the equal-height panel rows of the time (removed in
#668), every other card in the row grew with it. So a token quietly losing a
scope moved half the cockpit. The header is always rendered, so the warning now
costs no height at all. It ellipsises rather than wrapping — a second header
line would be the growth this exists to prevent. The warning is what gives way
(`.panel-stale`'s `flex-shrink:100`, or on the Runners header its
`flex:1 1 0` in `dashboard.css`, which leaves the warning only a share of the
space left over); the panel title is `flex-shrink:0` and keeps its characters,
the opposite of the host card, where `.stale` is protected and the CPU model
gives way. The full text is on the element's `title`.

**Every panel's warning, including Usage's per-section ones**
([#351](https://github.com/Sassy-Dog/solador/issues/351)). The Usage panel used
to append each metered provider's warning under that provider's rows, in a class
carrying no `white-space:nowrap`; a long message wrapped to six lines and one
stale Neon read pushed every row below it down the cockpit. `panel::merged_footer`
folds them into the one header line instead, and
`panel::attributed_status_footer` makes each name the section it came from, by the words its block shows on the card (`usage::section_name`, #846; never its row id)
(`⚠ Neon: stale · updated 23h ago`) — without which two sections degrading at
once emit the byte-identical line twice and identify neither. There is no
per-section `footer` key in the payload any more, so the frontend has nowhere to
put one back.

**Every panel's freshness clock is in the header too**
([#355](https://github.com/Sassy-Dog/solador/issues/355)). Usage's stayed in the
body when its warnings left, one `.panel-asof` per metered provider section, on
the reasoning that a clock dates a figure that is in the body. It had the same
property the warnings did: a section polling on cadence is `Live` and paints
nothing, so the line appeared only when a poll was missed — one line rather than
six, and the card still changed height. `panel::merged_freshness` folds the
sections' clocks into one header line the way `merged_footer` folds their
warnings, and `panel::attributed_freshness_payload` names each
(`Neon: as of 23h ago · Sentry: as of 23h ago`). **Two elements, two strings,
one header**: `#usageFreshness` and `#usageStale` answer different questions and
are never joined — see the two clocks below. There is no per-section `freshness`
key in the payload any more either.

**The warning is the only element in a header that may give ground — unless
something beside it is a message too.** `.panel-stale` keeps `flex-shrink:100`;
`.panel-asof` (the freshness clock) is `flex-shrink:0`, `.panel-trailing` has no
`min-width:0` and is unshrinkable already, and `.panel-chip` says `flex:none`.
The first two used to share one declaration, and flex distributes a shortfall in
proportion to shrink factor *times* base size — so at an equal factor the longest
element keeps the most characters. An Azure header carrying both rendered
`as of 6h a…` beside a warning that kept most of an `az` traceback: the two
short, fixed-format clocks lost everything. `0` rather than a smaller factor
because a factor still costs the clock a sub-pixel, and a sub-pixel is enough to
ellipsise a line that had room for every character.

`.panel-asof.merged` — Usage's, and only Usage's — takes the warning's `100`
back, because the argument for `0` is "short and fixed-format" and a merged
clock is neither: it grows a named segment per configured provider. Equal is the
only split that works when two variable-length messages share one line. At an
equal factor they give up the same *fraction* of their length and ellipsise
together; lopsided either way, one of them flexes to a width of zero, which
renders no ellipsis and no characters and so reads as a clause that vanished
rather than one that was cut. The panel title is unaffected either way: it is
`flex-shrink:0` (`.panel-hdr .panel-title`), so neither message can take
anything from it.

`empty` keys on the count of *monitored* hosts, not on the number of cards: with
This machine added the local card is there, so counting cards would answer "is
anything configured" wrong for as long as it is. With This machine removed or paused there
is no local card, no sampling and no local container poll, and that same `empty`
line is all a store with no hosts shows.

## The `containers` command

The Containers/VMs panel, on its own cadence — 10s by default, the operator's
since [#301](https://github.com/Sassy-Dog/solador/issues/301), and never the
cockpit's 1s tick, which is a metrics cadence, where `docker ps` is a process
spawn:

```js
await window.__TAURI__.core.invoke("containers");
```

```jsonc
{
  "id": "containers",
  "title": "Containers / VMs",
  "trailing": "6 total · 4 up · 2 stopped · 1 missing",
  "empty": null,                     // or {"message": "no containers detected"}
                                     //    / {"message": "looking for containers…"}
  "loading": false,                  // true until the first `docker ps` returns
  "sections": [{
    "host": "this machine",          // local first, then remotes by name
    "label": "THIS MACHINE",
    "empty": null,                   // "no container runtimes" vs "no containers"
    "rows": [{
      "kind": "present",             // present | absent | aggregate
      "name": "acme-db", "runtime": "docker",
      "dotColor": "#33d17a",
      "status": "Up 3 hours", "statusColor": "#33d17a"
    }]
  }],
  "footer": null                     // or {"text": "⚠ stale · updated 2m ago", "color": …}
                                     // or "⚠ this machine: docker exited with an error · last ok 1m ago"
                                     // staleAfter 2.5 cadence cycles, never under 30s
}
```

Three sources feed it, all in [`src-tauri/src/containers/`](src-tauri/src/containers):

- **This machine** — `docker`/`podman`/`tart`, spawned by absolute path
  (`/opt/homebrew/bin`, `/usr/local/bin`, `/usr/bin`) because a macOS GUI app
  inherits a `launchd` environment whose `PATH` has none of them; on Windows it
  is a `PATH` lookup and tart is skipped. A runtime whose invocation fails
  contributes its **last-known list**, so one transient `tart list` failure
  cannot blank every VM row, and the footer names this machine, the runtime and
  one of three causes taken from the process outcome alone (`parse::ReadFailure`):
  `docker not found — install it and sign in` (spawning it found no binary),
  `docker exited with an error` (non-zero exit), `couldn't read docker's response`
  (not UTF-8). The first appears only when the tool vanishes, or cannot be
  executed, after detection: a runtime that is simply uninstalled is skipped with
  no footer. A spawn failure of any other kind, or a signal kill, keeps
  `Fault::Unexpected`'s sentence. stderr is
  discarded, so no tool text, path or environment value reaches the line; the cost
  is that `exited with an error` does not say the Docker daemon is stopped, the
  commonest cause. Local-only: a remote host's reachability is the Hosts panel's.
- **Each host with a token** — `agentclient::containers()`, one in-flight
  request each. A failed fetch leaves that section's previous rows alone.
- **Grouping rules + presence**, from [`crates/store`](../crates/store). Rules
  collapse ephemeral entities into one aggregate row, hide never-interesting
  ones, or *expect* them — an expected name keeps a standing row while absent
  (amber `recycling 40s`, red `missing 12m` past 300s) instead of vanishing
  with the VM. Absence is measured against the section's last **successful**
  poll, never render time, so a failing source freezes its clocks rather than
  ageing everything toward a false alarm.

There are **no seeded rules** — a store that has never configured any starts
with none. This is deliberate: the three rules that used to ship named one
operator's machines, two of them pinned to a specific host, and grouping is
per-deployment by nature. A shipped example rule silently groups a stranger's
containers by a rule they never wrote, which is harder to diagnose than no
grouping at all — the panel looks like it is working while quietly hiding or
folding rows.

**Order is the contract** for whatever you do configure: matching is
first-match-wins, so a hide rule above a collapse rule changes what the panel
shows. Rules are edited on any Containers tile's page, under **Container
Group Rules** (#613). The list is shared by every Containers tile and the Full
view, and, like the runner group labels, saves on the change (`container_rule_add` /
`_set` / `_move` / `_remove`, each answering with the re-rendered dashboard)
and stays out of the dashboard's undo
history. Because position is priority, each row has **↑** / **↓** arrows
(`container_rule_move`, #832) that swap the rule with its neighbour; Rust's
`first` / `last` flags disable the arrow at an end, and keyboard focus follows
the moved rule. Each rule is one grid row under one header of Rust's labels
(Action, Pattern, Group label, Expected count, Host); a Hide or Expect rule
leaves its group label and count cells empty so the columns line up. At a dashboard
container of 620px or less (`@container dashboard (max-width:620px)`, roughly a
652px window) or under `pointer: coarse`, the rows stack and the header is
dropped. The editor's payload rides on the Containers source as `ruleEditor`
(`settings::rules_section`).

## The `repos` and `runners` commands

The CI-visibility half of the cockpit, both fed by one poll pass over
[`crates/github`](../crates/github) and both on
**`PanelInterval::GitHub`** — one poll, one cadence, edited in Settings →
**Refresh rates** (30s floor, 60s default). It was the store's shared
`refresh_interval_secs` until [#615](https://github.com/Sassy-Dog/solador/issues/615).

```js
await window.__TAURI__.core.invoke("repos");
await window.__TAURI__.core.invoke("runners");
```

```jsonc
// repos
{
  "id": "ghWorkflows", "title": "GitHub Repos",
  "trailing": "1 needs approval · 1 running · 1 failed · 1 unreadable",
  "message": null,                       // or {"text": "connect a GitHub token in Settings"} / {"text": "loading…"}
  "loading": false,                      // true while the panel is still filling in
  "availability": {"label": "Operational", "color": "#1c6b41", "detail": "GitHub Actions is operational and …"},
  "columns": [{"label": "REPO", "width": 96.0}, {"label": "ISSUES", "width": 36.0}, {"label": "READY", "width": 28.0}, {"label": "PRS", "width": 20.0}, {"label": "DEP", "width": 20.0}, …],
  "layout": "cards",                     // or "sections": the tile's Layout setting
  "owners": [{"owner": "acme", "dotColor": "#e0a03a", "spans": false,
              "totalsText": "17 issues · 9 PRs · 5 Dependabot · 1 running",
              "cells": […],                // the totals under the columns, for Sections
              "rowIds": ["acme/cogwheel", "acme/gadget", …]}],
  "cardOrder": [0, 2, 1],                // owner indices: owners that fit first, spanning ones last
  "rows": [{
    "repo": "acme/gadget", "name": "gadget",
    "dotColor": "#e05a4f", "blinking": false,
    "url": "https://github.com/acme/gadget/actions",   // the row's click target
    "linkLabel": "Open acme/gadget on GitHub Actions", // its accessible name
    "cells": [{"text": "18", "color": "#cfe9d8", "width": 36.0}, …]
  }],
  "health": {"text": "✓ 4/6 healthy", "color": "#33d17a"}
}

// runners
{
  "id": "ghRunners", "title": "GitHub Runners",
  "trailing": "3/4 · 1 missing",
  "message": null,                       // or the connect / "loading runners…" line
  "stats": [{"label": "ONLINE", "value": "3/4", "color": "#33d17a"}, …],
  "chips": ["macOS 2/2", "Linux 1/2"],   // only for a platform the org actually has
  "rows": [{"kind": "absent", "name": "ubu-1", "os": "LINUX",
            "dotColor": "#e05a4f", "status": "missing 12m", "statusColor": "#e05a4f"}],
  "forgetLabel": "Forget",              // the absent rows' context-menu label
  "footer": null                         // or {"text": "⚠ … · last ok 4m ago", "color": …}
}
```

**Unknown is not zero, on every count cell.** `"—"` muted is "we could not find
out" — a failed fetch, a PAT missing the Issues, Pull requests or Projects
permission, a repo not checked out on this machine. `"0"` dimmed is "there are
none". They are two
different Rust decisions arriving as two different `{text, color}` pairs, and
the frontend never derives either from a number: putting that distinction in JS
would put it where no Rust test can see it. It is the same rule the `/issues`
cursor-pagination guard in `crates/github` exists to protect.

The **column widths are Rust's**, in points, for the same reason the host
grid's column count is: nine fixed numeric columns summing to 252pt is what
`PanelKind::GhWorkflows.min_width` (478pt) is built on, and a width re-typed in
CSS is a second implementation free to disagree with the breakpoint.

**READY is the one column REST cannot answer.** Projects v2 has no REST
surface, so `crates/github::ready` walks the repo's open issues through one
`POST /graphql` per hundred and counts those with a board item whose `Status`
is literally `Ready` — issue-side, never board-side, so no board number or
option id lives in configuration and the count holds whether or not the repo
is linked to the board. It needs the PAT's org **Projects (read)** permission
on top of Issues. A response carrying `errors[]` is refused as a whole, even
beside complete-looking `data`: that is the shape a token without that
permission produces — the refused `projectItems` arrives as `null` in every
issue beside a `FORBIDDEN` entry — and reading the partial answer would
report every board as empty. A `null` with no error attached is refused too,
including a `null` *item* inside a decoded connection — an issue on a board
the token cannot read, which is the shape a scoped token meets on any issue
that sits on such a board, with no `errors[]` to say so. A body that is JSON
of a shape the decoder does not anticipate names the field in the footer
rather than the stock "API contract change"; a body that is not JSON at all
stays the transport's `DecodeFailed`.
A repo with more than 1,000 open issues, or an issue on more than ten boards,
gets `—` rather than a count that might be short. **This is the one `—` the
panel explains**: the walk's reason travels as `ready_error` and the footer
reads `⚠ READY for 3 repos: GitHub refused the board read — grant the token
Projects (read) for the org`, grouped by reason, while the other three
counts render a bare dash as they always have. A GraphQL `RATE_LIMITED`
(HTTP 200) is the same rate-limit state REST's 403 is; other error types
keep GitHub's own message.

**LOCAL and WT come from this machine**, not from GitHub:
[`src/github/git.rs`](src-tauri/src/github/git.rs) walks `~/Repos` three levels
deep, treats a directory holding a `.git` entry as a repo root and does not
descend into it (otherwise this repo's own `.claude/worktrees/…` checkouts
would each register as a second repo of the same name), then spawns
`git for-each-ref` and `git worktree list --porcelain` per repo. The join to a
tracked slug is `PortfolioRepos.normalize` — lowercase, letters and digits only
— which is what lets the slug `tailored-tip` find the folder `flywheel`. A
git invocation that fails yields `None`, i.e. `"—"`. the original's `localBranchCount`
returns `0` there; that is a fabricated number and this deliberately does not
copy it. The scan root is a parameter, so the tests drive real temporary
repositories rather than a mock.

**The availability verdict answers "is it us?", which a status chip cannot.**
Both panels carry an `availability` chip beside their title, and it is a
*conjunction*: GitHub's published `Actions` status folded with our fleet's
per-OS state (`crates/github/src/status.rs`).

| Actions | fleet | chip | colour |
|---|---|---|---|
| `operational` | dark | **Fleet Down** | red — ours to investigate |
| `major_outage` | any | **Major Outage** | red — runs are failing |
| `degraded_performance` / `partial_outage` | any | **Services Degraded** | amber — GitHub is slow |
| `operational` | online | **Operational** | dim green |
| unreadable | any | **Status Unknown** | muted |

The healthy label is **Operational** — the same word, in the same dim green, as
the Services panel's own GitHub row (described below). Both render one
`ComponentStatus`, and the header saying *GitHub OK* while the row beneath said
*Operational* invited the reading that they measured different things. The
subject is already in the panel title the chip sits beside, so naming GitHub
twice bought nothing. The two literals live either side of a crate boundary, so
a test in `services.rs` pins them together.

When GitHub admits to a problem it takes the headline, at *its* severity; the
fleet half becomes the sentence behind it ("Linux being offline is expected
while this lasts"). The fleet only takes the headline in the case GitHub is not
explaining — an operational Actions with a platform dark anyway, which is the
one row that is a page rather than reassurance. Red is shared between
**Major Outage** and **Fleet Down** deliberately: both mean *something is badly
wrong right now*, and the label is what says whose problem it is. The
motivating incident (2026-08-06) had every Linux runner cycling through
`Registration <uuid> was not found` while both macs stayed up, which is
indistinguishable at a glance from a real fleet deregistration; GitHub's own
page read `Actions: major_outage` throughout.

Three rules it inherits from the crate it lives in. **Unreachable is not
operational** — a statuspage fetch that fails yields an explicit muted
*unknown*, never green, and never suppresses the fleet reading it annotates.
**A failed refresh keeps the last good reading**, because GitHub's status does
not change on the timescale of one dropped request and flipping "it's GitHub"
back to a red "it's us" on a single timeout is the exact misdirection this
exists to prevent. And **an absent platform is not a dark one**: the verdict
gates on `*_total > 0`, or an org with no Windows runners would show a
permanent red forever.

**And a fleet reading can only convict itself while it is fresh.** The verdict
does not take a `RunnerSummary`; it takes a `Fleet`, which is either `Known(&…)`
or `Unknown`, and `Unknown` makes **Fleet Down** unreachable by construction.
The app hands over `Known` only when `runners_last_updated` — which advances on
a successful fetch, never on an attempt — is within the cadence-derived window
(`GitHubState::stale_after_secs`: 2.5 GitHub cycles, never under 150s, so 750s
at a 5-minute cadence; `RUNNERS_STALE_AFTER_SECS` is its 150s floor), the same
window the Runners panel's own footer uses to call its list
stale. That coupling is the point: the moment the panel admits its roster is out
of date, the chip stops blaming the fleet for it, and two readings of one fact
cannot disagree on screen. A stale fleet still reports GitHub's *own* severity —
staleness silences the fleet half, not the vendor half — and the `AllGood` detail
drops its "every registered platform has runners online" claim, because that is a
statement an unverifiable roster cannot support.

Without that gate, an overnight suspend was enough: the laptop opened on
2026-08-07 to a red **Fleet Down** computed from the previous evening's roster
while all twelve runners were in fact online, which is the alarm this chip exists
to make trustworthy. The other half of that fix is the [resume
watchdog](#waking-up-with-the-machine).

Two details worth keeping: the Actions component is matched by **id**
(`br0l2tvcx85d`), because `components[]` carries a non-component entry called
*"Visit www.githubstatus.com for more information"* and display names are
Atlassian's to re-word; and the read is issued **before** `poll_github`'s token
gate, since "GitHub is on fire" is most useful precisely when the panel is
otherwise blank.

**The runner roster is the memory that makes an absence visible.** An org's
ephemeral runners de-register between jobs, so GitHub's registered list can
never say "mac-s2 *should* exist". Every name it has shown us is remembered in
`store.json`'s `runner_roster` field (the Rust counterpart of the original
app's `ghRunnerRoster` UserDefaults blob), each record stamped with **the org
it was sighted in**, with a 24h age-out for rotated names. An absent name
renders amber `recycling 40s` inside the 300s grace and red `missing 12m` past
it — and those clocks are folded forward **only by a successful fetch of that
org**, so an hour of GitHub being unreachable ages nothing, and one org's
successful fetch never marks another org's runners absent. Each watched org is
polled with its owning account's token; a failing org keeps its last-good rows
with the reason in the `footer` field (`staleAfter` 2.5 GitHub cycles, never under 150s), which the frontend
paints **beside the panel title, not under its body** — see "Where a warning
goes" below. Rows name their org only when more than one is watched. Roster
records also retain optional `architecture` and `labels` for the overview's
type counts and the Labels column; older records without them remain readable,
show Unknown architecture, join `other` under a group-label split (the plain
group otherwise) and read `— not recorded` for labels until a successful
sighting supplies them. The split itself is decided across every org's rows and
absences together (`split_platforms`), so a type splits the same way in every
tile, whichever orgs it is scoped to.

**Applied without a restart.** The token and the portfolio are re-read on every
pass, and `github_wake` cuts the sleep short after a Save, a Clear, a portfolio
edit or a new GitHub cadence — shortening a 5-minute cadence to 30 seconds
and then waiting five minutes for it to take is indistinguishable from the
setting doing nothing. This is the periodic-service counterpart to
`reload_hosts`, which reconciles tasks instead.

**Tapping a row opens its Actions page**, the way the original panel's
`onTapGesture` + `NSWorkspace.open` does
([#187](https://github.com/Sassy-Dog/solador/issues/187)). The URL is
`github::actions_url`'s and is never composed in the webview — it is one of the
two shapes the granted ACL scope accepts, and a second author of it would be a
second author of the app's whole browser-opening surface. The other shape is
`github::run_url`'s, a single run's page (#541): the click target of a repo
waiting on approval, carried on the dashboard row as `approvalUrl` and present
only in that state. It is built from the run's numeric id, never from the API's
`html_url`. See
[The one granted capability](#the-one-granted-capability).

The row is a `div`, not an `<a>`, so github.js spells out what a real link would
carry for free: `role="link"`, Rust's `linkLabel` as the accessible name (the
row's own text is nine numbers), a tab stop and an Enter handler. That is
*more* than the original panel, whose `onTapGesture` on a `VStack` is invisible to
VoiceOver and unreachable from a keyboard — parity with a gap is not a reason to
reproduce the gap.

**A run entering an approval gate raises an OS notification**, one per run, on
the transition only. The rule lives in
[`src/github/notify.rs`](src-tauri/src/github/notify.rs) — a port of
`GHWorkflowsService.notifyApprovalTransitions(in:)` — and it is pure, so the
part that decides *whether* to alert is unit-tested without a notification
centre anywhere near it:

- **Transition, not state.** A parked run stays parked for as many passes as it
  takes a human to notice. The banner fires on the pass where the run *enters*
  `waiting` and never again; re-alerting every 60 seconds is how a signal
  becomes noise.
- **The first pass only seeds.** Launching must not alert for gates that were
  already open. The first `observe` records the baseline and returns nothing.
- **The baseline advances even when the preference is off.** the original updates
  `knownApprovalRunIDs` in a `defer` outside its preference guard; skipping that
  would make re-enabling the alert fire a backlog for everything that parked
  while it was off.
- **A minimized repo is not named here either.** When a visible Repos tile covers it,
  and every one that does has its owner or the whole tile minimized, the banner is
  `A repo needs approval` / `Open Solador to see which one.` The workflow and the
  branch go too: either can say as much as the repo's name. With no visible Repos tile
  covering the repo, a hidden one included, the banner names it. An open tile scoped to
  Healthy repos does not count: a waiting repo is never in it.
- **The preference is `notify_on_approval_needed`, default true, and has no
  UI** — exactly as in the original, where `WorkflowDisplayOptions.notifyOnApprovalNeeded`
  likewise persists with no control anywhere in Settings. It is re-read on every
  pass, so editing the store file applies without a relaunch.

**Three transports, one vocabulary.** `crates/servicestatus` reads GitHub,
Anthropic and Vercel from Atlassian Statuspage, Neon from status.io, and Azure
from an RSS incident feed, and lowers all three onto one `ComponentStatus`. The
Services panel renders a row each; the GitHub reading additionally feeds the
Repos/Runners conjunction chip.

**The panel has a staleness footer** ([#627](https://github.com/Sassy-Dog/solador/issues/627)),
in the header like every polling panel's: the last *successful* pass against
2.5 cycles of the Services cadence, never under 150s (`MIN_STALE_AFTER_SECS`; at
the 30s floor the window is 150s) (`ServiceStatuses::pass_finished`). A pass
succeeds when it watched nothing or read at least one vendor — one status page
being down is on its own row and does not turn the panel amber — while a pass
that watched vendors and read none keeps the clock where it was and the footer
reads `⚠ couldn't read any status page · last ok …`. Before the first pass
there is only the loading line, never an age, and the "nothing to watch yet"
sentence is unchanged. `--dump-services … --stale` renders the amber case. The
first time every vendor fails the loop logs one `services: no status page could
be read; all N watched vendor(s) failed (label: kind, …)` line (fixed kind words
only, never a URL or header), one line when it recovers, and nothing in between.

**The watched list is derived, never shipped**
([#284](https://github.com/Sassy-Dog/solador/issues/284), wired up in
[#375](https://github.com/Sassy-Dog/solador/issues/375)). `services::active_vendors`
answers it from configuration on **every pass**, and `poll_service_status` reads
exactly that list through `read_vendor`:

- Service health is a source. Until it is added no derived vendor is watched,
  and a status page the operator added is watched either way.
- A built-in vendor is watched when its data is already in the cockpit — a
  GitHub account or token, a Vercel or Neon key, an Azure export address. **A
  vendor per page, not per account**: three GitHub accounts derive one row,
  because a status page is one page however many credentials point at it.
- **Anthropic's evidence is the source itself**: any part added, whether an
  Admin key, the subscription or the local logs. It follows the source rather
  than the logs, so an operator with only a subscription has the row. A store
  from before these switches keeps local logs on, so it has the row even on a
  machine that never ran Claude Code, until Local usage is unticked.
- **`Unknown` is not `Absent`.** A credential store that refused to answer
  leaves its vendor out of the pass rather than deriving one from a guess, and
  the pass that does get an answer *seeds* instead of alerting.
- **Operator-added Statuspages are appended**, after the derived ones, in the
  order they were arranged, and a disabled one is not watched. Each names itself
  from its `store::StatusVendor` record — `ServiceId::label`/`subject` answer
  `None` for a `ServiceId::Custom` **by design**, because putting `vendor-9f3c…`
  in a notification title would be a fabricated name wearing a true one's
  clothes.

Two consequences worth stating plainly. A cockpit with nothing configured
watches **nothing**, and the panel says so rather than rendering an empty body
under "all clear": the setup sentence while Service health is not added, because
nothing would appear however much was configured, and
`NOTHING_WATCHED_MESSAGE` once it is. Five hardcoded vendors are one
operator's stack, and the empty green panel is the failure this area exists to
remove. And because the set changes at runtime, `ServiceStatuses::watching`
**forgets** the readings of a vendor that has left it: re-adding one renders
*Unknown* until it is read again, never the status it carried when it left.
`StatusWatch::observe` applies the identical rule to its baseline, which is what
keeps #297 true — a vendor added while its page is already amber is seeded, not
alerted on.

Two vendor-specific traps are recorded in the code rather than here, but both
are worth knowing: `status.anthropic.com` **302s** to `status.claude.com`, and
**Azure cannot say "operational"** — its feed lists active incidents and nothing
else, so a quiet feed renders as *No Incidents*, a weaker claim than every other
row's *Operational*, and never as a green tick Azure did not give.

**The second notifier watches services rather than runs.** `services::StatusWatch`
(`app/src-tauri/src/services.rs`) fires when a watched third-party service
changes availability — GitHub Actions entering a major outage, and coming back
out of one. It inherits all three rules above and adds a fourth the approval
watch does not need:

- **Unknown is not a transition.** A statuspage we could not reach is not a
  status, so an unreadable pass leaves the baseline exactly where it was.
  Reading `None → Operational` as a recovery would announce "GitHub is back!"
  every time a CDN blip resolved, having never said it was down. `ApprovalWatch`
  lives with the mirror-image wart deliberately (an unreachable repo re-alerts on
  its return) because its source is one call per repo; this one reads a single
  endpoint, so the honest answer is available and worth taking.
- **Seeding is per service, not global** — there is no `seeded` flag. Vendors
  enter the map at whatever pass each first answers, and a global flag would let
  the second vendor's very first reading fire a banner.
- Preference: `notify_on_service_change`, default true, no UI, same rules as its
  neighbour.

Both notifiers deliver through one `deliver_banners` (`main.rs`), which is why
the ACL still grants `tauri-plugin-notification` nothing: the webview is never
in the path.

Two honest gaps against the original, both platform, neither hidden:

- **The banner is not tappable.** the original attaches the run's `htmlURL` to the
  notification's `userInfo` and opens it from the delegate;
  `tauri-plugin-notification`'s desktop path is fire-and-forget through
  `notify-rust`, with no action callback to hang that on. So `ApprovalNotice`
  carries two fields, not three — a URL nothing can act on is the same
  "field that reads as a feature" this panel refused before there was a click to
  spend it on.
- **The sound is macOS-only.** `content.sound = .default` becomes
  `NSUserNotificationDefaultSoundName`, which is a platform *resource name*
  rather than a portable "make a noise" flag. There is no Windows spelling of
  "the default one", so the banner is silent there rather than named with
  something the platform would ignore.

An absent runner takes a **right-click "Forget"** (`runners_forget`): the menu
github.js builds over `roster::forget`, for a deliberately decommissioned
runner that should not spend the rest of the roster's 24h age-out as a red
"missing" row. The command drops the name from the persisted roster and the
panel state in one go; a name forgotten by mistake is re-learned on its next
registration. One accepted race, documented on the command: a poll pass in
flight across the forget can write the name back with its old clock — the
window is one fetch, a second Forget wins it, and the age-out mops up
regardless.

Two counts are deliberately not the same number: the rollup counts *every*
container the runtimes reported, including the ones rules hid or collapsed (so
cruft building up stays visible), while `· N missing` counts exactly what the
rollup can no longer see.

## The `usage`, `ai_usage`, `azure_cost` and `actions_billing` commands

```js
await window.__TAURI__.core.invoke("usage");
await window.__TAURI__.core.invoke("ai_usage");
await window.__TAURI__.core.invoke("azure_cost");
await window.__TAURI__.core.invoke("actions_billing");
```

The first two read one poller's state and share nothing else: each carries
its own `footer`, `freshness`, `loading`, `trailing` and `message`, so a failure
behind one never reaches the other's warning or chip. `ai_usage` is one command
for both AI vendors: its `apis` list and its attributed header lines keep one
vendor's failure from reading as the other's.

```jsonc
// usage
{
  "id": "usage", "title": "Usage",
  "trailing": "",                        // always: no one figure leads this panel
  "message": null,                       // null while any section shows; otherwise
                                         //    "reading usage…" until a pass has read
                                         //    every key, the reason when the credential
                                         //    store would not answer, or the setup
                                         //    sentence once all three are seen missing
  "providers": [
    {"id": "neon", "rows": [        // "—" (muted) for any figure that wasn't measured
      {"label": "NEON COMPUTE (MTD)",     "value": "12.4 CU-h", "valueColor": …},
      {"label": "NEON STORAGE",           "value": "3.2 GiB",   "valueColor": …},
      {"label": "NEON EST. CHARGES (MTD)", "value": "≈ $2.45",  "valueColor": …},
      //   ^ the row is *absent*, not "—", when no rate is set or usage is unmeasured
      {"label": "NEON LAST INVOICE",      "value": "$15.91",    "valueColor": …}
      //   ^ "—" when the org has no invoices yet, or none could be read
    ]},
    //   ^ a section carries NEITHER line of its own — no `footer` and no
    //     `freshness`. Both are the panel's, in the header; see below.
    {"id": "sentry", "rows": […], "bar": {"fraction": 0.94, "color": "#e09a26"}}
  ],
  "footer": null,   // ONE line for the panel: each metered section's, attributed
                    // and joined by `merged_footer` — "⚠ Neon: stale · updated
                    // 23h ago ⚠ Sentry: stale · updated 23h ago"
  "freshness": null,// ONE more, beside it and never folded into it: each
                    // metered section's clock, attributed and joined by
                    // `merged_freshness` — "Neon: as of 23h ago · Sentry: as of
                    // 23h ago". `{text, color}` only, because a panel with
                    // several sections has no single `state` or age to publish;
                    // Azure Cost's below is one reading and carries both.
  "loading": false  // true while a section waits on its first answer, and while
                    // a key is unread: `Unknown` never paints a setup sentence
}

// ai_usage
{
  "id": "aiUsage", "title": "AI Usage",
  "trailing": "Claude Code · 1.2M today", // "" when no summary exists or the week is empty; labelled,
                                         //    because the tile covers several vendors
  "claudeToday": "1.2M today",           // the bare figure the overview's Claude
                                         //    Code row paints; "" with local usage off,
                                         //    loading, missing logs or an empty week
  "claudeLogsOn": true,                  // local usage is on: the row is always
                                         //    painted, `—` + rollupsMessage when
                                         //    claudeToday is ""
  "message": null,                       // the rollups' own state, or "reading logs…"
                                         //    / "no usage data" / "no Claude usage in
                                         //    the last 7 days"; "reading usage…" until
                                         //    every vendor's key has been read; or,
                                         //    with no part of any vendor set up and
                                         //    every key read and absent, "No AI usage
                                         //    yet — add Anthropic or OpenAI in Settings
                                         //    → Sources → Add source", or "No AI usage
                                         //    yet — studio-mac hasn’t answered" while a
                                         //    host asked for its plans has not. A key that could
                                         //    not be read is never the message: it is
                                         //    the `footer`'s `⚠` line, said once. A
                                         //    narrowed tile has its own: the loading
                                         //    line (a relevant key unread), the
                                         //    rollups' own line ("reading logs…"),
                                         //    or, with no relevant part on, its
                                         //    vendor's "isn't set up"
  "machineHeading": "THIS MACHINE",      // null when there are no rows under it
  "windows": [{"label": "LAST 5H", "value": "820k", "valueColor": "#33d17a"}, …],
  //   ^ this machine's token counts; LAST 5H / LAST 7D, never 5H / WEEK, so
  //     they cannot be read as the plan meters' 5h / Week
  "projects": {"label": "TOP PROJECTS (7D)", "rows": [{"name": …, "value": …, "dotColor": …}]},
  "plans": [        // each plan while it is ON, painted FIRST: Claude's, Codex's, Copilot's, then Antigravity's.
                    //   Claude and Codex have one card per subscription, from this machine
                    //   (while it is on here) and from every host that reports it
    {"id": "claude-plan:0123456789ab",   // the provider's id, then 12 characters of the
                                         //   account's fingerprint; plain `claude-plan`
                                         //   while this machine's account is unknown, and
                                         //   `claude-plan:host-…` for a host's
     "label": "Claude · Ultra",          // the tool's own plan name, or "Claude"
     "value": "out in ~1d 1h",           // the tightest verdict: "limit reached"
     "valueColor": …,                    //   (red), the earliest run-out (amber), the
     "color": …,                         //   busiest reset (muted), "62% of budget";
                                         //   `color` is the worst live meter's
     "detail": "Week · Fable is at 78% and, at this pace, will run out in ~1d 1h, before its reset in 3d 5h.",
     "metrics": [                        // the Machines tile's meter shape
      {"label": "Week", "value": "41%", "fraction": 0.41, "color": …,
       "pace": 0.54,                     // the tick: the share of the window gone
                                         //   when it was read; null when no pace
       "note": "resets in 3d 5h · on pace for 76%"},
      {"label": "Week · Fable", "value": "78%", …,
       "note": "resets in 3d 5h · out in ~1d 1h at this pace"}
      //   ^ a `5h` meter only when the reply has a 5-hour window (a verified
      //     Ultra account has none). A window whose reset has passed since the
      //     read: `fraction` and `pace` null, note "reset since read". Any
      //     meter, window or spend, whose reset has passed since the read also
      //     carries `"noteShown": true` (the key is absent on all others): the
      //     tile and Detail then paint the note, not only hover it, because it
      //     is the only reason the track is empty. (The Full view prints every
      //     meter's note whatever the key says.) An
      //     Enterprise seat: one {"label": "Budget", "value": "$312 / $500 · 62%",
      //     "span": "full", "pace": null, …}; beside windows it is "Extra usage".
    ]},
    //   ^ before any reading: "reading…" while it loads, "—" (muted) after a
    //     failure, and `metrics: []`. `"source"` (absent on this machine's own
    //     plan read) says where the figures are from: `from studio-mac · 4m ago`,
    //     or Claude Code's status line and its age
    {"id": "codex-plan", "label": "Codex · Plus", …}, // the same shape
    {"id": "copilot-plan", "label": "Copilot · Business", …,
     "halves": [ … ]}   // see below
    //   ^ the third plan: the ONE Copilot card, whenever any Copilot part is set
    //     up. Plain `Copilot` (value "", `metrics: []`) when only a billing half
    //     is, since nothing was asked of the seat. With the Personal part on it
    //     is the token owner's own plan or employer-seat limit (undocumented
    //     `GET /copilot_internal/user`), built by the same `plan_row`. One
    //     `Budget` meter in US dollars (`credits × $0.01`, exact minor units):
    //     {"label": "Budget", "value": "$12.35 / $39.00 · 32%", "span": "full",
    //     "pace": null, "note": "resets in 9d 5h"}; at 90% or more of a capped
    //     seat's limit the meter is red and a Needs Attention row. An unlimited
    //     seat reads "$X spent" with `fraction` null and is never red. Anything
    //     it cannot trust (not credit-billed, a missing or negative figure, a
    //     missing or blank `login`, `unlimited` or `token_based_billing`,
    //     another account's login) is "—" with
    //     `metrics: []` and the reason as a `⚠ Copilot · <plan>:` line (`⚠ Copilot:` before any plan is known), never a zero.
    {"id": "antigravity-plan", "label": "Antigravity", …} // 5h and Week per model group (`agy usage --json`)
  ],
  "apis": [         // ALWAYS a list, empty when neither Admin key is there; Anthropic's
                    //   then OpenAI's, each only once a pass has found its key
    {"id": "anthropic-api", "label": "Anthropic API spend (MTD)", "value": "$412.80",
     "valueColor": "#f5e6cd", "note": "counted 3h ago"},
    {"id": "openai-api", "label": "OpenAI API spend (MTD)", "value": "$1.50", …}
  ],
  //   ^ `value` is "—" (muted) with no figure, and `note` is null when the vendor
  //     gave no date. A row's id keys it, so the tile can
  //     keep or clear it (the header names it by its label, without `(MTD)`), and removing one vendor's key hides only that vendor's.
  // The Copilot card's `halves` (inside the `copilot-plan` entry above, never a
  // list of their own): ALWAYS a list, empty when neither half is set up. Each is
  // GitHub's `Additional usage`, billed on the organization's bill, then on the
  // person's:
  //   "halves": [
    {"id": "copilot-org", "label": "Additional usage", "value": "$9.90",
     "valueColor": "#f5e6cd",
     "owner": "example-org",     // whose bill: its own line, so a tile's width never cuts the dollars
     "note": "1100 credits used · 110 included",
     "products": [  // EVERY product the report names (GitHub's own strings),
                    //   credits descending; `Product not named` last; "—" when any
                    //   of a product's items lacks a quantity
       {"name": "Copilot", "value": "900", "dotColor": "#…",
        "models": [ // at most three models across the whole half, each under its
                    //   own product; `models` is `[]` for a product with none
          {"name": "model-alpha", "value": "600", "dotColor": "#…"}, …
        ]},
       {"name": "Code Quality", "value": "200", "dotColor": "#…", "models": […]}
     ]},
    {"id": "copilot-personal", "label": "Additional usage", "owner": "billed to example-user", …}
  //   ^ only while the Billed to you part is on; it shares Personal's token
  //   ]
  //   ^ no `models` key on a half, and no meter: the billing API reports no pool.
  //     The organization's `owner` is null with no login known, the person's is
  //     "billed to you".
  "footer": null,       // ONE line, in body order: each plan's, each spend's, then
                        // the rollups' last (named `Claude Code`; staleAfter 2.5
                        // rollup cycles, never under 150s), each attributed by card name. A key
                        // the credential store would not read has no section and
                        // warns here as `⚠ Anthropic API spend: <reason>`. Every AI Usage
                        // tile carries this whole line, whatever its scope (a scope
                        // picks figures only); a key merely unread warns of nothing.
                        // Like any `⚠` line it lights the amber Needs Attention chip
  "freshness": null,    // the plans' and spend clocks, attributed. Claude's rollups
                        // contribute none: they are on the `ClaudeRollups` cadence,
                        // and `footer` already measures it
  "loading": false,     // the OR of every enabled part's, and true while a key is
                        //   still unread (an unread key counts, though it has no
                        //   section yet)
  "lines": [            // the nine row ids in body order, with one line per card
                        //   where Claude or Codex has cards (claude-plan,
                        //   codex-plan, copilot-plan, antigravity-plan, anthropic-api, openai-api,
                        //   copilot-org, copilot-personal, claude-today):
                        //   {"id", "on", "warning", "clock", "loading",
                        //   "undecided", "unreadable"}; `on`: the part is set up;
                        //   `undecided`/`unreadable`: how far a pass has got with
                        //   the row's own key (the API rows and Copilot's). A
                        //   Claude or Codex line with no card also has "awaiting":
                        //   the hosts yet to answer, or null. `footer`,
                        //   `freshness` and `loading` above are these merged. A
                        //   tile narrowed by any scope but `all` and `attention`
                        //   rebuilds only `freshness`, `loading` and `message`
                        //   from its own rows and carries only their `lines`;
                        //   its `footer` stays whole
    {"id": "claude-plan", "on": true, "warning": null, "clock": null,
     "loading": false, "undecided": false, "unreadable": false}, …
  ],
  "rollupsMessage": null // the rollups' own state line, apart from the setup sentence
                        //   (also the Claude Code row's reason while it reads `—`)
                        //   (dropped from a narrowed tile's payload)
}

// azure_cost
{
  "id": "azureCost", "title": "Azure Cost",
  "trailing": "$1,284.55 MTD",           // or "$1,284.55 · Jun" in the fallback
  "message": null,                       // or {"text": …, "color": …} — muted setup vs red failure
  "headline": {"value": "$1,284.55", "caption": "month-to-date", "captionColor": …},
  "stats": [{"label": "PRIOR MONTH", "value": "$2,011.40"}, …],
  "budget": {"label": "PROJECTED VS BUDGET", "value": "$1,942.18 / $2,000.00", "bar": …},
  "breakdowns": [{"title": "TOP RESOURCE GROUPS", "rows": […]}, …],
  "footer": null,                        // staleAfter = cadence + 1h (5h by default)
  "freshness": {"state": "live", "measured_secs_ago": 600, "text": null, "color": null}
  //   ^ how old the HEADLINE is, which is not what the footer answers. "stale"
  //     past one cadence, carrying {"text": "as of 23h ago"} to paint and a
  //     dimmed `headline.valueColor`; "unknown" (and a null age, never a 0)
  //     when nothing has ever been read.
}

// actions_billing — the payload keeps Azure's shape where the widgets are shared
{
  "id": "actionsBilling", "title": "Actions billing",
  "trailing": "7,545 min · $40.60",
  "message": null,   // or {"text", "color"}: muted setup sentence naming Settings → Sources,
                     //   muted "no Actions usage this month", or the red Fault sentence
  "headline": {"value": "$40.60", "caption": "net Actions spend · November 2023 to date", …},
  "stats": [{"label": "HOSTED MINUTES", "value": "7,545 min", …}],
  "budget": {"label": "BUDGET · STOPS JOBS", "value": "$40.60 / $45.00",
             "bar": {"fraction": 0.902, "color": …}},   // amber at 0.9, red at 1.0 (Azure's constants);
                     //   a $0.00 amount with spend over it: a full red bar; with none, no bar
  "budgetNote": null, // {"text": "no Actions budget set"} when there is none: no `budget`, no bar
  "dataThrough": {"text": "usage through Nov 14 19:00 UTC", "color": …},
  "alerts": [{"id": "spike:gadget-api:2023-11-14", "label": "SPIKE · gadget-api",
              "value": "1,500 min · 5.0×",
              "detail": "1,500 min on 11-14 against a 7-day average of 300 min", "color": …}],
                     //   the value compacts large figures to fit the overview's 18ch slot (`12.3k min ·
                     //   1.0k×`); the detail always leads with the exact minutes
                     //   Billing alerts (#770): a tripped spike or macOS-on-self-hosted rule is a red row
                     //   and flags the tile; a rule that could not be judged (the previous month's
                     //   read failed) is a muted `—` row that flags nothing; none tripped, `[]`
  "trend": {"label": "HOSTED MINUTES PER DAY", "values": [540, 610, …, 0, …, 815],
            "lo": 0, "hi": 820, "first": "Nov 1", "last": "Nov 14",
            "caption": "Nov 1 – Nov 14 · peak 820 min", "color": …, "captionColor": …},
                     //   the daily trend (#771), the Full view's alone: the command keeps it only in a read
                     //   that names a tile (null otherwise), no overview row carries it, and `tile_scope` drops it for a tile that picked rows. One value per
                     //   day, the 1st through the `usage through` day; a day with no item is a measured 0,
                     //   later days are absent. `spark()` draws it; the JS computes nothing
  "trendNote": null, // {"text": "the daily trend starts on the 2nd", "color"} when the newest day is the 1st
                     //   (no line); `trend` and `trendNote` are both null for a failed read or no usage
  "billingAlerts": {"heading": "Billing alerts", "help": …,
                    "fields": [{"id", "kind", "label", "value"}, …]},   // the page's editor, always present
  "breakdowns": [{"title": "BY SKU", "rows": […]}, {"title": "TOP REPOS", "rows": […]}],
  "footer": null,     // the poller, per half: "⚠ usage: …" / "⚠ budget: …", window 1.5 cycles
  "freshness": null   // the poller's clock, per half, merged into one header line
}
```

**Four sources, and Vercel is the odd one.** Claude Code's token rollups are
a walk of `~/.claude/projects` on `PanelInterval::ClaudeRollups`
(`staleAfter` 2.5 cycles, 150s at the default 60s). Neon consumption and Sentry event stats are API reads
inside the same loop on `PanelInterval::UsageProviders`, hourly by default (`staleAfter` 1.5 cycles of the providers' own cadence, 90m at the default, [#635](https://github.com/Sassy-Dog/solador/issues/635)). The loop runs each half only when its own cadence is due and sleeps until the next one is, so neither cadence is rounded to the other's; the log walk runs on its own setting, plus once when a resume from sleep forces it ([below](#waking-up-with-the-machine)). The providers also run once five minutes after the Copilot seat's period resets (`seat_rollover_in`), because a seat read last month is muted as `reset since read` until it is read again; the sleep is cut to that point, never stretched past the cadence, and a pass that started after it clears it whatever it returned. The Claude and Codex plan
limits are a fifth, on a loop of their own (`plan_usage_loop`, every 15 minutes
by default, longer after a 429, not while a host has a current reading of the same plan, `staleAfter` twice the cadence, with a look each minute at whose the sign-in is) and only once the operator has opted in;
see [the plans' own limits](#the-plans-own-limits). Azure cost is its own loop
on 4h (`azurecost::POLL_INTERVAL`, its default since the cadence became the
operator's in [#301](https://github.com/Sassy-Dog/solador/issues/301)), because
the export is published about once a day and the crate's fingerprint cache makes
an unchanged cycle cost one blob listing and zero partition bodies, unless the
last one could not read the prior month. Actions
billing is another loop of its own (`actions_billing_loop`, hourly by default,
floor 300s, `PanelInterval::ActionsBilling`): two reads of the org's billing
endpoints per pass (plus the previous month's usage, as a result of its own,
only when the Billing alerts' 7-day window crosses a month start, #770), with the token and the organization re-read from the store on
**every** pass, so a saved token takes effect without a restart.

**Actions billing keeps its three kinds of time apart.** The footer and the
freshness line are about the *poller*: the footer's `last ok` is the last
successful read (per half, `usage` and `budget`, each its own `ProviderState`, so
a failed budget read never hides the usage and the reverse), and both are absent
while the tile is healthy. `dataThrough` is about the *report*: GitHub's usage
report lags by hours, so it says `usage through <newest item time>` as a plain
line in the body, and it is deliberately **in neither header line**, because any
non-empty footer or freshness is a Needs Attention warning and a report that
always lags would light the tile permanently. The budget half keeps the spend its
fraction was measured against, so a retained bar is never printed beside a newer
headline as one ratio. A month with no Actions usage is a measurement, said in
words, and an org with no Actions budget shows `budgetNote` and no bar: never
`$0.00`, never a 0% bar.

**Every slow-cadence panel carries two staleness clocks, and they are not the
same question** ([#302](https://github.com/Sassy-Dog/solador/issues/302),
extended to Usage and Sentry Crons by
[#338](https://github.com/Sassy-Dog/solador/issues/338)). `freshness` is
`viewmodel::freshness::Freshness` over the age of the last **success**: past one
whole cadence the reading stops being live and an `as of 23h ago` line appears
beside — never inside — the footer. On Azure Cost that line sits in the header
and the headline is repainted in the dimmer green; on Sentry Crons it sits in
the header too; on Usage the metered sections' clocks are merged into one header
line, each naming its section, since
[#355](https://github.com/Sassy-Dog/solador/issues/355) — they used to sit in the
body beside the figures they date, which cost the card a line of height every
time a poll was missed. `footer` is
`status_footer` and answers something else
entirely: *is the poller stuck*. Its window sits **past** the cadence — an hour
of grace on Azure (`azure::stale_after_secs`, the flat `5 * 60 * 60` the panel
used to hardcode, now derived so an operator who changes the interval does not
get a warning on every healthy read), and 1.5 cycles of the panel's own cadence on the Crons and metered-provider reads (90m at their 1h default). Between
the two edges the card shows a dated figure and no warning at all — the state
neither field can express alone, and the reason they were not folded into one.
On Azure Cost an otherwise empty `footer` also names a prior month that could
not be read, on a pass that was on time and succeeded.

The classification happens in exactly one place (`Freshness::classify`, against
the operator's `PanelInterval` for that panel) and arrives as a finished
`{state, measured_secs_ago, text, color}`, so no frontend compares an age to a
threshold. `unknown` — nothing has ever been read — publishes a **null** age and
no text: a `0` there would paint the panel that has never answered as the
freshest thing in the cockpit.

**Unknown is not zero, again — and this time it also suppresses a bar.**
`crates/usage` models Neon's and Sentry's summaries as enums whose *unmeasured*
variant carries no figures at all, so `—` can never be typed into a `0` by
mistake. The Sentry quota bar therefore needs **both** a configured quota and a
known count: a bar drawn at a defaulted zero would read "comfortably under quota"
when the truth is "nobody measured". A measured `0` does get its bar, empty.

**The two Neon cost rows are priced by the operator, never by us.** `NEON EST.
CHARGES (MTD)` is consumption × the rates entered under **Settings → Sources** —
`$ per CU-hour` and `$ per GiB-month storage`, both plain non-secret preferences
— multiplied by `usage::neon::estimate_usd`, which reproduces the Neon console's
own "Charges to date" arithmetic. The app ships **no price table on purpose**: a
hard-coded rate goes quietly wrong the day Neon reprices, and a wrong number
with correct digits is worse than no number. Leave both rates at `0` and the row
is *absent* — not `$0.00`, and not `—` — because an unset rate is setup, not a
measurement; set one and it prices its half with the other counted as zero.

`NEON LAST INVOICE` needs no rate: it is what Neon actually billed, read from
`GET /api/v2/organizations/{org_id}/billing/invoices` — an endpoint **absent
from Neon's public OpenAPI spec** but served to org API keys, so it is treated
as **best-effort** everywhere. A failure leaves the last figure standing (or `—`
if there never was one) and degrades the section to estimate-only; its reason
reaches the panel's warning line only when consumption is healthy, since
consumption is the section's primary content and there is one warning per
section. An org with no
invoices yet renders that same `—` rather than `$0.00`, which would assert a
bill that does not exist. The amount wears a `$` only when the invoice's
currency is USD — a euro total in dollar clothing is a wrong number with right
digits again.

**An unconfigured provider has no section at all** — no heading, no em dash, no
layout shift; the panel shows only the providers that are set up. The em dash
is reserved for "configured, and we could not find out". Azure draws the same
line in a different colour: **no storage account (or no container) is a muted setup instruction**, a failed
read is **red** and names the failure, and rendering the first as the second
would send an operator hunting a break that does not exist.

**"Nobody has looked yet" is a state of its own**, and it is the one every panel
used to get wrong. Each stored "is this configured" as a `bool` that only a
*completed fetch* set, so the value at launch — before any pass had read the
credential store — was byte-identical to "we looked and there is nothing there".
Repos and Runners opened on `connect a GitHub token in Settings`, Azure on
`Add an Azure Cost SAS URL in Settings` (now `Add an Azure storage account in
Settings`), and Containers asserted
`no containers detected` before it had run a single `docker ps`. All of it at a
machine where everything was configured and working.

`panel::Configured` is the fix — `Unknown` / `Absent` / `Present`, defaulting to
`Unknown` — and the half that matters is *when* `Present` is recorded: the moment
the credential is read, **before the request**, not when the response lands. A
pass holding a token spends seconds fetching, and for all of it the panel now
says "loading…" rather than denying it has one. Only `Absent` may paint a setup
instruction, because only `Absent` observed the absence. Panels also publish
`"loading"` so the frontend can poll faster while they fill in and settle
afterwards — the panel scripts refuse to read Rust's strings, so inferring it
from the message text was never an option.

**A credential the store refuses to read is a fourth state**, and it is neither
of those. `Credential::Unreadable` (`main.rs`) deliberately does *not*
unconfigure anything: a locked keychain would otherwise delete a live Neon
section for an hour. Instead the panel keeps its figures
and the footer says `couldn't read the credential store`. A provider that was
never configured stays silent — a hiccup must not conjure a section for something
nobody set up. This is a deliberate divergence from the original, whose `KeychainHelper`
collapses a read failure into `nil`.

**Every credential read obeys that rule** — the GitHub token and the per-host
agent tokens joined it in #224, having predated the helper. An unreadable store
leaves the Repos and GitHub Runners panels holding everything the last pass
fetched, with `couldn't read the credential store` in place of `connect a GitHub
token in Settings`; `apply_unauthenticated()` — which clears both panels — now
runs only when the store *answers* that nothing is stored. Runners keeps its
rows under that line; Repos follows its own long-standing render contract, where
a message replaces the table (as `loading…` does), and keeps the table in state
so the next answered read repaints it rather than re-deriving it. A host card
whose token could not be read says `Couldn't read the credential store for this
host's token.` instead of asserting nobody configured one; either way no request
is made, since an empty bearer token buys one 401 per tick and blames the agent
for a failure on this side. That read still happens once per `spawn_host`, so a
store that recovers is picked up on the next hosts reload, not the next tick.

**Azure's `PRIOR MONTH` tells "nothing spent" from "not read".** A month that
cost nothing prints `$0.00`; a missing prior-month export prints `—`. An export
that is there and could not be read keeps the figure already on screen for that
same month (`—` when there is none), names the failure in the footer
(`⚠ prior month: …`), and is read again on the next pass: a result whose prior
month failed is never a cache hit in `azurecost::fetch_summary`, which then
downloads that month's files, and nothing else while the month to date is
unchanged.

Two things the Claude half deliberately does not have. There is **no progress bar
on the LAST 5H / LAST 7D token rows** — the original's `fiveHourTokenLimit` and
`weeklyTokenLimit` are both `nil`, local logs publish no ceiling, and a bar
against an invented one is a percentage of a number nobody set. (The plan's own
limits above them are a different reading, which does publish its ceiling.) And **no USD**: `crates/usage` prices
every record and the figure is unit-tested, but the account is subscription-based
so it is never displayed.

**And what it does have is one machine-local aggregate, not a per-subscription
figure.** The walk of `~/.claude/projects` reads logs that record what was
consumed and never who paid for it: a full key survey of a real session file —
50+ top-level fields including `cwd`, `gitBranch`, `sessionId`, `version`,
`userType`, `requestId`, `messageId` — carries no `account`, `organization`,
`email`, `plan`, `tier` or API-key field of any kind. Two subscriptions used on
one machine therefore land in the same windows and the same `TOP PROJECTS` rows
with nothing in the data to tell them apart, and that is *inherent to the
source* rather than a feature nobody wrote — separating them needs a source that
knows who paid, and this one does not. Read every figure in the rollups as
"this machine", never as "this subscription". The Anthropic source's **API key**
doesn't change that: it is one Admin key in the credential store that
`crates/usage/src/api_spend.rs` reads one month-to-date figure for the whole
organization with, not a `VendorAccount` (the vendor-accounts epic,
[#283](https://github.com/Sassy-Dog/solador/issues/283), closed with
`VendorKind::GitHub` as its only variant), so it attributes nothing here, and
per-key attribution doesn't exist. The subscription is not an account either
and must not be modelled as one, because an account id hung on these rollups
would be an attribution invented to fill a gap — the same unknown-as-zero error
the `Unmeasured` enums above exist to prevent, wearing a different costume.

### The plans' own limits

**The Claude and Codex plans publish their own limit windows, and reading them
means reading another program's credential — so nothing does until the operator
says so.** Each provider is the **Plan limits** part of its source (Settings →
Sources → Add source → **Anthropic** or **OpenAI**), persisted by Finish, or by **Save changes** on an added source's page, as the
non-secret `claude_plan_usage_enabled` / `codex_plan_usage_enabled` and `false` in
a fresh store. Off, the provider is never read and never woken, and its tile
says nothing about it. The mechanism is
the one [stablyai/orca](https://github.com/stablyai/orca) uses, minus every
step that could change the other tool's state:

| | Claude | Codex |
|---|---|---|
| sign-in read | macOS keychain item `Claude Code-credentials` (account `$USER`, via `/usr/bin/security`) or `~/.claude/.credentials.json`, whichever sign-in expires later | `$CODEX_HOME/auth.json`, else `~/.codex/auth.json` |
| request | `GET https://api.anthropic.com/api/oauth/usage` (`anthropic-beta: oauth-2025-04-20`) | `GET https://chatgpt.com/backend-api/wham/usage` (`OpenAI-Beta: codex-1`, `ChatGPT-Account-Id`) |
| windows | `five_hour`, `seven_day`, and any per-model weekly in `limits[]`; each only when the reply carries it (a verified Ultra account has no `five_hour`) | `rate_limit.primary_window` / `secondary_window`, named by their length |
| spend | an Enterprise seat's cap: `spend` (`used`, `limit` or `cap.money`, `percent`, `enabled`), else `extra_usage` (`used_credits`, `monthly_limit`, `currency`, `decimal_places`; never its ambiguous `utilization`) | none |
| plan name | `oauthAccount.planDisplayName` from `~/.claude.json`; the same file's `accountUuid` and `organizationUuid` are read only to be hashed into a one-way fingerprint and dropped, and nothing else is read | the reply's `plan_type` |
| account | that fingerprint | `tokens.account_id` and the user ID in `tokens.id_token`, hashed into one the same way and dropped |

**Read-only, and never kept.** Solador never writes, refreshes or rotates either
sign-in, and never starts `claude` or `codex` (orca's Codex RPC path spawns the
CLI, which may rewrite `auth.json`). The token is never copied into the OS
credential store: each time the plan is read it goes into a redacting type, is
sent once, and is dropped. **Both endpoints are undocumented**, so a change on
their side reads like `NEON LAST INVOICE` failing: the rows read `—` and the header names the
reason. An expired sign-in is its own sentence (`Claude Code's sign-in has
expired — run it to refresh`), never *unreachable*. A 429 backs only that
provider off: after the n-th in a row its next read waits `cadence × 2^n`, at most
`8 × cadence` (30 minutes, 1 hour, 2 hours at the default), or its `Retry-After`
(capped at a day) when that is longer; a success resets n, and the wait survives a
relaunch (`plan-schedule.json`, beside `store.json`). While no plan read of the
subscription is current, on this machine or a host that reports it, its card shows
the 5-hour and weekly figures Claude Code's own status
line writes to `claude-statusline.json`, labelled as such with the file's age
(`docs/APP-INTERNALS.md` has the snippet). A file written before the signed-in
account was first seen is not used, because it may hold the previous account's,
and one written since the last look at the account waits up to a minute for the
next, because it may hold the next one's.

**A plan a host is already reading is not read here too.** Two machines polling
one account earn it 429s, so while a host's agent has a current plan reading of
the same subscription (the same fingerprint), a due read here is put off. It is
made once that reading is out of date, within about a minute, and no wait is
lengthened or cleared meanwhile. The details are in `docs/APP-INTERNALS.md`,
**Not reading twice**.

**One account's figures, kept apart as far as the files can tell.** Claude
Code's profile is one file and its sign-in is kept apart from it (on a Mac, usually in
a keychain item), so the account is the one the profile names. It is read before
and after each request, and a reading that straddles a switch is dropped (`Claude Code's
account could not be confirmed — will read it again`) and tried again on the next pass;
a second in a row waits the cadence. Between reads the loop looks
every minute, without making a request: a different account drops the old one's
figures and wait and is read at once, unless it is back inside a 429 wait it left
since launch, which it then finishes. When nothing names the account at either
end of a read, the figures show and belong to nobody: the old account is
forgotten, and the next one seen starts clean. Only the one-way fingerprint and when it
was first seen are kept, in `plan-schedule.json`, until the part is turned off.

**The keychain prompt is asked for, never sprung.** Reading Claude Code's item
from another binary may make macOS ask (whether it does is unverified; see
`crates/subscription/src/keychain.rs`); if it does, that happens on the first
poll after the box is ticked, never at launch on a store that did not opt in. After
one refusal the keychain is not asked again until the box is unticked and ticked
again, or the app restarts, so a refused prompt is not re-asked every 15 minutes
(another account signing in does not ask either). What the card does meanwhile
depends on `~/.claude/.credentials.json`. With a sign-in there, it goes on being
read and the card keeps its figures, under `keychain didn't share Claude Code's
sign-in — reading its saved file; re-enable to retry`. With none, at the refusal
or later, the provider parks (`keychain didn't share Claude Code's sign-in —
re-enable to retry`) and nothing is read. A file sign-in that has expired or is
rejected does not park: the file goes on being read, and the card says `Claude
Code's saved file sign-in has expired — re-enable and allow the keychain`,
because running Claude Code may renew only the keychain's copy. **Windows and Linux** have no
keychain step: the file is the only source there, and a Codex configured to keep
its sign-in in the OS keyring reads as not signed in.

**The plan's name is read, never derived.** The reply names no plan, so it comes
from Claude Code's cached profile, `~/.claude.json`, behind the same opt-in. The
profile is read before and after each request, and about once a minute while the
part is on, because it also says whose account it is (above). That file can also hold an API key,
the account's identity and every project's history, so it is parsed into a
typed struct naming three fields, `oauthAccount.planDisplayName` (kept) and
`accountUuid` plus `organizationUuid` (hashed into a one-way fingerprint on this
machine and dropped; the fingerprint is not sent anywhere), and nothing
else is kept; it is size-checked before it is opened, one wrongly typed field
loses only itself, and a failed parse is "no name" with no error text. Tier codes are never mapped to names: Anthropic
renamed Max 20x to Ultra on 2026-10-30 while the tier still read
`default_claude_max_20x`.

**One row per plan, one meter per limit, and a pace.** The plan is a row
(`Claude · Ultra`) with the Machines tile's meters under it (`app/ui/meter.js`).
Each window's pace is the average since it opened, computed at the reading's own
time (`last_updated`), never at render: dividing a frozen percentage by a clock
that keeps running would make a stopped poller look like a slowing burn. It is
shown from a tenth of the window on (30 minutes of a session, about 17 hours of
a week) as a tick on the track, and hidden once the reading is stale. The row's
verdict is the tightest: `limit reached` (red), else the earliest run-out (`out
in ~1d 1h`, amber), else the busiest window's reset (its share when it states
none). It is never blank: a plan whose every window rolled over after its read
says `reset since read`, and so does a spend-only plan whose reset has passed,
with the detail `Budget has reset since it was read; last period …` (in practice
only the Copilot seat: Claude's spend never carries a reset). Attention follows the row's colour, which is its worst
live meter's, not its verdict: only a red meter (90% or more) raises it. Spend
above a cap of zero has no share but is over its limit, so it is red and full,
for Claude's `Budget` and `Extra usage` as for Copilot's. It reads the amounts
alone (`$5.00 / $0.00`, whatever share the service stated), and on a row whose
only limit it is the headline reads the same amounts; a reset that has passed
since the read still mutes it. A spend cap has no pace: no source states when
its period began.

**A plan is not an account.** The reading is whichever account each tool is
signed in as on this machine, it sits in its own block, and it is never merged
into the rollups below it or attributed to a `VendorAccount`.

**Applied without a restart**, like the GitHub panels: saving Neon, Sentry or Vercel (which writes the key,
the org, team or slug and the Neon rates or Sentry quota together; removing any of the three too) wakes the usage loop *and*
forces its provider half to run on that pass, so a newly-saved key fills its
section in seconds rather than within the hour; saving Sentry wakes the
Crons loop too. Saving Azure Cost wakes the Azure loop, so a
corrected export location is read in seconds rather than at the next
four-hour pass. The Sentry quota and the Azure budget need no wake of their own —
both are read at render time, so changing one repaints the bar it feeds on the
next 10s frontend tick with no fetch involved. The two Neon rates are read at
render time too, but they can only be set with Neon's other fields, and that save
wakes the usage providers anyway.

## The `crons` command

The **Sentry Crons** panel: every cron monitor environment that is not `ok`, and
**how long it has been broken**.

```js
await window.__TAURI__.core.invoke("crons");
```

```jsonc
{
  "id": "sentryCrons", "title": "Sentry Crons",
  "trailing": "3 not ok · 1 suppressed",  // or "all ok", or "couldn't read"
  "message": null,                        // or {"text": …, "color": …} — see the ladder below
  "rows": [
    {
      "id": "platform/cron-relay-drift-check/prd",
      "label": "cron-relay-drift-check",
      "detail": "platform/prd · error",   // + the suppression reason, + why an age is soft
      "age": "7d 22h",                    // "≈ 0d 22h" / "never checked in" / "—"
      "ageColor": "#e05a4f",              // red = from the incident, amber = weaker claim
      "color": "#e05a4f",                 // muted when suppressed
      "suppressed": false,
      "title": "cron-relay-drift-check (platform/prd) — error for 7d 22h"
      // + "reason": "incident start unreadable", present only when "age" is "—"
    }
  ],
  "footer": null,                         // staleAfter 1.5 cycles of the providers' cadence (90m at the default)
  "freshness": {"state": "live", "measured_secs_ago": 600, "text": null, "color": null}
  //   ^ how old the ROWS are, which is not what the footer answers. Every age
  //     above is frozen at read time, so a `7d 22h` read an hour ago is really
  //     `7d 23h`; "stale" past one cadence carries {"text": "as of 23h ago"} to
  //     paint, and "unknown" (a null age, never a 0) means nothing has ever
  //     been read. Same shape and same rules as the Azure Cost panel's.
}
```

**The age is the whole panel.** `cron-relay-drift-check` sat red for a week with
no signal after the first hour, because the Sentry rule behind it fires on *first
seen* and *regression*: a weekly cron alerts once and then goes quiet, so day 6 of
an outage looks identical to day 1. Making the sixth day *look* like the sixth day
means measuring from `activeIncident.startingTimestamp`, **never** from
`lastCheckIn` — a job that runs on schedule and keeps failing checks in
constantly, so it looks freshly broken every day. Measured live on that monitor,
the two read **7d 22h** and **0d 22h**.

So the provenance travels all the way to the pixel. `crates/usage`'s `CronAge` is
an enum, not a `u64`: `Incident` is the real figure, `SinceLastCheckIn` is reached
only when there is no incident to read and renders with a `≈` in amber plus a
detail line naming the fallback, `NeverCheckedIn` renders words rather than a
duration, and an unreadable timestamp is the em dash — it does **not** borrow the
other field, which would be the wrong number wearing the right label.

**Three traps in the wire**, all of which bit the Slack half of this work first,
all three traceable to fixtures built from the Sentry **MCP server's** normalised
output rather than the raw REST payload:

| the mistake | the truth |
|---|---|
| `projectSlug` | nested at `project.slug` — the flat field does not exist, and reading it rendered `undefined/prd` for a week |
| `hasMoreEnvironments` | does not exist, and there is **no** environment-truncation signal of any kind, so no guard here pretends otherwise |
| `activeIncident` present ⇒ failing | it is a key on **every** environment and is `null` on healthy ones |

**Suppression is counted, not dropped.** `status == "disabled"` or
`isMuted == true` — *strict* `true`; missing, `false`, `1` and `"true"` all stay
red — at **either** the monitor or the environment level mutes a row to grey and
prints its reason, and it still occupies a row. A monitor somebody muted six
months ago and forgot is exactly what this panel should surface.

**A blind read is red, never empty-and-green.** Four states the ladder in
`view()` keeps apart, in this order: `Configured::Unknown` (the frame before any
pass has read the keychain) paints the loading line; `Absent` is the only state
entitled to say *"Connect a Sentry token in Settings"*; a failed read is red and
names the failure; and a **measured** org with nothing broken is the only one
allowed to say so. On top of that, two readings that would otherwise render as a
calm empty card are red: **no monitors at all** (an org with no crons, a mistyped
slug and an under-scoped token are indistinguishable) and **a monitor carrying no
environments** (nothing could be read about it, which is not the same as "it is
fine"). Rows that *were* read stay on screen under that warning, and the trailing
label says `couldn't read` rather than `all ok`.

There is deliberately **no** "suspiciously few monitors" guard: the wire carries
no expected count, and a threshold shipped in the binary would be a number nobody
set, warning a fresh org about a list that is simply short.

**Hourly, and a persistence watch rather than an alarm.** `crons_loop` ran on
`usage::PROVIDER_POLL_INTERVAL_SECS`, the same constant as the Sentry read
inside `usage_loop` — same API, same rhythm — and since
[#300](https://github.com/Sassy-Dog/solador/issues/300) it has a cadence of its
own whose *default* is that hour, so an unconfigured store still behaves as one
constant and only an explicit edit parts them. Either way a newly-red monitor
can be invisible for up to an hour. That is accepted: the outage that motivated the work ran seven
days, and the daily Slack digest remains the prompt signal. Saving
Sentry (or removing it) wakes both loops; a first read that failed
retries after a minute rather than waiting out the hour. The monitor list is
walked across `Link`-header pages (only a `results="true"` next relation means
there is more — Sentry emits `next` on the last page too), and a list running past
ten pages is a **failure**, because a partial list of monitors reads as "the ones
that are missing are fine".

## The `openclaw` command

The **OpenClaw** panel: a glanceable rollup of an OpenClaw agent farm — per-agent
status, cron health, channel connectivity and token usage.

**An agent is two lines, not one:** the name (with its status dot, emoji and
`running` badge) and the model ref beneath it, indented to the dot column. On
one line the two competed for the width of a quarter-width card and *both* lost
characters; stacked, each gets the whole card. That is what took this panel's
`min_width` from 340 to **240** — measured by shrinking the dumped fixture until
something that must not truncate does, which is now the cron summary rather than
an agent row — and 240 is also the width one content column of it needs (history: it
let OpenClaw sit in a quarter beside a three-quarter Containers on the retired
span grid). On the retired span grid the extra line was free: OpenClaw shared
a row with Containers and was the shorter card, so `align-items:stretch` was
padding that space out anyway. In a tile's Full view it is the only panel, so
the second line costs one line of height per agent.

```js
await window.__TAURI__.core.invoke("openclaw");
```

```jsonc
{
  "id": "openclawAgents",
  "title": "OpenClaw",
  "trailing": "3 agents",       // "pairing required" > "N agent(s)" > "connecting…" > "disconnected"
  "message": null,              // or {"text": "no agent runtime configured", …}
  "runtimes": [{
    "id": "openclaw",
    "heading": null,            // "OPENCLAW" once a SECOND runtime exists
    // At most one of the next three, mirroring the original panel's if/else chain:
    "pairing": null,            // {title, command, device, blinking, …}
    "connection": null,         // {"text": "connecting…", "dotColor": …}
    "hint": null,               // {"text": "add a gateway URL in Settings → Sources → OpenClaw"}
    "agents": {"header": "AGENTS (3)", "rows": [
      {"dot": {"color": "#e09a26", "opacity": 1.0}, "emoji": "🦀",
       "name": "Sebastian", "detail": "anthropic/claude-opus-4-8",
       "trailing": "running"}
    ]},
    "cron": {"header": "CRON (4)", "summary": "2 ok · 1 running · 1 error",
             "dot": {}, "error": {"text": "backup: disk full", "color": "#e05a4f"}},
    "channels": {"header": "CHANNELS (3)", "rows": [{"name": "slack", "dot": {}}]},
    "usage": {"text": "1.2M tokens · ctx 5.0k", "color": "#5a6b60"}
  }]
}
```

**This is the one panel that is not a poll.** Everything beneath it is
[`crates/openclaw`](../crates/openclaw): WS protocol v3, an Ed25519 device
identity, and a frame→snapshot reducer. `src/openclaw.rs` runs one `Session` over
a real socket and rewrites the panel state as frames land — `hello-ok` marks it
connected, a data frame folds through the reducer, and a liveness broadcast
(`health`/`heartbeat`/`tick`) bumps freshness *without* rebuilding a section, or
the snapshot would churn several times a minute for no visible reason. The
command only reads what the socket has already published; the 2s frontend
interval decides how soon the window notices, and drives nothing.

**Which is why there is no staleness signal of any kind.** Every other panel
says when it may be stale: the polling panels carry a `status_footer`, and Hosts
warns per card (`sampler_stale`, unreachable). This one's connection line
already answers "is this current", exactly; a staleness clock beside it would
be a second, weaker answer to the same question.

**A dot needs both its colour and its opacity.** `unknown` and `disabled` are the
same muted colour — the opacity (0.4 for disabled) is the only thing separating a
channel someone switched off from one nobody has heard from. Both travel, and
`openclaw.js` applies both.

**A token counter the gateway did not report is an em dash, not a zero.** The
gateway sends each counter optionally, so `SessionUsageRollup` carries
`Option<u64>` all the way to `usage_row` and the line reads
`— tokens · ctx —` when nothing was reported (`0 tokens · ctx 0` was #184: a
figure nobody measured, in the one panel with no em dash anywhere). A session
that genuinely burned nothing still says `0`. The line itself stays either way —
`"usage": null`, which drops it, means *there is no session*, and folding the two
together would hide a live session behind the rendering for an absent one.

### Pairing

The gateway authenticates this install by an Ed25519 key it mints on first
connect and stores as **32 raw bytes** in the OS credential store, under account
`openclaw_device_key` — 32 raw bytes, deliberately **not** base64-encoded.

That encoding is not an arbitrary choice: it matched what the original macOS app wrote
to the same account, so the operator approved one device id rather than one per
app, and neither app read the other's entry as corrupt and replaced it. That app
is gone, but the format is now simply what is on disk in existing installs —
changing it re-pairs every one of them.

Until the operator approves it, every connect is rejected with `PAIRING_REQUIRED`
and the panel shows the banner — a pulsing amber dot, which kind of approval is
pending, and the **literal** line to paste:

```
openclaw devices approve req-7f31
```

It is rendered selectable in both the panel and Settings → Sources → OpenClaw, and it is
built in Rust. A frontend that assembled it from a request id would be a second
implementation of the one string whose entire value is being exactly right.

Reconnect pacing is `openclaw::Backoff`, and the two cases it keeps apart are the
point: an ordinary drop escalates 0.5s → 30s, while a pending approval waits on a
**fixed 15s** and deliberately does not touch the exponential state — a human
being slow says nothing about whether the network is healthy. **Retry now** in
Settings skips that wait, because the operator knows something the app cannot:
that they have just run the command.

### Reconnects keep the rows; a new gateway does not

The reducer outlives a session. A dropped socket is not new information about the
farm, so reconnecting keeps the agent list on screen instead of blanking it and
repainting a second later. Changing the *gateway URL* resets both the reducer and
the published sections — those rows describe a different farm, and carrying them
across would attribute one farm's agents to another.

**Applied without a restart**, and more literally than anywhere else here: the
session is raced against its wake, so saving a URL or a bearer token tears down a
live socket rather than waiting it out. A healthy socket never ends on its own,
so without that race a new gateway would apply only whenever the old one happened
to drop. The bearer token in particular cannot be swapped mid-session — it is
folded into the *signed connect payload*, so it needs a fresh handshake.

## Hosts

Hosts come from [`crates/store`](../crates/store) (`Store::open()` — one JSON
file under the platform config dir), and their bearer tokens from the OS
credential store, never from that file. Each **enabled** host gets its own poll
task, its own `AgentClient` and its own history buffers, so an unreachable host
shows its own error card while every other card stays live; cards are ordered by
name, mirroring the original coordinator's `SortDescriptor(\.name)`.

### This machine leads

The first card is the local machine, matching `HostsPanel.hosts` in the original
(`[local] + remoteHosts`). It is sampled in-process by
[`crates/localhost`](../crates/localhost) on the same 1s cadence, and its
connection dot is green after a fresh sample. If no sample completes for five
seconds, it reports sampler staleness while retaining the last measured values.
Sampling and volume enumeration run outside the shared readings lock so a slow
platform lookup cannot block the window. Its name is
the platform host name minus macOS's cosmetic `.local`, exactly as
`LocalHostMetricsService` derives it.

It is otherwise the *same* card a remote host gets — same charts, same core grid,
same volume bars — because it is built by the same `viewmodel::card::host_card`.
`LocalSnapshot::to_wire()` preserves optional readings, including pressure,
thermal state, GPU values and both rate pairs. The shared card view model renders
unmeasured values as muted em dashes and omits an unavailable thermal badge;
Machines Detail normalizes that absent badge to `—` in its Thermal field.
Measured zero remains a real value: an idle disk still reads `0.0 MB/s`.

Memory pressure on macOS is the kernel's level (`crates/mempressure`,
`kern.memorystatus_vm_pressure_level`, #544) and renders as its word; the
*percentage* has no portable source (the original collector reaches into mach
for wired and compressed page counts), so a Windows local card reads
`Pressure: —` permanently, as does the GPU on a Mac with no `IOAccelerator`
(a VM) and on Windows — a real Mac's GPU is read from IOKit by `crates/accelerator`, the
same reader the agent uses for a Mac host — and the disk and
network rates render `—` for exactly one tick at startup, before there are two
samples to diff. Unmeasured values are shown as unknown and omitted from their
history series; a sample without CPU usage is not plotted. Inventing a `0.0`
for a history buffer would draw a spike from a floor nobody measured.

"No hosts configured. Add This machine or a remote host in Settings → Sources." is therefore about *monitored* hosts
and still appears beside the local card when This machine is the only source. It counts the hosts
configured, never the cards a Machines tile's scope kept, so a tile's Full view
scoped to *This machine* does not claim there are none.

A failed poll is debounced two ticks before the card stops claiming to be
current, matching `RemoteHostMetricsService.failureThreshold`: one missed poll on
a flappy tailnet is a blip, not an outage.

**Past that, the card goes blank.** A host we can no longer contact renders its
name, a red border and one sentence dating the outage — not its last snapshot
behind a badge, which is what it did until ubu-01 went down during the
2026-08-06 GitHub outage and sat there showing four-minute-old numbers as if
they were now. Every figure on a host card is a present-tense claim; at a glance
a card *is* its figures, and the badge is the part nobody reads. This is the
em-dash rule at card scale rather than per field, and `viewmodel::card` carries
no `Connection::Stale` variant any more so it cannot come back by accident.

The loss is only on screen: `latest` and `histories` stay in state, so the
sparklines return intact the moment the host answers. What survives on the card
is *when* it went quiet, the one fact still true. The hidden readings retain
their layout space, so an outage and recovery do not move the panels below.

In tabs mode a hidden host has nothing on screen but its button, so the **tab
carries the alarm** — red and pulsing (`alert` in the `hostTabs` payload, a
verdict Rust makes rather than a state string the frontend re-reads). And either
way a reachability change fires a **banner**: `services::HostWatch`, the same
transition discipline as the statuspage watch, keyed on the same `error` field
the card renders from so a banner and a red card can never disagree — debounce
included.

**Every remote host down at once gets a second signal, on the compact
dashboard only** ([#446](https://github.com/Sassy-Dog/solador/issues/446)).
`dashboard::source_view`'s `all_remote_hosts_unreachable` — a small pure
function beside `host_rows` — pushes one amber warning onto the `hosts`
source's `warnings` when the payload's remote cards (every card but
`"id": "local"`) number at least two, all carry the same non-null `error`
`host_rows`' own `down` test reads, and none is still `connecting`. Amber,
because "is the network or VPN down" is a question, not a finding — each card
keeps its own red `Unreachable`, and the line names no vendor (Tailscale
is optional). **A host whose failure is its pairing does
not count as down** ([#448](https://github.com/Sassy-Dog/solador/issues/448)):
a certificate that is not the pinned one, or a pinned host answering plain
HTTP, means the machine *answered* (and an unpaired host refused off loopback
and Tailscale, #449, was never dialled at all), so the honest answer to the hint's question
is "yes, the network is up". The card carries `error.kind`
(`certificate-changed` / `no-tls` / `plain-http-refused` (#449), set from the
typed `AgentError`, never parsed from the sentence); `host_rows` paints those as
`Cert changed` / `No TLS` / `Not paired` instead of `Unreachable`, and `all_remote_hosts_unreachable` requires *every*
remote to be an ordinary failure — one pairing failure among them silences the
hint, since its claim that every remote is unreachable would be false. It replaces
the Machines tile's subtitle in the same fixed-height line, so it moves no geometry,
and it is recomputed from the
payload on every frame with no state kept, so it clears the instant any
remote host answers. A Machines tile's Full view carries
no such line — every card there already reads `Unreachable` on its own, which
is what this signal sits beside rather than inside.

### TOP CPU is a core count, and an old agent gets an em dash

The card's **TOP CPU** column reads `0.04 cores` / `2.2 cores`, never a
percentage ([#378](https://github.com/Sassy-Dog/solador/issues/378)). The wire
carries sysinfo's native unit — percent of *one* core — which puts `220%` in a
five-row list on a card whose header says `0%`: two numbers wearing one `%` sign
with denominators three orders of magnitude apart. Cores are the denominator the
core grid on the same card already shows.

The reading itself was also wrong on every Linux agent, and by a lot. The
agent's sampler refreshed CPU every second and processes every sixty, through
one `sysinfo::System`; on Linux — and only Linux — that makes a process's CPU a
60-second numerator over a 1-second denominator. `sqlservr` on ubu-3xdv reported
220–282% while genuinely using 3.55% of one core, which is 0.099% of that box,
which is why the header and all 36 cores read `0%` at the same time. The fix is
structural (the process refresh has a `System` of its own), not a correction
constant, and it lives in the agent — see [`agent/README.md`](../agent/README.md).

So a cockpit talking to an agent that has not been redeployed still receives the
inflated figure, and **renders `—`**. The signal is the absent `cpuCores` key,
not a version string: an agent that cannot report a core count does not send
one, `wire::Process::cpu_cores` decodes to `None`, and `viewmodel::card` paints
the em dash. Deriving `cpuPercent / 100` for those rows would relabel the exact
number the field exists to stop showing, and asking `/v1/health` for a version
would be a second request answering a question the missing key already answers.
The row keeps its name and its place in the ranking — the inflation is a shared
denominator, identical for every row in one payload, so it scales the list
without reordering it. Only the value is withheld, because only the value is
unknown. TOP RAM is unaffected throughout.

### A succeeding poll is not proof the data is current

The card's four states — connecting, live, stale, failed — are facts about
*this* side's polling, and there is one way for all four to be wrong at once.
The agent answers `/v1/snapshot` from a sampler running on its own clock, so a
sampler that has stopped (or has not yet produced its first sample, where
`empty_snapshot()` supplies zeros) is served as a perfectly successful 200. Every
poll succeeds, the dot stays green, and the numbers are frozen — the failure mode
[#182](https://github.com/Sassy-Dog/solador/issues/182) is named after.

The agent already publishes the answer and nothing consumed it: `/v1/health`
carries `samplerStale` and `sampleAgeSeconds`. So each host with a token is
**also polled for health, every 10s**, alongside its 1s snapshot poll
(`health_loop` in `src/main.rs`), and `samplerStale: true` renders the stale
badge — red, real data, unmissable. This is the **one** case that keeps its
numbers behind a badge, and it earns that: the host is answering, so the figures
are what it is genuinely serving. A host we cannot *reach* blanks instead (see
below). What differs is the message and the clock:

- The message names the **agent**, not the link
  (`viewmodel::card::SAMPLER_STALLED_MESSAGE`). A stalled sampler wants the agent
  restarted; an unreachable host wants the tailnet checked. Sharing one "not
  current" phrasing would send an operator to the wrong layer.
- The age is the **agent's** `sampleAgeSeconds`, not this side's elapsed. Our
  last successful request is about a second old however long the sampler has
  been dead, so a coordinator-side age is precisely the number that makes frozen
  data read as current.

Three rules make this a diagnostic rather than a second failure mode:

- **A failed health poll changes nothing.** It publishes no error, does not
  touch the failure streak, and cannot redden a card whose snapshots are
  arriving. A probe nobody asked for must not gain the power to fail the host it
  was added to describe — the `Err` arm of `record_health` is deliberately not
  written.
- **Withheld is not reset.** A sampler known to be stalled keeps its badge
  through a health poll that fails: a request we could not make is not evidence
  of recovery, and putting the green dot back over frozen numbers is the whole
  defect. Recovery arrives as a health poll that lands saying `samplerStale:
  false`.
- **Unknown is not healthy.** `None` — no health poll yet, or an agent older
  than [#35](https://github.com/Sassy-Dog/solador/issues/35) that never sends
  the field — leaves the card exactly as the snapshot poll found it, and a
  stalled agent that reports no age gets `last update unknown` rather than a
  fabricated `0s`.

When the link *is* down, the transport failure wins the badge: it is both the
more proximate cause and the fresher fact (`samplerStale` is by then up to a
health cadence old), and naming the sampler would send someone to restart a
daemon they cannot reach.

The original macOS app carried the same gap and was deliberately left alone rather than
fixed twice: it decoded `samplerStale`/`sampleAgeSeconds` and used them only for
the Settings → Test result line, so its cards also showed a stalled agent as
live. The gap is now this app's alone to close.

## Settings

The **Settings** icon opens an in-app view with one list down its side and the
chosen page beside it. The list never goes away and marks the open page. Under
**Tiles** it has a page for every tile, then for every type that has a source but
no tile (see [Dashboard tiles](#dashboard-tiles)). Under **Sources** it has **Add source**, **All sources** and every configured source,
grouped as All sources groups them, with a dot on each one that needs attention
(the dot's label is that source's status). Under **App** it has **Refresh rates**
(how often each source is read, `app/ui/refresh-rates.js`), **Window** (the window size readout and the layout
breakpoints), **Privacy** (crash reporting) and **About**. The entries, their
order and every word are `settings::nav_section`'s (`nav` in the payload); a page
is one id: `tile:` plus a tile's id, `tile-type:` plus a source type, or `source:`
plus a row's id.

**Search** sits above the list and stays there while the list scrolls. It finds a
page or a setting by its name, its section, its page or another word for it
("cadence" and "poll" find the refresh rates), shows the results in the list's
place with where each one is, and opens the page at the control, opening
**Advanced options** first when it is in there. Enter opens the first result, the
arrows move through them, and Escape clears the search before it leaves Settings.
What every tile of a type shares is listed once. A part of a source that is off is
found by its fields' names and leads to its tick. It is not an edit: leaving never
asks about it. `app/src-tauri/src/search.rs` builds the index from the payloads the
pages are painted from, so a setting added there is found without another edit; it
holds names only, never a saved value. An API key part's tick is "a key is stored",
so which of its fields are listed follows that, as the page itself does.
`app/ui/settings-search.js` matches and paints. Every control carries its key as
`data-setting`, and a spec fails on one that is missing from the index or the other
way round, on every page of the two sample settings, one of which has every source
added. Not searched: repos, container rules, volumes and one machine's own
limits, which are data and not settings by name.

At 800px and below the list and the page take turns: the gear opens the list,
choosing an entry shows its page, and **← Settings** goes back with anything
typed still there. **Escape** leaves Settings as **Done** does, asking first when
something is unsaved, and on that question it keeps the edit, and on a source page's turn-off or removal
question it answers no; the repo search and
the settings search take Escape first, to clear themselves. Leaving returns the overview to the scroll
position it had.

Sources holds machine, GitHub account,
Azure Cost, Usage, Service Health and OpenClaw configuration. A GitHub token is
an account's, org selection lives on each account, and every tracked repo sits
on the page of the account that fetches it (with an Unattributed section for
repos no account claims).
Every label, help string and result line it paints comes from
`src-tauri/src/settings.rs`, exactly as the cards' do from `crates/viewmodel`.

**In-app view, not a second window.** A second window means the frontend calls
`WebviewWindow`, which means granting the webview
`core:webview:allow-create-webview-window` (or `core:default`) —
widening the one seam in this app with no automated coverage
([#123](https://github.com/Sassy-Dog/solador/issues/123)), for a surface that
needs no platform capability at all. Every command below is *app-defined*, which
Tauri's ACL permits without a grant, so none of them appears in
`capabilities/default.json` — see [The one granted
capability](#the-one-granted-capability) for the single entry that does.

| Command | What it does |
|---|---|
| `settings_view` | the whole surface, including a `stored: bool` per credential |
| `actions_billing_save_alerts` | the Actions billing tile's **Billing alerts** from its page (#770): `alerts` is `{spikeMultiple, spikeFloorMinutes, selfHostedRepos}` (the list as comma-separated text), saved whole on the change. Validation (`store::actions_billing_alerts`) **refuses, never clamps**, one sentence each (a multiple not above 1; a floor that is not a whole number of at least 1 minute; an empty repo name; a name containing `/`, since the report gives the bare repo name) and writes nothing; duplicates fold. Answers with the re-rendered dashboard, so the tile is re-flagged without a poll |
| `machine_save_alerts` | shared CPU/RAM warning and critical limits (`hostId: null`), or one machine's override (`local` or a configured host UUID), from the Machines tile's page. Null `thresholds` resets shared defaults or removes that machine's override. Validation (`store::machine_alerts`) and save failures preserve the previous effective values and reject with the sentence; success answers with the re-rendered dashboard |
| `panel_interval_save` | one source's refresh rate, by its `panel_intervals` key, from Settings → **Refresh rates**. **Refused, not clamped**: a value under the panel's floor writes nothing and rejects with `IntervalRejection::user_message` — which names the panel, the floor, why that floor exists and what was asked for. Storing the floor instead would leave an operator looking at a number they did not choose. The argument is the **typed text** (`text`), read by `store::settings::parse_interval` on the ladder `interval_label` prints (`90 seconds`, `15 minutes`, `4 hours`, `1 hour`, or `90s`, `15m`, `4h`, case-insensitive): text that is not a duration (empty, a fraction, a negative, a bare number, an unknown unit) is refused with `IntervalRejection::Unreadable`, whose sentence names the accepted forms. The count is read with saturating arithmetic into a `u64`, so a value over the largest storable cadence (`u32::MAX` seconds) is refused through `IntervalRejection::AboveCeiling`, in Rust's words and not serde's ([#649](https://github.com/Sassy-Dog/solador/issues/649), [#860](https://github.com/Sassy-Dog/solador/issues/860)). `panel_interval_save_in` keeps the seconds-based core, so the floor check is unchanged. Saves when the field is left; success wakes that panel's loop and answers with the re-rendered dashboard |
| `panel_interval_clear` | forget one panel's override, restoring *never configured* — which is not the same as setting it to today's default: the first follows the constant if it moves, the second pins the panel to today's number |
| `settings_save_source` | everything a source's steps or its page chose, in one call at Finish or **Save changes** (a thin command over `store::source_save::save_source_intending`, which owns the source table, the refusals and their order, the writes and the rollback (`save_source_removing`, `save_source_with` and `save_source` wrap it with no intents); the shell hands it the plan opt-in, the dashboard rules and the wakes): `kind`, the `row` (a GitHub account's id, absent for an account Finish creates and for every source with one configuration), the `parts` still ticked (an empty list is Remove source), the key if one was typed, `inputs` (the non-secret values typed on the parts, by input id, such as Neon's `orgId`; omitted for a source with none), `addTile`, and `forgetKey` and `reuseUrl` (OpenClaw's intents, never the token: forget the stored bearer token, and the gateway address the stored token may be sent to; each omitted unless chosen, and `store::source_save::save_source_intending` refuses a changed address that would keep a stored token without `reuseUrl` naming it, before any write), and `removeTiles` (the ids of the tiles the operator agreed to remove with the source, omitted when none is offered; `store::source_save::save_source_intending` refuses any id that is not a tile this very save leaves with no source, before the first write). Answers `{status, settings, saved}`. `saved: false` keeps the steps open: every refusal comes before the first write and changes nothing, and only an I/O failure can follow a write, when the flags, the inputs and the tile go back, a key or plan already written stays, and Finish is safe to repeat. The key goes to the credential store, and the argument is never logged |
| `settings_set_crash_reporting` | the crash-reporting opt-in, off by default. Saves on the spot rather than under Apply — consent is not a draft. **Off applies before the save and regardless of whether it succeeded**; on is recorded only if it persisted, and still needs a relaunch to do anything ([`crashreport`](../crates/crashreport)) |
| `open_about_link` | one of the About page's three links, by **index** (#870): `index` is a position in the `about.links` list `settings::about_tab` renders from `settings::ABOUT_LINKS`, and `settings::open_about_link` resolves it against that same list, so the webview never supplies a URL. An index outside the list opens nothing and answers with a Rust sentence; so does an opener that fails. The opener is called from Rust (`OpenerExt`), which the ACL does not see, so `capabilities/default.json` is unchanged |
| `settings_set_show_window_size` | Window → **Show the window size**, off by default. Saves on the spot, like the crash toggle: it changes only what is painted. The readout rides two payloads, `settings_view` (`general.windowSize.readout`) and `dashboard_view` (`windowSize`), both from `settings::window_size_readout`: `{label}` when on, `null` when off. The page measures the numbers itself: the window's `innerWidth × innerHeight` in CSS px, what the `@media` rules compare against (the overview's container queries and the `width` sent to Rust's layout are that less the body's padding on both sides, `--page-gap`, and less a classic scrollbar's width where one shows). It paints them in a click-through pill next to the top-right controls in the active top bar, so it never shifts the bar or tiles |
| `window_fit_height` | **Fit window to tiles** (`auto: false`) and Autosize (`auto: true`): the page's measured content and viewport heights. Answers whether it fitted; an automatic fit answers `false`, and does nothing, with Autosize off, in full screen or while minimized |
| `window_set_autosize` | **Autosize** in the menu beside Fit window to tiles, off by default. Saves on the spot; a save that fails changes nothing and says why |
| `dashboard_minimize` | the arrow on a tile (`item: null`) or on one box in it (`item` is the box's `minimizeKey` from `dashboard_view`): `minimized` on or off, saved on the spot and answered with the re-rendered dashboard. A save that fails changes nothing and says why |
| `settings_set_layout_breakpoints` | Window → **Layout Breakpoints** (`compactMaxPx` / `wideMinPx`, defaulting to `800` and `1360` px). Validates both cutoffs (`480..=2800` px, at least `100` px apart) via `store::LayoutBreakpoints::validate`, refuses invalid edits cleanly, and persists to `settings.layout_breakpoints`. Drives the three per-breakpoint tile width tiers (`compact`, `standard`, `wide`) and GitHub Repos' 2→3 column transition |
| `settings_set_account_org` | one org typed into **Organization** on the account's page, or offered there (discovered from the repos its token can read) and watched with a click, or a watched org dropped with its **Unwatch** (`selected: false`). Saved on the spot, like the crash toggle; a new account's steps take the whole list at once (the `orgs` input). An org the token cannot list is never offered back, so an unwatched one is typed in again. An org another account already watches is **refused at this gate** (`settings::validated_org`), visibly, rather than tie-broken at poll time; the last deselect leaves the deliberate "watch nothing", never a fall back to never-configured. Wakes the GitHub loop on a save (check or uncheck); a refusal changes nothing and wakes nothing — the selection is what the runners half of the pass polls |
| `settings_add_host` / `settings_remove_host` / `settings_set_host_enabled` | hosts CRUD; add is **async** and files the token, then probes the saved host with the Test button's `/v1/health` read and ends its status with that line (#856: `Added {name}. ✓ …` / `✗ …`; the row is kept whatever the probe finds, and nothing is probed when no token is stored); remove deletes it — and is called only from the host editor's **Remove** confirm (#819), never on the first click. Add takes an optional `tlsFingerprint` — the one the operator **trusted** — validated through `crates/certpin` and stored as `Host.tls_fingerprint` (absent ⇒ plain HTTP) |
| `settings_set_local_enabled` | **Monitor this source** on an added This machine's page (#873): `enabled`. Sets `local_monitoring_enabled` and keeps `local_source_paused` its opposite (`Settings::set_local_monitoring`), saves at once with `Saved.`, and wakes the containers loop so `docker ps` stops or starts now; the 1s local sampler re-reads the flag every tick. On a store where This machine is not added it answers `Skipped — This machine isn't added.`, writes nothing and wakes nothing |
| `settings_probe_host_certificate` | pairing step one (#448): the certificate an address presents, fetched **without trusting it** → `{status: "tls" \| "no-tls" \| "failed", fingerprint, message}`. One unauthenticated request; nothing stored, no token sent |
| `settings_save_host` | **async**; edit a host's name / address / port and, on request, replace its token, then probe the saved host as Add does: the status is `Saved.` plus the Test line (#856), and a refused save probes nothing. An optional `tlsFingerprint` **replaces the pin** (Re-pair); absent leaves it exactly as it is, so a rename can never touch it |
| `settings_test_host` | **async**; one `/v1/health` probe of the *stored* host (so a token typed but not yet saved is not tried; Save changes probes it after saving) → the original result line, through the pinned client for a paired host. The answer also carries `certificateChanged`, which is what offers **Re-pair** the moment Test finds it |
| `settings_check_source` | the **Check** button on a source's page (#872): `kind` only. Wakes the loops that read it (`wake_source_loops`, plus `plan_usage_wake` after clearing only Antigravity's wait when checking `antigravity`), waits up to 15 s for the pass it forced to finish, and answers `{status, settings, check}`: the refreshed payload, and `check` = `{kind, summary, pending, parts: [{id, title, line}]}` with each part that is **on** and its Rust-worded line (`settings::check_reply`). A wait that ran out says "still reading" and never an OK. Writes nothing, wakes no Services pass, and never forces Claude or Codex's plan reads. A `kind` that reads no vendor answers a `status` and no `check` |
| `settings_set_account_enabled` | one account in or out of the GitHub pass, without deleting it or its token |
| `settings_add_repo` / `settings_remove_repo` / `settings_set_repo_enabled` / `settings_set_repo_workflows` | the tracked-repo portfolio. Add takes an optional `accountId` — the per-account "add by name" path, where the attribution is the operator's own answer. Without one it **attributes the repo to an account only when the store holds exactly one** (`settings::new_repo`) — with two or more there is no correct default, so it lands unattributed and the row's picker asks |
| `settings_discover_repos` | the discovery probe: everything one account's token can see (`GET /user/repos`, Link-paged to a 5,000-repo backstop whose cut is **reported**, never silent), kept in `App::discovered` for the search and summarised as `{id, total, totalLabel, truncatedNote, orgs, reason}` — the orgs **derived** from that result. Derived, not fetched: `GET /user/orgs` answers a fine-grained PAT with `200` and an empty list, and fine-grained PATs are the only kind this app asks for. Ephemeral like the Services probe: nothing persists; a failure returns the worded finding as `reason` |
| `settings_search_repos` | the repos screen's search over the list the walk cached for one account (`id`, `query`): every repo whose `owner/name` contains the query, ignoring case (`github::discovery::search`), plus this account's tracked repos the grant does not cover, this account's first and then by name, at most 50 → `{id, query, results, countLabel, moreLabel, addByName}`. Each result carries `tracked`, `trackedBy`, `granted`, `archived`, `untrackPrompt` and the match's char offsets. Before the walk has cached a list (or after it failed) the answer is `pending: true` with no results, though a full `owner/name` is still offered by name |
| `settings_set_repo_tracked` | one search checkbox: track or untrack a repo for one account (`settings::tracked_change` — add, adopt an unattributed repo by explicit click, remove, refuse another account's with the owner named, or a harmless no-op). The untrack consequence (configured watched workflows are lost) rides the search answer as `untrackPrompt`, and the frontend two-steps on it like the account delete |
| `settings_set_repos_account` | **Fetch all with…**: puts every repo the unattributed page lists (no account, or a removed one) on `accountId`, under one store lock, with one save and one wake, so a failure leaves nothing half-moved (a failed save puts every repo back). Rust decides which repos (`settings::rehome_unattributed`), never the page's list; an unknown account and an empty list are each refused in Rust's words and change nothing; the status says how many moved (`Moved 2 repos to <account>.`) |
| `settings_set_repo_account` | that picker, and the search row's **Fetch with this account**: which account fetches this repo. `accountId: null` is the unattributed state, which is a legitimate answer rather than a cleared field; an id no account carries is refused, because a stale id on screen is indistinguishable from a deliberate *Unattributed* |
| `settings_openclaw_retry` | reconnect now, instead of waiting out the pairing backoff |
| `settings_probe_status_vendor` | step one of [adding a status page](#the-services-tab): one GET of `{base}/api/v2/summary.json` → its components, **or** the finding that stopped it. Deliberately not a `Result` — a failed probe found something, and the finding is the product |
| `settings_save_status_vendor` / `settings_set_status_vendor_enabled` / `settings_remove_status_vendor` | step two, and the list it lands in. Given an `id`, it changes that stored page's component and name in place (keeping its `id`, `enabled` flag and address), and refuses an unknown `id` before writing. `settings_remove_status_vendor` is called only from the row's **Remove** confirm (#819) |

**Every mutation wakes exactly the loop its data feeds, and no other.** A wake
spends a whole poll pass, so nudging the GitHub loop after a Neon save would burn
a portfolio fetch on a credential it has no use for.

| Edit | Wakes |
|---|---|
| the portfolio, an account (saved, enabled, removed), an org checked or unchecked | the GitHub loop ([Repos + Runners](#the-repos-and-runners-commands)) |
| an account (saved, enabled, removed), a status page saved, toggled or removed, and a resume from sleep | the Services loop (`wake_services`): the watched set is derived from those, and the pass no longer rides the GitHub loop. An account edit wakes both |
| saving Neon, Sentry or Vercel (the key, the org, team or slug, and for Sentry the part flags; Remove source too) | the usage loop, *forcing* its provider half onto that pass; saving Sentry also wakes the Crons loop. Every save also wakes the Services loop, because `services::active_vendors` derives the Neon, Vercel and Azure vendors from those |
| adding or removing This machine, and the **Monitor this source** toggle on its page (`settings_set_local_enabled`) | the containers loop (`SourceWake::Containers`, or `containers_wake` from the toggle), so `docker ps` starts or stops now. The 1s local sampler needs no wake: it re-reads `local_monitoring_enabled` every tick |
| saving Azure Cost (the export location and the budget; Remove source too) | the Azure loop (`SourceWake::Azure` notifies `azure_wake`), so a new or corrected export is read now rather than at the next four-hour pass |
| saving Actions billing (the billing token and the organization; Remove source too) | the Actions billing loop *and* the metered providers (`SourceWake::ActionsBillingAndUsageProviders` notifies `actions_billing_wake` and forces the usage loop's provider half), so a newly saved token or organization is read now rather than at the next hourly pass. The same token and organization are GitHub Copilot's organization half's, which the metered loop reads, so removing them also drops that figure on the same frame (`SpendFigure::CopilotOrg`) |
| saving GitHub Copilot (the organization flag, the two personal parts' flags, the personal token and the username; Remove source too) | the usage loop, forcing its provider half (`SourceWake::UsageProviders`), because both Copilot halves ride the metered providers' pass (and the Personal part's seat reading, `copilot-plan`, rides the same pass as Billed to you's, on the same token). A personal part unticked is gone from the card on the same frame (its flag is read at render time), its reading and any answer for it still in flight are dropped at Finish (each personal reading has its own generation), and the woken pass no longer asks for it. Neither half has a loop of its own, and the organization part never wakes the Actions billing loop: it reads that token and writes nothing |
| **Check** on a source's page (`settings_check_source`) | the same loops saving that source wakes (`wake_source_loops`), forced past their cadence, and **not** the Services loop or Claude/Codex's plan reads (checking Google Antigravity clears only Antigravity's wait and wakes the plan loop). It waits for the pass to finish (`ReadPass`) and answers each part that is on; with nothing on it wakes nothing |
| saving any source | the Services loop (`wake_services`): any part of a source can add or remove a watched vendor, so the pass does not wait for its cadence |
| a plan opt-in changed by a save | the plan loop, after forgetting that one provider's reading (and un-parking it). Only a provider that is on and due is read |
| a refresh rate — set or cleared | that one panel's loop, and no other (`wake_panel`, which dispatches on the pure `wake_target`, a test pinning each cadence's loop). The save also refreshes the staleness windows cached in panel state (GitHub, Claude rollups, Services) from the store (`sync_cadences`) before the re-render, so a shortened cadence does not leave the previous pass's window on screen; Containers (2.5 cycles, never under 30s, [#633](https://github.com/Sassy-Dog/solador/issues/633)), Azure Cost (cadence + 1h) and the plan limits (twice the cadence) read their cadence at render time and need no such step; Sentry Crons and the metered Usage providers read theirs at render time too, each its own, and their window is 1.5 cycles of it, so the save moves it in the same response ([#635](https://github.com/Sassy-Dog/solador/issues/635)). The loops re-read the store each pass, so the change would apply anyway — on the *old* cadence's schedule, which on the Azure row is four hours away. The usage wake is not forced onto its provider half: that loop recomputes whether a provider pass is due from the cadence it just re-read, so the new rhythm applies without spending three vendor requests |
| saving OpenClaw (the gateway URL and the optional bearer token; Remove source too), **Retry now** | the OpenClaw session (`SourceWake::OpenClaw` notifies `openclaw_wake`) — cutting short the *session*, not a sleep |
| the Sentry quota, the Azure budget, the two Neon rates | nothing of their own — all four are read at render time. They are saved with their source, which wakes that source's loops as above |
| a container group rule (`container_rule_*`, from a Containers tile's page) | nothing — the rules are read at render time too, by `containers` |
| a host added / removed / disabled | nothing; `reload_hosts` reconciles poll **tasks** instead |

#### Waking up with the machine

**A resume is the one caller allowed to wake every loop at once**, and it is not
a mutation. Closing a laptop suspends every poll task, so the slow loops —
GitHub, usage, Sentry Crons, Azure (4h), Actions billing, containers, OpenClaw, the plan limits, the hosts' plan limits — otherwise resume on their
own schedule and the cockpit paints last night's data for up to a full interval
after the lid opens. The plan loop's wake reads only a provider that is on and
due by the wall clock, so a short nap spends no request. The usage wake forces
both of its halves, the Claude log walk and the metered providers: each
otherwise runs only when its own cadence has elapsed by `Instant`, which may not
count the sleep ([#635](https://github.com/Sassy-Dog/solador/issues/635)). Containers is in that list as of
[#301](https://github.com/Sassy-Dog/solador/issues/301): a 10s tick was too
short to be worth waking, but its cadence is a setting now, and one stretched to
ten minutes has exactly this problem. Sentry Crons joined it in
[#635](https://github.com/Sassy-Dog/solador/issues/635): its staleness window became 1.5
cycles, so at a short cadence a nap of more than half a cycle would read stale on a healthy
loop until the late poll landed; the wake costs one Sentry request, and none while no token
is saved. The rule above holds for *edits* because an edit changes
one source; a resume is every source at once becoming untrustworthy, so
`resume_loop` ([`src/resume.rs`](src-tauri/src/resume.rs)) fires the lot.

It notices by watching two clocks rather than by asking the OS: it samples
`Instant` and `SystemTime` every **2s**, and calls it a resume when the wall
clock has run ≥ 20s further than the monotonic one. That is chosen over
`NSWorkspace.didWakeNotification` for being correct whichever way macOS's
monotonic clock behaves — if it excludes sleep the gap appears and the loops are
nudged; if it includes sleep their own deadlines have already passed and tokio
fires them unaided, the clocks agree, and this stays quiet. It also needs no
platform code, so Windows gets it for free. A wall clock corrected forward by
NTP reads as a resume too; the cost of that is one extra poll of each source,
which is the harmless direction to be wrong in.

The 1s host loops and the 10s health poll need nothing — they self-heal within
a tick, and `poll_loop` is spawned without an `Arc<App>` to be woken through
anyway. But the
host **watch** is re-seeded first (`HostWatch::reset`): the tailnet takes a few
seconds to come back, so without it every lid-open would banner an
"unreachable" and then a "back online" for every host. `StatusWatch` is
deliberately *not* reset — a vendor that changed state overnight is a transition
worth hearing about, and one that broke and recovered while we slept compares
equal and stays quiet on its own.

Every mutation returns `{status, settings}`, and the frontend re-renders saved
state from the returned `settings`. (The machine-alert limits and hidden volumes
are not Settings mutations any more: they answer with the re-rendered dashboard,
like the runner group labels.)

**The rules editor writes one field per call, and that is the whole of its
concurrency story.** (It is on a Containers tile's page, #613; the
commands are `container_rule_add` / `container_rule_set` / `container_rule_move` /
`container_rule_remove` and answer with the dashboard view.) the original builds a `Binding` per `WritableKeyPath` that
re-reads the persisted list on *every* access, precisely so editing a rule's
label cannot clobber the pattern someone changed a moment earlier. The port is
`container_rule_set(index, field, value)`: the frontend sends the field
that changed and nothing else, and Rust does the read-modify-write of the whole
list under the store's lock. A whole-row command would have been a client-side
snapshot of four fields, which is the bug that shape exists to avoid. Rows are
addressed by **index** because the persisted model has no id and order *is* the
engine's contract (first match wins); an index that no longer names a rule is a
rejected edit — `Skipped — unknown rule.` — never a misdirected one. A move
(`container_rule_move(index, up)`) is the same read-modify-write: it swaps two
neighbours, so both rows' indexes change, and refuses at an end with `Skipped —
rule N is already first.` / `… already last.`. A save that fails puts the previous list back.

Two rules of the editor are Rust's, not the field's: the group label and the
expected count exist **only for a Collapse rule** (`collapseOnly` in the
payload — Hide renders no row and Expect's row is the entity's own name), and an
expected count that is **blank** clears the expectation, and one that is
non-blank but not a positive whole number (`abc`, `-1`, `0`, `3.5`) is
**refused**, the rule left unchanged, with a sentence naming the rule and what
is accepted (`apply_rule_edit` returns it; the section shows it beside itself,
and the input keeps the text that was typed). Neither ever becomes `0`: an
expectation of zero is no expectation, and `×0/0` would be a figure nobody
typed. (Before #832 a typo was saved as "no expectation" without a word.)

**Secrets never travel back.** A credential goes frontend → `store::SecretKey` →
OS credential store and stops there; what `settings_view` carries is one boolean
per credential, which is all the "stored" badge needs. Nothing in the payload,
the store file, or a log line can carry a value.

**Applied without a restart.** Adding, removing or disabling a host rebuilds the
poll set in place: tasks are *reconciled*, not torn down, so every host that did
not change keeps its own task — and therefore its sparkline history, its failure
streak and its last-success time.

Two things worth knowing about this surface:

- **No Apply-gated General preference is left to consume (#647).** The shared Refresh
  Interval that used to be the first is gone
  ([#615](https://github.com/Sassy-Dog/solador/issues/615)): it drove two
  unrelated loops (`github_loop`, with the Services pass inside it, and
  `usage_loop`'s Claude rollups), so it split into three cadences, one per
  source — GitHub (shared by Repos and Runners),
  Services, Claude rollups — with a 30s floor and a 60s default, and any
  non-default value a store had chosen carried into all three on load (see
  *Applied without a restart* above and **Where things are today**). The
  host poll loop is not on any of them: the host loop stays at 1s
  because one history sample is one fixed time slice
  (`PX_PER_SAMPLE`), so that cadence is part of the charts' time axis rather
  than a preference, and Neon, Sentry and the Azure export publish on the order
  of hours or days, so each keeps a cadence of its own. Those per-panel cadences
  — containers, GitHub, Services, the Claude rollups, the metered providers,
  Azure cost, Actions billing, Sentry crons and the Claude and Codex plan limits — are the
  store's `panel_intervals`, each clamped to a floor stated beside the source it
  protects ([#300](https://github.com/Sassy-Dog/solador/issues/300)) and re-read
  by its loop every pass ([#301](https://github.com/Sassy-Dog/solador/issues/301)),
  so a change applies on the next tick. All nine are edited on Settings →
  **Refresh rates**, one field each (they were on the page of the tile(s) each feeds,
  [#614](https://github.com/Sassy-Dog/solador/issues/614)). Each
  names the tiles it applies to when there is more than one type, saves when the field
  is left (`panel_interval_save` / `panel_interval_clear`, which wake the one loop each)
  and shows its floor and *why that floor exists* before anybody trips over it,
  because a limit an operator only meets by being refused is indistinguishable
  from the control being broken. A row nothing feeds says so. There is still no
  control for the 1 Hz host poll, the 10s agent-health poll or the once-a-minute
  read of each host's plan limits: none has a
  `PanelInterval` to name it, deliberately. Since #647 the **core row span**, **row spacing**,
  **host overflow mode**, the Runners / Detail Table-or-List choices and a
  Repos tile's Cards-or-Sections **Layout** are per-tile fields (`coreRowSpan`,
  `rowGapPx`, `hostOverflow`, `detailView`, `runnerFullView`, `repoLayout`, `minimizedOwners` on
  the overview's tile), edited on that tile's page
  and validated per tile by `dashboard_save`. The range-bounded two
  (`coreRowSpan`, `rowGapPx`) are described by `crates/store`'s
  `TileRangeField::spec()`, which maps each key to its range and default: the
  `CORE_ROW_SPAN_RANGE` / `DEFAULT_CORE_ROW_SPAN` and `ROW_GAP_PX_RANGE` /
  `DEFAULT_ROW_GAP_PX` constants in `settings.rs`. Other code reads those
  constants directly too, among them `validate_view_settings`, the settings page's
  field limits (`page_sections()`) and `DashboardTile::new`. Each field's
  deserialiser and serde default read `spec()`, so a hand-edited `store.json`
  clamps on read: `null` reads the default, a value serde reads as a `u8` is
  clamped into the range, and anything else (300, -1, 3.5, `4.0`, `1e0`,
  `"2"`) fails the store's parse (`StoreError::Parse`).
  `RANGE_BOUNDED_TILE_FIELDS` lists the same fields for the strict
  `DashboardLayout::from_ipc_value`, which `dashboard_save` reads through (via
  `layout_from_ipc`, where the shell only words the refusal); a field missing
  from that list is not refused over IPC, and the store's probe test fails on
  it. `validate_view_settings` still checks the typed tile (its ranges and the
  Machines-only rule). The old global values (rows in Settings,
  the Layout tab's first breakpoint and `detailViews`) are read once at load
  by `StoreData::carry_view_settings_onto_tiles`, copied onto
  the tiles they applied to, and dropped by the next save; nothing writes them.
  The core row span reaches the host cards through `align_core_ladders` (from
  the open Machines tile's own `HostLook`), and the row gap rides the tile in
  `dashboard_view` as `rowGapPx`; `app/ui/app.js` paints it as `--row-gap`.
- **About's version is the git-derived CalVer, and `—` when there is not one.**
  `settings::VERSION` is `option_env!("SOLADOR_MARKETING_VERSION")`, published by
  `app/src-tauri/build.rs` — two lines calling `crates/buildversion`, which
  shells out to `scripts/get-version-info.sh`, the CalVer algorithm's single
  owner, per `docs/VERSIONING.md`. (That helper is shared with `agent/build.rs`
  since #390; since #490 the agent has an **own** number — `agent-vYYYY.M.N` —
  through the helper's second entry point, which never reads `MARKETING_VERSION`.)
  It publishes
  **nothing** where it cannot derive one honestly (a shallow clone, a tree with
  no git), and About renders `Version —` there rather than a plausible-looking
  number. It used to be `env!("CARGO_PKG_VERSION")`, i.e. `Cargo.toml`'s
  unpublished `0.1.0`, which after #309 was also the Sentry release name on every
  crash report — a number that has never been a release, shown with exactly the
  confidence of one that had.

  The About **links** open from Rust (#870). Each URL still renders as selectable
  text, never as an anchor, so the webview cannot navigate away from the app.
  The link's button sends only its **index** to the app-defined command
  `open_about_link`; Rust resolves that index against `settings::ABOUT_LINKS`
  and opens the URL through `OpenerExt`. The opener scope granted below still
  does not reach these URLs and was not widened: see the About bullet under
  [The one granted capability](#the-one-granted-capability).

### The Accounts tab

One vendor credential per **account** — a label, a token, an enabled flag,
the repos it fetches and the runner organizations it watches — the whole
GitHub surface, one page per account. The GitHub and Portfolio
tabs both retired into it: a token is an account's, and a repo row sits on
the page of the account whose token reads it.

**An account is added through steps** (Settings → Sources → Add source → GitHub), saved together at Finish by
`settings_save_source` (see [Settings and sources](#settings-and-sources)), **and is one page after that**. Its name and token have
their own **Save changes** near the top, and a token being typed is sent by that button alone. The rest of the page is per repo or
per organization, and each press there saves at once, leaving a typed name or token in place: the **Monitor this source** toggle,
the repos it fetches, **Fetch with this account** on a search row another account fetches, the organizations it found offered to
**Watch**, an **Unwatch** beside each one it watches, and an **Organization** box with its own **Watch** for one the token cannot
list (`#account-org`; one name at a time, any casing of a watched one counting as watched; a refused one stays typed, with the reason under it). **Remove source** is at the foot.

**Watched repos** are listed under one heading per owner (`repoGroups`, the
Repos tile's grouping, `owner · count`), each row with a **Polled** checkbox (`accounts.pollLabel`, its
caption and accessible name; unticked, the repo stays listed but is skipped) and
its Configure…. A Configure the operator opened stays open across the saves made
inside it and across other rows' saves (`S.openRepos`, keyed by repo slug and
cleared when the operator leaves the page; each save prunes it to the repos the
payload still lists, so a deleted or untracked repo comes back closed, and the
account picker drops its own repo's entry, because a re-homed repo is still
listed and the prune cannot see it leave).
Below
them, **Add a repo** is one search box. Opening the account starts the
`settings_discover_repos` walk **once** — the box is disabled and says it is
reading until the walk answers, then shows the walk's count ("This token can
read 908 repos"), its truncation, or its worded `reason`. The list stays in
Rust (`App::discovered`); each keystroke asks `settings_search_repos`, and only
the newest reply paints, and only while the box still says what it asked, so a
slow reply for `cl` never lands on top of `claims`. Results are checkbox rows,
checkbox-first so every slug left-aligns, the match in bold: this account's
repos **checked** and marked *watching* (state read from the live view, never
the answer snapshot); another account's disabled with that account named and a
**Fetch with this account** button (`fetchHereLabel`) that sends
`settings_set_repo_account` with this account's id, and, because the answer is a
snapshot, reads "fetched by" only while the live view does not already list the
repo here, so the row repaints as *watching* with an enabled box the moment the
move saves;
`archived`; by-name repos kept visible as "not in this token's grants"; and an
untrack two-step exactly when unticking would forget configured watched
workflows. Under them, how many matched ("5 of 908 match"), how many more past
the 50 shown, and — for a full `owner/name` the list does not hold — **Add
`owner/name` by name**, for a public repo the operator would rather not grant.
That offer stands even when the walk failed. The arrow keys move a highlight
through the rows, Enter ticks the highlighted one, and Escape clears the box.
A query is not an edit: it raises no unsaved prompt, and a tick keeps it and
its results across the re-render. The orgs the walk derived that the account
does not watch yet are offered in its **Runner organizations** block, and each
org it does watch carries an **Unwatch** (`orgRemoveButtonLabel`, class
`org-unwatch`) that sends `settings_set_account_org` with `selected: false`.
Repos no account claims render in an **Unattributed** section (also the page
behind "Repositories needing an account") with the Fetched-by picker per repo
and, above them, **Fetch all with…**: a picker that starts on Rust's placeholder
(`fetchAllOptions`, no account preselected even when only one exists) and a
button that stays off until an account is picked, which sends one
`settings_set_repos_account`. When the list is empty the page says so
(`unattributedEmptyLabel`).

After each of these three actions focus lands somewhere deliberate rather than
on `body` (`focusAfter` / `landFocus` in `settings.js`): the search row's box,
the org that took the dropped one's place (else the one before it, else the
Runner organizations heading), or the Unattributed heading. The macOS app is
WebKit, which clears focus on a mousedown over a button, so the specs assert the
landing rather than leaving it to the engine.

Each account's token is **its own item** in the OS credential store
(`SecretKey::VendorToken`, keyed by the account's id) and is never shared with
another account. That is what makes removal safe to reason about, and it is why
removing an account deletes only the item the account actually named
(`VendorAccount::secret_key`) — an id it cannot resolve is **left in place** rather than guessed at, because
deleting the wrong credential is not undoable and an orphaned item is the better
failure.

**An account with no token is still a state the app can be in, though a new
account cannot be created without one.** The steps require a token to continue, and the page to save,
until one is stored, so the **No token** badge appears for an account whose item
was deleted outside the app, or whose stored item name this build cannot
resolve (the page then asks for a token, which repairs it). Reporting "No token"
over a token that is sitting right there would be the worse error, so the badge
tracks the credential store rather than a cached guess. A store that **does not
answer** is neither: the row and the page's token badge read **Not read** (they
come from one read of the item, so they can't disagree), and
the page says the credential store didn't answer and lets the name
save without a typed token, leaving the stored one alone.

**Removing an account does not re-home its repos.** They stay tracked and become
*unattributed* — the same state a repo lands in when the store holds two or more
accounts and there is no correct default (see `settings_set_repo_account`).
Rewriting them onto whichever account happened to survive would invent an owner;
the operator re-homes them, one by one in each repo's Configure… or all at once
with **Fetch all with…** on that page (`settings_set_repos_account`), picking the
account either way.
What the removal costs is read **before** it happens and shown twice, worded
from one place so the two cannot disagree:

- the question **Remove source** asks on the account's page is headed *"Remove `<label>`?"* (`removeName`, the
  account's own name, since every account row's title is "GitHub") and shows the
  prompt beneath it — *"2 tracked repos become unattributed: `owner/a`, `owner/b`."*
- the status line afterwards is the receipt — *"Removed `<label>`. 2 tracked repos
  are now unattributed: `owner/a`, `owner/b`."*

An account **no repo names and no org rides** shows the plain Remove source sentence instead. That asymmetry is deliberate: a confirmation step over no
consequence is what teaches an operator to click through the one that has a
consequence.

**Runner organizations live on the account, not in a global field.** Each
watched org is polled with its owning account's token — the per-account
cardinality the old single `github_org` never had, which made the runners
fetch ride whatever account happened to be first. The selection is a comma-separated list while the account is being added, then one press each on its page (which never sends the list, so a renamed account's organizations are left alone); the empty list is a deliberate "watch nothing", an org another account already
watches is refused before anything is written, with the owner named, and removing the account
stops its orgs' watching — the prompt and the receipt both say so. (An org
selection has no independent existence to become "unattributed": unlike a
repo, there is nothing left to render.)

Saving, toggling, or removing an account — or watching an offered org, unwatching one, or re-homing repos (**Fetch with this account**, **Fetch all with…**; a refused one wakes nothing) — wakes the
GitHub poll (and the Services pass, which derives its watched set from them)
immediately rather than waiting out the GitHub cadence — accounts
are the identities that pass fetches with, so a change that does not reach the
loop leaves the panel fetching with the previous set.

### The Services tab

Operator-added status pages, persisted as `store.json`'s `status_vendors`
(`store::StatusVendor`). Part of
[#284](https://github.com/Sassy-Dog/solador/issues/284), which moves the Services
panel's vendor list out of code — with releases blocked by
[#15](https://github.com/Sassy-Dog/solador/issues/15), "you need a rebuild to
watch Railway" means "you cannot".

A vendor saved, toggled or removed here **wakes the Services loop** — which is
where `poll_service_status` runs, on a loop and a cadence of its own since
[#615](https://github.com/Sassy-Dog/solador/issues/615), and with no GitHub
token needed — rather than waiting out its cadence, for the same reason the
Accounts tab does: the watched set is re-derived every pass, so the row appears
on the next one, and cutting the sleep short is the difference between now and
up to a full Services cadence later.

**Adding one is a probe, not a form.** A vendor is not a URL: it is a URL plus
the one component this stack depends on, and Statuspage component ids are opaque
(`k8w3r06qmzrp`) and published nowhere a person would look. So step one asks the
host — `settings_probe_status_vendor` → `crates/servicestatus`'s
`discover::probe` → one GET of `{base}/api/v2/summary.json` — and step two is a
picker over what it answered. That single request also confirms the host really
*is* an Atlassian Statuspage, which among the five vendors shipped today would
have caught one (`neonstatus.com` looks like one and is status.io).

**A failed probe renders its reason inline, and the reasons are the product.**
`ProbeError` has six variants and
[`ProbeError::user_message`](../crates/servicestatus/src/discover.rs) is their
one and only wording — the tab paints that string verbatim. "couldn't reach that
host" and "that page is JSON but lists no components, so it isn't a Statuspage"
are different findings with different fixes, and flattening them to "probe
failed" is the whole failure this flow exists to remove.

**A failure is never an empty list.** `probe_answer` answers with a *non-empty*
`components` array or with a `reason`, never both and never neither, and the
frontend builds the picker from `components` alone. An empty picker would be the
UI turning "we could not look" into "this page has nothing to watch".

The component is stored as **both** halves — `component_id` is what gets polled,
`component_label` is what the operator recognises — so a vendor renaming a
component shows up as a disagreement instead of being resolved by guesswork.
Editing the address after a probe retracts the picker in place, because a
component list belongs to the host it was read from.

**A saved page is changed in place, not removed and re-added.** Its editor's
**Change component…** runs the same probe against the *stored* address (nothing
is retyped) and offers the picker and the name, both prefilled. **Save** sends
`settings_save_status_vendor` with the row's `id`, and
`settings::save_status_vendor` replaces that row's component and name while
keeping its `id`, its `enabled` flag and its address, so a paused page stays
paused and the change can never repoint it. An `id` that names no stored row is
refused (`Skipped — unknown status page.`) before anything is written, and the
status line says `Saved {name}.` where an add says `Added {name}.`. The probe
answer of a change is held under that row (`S.change`), apart from the Add form's
`S.probe`, so neither leaves the other half-filled.
A changed **component** is a new thing being watched: the Services pass drops the row's last reading when its source changed (`ServiceStatuses::watching`) and the notification baseline is kept per component (`Reading::component`), so the new component seeds afresh and never announces a recovery from the old one's state. A name-only change keeps the baseline.

No credential is involved at any point: a Statuspage summary is public, which is
what gives this tier no onboarding ceiling and why removing a vendor has nothing
to clean up beside it.

## The one granted capability

`src-tauri/capabilities/default.json` grants the cockpit window **one** plugin
command. Everything else it calls is app-defined, which Tauri's ACL permits
without a grant. On macOS alone a second file, `macos-titlebar.json`, adds the
two window commands Tauri's drag-region script needs and nothing else;
[The title bar](#the-title-bar) accounts for those two lines. Here is
`default.json`'s whole `permissions` list, line by line:

```jsonc
"permissions": [
  {
    "identifier": "opener:allow-open-url",              // 1
    "allow": [                                               // 2
      { "url": "https://github.com/*/*/actions" },
      { "url": "https://github.com/*/*/actions/runs/*" }
    ]
  }
]
```

1. **`opener:allow-open-url`** — the `plugin:opener|open_url` command, and only
   it. `tauri-plugin-opener` also ships `allow-open-path` (opens a file or
   directory with the system handler) and `allow-reveal-item-in-dir`; neither is
   granted, so the webview can reach no path on this machine. The plugin's own
   `opener:default` bundles all three, which is why it is not used here.
2. **`allow: [{url}, {url}]`** — a *scope* on that one command, two shapes: a
   repo's Actions page (`github::actions_url`) and one run's page
   (`github::run_url`, #541), which is where a `Waiting` row's click goes. Both
   are composed in Rust, never taken from the API's `html_url`. The plugin
   compiles each string into a `glob::Pattern` and rejects any `open_url` whose URL does not
   match ([`src/commands.rs`](https://docs.rs/tauri-plugin-opener) →
   `scope.is_url_allowed`), so the grant is "this shape of URL", not "URLs". The
   globs are the tightest static expression of the Repos row's targets: the scheme
   and host are literal, and the `*`s are the owner and repo (and the run id), which are
   user-editable at runtime and so cannot be enumerated in a file compiled at
   build time. Omitting the entry's optional `app` key leaves it at
   `Application::Default`, which additionally means the caller cannot name
   *which* program opens the URL.

**What is deliberately absent:**

- **`core:default`.** Never granted, and this is not an oversight: it hands the
  webview every core-plugin default — window, webview, app, event, menu, tray,
  image, path, resources — none of which this frontend calls. The title bar's
  two window commands are granted by name, on macOS only, rather than through
  any default set.
- **Anything for `tauri-plugin-notification`.** It is a dependency and is
  registered with `.plugin(...)`, but the ACL grants it *nothing*. Needs-approval
  banners are built and shown in Rust (`deliver_approval_notices` →
  `NotificationExt`), which does not pass through the ACL at all, so the webview
  is never in the path and needs no permission to be in it. The plugin's
  `notify` / `request_permission` / `is_permission_granted` commands remain
  unreachable from JavaScript.
- **Anything for About's links** ([#870](https://github.com/Sassy-Dog/solador/issues/870)).
  The About page's three links open through one **app-defined** command,
  `open_about_link(index)`, which resolves the index against the list Rust
  renders (`settings::ABOUT_LINKS`) and calls the opener from Rust, as the
  notification and updater arrangements do. The ACL is unchanged: the
  webview's `open_url` scope still refuses those URLs, and the command
  accepts no URL from the webview at all.
- **Anything for `tauri-plugin-updater`** ([#308](https://github.com/Sassy-Dog/solador/issues/308)).
  Same arrangement as the notification plugin (registered, granted nothing,
  driven only from Rust), and here the argument is at its strongest: this plugin's job
  is to download an update (on macOS a tarball it unpacks over the running
  application, on Windows an installer it runs) and replace the app with it, so
  `updater:default` would give the one seam with no automated coverage
  ([#123](https://github.com/Sassy-Dog/solador/issues/123)) the ability to
  execute code. `run_update_check` and `run_update_install` in `src/main.rs` are
  the only callers, both in Rust. The frontend's whole share is three
  **app-defined** commands — `update_status`, `update_check`, `update_install` —
  which the ACL permits without a grant and which cannot do anything the shell
  has not already decided to allow (`update_install` re-checks
  `UpdateState::can_install` rather than trusting that the button was drawn).
  `capabilities/default.json` is byte-for-byte unchanged by that issue — and by
  [#353](https://github.com/Sassy-Dog/solador/issues/353), which fixed *which
  version* the plugin compares against by registering a
  `default_version_comparator` in Rust, and needed no grant to do it.

**How far it is verified.** `actions_url_is_the_only_shape_the_granted_scope_admits`
(in `src/github/mod.rs`) reads the real capability file, rebuilds the glob with
the same `glob::Pattern` the plugin enforces it with, and asserts it admits every
URL `github::actions_url` and `github::run_url` can produce and refuses a list it
must not (the test keeps its original name, which the log below cites) — including
the About page's own links, `http://` instead of `https://`, and
`https://github.com.evil.example/…`. Widening the scope fails that test.

What the test does **not** do is exercise the IPC boundary that enforces the
scope: it reads the file, it does not invoke through it. Nothing automated does,
and nothing is planned to:
[#123](https://github.com/Sassy-Dog/solador/issues/123) closed on the checklist
below rather than on automation, which is why that checklist grew a tap-to-open
line.

## The title bar

On macOS the toolbar is the window's title bar: the
traffic lights sit over its left end, the window has no title text, and the
page starts at the very top. On Windows the native title bar stays, and the
toolbar is the same compact bar under it with no inset and no drag region.

- **The window** (`tauri.conf.json`, window `main`): `"titleBarStyle":
  "Overlay"`, `"hiddenTitle": true` and `"trafficLightPosition": { "x": 12,
  "y": 22 }`. Tauri applies all three on macOS only. `title` stays `Solador`: it
  still names the window in Mission Control, the Window menu and on Windows.
  `y` is not the lights' top edge. AppKit keeps the buttons' own offset inside
  their container, and on macOS 27.2 a `y` of 22 put the 14pt lights at 13pt
  from the top, centred in the 40px bar. That was measured from a screenshot of
  the window; no test can, so the smoke row below re-checks it.
- **What the page is told** (`src/title_bar.rs`): the app-defined
  `window_chrome` command answers `{ titleBar: { height, inset } }` on macOS and
  `{ titleBar: null }` elsewhere, from `viewmodel::cockpit::title_bar`
  (`TITLE_BAR_HEIGHT` 40, `TRAFFIC_LIGHT_INSET` 84 — or `0` while
  `window.is_fullscreen()` is true, since macOS hides the traffic lights in
  native full screen so the bar aligns flush with the tiles below; the lights
  end at 72pt, which `the_traffic_lights_end_inside_the_inset` holds below the
  inset). The page cannot tell macOS from Windows, and layout is decided in Rust. It is its
  own command rather than a field on `dashboard_view`, because it takes no lock
  and cannot fail, so a first `dashboard_view` that fails still knows the bar.
  With no model there is no toolbar: that failure's notice sits under an empty
  bar of its own (`dashboardLoadBar`) that clears the lights and drags the
  window. `app.js` asks at boot (only inside Tauri) and re-asks on `resize`
  while in overlay mode so entering or leaving native full screen updates
  `--titlebar-inset`; `applyTitleBar` sets `--titlebar-height`, `--titlebar-inset` and
  `data-titlebar="overlay"` on `<html>`. A plain browser never asks, so the
  Playwright harness and the site's screenshots get the plain bar.
- **The bar** (`dashboard.css`): `.db-chrome` and Settings' `.topbar` are
  `position: sticky; top: 0`, full width, unselectable, with their left padding
  clearing `--titlebar-inset`. Sticky is required, not cosmetic: a bar that
  scrolled away would leave the window nothing to drag by and the page under
  the lights. Unselectable because double-clicking it zooms the window, and the
  same double-click used to select the logo and a band of the page.
- **Dragging** is Tauri's own `data-tauri-drag-region="deep"` handling, set on
  both bars by `markTitleBar`: the whole bar drags, while its buttons, links and
  inputs stay clickable with no markup of their own. Tauri's drag script calls
  two window commands, and `src-tauri/capabilities/macos-titlebar.json` grants
  exactly those, with `"platforms": ["macOS"]` and `"windows": ["main"]`:

  ```jsonc
  "permissions": [
    "core:window:allow-start-dragging",           // 1
    "core:window:allow-internal-toggle-maximize"  // 2
  ]
  ```

  1. **`allow-start-dragging`**: a mouse-down on the bar starts a native window
     drag. It moves the window and does nothing else.
  2. **`allow-internal-toggle-maximize`**: a double-click on the bar zooms or
     restores the window, as a double-click on any macOS title bar does. It
     carries no size of its own: AppKit decides the zoomed frame.

  Neither is scoped, because neither takes an argument to scope.
  `the_title_bar_capability_grants_only_dragging_on_macos` pins the file
  exactly (platform, window and both identifiers). As with `default.json`, the
  test reads the file and does not exercise the IPC boundary; the smoke rows do.

## Build & run

There is **no Tauri CLI in this repo**: no `cargo-tauri` dependency, no
`package.json` under `app/`, and `tauri.conf.json` points `frontendDist` at the
static `../ui` directory with no `beforeDevCommand`. There is nothing for
`tauri dev` to do that plain cargo does not, so the front door is the repo's own
entry point:

```bash
./dev run                           # from the repo root; --release composes
```

That builds the same package plain cargo does and then, on macOS, re-signs the
binary with a trusted `Apple Development` identity (team `the maintainer's
Apple team id`) before launching it. That step is the whole reason to prefer it:
cargo stamps a *fresh ad-hoc* signature on every relink, and each new identity
invalidates the Keychain ACLs on the app's stored credentials — so a bare-cargo
launch re-prompts for every stored item on every rebuild. The script resolves
each candidate by its exact SHA-1, then requires code-signing trust and a
positive OCSP response because `security find-identity` can still list a
revoked certificate as valid. Signing with one makes AMFI kill the app and
Gatekeeper call it malware. An identity that fails verification is named,
with `security`'s own diagnostic beneath it, and skipped; a *transient* failure
(an OCSP responder that did not answer) is retried once for the same
certificate, while a `REVOKED` or `EXPIRED` verdict is final on the first
read, so an outage and a revocation read differently on the terminal. If
development identities are installed but none passes verification, or signing
fails, the launcher stops before opening the app — the app was not launched,
so its saved credentials keep their existing access.

A Mac with **no** Apple Development certificate runs ad-hoc signed, with a
warning that says what that costs: macOS asks for the keychain password for
each stored credential on every rebuild. Non-macOS machines keep the unsigned
bare-cargo behaviour. `scripts/run-test.sh` drives every one of those paths
against a stubbed `security`, and asserts the identity that gets signed is the
one that verified.

### Signing for ./dev run

**It has to be an Apple-issued certificate; a self-signed one does not stop
the prompts.** A keychain item's access list checks a *partition list* before
its trusted apps, and the partition an app belongs to is `teamid:<TEAM>` when
an Apple team signed it, but `cdhash:<hash>` for anything else — a
self-signed identity included. A cdhash changes on every relink, so without a
team the partition check misses on every rebuild and macOS asks for the
keychain password again, whatever the trusted-apps entry says. #481 shipped a
self-signed fallback on the opposite assumption; it was measured on
2026-10-01 to re-prompt on every rebuild and has been removed. The same day,
a rebuilt Apple Development build with a different CalVer read every
credential with no prompt, its items' partition lists holding
`teamid:<team>`.

A Mac with only the Command Line Tools has no Apple Development certificate,
and nothing here creates one the way `xcodebuild`'s automatic signing does.
Get one either way:

- **Xcode:** Settings → Accounts → add the team's Apple ID → Manage
  Certificates → **+** → *Apple Development*.
- **Command line, no Xcode:**
  1. Generate an RSA key and a CSR locally with `/usr/bin/openssl`. The key
     never leaves the Mac.
  2. Have the App Store Connect API issue a certificate of type `DEVELOPMENT`
     (`POST /v1/certificates`), using a team API key (Doppler `_stores/apple`:
     `ASC_API_KEY_ID`, `ASC_ISSUER_ID`, `ASC_API_KEY_BASE64`).
  3. Install Apple's *WWDR G3* intermediate
     (`https://www.apple.com/certificateauthority/AppleWWDRCAG3.cer`) into the
     login keychain. A Command-Line-Tools Mac lacks it, and without it the
     identity does not list as valid.
  4. Import the key and the issued certificate as one identity with
     `security import … -T /usr/bin/codesign`. `-T` lets codesign use the key
     without a prompt, which also means any process running as you can sign
     a binary that satisfies the team partition, and so read the credentials
     you granted **Always Allow**. That is the same exposure an
     Xcode-managed key has, and it needs code execution as you. Leave `-T`
     off to get one codesign prompt instead.

  `security find-identity -v -p codesigning` should then list `Apple
  Development: …`.

The first `./dev run` after that asks once per stored credential, and the
password prompt is expected: it is macOS adding the team to each item's
partition list. Answer **Always Allow**; rebuilds are silent from then on.

If signing fails, `./dev run` prints codesign's own message and does not launch
the app. `errSecInternalComponent` usually means the login keychain is locked,
as it is over SSH: run `security unlock-keychain
~/Library/Keychains/login.keychain-db`, then `./dev run` again. The build is
kept, so the retry does not recompile.

A Mac that ran a build of #481 may still hold an unused `Solador Local
Development` identity in its login keychain. Nothing reads it any more, and it
can be deleted in Keychain Access.

The bare command still works and is what everything non-interactive uses:

```bash
cargo run -p solador-app          # from the repo root
```

CI builds the same binary the same way — `cargo test --locked --workspace` in both
the `rust-workspace` (hosted macOS) and `windows-tests` jobs — and the
Playwright suite's `pretest` shells out to it for its fixtures.
[Change-based CI](../docs/CI.md) selects these steps for relevant changes:
UI-only changes run frontend and Rust view-model parity tests; agent-only changes
narrow Rust tests to the agent, and documentation-only changes skip compilation.

### Remembered window size and position

The main window remembers its size, screen position and maximized state on
normal quit or close, and restores them on the next launch. First launch uses
the configured 1024 × 768 logical-pixel default. An unreadable or malformed
state file also falls back to the defaults. A saved position wholly outside
all connected displays is ignored so the OS can place the window on screen.

The Rust-only registration in `src/window_state.rs` stores `.window-state.json`
in Tauri's app configuration directory:
`~/Library/Application Support/app.solador.desktop/` on macOS and
`%APPDATA%\app.solador.desktop\` on Windows. Windows uses
`tauri-plugin-window-state` and physical-pixel geometry; it does not promise
the same logical size after a display scale-factor change. macOS uses
`src/window_state_macos.rs` to save and restore logical points in AppKit's
shared desktop coordinate space. The plugin's physical-pixel restore used the
startup screen's scale before the destination screen was assigned: a window
saved on a 1× external display shrank to half its bounds on every restart from
a 2× screen. Logical bounds avoid that conversion entirely. The macOS file
marks its coordinate space explicitly; legacy pixel files have no saved scale
and reset to the configured defaults once, then remember the next placement.
Only the `main` window is tracked. Visibility, fullscreen and decorations are
not restored: launching opens a visible window with its configured frame.
Minimized windows do not replace the normal saved bounds. On macOS, fullscreen
also preserves normal bounds, and writes replace the state file atomically. Those
bounds are put back when the window leaves full screen: macOS can return it at the
size and place it was created with instead (seen on macOS 26), because the size it
had was set by the app, at launch or by a fit. A maximized window comes back
maximized without that, and one that left full screen on another display keeps its
size but not its old position.
The Windows plugin makes no exception for full screen: closing there saves that size.
No frontend plugin permission or JavaScript dependency is needed.

Apart from putting saved bounds back, **Fit window to tiles** and **Autosize** are the
only things that resize the window from inside the app, both through one command. The frontend measures `document.body`'s height and its own viewport's, in
CSS pixels, which are logical points. It passes both to the app-defined
`window_fit_height` command in `src/window_fit.rs`. The command changes the
window's height by the difference, so the bottom margin ends up equal to the
sides (the body's padding). It keeps the width and clamps the height between
`tauri.conf.json`'s `minHeight`, which a test holds equal, and the monitor's
work area. The resize is relative because Tauri on macOS reports
`inner_size` and `outer_size` both as the frame, title bar included, so an
absolute content height cut 28pt off the bottom. It does not use the JS window API,
because the frontend is granted no window command that resizes (its only window
grants are macOS's two title-bar ones; see [The title bar](#the-title-bar)). For the
icon and **Fit now**, a maximized window is unmaximized first and a fullscreen one is
refused with a sentence under the toolbar. Growing that would push the bottom off the screen moves the window
up. The fitted size is saved like any other resize.

**Autosize** (`autosize_window` in `store.json`, off by default) is that fit asked
for by the page (`app/ui/autosize.js`) once the content's height has held: 1.25
seconds, longer than one reading, or a quarter of a second just after a press, a key
or a resize. It works on the overview and in a Full view, waits while Settings is
open, in full screen and while minimized, and fits again on the way back. At launch
it keeps the restored height until every source has a first reading, 10 seconds at
most. Turning Autosize on leaves the maximized state; an automatic fit never does.
The same heights are not asked for twice in a row, so content taller than the
screen stops at the screen's height and scrolls. Tiles hold their tallest height
(`layout-stability.js`); with Autosize on, that space is given back once the page
has been shorter for four readings in a row, so the window shrinks when rows go.
With it on, the Hidden tiles library's lists are capped at 440px rather than also
at a share of the window's height, or each fit would change the next. In a dashboard
560px wide or less the list of tiles is capped at 240px, with Autosize on or off.

Rust turns it off when the window's height is changed by hand (`judge` in
`src/window_fit.rs`): more than 4 points from the height the app last set, by a
drag, a window tool or maximizing, Settings open or not. The dashboard then says
so for six seconds, which Settings covers if it is open. A width change keeps it on and refits, and so does another display. Other
heights count as the app's own too. A width drag held across a fit goes back to the
height it began at, so the heights from before the last four fits count in a resize
that changes the width, however long the drag was held, and for 5 seconds after
their fit, or after a resize last came back to one, otherwise (never when
maximized). A drag held across more than four fits has lost its starting height, and
leaving full screen forgets them all, since no drag is held across it. A
window tool that changes the width and gives a height within 4 points of one of
those keeps Autosize on. And
whatever arrives within 0.3 s of a fit (1 s after leaving the maximized state or full
screen, or on a new display). macOS calls any window that fills the screen maximized,
so a window at its fitted height is never taken for one the operator maximized.

This file is separate from `store.json`; `SOLADOR_STORE_DIR` overrides the
settings store only. State is saved on orderly exit, not guaranteed after a
force-quit or crash. Delete `.window-state.json` while the app is closed to
reset its geometry.

An opt-in native smoke harness uses the same registration with a blank webview
and temporary HOME/config directories under the repository's `tmp/` (on Windows,
which takes no config directory from the environment, `%APPDATA%\app.solador.window-state-smoke\`,
never the app's own). It opens
and closes its own test window and never starts cockpit polling or accesses
credentials. Run from an unlocked desktop session:

```sh
cargo build --locked -p solador-app --example window_state_smoke
python3 scripts/window-state-smoke.py
```

It checks size, position and maximized state across separate processes, proves
minimizing and unmaximizing after restart preserve normal bounds, ignores a
saved hidden state, recovers from an off-screen position, and opens with
defaults after malformed JSON. It also runs Autosize on that window: its own fits, a
width change, a width drag held past a fit, a height change, maximizing, turning it
on over a maximized window, a window near the bottom of the screen and
content taller than it. Then full screen and back, which must return the window to
the same bounds with Autosize still on, or maximized if it was; turning it on while in
full screen; on macOS, closing and quitting from full screen; and, with more than one
display, moving to each of the others and back, with full screen on each. It is deliberately separate from headless `./dev test` and
the frontend suite: browsers cannot verify native window placement. The
2026-10-07 macOS run also passed three successive restarts on each of three
connected displays (1× and 2×), using both window close and application exit.
CI runs it on macOS, with two virtual displays at 1× and 2×, and on Windows, which has
one display there (**Native window**, non-required, `docs/CI.md`). This does not cover the
Tauri IPC boundary described below.

### Configuration

The store is the configuration, and the Settings view above is how you edit it.
Two env vars remain for the headless/first-run cases a UI can't cover — a smoke
run, a fresh checkout, a machine you are driving over SSH.

| Env var                     | Default                        | Meaning                                                                                     |
|------------------------------|--------------------------------|---------------------------------------------------------------------------------------------|
| `SOLADOR_SEED_HOST`       | —                              | `"name\|address\|port\|token"`. Provisions that host **if no host with that address exists**; port defaults to 7878 and the token (when non-empty) goes to the OS credential store under the new host's id. Same parse and same no-op rule as the original's `RemoteHostsCoordinator.seedFromEnvironmentIfNeeded()`, so it is safe to leave exported — relaunching never accumulates duplicates. |
| `SOLADOR_STORE_DIR`       | platform config dir            | Where `store.json` lives. A scratch directory here keeps `store.json` — and only `store.json` — out of the real one. **Not** the keychain: the credential *service* is always the real one, so credential migration is skipped whenever this is set (see "Consolidated credential item" below); a scratch run touches no keychain item at all beyond whatever per-item reads/writes the panels themselves make. |
| `SOLADOR_LEGACY_SECRETS`  | unset                          | Set to `1` to skip credential migration and force per-item keychain routing, even on macOS — the rollback switch for consolidation. See "Consolidated credential item" below. |

Tokens live in the OS credential store (service `app.solador.desktop`), never
in `store.json`. Account `host-<uuid>` is the storage key either way, but what
that means depends on platform and migration state: pre-migration, on any
non-macOS target, or under `SOLADOR_LEGACY_SECRETS=1`, it names its own
keychain item; on macOS once migrated, it is one key inside the consolidated
`secrets_v1` item (see "Consolidated credential item" below). An empty token
never leaves the process, so it gets its own message — *"No agent token
configured for this host. Add one in Settings."* — rather than reusing the
agent's 401 text and sending you to check the wrong layer.

### Consolidated credential item

On macOS, every text credential above — host tokens, the GitHub PAT, the Neon
and Sentry usage keys, the OpenClaw bearer token — lives
in one keychain item: service `app.solador.desktop`, account `secrets_v1`,
value a JSON map keyed by the same account strings each credential used to have
its own item under. One item means one keychain ACL prompt covers every
credential this app stores, rather than a fresh "Always Allow" per secret. One
exception keeps its own item regardless of platform: the OpenClaw *device*
identity key — raw key material rather than text, and an account the original macOS app
wrote to directly while it existed.

There used to be a second. The Azure Cost SAS URL was written from outside this
process by a LaunchAgent that re-minted it every four days, so a blob copy
shadowed every refresh with a frozen one (it did — the panel read a
migration-time SAS until it expired). That whole arrangement is gone: the app
mints its own SAS per poll from the operator's Azure CLI session and stores
nothing at all. `migrate_legacy` still scrubs a stale `azure_cost_sas_url`
entry out of an upgraded install's blob, because nothing else would — see
`RETIRED_AZURE_SAS_ACCOUNT` in `crates/store/src/secrets.rs`.

The first launch after this landed, and every launch since that finds no
`secrets_v1` item, copies every legacy per-item secret into that blob once
(`migrate_legacy`, called at startup before anything can write a secret) and
never touches the legacy items again — they are left in place, intentionally
stale, as the blob's rebuild source. New and edited secrets go only to the blob
from then on, so a legacy item's value silently drifts from whatever the blob
holds.

**Credentials from before the rename are not adopted.** Builds before this one
copied anything stored under the pre-rename service, `com.sassydog.devcanopy`,
into `app.solador.desktop` on first launch. That step has been removed. An
install that still holds credentials only under the old service sees its
panels as unconfigured: re-enter those credentials in Settings. Saving the
GitHub token is also what lets a pre-rename `store.json` finish its v1 → v2
migration on the next launch. The old-service items are inert after that;
delete them in Keychain Access (and rotate the tokens if you no longer trust
where they have been).

**If the blob is ever damaged** (unparseable JSON — the affected panel keeps its
last-good figures and shows a "couldn't read the credential store" footer
rather than losing anything): delete the `secrets_v1` item in Keychain Access
and relaunch. Migration rebuilds it from the legacy items, which means the
rebuild restores *migration-time* values, not current ones — a credential
rotated after migration (a re-issued PAT, a rotated SAS URL) reverts to its old
value on rebuild, and needs re-saving in Settings afterward.

**macOS only.** `keyring`'s Windows Credential Manager backend rejects a
credential blob over 2560 bytes (`TooLong`); per-item storage never approached
that limit, but a shared JSON blob crosses it at roughly five to six hosts,
after which every save and delete would fail (the read-modify-write rewrites
the whole map). The ACL-prompt problem consolidation exists to fix is
macOS-specific too, so every other platform keeps the pre-consolidation
one-item-per-secret scheme unchanged.

**Escape hatch:** set `SOLADOR_LEGACY_SECRETS=1` to skip migration and force
per-item routing even on macOS — abandoning consolidation is one env var, not
deleting a keychain item before every launch.

### Offline fixtures

```bash
cargo run -p solador-app -- --dump sample.json                 # one live host
cargo run -p solador-app -- --dump-unreachable sample-unreachable.json
#   …the link is down on a host we used to reach: a BLANK card, which is what
#   `view_for` produces for it. No figures survive.
cargo run -p solador-app -- --dump-sampler-stale sample-sampler-stale.json
#   …the poll SUCCEEDED and the card is stale anyway: the agent's own
#   `/v1/health` says its sampler stopped, dated by the agent's clock.
cargo run -p solador-app -- --dump-cockpit sample-cockpit.json # three hosts: live / stale / failed
#   …plus `--width <pt>` (which column count to compute), `--hosts <n>` (how
#   many of the three to include; 0 is the unconfigured cockpit) and `--tabs`
#   (the "Show as tabs" overflow mode, which only changes the payload at a
#   width where the cards were going to stack anyway).
cargo run -p solador-app -- --dump-settings sample-settings.json # the Settings surface
cargo run -p solador-app -- --dump-settings sample-settings-every-source.json --every-source
#   …the same with every source added, for the settings search specs.
cargo run -p solador-app -- --dump-containers sample-containers.json # the Containers panel
#   …plus `--empty`, which dumps the no-runtimes state with a failed-tool footer.
cargo run -p solador-app -- --dump-repos sample-repos.json         # the Repos panel
cargo run -p solador-app -- --dump-runners sample-runners.json     # the Runners panel
#   …both take `--empty`, which dumps the no-credential state.
cargo run -p solador-app -- --dump-usage sample-usage.json         # the Usage panel
cargo run -p solador-app -- --dump-ai-usage sample-ai-usage.json  # the AI Usage panel
#   …both take `--unmeasured` (both providers answering, neither measuring:
#   the em dash path, with the quota set and the bar therefore suppressed),
#   `--empty` (no summary, every key read and none found) and `--stale` (the
#   same good read, with the METERED providers' and the plans' last success
#   dated 23h back: TWO header lines, each naming every section — one warning
#   about the poller and one dating the figures, never joined. Claude's own
#   rollups stay current, being on a far faster cadence). The measured, stale
#   and showcase dumps carry the one Copilot card: both billing halves (the organization's with a
#   premium-request line, the person's without; the stale dump dates them 23h
#   back) and the seat's meter (an invented business seat, $12.35 of
#   $39.00 with a reset counted from the render's clock, so a plan card among the
#   plans), and the empty, unmeasured and plan-edges dumps carry none of them. The
#   measured and stale dumps have both plans on (Claude an Ultra plan with no 5-hour window and a
#   Fable week running out early; Codex a session too young to project);
#   `--plan-edges` has both on too, as an Enterprise seat's budget beside a
#   Codex that failed before any reading; `--plan-statusline` has Claude alone
#   on, its plan read refused with a 429 after a reading 6h old, so the row
#   shows Claude Code's status-line `5h` and `Week` with Rust's source line
#   and no warning, since those figures are 4m old
#   (`sample-ai-usage-statusline.json`; `--dump-dashboard … --plan-statusline`
#   is the overview over that same reading, `sample-dashboard-statusline.json`);
#   `--plan-hosts` has Claude alone on, its sign-in here expired after a reading 9h
#   old, while two hosts report Claude plans: `studio-mac` the same subscription
#   and `build-box` another with the same plan name, so there are two cards and no
#   warning (`sample-ai-usage-plan-hosts.json`; `--dump-dashboard … --plan-hosts`
#   is the overview with one AI Usage tile saved for Claude's plan,
#   `sample-dashboard-plan-hosts.json`);
#   `--dump-dashboard … --missing-logs` is the overview with local usage on and no
#   `~/.claude/projects` (`sample-dashboard-missing-logs.json`): the Claude Code row reads `—`;
#   `--unmeasured` and `--empty` have both
#   off, so they show the plans' setup line.
cargo run -p solador-app -- --dump-actions-billing sample-actions-billing.json  # the Actions billing panel
#   …plus `--empty` (a month with no Actions usage), `--error` (red, a rejected
#   token), `--stale` (the same good read, dated 23h back), `--unconfigured`
#   (the setup sentence), `--no-budget` (no Actions budget: a note, no bar),
#   `--over-budget` (red bar, a budget that does not stop jobs) and
#   `--zero-budget-over` (spend over a budget whose amount is 0: a full red bar),
#   `--spike` (one repo's newest day far above its 7-day average: a red `SPIKE` row) and
#   `--macos-on-self-hosted` (hosted macOS minutes on a repo on the self-hosted list: red rows) and
#   `--first-day` (the newest report day is the 1st: no trend line, the "starts on the 2nd" sentence).
#   The default carries the daily trend (#771), with a measured zero day.
#   The default is amber at 90% of a budget that stops jobs. Every amount is invented.
cargo run -p solador-app -- --dump-azure sample-azure.json         # the Azure Cost panel
#   …plus `--fallback` (the rollover gap: amber caption, month stamped),
#   `--error` (red, an expired SAS), `--empty` (no export location at all) and
#   `--stale` (the same good read, dated 23h back: a dimmed headline, an "as of
#   23h ago" line, and the footer's separate warning beside it).
cargo run -p solador-app -- --dump-crons sample-crons.json         # the Sentry Crons panel
#   …plus `--empty` (a measured org with nothing broken), `--blind` (no monitors
#   at all: red, never empty-and-green), `--error` (a failed read),
#   `--unconfigured` (no Sentry token) and `--stale` (the same monitors, dated
#   23h back: an "as of 23h ago" line and the footer's separate warning beside
#   it — the ages themselves do not move, which is the point).
cargo run -p solador-app -- --dump-openclaw sample-openclaw.json   # the OpenClaw panel
#   …plus `--pairing` (the banner with the approve command), `--error` (a
#   rejected handshake, red), `--idle` (no gateway URL: the muted Settings
#   hint), `--empty` (no runtime at all) and `--unmeasured` (the same live farm
#   whose session reported no token counters: `— tokens · ctx —`).
cargo run -p solador-app -- --dump-services sample-services.json   # the Services panel
#   …the fully-configured machine: the five built-ins, covering every rendering
#   the panel has (healthy, degraded, major outage, Azure's weaker "no
#   incidents", and one never read). Plus `--empty` — a pass that LOOKED and
#   found nothing to watch, which is what an unconfigured cockpit now gets and
#   is deliberately not the same payload as one that has not looked yet.
#   Plus `--stale` — a pass of 5 reads and 0 failures dated 3600s back, so the
#   amber staleness footer renders — `--fresh` — the same pass dated now, so
#   the footer is null because the clock is current — and `--loading` — no
#   pass yet, the panel's loading line.
cargo run -p solador-app -- --dump-dashboard sample-showcase-dashboard.json --showcase
#   …and every panel dump above, plus `--dump-cockpit`, takes `--showcase`: the
#   marketing counterpart the README and solador.app screenshots render.
```

`--dump-settings` is a `settings_view` payload built from a fixed configuration,
in two forms. `--every-source` adds each source the ordinary one leaves out, by
marking its key stored or its switch on. The ordinary one has
one enabled host with a token and a hidden volume, one disabled host with
neither and a **pinned certificate that has changed**, so the pin line and the
Re-pair button render, and a third that has reported no agent version — which,
beside the first two (behind the newest verified release, and at it), gives every
host row an `agentRelease` line in a different state; the first also reports plan limits, with Claude's failing; Sentry's and Vercel's keys and one GitHub account's token stored, the other sources' not. Its uuids are hard-coded, so it is
byte-stable across regenerations and covers both sides of every badge. (Its
container group rules moved out with the editor, #613; see `--dump-containers`
below.) The Containers fixture's rules (`ruleEditor`, which carries each row's `first` / `last` flags and the `moveUpLabel` / `moveDownLabel` words) are three written-out rules (seeding ships none) plus
the two renderings seeding alone never reaches — an Expect rule (whose Collapse-only fields must therefore
be absent) and a scope naming a host that is not configured (the case the host
picker grows an extra option for, and the one where it renders blank if it
doesn't) — all asserted by
`the_containers_fixture_covers_every_rule_rendering_the_editor_has`. The Settings fixture's
**status vendors** are two invented pages, one enabled and one not, so the
Services tab's row renders in both states — invented rather than real, because
the panel ships no vendor list and a fixture naming one operator's dependencies
would be the shipped-example problem in a different file.
`--dump-containers` is the same idea one panel over: a hand-made state at a
**fixed** timestamp (a relative age like "recycling 40s" would otherwise drift
on every dump and no test could assert one), covering a present container, a
stopped one, a VM recycling, one missing past grace, and a collapsed group on a
remote section. `--dump-repos` / `--dump-runners` are the same idea again, and
their state is asserted by a Rust test (`the_fixture_covers_every_rendering_
the_panels_have`) precisely so the Playwright suite cannot pass against a
payload that quietly lost the case it claims to exercise — it carries an
unknown count beside a genuine zero, an approval gate, a failing repo, an
unreachable one, and remembered runners in both absence states.
`--dump-usage` / `--dump-ai-usage` / `--dump-azure` / `--dump-openclaw` carry the same guard
(`the_fixtures_cover_every_rendering_the_panel_has`, one per module): between
them they pin the quota bar's amber step, its suppression when the count is
unknown, the em dash beside a measured figure, the amber rollover caption, the
muted-setup-vs-red-failure split, and — for OpenClaw — a disabled dot beside an
unknown one at the same colour, the approve command, the four trailing labels,
and a session whose token counters went unreported beside one whose did not
(the em dash the panel used to render as a fabricated `0`, #184). `--dump-settings` is also dumped **mid-pairing** on purpose: the Device
Pairing block is the only part of Settings built from live session state, so a
fixture without one would leave it uncovered. The rest are full `cockpit` payloads — the same shape the command returns,
so the offline path cannot diverge from the real one — built from the committed
agent-contract fixture, so they reproduce on a clean checkout with no agent
involved. Their **local card is hand-made** at a fixed shape for the same
byte-stability reason, and it deliberately carries the em dashes a card shows
where a producer cannot answer (pressure, GPU: the fixture has no
`memory.pressureLevel`, the Windows case) so the Playwright suite asserts that
rule against Rust's own output. `npm test` in `tests/frontend` writes them all under `app/ui/` (all
gitignored) — which matters for the smoke test below.

`--showcase` points the other way. The fixtures above exercise every failure a
panel renders, which is right for a test and wrong for a picture of the product;
the showcase is a working morning — healthy hosts whose charts move, one failing
repo, and nothing else amber or red. `the_showcase_dashboard_has_exactly_one_tile_out_of_true`
asserts exactly that, so a screenshot cannot quietly contradict the copy printed
beside it. `npm run fixtures:showcase` writes them as `app/ui/sample-showcase-*.json`
(gitignored), the cockpit once per grid width the screenshot viewports measure,
and `npm run screenshots` renders them into `site/assets/screenshots/`. Its stub
refuses a cockpit request at any other width rather than paint a layout computed
for a different one — answering every width with one payload is how
the narrow shot once showed overlapping host cards.

## Manual IPC smoke test

**Nothing automated exercises the Tauri IPC boundary**
([#123](https://github.com/Sassy-Dog/solador/issues/123)). Both sides of the
seam are tested and the seam itself is not: the Rust tests call
`cockpit_payload(…)`, `settings::view(…)`, `containers::view(…)`, `usage::view(…)`,
`azure::view(…)` and `openclaw::view(…)` directly rather than through their
`#[tauri::command]`
wrappers, and the Playwright suite stubs `window.__TAURI__.core.invoke` — every
command alike — with Rust-dumped JSON. A break in the ACL
([`src-tauri/capabilities/default.json`](src-tauri/capabilities/default.json)), in
the `invoke_handler` registration, or in the IPC transport itself would leave every
one of those tests green.

`tauri::test::mock_builder` is not a usable oracle here. Against the real
`generate_context!()` it returns `"<command> not allowed. Plugin not found"`
*identically* under `permissions: []`, under `["core:default"]`, and with the
capability file deleted outright. Three configurations, one result — it is not
measuring the ACL at all. WebDriver automation was considered and rejected on
2026-07-31: `tauri-driver` has no macOS support (WKWebView ships no WebDriver), so
the only automatable host would be the GitHub-hosted Windows job — an oversized
harness for what was then a walking skeleton, covering only the Windows build
path. Trade-off accepted: ACL and command-registration regressions are
**documented, not prevented**.

**That rationale is now weaker than it was.** It was priced against one command
and one card; the surface it leaves unguarded is now eleven commands and eight
panels — the three newest of which can replace the application binary
(#308) — and the checklist below has grown with it. The trade-off still holds —
`tauri-driver` still has no macOS support, so the cost side has not moved — but
"revisit if the skeleton graduates" has arguably come due. Re-priced during the
#150 close-out audit (#178) and left standing; the deferred register there names
it.

**And weaker again since [#187](https://github.com/Sassy-Dog/solador/issues/187).**
Until then the ACL's `permissions` list was empty, so "an ACL break" could only
mean *losing* access to app-defined commands — a failure that blanks a panel and
is therefore loud. There is now [one granted
capability](#the-one-granted-capability) with a scope, and a break in *its*
direction is the quiet kind: a scope that admits more than it should changes
nothing on screen. (On macOS a second file grants the two window commands
Tauri's drag region calls; they take no scope, and losing them is loud: the
window stops dragging. See [The title bar](#the-title-bar).)
The unit test named there is what covers the file; step 11 below is what covers
the boundary, and it is a human clicking a row.

So this is a manual step. Run it after changing anything under
`src-tauri/capabilities/`, the `invoke_handler` registration, or any frontend
`invoke` call — including the settings ones, which is what step 5 is for.

### The five-minute checklist

Every command's boundary check, in one pass, with no credentials and no live
agent. This is the whole test for a routine change; the annotated procedure
below explains *why* each line is the signal, and the credentialed and live-agent
paths are the ⏱ extras at the end.

```bash
rm -f app/ui/sample*.json                      # 1. fixtures MUST be gone
export SOLADOR_STORE_DIR=$(mktemp -d)          # 2. scratch store (the last step reuses it)
SOLADOR_SEED_HOST="smoke-$(date +%H%M%S)|100.100.100.100|7878" \
  cargo run -p solador-app                   #    distinctive name
```

A scratch store has no sources, so once the window opens add the one the
on-screen checks read: **Settings → Sources → Add source → This machine → Finish**.

Then tick these off. Ten terminal lines, seven on-screen reads and one command in
a second terminal — the terminal half works on a machine whose screen you
cannot see.

- [ ] **Terminal** — `cockpit: first frontend request (1 host(s), <N>pt)`
- [ ] **Terminal** — `containers: first frontend request (N section(s))`
- [ ] **Terminal** — `repos: first frontend request (N repo row(s))` — **0 is a pass**
- [ ] **Terminal** — `runners: first frontend request (N runner row(s))` — **0 is a pass**
- [ ] **Terminal** — `usage: first frontend request (N provider section(s))` — **0 is a pass**
- [ ] **Terminal** — `ai_usage: first frontend request (N plan section(s), N API spend section(s))` — **0 and 0 is a pass**
- [ ] **Terminal** — `azure_cost: first frontend request (headline: false)` — **false is a pass**
- [ ] **Terminal** — `crons: first frontend request (nothing read yet)` — that wording
      **is** the pass with no Sentry token; `all ok` or `N not ok` with one
- [ ] **Terminal** — `services: first frontend request (N vendor(s)…)` — **0 is the
      pass**: the watched list is derived from configuration, and a scratch store
      has not added Service health
- [ ] **Terminal** — `openclaw: first frontend request (trailing: "")` — **empty is a pass**
- [ ] **Screen** — the **local card** leads the host grid with this machine's name, a
      green dot, CPU/memory changing between ticks, and on macOS a `Pressure:` word
      (`normal` on a healthy Mac) with the RAM meter green however full it is
      (compare `sysctl -n kern.memorystatus_vm_pressure_level`: `1` is normal).
- [ ] **Screen** — the seeded host card shows the name you passed, then either live
      figures or one of the two named failure sentences (see [Pass](#pass)).
- [ ] **Screen** — **Containers / VMs** shows a `N total · N up · N stopped` line, or
      the sentence `no container runtimes`. Allow 10s — that is the panel's cadence.
- [ ] **Click Settings** → terminal prints
      `settings: first frontend request (N host(s), N repo(s))`, **All sources** and the
      list beside it both show your seeded host
      (its All sources row ends with the agent-release line — `Agent version — · not
      compared with releases` on a token-less run, #489, #865), and
      **Done** returns to the cockpit.
- [ ] **Screen** — scroll the overview down, open **Settings**, and go from one
      source to another and then to **Refresh rates**, **Window**, **Privacy** and
      **About**: the list stays, marks each one in turn, and each page starts at
      its top. Press **Escape**: the overview is back where you had scrolled it.
- [ ] **Settings → About** → terminal prints
      `update_status: first frontend request (<sentence>)`, and the **Updates**
      group shows one of Rust's five sentences. On a `./dev` build the expected
      reading is **`Solador <version>, built locally. Updates are not checked:
      there is no installed release here to replace.`** with **no buttons at
      all** — there is nothing to install over a throwaway `.app` under
      `target/debug/`, and no request is made to the release server
      ([#353](https://github.com/Sassy-Dog/solador/issues/353)). What fails is a
      **missing terminal line**, or the group reading `Checking for updates…`
      for more than a few seconds, which means `run_update_check` never ran.
      **On Windows** (the check no PR can run, #705) a *released* build reads the
      Settings → About line before you click: `Solador <new> is available. You
      have <old>. Installing it closes Solador and reopens it on the new
      version.`, the help text says the same, and the button reads `Install <new>
      and reopen`. Install the first updater-enabled release by hand (earlier
      Windows installs never check), publish the next, then click Install and
      confirm a progress-bar installer runs and Solador reopens on the new
      version with its window where you left it.
      **Never `This is the latest version.` and never `Solador <version> is
      available.` on a `./dev` build** — the first is a verdict nothing looked
      for, and the second is #353 back: an offer to install a release over a
      build that has no bundle for it to replace
      ([#308](https://github.com/Sassy-Dog/solador/issues/308)).
- [ ] **Update waiting mark** (#866, macOS; Windows is below). **Precondition:**
      the build that draws the mark is the *old* one, so install the first
      release that carries #866, then run this row once a later release is in
      the feed. A `./dev` build cannot show it, and neither can a release from
      before #866.
      **Pass:** launch that build and, **before opening Settings**, look at the
      overview's toolbar once the launch check lands (a second or two). The
      **Settings** gear carries a small amber dot, and hovering it, or reading
      it with VoiceOver, says `Settings — an update is waiting` rather than plain
      `Settings`. Open any tile's **Full view**: the gear there is dotted too.
      Open **Settings**: **About** in the list ends in an amber `Update`. Open
      **About** and click **Install**, wait for it to finish, then press
      **Done** (the gear is hidden while Settings is open) and look at the gear:
      no dot, name `Settings`; reopen Settings and About has no badge.
      They stay clear while the install is applied and waiting for the next
      launch. Relaunch onto the new version and click **Check for updates**: still
      no mark.
      **Fail:** no dot or tab badge while the Updates group reads `Solador <new>
      is available`; a dot while the group says `This is the latest version.`; a
      dot that is still there after an install that finished; a gear whose name
      stays `Settings` while dotted; the dot missing in a Full view; or the
      toolbar growing taller when the dot appears. **Not a fail:** an install
      that fails for any reason other than `the update is no longer offered`
      (the pre-install re-check erroring, the download, signature check, bundle
      replacement or installer launch failing) brings the dot and badge back,
      because the offer stands and Install is offered again. The `no longer
      offered` path (#909) is not hand-checkable: it needs the feed to drop the
      version between the launch check and the Install click, and the updater
      reads GitHub's `releases/latest` feed, which a tester cannot change. Its
      unit test, `a_withdrawn_offer_ends_the_install_but_keeps_the_reason` in
      `app/src-tauri/src/update.rs`, is the only coverage. The check still runs only at launch and on the
      button, so a newer release published while the app stays open marks
      nothing.
      **On Windows** Install closes Solador, so the mark cannot be watched
      clearing: after the first release carrying #866, launch an older install
      of it against a newer feed and check the dot, the gear's name and the
      About badge as above, then confirm they are gone after Install reopens
      Solador on the new version.
- [ ] **Screen** — open any tile's **View** → **Full view**, then click **Settings**
      and **Done**: you are back in that same Full view (not the overview), and
      **Escape** returns to the overview with focus on that tile's **View**
      button. On a **Machines** tile's Full view the host cards are painted
      (this machine's, and the seeded host's), the toolbar's **Settings** button
      is there, and the overview shows nothing under the attention bar:
      `Could not load the machine cards for the Full view.` or `Could not load the
      overview.` there is the fail (#646).
- [ ] **Screen** — make the window taller than its tiles and click **Fit window
      to tiles**: the height snaps to the tiles and the width does not change. In
      fullscreen the click instead shows `Couldn't fit the window: exit full
      screen first` under the toolbar.
- [ ] **Screen** — open the arrow beside it and choose **Autosize**: the window fits
      and the icon stays highlighted. Drag the window's side edge: the height
      follows the tiles and Autosize stays on. Enter and leave full screen, and move
      the window to a second display if there is one: still on. Then drag the bottom
      edge: the window stays where you put it, the highlight goes and a line says
      Autosize is off. No automated test drags a real window edge, or changes display
      on Windows.
- [ ] **Second terminal**, with the same `SOLADOR_STORE_DIR` exported —
      `target/debug/solador-app host list` prints the seeded host as
      `unpaired (plain HTTP)` and exits `0`: the command mode reached this
      instance over the hand-off socket. Quit the app and the same command
      exits `4`, `Solador isn't running`.

All nineteen ticked ⇒ every registered command round-tripped through the ACL and
the IPC transport, and the command line reached the app. **A zero, a `false` or
an empty string is a pass**: those are Rust's own unconfigured sentences, and none of them has a path to the DOM except a
successful `invoke`. What fails this test is a *missing line* or a blank panel.

⏱ **Extras** — only when you touched that surface. Each applies without a relaunch,
and that immediacy is itself the check on the corresponding wake:

| Touched | Do | Expect |
|---|---|---|
| `github_wake` / Repos / Runners | Settings → Sources → Add source → GitHub: name it, paste a fine-grained PAT, **Next**, **Next**, **Finish** (`settings_save_source` with `kind: account`). On the page it lands on, change the name and type a token, press another entry in the list, choose **Discard changes**, and open the account again | both panels fill within seconds of Finish. Leaving changed nothing: the page shows the saved name, and the token field is empty with "A token is stored". A second account added the same way starts from empty fields, and its Finish leaves the first account's token and organizations alone. `—` (not `0`) under LOCAL/WT for a repo absent from `~/Repos`. |
| `settings_save_source` (`kind: account`) / Remove source | open an account's row, **Remove source**, read the question (`Remove <account>?`), **Remove** | removes only that account and its token; the question named the repos that become unattributed, and the status line repeats them. The other account is untouched, and while it is set up the question offers no tile and reads `Its tiles stay on the overview, because another source still feeds them.` (only the last account offers a ticked `Also remove the GitHub Repos tile and the GitHub Runners tile`; remove the last account with the tick on and both tiles leave the overview) |
| `settings_remove_host` / `settings_remove_status_vendor` (#819) | first give one host a custom alert: the Machines tile's **View** → **Configure** → **Machine alerts** (`machine_save_alerts`), type a limit in that host's row and leave the row; or acknowledge a CPU/RAM warning from the Machines tile's **Details** on the dashboard (acknowledging is a dashboard control, not a Settings one). Then open a host's row (Settings → Sources → the host): **Remove** sits beside **Save changes**, not beside **Test**. On a **paired** host, press **Remove**, read the sentence, press **Cancel** (never confirm: that forgets its pin and deletes its token, and you would re-pair). On a throwaway **unpaired** host, press **Remove**, read the sentence, **Cancel**, then **Remove** again and press the confirm's **Remove**. Do the same read-and-Cancel on a status page's row, then confirm it on a throwaway one | the host's sentence names only what that host has: its token when one is stored, its pinned certificate only when it is paired, its alert settings only when it has an override or an acknowledgement (the unpaired host's never mentions a pin); focus lands on **Cancel**; **Cancel** changes nothing; a status page's sentence names the Service Health tile; the confirm's **Remove** deletes the row, and for a host with a stored token that token leaves the OS credential store (a failed delete says so in the status line). The unreadable-store wording (`any token it has is deleted…`, and `Not read` on the host's Sources row) has no manual step: nothing in this repo gives a reversible way to make the OS store refuse a read, so it is covered by the Rust tests `a_credential_store_that_will_not_answer_leaves_sentry_unread_not_absent`, `a_hosts_remove_prompt_names_only_what_it_has`, `each_host_row_says_its_token_state_in_the_remove_prompt` and `a_hosts_sources_row_does_not_call_an_unread_token_missing` |
| `settings_save_status_vendor` with an `id` (change in place), `settings_probe_status_vendor` on a stored address | on a scratch store with network access, Settings → Sources → **Add source** → **Status page**, type `https://www.githubstatus.com`, **Find components**, pick the first component, name it `Scratch`, **Add**. Open the new row, untick **Monitor this source**, then press **Change component…**. Without typing an address, read the picker and the name field, pick a different component, change the name to `Scratch two`, and press **Save**. Press **Back** and count the Status page rows in the Sources list. Open the row again, press **Change component…** and **Cancel** | **Change component…** finds the components at once, with no address typed; the name field already reads `Scratch` and the picker is on the component picked at Add. **Save** says `Saved Scratch two.` (an add says `Added …`), no notification follows the change (a changed component seeds afresh, so the new component is never announced as recovering from the old one's state), the Sources list still holds one `Scratch two` row (not two) with the new component under **Watching**, and **Monitor this source** is still unticked. **Cancel** changes nothing. Fail: `Added …` after a change, a second row, **Monitor this source** ticked again, an address field to retype, a picker that is empty or missing with no reason shown, or a banner such as `… recovered` / `… operational again` after the change (a false transition from the old component's status), or the old component's status under the new name |
| `settings_save_source` org input / `settings_set_account_org` / Runners | on an account's page, type an org into **Organization** and press **Watch**, then press its **Unwatch**. **Watch** an offered org, then press that org's **Unwatch** | the Runners panel fills within seconds, and empties just as fast — dropping to "no organizations selected — choose them in Settings → Sources → GitHub". Watching the same org from a second account is refused under the box with the owner named, the name stays typed, and nothing is saved |
| org **Unwatch** (`settings_set_account_org`, `selected: false`, #863; a fixture account with a fake token is enough, no org needs to exist) | with an account that watches two orgs (type `acme, beta` into **Organizations** in the steps that add it and **Finish**), on its page press **Unwatch** beside `acme`, then beside `beta` | **Pass:** after the first press `acme` leaves the list on the same frame, the status line says `Saved.`, `beta` is the focused control (Tab moves on from it, not from the top of the page); after the second the list reads `No organizations watched` and the **Runner organizations** heading holds focus. **Fail:** the org stays listed, focus falls to the top of the page (press Tab and see where it goes), the status line is blank, or an org is dropped that you did not press |
| `settings_set_repos_account` (#863; fixture accounts only, no real token needed beyond a typed placeholder) | add two accounts (**Add source → GitHub**, distinct names, each with a placeholder token), then track one repo by name on the first account (**Add a repo**, type `owner/name`, **Add … by name**). Remove that account (**Remove source**, read the question, **Remove**), then open **Repositories needing an account** from the Sources list. Leave the **Fetch all with…** picker on its placeholder and look at the button, then pick the second account and press it | **Pass:** the page lists the repo; the **Fetch all with…** picker reads `Pick an account` (never the surviving account) and the button is greyed until one is picked; after the press the status line reads `Moved 1 repo to <second account>.`, the page reads `No repo needs an account.`, its **Unattributed repos** heading holds focus, and the repo is listed on the second account's page under its owner. (With placeholder tokens the Repos panel cannot fetch it, so a fetch is not part of this check.) **Fail:** the picker is preselected, the button works with nothing picked, the repo stays listed or is on neither page, the status line is blank or says only `Saved.`, or focus falls to the top of the page |
| `settings_set_repo_account` through a repo's Configure… (#863; the same two fixture accounts and a repo tracked on one, or the repo left unattributed by the row above if you have not pressed Fetch all) | open the repo's **Configure…** (on its account's page, or on **Repositories needing an account**), change **Fetched by** to the other account | **Pass:** the status line reads `Saved.`, the repo leaves its old list and is listed under its owner on the other account's page, and **Fetched by** on its row there names that account. Picking **Unattributed** puts it back on **Repositories needing an account**. **Fail:** the repo stays where it was, appears on neither page, or the status line is blank |
| **the ACL** (`capabilities/`), `github::actions_url`, github.js | with the Repos panel populated, **click any repo row** — then **Tab** to one and press **Enter** | your default browser opens `https://github.com/{owner}/{repo}/actions`. For a repo that is `Waiting`, click its **dashboard** row too: it opens `.../actions/runs/{id}` (or the Actions page when several runs wait). Nothing happens ⇒ the grant or the scope is wrong; the webview console names the rejected URL. **This is the only check on the granted scope at the boundary** — step 11 |
| `open_about_link` (#870; the IPC boundary is not automated, and this row is the only coverage) | open **Settings → About** on any build and press **GitHub Repository**, **Report an Issue** and **Documentation**, one after the other, then **Tab** to one (on macOS, turn on System Settings → Keyboard → **Keyboard navigation** first, or use Option-Tab, because WebKit's Tab skips buttons otherwise) and press **Enter** | the default browser comes forward and loads, in a new tab or window, `https://github.com/Sassy-Dog/solador`, then `.../solador/issues`, then `.../solador#readme`, each the page its label names, and Solador's own window never navigates. Pressing a link and seeing nothing happen, or the cockpit's own window turning into a web page, is the defect; a blank status line proves nothing, because the opener does not wait for the browser: on macOS it only starts `/usr/bin/open`, and on Windows it hands the URL to the shell (`ShellExecuteExW`). The sentence `Solador could not open that link in your browser.` (in Settings' top bar, beside **Done**) appears only when that hand-off itself fails |
| the needs-approval notifier | with a PAT saved and the panel already populated, add a repo that has a run **parked at a deployment-protection gate** under Settings → Sources → GitHub (type its name into **Add a repo** on its account's page and tick it, or type its full `owner/name` and choose **Add … by name**) | one banner, `{repo} · needs approval`, within seconds. It must **not** repeat on later passes, and adding a repo with no gate must produce nothing — step 11. Then minimize that repo's owner in every GitHub Repos tile and do it again with another parked run: the banner reads `A repo needs approval`, with no repo, workflow or branch in it |
| `settings_discover_repos` / `settings_search_repos` | open a GitHub account under Settings → Sources, wait for the line under **Add a repo** to change from *Reading what this token can access…*, then type part of a repo name, press **ArrowDown** and **Enter**, then **Escape** | the line says how many repos the token can read; matches appear as you type with the match in bold and "N of M match" under them; Enter ticks the highlighted repo, which joins **Watched repos** under its owner's heading while the box keeps its text; Escape empties the box. Typing a full `owner/name` the token can't list offers **Add … by name** |
| `dashboard_minimize` | press the arrow on a GitHub Repos owner, on a machine and on a whole tile, then relaunch. On that Repos tile's page set **Minimized owners show** to **Nothing**, then open its **Detail** and **Full view** | each keeps only its line and is still minimized after the relaunch; with **Nothing** the owner reads `Minimized` in all three views, and opening it in one opens it in the others |
| `repoLayout` (`dashboard_save`) | a GitHub Repos tile watching repos from two owners → **View** → **Configure** → **Layout**: **Sections**, then back to **Cards**; open its **Full view** after each | Sections is one table with a header row per owner carrying its totals; Cards gives each owner its own box, small owners side by side. The Full view follows the tile each time, and the choice survives a relaunch |
| `agentRelease` on each host row (`settings_payload` → `connections_section` and `hosts_tab`, `agent_release_loop`, #489, #865) | Settings → Sources: the seeded host's row, then open it. Then, against a real agent with `\|$TOKEN` on `SOLADOR_SEED_HOST` | the row in the Sources list ends with, and the open host's editor carries, the same persistent line with **no Test press**. With no token (the default smoke run) it reads `Agent version — · not compared with releases`, because no health read can land. With a live agent it reads `Agent v<version> · …` and, while no `agent-v*` release has been published (the feed 404s), `no agent release published yet` in a muted colour — **never** `up to date`, and never amber or red. Amber appears only as `<release> available` beside a host whose CalVer is lower than a verified release. Terminal: one `agent release: …` line at startup, then hourly (`newest verified is …`, `none published yet`, or `the check failed: …`). A line that stays `checking for a newer release…` for more than a few seconds with a network means `agent_release_loop` never ran |
| `plans` on a host's row, and a host's plan cards (`host_plans_loop`, `settings_payload` → `hosts_tab`, `plan_usage::view`; **owed to the operator**: it needs a released agent that serves `/v1/plans`, on a host that opted in with `install.sh --plan-usage=claude,codex`, and no step here can be run without a sign-in there) | Record outcomes and wording only, never a figure: this repository is public. With an AI Usage tile on the overview and this machine's own **Plan limits** off: (1) add that host and wait up to a minute. (2) Open its row in Settings → Sources. (3) Turn **Plan limits** on here, signed in to the same subscription. (4) On the host, run the installer with `--plan-usage=off`, wait a minute, and reopen Settings | **Pass:** (1) the tile shows the host's plan with `from <host> · …m ago` under it and no warning, and no "isn't set up" line for that vendor. (2) The open host reads `Plan limits: Claude, Codex`, or the one that was turned on, with the reason in brackets after one that fails. (3) There is still one card for the subscription, and Settings says its limits aren't requested from here while the host has a current reading. (4) The line and the host's figures are gone, and this machine reads for itself. **Fail:** two cards for one subscription, an ID, a hash or an email anywhere on screen or in the terminal, or a line for a host that reports nothing |
| The `Sources · N` chip (`dashboard_view` over the `App::stored_secrets` snapshot, `settings_view` with route `setup`, `settings_add_host` / `settings_remove_host`, #871) | on the checklist's scratch store, whose seeded host has no token: (1) on the overview, read the amber chip at the end of the Needs Attention row and press it. (2) On the page that opens, press **All sources**, then **Add source** → **Remote host**, give it a name and address `100.100.100.101`, leave **Agent token** empty and press **Add Host**; press **Done**; read the chip, then press it. (3) Open the second host's row and press **Remove**, then the confirm's **Remove**; press **Done** and read the chip. (4) Open **Settings** → **Sources** again, open the seeded host's row, type any made-up **Agent token**, press **Save changes**, then **Done**. *Note, not a step:* a token deleted in Keychain Access, outside the app, is not counted until Settings is next opened, which is the decided trade-off | **Pass:** (1) the chip reads `Sources · 1` and opens Settings → Sources on a page headed `Sources that need setup` that lists only the seeded host's row, with no group heading and an **All sources** button. (2) The full Sources page returns; after **Add Host** and **Done** the chip reads `Sources · 2`, and pressing it lists both host rows. (3) The chip reads `Sources · 1` again. (4) The chip leaves the Needs Attention row: it never reads `Sources · 0`. **Fail:** a chip that waits for a relaunch or for Settings to be opened again after a save or a removal; `Sources · 0`; a page that lists a row that does not need setup; a heading with nothing under it; no chip ever appears after launch while the seeded host has no token |
| `settings_set_local_enabled` (#873) | on the checklist's scratch store (the seeded host from step 2, and This machine added as the checklist says): open Settings → Sources → **This machine**, untick **Monitor this source**, press **Done** and watch the Machines tile; relaunch with the same `SOLADOR_STORE_DIR` and open the row again; tick it, press **Done** and watch the tile; then open the row, untick it, press **Remove source**, read the question (`Remove This machine?`) and press **Remove** | **Pass:** on the untick the page's heading row reads **Paused**, and the local card leaves the Machines tile within a second while the seeded host's card stays; after the relaunch the row still reads **Paused**, its box is unticked and there is no local card; ticking brings the card back. The question offers no tick: with the shipped overview's one Machines tile it reads `Its tile stays on the overview, because another source still feeds it.`, because the seeded host feeds that tile. **Remove** takes the This machine row out of Sources and leaves the Machines tile. The ticked `Also remove …` offer, and what it does ticked and unticked, are the *Remove source offers its tile* row's (#834). **Fail:** a card that keeps updating while paused; a paused row that disappears on relaunch; a row left after **Remove**; a tick offered, or the Machines tile gone, while the seeded host is still in Sources |
| `settings_check_source` (#872) | on a scratch store, open Settings → Sources → **Add source** → Vercel, tick its part, type a made-up token and a team id, press **Finish**, then press **Check** at the top of the page it opens | the button reads **Checking…** and is disabled while pending, then a summary line (**Checked just now.**) and one line for the Vercel part: the vendor's refusal sentence for the made-up token, in the amber problem colour, never **Read OK**; the same line shows on the page under **Setup**. If nothing lands within 15 s the line reads Rust's sentence, **Still reading. The tile shows the answer when it lands.**, not OK. The row's status stays **Configured**. The steps show no **Check** button (remove Vercel, reopen it from **Add source**) |
| `settings_add_host` / `settings_save_host` probe (#856) | with `SOLADOR_SEED_HOST=name\|100.100.100.100\|7878` set, open Settings → Sources → **Add source** → Remote host, fill a second name, address `100.100.100.101` and any made-up token, press **Add Host**; then open that new host's row and press **Save changes** with the token left alone. Then **Add source** → Remote host again, fill a name, address `203.0.113.5` and a made-up token, leave **Check certificate** unpressed, and press **Add Host** | each line can take up to 5 s (the agent client's 5 s request timeout) to appear. The top-bar status reads `Added {name}. ✗ unreachable — host down or agent stopped`, and after Save changes `Saved. ✗ unreachable — host down or agent stopped`. The `203.0.113.5` host is unpaired and not on loopback or Tailscale, so nothing is sent and the status reads `Added {name}. ✗ not paired — the cockpit sends the token over plain HTTP only to loopback or Tailscale addresses; check this host's certificate and trust it`, wrapped over several lines in the top bar rather than scrolling sideways. All three rows exist (the probe is an answer, not a gate). Then wait about 5 s (the host is polled every second and a refusal publishes after two consecutive failures), close Settings and reopen Settings → Sources: the `203.0.113.5` host's row now reads `Not paired — not polled` in amber and the Sources badge counts it (an open Settings page is not repainted by a poll, so the reopen is required) (#857). With the token left empty on Add, the status is just `Added {name}.` |
| `settings_test_host` | press **Test** on the seeded host | `✓ <host> · agent v<version>`, or `✗ unreachable …`, or `✗ auth failed (401) …` with no token |
| pairing a TLS agent (`settings_probe_host_certificate`, the pinned client, **Re-pair**) | against a real agent with `SOLADOR_AGENT_TLS=1` (a fresh `install.sh` install): Settings → Sources → **Add source** → Remote host, fill name, address and the token, press **Check certificate**. Compare the fingerprint with `solador-agent tls-fingerprint` on the host. Note **Add Host** is disabled; press **Trust**, then **Add Host**. Then press **Test** on the new host. Finally, on the agent host, delete `solador-agent.tls.key` and `.crt` and restart the service, and watch the host | the probe shows a 95-character colon-hex fingerprint **identical** to the agent's, and *nothing is saved before Trust* (relaunch mid-flow: the host is not there). After Trust + Add the card fills with live figures, and **Test** reads `✓ …`. After the certificate is regenerated the host's card reads **the agent's certificate changed — re-pair it in Settings** (not "couldn't reach"), its Sources row and the editor header read **Re-pair needed** in amber and the Sources badge counts it (the row status is Rust's, from the live `certificate_changed` flag; close and reopen Settings after the card changes, since an open page is not repainted by a poll; the Rust test `a_host_row_says_re_pair_needed_or_not_paired_from_the_live_flags` also covers it), **Test** reads `✗ certificate changed…`, the edit form offers **Re-pair**, and re-running Check certificate → Trust → Save brings the card back. Against an agent with TLS **off**, **Check certificate** reads "answers plain HTTP" with no Trust button and Add Host stays enabled. A missing fingerprint, a Trust button on a plain-HTTP agent, or a card that keeps polling after the certificate changed is the defect this row exists to catch |
| the rules editor (`container_rule_add` / `_set` / `_move` / `_remove`, #613, #832) | a Containers tile's **View** → **Configure** → **Container Group Rules**: press **Add Rule** twice and type a different pattern into each, pressing **Tab** after each, press **↓** on the first, then set the (now second) rule's action to **Hide**, type `abc` into a Collapse rule's **Expected count** and press **Tab**, and **Delete** the rules you added: on one, press **Delete** once and **Tab** away, then press **Delete** twice on each | the new row appears with an empty pattern, saved on the click; after **↓** the two rules swap places and the arrow that cannot move any further (↓ on the last rule, ↑ on the first) is disabled, with focus staying on the moved rule; switching to Hide drops the group-label and expected-count fields; `abc` is refused under its field with `Skipped — rule N: Expected count must be a positive whole number, or blank for no expectation.` (N is the rule's number), the field still shows `abc`, and the saved count is unchanged after a relaunch; **Delete** asks first: the first press turns it into `Delete this rule?` and deletes nothing, moving focus away (**Tab**, a click elsewhere) puts `Delete` back, and only a second press on the armed button deletes the rule (Undo cannot restore a rule). Settings → Sources → This machine has no rules editor at all |
| a tile's settings page (`dashboard_save`, `page_sections`, #647) | the Machines tile's **View** → **Configure**. Read down the page. Under **Display** type a new *Tile name* and press Enter. Under **Other views** set *CPU core rows* to `3`, *When host cards don’t fit* to **Show as tabs** and *Row spacing* to `8` and press **Tab**; then set *CPU core rows* to `9` and press **Tab**. Press **Undo** in the top bar, then **Done**, and answer the question with the discard button. Open the tile's **Full view** | the page has the name and its three buttons, **Preview**, **Display**, **Layout**, **Other views**, then **Every Machines tile**. The preview is the live tile and takes the new name at once. Each change saves as you leave its field; `9` is refused with Rust's sentence under the field and stays there, and **Done** asks before dropping it. **Undo** names what it takes back. The Full view shows three core rows and, with two hosts and a narrow window, a tab bar; list rows sit 8px apart (less whatever Undo took back) |
| Into a tile's page and back | (1) scroll the dashboard until the last tile is in view, then its **View** → **Configure**, then **Done**. (2) Open the Machines tile's **Full view**, press **Edit dashboard**, change *Row spacing*, then **Done**. (3) **Edit dashboard** on the overview, **Configure** on a tile's edit strip, then Escape. (4) **Edit dashboard** → **Add tile** → any type, then **Undo** in the top bar, then **Done** | (1) Settings opens at that tile, marked in the list; **Done** comes back with the tile in view and focus on its **View** button, and editing is still off. (2) the Machines page opens and **Done** returns to the Full view with the new spacing. (3) the page opens and Escape returns to the overview, still editing. (4) the tile is saved at the end and its page opens; **Undo** removes it and the list shows its type as **Not on dashboard** |
| Edit strip arrows and width toggle (`dashboard.js` `handleAction`, `dashboard_save`, #869) | **Edit dashboard**, Tab to the first tile's **→** (on macOS, turn on System Settings → Keyboard → **Keyboard navigation** first, or use Option-Tab, because WebKit's Tab skips buttons otherwise) and press Enter until it reaches the last place; then Tab to the **Wide** button of a tile whose pressed size is not **Wide** and press it, then **Undo**. Then, with the mouse, click a tile's **→** once and, without moving the pointer, click again at the same spot; then move the pointer onto the tile's **→** at its new place and click it (#888) | the tile moves one place per press with the focus ring staying on its **→**, and on its **←** when it reaches the last place; **Wide** widens the tile at once and is shown pressed; **Undo** restores the old width. The first mouse click moves the tile once; the second, with the pointer still, does nothing (the strip now under the pointer belongs to another tile and is ignored, not acted on); after the pointer moves, the click moves the tile one more place. A second click that moves the neighbour back, or presses another strip control (**←**, **→**, **Hide**, a width button), is the fail |
| a failed `cockpit` read in a Machines tile's Full view (`dashboard::COCKPIT_LOAD_FAILED`, #667) | open a Machines tile's Full view while the `cockpit` command is failing (for example with the app's IPC unavailable, or a host list the read cannot build), then let it recover | the Full view shows Rust's sentence in the loading line's place, never a plain "loading"; when the next read succeeds the sentence goes and the host cards show |
| `panel_interval_save` / `panel_interval_clear` | **Settings** → **Refresh rates** → **Containers/VMs**: the field holds words (`10 seconds`, not `10`); type `1 second` and press Enter; then `30` (no unit); then `99999999999 hours`; then `30 seconds`, pressing Enter after each; then press **Use default** | the `1 second` is **refused**: one sentence under the field naming the source, its 5-second floor, why that floor exists and what you asked for; the field keeps what you typed and the status still reads `Using the default, 10 seconds`, because nothing was written. The bare `30` is **refused** with a sentence naming the accepted forms (`90 seconds`, `15 minutes`, `4 hours`). `99999999999 hours` is **refused** with `Not saved — … the largest cadence that can be stored` and never with `invalid value` or an overflow: the `text` argument reaching the command over IPC is covered only by this checklist (Rust's reading of it is unit-tested). `30 seconds` saves, the status becomes `Set to 30 seconds…` and **Use default** goes live; pressing it puts the status back to the default wording. A refusal that silently stores `5` instead is the defect this row exists to catch |
| `panel_interval_save` (GitHub) | **Settings** → **Refresh rates** → **GitHub**: type `5 minutes` and press Enter; open a GitHub Repos tile's page and read **Refresh rate**. Then set it to `30 seconds`, go back to the dashboard and watch the Repos tile's age | the row names both types of tile it applies to; `5 minutes` saves and the Repos page's **Refresh rate** reads `Set to 5 minutes…` (one rate, not one per tile). At `30 seconds` the repos are read again within about half a minute, not five. **Services** has a rate of its own and is unchanged, and at `5 minutes` a runner list 3 minutes old is not yet flagged stale (the window is 2.5 cycles) |
| a tile's link to its rate (`cadence::attach`, #858) | a GitHub Repos tile's **View** → **Configure** → **Refresh rate**: press **Change** | **Refresh rates** opens in the same window and is marked in the list, with the cursor in **GitHub**'s field, scrolled into view. If the field is not focused or is out of view, that is the fail (WebKit does not focus a clicked button; the `@webkit` Playwright specs cover WebKit's DOM behaviour for this, and this row remains the check of the native WKWebView shell) |
| search in Settings (`search::index`, `settings-search.js`) | open **Settings**, click the search box and type `quota` with Sentry added; press Enter. Then type `cadence`, press **↓** twice and Enter. Then clear it with the box's own **×**, type `zzz`, and press Escape twice | macOS neither capitalizes nor corrects what you type. The first opens Sentry's page with **Advanced options** open and the cursor in the quota field; the second opens **Refresh rates** at the result chosen; both keep the search and its results. **×** brings the list back. `zzz` says that nothing matches; the first Escape clears it, the second leaves Settings with no question |
| `runner_group_label_add` / `runner_group_label_move` / `runner_group_label_remove` | with runners showing, the GitHub Runners tile's **View** → **Configure** → **Group by labels**: type a label one of your runners carries (e.g. `runner-large`) and press **Add**; type the same label in other capitals and **Add** again; add a second label from **Seen on your runners** and press **↑** on it; then press **Remove** once on one and **Tab** away, and press **Remove** twice on each | the first saves on the click, and the row reads `carried by N runners`; the preview splits only the type where a runner carries it into `· <label>` and `· other`, every other type stays plain, and back on the dashboard a click on either group opens Detail onto exactly its runners, its Labels column highlighting the label that matched. The second is **refused** as already listed. **↑** reorders the list, and a runner carrying both labels moves to the group of whichever label is now first. **Remove** asks first (`Remove this label?`; **Tab** away after one press and `Remove` is back with the label still listed), then a second press removes it, and it puts the tile back to plain OS · architecture types once none is left, and Settings has no group-label editor at all. A count of `no runner carries this label` for a label that is on screen is the defect this row exists to catch |
| Actions billing (`settings_save_source` and `actions_billing`) | needs a fine-grained PAT created by an **organization admin**, resource owner the org, Organization permissions → Administration: Read only: **not run in CI or by the agent that built it, and no step here can be run without one**. Add source → **Actions billing**, **Next** with the organization empty, then with the token empty; then fill both, **Next** and **Finish**. Open the tile's **Full view** | each empty field is refused at **Next**, under the field, with its own sentence (`Enter the GitHub organization whose Actions billing to read.`, `Enter a billing token.`); the step stays and nothing is written. A saved pair is read in seconds, not at the next hourly pass: the tile shows this month's hosted minutes and net spend, a bar against the org's Actions budget (amber from 90%, red from 100%, labelled with whether the budget stops jobs; spend over a budget whose amount is $0.00 is a full red bar), a per-SKU breakdown, the top repos and a plain `usage through …` line, and **only in the Full view** a `HOSTED MINUTES PER DAY` line with one point per day from the 1st through the `usage through` day (a day with no usage sits on the floor; nothing is drawn past the report's newest day; on the 1st of a month it is the sentence `the daily trend starts on the 2nd` and no line, #771). The overview tile shows no chart. A token missing Administration: Read, or one an org admin did not create, reads as the red credential sentence naming both. The terminal never prints the token |
| GitHub Copilot (`settings_save_source` kind `copilot`, `poll_copilot_org`, `poll_copilot_personal`, #789; **owed to the operator**: the IPC boundary is not automated, and no step here can be run without an org admin's billing token and a personal Copilot plan; the readers have only ever been run against GitHub's documentation and invented fixtures) | Record outcomes and strings only, never a figure: this repository is public. (1) With Actions billing set up, add the **organization** part and read the AI Usage tile: record the live `product`, `sku` and `unitType` strings of the org `ai_credit` report (read the response once in a scratch terminal, not from Solador, which logs none of it) and whether credits used, included and billed agree with GitHub's billing page, and that the organization's `Additional usage` line on the Copilot card (its owner line reads `<org>`) lists every product the report names, with the product lines adding up to the note's `N credits used` (up to display rounding) (the live Copilot `product` string is still unknown; the one recorded string is `Code Quality`). (2) Confirm all four endpoints (the org and user `ai_credit` and `premium_request` reports) answer **200** to API version `2026-03-10`. (3) Confirm `discountQuantity` equals the included credits consumed that month. (4) **Billed to you**: with a fine-grained PAT carrying only User permissions → **Plan: Read**, expect a **200**; with that permission removed expect a **403**, and the card's `⚠` line names **Plan: read**. (5) On an **annual** Pro/Pro+ plan expect a premium-request line in the half's note; on a monthly plan expect none. (6) Read the 403 and 404 sentences for a wrong organization, a token from a non-admin, and a wrong username. (7) Remove **Actions billing** while the organization part is on, without a relaunch. (8) Run the whole session with the terminal open | **Pass:** (1)–(3) the strings are recorded, the three figures agree and the product lines add up to the note's credits used; (4) a 200, then a 403 naming Plan: read; (5) the premium line appears only on the annual plan; (6) each sentence names the right fix (an org's names Administration: read and an org admin, or the org and enhanced billing; a user's names Plan: read, or the username); (7) the organization's `Additional usage` line reads `—` on the same frame, before any poll, with no owner line (the organization is cleared with Actions billing, so nothing names it), with no figure, note or products left and `⚠ Additional usage: Actions billing isn't set up …` in the header (the half's name is its label plus its owner, and with no owner line the label alone), also on a tile scoped to another vendor, lighting the amber chip and never the tile's message; the Actions billing tile's own state is as it was; (8) the terminal shows no token, no URL with a credential and no response body, only the sentences above. **Fail:** a zero where a figure is unmeasured, a *figure* that survives Actions billing's removal, a row that vanishes with no `⚠` line, a Copilot *billing* half on the red Needs Attention chip, or any secret in the terminal. Neither Copilot billing half may raise the red chip: a Copilot `⚠` lights only the amber *AI Usage · check readings* one (the card's seat meter is a plan, and is covered by the next row) |
| GitHub Copilot plan row (`poll_copilot_personal` → `read_copilot_seat`, `copilot-plan`, #797; **owed to the operator**: the endpoint, `GET /copilot_internal/user`, is undocumented. One live outcome is recorded, on 2026-11-30: a fine-grained token whose resource owner is the employer that assigns the seat, holding no permission named for Copilot or billing, read the seat, and the card showed `Copilot · <plan>` with its meter, which the operator reported correct; the steps below are still owed) | Record outcomes and strings only, never a figure: this repository is public. On a Copilot seat an **employer** assigns, with **Personal** ticked (a fine-grained token, which needs no permission for Copilot or billing, plus your username): (1) read the AI Usage tile: the `Copilot · <plan>` card shows dollars used of the limit and the reset, and agrees with Copilot CLI's own usage screen. (2) At the limit, the card is red and Needs Attention lists it. (3) Only with **Billed to you** ticked too, on a token your own account owns with Plan: Read: the personal half's `Additional usage` line has `billed to <username>` under it, so a `$0.00` there does not read as "used nothing". (4) Untick both personal parts (or Remove source) without a relaunch. (5) Run the whole session with the terminal open | **Pass:** (1) the card and its `resets in …` note appear and the two figures agree; (2) a red card and a Needs Attention entry for the Copilot card; (3) the owner line names the account; (4) the seat meter and the personal half are gone from the card on the same frame; (5) the terminal shows no token, no URL and no response body. **Fail:** a zero where the seat has a limit, another account's figure under your username, a row that vanishes with no `⚠ Copilot · <plan>:` line (`⚠ Copilot:` before a plan is known), or any secret in the terminal |
| GitHub Copilot's **Billed to you** part (`settings_save_source` kind `copilot`, part `billed`, `copilot_personal_billing_enabled`; **owed to the operator**: the IPC boundary is not automated) | Record outcomes and strings only, never a figure: this repository is public. On a seat an **employer** assigns, read with a token whose resource owner is that employer, with **Personal** and **Billed to you** both ticked (as a store from before the two were split reads), so the header shows `⚠ Additional usage · billed to …: GitHub rejected the credential …`: (1) open **Settings → Sources → GitHub Copilot**. (2) Untick **Billed to you**, **Save changes**, then **Save and turn off**, without a relaunch. (3) Leave the page and open it again. (4) Quit and relaunch | **Pass:** (1) the page lists Organization, Personal and Billed to you, with both personal parts ticked; (2) the `⚠ Additional usage · billed to …:` line and the `billed to <username>` line are gone on the same frame, the `Copilot · <plan>` meter keeps its figure, the amber chip goes if that was the only warning, and the Sources row reads `Personal`; (3) only Personal is ticked, the page says a token is stored, and the username is kept; (4) the same after relaunch, and no `Additional usage · billed to …` warning comes back on a later pass. **Fail:** the seat meter blanks or reads loading, the token is asked for again or removed, or an `Additional usage · billed to …` warning after unticking |
| `actions_billing_save_alerts` (**owed to the operator**: the IPC boundary is not automated, and a billing-token tile cannot be exercised without an org admin's PAT) | the Actions billing tile's **View** → **Configure** → **Billing alerts**. (1) In **Spike multiple** type `1` and press Tab. (2) In **Spike multiple** type `2` and press Tab; in **Spike floor** type `0` and press Tab. (3) In **Spike floor** type `500` and press Tab. (4) In **Self-hosted repos** type `owner/repo` and press Tab. (5) In **Self-hosted repos** type `repo-one, Repo-Two` and press Tab. (6) Quit and relaunch, and reopen the same page | **Pass:** steps 1, 2's floor, and 4 are each **refused** with their own sentence under the field (multiple not above 1; floor not a whole number of minutes, at least 1; name without its owner), the typed text stays and nothing is saved; steps 2's multiple, 3 and 5 each save when you leave the field, with no refusal; after relaunch the fields read `2`, `500` and `repo-one, Repo-Two`. **Fail:** any refusal missing or worded as another's, a value saved on a refusal, or a value lost on relaunch. The live re-flag (a red `SPIKE` or `MACOS ON SELF-HOSTED` row and Needs Attention in the same frame, with no poll) needs data: a repo whose newest or previous report day has at least the floor in hosted minutes and more than the multiple times its prior-7-day average, or hosted macOS minutes on a repo you listed. A quiet org shows no row and that is not a defect; the rendering half is covered by the `--spike` and `--macos-on-self-hosted` fixtures. No desktop notification is sent for either rule |
| the Claude plan's status-line fallback (`plan_usage::refresh_status_line`, `claude-statusline.json`, #803; **owed to the operator**: the plan read can only be refused by Anthropic, and no step here can be run without a Claude Code sign-in) | Record outcomes and wording only, never a figure: this repository is public. With the Claude **Plan limits** part on and the status-line snippet from `docs/APP-INTERNALS.md` added to your own status-line command (a scratch `SOLADOR_STORE_DIR` is fine: set it for both), run a Claude Code session so the status line writes `claude-statusline.json`, then, a minute later (the figures wait for the next look at the account), read the AI Usage tile while the plan read is being refused with a 429 and the last successful one is over twice the cadence old. Delete the file and read it again (the header reads `⚠ Claude: Anthropic is rate-limiting this read` (`⚠ Claude · <plan>:` once a plan name is known)). Then wait out the backoff, or quit and relaunch to see the wait survive, and read it again once a read succeeds | **Pass:** with the file under 30 minutes old the header does not warn and the Claude row shows `5h` and `Week` meters and a note line naming Claude Code's status line and the file's age, on the overview tile's Claude card (under its meters), in the tile's Detail (list and table) and on the Full view; a window whose reset has passed is absent, not `0%`; with the file deleted the header warns, over the last plan read's figures or, with none, `—`. A relaunch inside the wait makes no request until it is over (`plan-schedule.json` holds the wait). After a successful read the line and the status-line figures are gone and the plan read's own meters show. **Fail:** a meter at `0%` for an absent window, a status-line figure that outlives a successful read, a request sent inside the wait, or anything but `rate_limits` and the write time in `claude-statusline.json`. Unticking **Plan limits** and ticking it again is not a relaunch: it clears the count and the wait, so it reads at once |
| Azure Cost (`settings_save_source`, a source with no key) | Add source → **Azure Cost**, tick **Cost export** and **Monthly budget**. **Next** on the export step with the storage account empty, then with the container empty; **Next** on the budget step with the budget empty; then type `0` as the budget, **Next** and **Finish**; then fill all three (storage account, container, a budget above zero), **Next** and **Finish**. On the page it opens, untick **Monthly budget**, **Save changes**, then **Save and turn off** | each empty field is refused at **Next**, under the field, with its own sentence (`Enter the storage account that holds the cost export.`, `Enter the container the cost export is written to.`, `Enter a monthly budget above zero.`), the step stays with what was typed, and nothing is saved. A budget of `0` is not blank, so it passes **Next** and is refused at **Finish** with `Enter a monthly budget above zero.`, drawn above the action row as well as in the top bar, and nothing is saved. Settings never asks for a key. With all three saved, the Azure Cost tile reads the export within seconds (not at the next four-hour pass) and draws the budget bar; and, only when Service health is itself added (`services::active_vendors` filters on it), Service health gains Azure. Unticking the budget removes the bar and leaves the export. Before Finish nothing is stored, and **Remove source** clears all three. A budget bar that needs a separate Apply, or an export that waits hours to be read after a save, is the defect this row exists to catch |
| Remove source offers its tile (`settings_save_source`'s `removeTiles`, #834; a fresh seeded store is enough, and no credential is needed) | (1) **Settings → Sources → Add source → Service health**, **Next**, **Finish** (the overview already has a Service Health tile, so Ready offers none). (2) On its page, **Remove source**, read the question, leave the tick ticked, **Remove**, then **Done** and read the overview. (3) **Add source → Service health** again: Ready offers `Add a Service Health tile`, ticked; **Finish**. On its page, **Remove source**, untick the tile's tick, **Remove**, **Done**, and read the overview | **Pass:** (2) the question reads `Remove Service health?` with a ticked `Also remove the Service Health tile`; after **Remove** the status line is `Service health removed. Removed the Service Health tile.` and the overview has no Service Health tile. (3) the unticked removal says only `Service health removed.` and the Service Health tile is still on the overview. **Fail:** the tile survives a ticked removal, goes with an unticked one, a status line that names no tile for a removal that took one, or a tick offered for a tile another source still feeds (add a status page under Sources first: the question then says the tile stays, because another source still feeds it) |
| usage providers | Add source → **Neon** (key, then organization ID), **Vercel**, and **Sentry** (pick **Usage** and/or **Scheduled jobs**, then the `org:read` token and slug once), **Finish** | sections appear in seconds, and Sentry Crons reads the same token. With only **Usage** picked, a Sentry Crons tile reads `Sentry's Scheduled jobs isn't set up — add it in Settings → Sources` (not a request for a token, which is stored); with only **Scheduled jobs** picked, the Usage tile has no Sentry section. To check the way back, open the Sentry row, tick **Scheduled jobs** and **Save changes**: the tile reads `reading monitors…`, then the monitors (a silent keychain at that moment is covered by a unit test, not this row). Unticking one part later keeps the token for the other, and **Remove source** clears it. Unticking **Scheduled jobs** later and pressing **Save changes** asks `Turn off Scheduled jobs?` with a ticked **Also remove the Sentry Crons tile**: left ticked, the save takes the tile off the overview (it no longer reads `isn't set up`); unticked, the tile stays and reads that. A key with **no org id** renders `—` on both figures, never `0.0 CU-h`. Before Finish nothing is stored: **Cancel** from either step leaves no key and no ID, and **Remove source** on the row clears both |
| `machine_save_alerts` | the Machines tile's **View** → **Configure** → **Machine alerts**: in the **All machines** row set RAM warning/critical to `90`/`98` and leave the row; then type a limit of its own in one machine's row and leave it; then type a warning above its critical limit in that row and leave it; put it right, then press the row's button to follow **All machines** again | nothing saves while you move between the four fields of one row; the row saves when you leave it, and the next Machines frame uses the saved limits for meter colors, row dots and attention counts; another host's override stays independent. The wrong order is refused with Rust's sentence under the row and the typed numbers stay. Saved choices survive reopening the app |
| `machine_acknowledge_warning` | open a machine with a CPU/RAM warning in Details, acknowledge that metric, relaunch, then clear it from the same details (try Table and List) | the warning alone leaves Needs Attention, its reading stays amber with a ✓ beside the value, and the saved choice survives relaunch. A critical reading still needs attention and has no ✓. Other metrics/hosts still alert. Clear restores warning attention; a failed save leaves the prior choice visible and retryable |
| `machine_set_volume_hidden` | hover a machine on the Machines tile and press the Disk strip's **Hide**; expand a machine with two or more volumes in Details, press **Hide** on one, relaunch, then **Unhide** it; then untick and re-tick a volume on the Machines tile's page, under **Volumes shown** | the volume leaves the Detail table, the Disk strip and the Hosts panel card on the same frame, and a hidden full volume stops counting toward attention. The choice survives relaunch, Unhide restores it everywhere, and a failed save leaves the previous list in place |
| a tile's Full view: a scope that keeps nothing (`tileEmpty`, #656) | add a **Repos** tile scoped to *Attention* while every repo is healthy (or scoped to one repo that you then remove from the account), then open its **Full view** | the tile's own sentence (`This resource has no current reading…` / `No attention items in available readings.`) shows once under the title row, never the source's setup or loading message twice |
| a tile's Full view: no previous rows when switching from tile to tile (#640, #656) | open one Repos tile's **Full view**, **Escape**, then open a second Repos tile's (a different scope) | the second view shows its own rows, never the first tile's. A real tile read answers within one round trip, so the loading line and a reading that arrives after the switch cannot be seen by hand; `dashboard.spec.js` covers both with a held read |
| a tile's Full view: the panel commands' `tile` argument (`cockpit` here; the other ten take it the same way) | with the seeded host from step 2: **Edit dashboard** → **Add tile** → **Machines**, set **Show** to *This machine* on the page that opens, **Done**, **Done editing**; open that tile's **View** → **Full view** (or **View** → **Detail**, then **Full view**), then **Escape** | the host grid holds only this machine's card, titled with the tile's name, with `Scope: This machine.` under the title row and no `No hosts configured` line. Escape returns to the overview with focus on the tile's **View** button. The seeded host's card in that view, or a refusal sentence on screen, is the defect this row exists to catch |
| `settings_set_show_window_size` | Settings → **Window** → tick **Show the window size**; resize the window; **Done**; open a tile's **Full view**; untick it; tick it again and relaunch | a pill reading `width × height` appears next to the top-right controls the moment the box is ticked, follows every resize, and stays in the overview, the Full view and Settings without shifting the bar or tiles. Unticking takes it away at once, and after the relaunch it is back. A pill that only appears after **Done**, or a toolbar that shifts when it does, is the defect this row exists to catch |
| `window_chrome` / `capabilities/macos-titlebar.json` (macOS; see [The title bar](#the-title-bar)) | look at the overview, a tile's **Full view** and Settings. Drag the window by the empty bar (on the overview and in the Full view), then by Settings' heading. Double-click the empty bar, then double-click it again. Click **Fit window to tiles**, **Edit dashboard**, **Settings** and **Done**. Scroll a page that is taller than the window and drag by the bar again | the three traffic lights sit in the 40px bar, with a clear gap before the overview's attention chips (or the Full view's **Overview** button, or Settings' logo). There is no window title, app icon or app name on the overview/Full-view bar; Settings has its own heading in that place. Each drag moves the window by the distance dragged. The first double-click maximizes the window and the second restores it. Tauri's drag script does this itself, whatever System Settings' *Double-click a window's title bar to* says. Neither double-click selects any page text. Each button does its own job, and the window does not move. **Fit window to tiles** leaves the same gap under the tiles as at the sides. Scrolled, the bar stays at the top and still drags. A refused drag (a missing grant) shows as a bar that does nothing; the webview's console names the refused command. Checked on macOS 27.2 on 2026-12-02 in a credential-free scratch build. The scrolled drag was checked only in Chromium, because a fresh store's pages are not taller than the window |
| the title bar on Windows (`window_chrome` answers `titleBar: null`) | launch on Windows and look at the overview and Settings | the native title bar reads **Solador** above the page, unchanged. The overview's toolbar under it has the attention chips on the left and the actions on the right in its 40px band (Settings has its own heading beside the logo), with no gap left for traffic lights. Not yet run: Windows is unverified |
| `openclaw_wake`, and OpenClaw on the steps (`settings_save_source` kind `openclaw`, #867; a placeholder gateway is enough) | Settings → Sources → Add source → **OpenClaw**. On the **Gateway** step read the line that leads it, then press **Next** with the **Gateway URL** empty. Type `ws://gateway.invalid:7878`, leave the token empty, **Next**, **Finish**. Then, on OpenClaw's page, press **Remove source**, read the question (`Remove OpenClaw?`), and **Remove** | the step leads with `The gateway’s ws:// or wss:// address, from a gateway whose controlUi.allowedOrigins permits this host.` without opening anything, and **Next** with the URL empty stays on the step with `Enter the gateway’s ws:// or wss:// address.` under the field and nothing saved. The empty token is never refused. Finish answers `OpenClaw saved.`, and the OpenClaw panel moves to `connecting…` (amber) within a second or two, then to a disconnect reason, since nothing answers at that address (with a real gateway, the pairing banner or green AGENTS/CRON/CHANNELS rows). The Status and Device Pairing group sits under the steps and under the page. **Remove** answers `OpenClaw removed.`, the row goes and the session returns to idle. **Device ID** reads the same 64 characters after the source is added again, because the device key survives a removal. A **Save** button beside the URL, a bearer-token field with its own **Save** and **Clear**, an answer of `Saved.`, a session still pointed at the old address after Finish, or a changed Device ID after Remove and add are the defects this row exists to catch |
| OpenClaw's saved token (`settings_save_source` `forgetKey` and `reuseUrl`, #911; a placeholder gateway and token are enough) | Settings → Sources → Add source → **OpenClaw**. Type `ws://gateway.invalid:7878`, type any placeholder in **Bearer token (optional)**, **Next**, **Finish**. Open OpenClaw's row: read the line under the token field, and note **Forget the saved token** below it. Change **Gateway URL** to `ws://other.invalid:7878`, leave the token empty. Read the warning, try **Save changes**, then tick **Send the saved token to this address** and **Save changes**. Tick **Forget the saved token** (the token field locks), **Save changes**. Leave the page and open it again | the line says `A token is stored. Leave this empty to keep it.` and the **Forget the saved token** tick shows with it. After the URL change the page shows `The saved bearer token would be sent to this new gateway address. Tick the box to send it there, or choose to forget the saved token.` and **Save changes** stays disabled until the box is ticked, then answers `OpenClaw saved.`. Forgetting answers `OpenClaw saved.`; the last time the URL is still `ws://other.invalid:7878`, the line under the token field is gone and there is no **Forget the saved token** tick, and **Device ID** is unchanged. A save that works before the box is ticked, a token still stored after forgetting, a changed or missing URL, or a changed Device ID are the defects this row exists to catch |
| a live agent | re-run step 2 with `\|$TOKEN` appended to `SOLADOR_SEED_HOST` | the host card fills with live figures and a green dot |

### Procedure

1. **Remove the offline fixtures.** This is not optional:

   ```bash
   rm -f app/ui/sample*.json
   ```

   `app/ui/app.js` falls back to `fetch("sample.json")` whenever `window.__TAURI__`
   is absent — and `containers.js` falls back to `sample-containers.json` the same
   way, which the glob above covers. If a fixture is sitting there from a
   Playwright run, a completely
   broken IPC boundary still paints a full, plausible, green-dotted card — the one
   failure mode that looks exactly like success. With the fixtures gone, nothing
   can paint the card except a successful `invoke` round-trip.

2. **Launch against a scratch store, with a distinctive host name** — a second,
   independent discriminator, since the fixture hard-codes `ubu-01` and so does
   every seeded example. `SOLADOR_STORE_DIR` is what makes the run repeatable:
   seeding is a no-op when the address is already configured, so a smoke run
   against the *real* store would silently reuse the host from last time — and its
   name — instead of the one you just passed.

   ```bash
   SOLADOR_STORE_DIR=$(mktemp -d) \
   SOLADOR_SEED_HOST="smoke-$(date +%H%M%S)|100.100.100.100|7878|$TOKEN" \
     cargo run -p solador-app
   ```

   A scratch store has no sources. Once the window opens, add the one steps 6
   and 10 read: **Settings → Sources → Add source → This machine → Finish**.

   Leave `$TOKEN` unset to exercise the zero-setup case below; set it to the
   agent's real bearer token to exercise the live one.

   Use `cargo run`, not a binary you built earlier: `generate_context!()` embeds
   `app/ui` into the executable at compile time, so an edited `app.js` that was
   never recompiled is simply not the frontend under test. (Confirmed the hard
   way — a deliberately broken `invoke` name still passed until the rebuild.)

3. **Read the terminal.** A successful round-trip prints exactly once:

   ```
   cockpit: first frontend request (1 host(s), 968pt)
   ```

   Every failure this test hunts has the same shape from inside Rust — a
   rejected ACL, an unregistered command, a CSP break that stops `app.js` before
   it ever calls `invoke` — so that one line separates a working boundary from
   all of them, and it does so on a machine whose screen you cannot see (a
   headless CI box, a locked Mac). It does **not** say what the frontend then
   painted, which is what step 4 is for.

4. **Read the card**, after ~3s (each host is polled once a second, and a failed
   poll is debounced two ticks).

5. **Click Settings**, then read the terminal again. One click is the whole
   check for the settings command surface, and it prints the same kind of
   one-line, screen-free signal step 3 does:

   ```
   settings: first frontend request (1 host(s), 6 repo(s))
   ```

   The counts are the store's own — the host you seeded in step 2, and the
   seeded portfolio — so the line proves the round-trip *and* that it read the
   real store rather than a default. The Hosts tab should list that host by the
   name you passed, with **No token** or **Token stored** matching what you set
   `$TOKEN` to. Pressing **Test** on it exercises `settings_test_host`; Add Host and Save
   changes run the same probe after saving: expect
   `✓ <hostname> · agent v<version>` against a live agent, `✗ unreachable —
   host down or agent stopped` against a dead one, and `✗ auth failed (401) —
   check token` with no token set. **Done** returns to the cockpit.

6. **Back on the cockpit, read the terminal once more** for the containers
   command's own one-line signal (it prints on the panel's first request, which
   happens at load — so it is usually already there):

   ```
   containers: first frontend request (0 section(s))
   ```

   The section count is 0 on a scratch store, whose first request comes before
   This machine is added. It is 1 on a store with This machine added and no
   reachable agent, and 2 once a host has answered `/v1/containers`. Below the host grid, the **Containers /
   VMs** heading should carry a `N total · N up · N stopped` line and a
   **THIS MACHINE** section listing whatever docker/podman/tart report here — or
   the sentence `no container runtimes` if none are installed, which is a pass:
   that string is `containers::view`'s and has no path to the DOM except a
   successful `invoke("containers")`. The first pass can take up to 10s (the
   panel's cadence), so give it a tick before reading it as broken.

7. **Read the terminal once more** for the two GitHub panels' own one-line
   signals (they print at load, alongside the containers one):

   ```
   repos: first frontend request (6 repo row(s))
   runners: first frontend request (4 runner row(s))
   ```

   **Zero rows on both is still a pass for the boundary** — with no GitHub
   token in the scratch keychain both panels render `connect a GitHub token in
   Settings`, and that sentence is `github::repos_view`'s with no path to the
   DOM except a successful `invoke`. Expect `loading…` for the first moment
   either way: until a pass has read the keychain the panels cannot say whether
   a token exists, and the setup instruction appears only once one has looked. What the counts add is the *second* thing:
   a non-zero repo count proves the loop read the seeded portfolio out of the
   real store rather than a default, exactly as step 5's counts do.

   To exercise the populated path, add an account under Settings → Sources →
   Add source → GitHub with a fine-grained PAT (Actions, Contents, Issues and Pull requests, all read-only, plus org
   self-hosted runners read for the Runners panel). It applies without a
   relaunch — Finish (`settings_save_source`) wakes the loop — so the panels should fill
   within a few seconds rather than on the next GitHub poll, and that
   immediacy is itself the check on `github_wake`. Then remove the account (its row,
   **Remove source**, then **Remove** on the `Remove <account>?` step) and watch
   both panels drop back to the connect line just as fast. With one account the
   step offers, ticked, to remove the GitHub Repos and GitHub Runners tiles too:
   leave it ticked and both tiles leave the overview with the account; untick it,
   then **Remove**, to see the panels drop back to the connect line.

   The Repos table is where the "—"-vs-`0` rule is visible: a repo not checked
   out under `~/Repos` shows `—` in LOCAL and WT while one that is shows real
   counts, and neither ever shows a zero it did not read. A PAT missing the
   Issues scope shows `—` under ISSUES, one missing the org's Projects
   permission `—` under READY, with the repo still green — a missing
   permission is not an outage.

8. **Read the terminal a last time** for the Usage, AI Usage and Azure
   Cost panels' own one-line signals (all print at load, alongside the others):

   ```
   usage: first frontend request (0 provider section(s))
   ai_usage: first frontend request (0 plan section(s), 0 API spend section(s))
   azure_cost: first frontend request (headline: false)
   ```

   The dashboard reads these payloads itself, so those lines do not prove the
   commands are registered. To prove that, add an AI Usage tile and open its
   **Full view**: an unregistered `ai_usage` command leaves it on its failure
   line, and an upgrade from a store with a saved Usage tile, or with the
   Anthropic and OpenAI tiles an earlier build wrote, should already have one
   (`StoreData::merge_ai_tiles` leaves none of those two behind).

   **Both zero/false is still a pass for the boundary.** With no Neon key and no
   Sentry token in the scratch keychain the Usage panel has no section —
   they are *absent*, deliberately, not blank, and the panel says what to add —
   and with no storage account the Azure panel is the single sentence `Add an
   Azure storage account in Settings`. That sentence is
   `azure::UNCONFIGURED_MESSAGE`'s and has no path to the DOM except a successful
   `invoke("azure_cost")`. It is preceded by `reading export…` until the first
   pass has read the saved export location — same rule as the GitHub panels
   above.

   A scratch store has no sources, so the AI Usage panel starts as the sentence
   `No AI usage yet — add Anthropic or OpenAI in Settings → Sources → Add source`,
   which is also a pass. While a seeded host with a token has not answered it reads
   `No AI usage yet — <host> hasn’t answered` instead, for good if that host does not
   exist. To read its rollups, open that path, pick **Anthropic**, leave only
   **Local usage** ticked and press Finish (on a source already added: **Save
   changes**, then answer its question if a part was turned off). That part needs **no credential at
   all** to populate: it walks `~/.claude/projects` on this machine. On a machine that has
   run Claude Code, expect `LAST 5H` and `LAST 7D` token counts under `THIS
   MACHINE`, a `TOP PROJECTS (7D)`
   list, and a `Claude Code · N today` trailing label within one rollup cadence (a minute by default). On one that
   has not, expect `no ~/.claude/projects` in the footer with `no usage data`
   above it — also a pass, and the two are different Rust sentences. On the
   overview, the AI Usage tile keeps a `Claude Code` row either way. With no
   `~/.claude/projects` it reads `—` followed by `no usage data` in muted text on the same line (the
   row's hover title carries it too); with logs that hold no Claude Code use in
   the last 7 days it also reads `—`, followed by `no Claude usage in the last 7
   days`. **Fail:** no
   `Claude Code` row while **Local usage** is ticked, or a `0 today` in either
   state.

   To exercise the provider half, open Settings → Sources → Add source →
   **Neon**, paste an organization API key, leave the organization ID empty
   first, press Finish, and repeat with **Vercel** (token, team ID) and with
   **Sentry** (both parts, one `org:read` token and slug). None of them
   writes anything before Finish: press Cancel after typing a key and an ID and
   check the keychain and `store.json` hold neither, and that **Remove source**
   on the saved row clears the key and the ID. All of them apply without a
   relaunch — Finish (and Remove source) wakes the usage loop *and* forces
   its provider half — so the sections should appear within seconds. That
   immediacy is itself the check on the wake. A key with no org id is the
   interesting case: the section appears, both figures render `—`, and the panel
   header says `⚠ Neon: Add your Neon org ID in Settings` — never a fabricated
   `0.0 CU-h`, and never an unattributed warning that could have come from any
   of the three sections.

   To exercise the plans, on a machine signed in to Claude Code, open
   **Anthropic** under Settings → Sources (or Add source → **Anthropic**, on a
   store that has not added it), leave only **Plan limits** ticked, and press
   Finish, or **Save changes** and then **Save and turn off** on its page.
   Nothing may read the sign-in before that, the tile must have
   no `Claude Code` row, and the overview must hold one AI Usage tile. Within a poll the
   AI Usage panel's first block is `Claude · <plan>` (the name Claude Code itself
   displays; `Claude` alone when its profile names none) with one meter per
   limit the reply carries: on a verified Ultra plan, `Week` and `Week ·
   <model>` and **no `5h` meter**. Once a tenth of the week has passed each
   meter has a pace tick and a note under it (`resets in 3d 5h · on pace for
   76%`), and the row's verdict is the tightest of them. On an Enterprise seat
   expect one full-width `Budget` meter (`$312 / $500 · 62%`), no tick, and
   `no reset date reported`. The AI Usage tile on the overview shows the same
   meters as a card, the plan's verdict in its value slot, and the token
   counts folded into one `Claude Code` row (`N today`, or `—` followed by its
   reason in muted text on the same line, with the hover title carrying it too, while the logs are loading, missing or empty) once **Local usage** is
   picked too. **Plan limits** under **OpenAI** adds the Codex plan to the same
   tile, after Claude's, and adding OpenAI after Anthropic must not add a second
   tile. **GitHub Copilot** is a third source on the same tile, with its own
   smoke row in the table above. **API key** takes an Admin key, which must land in the OS credential
   store and never in `store.json`, and the tile gains `Anthropic API spend
   (MTD)` or `OpenAI API spend (MTD)`, each only for the vendor whose key was
   saved, and removing one vendor's source hides only that vendor's figure; these
   readers have only ever been run against the vendors' documentation, so the
   first real key is the first live test. None of this has
   automated coverage across the IPC boundary; the fixtures behind the e2e
   suite (`--dump-ai-usage`, `--plan-edges`) are Rust's, not
   the live reply's.

9. **Read the terminal for the OpenClaw panel's own one-line signal** (it prints
   at load, alongside the others):

   ```
   openclaw: first frontend request (trailing: "")
   ```

   An **empty trailing label is a pass for the boundary.** With no gateway URL
   in the scratch store the session never starts, the runtime stays *idle*, and
   the panel is the single muted sentence `add a gateway URL in Settings →
   Sources → OpenClaw` — which is `openclaw::IDLE_HINT`'s and has no path to the DOM
   except a successful `invoke("openclaw")`. Idle is deliberately not
   "disconnected": nothing was attempted.

   To exercise the live path, put a gateway URL under **Settings → Sources → OpenClaw**
   (`ws://host:7878` or `wss://host`; Add source → OpenClaw for a new source, or the OpenClaw row's
   page) and press **Finish** or **Save changes**. It applies without a
   relaunch — the save cuts the *session* short, not a sleep — so the panel
   should move to `connecting…` (amber) within a second or two, and that
   immediacy is itself the check on `openclaw_wake`.

   The first connect against a gateway that has never seen this device is the
   interesting one: expect the amber **pairing banner**, `device pairing
   required`, and a selectable `openclaw devices approve <requestId>`. Run that
   command on the gateway host, then press **Retry now** in Settings rather than
   waiting out the 15s pairing backoff — the panel should go green and fill with
   AGENTS / CRON / CHANNELS rows. A gateway that rejects the upgrade instead
   (`controlUi.allowedOrigins` not permitting this host) shows a **red**
   connection line naming the rejection, which is the right answer and also a
   pass for the boundary.

   Settings → Sources → OpenClaw should show a 64-character **Device ID** once a key
   exists, or `Device key is generated on first connect.` before one does — and
   never a blank row, which would claim an identity that has not been minted.

10. **Read the local card**, at the head of the host grid. It should carry this
   machine's name (hostname minus `.local`), a green dot, live CPU and memory
   that change between ticks, and — on macOS — a `Pressure:` word (`normal`,
   `warning` or `critical`, from the kernel's level) and a RAM meter coloured by
   it rather than by how full it is. A platform with no level reads `Pressure: —`:
   the card says so rather than painting a permanently green 0%. Disk and network
   read `—` for the first tick only, then real rates.

11. **Exercise the two seams that leave the app** — the only two, and the only
    ones that need a credential. Both are ⏱ extras, not part of the
    credential-free pass above, but **step 11a is not optional after any change
    under `src-tauri/capabilities/`**: it is the sole check that the granted
    scope is enforced at the boundary rather than merely written in a file.

    **11a — tap to open (the ACL).** With a PAT saved (step 7) and the Repos
    table populated, click any repo row. Your default browser should open
    `https://github.com/{owner}/{repo}/actions` for that repo. (On the
    **dashboard** a row opens Detail instead, except a `Waiting` one; see
    below.) Then press
    **Tab** until a row takes the focus ring and press **Enter** — same result,
    because a click-only target is one a keyboard cannot reach.

    Nothing happening is the failure, and it has exactly two shapes worth
    telling apart: **Inspect Element** → Console shows
    `opener.open_url not allowed` (the permission is missing from
    `capabilities/default.json`) or a `Forbidden URL` error naming the URL (the
    permission is there and its *scope* rejected it). A row that is not
    clickable at all is neither — that is `row.url` missing from the payload,
    i.e. a Rust-side regression the unit tests should have caught.

    The dashboard's waiting-run half is the same step with a run parked at a gate
    (#541): click the repo's **`Waiting`** row on the Repos tile. The browser
    should open `https://github.com/{owner}/{repo}/actions/runs/{id}` when one
    run is waiting, or the repo's Actions page when several are, and the
    pulsing dot should stop being the only sign. A `Forbidden URL` error here
    means `/actions/runs/*` is missing from the scope.

    The negative half cannot be clicked, only reasoned about: the granted scope
    admits those two shapes of github.com URL and nothing else (the glob's `*`
    also spans `/`, `?` and `#`, as the one before it did, which is why the
    host and scheme are literal and Rust composes every URL), which
    `actions_url_is_the_only_shape_the_granted_scope_admits` asserts against the
    real file. The About page's links are not in that scope either: they open
    through `open_about_link`, from Rust (see the `open_about_link` rows of the
    command table and the smoke table above).

    **11b — a needs-approval banner.** The transition rule is unit-tested
    (`src/github/notify.rs`); what is not is delivery. Forcing a real transition
    without a real gate is the awkward part, and the trick is that the watch is
    **per process and already seeded** by the pass in step 7: any repo added
    *after* that is diffed against a baseline that never contained it.

    So — with the panel already populated — add a repo whose CI has a run parked
    at a deployment-protection gate under Settings → Sources → GitHub. Saving wakes the
    loop, and the pass that first sees the gate is not the seeding pass, so it
    delivers: one banner reading `{repo} · needs approval`, body
    `{workflow} · {branch} is parked at an approval gate.` Watch two more passes
    go by (a minute at the default interval) and confirm **no second banner** —
    the alert is on the transition, not on the state.

    The banner is attributed to **Solador**, and it is the app that claims that
    identity — not the plugin. `tauri-plugin-notification`'s desktop path calls
    `notify_rust::set_application("com.apple.Terminal")` whenever
    `tauri::is_dev()`, and `is_dev()` is `!cfg!(feature = "custom-protocol")` —
    a feature the **Tauri CLI** enables and this repo does not have, so it is
    true in `./prd` too. `claim_notification_identity` (`main.rs`) therefore
    takes the identity first, in the `setup` hook ahead of the app handle;
    `set_application` is `call_once`, so the plugin's later call is refused and
    discarded.

    > **This was a dropped notification, not an attribution nit** — corrected
    > 2026-08-13 after the operator reported banners arriving with no message.
    > macOS authorises delivery against the *posting* bundle, so the banner
    > inherited whatever Terminal.app had been granted; on a machine whose
    > operator uses a different terminal, that is nothing, and Terminal.app
    > never appears in Notification settings to grant it. Measured on that
    > machine, same title/body/bundle, one process each: posted as
    > `app.solador.desktop` the banner rendered in full, posted as
    > `com.apple.Terminal` **it did not appear at all**. It also meant the
    > operator's own per-app "Solador" notification settings never governed the
    > app. The previous text here called this expected and pointed at
    > [#15](https://github.com/Sassy-Dog/solador/issues/15); packaging would not
    > have fixed it.

    If macOS Focus is on, or notifications are denied for **Solador**, delivery
    is a silent no-op with nothing on the terminal either; check
    System Settings → Notifications before concluding the code is wrong. A
    failed claim is logged (`could not claim the notification identity …`) —
    and is not benign, because `call_once` fires either way and leaves the
    library on its own `com.apple.Terminal` fallback.

### Pass

The terminal prints the `cockpit: first frontend request …` line above, and the
window shows a **Hosts** heading and one card carrying the host name you passed
in step 2, plus **any one** of:

- **the host card rendering live agent data** — CPU / memory / GPU / disk /
  network values that keep changing between ticks, next to a green connection dot;
  or
- **the text** `Couldn't reach the agent. Check the host is up and the agent is
  running.` where the CPU model would be, with `—` for the CPU value and a red dot
  (the agent is down or unreachable); or
- **the text** `No agent token configured for this host. Add one in Settings.` in
  that same slot (no token configured — the zero-setup case).

All three are equally good evidence, and that is the point: **every one of those
strings is produced in Rust** — `AgentError::user_message` in
[`crates/agentclient`](../crates/agentclient), `pending_card` in
[`crates/viewmodel`](../crates/viewmodel), or `host_card`'s formatted numbers — and
none of them has any path to the DOM except a successful `invoke("cockpit")`
round-trip. **You do not need a reachable agent to pass this test.** You need a
working boundary.

Step 5 passes when the `settings: first frontend request …` line prints with the
store's real counts and the Hosts tab names the host from step 2 — the same
argument, one command over: every string in that view is `settings::view`'s, and
its only path to the DOM is a successful `invoke("settings_view")`.

Step 6 passes when `containers: first frontend request …` prints and the panel
carries a heading, a rollup line and at least one section — the same argument a
third time: `"Containers / VMs"`, `"no container runtimes"` and every count are
`containers::view`'s, reachable only through `invoke("containers")`. An empty
machine passes; a missing panel does not.

Step 7 passes when both `repos:` and `runners: first frontend request …` print
and both panels carry a heading plus *either* their table or the connect-a-token
sentence — the same argument a fourth and fifth time. A missing panel does not
pass: both stay hidden until a payload arrives, deliberately, so a broken
boundary cannot masquerade as an unconfigured one.

Step 8 passes when `usage:`, `ai_usage:` and `azure_cost: first frontend request …` all
print and each panel carries a heading plus *either* its content or its
zero-credential state — the same argument a sixth to eighth time.

Step 9 passes when `openclaw: first frontend request …` prints and the panel
carries a heading plus *either* its runtime sections, its connection line, its
pairing banner, or the muted `add a gateway URL in Settings → Sources → OpenClaw` hint —
the same argument a ninth time. Every one of those strings is
`openclaw::view`'s, reachable only through `invoke("openclaw")`. A machine with
no gateway configured passes; a missing panel does not.

Step 10 passes when the **first** card in the grid is this machine, named after
this machine, with a green dot. It is the one card a seeded host can't produce,
so it is also the cheapest read on the whole procedure: a grid that leads with
`ubu-01` means the local sampler never started, step 1 was skipped, or This
machine was not added in step 2.

Step 11 is the only part of this procedure whose pass condition is **outside the
app**: a browser window at the right URL, and a banner in Notification Center.
Everything above proves a payload reached the DOM; 11a proves the webview can
reach *out* through the one grant it has, and only to where that grant points.
11b proves the notifier can, without the webview being in the path at all.
Neither has an in-app symptom, which is exactly why they are steps rather than
tick-boxes: nothing on screen changes if either is broken.

Seeding a second host — run once more with a different address, against the same
`SOLADOR_STORE_DIR` — is the multi-card version of the same check: two cards,
side by side above ~1816pt of window (2 × 900 + 16) and stacked below it.

### Fail

| Symptom                                                                                       | Reading                                                                                                                                                              |
|-----------------------------------------------------------------------------------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| The overview paints, and a line under the attention bar reads `Could not load the machine cards for the Full view.` | **Only** `cockpit` rejected (an unregistered or denied `cockpit`), and the `cockpit: first frontend request` terminal line is missing. The overview reads its own rows, so it stays up; the line clears by itself if `cockpit` starts answering. It used to replace the whole page (#646). |
| The page reads `Could not load the overview.` and no tiles paint | **Only** `dashboard_view` rejected. The sentence is `OVERVIEW_LOAD_FAILED`, carried by the `cockpit` payload because the failed call has no words of its own, so `cockpit` answered. |
| The page shows a raw error text (the IPC's own) in the same place, no tiles, and the `cockpit: first frontend request` terminal line is missing | **Both** rejected: a broken capability set or registration, not one command. `#dashboardLoadError` falls back to the rejection's text because neither payload could carry Rust's sentence. The webview console has a `cockpit failed:` and a `dashboard_view failed:` line. |
| The card's structure is there but every field is blank.                                       | `app.js` never ran at all — a CSP violation or a script error, so nothing ever reached the IPC boundary. Check the console before suspecting the ACL.                    |
| A card renders with plausible numbers that never change, and the host name is `ubu-01` rather than the one you passed. | You skipped step 1. That is the fixture, not the boundary. Delete `app/ui/sample*.json` and re-run.                                                                     |
| `No hosts configured. Add This machine or a remote host in Settings → Sources.` and no card at all.                                | A malformed `SOLADOR_SEED_HOST` (empty name or address) — the boundary is fine, the configuration is not. Note this still *proves* the round-trip: that sentence is `cockpit_payload`'s and has no other path to the DOM. Fix the variable and re-run to get a named card. |
| The window opens and stays up, but the `cockpit: first frontend request …` line never prints.  | The boundary is broken and the window is hiding it. This is the definitive terminal-side failure: `invoke` never reached Rust. Verified as a real discriminator on 2026-07-31 by renaming the command in `app.js` — the app still launched and still held a window, and the line stayed absent. |
| The cards paint, but clicking **Settings** does nothing and `settings: first frontend request …` never prints. | The cockpit half of the boundary is fine and the settings half is not: an unregistered `settings_view`, or a script error in `settings.js` that stopped it before it wired the button. Check the webview console. |
| Settings opens with no list and no controls, or the button carries no label.                   | `settings_view` answered with something that isn't a settings payload — or the dashboard labels carry no `settings`. Regenerate the fixtures and check the payload shape, not the ACL. |
| The cards paint but there is no **Containers / VMs** panel at all, and `containers: first frontend request …` never prints. | The containers half of the boundary is broken: an unregistered `containers` command, or a script error in `containers.js`. The panel stays hidden until a payload arrives — deliberately, so a broken boundary cannot masquerade as an idle machine. Check the webview console. |
| The panel renders but every section says `no containers` on a machine that is definitely running some. | The boundary is fine; the *discovery* is not. The tools are resolved by absolute path (`/opt/homebrew/bin`, `/usr/local/bin`, `/usr/bin`) — a docker installed anywhere else is invisible. A failing tool would instead name the machine, itself and why in the footer (`⚠ this machine: docker exited with an error`; the other causes are `docker not found — install it and sign in`, which needs the tool to vanish after detection (an uninstalled runtime is skipped with no footer), and `couldn't read docker's response`). It never says the daemon is stopped, the commonest cause: stderr is discarded, so the cause comes only from the process outcome. |
| The **Repos** or **GitHub Runners** panel is missing entirely, and its `first frontend request …` line never prints. | That half of the boundary is broken: an unregistered `repos`/`runners` command, or a script error in `github.js`. Both panels stay hidden until a payload arrives, so this cannot be mistaken for "no token configured" — that state renders a visible panel with one sentence in it. Check the webview console. |
| Both panels render, but every LOCAL and WT cell is `—` on a machine that definitely has the repos checked out. | The boundary is fine; the *scan* is not. It looks only under `~/Repos`, three levels deep, and joins by name with punctuation and case stripped — a checkout somewhere else is invisible, and a directory renamed away from its slug will not match. `—` is the honest answer to both, which is why it is not a zero. |
| The Runners panel shows `⚠ couldn't read runners — token needs org self-hosted runners (read)`. | Not a boundary failure — the round-trip worked and that string is `github::RUNNERS_ERROR_MESSAGE`. The PAT is missing the org self-hosted-runners read permission, which is a separate grant from the repo-scoped ones. The Repos panel beside it should still be populated. A different footer, `couldn't read runners — GitHub has more than this build will count — …`, means the org registers more runners than the walk will read (`RUNNERS_PAGE_CAP` x 100); the token is fine and the rows are the last good fetch. |
| The **Usage**, **AI Usage** or **Azure Cost** panel is missing entirely, and its `first frontend request …` line never prints. | That half of the boundary is broken: an unregistered `usage`/`ai_usage`/`azure_cost` command, or a script error in `usage.js`/`ai-sources.js`/`azure.js`. Both stay hidden until a payload arrives, so this cannot be mistaken for "nothing configured" — that state renders a visible panel with a sentence in it. Check the webview console. |
| The Usage panel shows no Neon or Sentry section on a machine where those credentials *are* saved. | Not a boundary failure. A blank key reads as unconfigured by design, and the section is *absent* rather than empty. Check Settings → Sources shows the source's row; if it does, the provider read has not run yet — saving wakes it. For Neon, Sentry or Vercel, reopen the row's steps and press **Finish** (the key field may stay empty, which keeps the stored key). |
| Neon or Sentry shows `—` for every figure with a message under it. | Also not a failure — the round-trip worked and the API answered. `Add your Neon org ID in Settings` means the id is missing; `no Neon consumption reported …` means the org measured nothing (empty org, wrong id, or a plan without consumption history). The em dash is the honest answer to all of them, which is why it is not a zero. |
| The **OpenClaw** panel is missing entirely, and `openclaw: first frontend request …` never prints. | That half of the boundary is broken: an unregistered `openclaw` command, or a script error in `openclaw.js`. The panel stays hidden until a payload arrives, so this cannot be mistaken for "no gateway configured" — that state renders a visible panel with one muted sentence in it. Check the webview console. |
| The OpenClaw panel sits on `connecting…` forever, or cycles connecting → disconnected. | Not a boundary failure — the round-trip worked and those words are `openclaw::view`'s. The session is retrying with exponential backoff, and the disconnect reason names the cause: `handshake timed out` (no gateway there), `gateway rejected: …` (its own words, often `controlUi.allowedOrigins`), or `invalid gateway URL` (not a `ws://`/`wss://` address). |
| OpenClaw's **Finish** answers but the panel stays idle, or still shows the previous gateway. | Not a boundary failure of the save: `SourceWake::OpenClaw` did not reach `openclaw_wake` (`wake_source_loops`' arm for it is missing or wrong). The session sleeps on its wake while idle, so a save that does not wake it leaves it where it was. A URL the session cannot use (not `ws://` or `wss://`) is not this: the panel shows `invalid gateway URL`, which is the session's sentence, not the save's. |
| The pairing banner keeps returning after the approve command was run. | Also not a failure. The command has to run **on the gateway host**, and the request id is single-use — a stale one from a previous banner will not clear it. Press **Retry now** and re-read the id from the fresh banner. If the device id in Settings changes between attempts, the credential store is refusing to persist the seed; the terminal says so (`openclaw: could not persist the device key: …`). |
| The local card is missing, or the grid leads with a remote host. | **This machine** was not added, which is where every scratch store starts. Past that, the local sampler never started, or its first sample has not landed (it renders `waiting for first sample…` for one tick). A card that never appears at all points at the poll task, not the ACL: the card is built in `cockpit`, which the terminal line in step 3 already proved runs. |
| The local card renders but every figure is `—`. | Sampling is failing, not the boundary. Expected on the very first tick; persisting past a few seconds means `sysinfo` is returning nothing on this platform. On a platform with no memory-pressure level or no GPU source, `Pressure: —` / `VRAM: —` are correct; on macOS they should read a level word and a VRAM figure — see [This machine leads](#this-machine-leads). |
| Clicking a repo row does nothing, and the console says `opener.open_url not allowed`. | The **permission** is missing: `opener:allow-open-url` is not in `capabilities/default.json`, or the plugin is not registered on the builder. Not a scope problem — the command was rejected before any URL was looked at. |
| Clicking a repo row does nothing, and the console names a `Forbidden URL`. | The permission is there and its **scope** rejected the URL. Either a glob was narrowed, or something other than `github::actions_url` / `github::run_url` composed the string — the scope's two entries (`.../actions` and `.../actions/runs/*`) and those two composers live in `capabilities/default.json` and `src/github/mod.rs`, and only they may disagree. For a dashboard `Waiting` row, the entry to check is `.../actions/runs/*`. |
| The rows render but none of them is clickable, and no console error appears. | Neither: `row.url` is absent from the payload, so github.js never wires a handler. A Rust-side regression, and `a_row_carries_the_original_tap_target` should have caught it — check the fixtures are not stale first (step 1). |
| No needs-approval banner for a run that is definitely parked at a gate. | Four ordinary causes before suspecting the code: it was the **seeding** pass (the first pass after launch never alerts — see step 11b for how to force a real transition); the run was already parked on the previous pass, so this one is not a transition; `notify_on_approval_needed` is `false` in the store file; or macOS Focus / denied notifications for **Solador** is swallowing it silently. (Before 2026-08-13 the id was `com.apple.Terminal` and the banner was dropped outright on a machine that does not use Terminal.app — if you are on an older build, that is the cause.) |
| A needs-approval banner repeats every poll pass. | A real failure, and the one this feature exists to avoid: the baseline is not being retained across passes. `ApprovalWatch` lives on `App`, so a per-pass instance would produce exactly this. |

For the underlying error, open the webview console: right-click in the window →
**Inspect Element** (devtools are enabled in debug builds). An ACL rejection names
the command; the mock-harness form of it is `cockpit not allowed. Plugin not
found`.

### Recording a run

The last acceptance item on
[#123](https://github.com/Sassy-Dog/solador/issues/123) is a human one: launch
once per this procedure and record the result. That record is currently the only
evidence the boundary works.

| Date       | Change under test | Step 3 (terminal) | Step 4 (visual) |
|------------|-------------------|-------------------|-----------------|
| 2026-10-06 | `Waiting` label, pulse and click-through on the dashboard Repos row, and the second opener scope (`actions/runs/*`) ([#541](https://github.com/Sassy-Dog/solador/issues/541)) | **Not performed** — headless: `cargo test` (the scope test now admits every `actions_url` and `run_url` output and refuses a run URL on another host and over `http://`), and the Playwright dashboard suite against the Rust-dumped fixture (label, `db-dot-blink`, reduced motion, tooltip, the URL handed to `plugin:opener|open_url` byte for byte). | **Not performed.** **11a is owed after merge** and not run here: it needs the native app, a PAT and a run parked at a gate. Until it is, the widened scope is written and unit-tested but not observed to be enforced at the boundary. |
| 2026-09-20/21 | READY backlog column and the summary count strip ([#430](https://github.com/Sassy-Dog/solador/pull/430), [#431](https://github.com/Sassy-Dog/solador/pull/431)) | **Not performed** — observed through the running app's overview, not the terminal. | **Fail, then pass, on the operator's real fine-grained PAT.** First run (#430 alone): every repo with an open issue read `— ready` under `⚠ READY for 5 repos: couldn't read GitHub's response — likely an API contract change`, and the one repo with no open issues read `0 ready`. That was the decoder, not the API: GitHub answers an issue on a board the token cannot read with `projectItems.nodes: [null]` and **no** `errors[]` — not the `projectItems: null` + `FORBIDDEN` shape #430 was written against — and #430 had typed the item as required. After #431 (item nullable, refused with the likely cause) the footer named the permission; after granting the token the organization permission **Projects (read)**, READY populated on every repo on the next poll with no token re-entry, and the footer cleared. The count strip's numbers sat in columns across `1 issue`, `12 issues` and a `Needs approval` row. Windows untested. |
| 2026-09-19 | Compact dashboard with saved credentials | **Pass for the rebuilt app's signing identity.** `./dev run` selected the valid replacement Apple Development certificate, rejected the revoked predecessor, and preserved the existing `solador-app` designated requirement across the rebuild. The rebuilt bundle passed strict signature verification. The prior instance was closed before launching this debug bundle with the normal store and credential service. | **Pass on a fresh native launch.** Saved connections loaded without a password prompt during the check. The overview showed live remote-host metrics, GitHub repositories and runners, service status and Sentry cron readings. All detailed panels also displayed live container, Neon/Sentry usage, Azure Cost and OpenClaw data. Returning to Overview worked. No connection settings or tile layout were edited. This verifies credential reuse on macOS with the current trusted identity; Windows remains untested. |
| 2026-09-18 | Compact dashboard and tile configuration | **Pass for dashboard IPC and persistence.** Fixture files were absent from the native build. The test used a scratch `SOLADOR_STORE_DIR`, a distinctive `dashboard-smoke` host without a token, and an empty credential service selected only in the test build; the production credential factory was restored afterward. Actual edits advanced the saved dashboard revision and survived relaunch. This run used UI observations and the scratch store, not the older terminal-log checklist. | **Pass on macOS.** Hiding Machines retained its attention alert; restoration succeeded. A duplicate retained its own name, Remote machines scope, Detailed presentation and Wide size across relaunch, while the original stayed unchanged. Arrow moves, Undo and dragging saved the order. Native dragging exposed an HTML drop-event problem; pointer capture fixed it and was retested in the native window. Details opened the existing full panel, Overview returned, and Manage connection opened Hosts settings with a working return path. No provider credentials were entered in the isolated run; authenticated-provider behavior and Windows remain unverified. Earlier attempts with the normal credential service triggered Keychain prompts; isolating only the settings file was insufficient. |
| 2026-08-13 | **Step 11, both halves — the first time either has been observed.** Operator at the Mac, real portfolio and PAT. Prompted by the notification-identity fix (`claim_notification_identity`). | **Pass.** All nine `first frontend request …` lines printed on the fixed build (`cockpit … (1 host(s), 968pt)`, `containers … (2 section(s))`, `repos`, `runners`, `usage`, `azure_cost`, `services … (all clear)`, `crons … (2 not ok)`, `openclaw … (trailing: "1 agent")`), and **no** `could not claim the notification identity` line — so the claim succeeded against LaunchServices. Unrelated pre-existing line seen and left alone: `secrets: could not adopt pre-rename credentials … openclaw_device_key`. | **Pass — and it closes the oldest gap in this table.** **11a (tap-to-open):** operator confirms clicking a Repos row opens the run's Actions page. `open_url` has now crossed the IPC boundary, which means **the granted `opener:allow-open-url` scope is enforced at runtime, not merely written** — the check [#123](https://github.com/Sassy-Dog/solador/issues/123) named as the only one that could establish that. **11b (banner):** observed, and it is what exposed the bug — banners were arriving with the content replaced by the placeholder text `notification`, and under `com.apple.Terminal` were dropped entirely. After the fix a banner renders in full with the Solador icon, title `widget · needs approval` and body `Release · main is parked at an approval gate.` Operator also set Solador → Alert Style *Persistent* and Show previews *Always*; previews had been *Default*, which was necessary but not sufficient — it configures the Solador entry, which the app never posted under. |
| 2026-08-01 | **Live-gateway + credentialed session** ([#186](https://github.com/Sassy-Dog/solador/issues/186)) — human at the unlocked Mac, real credentials end to end: seeded agent token (ubu-01), fine-grained PAT, OpenClaw gateway `ws://127.0.0.1:18789` + bearer. | **Pass — and it found three real defects, each fixed + pinned by a test in the same session:** (1) the hand-built upgrade request sent none of the mandatory WebSocket headers (`ws.rs` — tungstenite passes prebuilt requests through verbatim; rejected with `sec-websocket-key` before this fix); (2) the gateway's connect gate requires protocol **v4** for UI-mode clients (`PROTOCOL_VERSION` was 3, ported faithfully from original code that has never run live — the original app shares this bug); (3) no `User-Agent` — GitHub 403s every request regardless of token permissions (reqwest sends none by default; URLSession always does, which is why the original never hit it). | **Performed.** Host card live (volumes, top processes), Containers live (23 incl. the tart runner VMs), OpenClaw **connected end to end** — pairing status, persisted device identity, live agent rendered — Repos live with real counts (honest `—` on gadget's local columns, running/failed dots per the original), Runners 12/12 with busy/idle. Keychain prompt storm fixed by re-signing debug builds with the stable team identity (now part of #190's scope). **Still unobserved:** step 11 (tap-to-open click + notification banner) and the Neon/Sentry/Azure sections (credentials not configured this session). |
| 2026-08-01 | Tap-to-open + needs-approval notifications, and **the first non-empty ACL** ([#187](https://github.com/Sassy-Dog/solador/issues/187)) | **Partial pass — every terminal line, neither new seam.** Fixtures absent, scratch `SOLADOR_STORE_DIR`, no seeded host, no credentials. All **seven** `first frontend request …` lines printed (`cockpit … (0 host(s), 968pt)`, `containers … (1 section(s))`, `repos … (0 repo row(s))`, `runners`, `usage`, `azure_cost … (headline: false)`, `openclaw … (trailing: "")`). That is the regression this change most risked: `permissions` went from `[]` to a real entry, and the app-defined commands still all carry. **What was NOT performed is step 11 — both halves.** With no PAT the Repos table is empty, so no row was clickable, no `open_url` has ever crossed the boundary, and no banner has been observed in Notification Center. Both features are therefore *implemented, unit-tested, and unverified end to end*, and **step 11a remains the only check that the granted scope is enforced rather than merely written**. Verified either side of the boundary instead: `actions_url_is_the_only_shape_the_granted_scope_admits` reads the real capability file and asserts the glob admits every URL `github::actions_url` produces and refuses eight it must not (About links, `http://`, `github.com.evil.example`, `file://`, `javascript:`) — with a negative control, narrowing the glob to `https://github.com/*` and confirming the test fails; four Playwright specs assert the click, the Enter key, the `role`/`aria-label`/`tabIndex`, and that the URL handed to `plugin:opener|open_url` is Rust's own string byte for byte, IPC stubbed as always; eight unit tests cover the notification transition, the seeding pass, the disabled-but-still-advancing baseline and re-entry. **Still untouched by any of it:** whether Tauri enforces the scope at runtime, whether `notify-rust` shows anything on this machine, and the macOS notification prompt (an unbundled dev build notifies as Terminal — #15 owns packaging). Needs a human at a Mac with a PAT. | **Not performed** — headless run, no screen read. |
| 2026-08-01 | OpenClaw panel + Settings tab ([#177](https://github.com/Sassy-Dog/solador/issues/177)) | **Not performed.** The three new commands (`openclaw`, `settings_save_openclaw`, `settings_openclaw_retry`) and their **step 9** are therefore *documented, not verified* — no `openclaw: first frontend request …` line has ever been observed, and no live gateway was reached. What was verified instead is everything below the boundary: all five payloads were dumped from the real binary and rendered in a browser under the app's own CSP (`tests/frontend/csp_server.py`), exercising `openclaw.js`, the Settings tab, the pairing banner and the dot-opacity path while stubbing the IPC transport exactly as the rest of the suite does. **Also unexercised against a real gateway:** the WebSocket handshake, the signed connect payload, the pairing round-trip and the keyring seed persistence — those are covered by `crates/openclaw`'s own tests over a scripted transport (#173) and by this crate's `MemoryCredentialStore` round-trip, not by a socket. The ACL is untouched (`permissions` still `[]`, all three commands app-defined), which is the only reason to expect this to be uneventful — not evidence that it is. | **Not performed** (see left). |
| 2026-08-01 | Usage + Azure Cost panels and the local host card ([#175](https://github.com/Sassy-Dog/solador/issues/175)) | **Not performed.** The two new commands (`usage`, `azure_cost`) and their **step 8**, plus the local card's **step 9**, are therefore *documented, not verified* — no `usage: first frontend request …` line has ever been observed, and neither has the local card on a screen. What was verified instead is everything below the boundary: every payload was dumped from the real binary and rendered in a browser under the app's own CSP (`tests/frontend/csp_server.py`), which exercises `usage.js`, `azure.js`, the panel-row layout and the CSSOM colour path but stubs the IPC transport exactly as the rest of the suite does. The ACL is untouched (`permissions` still `[]`, both commands app-defined), which is the only reason to expect this to be uneventful — not evidence that it is. | **Not performed** (see left). |
| 2026-08-01 | Repos + GitHub Runners panels ([#172](https://github.com/Sassy-Dog/solador/issues/172)) | **Not performed.** The two new commands (`repos`, `runners`) and their **step 7** are therefore *documented, not verified* — no `repos: first frontend request …` line has ever been observed. What was verified instead is everything below the boundary: the payloads were dumped from the real binary and rendered in a browser under the app's own CSP (`tests/frontend/csp_server.py`), which exercises `github.js`, the CSSOM colour path and the column-width math, but stubs the IPC transport exactly as the Playwright suite does. The ACL is untouched (`permissions` still `[]`, both commands app-defined), which is the only reason to expect this to be uneventful — not evidence that it is. | **Not performed** (see left). |
| 2026-08-01 | Settings surface + `App` state restructure ([#163](https://github.com/Sassy-Dog/solador/issues/163)) | **Pass.** Fixtures removed, scratch store, `SOLADOR_SEED_HOST="smoke-…\|100.100.100.100\|7878\|"` (no token). Terminal: `cockpit: first frontend request (1 host(s), 968pt)` — so the ACL, the handler registration and the transport still carry the call after `manage()` changed from `Cockpit` to `App` and the handler list grew from one command to fifteen. | **Not performed**, and neither was **step 5** — both need a click on a Mac someone else is working on. The settings half of the boundary is therefore *documented, not verified*: `settings: first frontend request …` has never been observed. Worth ten seconds from anyone who launches this next. |
| 2026-07-31 | `snapshot` → `cockpit`, N-card grid ([#157](https://github.com/Sassy-Dog/solador/issues/157)) | **Pass.** Fixtures removed, scratch store, `SOLADOR_SEED_HOST="smoke-233344\|100.100.100.100\|7878\|"` (no token). Terminal: `cockpit: first frontend request (1 host(s), 968pt)` — so the ACL, the handler registration and the transport all carried the call, and `width` arrived. App still up when the run ended. Negative control run immediately before (command renamed in `app.js`, rebuilt) printed nothing, so the signal discriminates. | **Not performed** — the Mac's screen was locked (`CGSSessionScreenIsLocked`), which makes `screencapture` return black frames, and no Accessibility grant was available to read the window's text. Worth a human glance next time someone has the screen in front of them. |

## Tests

All of it runs from the repo root via `./dev test` / `./dev lint`, and **none of it
covers the IPC boundary above**:

```bash
cargo test --locked --workspace     # crates/* + app/src-tauri unit tests
cd tests/frontend && python3 -m unittest csp_server_test   # the e2e server binds without a name lookup (#401)
cd tests/frontend && npm test       # Playwright e2e over app/ui (stubs `invoke`)
cd tests/frontend && npm run test:webkit   # macOS: the @webkit specs under WebKit (npx playwright install webkit first; docs/TESTING.md)
```

`npm test`'s `pretest` regenerates every fixture above by running the real
binary, so a payload-shape change breaks the suite rather than drifting past it.
`npm run fixtures` does the same without running the tests — handy when opening
`app/ui/index.html` in a plain browser.
