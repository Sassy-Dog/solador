import { test, expect } from "@playwright/test";
import { stubTileIpc, openTileFull, tileIdFor, lastArgs, advance, SOURCE_READS, PANEL_SOURCE_READS } from "./tile-full.js";

/**
 * The overview and a tile's Full view stand on their own (#646, #647): neither
 * leans on the `cockpit` payload for the Settings label or the spacing, or on a
 * `cockpit` poll for anything that is not a host card.
 *
 * Each test names the line it guards; the PR lists the negative controls.
 */

const fixture = async (baseURL, name) => (await fetch(`${baseURL}/${name}`)).json();

const PANEL_COMMANDS = PANEL_SOURCE_READS.map(([, command]) => command);
const gear = '.db-chrome [data-action="settings"]';

/**
 * Nothing but this test ties a source Rust declares to the frontend's lists: an
 * id with no section or read contributes nothing, silently. The per-source walks
 * below then prove each entry opens.
 */
test("the sources Rust declares are the ones the frontend's lists and these specs walk", async ({ page, baseURL }) => {
  const dashboard = await fixture(baseURL, "sample-dashboard.json");
  const declared = dashboard.sources.map((source) => source.id).sort();
  expect(SOURCE_READS.map(([source]) => source).sort()).toEqual(declared);

  await stubTileIpc(page, baseURL, { sources: SOURCE_READS.map(([source]) => source), cockpit: await fixture(baseURL, "sample-cockpit.json"), answers: {} });
  await page.goto("/index.html");
  const frontend = await page.evaluate(() => ({
    reads: [...PANEL_READS],
    sections: Object.keys(PANEL_SECTIONS),
    missing: Object.values(PANEL_SECTIONS).filter((id) => !document.getElementById(id)),
  }));
  expect(frontend.reads.sort()).toEqual(SOURCE_READS.map(([, command]) => command).sort());
  expect(frontend.sections.sort()).toEqual(PANEL_SOURCE_READS.map(([source]) => source).sort());
  expect(frontend.missing).toEqual([]);
});

test("Settings and a tile's Full view take their Settings label and spacing from the overview, not cockpit", async ({ page, baseURL }) => {
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  const dashboard = await fixture(baseURL, "sample-dashboard.json");
  // The cockpit payload with everything the overview reads from it taken out:
  // the Settings label and the spacing can then only come from `dashboard_view`.
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  expect(cockpit.settingsLabel, "the cockpit payload no longer carries a Settings label").toBeUndefined();
  const settings = await fixture(baseURL, "sample-settings.json");
  await stubTileIpc(page, baseURL, {
    sources: ["hosts", "ghRunners", "sentryCrons"], cockpit, answers: { settings_view: settings },
    dashboardKeys: { spacing: 11 },
    tileKeys: Object.fromEntries(["hosts", "ghRunners", "sentryCrons"].map((s) => [tileIdFor(s), { rowGapPx: 9 }])),
  });
  await page.goto("/index.html");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await expect(page.locator(gear)).toHaveAttribute("aria-label", dashboard.labels.settings);

  // Settings opens and closes over the overview.
  await page.locator(gear).click();
  await expect(page.locator("#settings")).toBeVisible();
  await expect(page.locator("#dashboardOverview")).toBeHidden();
  await page.locator("#settingsClose").click();
  await expect(page.locator("#dashboardOverview")).toBeVisible();

  for (const source of ["hosts", "ghRunners", "sentryCrons"]) {
    await openTileFull(page, source);
    // Focus moves into the view that opened, not to an icon that may not exist.
    await expect(page.locator("#fullView")).toBeFocused();
    // The Machines view has read `cockpit` by now, whose payload names no
    // Settings label: the button keeps the overview's.
    if (source === "hosts") await expect.poll(() => lastArgs(page, "cockpit")).toMatchObject({ tile: tileIdFor(source) });
    await expect(page.locator(gear)).toBeVisible();
    await expect(page.locator(gear)).toHaveAttribute("aria-label", dashboard.labels.settings);
    // The gaps are the overview's, since the cockpit payload carries none.
    expect(await page.evaluate(() => [
      document.documentElement.style.getPropertyValue("--row-gap"),
      document.documentElement.style.getPropertyValue("--cockpit-gap"),
    ])).toEqual(["9px", "11px"]);

    // Settings over a tile's Full view puts that same view back.
    await page.locator(gear).click();
    await expect(page.locator("#settings")).toBeVisible();
    await expect(page.locator("#fullView")).toBeHidden();
    await page.locator("#settingsClose").click();
    await expect(page.locator("#fullView")).toBeVisible();
    await expect(page.locator("#fullView")).toHaveAttribute("data-full-source", source);
    await expect(page.locator("#dashboardOverview")).toBeHidden();

    // Escape returns to the overview and to that tile's View button.
    await page.keyboard.press("Escape");
    await expect(page.locator("#dashboardOverview")).toBeVisible();
    await expect(page.locator("#fullView")).toBeHidden();
    await expect(
      page.locator(`[data-tile="${tileIdFor(source)}"]`).getByRole("button", { name: "View", exact: true }),
    ).toBeFocused();
  }
  expect(errors).toEqual([]);
});

