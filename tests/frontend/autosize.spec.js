import { test, expect } from "@playwright/test";
import { openDashboard } from "./dashboard-stub.js";

// Rust owns the window and what turns Autosize off (`window_fit.rs`, and the
// native harness in scripts/window-state-smoke.py). These specs cover what the
// page measures, when it asks, and the menu.
const icon = (page) => page.locator('.db-chrome [data-action="fitHeight"]');
const arrow = (page) => page.getByRole("button", { name: "Window size options", exact: true });
const menu = (page) => page.getByRole("menu", { name: "Window size options" });
const autosize = (page) => page.getByRole("menuitemcheckbox", { name: "Autosize", exact: true });
const fits = (page, auto = true) => page.evaluate((auto) => window.__CALLS__
  .filter((c) => c.command === "window_fit_height" && c.args.auto === auto).map((c) => c.args), auto);
const heights = (page) => page.evaluate(() => ({
  contentHeight: Math.ceil(document.body.getBoundingClientRect().height),
  viewportHeight: document.documentElement.clientHeight,
}));
const forget = (page) => page.evaluate(() => { window.__CALLS__.length = 0; });
// Longer than the wait for a steady height, and at least one reading.
const quiet = (page) => page.waitForTimeout(1300);

async function openOn(page, baseURL, prepare = null) {
  await openDashboard(page, baseURL, false, (view) => { view.autosize = true; prepare?.(view); });
  await expect(icon(page)).toHaveAttribute("aria-pressed", "true");
}
// Grows or shrinks the page as a tile's rows would.
const pad = (page, px) => page.evaluate((px) => {
  const el = document.getElementById("test-pad") || document.body.appendChild(Object.assign(document.createElement("div"), { id: "test-pad" }));
  el.style.height = `${px}px`;
}, px);

test("the arrow opens Fit now and Autosize, by mouse and by keyboard", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await expect(menu(page)).toBeHidden();
  await arrow(page).click();
  await expect(menu(page).locator("button")).toHaveText(["Fit now", "Autosize"]);
  await expect(arrow(page)).toHaveAttribute("aria-expanded", "true");
  // The arrow's own tooltip would sit on the open menu.
  await expect(arrow(page).locator(".db-tooltip")).toBeHidden();
  await expect(menu(page).locator("button").first()).toHaveCSS("text-align", "left");
  const now = page.getByRole("menuitem", { name: "Fit now", exact: true });
  await expect(now).toBeFocused();
  for (const [key, target] of [["ArrowDown", autosize(page)], ["ArrowDown", now], ["ArrowUp", autosize(page)], ["Home", now], ["End", autosize(page)]]) {
    await page.keyboard.press(key);
    await expect(target).toBeFocused();
  }
  await page.keyboard.press("Escape");
  await expect(menu(page)).toBeHidden();
  await expect(arrow(page)).toBeFocused();

  await page.keyboard.press("Enter");
  await expect(now).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(menu(page)).toBeHidden();

  // A press on the bar's empty space, which macOS turns into a window drag.
  await arrow(page).click();
  await page.locator(".db-chrome").dispatchEvent("pointerdown");
  await expect(menu(page)).toBeHidden();
  await arrow(page).click();
  await page.locator(".db-tile").first().click({ position: { x: 3, y: 3 } });
  await expect(menu(page)).toBeHidden();
});

test("Escape in the menu closes the menu and not the Full view", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await page.locator('[data-tile="overview-hosts"]').getByRole("button", { name: "View", exact: true }).click();
  await page.getByRole("menuitem", { name: "Full view", exact: true }).click();
  await arrow(page).click();
  await page.keyboard.press("Escape");
  await expect(menu(page)).toBeHidden();
  await expect(page.locator("#fullView")).toBeVisible();
});

test("the icon and Fit now fit once and leave Autosize off", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await icon(page).click();
  await arrow(page).click();
  await page.getByRole("menuitem", { name: "Fit now", exact: true }).click();
  const once = { ...(await heights(page)), auto: false };
  await expect.poll(() => fits(page, false)).toEqual([once, once]);
  await quiet(page);
  expect(await fits(page)).toEqual([]);
  await expect(icon(page)).toHaveAttribute("aria-pressed", "false");
});

test("turning Autosize on fits at once and stays highlighted; turning it off stops it", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await arrow(page).click();
  await autosize(page).click();
  await expect(icon(page)).toHaveAttribute("aria-pressed", "true");
  await expect.poll(() => fits(page)).toEqual([{ ...(await heights(page)), auto: true }]);
  await quiet(page);
  await expect(icon(page)).toHaveAttribute("aria-pressed", "true");

  await arrow(page).click();
  await expect(autosize(page)).toHaveAttribute("aria-checked", "true");
  await autosize(page).click();
  await expect(icon(page)).toHaveAttribute("aria-pressed", "false");
  // Switched off here, so nothing says it was the drag.
  await expect(page.locator(".db-action-note")).toHaveCount(0);
  await forget(page);
  await pad(page, 300);
  await quiet(page);
  expect(await fits(page)).toEqual([]);
});

test("the window follows a change in height once it settles", async ({ page, baseURL }) => {
  await openOn(page, baseURL);
  await expect.poll(async () => (await fits(page)).length).toBe(1);
  await forget(page);
  for (const px of [50, 120, 200]) await pad(page, px);
  await quiet(page);
  expect(await fits(page)).toEqual([{ ...(await heights(page)), auto: true }]);
});

