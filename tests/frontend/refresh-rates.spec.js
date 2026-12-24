import { test, expect } from "@playwright/test";
import { openDashboard } from "./dashboard-stub.js";

// Settings > App > Refresh rates, the one place a rate is changed, over the
// dashboard's own test double: the rows are Rust's and the saves are the double's.

const entry = (page, id) => page.locator(`.nav-item[data-page="${id}"]`);
const calls = (page, command) => page.evaluate((c) => window.__CALLS__.filter((x) => x.command === c).map((x) => x.args), command);
const lastCall = async (page, command) => (await calls(page, command)).at(-1);
const row = (page, id) => page.locator(`#ratesPage [data-cadence="${id}"]`);
const field = (page, id) => page.locator(`#rate-${id}`);
const useDefault = (page, id) => row(page, id).getByRole("button", { name: /^Use default/ });

async function openPage(page, baseURL, id = "refresh") {
  const model = await openDashboard(page, baseURL);
  await page.locator('.db-chrome [data-action="settings"]').click();
  await entry(page, id).click();
  await expect(entry(page, id)).toHaveAttribute("aria-current", "page");
  return model;
}

test("Refresh rates edits all nine, each with its minimum", async ({ page, baseURL }) => {
  const { refreshRates: rates } = await openPage(page, baseURL);
  expect(rates.rows).toHaveLength(9);
  await expect(page.locator("#ratesPage h2")).toHaveText(rates.heading);
  expect(await page.locator("#ratesPage [data-cadence]").evaluateAll((els) => els.map((el) => el.dataset.cadence)))
    .toEqual(rates.rows.map((r) => r.id));
  for (const r of rates.rows) {
    await expect(field(page, r.id)).toHaveValue(r.valueText);
    await expect(field(page, r.id)).toBeEnabled();
    await expect(row(page, r.id).getByLabel(r.name, { exact: true })).toHaveAttribute("id", `rate-${r.id}`);
    await expect(row(page, r.id)).toContainText(r.status);
    await expect(row(page, r.id)).toContainText(r.help);
    if (r.shared) await expect(row(page, r.id)).toContainText(r.shared);
    await expect(useDefault(page, r.id)).toBeEnabled({ enabled: r.configured });
  }
  await expect(page.getByText(rates.hostNote)).toBeVisible();
  // One no source feeds says so, and can still be set.
  const unused = rates.rows.filter((r) => r.note);
  expect(unused.length, "the fixture must carry a rate nothing uses").toBeGreaterThan(0);
  for (const r of unused) await expect(row(page, r.id)).toContainText(r.note);
});

test("a refresh rate saves when the field is left", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL);
  const rate = field(page, "services");
  await rate.fill("2m");
  await field(page, "github").focus();
  await expect.poll(() => lastCall(page, "panel_interval_save")).toMatchObject({ panel: "services", text: "2m" });
  // Rust's spelling of it comes back.
  await expect(rate).toHaveValue("2 minutes");
  await rate.fill("soon");
  await rate.press("Enter");
  await expect(row(page, "services").locator('[role="alert"]')).toContainText("needs a whole number and a unit");
  await expect(rate).toHaveValue("soon");
  await rate.press("Escape");
  await expect(rate).toHaveValue("2 minutes");
  await useDefault(page, "services").click();
  await expect.poll(() => lastCall(page, "panel_interval_clear")).toMatchObject({ panel: "services" });
  await expect(useDefault(page, "services")).toBeDisabled();
});

test("each rate saves and is refused on its own", async ({ page, baseURL }) => {
  const { refreshRates: { rows: [first] } } = await openPage(page, baseURL);
  const plans = field(page, "plan_usage");
  await plans.fill("10 minutes");
  await plans.press("Enter");
  await expect(row(page, "plan_usage")).toContainText("Set to 10 minutes.");
  await expect(row(page, first.id)).toContainText(first.status);
  await plans.fill("30 seconds");
  await plans.press("Enter");
  await expect(row(page, "plan_usage").locator('[role="alert"]')).toContainText("below the 1 minute floor");
  await expect(page.locator('#ratesPage [role="alert"]')).toHaveCount(1);
  expect((await calls(page, "panel_interval_save")).map((c) => [c.panel, c.text]))
    .toEqual([["plan_usage", "10 minutes"], ["plan_usage", "30 seconds"]]);
});

test("a reading leaves a half-typed rate alone", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL);
  const rate = field(page, "services");
  await rate.fill("9");
  const next = structuredClone(model.refreshRates);
  next.rows.find((r) => r.id === "github").status = "Set to 7 minutes.";
  await page.evaluate((refreshRates) => window.__SET_DASHBOARD__({ refreshRates }), next);
  // A reading has been painted, and not over the field.
  await expect(row(page, "github")).toContainText("Set to 7 minutes.");
  await expect(rate).toHaveValue("9");
  await expect(rate).toBeFocused();
});

