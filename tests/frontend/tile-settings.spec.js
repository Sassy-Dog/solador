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

// Saving. Every field saves on its own; there is no Apply.
const NAME_REFUSED = "Use a tile name between 1 and 64 characters.";
const saves = async (page) => (await calls(page, "dashboard_save")).map((a) => a.layout.tiles);
const lastSaved = async (page, id) => (await saves(page)).at(-1)?.find((t) => t.id === id);
const undo = (page) => page.locator("#settingsUndo");

test("a menu, a tick and a number each save on their own", async ({ page, baseURL }) => {
  await openPage(page, baseURL, REPOS);
  await page.locator("#tile-presentation").selectOption("detailed");
  await expect.poll(async () => (await lastSaved(page, "overview-ghWorkflows"))?.presentation).toBe("detailed");
  await expect(page.locator("#tilePage .db-preview-tile")).toHaveAttribute("data-presentation", "detailed");
  await page.locator("#tile-rowSpan").selectOption("2");
  await expect.poll(async () => (await lastSaved(page, "overview-ghWorkflows"))?.rowSpan).toBe(2);
  const repo = page.locator("#tile-selectedRepos input").nth(1);
  await repo.check();
  const id = await repo.getAttribute("value");
  await expect.poll(async () => (await lastSaved(page, "overview-ghWorkflows"))?.selectedRepos).toEqual([id]);
  await page.locator("#tile-rowGapPx").fill("4");
  await page.locator("#tile-rowGapPx").press("Enter");
  await expect.poll(async () => (await lastSaved(page, "overview-ghWorkflows"))?.rowGapPx).toBe(4);
  expect(await saves(page)).toHaveLength(4);
});

test("Minimized owners show saves on change", async ({ page, baseURL }) => {
  await openPage(page, baseURL, REPOS);
  const choice = page.getByLabel("Minimized owners show");
  await expect(choice).toHaveValue("totals");
  await choice.selectOption({ label: "Nothing" });
  await expect.poll(async () => (await calls(page, "dashboard_save")).at(-1)?.layout.tiles
    .find((t) => t.id === "overview-ghWorkflows").minimizedOwners).toBe("nothing");
});

test("a choice shows at once and is not put back while it saves", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await page.evaluate(() => { window.__HOLD_SAVE__ = true; });
  await page.locator("#tile-rowSpan").selectOption("2");
  await page.waitForFunction(() => window.__RELEASE_SAVE__);
  await page.evaluate(() => window.soladorTileSettings.repaint());
  await expect(page.locator("#tile-rowSpan")).toHaveValue("2");
  await page.evaluate(() => window.__RELEASE_SAVE__());
  await expect(undo(page)).toBeVisible();
  await expect(page.locator("#tile-rowSpan")).toHaveValue("2");
});

test("a refused name stays in its field with Rust's reason", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await page.evaluate((why) => { window.__REFUSE_SAVE__ = why; }, NAME_REFUSED);
  const name = page.locator("#tile-title"), why = page.locator('[data-field="title"] [role="alert"]');
  await name.fill("Bad");
  await name.press("Enter");
  await expect(why).toHaveText(NAME_REFUSED);
  await expect(name).toHaveValue("Bad");
  await expect(name).toHaveAttribute("aria-describedby", await why.getAttribute("id"));
  await page.locator("#settingsClose").click();
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  // Editing it takes both down.
  await name.fill("Better");
  await expect(why).toHaveCount(0);
  await name.press("Enter");
  await expect(page.locator("#settingsConfirm")).toBeHidden();
  await expect.poll(async () => (await lastSaved(page, "overview-hosts"))?.title).toBe("Better");
});

test("a refused value can be discarded on the way out", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await page.evaluate((why) => { window.__REFUSE_SAVE__ = why; }, NAME_REFUSED);
  await page.locator("#tile-title").fill("Bad");
  await entry(page, "about").click();
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await expect(page.locator("#tile-title")).toHaveValue("Bad");
  await page.locator("#settingsConfirm .discard").click();
  await expect(body(page)).toHaveAttribute("data-page", "about");
  await entry(page, HOSTS).click();
  await expect(page.locator("#tile-title")).toHaveValue("Machines");
});

test("a name still being typed is saved when Done is pressed", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await page.locator("#tile-title").fill("Lab");
  // Without the blur a real press brings first.
  await page.locator("#settingsClose").evaluate((el) => el.click());
  await expect(page.locator('[data-tile="overview-hosts"] .db-tile-head')).toContainText("Lab");
  expect((await saves(page)).length).toBe(1);
});

test("typed text is saved when another page is chosen from the list", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await page.locator("#tile-title").fill("Lab");
  await entry(page, REPOS).click();
  await expect(page.locator("#tilePage h2")).toHaveText("GitHub Repos");
  await expect(entry(page, HOSTS).locator(".nav-title")).toHaveText("Lab");
  expect((await saves(page)).length).toBe(1);
});

test("Escape in a field puts the saved value back, and a second Escape leaves", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  const name = page.locator("#tile-title");
  await name.fill("Half typ");
  await name.press("Escape");
  await expect(name).toHaveValue("Machines");
  await expect(page.locator("#settings")).toBeVisible();
  await name.press("Escape");
  await expect(page.locator("#settings")).toBeHidden();
  expect(await saves(page)).toHaveLength(0);
});

test("an emptied field puts the saved value back", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  for (const [id, value] of [["#tile-title", "Machines"], ["#tile-rowGapPx", "0"]]) {
    await page.locator(id).fill("");
    await page.locator(id).press("Enter");
    await expect(page.locator(id)).toHaveValue(value);
  }
  expect(await saves(page)).toHaveLength(0);
});

test("Undo in the top bar names the change and the page follows it", async ({ page, baseURL }) => {
  await openPage(page, baseURL, REPOS);
  await expect(undo(page)).toBeHidden();
  await page.locator("#tile-rowSpan").selectOption("2");
  await expect(undo(page)).toHaveText("Undo GitHub Repos height");
  // On every page, not only the tile's.
  await entry(page, "about").click();
  await expect(undo(page)).toHaveText("Undo GitHub Repos height");
  await entry(page, REPOS).click();
  await undo(page).click();
  await expect(page.locator("#tile-rowSpan")).toHaveValue("1");
  await expect(undo(page)).toBeHidden();
});

