import { expect } from "@playwright/test";

/**
 * How a per-panel spec reaches a panel: as a tile's **Full view**, entered the
 * way an operator enters it — the tile's View button, then "Full view" — which
 * is `tileFull` in app/ui/dashboard.js. There is no URL or test hook that skips
 * the menu, so a spec cannot be on a path the product has no way to take.
 *
 * (`dashboard.spec.js` carries its own richer double for the dashboard's own
 * behaviour; this one is the smallest that lets a panel spec answer its panel's
 * command and nothing else.)
 */

/** The id of the tile a panel spec adds for a source. */
export const tileIdFor = (source) => `full-${source}`;

/**
 * Every source a tile's Full view can open: `[source, read command, fixture]`.
 * The specs that walk every panel share this one list, and
 * `overview-standalone.spec.js` checks it against the sources Rust declares, so
 * a new source fails there rather than being skipped by every walk.
 */
export const SOURCE_READS = [
  ["hosts", "cockpit", "cockpit"],
  ["ghWorkflows", "repos", "repos"],
  ["ghRunners", "runners", "runners"],
  ["containers", "containers", "containers"],
  ["services", "services", "services"],
  ["sentryCrons", "crons", "crons"],
  ["aiUsage", "ai_usage", "ai-usage"],
  ["usage", "usage", "usage"],
  ["azureCost", "azure_cost", "azure"],
  ["actionsBilling", "actions_billing", "actions-billing"],
  ["openclawAgents", "openclaw", "openclaw"],
];

/** The same list without Machines, whose Full view is the host grid, not a panel. */
export const PANEL_SOURCE_READS = SOURCE_READS.filter(([source]) => source !== "hosts");

/**
 * The dashboard fixture with exactly one tile per source in `sources`, each scoped to `all` so
 * no row a spec expects is filtered out by a fixture scope. The fixture's
 * overview has no Containers, Usage, Azure Cost or OpenClaw tile, so the tile is
 * built from the Repos tile's shape rather than found.
 */
export function dashboardWithTiles(dashboard, sources) {
  const view = structuredClone(dashboard);
  const [template] = view.tiles.filter((t) => t.source === "ghWorkflows");
  const [layoutTemplate] = view.layout.tiles.filter((t) => t.source === "ghWorkflows");
  // A source may be `{ source, id }` for a second tile of one source.
  const entries = sources.map((entry) => (typeof entry === "string" ? { source: entry, id: tileIdFor(entry) } : entry));
  view.tiles = entries.map(({ source, id }) => ({
    ...template, id, source, title: view.sources.find((s) => s.id === source).title,
    scopeLabel: "All resources", rows: [], moreCount: 0, moreLabel: "", footer: "", warnings: [],
  }));
  view.layout.tiles = view.tiles.map(({ id, source, title }) => ({ ...layoutTemplate, id, source, title, scope: "all" }));
  view.hiddenTiles = [];
  view.attention = [];
  return view;
}

/**
 * Answers the IPC surface. `answers` maps a command to its payload; a value of
 * `{ __throw: "text" }` makes that command reject, as Rust's `Err(String)` does
 * across the boundary. Every other command answers `null`. Calls are recorded in
 * `window.__CALLS__` (the time of each in `window.__CALL_TIMES__`) so a spec can assert what a
 * renderer sent. `{ __frames: [first, second] }` serves `first` to every ask
 * until the test calls `advance(page, command)`, then `second`: the frame is
 * moved by the test, never by counting calls (#407; docs/TESTING.md).
 *
 * `cockpit` and `dashboard_view` are always given an answer here, so a spec
 * about a panel never has to think about them. A spec about a failed
 * `cockpit` passes `{ __throw }` as `cockpit`; the overview survives it (#646).
 */
export async function stubTileIpc(page, baseURL, { source, sources = [source], cockpit, answers, dashboardKeys = {}, tileKeys = {} }) {
  // `dashboardKeys` are top-level keys of the `dashboard_view` payload a spec
  // sets itself (the card `spacing`, say), over the fixture's.
  const dashboard = {
    ...dashboardWithTiles(await (await fetch(`${baseURL}/sample-dashboard.json`)).json(), sources),
    ...dashboardKeys,
  };
  // `tileKeys` maps a tile id to keys a spec sets on that tile (its `rowGapPx`,
  // `coreRowSpan`, `detailView`...), on the tile and on its stored layout entry.
  for (const list of [dashboard.tiles, dashboard.layout.tiles])
    for (const t of list) Object.assign(t, tileKeys[t.id] ?? {});
  await page.addInitScript(
    ({ answers, cockpit, dashboard }) => {
      window.__CALLS__ = [];
      window.__CALL_TIMES__ = []; // parallel to __CALLS__, so a call stays {command, args}
      window.__ANSWERS__ = { ...answers, cockpit, dashboard_view: dashboard };
      window.__TAURI__ = {
        core: {
          invoke: async (command, args) => {
            window.__CALLS__.push({ command, args });
            window.__CALL_TIMES__.push(Date.now());
            let answer = window.__ANSWERS__[command] ?? null;
            // `{ __frames: [a, b] }` serves `a` until the test calls advance().
            if (answer && typeof answer === "object" && "__frames" in answer) {
              answer = answer.__frames[(window.__FRAME__ ||= {})[command] ?? 0];
            }
            // `{ __byTile: { <tile id>: payload } }` answers the tile the command was asked for.
            if (answer && typeof answer === "object" && "__byTile" in answer) answer = answer.__byTile[args?.tile] ?? null;
            if (answer && typeof answer === "object" && "__throw" in answer) throw answer.__throw;
            return answer;
          },
        },
      };
    },
    { answers, cockpit, dashboard },
  );
}

