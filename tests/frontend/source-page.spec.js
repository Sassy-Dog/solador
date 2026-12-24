import { test, expect } from "@playwright/test";
import {
  guardCsp, calls, openSettings, goToPage, openConnection, addConnection, catalogEntry, partOf, saves, pick,
  withAnthropic, withProvider, withCopilotRow, billedRefused, withOpenClawToken, writesOf,
  accountsOf, fixture, copilotCheckable, checkAnswer, CHECK_REFUSED,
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

// MARK: turning off and removing

const ask = (page) => page.locator(".source-ask");
const askYes = (page) => ask(page).locator(".source-ask-yes");
const askNo = (page) => ask(page).locator(".source-ask-no");
const remove = (page) => page.locator(".source-remove");

test("turning off a part asks once and removes its tile in the same save", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "sentry");
  const words = settings.connections.sourcePage, entry = catalogEntry(settings, "sentry");
  const [tile] = entry.walk.removeTiles;
  await pick(page, "crons").locator("input").uncheck();
  await save(page).click();
  await expect(ask(page).locator("h3")).toHaveText(words.turnOffTitle.replace("{parts}", partOf(entry, "crons").title));
  await expect(ask(page)).toContainText(words.turnOffHelp);
  await expect(ask(page)).toContainText(settings.connections.walkLabels.removeTiles.replace("{tiles}", tile.noun));
  await expect(save(page), "the question stands in their place").toHaveCount(0);
  await expect(remove(page)).toHaveCount(0);
  expect(await saves(page)).toEqual([]);
  await expect(askYes(page)).toHaveText(words.turnOffLabel);
  await askYes(page).click();
  expect((await saves(page)).map((call) => call.args)).toEqual([{
    kind: "sentry", parts: ["usage"], secret: null, inputs: { orgSlug: "sample-org", quota: "" },
    addTile: false, removeTiles: [tile.id],
  }]);
  await expect(ask(page)).toHaveCount(0);
  await expect(page.locator(".source-page")).toBeVisible();
});

test("unticking the tile keeps it", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "sentry");
  await pick(page, "crons").locator("input").uncheck();
  await save(page).click();
  await ask(page).locator(".walk-remove-tile input").uncheck();
  await askYes(page).click();
  expect((await saves(page))[0].args).not.toHaveProperty("removeTiles");
});

test("Cancel sends nothing and keeps the page as it was", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSource(page, baseURL, "sentry");
  await page.locator("#walk-orgSlug").fill("acme-two");
  await secret(page).fill("sntrys_x");
  await pick(page, "crons").locator("input").uncheck();
  await save(page).focus();
  await page.keyboard.press("Enter");
  // The safe answer has focus, and Cancel gives it back.
  await expect(askNo(page)).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(ask(page)).toHaveCount(0);
  await expect(save(page)).toBeFocused();
  await expect(page.locator("#walk-orgSlug")).toHaveValue("acme-two");
  await expect(secret(page)).toHaveValue("sntrys_x");
  await expect(pick(page, "crons").locator("input")).not.toBeChecked();
  expect(await saves(page)).toEqual([]);
});

test("any change while the question is up takes it down", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "sentry");
  await pick(page, "crons").locator("input").uncheck();
  await save(page).click();
  await page.locator("#walk-orgSlug").pressSequentially("x");
  await expect(ask(page)).toHaveCount(0);
  await expect(page.locator("#walk-orgSlug")).toBeFocused();
  await save(page).click();
  await expect(ask(page)).toBeVisible();
  await pick(page, "crons").locator("input").check();
  await expect(ask(page)).toHaveCount(0);
  await expect(save(page)).toBeVisible();
});

test("Remove asks, names the tile and sends no parts, whatever is typed", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "sentry");
  const { walkLabels } = settings.connections, entry = catalogEntry(settings, "sentry");
  await secret(page).fill("sntrys_x");
  await remove(page).click();
  await expect(ask(page).locator("h3")).toHaveText(walkLabels.removeTitle.replace("{title}", entry.title));
  await expect(ask(page)).toContainText(walkLabels.removeHelp);
  await expect(ask(page)).toContainText(entry.walk.removeTiles[0].noun);
  await expect(askYes(page)).toHaveText(walkLabels.removeFinishLabel);
  const gone = structuredClone(settings);
  gone.connections.rows = gone.connections.rows.filter((row) => row.kind !== "sentry");
  await answerSave(page, { status: "Source removed.", settings: gone, saved: true });
  await askYes(page).click();
  expect((await saves(page)).map((call) => call.args)).toEqual([{
    kind: "sentry", parts: [], secret: null, addTile: false, removeTiles: [entry.walk.removeTiles[0].id],
  }]);
  await expect(page.locator('.nav-item[data-page="sources"]')).toHaveAttribute("aria-current", "page");
  await expect(page.locator("#settingsBody h2").first()).toBeFocused();
});

