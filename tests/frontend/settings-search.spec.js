import { test, expect } from "@playwright/test";
import { openDashboard } from "./dashboard-stub.js";
import { defaultDiscovery, fixture, openSettings as openStubbed } from "./settings-stub.js";

// Finding a setting: Rust's index of every one, and landing on each. The pages
// and the index are both Rust's dumps, over the dashboard's own test double.

const entry = (page, id) => page.locator(`.nav-item[data-page="${id}"]`);

async function openSettings(page, baseURL, sample = "sample-settings") {
  await openDashboard(page, baseURL);
  const view = await fixture(baseURL, `${sample}.json`);
  await page.evaluate((view) => { window.__SETTINGS_VIEW__ = view; }, view);
  await page.locator('.db-chrome [data-action="settings"]').click();
  await expect(page.locator("#settings")).toBeVisible();
  return view;
}

// The two index checks run over both: the ordinary sample has parts that are
// off, and the other has every source added.
const SAMPLES = ["sample-settings", "sample-settings-every-source"];

test("the every-source sample leaves no source out", async ({ baseURL }) => {
  const { connections } = await fixture(baseURL, "sample-settings-every-source.json");
  const added = new Set(connections.rows.map((row) => row.kind));
  expect(connections.catalog.map((c) => c.kind).filter((kind) => !added.has(kind))).toEqual([]);
});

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

for (const sample of SAMPLES) {
  test(`every entry in the index lands on its control (${sample})`, { tag: "@webkit" }, async ({ page, baseURL }) => {
    test.setTimeout(60_000);
    const view = await openSettings(page, baseURL, sample);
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

  test(`every control on every page is in the index (${sample})`, async ({ page, baseURL }) => {
    const view = await openSettings(page, baseURL, sample);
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
}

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

// MARK: - the search box

const box = (page) => page.locator("#settingsSearch");
const results = (page) => page.locator("#settingsResults button");
const found = (page) => page.locator("#settingsFound");
const list = (page) => page.locator("#settingsTabs");
/** What the results say, as `[label, where]`. */
const shown = (page) => results(page).evaluateAll((els) =>
  els.map((el) => [el.querySelector(".nav-title").textContent, el.querySelector(".nav-note").textContent]));
const result = (page, label, where = "") => results(page).filter({ hasText: label }).filter({ hasText: where }).first();
const HOSTS = "tile:overview-hosts";

test("typing shows matching settings and where they are", async ({ page, baseURL }) => {
  const { search } = await openSettings(page, baseURL);
  await expect(box(page)).toHaveAttribute("aria-label", search.label);
  await box(page).fill("cpu");
  await expect(list(page)).toBeHidden();
  const rows = await shown(page);
  expect(rows).toContainEqual(["CPU core rows", "Tiles › Machines › Other views"]);
  await expect(found(page)).toHaveText(search.many.replace("{count}", String(rows.length)));
  await box(page).fill("cpu core rows");
  await expect(found(page)).toHaveText(search.one);
  await box(page).fill("  ");
  await expect(list(page)).toBeVisible();
  await expect(results(page)).toHaveCount(0);
  await expect(found(page)).toBeHidden();
});

// A live region that appears together with its words is skipped by some screen
// readers, so it is on the page, empty, before anything is typed.
test("the result count is in place before anything is typed", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await expect(page.getByRole("status").and(found(page))).toHaveCount(1);
  await expect(found(page)).toHaveText("");
  // Empty, it takes no room: the list starts where it would without it.
  const top = () => list(page).evaluate((el) => el.getBoundingClientRect().top);
  const before = await top();
  await found(page).evaluate((el) => { el.style.display = "none"; });
  expect(await top()).toBe(before);
});

test("cadence, poll and interval find Refresh rates", async ({ page, baseURL }) => {
  const { search } = await openSettings(page, baseURL);
  const rates = search.pages.refresh.settings.map((s) => s.label);
  for (const word of ["cadence", "poll", "Interval"]) {
    await box(page).fill(word);
    const labels = (await shown(page)).map(([label]) => label);
    expect(labels, word).toEqual(expect.arrayContaining(["Refresh rates", ...rates]));
  }
});

test("words match from their start, in any order", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await box(page).fill("mach cpu");
  await expect(result(page, "CPU core rows")).toBeVisible();
  await box(page).fill("CPÚ mach");
  await expect(result(page, "CPU core rows")).toBeVisible();
  await box(page).fill("pu");
  await expect(result(page, "CPU core rows")).toHaveCount(0);
});

test("results that start with what was typed come first", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await box(page).fill("layout");
  const labels = (await shown(page)).map(([label]) => label);
  expect(labels).toContain("Width");
  // "Detail layout" has the word in its name; Width is only in that section.
  expect(labels[0]).toMatch(/^Layout/);
  expect(labels.indexOf("Detail layout")).toBeLessThan(labels.indexOf("Width"));
});

test("a shared setting is listed once", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await entry(page, HOSTS).click();
  await page.locator('#tilePage [data-do="duplicate"]').click();
  await expect(page.locator('.nav-item[data-page^="tile:"]').filter({ hasText: "Machines" })).toHaveCount(2);
  await box(page).fill("volumes shown");
  await expect(results(page)).toHaveCount(1);
  await box(page).fill("tile name machines");
  await expect(results(page)).toHaveCount(2);
});