test("Undo from another page brings a removed tile back to the list", async ({ page, baseURL }) => {
  await openPage(page, baseURL, REPOS);
  await page.locator('#tilePage [data-do="remove"]').click();
  await expect(entry(page, REPOS)).toHaveCount(0);
  await entry(page, "about").click();
  await expect(undo(page)).toHaveText("Undo removing GitHub Repos");
  await undo(page).click();
  await expect(entry(page, REPOS)).toBeVisible();
  await expect(body(page)).toHaveAttribute("data-page", "about");
});

test("a layout saved elsewhere drops Undo even while Settings is open", async ({ page, baseURL }) => {
  await openPage(page, baseURL, REPOS);
  await page.locator("#tile-rowSpan").selectOption("2");
  await expect(undo(page)).toBeVisible();
  // A source saved with its tile, answered by a shared setting's save before
  // any reading saw it: the one on its way is from before.
  await page.evaluate(() => { window.__HOLD_READ__ = true; });
  await page.waitForFunction(() => window.__RELEASE_READ__);
  await page.evaluate(() => {
    const layout = window.__LAYOUT__();
    layout.tiles.push({ ...layout.tiles[0], id: "added-elsewhere" });
    window.__SET_LAYOUT__(layout);
  });
  const cadence = page.locator('#tilePage [id^="tile-cadence-"]').first();
  await cadence.fill("7 minutes");
  await cadence.press("Enter");
  await expect(entry(page, "tile:added-elsewhere")).toBeVisible();
  await expect(undo(page)).toBeHidden();
  await page.evaluate(() => window.__RELEASE_READ__());
  await expect(undo(page)).toBeHidden();
});

test("Remove tile leaves its page for one that exists", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, REPOS);
  await page.locator('#tilePage [data-do="remove"]').click();
  // The type still has a source, so its own page takes over.
  await expect(entry(page, "tile-type:ghWorkflows")).toHaveAttribute("aria-current", "page");
  await expect(page.locator("#tilePage h2")).toHaveText("GitHub Repos");
  await expect(page.locator("#tilePage h2")).toBeFocused();
  await expect(page.locator("#tilePage .db-preview-tile")).toHaveCount(0);
});

test("Hide moves the tile's entry and keeps its page open", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  const hide = page.locator('#tilePage [data-do="hide"]');
  await expect(hide).toHaveText("Hide");
  await hide.click();
  await expect(entry(page, HOSTS).locator(".nav-note")).toHaveText("Hidden");
  await expect(entry(page, HOSTS)).toHaveAttribute("aria-current", "page");
  await expect(hide).toHaveText("Show on dashboard");
  await expect(hide).toBeFocused();
  await expect(page.locator("#tilePage .db-preview-tile")).toHaveCount(1);
  await hide.click();
  await expect(entry(page, HOSTS).locator(".nav-note")).toHaveCount(0);
});

test("Duplicate saves the copy after its original and opens its page", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await page.locator('#tilePage [data-do="duplicate"]').click();
  await expect(page.locator("#tile-title")).toHaveValue("Machines copy");
  await expect(page.locator("#tile-position")).toHaveValue("after:overview-hosts");
  const [tiles] = await saves(page);
  expect(tiles.slice(0, 2).map((t) => t.title)).toEqual(["Machines", "Machines copy"]);
  await expect(undo(page)).toHaveText("Undo adding Machines copy");
});

test("a header action that fails says why on the page", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await page.evaluate(() => { window.__REFUSE_SAVE__ = "Could not save the dashboard."; });
  await page.locator('#tilePage [data-do="remove"]').click();
  await expect(page.locator("#tilePage .tile-problem")).toHaveText("Could not save the dashboard.");
  await expect(entry(page, HOSTS)).toHaveAttribute("aria-current", "page");
});

test("a tile removed from elsewhere takes its page with it", async ({ page, baseURL }) => {
  await openPage(page, baseURL, REPOS);
  await page.evaluate(() => {
    const next = window.__LAYOUT__();
    next.revision += 1;
    next.tiles = next.tiles.filter((t) => t.id !== "overview-ghWorkflows");
    window.__SET_LAYOUT__(next);
  });
  await expect(entry(page, "tile-type:ghWorkflows")).toHaveAttribute("aria-current", "page");
});

// What every tile of a type shares. Saved apart from the layout, so Undo does
// not cover it, and the same on a tile's page and on its type's.
const lastCall = async (page, command) => (await calls(page, command)).at(-1);
const RUNNERS = "tile:overview-ghRunners";
const machine = (page, id) => page.locator(`[data-machine="${id}"]`);

test("typing in a machine's row gives it its own four limits", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  const row = machine(page, "nuc-spare");
  await expect(row).toHaveAttribute("data-follows", "true");
  await row.locator('[data-limit="cpuWarning"]').fill("80");
  await row.locator('[data-limit="cpuCritical"]').fill("95");
  await row.locator('[data-limit="cpuCritical"]').press("Enter");
  await expect.poll(() => lastCall(page, "machine_save_alerts")).toMatchObject({
    hostId: "nuc-spare", thresholds: { cpuWarning: 80, cpuCritical: 95, ramWarning: 70, ramCritical: 90 } });
  await expect(row).toHaveAttribute("data-follows", "false");
  await row.getByRole("button", { name: /^Follow all machines/ }).click();
  await expect.poll(() => lastCall(page, "machine_save_alerts")).toMatchObject({ hostId: "nuc-spare", thresholds: null });
  await expect(row).toHaveAttribute("data-follows", "true");
  await expect(row.locator('[data-limit="cpuWarning"]')).toHaveValue("70");
  await expect(undo(page)).toBeHidden();
});

test("moving between limits in one row saves nothing until the row is left", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  const all = machine(page, "all");
  await all.locator('[data-limit="cpuWarning"]').fill("60");
  await all.locator('[data-limit="cpuCritical"]').focus();
  await page.waitForTimeout(150);
  expect(await calls(page, "machine_save_alerts")).toEqual([]);
  await page.locator("#tile-title").focus();
  await expect.poll(() => lastCall(page, "machine_save_alerts")).toMatchObject({ hostId: null, thresholds: { cpuWarning: 60 } });
  // The machines that follow show the new number at once.
  await expect(machine(page, "nuc-spare").locator('[data-limit="cpuWarning"]')).toHaveValue("60");
});

