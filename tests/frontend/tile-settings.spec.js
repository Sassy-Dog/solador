import { test, expect } from "@playwright/test";
import { openDashboard } from "./dashboard-stub.js";

// Every tile's page in Settings, over the dashboard's own test double: the
// readings are Rust's fixtures and the saves are the double's.

const entry = (page, id) => page.locator(`.nav-item[data-page="${id}"]`);
const body = (page) => page.locator("#settingsBody");

/** Opens Settings from the gear and chooses a page from its list. */
async function openPage(page, baseURL, id, prepare = null) {
  const model = await openDashboard(page, baseURL, false, prepare);
  await page.locator('.db-chrome [data-action="settings"]').click();
  await expect(page.locator("#settings")).toBeVisible();
  await entry(page, id).click();
  await expect(entry(page, id)).toHaveAttribute("aria-current", "page");
  return model;
}
const HOSTS = "tile:overview-hosts", REPOS = "tile:overview-ghWorkflows";
const calls = (page, command) => page.evaluate((c) => window.__CALLS__.filter((x) => x.command === c).map((x) => x.args), command);
const headings = (page) => page.locator("#tilePage h3").allTextContents();

test("a tile's page shows its settings in order under a live preview", async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL, HOSTS);
  await expect(page.locator("#tilePage h2")).toHaveText("Machines");
  expect(await headings(page)).toEqual(["Preview", "Display", "Layout", "Other views", "Every Machines tile"]);
  await expect(page.locator("#tilePage .db-preview-tile")).toHaveCount(1);
  // Each field is one Rust lists for this source, in its order, holding the tile's value.
  const fields = model.configure.sections.flatMap((s) => s.fields)
    .filter((f) => !f.sources || f.sources.includes("hosts"));
  expect(await page.locator("#tilePage [data-field]").evaluateAll((els) => els.map((el) => el.dataset.field)))
    .toEqual(fields.map((f) => f.id));
  await expect(page.locator("#tile-title")).toHaveValue("Machines");
  await expect(page.locator("#tile-showDisk")).toHaveValue("true");
  await expect(page.locator("#tile-position")).toHaveValue("start");
});

test("a page shows only the fields its tile has", async ({ page, baseURL }) => {
  await openPage(page, baseURL, REPOS);
  await expect(page.locator('#tilePage [data-field="repoLayout"]')).toBeVisible();
  await expect(page.locator('#tilePage [data-field="showDisk"]')).toHaveCount(0);
  await expect(page.locator("#tile-position")).toHaveValue("after:overview-hosts");
  await expect(page.locator('#tilePage [data-field="selectedRepos"] input').first()).not.toBeChecked();
});

test("the preview follows new readings and leaves a field being typed in alone", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL, HOSTS);
  const name = page.locator("#tile-title");
  await name.fill("Half typ");
  const rows = structuredClone(model.sources.find((s) => s.id === "hosts").rows);
  rows[0].label = "renamed-machine";
  await page.evaluate((next) => window.__SET_SOURCE_ROWS__("hosts", next), rows);
  await expect(page.locator("#tilePage .db-preview-tile")).toContainText("renamed-machine");
  await expect(name).toHaveValue("Half typ");
  await expect(name).toBeFocused();
});

for (const width of [1028, 1500]) {
  test(`the preview uses the size the dashboard had at ${width} px`, { tag: "@webkit" }, async ({ page, baseURL }) => {
    await page.setViewportSize({ width, height: 800 });
    // One width per size class, so using the wrong class shows.
    await openPage(page, baseURL, HOSTS, (view) => {
      for (const t of [...view.layout.tiles, ...view.tiles])
        if (t.id === "overview-hosts") Object.assign(t, { width: "medium", widths: { compact: "wide", wide: "small" } });
    });
    const asked = (await calls(page, "dashboard_view")).map((a) => a.width);
    expect(new Set(asked).size).toBe(1);
    const label = await page.locator('#tilePage [data-field="width"] label').textContent();
    const shown = await page.locator("#tile-width").inputValue();
    expect(label).toMatch(/^Width \(.+\)$/);
    await expect(page.locator("#tilePage .db-preview-tile")).toHaveAttribute("data-width", shown);
    await page.locator("#settingsClose").click();
    await expect(page.locator('[data-tile="overview-hosts"]')).toHaveAttribute("data-width", shown);
  });
}

