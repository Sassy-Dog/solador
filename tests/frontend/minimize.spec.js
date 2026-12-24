import { test, expect } from "@playwright/test";
import { openDashboard } from "./dashboard-stub.js";

// Rust decides what a minimized tile or section still says and what it leaves
// out (`minimize.rs`). These specs cover the arrows and what the page paints.
const tile = (page, id) => page.locator(`.db-tile[data-tile="${id}"]`);
// One control under both of its names.
const arrow = (scope, name) => scope.getByRole("button", { name: new RegExp(`^(Minimize|Open) ${name}$`) });
const height = (locator) => locator.evaluate((el) => el.getBoundingClientRect().height);
const top = (locator) => locator.evaluate((el) => el.getBoundingClientRect().top + window.scrollY);
const calls = (page) => page.evaluate(() => window.__CALLS__
  .filter((c) => c.command === "dashboard_minimize")
  .map(({ args }) => [args.tile, args.item, args.minimized]));
const readings = async (page, count) => {
  const from = await page.evaluate(() => window.dashboardReadsDone);
  await page.waitForFunction((want) => window.dashboardReadsDone >= want, from + count);
};

test("a tile minimizes to its title line and opens again", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  const services = tile(page, "overview-services"), a = arrow(services, "Service Health");
  const footer = await services.locator(".db-tile-footer > span").textContent();
  await expect(a).toHaveAttribute("aria-expanded", "true");
  // By keyboard: WebKit does not focus a button that is clicked.
  await a.focus();
  await page.keyboard.press("Enter");
  await expect(a).toHaveAttribute("aria-expanded", "false");
  await expect(services.locator(".db-tile-content")).toBeHidden();
  await expect(services.locator(".db-tile-footer")).toBeHidden();
  await expect(services.locator(".db-tile-summary")).toHaveText(footer);
  expect(await height(services)).toBeLessThan(60);
  // The keyboard stays on the arrow through the answer and later readings.
  await readings(page, 2);
  await expect(a).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(services.locator(".db-tile-content")).toBeVisible();
  await expect(services.locator(".db-tile-summary")).toHaveCount(0);
  await expect(a).toBeFocused();
  expect(await calls(page)).toEqual([["overview-services", null, true], ["overview-services", null, false]]);
});

for (const layout of ["cards", "sections"]) {
  test(`a repo owner minimizes to its line in ${layout}`, async ({ page, baseURL }) => {
    await openDashboard(page, baseURL, "owners", (view) => {
      for (const t of [...view.tiles, ...view.layout.tiles]) t.repoLayout = layout;
    });
    const all = tile(page, "repos-all"), five = tile(page, "repos-five");
    const acme = all.locator('.db-owner[data-owner="acme"]');
    const repos = (scope) => scope.locator('.db-item[data-id^="acme/"]');
    const totals = await acme.textContent();
    await expect(repos(all)).not.toHaveCount(0);
    await arrow(all, "acme").click();
    await expect(repos(all)).toHaveCount(0);
    await expect(acme).toBeVisible();
    expect((await acme.textContent()).slice(1)).toBe(totals.slice(1));
    // Nothing is left under the line: no column heads, no "more" line.
    if (layout === "cards")
      await expect(all.locator('.db-owner-card[data-owner="acme"] > *')).toHaveCount(1);
    await expect(repos(five)).not.toHaveCount(0);
    await expect(all.locator('.db-item[data-id^="globex/"]')).not.toHaveCount(0);
    await arrow(all, "acme").click();
    await expect(repos(all)).not.toHaveCount(0);
  });
}

test("every owner minimized leaves its lines, not an empty tile", async ({ page, baseURL }) => {
  const view = await openDashboard(page, baseURL, "owners");
  const all = tile(page, "repos-all");
  for (const owner of ["acme", "globex", "jdoe"]) {
    await arrow(all, owner).click();
    await expect(arrow(all, owner)).toHaveAttribute("aria-expanded", "false");
  }
  await expect(all.locator(".db-owner")).toHaveCount(3);
  await expect(all.locator(".db-tile-rows > .db-sub")).toHaveCount(0);
  expect(view.tiles[0].ownerGroups).toHaveLength(3);
});

