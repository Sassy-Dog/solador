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
    expect(await height(card)).toBeLessThan(50);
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
  await expect.poll(() => page.evaluate(() => window.__MINIMIZED__["repos-all"]?.items)).toEqual(["acme"]);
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