test("a refused rate asks before leaving", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL);
  const rate = field(page, "services");
  await rate.fill("30 seconds");
  await entry(page, "window").click();
  await expect(page.locator("#settingsConfirm h2")).toBeVisible();
  await page.locator("#settingsConfirm .primary").click();
  await expect(entry(page, "refresh")).toHaveAttribute("aria-current", "page");
  await expect(rate).toHaveValue("30 seconds");
  await expect(rate).toBeFocused();
  await expect(row(page, "services").locator('[role="alert"]')).toContainText("below the 1 minute floor");
  await entry(page, "window").click();
  await page.locator("#settingsConfirm .discard").click();
  await expect(entry(page, "window")).toHaveAttribute("aria-current", "page");
});

test("a rate typed and left by closing Settings is saved", async ({ page, baseURL }) => {
  await openPage(page, baseURL);
  await field(page, "services").fill("3 minutes");
  await page.locator("#settingsClose").click();
  await expect(page.locator("#settings")).toBeHidden();
  expect(await lastCall(page, "panel_interval_save")).toMatchObject({ panel: "services", text: "3 minutes" });
});

test("Use default works while a value is typed", async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL);
  // The fixture's one configured rate.
  const { id } = model.refreshRates.rows.find((r) => r.configured);
  await field(page, id).fill("9");
  await useDefault(page, id).click();
  await expect.poll(() => lastCall(page, "panel_interval_clear")).toMatchObject({ panel: id });
  await expect(row(page, id)).toContainText("Using the default.");
  await expect(row(page, id).locator('[role="alert"]')).toHaveCount(0);
  await expect(field(page, id)).not.toHaveValue("9");
});

test("Use default pressed while a rate is still saving is not undone by leaving", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL);
  const rate = field(page, "services");
  await rate.fill("2 minutes");
  await rate.press("Enter");
  await expect(useDefault(page, "services")).toBeEnabled();
  await page.evaluate(() => { window.__HOLD__ = "panel_interval_save"; });
  await rate.fill("5 minutes");
  await useDefault(page, "services").click();
  await expect.poll(() => page.evaluate(() => Boolean(window.__RELEASE__))).toBe(true);
  await page.evaluate(() => window.__RELEASE__());
  await expect.poll(() => calls(page, "panel_interval_clear")).toHaveLength(1);
  await expect(row(page, "services")).toContainText("Using the default.");
  await page.locator("#settingsClose").click();
  await expect(page.locator("#settings")).toBeHidden();
  expect((await calls(page, "panel_interval_save")).map((c) => c.text)).toEqual(["2 minutes", "5 minutes"]);
});

/** Presses the top edge of `button`, where anything pushed in above it takes it
 *  from under the pointer, and stays down long enough for a save to be answered. */
async function holdDown(page, button) {
  await button.scrollIntoViewIfNeeded();
  const at = await button.boundingBox();
  await page.mouse.move(at.x + at.width / 2, at.y + 2);
  await page.mouse.down();
  await page.waitForTimeout(150);
}

/** Tall enough that nothing scrolls: scrolled, an engine that anchors the scroll
 *  would hold the button still by itself. */
const unscrolled = (page) => page.setViewportSize({ width: 1280, height: 1800 });

// The press leaves the field, which saves, and the refusal goes in above the
// button: a button that moves between press and release never gets its click.
test("a refusal does not take the click from a button further down", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await unscrolled(page);
  await openPage(page, baseURL);
  await field(page, "services").fill("30 seconds");
  await holdDown(page, useDefault(page, "azure_cost"));
  await page.mouse.up();
  await expect.poll(() => lastCall(page, "panel_interval_clear")).toMatchObject({ panel: "azure_cost" });
  await expect(row(page, "services").locator('[role="alert"]')).toContainText("below the 1 minute floor");
  await expect(field(page, "services")).toHaveValue("30 seconds");
});

test("a refusal on a tile's page does not take the click either", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await unscrolled(page);
  await openPage(page, baseURL, "tile:overview-ghWorkflows");
  await page.evaluate(() => { window.__REFUSE_SAVE__ = "That name is refused."; });
  await page.locator("#tile-title").fill("Rack");
  await holdDown(page, page.getByRole("button", { name: /^Change the refresh rate/ }));
  await page.mouse.up();
  // The press landed, and a refused value asks before the page is left.
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await expect(page.locator("#tile-title-problem")).toHaveText("That name is refused.");
});