test("a machine and an AI card minimize to their line", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "plan-hosts");
  for (const id of ["overview-hosts", "overview-aiUsage"]) {
    const box = tile(page, id).locator(".db-host").first();
    const name = await box.locator(".db-item-name").textContent();
    const value = await box.locator(".db-value").first().textContent();
    const card = tile(page, id).locator(".db-host").filter({ has: page.locator(`.db-minimize[aria-label$=" ${name}"]`) });
    await expect(card.locator(".db-host-stats")).toBeVisible();
    await arrow(card, name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).click();
    await expect(card.locator(".db-host-stats")).toHaveCount(0);
    await expect(card.locator(".db-item-name")).toHaveText(name);
    await expect(card.locator(".db-value")).toHaveText(value);
    // One read on the tile: the 1s repaint replaces the card, and a replaced one measures 0 (#978).
    const line = await tile(page, id).evaluate((t, name) => [...t.querySelectorAll(".db-host")]
      .find((c) => c.querySelector(".db-item-name").textContent === name).getBoundingClientRect().height, name);
    expect(line).toBeGreaterThan(0);
    expect(line).toBeLessThan(50);
  }
});

test("a click shows at once, and a reading already on its way does not undo it", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  const all = tile(page, "repos-all"), repos = all.locator('.db-item[data-id^="acme/"]');
  // One reading taken before the click, landing after the save has answered.
  await page.evaluate(() => { window.__HOLD_READ__ = true; });
  await page.waitForFunction(() => window.__RELEASE_READ__);
  await page.evaluate(() => { window.__HOLD__ = "dashboard_minimize"; });
  await arrow(all, "acme").click();
  await expect(repos).toHaveCount(0);
  await page.evaluate(() => {
    window.seen = 0;
    new MutationObserver(() => {
      window.seen += document.querySelectorAll('.db-tile[data-tile="repos-all"] .db-item[data-id^="acme/"]').length;
    }).observe(document.getElementById("dashboardOverview"), { childList: true, subtree: true });
    window.__RELEASE__();
  });
  await expect.poll(() => page.evaluate(() => window.__MINIMIZED__["repos-all"]?.items)).toEqual([await arrow(all, "acme").getAttribute("data-item")]);
  await page.evaluate(() => window.__RELEASE_READ__());
  await readings(page, 2);
  expect(await page.evaluate(() => window.seen)).toBe(0);
});

// A reading that lands while the save is still going is newer than the click
// and knows nothing of it.
test("a reading that lands before the save answers keeps the click", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  const all = tile(page, "repos-all");
  await page.evaluate(() => { window.__HOLD__ = "dashboard_minimize"; });
  await arrow(all, "acme").click();
  await readings(page, 2);
  await expect(all.locator('.db-item[data-id^="acme/"]')).toHaveCount(0);
  await expect(arrow(all, "acme")).toHaveAttribute("aria-expanded", "false");
  await page.evaluate(() => window.__RELEASE__());
});

test("side by side, a minimized tile shrinks in place and its neighbour keeps its height", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1400, height: 900 });
  await openDashboard(page, baseURL);
  // The first two tiles that share a row, and the first tile under them.
  const row = await page.locator(".db-tile").evaluateAll((els) => {
    const at = els.map((el) => ({ id: el.dataset.tile, top: Math.round(el.getBoundingClientRect().top) }));
    const first = at.find((a) => at.filter((b) => b.top === a.top).length > 1).top;
    return { ids: at.filter((a) => a.top === first).map((a) => a.id), below: at.find((a) => a.top > first)?.id };
  });
  expect(row.below).toBeTruthy();
  const natural = {};
  for (const id of row.ids) natural[id] = await tile(page, id).locator(".db-tile-content").evaluate((el) => el.firstElementChild.getBoundingClientRect().height);
  // The one that sets the row's height goes last.
  const order = [...row.ids].sort((a, b) => natural[a] - natural[b]);
  const last = order.pop(), under = tile(page, row.below);
  const was = { height: await height(tile(page, last)), top: await top(under) };
  for (const id of order) {
    await tile(page, id).locator(".db-tile-head .db-minimize").click();
    await expect.poll(() => height(tile(page, id))).toBeLessThan(60);
  }
  await expect.poll(async () => Math.abs(await height(tile(page, last)) - was.height)).toBeLessThan(2);
  expect(Math.abs(await top(under) - was.top)).toBeLessThan(2);
  await tile(page, last).locator(".db-tile-head .db-minimize").click();
  await expect.poll(async () => was.top - await top(under)).toBeGreaterThan(80);
});

