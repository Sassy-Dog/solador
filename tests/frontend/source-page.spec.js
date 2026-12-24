import { test, expect } from "@playwright/test";
import {
  guardCsp, calls, openSettings, goToPage, openConnection, addConnection, catalogEntry, partOf, saves, pick,
  withAnthropic, withProvider, withCopilotRow, billedRefused, withOpenClawToken, writesOf,
} from "./settings-stub.js";

guardCsp(test);

// An added source is one page with one Save. The steps are for adding, and stay
// in settings.spec.js.

const save = (page) => page.locator(".source-save");
const part = (page, id) => page.locator(`.source-part[data-part="${id}"]`);
const secret = (page) => page.locator("#walk-secret");
const problems = (page) => page.locator(".source-page .walk-problem");
/** Opens Settings on one added source's page. */
async function openSource(page, baseURL, id, edit) {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, edit);
  await openConnection(page, id);
  await expect(page.locator(".source-page")).toBeVisible();
  await expect(page.locator(".walk")).toHaveCount(0);
  return settings;
}
const answerSave = (page, answer) => page.evaluate((a) => { window.__SAVE_SOURCE__ = a; }, answer);
/** Holds `settings_save_source` until `release(page)`. */
const holdSave = (page) => page.evaluate(() => {
  const { invoke } = window.__TAURI__.core;
  window.__TAURI__.core.invoke = async (command, args) => {
    if (command === "settings_save_source") await new Promise((done) => { window.__RELEASE_SAVE__ = done; });
    return invoke(command, args);
  };
});
const release = (page) => page.evaluate(() => window.__RELEASE_SAVE__());

test("Sentry's page changes one field and saves everything in one call", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "sentry");
  const words = settings.connections.sourcePage;
  await expect(page.locator(".source-page h3")).toHaveText([words.setupHeading, words.partsHeading]);
  await page.locator("#walk-orgSlug").fill("acme-two");
  await save(page).click();
  expect((await saves(page)).map((call) => call.args)).toEqual([{
    kind: "sentry", parts: ["usage", "crons"], secret: null,
    inputs: { orgSlug: "acme-two", quota: "" }, addTile: false,
  }]);
  // What both parts share is explained once.
  await expect(page.getByText(partOf(catalogEntry(settings, "sentry"), "usage").inputsHelp)).toHaveCount(1);
  // It stays on the page, on what was saved.
  await expect(page.locator('.nav-item[data-page="source:sentry"]')).toHaveAttribute("aria-current", "page");
  await expect(page.locator(".source-page")).toBeVisible();
  await expect(page.locator("#settingsStatus")).toHaveText("Source saved.");
  expect(await writesOf(page)).toEqual(["settings_save_source"]);
});

test("a shared token is asked once, above the parts that use it", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "copilot", withCopilotRow);
  await expect(secret(page)).toHaveCount(1);
  await expect(page.locator("#walk-username")).toHaveCount(1);
  await expect(page.locator(".walk-stored")).toHaveText(partOf(catalogEntry(settings, "copilot"), "personal").secret.storedLabel);
  const y = async (locator) => (await locator.boundingBox()).y;
  expect(await y(secret(page))).toBeLessThan(await y(part(page, "personal")));
  // Both parts' own requirement for it is said, not just the first's.
  for (const id of ["personal", "billed"]) {
    await expect(page.locator(".source-setup")).toContainText(partOf(catalogEntry(settings, "copilot"), id).need);
  }
  // Shown while either part is on, and gone with the last of them.
  await pick(page, "billed").locator("input").uncheck();
  await expect(secret(page)).toBeVisible();
  await pick(page, "personal").locator("input").uncheck();
  await expect(secret(page)).toHaveCount(0);
});

test("a part's own fields show only while it is ticked, and a key typed then unticked is never sent", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "anthropic", withAnthropic);
  await expect(part(page, "api").locator("#walk-secret")).toBeVisible();
  await secret(page).fill("sk-ant-admin-x");
  await pick(page, "api").locator("input").uncheck();
  await expect(secret(page)).toHaveCount(0);
  await expect(pick(page, "api").locator("input")).toBeFocused();
  await pick(page, "api").locator("input").check();
  await expect(secret(page)).toHaveValue("");
});

/** Sentry with only Usage on, and neither of its tiles on the overview. */
const usageOnly = (settings) => {
  const entry = catalogEntry(settings, "sentry");
  partOf(entry, "crons").on = false;
  for (const p of entry.walk.parts) p.tile.present = false;
  entry.walk.tile.present = false;
  entry.walk.removeTiles = [];
};