test("unticking every part asks to remove the source", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "copilot", withCopilotRow);
  const entry = catalogEntry(settings, "copilot");
  for (const id of ["personal", "billed"]) await pick(page, id).locator("input").uncheck();
  await save(page).click();
  await expect(ask(page).locator("h3")).toHaveText(settings.connections.walkLabels.removeTitle.replace("{title}", entry.title));
  // No tile to take off, so Rust's sentence for that stands in its place.
  await expect(ask(page)).toContainText(entry.walk.removeKeeps);
  await expect(ask(page).locator(".walk-remove-tile")).toHaveCount(0);
  await askYes(page).click();
  expect((await saves(page))[0].args).toMatchObject({ kind: "copilot", parts: [], secret: null });
});

test("a refused removal says why and leaves the page as it was", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "sentry");
  await answerSave(page, { status: "Skipped — the key could not be deleted.", settings, saved: false });
  await remove(page).click();
  await askYes(page).click();
  await expect(problems(page)).toHaveText(["Skipped — the key could not be deleted."]);
  await expect(ask(page)).toHaveCount(0);
  for (const id of ["usage", "crons"]) await expect(pick(page, id).locator("input")).toBeChecked();
});

test("an unread credential store is named, another field still saves, and turning the part off shows Rust's refusal", async ({ page, baseURL }) => {
  const unread = "Your credential store did not answer.";
  const settings = await openSource(page, baseURL, "sentry", (view) => {
    for (const p of catalogEntry(view, "sentry").walk.parts) p.secret.storedLabel = unread;
  });
  await expect(page.locator(".walk-stored")).toHaveText(unread);
  await page.locator("#walk-orgSlug").fill("acme-two");
  await save(page).click();
  expect((await saves(page))[0].args).toMatchObject({ secret: null, inputs: { orgSlug: "acme-two" } });
  await answerSave(page, { status: "Skipped — the credential store could not be read.", settings, saved: false });
  await pick(page, "crons").locator("input").uncheck();
  await save(page).click();
  await askYes(page).click();
  await expect(problems(page)).toHaveText(["Skipped — the credential store could not be read."]);
  await expect(pick(page, "crons").locator("input"), "still what was asked for").not.toBeChecked();
});

/** Service Health and Antigravity added: one part each, with nothing to type. */
const nothingToType = (settings) => {
  for (const kind of ["services", "antigravity"]) {
    const entry = catalogEntry(settings, kind);
    entry.walk.parts[0].on = true;
    settings.connections.rows.push({
      id: kind, kind, title: entry.title, feeds: entry.walk.parts[0].title,
      status: { text: "Configured", attention: false, color: "#8090ac" },
    });
  }
};
for (const id of ["local", "services", "antigravity"]) {
  test(`${id} has no Save, and Remove asks on the page`, async ({ page, baseURL }) => {
    const settings = await openSource(page, baseURL, id, nothingToType);
    await expect(save(page)).toHaveCount(0);
    await expect(page.locator(".source-page h3"), "nothing to set up").toHaveCount(0);
    await remove(page).click();
    await expect(ask(page).locator("h3")).toHaveText(settings.connections.walkLabels.removeTitle.replace("{title}", catalogEntry(settings, id).title));
    expect(await writesOf(page)).toEqual([]);
    await askYes(page).click();
    expect((await saves(page))[0].args).toMatchObject({ kind: id, parts: [], secret: null, addTile: false });
  });
}

// MARK: a GitHub account

/** Opens the account with repos on its page, once its token's repos are read. */
async function openAccount(page, baseURL, edit) {
  const view = await fixture(baseURL, "sample-settings.json");
  edit?.(view);
  const { owning } = accountsOf(view);
  const settings = await openSource(page, baseURL, `account:${owning.id}`, edit);
  const search = page.locator(`#repo-search-${owning.id}`);
  await expect(search).toBeEnabled();
  return { settings, account: owning, search, name: page.locator("#walk-name"), org: page.locator("#account-org") };
}

test("an account's Save never sends its organizations", async ({ page, baseURL }) => {
  const { account, name } = await openAccount(page, baseURL);
  await page.locator(".org-unwatch").first().click();
  await name.fill("renamed");
  await save(page).click();
  const [{ args }] = await saves(page);
  expect(args).toEqual({
    kind: "account", row: account.id, parts: ["token", "orgs"], secret: null, inputs: { name: "renamed" }, addTile: false,
  });
  await expect(page.locator(`.group[data-account="${account.id}"]`), "it stays on the account").toBeVisible();
});

test("an account's page has no steps to go to", async ({ page, baseURL }) => {
  const { settings } = await openAccount(page, baseURL);
  await expect(page.locator(".edit-account")).toHaveCount(0);
  await expect(page.locator(".walk-pick"), "both parts are always on").toHaveCount(0);
  await expect(page.locator(".source-page h3").first()).toHaveText(settings.connections.sourcePage.setupHeading);
});

test("a token being typed survives Monitor, an organization and a search", async ({ page, baseURL }) => {
  const { account, search, name } = await openAccount(page, baseURL);
  await secret(page).fill("ghp_typed");
  await name.fill("renamed");
  await page.locator(".source-page > .connection-toggle input").click();
  await page.locator(".org-unwatch").first().click();
  await search.fill("claims");
  await page.locator(`[data-search-results="${account.id}"] .search-row .toggle`).first().click();
  await expect.poll(async () => (await writesOf(page)).length).toBe(3);
  await expect(secret(page)).toHaveValue("ghp_typed");
  await expect(name).toHaveValue("renamed");
  await save(page).click();
  expect((await saves(page))[0].args).toMatchObject({ secret: "ghp_typed", inputs: { name: "renamed" } });
  await expect(secret(page)).toHaveValue("");
});