test("the space goes at once and Autosize follows", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners", (view) => { view.autosize = true; });
  const fits = () => page.evaluate(() => window.__CALLS__
    .filter((c) => c.command === "window_fit_height" && c.args.auto).map((c) => c.args.contentHeight));
  await expect.poll(async () => (await fits()).length).toBeGreaterThan(0);
  await page.waitForTimeout(1600);
  const before = (await fits()).at(-1), count = (await fits()).length;
  await arrow(tile(page, "repos-all"), "GitHub Repos").click();
  await expect.poll(async () => (await fits()).length, { timeout: 1000 }).toBe(count + 1);
  const now = (await fits()).at(-1);
  expect(now).toBeLessThan(before - 100);
  // None of it is space a tile was only holding.
  expect(now).toBe(await page.evaluate(() => Math.ceil(window.soladorLayout.naturalHeight())));
});

test("a refused save opens it again and says why", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  const all = tile(page, "repos-all");
  await page.evaluate(() => { window.__REFUSE_MINIMIZE__ = "Could not save what is minimized: disk full"; });
  await arrow(all, "acme").click();
  await expect(page.locator(".db-live-note")).toHaveText("Could not save what is minimized: disk full");
  await expect(all.locator('.db-item[data-id^="acme/"]')).not.toHaveCount(0);
  await expect(arrow(all, "acme")).toHaveAttribute("aria-expanded", "true");
});

test("a copy says which tile it was made from", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  await page.evaluate(() => window.soladorDashboard.duplicateTile("repos-all"));
  const saved = await page.evaluate(() => window.__CALLS__.find((c) => c.command === "dashboard_save").args);
  expect(saved.copiedFrom).toBe("repos-all");
});

// Every place a word is found in the page, attributes included. The other
// sources' panels are left out: a runner's organization or a container may
// share a repo's name, and minimizing an owner is about the Repos tile.
const traces = (page, words) => page.evaluate((words) => {
  const found = [];
  for (const el of document.querySelectorAll("html *")) {
    if (["SCRIPT", "STYLE"].includes(el.tagName) || el.closest("section.panel:not(#reposPanel)")) continue;
    const said = [...el.attributes].map((a) => `${a.name}="${a.value}"`);
    for (const n of el.childNodes) if (n.nodeType === 3) said.push(n.data);
    for (const text of said)
      for (const word of words)
        if (text.toLowerCase().includes(word)) found.push(`${el.tagName}.${el.className}: ${text}`);
  }
  return found;
}, words);
const openView = async (page, id, name) => {
  await tile(page, id).getByRole("button", { name: "View", exact: true }).click();
  await page.getByRole("menuitem", { name, exact: true }).click();
};
const showNothing = (layout) => (view) => {
  for (const t of [...view.tiles, ...view.layout.tiles]) Object.assign(t, { repoLayout: layout, minimizedOwners: "nothing" });
};

for (const layout of ["cards", "sections"]) {
  test(`no trace of a held-back repo or owner is left in the page (${layout})`, { tag: "@webkit" }, async ({ page, baseURL }) => {
    const view = await openDashboard(page, baseURL, "owners", (view) => {
      showNothing(layout)(view);
      const orphan = [{ text: "1 repo has no account: acme/orphan", color: "#e0a03a" }];
      for (const s of [...view.tiles, view.sources.find((s) => s.id === "ghWorkflows")]) s.warnings = orphan;
    });
    const words = view.sources.find((s) => s.id === "ghWorkflows").rows.map((r) => r.id)
      .filter((id) => id.startsWith("acme/")).flatMap((id) => id.split("/"));
    const all = tile(page, "repos-all"), inspector = page.locator(".db-inspector");
    expect(words).toHaveLength(8);
    // Each view is opened once with the names in it, so what it leaves behind
    // when it closes is searched too.
    await openView(page, "repos-all", "Full view");
    await expect(page.locator("#reposBody")).toContainText("cogwheel");
    await page.keyboard.press("Escape");
    await expect(page.locator("#fullView")).toBeHidden();
    expect(await traces(page, words)).not.toEqual([]);
    for (const id of ["repos-all", "repos-five"]) await arrow(tile(page, id), "acme").click();
    const closed = all.getByRole("button", { name: "Open minimized owner" });
    await expect(closed).toHaveAttribute("aria-expanded", "false");
    await readings(page, 2);
    expect(await traces(page, words)).toEqual([]);
    await expect(all.locator(".db-owner").first()).toContainText("Minimized");

    await openView(page, "repos-all", "Detail");
    for (const kind of ["table", "list"]) {
      await inspector.locator(`[data-action="detail-view"][data-id="${kind}"]`).click();
      await expect(inspector).toHaveAttribute("data-detail-view", kind);
      await expect(inspector.locator(".db-detail-owner")).toHaveText(["Minimized", "globex", "jdoe"]);
      expect(await traces(page, words)).toEqual([]);
    }
    await inspector.locator('[data-action="close"]').click();
    // One repo's own Detail carries the source's warnings too.
    await all.locator('.db-item[data-id="globex/caliper"]').click();
    await expect(inspector).toContainText("1 repo has no account: a minimized repo");
    expect(await traces(page, words)).toEqual([]);
    await inspector.locator('[data-action="close"]').click();

    await openView(page, "repos-all", "Full view");
    const body = page.locator("#reposBody");
    await expect(body).toContainText("caliper");
    await expect(body).toHaveAttribute("data-layout", layout);
    await expect(body.getByRole("button", { name: "Open minimized owner" })).toBeVisible();
    expect(await traces(page, words)).toEqual([]);
  });
}