test("turning on a part offers its tile, ticked, and only that tile is added", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "sentry", usageOnly);
  const offer = page.locator(".walk-tile");
  await expect(offer, "Usage is on already: its tile was removed on purpose").toHaveCount(0);
  await pick(page, "crons").locator("input").check();
  await expect(offer).toHaveText(settings.connections.sourcePage.addTile
    .replace("{tile}", partOf(catalogEntry(settings, "sentry"), "crons").tile.noun));
  await expect(part(page, "crons").locator(".walk-tile input")).toBeChecked();
  await save(page).click();
  expect((await saves(page))[0].args).toMatchObject({ parts: ["usage", "crons"], addTile: true, addTilesFor: ["crons"] });
});

test("unticking the offered tile adds none", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "sentry", usageOnly);
  await pick(page, "crons").locator("input").check();
  await page.locator(".walk-tile input").uncheck();
  // Kept across the page redrawing for another tick.
  await pick(page, "usage").locator("input").uncheck();
  await pick(page, "usage").locator("input").check();
  await expect(page.locator(".walk-tile input")).not.toBeChecked();
  await save(page).click();
  const [{ args }] = await saves(page);
  expect(args.addTile).toBe(false);
  expect(args).not.toHaveProperty("addTilesFor");
});

test("every blank required field is refused at once, each under its field, and nothing is sent", async ({ page, baseURL }) => {
  const noToken = (settings) => { for (const p of catalogEntry(settings, "sentry").walk.parts) p.secret.stored = false; };
  const settings = await openSource(page, baseURL, "sentry", noToken);
  const usage = partOf(catalogEntry(settings, "sentry"), "usage");
  await page.locator("#walk-orgSlug").fill(" ");
  await save(page).click();
  await expect(problems(page)).toHaveText([usage.secret.missing, usage.inputs[0].required]);
  await expect(page.locator(".field:has(#walk-orgSlug)")).toContainText(usage.inputs[0].required);
  await expect(secret(page)).toBeFocused();
  expect(await saves(page)).toEqual([]);
  // Put right, it saves and the refusals are gone.
  await secret(page).fill("sntrys_x");
  await page.locator("#walk-orgSlug").fill("acme");
  await save(page).click();
  await expect(problems(page)).toHaveCount(0);
  expect((await saves(page))[0].args).toMatchObject({ secret: "sntrys_x", inputs: { orgSlug: "acme" } });
});

test("a refused save keeps what was typed, clears the token and says why above Save", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "sentry");
  await answerSave(page, { status: "Skipped — not that one.", settings, saved: false });
  await secret(page).fill("sntrys_x");
  await page.locator("#walk-orgSlug").fill("acme-two");
  await save(page).click();
  await expect(problems(page)).toHaveText(["Skipped — not that one."]);
  await expect(page.locator("#walk-orgSlug")).toHaveValue("acme-two");
  await expect(secret(page)).toHaveValue("");
  const y = async (locator) => (await locator.boundingBox()).y;
  expect(await y(problems(page))).toBeLessThan(await y(save(page)));
  // Still a draft: leaving asks.
  await page.locator('.nav-item[data-page="about"]').click();
  await expect(page.locator("#settingsConfirm")).toBeVisible();
});

test("a save whose call fails says so and can be tried again", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "sentry");
  await page.evaluate(() => { window.__SAVE_SOURCE_THROWS__ = true; });
  await page.locator("#walk-orgSlug").fill("acme-two");
  await save(page).click();
  await expect(page.locator("#settingsStatus")).toHaveText(settings.connections.saveFailed);
  await expect(save(page)).toBeEnabled();
  await expect(page.locator("#walk-orgSlug")).toHaveValue("acme-two");
});

test("fields are locked while a save is on its way, and focus returns to Save", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSource(page, baseURL, "sentry");
  await holdSave(page);
  await page.locator("#walk-orgSlug").fill("acme-two");
  // By keyboard: WebKit does not focus a button that is clicked.
  await save(page).focus();
  await page.keyboard.press("Enter");
  await expect(page.locator("#walk-orgSlug")).toBeDisabled();
  await expect(pick(page, "crons").locator("input")).toBeDisabled();
  await release(page);
  await expect(page.locator("#walk-orgSlug")).toBeEnabled();
  await expect(save(page)).toBeFocused();
  expect(await saves(page)).toHaveLength(1);
});