test("a refused row keeps its numbers and says why", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await page.evaluate(() => { window.__FAIL_ALERTS__ = true; });
  const row = machine(page, "ubu-01"), limit = row.locator('[data-limit="ramWarning"]');
  await limit.fill("99");
  await limit.press("Enter");
  await expect(row.locator('[role="alert"]')).toHaveText("Could not save the machine alert limits.");
  await expect(limit).toHaveValue("99");
  await page.locator("#settingsClose").click();
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await limit.press("Escape");
  await expect(limit).toHaveValue("70");
  await expect(page.locator("#settingsConfirm")).toBeHidden();
});

test("a machine that appears during typing does not disturb the row", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL, HOSTS);
  const limit = machine(page, "nuc-spare").locator('[data-limit="cpuWarning"]');
  await limit.fill("81");
  const hosts = structuredClone(model.sources.find((s) => s.id === "hosts"));
  hosts.rows.unshift({ ...hosts.rows[0], id: "fresh", label: "fresh-machine" });
  hosts.rows = hosts.rows.filter((r) => r.id !== "mac-mini");
  hosts.machineAlerts.byHost.fresh = { ...hosts.machineAlerts.byHost["nuc-spare"], hostId: "fresh" };
  await page.evaluate((next) => {
    const sources = JSON.parse(JSON.stringify(next));
    window.__SET_DASHBOARD__({ sources });
  }, model.sources.map((s) => (s.id === "hosts" ? hosts : s)));
  await expect(machine(page, "fresh")).toBeVisible();
  await expect(machine(page, "mac-mini")).toHaveCount(0);
  await expect(limit).toHaveValue("81");
  await expect(limit).toBeFocused();
});

test("volumes are ticked for the machine picked", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  const picker = page.locator("#tile-volumes-machine"), ticks = page.locator(".tile-volumes input");
  await picker.selectOption("ubu-01");
  await expect(ticks).toHaveCount(3);
  await expect(ticks.first()).toBeChecked();
  const mount = await ticks.first().getAttribute("value");
  await ticks.first().uncheck();
  await expect.poll(() => lastCall(page, "machine_set_volume_hidden")).toMatchObject({ hostId: "ubu-01", mount, hidden: true });
  await expect(ticks.first()).not.toBeChecked();
  await page.evaluate(() => { window.__FAIL_VOLUME__ = true; });
  await ticks.nth(1).evaluate((el) => el.click());
  await expect(page.locator('.tile-volumes [role="alert"]')).toHaveText("Could not save the hidden volumes.");
  await expect(ticks.nth(1)).toBeChecked();
  await picker.selectOption("mac-mini");
  await expect(ticks).toHaveCount(0);
});

test("a type with no tile offers Add to dashboard and its shared settings only", async ({ page, baseURL }) => {
  await openPage(page, baseURL, "tile-type:containers");
  expect(await headings(page)).toEqual(["Every Containers / VMs tile"]);
  await expect(page.locator("#tilePage [data-field]")).toHaveCount(0);
  await expect(page.locator("[data-rule]").first()).toBeVisible();
  await page.getByRole("button", { name: "Add to dashboard" }).click();
  await expect(page.locator("#tilePage h2")).toHaveText("Containers / VMs");
  await expect(page.locator("#tilePage .db-preview-tile")).toHaveCount(1);
  await expect(currentEntry(page)).toHaveAttribute("data-page", /^tile:/);
  expect((await saves(page)).at(-1).at(-1).source).toBe("containers");
});
const currentEntry = (page) => page.locator('.nav-item[aria-current="page"]');

test("a refresh rate saves when the field is left", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, "tile:overview-services");
  const rate = page.locator("#tile-cadence-services"), box = page.locator('[data-cadence="services"]');
  await rate.fill("2m");
  await page.locator("#tile-title").focus();
  await expect.poll(() => lastCall(page, "panel_interval_save")).toMatchObject({ panel: "services", text: "2m" });
  // Rust's spelling of it comes back.
  await expect(rate).toHaveValue("2 minutes");
  await rate.fill("soon");
  await rate.press("Enter");
  await expect(box.locator('[role="alert"]')).toContainText("needs a whole number and a unit");
  await expect(rate).toHaveValue("soon");
  await rate.press("Escape");
  await box.getByRole("button", { name: /^Use default/ }).click();
  await expect.poll(() => lastCall(page, "panel_interval_clear")).toMatchObject({ panel: "services" });
  await expect(box.getByRole("button", { name: /^Use default/ })).toBeDisabled();
});

test("a container rule saves field by field, and text typed in the next one stays", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, "tile-type:containers");
  const rows = page.locator("[data-rule]"), before = await rows.count();
  const pattern = rows.first().locator('[data-rule-field="pattern"]'), label = rows.first().locator('[data-rule-field="label"]');
  await pattern.fill("web-*");
  await label.focus();
  await label.fill("half");
  await expect.poll(() => lastCall(page, "container_rule_set")).toMatchObject({ index: 0, field: "pattern", value: "web-*" });
  await page.waitForTimeout(1200);
  await expect(label).toHaveValue("half");
  await expect(label).toBeFocused();
  await label.press("Escape");
  await page.locator('[data-do="rule-add"]').click();
  await expect(rows).toHaveCount(before + 1);
  await expect(rows.last().locator('[data-rule-field="pattern"]')).toBeFocused();
  // Delete asks once, and leaving it takes the question back.
  const remove = rows.last().locator('[data-do="rule-remove"]'), rest = await remove.textContent();
  await remove.click();
  await expect(remove).not.toHaveText(rest);
  await rows.first().locator('[data-rule-field="pattern"]').focus();
  await expect(remove).toHaveText(rest);
  expect(await calls(page, "container_rule_remove")).toEqual([]);
  await remove.click();
  await remove.click();
  await expect(rows).toHaveCount(before);
});