test("a failed cockpit call leaves the overview on screen with Rust's sentence", async ({ page, baseURL }) => {
  const dashboard = await fixture(baseURL, "sample-dashboard.json");
  await stubTileIpc(page, baseURL, {
    source: "ghRunners", cockpit: { __throw: "the IPC said no" }, answers: {},
  });
  await page.goto("/index.html");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  expect(dashboard.labels.cockpitFailed).toBeTruthy();
  await expect(page.locator("#dashboardOverview .db-action-error")).toHaveText(dashboard.labels.cockpitFailed);
  // The page is still the page: no document replaced by an error line.
  await expect(page.locator("body > pre")).toHaveCount(0);
  await expect(page.locator(`[data-tile="${tileIdFor("ghRunners")}"]`)).toBeVisible();
  // ...and Settings, which no longer waits on that call for its button.
  await expect(page.locator(gear)).toBeVisible();
  await expect(page.locator(gear)).toHaveAttribute("aria-label", dashboard.labels.settings);
});

test("an overview that cannot load says so in the sentence the cockpit payload carries, and points nowhere", async ({ page, baseURL }) => {
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  expect(cockpit.overviewLoadFailed).toBeTruthy();
  await stubTileIpc(page, baseURL, { source: "ghRunners", cockpit, answers: {} });
  await page.addInitScript(() => { window.__ANSWERS__.dashboard_view = { __throw: "ipc down" }; });
  await page.goto("/index.html");
  const notice = page.locator("#dashboardLoadError");
  await expect(notice).toHaveText(cockpit.overviewLoadFailed);
  await expect(notice).not.toContainText(/below|full view|panel/i);
});

// With no model there is no toolbar. On macOS the window's buttons would sit
// over the notice and nothing would drag the window, so it gets a bar of its
// own until the overview arrives with the real one.
test("on macOS an overview that cannot load keeps a bar clear of the window's buttons to drag by", async ({ page, baseURL }) => {
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  await stubTileIpc(page, baseURL, {
    source: "ghRunners", cockpit,
    answers: { window_chrome: { titleBar: { height: 40, inset: 84 } } },
  });
  await page.addInitScript(() => {
    window.__LOADED__ = window.__ANSWERS__.dashboard_view;
    window.__ANSWERS__.dashboard_view = { __throw: "ipc down" };
  });
  await page.goto("/index.html");
  const notice = page.locator("#dashboardLoadError");
  await expect(notice).toHaveText(cockpit.overviewLoadFailed);
  const bar = page.locator("#dashboardLoadBar");
  await expect(bar).toHaveAttribute("data-tauri-drag-region", "deep");
  await expect(bar).toHaveAttribute("aria-hidden", "true");
  expect(await bar.evaluate((el) => {
    const box = el.getBoundingClientRect();
    return { top: box.top, height: box.height, left: box.left };
  })).toEqual({ top: 0, height: 40, left: 0 });
  expect(await notice.evaluate((el) => el.getBoundingClientRect().top)).toBeGreaterThanOrEqual(40);
  // The overview arriving takes the bar away with the notice: its own toolbar
  // is the title bar from then on.
  await page.evaluate(() => { window.__ANSWERS__.dashboard_view = window.__LOADED__; });
  await expect(page.locator("#dashboardOverview > .db-chrome")).toHaveAttribute("data-tauri-drag-region", "deep");
  await expect(bar).toHaveCount(0);
  await expect(notice).toHaveCount(0);
});