/** View → Full view on the spec's tile, then waits for the Full view to be up. */
export async function openTileFull(page, source, tileId = tileIdFor(source)) {
  const tile = page.locator(`[data-tile="${tileId}"]`);
  await tile.getByRole("button", { name: "View", exact: true }).click();
  await page.getByRole("menuitem", { name: "Full view", exact: true }).click();
  await expect(page.locator("#fullView")).toBeVisible();
  await expect(page.locator("#fullView")).toHaveAttribute("data-full-source", source);
}

/**
 * Stubs the IPC, boots the app on its overview and enters `source`'s tile's Full
 * view. `sources` adds more tiles to the overview, for a spec about two panels.
 */
export async function gotoTileFull(page, baseURL, options) {
  await stubTileIpc(page, baseURL, options);
  await page.goto("/index.html");
  await expect(page.locator(`[data-tile="${tileIdFor(options.source)}"]`)).toBeVisible();
  await openTileFull(page, options.source);
}

/** The arguments of the last `command` the page sent. */
export const lastArgs = (page, command) =>
  page.evaluate((command) => window.__CALLS__.filter((c) => c.command === command).at(-1)?.args, command);

/** Steps `command`'s `__frames` answer to its next frame. */
export const advance = (page, command) =>
  page.evaluate((command) => {
    const frames = window.__ANSWERS__[command].__frames;
    const next = ((window.__FRAME__ ||= {})[command] ?? 0) + 1;
    if (next >= frames.length) throw new Error(`advance(${command}) past the last frame`);
    window.__FRAME__[command] = next;
  }, command);

/**
 * Runs `wait`, a swap of the stub's `dashboard_view` answer plus the assertion
 * that the app painted it, and on failure says whether the page was reading.
 * The dashboard stubs (dashboard.spec.js, status-layout.spec.js) hold a
 * swapped answer until the test swaps again, so the app's once-a-second read
 * cannot miss it; the wait can only end for one of these reasons, which look
 * identical in Playwright's own message (#722), so the counts the stubs keep
 * (`dashboardReads` begun, `dashboardReadsDone` answered) are appended to it:
 * none begun (a stalled renderer, a `refresh()` skip, or a `pending` flag
 * stuck by a read that never answered); begun but not answered (a held or
 * slow IPC read); begun and answered (an app bug or a dropped read).
 */
export async function swapReport(page, what, wait) {
  const count = () => page.evaluate(() => [window.dashboardReads, window.dashboardReadsDone]);
  const [begun, answered] = await count();
  try {
    await wait();
  } catch (error) {
    const [nowBegun, nowAnswered] = await count().catch(() => [NaN, NaN]);
    error.message += `\n\nswapReport: while waiting for ${what}, dashboard_view reads begun ${nowBegun - begun}, answered ${nowAnswered - answered} (one a second expected; none begun: a stalled renderer, a refresh() skip (dashboard.js ~798, ~2884) or a pending flag stuck by a read that never answered; begun but not answered: a held or slow IPC read; begun and answered: an app bug or a dropped read (dashboard.js ~807, ~810, ~833))`;
    throw error;
  }
}

// app/ui/layout-stability.js records a panel's height floor on the animation
// frame after its content changes, so content replaced before that frame has
// run is measured without the floor the previous content would have set.
// Awaiting two frames (the second covers the pass the first one's min-height
// writes trigger) is the condition the app guarantees: the floors are in place.
export const layoutSettled = page => page.evaluate(() => new Promise(done =>
  requestAnimationFrame(() => requestAnimationFrame(done))));

/**
 * Every box in `selectors`, read in ONE synchronous `evaluate`, so all of them
 * come from one DOM and one layout. The cockpit and the overview re-render on a
 * 1 s tick, and a `boundingBox()` per element (each its own round trip) can land
 * on a node the tick just replaced, which reads `null` (#793). `expect.poll`
 * re-reads until every selector resolves to a painted box, so a read taken
 * mid-replace is retried instead of returned.
 *
 * Selectors resolve inside `scope`, a CSS selector (a spec holding only a
 * Locator passes the selector it was built from). `":scope"` is the scope
 * element itself and needs a scope. A selector matching more than one element
 * throws, as a strict Playwright locator would, rather than measuring the first.
 */
export async function boxes(page, selectors, scope = "") {
  if (!scope && selectors.includes(":scope")) {
    throw new Error('boxes(): ":scope" needs a scope selector; the document has no box');
  }
  let found;
  await expect
    .poll(async () => {
      found = await page.evaluate(([sels, scope]) => {
        const root = scope ? document.querySelector(scope) : document;
        const read = (el) => {
          const r = el.getBoundingClientRect();
          return r.width > 0 && r.height > 0 ? { x: r.x, y: r.y, width: r.width, height: r.height } : null;
        };
        return sels.map((sel) => {
          if (sel === ":scope") return root && read(root);
          const all = root ? root.querySelectorAll(sel) : [];
          if (all.length > 1) return { ambiguous: `${sel} matches ${all.length} elements` };
          return all.length ? read(all[0]) : null;
        });
      }, [selectors, scope]);
      const bad = found.find((b) => b && b.ambiguous);
      if (bad) throw new Error(`boxes(): ${bad.ambiguous}`);
      return found.every((b) => b !== null);
    }, { message: `every one of ${selectors.join(", ")} has a painted box` })
    .toBe(true);
  return found;
}