test("the repo search keeps its focus and text while the page redraws", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const { account, search } = await openAccount(page, baseURL);
  await search.focus();
  await search.pressSequentially("claims");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(page.locator("#settingsStatus")).toHaveText("Saved.");
  await expect(search).toBeFocused();
  await page.keyboard.type("-api");
  await expect(search).toHaveValue("claims-api");
  await expect(page.locator(`[data-search-results="${account.id}"] .search-row`)).toHaveCount(1);
});

test("typing before the token's repos are read keeps the cursor", async ({ page, baseURL }) => {
  const settings = await fixture(baseURL, "sample-settings.json");
  const { owning } = accountsOf(settings);
  let read;
  const held = new Promise((done) => { read = done; });
  await openSettings(page, baseURL, undefined, undefined, async (args) => {
    await held;
    return { id: args.id, total: 1, totalLabel: "This token can read 1 repo", truncatedNote: null, orgs: [], reason: null };
  });
  await openConnection(page, `account:${owning.id}`);
  await page.locator("#walk-name").fill("");
  await page.locator("#walk-name").pressSequentially("worker");
  read();
  await expect(page.getByText("This token can read 1 repo")).toBeVisible();
  await expect(page.locator("#walk-name")).toBeFocused();
  await expect(page.locator("#walk-name")).toHaveValue("worker");
});

test("an organization is added by name and saves at once", async ({ page, baseURL }) => {
  const { settings, account, org } = await openAccount(page, baseURL);
  await expect(page.locator(".field:has(#account-org) .lbl")).toHaveText(settings.accounts.orgAddLabel);
  await org.fill(" globex ");
  await page.keyboard.press("Enter");
  expect((await calls(page, "settings_set_account_org")).map((call) => call.args)).toEqual([
    { id: account.id, org: "globex", selected: true },
  ]);
  await expect(org).toHaveValue("");
  await expect(org, "ready for the next one").toBeFocused();
  await page.locator(".org-add").click();
  expect(await calls(page, "settings_set_account_org"), "a blank box adds nothing").toHaveLength(1);
});

test("a refused organization stays in its box with Rust's reason under it", async ({ page, baseURL }) => {
  const { settings, org } = await openAccount(page, baseURL);
  const reason = "Skipped — personal already watches globex.";
  await page.evaluate((answer) => { window.__ANSWER__ = answer; }, { status: reason, settings, saved: false });
  await org.fill("globex");
  await page.locator(".org-add").click();
  await expect(page.locator(".field:has(#account-org) .walk-problem")).toHaveText(reason);
  await expect(org).toHaveValue("globex");
  // Put right, the reason goes.
  await org.fill("globex-two");
  await page.locator(".org-add").click();
  await expect(page.locator(".field:has(#account-org) .walk-problem")).toHaveCount(0);
});

test("removing an account names the repos that lose it, and asks once", async ({ page, baseURL }) => {
  const { settings, account } = await openAccount(page, baseURL);
  const { walk } = settings.connections.rows.find((row) => row.entityId === account.id);
  await remove(page).click();
  await expect(ask(page).locator("h3")).toHaveText(settings.connections.walkLabels.removeTitle.replace("{title}", walk.removeName));
  await expect(ask(page)).toContainText(walk.removeHelp);
  expect(await writesOf(page)).toEqual([]);
  await askYes(page).click();
  expect((await saves(page)).map((call) => call.args)).toEqual([
    { kind: "account", row: account.id, parts: [], secret: null, addTile: false },
  ]);
});

test("an account's refused save says why above its Save, a refused removal above Remove", async ({ page, baseURL }) => {
  const { settings, name } = await openAccount(page, baseURL);
  const y = async (locator) => (await locator.boundingBox()).y;
  await answerSave(page, { status: "Skipped — that name is taken.", settings, saved: false });
  await name.fill("personal");
  await save(page).click();
  await expect(problems(page)).toHaveText(["Skipped — that name is taken."]);
  expect(await y(problems(page))).toBeLessThan(await y(save(page)));
  await expect(name).toHaveValue("personal");
  await answerSave(page, { status: "Failed — the key could not be deleted.", settings, saved: false });
  await remove(page).click();
  await askYes(page).click();
  await expect(problems(page)).toHaveText(["Failed — the key could not be deleted."]);
  expect(await y(problems(page))).toBeGreaterThan(await y(save(page)));
});

// MARK: a machine

async function openHost(page, baseURL) {
  const settings = await openSettings(page, baseURL);
  const [host] = settings.hosts.rows;
  await openConnection(page, `host:${host.id}`);
  return { settings, host, token: page.locator("#host-edit-token"), hostSave: page.locator(".host-save") };
}