test("minimizing in the Full view takes the names away before it is saved", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  await openView(page, "repos-all", "Full view");
  const body = page.locator("#reposBody"), a = arrow(body, "acme");
  await expect(body).toContainText("cogwheel");
  await page.evaluate(() => { window.__HOLD__ = "dashboard_minimize"; });
  await a.focus();
  await page.keyboard.press("Enter");
  await expect(body).not.toContainText("cogwheel");
  await expect(a).toBeFocused();
  await page.evaluate(() => window.__RELEASE__());
  await expect(a).toHaveAttribute("aria-expanded", "false");
  await expect(a).toBeFocused();
});

for (const where of ["Detail", "Full view"]) {
  test(`opening an owner in ${where} opens it everywhere`, async ({ page, baseURL }) => {
    await openDashboard(page, baseURL, "owners");
    const all = tile(page, "repos-all"), repos = all.locator('.db-item[data-id^="acme/"]');
    await arrow(all, "acme").click();
    await expect(repos).toHaveCount(0);
    await openView(page, "repos-all", where);
    const view = page.locator(where === "Detail" ? ".db-inspector" : "#reposBody");
    await expect(view).toContainText("caliper");
    await expect(view).not.toContainText("cogwheel");
    // The totals stay: this tile minimizes to name and totals.
    await expect(view).toContainText("acme");
    await arrow(view, "acme").click();
    await expect(view).toContainText("cogwheel");
    if (where === "Detail") await view.locator('[data-action="close"]').click();
    else await page.keyboard.press("Escape");
    await expect(repos).not.toHaveCount(0);
  });
}

test("a minimized tile's Detail lists its owners with no arrows", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  // Opened first: a minimized tile is one line, with no View button.
  await openView(page, "repos-all", "Detail");
  await arrow(tile(page, "repos-all"), "GitHub Repos").click();
  const inspector = page.locator(".db-inspector");
  await expect(inspector.locator(".db-detail-owner")).toHaveCount(3);
  await expect(inspector.locator(".db-minimize")).toHaveCount(0);
  await expect(inspector).not.toContainText("cogwheel");
});

test("one repo's Detail closes when its owner is minimized", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  const all = tile(page, "repos-all");
  await all.locator('.db-item[data-id="acme/cogwheel"]').click();
  await expect(page.locator(".db-inspector")).toContainText("cogwheel");
  await arrow(all, "acme").click();
  await expect(page.locator(".db-inspector")).toBeHidden();
});