test("every tile in the list opens its own page", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  const items = await page.locator('.nav-group[data-group="tiles"] .nav-item').evaluateAll((els) =>
    els.map((el) => [el.dataset.page, el.querySelector(".nav-title").textContent]));
  expect(items.length).toBeGreaterThan(5);
  for (const [id, title] of items) {
    await entry(page, id).click();
    await expect(page.locator("#tilePage h2")).toHaveText(title);
    await expect(page.locator("#tilePage .db-preview-tile")).toHaveCount(id.startsWith("tile:") ? 1 : 0);
  }
});

test("the list says which tiles are hidden or not on the dashboard", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await expect(entry(page, "tile:overview-services").locator(".nav-note")).toHaveCount(0);
  // Hidden from somewhere else: the list follows the next reading.
  await page.evaluate(() => {
    const next = window.__LAYOUT__();
    next.revision += 1;
    next.tiles.find((t) => t.id === "overview-services").hidden = true;
    window.__SET_LAYOUT__(next);
  });
  await expect(entry(page, "tile:overview-services").locator(".nav-note")).toHaveText("Hidden");
  await expect(entry(page, "tile-type:usage").locator(".nav-note")).toHaveText("Not on dashboard");
  await expect(entry(page, HOSTS).locator(".nav-note")).toHaveCount(0);
});

test("the dashboard is read while a tile page is open and not on a source page", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  const before = (await calls(page, "dashboard_view")).length;
  await expect.poll(async () => (await calls(page, "dashboard_view")).length).toBeGreaterThan(before + 1);
  await entry(page, "about").click();
  await expect(body(page)).toHaveAttribute("data-page", "about");
  // One read may already have been on its way.
  await page.waitForTimeout(200);
  const after = (await calls(page, "dashboard_view")).length;
  await page.waitForTimeout(2300);
  expect((await calls(page, "dashboard_view")).length).toBe(after);
});

// The dashboard is hidden behind Settings, where every width measures zero.
test("the dashboard comes back painted at its real size after a tile page", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  const boxes = () => page.locator(".db-tile").evaluateAll((els) => els.map((el) => {
    const r = el.getBoundingClientRect();
    return [Math.round(r.width), Math.round(r.height)];
  }));
  await page.waitForTimeout(300);
  const before = await boxes();
  await page.locator('.db-chrome [data-action="settings"]').click();
  await entry(page, HOSTS).click();
  await page.waitForTimeout(1500);
  await page.locator("#settingsClose").click();
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await expect.poll(boxes).toEqual(before);
});

test("a tile page reads like the other settings pages", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  const look = (locator) => locator.evaluate((el) => {
    const s = getComputedStyle(el);
    return [s.fontSize, s.color, s.fontWeight];
  });
  const mine = [await look(page.locator("#tilePage h2")), await look(page.locator("#tilePage .connection-heading .help"))];
  // The card's own title sits at its top, not in the middle of a gap.
  const gap = await page.evaluate(() => {
    const card = document.querySelector("#tilePage .db-preview-tile"), title = card.querySelector("h4");
    return title.getBoundingClientRect().top - card.getBoundingClientRect().top;
  });
  expect(gap).toBeLessThan(20);
  // No tile's name is cut to make room for its note.
  const cut = await page.locator('.nav-group[data-group="tiles"] .nav-title').evaluateAll((els) =>
    els.filter((el) => el.scrollWidth > el.clientWidth).map((el) => el.textContent));
  expect(cut).toEqual([]);
  await entry(page, "source:local").click();
  expect([await look(page.locator("#settingsBody h2").first()),
    await look(page.locator("#settingsBody .connection-heading .help").first())]).toEqual(mine);
});