test("a machine's token being typed survives Monitor, and leaving drops it", async ({ page, baseURL }) => {
  const { host, token, hostSave } = await openHost(page, baseURL);
  await page.locator(".host-replace-token").click();
  await token.fill("typed-token");
  await page.locator(".connection-toggle input").click();
  await expect.poll(async () => (await writesOf(page)).length).toBe(1);
  await expect(token).toHaveValue("typed-token");
  await page.locator('.nav-item[data-page="about"]').click();
  await page.locator("#settingsConfirm .discard").click();
  await openConnection(page, `host:${host.id}`);
  await expect(token).toBeHidden();
  await expect(token).toHaveValue("");
  await hostSave.click();
  expect((await calls(page, "settings_save_host"))[0].args.token).toBe("");
});

test("a refused machine save says why above Save and keeps the name and address", async ({ page, baseURL }) => {
  const { token, hostSave } = await openHost(page, baseURL);
  const reason = "Skipped — a machine with that name already exists.";
  await page.evaluate((text) => { window.__HOST_REFUSAL__ = text; }, reason);
  await page.locator("#host-edit-name").fill("taken");
  await page.locator("#host-edit-address").fill("10.0.0.9");
  await page.locator(".host-replace-token").click();
  await token.fill("typed-token");
  await hostSave.click();
  const why = page.locator(".host-details .walk-problem");
  await expect(why).toHaveText(reason);
  expect((await why.boundingBox()).y).toBeLessThan((await hostSave.boundingBox()).y);
  await expect(page.locator("#host-edit-name")).toHaveValue("taken");
  await expect(page.locator("#host-edit-address")).toHaveValue("10.0.0.9");
  // Sent, so gone, but its field stays open to type it again.
  await expect(token).toBeVisible();
  await expect(token).toHaveValue("");
  await page.evaluate(() => { window.__HOST_REFUSAL__ = null; });
  await hostSave.click();
  await expect(why).toHaveCount(0);
});

// MARK: from the steps to the page

/** Finishes OpenAI's steps, with Rust answering that it is now added. */
async function finishOpenai(page, settings) {
  const next = structuredClone(settings);
  const entry = catalogEntry(next, "openai");
  partOf(entry, "api").on = true;
  partOf(entry, "api").secret.stored = true;
  next.connections.rows.push({
    id: "openai", kind: "openai", title: entry.title, feeds: partOf(entry, "api").title,
    status: { text: "Configured", attention: false, color: "#8090ac" },
  });
  await answerSave(page, { status: "OpenAI saved.", settings: next, saved: true });
  await pick(page, "api").locator("input").check();
  await page.locator(".walk-next").click();
  await secret(page).fill("sk-admin-x");
  await page.locator(".walk-next").click();
  await page.locator(".walk-finish").click();
  await expect(page.locator("#settingsStatus")).toHaveText("OpenAI saved.");
}

test("a finished source opens its own page", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await addConnection(page, "openai");
  await finishOpenai(page, settings);
  await expect(page.locator(".source-page")).toBeVisible();
  await expect(page.locator("#settingsBody h2")).toHaveText("OpenAI");
  await expect(secret(page)).toHaveValue("");
  await expect(page.locator("#settingsBody h2")).toBeFocused();
});

for (const finished of [true, false]) {
  test(`saving a source from the setup list ${finished ? "returns to that list once it is set up" : "stays on its page while it still needs something"}`, async ({ page, baseURL }) => {
    const settings = await openSettings(page, baseURL);
    const { rows: needing, heading } = settings.connectionRoute;
    expect(needing).toContain("openclaw");
    await page.evaluate(() => window.__SOLADOR_SETTINGS_TEST__.open({ source: "setup" }));
    await expect(page.locator(".connection-row")).toHaveCount(needing.length);
    const left = finished ? needing.filter((id) => id !== "openclaw") : needing;
    await page.evaluate((view) => { window.__SETTINGS_VIEW__ = () => view; },
      { ...settings, connectionRoute: { ...settings.connectionRoute, rows: left } });
    await page.locator('[data-connection="openclaw"]').click();
    await save(page).click();
    await expect(page.locator("#settingsStatus")).toHaveText("Source saved.");
    const asks = await page.evaluate(() => window.__CALLS__.filter((c) => c.command === "settings_view").map((c) => c.args));
    expect(asks.at(-1), "Rust chooses the list again").toEqual({ route: { source: "setup" } });
    if (!finished) {
      await expect(page.locator(".source-page")).toBeVisible();
      return;
    }
    await expect(page.locator(".connection-heading h2")).toHaveText(heading);
    await expect(page.locator(".connection-heading h2")).toBeFocused();
    expect(await page.locator(".connection-row").evaluateAll((rows) => rows.map((r) => r.dataset.connection))).toEqual(left);
  });
}

test("no added source opens the steps", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, (view) => {
    withAnthropic(view);
    withCopilotRow(view);
    nothingToType(view);
  });
  for (const row of settings.connections.rows) {
    await goToPage(page, "sources");
    await openConnection(page, row.id);
    await expect(page.locator("#settingsBody h2").first()).toHaveText(row.title);
    await expect(page.locator(".walk")).toHaveCount(0);
  }
});

// MARK: what a page shows