for (const outcome of ["saves", "is refused"]) {
  test(`a save that ${outcome} after moving to another source leaves that page alone`, async ({ page, baseURL }) => {
    const settings = await openSource(page, baseURL, "sentry");
    const host = settings.connections.rows.find((r) => r.kind === "host");
    if (outcome === "is refused") await answerSave(page, { status: "Skipped — not that one.", settings, saved: false });
    await holdSave(page);
    await save(page).click();
    await goToPage(page, `source:${host.id}`);
    await page.locator("#host-edit-name").fill("renamed");
    await release(page);
    await expect(page.locator("#settingsStatus")).not.toHaveText("");
    await expect(page.locator(`.nav-item[data-page="source:${host.id}"]`)).toHaveAttribute("aria-current", "page");
    await expect(page.locator("#host-edit-name")).toHaveValue("renamed");
    await expect(page.locator("#host-edit-name")).toBeFocused();
  });
}

test("leaving with an unticked part asks first, and putting it back settles it", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "sentry");
  await pick(page, "crons").locator("input").uncheck();
  await page.locator('.nav-item[data-page="about"]').click();
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await pick(page, "crons").locator("input").check();
  await expect(page.locator("#settingsConfirm")).toBeHidden();
});

test("Enter in a field saves", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "vercel", withProvider({ kind: "vercel", id: "teamId" }, "team_a"));
  // One part: nothing to tick, only its fields.
  await expect(page.locator(".walk-pick")).toHaveCount(0);
  await page.locator("#walk-teamId").fill("team_b");
  await page.keyboard.press("Enter");
  expect((await saves(page))[0].args).toMatchObject({ kind: "vercel", parts: ["vercel"], inputs: { teamId: "team_b" } });
});

test("a part's last read is beside its tick, and Check is at the top", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "copilot", (settings) => {
    billedRefused(settings);
    catalogEntry(settings, "copilot").walk.checkable = true;
  });
  await expect(pick(page, "billed")).toContainText("GitHub refused the token for this account. Last read OK 2h ago");
  await expect(pick(page, "personal").locator(".walk-pick-lastread")).toHaveCount(0);
  const y = async (locator) => (await locator.boundingBox()).y;
  expect(await y(page.locator(".walk-check-button"))).toBeLessThan(await y(page.locator(".source-setup")));
});

test("OpenClaw's page forgets its token and keeps its pairing in view", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "openclaw", withOpenClawToken(true));
  await expect(page.locator("#settingsBody")).toContainText(settings.openclaw.pairingHeading);
  // The page has no steps and no Finish, so it names neither.
  await expect(page.locator(".source-page")).not.toContainText(/\bstep\b|Finish/);
  await page.locator("[data-walk-forget]").check();
  await expect(secret(page)).toBeDisabled();
  await save(page).click();
  expect((await saves(page))[0].args).toMatchObject({ kind: "openclaw", parts: ["gateway"], secret: null, forgetKey: true });
});

test("OpenClaw's saved token goes to a new address only once that address is confirmed", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "openclaw", withOpenClawToken(true));
  const { reuse } = partOf(catalogEntry(settings, "openclaw"), "gateway").secret;
  const url = page.locator("#walk-gatewayUrl"), confirm = page.locator("[data-walk-reuse]");
  await expect(confirm).toHaveCount(0);
  await url.fill("wss://new.example");
  await expect(url, "typing is not interrupted").toBeFocused();
  await expect(page.locator(".walk-reuse-warning")).toHaveText(reuse.warning);
  await expect(save(page)).toBeDisabled();
  await page.keyboard.press("Enter");
  expect(await saves(page), "Enter does not go round it").toEqual([]);
  await confirm.check();
  await expect(save(page)).toBeEnabled();
  // The confirmation is for that address alone.
  await url.fill("wss://newer.example");
  await expect(confirm).not.toBeChecked();
  await confirm.check();
  await save(page).click();
  expect((await saves(page))[0].args).toMatchObject({ reuseUrl: "wss://newer.example", inputs: { gatewayUrl: "wss://newer.example" } });
});

test("Copilot's Organization is blocked by Actions billing and its button leads there", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "copilot", withCopilotRow);
  await expect(pick(page, "org").locator("input")).toBeDisabled();
  await page.locator('[data-blocked-by="actionsBilling"]').click();
  await expect(page.locator('.nav-item[data-page="add-source"]')).toHaveAttribute("aria-current", "page");
  await expect(page.locator(".walk")).toBeVisible();
});

test("choosing an added source in Add source opens its page", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "sentry");
  await expect(page.locator(".source-page")).toBeVisible();
  await expect(page.locator('.nav-item[data-page="source:sentry"]')).toHaveAttribute("aria-current", "page");
});
