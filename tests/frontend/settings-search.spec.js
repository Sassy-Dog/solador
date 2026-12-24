import { test, expect } from "@playwright/test";
import { openDashboard } from "./dashboard-stub.js";
import { defaultDiscovery, fixture, openSettings as openStubbed } from "./settings-stub.js";

// Finding a setting: Rust's index of every one, and landing on each. The pages
// and the index are both Rust's dumps, over the dashboard's own test double.

const entry = (page, id) => page.locator(`.nav-item[data-page="${id}"]`);

async function openSettings(page, baseURL, prepare = null) {
  await openDashboard(page, baseURL, false, prepare);
  await page.locator('.db-chrome [data-action="settings"]').click();
  await expect(page.locator("#settings")).toBeVisible();
  return (await fetch(`${baseURL}/sample-settings.json`)).json();
}

/** Every page in the list with the settings the index gives it. */
function indexed({ nav, search }) {
  const items = nav.groups.flatMap((g) => [...g.items, ...g.sections.flatMap((s) => s.items)]);
  return items.map((item) => {
    const type = search.tiles[item.source];
    const settings = !type ? search.pages[item.page].settings
      : [...(item.page.startsWith("tile:") ? type.own : []), ...type.shared];
    return { page: item.page, settings };
  });
}

const goTo = (page, id, focus) => page.evaluate(([id, focus]) => window.soladorSettings.goTo(id, { focus }), [id, focus]);

test("every entry in the index lands on its control", { tag: "@webkit" }, async ({ page, baseURL }) => {
  test.setTimeout(60_000);
  const view = await openSettings(page, baseURL);
  const lost = [];
  let count = 0;
  for (const { page: id, settings } of indexed(view)) {
    for (const { focus } of settings) {
      count++;
      await goTo(page, id, focus);
      await expect(entry(page, id)).toHaveAttribute("aria-current", "page");
      const landed = () => page.evaluate((focus) => {
        const on = document.activeElement, box = on.getBoundingClientRect();
        return Boolean(on.closest(`#settingsBody [data-setting="${CSS.escape(focus)}"]`)) &&
          box.height > 0 && box.top >= 0 && box.bottom <= innerHeight;
      }, focus);
      // Leaving a tile's page reads Settings first, so the landing is not at once.
      await expect.poll(landed, { timeout: 1500 }).toBe(true).catch(() => lost.push(`${id} ${focus}`));
    }
  }
  expect(lost).toEqual([]);
  expect(count).toBeGreaterThan(100);
});

test("every control on every page is in the index", async ({ page, baseURL }) => {
  const view = await openSettings(page, baseURL);
  const missing = [];
  for (const { page: id, settings } of indexed(view)) {
    await entry(page, id).click();
    await expect(entry(page, id)).toHaveAttribute("aria-current", "page");
    const known = new Set(settings.map((s) => s.focus));
    const found = await page.evaluate(() => {
      const body = document.getElementById("settingsBody");
      // Not settings by name: one machine's own limits, a rule's fields, a
      // repo's row, and the tick that offers a part's tile.
      const data = ".tile-limits tr:not([data-machine=\"all\"]), [data-rule], [data-repo], .repo-row, .walk-tile";
      return {
        marked: [...body.querySelectorAll("[data-setting]")].map((el) => el.dataset.setting),
        bare: [...body.querySelectorAll("input, select")]
          .filter((el) => !el.closest("[hidden]") && !el.closest("[data-setting]") && !el.closest(data))
          .map((el) => el.id || el.outerHTML.slice(0, 90)),
      };
    });
    for (const focus of found.marked) if (!known.has(focus)) missing.push(`${id}: ${focus} is not in the index`);
    for (const el of found.bare) missing.push(`${id}: ${el} has no data-setting`);
  }
  expect([...new Set(missing)]).toEqual([]);
});

test("a setting inside Advanced options is opened and focused", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await entry(page, "source:sentry").click();
  await expect(page.locator("#walk-quota")).toBeHidden();
  await goTo(page, "source:sentry", "input:quota");
  await expect(page.locator("#walk-quota")).toBeFocused();
  await expect(page.locator("#walk-quota")).toBeInViewport();
});

test("a setting that is gone lands on the heading", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await goTo(page, "source:sentry", "input:nothing");
  await expect(page.locator("#settingsBody h2").first()).toBeFocused();
});

test("a machine's token lands on the button that opens it", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const view = await openSettings(page, baseURL);
  const host = view.connections.rows.find((r) => r.kind === "host");
  await goTo(page, `source:${host.id}`, "host-token");
  await expect(page.locator(".host-replace-token")).toBeFocused();
});

// Patterns, labels and names are read exactly: macOS must not rewrite them.
test("no field on a live page is autocorrected", async ({ page, baseURL }) => {
  const view = await openSettings(page, baseURL);
  for (const { page: id } of indexed(view).filter(({ page: id }) => id.startsWith("tile") || id === "refresh")) {
    await entry(page, id).click();
    await expect(entry(page, id)).toHaveAttribute("aria-current", "page");
    const wrong = await page.evaluate(() => [...document.querySelectorAll('#settingsBody input:is([type="text"], [type="number"])')]
      .filter((el) => el.getAttribute("autocorrect") !== "off" || el.getAttribute("autocapitalize") !== "off" || el.spellcheck)
      .map((el) => el.id || el.placeholder));
    expect(wrong, id).toEqual([]);
  }
});

// Opening an account starts reading its repos, and its box waits for them.
test("a repo search opened while the repos are read is focused once they are in", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const settings = await fixture(baseURL, "sample-settings.json");
  let answer;
  const asked = new Promise((done) => { answer = done; });
  await openStubbed(page, baseURL, null, null, async (args) => { await asked; return defaultDiscovery(settings)(args); });
  const account = settings.connections.rows.find((r) => r.kind === "account");
  await goTo(page, `source:${account.id}`, "repo-search");
  await expect(page.locator(".repo-search input")).toBeDisabled();
  await expect(page.locator(".repo-search")).toBeInViewport();
  answer();
  await expect(page.locator(".repo-search input")).toBeFocused();
});