test("a page reads back its choices and says a key is stored", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "anthropic", withAnthropic);
  const entry = catalogEntry(settings, "anthropic");
  for (const [id, on] of [["api", true], ["subscription", true], ["local", false]]) {
    await expect(pick(page, id).locator("input")).toBeChecked({ checked: on });
  }
  await expect(page.locator(".walk-stored")).toHaveText(partOf(entry, "api").secret.storedLabel);
  await expect(secret(page)).toHaveValue("");
  await expect(part(page, "subscription").locator(".walk-status")).toHaveText(partOf(entry, "subscription").status);
  await expect(page.locator(".walk-tile"), "it already has a tile").toHaveCount(0);
});

test("a page shows what is saved and never a key", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, (view) => {
    withProvider({ kind: "neon", id: "orgId" }, "org-saved")(view);
    withProvider({ kind: "vercel", id: "teamId" }, "team_saved")(view);
  });
  for (const kind of ["neon", "vercel", "azure", "sentry"]) {
    await openConnection(page, kind);
    const { parts } = catalogEntry(settings, kind).walk;
    for (const input of parts.flatMap((p) => p.inputs)) {
      await expect(page.locator(`#walk-${input.id}`)).toHaveValue(String(input.value));
    }
    await expect(secret(page)).toHaveCount(parts.some((p) => p.secret) ? 1 : 0);
    if (await secret(page).count()) await expect(secret(page)).toHaveValue("");
  }
});

test("ticking Plan limits says what it reads before Save", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "anthropic", (view) => {
    withAnthropic(view);
    partOf(catalogEntry(view, "anthropic"), "subscription").on = false;
  });
  const { need } = partOf(catalogEntry(settings, "anthropic"), "subscription");
  await expect(page.locator(".source-page")).not.toContainText(need);
  await pick(page, "subscription").locator("input").check();
  await expect(part(page, "subscription").locator(".walk-need")).toHaveText(need);
});

test("turning off a part names no tile another part still feeds", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "sentry");
  await pick(page, "usage").locator("input").uncheck();
  await save(page).click();
  await expect(ask(page)).toBeVisible();
  await expect(ask(page).locator(".walk-remove-tile")).toHaveCount(0);
  await askYes(page).click();
  const [{ args }] = await saves(page);
  expect(args.parts).toEqual(["crons"]);
  expect(args).not.toHaveProperty("removeTiles");
});

test("a part that was already off is not turned off", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "sentry", (view) => { partOf(catalogEntry(view, "sentry"), "crons").on = false; });
  await save(page).click();
  await expect(ask(page), "nothing to ask").toHaveCount(0);
  const [{ args }] = await saves(page);
  expect(args.parts).toEqual(["usage"]);
  expect(args, "its tile is not this save's to remove").not.toHaveProperty("removeTiles");
});

test("a stored token with both parts off can still be removed", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "sentry", (view) => {
    for (const p of catalogEntry(view, "sentry").walk.parts) p.on = false;
  });
  await expect(secret(page)).toHaveCount(0);
  await remove(page).click();
  await askYes(page).click();
  expect((await saves(page))[0].args).toMatchObject({
    kind: "sentry", parts: [], removeTiles: [catalogEntry(settings, "sentry").walk.removeTiles[0].id],
  });
});

test("an account nothing depends on is removed with the plain sentence", async ({ page, baseURL }) => {
  const view = await fixture(baseURL, "sample-settings.json");
  const { spare } = accountsOf(view);
  await openSource(page, baseURL, `account:${spare.id}`);
  await remove(page).click();
  await expect(ask(page)).toContainText(view.connections.walkLabels.removeHelp);
  await askYes(page).click();
  expect((await saves(page))[0].args).toMatchObject({ kind: "account", row: spare.id, parts: [] });
});

test("one account's typed draft is never on another's page", async ({ page, baseURL }) => {
  const { settings, name } = await openAccount(page, baseURL);
  const { spare } = accountsOf(settings);
  await name.fill("renamed");
  await secret(page).fill("ghp_typed");
  await page.locator(`.nav-item[data-page="source:account:${spare.id}"]`).click();
  await page.locator("#settingsConfirm .discard").click();
  await expect(name).toHaveValue(spare.label);
  await expect(secret(page)).toHaveValue("");
  await secret(page).fill("ghp_spare");
  await save(page).click();
  expect((await saves(page)).map((call) => call.args)).toEqual([
    { kind: "account", row: spare.id, parts: ["token", "orgs"], secret: "ghp_spare", inputs: { name: spare.label }, addTile: false },
  ]);
});

test("a replacement OpenClaw token needs no confirmation of a new address", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "openclaw", withOpenClawToken(true));
  await page.locator("#walk-gatewayUrl").fill("wss://new.example");
  await expect(save(page)).toBeDisabled();
  await secret(page).fill("new-token");
  await expect(page.locator("[data-walk-reuse]")).toHaveCount(0);
  await save(page).click();
  const [{ args }] = await saves(page);
  expect(args).toMatchObject({ secret: "new-token", inputs: { gatewayUrl: "wss://new.example" } });
  expect(args).not.toHaveProperty("reuseUrl");
});