test("moving a rule keeps focus on the arrow that moved it", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, "tile-type:containers");
  const rows = page.locator("[data-rule]");
  const first = await rows.first().locator('[data-rule-field="pattern"]').inputValue();
  await rows.first().locator('[data-do="down"]').click();
  await expect(rows.nth(1).locator('[data-rule-field="pattern"]')).toHaveValue(first);
  await expect.poll(() => page.evaluate(() => document.activeElement.closest("[data-rule]")?.dataset.rule)).toBe("1");
});

test("group labels are added, moved and removed from the page", async ({ page, baseURL }) => {
  await openPage(page, baseURL, RUNNERS);
  const rows = page.locator("[data-group-label]"), before = await rows.count();
  const input = page.locator("#tile-group-label");
  await input.fill("gpu");
  await page.locator("#settingsClose").click();
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await input.press("Enter");
  await expect(rows).toHaveCount(before + 1);
  await expect(input).toHaveValue("");
  await expect(input).toBeFocused();
  expect(await lastCall(page, "runner_group_label_add")).toMatchObject({ label: "gpu" });
  await rows.last().locator('[data-do="up"]').click();
  await expect.poll(() => lastCall(page, "runner_group_label_move")).toMatchObject({ label: "gpu", up: true });
  const remove = page.locator('[data-group-label="gpu"] [data-do="label-remove"]');
  await remove.click();
  await remove.click();
  await expect(rows).toHaveCount(before);
  await page.evaluate(() => { window.__FAIL_GROUP_LABEL__ = true; });
  await input.fill("again");
  await input.press("Enter");
  await expect(page.locator('.tile-group-labels [role="alert"]')).toHaveText("Could not save the group labels.");
  await expect(input).toHaveValue("again");
});

test("billing alerts save from the page, each on the newest of the others", async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL, HOSTS);
  await page.evaluate(() => {
    const next = window.__LAYOUT__();
    next.revision += 1;
    next.tiles.push({ ...next.tiles[0], id: "bill", source: "actionsBilling", title: "Actions billing" });
    window.__SET_LAYOUT__(next);
  });
  await entry(page, "tile:bill").click();
  const fields = model.sources.find((s) => s.id === "actionsBilling").billingAlerts.fields;
  const numbers = fields.filter((f) => f.kind === "number");
  const spike = page.locator("#tile-billing-spikeMultiple");
  await spike.fill("0.5");
  await spike.press("Enter");
  await expect(page.locator('[data-billing="spikeMultiple"] [role="alert"]')).toHaveText("Enter a spike multiple above 1, such as 3.");
  // Another field saves without dragging the refused value along.
  const other = numbers.find((f) => f.id !== "spikeMultiple");
  await page.locator(`#tile-billing-${other.id}`).fill("7");
  await page.locator(`#tile-billing-${other.id}`).press("Enter");
  const saved = Object.fromEntries(fields.map((f) => [f.id, f.value]));
  await expect.poll(async () => (await lastCall(page, "actions_billing_save_alerts"))?.alerts).toEqual({ ...saved, [other.id]: 7 });
  await expect(spike).toHaveValue("0.5");
  // Two that both save: the second carries what the first one stored.
  await spike.fill("4");
  await spike.press("Enter");
  await expect.poll(async () => (await lastCall(page, "actions_billing_save_alerts"))?.alerts).toEqual({ ...saved, spikeMultiple: 4, [other.id]: 7 });
});

test("rules line up whatever their kind, and a narrow page keeps its margin", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1028, height: 900 });
  await openPage(page, baseURL, "tile-type:containers");
  // One left edge per column, over Collapse, Hide and Expect rows alike.
  for (const part of ['[data-rule-field="host"]', '[data-do="up"]', '[data-do="rule-remove"]']) {
    const edges = await page.locator(`[data-rule] ${part}`).evaluateAll((els) => els.map((el) => Math.round(el.getBoundingClientRect().left)));
    expect(edges.length).toBeGreaterThan(3);
    expect(new Set(edges).size, part).toBe(1);
  }
  await page.setViewportSize({ width: 700, height: 900 });
  const gap = await page.locator("#tilePage h2").evaluate((el) =>
    el.getBoundingClientRect().left - el.closest(".settings-shell").getBoundingClientRect().left);
  expect(gap).toBeGreaterThanOrEqual(12);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

// Ways in from the dashboard, and the way back.
const card = (page, id) => page.locator(`#dashboardOverview [data-tile="${id}"]`);
const view = async (page, id, name) => {
  await card(page, id).getByRole("button", { name: "View", exact: true }).click();
  await page.getByRole("menuitem", { name, exact: true }).click();
};
const heading = (page) => page.locator("#tilePage h2");
const done = (page) => page.locator("#settingsClose").click();

test("every way in opens the page, and the dashboard has no Configure sheet", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await view(page, "overview-ghWorkflows", "Configure");
  await expect(heading(page)).toHaveText("GitHub Repos");
  await expect(currentEntry(page)).toHaveAttribute("data-page", REPOS);
  await done(page);
  // It did not turn editing on.
  await expect(page.locator('.db-chrome [data-action="edit"]')).toHaveAttribute("aria-pressed", "false");
  await page.locator('.db-chrome [data-action="edit"]').click();
  await card(page, "overview-services").locator('[data-action="configure"]').click();
  await expect(heading(page)).toHaveText("Service Health");
  await done(page);
  await expect(page.locator('.db-chrome [data-action="edit"]')).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator("#dashboardForm, .db-inspector:visible")).toHaveCount(0);
});

test("Done returns to the tile it was opened from", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1028, height: 420 });
  await openDashboard(page, baseURL);
  const last = "overview-sentryCrons", button = card(page, last).getByRole("button", { name: "View", exact: true });
  await view(page, last, "Configure");
  await page.locator("#tile-rowSpan").selectOption("2");
  await done(page);
  await expect(button).toBeFocused();
  await expect(button).toBeInViewport();
  // Escape is the same way out, and a reading does not move focus on.
  await view(page, last, "Configure");
  await expect(heading(page)).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(button).toBeFocused();
  await page.waitForTimeout(1200);
  await expect(button).toBeFocused();
});