/**
 * Lets a spec hold a command's answer. The answer is read when the command is
 * called (so it can be an old one) and handed back only when `release` runs;
 * `hold` is also callable from the page (`window.__hold(command)`).
 */
async function gated(page, holdAtBoot = []) {
  await page.addInitScript((holdAtBoot) => {
    const gates = (window.__GATES__ = {});
    const inner = window.__TAURI__.core.invoke;
    window.__hold = (command) => {
      let release;
      gates[command] = { promise: new Promise((resolve) => (release = resolve)), release };
    };
    window.__release = (command) => { gates[command]?.release(); delete gates[command]; };
    window.__TAURI__.core.invoke = (command, args) => {
      const answered = inner(command, args).then((value) => ({ value }), (error) => ({ error }));
      const gate = gates[command];
      return (gate ? gate.promise.then(() => answered) : answered).then(({ value, error }) => {
        if (error !== undefined) throw error;
        return value;
      });
    };
    holdAtBoot.forEach((command) => window.__hold(command));
  }, holdAtBoot);
}

test("a notice up with the transport's text takes Rust's sentence the moment it arrives", async ({ page, baseURL }) => {
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  await stubTileIpc(page, baseURL, { source: "ghRunners", cockpit, answers: {} });
  await page.addInitScript(() => { window.__ANSWERS__.dashboard_view = { __throw: "ipc down" }; });
  await gated(page, ["cockpit"]);
  await page.goto("/index.html");
  const notice = page.locator("#dashboardLoadError");
  await expect(notice).toHaveText("ipc down");
  // Nothing may refresh the notice but the sentence arriving: hold the retries.
  await page.evaluate(() => { window.__hold("dashboard_view"); window.__release("cockpit"); });
  await expect(notice).toHaveText(cockpit.overviewLoadFailed, { timeout: 500 });
});

test("a tile removed while an older dashboard_view is in flight is gone, not a cockpit failure", async ({ page, baseURL }) => {
  const dashboard = await fixture(baseURL, "sample-dashboard.json");
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  const logged = [];
  page.on("console", (message) => { if (message.type() === "error") logged.push(message.text()); });
  await stubTileIpc(page, baseURL, { source: "hosts", cockpit, answers: {} });
  await gated(page);
  await page.goto("/index.html");
  await openTileFull(page, "hosts");
  // A dashboard_view that still has the tile is on its way back...
  // The gate and its baseline are read in ONE evaluate: a 1 s tick landing
  // between them would be counted in the baseline and then held, `refresh()`
  // would skip every later tick while it is pending (dashboard.js `pending`),
  // and the count could never rise above it (#793).
  const before = await page.evaluate(() => {
    window.__hold("dashboard_view");
    return window.__CALLS__.filter((c) => c.command === "dashboard_view").length;
  });
  await expect.poll(() => page.evaluate(() => window.__CALLS__.filter((c) => c.command === "dashboard_view").length))
    .toBeGreaterThan(before);
  // ...when the tile leaves and Rust refuses its cockpit read.
  // Swapped answers and the cockpit baseline in one evaluate, so `seen` counts
  // only the calls answered before the swap (the 1 s cockpit tick has no pending
  // guard, so it sends a new call every second).
  const seen = await page.evaluate(() => {
    const view = structuredClone(window.__ANSWERS__.dashboard_view);
    view.tiles = []; view.layout.tiles = [];
    window.__ANSWERS__.dashboard_view = view;
    window.__ANSWERS__.cockpit = { __throw: "That tile is no longer on the overview." };
    return window.__CALLS__.filter((c) => c.command === "cockpit").length;
  });
  const cockpitCalls = () => page.evaluate(() => window.__CALLS__.filter((c) => c.command === "cockpit").length);
  await expect.poll(cockpitCalls).toBeGreaterThan(seen);
  await page.evaluate(() => window.__release("dashboard_view"));
  await expect(page.locator("#dashboardOverview .db-action-error")).toHaveText(dashboard.labels.tileGone);
  expect(await page.evaluate(() => cockpitFailed)).toBe(false);
  expect(logged.filter((line) => line.includes("cockpit failed"))).toEqual([]);
});