// The Full view polls on its own timer, so its readings race the save too.
for (const [when, hold] of [["before", "stale"], ["after", "early"]]) {
  test(`a Full view reading taken ${when} the click does not bring the names back`, async ({ page, baseURL }) => {
    await openDashboard(page, baseURL, "owners");
    await openView(page, "repos-all", "Full view");
    const body = page.locator("#reposBody"), a = arrow(body, "acme");
    await expect(body).toContainText("cogwheel");
    await page.evaluate(() => {
      window.seen = 0;
      window.watchNames = () => new MutationObserver(() => {
        if (document.getElementById("reposBody").textContent.includes("cogwheel")) window.seen++;
      }).observe(document.getElementById("reposBody"), { childList: true, subtree: true });
    });
    if (hold === "stale") {
      await page.evaluate(() => { window.__HOLD_TILE__ = "repos"; window.reading = window.__SOLADOR_GITHUB_TEST__.refresh(); });
      await page.waitForFunction(() => window.__TILE_PARKED__);
    } else await page.evaluate(() => { window.__HOLD__ = "dashboard_minimize"; });
    await a.click();
    await expect(body).not.toContainText("cogwheel");
    await page.evaluate(() => window.watchNames());
    if (hold === "stale") {
      await page.waitForFunction(() => window.__MINIMIZED__["repos-all"]);
      await page.evaluate(() => { window.__RELEASE_TILE__(); return window.reading; });
    } else {
      await page.evaluate(() => window.__SOLADOR_GITHUB_TEST__.refresh());
      await page.evaluate(() => window.__RELEASE__());
      await page.waitForFunction(() => window.__MINIMIZED__["repos-all"]);
    }
    await expect(a).toHaveAttribute("aria-expanded", "false");
    expect(await page.evaluate(() => window.seen)).toBe(0);
  });
}

test("the space goes at once in the Full view too", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  await openView(page, "repos-all", "Full view");
  const body = page.locator("#reposBody");
  await expect(body).toContainText("caliper");
  await expect.poll(() => body.evaluate((el) => el.style.minHeight)).not.toBe("");
  const before = await height(body);
  await arrow(body, "globex").click();
  await expect.poll(async () => before - await height(body), { timeout: 1000 }).toBeGreaterThan(80);
});

test("an owner's totals stay under their columns in the Full view", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners", (view) => {
    for (const t of [...view.tiles, ...view.layout.tiles]) t.repoLayout = "sections";
  });
  await openView(page, "repos-all", "Full view");
  const body = page.locator("#reposBody");
  await expect(arrow(body, "acme")).toBeVisible();
  const lefts = (row) => row.locator(".gh-cell").evaluateAll((els) => els.map((el) => Math.round(el.getBoundingClientRect().left)));
  expect(await lefts(body.locator(".gh-owner").first())).toEqual(await lefts(body.locator(".gh-row-link").first()));
});

for (const from of ["tile", "row"]) test(`Detail opened from a ${from} names nothing more once its tile is hidden`, async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners", (view) => {
    for (const s of [...view.tiles, view.sources.find((s) => s.id === "ghWorkflows")])
      s.warnings = [{ text: "1 repo has no account: acme/orphan", color: "#e0a03a" }];
  });
  const all = tile(page, "repos-all"), inspector = page.locator(".db-inspector");
  await arrow(all, "acme").click();
  if (from === "tile") await openView(page, "repos-all", "Detail");
  else await all.locator('.db-item[data-id="globex/caliper"]').click();
  await expect(inspector).toContainText("caliper");
  await page.evaluate(() => {
    const layout = window.__LAYOUT__();
    layout.tiles.find((t) => t.id === "repos-all").hidden = true;
    window.__SET_LAYOUT__(layout);
  });
  await expect(all).toHaveCount(0);
  await readings(page, 2);
  // It stays open: its Full view button is what says the tile is gone.
  await expect(inspector).toContainText("caliper");
  for (const name of ["cogwheel", "orphan"]) await expect(inspector).not.toContainText(name);
});

test("a hidden tile's Detail still follows its arrows", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  const inspector = page.locator(".db-inspector");
  await openView(page, "repos-all", "Detail");
  await page.evaluate(() => {
    const layout = window.__LAYOUT__();
    layout.tiles.find((t) => t.id === "repos-all").hidden = true;
    window.__SET_LAYOUT__(layout);
  });
  await expect(tile(page, "repos-all")).toHaveCount(0);
  await expect(inspector).toContainText("cogwheel");
  // Before the save answers: a hidden tile is marked like any other.
  await page.evaluate(() => { window.__HOLD__ = "dashboard_minimize"; });
  await arrow(inspector, "acme").click();
  await expect(inspector).not.toContainText("cogwheel");
  await readings(page, 2);
  await expect(inspector).not.toContainText("cogwheel");
  expect(await page.evaluate(() => window.__MINIMIZED__["repos-all"])).toBeUndefined();
  await page.evaluate(() => window.__RELEASE__());
  await arrow(inspector, "acme").click();
  await expect(inspector).toContainText("cogwheel");
});