test("Edit in a Full view opens the page, and Done returns to that view", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await view(page, "overview-services", "Full view");
  await expect(page.locator("#fullView")).toBeVisible();
  await page.locator('.db-chrome [data-action="edit"]').click();
  await expect(heading(page)).toHaveText("Service Health");
  await page.locator("#tile-title").fill("Vendors");
  await done(page);
  await expect(page.locator("#fullView")).toBeVisible();
  await expect(page.locator("#servicesTitle")).toHaveText("Vendors");
  await expect(page.locator('.db-chrome [data-action="edit"]')).toHaveAttribute("aria-pressed", "false");
  // Removed from its page, there is no view to go back to.
  await page.locator('.db-chrome [data-action="edit"]').click();
  await page.locator('#tilePage [data-do="remove"]').click();
  await expect(entry(page, "tile-type:services")).toHaveAttribute("aria-current", "page");
  await done(page);
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await expect(page.locator("#fullView")).toBeHidden();
});

test("adding a tile saves it at the end, and Undo removes it", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL);
  const catalog = async () => {
    await page.locator('.db-chrome [data-action="edit"]').click();
    await page.locator('.db-chrome [data-action="catalog"], [data-action="catalog"]').first().click();
  };
  await catalog();
  await page.locator('.db-inspector [data-action="add"][data-id="containers"]').click();
  await expect(heading(page)).toHaveText("Containers / VMs");
  expect((await saves(page)).at(-1).map((t) => t.source)).toEqual([...model.layout.tiles.map((t) => t.source), "containers"]);
  await expect(undo(page)).toHaveText("Undo adding Containers / VMs");
  await undo(page).click();
  await expect(currentEntry(page)).toHaveAttribute("data-page", "tile-type:containers");
  expect((await saves(page)).at(-1)).toHaveLength(model.layout.tiles.length);
  await done(page);
  // A preset the same way; closing comes back to the new tile.
  await page.locator('[data-action="catalog"]').first().click();
  const preset = model.presets[0];
  await page.locator(`.db-inspector [data-action="preset"][data-id="${preset.id}"]`).click();
  await expect(page.locator("#tile-title")).toHaveValue(preset.tile.title);
  const added = (await saves(page)).at(-1).at(-1);
  expect(added).toMatchObject({ source: preset.tile.source, scope: preset.tile.scope });
  await done(page);
  await expect(card(page, added.id).getByRole("button", { name: "View", exact: true })).toBeFocused();
  await expect(page.locator(".db-inspector")).toBeHidden();
});

test("a tile that could not be added says why and opens nothing", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await page.locator('.db-chrome [data-action="edit"]').click();
  await page.locator('[data-action="catalog"]').first().click();
  await page.evaluate(() => { window.__REFUSE_SAVE__ = "Could not save the dashboard."; });
  await page.locator('.db-inspector [data-action="add"][data-id="containers"]').click();
  await expect(page.locator("#dashboardOverview")).toContainText("Could not save the dashboard.");
  await expect(page.locator("#settings")).toBeHidden();
});

test("a refresh rate link opens the page at its field", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await page.locator('.db-chrome [data-action="settings"]').click();
  const link = (key) => page.locator(`.cadence-row[data-cadence="${key}"] .open-tile`);
  await entry(page, "refresh").click();
  await link("github").first().click();
  await expect(currentEntry(page)).toHaveAttribute("data-page", REPOS);
  await expect(page.locator("#tile-cadence-github")).toBeFocused();
  await expect(page.locator("#tile-cadence-github")).toBeInViewport();
  // A type with no tile has a page too.
  await entry(page, "refresh").click();
  await link("containers").click();
  await expect(currentEntry(page)).toHaveAttribute("data-page", "tile-type:containers");
  await expect(page.locator("#tile-cadence-containers")).toBeFocused();
});

// Kept from the Configure sheet's specs (tmp/step2-specs.md lists them all).
test("the runners page lists labels, who carries them, and those seen", async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL, RUNNERS);
  const g = model.sources.find((s) => s.id === "ghRunners").groupLabels;
  const rows = page.locator("[data-group-label]");
  await expect(rows).toHaveCount(g.rows.length);
  await expect(rows.first()).toContainText(g.rows[0].label);
  await expect(rows.first()).toContainText(g.rows[0].carriers);
  const seen = page.locator('[data-do="label-seen"]');
  await expect(seen).toHaveText(g.seen);
  await seen.first().click();
  await expect.poll(() => lastCall(page, "runner_group_label_add")).toMatchObject({ label: g.seen[0] });
  await expect(rows).toHaveCount(g.rows.length + 1);
  // At an end the arrow pressed is off, so its other arrow takes focus.
  const added = page.locator(`[data-group-label="${g.seen[0]}"]`);
  await added.locator('[data-do="up"]').click();
  await expect(added.locator('[data-do="up"]')).toBeDisabled();
  await expect(added.locator('[data-do="down"]')).toBeFocused();
});

test("a change to a list that fails says so and changes nothing", async ({ page, baseURL }) => {
  await openPage(page, baseURL, RUNNERS);
  await page.evaluate(() => { window.__FAIL_GROUP_LABEL__ = window.__FAIL_CONTAINER_RULE__ = true; });
  const labels = page.locator("[data-group-label]"), remove = labels.first().locator('[data-do="label-remove"]');
  await remove.click();
  await remove.click();
  await expect(page.locator('.tile-group-labels [role="alert"]')).toHaveText("Could not save the group labels.");
  await expect(labels).toHaveCount(1);
  await entry(page, "tile-type:containers").click();
  const why = page.locator('.tile-container-rules > [role="alert"]'), rows = page.locator("[data-rule]"), before = await rows.count();
  await page.locator('[data-do="rule-add"]').click();
  await expect(why).toHaveText("Could not save the container rules.");
  await rows.first().locator('[data-do="down"]').click();
  await expect(why).toHaveText("Could not save the container rules.");
  await expect(rows).toHaveCount(before);
  await expect(rows.first().locator('[data-do="down"]')).toBeFocused();
});

