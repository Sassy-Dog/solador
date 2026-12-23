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