test("a cockpit read that keeps failing in a Machines tile's Full view asks whether the tile is gone once", async ({ page, baseURL }) => {
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  await stubTileIpc(page, baseURL, { source: "hosts", cockpit, answers: {} });
  await page.goto("/index.html");
  await openTileFull(page, "hosts");
  await page.evaluate(() => {
    window.__ASKED__ = 0;
    const ask = window.soladorDashboard.tileGone;
    window.soladorDashboard.tileGone = (id) => { window.__ASKED__++; return ask(id); };
    window.__ANSWERS__.cockpit = { __throw: "the cockpit broke" };
  });
  const cockpitCalls = () => page.evaluate(() => window.__CALLS__.filter((c) => c.command === "cockpit").length);
  const seen = await cockpitCalls();
  await expect.poll(cockpitCalls, { timeout: 8000 }).toBeGreaterThan(seen + 2);
  expect(await page.evaluate(() => cockpitFailed)).toBe(true);
  expect(await page.evaluate(() => window.__ASKED__)).toBe(1);
});

test("a Machines tile's Full view says its cards failed to load, never that they are loading", async ({ page, baseURL }) => {
  const dashboard = await fixture(baseURL, "sample-dashboard.json");
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  await stubTileIpc(page, baseURL, {
    source: "hosts", cockpit: { __frames: [{ __throw: "cockpit is down" }, cockpit] }, answers: {},
  });
  await page.goto("/index.html");
  await openTileFull(page, "hosts");
  const state = page.locator("#fullView .db-full-state");
  // Rust's cockpitFailed sentence, in place of the loading line the tile
  // carries for a first reading that is not coming.
  await expect(state).toHaveText(dashboard.labels.cockpitFailed);
  const tile = dashboard.tiles.find((t) => t.source === "ghWorkflows");
  expect(tile.fullLoading, "the tile carries a loading line of its own").toBeTruthy();
  await expect(state).not.toHaveText(tile.fullLoading);
  // Once `cockpit` answers, the cards paint and the line is gone.
  await advance(page, "cockpit");
  await expect(state).toHaveCount(0);
  await expect(page.locator("#cockpit .card").first()).toBeVisible();
});

test("a failed boot cockpit read shows Rust's line, and it clears on its own once cockpit answers", async ({ page, baseURL }) => {
  const dashboard = await fixture(baseURL, "sample-dashboard.json");
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  await stubTileIpc(page, baseURL, {
    source: "ghRunners", cockpit: { __frames: [{ __throw: "cockpit is down" }, cockpit] }, answers: {},
  });
  await page.goto("/index.html");
  const line = page.locator("#dashboardOverview .db-action-error");
  await expect(line).toHaveText(dashboard.labels.cockpitFailed);
  await advance(page, "cockpit");
  // Still the overview: nothing sent the operator anywhere to clear it.
  await expect(line).toHaveCount(0);
  await expect(page.locator("#dashboardOverview")).toBeVisible();
});