// A press that ends some other way than on the button must not hold the answer.
for (const [how, end] of [
  ["let go outside the window", (page) => page.mouse.move(-20, -20).then(() => page.mouse.up())],
  ["cancelled", (page) => page.evaluate(() => document.dispatchEvent(new PointerEvent("pointercancel", { isPrimary: true })))],
  ["lost to another window", (page) => page.evaluate(() => window.dispatchEvent(new Event("blur")))],
  ["released unheard", (page) => page.evaluate(() => document.dispatchEvent(new PointerEvent("pointermove", { isPrimary: true, buttons: 0 })))],
  ["taken by a context menu", (page) => page.evaluate(() => document.dispatchEvent(new MouseEvent("contextmenu")))],
]) {
  test(`a refusal is shown when the press is ${how}`, { tag: "@webkit" }, async ({ page, baseURL }) => {
    await openPage(page, baseURL);
    await page.evaluate(() => {
      const { core } = window.__TAURI__, { invoke } = core;
      core.invoke = async (command, args) => {
        try { return await invoke(command, args); }
        finally { if (command === "panel_interval_save") window.__ANSWERED__ = true; }
      };
    });
    await field(page, "services").fill("30 seconds");
    await holdDown(page, useDefault(page, "azure_cost"));
    // Rust has refused, and the press is what keeps that off the page.
    await page.waitForFunction(() => window.__ANSWERED__);
    expect(await row(page, "services").locator('[role="alert"]').count()).toBe(0);
    await end(page);
    await expect(row(page, "services").locator('[role="alert"]')).toContainText("below the 1 minute floor");
    expect(await calls(page, "panel_interval_clear")).toEqual([]);
  });
}

// A native menu can keep the release to itself, and nothing can move from under
// a press on one, so it holds no answer.
test("a menu's refusal does not wait for a release it may never hear", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, "tile:overview-ghWorkflows");
  await page.evaluate(() => { window.__REFUSE_SAVE__ = "That rule is refused."; });
  const menu = page.locator("#tile-rowLimit");
  await menu.dispatchEvent("pointerdown", { button: 0, isPrimary: true });
  await menu.selectOption({ index: 1 });
  await expect(page.locator("#tile-rowLimit-problem")).toHaveText("That rule is refused.");
});

test("a failed Use default is forgotten once the rate saves", async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL);
  const { id } = model.refreshRates.rows.find((r) => r.configured);
  const alert = row(page, id).locator('[role="alert"]');
  await page.evaluate(() => { window.__FAIL_CADENCE__ = true; });
  await useDefault(page, id).click();
  await expect(alert).toHaveText("Could not save the refresh rate.");
  await page.evaluate(() => { window.__FAIL_CADENCE__ = false; });
  // A reading is not a save: the message has not been answered.
  const next = structuredClone(model.refreshRates);
  next.rows.find((r) => r.id === "github").status = "Set to 7 minutes.";
  await page.evaluate((refreshRates) => window.__SET_DASHBOARD__({ refreshRates }), next);
  await expect(row(page, "github")).toContainText("Set to 7 minutes.");
  await expect(alert).toHaveText("Could not save the refresh rate.");
  await field(page, id).fill("5 hours");
  await field(page, id).press("Enter");
  await expect(row(page, id)).toContainText("Set to 5 hours.");
  await expect(alert).toHaveCount(0);
});

test("a tile page links to its refresh rate", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openPage(page, baseURL, "tile:overview-ghWorkflows");
  const link = page.locator('#tilePage [data-rate="github"]');
  await expect(page.locator('#tilePage input[id^="rate-"]')).toHaveCount(0);
  await expect(link).toContainText("Using the default, 1 minute.");
  await link.getByRole("button", { name: /^Change the refresh rate/ }).click();
  await expect(entry(page, "refresh")).toHaveAttribute("aria-current", "page");
  await expect(field(page, "github")).toBeFocused();
  await expect(field(page, "github")).toBeInViewport();
  await field(page, "github").fill("5 minutes");
  await field(page, "github").press("Enter");
  await expect(row(page, "github")).toContainText("Set to 5 minutes.");
  // One rate, said on both of its tiles.
  for (const id of ["tile:overview-ghWorkflows", "tile:overview-ghRunners"]) {
    await entry(page, id).click();
    await expect(page.locator('#tilePage [data-rate="github"]')).toContainText("Set to 5 minutes.");
  }
});

test("every type of tile says its refresh rates", async ({ page, baseURL }) => {
  const model = await openPage(page, baseURL);
  const pages = await page.locator(".nav-item").evaluateAll((els) => els.map((el) => el.dataset.page));
  for (const s of model.sources) {
    const id = [`tile:overview-${s.id}`, `tile-type:${s.id}`].find((p) => pages.includes(p));
    if (!id) continue;
    await entry(page, id).click();
    await expect(entry(page, id)).toHaveAttribute("aria-current", "page");
    const rates = s.refreshRates || [];
    expect(await page.locator("#tilePage [data-rate]").evaluateAll((els) => els.map((el) => el.dataset.rate))).toEqual(rates.map((r) => r.id));
    for (const r of rates) {
      await expect(page.locator(`[data-rate="${r.id}"]`)).toContainText(r.label);
      await expect(page.locator(`[data-rate="${r.id}"]`)).toContainText(r.status);
    }
  }
});