test("Check calls the command once, shows Rust's checking label, and paints Rust's lines", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "copilot", copilotCheckable);
  const labels = settings.connections.walkLabels, check = page.locator(".walk-check-button");
  await page.evaluate(() => { window.__CHECK__ = () => new Promise((done) => { window.__CHECK_RELEASE__ = done; }); });
  await expect(check).toHaveText(labels.checkLabel);
  await expect(page.locator(".walk-check-help")).toHaveText(labels.checkHelp);
  await page.locator("#walk-username").fill("typed-user");
  await secret(page).fill("github_pat_typed");
  await check.click();
  await expect(check).toHaveText(labels.checkingLabel);
  await expect(check).toBeDisabled();
  await page.evaluate((answer) => window.__CHECK_RELEASE__(answer), checkAnswer(settings));
  await expect(page.locator('[data-check="billed"]')).toHaveText(`Billed to you: ${CHECK_REFUSED}`);
  await expect(page.locator('[data-check="billed"]')).toHaveClass(/walk-problem/);
  await expect(page.locator('[data-check="personal"]')).toHaveText("Personal: Read OK just now Read on its own schedule.");
  await expect(page.locator(".walk-check-summary")).toHaveText("Checked just now.");
  await expect(check, "the button is back").toHaveText(labels.checkLabel);
  await expect(pick(page, "billed").locator(".walk-pick-lastread")).toHaveText(CHECK_REFUSED);
  // It reads what is saved, and leaves what is typed.
  await expect(page.locator("#walk-username")).toHaveValue("typed-user");
  await expect(secret(page)).toHaveValue("github_pat_typed");
  expect(await calls(page, "settings_check_source")).toEqual([{ command: "settings_check_source", args: { kind: "copilot" } }]);
  expect(await writesOf(page), "a Check writes nothing").toEqual(["settings_check_source"]);
});

// MARK: from the reviews

test("a refused Check is painted as a problem", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "copilot", copilotCheckable);
  await page.evaluate((answer) => { window.__CHECK__ = () => answer; }, checkAnswer(settings));
  await page.locator(".walk-check-button").click();
  const color = (id) => page.locator(`[data-check="${id}"]`).evaluate((el) => getComputedStyle(el).color);
  const amber = await page.evaluate(() => {
    const probe = document.body.appendChild(document.createElement("i"));
    probe.className = "walk-pick-lastread walk-problem";
    const { color: painted } = getComputedStyle(probe);
    probe.remove();
    return painted;
  });
  await expect(page.locator('[data-check="billed"]')).toHaveClass(/walk-problem/);
  expect(await color("billed")).toBe(amber);
  expect(await color("personal")).not.toBe(amber);
});

test("a saved token reads the account's repos again", async ({ page, baseURL }) => {
  await openAccount(page, baseURL);
  await expect.poll(async () => (await calls(page, "settings_discover_repos")).length).toBe(1);
  await save(page).click();
  await expect.poll(async () => (await saves(page)).length).toBe(1);
  expect(await calls(page, "settings_discover_repos"), "the token did not change").toHaveLength(1);
  await secret(page).fill("ghp_new");
  await save(page).click();
  await expect.poll(async () => (await calls(page, "settings_discover_repos")).length).toBe(2);
});

test("a machine's late answer leaves the token typed for another alone", async ({ page, baseURL }) => {
  const { settings, token, hostSave } = await openHost(page, baseURL);
  await page.evaluate(() => {
    const { invoke } = window.__TAURI__.core;
    window.__TAURI__.core.invoke = async (command, args) => {
      if (command === "settings_save_host") await new Promise((done) => { window.__RELEASE_HOST__ = done; });
      return invoke(command, args);
    };
  });
  await page.locator(".host-replace-token").click();
  await token.fill("first-token");
  await hostSave.click();
  await page.locator(`.nav-item[data-page="source:host:${settings.hosts.rows[1].id}"]`).click();
  await page.locator(".host-replace-token").click();
  await token.fill("second-token");
  await page.evaluate(() => window.__RELEASE_HOST__());
  await expect.poll(async () => (await calls(page, "settings_save_host")).length).toBe(1);
  await expect(page.locator("#settingsStatus")).not.toHaveText("");
  await expect(token).toBeVisible();
  await expect(token).toHaveValue("second-token");
});

test("a discarded machine token does not outlive Settings", async ({ page, baseURL }) => {
  const { token } = await openHost(page, baseURL);
  await page.locator(".host-replace-token").click();
  await token.fill("typed-token");
  await page.locator("#settingsClose").click();
  await page.locator("#settingsConfirm .discard").click();
  await expect(page.locator("#settings")).toBeHidden();
  expect(await page.evaluate(() => window.__SOLADOR_SETTINGS_TEST__.holdsHostToken())).toBe(false);
});

test("an organization being typed survives the question and a refused Save", async ({ page, baseURL }) => {
  const { name, org } = await openAccount(page, baseURL);
  await org.fill("typed-org");
  await remove(page).click();
  await expect(ask(page)).toBeVisible();
  await expect(org).toHaveValue("typed-org");
  await page.locator(".source-ask-no").click();
  await expect(org).toHaveValue("typed-org");
  await name.fill("");
  await save(page).click();
  await expect(problems(page)).toHaveCount(1);
  await expect(org).toHaveValue("typed-org");
});

// MARK: Escape, a late answer, and what a save keeps