test("nothing found says so", async ({ page, baseURL }) => {
  const { search } = await openSettings(page, baseURL);
  for (const query of ["zzz", "<b>x$&</b>"]) {
    await box(page).fill(query);
    await expect(found(page)).toHaveText(search.none.split("{query}").join(query));
    await expect(results(page)).toHaveCount(0);
  }
  await expect(page.locator("#settings b")).toHaveCount(0);
});

test("choosing a result opens its page at the control and keeps the search", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await box(page).fill("error quota");
  await results(page).first().click();
  await expect(page.locator("#walk-quota")).toBeFocused();
  await expect(box(page)).toHaveValue("error quota");
  await expect(results(page)).not.toHaveCount(0);
  await expect(entry(page, "source:sentry")).toHaveAttribute("aria-current", "page");
});

test("Enter opens the first result and the arrows move through them", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await box(page).fill("wide");
  await box(page).press("ArrowDown");
  await expect(results(page).first()).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(box(page)).toBeFocused();
  await box(page).fill("cadence");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expect(results(page).nth(1)).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(results(page).first()).toBeFocused();
  await box(page).fill("crash reports");
  await box(page).press("Enter");
  await expect(page.locator("#general-crash-reporting")).toBeFocused();
});

test("Escape clears the search, then leaves Settings", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await box(page).fill("cpu");
  await box(page).press("ArrowDown");
  await page.keyboard.press("Escape");
  await expect(box(page)).toBeFocused();
  await expect(box(page)).toHaveValue("");
  await expect(list(page)).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("#settings")).toBeHidden();
});

test("Escape on the unsaved question answers it, whatever is searched for", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await entry(page, "source:sentry").click();
  await page.locator("#walk-orgSlug").fill("other");
  await box(page).fill("cpu");
  await result(page, "CPU core rows").click();
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await box(page).focus();
  await page.keyboard.press("Escape");
  await expect(page.locator("#settingsConfirm")).toBeHidden();
  await expect(page.locator("#walk-orgSlug")).toHaveValue("other");
  await expect(box(page)).toHaveValue("cpu");
});

test("a search is not an unsaved change", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await box(page).fill("cpu");
  await page.locator("#settingsClose").click();
  await expect(page.locator("#settings")).toBeHidden();
  await page.locator('.db-chrome [data-action="settings"]').click();
  await expect(box(page)).toHaveValue("");
  await expect(list(page)).toBeVisible();
});

test("a result on the open page keeps what is typed there", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await entry(page, "source:sentry").click();
  await page.locator("#walk-secret").fill("typed-token");
  await box(page).fill("organization slug");
  await result(page, "Organization slug", "Sentry").click();
  await expect(page.locator("#walk-orgSlug")).toBeFocused();
  await expect(page.locator("#walk-secret")).toHaveValue("typed-token");
  await expect(page.locator("#settingsConfirm")).toBeHidden();
});

