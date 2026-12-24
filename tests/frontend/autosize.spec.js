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
// Longer than the longest wait for a steady height, which spans a reading.
const quiet = (page) => page.waitForTimeout(2600);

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
    // On screen for one reading, as a row or a load failure can be.
    await new Promise((resolve) => setTimeout(resolve, 1000));
    el.remove();
  });
  await quiet(page);
  expect(await fits(page)).toEqual([]);
});

// layout-stability.js holds every tile at its tallest, so removing rows alone
// leaves the page as tall as it was.
test("rows that go away for good give their height back", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openOn(page, baseURL);
  await expect.poll(async () => (await fits(page)).length).toBe(1);
  const tall = (await fits(page))[0].contentHeight;
  const cut = (n) => page.evaluate(async (n) => {
    const view = await window.__TAURI__.core.invoke("dashboard_view", {});
    window.__ALL_ROWS__ ||= view.sources.map((s) => [s.id, s.rows]);
    for (const [id, rows] of window.__ALL_ROWS__) window.__SET_SOURCE_ROWS__(id, rows.slice(0, n));
  }, n);
  // Gone for three readings, longer than the wait for a steady height: nothing moves.
  await quiet(page);
  await forget(page);
  // Twice, with the rows back in between: short readings count only in a row.
  for (let i = 0; i < 2; i++) {
    await cut(1);
    // Counted after `cut`, which reads once itself.
    const reads = await page.evaluate(() => window.dashboardReadsDone);
    const until = (n) => expect.poll(() => page.evaluate(() => window.dashboardReadsDone), { intervals: [50] }).toBeGreaterThanOrEqual(n);
    await until(reads + 3);
    await cut(99);
    await until(reads + 6);
  }
  await page.waitForTimeout(3500);
  expect(await fits(page)).toEqual([]);

  await cut(1);
  await expect.poll(async () => (await fits(page)).at(-1)?.contentHeight ?? tall, { timeout: 12000 }).toBeLessThan(tall - 50);
  expect((await fits(page)).at(-1)).toEqual({ ...(await heights(page)), auto: true });
});

test("a width drag that goes back to its old height is fitted again", async ({ page, baseURL }) => {
  await openOn(page, baseURL);
  await expect.poll(async () => (await fits(page)).length).toBe(1);
  const [{ contentHeight, viewportHeight }] = await fits(page);
  // The window takes the fitted height, then a drag still held puts it back.
  // Rust hears the height it settled at too, to know a later drag from it.
  await page.setViewportSize({ width: 1280, height: contentHeight });
  await expect.poll(async () => (await fits(page)).at(-1)).toEqual({ contentHeight, viewportHeight: contentHeight, auto: true });
  await quiet(page);
  await forget(page);
  await page.setViewportSize({ width: 1280, height: viewportHeight });
  await expect.poll(() => fits(page)).toEqual([{ contentHeight, viewportHeight, auto: true }]);
});

test("a page one point too tall is fitted", async ({ page, baseURL }) => {
  await openOn(page, baseURL);
  await expect.poll(async () => (await fits(page)).length).toBe(1);
  const { contentHeight } = await heights(page);
  await forget(page);
  await page.setViewportSize({ width: 1280, height: contentHeight - 1 });
  await expect.poll(() => fits(page)).toEqual([{ contentHeight, viewportHeight: contentHeight - 1, auto: true }]);
});

test("measuring for rows that went away leaves the page where it was scrolled", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1280, height: 500 });
  await openOn(page, baseURL);
  await expect.poll(async () => (await fits(page)).length).toBe(1);
  const at = await page.evaluate(async () => {
    const view = await window.__TAURI__.core.invoke("dashboard_view", {});
    for (const s of view.sources) window.__SET_SOURCE_ROWS__(s.id, s.rows.slice(0, 1));
    const reads = window.dashboardReadsDone;
    while (window.dashboardReadsDone < reads + 1) await new Promise((resolve) => setTimeout(resolve, 20));
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    scrollTo(0, document.body.scrollHeight);
    const before = scrollY, natural = window.soladorLayout.naturalHeight();
    return { before, after: scrollY, moved: natural < before + innerHeight - 50 };
  });
  expect(at.moved, "the page is shorter than where it is scrolled").toBe(true);
  expect(at.after).toBe(at.before);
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