test("Escape on the turn-off question answers no, and Escape again leaves", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "sentry");
  await pick(page, "crons").locator("input").uncheck();
  await save(page).click();
  await expect(askNo(page)).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(ask(page)).toHaveCount(0);
  await expect(page.locator("#settings")).toBeVisible();
  await expect(save(page)).toBeFocused();
  await expect(pick(page, "crons").locator("input"), "the draft is kept").not.toBeChecked();
  expect(await writesOf(page)).toEqual([]);
  // With no question up it is Settings' again, which asks about the draft, and
  // its own question is the one the next press answers.
  await page.keyboard.press("Escape");
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("#settingsConfirm")).toBeHidden();
  await expect(page.locator("#settings")).toBeVisible();
});

test("Escape on the Remove question answers no", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "sentry");
  await remove(page).click();
  await page.keyboard.press("Escape");
  await expect(ask(page)).toHaveCount(0);
  await expect(remove(page)).toBeFocused();
  await expect(page.locator("#settings")).toBeVisible();
});

/** Saves Sentry's page with a new slug, leaves while the save is held, and
 *  comes back to it. Rust's answer will carry `kept`. */
async function reopenDuringSave(page, baseURL, kept = "acme-two") {
  const settings = await openSource(page, baseURL, "sentry");
  const next = structuredClone(settings);
  for (const p of catalogEntry(next, "sentry").walk.parts) {
    for (const input of p.inputs) if (input.id === "orgSlug") input.value = kept;
  }
  await answerSave(page, { status: "Source saved.", settings: next, saved: true });
  await holdSave(page);
  await page.locator("#walk-orgSlug").fill("acme-two");
  await save(page).click();
  await goToPage(page, "about");
  await page.locator("#settingsConfirm .discard").click();
  await goToPage(page, "source:sentry");
  await expect(page.locator("#walk-orgSlug")).toHaveValue("sample-org");
}

test("a page reopened while its save runs shows what was saved once it lands", async ({ page, baseURL }) => {
  await reopenDuringSave(page, baseURL);
  await release(page);
  await expect(page.locator("#walk-orgSlug")).toHaveValue("acme-two");
  // Saved, so there is nothing to lose by leaving.
  await goToPage(page, "about");
  await expect(page.locator("#settingsConfirm")).toBeHidden();
});

for (const [what, type, check] of [
  ["a field", (page) => page.locator("#walk-orgSlug").fill("typed-since"),
    (page) => expect(page.locator("#walk-orgSlug")).toHaveValue("typed-since")],
  ["a token", (page) => secret(page).fill("sntrys_since"),
    (page) => expect(secret(page)).toHaveValue("sntrys_since")],
  ["a tick", (page) => pick(page, "crons").locator("input").uncheck(),
    (page) => expect(pick(page, "crons").locator("input")).not.toBeChecked()],
]) {
  test(`a save landing on a reopened page leaves ${what} changed since alone`, async ({ page, baseURL }) => {
    await reopenDuringSave(page, baseURL);
    await type(page);
    await release(page);
    await expect(page.locator("#settingsStatus")).toHaveText("Source saved.");
    await check(page);
  });
}

test("a save landing under a Remove question refreshes the page and keeps the question", async ({ page, baseURL }) => {
  await reopenDuringSave(page, baseURL);
  await remove(page).click();
  await release(page);
  await expect(page.locator("#settingsStatus")).toHaveText("Source saved.");
  await expect(page.locator("#walk-orgSlug")).toHaveValue("acme-two");
  await expect(ask(page)).toBeVisible();
  await expect(askNo(page)).toBeFocused();
  await askNo(page).click();
  await expect(page.locator("#walk-orgSlug")).toHaveValue("acme-two");
});

test("Escape while a question's save is running asks about leaving", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "sentry");
  await holdSave(page);
  await pick(page, "crons").locator("input").uncheck();
  await save(page).click();
  await askYes(page).click();
  await page.keyboard.press("Escape");
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await expect(page.locator("#settings")).toBeVisible();
  await release(page);
  await expect(page.locator("#settingsStatus")).toHaveText("Source saved.");
  await expect(page.locator("#settingsConfirm"), "saved, so nothing left to lose").toBeHidden();
  expect(await saves(page)).toHaveLength(1);
});

test("a late organization refusal stays on its own account's page", async ({ page, baseURL }) => {
  const view = await fixture(baseURL, "sample-settings.json");
  const { spare } = accountsOf(view);
  const { settings, account, org } = await openAccount(page, baseURL);
  const reason = "Skipped — personal already watches globex.";
  await page.evaluate((answer) => {
    const { invoke } = window.__TAURI__.core;
    window.__TAURI__.core.invoke = async (command, args) => {
      if (command !== "settings_set_account_org") return invoke(command, args);
      await new Promise((done) => { window.__RELEASE_ORG__ = done; });
      return answer;
    };
  }, { status: reason, settings, saved: false });
  await org.fill("globex");
  await page.locator(".org-add").click();
  await goToPage(page, `source:account:${spare.id}`);
  // The other account's page may still be asking about what was typed.
  if (await page.locator("#settingsConfirm").isVisible()) await page.locator("#settingsConfirm .discard").click();
  await expect(page.locator(`[data-account="${spare.id}"]`)).toBeVisible();
  await page.locator("#walk-name").focus();
  await page.evaluate(() => window.__RELEASE_ORG__());
  await expect(page.locator("#settingsStatus")).toHaveText(reason);
  await expect(page.locator(".field:has(#account-org) .walk-problem")).toHaveCount(0);
  await expect(page.locator("#walk-name")).toBeFocused();
});