test("a removed tile's Detail keeps to that tile's repos", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners", (view) => {
    for (const t of [view.tiles[0], view.layout.tiles[0]]) t.selectedRepos = ["globex/caliper"];
    view.tiles[0].rows = view.tiles[0].rows.filter((r) => r.id === "globex/caliper");
    view.tiles[0].ownerGroups = view.tiles[0].ownerGroups.filter((g) => g.owner === "globex");
  });
  const inspector = page.locator(".db-inspector");
  await openView(page, "repos-all", "Detail");
  await expect(inspector).not.toContainText("cogwheel");
  await page.evaluate(() => {
    const layout = window.__LAYOUT__();
    layout.tiles = layout.tiles.filter((t) => t.id !== "repos-all");
    window.__SET_LAYOUT__(layout);
  });
  await expect(tile(page, "repos-all")).toHaveCount(0);
  await readings(page, 2);
  await expect(inspector).toContainText("caliper");
  await expect(inspector).not.toContainText("cogwheel");
  await inspector.locator('[data-action="detail-view"][data-id="list"]').click();
  await expect(page.locator(".db-live-note")).toHaveText("That tile is no longer on the overview.");
});

test("a removed tile's Detail still does not name what was minimized in it", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners", (view) => {
    for (const s of [...view.tiles, view.sources.find((s) => s.id === "ghWorkflows")])
      s.warnings = [{ text: "1 repo has no account: acme/orphan", color: "#e0a03a" }];
  });
  const inspector = page.locator(".db-inspector");
  await arrow(tile(page, "repos-all"), "acme").click();
  await openView(page, "repos-all", "Detail");
  await expect(inspector).toContainText("a minimized repo");
  await page.evaluate(() => {
    const layout = window.__LAYOUT__();
    layout.tiles = layout.tiles.filter((t) => t.id !== "repos-all");
    window.__SET_LAYOUT__(layout);
  });
  await expect(tile(page, "repos-all")).toHaveCount(0);
  await readings(page, 2);
  await expect(inspector).toContainText("caliper");
  for (const name of ["cogwheel", "orphan"]) await expect(inspector).not.toContainText(name);
});

const removeLater = (page, id) => page.evaluate((id) => {
  const layout = window.__LAYOUT__();
  layout.tiles = layout.tiles.filter((t) => t.id !== id);
  window.__SET_LAYOUT__(layout);
}, id);

test("a Detail keeps its tile's last edit when the tile is then removed in the same Settings visit", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  const inspector = page.locator(".db-inspector");
  await openView(page, "repos-all", "Detail");
  await expect(inspector).toContainText("cogwheel");
  await page.evaluate(() => window.soladorSettings.open({ page: "tile:repos-all" }));
  await page.locator('#tile-selectedRepos input[value="globex/caliper"]').check();
  await expect.poll(() => page.evaluate(() => window.__LAYOUT__().tiles.find((t) => t.id === "repos-all")?.selectedRepos))
    .toEqual(["globex/caliper"]);
  await page.locator('#tilePage [data-do="remove"]').click();
  await expect.poll(() => page.evaluate(() => window.__LAYOUT__().tiles.some((t) => t.id === "repos-all"))).toBe(false);
  await page.locator("#settingsClose").click();
  await readings(page, 2);
  await expect(inspector).toContainText("caliper");
  await expect(inspector).not.toContainText("cogwheel");
});

test("a removed tile's Detail stays on List", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  const inspector = page.locator(".db-inspector"), list = inspector.locator('[data-action="detail-view"][data-id="list"]');
  await openView(page, "repos-all", "Detail");
  await list.click();
  await expect(inspector).toHaveAttribute("data-detail-view", "list");
  await removeLater(page, "repos-all");
  await expect(tile(page, "repos-all")).toHaveCount(0);
  await readings(page, 2);
  await expect(inspector).toHaveAttribute("data-detail-view", "list");
  await expect(list).toHaveAttribute("aria-pressed", "true");
});

test("a removed tile's arrow is refused as Rust refuses it", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  await openView(page, "repos-all", "Detail");
  await removeLater(page, "repos-all");
  await expect(tile(page, "repos-all")).toHaveCount(0);
  await readings(page, 2);
  await arrow(page.locator(".db-inspector"), "acme").click();
  await expect(page.locator(".db-live-note")).toHaveText("That tile is no longer on the dashboard.");
});