test("a rule shows the fields its action has, and no rules says so", async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL, "tile-type:containers");
  const { rows } = model.sources.find((s) => s.id === "containers").ruleEditor;
  for (const rule of rows)
    expect(await page.locator(`[data-rule="${rule.index}"] [data-rule-field]`).evaluateAll((els) => els.map((el) => el.dataset.ruleField)))
      .toEqual(rule.collapseOnly ? ["action", "pattern", "label", "expected", "host"] : ["action", "pattern", "host"]);
  await expect(page.locator('[data-rule="0"] [data-rule-field="host"]')).toHaveValue(rows[0].host);
  const empty = page.getByText(model.labels.noContainerRules);
  await expect(empty).toBeHidden();
  for (let left = rows.length; left; left--) {
    const remove = page.locator('[data-rule="0"] [data-do="rule-remove"]');
    await remove.click();
    await remove.click();
    await expect(page.locator("[data-rule]")).toHaveCount(left - 1);
  }
  await expect(empty).toBeVisible();
});

test("a refused expected count keeps what was typed", async ({ page, baseURL }) => {
  await openPage(page, baseURL, "tile-type:containers");
  await page.evaluate(() => { window.__REFUSE_CONTAINER_RULE__ = "Skipped: a whole number, or blank."; });
  const expected = page.locator('[data-rule="0"] [data-rule-field="expected"]');
  await expected.fill("abc");
  await expected.press("Enter");
  await expect(page.locator('[data-rule="0"] [role="alert"]')).toHaveText("Skipped: a whole number, or blank.");
  await expect(expected).toHaveValue("abc");
});

test("a volume tick keeps focus when a reading adds a mount", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL, HOSTS);
  await page.locator("#tile-volumes-machine").selectOption("ubu-01");
  const ticks = page.locator(".tile-volumes input");
  await ticks.nth(1).focus();
  const mount = await ticks.nth(1).getAttribute("value");
  const hosts = structuredClone(model.sources.find((s) => s.id === "hosts"));
  hosts.rows.find((r) => r.id === "ubu-01").volumes.unshift({ ...hosts.rows.find((r) => r.id === "ubu-01").volumes[0], mount: "/aaa" });
  await page.evaluate((sources) => window.__SET_DASHBOARD__({ sources }), model.sources.map((s) => (s.id === "hosts" ? hosts : s)));
  await expect(ticks).toHaveCount(4);
  await expect(page.locator(`.tile-volumes input[value="${mount}"]`)).toBeFocused();
});

for (const touch of [false, true])
  test(`menus and text boxes are the same height${touch ? " at touch size" : ""}`, { tag: "@webkit" }, async ({ browser, baseURL }) => {
    const context = await browser.newContext({ hasTouch: touch, viewport: { width: 1028, height: 900 } }), page = await context.newPage();
    await openPage(page, baseURL, RUNNERS);
    const height = (id) => page.locator(id).evaluate((el) => el.getBoundingClientRect().height);
    expect(Math.abs(await height("#tile-scope") - await height("#tile-title"))).toBeLessThanOrEqual(1);
    await context.close();
  });

test("a position after a tile that has gone is refused", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await page.evaluate(() => {
    window.__BEFORE__ = window.__LAYOUT__();
    const next = window.__LAYOUT__();
    next.revision += 1;
    next.tiles = next.tiles.filter((t) => t.id !== "overview-services");
    window.__SET_LAYOUT__(next);
  });
  // Chosen before the reading that says it has gone.
  const answer = await page.evaluate(() => window.soladorDashboard.editTile("overview-hosts", "position", "after:overview-services"));
  expect(answer.ok).toBe(false);
  expect(answer.error).toBeTruthy();
  expect(await page.evaluate(() => window.__LAYOUT__().tiles[0].id)).toBe("overview-hosts");
});

test("every type of tile shows its refresh rates", async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL, HOSTS);
  const pages = await page.locator(".nav-item").evaluateAll((els) => els.map((el) => el.dataset.page));
  for (const s of model.sources) {
    const id = [`tile:overview-${s.id}`, `tile-type:${s.id}`].find((p) => pages.includes(p));
    if (!id) continue;
    await entry(page, id).click();
    await expect(entry(page, id)).toHaveAttribute("aria-current", "page");
    expect(await page.locator("[data-cadence]").evaluateAll((els) => els.map((el) => el.dataset.cadence))).toEqual((s.cadences || []).map((c) => c.id));
    for (const c of s.cadences || []) {
      await expect(page.locator(`[data-cadence="${c.id}"]`)).toContainText(c.help);
      await expect(page.locator(`#tile-cadence-${c.id}`)).toHaveValue(c.valueText);
    }
  }
});

test("AI Usage saves each of its rates on its own", async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL, HOSTS);
  await page.evaluate(() => {
    const next = window.__LAYOUT__();
    next.revision += 1;
    next.tiles.push({ ...next.tiles[0], id: "ai", source: "aiUsage", title: "AI Usage" });
    window.__SET_LAYOUT__(next);
  });
  await entry(page, "tile:ai").click();
  const [first, , plans] = model.sources.find((s) => s.id === "aiUsage").cadences;
  await page.locator(`#tile-cadence-${plans.id}`).fill("10 minutes");
  await page.locator(`#tile-cadence-${plans.id}`).press("Enter");
  await expect.poll(() => calls(page, "panel_interval_save").then((all) => all.map((c) => [c.panel, c.text]))).toEqual([[plans.id, "10 minutes"]]);
  await expect(page.locator(`[data-cadence="${plans.id}"]`)).toContainText("Set to 10 minutes.");
  await expect(page.locator(`[data-cadence="${first.id}"]`)).toContainText(first.status);
  await page.locator(`#tile-cadence-${plans.id}`).fill("30 seconds");
  await page.locator(`#tile-cadence-${plans.id}`).press("Enter");
  await expect(page.locator(`[data-cadence="${plans.id}"] [role="alert"]`)).toContainText("below the 1 minute floor");
  await expect(page.locator(`[data-cadence="${first.id}"] [role="alert"]`)).toHaveCount(0);
});