test("a height that comes back within the wait asks for nothing", async ({ page, baseURL }) => {
  await openOn(page, baseURL);
  await expect.poll(async () => (await fits(page)).length).toBe(1);
  await forget(page);
  await page.evaluate(async () => {
    const el = document.body.appendChild(document.createElement("div"));
    el.style.height = "200px";
    await new Promise((resolve) => setTimeout(resolve, 100));
    el.remove();
  });
  await quiet(page);
  expect(await fits(page)).toEqual([]);
});

test("a height the screen cannot give is asked for once", async ({ page, baseURL }) => {
  await openOn(page, baseURL);
  await pad(page, 4000);
  await expect.poll(async () => (await fits(page)).at(-1)?.contentHeight).toBeGreaterThan(4000);
  await forget(page);
  const reads = await page.evaluate(() => window.dashboardReads);
  await expect.poll(() => page.evaluate(() => window.dashboardReads)).toBeGreaterThan(reads + 2);
  expect(await fits(page)).toEqual([]);
});

test("a fit skipped off screen is asked for again", async ({ page, baseURL }) => {
  await page.addInitScript(() => { window.__OFF_SCREEN__ = true; });
  await openOn(page, baseURL);
  await expect.poll(async () => (await fits(page)).length).toBeGreaterThan(1);
  await page.evaluate(() => { window.__OFF_SCREEN__ = false; window.__CALLS__.length = 0; });
  await expect.poll(async () => (await fits(page)).length).toBe(1);
  await quiet(page);
  expect((await fits(page)).length).toBe(1);
});

test("a width change refits", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1500, height: 900 });
  await openOn(page, baseURL);
  await expect.poll(async () => (await fits(page)).length).toBe(1);
  const wide = (await fits(page))[0].contentHeight;
  await page.setViewportSize({ width: 620, height: 900 });
  await expect.poll(async () => (await fits(page)).at(-1).contentHeight).toBeGreaterThan(wide);
  await expect.poll(async () => (await fits(page)).at(-1)).toEqual({ ...(await heights(page)), auto: true });
});

test("it follows a Full view, and waits while Settings is open", async ({ page, baseURL }) => {
  await openOn(page, baseURL);
  await page.locator('[data-tile="overview-hosts"]').getByRole("button", { name: "View", exact: true }).click();
  await page.getByRole("menuitem", { name: "Full view", exact: true }).click();
  await expect(icon(page)).toHaveAttribute("aria-pressed", "true");
  await expect.poll(async () => (await fits(page)).at(-1)).toEqual({ ...(await heights(page)), auto: true });

  await page.locator('.db-chrome [data-action="settings"]').click();
  await expect(page.locator("#settings")).toBeVisible();
  await forget(page);
  await page.setViewportSize({ width: 1280, height: 640 });
  await quiet(page);
  expect(await fits(page)).toEqual([]);
  await page.keyboard.press("Escape");
  await expect(page.locator("#settings")).toBeHidden();
  await expect.poll(async () => (await fits(page)).at(-1)).toEqual({ ...(await heights(page)), auto: true });
});

test("at launch the window keeps its height until the sources have reported", async ({ page, baseURL }) => {
  await openOn(page, baseURL, (view) => { view.sources[0].loading = true; });
  const { viewportHeight } = await heights(page);
  await quiet(page);
  expect(await fits(page)).toEqual([{ contentHeight: viewportHeight, viewportHeight, auto: true }]);
  await page.evaluate(() => window.__SET_RUNNER_SOURCE__({}));
  await page.evaluate(async () => {
    const view = await window.__TAURI__.core.invoke("dashboard_view", {});
    view.sources[0].loading = false;
    window.__SET_DASHBOARD__({ sources: view.sources });
  });
  await expect.poll(async () => (await fits(page)).at(-1)).toEqual({ ...(await heights(page)), auto: true });
});

test("Autosize turned off by a drag says so and loses its highlight", async ({ page, baseURL }) => {
  await openOn(page, baseURL);
  await expect.poll(async () => (await fits(page)).length).toBe(1);
  await page.evaluate(() => window.__SET_DASHBOARD__({ autosize: false }));
  const said = page.locator(".db-chrome + .db-action-note");
  await expect(said).toHaveText("Autosize is off because the window's height was changed.");
  await expect(icon(page)).toHaveAttribute("aria-pressed", "false");
  await forget(page);
  await pad(page, 300);
  await quiet(page);
  expect(await fits(page)).toEqual([]);
  await expect(said).toHaveCount(0, { timeout: 8000 });
});

test("a refused save leaves Autosize as it was and says why", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await page.evaluate(() => { window.__REFUSE_AUTOSIZE__ = "Could not save the autosize setting: disk full"; });
  await arrow(page).click();
  await autosize(page).click();
  await expect(page.locator(".db-chrome + .db-action-error")).toHaveText("Could not save the autosize setting: disk full");
  await expect(icon(page)).toHaveAttribute("aria-pressed", "false");
  await arrow(page).click();
  await expect(autosize(page)).toHaveAttribute("aria-checked", "false");
  expect(await fits(page)).toEqual([]);
});