test("a source that never reports holds the first fit for ten seconds at most", async ({ page, baseURL }) => {
  await openOn(page, baseURL, (view) => { view.sources[0].loading = true; });
  await expect.poll(async () => (await fits(page)).at(-1), { timeout: 16000 }).toEqual({ ...(await heights(page)), auto: true });
});

test("a reading asked for before Autosize was turned on does not turn it off", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await page.evaluate(() => { window.__HOLD_READ__ = true; });
  await expect.poll(() => page.evaluate(() => Boolean(window.__RELEASE_READ__))).toBe(true);
  await arrow(page).click();
  await autosize(page).click();
  await expect(icon(page)).toHaveAttribute("aria-pressed", "true");
  await page.evaluate(() => window.__RELEASE_READ__());
  for (let i = 0; i < 15; i++) {
    expect(await icon(page).getAttribute("aria-pressed")).toBe("true");
    await page.waitForTimeout(50);
  }
  await expect(page.locator(".db-action-note")).toHaveCount(0);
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

// A tile list capped by the window's height would make the library's own height
// follow each fit, and the window creep up on it.
test("the Hidden tiles library is fitted in one step", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1280, height: 500 });
  await openOn(page, baseURL);
  await page.evaluate(() => {
    const layout = window.__LAYOUT__();
    for (const t of layout.tiles.slice(1)) t.hidden = true;
    window.__SET_LAYOUT__(layout);
  });
  await expect(page.locator(".db-tile")).toHaveCount(1);
  await page.getByRole("button", { name: "Edit dashboard", exact: true }).click();
  await page.locator('[data-action="catalog"]').first().click();
  await page.locator('.db-inspector [data-action="hidden"]').click();
  await expect(page.locator(".db-hidden-preview .db-preview-tile")).toBeVisible();
  await quiet(page);
  const wanted = (await fits(page)).at(-1).contentHeight;
  await forget(page);
  await page.setViewportSize({ width: 1280, height: wanted });
  await quiet(page);
  expect((await fits(page)).map((f) => f.contentHeight)).toEqual([wanted]);
});

test("a narrow window keeps the hidden list short with Autosize on", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 520, height: 800 });
  await openOn(page, baseURL);
  await page.getByRole("button", { name: "Edit dashboard", exact: true }).click();
  await page.locator('[data-action="catalog"]').first().click();
  await page.locator('.db-inspector [data-action="hidden"]').click();
  await expect(page.locator(".db-hidden-list")).toHaveCSS("max-height", "240px");
});

test("another screen height asks again for the same page", async ({ page, baseURL }) => {
  await openOn(page, baseURL);
  await expect.poll(async () => (await fits(page)).length).toBe(1);
  await quiet(page);
  await forget(page);
  // A display that can show more: nothing about the page changed.
  await page.evaluate(() => Object.defineProperty(screen, "availHeight", { configurable: true, value: screen.availHeight + 500 }));
  await expect.poll(() => fits(page)).toEqual([{ ...(await heights(page)), auto: true }]);
  await quiet(page);
  expect((await fits(page)).length).toBe(1);
});

// The clock is the test's, so the two waits are told apart without timing luck.
test("a press, a key or a resize cuts the wait for a steady height", async ({ page, baseURL }) => {
  await page.clock.install();
  await openOn(page, baseURL);
  await expect.poll(async () => (await fits(page)).length).toBe(1);
  await page.clock.pauseAt(await page.evaluate(() => Date.now() + 5000));
  // Grown, and seen by Autosize's own observer, which was made first.
  const grow = (px) => page.evaluate((px) => new Promise((resolve) => {
    const el = document.body.appendChild(document.createElement("div"));
    el.style.height = `${px}px`;
    new ResizeObserver(resolve).observe(document.body);
  }), px);
  const asksAfter = async (ms) => {
    await page.clock.runFor(ms);
    const asked = (await fits(page)).length;
    await forget(page);
    return asked;
  };
  await asksAfter(3000);

  await grow(100);
  expect(await asksAfter(1000), "untouched, it waits past a reading").toBe(0);
  expect(await asksAfter(500)).toBe(1);

  for (const [what, act] of [
    ["a key", () => page.keyboard.press("Shift")],
    ["a press", () => page.mouse.click(3, 3)],
    ["a resize", () => page.setViewportSize({ width: 1280, height: 660 })],
  ]) {
    await asksAfter(3000);
    await act();
    await grow(100);
    expect(await asksAfter(400), what).toBe(1);
  }
});