test("one GitHub rate is on both of its tiles", async ({ page, baseURL }) => {
  await openPage(page, baseURL, REPOS);
  await page.locator("#tile-cadence-github").fill("5 minutes");
  await page.locator("#tile-cadence-github").press("Enter");
  await expect(page.locator('[data-cadence="github"]')).toContainText("Set to 5 minutes.");
  await entry(page, RUNNERS).click();
  await expect(page.locator("#tile-cadence-github")).toHaveValue("5 minutes");
});

test("a runners tile keeps its Detail and Full view choices apart", async ({ page, baseURL }) => {
  await openPage(page, baseURL, RUNNERS);
  await page.locator("#tile-runnerFullView").selectOption("list");
  await expect.poll(async () => (await saves(page)).at(-1)?.find((t) => t.source === "ghRunners"))
    .toMatchObject({ runnerFullView: "list", detailView: "table" });
});

test("a number outside Rust's range is refused in its field", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await page.evaluate(() => { window.__REFUSE_SAVE__ = "Row spacing must be 0 to 40."; });
  await page.locator("#tile-rowGapPx").fill("999");
  await page.locator("#tile-rowGapPx").press("Enter");
  await expect(page.locator('[data-field="rowGapPx"] [role="alert"]')).toHaveText("Row spacing must be 0 to 40.");
  // Sent as typed, never clamped here.
  expect((await calls(page, "dashboard_save")).at(-1).layout.tiles.find((t) => t.id === "overview-hosts").rowGapPx).toBe(999);
});

// Found in review: what a slow save, a moved row or another change can upset.
const hold = (page, command) => page.evaluate((c) => { window.__HOLD__ = c; }, command);
const release = (page) => page.evaluate(() => window.__RELEASE__());
const held = (page) => expect.poll(() => page.evaluate(() => Boolean(window.__RELEASE__))).toBe(true);

test("Use default pressed while a rate is still saving is not undone by leaving", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, "tile:overview-services");
  const rate = page.locator("#tile-cadence-services"), box = page.locator('[data-cadence="services"]');
  await rate.fill("2 minutes");
  await rate.press("Enter");
  await expect(box.getByRole("button", { name: /^Use default/ })).toBeEnabled();
  await hold(page, "panel_interval_save");
  await rate.fill("5 minutes");
  await box.getByRole("button", { name: /^Use default/ }).click();
  await held(page);
  await release(page);
  await expect.poll(() => calls(page, "panel_interval_clear")).toHaveLength(1);
  await expect(box).toContainText("Using the default.");
  await page.locator("#settingsClose").click();
  await expect(page.locator("#settings")).toBeHidden();
  expect((await calls(page, "panel_interval_save")).map((c) => c.text)).toEqual(["2 minutes", "5 minutes"]);
});

test("Follow all machines pressed while its row is saving is not undone by leaving", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  const row = machine(page, "nuc-spare"), limit = row.locator('[data-limit="cpuWarning"]');
  await limit.fill("80");
  await limit.press("Enter");
  await expect(row).toHaveAttribute("data-follows", "false");
  await hold(page, "machine_save_alerts");
  await limit.fill("60");
  await limit.press("Enter");
  await held(page);
  await row.getByRole("button", { name: /^Follow all machines/ }).click();
  await release(page);
  await expect(row).toHaveAttribute("data-follows", "true");
  await expect(limit).toHaveValue("70");
  await page.locator("#settingsClose").click();
  await expect(page.locator("#settings")).toBeHidden();
  expect(await lastCall(page, "machine_save_alerts")).toMatchObject({ hostId: "nuc-spare", thresholds: null });
});

test("Reset defaults puts the shared limits back", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  const all = machine(page, "all"), limit = all.locator('[data-limit="cpuWarning"]');
  await limit.fill("60");
  await limit.press("Enter");
  await expect(machine(page, "nuc-spare").locator('[data-limit="cpuWarning"]')).toHaveValue("60");
  await all.locator('[data-do="reset"]').click();
  await expect.poll(() => lastCall(page, "machine_save_alerts")).toMatchObject({ hostId: null, thresholds: null });
  await expect(limit).toHaveValue("70");
});

test("a field changed twice during a slow save keeps the last value", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  const name = page.locator("#tile-title");
  await hold(page, "dashboard_save");
  await name.fill("First");
  await name.press("Enter");
  await held(page);
  await name.fill("Second");
  await name.press("Enter");
  await release(page);
  await expect.poll(() => page.evaluate(() => window.__LAYOUT__().tiles[0].title)).toBe("Second");
  await expect(name).toHaveValue("Second");
  await expect(page.locator('[data-field="title"] [role="alert"]')).toHaveCount(0);
});

test("a refused value does not move to the rule that takes its place", async ({ page, baseURL }) => {
  await openPage(page, baseURL, "tile-type:containers", (view) => {
    // Three rules of one kind, so their rows are alike.
    const editor = view.sources.find((s) => s.id === "containers").ruleEditor, base = editor.rows.find((r) => r.collapseOnly);
    editor.rows = ["a-*", "b-*", "c-*"].map((pattern, index) => ({ ...base, index, pattern, expected: "", first: index === 0, last: index === 2 }));
  });
  const cell = (at, name) => page.locator(`[data-rule="${at}"] [data-rule-field="${name}"]`);
  const refuse = async (at) => {
    await page.evaluate(() => { window.__REFUSE_CONTAINER_RULE__ = "Skipped: a whole number, or blank."; });
    await cell(at, "expected").fill("abc");
    await cell(at, "expected").press("Enter");
    await expect(page.locator(`[data-rule="${at}"] [role="alert"]`)).toBeVisible();
    await page.evaluate(() => { window.__REFUSE_CONTAINER_RULE__ = null; });
  };
  await refuse(1);
  await page.locator('[data-rule="1"] [data-do="up"]').click();
  await expect(cell(0, "pattern")).toHaveValue("b-*");
  await expect(cell(1, "expected")).toHaveValue("");
  await expect(page.locator('.tile-container-rules [role="alert"]')).toHaveCount(0);
  await refuse(1);
  const remove = page.locator('[data-rule="1"] [data-do="rule-remove"]');
  await remove.click();
  await remove.click();
  await expect(cell(1, "pattern")).toHaveValue("c-*");
  await expect(cell(1, "expected")).toHaveValue("");
});