test("a Machines tile removed while its Full view is open shows the tile-gone message, never the cockpit line", async ({ page, baseURL }) => {
  const dashboard = await fixture(baseURL, "sample-dashboard.json");
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  await stubTileIpc(page, baseURL, { source: "hosts", cockpit, answers: {} });
  // Records the cockpit line if it is ever on the page, however briefly.
  await page.addInitScript((words) => {
    window.__SAW_COCKPIT_LINE__ = false;
    new MutationObserver(() => {
      if (document.body?.textContent.includes(words)) window.__SAW_COCKPIT_LINE__ = true;
    }).observe(document, { childList: true, subtree: true, characterData: true });
  }, dashboard.labels.cockpitFailed);
  await page.goto("/index.html");
  await openTileFull(page, "hosts");
  // The tile leaves the overview, and Rust refuses its read as it would.
  await page.evaluate(() => {
    const view = structuredClone(window.__ANSWERS__.dashboard_view);
    view.tiles = []; view.layout.tiles = [];
    window.__ANSWERS__.dashboard_view = view;
    window.__ANSWERS__.cockpit = { __throw: "That tile is no longer on the overview." };
  });
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await expect(page.locator("#dashboardOverview .db-action-error")).toHaveText(dashboard.labels.tileGone);
  await page.waitForTimeout(1500);
  expect(await page.evaluate(() => window.__SAW_COCKPIT_LINE__)).toBe(false);
  await expect(page.locator("#dashboardOverview .db-action-error")).toHaveText(dashboard.labels.tileGone);
});

for (const [source, command] of SOURCE_READS) {
  test(`opening a ${source} tile's Full view reads ${command}${command === "cockpit" ? " with its tile" : " and no other panel, cockpit included"}`, async ({ page, baseURL }) => {
    const cockpit = await fixture(baseURL, "sample-cockpit.json");
    const tileKeys = { [tileIdFor(source)]: { title: "A Named Tile" } };
    await stubTileIpc(page, baseURL, { sources: SOURCE_READS.map(([s]) => s), cockpit, answers: {}, tileKeys });
    await page.goto("/index.html");
    await expect(page.locator(`[data-tile="${tileIdFor(source)}"]`)).toBeVisible();
    // Past the boot reads, which every panel makes once before the overview is up.
    await page.evaluate(() => { window.__CALLS__.length = 0; });
    await openTileFull(page, source);
    // Named, not visible: this double answers no panel reading, so the body stays hidden.
    await expect(page.locator("#fullView").getByText("A Named Tile", { exact: true })).toHaveCount(1);
    // The reads the view makes on opening and over the next 1s polls; slower
    // panel timers (10s and up) are not waited for.
    await expect.poll(() => lastArgs(page, command)).toMatchObject({ tile: tileIdFor(source) });
    await page.waitForTimeout(1500);
    const sent = await page.evaluate(() => window.__CALLS__.map((c) => c.command));
    // Every other panel command, and `cockpit` unless this is the Machines tile.
    const others = [...PANEL_COMMANDS, "cockpit"].filter((other) => other !== command && sent.includes(other));
    expect(others, `commands sent: ${[...new Set(sent)]}`).toEqual([]);
  });
}

test("a tile's Full view has the operator's spacing before any cockpit answer", async ({ page, baseURL }) => {
  // The cockpit call never answers with a payload; the spacing the Full view
  // paints can only have come from the overview's own read.
  await stubTileIpc(page, baseURL, {
    source: "ghRunners", cockpit: { __throw: "no cockpit" }, answers: {},
    dashboardKeys: { spacing: 21 },
    tileKeys: { [tileIdFor("ghRunners")]: { rowGapPx: 7 } },
  });
  await page.goto("/index.html");
  await openTileFull(page, "ghRunners");
  const painted = () => page.evaluate(() => [
    document.documentElement.style.getPropertyValue("--row-gap"),
    document.documentElement.style.getPropertyValue("--cockpit-gap"),
  ]);
  expect(await painted()).toEqual(["7px", "21px"]);
});