test("Escape while the list covers a page's question closes Settings", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 700, height: 800 });
  await openSource(page, baseURL, "sentry");
  await remove(page).click();
  await page.locator("#settingsBack").click();
  await page.keyboard.press("Escape");
  await expect(page.locator("#settings")).toBeHidden();
});

test("Plan limits stays off when another field of the same source is saved", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "anthropic", (view) => {
    withAnthropic(view);
    partOf(catalogEntry(view, "anthropic"), "subscription").on = false;
  });
  await secret(page).fill("sk-ant-admin-x");
  await save(page).click();
  await expect(ask(page), "nothing was on to turn off").toHaveCount(0);
  const [{ args }] = await saves(page);
  expect(args.secret).toBe("sk-ant-admin-x");
  expect(args.parts).not.toContain("subscription");
  expect(args).not.toHaveProperty("addTilesFor");
});

test("Forget the saved token drops a typed one and needs no confirmation of a new address", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "openclaw", withOpenClawToken(true));
  const forget = page.locator("[data-walk-forget]");
  await secret(page).fill("typed-token");
  await forget.check();
  await expect(secret(page)).toHaveValue("");
  await forget.uncheck();
  await expect(secret(page), "dropped, not hidden").toHaveValue("");
  await page.locator("#walk-gatewayUrl").fill("wss://new.example");
  await expect(page.locator("[data-walk-reuse]")).toBeVisible();
  await forget.check();
  await expect(page.locator("[data-walk-reuse]")).toHaveCount(0);
  await expect(save(page)).toBeEnabled();
  await save(page).click();
  const [{ args }] = await saves(page);
  expect(args).toMatchObject({ secret: null, forgetKey: true, inputs: { gatewayUrl: "wss://new.example" } });
  expect(args).not.toHaveProperty("reuseUrl");
});

test("leaving asks when forgetting the token is the only change", async ({ page, baseURL }) => {
  await openSource(page, baseURL, "openclaw", withOpenClawToken(true));
  await page.locator("[data-walk-forget]").check();
  await goToPage(page, "about");
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await expect(page.locator(".source-page")).toBeVisible();
});

test("a trusted certificate is still sent after a refused machine save", async ({ page, baseURL }) => {
  const { hostSave } = await openHost(page, baseURL);
  const fingerprint = Array(32).fill("4A").join(":");
  await page.evaluate((fingerprint) => {
    const { invoke } = window.__TAURI__.core;
    window.__TAURI__.core.invoke = async (command, args) => command === "settings_probe_host_certificate"
      ? { address: args.address, port: Number(args.port), status: "tls", fingerprint, message: "A certificate." }
      : invoke(command, args);
    window.__HOST_REFUSAL__ = "Skipped — a machine with that name already exists.";
  }, fingerprint);
  await page.locator(".pair-check").click();
  await page.locator(".pair-trust").click();
  await hostSave.click();
  await expect(page.locator(".host-details .walk-problem")).toBeVisible();
  await expect(page.locator(".pair-trusted")).toBeVisible();
  await page.evaluate(() => { window.__HOST_REFUSAL__ = null; });
  await hostSave.click();
  const sent = (await calls(page, "settings_save_host")).map((call) => call.args.tlsFingerprint);
  expect(sent).toEqual([fingerprint, fingerprint]);
});

test("a saved page shows what Rust kept, not what was typed", async ({ page, baseURL }) => {
  const settings = await openSource(page, baseURL, "sentry");
  const next = structuredClone(settings);
  for (const p of catalogEntry(next, "sentry").walk.parts) {
    for (const input of p.inputs) if (input.id === "orgSlug") input.value = "acme-two";
  }
  partOf(catalogEntry(next, "sentry"), "crons").on = false;
  await answerSave(page, { status: "Source saved.", settings: next, saved: true });
  await page.locator("#walk-orgSlug").fill("  Acme-Two  ");
  await save(page).click();
  await expect(page.locator("#walk-orgSlug")).toHaveValue("acme-two");
  await expect(pick(page, "crons").locator("input")).not.toBeChecked();
  await goToPage(page, "about");
  await expect(page.locator("#settingsConfirm")).toBeHidden();
});

test("Finish returns to the setup list the steps were opened from", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { rows: needing, heading } = settings.connectionRoute;
  await page.evaluate(() => window.__SOLADOR_SETTINGS_TEST__.open({ source: "setup" }));
  await expect(page.locator(".connection-row")).toHaveCount(needing.length);
  await page.locator(".connection-add").click();
  await page.locator('.connection-option[data-setting="add:openai"]').click();
  await page.evaluate((view) => { window.__SETTINGS_VIEW__ = () => view; }, settings);
  await finishOpenai(page, settings);
  await expect(page.locator(".connection-heading h2")).toHaveText(heading);
  await expect(page.locator(".connection-heading h2")).toBeFocused();
  await expect(page.locator(".source-page, .walk")).toHaveCount(0);
});