test("a renamed tile's result takes the click that saved the name", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await entry(page, HOSTS).click();
  await box(page).fill("mach cpu");
  await page.locator("#tile-title").fill("Rack");
  // The press leaves the field, which saves the name; the new name is painted
  // while the button is still down.
  const target = result(page, "CPU core rows");
  const at = await target.boundingBox();
  await page.mouse.move(at.x + 20, at.y + 8);
  await page.mouse.down();
  await expect(target).toContainText("Tiles › Rack › Other views");
  await page.mouse.up();
  await expect(page.locator("#tile-coreRowSpan")).toBeFocused();
});

test("a refused value asks before a result opens another page", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await entry(page, "refresh").click();
  await page.locator("#rate-services").fill("soon");
  await box(page).fill("crash");
  await result(page, "Send crash reports").click();
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await expect(page.locator("#rate-services")).toHaveValue("soon");
  await page.locator("#settingsConfirm .discard").click();
  await expect(page.locator("#general-crash-reporting")).toBeFocused();
});

test("Back returns to the results in a narrow window", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 700, height: 900 });
  await openSettings(page, baseURL);
  await box(page).fill("cadence");
  const label = (await shown(page))[2][0];
  await results(page).nth(2).click();
  await expect(box(page)).toBeHidden();
  await page.locator("#settingsBack").click();
  await expect(box(page)).toHaveValue("cadence");
  await expect(page.locator("#settingsResults button:focus")).toContainText(label);
});

// A narrow window keeps an open page as it is, and Add source's steps have no
// entry for a kind of source to land on.
test("an Add source result opens the list of sources over its open steps", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 700, height: 900 });
  await openSettings(page, baseURL);
  await goTo(page, "add-source");
  await page.locator('#settingsBody [data-setting="add:host"]').click();
  await expect(page.locator('#settingsBody [data-setting="add:host"]')).toHaveCount(0);
  await page.locator("#settingsBack").click();
  await box(page).fill("remote host");
  await result(page, "Remote host").click();
  await expect(page.locator('#settingsBody [data-setting="add:host"]')).toBeFocused();
});

test("the search box stays in view while the list scrolls", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1028, height: 500 });
  await openSettings(page, baseURL);
  for (const [query, inside] of [["", list(page)], ["e", page.locator("#settingsResults")]]) {
    await box(page).fill(query);
    const scrolled = await inside.evaluate((el) => { el.scrollTop = el.scrollHeight; return el.scrollTop; });
    expect(scrolled, query).toBeGreaterThan(0);
    await page.evaluate(() => scrollTo(0, document.body.scrollHeight));
    await expect(box(page)).toBeInViewport({ ratio: 1 });
    await expect(inside.locator("button").last()).toBeInViewport({ ratio: 1 });
  }
});

/** Holds the next read of Settings, which leaving a tile's page or Refresh
 *  rates waits for, until `release`. */
const holdRead = (page) => page.evaluate(() => { window.__HOLD__ = "settings_view"; });
const readHeld = (page) => page.waitForFunction(() => Boolean(window.__RELEASE__));
const release = (page) => page.evaluate(() => window.__RELEASE__());

test("a result chosen on the open page drops the page still being opened", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await entry(page, "refresh").click();
  await box(page).fill("crash reports");
  await holdRead(page);
  await results(page).first().click();
  await readHeld(page);
  await box(page).fill("cadence services");
  await result(page, "Services").click();
  await expect(page.locator("#rate-services")).toBeFocused();
  await release(page);
  await page.waitForTimeout(200);
  await expect(page.locator("#rate-services")).toBeFocused();
  await expect(entry(page, "refresh")).toHaveAttribute("aria-current", "page");
});

test("a result that opens late does not take the caret from the search box", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await entry(page, "refresh").click();
  await box(page).fill("crash reports");
  await holdRead(page);
  await box(page).press("Enter");
  await readHeld(page);
  await box(page).press("End");
  await page.keyboard.type(" and");
  await release(page);
  await expect(entry(page, "privacy")).toHaveAttribute("aria-current", "page");
  await page.keyboard.type(" more");
  await expect(box(page)).toHaveValue("crash reports and more");
  await expect(box(page)).toBeFocused();
});