test("a Machines tile's Full view sizes its host cards from the window", async ({ page, baseURL }) => {
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  await stubTileIpc(page, baseURL, { source: "hosts", cockpit, answers: {} });
  // A grid that is not laid out measures zero, as it does while hidden.
  await page.addInitScript(() => {
    const clientWidth = Object.getOwnPropertyDescriptor(Element.prototype, "clientWidth");
    Object.defineProperty(Element.prototype, "clientWidth", {
      configurable: true,
      get() { return this.id === "cockpit" ? 0 : clientWidth.get.call(this); },
    });
  });
  await page.goto("/index.html");
  await openTileFull(page, "hosts");
  const window_ = await page.evaluate(() => document.documentElement.clientWidth);
  expect(window_).toBeGreaterThan(0);
  await expect.poll(async () => (await lastArgs(page, "cockpit")).width).toBe(window_);
});

test("two Machines tiles lay their Full views out by their own settings", async ({ page, baseURL }) => {
  const stacked = await fixture(baseURL, "sample-cockpit-stacked.json");
  const tabs = await fixture(baseURL, "sample-cockpit-tabs.json");
  const second = "full-hosts-b";
  // Rust answers each tile with its own look (cockpit_for_tile); here the
  // double answers per tile and the page must paint each tile's answer and
  // its own row gap.
  await stubTileIpc(page, baseURL, {
    sources: ["hosts", { source: "hosts", id: second }], cockpit: { __byTile: { [tileIdFor("hosts")]: stacked, [second]: tabs } },
    answers: {},
    tileKeys: {
      [tileIdFor("hosts")]: { rowGapPx: 2, coreRowSpan: 1, hostOverflow: "stack" },
      [second]: { rowGapPx: 8, coreRowSpan: 4, hostOverflow: "tabs" },
    },
  });
  await page.goto("/index.html");
  const gap = () => page.evaluate(() => document.documentElement.style.getPropertyValue("--row-gap"));

  await openTileFull(page, "hosts");
  await expect.poll(() => lastArgs(page, "cockpit")).toMatchObject({ tile: tileIdFor("hosts") });
  await expect(page.locator("#hostTabs")).toBeHidden();
  expect(await gap()).toBe("2px");

  await page.keyboard.press("Escape");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await openTileFull(page, "hosts", second);
  await expect.poll(() => lastArgs(page, "cockpit")).toMatchObject({ tile: second });
  await expect(page.locator("#hostTabs")).toBeVisible();
  expect(await gap()).toBe("8px");
});

test("two tiles of one source with different row spacing paint different gaps", async ({ page, baseURL }) => {
  const second = "full-ghRunners-b";
  await stubTileIpc(page, baseURL, {
    sources: ["ghRunners", { source: "ghRunners", id: second }], cockpit: { __throw: "no cockpit" }, answers: {},
    tileKeys: { [tileIdFor("ghRunners")]: { rowGapPx: 3 }, [second]: { rowGapPx: 11 } },
  });
  await page.goto("/index.html");
  const gap = () => page.evaluate(() => document.documentElement.style.getPropertyValue("--row-gap"));
  await openTileFull(page, "ghRunners");
  await expect.poll(gap).toBe("3px");
  await page.keyboard.press("Escape");
  await openTileFull(page, "ghRunners", second);
  await expect.poll(gap).toBe("11px");
});

test("a panel takes its content columns from the cockpit payload's panelColumns", async ({ page, baseURL }) => {
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  await stubTileIpc(page, baseURL, {
    source: "ghWorkflows", answers: {},
    cockpit: { ...cockpit, panelColumns: { ...cockpit.panelColumns, ghWorkflows: 2 } },
  });
  await page.goto("/index.html");
  await openTileFull(page, "ghWorkflows");
  await expect(page.locator("#reposPanel")).toHaveAttribute("data-cols", "2");
});