test("a rule keeps focus when its action changes, and typed text when a host arrives", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL, "tile-type:containers");
  const row = page.locator("[data-rule]").first(), action = row.locator('[data-rule-field="action"]');
  await action.focus();
  await action.selectOption("hide");
  await expect(row.locator('[data-rule-field="label"]')).toHaveCount(0);
  await expect(action).toBeFocused();
  const pattern = row.locator('[data-rule-field="pattern"]');
  await pattern.fill("half-typ");
  const sources = structuredClone(model.sources), editor = sources.find((s) => s.id === "containers").ruleEditor;
  for (const r of editor.rows) r.hostOptions = [...r.hostOptions, { value: "fresh", label: "fresh-machine" }];
  Object.assign(editor.rows[0], { action: "hide", collapseOnly: false });
  await page.evaluate((next) => window.__SET_DASHBOARD__({ sources: next }), sources);
  await expect(row.locator('[data-rule-field="host"] option').last()).toHaveText("fresh-machine");
  await expect(pattern).toHaveValue("half-typ");
  await expect(pattern).toBeFocused();
});

test("Undo is dropped when a source has changed the tiles", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await page.locator("#tile-width").selectOption({ index: 0 });
  await expect(undo(page)).toBeVisible();
  await entry(page, "sources").click();
  // What saving a source with a new tile does to the store.
  await page.evaluate(() => {
    const next = window.__LAYOUT__();
    next.revision += 1;
    next.tiles.push({ ...next.tiles[0], id: "from-source", title: "From a source" });
    window.__SET_LAYOUT__(next);
  });
  await page.locator("#settingsClose").click();
  await expect(page.locator(".db-tile")).toHaveCount(6);
  await page.locator('.db-chrome [data-action="settings"]').click();
  await expect(undo(page)).toBeHidden();
});

test("Refresh rates shows a rate changed on a tile's page", async ({ page, baseURL }) => {
  await openPage(page, baseURL, "tile:overview-services");
  await page.evaluate(async () => {
    const view = await window.__TAURI__.core.invoke("settings_view", {});
    const text = JSON.stringify(view);
    const next = JSON.parse(text), find = (o) => {
      if (!o || typeof o !== "object") return null;
      if (o.id === "services" && typeof o.status === "string" && o.links) return o;
      for (const v of Object.values(o)) { const hit = find(v); if (hit) return hit; }
      return null;
    };
    find(next).status = "Set to 2 minutes.";
    window.__SETTINGS_VIEW__ = next;
  });
  await entry(page, "refresh").click();
  await expect(page.locator('.cadence-row[data-cadence="services"] .cadence-status')).toHaveText("Set to 2 minutes.");
});

test("Remove on a group label still asks its question when a reading changes a count", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL, RUNNERS);
  const remove = page.locator('[data-group-label] [data-do="label-remove"]').first();
  await remove.click();
  await expect(remove).toHaveAttribute("data-armed", "true");
  const sources = structuredClone(model.sources);
  sources.find((s) => s.id === "ghRunners").groupLabels.rows[0].carriers = "carried by 99 runners";
  await page.evaluate((next) => window.__SET_DASHBOARD__({ sources: next }), sources);
  await expect(page.locator("[data-group-label]").first()).toContainText("carried by 99 runners");
  await expect(remove).toHaveAttribute("data-armed", "true");
  await expect(remove).toBeFocused();
});

test("Duplicate pressed during a slow rename copies the new name, once", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await hold(page, "dashboard_save");
  await page.locator("#tile-title").fill("Rack");
  await page.locator("#tile-title").press("Enter");
  await held(page);
  const copy = page.locator('#tilePage [data-do="duplicate"]');
  await copy.click();
  await copy.click();
  await release(page);
  await expect(currentEntry(page)).not.toHaveAttribute("data-page", HOSTS);
  const titles = await page.evaluate(() => window.__LAYOUT__().tiles.map((t) => t.title));
  expect(titles).toHaveLength(6);
  expect(titles[1]).toMatch(/^Rack./);
});

test("position and width save from their fields, width for the size on screen", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1500, height: 900 });
  await openPage(page, baseURL, HOSTS, (view) => { view.layout.tiles[0].widths = { wide: "medium", compact: "wide" }; });
  await expect(page.locator("#tile-width")).toHaveValue("medium");
  await page.locator("#tile-width").selectOption("large");
  await page.locator("#tile-position").selectOption("after:overview-ghWorkflows");
  await expect.poll(() => page.evaluate(() => window.__LAYOUT__().tiles.map((t) => t.id).slice(0, 2)))
    .toEqual(["overview-ghWorkflows", "overview-hosts"]);
  const tile = await page.evaluate(() => window.__LAYOUT__().tiles[1]);
  expect(tile.widths).toEqual({ wide: "large", compact: "wide" });
});

test("a picked repo missing from the reading stays picked when another is ticked", async ({ page, baseURL }) => {
  await openPage(page, baseURL, REPOS, (view) => { view.layout.tiles.find((t) => t.id === "overview-ghWorkflows").selectedRepos = ["gone/repo"]; });
  const boxes = page.locator('#tilePage [data-field="selectedRepos"] input');
  await expect(page.locator('#tilePage [data-field="selectedRepos"] input[value="gone/repo"]')).toBeChecked();
  const first = await boxes.first().getAttribute("value");
  await boxes.first().check();
  await expect.poll(() => page.evaluate(() => window.__LAYOUT__().tiles.find((t) => t.id === "overview-ghWorkflows").selectedRepos.toSorted()))
    .toEqual(["gone/repo", first].toSorted());
});

test("an Undo that fails says why and can be tried again", async ({ page, baseURL }) => {
  await openPage(page, baseURL, HOSTS);
  await page.locator("#tile-showDisk").selectOption("false");
  await expect(undo(page)).toBeVisible();
  await page.evaluate(() => { window.__REFUSE_SAVE__ = "The disk is full."; });
  await undo(page).click();
  await expect(page.locator("#settingsStatus")).toHaveText("The disk is full.");
  await undo(page).click();
  await expect(page.locator("#tile-showDisk")).toHaveValue("true");
  await expect(undo(page)).toBeHidden();
});
