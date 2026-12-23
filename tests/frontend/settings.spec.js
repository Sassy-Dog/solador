import { test, expect } from "@playwright/test";
import { stubTileIpc, openTileFull, SOURCE_READS, boxes } from "./tile-full.js";

// Same CSP guard as layout.spec.js: the page is served under the app's real
// policy (csp_server.py), and a blocked style or script surfaces as a console
// error rather than a thrown exception. The Settings surface builds its whole
// DOM at runtime, which is exactly the shape of code that reaches for an
// inline `style=""` and silently loses it under `style-src 'self'`.
test.beforeEach(async ({ page }) => {
  page.cspErrors = [];
  page.on("console", (msg) => {
    if (msg.type() === "error" && /content security policy|refused to (apply|load)/i.test(msg.text())) {
      page.cspErrors.push(msg.text());
    }
  });
});

test.afterEach(async ({ page }) => {
  expect(page.cspErrors, "no CSP violations while the page ran").toEqual([]);
});

const fixture = async (baseURL, name) => (await fetch(`${baseURL}/${name}`)).json();

// The overview's toolbar button: the only way into Settings (#647).
const SETTINGS_BUTTON = '.db-chrome [data-action="settings"]';

const TEST_RESULT = "✓ ubu-01 · agent v0.4.0";

/**
 * Stubs the whole IPC surface with the Rust-dumped payloads (there is no real
 * Tauri IPC in a browser context), and records every call so a test can assert
 * *which* command a control invoked and with what — the part a screenshot
 * can't check.
 *
 * Every mutation answers in the one shape the commands really use
 * (`{status, settings}`), so the frontend's "re-render from what was
 * persisted" contract is exercised rather than mocked away.
 */
async function stubIpc(page, cockpit, settings, probe, updates, discover, search) {
  // Discovery and search answer from Node, so a test can delay one reply or
  // shape it from the arguments. `exposeFunction` rather than a stringified
  // callback: the page runs under the app's CSP, which refuses eval.
  // A binding registers once per page, and some tests stub twice; each call
  // swaps the callbacks behind it instead.
  if (!page.repoStubs) {
    page.repoStubs = {};
    await page.exposeFunction("__discoverRepos__", (args) => page.repoStubs.discover(args));
    await page.exposeFunction("__searchRepos__", (args) => page.repoStubs.search(args));
  }
  page.repoStubs.discover = typeof discover === "function" ? discover : defaultDiscovery(settings, discover);
  page.repoStubs.search = search || searchOver(settings);
  await page.addInitScript(
    ({ cockpit, settings, testResult, probe, updates, discover }) => {
      window.__CALLS__ = [];
      window.__TAURI__ = {
        core: {
          invoke: async (command, args) => {
            window.__CALLS__.push({ command, args });
            if (command === "cockpit") return cockpit;
            // The overview the page boots on, and the button that opens Settings.
            if (command === "dashboard_view") return (await fetch("/sample-dashboard.json")).json();
            if (command === "settings_view") return window.__SETTINGS_VIEW__ ? window.__SETTINGS_VIEW__(args) : settings;
            if (command === "settings_test_host") return { id: args.id, result: testResult };
            // A Check answers when the test says so, so the label shown while
            // it is pending can be read.
            if (command === "settings_check_source") return window.__CHECK__(args);
            // The probe answers in its own shape, not `{status, settings}`: a
            // finding is not a mutation, and the tab renders it without one.
            if (command === "settings_probe_status_vendor") return probe;
            // A whole source at once, and the one answer that says whether it
            // was applied. A test that wants a refusal sets this.
            if (command === "settings_save_source") {
              if (window.__SAVE_SOURCE_THROWS__) throw new Error("IPC unavailable");
              return window.__SAVE_SOURCE__ || { status: `${args.kind === "anthropic" ? "Anthropic" : "Source"} saved.`, settings, saved: true };
            }
            // The discovery probe likewise — ephemeral, never persisted —
            // and the search over what it found.
            if (command === "settings_discover_repos") return window.__discoverRepos__(args);
            if (command === "settings_search_repos") return window.__searchRepos__(args);
            // The three updater commands answer in the About page's own
            // `about.updates` shape — not `{status, settings}` — because an
            // update check is not a settings mutation and nothing is
            // persisted. A test that wants a different state passes one.
            if (command.startsWith("update_")) return window.__UPDATES__ || updates;
            // Answers as Rust would after the save: the box and the readout
            // flipped together, so a spec can follow the pill in and out
            // through Settings' own re-render, without a reload.
            if (command === "settings_set_show_window_size") {
              const next = structuredClone(settings);
              next.general.windowSize.value = args.enabled;
              next.general.windowSize.readout = args.enabled ? { label: "Window size" } : null;
              return { status: "Saved.", settings: next };
            }
            // A test can queue the next repo mutation's answer (#862).
            if (command.startsWith("settings_set_repo_") || command === "settings_remove_repo" ||
                command === "settings_set_account_org" || command === "settings_set_repos_account") {
              if (window.__ANSWER__) {
                const answer = window.__ANSWER__;
                window.__ANSWER__ = null;
                return answer;
              }
            }
            // Answers as Rust would after a workflows save (#862): the repo
            // carries the list as `parse_workflows` / `workflows_text` leave
            // it (split on comma or newline, trim, drop empties, join with
            // ", "), in the rows, the owner groups and the unattributed list.
            if (command === "settings_set_repo_workflows") {
              const next = structuredClone(settings);
              const text = args.workflows.split(/[,\n]/).map((p) => p.trim()).filter(Boolean).join(", ");
              const repos = [
                ...next.accounts.rows.flatMap((a) => [...a.repos, ...a.repoGroups.flatMap((g) => g.repos)]),
                ...next.accounts.unattributed,
              ];
              for (const repo of repos) if (repo.slug === args.slug) repo.workflows = text;
              return { status: "Saved.", settings: next };
            }
            // Add Host and Save changes answer with the save's sentence and the
            // probe's line (#856); a test can set the whole status.
            if ((command === "settings_add_host" || command === "settings_save_host") && window.__HOST_STATUS__) {
              return { status: window.__HOST_STATUS__, settings };
            }
            return { status: "Saved.", settings };
          },
        },
      };
    },
    {
      cockpit,
      settings,
      testResult: TEST_RESULT,
      probe: probe || null,
      updates: updates || settings.about.updates,
    }
  );
}

/** What a token at a large organization's scale reads: 900 made-up services, five
 *  `claims-*` repos, one archived, plus the fixture's own tracked repos.
 *  Names are invented; no real organization's repos belong in this repo. */
const GRANTED = [
  ...Array.from({ length: 900 }, (_, i) => `acme/svc-${String(i + 1).padStart(3, "0")}`),
  "acme/claims-api", "acme/claims-batch", "acme/claims-docs", "acme/claims-etl", "acme/claims-web",
  "acme/legacy-vault", "acme/gadget", "acme/widget",
];
const ARCHIVED = new Set(["acme/legacy-vault"]);
/** Watched by the fixture's other account, so its row names that account. */
const FOREIGN = { "acme/claims-web": "personal" };
const untrackPrompt = (slug) => `Stop tracking ${slug}? Its watched workflows (release.yml) are forgotten.`;

/** The summary `settings_discover_repos` answers with, for whichever account
 *  asked. A test passes its own object (a failure's `reason`, orgs) instead. */
const defaultDiscovery = (settings, given) => async (args) =>
  given || {
    id: args.id,
    total: GRANTED.length,
    totalLabel: `This token can read ${GRANTED.length} repos`,
    truncatedNote: null,
    orgs: [],
    reason: null,
  };

/** A stand-in for Rust's `search_answer` at this scale: substring matches,
 *  this account's tracked first, at most 50, with the count, the overflow and
 *  Add by name. Matching itself is tested in Rust; this only has to answer. */
const searchOver = (settings) => async ({ id, query }) => {
  const account = settings.accounts.rows.find((row) => row.id === id);
  const mine = new Set((account?.repos || []).map((repo) => repo.slug.toLowerCase()));
  const q = query.trim().toLowerCase();
  if (!q) return { id, query, results: [], countLabel: null, moreLabel: null, addByName: null };
  const rows = GRANTED.filter((slug) => slug.toLowerCase().includes(q))
    .map((slug) => {
      const start = slug.toLowerCase().indexOf(q);
      const tracked = mine.has(slug.toLowerCase());
      return {
        slug, tracked, trackedBy: FOREIGN[slug] || null, granted: true, archived: ARCHIVED.has(slug),
        untrackPrompt: tracked ? untrackPrompt(slug) : null, matchStart: start, matchEnd: start + q.length,
      };
    })
    .sort((a, b) => (a.tracked === b.tracked ? a.slug.localeCompare(b.slug) : a.tracked ? -1 : 1));
  const listed = GRANTED.some((slug) => slug.toLowerCase() === q);
  const slug = query.trim();
  return {
    id, query,
    results: rows.slice(0, 50),
    countLabel: `${rows.length} of ${GRANTED.length} match`,
    moreLabel: rows.length > 50 ? `${rows.length - 50} more match — keep typing` : null,
    addByName: q.includes("/") && !listed && !mine.has(q) ? { label: `Add ${slug} by name`, slug } : null,
  };
};

const calls = (page, command) =>
  page.evaluate((c) => window.__CALLS__.filter((call) => call.command === c), command);

/** Loads the app with the IPC stub installed and opens Settings. */
async function openSettings(page, baseURL, probe, updates, discover, edit, search) {
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  const settings = await fixture(baseURL, "sample-settings.json");
  edit?.(settings);
  await stubIpc(page, cockpit, settings, probe, updates, discover, search);
  await page.goto("/index.html");
  await expect(page.locator(SETTINGS_BUTTON)).toBeVisible();
  await page.locator(SETTINGS_BUTTON).click();
  await expect(page.locator("#settings")).toBeVisible();
  return settings;
}

/** Opens a page from the settings list. In a narrow window the list and the page
 *  take turns, so the way to the list is Back. */
async function goToPage(page, id) {
  const back = page.locator("#settingsBack");
  if (await back.isVisible()) await back.click();
  await page.locator(`.nav-item[data-page="${id}"]`).click();
}

/** One entry of the settings list in the payload, by its page. */
const navGroup = (settings, id) => settings.nav.groups.find((g) => g.id === id);
const navItem = (settings, id) => settings.nav.groups
  .flatMap((g) => [...g.items, ...g.sections.flatMap((section) => section.items)])
  .find((item) => item.page === id);

async function openConnection(page, id) {
  await goToPage(page, "sources");
  await page.locator(`[data-connection="${id}"]`).click();
}

/** An account's card: a saved account's row opens it directly. */
async function openAccountCard(page, id) {
  await openConnection(page, `account:${id}`);
}

/** An account's steps: its row opens the card, and the card's button leads to them. */
async function openAccountSteps(page, id) {
  await openAccountCard(page, id);
  await page.locator(".edit-account").click();
}

async function addConnection(page, kind) {
  await goToPage(page, "add-source");
  await page.locator(`.connection-catalog [data-kind="${kind}"]`).click();
}

// Exercise the visible route into the editor, including catalog-only providers.
const tab = (page, id) => ({ click: async () => {
  if (["sources", "refresh", "window", "privacy", "about"].includes(id)) {
    await goToPage(page, `${id}`);
    return;
  }
  if (id === "services") { await addConnection(page, "vendor"); return; }
  const kind = { accounts: "account", hosts: "host", usage: "sentry" }[id] || id;
  await goToPage(page, "sources");
  const row = page.locator(`.connection-row[data-kind="${kind}"]`).first();
  if (await row.count()) {
    await row.click();
    // An account's row opens its card.
  } else await addConnection(page, kind);
} });

test("Sources is the landing page and each saved source has one editor", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await expect(page.locator('#settingsTabs [data-page="sources"]')).toHaveAttribute("aria-current", "page");
  await expect(page.locator(".connection-row")).toHaveCount(settings.connections.rows.length);
  for (const entry of settings.connections.rows) {
    const row = page.locator(`.connection-row[data-connection="${entry.id}"]`);
    await expect(row.locator(".connection-title")).toHaveText(entry.title);
    await expect(row.locator(".connection-feeds")).toHaveText(entry.feeds);
    await expect(row.locator(".connection-state")).toHaveText(entry.status.text);
  }
  await tab(page, "sentry").click();
  await expect(page.locator(".walk")).toBeVisible();
  await expect(page.locator(".walk-pick")).toHaveCount(2);
  await expect(page.locator("#neon-org-id")).toHaveCount(0);
  await expect(page.locator("#walk-secret")).toHaveCount(0);
  expect(await writesOf(page)).toEqual([]);
});

const navPages = (page) => page.locator("#settingsTabs .nav-item").evaluateAll((els) => els.map((el) => el.dataset.page));
const currentPage = (page) => page.locator('#settingsTabs .nav-item[aria-current="page"]');

test("the settings list is Rust's, group by group", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  for (const group of settings.nav.groups) {
    const box = page.locator(`#settingsTabs .nav-group[data-group="${group.id}"]`);
    await expect(box.locator("> h2")).toHaveText(group.heading);
    await expect(box.locator(".nav-section > h3")).toHaveText(group.sections.map((s) => s.heading));
    const items = [...group.items, ...group.sections.flatMap((s) => s.items)];
    await expect(box.locator(".nav-title")).toHaveText(items.map((i) => i.title));
  }
});

test("the settings list stays while a source is open, and marks it", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const all = await navPages(page);
  const row = settings.connections.rows.find((r) => r.kind === "host");
  await goToPage(page, `source:${row.id}`);
  await expect(page.locator(".host-details")).toBeVisible();
  expect(await navPages(page)).toEqual(all);
  await expect(currentPage(page)).toHaveCount(1);
  await expect(currentPage(page)).toHaveAttribute("data-page", `source:${row.id}`);
});

test("a source opened from All sources is marked in the list", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const row = settings.connections.rows.find((r) => r.kind === "account");
  await page.locator(`.connection-row[data-connection="${row.id}"]`).click();
  await expect(page.locator(`.group[data-account="${row.entityId}"]`)).toBeVisible();
  await expect(currentPage(page)).toHaveAttribute("data-page", `source:${row.id}`);
});

test("going from one source to another asks before it drops typed changes", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const [a, b] = settings.connections.rows.filter((r) => r.kind === "host");
  await goToPage(page, `source:${a.id}`);
  await page.locator(".host-details input").first().fill("renamed");
  await goToPage(page, `source:${b.id}`);
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await expect(currentPage(page)).toHaveAttribute("data-page", `source:${a.id}`);
  await page.locator("#settingsConfirm .discard").click();
  await expect(currentPage(page)).toHaveAttribute("data-page", `source:${b.id}`);
});

/** Makes the next answer to any `{status, settings}` command carry `next`. */
const answerWith = (page, next) => page.evaluate((settings) => {
  const { invoke } = window.__TAURI__.core;
  window.__TAURI__.core.invoke = async (command, args) => {
    const answer = await invoke(command, args);
    return answer && "settings" in answer ? { ...answer, saved: true, settings } : answer;
  };
}, next);

test("removing the open source lands on All sources", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const row = settings.connections.rows.find((r) => r.kind === "host");
  await goToPage(page, `source:${row.id}`);
  const next = structuredClone(settings);
  next.connections.rows = next.connections.rows.filter((r) => r.id !== row.id);
  for (const g of next.connections.groups) g.rows = g.rows.filter((id) => id !== row.id);
  for (const g of next.nav.groups) for (const s of g.sections) s.items = s.items.filter((i) => i.page !== `source:${row.id}`);
  await answerWith(page, next);
  await page.locator(".host-details .remove-ask").click();
  await page.locator(".host-details .remove-proceed").click();
  await expect(currentPage(page)).toHaveAttribute("data-page", "sources");
  await expect(page.locator(".connection-list")).toBeVisible();
});

test("a source just added is open and marked in the list", async ({ page, baseURL }) => {
  const id = "00000000-0000-4000-8000-0000000000aa";
  const settings = await openSettings(page, baseURL);
  const next = structuredClone(settings);
  const account = next.connections.rows.find((r) => r.kind === "account");
  next.connections.rows.push({ ...structuredClone(account), id: `account:${id}`, entityId: id, identity: "fresh" });
  next.accounts.rows.push({ ...structuredClone(next.accounts.rows[0]), id });
  navGroup(next, "sources").sections[0].items.push({ page: `source:account:${id}`, title: "fresh", status: account.status });
  await addConnection(page, "account");
  await expect(currentPage(page)).toHaveAttribute("data-page", "add-source");
  await page.locator("#walk-name").fill("fresh");
  await page.locator("#walk-secret").fill("ghp_fresh");
  await page.locator(".walk-next").click();
  await page.locator(".walk-next").click();
  await answerWith(page, next);
  await page.locator(".walk-finish").click();
  await expect(currentPage(page)).toHaveAttribute("data-page", `source:account:${id}`);
  await expect(page.locator(`.group[data-account="${id}"]`)).toBeVisible();
});

test("each app page shows only its own settings", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  const here = { refresh: ".cadence-index", window: "#general-window-size, #general-bp-compact", privacy: "#general-crash-reporting", about: ".about-name" };
  for (const id of Object.keys(here)) {
    await tab(page, id).click();
    for (const [other, control] of Object.entries(here)) {
      const count = await page.locator(control).count();
      if (other === id) expect(count, `${control} on ${id}`).toBeGreaterThan(0);
      else expect(count, `${control} on ${id}`).toBe(0);
    }
  }
});

test("in a narrow window the list and the page take turns", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 700, height: 900 });
  const settings = await openSettings(page, baseURL);
  const list = page.locator("#settingsTabs"), content = page.locator(".settings-content"), back = page.locator("#settingsBack");
  await expect(list).toBeVisible();
  await expect(content).toBeHidden();
  await page.locator('.nav-item[data-page="window"]').click();
  await expect(list).toBeHidden();
  await expect(content).toBeVisible();
  await expect(page.locator("#settingsBody h2").first()).toBeFocused();
  await expect(back).toHaveText(settings.nav.backLabel);
  await back.click();
  await expect(list).toBeVisible();
  await expect(content).toBeHidden();
  await expect(page.locator('.nav-item[data-page="window"]')).toBeFocused();
  // Both panes at once, and no Back, as soon as there is room.
  await page.setViewportSize({ width: 801, height: 900 });
  await expect(list).toBeVisible();
  await expect(content).toBeVisible();
  await expect(back).toBeHidden();
});

test("a link to one page opens the page, not the list, in a narrow window", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 700, height: 900 });
  await openSettings(page, baseURL);
  await page.evaluate(() => window.__SOLADOR_SETTINGS_TEST__.open({ source: "setup" }));
  await expect(page.locator(".connection-list")).toBeVisible();
  await expect(page.locator("#settingsTabs")).toBeHidden();
});

test("the unsaved question is seen when it is asked from the list of a narrow window", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 700, height: 900 });
  const settings = await openSettings(page, baseURL);
  const host = settings.connections.rows.find((r) => r.kind === "host");
  await page.locator(`.nav-item[data-page="source:${host.id}"]`).click();
  await page.locator("#host-edit-name").fill("renamed");
  await page.locator("#settingsBack").click();
  await page.locator('.nav-item[data-page="about"]').click();
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await page.locator("#settingsConfirm .primary").click();
  await expect(page.locator("#host-edit-name")).toHaveValue("renamed");
});

/** Forty more hosts, the first with a very long name, in the rows and the list. */
const LONG_NAME = "a-host-with-a-very-long-name-".repeat(4) + "end";
function manyHosts(settings) {
  const { rows, groups } = settings.connections;
  const host = rows.find((r) => r.kind === "host");
  const group = groups.find((g) => g.rows.includes(host.id));
  const section = navGroup(settings, "sources").sections.find((s) => s.id === group.id);
  for (let n = 0; n < 40; n++) {
    const id = `host:many-${n}`, identity = n ? `host-${n}` : LONG_NAME;
    rows.push({ ...host, id, entityId: `many-${n}`, identity });
    group.rows.push(id);
    section.items.push({ page: `source:${id}`, title: identity, status: host.status });
  }
}

test("a long list scrolls by itself and keeps the app pages reachable", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1028, height: 700 });
  await openSettings(page, baseURL, undefined, undefined, undefined, manyHosts);
  const list = page.locator("#settingsTabs");
  expect(await list.evaluate((el) => el.scrollHeight - el.clientHeight)).toBeGreaterThan(100);
  await list.hover();
  await page.mouse.wheel(0, 5000);
  const about = page.locator('.nav-item[data-page="about"]');
  await expect(about).toBeInViewport();
  const scrolled = await list.evaluate((el) => el.scrollTop);
  await about.click();
  await expect(page.locator(".about-name")).toBeVisible();
  await expect(about).toBeFocused();
  expect(await list.evaluate((el) => el.scrollTop), "the list stays where it was").toBeCloseTo(scrolled, 0);
  expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
});

/** The list's marked entry is inside the list's own visible band, and on screen. */
async function expectMarkedInSight(page) {
  await expect(currentPage(page)).toBeInViewport({ ratio: 0.9 });
  expect(await currentPage(page).evaluate((el) => {
    const at = el.getBoundingClientRect(), box = el.closest("#settingsTabs").getBoundingClientRect();
    return at.top >= box.top && at.bottom <= box.bottom;
  })).toBe(true);
}

test("the list stays on screen while a long page scrolls", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1028, height: 600 });
  await openSettings(page, baseURL, undefined, undefined, undefined, manyHosts);
  await page.evaluate(() => scrollTo(0, 600));
  await expect.poll(() => page.evaluate(() => scrollY)).toBe(600);
  const [list, bar] = [await page.locator("#settingsTabs").boundingBox(), await page.locator("#settings > .topbar").boundingBox()];
  expect(list.y).toBeGreaterThanOrEqual(bar.y + bar.height - 1);
  expect(list.y + list.height).toBeLessThanOrEqual(600);
  await expect(page.locator('.nav-item[data-page="add-source"]')).toBeInViewport();
});

test("a tile's link to one host brings its entry into sight, and the gear brings back All sources", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1028, height: 700 });
  await openSettings(page, baseURL, undefined, undefined, undefined, (settings) => {
    manyHosts(settings);
    settings.connectionRoute = { ...settings.connectionRoute, rows: null, editor: { kind: "host", entityId: "many-39" } };
  });
  await page.locator("#settingsClose").click();
  await expect(page.locator("#settings")).toBeHidden();
  await page.evaluate(() => window.__SOLADOR_SETTINGS_TEST__.open({ source: "hosts", scope: "many-39" }));
  await expect(currentPage(page)).toHaveAttribute("data-page", "source:host:many-39");
  await expectMarkedInSight(page);
  await page.locator("#settingsClose").click();
  await page.locator(SETTINGS_BUTTON).click();
  await expect(currentPage(page)).toHaveAttribute("data-page", "sources");
  await expectMarkedInSight(page);
});

test("a host just added is brought into sight in a long list", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1028, height: 700 });
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, manyHosts);
  const next = structuredClone(settings);
  const host = next.connections.rows.find((r) => r.id === "host:many-39");
  next.connections.rows.push({ ...host, id: "host:fresh", entityId: "fresh", identity: "fresh" });
  navGroup(next, "sources").sections.find((g) => g.items.some((i) => i.page === "source:host:many-39"))
    .items.push({ page: "source:host:fresh", title: "fresh", status: host.status });
  await addConnection(page, "host");
  await page.locator("#host-name").fill("fresh");
  await page.locator("#host-address").fill("127.0.0.1");
  await page.locator("#host-token").fill("t");
  await answerWith(page, next);
  await page.locator("#settingsBody").getByRole("button", { name: settings.hosts.add.buttonLabel, exact: true }).click();
  await expect(currentPage(page)).toHaveAttribute("data-page", "source:host:fresh");
  await expectMarkedInSight(page);
});

for (const outcome of ["saves", "fails"]) {
  test(`a Finish that ${outcome} late leaves the page moved to, and what was typed there, alone`, async ({ page, baseURL }) => {
    const settings = await openSettings(page, baseURL);
    const host = settings.connections.rows.find((r) => r.kind === "host");
    await page.evaluate(() => {
      const { invoke } = window.__TAURI__.core;
      window.__TAURI__.core.invoke = async (command, args) => {
        if (command !== "settings_save_source") return invoke(command, args);
        const fails = await new Promise((resolve) => { window.__ANSWER_SAVE__ = resolve; });
        if (fails) throw new Error("IPC unavailable");
        return invoke(command, args);
      };
    });
    await page.locator('.nav-item[data-page="source:sentry"]').click();
    await expect(page.locator(".walk")).toBeVisible();
    while (!(await page.locator(".walk-finish").isVisible())) await next(page);
    await page.locator(".walk-finish").click();
    await page.locator(`.nav-item[data-page="source:${host.id}"]`).click();
    await page.locator("#host-edit-name").fill("renamed");
    await page.evaluate((fails) => window.__ANSWER_SAVE__(fails), outcome === "fails");
    await expect(page.locator("#settingsStatus")).not.toHaveText("");
    await expect(currentPage(page)).toHaveAttribute("data-page", `source:${host.id}`);
    await expect(page.locator("#host-edit-name")).toHaveValue("renamed");
  });
}

test("Escape asks before it drops a part ticked in a source's steps", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "openai");
  await pick(page, "api").click();
  await page.keyboard.press("Escape");
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("#settings")).toBeVisible();
  await expect(pick(page, "api").locator("input")).toBeChecked();
});

test("choosing a source with steps keeps keyboard focus on the list", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  const item = page.locator('.nav-item[data-page="source:sentry"]');
  await item.focus();
  await page.keyboard.press("Enter");
  await expect(page.locator(".walk")).toBeVisible();
  // Past the frame the steps take focus in.
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  await expect(item).toBeFocused();
});

test("in a narrow window, choosing the page already open returns to it as it was", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 700, height: 900 });
  const settings = await openSettings(page, baseURL);
  const host = settings.connections.rows.find((r) => r.kind === "host");
  await goToPage(page, `source:${host.id}`);
  await page.locator("#host-edit-name").fill("renamed");
  await goToPage(page, `source:${host.id}`);
  await expect(page.locator("#settingsConfirm")).toBeHidden();
  await expect(page.locator("#host-edit-name")).toBeVisible();
  await expect(page.locator("#host-edit-name")).toHaveValue("renamed");
});

test("choosing the source already open does not restart its steps", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await goToPage(page, "source:sentry");
  await next(page);
  const heading = await stepHeading(page).textContent();
  await goToPage(page, "source:sentry");
  await expect(stepHeading(page)).toHaveText(heading);
});

test("choosing an account from its steps goes back to its card, and All sources drops its filter", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const account = settings.accounts.rows[0];
  await openAccountSteps(page, account.id);
  await expect(page.locator(".walk")).toBeVisible();
  await goToPage(page, `source:account:${account.id}`);
  await expect(page.locator(`.group[data-account="${account.id}"]`)).toBeVisible();
  await page.evaluate(() => window.__SOLADOR_SETTINGS_TEST__.open({ source: "setup" }));
  await expect(page.locator(".all-connections")).toBeVisible();
  await goToPage(page, "sources");
  await expect(page.locator(".all-connections")).toHaveCount(0);
});

test("holding Escape leaves Settings and nothing underneath it", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await page.locator("#settingsClose").click();
  await openTileFull(page, "hosts", "overview-hosts");
  await page.locator(SETTINGS_BUTTON).click();
  await expect(page.locator("#settings")).toBeVisible();
  await page.evaluate(() => document.activeElement?.blur());
  // A second down with no up between is what a held key sends.
  await page.keyboard.down("Escape");
  await expect(page.locator("#settings")).toBeHidden();
  await page.keyboard.down("Escape");
  await page.keyboard.up("Escape");
  await expect(page.locator("#fullView")).toBeVisible();
  // A fresh press still leaves the Full view.
  await page.keyboard.press("Escape");
  await expect(page.locator("#fullView")).toBeHidden();
});

test("opening a source from All sources puts focus on its page", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const host = settings.connections.rows.find((r) => r.kind === "host");
  await page.locator(`.connection-row[data-connection="${host.id}"]`).focus();
  await page.keyboard.press("Enter");
  await expect(page.locator("#settingsBody h2").first()).toBeFocused();
});

test("opening a source's steps puts focus on the control to use first", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await page.locator('.connection-row[data-connection="sentry"]').click();
  await expect(page.locator(".walk [data-walk-focus]").first()).toBeFocused();
  // An account's card opens its steps, where the token is typed.
  await openAccountSteps(page, settings.accounts.rows[0].id);
  await expect(page.locator(".walk [data-walk-focus]").first()).toBeFocused();
});

test("a source's steps open at their heading in a short window", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1100, height: 260 });
  await openSettings(page, baseURL);
  await page.locator('.connection-row[data-connection="sentry"]').evaluate((el) => el.click());
  await expect(page.locator(".walk [data-walk-focus]").first()).toBeFocused();
  expect(await page.evaluate(() => scrollY)).toBe(0);
});

test("choosing the open page beside the list does not move it", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1100, height: 260 });
  const settings = await openSettings(page, baseURL);
  const host = settings.connections.rows.find((r) => r.kind === "host");
  await goToPage(page, `source:${host.id}`);
  await page.evaluate(() => scrollTo(0, 60));
  const place = await page.evaluate(() => scrollY);
  expect(place).toBeGreaterThan(0);
  await page.locator(`.nav-item[data-page="source:${host.id}"]`).evaluate((el) => el.click());
  expect(await page.evaluate(() => scrollY)).toBe(place);
});

test("in a narrow window, returning to the open page keeps its place", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 700, height: 200 });
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, manyHosts);
  const id = `source:${settings.connections.rows.find((r) => r.kind === "host" && settings.hosts.rows.some((h) => h.id === r.entityId)).id}`;
  await goToPage(page, id);
  await page.evaluate(() => scrollTo(0, 60));
  const place = await page.evaluate(() => scrollY);
  expect(place).toBeGreaterThan(0);
  // Not `click()`, which scrolls to the button first.
  await page.locator("#settingsBack").evaluate((el) => el.click());
  await page.evaluate(() => scrollTo(0, 400));
  await page.locator(`.nav-item[data-page="${id}"]`).evaluate((el) => el.click());
  await expect(page.locator("#host-edit-name")).toBeVisible();
  expect(await page.evaluate(() => scrollY)).toBe(place);
});

test("choosing the open page while asked about it stays, and drops the question", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const host = settings.connections.rows.find((r) => r.kind === "host");
  await openConnection(page, host.id);
  await page.locator("#host-edit-name").fill("renamed");
  await page.locator("#settingsClose").click();
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await page.locator(`.nav-item[data-page="source:${host.id}"]`).click();
  await expect(page.locator("#settingsConfirm")).toBeHidden();
  await expect(page.locator("#host-edit-name")).toHaveValue("renamed");
});

test("choosing the source backs out of removing it", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await goToPage(page, "source:sentry");
  const heading = await stepHeading(page).textContent();
  await page.locator(".walk-remove").click();
  await expect(stepHeading(page)).not.toHaveText(heading);
  await goToPage(page, "source:sentry");
  await expect(stepHeading(page)).toHaveText(heading);
});

test("holding Escape over a change asks once and keeps asking", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const host = settings.connections.rows.find((r) => r.kind === "host");
  await openConnection(page, host.id);
  await page.locator("#host-edit-name").fill("renamed");
  await page.keyboard.down("Escape");
  await page.keyboard.down("Escape");
  await page.keyboard.up("Escape");
  await expect(page.locator("#settingsConfirm")).toBeVisible();
});

test("the question stands while a ticked part is still unsaved", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "openai");
  await pick(page, "api").click();
  await page.keyboard.press("Escape");
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await pick(page, "subscription").click();
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await pick(page, "subscription").click();
  await pick(page, "api").click();
  await expect(page.locator("#settingsConfirm")).toBeHidden();
});

for (const way of ["Escape", "a press in the list"]) {
  test(`Keep editing after ${way} goes back to the field being typed in`, { tag: "@webkit" }, async ({ page, baseURL }) => {
    const settings = await openSettings(page, baseURL);
    const host = settings.connections.rows.find((r) => r.kind === "host");
    await openConnection(page, host.id);
    const field = page.locator("#host-edit-address");
    await field.fill("10.0.0.9");
    if (way === "Escape") await page.keyboard.press("Escape");
    else await page.locator('.nav-item[data-page="about"]').click();
    await page.locator("#settingsConfirm .primary").click();
    await expect(field).toBeFocused();
    await expect(field).toHaveValue("10.0.0.9");
  });
}

test("the unsaved question goes once the change is undone or saved", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const host = settings.connections.rows.find((r) => r.kind === "host");
  await openConnection(page, host.id);
  const field = page.locator("#host-edit-name"), question = page.locator("#settingsConfirm");
  const saved = await field.inputValue();
  await field.fill("renamed");
  await page.keyboard.press("Escape");
  await expect(question).toBeVisible();
  // Still a change, so the question still stands.
  await field.fill("renamed again");
  await expect(question).toBeVisible();
  await field.fill(saved);
  await expect(question).toBeHidden();
  await expect(field).toBeFocused();
  await field.fill("renamed");
  await page.keyboard.press("Escape");
  await expect(question).toBeVisible();
  // Rust answers with the name it saved.
  const next = structuredClone(settings);
  next.hosts.rows.find((r) => r.id === host.entityId).name = "renamed";
  await answerWith(page, next);
  await page.locator(".host-save").click();
  await expect(question).toBeHidden();
});

test("a long source name is cut on one line and given whole in its title", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, manyHosts);
  const item = (n) => page.locator(`.nav-item[data-page="source:host:many-${n}"]`);
  await expect(item(0)).toHaveAttribute("title", LONG_NAME);
  const [long, short] = [await item(0).boundingBox(), await item(1).boundingBox()];
  expect(long.height).toBe(short.height);
  expect(long.width).toBe(short.width);
  expect(await item(0).locator(".nav-title").evaluate((el) => el.scrollWidth > el.clientWidth)).toBe(true);
});

test("a source that needs attention says why in the list", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const needing = settings.connections.rows.filter((r) => r.status.attention);
  expect(needing.length).toBeGreaterThan(0);
  await expect(page.locator(".nav-dot")).toHaveCount(needing.length);
  for (const row of needing) {
    await expect(page.locator(`.nav-item[data-page="source:${row.id}"] .nav-dot`)).toHaveAttribute("aria-label", row.status.text);
  }
});

test("Escape leaves Settings and returns to the same scroll position", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1028, height: 480 });
  await openSettings(page, baseURL);
  await page.locator("#settingsClose").click();
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await page.evaluate(() => scrollTo(0, 400));
  await expect.poll(() => page.evaluate(() => scrollY)).toBe(400);
  // A plain press: a locator's click() scrolls the page itself first.
  const gear = await page.locator(SETTINGS_BUTTON).boundingBox();
  await page.mouse.click(gear.x + gear.width / 2, gear.y + gear.height / 2);
  await expect(page.locator("#settings")).toBeVisible();
  expect(await page.evaluate(() => scrollY), "Settings opens at its top").toBe(0);
  await page.keyboard.press("Escape");
  await expect(page.locator("#settings")).toBeHidden();
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await expect.poll(() => page.evaluate(() => Math.abs(scrollY - 400))).toBeLessThanOrEqual(1);
});

test("Escape asks before it drops typed changes, and keeps them the second time", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const host = settings.connections.rows.find((r) => r.kind === "host");
  await openConnection(page, host.id);
  await page.locator("#host-edit-name").fill("renamed");
  await page.keyboard.press("Escape");
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("#settingsConfirm")).toBeHidden();
  await expect(page.locator("#settings")).toBeVisible();
  await expect(page.locator("#host-edit-name")).toHaveValue("renamed");
});

test("Escape in the repo search clears the search and stays", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { field } = await openRepos(page, settings);
  await field.fill("claims");
  await field.press("Escape");
  await expect(field).toHaveValue("");
  await expect(page.locator("#settings")).toBeVisible();
});

test("one Escape leaves Settings, not the Full view it was opened from", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await page.locator("#settingsClose").click();
  await openTileFull(page, "hosts", "overview-hosts");
  await page.locator(SETTINGS_BUTTON).click();
  await expect(page.locator("#settings")).toBeVisible();
  await page.evaluate(() => document.activeElement?.blur());
  await page.keyboard.press("Escape");
  await expect(page.locator("#settings")).toBeHidden();
  await expect(page.locator("#fullView")).toBeVisible();
});

test("a page opened from the list starts at its top", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1028, height: 600 });
  await openSettings(page, baseURL);
  await page.evaluate(() => scrollTo(0, 300));
  await expect.poll(() => page.evaluate(() => scrollY)).toBe(300);
  await goToPage(page, "refresh");
  expect(await page.evaluate(() => scrollY)).toBe(0);
});

test("Sources groups its rows under Rust's headings, in Rust's order", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { groups } = settings.connections;
  expect(groups.length).toBeGreaterThan(0);
  const painted = page.locator(".connection-list > .connection-group");
  await expect(painted).toHaveCount(groups.length);
  await expect(painted.locator("> h3")).toHaveText(groups.map(g => g.heading));
  for (const group of groups) {
    const section = page.locator(`.connection-group[data-group="${group.id}"]`);
    const ids = await section.locator(".connection-row").evaluateAll(rows => rows.map(r => r.dataset.connection));
    expect(ids).toEqual(group.rows);
  }
  // The page's own title is the one h2 above the group headings.
  await expect(page.locator(".connection-heading h2")).toHaveCount(1);
});

test("a tile's Manage source list has no group headings", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, settings => {
    settings.connectionRoute = { editor: null, kinds: ["host", "local"], heading: "Machine sources", help: "" };
  });
  await page.evaluate(() => window.__SOLADOR_SETTINGS_TEST__.open({ source: "hosts", scope: "all" }));
  await expect(page.locator(".all-connections")).toBeVisible();
  await expect(page.locator(".connection-row").first()).toBeVisible();
  await expect(page.locator(".connection-group")).toHaveCount(0);
  const kinds = await page.locator(".connection-row").evaluateAll(rows => rows.map(r => r.dataset.kind));
  expect(kinds.every(k => ["host", "local"].includes(k))).toBe(true);
});

test("leaving or closing an editor protects typed fields and explicitly discards secrets", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await tab(page, "usage").click();
  await next(page);
  await page.locator("#walk-orgSlug").fill("draft-org");
  await page.locator("#walk-secret").fill("draft-token");
  await goToPage(page, "window");
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await page.locator("#settingsConfirm .primary").click();
  await expect(page.locator("#walk-orgSlug")).toHaveValue("draft-org");
  await expect(page.locator("#walk-secret")).toHaveValue("draft-token");
  await page.locator("#settingsClose").click();
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await page.locator("#settingsConfirm .discard").click();
  await expect(page.locator("#settings")).toBeHidden();
  await expect(page.locator('#settings input[type="password"]')).toHaveCount(0);
  await page.locator(SETTINGS_BUTTON).click();
  await tab(page, "usage").click();
  await next(page);
  await expect(page.locator("#walk-secret")).toHaveValue("");
  await expect(page.locator("#walk-orgSlug")).not.toHaveValue("draft-org");
  expect(await writesOf(page)).toEqual([]);
  expect(await saves(page)).toEqual([]);
});

// The step focuses its key field on the next frame. A field the operator has
// already clicked into must keep focus, or what they type lands in the key's
// input instead: the cause of a once-seen failure in the test above.
test("a step's deferred focus does not take focus from a field already clicked into", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await tab(page, "usage").click();
  await next(page);
  await page.locator("#walk-orgSlug").focus();
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  await expect(page.locator("#walk-orgSlug")).toBeFocused();
  await page.keyboard.type("typed-slug");
  await expect(page.locator("#walk-secret")).toHaveValue("");
});

test("host edits retain the saved identity and replace the token only explicitly", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const host = settings.hosts.rows[0];
  await openConnection(page, `host:${host.id}`);
  await expect(page.locator("#host-edit-token")).toBeHidden();
  await page.locator("#host-edit-name").fill("Renamed host");
  await page.locator("#host-edit-address").fill("new.example.ts.net");
  await page.locator(".host-save").click();
  expect(await calls(page, "settings_save_host")).toEqual([{
    command: "settings_save_host", args: {id:host.id, name:"Renamed host", address:"new.example.ts.net", port:String(host.port), token:""},
  }]);
  await page.locator(".host-replace-token").click();
  await page.locator("#host-edit-token").fill("replacement-token");
  await page.locator(".host-save").click();
  expect((await calls(page, "settings_save_host")).at(-1).args).toMatchObject({id:host.id, token:"replacement-token"});
  await expect(page.locator("#host-edit-token")).toHaveValue("");
  expect(await calls(page, "settings_add_host")).toEqual([]);
});

test("Replace… swaps the token caption for the field, so the label reads once", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const host = settings.hosts.rows[0];
  await openConnection(page, `host:${host.id}`);
  const details = page.locator(`.host-row[data-host="${host.id}"] .host-details`);
  const label = details.locator(".lbl:visible", { hasText: settings.hosts.add.tokenLabel });
  await expect(label).toHaveCount(1);
  await details.locator(".host-replace-token").click();
  await expect(page.locator("#host-edit-token")).toBeFocused();
  await expect(label).toHaveCount(1);
});

test("a rejected save keeps the connection draft and reports the failure", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "azure").click();
  await page.evaluate(() => {
    const original = window.__TAURI__.core.invoke;
    window.__TAURI__.core.invoke = async (command, args) => {
      if (command === "settings_save_source") throw new Error("IPC unavailable");
      return original(command, args);
    };
  });
  await next(page);
  await next(page);
  await page.locator("#walk-budgetUsd").fill("777");
  await next(page);
  await page.locator(".walk-finish").click();
  await expect(page.locator("#settingsStatus")).toHaveText(settings.connections.saveFailed);
  await expect(page.locator(".walk"), "the steps stay open").toBeVisible();
  await page.locator(".walk-back").click();
  await expect(page.locator("#walk-budgetUsd")).toHaveValue("777");
});

test("Sources and its editor fit a narrow window without clipped controls", async ({ page, baseURL }) => {
  await page.setViewportSize({width:390,height:900});
  await openSettings(page, baseURL);
  const fits = () => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth);
  expect(await fits()).toBe(true);
  await tab(page, "hosts").click();
  await expect(page.locator(".host-save")).toBeVisible();
  expect(await fits()).toBe(true);
});

/**
 * Panels keep their own timers and skip the work while Settings is up, so a
 * setting saved a second ago used to leave its panel displaying the setup
 * instruction that asked for it -- for a full slow-cadence tick, ten seconds on
 * the Azure panel. `refreshCockpit` did not help: it repaints the host cards,
 * and the panels are separate. Only a tile's Full view has a panel on screen
 * (#647), so each source's tile is opened, Settings opened over it and closed.
 */
test("closing Settings brings a tile's Full view current, not just the host cards", async ({ page, baseURL }) => {
  await stubTileIpc(page, baseURL, {
    sources: SOURCE_READS.map(([source]) => source),
    cockpit: await fixture(baseURL, "sample-cockpit.json"),
    answers: { settings_view: await fixture(baseURL, "sample-settings.json") },
  });
  await page.goto("/index.html");
  for (const [source, command] of SOURCE_READS) {
    await openTileFull(page, source);
    await page.locator(SETTINGS_BUTTON).click();
    await expect(page.locator("#settings")).toBeVisible();
    // Everything asked for so far is noise; what matters is what close does.
    await page.evaluate(() => {
      window.__CALLS__.length = 0;
    });
    await page.locator("#settingsClose").click();
    await expect(page.locator("#settings")).toBeHidden();
    await expect(page.locator("#fullView")).toBeVisible();
    // The tile's own source, on every source: a panel that quietly stopped
    // registering a refresher would still pass a test that checked its neighbour.
    await expect
      .poll(async () => (await calls(page, command)).length, {
        timeout: 3000,
        message: `${command} was not re-requested when Settings closed over ${source}'s Full view`,
      })
      .toBeGreaterThan(0);
    await page.keyboard.press("Escape");
    await expect(page.locator("#dashboardOverview")).toBeVisible();
  }
});

/**
 * macOS WebKit applies the system text-input settings ("Capitalize words
 * automatically", autocorrect) to any `<input type="text">` that doesn't
 * opt out, so typing `mac-n87k` into Add host became `Mac-n87k` (#435).
 * Every Settings text field is an identifier or a short name -- none is
 * prose -- so `textInput()` (settings.js:89) opts every one of them out by
 * default now, rather than three call sites each carrying their own copy.
 *
 * This walks every page Settings can render -- the three plain tabs, every
 * catalog kind through the Add flow (including the Add host form the issue
 * reported), the key step of a source's steps, the unattributed-repos view, and
 * every already-saved connection's own edit view (including the host edit
 * form) -- and asserts every `input.input` on it carries all three opt-outs.
 * Headless Chromium never applies the macOS setting itself, so this only
 * proves the attributes are on the element; the manual check belongs on the
 * PR.
 */
test("every text and password field in Settings opts out of system capitalization, autocorrect and spellcheck", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL);

  const expectOptedOut = async () => {
    const inputs = page.locator("#settings input.input");
    const count = await inputs.count();
    for (let i = 0; i < count; i++) {
      const input = inputs.nth(i);
      await expect(input).toHaveAttribute("autocapitalize", "off");
      await expect(input).toHaveAttribute("autocorrect", "off");
      await expect(input).toHaveAttribute("spellcheck", "false");
    }
    return count;
  };

  let checked = 0;

  // The app's own pages, which carry no text fields.
  for (const id of ["refresh", "window", "privacy", "about"]) {
    await tab(page, id).click();
    checked += await expectOptedOut();
  }

  // Every catalog kind, through the Add flow -- the form a brand-new
  // connection actually renders, including Add host (#host-name,
  // #host-address) named in the issue.
  for (const kind of ["account", "host", "neon", "sentry", "vercel", "azure", "openclaw", "vendor"]) {
    await addConnection(page, kind);
    checked += await expectOptedOut();
    if (kind === "host") {
      await expect(page.locator("#host-name")).toHaveAttribute("autocapitalize", "off");
      await expect(page.locator("#host-address")).toHaveAttribute("autocapitalize", "off");
    }
  }

  // The one text field in a source's steps: its key.
  for (const kind of ["anthropic", "openai"]) {
    await addConnection(page, kind);
    await page.locator('.walk-pick[data-part="api"]').click();
    await page.locator(".walk-next").click();
    checked += await expectOptedOut();
    await page.locator(".walk-cancel").click();
  }

  // The unattributed-repos view, reached only through its own button
  // (`.connection-orphans`) rather than a fixed connection id -- it renders
  // a workflows textInput per orphaned repo (repoConfig), built into the DOM
  // up front rather than behind the "Configure…" disclosure.
  const unattributedCount = settings.accounts.unattributed.length;
  expect(unattributedCount, "the fixture must carry an unattributed repo to reach this view").toBeGreaterThan(0);
  await goToPage(page, "sources");
  await page.locator(".connection-orphans").click();
  checked += await expectOptedOut();

  // Every already-saved connection, in its own edit view -- including the
  // host edit form (#host-edit-name) named in the issue.
  let sawHostEdit = false;
  for (const row of settings.connections.rows) {
    await openConnection(page, row.id);
    checked += await expectOptedOut();
    if (row.kind === "host") {
      await expect(page.locator("#host-edit-name")).toHaveAttribute("autocapitalize", "off");
      sawHostEdit = true;
    }
  }
  expect(sawHostEdit, "the fixture must carry a saved host to reach the host edit form").toBe(true);

  // The sweep above is vacuous if nothing it visited ever carried an
  // input.input -- prove real fields were swept, not just empty pages.
  expect(settings.connections.rows.length, "the fixture must carry a saved connection to reach an edit view").toBeGreaterThan(0);
  expect(checked).toBeGreaterThan(10);
});

test("Settings holds no view settings: they moved to each tile's Configure (#647)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "window").click();
  const g = settings.general;

  // CPU core rows and Row spacing are per tile now; nothing here edits them.
  expect(g.coreRowSpan).toBeUndefined();
  expect(g.rowGapPx).toBeUndefined();
  await expect(page.locator("#general-core-rows")).toHaveCount(0);
  await expect(page.locator("#general-row-gap")).toHaveCount(0);
  await expect(page.locator("#general-overflow")).toHaveCount(0);
  // Nothing in this tab is saved with Apply, so there is no Apply to press.
  await expect(page.locator(".btn.apply")).toHaveCount(0);
  // The shared Refresh Interval left this tab (#615): no picker, and Rust's
  // read-only index says where each cadence is (#858).
  await expect(page.locator("#general-interval")).toHaveCount(0);
  expect(g.refreshInterval).toBeUndefined();
  expect(g.cadenceNote).toBeUndefined();
  await goToPage(page, "refresh");
  await expect(page.getByText(g.cadences.hostNote)).toBeVisible();
});

test("Settings no longer carries the panel poll cadences (#614)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "refresh").click();
  // They live in each tile's Configure now; see dashboard.spec.js. Settings
  // only lists them (#858), and nothing in that list can edit one.
  expect(settings.general.panelIntervals).toBeUndefined();
  await expect(page.locator(".cadence-item")).toHaveCount(0);
  await expect(page.getByText("Panel Poll Cadence")).toHaveCount(0);
  await expect(page.locator(".cadence-index input, .cadence-index select")).toHaveCount(0);
  const buttons = page.locator(".cadence-index button");
  expect(await buttons.count()).toBeGreaterThan(0);
  for (const cls of await buttons.evaluateAll((all) => all.map((b) => b.className))) {
    expect(cls).toContain("open-configure");
  }
});

// The overview's Configure sheet, which a cadence link opens.
const SHEET = ".db-inspector";

test("Refresh rates lists all nine cadences in Rust's words, and a cadence with no tile has no link (#858)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "refresh").click();
  const index = settings.general.cadences;
  expect(index.rows).toHaveLength(9);
  expect(index.rows.map((r) => r.id)).toContain("actions_billing");
  const rows = page.locator(".cadence-row");
  await expect(rows).toHaveCount(9);
  for (const [i, row] of index.rows.entries()) {
    await expect(rows.nth(i).locator(".cadence-name")).toHaveText(row.name);
    await expect(rows.nth(i).locator(".cadence-status")).toHaveText(row.status);
    await expect(rows.nth(i).locator(".open-configure")).toHaveCount(row.links.length);
  }
  // The sample layout has no Containers tile: the row says so and has no link.
  const containers = page.locator('.cadence-row[data-cadence="containers"]');
  await expect(containers.locator(".open-configure")).toHaveCount(0);
  await expect(containers.locator(".cadence-note")).toHaveText(
    index.rows.find((r) => r.id === "containers").note
  );
  // GitHub has two owning tiles, so two links.
  await expect(page.locator('.cadence-row[data-cadence="github"] .open-configure')).toHaveCount(2);
  await expect(page.getByText(index.hostNote)).toBeVisible();
});

test("a cadence link closes Settings and opens that tile's Configure with the cadence focused (#858)", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await tab(page, "refresh").click();
  await page.locator('.cadence-row[data-cadence="github"] .open-configure').first().click();
  await expect(page.locator("#settings")).toBeHidden();
  await expect(page.locator(SHEET)).toBeVisible();
  await expect(page.locator(SHEET)).toHaveAttribute("data-kind", "configure");
  await expect(page.locator(`${SHEET} h3`).first()).toHaveText("GitHub Repos");
  const input = page.locator("#dashboard-cadence-github");
  await expect(input).toBeFocused();
  await expect(input).toBeInViewport();
});

test("a cadence link from a tile's Full view returns to the overview first (#858)", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await page.locator("#settingsClose").click();
  await expect(page.locator("#settings")).toBeHidden();
  await openTileFull(page, "hosts", "overview-hosts");
  await page.locator(SETTINGS_BUTTON).click();
  await expect(page.locator("#settings")).toBeVisible();
  await tab(page, "refresh").click();
  await page.locator('.cadence-row[data-cadence="services"] .open-configure').click();
  await expect(page.locator("#settings")).toBeHidden();
  await expect(page.locator("#fullView")).toBeHidden();
  await expect(page.locator(SHEET)).toHaveAttribute("data-kind", "configure");
  await expect(page.locator("#dashboard-cadence-services")).toBeFocused();
});

test("a cadence link asks before leaving an unsaved Settings editor (#858)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "refresh").click();
  // Refresh rates has no editor of its own, and leaving another page already asks,
  // so the dirty state `navigate` reads is planted: a typed, unsaved password.
  await page.evaluate(() => {
    const typed = document.createElement("input");
    typed.type = "password";
    typed.value = "typed-but-unsaved";
    document.querySelector("#settings").append(typed);
  });
  await page.locator('.cadence-row[data-cadence="services"] .open-configure').click();
  await expect(page.locator("#settingsConfirm h2")).toHaveText(settings.connections.unsavedHeading);
  await expect(page.locator("#settings")).toBeVisible();
  await expect(page.locator(SHEET)).toBeHidden();
  await page.locator("#settingsConfirm .primary").click();
  await expect(page.locator("#settings")).toBeVisible();
  await page.locator('.cadence-row[data-cadence="services"] .open-configure').click();
  await page.locator("#settingsConfirm .discard").click();
  await expect(page.locator("#settings")).toBeHidden();
  await expect(page.locator("#dashboard-cadence-services")).toBeFocused();
});

test("a cadence link asks before discarding an edited Configure it would replace (#858, #890)", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await page.locator("#settingsClose").click();
  await page.locator('[data-tile="overview-ghWorkflows"]').getByRole("button", { name: "View", exact: true }).click();
  await page.getByRole("menuitem", { name: "Configure", exact: true }).click();
  await page.locator("#dashboard-title").fill("Renamed, not applied");
  await page.locator(SETTINGS_BUTTON).click();
  await tab(page, "refresh").click();
  await page.locator('.cadence-row[data-cadence="services"] .open-configure').click();
  await expect(page.locator("#settings")).toBeHidden();
  // Not replaced yet: the dashboard's own question comes first.
  await expect(page.locator(".db-discard")).toBeVisible();
  await expect(page.locator("#dashboard-title")).toHaveValue("Renamed, not applied");
  await page.locator('.db-discard [data-action="discard-confirm"]').click();
  await expect(page.locator("#dashboard-cadence-services")).toBeFocused();
});

test("a cadence link leaves Settings open when the dashboard cannot open a Configure (#858)", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await tab(page, "refresh").click();
  await page.evaluate(() => { delete window.__TAURI__; });
  await page.locator('.cadence-row[data-cadence="services"] .open-configure').click();
  await expect(page.locator("#settings")).toBeVisible();
  await expect(page.locator(SHEET)).toBeHidden();
});

test("the crash-reporting toggle saves on the spot and paints Rust's sentence", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "privacy").click();
  const c = settings.general.crashReporting;

  const toggle = page.locator("#general-crash-reporting");
  await expect(toggle).toBeChecked({ checked: c.value });
  // The status line is Rust's, verbatim. "On" and "actually reporting" are
  // different facts and only Rust knows the second, so the frontend must not
  // be composing this sentence.
  await expect(page.locator(".crash-status")).toHaveText(c.status);

  // No Apply: consent is not a draft, so ticking the box *is* the save. One
  // `click`, not `setChecked` — the tab re-renders from what Rust persisted, so
  // the stub's unchanging fixture paints the box straight back and a
  // "make it end up unchecked" helper would retry until it timed out. Which is
  // the contract working: what the box shows is Rust's answer, never the click.
  await toggle.click();
  expect(await calls(page, "settings_set_crash_reporting")).toEqual([
    {
      command: "settings_set_crash_reporting",
      args: { enabled: !c.value },
    },
  ]);
  await expect(toggle).toBeChecked({ checked: c.value });
});

test("the crash-reporting status shows every line of a wrapped sentence", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 700, height: 900 });
  await openSettings(page, baseURL);
  await tab(page, "privacy").click();
  const status = page.locator(".crash-status");
  await expect(status).toBeVisible();
  const box = await status.evaluate((el) => ({ shown: el.clientHeight, needed: el.scrollHeight, line: parseFloat(getComputedStyle(el).lineHeight) }));
  expect(box.needed, "the fixture's sentence wraps here").toBeGreaterThan(box.line * 1.75);
  expect(box.needed).toBeLessThanOrEqual(box.shown);
});

test("a host's token row and its Save are spaced apart", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await page.locator('.connection-row[data-connection^="host:"]').first().click();
  const token = await page.locator(".host-replace-token").boundingBox();
  const save = await page.locator(".host-details .host-save").boundingBox();
  expect(save.y - (token.y + token.height)).toBeGreaterThanOrEqual(12);
});

test("the window-size toggle saves on the spot, and the readout follows Rust's answer in and out", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "window").click();
  const w = settings.general.windowSize;
  expect(w.value).toBe(false);
  expect(w.readout).toBeNull();

  const toggle = page.locator("#general-window-size");
  const pill = page.locator(".window-size");
  await expect(toggle).not.toBeChecked();
  await expect(pill).toHaveCount(0);
  // One click is the save, as with the crash box, and the pill arrives with
  // Rust's answer, not with the click: the stub answers with the box flipped.
  await toggle.click();
  await expect(toggle).toBeChecked();
  await expect(pill).toBeVisible();
  await expect(pill).toHaveAttribute("title", "Window size");
  // And leaves the same way.
  await page.locator("#general-window-size").click();
  await expect(page.locator("#general-window-size")).not.toBeChecked();
  await expect(pill).toBeHidden();
  expect(await calls(page, "settings_set_show_window_size")).toEqual([
    { command: "settings_set_show_window_size", args: { enabled: true } },
    { command: "settings_set_show_window_size", args: { enabled: false } },
  ]);
});

test("a settings answer carrying the readout places it in Settings' top bar", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, (settings) => {
    settings.general.windowSize.value = true;
    settings.general.windowSize.readout = { label: "Window size" };
  });
  // Whichever page is open: the answer carries it, not the Window page.
  const pill = page.locator("#settings > .topbar .window-size");
  await expect(pill).toBeVisible();
  await expect(pill).toHaveAttribute("title", "Window size");
  await expect(pill).toHaveCSS("pointer-events", "none");
  const pillBox = await pill.boundingBox();
  const doneBox = await page.locator("#settingsClose").boundingBox();
  expect(pillBox.x + pillBox.width).toBeLessThanOrEqual(doneBox.x);
  await tab(page, "window").click();
  await expect(page.locator("#general-window-size")).toBeChecked();
  await expect(pill).toBeVisible();
});

// A status is Rust's sentence and can be any length (a disconnected gateway
// says why), so its slot wraps rather than clipping. A right-aligned slot that
// overflows loses the START of the sentence, off the edge where no scrollbar
// reaches: "awaiting device pairing" read "ing device pairing".
test("a long connection status is shown whole, at every width", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const long = settings.connections.rows.find((row) => row.status.text.length > 18);
  expect(long, "the fixture needs a status longer than the 18ch slot").toBeTruthy();
  for (const width of [1100, 760, 420]) {
    await page.setViewportSize({ width, height: 900 });
    await goToPage(page, "sources");
    const state = page.locator(`.connection-row[data-connection="${long.id}"] .connection-state`);
    await expect(state).toHaveText(long.status.text);
    const box = await state.evaluate((el) => {
      const range = document.createRange();
      range.selectNodeContents(el);
      const text = range.getBoundingClientRect(), slot = el.getBoundingClientRect();
      return { text: [text.left, text.right], slot: [slot.left, slot.right] };
    });
    expect(box.text[0], `${width}px: the status starts inside its slot`).toBeGreaterThanOrEqual(box.slot[0] - 0.5);
    expect(box.text[1], `${width}px: the status ends inside its slot`).toBeLessThanOrEqual(box.slot[1] + 0.5);
  }
});

// MARK: a source's steps

const catalogEntry = (settings, kind) => settings.connections.catalog.find((entry) => entry.kind === kind);
const partOf = (entry, id) => entry.walk.parts.find((part) => part.id === id);
const saves = (page) => calls(page, "settings_save_source");
const pick = (page, part) => page.locator(`.walk-pick[data-part="${part}"]`);
/** Makes Actions billing ready in the payload: Copilot's Organization part is no longer blocked. */
const billingReady = (settings) => { delete partOf(catalogEntry(settings, "copilot"), "org").blockedBy; };
const next = (page) => page.locator(".walk-next").click();
const stepHeading = (page) => page.locator(".walk h2");
/** Rust's removal heading, `Remove {title}?`, for the source being removed. */
const removeHeading = (labels, title) => labels.removeTitle.replace("{title}", title);
const stepLine = (page) => page.locator(".walk-step");

/** A store where Anthropic is added: the row the operator clicks, and the
 *  choices the steps read back. */
function withAnthropic(settings) {
  const entry = catalogEntry(settings, "anthropic");
  partOf(entry, "api").on = true;
  partOf(entry, "api").secret.stored = true;
  partOf(entry, "subscription").on = true;
  partOf(entry, "subscription").status = "On. Reads Claude Code's sign-in every 15m.";
  entry.walk.tile.present = true;
  settings.connections.rows.push({
    id: "anthropic",
    kind: "anthropic",
    title: entry.title,
    feeds: "API key · Plan limits",
    status: { text: "Configured", attention: false, color: "#8090ac" },
  });
}

test("Add source lists every source, and nothing sits in a section of its own", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await expect(page.locator(".connection-automatic")).toHaveCount(0);
  await page.locator(".connection-add").click();
  for (const kind of ["local", "anthropic", "openai", "services"]) {
    await expect(page.locator(`.connection-catalog [data-kind="${kind}"]`)).toHaveCount(1);
  }
  await expect(page.locator(".connection-catalog [data-kind]")).toHaveCount(settings.connections.catalog.length);
});

test("Add source walks through only what was picked, and only Finish applies it", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const entry = catalogEntry(settings, "anthropic");
  const labels = settings.connections.walkLabels;
  await addConnection(page, "anthropic");

  await expect(stepHeading(page)).toHaveText(labels.pickHeading);
  await expect(page.locator(".walk-pick-title")).toHaveText(entry.walk.parts.map((part) => part.title));
  await expect(page.locator(".walk-next"), "there is nothing to set up yet").toBeDisabled();

  await pick(page, "subscription").click();
  await expect(stepLine(page)).toHaveText("Anthropic · step 1 of 3");
  await next(page);

  const subscription = partOf(entry, "subscription");
  await expect(stepHeading(page)).toHaveText(subscription.title);
  await expect(stepLine(page)).toHaveText("Anthropic · step 2 of 3");
  // The consent is said before anything else and is not behind the details.
  await expect(page.locator(".walk-need")).toHaveText(subscription.need);
  await expect(page.locator(".walk-need")).toBeVisible();
  await expect(page.locator(".walk .help")).toHaveText(subscription.help);
  await expect(page.locator(".walk details .help")).toBeHidden();
  await expect(page.locator(".walk-status"), "no sign-in has been read, so none is reported").toHaveCount(0);
  await next(page);

  await expect(stepHeading(page)).toHaveText(labels.readyHeading);
  await expect(page.locator(".walk-summary li")).toHaveText([
    `— API spend: ${labels.notSetUp}`,
    "✓ Plan limits",
    `— Local usage: ${labels.notSetUp}`,
  ]);
  await expect(page.locator(".walk-tile")).toHaveText(entry.walk.tile.label);
  await expect(page.locator(".walk-tile input")).toBeChecked();
  expect(await calls(page, "settings_set_plan_usage"), "the opt-in is part of Finish").toEqual([]);
  expect(await saves(page), "nothing is applied before Finish").toEqual([]);

  await page.locator(".walk-finish").click();
  expect(await saves(page)).toEqual([
    {
      command: "settings_save_source",
      args: { kind: "anthropic", parts: ["subscription"], secret: null, addTile: true },
    },
  ]);
  await expect(page.locator(".walk")).toHaveCount(0);
  await expect(page.locator(".connection-list")).toBeVisible();
  await expect(page.locator("#settingsStatus")).toHaveText("Anthropic saved.");
});

test("the tile can be left out", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "openai");
  await pick(page, "subscription").click();
  await next(page);
  await next(page);
  await page.locator(".walk-tile input").uncheck();
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args.addTile).toBe(false);
});

test("Cancel and Back change nothing, and Cancel forgets the draft", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await addConnection(page, "anthropic");
  await pick(page, "local").click();
  await next(page);
  await page.locator(".walk-back").click();
  await expect(stepHeading(page)).toHaveText(settings.connections.walkLabels.pickHeading);
  await expect(pick(page, "local").locator("input"), "Back keeps the choices").toBeChecked();

  await page.locator(".walk-cancel").click();
  await expect(page.locator(".connection-list")).toBeVisible();
  expect(await saves(page)).toEqual([]);

  await addConnection(page, "anthropic");
  await expect(pick(page, "local").locator("input")).toBeChecked({ checked: false });
});

test("the key step stops on an empty key, and the key leaves only at Finish", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const api = partOf(catalogEntry(settings, "openai"), "api");
  const labels = settings.connections.walkLabels;
  await addConnection(page, "openai");
  await pick(page, "api").click();
  await next(page);

  await expect(stepHeading(page)).toHaveText(api.title);
  await expect(page.locator(".walk-need")).toHaveText(api.need);
  await expect(page.locator(".walk .help").first()).toHaveText(api.help);
  const key = page.locator("#walk-secret");
  await expect(key).toHaveAttribute("type", "password");
  await expect(key).toHaveAttribute("placeholder", api.secret.placeholder);
  await expect(page.locator(".walk-problem")).toHaveCount(0);

  await next(page);
  await expect(stepHeading(page), "no key, no next step").toHaveText(api.title);
  await expect(page.locator(".walk-problem")).toHaveText(api.secret.missing);
  await expect(page.locator(".walk-problem"), "it reads as a problem, not as help").not.toHaveCSS(
    "color",
    await page.locator(".walk details .help").evaluate((el) => getComputedStyle(el).color),
  );
  await expect(page.locator(".walk-problem"), "nor as the requirement line above it").not.toHaveCSS(
    "color",
    await page.locator(".walk-need").evaluate((el) => getComputedStyle(el).color),
  );

  await key.fill("sk-admin-x");
  await key.press("Enter");
  await expect(stepHeading(page)).toHaveText(labels.readyHeading);
  expect(await saves(page)).toEqual([]);

  await page.locator(".walk-back").click();
  await expect(key, "Back keeps what was typed").toHaveValue("sk-admin-x");
  await next(page);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toEqual({
    kind: "openai", parts: ["api"], secret: "sk-admin-x", addTile: true,
  });
});

test("a key typed and then unticked is never sent", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "openai");
  await pick(page, "api").click();
  await next(page);
  await page.locator("#walk-secret").fill("sk-admin-x");
  await page.locator(".walk-back").click();
  await pick(page, "api").click();
  await pick(page, "subscription").click();
  await next(page);
  await next(page);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toEqual({
    kind: "openai", parts: ["subscription"], secret: null, addTile: true,
  });
});

test("a refused Finish stays on the steps with Rust's sentence", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const refusal = "A dashboard can hold up to 48 tiles.";
  await page.evaluate(
    ([status, view]) => { window.__SAVE_SOURCE__ = { status, settings: view, saved: false }; },
    [refusal, settings],
  );
  await addConnection(page, "anthropic");
  await pick(page, "subscription").click();
  await next(page);
  await next(page);
  await page.locator(".walk-finish").click();
  await expect(page.locator("#settingsStatus")).toHaveText(refusal);
  await expect(stepHeading(page)).toHaveText(settings.connections.walkLabels.readyHeading);
  await expect(page.locator(".walk-finish")).toBeEnabled();
});

test("reopening a source reads back its choices, says a key exists, and keeps it unless asked", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withAnthropic);
  const entry = catalogEntry(settings, "anthropic");
  const row = page.locator('.connection-row[data-kind="anthropic"]');
  await expect(row.locator(".connection-feeds")).toHaveText("API key · Plan limits");
  await row.click();

  await expect(pick(page, "api").locator("input")).toBeChecked();
  await expect(pick(page, "subscription").locator("input")).toBeChecked();
  await expect(pick(page, "local").locator("input")).toBeChecked({ checked: false });
  await expect(stepLine(page)).toHaveText("Anthropic · step 1 of 4");
  await next(page);

  await expect(page.locator(".walk-stored")).toHaveText(partOf(entry, "api").secret.storedLabel);
  await expect(page.locator("#walk-secret")).toHaveValue("");
  await next(page);

  await expect(page.locator(".walk-status")).toHaveText(partOf(entry, "subscription").status);
  await next(page);

  await expect(page.locator(".walk-tile"), "it already has a tile").toHaveCount(0);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toMatchObject({
    kind: "anthropic", parts: ["api", "subscription"], secret: null,
  });
});

test("Remove source unticks everything and jumps to a Ready step that says so", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withAnthropic);
  const labels = settings.connections.walkLabels;
  await page.locator('.connection-row[data-kind="anthropic"]').click();
  await page.locator(".walk-remove").click();

  await expect(stepHeading(page)).toHaveText(removeHeading(labels, catalogEntry(settings, "anthropic").title));
  // No tile of Anthropic's is on the overview, so Rust's sentence for that
  // stands where the tick would be, and nothing is offered or sent.
  const { removeKeeps } = catalogEntry(settings, "anthropic").walk;
  expect(removeKeeps, "Rust words the case").toBeTruthy();
  await expect(page.locator(".walk .help")).toHaveText([labels.removeHelp, removeKeeps]);
  await expect(page.locator(".walk-tile")).toHaveCount(0);
  expect(await saves(page), "and it is still a draft").toEqual([]);

  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args).toMatchObject({ kind: "anthropic", parts: [], secret: null });
  expect(save.args, "no tile was offered, so none is asked for").not.toHaveProperty("removeTiles");
});

test("Remove source does not come back on the Ready step of a one-part source", async ({ page, baseURL }) => {
  const addedServices = (settings) => {
    const entry = catalogEntry(settings, "services");
    entry.walk.parts[0].on = true;
    settings.connections.rows.push({
      id: "services",
      kind: "services",
      title: entry.title,
      feeds: entry.walk.parts[0].title,
      status: { text: "Configured", attention: false, color: "#8090ac" },
    });
  };
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, addedServices);
  await page.locator('.connection-row[data-kind="services"]').click();
  await page.locator(".walk-remove").click();
  await expect(stepHeading(page)).toHaveText(removeHeading(settings.connections.walkLabels, catalogEntry(settings, "services").title));
  await expect(page.locator(".walk-remove"), "the steps are only Ready now, which is index 0 again").toHaveCount(0);
});

// Neon and Vercel: one part and one typed id each, so the question is skipped.
const PROVIDERS = [
  { kind: "neon", part: "neon", title: "Neon", id: "orgId", field: "#walk-orgId", typed: "org-fond-sea-1" },
  { kind: "vercel", part: "vercel", title: "Vercel", id: "teamId", field: "#walk-teamId", typed: "team_abc" },
];

/** A store where the provider is not added, whatever the fixture holds. */
function withoutProvider({ kind }) {
  return (settings) => {
    const part = catalogEntry(settings, kind).walk.parts[0];
    part.on = false;
    part.secret.stored = false;
    for (const input of part.inputs) input.value = "";
    settings.connections.rows = settings.connections.rows.filter((row) => row.kind !== kind);
  };
}

/** A store where the provider is added: its row, its key and its saved id. */
function withProvider({ kind, id }, saved) {
  return (settings) => {
    withoutProvider({ kind })(settings);
    const entry = catalogEntry(settings, kind);
    const part = entry.walk.parts[0];
    part.on = true;
    part.secret.stored = true;
    part.inputs.find((input) => input.id === id).value = saved;
    settings.connections.rows.push({
      id: kind,
      kind,
      title: entry.title,
      feeds: "Usage",
      status: { text: "Configured", attention: false, color: "#8090ac" },
    });
  };
}

for (const provider of PROVIDERS) {
  const { kind, part, title, id, field, typed } = provider;

  test(`${title} has one step for its key and ${id}, then Ready, and only Finish applies it`, async ({ page, baseURL }) => {
    const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withoutProvider(provider));
    const entry = catalogEntry(settings, kind);
    const labels = settings.connections.walkLabels;
    await addConnection(page, kind);

    await expect(page.locator(".walk-pick"), "one part, so nothing to pick").toHaveCount(0);
    await expect(stepLine(page)).toHaveText(`${title} · step 1 of 2`);
    await expect(stepHeading(page)).toHaveText(entry.walk.parts[0].title);
    await expect(page.locator("#walk-secret")).toHaveAttribute("type", "password");
    await expect(page.locator(field)).toHaveValue("");
    await expect(page.locator('[data-secret]'), "no Save that writes before Finish").toHaveCount(0);

    await next(page);
    await expect(page.locator(".walk-problem")).toHaveText(entry.walk.parts[0].secret.missing);
    await expect(stepLine(page)).toHaveText(`${title} · step 1 of 2`);

    await page.locator("#walk-secret").fill("tok_secret");
    await page.locator(field).fill(typed);
    await next(page);
    await expect(stepHeading(page)).toHaveText(labels.readyHeading);
    await expect(page.locator(".walk-tile")).toHaveText(entry.walk.tile.label);
    expect(await saves(page), "nothing is applied before Finish").toEqual([]);
    expect(await writesOf(page)).toEqual([]);

    await page.locator(".walk-finish").click();
    const [save] = await saves(page);
    expect(save.args).toMatchObject({ kind, parts: [part], secret: "tok_secret", addTile: true });
    expect(save.args.inputs[id]).toBe(typed);
    await expect(page.locator(".walk")).toHaveCount(0);
    await expect(page.locator("#settingsStatus")).toHaveText("Source saved.");
  });

  test(`${title}: Back and Cancel write nothing, and Cancel forgets the draft`, async ({ page, baseURL }) => {
    await openSettings(page, baseURL, undefined, undefined, undefined, withoutProvider(provider));
    await addConnection(page, kind);
    await page.locator("#walk-secret").fill("tok_secret");
    await page.locator(field).fill(typed);
    await next(page);
    await page.locator(".walk-back").click();
    await expect(page.locator("#walk-secret"), "Back keeps what was typed").toHaveValue("tok_secret");
    await expect(page.locator(field)).toHaveValue(typed);

    await page.locator(".walk-cancel").click();
    // Typed values are not thrown away unasked.
    await page.locator("#settingsConfirm .discard").click();
    await expect(page.locator(".connection-list")).toBeVisible();
    expect(await saves(page)).toEqual([]);
    expect(await writesOf(page)).toEqual([]);

    await addConnection(page, kind);
    await expect(page.locator("#walk-secret")).toHaveValue("");
    await expect(page.locator(field)).toHaveValue("");
  });

  test(`${title}: its row opens the same steps with the saved ${id} and no key shown`, async ({ page, baseURL }) => {
    const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withProvider(provider, "saved-id"));
    const stored = catalogEntry(settings, kind).walk.parts[0].secret.storedLabel;
    await page.locator(`.connection-row[data-kind="${kind}"]`).click();
    await expect(page.locator(".walk-pick")).toHaveCount(0);
    await expect(page.locator(field)).toHaveValue("saved-id");
    await expect(page.locator(".walk-stored")).toHaveText(stored);
    await expect(page.locator("#walk-secret")).toHaveValue("");

    // The stored key is kept by leaving the field empty.
    await page.locator(field).fill(typed);
    await next(page);
    await page.locator(".walk-finish").click();
    const [save] = await saves(page);
    expect(save.args).toMatchObject({ kind, parts: [part], secret: null });
    expect(save.args.inputs[id]).toBe(typed);
  });

  test(`${title}: Remove source sends no parts, so Finish clears its key and ${id}`, async ({ page, baseURL }) => {
    const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withProvider(provider, "saved-id"));
    await page.locator(`.connection-row[data-kind="${kind}"]`).click();
    await page.locator(".walk-remove").click();
    await expect(stepHeading(page)).toHaveText(removeHeading(settings.connections.walkLabels, catalogEntry(settings, kind).title));
    expect(await saves(page), "and it is still a draft").toEqual([]);
    await page.locator(".walk-finish").click();
    const [save] = await saves(page);
    expect(save.args).toEqual({ kind, parts: [], secret: null, addTile: true });
  });

  test(`${title}: leaving with a typed ${id} asks first`, async ({ page, baseURL }) => {
    await openSettings(page, baseURL, undefined, undefined, undefined, withProvider(provider, "saved-id"));
    await page.locator(`.connection-row[data-kind="${kind}"]`).click();
    await page.locator(field).fill(typed);
    // Past the step, the value is only in the draft, not in a field on screen.
    await next(page);
    await expect(page.locator(field)).toHaveCount(0);
    await goToPage(page, "window");
    await expect(page.locator("#settingsConfirm")).toBeVisible();
    await page.locator("#settingsConfirm .discard").click();
    await expect(page.locator(".walk")).toHaveCount(0);
    expect(await saves(page)).toEqual([]);
  });
}

test("Neon's rates are typed in its step, behind Advanced options, and sent at Finish", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, withoutProvider(PROVIDERS[0]));
  await addConnection(page, "neon");
  await page.locator("#walk-secret").fill("tok_secret");
  await page.locator(".connection-advanced summary").click();
  await page.locator("#walk-usdPerCuHour").fill("0.106");
  await page.locator("#walk-usdPerGibMonth").fill("0.35");
  await next(page);
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args.inputs).toEqual({ orgId: "", usdPerCuHour: "0.106", usdPerGibMonth: "0.35" });
});

test("leaving a walk with a key typed on an earlier step asks first", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "openai");
  await pick(page, "api").click();
  await next(page);
  await page.locator("#walk-secret").fill("sk-admin-x");
  await next(page);
  await expect(page.locator("#walk-secret"), "the key's input is gone from the screen").toHaveCount(0);
  await goToPage(page, "window");
  await expect(page.locator("#settingsConfirm")).toBeVisible();
  await page.locator("#settingsConfirm .discard").click();
  await expect(page.locator("#settingsConfirm")).toBeHidden();
});

test("a source not yet added has nothing to remove", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "anthropic");
  await expect(page.locator(".walk-remove")).toHaveCount(0);
});

test("a source with one part skips the question", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const entry = catalogEntry(settings, "services");
  await addConnection(page, "services");

  await expect(page.locator(".walk-pick")).toHaveCount(0);
  await expect(stepHeading(page)).toHaveText(entry.walk.parts[0].title);
  await expect(stepLine(page)).toHaveText(`${entry.title} · step 1 of 2`);
  await next(page);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toMatchObject({ kind: "services", parts: ["services"] });
});

test("each row's click reaches the steps its catalog entry carries", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  // Rows with no `walk` of their own open the catalog's steps. This machine is
  // the exception: once added, its row opens an editor (below).
  const kinds = settings.connections.rows
    .filter((row) => !row.walk && row.kind !== "local")
    .map((row) => row.kind)
    .filter((kind) => catalogEntry(settings, kind)?.walk);
  expect(kinds, "the fixture has a source whose steps live on the catalog").toEqual(expect.arrayContaining(["azure"]));
  await page.locator('.connection-row[data-kind="azure"]').click();
  await expect(page.locator(".walk")).toBeVisible();
  await expect(page.locator(".walk-remove")).toBeVisible();
});

// MARK: This machine's editor

/** The status object Rust gives a paused row, taken from the fixture's paused host. */
const pausedStatus = (settings) =>
  settings.connections.rows.find((row) => row.kind === "host" && row.status.text === "Paused").status;
const pausedMachine = (settings) => {
  const row = settings.connections.rows.find((item) => item.kind === "local");
  row.enabled = false;
  row.status = pausedStatus(settings);
};

test("an added This machine opens its editor, not the steps, and its toggle saves at once", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const row = settings.connections.rows.find((item) => item.kind === "local");
  await page.locator('.connection-row[data-kind="local"]').click();
  await expect(page.locator(".walk")).toHaveCount(0);
  await expect(page.locator(".connection-heading h2")).toHaveText(row.title);
  await expect(page.locator("#settingsBody")).toContainText(row.help);
  const toggle = page.locator(".connection-toggle input");
  await expect(toggle).toBeChecked();
  await expect(toggle).toHaveAttribute("aria-label", settings.connections.monitorLabel);
  await toggle.click();
  expect(await calls(page, "settings_set_local_enabled")).toEqual([
    { command: "settings_set_local_enabled", args: { enabled: false } },
  ]);
});

test("a paused This machine reads Paused with its toggle unticked", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, pausedMachine);
  const status = pausedStatus(settings);
  await goToPage(page, "sources");
  await expect(page.locator('.connection-row[data-kind="local"]')).toContainText(status.text);
  await page.locator('.connection-row[data-kind="local"]').click();
  await expect(page.locator(".connection-heading .connection-state")).toHaveText(status.text);
  await expect(page.locator(".connection-toggle input")).not.toBeChecked();
});

test("Remove source on This machine's editor opens the removal step and Finish sends no parts", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, pausedMachine);
  const entry = catalogEntry(settings, "local");
  await page.locator('.connection-row[data-kind="local"]').click();
  await page.locator(".walk-remove").click();
  await expect(stepHeading(page)).toHaveText(removeHeading(settings.connections.walkLabels, entry.title));
  await expect(page.locator(".walk")).toContainText(entry.walk.removeHelp);
  expect(entry.walk.removeHelp).toContain(settings.connections.monitorLabel);
  expect(entry.walk.added, "a paused machine is still added").toBe(true);
  expect(await saves(page), "and it is still a draft").toEqual([]);
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  // The fixture has a remote host feeding the Machines tile, so no tile is
  // offered for removal and the payload carries no `removeTiles`.
  expect(save.args).toEqual({ kind: "local", parts: [], secret: null, addTile: true });
});

test("the Hosts tab lists every host with its endpoint and token badge", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "hosts").click();

  const rows = page.locator(".host-row");
  await expect(rows).toHaveCount(1);
  for (const host of settings.hosts.rows) {
    await openConnection(page, `host:${host.id}`);
    const row = rows.first();
    await expect(row.locator(".host-name")).toHaveText(host.name);
    await expect(row).toContainText(host.endpoint);
    // Both sides of the badge, from the same fixture: a suite that only ever
    // saw "Token stored" would not notice the other branch disappearing.
    await expect(row).toContainText(
      host.tokenStored ? settings.hosts.tokenStoredLabel : settings.hosts.noTokenLabel
    );
    // A disabled host is still listed -- Settings edits a configuration, and
    // it is the cockpit that filters on `enabled`.
    expect(await row.locator(".toggle").isChecked()).toBe(host.enabled);
  }
});

test("the Sources badge shows the payload's attention count and the host editor header repeats the row's words (#857)", async ({ page, baseURL }) => {
  // Rust words the status and counts the attention rows (settings.rs); the stub
  // only stands in for its payload. The counting is proven by the Rust test
  // `a_host_row_says_re_pair_needed_or_not_paired_from_the_live_flags`, not here.
  const WORDS = "Re-pair needed";
  let host;
  let count;
  await openSettings(page, baseURL, undefined, undefined, undefined, (settings) => {
    host = settings.hosts.rows[0];
    const row = settings.connections.rows.find((item) => item.id === `host:${host.id}`);
    row.status = { text: WORDS, attention: true, color: "#f0b400" };
    const attention = settings.connections.rows.filter((item) => item.status.attention).length;
    count = String(attention);
    settings.connections.attentionCount = count;
    navItem(settings, "sources").badge = count;
  });
  await expect(page.locator('.nav-item[data-page="sources"] .nav-badge')).toHaveText(count);
  expect(Number(count), "a zero count draws no badge").toBeGreaterThan(0);
  await tab(page, "sources").click();
  await expect(page.locator(`[data-connection="host:${host.id}"] .connection-state`)).toHaveText(WORDS);
  await openConnection(page, `host:${host.id}`);
  await expect(page.locator(".connection-heading .connection-state")).toHaveText(WORDS);
});

test("Settings carries no machine alert limits or volume list: they moved to the Machines tile's Configure (#612)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "window").click();
  await expect(page.locator(".machine-alerts")).toHaveCount(0);
  await openConnection(page, `host:${settings.hosts.rows[0].id}`);
  await expect(page.locator(".machine-alerts, .volume-choice, .hidden-row")).toHaveCount(0);
  await tab(page, "sources").click();
  await page.locator('.connection-row[data-kind="local"]').click();
  await expect(page.locator(".machine-alerts, .volume-choice")).toHaveCount(0);
});

// `#rrggbb` -> the `rgb(r, g, b)` a browser reports for a computed colour.
const rgb = (hex) =>
  `rgb(${[1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16)).join(", ")})`;

test("each host row says where its agent stands against the newest verified release, without Test (#489)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const rows = settings.hosts.rows;

  // The fixture carries all three readings the issue names: behind, up to date,
  // and a host that has reported no version.
  const byState = Object.fromEntries(rows.map((h) => [h.agentRelease.state, h]));
  expect(Object.keys(byState).sort()).toEqual(["behind", "host-unknown", "up-to-date"]);

  const AMBER = rgb(settings.hosts.rows.find((h) => h.agentRelease.state === "behind").agentRelease.color);
  for (const host of rows) {
    await openConnection(page, `host:${host.id}`);
    const line = page.locator(`.host-row[data-host="${host.id}"] .agent-release`);
    // Shown with no Test press, and the words are Rust's.
    await expect(line).toHaveText(host.agentRelease.text);
    await expect(line).toHaveAttribute("data-state", host.agentRelease.state);
    // The colour is Rust's too, and only a host that is behind is amber.
    await expect(line).toHaveCSS("color", rgb(host.agentRelease.color));
    const color = await line.evaluate((el) => getComputedStyle(el).color);
    expect(color === AMBER, host.name).toBe(host.agentRelease.state === "behind");
  }
  expect(await calls(page, "settings_test_host")).toEqual([]);

  // Behind is informational: it names a newer release, it does not demand one.
  expect(byState.behind.agentRelease.text).toContain("available");
});

test("each Sources host row ends with its agent-release line in Rust's colour, amber only for behind (#865)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const AMBER = rgb(settings.hosts.rows.find((h) => h.agentRelease.state === "behind").agentRelease.color);
  await expect(page.locator('.connection-row[data-kind="host"]')).toHaveCount(settings.hosts.rows.length);
  for (const host of settings.hosts.rows) {
    const row = page.locator(`.connection-row[data-connection="host:${host.id}"]`);
    const line = row.locator(".agent-release");
    await expect(line).toHaveCount(1);
    await expect(line).toHaveText(host.agentRelease.text);
    await expect(line).toHaveAttribute("data-state", host.agentRelease.state);
    await expect(line).toHaveCSS("color", rgb(host.agentRelease.color));
    const color = await line.evaluate((el) => getComputedStyle(el).color);
    expect(color === AMBER, host.name).toBe(host.agentRelease.state === "behind");
    // The row's last line, below the feeds.
    expect(await row.locator(".connection-copy > :last-child").evaluate((el) => el.classList.contains("agent-release"))).toBe(true);
  }
  // Only host rows carry one.
  await expect(page.locator('.connection-row:not([data-kind="host"]) .agent-release')).toHaveCount(0);
});

test("a host row says which plans it reports", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const reporting = settings.hosts.rows.filter((h) => h.plans);
  expect(reporting, "the fixture has one host that reports plans").toHaveLength(1);
  for (const host of settings.hosts.rows) {
    await openConnection(page, `host:${host.id}`);
    const row = page.locator(`.host-row[data-host="${host.id}"]`);
    await expect(row).toBeVisible();
    const line = row.locator(".plan-limits");
    if (host.plans) {
      // Rust's sentence and nothing added to it.
      expect(host.plans).toMatch(/^Plan limits: Claude \(.+\), Codex$/);
      await expect(line).toHaveText(host.plans);
      await expect(line).toBeVisible();
      // A long reason wraps inside the row.
      await page.setViewportSize({ width: 480, height: 900 });
      await expect.poll(() => line.evaluate((el) => {
        const r = el.getBoundingClientRect(), box = el.closest(".host-row").getBoundingClientRect();
        return r.left >= box.left && r.right <= box.right + 0.5;
      }), { message: "the line stays inside its row at 480px" }).toBe(true);
      await page.setViewportSize({ width: 1280, height: 900 });
    } else {
      // A host that reports none has no such line, not an empty one.
      await expect(line).toHaveCount(0);
    }
  }
});

test("Add Host names the terminal route that pairs a host over ssh (#865)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await addConnection(page, "host");
  const help = settings.hosts.add.help;
  expect(help).toContain("host add --ssh");
  await expect(page.locator("#settings")).toContainText(help);
});

test("Sources no longer hosts the container group rules editor (#613)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  // The editor moved to the Containers tile's Configure; the payload no longer
  // carries it, so nothing here can render a second copy.
  expect(settings.hosts.rules).toBeUndefined();
  await openConnection(page, "local");
  await expect(page.locator(".rule-row")).toHaveCount(0);
  await expect(page.locator(".btn.add-rule")).toHaveCount(0);
  expect(await calls(page, "settings_add_container_rule")).toEqual([]);
});

test("Test probes that one host and paints the line Rust produced", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "hosts").click();

  const host = settings.hosts.rows[1];
  await openConnection(page, `host:${host.id}`);
  const row = page.locator(`.host-row[data-host="${host.id}"]`);
  await expect(row).toBeVisible();
  const before = await row.boundingBox();
  await row.locator(".test").click();

  // The result string is Rust's (`settings::health_result`) and has no other
  // path to the DOM: the frontend never composes a ✓/✗ line of its own.
  await expect(row.locator(".result")).toHaveText(TEST_RESULT);
  expect(await row.boundingBox()).toEqual(before);
  expect(await calls(page, "settings_test_host")).toEqual([
    { command: "settings_test_host", args: { id: host.id } },
  ]);
  // …and only that row's. A shared result slot is the bug this catches.
  const other = settings.hosts.rows[0];
  await openConnection(page, `host:${other.id}`);
  await expect(page.locator(`.host-row[data-host="${other.id}"] .result`)).toHaveText("");
});

test("a long Test result wraps across the whole row instead of scrolling, and the buttons stay put", async ({ page, baseURL }) => {
  // `settings::health_result`'s sentence for a host the plain-HTTP guard
  // refused (#449), the longest line Test paints.
  const notPaired = "✗ not paired — the cockpit sends the token over plain HTTP only to loopback or " +
    "Tailscale addresses; check this host's certificate and trust it";
  for (const width of [1280, 760]) {
    await page.setViewportSize({ width, height: 900 });
    // A fresh page each pass: a Test result outlives a re-render, so reusing
    // the page would measure `before` with the sentence already laid out.
    const settings = await openSettings(page, baseURL);
    const host = settings.hosts.rows.find((h) => !h.pinned);
    // The real payload for this sentence, `plainRefused` included, so the
    // rebuild it triggers (the refusal note) is part of what is measured.
    await page.evaluate(({ id, notPaired }) => {
      const original = window.__TAURI__.core.invoke;
      window.__TAURI__.core.invoke = async (command, args) =>
        command === "settings_test_host"
          ? { id, result: notPaired, certificateChanged: false, plainRefused: true }
          : original(command, args);
    }, { id: host.id, notPaired });
    await openConnection(page, `host:${host.id}`);
    const row = page.locator(`.host-row[data-host="${host.id}"]`);
    const test = row.locator(".test");
    await expect(test).toBeVisible();
    const before = await test.boundingBox();
    await test.click();
    const result = row.locator(".result");
    await expect(result).toHaveText(notPaired);

    // Every line is on screen: no scroll box of its own…
    const fit = await result.evaluate((el) => ({ scroll: el.scrollHeight, client: el.clientHeight }));
    expect(fit.scroll, `${width}px`).toBeLessThanOrEqual(fit.client);
    // …the sentence has the row's whole width, not a share split with a spacer…
    await expect(row.locator(":scope > .row").first()).toBeVisible();
    const head = await row.locator(":scope > .row").first().boundingBox();
    expect((await result.boundingBox()).width, `${width}px`).toBeGreaterThanOrEqual(head.width - 1);
    // …and growing it moves nothing that comes before it.
    expect(await test.boundingBox(), `${width}px`).toEqual(before);
  }
});

test("Add Host names its three fields with the editor's labels (#864)", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "host");
  // The strings `connections.hostNameLabel` / `hostAddressLabel` /
  // `hostPortLabel` carry, which the host's editor paints too.
  await expect(page.locator("#host-name")).toHaveAccessibleName("Source name");
  await expect(page.locator("#host-address")).toHaveAccessibleName("Address");
  await expect(page.locator("#host-port")).toHaveAccessibleName("Agent port");
  await expect(page.locator("#host-name")).toHaveAttribute("placeholder", /ubu-01/);
});

// The words are Rust's (`settings::host_saved_status`): the save's sentence,
// then the Test line. The longest line `health_result` has is the not-paired one.
const LONG_HOST_STATUS =
  "Saved. ✗ not paired — the cockpit sends the token over plain HTTP only to loopback or " +
  "Tailscale addresses; check this host's certificate and trust it";

test("a long save-and-probe status is fully visible after Save changes", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const host = settings.hosts.rows[0];
  await page.evaluate((status) => { window.__HOST_STATUS__ = status; }, LONG_HOST_STATUS);
  await openConnection(page, `host:${host.id}`);
  await page.locator(".host-save").click();
  const status = page.locator("#settingsStatus");
  await expect(status).toHaveText(LONG_HOST_STATUS);
  expect(
    await status.evaluate((el) => el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight),
    "the status is clipped or needs scrolling"
  ).toBe(true);
  // A wrapped status grows the bar; it must not run under the panel below,
  // at the narrowest width the layout specs use as well as the default.
  for (const width of [1024, 375]) {
    await page.setViewportSize({ width, height: 900 });
    const clear = await page.evaluate(() => {
      const bar = document.querySelector("#settings > .topbar").getBoundingClientRect();
      const text = document.querySelector("#settingsStatus").getBoundingClientRect();
      const shell = document.querySelector("#settings > .settings-shell").getBoundingClientRect();
      return text.bottom <= bar.bottom + 0.5 && bar.bottom <= shell.top + 0.5;
    });
    expect(clear, `status overlaps the panel at ${width}px`).toBe(true);
  }
});

test("Add Host waits for a name and an address, and keeps the token out of the DOM", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "host");

  const add = page.locator(".btn.add");
  await expect(add).toBeDisabled();
  await page.locator("#host-name").fill("smoke-box");
  await expect(add).toBeDisabled();
  await page.locator("#host-address").fill("100.64.0.9");
  await expect(add).toBeEnabled();

  await expect(page.locator("#host-port")).toHaveValue("7878");
  await expect(page.locator("#host-token")).toHaveAttribute("type", "password");
  await page.locator("#host-token").fill("s3cret-agent-token");
  await add.click();

  expect(await calls(page, "settings_add_host")).toEqual([
    {
      command: "settings_add_host",
      args: { name: "smoke-box", address: "100.64.0.9", port: "7878", token: "s3cret-agent-token" },
    },
  ]);
  // The token is handed to Rust and dropped: it must not survive anywhere in
  // the page, neither in the field it was typed into nor in a re-render.
  const leaked = await page.evaluate((token) =>
    [...document.querySelectorAll("input")].some((i) => i.value.includes(token)),
    "s3cret-agent-token"
  );
  expect(leaked, "the agent token stayed in the DOM after the save").toBe(false);
});

test("a typed bearer token goes to Rust at Finish and never comes back", async ({ page, baseURL }) => {
  // OpenClaw's bearer token is a step's key like every other source's, written
  // at Finish and nowhere else, so it is the subject for the claim.
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withoutOpenClaw);
  await addConnection(page, "openclaw");
  const token = page.locator("#walk-secret");
  await expect(token).toHaveAttribute("type", "password");
  await expect(token).toHaveValue("");
  await page.locator("#walk-gatewayUrl").fill("wss://gateway.example");
  await token.fill("sntryu_supersecret");
  await next(page);
  expect(await saves(page), "nothing is applied before Finish").toEqual([]);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toEqual({
    kind: "openclaw", parts: ["gateway"], secret: "sntryu_supersecret",
    inputs: { gatewayUrl: "wss://gateway.example" }, addTile: true,
  });
  expect(await writesOf(page)).toEqual(["settings_save_source"]);
  // Nothing in the payload, and therefore nothing in the page, can echo a
  // stored credential back: the view-model carries a boolean per credential.
  expect(JSON.stringify(settings)).not.toContain("sntryu_");
  await expect(page.locator("body")).not.toContainText("sntryu_supersecret");
});

test("the retired GitHub tab is gone and the account's organizations are edited in its steps", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await expect(page.locator('.nav-item[data-page="github"]')).toHaveCount(0);
  await tab(page, "accounts").click();

  // The fixture's first account watches one org; the second watches none.
  const rows = settings.accounts.rows;
  const watching = rows.find((r) => r.orgs.length > 0);
  const watchingRow = page.locator(`.group[data-account="${watching.id}"]`);
  await expect(watchingRow.locator(`[data-org="${watching.orgs[0]}"]`)).toBeVisible();

  // Typing and removing organizations is the steps' and writes at Finish. The
  // card keeps only #724's discovery offer (`.org-watch`), which deliberately
  // saves on its click.
  await expect(watchingRow.locator(".org-remove, .org-add")).toHaveCount(0);
  expect(await calls(page, "settings_set_account_org")).toEqual([]);
});

// The group labels moved to the GitHub Runners tile's Configure: one editor, beside
// the groups it changes. A second copy here would be two homes for one list.
test("Settings no longer edits runner group labels", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "window").click();
  expect(settings.general.runnerGroupLabels).toBeUndefined();
  await expect(page.locator("[data-runner-group-labels]")).toHaveCount(0);
});

/** Opens the owning account's editor and waits for its discovery to answer:
 *  the search field is disabled until then. */
async function openRepos(page, settings) {
  await tab(page, "accounts").click();
  const { owning } = accountsOf(settings);
  const card = page.locator(`.group[data-account="${owning.id}"]`);
  const field = page.locator(`#repo-search-${owning.id}`);
  return { owning, card, field };
}

const rowsOf = (card) => card.locator(".search-row");
const slugsOf = (card) => rowsOf(card).evaluateAll((rows) => rows.map((row) => row.dataset.pick));

test("repos live under their account card, grouped by owner", async ({ page, baseURL }) => {
  // A second owner on the same account, in the shape Rust groups it.
  const settings = await openSettings(page, baseURL, null, null, null, (s) => {
    const owning = s.accounts.rows.find((row) => row.repos.length > 0);
    const rocket = { slug: "globex/rocket", enabled: true, workflows: "", accountMissing: false };
    owning.repos.push(rocket);
    owning.repoGroups.push({ owner: "globex", label: "globex · 1", repos: [rocket] });
  });
  const { owning, card } = await openRepos(page, settings);
  const groups = owning.repoGroups;
  expect(groups.length, "the fixture must carry two owners").toBe(2);

  // Each owner's heading, then its repos, in Rust's order.
  const sequence = await card.locator(".repo-owner, .repo-row[data-repo]").evaluateAll((els) =>
    els.map((el) => el.dataset.owner ? `# ${el.textContent}` : el.dataset.repo));
  expect(sequence).toEqual(groups.flatMap((g) => [`# ${g.label}`, ...g.repos.map((r) => r.slug)]));
  await expect(card.locator(".repo-owner").first()).toHaveAttribute("data-owner", groups[0].owner);

  // No popup and no button into one.
  await expect(card.locator(".btn.configure-repos")).toHaveCount(0);
  await expect(page.locator(".modal, .modal-scrim")).toHaveCount(0);

  const first = groups[0].repos[0].slug;
  const row = card.locator(`.repo-row[data-repo="${first}"]`);
  const config = row.locator('[data-disclosure="configure"]');
  await expect(config).toBeHidden();
  await row.locator(".btn.configure").click();
  await expect(config).toBeVisible();
  // The disclosure's layout (#620): a 12px indent, an 8px gap, centred rows.
  const layout = await config.evaluate((el) => {
    const css = getComputedStyle(el);
    return { display: css.display, paddingLeft: css.paddingLeft, gap: css.columnGap, alignItems: css.alignItems };
  });
  expect(layout).toEqual({ display: "flex", paddingLeft: "12px", gap: "8px", alignItems: "center" });
  // `input.input` inside the disclosure, not the id: the slug carries a `/`,
  // which a CSS id selector cannot spell unescaped.
  await config.locator("input.input").fill("release.yml, deploy.yml");
  await config.locator("input.input").blur();
  expect(await calls(page, "settings_set_repo_workflows")).toEqual([
    {
      command: "settings_set_repo_workflows",
      args: { slug: first, workflows: "release.yml, deploy.yml" },
    },
  ]);

  // `click`, not `uncheck`: the mutation re-renders the tab from the payload
  // the stub returns (unchanged, by design), so `uncheck`'s own read-back of
  // the checked state would fight the render forever. The assertion that
  // matters is which command the toggle sent.
  await row.locator(".toggle").first().click();
  expect(await calls(page, "settings_set_repo_enabled")).toEqual([
    { command: "settings_set_repo_enabled", args: { slug: first, enabled: false } },
  ]);
});

test("a watched repo's checkbox is named, and its Configure stays open across saves (#862)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, null, null, null, (s) => {
    const owning = s.accounts.rows.find((row) => row.repos.length > 0);
    const rocket = { slug: "globex/rocket", enabled: true, workflows: "", accountMissing: false };
    owning.repos.push(rocket);
    owning.repoGroups.push({ owner: "globex", label: "globex · 1", repos: [rocket] });
  });
  const { owning, card } = await openRepos(page, settings);
  const a = owning.repoGroups[0].repos[0].slug;
  const rowA = card.locator(`.repo-row[data-repo="${a}"]`);
  const rowB = card.locator('.repo-row[data-repo="globex/rocket"]');
  const label = settings.accounts.pollLabel;
  expect(label, "Rust supplies the caption").toBeTruthy();

  // Item 1: the row's checkbox carries Rust's caption, visibly and as its name.
  await expect(rowA.getByRole("checkbox", { name: label })).toHaveCount(1);
  await expect(rowA.locator("label.connection-toggle")).toHaveText(label);

  // Item 2: a save re-renders the card; the open Configure survives it, with
  // the saved value in it.
  const configA = rowA.locator('[data-disclosure="configure"]');
  await rowA.locator(".btn.configure").click();
  await expect(configA).toBeVisible();
  await configA.locator("input.input").fill("release.yml,deploy.yml");
  await configA.locator("input.input").blur();
  expect(await calls(page, "settings_set_repo_workflows")).toHaveLength(1);
  await expect(configA).toBeVisible();
  // Rust's form of the list, not the typed text.
  await expect(configA.locator("input.input")).toHaveValue("release.yml, deploy.yml");

  // Another repo's checkbox saves too, and A stays open.
  await rowB.getByRole("checkbox", { name: label }).click();
  expect(await calls(page, "settings_set_repo_enabled")).toHaveLength(1);
  await expect(configA).toBeVisible();
  await expect(rowB.locator('[data-disclosure="configure"]')).toBeHidden();

  // Closing it with its button sticks across a render too.
  await rowA.locator(".btn.configure").click();
  await expect(configA).toBeHidden();
  await rowB.getByRole("checkbox", { name: label }).click();
  await expect(configA).toBeHidden();
});

test("a repo that left the list comes back with Configure closed (#862)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, null, null, null, (s) => {
    const owning = s.accounts.rows.find((row) => row.repos.length > 0);
    const rocket = { slug: "globex/rocket", enabled: true, workflows: "", accountMissing: false };
    owning.repos.push(rocket);
    owning.repoGroups.push({ owner: "globex", label: "globex · 1", repos: [rocket] });
  });
  const { owning, card } = await openRepos(page, settings);
  const a = owning.repoGroups[0].repos[0].slug;
  const rowA = card.locator(`.repo-row[data-repo="${a}"]`);
  const configA = rowA.locator('[data-disclosure="configure"]');
  await rowA.locator(".btn.configure").click();
  await expect(configA).toBeVisible();

  // The payload without A, as after a Delete (or an untrack from the search).
  const without = structuredClone(settings);
  const row = without.accounts.rows.find((r) => r.id === owning.id);
  row.repos = row.repos.filter((r) => r.slug !== a);
  row.repoGroups.forEach((g) => { g.repos = g.repos.filter((r) => r.slug !== a); });
  row.repoGroups = row.repoGroups.filter((g) => g.repos.length > 0);
  await page.evaluate((answer) => { window.__ANSWER__ = answer; }, { status: "Saved.", settings: without });
  await configA.locator(".repo-delete").click();
  await expect(rowA).toHaveCount(0);

  // It returns: closed, not remembered as open.
  await page.evaluate((answer) => { window.__ANSWER__ = answer; }, { status: "Saved.", settings });
  await card.locator('.repo-row[data-repo="globex/rocket"]').getByRole("checkbox").click();
  await expect(rowA).toHaveCount(1);
  await expect(configA).toBeHidden();
});

test("an unattributed repo's Configure stays open across its saves (#862)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const orphan = settings.accounts.unattributed[0];
  expect(orphan, "the fixture has no unattributed repo").toBeTruthy();
  await tab(page, "sources").click();
  await page.locator(".connection-orphans").click();
  const row = page.locator(`.repo-row[data-repo="${orphan.slug}"]`);
  const config = row.locator('[data-disclosure="configure"]');
  await row.locator(".btn.configure").click();
  await expect(config).toBeVisible();
  await config.locator("input.input").fill("a.yml,b.yml");
  await config.locator("input.input").blur();
  expect(await calls(page, "settings_set_repo_workflows")).toHaveLength(1);
  await expect(config).toBeVisible();
  await expect(config.locator("input.input")).toHaveValue("a.yml, b.yml");
});

test("a repo re-homed to unattributed and adopted back comes back with Configure closed (#862)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, null, null, null, (s) => {
    const owning = s.accounts.rows.find((row) => row.repos.length > 0);
    const rocket = { slug: "globex/rocket", enabled: true, workflows: "", accountMissing: false };
    owning.repos.push(rocket);
    owning.repoGroups.push({ owner: "globex", label: "globex · 1", repos: [rocket] });
  });
  const { owning, card } = await openRepos(page, settings);
  expect(settings.accounts.accountOptions.length).toBeGreaterThan(0);
  const a = owning.repoGroups[0].repos[0].slug;
  const rowA = card.locator(`.repo-row[data-repo="${a}"]`);
  const configA = rowA.locator('[data-disclosure="configure"]');
  await rowA.locator(".btn.configure").click();
  await expect(configA).toBeVisible();

  // Re-homed to Unattributed: off this card, onto the unattributed list.
  const rehomed = structuredClone(settings);
  const row = rehomed.accounts.rows.find((r) => r.id === owning.id);
  const moved = row.repos.find((r) => r.slug === a);
  row.repos = row.repos.filter((r) => r.slug !== a);
  row.repoGroups.forEach((g) => { g.repos = g.repos.filter((r) => r.slug !== a); });
  row.repoGroups = row.repoGroups.filter((g) => g.repos.length > 0);
  rehomed.accounts.unattributed.push({ ...moved, accountMissing: false });
  await page.evaluate((answer) => { window.__ANSWER__ = answer; }, { status: "Saved.", settings: rehomed });
  await configA.locator("select").selectOption("");
  await expect(rowA).toHaveCount(0);

  // Adopted back onto this card (as the search tick's Adopt answers).
  await page.evaluate((answer) => { window.__ANSWER__ = answer; }, { status: "Saved.", settings });
  await card.locator('.repo-row[data-repo="globex/rocket"]').getByRole("checkbox").click();
  await expect(rowA).toHaveCount(1);
  await expect(configA).toBeHidden();
});

/**
 * The search that replaced the Configure repos… modal: matches as you type
 * over ~900 repos, the match in bold, the row badges the picker carried, and
 * the untrack two-step exactly when Rust sent a consequence.
 */
test("searching lists matches as you type and two-steps a costly untrack", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { owning, card, field } = await openRepos(page, settings);
  const t = settings.accounts;
  await expect(field).toBeEnabled();
  await expect(field).toHaveAttribute("placeholder", t.searchPlaceholder);
  await expect(page.locator(`label[for="repo-search-${owning.id}"]`)).toHaveText(t.searchLabel);
  await expect(rowsOf(card), "an empty box lists nothing").toHaveCount(0);

  await field.fill("claims");
  await expect(rowsOf(card)).toHaveCount(5);
  await expect(card.locator(".search-row b")).toHaveText(Array(5).fill("claims"));
  await expect(rowsOf(card).first().locator(".slug")).toHaveText("acme/claims-api");
  await expect(card.locator(".search-count")).toHaveText(`5 of ${GRANTED.length} match`);

  // Watched by the other account: named, and not this card's to tick.
  const foreign = card.locator('[data-pick="acme/claims-web"]');
  await expect(foreign).toContainText(t.fetchedByLabel);
  await expect(foreign).toContainText("personal");
  await expect(foreign.locator(".toggle")).toBeDisabled();

  await card.locator('[data-pick="acme/claims-api"] .toggle').click();
  expect(await calls(page, "settings_set_repo_tracked")).toEqual([
    { command: "settings_set_repo_tracked", args: { id: owning.id, slug: "acme/claims-api", tracked: true } },
  ]);

  await field.fill("vault");
  await expect(card.locator('[data-pick="acme/legacy-vault"]')).toContainText(t.archivedLabel);

  // This account's own: ticked and marked, and unticking waits for the
  // operator's answer to Rust's sentence, verbatim.
  await field.fill("gadget");
  const watched = card.locator('[data-pick="acme/gadget"]');
  await expect(watched.locator(".toggle")).toBeChecked();
  await expect(watched).toContainText(t.watchingLabel);
  const confirm = watched.locator('[data-confirm="untrack"]');
  await expect(confirm).toBeHidden();
  await watched.locator(".toggle").click();
  await expect(confirm).toBeVisible();
  await expect(confirm.locator(".confirm")).toHaveText(untrackPrompt("acme/gadget"));
  expect((await calls(page, "settings_set_repo_tracked")).length).toBe(1);
  await expect(confirm.locator(".btn.untrack-proceed")).toHaveText(t.untrackLabel);
  await confirm.locator(".btn.untrack-proceed").click();
  expect((await calls(page, "settings_set_repo_tracked")).at(-1)).toEqual({
    command: "settings_set_repo_tracked",
    args: { id: owning.id, slug: "acme/gadget", tracked: false },
  });
});

test("a query matching more than fifty says how many more", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { card, field } = await openRepos(page, settings);
  await field.fill("svc");
  await expect(rowsOf(card)).toHaveCount(50);
  await expect(card.locator(".search-more")).toHaveText("850 more match — keep typing");
});

test("a full owner/name that isn't listed offers Add by name", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { owning, card, field } = await openRepos(page, settings);
  // A listed repo is ticked, not added. The row first, so the answer has
  // landed before the absence is asserted.
  await field.fill("acme/claims-api");
  await expect(card.locator('[data-pick="acme/claims-api"]')).toBeVisible();
  await expect(card.locator(".btn.repo-add"), "a listed repo offers no add").toHaveCount(0);
  await field.fill("globex/ledger");
  const add = card.locator(".btn.repo-add");
  await expect(add).toHaveText("Add globex/ledger by name");
  await add.click();
  expect(await calls(page, "settings_add_repo")).toEqual([
    { command: "settings_add_repo", args: { slug: "globex/ledger", accountId: owning.id } },
  ]);
  // Submitted, so cleared, as the old slug field was.
  await expect(field).toHaveValue("");
});

test("ticking a result keeps the query and raises no unsaved prompt", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { card, field } = await openRepos(page, settings);
  await field.fill("claims");
  await card.locator('[data-pick="acme/claims-api"] .toggle').click();
  await expect.poll(async () => (await calls(page, "settings_set_repo_tracked")).length).toBe(1);
  // The mutation re-renders the card; the box and its results come back.
  await expect(field).toHaveValue("claims");
  await expect(rowsOf(card)).toHaveCount(5);
  // A query is not an edit, so leaving asks nothing.
  await goToPage(page, "sources");
  await expect(page.locator(".connection-row").first()).toBeVisible();
  await expect(page.locator("#settingsConfirm")).toBeHidden();
});

test("a slow reply for an older query never overwrites the newer one", async ({ page, baseURL }) => {
  const settings = await fixture(baseURL, "sample-settings.json");
  const answer = searchOver(settings);
  const slowFirst = async (args) => {
    if (args.query === "cl") await new Promise((resolve) => setTimeout(resolve, 300));
    return answer(args);
  };
  await openSettings(page, baseURL, null, null, null, null, slowFirst);
  const { card, field } = await openRepos(page, settings);
  await expect(field).toBeEnabled();
  await field.fill("cl");
  await field.fill("claims");
  await expect(rowsOf(card)).toHaveCount(5);
  await page.waitForTimeout(400);
  expect(await slugsOf(card)).toEqual([
    "acme/claims-api", "acme/claims-batch", "acme/claims-docs", "acme/claims-etl", "acme/claims-web",
  ]);
  await expect(card.locator(".search-count")).toHaveText(`5 of ${GRANTED.length} match`);
});

test("a failed discovery says why instead of an empty list", async ({ page, baseURL }) => {
  const reason = "GitHub refused this account's token. Replace it in this account's settings.";
  const settings = await openSettings(page, baseURL, null, null, { id: "any", reason });
  const { card, field } = await openRepos(page, settings);
  await expect(card.locator("p.confirm", { hasText: reason })).toBeVisible();
  await expect(card).not.toContainText(settings.accounts.discoverPendingLabel);
  // Still open: a full owner/name can be added without the list.
  await expect(field).toBeEnabled();
});

test("a discovery call that never answers says so instead of loading forever", async ({ page, baseURL }) => {
  const refused = async () => { throw new Error("the IPC call was refused"); };
  const settings = await openSettings(page, baseURL, null, null, refused);
  const { card } = await openRepos(page, settings);
  await expect(card.locator("p.confirm", { hasText: settings.accounts.discoverFailedLabel })).toBeVisible();
  await expect(card).not.toContainText(settings.accounts.discoverPendingLabel);
});

test("the search box says it is loading until discovery answers", async ({ page, baseURL }) => {
  const settings = await fixture(baseURL, "sample-settings.json");
  const answer = defaultDiscovery(settings);
  const slow = async (args) => {
    await new Promise((resolve) => setTimeout(resolve, 300));
    return answer(args);
  };
  await openSettings(page, baseURL, null, null, slow);
  const { card, field } = await openRepos(page, settings);
  await expect(field).toBeDisabled();
  await expect(card.locator(".repo-search-note")).toHaveText(settings.accounts.discoverPendingLabel);
  await expect(field).toBeEnabled();
  await expect(card.locator(".repo-search-note")).toHaveText(`This token can read ${GRANTED.length} repos`);
  // Opening the editor asks once, and the re-render that follows doesn't ask again.
  expect((await calls(page, "settings_discover_repos")).length).toBe(1);
});

test("arrow keys and Enter toggle the highlighted result; Escape clears", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { owning, card, field } = await openRepos(page, settings);
  await field.fill("claims");
  await expect(rowsOf(card)).toHaveCount(5);
  await field.press("ArrowDown");
  await expect(rowsOf(card).nth(0)).toHaveAttribute("data-active", "true");
  await field.press("ArrowDown");
  await expect(rowsOf(card).nth(1)).toHaveAttribute("data-active", "true");
  await expect(card.locator('.search-row[data-active="true"]')).toHaveCount(1);
  await field.press("ArrowUp");
  await field.press("ArrowDown");
  await field.press("Enter");
  await expect.poll(() => calls(page, "settings_set_repo_tracked")).toEqual([
    { command: "settings_set_repo_tracked", args: { id: owning.id, slug: "acme/claims-batch", tracked: true } },
  ]);
  // The re-render hands the box its focus back, caret at the end.
  await expect(field).toBeFocused();
  await expect(field).toHaveValue("claims");
  await field.press("Escape");
  await expect(field).toHaveValue("");
  await expect(rowsOf(card)).toHaveCount(0);
});

test("discovered organizations are offered on the card", async ({ page, baseURL }) => {
  const settings = await fixture(baseURL, "sample-settings.json");
  const { owning } = accountsOf(settings);
  const discover = {
    id: owning.id,
    total: 3,
    totalLabel: "This token can read 3 repos",
    truncatedNote: "the walk was cut short",
    orgs: [
      { name: "acme", selected: true, selectedBy: null },
      { name: "beta", selected: false, selectedBy: null },
      { name: "gamma", selected: false, selectedBy: "personal" },
    ],
    reason: null,
  };
  await openSettings(page, baseURL, null, null, discover);
  const { card } = await openRepos(page, settings);
  await expect(card, "a cut walk says so").toContainText(discover.truncatedNote);
  const orgs = card.locator(`[data-orgs="${owning.id}"]`);
  await expect(orgs.locator('[data-discovered-org="acme"]'), "already watched").toHaveCount(0);
  const gamma = orgs.locator('[data-discovered-org="gamma"]');
  await expect(gamma).toContainText(settings.accounts.watchedByLabel);
  await expect(gamma).toContainText("personal");
  await expect(gamma.locator(".org-watch")).toHaveCount(0);
  await orgs.locator('[data-discovered-org="beta"] .btn.org-watch').click();
  expect(await calls(page, "settings_set_account_org")).toEqual([
    { command: "settings_set_account_org", args: { id: owning.id, org: "beta", selected: true } },
  ]);
});

/** #863: another account's repo in this account's search moves here from the
 *  row. The search answer is a snapshot that still says "fetched by personal"
 *  after the move; the live view is what flips the row. */
test("a repo another account fetches can be fetched with this account from its search row (#863)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { owning, card, field } = await openRepos(page, settings);
  const t = settings.accounts;
  expect(t.fetchHereLabel, "Rust words the button").toBeTruthy();

  await field.fill("claims-web");
  const row = card.locator('[data-pick="acme/claims-web"]');
  await expect(row).toContainText(t.fetchedByLabel);
  await expect(row.locator(".toggle")).toBeDisabled();
  await expect(row.locator(".fetch-here")).toHaveText(t.fetchHereLabel);
  // A row nobody fetches carries no such button.
  await field.fill("claims-api");
  await expect(card.locator('[data-pick="acme/claims-api"] .fetch-here')).toHaveCount(0);
  await field.fill("claims-web");
  await expect(row.locator(".fetch-here")).toBeVisible();

  // Rust's answer: the repo is now this account's.
  const moved = structuredClone(settings);
  const mine = moved.accounts.rows.find((r) => r.id === owning.id);
  const repo = { slug: "acme/claims-web", enabled: true, workflows: "", accountMissing: false };
  mine.repos.push(repo);
  mine.repoGroups.push({ owner: "acme", label: "acme · 1", repos: [repo] });
  await page.evaluate((answer) => { window.__ANSWER__ = answer; }, { status: "Saved.", settings: moved });
  await row.locator(".fetch-here").click();
  expect(await calls(page, "settings_set_repo_account")).toEqual([
    { command: "settings_set_repo_account", args: { slug: "acme/claims-web", accountId: owning.id } },
  ]);

  const after = card.locator('.search-row[data-pick="acme/claims-web"]');
  await expect(after).toContainText(t.watchingLabel);
  await expect(after).not.toContainText(t.fetchedByLabel);
  await expect(after.locator(".toggle")).toBeEnabled();
  await expect(after.locator(".toggle")).toBeChecked();
  await expect(after.locator(".fetch-here")).toHaveCount(0);
  // The button that asked is gone; focus goes to the row's new state rather
  // than to the page (WebKit clears it on the press, and Chromium would not).
  await expect(after.locator(".toggle")).toBeFocused();
});

/** #863: a watched organization is dropped from the card, and focus stays in
 *  the list: the org that took its place, then the one before, then the
 *  heading when none is left. */
test("a watched organization is dropped from the card with Unwatch (#863)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, null, null, null, (s) => {
    const owning = s.accounts.rows.find((row) => row.repos.length > 0);
    owning.orgs = ["acme", "beta", "gamma"];
  });
  const { owning, card } = await openRepos(page, settings);
  const t = settings.accounts;
  const orgs = card.locator(`[data-orgs="${owning.id}"]`);
  const answer = (names) => {
    const next = structuredClone(settings);
    next.accounts.rows.find((r) => r.id === owning.id).orgs = names;
    return page.evaluate((a) => { window.__ANSWER__ = a; }, { status: "Saved.", settings: next });
  };
  await expect(orgs.locator('[data-org="beta"] .org-unwatch')).toHaveText(t.orgRemoveButtonLabel);
  // The existing guard on the other class names stays true.
  await expect(card.locator(".org-add, .org-remove, .rename, .replace-token, .btn.remove-ask")).toHaveCount(0);

  await answer(["acme", "gamma"]);
  await orgs.locator('[data-org="beta"] .org-unwatch').click();
  expect(await calls(page, "settings_set_account_org")).toEqual([
    { command: "settings_set_account_org", args: { id: owning.id, org: "beta", selected: false } },
  ]);
  await expect(orgs.locator('[data-org="beta"]')).toHaveCount(0);
  await expect(orgs.locator('[data-org="gamma"] .org-unwatch'), "the org that took its place").toBeFocused();

  await answer(["acme"]);
  await orgs.locator('[data-org="gamma"] .org-unwatch').click();
  await expect(orgs.locator('[data-org="gamma"]')).toHaveCount(0);
  await expect(orgs.locator('[data-org="acme"] .org-unwatch'), "the one before it, none after").toBeFocused();

  await answer([]);
  await orgs.locator('[data-org="acme"] .org-unwatch').click();
  await expect(orgs.locator("[data-org]")).toHaveCount(0);
  await expect(orgs).toContainText(t.noOrgsLabel);
  await expect(orgs.locator(`[data-orgs-heading="${owning.id}"]`), "the heading when the list empties").toBeFocused();
});

/** #863: the bulk re-home. One command, off until the operator picks, and the
 *  list empties on Rust's answer. */
test("Fetch all with… re-homes the whole unattributed list in one call (#863)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const t = settings.accounts;
  expect(t.unattributed.length).toBeGreaterThan(0);
  await tab(page, "sources").click();
  await page.locator(".connection-orphans").click();

  const picker = page.locator("#fetch-all-account");
  const fetchAll = page.locator(".btn.fetch-all");
  await expect(fetchAll).toHaveText(t.fetchAllLabel);
  await expect(picker, "nothing is preselected").toHaveValue("");
  await expect(picker.locator("option").first()).toHaveText(t.fetchAllOptions[0].label);
  await expect(picker.locator("option")).toHaveCount(t.fetchAllOptions.length);
  await expect(fetchAll).toBeDisabled();

  const chosen = t.fetchAllOptions.find((option) => option.value);
  await picker.selectOption(chosen.value);
  await expect(fetchAll).toBeEnabled();
  await picker.selectOption("");
  await expect(fetchAll).toBeDisabled();
  await picker.selectOption(chosen.value);

  const moved = structuredClone(settings);
  moved.accounts.unattributed = [];
  await page.evaluate((a) => { window.__ANSWER__ = a; }, {
    status: `Moved ${t.unattributed.length} repos to ${chosen.label}.`, settings: moved,
  });
  await fetchAll.click();
  expect(await calls(page, "settings_set_repos_account")).toEqual([
    { command: "settings_set_repos_account", args: { accountId: chosen.value } },
  ]);
  await expect(page.locator(".repo-row")).toHaveCount(0);
  await expect(page.locator("#settingsStatus")).toHaveText(`Moved ${t.unattributed.length} repos to ${chosen.label}.`);
  await expect(page.locator(".btn.fetch-all"), "nothing left to move").toHaveCount(0);
  await expect(page.locator("[data-unattributed-heading]"), "the heading takes focus when the list empties").toBeFocused();
});

/**
 * The picker half of #292, relocated with the Portfolio tab's retirement.
 *
 * A repo added while exactly one account exists is attributed to it in Rust
 * and never reaches this control as a question. A repo that arrives
 * unattributed sits in its own section, and the Fetched-by picker (behind
 * Configure) is what resolves it — showing that state honestly rather than
 * pre-selecting the first account, which is the guess the whole change exists
 * to refuse.
 */
test("the unattributed section offers the picker, and a card's repo can be re-homed", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "accounts").click();

  const t = settings.accounts;
  const { owning } = accountsOf(settings);
  const attributed = owning.repos[0];
  const orphan = t.unattributed[0];
  expect(orphan, "the fixture has no unattributed repo").toBeTruthy();

  const configOf = async (slug) => {
    const row = page.locator(`.repo-row[data-repo="${slug}"]`);
    await row.locator(".btn.configure").click();
    return row.locator("select.input");
  };

  await tab(page, "sources").click();
  await page.locator(".connection-orphans").click();
  const orphanPicker = await configOf(orphan.slug);
  await expect(
    orphanPicker,
    "an unattributed repo shows the unattributed option, not the first account"
  ).toHaveValue("");
  // Every account, plus that option.
  await expect(orphanPicker.locator("option")).toHaveCount(t.accountOptions.length);

  const chosen = t.accountOptions.find((option) => option.value);
  await orphanPicker.selectOption(chosen.value);
  expect(await calls(page, "settings_set_repo_account")).toEqual([
    {
      command: "settings_set_repo_account",
      args: { slug: orphan.slug, accountId: chosen.value },
    },
  ]);

  // …and back the other way: a card's repo starts on its own account, and the
  // empty option is `null` on the wire — Rust's "unattributed" rather than an
  // id of no characters.
  await openAccountCard(page, owning.id);
  const cardPicker = await configOf(attributed.slug);
  await expect(cardPicker).toHaveValue(owning.id);
  await cardPicker.selectOption("");
  expect(await calls(page, "settings_set_repo_account")).toContainEqual({
    command: "settings_set_repo_account",
    args: { slug: attributed.slug, accountId: null },
  });
});

/** The two accounts the fixture carries: one with a token and repos depending
 *  on it, one with neither. Named by what they are *for* rather than by index,
 *  so a fixture reordering fails loudly here instead of quietly asserting the
 *  wrong row. */
const accountsOf = (settings) => {
  const rows = settings.accounts.rows;
  const owning = rows.find((row) => row.repos.length > 0);
  const spare = rows.find((row) => row.repos.length === 0);
  expect(owning, "the fixture has no account with repos attributed").toBeTruthy();
  expect(spare, "the fixture has no account with nothing attributed").toBeTruthy();
  return { owning, spare };
};

test("Accounts lists every account with its credential badge and what it fetches", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "accounts").click();

  const t = settings.accounts;
  await expect(page.locator(".group[data-account]")).toHaveCount(1);
  const { owning, spare } = accountsOf(settings);

  const first = page.locator(`.group[data-account="${owning.id}"]`);
  await expect(first.locator(".group-hdr")).toHaveText(owning.label);
  await expect(first.locator(".dim").first()).toHaveText(owning.vendorLabel);
  // The slugs themselves, on the card that removes them.
  for (const repo of owning.repos) await expect(first).toContainText(repo.slug);
  await expect(first.locator(".badge-ok")).toHaveText(t.tokenStoredLabel);

  // An account with no token yet says so — `stored: false` is a fact the
  // payload carries, not a key it omits.
  await openAccountCard(page, spare.id);
  const second = page.locator(`.group[data-account="${spare.id}"]`);
  await expect(second.locator(".badge-dim")).toHaveText(t.noTokenLabel);
  await expect(second).toContainText(t.noReposLabel);
});

// MARK: GitHub accounts' steps: a token and a name, then the organizations, keyed by account

const accountRow = (settings, id) => settings.connections.rows.find((row) => row.entityId === id);
const walkWrites = async (page) =>
  (await writesOf(page)).filter((command) => command !== "settings_view");

/**
 * Removing an account leaves its repos tracked but unattributed, so the repos
 * are named *before* the removal rather than discovered after it. Remove source
 * sits on the account's own steps, and its Ready step carries Rust's sentence;
 * nothing is sent until Finish.
 */
test("removing an account that repos depend on names them and waits for Remove", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { owning, spare } = accountsOf(settings);
  await openAccountSteps(page, owning.id);
  await page.locator(".walk-remove").click();
  await expect(stepHeading(page)).toHaveText(removeHeading(settings.connections.walkLabels, accountRow(settings, owning.id).walk.removeName));
  // Rust's sentence, verbatim — this file writes none of it.
  await expect(page.locator(".walk")).toContainText(accountRow(settings, owning.id).walk.removeHelp);
  expect(await walkWrites(page), "nothing may be removed before Finish").toEqual([]);
  await page.locator(".walk-finish").click();
  expect(await saves(page)).toEqual([
    {
      command: "settings_save_source",
      args: { kind: "account", row: owning.id, parts: [], secret: null, addTile: true },
    },
  ]);
  // Only that account: the other account's row was never named.
  expect(JSON.stringify(await saves(page))).not.toContain(spare.id);
});

/** An account nothing depends on says the generic sentence, not a warning. */
test("an account nothing depends on is removed with the plain sentence", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { spare } = accountsOf(settings);
  await openAccountSteps(page, spare.id);
  await page.locator(".walk-remove").click();
  await expect(page.locator(".walk")).toContainText(settings.connections.walkLabels.removeHelp);
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args).toMatchObject({ kind: "account", row: spare.id, parts: [] });
});

test("Add source → GitHub creates an account only at Finish, with its token and organizations", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await addConnection(page, "account");
  const entry = settings.connections.catalog.find((item) => item.kind === "account");
  await expect(stepLine(page)).toHaveText("GitHub · step 1 of 3");
  await expect(page.locator(".walk-pick"), "both parts are always set up").toHaveCount(0);
  await expect(page.locator(".walk-remove"), "a new account has nothing to remove").toHaveCount(0);
  await expect(page.locator(".walk-card"), "a new account has no card yet").toHaveCount(0);
  await expect(stepHeading(page)).toHaveText(entry.walk.parts[0].title);

  // A token is required to continue, and nothing is written for typing it.
  await page.locator("#walk-name").fill("personal-2");
  await next(page);
  await expect(page.locator(".walk-problem")).toBeVisible();
  await page.locator("#walk-secret").fill("ghp_secret");
  await next(page);
  await expect(stepHeading(page)).toHaveText(entry.walk.parts[1].title);
  await page.locator("#walk-orgs").fill("acme, globex");
  await next(page);
  await expect(stepHeading(page)).toHaveText(settings.connections.walkLabels.readyHeading);
  expect(await walkWrites(page), "nothing is applied before Finish").toEqual([]);

  await page.locator(".walk-finish").click();
  expect(await saves(page)).toEqual([
    {
      command: "settings_save_source",
      args: {
        kind: "account", row: null, parts: ["token", "orgs"], secret: "ghp_secret",
        inputs: { name: "personal-2", orgs: "acme, globex" }, addTile: true,
      },
    },
  ]);
  // The token is written through the one save, never `settings_save_account`
  // or any other command.
  expect(await walkWrites(page)).toEqual(["settings_save_source"]);
});

test("Back and Cancel leave nothing written for a new account or an existing one", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { owning } = accountsOf(settings);

  await addConnection(page, "account");
  await page.locator("#walk-name").fill("draft");
  await page.locator("#walk-secret").fill("ghp_draft");
  await next(page);
  await page.locator("#walk-orgs").fill("draft-org");
  await page.locator(".walk-back").click();
  await expect(page.locator("#walk-name")).toHaveValue("draft");
  await next(page);
  await next(page);
  await page.locator(".walk-back").click();
  await page.locator(".walk-cancel").click();
  // Typed values are not thrown away unasked.
  await page.locator("#settingsConfirm .discard").click();
  await expect(page.locator(".walk")).toHaveCount(0);

  await openAccountSteps(page, owning.id);
  await page.locator("#walk-name").fill("renamed");
  await next(page);
  await page.locator("#walk-orgs").fill("someone-elses");
  await page.locator(".walk-back").click();
  await page.locator(".walk-cancel").click();
  // Typed values are not thrown away unasked.
  await page.locator("#settingsConfirm .discard").click();

  expect(await walkWrites(page), "no account, token or organization change").toEqual([]);
  expect(await calls(page, "settings_set_account_org")).toEqual([]);
});

test("an existing account's row opens its own card; Token and organizations… opens steps filled from that account only", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { owning, spare } = accountsOf(settings);

  await openAccountSteps(page, owning.id);
  await expect(page.locator("#walk-name")).toHaveValue(owning.label);
  await expect(page.locator(".walk-stored")).toBeVisible();
  await expect(page.locator(".walk-remove")).toBeVisible();
  await next(page);
  await expect(page.locator("#walk-orgs")).toHaveValue(owning.orgs.join(", "));
  await page.locator("#walk-orgs").fill(`${owning.orgs.join(", ")}, zeta`);
  await next(page);
  await page.locator(".walk-finish").click();
  const [first] = await saves(page);
  expect(first.args).toEqual({
    kind: "account", row: owning.id, parts: ["token", "orgs"], secret: null,
    inputs: { name: owning.label, orgs: `${owning.orgs.join(", ")}, zeta` }, addTile: true,
  });

  // The card Finish lands on is this account's; opening the other account's row
  // afterwards starts from that account, not from the draft just finished.
  await expect(page.locator(`.group[data-account="${owning.id}"]`)).toBeVisible();
  await goToPage(page, "sources");
  await openAccountSteps(page, spare.id);
  await expect(page.locator("#walk-name")).toHaveValue(spare.label);
  await expect(page.locator(".walk-stored"), "this account has no token").toHaveCount(0);
  await page.locator("#walk-secret").fill("ghp_spare");
  await next(page);
  await expect(page.locator("#walk-orgs")).toHaveValue(spare.orgs.join(", "));
  await next(page);
  await page.locator(".walk-finish").click();
  const second = (await saves(page))[1];
  expect(second.args.row).toBe(spare.id);
  expect(second.args.secret).toBe("ghp_spare");
  expect(second.args.inputs.orgs).toBe(spare.orgs.join(", "));
});

test("two accounts are set up one after the other without either's steps touching the other", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  for (const [name, token, orgs] of [["first", "ghp_one", "acme"], ["second", "ghp_two", ""]]) {
    await addConnection(page, "account");
    await expect(page.locator("#walk-name"), "a new account starts empty").toHaveValue("");
    await page.locator("#walk-name").fill(name);
    await page.locator("#walk-secret").fill(token);
    await next(page);
    await expect(page.locator("#walk-orgs")).toHaveValue("");
    await page.locator("#walk-orgs").fill(orgs);
    await next(page);
    await page.locator(".walk-finish").click();
    await expect(page.locator(".walk")).toHaveCount(0);
    await goToPage(page, "sources");
  }
  const [one, two] = await saves(page);
  expect(one.args).toMatchObject({ row: null, secret: "ghp_one", inputs: { name: "first", orgs: "acme" } });
  expect(two.args).toMatchObject({ row: null, secret: "ghp_two", inputs: { name: "second", orgs: "" } });
});

test("a refusal at Finish keeps the account's steps open with what was typed", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await page.evaluate((view) => {
    window.__SAVE_SOURCE__ = { status: "Skipped — an account with that name already exists.", settings: view, saved: false };
  }, settings);
  await addConnection(page, "account");
  await page.locator("#walk-name").fill("taken");
  await page.locator("#walk-secret").fill("ghp_x");
  await next(page);
  await page.locator("#walk-orgs").fill("acme");
  await next(page);
  await page.locator(".walk-finish").click();
  await expect(page.locator("#settingsStatus")).toHaveText("Skipped — an account with that name already exists.");
  await expect(page.locator(".walk-finish")).toBeEnabled();
  // Back shows what was typed, and the token is still held for the next Finish.
  await page.locator(".walk-back").click();
  await expect(page.locator("#walk-orgs")).toHaveValue("acme");
  await page.locator(".walk-back").click();
  await expect(page.locator("#walk-name")).toHaveValue("taken");
  await expect(page.locator("#walk-secret")).toHaveValue("ghp_x");
});

test("the card's token badge says Not read when the credential store did not answer", async ({ page, baseURL }) => {
  const edit = (view) => {
    const row = view.accounts.rows[0];
    row.stored = false;
    row.unread = true;
  };
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, edit);
  const id = settings.accounts.rows[0].id;
  await openAccountCard(page, id);
  const card = page.locator(`.group[data-account="${id}"]`);
  await expect(card.locator(".badge-dim")).toHaveText(settings.accounts.notReadLabel);
  await expect(card.locator(".badge-ok")).toHaveCount(0);
  await expect(card).not.toContainText(settings.accounts.noTokenLabel);
});

test("a saved account's row opens its card, and pausing from it is two clicks", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { owning } = accountsOf(settings);
  await openConnection(page, `account:${owning.id}`);
  const card = page.locator(`.group[data-account="${owning.id}"]`);
  await expect(card).toBeVisible();
  await expect(page.locator(".walk")).toHaveCount(0);
  for (const repo of owning.repos) await expect(card).toContainText(repo.slug);
  const monitor = card.getByLabel(settings.connections.monitorLabel);
  await expect(monitor).toBeVisible();
  await monitor.click();
  expect(await calls(page, "settings_set_account_enabled")).toEqual([
    { command: "settings_set_account_enabled", args: { id: owning.id, enabled: false } },
  ]);
});

test("the card keeps repo tracking and reaches the steps and back", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const { owning } = accountsOf(settings);
  await openConnection(page, `account:${owning.id}`);
  const card = page.locator(`.group[data-account="${owning.id}"]`);
  await expect(card).toBeVisible();
  // What the steps own is not editable here.
  await expect(card.locator(".org-add, .org-remove, .rename, .replace-token, .btn.remove-ask")).toHaveCount(0);
  await expect(card.locator(`#account-org-${owning.id}`)).toHaveCount(0);
  await card.locator(".edit-account").click();
  await expect(page.locator("#walk-name")).toHaveValue(owning.label);
  await page.locator(".walk-card").click();
  await expect(card).toBeVisible();
  await expect(page.locator(".walk")).toHaveCount(0);
});

// MARK: Azure Cost's steps: two parts, no key, and inputs a ticked part must have

/** A store where Azure Cost is not added, whatever the fixture holds. */
function withoutAzure(settings) {
  const entry = catalogEntry(settings, "azure");
  for (const part of entry.walk.parts) {
    part.on = false;
    for (const input of part.inputs) input.value = "";
  }
  entry.walk.tile.present = false;
  settings.connections.rows = settings.connections.rows.filter((row) => row.kind !== "azure");
}

/** Every command sent that is not a known read: the stub answers any unknown
 *  command with "Saved.", so a stray write of any name (`dashboard_save`,
 *  `settings_set_account_enabled`, `panel_interval_save`...) would otherwise pass
 *  unseen. A Finish on Azure Cost's steps must leave exactly
 *  `["settings_save_source"]`, and Back and Cancel `[]`. */
const READS = new Set([
  "cockpit", "dashboard_view", "settings_view", "settings_test_host",
  // Asked once at boot for the window's title bar (app.js, `title_bar.rs`).
  "window_chrome",
  // The panels' own reads, which the overview polls under Settings.
  "containers", "repos", "runners", "ai_usage", "usage", "azure_cost", "actions_billing",
  "services", "crons", "openclaw",
  "settings_probe_status_vendor", "settings_probe_host_certificate",
  "settings_discover_repos", "settings_search_repos",
]);
const writesOf = (page) =>
  page.evaluate(
    (reads) => window.__CALLS__.map((call) => call.command).filter((command) => !reads.includes(command)),
    [...READS],
  );

test("Azure Cost asks which parts, then each picked part's values, and never for a key", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withoutAzure);
  const entry = catalogEntry(settings, "azure");
  const labels = settings.connections.walkLabels;
  await addConnection(page, "azure");

  await expect(stepHeading(page)).toHaveText(labels.pickHeading);
  await expect(page.locator(".walk-pick")).toHaveCount(2);
  await expect(page.locator(".walk-next"), "nothing to set up yet").toBeDisabled();
  await pick(page, "export").locator("input").check();
  await pick(page, "budget").locator("input").check();
  await expect(stepLine(page)).toHaveText("Azure Cost · step 1 of 4");
  await next(page);

  await expect(stepHeading(page)).toHaveText(partOf(entry, "export").title);
  await expect(page.locator("#walk-secret"), "the az CLI session signs each read").toHaveCount(0);
  await expect(page.locator('[data-secret]'), "no Save that writes before Finish").toHaveCount(0);
  await page.locator("#walk-account").fill("acmestorage");
  await page.locator("#walk-container").fill("cost-exports");
  await next(page);
  await expect(stepHeading(page)).toHaveText(partOf(entry, "budget").title);
  await page.locator("#walk-budgetUsd").fill("250");
  await next(page);

  await expect(stepHeading(page)).toHaveText(labels.readyHeading);
  await expect(page.locator(".walk-tile")).toHaveText(entry.walk.tile.label);
  expect(await saves(page), "nothing is applied before Finish").toEqual([]);
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args).toEqual({
    kind: "azure", parts: ["export", "budget"], secret: null,
    inputs: { account: "acmestorage", container: "cost-exports", budgetUsd: "250" }, addTile: true,
  });
  expect(await writesOf(page)).toEqual(["settings_save_source"]);
  await expect(page.locator(".walk")).toHaveCount(0);
});

test("Azure Cost's budget alone sends only the budget part's value", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, withoutAzure);
  await addConnection(page, "azure");
  await pick(page, "budget").locator("input").check();
  await expect(stepLine(page)).toHaveText("Azure Cost · step 1 of 3");
  await next(page);
  await page.locator("#walk-budgetUsd").fill("40");
  await next(page);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toEqual({
    kind: "azure", parts: ["budget"], secret: null, inputs: { budgetUsd: "40" }, addTile: true,
  });
  expect(await writesOf(page)).toEqual(["settings_save_source"]);
});

// Back keeps the draft, Cancel forgets it, and neither writes anything.
for (const [name, picks, fields] of [
  ["Cost export", ["export"], ["account", "container"]],
  ["Monthly budget", ["budget"], ["budgetUsd"]],
  ["both parts", ["export", "budget"], ["account", "container", "budgetUsd"]],
]) {
  test(`Azure Cost (${name}): Back and Cancel write nothing, and Cancel forgets the draft`, async ({ page, baseURL }) => {
    await openSettings(page, baseURL, undefined, undefined, undefined, withoutAzure);
    await addConnection(page, "azure");
    for (const id of picks) await pick(page, id).locator("input").check();
    await next(page);
    // Walk every field step, typing into each, then step back over the last.
    const typed = { account: "acmestorage", container: "cost-exports", budgetUsd: "250" };
    for (const id of picks) {
      for (const field of fields.filter((f) => (id === "budget") === (f === "budgetUsd"))) {
        await page.locator(`#walk-${field}`).fill(typed[field]);
      }
      await next(page);
    }
    await page.locator(".walk-back").click();
    const last = fields[fields.length - 1];
    await expect(page.locator(`#walk-${last}`), "Back keeps what was typed").toHaveValue(typed[last]);

    await page.locator(".walk-cancel").click();
    // Typed values are not thrown away unasked.
    await page.locator("#settingsConfirm .discard").click();
    await expect(page.locator(".connection-list")).toBeVisible();
    expect(await saves(page)).toEqual([]);
    expect(await writesOf(page)).toEqual([]);

    await addConnection(page, "azure");
    for (const id of picks) await pick(page, id).locator("input").check();
    await next(page);
    for (const id of picks) {
      for (const field of fields.filter((f) => (id === "budget") === (f === "budgetUsd"))) {
        await expect(page.locator(`#walk-${field}`)).toHaveValue("");
        await page.locator(`#walk-${field}`).fill(typed[field]);
      }
      await next(page);
    }
  });
}

test("a refusal from Rust leaves the Azure steps open with what was typed", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withoutAzure);
  await page.evaluate((view) => {
    window.__SAVE_SOURCE__ = {
      status: "Enter a monthly budget above zero.", settings: view, saved: false,
    };
  }, settings);
  await addConnection(page, "azure");
  await pick(page, "export").locator("input").check();
  await pick(page, "budget").locator("input").check();
  await next(page);
  await page.locator("#walk-account").fill("stacmecost");
  await page.locator("#walk-container").fill("cost-exports");
  await next(page);
  // Zero is not blank, so Next lets it through and Rust refuses it at Finish.
  await page.locator("#walk-budgetUsd").fill("0");
  await next(page);
  await page.locator(".walk-finish").click();
  await expect(page.locator("#settingsStatus")).toHaveText("Enter a monthly budget above zero.");
  await expect(page.locator(".walk .walk-problem")).toHaveText("Enter a monthly budget above zero.");
  await expect(page.locator(".walk")).toBeVisible();
  await page.locator(".walk-back").click();
  await expect(page.locator("#walk-budgetUsd")).toHaveValue("0");
  await page.locator(".walk-back").click();
  await expect(page.locator("#walk-container")).toHaveValue("cost-exports");
});

// MARK: GitHub Copilot's steps: an organization half with no key, and two personal parts (the
// seat, and what is billed to you) over the one token and username, asked once

test("GitHub Copilot: the organization half asks for no key, and the personal token is the one key sent", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, billingReady);
  const entry = catalogEntry(settings, "copilot");
  const labels = settings.connections.walkLabels;
  await addConnection(page, "copilot");

  await expect(stepHeading(page)).toHaveText(labels.pickHeading);
  await expect(page.locator(".walk-pick")).toHaveCount(3);
  // Said before the part is ticked: the organization half reads Actions billing's token.
  await expect(pick(page, "org")).toContainText("Needs Actions billing");
  await pick(page, "org").locator("input").check();
  await pick(page, "personal").locator("input").check();
  await expect(stepLine(page)).toHaveText("GitHub Copilot \u00b7 step 1 of 4");
  await next(page);

  await expect(stepHeading(page)).toHaveText(partOf(entry, "org").title);
  await expect(page.locator("#walk-secret"), "the organization half owns no key").toHaveCount(0);
  await expect(page.locator("#walk-username")).toHaveCount(0);
  await next(page);

  await expect(stepHeading(page)).toHaveText(partOf(entry, "personal").title);
  await expect(page.locator("#walk-secret")).toHaveAttribute("type", "password");
  await expect(page.locator("[data-secret]"), "no Save that writes before Finish").toHaveCount(0);
  await next(page);
  await expect(page.locator(".walk-problem").first()).toHaveText(partOf(entry, "personal").secret.missing);
  await page.locator("#walk-secret").fill("github_pat_secret");
  await page.locator("#walk-username").fill("example-user");
  await next(page);

  await expect(stepHeading(page)).toHaveText(labels.readyHeading);
  expect(await saves(page), "nothing is applied before Finish").toEqual([]);
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args).toEqual({
    kind: "copilot", parts: ["org", "personal"], secret: "github_pat_secret",
    inputs: { username: "example-user" }, addTile: true,
  });
  expect(await writesOf(page)).toEqual(["settings_save_source"]);
});

/** A store where Copilot's two personal parts are on, as one from before they were split
 *  reads: a token stored, the username saved. */
function withCopilotPersonal(settings) {
  const entry = catalogEntry(settings, "copilot");
  entry.walk.added = true;
  for (const id of ["personal", "billed"]) {
    const part = partOf(entry, id);
    part.on = true;
    part.secret.stored = true;
    part.inputs[0].value = "example-user";
  }
}

test("GitHub Copilot: Personal and Billed to you ask for their one token and username once", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL);
  const entry = catalogEntry(settings, "copilot");
  const labels = settings.connections.walkLabels;
  await addConnection(page, "copilot");
  await pick(page, "personal").locator("input").check();
  await pick(page, "billed").locator("input").check();
  // Pick, Personal, Ready: Billed to you has nothing left to ask.
  await expect(stepLine(page)).toHaveText("GitHub Copilot \u00b7 step 1 of 3");
  await next(page);
  await expect(stepHeading(page)).toHaveText(partOf(entry, "personal").title);
  await page.locator("#walk-secret").fill("github_pat_secret");
  await page.locator("#walk-username").fill("example-user");
  await next(page);
  await expect(stepHeading(page)).toHaveText(labels.readyHeading);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toMatchObject({
    kind: "copilot", parts: ["personal", "billed"], secret: "github_pat_secret",
    inputs: { username: "example-user" },
  });
});

test("GitHub Copilot: Billed to you alone asks for the token and username on its own step", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL);
  const billed = partOf(catalogEntry(settings, "copilot"), "billed");
  await addConnection(page, "copilot");
  await pick(page, "billed").locator("input").check();
  await next(page);
  await expect(stepHeading(page)).toHaveText(billed.title);
  // Its help names the one permission it needs, which a token an organization owns can't have.
  await expect(page.locator(".walk")).toContainText("Plan: Read");
  await page.locator("#walk-secret").fill("github_pat_secret");
  await page.locator("#walk-username").fill("example-user");
  await next(page);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toMatchObject({
    kind: "copilot", parts: ["billed"], secret: "github_pat_secret",
    inputs: { username: "example-user" },
  });
});

test("unticking Billed to you keeps Personal's token and username and sends no key", async ({
  page,
  baseURL,
}) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, withCopilotPersonal);
  await addConnection(page, "copilot");
  await expect(pick(page, "personal").locator("input")).toBeChecked();
  await expect(pick(page, "billed").locator("input")).toBeChecked();
  await pick(page, "billed").locator("input").uncheck();
  await next(page);
  // The stored token is kept by leaving the field empty, and the username is the saved one.
  await expect(page.locator(".walk-stored")).toBeVisible();
  await expect(page.locator("#walk-username")).toHaveValue("example-user");
  await next(page);
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args).toMatchObject({
    kind: "copilot", parts: ["personal"], secret: null, inputs: { username: "example-user" },
  });
  expect(await writesOf(page)).toEqual(["settings_save_source"]);
});

/** Copilot added with Personal and Billed to you on, and its token stored, with
 *  a row on the Sources list to open it from. */
function withCopilotRow(settings) {
  withCopilotPersonal(settings);
  const entry = catalogEntry(settings, "copilot");
  // The tile is already on the overview, so Ready would offer nothing and its
  // Finish sends the default `addTile`, exactly what the early Finish sends.
  entry.walk.tile.present = true;
  for (const part of entry.walk.parts) if (part.tile) part.tile.present = true;
  if (!settings.connections.rows.some((row) => row.kind === "copilot")) {
    settings.connections.rows.push({
      id: "copilot",
      kind: "copilot",
      title: entry.title,
      feeds: entry.feeds,
      status: { text: "Configured", attention: false, color: "#8090ac" },
    });
  }
}

test("an added source finishes from the pick step: unticking Billed to you is three clicks", async ({
  page,
  baseURL,
}) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, withCopilotRow);
  await page.locator('.connection-row[data-kind="copilot"]').click();
  await expect(page.locator(".walk-finish-early"), "everything picked is already covered").toBeVisible();
  await pick(page, "billed").locator("input").uncheck();
  await page.locator(".walk-finish-early").click();
  expect(await saves(page)).toEqual([
    {
      command: "settings_save_source",
      args: { kind: "copilot", parts: ["personal"], secret: null, inputs: { username: "example-user" }, addTile: true },
    },
  ]);
});

/** Billed to you has a last read, in Rust's words; Personal has none. */
const billedRefused = (settings) => {
  withCopilotRow(settings);
  partOf(catalogEntry(settings, "copilot"), "billed").lastRead = {
    text: "GitHub refused the token for this account.",
    attention: true,
    detail: "Last read OK 2h ago",
  };
};

test("a part's last read shows under its summary on the pick row, and only where one was recorded", async ({
  page,
  baseURL,
}) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, billedRefused);
  await page.locator('.connection-row[data-kind="copilot"]').click();
  const billed = pick(page, "billed");
  await expect(billed.locator(".walk-pick-lastread")).toHaveText(
    "GitHub refused the token for this account. Last read OK 2h ago",
  );
  await expect(billed.locator(".walk-pick-lastread"), "an error takes the problem colour").toHaveClass(/walk-problem/);
  await expect(pick(page, "personal").locator(".walk-pick-lastread"), "Personal was not read").toHaveCount(0);
  await expect(pick(page, "org").locator(".walk-pick-lastread")).toHaveCount(0);
  await expect(page.locator(".walk-pick", { hasText: /\bOK\b/ }), "only the part Rust gave a lastRead paints a line; the page adds no OK of its own").toHaveCount(1);
  await expect(page.locator(".walk-pick", { hasText: /\bOK\b/ })).toHaveAttribute("data-part", "billed");
});

test("a part's last read shows on its own step, above the field", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, billedRefused);
  await page.locator('.connection-row[data-kind="copilot"]').click();
  await pick(page, "personal").locator("input").uncheck();
  await next(page);
  const line = page.locator(".walk-lastread");
  await expect(line).toHaveText("GitHub refused the token for this account. Last read OK 2h ago");
  const [lineBox, fieldBox] = await Promise.all([
    line.boundingBox(),
    page.locator("#walk-username").boundingBox(),
  ]);
  expect(lineBox.y, "the line sits above the field").toBeLessThan(fieldBox.y);
});

test("Finish is offered on a part step too, and follows what is typed", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, withCopilotRow);
  await page.locator('.connection-row[data-kind="copilot"]').click();
  await next(page);
  await expect(page.locator(".walk-finish-early")).toBeVisible();
  await page.locator("#walk-username").fill("");
  await expect(page.locator(".walk-finish-early"), "a required input is empty").toBeHidden();
  await page.locator("#walk-username").fill("example-user");
  await expect(page.locator(".walk-finish-early")).toBeVisible();
});

test("Finish is not offered early while a picked part lacks its key", async ({ page, baseURL }) => {
  const noKey = (settings) => {
    withCopilotRow(settings);
    for (const id of ["personal", "billed"]) partOf(catalogEntry(settings, "copilot"), id).secret.stored = false;
  };
  await openSettings(page, baseURL, undefined, undefined, undefined, noKey);
  await page.locator('.connection-row[data-kind="copilot"]').click();
  await expect(page.locator(".walk-finish-early")).toBeHidden();
  await next(page);
  await expect(page.locator(".walk-finish-early")).toBeHidden();
  await page.locator("#walk-secret").fill("github_pat_secret");
  await expect(page.locator(".walk-finish-early"), "a typed key covers it").toBeVisible();
  await page.locator("#walk-secret").fill("");
  await expect(page.locator(".walk-finish-early")).toBeHidden();
});

test("Finish is not offered early on a source being added for the first time", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "copilot");
  await pick(page, "personal").locator("input").check();
  await expect(page.locator(".walk-finish-early")).toBeHidden();
  await next(page);
  await page.locator("#walk-secret").fill("github_pat_secret");
  await page.locator("#walk-username").fill("example-user");
  await expect(page.locator(".walk-finish-early")).toBeHidden();
});

test("Ready says Rust's words for a part that turns off, and nothing new for one that never was on", async ({
  page,
  baseURL,
}) => {
  const org = (settings) => {
    withCopilotRow(settings);
    partOf(catalogEntry(settings, "copilot"), "org").on = false;
  };
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, org);
  const entry = catalogEntry(settings, "copilot");
  const labels = settings.connections.walkLabels;
  await page.locator('.connection-row[data-kind="copilot"]').click();
  await pick(page, "billed").locator("input").uncheck();
  await next(page);
  await next(page);
  await expect(page.locator(".walk-summary li").filter({ hasText: partOf(entry, "billed").ready })).toHaveText(
    `— ${partOf(entry, "billed").ready}: ${labels.turnsOff}`,
  );
  await expect(page.locator(".walk-turns-off")).toHaveCount(1);
  await expect(page.locator(".walk-finish-early"), "Ready has its own Finish").toBeHidden();
  await expect(page.locator(".walk-summary li").filter({ hasText: partOf(entry, "org").ready })).toHaveText(
    `— ${partOf(entry, "org").ready}: ${labels.notSetUp}`,
  );
});

test("Finish is not offered early while a tile is on offer, and Ready shows the offer", async ({
  page,
  baseURL,
}) => {
  const noTile = (settings) => {
    withCopilotRow(settings);
    const entry = catalogEntry(settings, "copilot");
    entry.walk.tile.present = false;
    for (const part of entry.walk.parts) if (part.tile) part.tile.present = false;
  };
  await openSettings(page, baseURL, undefined, undefined, undefined, noTile);
  await page.locator('.connection-row[data-kind="copilot"]').click();
  await expect(page.locator(".walk-finish-early"), "Ready is where a tile is accepted or declined").toBeHidden();
  await next(page);
  await expect(page.locator(".walk-finish-early")).toBeHidden();
  await next(page);
  await expect(page.locator(".walk-tile")).toHaveCount(1);
  expect(await saves(page)).toEqual([]);
});

/** Anthropic added with its Admin key stored; `subscription` as given. */
const anthropicWith = (subscription) => (settings) => {
  withAnthropic(settings);
  const entry = catalogEntry(settings, "anthropic");
  partOf(entry, "subscription").on = subscription;
};

test("a Plan limits part that is off is never turned on by the early Finish", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, anthropicWith(false));
  await page.locator('.connection-row[data-kind="anthropic"]').click();
  await expect(page.locator(".walk-finish-early"), "api alone is covered").toBeVisible();
  await pick(page, "subscription").locator("input").check();
  await expect(page.locator(".walk-finish-early"), "its consent step has not been seen").toBeHidden();
  await next(page);
  await expect(page.locator(".walk-finish-early"), "nor on the api step").toBeHidden();
});

test("a Plan limits part that is already on can finish early", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, anthropicWith(true));
  await page.locator('.connection-row[data-kind="anthropic"]').click();
  await expect(page.locator(".walk-finish-early")).toBeVisible();
  await next(page);
  await expect(page.locator(".walk-finish-early")).toBeVisible();
});

test("an optional input left empty does not withhold the early Finish", async ({ page, baseURL }) => {
  // Vercel's team ID is blank for a personal account; its key is stored.
  const personal = (settings) => {
    withProvider({ kind: "vercel", id: "teamId" }, "")(settings);
    const entry = catalogEntry(settings, "vercel");
    entry.walk.tile.present = true;
    for (const part of entry.walk.parts) if (part.tile) part.tile.present = true;
  };
  await openSettings(page, baseURL, undefined, undefined, undefined, personal);
  await page.locator('.connection-row[data-kind="vercel"]').click();
  await expect(page.locator("#walk-teamId")).toHaveValue("");
  await expect(page.locator(".walk-finish-early")).toBeVisible();
});

test("ticking nothing on the pick step offers no early Finish, so a removal still reads its step", async ({
  page,
  baseURL,
}) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, withCopilotRow);
  await page.locator('.connection-row[data-kind="copilot"]').click();
  await expect(page.locator(".walk-finish-early")).toBeVisible();
  for (const id of ["org", "personal", "billed"]) await pick(page, id).locator("input").uncheck();
  await expect(page.locator(".walk-pick input:checked")).toHaveCount(0);
  await expect(page.locator(".walk-finish-early")).toBeHidden();
});

test("a removal reads Remove <title>? with a Remove button, and sends the save it always did", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withCopilotRow);
  const labels = settings.connections.walkLabels;
  await page.locator('.connection-row[data-kind="copilot"]').click();
  await page.locator(".walk-remove").click();
  await expect(stepHeading(page)).toHaveText(removeHeading(labels, catalogEntry(settings, "copilot").title));
  await expect(page.locator(".walk-finish")).toHaveText(labels.removeFinishLabel);
  await expect(page.locator(".walk-finish-early")).toBeHidden();
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toMatchObject({ kind: "copilot", parts: [], secret: null });
});

test("a walk's Cancel asks before throwing away a typed key", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await addConnection(page, "copilot");
  await pick(page, "personal").locator("input").check();
  await next(page);
  await page.locator("#walk-secret").fill("github_pat_secret");
  await page.locator(".walk-cancel").click();
  await expect(page.locator("#settingsConfirm h2")).toHaveText(settings.connections.unsavedHeading);
  await page.locator("#settingsConfirm .primary").click();
  await expect(page.locator("#walk-secret")).toHaveValue("github_pat_secret");
  await page.locator(".walk-cancel").click();
  await page.locator("#settingsConfirm .discard").click();
  await expect(page.locator(".walk")).toHaveCount(0);
});

test("a walk's Cancel with nothing typed leaves at once", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "copilot");
  await page.locator(".walk-cancel").click();
  await expect(page.locator(".walk")).toHaveCount(0);
  await expect(page.locator("#settingsConfirm")).toBeHidden();
});

test("GitHub Copilot's organization half alone sends no key and no values", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, billingReady);
  await addConnection(page, "copilot");
  await pick(page, "org").locator("input").check();
  await expect(stepLine(page)).toHaveText("GitHub Copilot \u00b7 step 1 of 3");
  await next(page);
  await expect(page.locator("#walk-secret")).toHaveCount(0);
  await next(page);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toEqual({ kind: "copilot", parts: ["org"], secret: null, addTile: true });
});

test("GitHub Copilot's Organization is blocked until Actions billing is set up, and the button leads there", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL);
  const blocked = partOf(catalogEntry(settings, "copilot"), "org").blockedBy;
  expect(blocked.kind).toBe("actionsBilling");
  expect(blocked.label).toBeTruthy();
  const billing = catalogEntry(settings, "actionsBilling");
  await addConnection(page, "copilot");
  await expect(pick(page, "org").locator("input")).toBeDisabled();
  await expect(pick(page, "personal").locator("input")).toBeEnabled();
  await expect(pick(page, "billed").locator("input")).toBeEnabled();
  await expect(pick(page, "personal").locator("button")).toHaveCount(0);
  const go = pick(page, "org").locator("button");
  await expect(go).toHaveText(blocked.label);
  await go.click();
  await expect(stepHeading(page)).toHaveText(partOf(billing, "billing").title);
  await expect(stepLine(page)).toContainText(billing.title);
});

test("GitHub Copilot's Organization is tickable once Actions billing is ready, with no button", async ({
  page,
  baseURL,
}) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, billingReady);
  await addConnection(page, "copilot");
  await expect(pick(page, "org").locator("input")).toBeEnabled();
  await expect(pick(page, "org").locator("button")).toHaveCount(0);
});

test("a blocked Organization that is already on can be unticked", async ({
  page,
  baseURL,
}) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, (settings) => {
    partOf(catalogEntry(settings, "copilot"), "org").on = true;
  });
  await addConnection(page, "copilot");
  const box = pick(page, "org").locator("input");
  await expect(box).toBeChecked();
  await expect(box).toBeEnabled();
  await box.uncheck();
  await expect(box).not.toBeChecked();
  await expect(box, "unticked, a blocked part cannot be ticked again").toBeDisabled();
});

test("a refusal from Rust leaves the Copilot steps open when Actions billing is not set up", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, billingReady);
  const refusal =
    "Set up Actions billing first \u2014 Copilot's organization figures use its token and organization.";
  await page.evaluate(
    ([view, status]) => {
      window.__SAVE_SOURCE__ = { status, settings: view, saved: false };
    },
    [settings, refusal],
  );
  await addConnection(page, "copilot");
  await pick(page, "org").locator("input").check();
  await next(page);
  await next(page);
  await page.locator(".walk-finish").click();
  await expect(page.locator("#settingsStatus")).toHaveText(refusal);
  await expect(page.locator(".walk")).toBeVisible();
});

test("Azure Cost's row opens the same steps with both parts ticked and the saved values", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const entry = catalogEntry(settings, "azure");
  await page.locator('.connection-row[data-kind="azure"]').click();
  await expect(pick(page, "export").locator("input")).toBeChecked();
  await expect(pick(page, "budget").locator("input")).toBeChecked();
  await next(page);
  await expect(page.locator("#walk-account")).toHaveValue(partOf(entry, "export").inputs[0].value);
  await expect(page.locator("#walk-container")).toHaveValue(partOf(entry, "export").inputs[1].value);
  await next(page);
  await expect(page.locator("#walk-budgetUsd")).toHaveValue(partOf(entry, "budget").inputs[0].value);

  // Unticking the budget sends only the export's values: the budget is forgotten.
  await page.locator(".walk-back").click();
  await page.locator(".walk-back").click();
  await pick(page, "budget").locator("input").uncheck();
  await next(page);
  await next(page);
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args.parts).toEqual(["export"]);
  expect(Object.keys(save.args.inputs)).toEqual(["account", "container"]);
  expect(await writesOf(page)).toEqual(["settings_save_source"]);
});

test("Azure Cost: Remove source sends no parts, and only settings_save_source writes", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await page.locator('.connection-row[data-kind="azure"]').click();
  await page.locator(".walk-remove").click();
  await expect(stepHeading(page)).toHaveText(removeHeading(settings.connections.walkLabels, catalogEntry(settings, "azure").title));
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toEqual({ kind: "azure", parts: [], secret: null, addTile: true });
  expect(await writesOf(page)).toEqual(["settings_save_source"]);
});

// MARK: Sentry's steps: two parts over one token and one slug

/** A store where Sentry is not added, whatever the fixture holds. */
function withoutSentry(settings) {
  const entry = catalogEntry(settings, "sentry");
  entry.walk.added = false;
  for (const part of entry.walk.parts) {
    part.on = false;
    part.secret.stored = false;
    // Neither tile is on the overview yet, so Ready offers both.
    part.tile.present = false;
    for (const input of part.inputs) input.value = "";
  }
  settings.connections.rows = settings.connections.rows.filter((row) => row.kind !== "sentry");
}

test("Sentry asks which parts, then its token and slug once, whichever are picked", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withoutSentry);
  const entry = catalogEntry(settings, "sentry");
  const labels = settings.connections.walkLabels;
  await addConnection(page, "sentry");

  await expect(stepHeading(page)).toHaveText(labels.pickHeading);
  await expect(page.locator(".walk-pick")).toHaveCount(2);
  await expect(pick(page, "usage").locator("input")).not.toBeChecked();
  await expect(pick(page, "crons").locator("input")).not.toBeChecked();
  await expect(page.locator(".walk-next"), "nothing to set up yet").toBeDisabled();

  await pick(page, "usage").locator("input").check();
  await pick(page, "crons").locator("input").check();
  await expect(stepLine(page)).toHaveText("Sentry · step 1 of 3");
  await next(page);

  // The first picked part asks for the token and the slug, and the quota that
  // is the Usage tile's alone.
  await expect(stepHeading(page)).toHaveText(partOf(entry, "usage").title);
  await expect(stepLine(page)).toHaveText("Sentry · step 2 of 3");
  await expect(page.locator("#walk-secret")).toHaveAttribute("type", "password");
  await expect(page.locator('[data-secret]'), "no Save that writes before Finish").toHaveCount(0);
  await next(page);
  // Both blank required inputs are named, the key's sentence and the slug's.
  await expect(page.locator(".walk-problem")).toHaveText([
    partOf(entry, "usage").secret.missing,
    "Enter your Sentry organization slug.",
  ]);

  await page.locator("#walk-secret").fill("sntrys_secret");
  await page.locator("#walk-orgSlug").fill("acme-fond-sea");
  await page.locator(".connection-advanced summary").click();
  await page.locator("#walk-quota").fill("5000");
  await next(page);

  // Scheduled jobs has nothing left to ask, so the next step is Ready, with one
  // offer covering both tiles.
  await expect(stepHeading(page)).toHaveText(labels.readyHeading);
  await expect(page.locator("#walk-secret")).toHaveCount(0);
  await expect(page.locator(".walk-summary li")).toHaveCount(2);
  await expect(page.locator(".walk-tile")).toHaveText("Add a Usage tile and a Sentry Crons tile");
  expect(await saves(page), "nothing is applied before Finish").toEqual([]);
  expect(await writesOf(page)).toEqual([]);

  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args).toEqual({
    kind: "sentry", parts: ["usage", "crons"], secret: "sntrys_secret",
    inputs: { orgSlug: "acme-fond-sea", quota: "5000" }, addTile: true,
  });
});

test("Sentry picked for Scheduled jobs alone asks the token and slug there, and no quota", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withoutSentry);
  const entry = catalogEntry(settings, "sentry");
  await addConnection(page, "sentry");
  await pick(page, "crons").locator("input").check();
  await next(page);

  await expect(stepHeading(page)).toHaveText(partOf(entry, "crons").title);
  await expect(page.locator("#walk-secret")).toBeVisible();
  await expect(page.locator("#walk-orgSlug")).toBeVisible();
  await expect(page.locator("#walk-quota")).toHaveCount(0);
  await page.locator("#walk-secret").fill("sntrys_secret");
  await page.locator("#walk-orgSlug").fill("acme");
  await next(page);
  await expect(page.locator(".walk-tile")).toHaveText("Add a Sentry Crons tile");
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args).toEqual({
    kind: "sentry", parts: ["crons"], secret: "sntrys_secret", inputs: { orgSlug: "acme" }, addTile: true,
  });
});

test("Sentry's Next refuses a token with a blank slug, with Rust's sentence", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withoutSentry);
  const entry = catalogEntry(settings, "sentry");
  const labels = settings.connections.walkLabels;
  const required = partOf(entry, "usage").inputs.find(input => input.id === "orgSlug").required;
  expect(required).toBe("Enter your Sentry organization slug.");
  await addConnection(page, "sentry");
  await pick(page, "usage").locator("input").check();
  await next(page);
  await page.locator("#walk-secret").fill("sntrys_secret");
  await next(page);
  await expect(stepHeading(page), "a blank slug does not pass Next").toHaveText(partOf(entry, "usage").title);
  await expect(page.locator(".walk-problem")).toHaveText(required);
  expect(await saves(page)).toEqual([]);

  await page.locator("#walk-orgSlug").fill("acme");
  await next(page);
  await expect(stepHeading(page)).toHaveText(labels.readyHeading);
});

test("Sentry picked for Usage alone leaves the other tile's feed off", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, withoutSentry);
  await addConnection(page, "sentry");
  await pick(page, "usage").locator("input").check();
  await next(page);
  await page.locator("#walk-secret").fill("sntrys_secret");
  await page.locator("#walk-orgSlug").fill("acme");
  await next(page);
  await expect(page.locator(".walk-summary li").nth(1)).toHaveClass(/walk-off/);
  await expect(page.locator(".walk-tile")).toHaveText("Add a Usage tile");
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args).toMatchObject({ kind: "sentry", parts: ["usage"], secret: "sntrys_secret" });
});

test("Sentry: Back and Cancel write nothing, and Cancel forgets the draft", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, withoutSentry);
  await addConnection(page, "sentry");
  await pick(page, "usage").locator("input").check();
  await next(page);
  await page.locator("#walk-secret").fill("sntrys_secret");
  await page.locator("#walk-orgSlug").fill("acme");
  await next(page);
  await page.locator(".walk-back").click();
  await expect(page.locator("#walk-secret"), "Back keeps what was typed").toHaveValue("sntrys_secret");
  await expect(page.locator("#walk-orgSlug")).toHaveValue("acme");

  await page.locator(".walk-cancel").click();
  // Typed values are not thrown away unasked.
  await page.locator("#settingsConfirm .discard").click();
  await expect(page.locator(".connection-list")).toBeVisible();
  expect(await saves(page)).toEqual([]);
  expect(await writesOf(page)).toEqual([]);

  await addConnection(page, "sentry");
  await pick(page, "usage").locator("input").check();
  await next(page);
  await expect(page.locator("#walk-secret")).toHaveValue("");
  await expect(page.locator("#walk-orgSlug")).toHaveValue("");
});

test("Sentry's row opens the same steps with both parts ticked and the saved slug", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const entry = catalogEntry(settings, "sentry");
  await page.locator('.connection-row[data-kind="sentry"]').click();
  await expect(pick(page, "usage").locator("input")).toBeChecked();
  await expect(pick(page, "crons").locator("input")).toBeChecked();
  await next(page);
  await expect(page.locator("#walk-orgSlug")).toHaveValue(partOf(entry, "usage").inputs[0].value);
  await expect(page.locator(".walk-stored")).toHaveText(partOf(entry, "usage").secret.storedLabel);
  await expect(page.locator("#walk-secret")).toHaveValue("");

  // Unticking one part: the token is kept by leaving the field empty, and the
  // other part's slug is still sent.
  await page.locator(".walk-back").click();
  await pick(page, "crons").locator("input").uncheck();
  await next(page);
  await next(page);
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args).toMatchObject({ kind: "sentry", parts: ["usage"], secret: null });
  expect(save.args.inputs.orgSlug).toBe(partOf(entry, "usage").inputs[0].value);
});

test("Sentry: Remove source sends no parts, so Finish turns both parts off and clears the token", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await page.locator('.connection-row[data-kind="sentry"]').click();
  await page.locator(".walk-remove").click();
  await expect(stepHeading(page)).toHaveText(removeHeading(settings.connections.walkLabels, catalogEntry(settings, "sentry").title));
  expect(await saves(page), "and it is still a draft").toEqual([]);
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  // The dumped overview has a Sentry Crons tile and Sentry is its only source,
  // so the removal offers it, ticked, and sends the id Rust named.
  expect(save.args).toEqual({ kind: "sentry", parts: [], secret: null, addTile: true, removeTiles: ["overview-sentryCrons"] });
});

test("a stored Sentry token with both parts off is still an added source that can be removed", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, (settings) => {
    const entry = catalogEntry(settings, "sentry");
    entry.walk.added = true;
    for (const part of entry.walk.parts) part.on = false;
  });
  await page.locator('.connection-row[data-kind="sentry"]').click();
  await expect(page.locator(".walk-next"), "nothing picked is how a source is removed").toBeEnabled();
  await expect(page.locator(".walk-remove")).toBeVisible();
  await page.locator(".walk-remove").click();
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toEqual({ kind: "sentry", parts: [], secret: null, addTile: true, removeTiles: ["overview-sentryCrons"] });
});

/** Rust's sentence for the tick that removes the tiles `nouns` name with the save. */
const removeTickText = (labels, ...nouns) =>
  labels.removeTiles.replace("{tiles}", nouns.join(labels.removeTilesJoin));

test("Remove source offers the tile only its source fed, ticked, and names it in Rust's words", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const labels = settings.connections.walkLabels;
  const [crons] = catalogEntry(settings, "sentry").walk.removeTiles;
  expect(crons.id).toBe("overview-sentryCrons");
  await page.locator('.connection-row[data-kind="sentry"]').click();
  await page.locator(".walk-remove").click();
  await expect(page.locator(".walk-remove-tile")).toHaveText(removeTickText(labels, crons.noun));
  await expect(page.locator(".walk-remove-tile input")).toBeChecked();
  expect(await saves(page), "still a draft").toEqual([]);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args.removeTiles).toEqual([crons.id]);
});

test("unticking the tile on a removal sends no removeTiles", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await page.locator('.connection-row[data-kind="sentry"]').click();
  await page.locator(".walk-remove").click();
  await page.locator(".walk-remove-tile input").uncheck();
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args).toEqual({ kind: "sentry", parts: [], secret: null, addTile: true });
});

test("unticking a part offers the tile that part alone fed, and nothing else", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const labels = settings.connections.walkLabels;
  const [crons] = catalogEntry(settings, "sentry").walk.removeTiles;
  await page.locator('.connection-row[data-kind="sentry"]').click();
  await pick(page, "crons").locator("input").uncheck();
  await next(page);
  await expect(page.locator(".walk-finish-early"), "Ready is where the tile is offered").toBeHidden();
  await next(page);
  await expect(page.locator(".walk-remove-tile")).toHaveText(removeTickText(labels, crons.noun));
  await expect(page.locator(".walk-remove-tile input")).toBeChecked();
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args).toMatchObject({ kind: "sentry", parts: ["usage"], removeTiles: [crons.id] });
});

test("unticking Usage while Scheduled jobs stays offers no tile, because Scheduled jobs still feeds its own", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await page.locator('.connection-row[data-kind="sentry"]').click();
  await pick(page, "usage").locator("input").uncheck();
  await next(page);
  await next(page);
  await expect(page.locator(".walk-remove-tile")).toHaveCount(0);
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args).toMatchObject({ kind: "sentry", parts: ["crons"] });
  expect(save.args).not.toHaveProperty("removeTiles");
});

test("reopening Sentry with only Usage on offers no tile for Scheduled jobs, which was already off", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, (payload) => {
    const entry = catalogEntry(payload, "sentry");
    partOf(entry, "crons").on = false;
    // The Usage tile is on the overview, so nothing is left to add either.
    entry.walk.tile.present = true;
    partOf(entry, "usage").tile = { ...entry.walk.tile, present: true };
  });
  await page.locator('.connection-row[data-kind="sentry"]').click();
  await expect(pick(page, "usage").locator("input")).toBeChecked();
  await expect(pick(page, "crons").locator("input")).not.toBeChecked();
  await next(page);
  await expect(page.locator(".walk-finish-early"), "nothing about a tile changed").toBeVisible();
  await next(page);
  await expect(page.locator(".walk-remove-tile")).toHaveCount(0);
  await page.locator(".walk-finish").click();
  const [save] = await saves(page);
  expect(save.args).toMatchObject({ kind: "sentry", parts: ["usage"] });
  expect(save.args).not.toHaveProperty("removeTiles");
});

test("a removal that has no tile to offer says so in Rust's sentence, and sends none", async ({ page, baseURL }) => {
  const stays = "Rust's sentence for a tile another source feeds";
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, (payload) => {
    const walk = catalogEntry(payload, "sentry").walk;
    walk.removeTiles = [];
    walk.removeKeeps = stays;
  });
  await page.locator('.connection-row[data-kind="sentry"]').click();
  await page.locator(".walk-remove").click();
  await expect(page.locator(".walk-remove-tile")).toHaveCount(0);
  await expect(page.locator(".walk .help")).toHaveText([settings.connections.walkLabels.removeHelp, stays]);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).not.toHaveProperty("removeTiles");
});

test("Sentry with a credential store that did not answer says so and finishes without a typed key", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, (settings) => {
    const entry = catalogEntry(settings, "sentry");
    for (const part of entry.walk.parts) {
      part.secret.storedLabel = "The credential store didn\u2019t answer. Leave this empty to keep any token it holds.";
    }
    const row = settings.connections.rows.find((item) => item.kind === "sentry");
    row.status = { text: "Not read", attention: true, color: "#f0b400" };
  });
  await expect(page.locator('.connection-row[data-kind="sentry"] .connection-state')).toHaveText("Not read");
  await page.locator('.connection-row[data-kind="sentry"]').click();
  await next(page);
  await expect(page.locator(".walk-stored")).toContainText("didn\u2019t answer");
  await next(page);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toMatchObject({ kind: "sentry", secret: null });
});

test("Services lists every watched status page with the component it watches", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await openConnection(page, `vendor:${settings.services.rows[0].id}`);

  const t = settings.services;
  await expect(page.locator(".vendor-row")).toHaveCount(1);
  const first = page.locator(`.vendor-row[data-vendor="${t.rows[0].id}"]`);
  await expect(first.locator(".host-name")).toHaveText(t.rows[0].label);
  await expect(first.locator(".dim")).toHaveText(t.rows[0].baseUrl);
  // The component's own name, beside the id that is actually polled: the
  // pairing is what makes a vendor's later rename visible.
  await expect(first).toContainText(t.rows[0].component);
  await expect(first.locator(".toggle")).toBeChecked({ checked: t.rows[0].enabled });

  // Remove asks first (#819): the sentence is Rust's, Cancel sends nothing, and
  // only the confirm's Remove sends the call, exactly once.
  const confirm = first.locator('[data-confirm="remove"]');
  await expect(confirm).toBeHidden();
  await expect(first.locator(".btn.remove-ask")).toHaveText(t.removeLabel);
  await first.locator(".btn.remove-ask").click();
  await expect(confirm.locator("p")).toHaveText(t.rows[0].removePrompt);
  await confirm.locator(".btn.remove-cancel").click();
  await expect(confirm).toBeHidden();
  expect(await calls(page, "settings_remove_status_vendor")).toEqual([]);

  await first.locator(".btn.remove-ask").click();
  await confirm.locator(".btn.remove-proceed").click();
  expect(await calls(page, "settings_remove_status_vendor")).toEqual([
    { command: "settings_remove_status_vendor", args: { id: t.rows[0].id } },
  ]);
});

test("a status page's Change component probes its stored address and saves over the same row", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, {
    baseUrl: "https://status.example.org",
    components: [
      { id: "k8w3r06qmzrp", name: "API" },
      { id: "3f2p8q1x7z0d", name: "Dashboard" },
    ],
    reason: null,
  });
  const row = settings.services.rows[0];
  await openConnection(page, `vendor:${row.id}`);

  // Nothing is offered until it is asked for, and no Add form shares the page.
  await expect(page.locator("#vendor-change-component")).toHaveCount(0);
  await expect(page.locator("#vendor-url")).toHaveCount(0);
  await expect(page.locator(".btn.vendor-change")).toHaveText(settings.services.change.label);
  await page.locator(".btn.vendor-change").click();

  // The stored address was probed: nothing was typed.
  expect(await calls(page, "settings_probe_status_vendor")).toEqual([
    { command: "settings_probe_status_vendor", args: { baseUrl: row.baseUrl } },
  ]);
  await expect(page.locator("#vendor-change-component option")).toHaveText(["API", "Dashboard"]);
  await expect(page.locator("#vendor-change-name")).toHaveValue(row.label);
  await expect(page.locator("#vendor-url")).toHaveCount(0);

  await page.locator("#vendor-change-component").selectOption("3f2p8q1x7z0d");
  await page.locator("#vendor-change-name").fill("Example Dashboard");
  await page.locator(".btn.vendor-change-save").click();
  expect(await calls(page, "settings_save_status_vendor")).toEqual([
    {
      command: "settings_save_status_vendor",
      args: {
        id: row.id,
        baseUrl: row.baseUrl,
        label: "Example Dashboard",
        componentId: "3f2p8q1x7z0d",
        componentLabel: "Dashboard",
      },
    },
  ]);
});

test("a status page's Change component shows a failed probe's reason and offers nothing to pick", async ({ page, baseURL }) => {
  const reason = "couldn't reach that host";
  const settings = await openSettings(page, baseURL, { baseUrl: "https://x.example", components: null, reason });
  await openConnection(page, `vendor:${settings.services.rows[0].id}`);
  await page.locator(".btn.vendor-change").click();
  await expect(page.locator(".vendor-change-form .reason")).toHaveText(reason);
  await expect(page.locator("#vendor-change-component")).toHaveCount(0);
  await page.locator(".btn.vendor-change-cancel").click();
  await expect(page.locator(".vendor-change-form")).toHaveCount(0);
  expect(await calls(page, "settings_save_status_vendor")).toEqual([]);
});

test("a host's Remove asks first, sits with Save and not Test, and only the confirm removes it", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const t = settings.hosts;
  const host = t.rows[0];
  await openConnection(page, `host:${host.id}`);
  const row = page.locator(`.host-row[data-host="${host.id}"]`);
  const ask = row.locator(".btn.remove-ask");
  await expect(ask).toHaveText(t.removeLabel);
  // Not in the row beside Test: it is in the editor, with Save changes.
  await expect(row.locator(".row").first().locator(".btn.remove-ask")).toHaveCount(0);
  await expect(row.locator(".host-details .host-save")).toBeVisible();
  await expect(row.locator(".host-details .btn.remove-ask")).toHaveCount(1);

  const confirm = row.locator('[data-confirm="remove"]');
  await expect(confirm).toBeHidden();
  await ask.click();
  await expect(confirm.locator("p")).toHaveText(host.removePrompt);
  // Focus lands on the safe button, so a double Enter cannot remove the host.
  await expect(confirm.locator(".btn.remove-cancel")).toBeFocused();
  await confirm.locator(".btn.remove-cancel").click();
  await expect(confirm).toBeHidden();
  expect(await calls(page, "settings_remove_host")).toEqual([]);

  await ask.click();
  await confirm.locator(".btn.remove-proceed").click();
  expect(await calls(page, "settings_remove_host")).toEqual([
    { command: "settings_remove_host", args: { id: host.id } },
  ]);
});

/**
 * The whole reason the probe reports findings rather than a boolean.
 *
 * A failure renders the sentence Rust produced and offers no component picker
 * at all — an empty picker would turn "we could not look" into "this page has
 * no components", which is a different fact with a different fix.
 */
test("a failed probe shows its reason inline and offers nothing to pick", async ({ page, baseURL }) => {
  const reason = "that page is JSON but lists no components, so it isn't a Statuspage";
  await openSettings(page, baseURL, {
    baseUrl: "https://neonstatus.com",
    components: null,
    reason,
  });
  await tab(page, "services").click();

  await page.locator("#vendor-url").fill("https://neonstatus.com");
  await page.locator(".btn.probe").click();

  await expect(page.locator(".reason")).toHaveText(reason);
  await expect(page.locator("#vendor-component")).toHaveCount(0);
  await expect(page.locator("#vendor-name")).toHaveCount(0);
  // The address that was rejected is still on screen, or it cannot be corrected.
  await expect(page.locator("#vendor-url")).toHaveValue("https://neonstatus.com");
});

test("a probe that finds components adds a vendor in two steps", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, {
    baseUrl: "https://status.example.org",
    components: [
      { id: "k8w3r06qmzrp", name: "API" },
      { id: "3f2p8q1x7z0d", name: "Dashboard" },
    ],
    reason: null,
  });
  await tab(page, "services").click();

  await page.locator("#vendor-url").fill("https://status.example.org/");
  await page.locator(".btn.probe").click();
  expect(await calls(page, "settings_probe_status_vendor")).toEqual([
    {
      command: "settings_probe_status_vendor",
      args: { baseUrl: "https://status.example.org/" },
    },
  ]);

  // Step two exists only now, and carries every component the host named.
  await expect(page.locator(".reason")).toHaveCount(0);
  await expect(page.locator("#vendor-component option")).toHaveText(["API", "Dashboard"]);
  // Refilled from the answer, so the field shows the address that was actually
  // read rather than the raw text.
  await expect(page.locator("#vendor-url")).toHaveValue("https://status.example.org");

  // Nothing to add until it has a name -- a hint, and Rust re-checks it.
  const save = page.locator(".btn.add");
  await expect(save).toBeDisabled();
  await page.locator("#vendor-name").fill("Example");
  await page.locator("#vendor-component").selectOption("3f2p8q1x7z0d");
  await save.click();

  expect(await calls(page, "settings_save_status_vendor")).toEqual([
    {
      command: "settings_save_status_vendor",
      args: {
        baseUrl: "https://status.example.org",
        label: "Example",
        // Both halves of the component, stored together.
        componentId: "3f2p8q1x7z0d",
        componentLabel: "Dashboard",
      },
    },
  ]);
});

/**
 * A component list belongs to the address it was read from. Editing the
 * address after an answer must retract the picker, or the previous host's
 * component would be stored against the new host's URL — a row polling
 * something nobody chose.
 */
test("editing the address after a probe retracts the component picker", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, {
    baseUrl: "https://status.example.org",
    components: [{ id: "k8w3r06qmzrp", name: "API" }],
    reason: null,
  });
  await tab(page, "services").click();

  await page.locator("#vendor-url").fill("https://status.example.org");
  await page.locator(".btn.probe").click();
  await expect(page.locator("#vendor-component")).toHaveCount(1);

  await page.locator("#vendor-url").fill("https://status.other.example");
  await expect(page.locator("#vendor-component")).toHaveCount(0);
  await expect(page.locator("#vendor-name")).toHaveCount(0);
  // The typed address survives, because retracting the picker must not rebuild
  // the field under the caret.
  await expect(page.locator("#vendor-url")).toHaveValue("https://status.other.example");
});

test("About names the app, its version and its links", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "about").click();

  await expect(page.locator(".about-name")).toHaveText(settings.about.name);
  await expect(page.locator(".settings-body")).toContainText(settings.about.version);
  await expect(page.locator(".link-row")).toHaveCount(settings.about.links.length);
  await expect(page.locator(".link-row .link-url").first()).toHaveText(settings.about.links[0].url);
  // Shown as text, never as an anchor: following one would navigate the
  // cockpit's own webview away from the app.
  await expect(page.locator(".settings-body a")).toHaveCount(0);
});

test("About offers the update Rust found, with the label Rust chose", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await tab(page, "about").click();

  const updates = settings.about.updates;
  const group = page.locator('.group[data-group="updates"]');
  await expect(group.locator(".group-hdr")).toHaveText(updates.heading);
  await expect(group.locator(".update-status")).toHaveText(updates.status.text);
  await expect(group.locator(".update-notes")).toHaveText(updates.notes);
  // The colour is Rust's, applied through the CSSOM. A `style=""` attribute
  // would be dropped by `style-src 'self'` (the afterEach guard would catch
  // it), and a class would be this file deciding what amber means.
  await expect(group.locator(".update-status")).toHaveCSS("color", "rgb(224, 160, 58)");
  await expect(group.locator(".btn.install-update")).toHaveText(updates.installLabel);
  await expect(group.locator(".btn.check-updates")).toHaveText(updates.checkLabel);

  await group.locator(".btn.install-update").click();
  await expect
    .poll(async () => (await calls(page, "update_install")).length)
    .toBe(1);
});

test("release notes render readable structure while keeping remote content inert", async ({page, baseURL}) => {
  const settings = await fixture(baseURL, 'sample-settings.json');
  const notes = [
    '## Highlights', '',
    '- **Remember** window size.',
    '  Preserve the selected position.',
    '  - Keep `critical` alerts enabled.',
    '- Read the *new* layout.', '',
    '### Installation', '',
    '1. Download the app.',
    '2. Reopen Solador.', '',
    '```sh', 'solador --version', '```', '',
    'See [PR #567](https://github.com/Sassy-Dog/solador/pull/567).', '',
    '<img src=x onerror="window.NOTES_EXECUTED=true">',
    '[unsafe](javascript:window.NOTES_EXECUTED=true)',
    '', '## C#', '_Emphasis_ and __strong__ alongside file_name_here.',
  ].join('\n');
  await openSettings(page, baseURL, null, {...settings.about.updates, notes});
  await tab(page, 'about').click();
  const rendered = page.locator('.update-notes');
  await expect(rendered.getByRole('heading', {name:'Highlights',exact:true})).toBeVisible();
  await expect(rendered.getByRole('heading', {name:'Installation',exact:true})).toBeVisible();
  await expect(rendered.getByRole('heading', {name:'C#',exact:true})).toBeVisible();
  await expect(rendered.locator(':scope > ul > li')).toHaveCount(2);
  await expect(rendered.locator('ul ul li')).toHaveText('Keep critical alerts enabled.');
  await expect(rendered.locator('strong')).toHaveText(['Remember', 'strong']);
  await expect(rendered.locator('em')).toHaveText(['new', 'Emphasis']);
  await expect(rendered).toContainText('file_name_here');
  await expect(rendered.locator('ol > li')).toHaveText(['Download the app.', 'Reopen Solador.']);
  await expect(rendered.locator('pre code')).toHaveText('solador --version');
  await expect(rendered).toContainText('PR #567 (https://github.com/Sassy-Dog/solador/pull/567)');
  await expect(rendered.locator('img, script, a, iframe')).toHaveCount(0);
  expect(await page.evaluate(() => window.NOTES_EXECUTED)).toBeUndefined();
  // The tab list has no Layout tab: Solador's Full view is gone (#647).
  await expect(page.locator('#settings .nav-item[data-page="layout"]')).toHaveCount(0);
});

/**
 * The distinction the whole feature rests on: a check that could not run must
 * not paint as one that ran and found nothing. Neither may offer an install.
 */
test("About update actions fit without their own scrollbar", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await tab(page, "about").click();
  for (const width of [1280, 390, 240]) {
    await page.setViewportSize({ width, height: 900 });
    const actions = page.locator(".update-controls");
    expect(await actions.evaluate(el => ({
      vertical: el.scrollHeight > el.clientHeight,
      horizontal: el.scrollWidth > el.clientWidth,
    }))).toEqual({ vertical: false, horizontal: false });
    await expect(actions).toBeVisible();
    for (const button of await actions.locator("button").all()) {
      await expect(button).toBeVisible();
      const bounds = await button.boundingBox();
      const row = await actions.boundingBox();
      expect(bounds.y).toBeGreaterThanOrEqual(row.y);
      expect(bounds.y + bounds.height).toBeLessThanOrEqual(row.y + row.height);
    }
  }
});

test("a failed update check does not render as being up to date", async ({ page, baseURL }) => {
  const failed = {
    heading: "Updates",
    status: { text: "Could not check for updates: the network is unreachable", color: "#e0a03a" },
    notes: null,
    checkLabel: "Check for updates",
    installLabel: null,
    help: "Solador checks once when it starts.",
  };
  await openSettings(page, baseURL, null, failed);
  await tab(page, "about").click();

  const group = page.locator('.group[data-group="updates"]');
  await expect(group.locator(".update-status")).toHaveText(failed.status.text);
  // No install offer, and no notes for a version nobody found.
  await expect(group.locator(".btn.install-update")).toHaveCount(0);
  await expect(group.locator(".update-notes")).toHaveCount(0);
  // Amber, not green: this state is a gap in knowledge, and green is a claim
  // it cannot make.
  await expect(group.locator(".update-status")).toHaveCSS("color", "rgb(224, 160, 58)");

  await group.locator(".btn.check-updates").click();
  await expect
    .poll(async () => (await calls(page, "update_check")).length)
    .toBe(1);
});

/**
 * The group is polled while About is open — a download that takes thirty
 * seconds must not leave it frozen — and only while it is open. Rust never
 * pushes; there is not one `emit` in the shell.
 */
test("the Updates group is polled only while the About page is showing", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  // Settings opens on All sources. Nothing should be asking about updates yet.
  await page.waitForTimeout(1800);
  expect(await calls(page, "update_status")).toEqual([]);

  await tab(page, "about").click();
  await expect
    .poll(async () => (await calls(page, "update_status")).length, { timeout: 5000 })
    .toBeGreaterThan(0);

  // Leaving the tab stops it, and so does closing Settings.
  await tab(page, "window").click();
  const afterLeaving = (await calls(page, "update_status")).length;
  await page.waitForTimeout(1800);
  expect((await calls(page, "update_status")).length).toBe(afterLeaving);
});

/** A store where OpenClaw is not added: the steps Add source opens, blank. */
function withoutOpenClaw(settings) {
  const entry = catalogEntry(settings, "openclaw");
  entry.walk.added = false;
  for (const part of entry.walk.parts) {
    part.on = false;
    part.secret.stored = false;
    for (const input of part.inputs) input.value = "";
  }
  entry.walk.tile.present = false;
  settings.connections.rows = settings.connections.rows.filter((row) => row.kind !== "openclaw");
}

test("OpenClaw is set up through the steps: the requirement is on the gateway step, and Finish sends settings_save_source", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withoutOpenClaw);
  const entry = catalogEntry(settings, "openclaw");
  const labels = settings.connections.walkLabels;
  const gateway = partOf(entry, "gateway");
  await addConnection(page, "openclaw");

  // One part, so there is nothing to pick: the gateway step, then Ready.
  await expect(page.locator(".walk-pick")).toHaveCount(0);
  await expect(stepLine(page)).toHaveText("OpenClaw \u00b7 step 1 of 2");
  await expect(stepHeading(page)).toHaveText(gateway.title);
  // The requirement shows without a click: it leads the step, in Rust's words.
  await expect(page.locator(".walk-need")).toHaveText(gateway.need);
  await expect(page.locator(".walk-need")).toContainText("controlUi.allowedOrigins");
  await expect(page.locator("#walk-gatewayUrl")).toHaveAttribute("placeholder", gateway.inputs[0].placeholder);
  await expect(page.locator("#walk-secret")).toHaveAttribute("type", "password");
  await expect(page.locator(".walk-check-button"), "a live session has nothing for a Check to read").toHaveCount(0);
  // The status and Device Pairing group sit below the steps, not in them.
  await expect(page.locator('.walk ~ .group [data-row="status"]')).toBeVisible();
  await expect(page.locator('.walk ~ .group [data-row="pairing"]')).toBeVisible();

  // Next with a blank URL names the problem, in the save table's sentence.
  await next(page);
  await expect(stepHeading(page)).toHaveText(gateway.title);
  await expect(page.locator(".walk .walk-problem")).toHaveText(gateway.inputs[0].required);
  // The token is optional: nothing refuses its absence.
  await expect(page.locator(".walk .walk-problem")).toHaveCount(1);

  await page.locator("#walk-gatewayUrl").fill("wss://gateway.example");
  await next(page);
  await expect(stepHeading(page)).toHaveText(labels.readyHeading);
  await expect(page.locator(".walk-tile")).toHaveText(entry.walk.tile.label);
  expect(await saves(page), "nothing is applied before Finish").toEqual([]);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toEqual({
    kind: "openclaw", parts: ["gateway"], secret: null,
    inputs: { gatewayUrl: "wss://gateway.example" }, addTile: true,
  });
  expect(await writesOf(page)).toEqual(["settings_save_source"]);
});

/** A store where OpenClaw is added and its bearer token is (or is not) stored. */
const withOpenClawToken = (stored) => (settings) => {
  const gateway = partOf(catalogEntry(settings, "openclaw"), "gateway");
  gateway.secret.stored = stored;
  gateway.inputs[0].value = "wss://saved.example";
};

test("OpenClaw has no Forget control while no token is stored (#911)", async ({ page, baseURL }) => {
  // No token stored: nothing to forget, and no control.
  await openSettings(page, baseURL, undefined, undefined, undefined, withOpenClawToken(false));
  await page.locator('.connection-row[data-kind="openclaw"]').click();
  await expect(page.locator("#walk-gatewayUrl")).toHaveValue("wss://saved.example");
  await expect(page.locator(".walk-forget")).toHaveCount(0);
});

test("OpenClaw's Forget the saved token is sent at Finish as an intent, with the address unchanged", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withOpenClawToken(true));
  const forget = partOf(catalogEntry(settings, "openclaw"), "gateway").secret.forget;
  await page.locator('.connection-row[data-kind="openclaw"]').click();
  await expect(page.locator(".walk-forget")).toHaveText(forget.label);
  await page.locator("#walk-secret").fill("typed-then-forgotten");
  await page.locator(".walk-forget input").check();
  await expect(page.locator("#walk-secret"), "forgetting and replacing are alternatives").toBeDisabled();
  await expect(page.locator("#walk-secret")).toHaveValue("");
  await page.locator("#walk-gatewayUrl").fill("wss://new.example");
  await next(page);
  // Forgetting is not reuse: no warning, and Finish is open.
  await expect(page.locator(".walk-reuse")).toHaveCount(0);
  await expect(page.locator(".walk-finish")).toBeEnabled();
  await page.locator(".walk-finish").click();
  const args = (await saves(page))[0].args;
  expect(args).toMatchObject({
    kind: "openclaw", parts: ["gateway"], secret: null, forgetKey: true,
    inputs: { gatewayUrl: "wss://new.example" },
  });
  expect(args).not.toHaveProperty("reuseUrl");
  expect(JSON.stringify(args)).not.toContain("typed-then-forgotten");
  expect(await writesOf(page)).toEqual(["settings_save_source"]);
});

test("OpenClaw: a changed address that would keep the stored token needs a confirmation for that address (#911)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withOpenClawToken(true));
  const reuse = partOf(catalogEntry(settings, "openclaw"), "gateway").secret.reuse;
  await page.locator('.connection-row[data-kind="openclaw"]').click();

  // An unchanged address keeps the token without a question, and sends no intent.
  await next(page);
  await expect(page.locator(".walk-reuse")).toHaveCount(0);
  await expect(page.locator(".walk-finish")).toBeEnabled();
  await page.locator(".walk-back").click();

  // A new address: Finish is not offered early, and Ready warns in Rust's words.
  await page.locator("#walk-gatewayUrl").fill("wss://new.example");
  await expect(page.locator(".walk-finish-early")).toBeHidden();
  await next(page);
  await expect(page.locator(".walk-reuse-warning")).toHaveText(reuse.warning);
  await expect(page.locator(".walk-reuse")).toHaveText(reuse.label);
  await expect(page.locator(".walk-finish")).toBeDisabled();
  await page.locator(".walk-reuse input").check();
  await expect(page.locator(".walk-finish")).toBeEnabled();

  // Editing the address again clears the confirmation.
  await page.locator(".walk-back").click();
  await page.locator("#walk-gatewayUrl").fill("wss://other.example");
  await next(page);
  await expect(page.locator(".walk-reuse input")).not.toBeChecked();
  await expect(page.locator(".walk-finish")).toBeDisabled();

  await page.locator(".walk-reuse input").check();
  await page.locator(".walk-finish").click();
  const args = (await saves(page))[0].args;
  expect(args).toMatchObject({
    kind: "openclaw", parts: ["gateway"], secret: null, reuseUrl: "wss://other.example",
    inputs: { gatewayUrl: "wss://other.example" },
  });
  expect(args).not.toHaveProperty("forgetKey");
});

test("OpenClaw: a replacement token needs no confirmation of a new address (#911)", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, undefined, undefined, undefined, withOpenClawToken(true));
  await page.locator('.connection-row[data-kind="openclaw"]').click();
  await page.locator("#walk-secret").fill("a-new-bearer");
  await page.locator("#walk-gatewayUrl").fill("wss://new.example");
  await next(page);
  await expect(page.locator(".walk-reuse")).toHaveCount(0);
  await page.locator(".walk-finish").click();
  const args = (await saves(page))[0].args;
  expect(args).toMatchObject({ secret: "a-new-bearer", inputs: { gatewayUrl: "wss://new.example" } });
  expect(args).not.toHaveProperty("reuseUrl");
  expect(args).not.toHaveProperty("forgetKey");
});

test("OpenClaw's Remove source reaches a removal Ready step, with the pairing group still painted", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const labels = settings.connections.walkLabels;
  await page.locator('.connection-row[data-kind="openclaw"]').click();
  await expect(page.locator("#walk-gatewayUrl")).toHaveValue(partOf(catalogEntry(settings, "openclaw"), "gateway").inputs[0].value);
  await page.locator(".walk-remove").click();
  await expect(stepHeading(page)).toHaveText(removeHeading(labels, catalogEntry(settings, "openclaw").title));
  await expect(page.locator('.walk ~ .group [data-row="status"]')).toBeVisible();
  expect(await saves(page), "and it is still a draft").toEqual([]);
  await page.locator(".walk-finish").click();
  expect((await saves(page))[0].args).toMatchObject({ kind: "openclaw", parts: [], secret: null });
  expect(await writesOf(page)).toEqual(["settings_save_source"]);
});

test("the pairing block shows the fingerprint, the approve command and a retry", async ({ page, baseURL }) => {
  // The fixture is dumped mid-pairing precisely so this block exists: it is the
  // only part of Settings built from live session state, and it is the part an
  // operator actually has to act on.
  const settings = await openSettings(page, baseURL);
  await tab(page, "openclaw").click();

  await expect(page.locator('[data-row="status"] .result')).toHaveText(
    settings.openclaw.status.text
  );
  await expect(page.locator('[data-row="device"] .link-url')).toHaveText(
    settings.openclaw.deviceId
  );

  const block = page.locator('[data-row="pairing"]');
  await expect(block).toContainText(settings.openclaw.pairing.explanation);
  // Verbatim, and selectable: this is the line pasted into a shell, so a
  // frontend-assembled variant of it would be a second implementation of the
  // one string whose whole value is being exactly right.
  await expect(block.locator(".oc-command")).toHaveText(settings.openclaw.pairing.command);
  await expect(block.locator(".oc-command")).toHaveCSS("user-select", "text");
  await expect(block).toContainText(settings.openclaw.pairing.hint);

  await block.locator(".btn.retry").click();
  expect(await calls(page, "settings_openclaw_retry")).toEqual([
    { command: "settings_openclaw_retry", args: {} },
  ]);
});

test("the device key is not a field anyone can type into", async ({ page, baseURL }) => {
  // It is 32 bytes minted by the app, never entered by a human. The steps have
  // one credential control and it is the bearer token; a second one here would
  // be a way to overwrite the identity the gateway has already approved.
  await openSettings(page, baseURL);
  await tab(page, "openclaw").click();

  await expect(page.locator(".settings-body input[type=password]")).toHaveCount(1);
  await expect(page.locator(".settings-body input[type=password]")).toHaveAttribute("id", "walk-secret");
  await expect(page.locator(".settings-body [data-secret]")).toHaveCount(0);
});

test("update status, notes and buttons change inside a stable group", async ({ page, baseURL }) => {
  // `help` is one constant in Rust (`viewmodel::update::help`) and carries no fixed height
  // (#540), so the stub must not vary it between the two renders.
  const settings = await fixture(baseURL, "sample-settings.json");
  const failed = { heading:"Updates", status:{text:"Could not check: " + "network unavailable ".repeat(20), color:"#e0a03a"}, notes:null, checkLabel:"Check for updates", installLabel:null, help:settings.about.updates.help };
  await openSettings(page, baseURL, null, failed);
  await tab(page, "about").click();
  const group = page.locator('.group[data-group="updates"]');
  // The About poll repaints the tab once its answer differs from the payload's
  // `about.updates`, as `failed` does, so each box is read in one evaluate.
  const box = async () => (await boxes(page, [":scope"], '.group[data-group="updates"]'))[0];
  const before = await box();
  await group.locator('.check-updates').click();
  await expect(group.locator('.update-status')).toHaveText(failed.status.text);
  expect(await box()).toEqual(before);
});

// The real v2026.10.47 release body (`gh release view`), pasted so CI stays hermetic.
const RELEASE_NOTES_V2026_10_47 = [
  "The Windows installer is Authenticode-signed via Azure Trusted Signing (publisher: Sassy Dog Enterprises LLC) and RFC 3161-timestamped. The macOS disk image is Developer ID-signed and notarized.",
  "",
  "## What's Changed",
  "* feat(agent): own CalVer, agent-v mint, and agent-v feed producer + installer (#472) by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/494",
  "* ci: agent-v release and publish-agent-feed workflows, desktop-only publish-feed (#472) by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/495",
  "* docs(versioning): declare the agent release-counter mint as a deviation from \u00a77 by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/499",
  "* feat(cockpit): show a verified agent update available per host by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/500",
  "* feat(agent): install.sh carries only documented env-file keys (#496) by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/501",
  "* test(cockpit): permanent guard that the agent-release client stays HTTPS-only by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/503",
  "* feat(agent): opt-in tailnet-only bind, SOLADOR_AGENT_REQUIRE_TAILNET=1 (#497) by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/504",
  "* feat(agent): install.sh --system-daemon, service user stages and root loads a LaunchDaemon (macOS) by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/508",
  "* feat(agent): update/rollback a system-domain LaunchDaemon (SIGTERM + KeepAlive, macOS) by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/509",
  "* Add machine meters, configurable repo tables and runner groups by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/510",
  "* Tighten dashboard tile heading spacing by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/511",
  "* Make machine CPU and RAM alert thresholds configurable by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/512",
  "* Add compact Detail tables and a saved Table/List switch by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/513",
  "* Unify detail styling and stabilize live table columns by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/514",
  "* fix: make runner group clicks open inline Detail by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/515",
  "* fix: compact the Overview app header by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/516",
  "* feat(screenshots): showcase fixtures with exactly one tile out of true, at 2x by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/517",
  "* Fix duplicate repository count labels at wide widths by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/518",
  "* Report thermal state from remote Macs by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/519",
  "* feat(agent): enable daily updates for macOS system daemons by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/520",
  "* ci: select builds and tests by changed areas by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/521",
  "* feat: remember window size and position by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/522",
  "* feat(site): solador.app, a static marketing site deployed by GitHub Pages by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/523",
  "* chore(deps): bump tauri-plugin-opener from 2.5.5 to 2.7.0 by @dependabot[bot] in https://github.com/Sassy-Dog/solador/pull/528",
  "* chore(deps): bump starship-battery from 0.11.1 to 0.12.0 by @dependabot[bot] in https://github.com/Sassy-Dog/solador/pull/525",
  "* chore(deps): bump tokio-rustls from 0.26.4 to 0.26.6 by @dependabot[bot] in https://github.com/Sassy-Dog/solador/pull/530",
  "* chore(deps): bump tauri-plugin-notification from 2.4.0 to 2.5.1 by @dependabot[bot] in https://github.com/Sassy-Dog/solador/pull/526",
  "* chore(deps): bump rcgen to 0.14 and axum-server to 0.8 by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/531",
  "* chore(deps): bump tauri-plugin-updater from 2.13.0 to 2.13.1 by @dependabot[bot] in https://github.com/Sassy-Dog/solador/pull/527",
  "* test(agent): make two update tests independent of the host's system daemon by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/534",
  "* fix(localhost): report no battery when the platform cannot state a capacity by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/535",
  "* chore: track the sassy-dog plugin config, and guard everything else in .claude/ by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/536",
  "* docs: make AGENTS.md the single agent-instruction source; CLAUDE.md imports it (#537) by @cpmadrid in https://github.com/Sassy-Dog/solador/pull/538",
  "",
  "",
  "**Full Changelog**: https://github.com/Sassy-Dog/solador/compare/v2026.10.14...v2026.10.47",
].join("\n");

/**
 * Long, real release notes must remain in the page scroll at narrow and wide
 * sizes; neither formatting nor polling may reintroduce an inner scroll box.
 */
const INSTALLED_UPDATE = {
  heading: "Updates",
  status: { text: "Update installed. It takes effect the next time you open Solador.", color: "#3fb950" },
  notes: RELEASE_NOTES_V2026_10_47,
  checkLabel: "Check for updates",
  installLabel: null,
  help: "", // the real sentence is read from the fixture (`viewmodel::update::help`) per test
};
const installedUpdate = async (baseURL) => ({
  ...INSTALLED_UPDATE,
  help: (await fixture(baseURL, "sample-settings.json")).about.updates.help,
});

for (const width of [390, 1000]) {
  test(`update controls precede freely flowing messages (${width}px)`, async ({ page, baseURL }) => {
    await page.setViewportSize({ width, height: 900 });
    await openSettings(page, baseURL, null, await installedUpdate(baseURL));
    await tab(page, "about").click();
    const group = page.locator('.group[data-group="updates"]');
    await expect(group.locator('.update-notes').getByRole('heading', {name:"What's Changed"})).toBeVisible();
    await expect(group.locator('.update-notes > ul > li')).toHaveCount(33);
    await expect(group.locator('.update-notes')).toContainText('SOLADOR_AGENT_REQUIRE_TAILNET=1');

    const m = await group.evaluate((g) => {
      const box = (sel) => {
        const el = g.querySelector(sel);
        return {
          sh: el.scrollHeight,
          ch: el.clientHeight,
          h: el.getBoundingClientRect().height,
          lh: parseFloat(getComputedStyle(el).lineHeight),
        };
      };
      return {
        help: box(":scope > .help"),
        status: box(".update-status"),
        slot: box(".update-notes-slot"),
        text: box(".update-notes"),
        notesOverflow: getComputedStyle(g.querySelector(".update-notes")).overflowY,
        controlsBottom: g.querySelector(".update-controls").getBoundingClientRect().bottom,
        statusTop: g.querySelector(".update-status").getBoundingClientRect().top,
        notesTop: g.querySelector(".update-notes-slot").getBoundingClientRect().top,
      };
    });
    expect(m.help.sh).toBeLessThanOrEqual(m.help.ch);
    expect(m.status.sh).toBeLessThanOrEqual(m.status.ch);
    // All release notes participate in the page scroll, with no nested box.
    expect(m.slot.sh).toBeLessThanOrEqual(m.slot.ch);
    expect(m.notesOverflow).toBe("visible");
    expect(m.statusTop - m.controlsBottom).toBeGreaterThanOrEqual(16);
    expect(m.notesTop).toBeGreaterThan(m.controlsBottom);
    expect(m.slot.h).toBeGreaterThan(120);
  });
}

test("update controls stay above changing messages", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 390, height: 900 });
  const base = await installedUpdate(baseURL);
  await openSettings(page, baseURL, null, base);
  await tab(page, "about").click();
  const group = page.locator('.group[data-group="updates"]');
  // `base` differs from the payload's `about.updates`, so the About poll
  // repaints the tab at a moment the test does not choose: read in one evaluate.
  const y = async () => (await boxes(page, [".update-controls"], '.group[data-group="updates"]'))[0].y;
  const installed = await y();
  const states = [
    { ...base, notes: null, status: { text: "Checking for updates...", color: "#8b949e" } },
    { ...base, notes: null, status: { text: "Solador is up to date.", color: "#3fb950" } },
    { ...base, installLabel: "Install update", status: { text: "Update 2026.10.47 is available.", color: "#e0a03a" } },
    base,
  ];
  for (const next of states) {
    await page.evaluate((u) => { window.__UPDATES__ = u; }, next);
    await group.locator(".btn.check-updates").click();
    await expect(group.locator(".update-status")).toHaveText(next.status.text);
    expect(await y()).toBe(installed);
  }
});

// MARK: pairing a host's agent certificate (#448)
//
// The Tauri IPC boundary is not automated (README's smoke checklist covers it),
// so the probe is stubbed here: what these tests pin is the contract the
// frontend keeps with Rust -- a fingerprint is only ever SENT after the Trust
// click, only for the address it was read from, and never typed in.

const FINGERPRINT_A = "45:39:AF:05:7E:7E:3C:EF:F7:0C:79:2B:1A:31:B4:04:B8:F8:98:CE:5D:2D:BE:60:83:A8:33:5C:C7:E1:F5:4F";
const FINGERPRINT_B = "0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B:0B";

/** Answers `settings_probe_host_certificate` with `answer`; the call itself is
 *  recorded in `__CALLS__` like every other command. */
async function stubHostProbe(page, answer) {
  await page.evaluate((answer) => {
    const original = window.__TAURI__.core.invoke;
    window.__TAURI__.core.invoke = async (command, args) => {
      if (command === "settings_probe_host_certificate") {
        window.__CALLS__.push({ command, args });
        return { address: args.address, port: Number(args.port), ...answer };
      }
      return original(command, args);
    };
  }, answer);
}

const TLS_FOUND = {
  status: "tls",
  fingerprint: FINGERPRINT_A,
  message: "This agent presented the certificate below. Compare its fingerprint.",
};

test("Add Host shows the fingerprint the address presents and pins nothing until Trust", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "host");
  await stubHostProbe(page, TLS_FOUND);
  await page.locator("#host-name").fill("tls-box");
  await page.locator("#host-address").fill("100.64.0.9");
  const add = page.locator(".btn.add");
  await expect(add).toBeEnabled();

  await page.locator(".pair-check").click();

  // What Rust found, verbatim, and the fingerprint to compare.
  await expect(page.locator(".pair-found .pair-fingerprint")).toHaveText(FINGERPRINT_A);
  await expect(page.locator(".pair-message")).toHaveText(TLS_FOUND.message);
  expect(await calls(page, "settings_probe_host_certificate")).toEqual([
    { command: "settings_probe_host_certificate", args: { address: "100.64.0.9", port: "7878" } },
  ]);
  // A found-but-untrusted certificate holds Add back: adding now would poll a
  // TLS agent over plain HTTP. Nothing has been persisted or even sent.
  await expect(add).toBeDisabled();
  expect(await calls(page, "settings_add_host")).toEqual([]);

  await page.locator(".pair-trust").click();
  await expect(page.locator(".pair-trusted")).toBeVisible();
  await expect(page.locator(".pair-trust")).toHaveCount(0);
  await expect(add).toBeEnabled();
  // Trust itself persists nothing either: the fingerprint travels with Add.
  expect(await calls(page, "settings_add_host")).toEqual([]);

  await add.click();
  expect(await calls(page, "settings_add_host")).toEqual([
    {
      command: "settings_add_host",
      args: { name: "tls-box", address: "100.64.0.9", port: "7878", token: "", tlsFingerprint: FINGERPRINT_A },
    },
  ]);
});

test("a fingerprint trusted for one address is not carried to another", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "host");
  await stubHostProbe(page, TLS_FOUND);
  await page.locator("#host-name").fill("tls-box");
  await page.locator("#host-address").fill("100.64.0.9");
  await page.locator(".pair-check").click();
  await page.locator(".pair-trust").click();
  await expect(page.locator(".pair-trusted")).toBeVisible();

  // Editing the address drops the answer and the trust with it.
  await page.locator("#host-address").fill("100.64.0.10");
  await expect(page.locator(".pair-found .pair-fingerprint")).toHaveCount(0);
  await expect(page.locator(".pair-trusted")).toHaveCount(0);
  await page.locator(".btn.add").click();

  const [add] = await calls(page, "settings_add_host");
  expect(add.args).toEqual({ name: "tls-box", address: "100.64.0.10", port: "7878", token: "" });
  expect(add.args).not.toHaveProperty("tlsFingerprint");
});

test("a fingerprint trusted for one port is not carried to another, on Add or on Save", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await addConnection(page, "host");
  await stubHostProbe(page, TLS_FOUND);
  await page.locator("#host-name").fill("tls-box");
  await page.locator("#host-address").fill("100.64.0.9");
  await page.locator(".pair-check").click();
  await page.locator(".pair-trust").click();
  await page.locator("#host-port").fill("7879");
  await expect(page.locator(".pair-trusted")).toHaveCount(0);
  await page.locator(".btn.add").click();
  expect((await calls(page, "settings_add_host"))[0].args).not.toHaveProperty("tlsFingerprint");

  // The same guard on an existing host's edit form.
  const host = settings.hosts.rows.find((h) => !h.pinned);
  await openConnection(page, `host:${host.id}`);
  await page.locator(".pair-check").click();
  await page.locator(".pair-trust").click();
  await page.locator("#host-edit-port").fill("7880");
  await expect(page.locator(".pair-trusted")).toHaveCount(0);
  await page.locator(".host-save").click();
  expect((await calls(page, "settings_save_host")).at(-1).args).not.toHaveProperty("tlsFingerprint");
});

test("an agent that answers plain HTTP can be added as it is, with no pin", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "host");
  const none = { status: "no-tls", fingerprint: null, message: "This agent answers plain HTTP: there is no certificate to pair." };
  await stubHostProbe(page, none);
  await page.locator("#host-name").fill("plain-box");
  await page.locator("#host-address").fill("100.64.0.11");

  await page.locator(".pair-check").click();

  await expect(page.locator(".pair-message")).toHaveText(none.message);
  // "No TLS" has no fingerprint and no Trust button: there is nothing to trust.
  await expect(page.locator(".pair-found .pair-fingerprint")).toHaveCount(0);
  await expect(page.locator(".pair-trust")).toHaveCount(0);
  await expect(page.locator(".btn.add")).toBeEnabled();
  await page.locator(".btn.add").click();
  const [add] = await calls(page, "settings_add_host");
  expect(add.args).not.toHaveProperty("tlsFingerprint");
});

test("a probe that finds nothing says why and pins nothing", async ({ page, baseURL }) => {
  await openSettings(page, baseURL);
  await addConnection(page, "host");
  const failed = { status: "failed", fingerprint: null, message: "couldn't reach that host — check the address" };
  await stubHostProbe(page, failed);
  await page.locator("#host-name").fill("down-box");
  await page.locator("#host-address").fill("100.64.0.12");

  await page.locator(".pair-check").click();

  await expect(page.locator(".pair-message")).toHaveText(failed.message);
  await expect(page.locator(".pair-trust")).toHaveCount(0);
  expect(await calls(page, "settings_add_host")).toEqual([]);
});

test("an existing unpaired host is paired from its edit form, and only Trust sends the pin", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const host = settings.hosts.rows.find((h) => !h.pinned);
  await openConnection(page, `host:${host.id}`);
  await stubHostProbe(page, TLS_FOUND);

  await page.locator(".pair-check").click();
  await expect(page.locator(".pair-found .pair-fingerprint")).toHaveText(FINGERPRINT_A);
  // Saved before Trust: no pin is sent, so the host keeps whatever it had.
  await page.locator(".host-save").click();
  expect((await calls(page, "settings_save_host")).at(-1).args).not.toHaveProperty("tlsFingerprint");

  await page.locator(".pair-check").click();
  await page.locator(".pair-trust").click();
  await page.locator(".host-save").click();
  expect((await calls(page, "settings_save_host")).at(-1).args).toMatchObject({
    id: host.id,
    tlsFingerprint: FINGERPRINT_A,
  });
});

test("a pinned host whose certificate changed offers Re-pair, and Re-pair replaces the pin", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const host = settings.hosts.rows.find((h) => h.certificateChanged);
  expect(host, "the fixture carries a pinned host whose certificate changed").toBeTruthy();
  await openConnection(page, `host:${host.id}`);

  // The current pin is on screen, in full, and so is what to do about it.
  await expect(page.locator(".pinned-fingerprint")).toHaveText(host.fingerprint);
  await expect(page.locator(".pair-check")).toHaveText(settings.hosts.pair.repairLabel);
  await expect(page.locator(".host-details")).toContainText(settings.hosts.pair.repairHelp);

  await stubHostProbe(page, { ...TLS_FOUND, fingerprint: FINGERPRINT_B });
  await page.locator(".pair-check").click();
  await expect(page.locator(".pair-found .pair-fingerprint")).toHaveText(FINGERPRINT_B);

  // Untrusted: Save must not touch the pin.
  await page.locator(".host-save").click();
  expect((await calls(page, "settings_save_host")).at(-1).args).not.toHaveProperty("tlsFingerprint");

  await page.locator(".pair-check").click();
  await page.locator(".pair-trust").click();
  await page.locator(".host-save").click();
  expect((await calls(page, "settings_save_host")).at(-1).args).toMatchObject({
    id: host.id,
    tlsFingerprint: FINGERPRINT_B,
  });
});

test("a pinned host that is fine offers no Re-pair until Test finds its certificate changed", async ({ page, baseURL }) => {
  // The fixture's pinned host is flagged; clear the flag so this one is healthy.
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  const settings = await fixture(baseURL, "sample-settings.json");
  const host = settings.hosts.rows.find((h) => h.pinned);
  host.certificateChanged = false;
  await stubIpc(page, cockpit, settings);
  await page.goto("/index.html");
  await page.locator(SETTINGS_BUTTON).click();
  await openConnection(page, `host:${host.id}`);

  await expect(page.locator(".pinned-fingerprint")).toHaveText(host.fingerprint);
  await expect(page.locator(".pair-check")).toHaveCount(0);

  await page.evaluate((id) => {
    const original = window.__TAURI__.core.invoke;
    window.__TAURI__.core.invoke = async (command, args) =>
      command === "settings_test_host"
        ? { id, result: "✗ certificate changed — re-pair this host if that was expected", certificateChanged: true }
        : original(command, args);
  }, host.id);
  await page.locator(".host-row .test").click();

  await expect(page.locator(".pair-check")).toHaveText(settings.hosts.pair.repairLabel);
});

test("an unpinned host shows no pin line and no Re-pair", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const host = settings.hosts.rows.find((h) => !h.pinned);
  await openConnection(page, `host:${host.id}`);
  await expect(page.locator(".pinned-fingerprint")).toHaveCount(0);
  await expect(page.locator(".pair-check")).toHaveText(settings.hosts.pair.checkLabel);
  await expect(page.locator(".host-details")).not.toContainText(settings.hosts.pair.repairHelp);
});

test("an unpaired host the cockpit refuses to dial over plain HTTP says so, and is fixed with the pairing step (#449)", async ({ page, baseURL }) => {
  // The live flag is Rust's; the fixture's unpaired host is marked here, the way
  // the "fine pinned host" case clears the pinned one.
  const cockpit = await fixture(baseURL, "sample-cockpit.json");
  const settings = await fixture(baseURL, "sample-settings.json");
  const host = settings.hosts.rows.find((h) => !h.pinned);
  host.plainRefused = true;
  await stubIpc(page, cockpit, settings);
  await page.goto("/index.html");
  await page.locator(SETTINGS_BUTTON).click();
  await openConnection(page, `host:${host.id}`);

  // Why it is not polled, above the step that fixes it -- and no Re-pair, which
  // is for a pin that changed.
  await expect(page.locator(".pair-unpaired")).toHaveText(settings.hosts.pair.unpairedHelp);
  await expect(page.locator(".pair-check")).toHaveText(settings.hosts.pair.checkLabel);
  await expect(page.locator(".host-details")).not.toContainText(settings.hosts.pair.repairHelp);

  // Fixed with the existing probe / Trust flow, and only Trust sends the pin.
  await stubHostProbe(page, TLS_FOUND);
  await page.locator(".pair-check").click();
  await expect(page.locator(".pair-found .pair-fingerprint")).toHaveText(FINGERPRINT_A);
  await page.locator(".pair-trust").click();
  await page.locator(".host-save").click();
  expect((await calls(page, "settings_save_host")).at(-1).args).toMatchObject({
    id: host.id,
    tlsFingerprint: FINGERPRINT_A,
  });
});

test("an unpaired host shows no refusal note until Test finds it refused, and a pinned one never does (#449)", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const host = settings.hosts.rows.find((h) => !h.pinned);
  expect(host.plainRefused).toBe(false);
  await openConnection(page, `host:${host.id}`);
  await expect(page.locator(".pair-unpaired")).toHaveCount(0);

  await page.evaluate((id) => {
    const original = window.__TAURI__.core.invoke;
    window.__TAURI__.core.invoke = async (command, args) =>
      command === "settings_test_host"
        ? { id, result: "✗ not paired", certificateChanged: false, plainRefused: true }
        : original(command, args);
  }, host.id);
  await page.locator(".host-row .test").first().click();
  await expect(page.locator(".pair-unpaired")).toBeVisible();

  // A pinned host is dialled over TLS, which the guard does not touch.
  const pinned = settings.hosts.rows.find((h) => h.pinned);
  expect(pinned.plainRefused).toBe(false);
});

// MARK: the walk says what each step needs, and refuses a blank at the step that asks (#818)

test("Personal's step also shows Billed to you's requirement, in Rust's words, when both are ticked", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL);
  const entry = catalogEntry(settings, "copilot");
  const labels = settings.connections.walkLabels;
  await addConnection(page, "copilot");
  await pick(page, "personal").locator("input").check();
  await pick(page, "billed").locator("input").check();
  await next(page);

  await expect(stepHeading(page)).toHaveText(partOf(entry, "personal").title);
  await expect(page.locator(".walk-need").nth(0)).toHaveText(partOf(entry, "personal").need);
  await expect(page.locator(".walk-also")).toHaveText(
    labels.alsoFor.replace("{title}", partOf(entry, "billed").title),
  );
  // Billed to you's requirement is visible under its `Also for` line, with nothing opened.
  await expect(page.locator(".walk-need").nth(1)).toHaveText(partOf(entry, "billed").need);
  await expect(page.locator(".walk-need").nth(1)).toBeVisible();
  await expect(page.locator(".walk-need").nth(1)).toContainText("Plan: Read");
  // The rest of both is one closed details, in order.
  await expect(page.locator(".walk details.walk-more")).toHaveJSProperty("open", false);
  await expect(page.locator(".walk details .help")).toHaveText([
    partOf(entry, "personal").help,
    partOf(entry, "billed").help,
  ]);
});

test("a step leads with its one-line requirement and keeps the rest behind a closed details", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL);
  const entry = catalogEntry(settings, "actionsBilling");
  const part = partOf(entry, "billing");
  const labels = settings.connections.walkLabels;
  expect(part.need).toBeTruthy();
  await addConnection(page, "actionsBilling");
  await expect(stepHeading(page)).toHaveText(part.title);
  const walk = page.locator(".walk");
  const afterHeading = walk.locator("h2 + *");
  await expect(afterHeading).toHaveText(part.need);
  await expect(afterHeading).toHaveClass(/walk-need/);
  await expect(afterHeading).toBeVisible();
  // The requirement sits above the first field.
  const order = await walk.evaluate((el) => {
    const children = Array.from(el.children);
    return [
      children.findIndex((child) => child.classList.contains("walk-need")),
      children.findIndex((child) => child.querySelector("#walk-secret")),
    ];
  });
  expect(order[0]).toBeLessThan(order[1]);

  const more = walk.locator("details.walk-more");
  await expect(more.locator("summary")).toHaveText(labels.moreLabel);
  await expect(more).toHaveJSProperty("open", false);
  await expect(more.locator(".help")).toBeHidden();
  await more.locator("summary").click();
  await expect(more.locator(".help")).toBeVisible();
  await expect(more.locator(".help")).toHaveText(part.help);
});

// Each input Rust requires: Next stays, and the sentence is Rust's, under the field.
for (const [kind, partId, inputId, key, picks, others] of [
  ["copilot", "personal", "username", "github_pat_secret", ["personal"]],
  ["azure", "export", "account", null, ["export"], { container: "cost-exports" }],
  ["azure", "export", "container", null, ["export"], { account: "stacmecost" }],
  ["azure", "budget", "budgetUsd", null, ["budget"]],
  ["actionsBilling", "billing", "org", "github_pat_secret", []],
  ["account", "token", "name", "ghp_x", []],
]) {
  test(`Next refuses a blank ${kind} ${inputId} with Rust's sentence under the field`, async ({ page, baseURL }) => {
    const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withoutAzure);
    const entry = catalogEntry(settings, kind);
    const input = partOf(entry, partId).inputs.find((item) => item.id === inputId);
    expect(input.required, "Rust carries the sentence").toBeTruthy();
    await addConnection(page, kind);
    for (const id of picks) await pick(page, id).locator("input").check();
    if (picks.length) await next(page);
    await expect(page.locator(`#walk-${inputId}`)).toHaveValue("");
    if (key) await page.locator("#walk-secret").fill(key);
    // The step's other required inputs are filled, so only this one is refused.
    for (const [other, value] of Object.entries(others || {})) await page.locator(`#walk-${other}`).fill(value);
    await next(page);
    await expect(stepHeading(page), "stays on the step").toHaveText(partOf(entry, partId).title);
    await expect(page.locator(".walk-problem")).toHaveCount(1);
    await expect(
      page.locator(".field", { has: page.locator(`#walk-${inputId}`) }).locator(".walk-problem"),
    ).toHaveText(input.required);

    await page.locator(`#walk-${inputId}`).fill("1");
    await next(page);
    await expect(stepHeading(page), "a filled input goes on").not.toHaveText(partOf(entry, partId).title);
  });
}

test("a missing key shows that key's own sentence", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const sentences = new Set();
  for (const [kind, partId] of [["neon", "neon"], ["vercel", "vercel"], ["actionsBilling", "billing"], ["copilot", "personal"]]) {
    const part = partOf(catalogEntry(settings, kind), partId);
    expect(part.secret.missing, `${kind} carries its key's sentence`).toBeTruthy();
    sentences.add(part.secret.missing);
  }
  expect(sentences.size, "not one sentence for every kind").toBeGreaterThan(1);
  await addConnection(page, "neon");
  await next(page);
  await expect(page.locator(".walk-problem")).toHaveText(partOf(catalogEntry(settings, "neon"), "neon").secret.missing);
});

test("a refused Finish is shown in the walk above Finish, unclipped at a 760 px window", async ({
  page,
  baseURL,
}) => {
  await page.setViewportSize({ width: 760, height: 900 });
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, billingReady);
  const refusal = "Set up Actions billing first — Copilot's organization figures use its token and organization.";
  await page.evaluate(
    ([view, status]) => { window.__SAVE_SOURCE__ = { status, settings: view, saved: false }; },
    [settings, refusal],
  );
  await addConnection(page, "copilot");
  await pick(page, "org").locator("input").check();
  await next(page);
  await next(page);
  await page.locator(".walk-finish").click();

  const line = page.locator(".walk .walk-problem");
  await expect(line).toHaveText(refusal);
  const [problem, finish] = await Promise.all([line.boundingBox(), page.locator(".walk-finish").boundingBox()]);
  expect(problem.y + problem.height, "above the action row").toBeLessThanOrEqual(finish.y);
  expect(problem.x + problem.width, "inside the window").toBeLessThanOrEqual(760);
  expect(await line.evaluate((el) => el.scrollWidth <= el.clientWidth), "wraps rather than clips").toBe(true);
  // Walking on clears it.
  await page.locator(".walk-back").click();
  await expect(page.locator(".walk .walk-problem")).toHaveCount(0);
});

test("Back after a refused advanced input shows Advanced options open", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  await page.evaluate(
    (view) => {
      window.__SAVE_SOURCE__ = { status: "Enter a rate as a number.", settings: view, saved: false };
    },
    settings,
  );
  await addConnection(page, "neon");
  await page.locator("#walk-secret").fill("napi_secret");
  await page.locator(".connection-advanced summary").click();
  await page.locator("#walk-usdPerCuHour").fill("0.1");
  await next(page);
  await page.locator(".walk-finish").click();
  await expect(page.locator(".walk .walk-problem")).toHaveText("Enter a rate as a number.");
  await page.locator(".walk-back").click();
  await expect(page.locator(".connection-advanced")).toHaveJSProperty("open", true);
  await expect(page.locator("#walk-usdPerCuHour")).toHaveValue("0.1");
});

test("Sentry's shared paragraph is said once on a step that carries both parts", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const entry = catalogEntry(settings, "sentry");
  const labels = settings.connections.walkLabels;
  await addConnection(page, "sentry");
  await pick(page, "usage").locator("input").check();
  await pick(page, "crons").locator("input").check();
  await next(page);
  await expect(page.locator(".walk-also")).toHaveText(labels.alsoFor.replace("{title}", partOf(entry, "crons").title));
  await expect(page.locator(".walk .help", { hasText: partOf(entry, "usage").inputsHelp })).toHaveCount(1);
  await expect(page.locator(".walk .help", { hasText: partOf(entry, "crons").help })).toHaveCount(1);
  await expect(page.locator(".walk-need")).toHaveText([partOf(entry, "usage").need, partOf(entry, "crons").need]);

  // Scheduled jobs alone still says where the token is kept.
  await page.locator(".walk-back").click();
  await pick(page, "usage").locator("input").uncheck();
  await next(page);
  await expect(page.locator(".walk-also")).toHaveCount(0);
  await expect(page.locator(".walk .help", { hasText: partOf(entry, "crons").inputsHelp })).toHaveCount(1);
});

/** Azure Cost added, with its tile already on the overview, so Finish is offered early. */
function withAzureTile(settings) {
  const entry = catalogEntry(settings, "azure");
  entry.walk.tile.present = true;
  for (const part of entry.walk.parts) if (part.tile) part.tile.present = true;
}

test("an early Finish forgets what Next refused, and a refusal from Rust is the only line left", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withAzureTile);
  const refusal = "Enter a monthly budget above zero.";
  await page.evaluate(
    ([view, status]) => { window.__SAVE_SOURCE__ = { status, settings: view, saved: false }; },
    [settings, refusal],
  );
  await goToPage(page, "sources");
  await page.locator('.connection-row[data-kind="azure"]').click();
  await next(page);
  const saved = await page.locator("#walk-account").inputValue();
  await page.locator("#walk-account").fill("");
  await next(page);
  await expect(page.locator(".walk-problem")).toHaveCount(1);
  await page.locator("#walk-account").fill(saved);
  await page.locator(".walk-finish-early").click();
  await expect(page.locator(".walk .walk-problem")).toHaveCount(1);
  await expect(page.locator(".walk .walk-problem")).toHaveText(refusal);
});

test("a Finish whose call fails leaves no refusal line beside the failure", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, withAzureTile);
  await goToPage(page, "sources");
  await page.locator('.connection-row[data-kind="azure"]').click();
  await next(page);
  await page.locator("#walk-account").fill("");
  await next(page);
  await expect(page.locator(".walk-problem")).toHaveCount(1);
  await page.locator("#walk-account").fill("stacmecost");
  await page.evaluate(() => { window.__SAVE_SOURCE_THROWS__ = true; });
  await page.locator(".walk-finish-early").click();
  await expect(page.locator("#settingsStatus")).toHaveText(settings.connections.saveFailed);
  await expect(page.locator(".walk-problem")).toHaveCount(0);
});

// The Check button on a source's steps. Every word below is a fixture standing
// in for Rust's: the page adds none of its own.
const CHECK_REFUSED = "GitHub refused the token for this account.";
/** Copilot set up, so Rust would offer its Check (`checkable`). */
const copilotCheckable = (settings) => {
  withCopilotRow(settings);
  catalogEntry(settings, "copilot").walk.checkable = true;
};
const checkAnswer = (settings) => {
  const refreshed = structuredClone(settings);
  partOf(catalogEntry(refreshed, "copilot"), "billed").lastRead = {
    text: CHECK_REFUSED,
    attention: true,
  };
  return {
    status: null,
    settings: refreshed,
    check: {
      kind: "copilot",
      summary: "Checked just now.",
      pending: false,
      parts: [
        { id: "billed", title: "Billed to you", line: { text: CHECK_REFUSED, attention: true } },
        {
          id: "personal",
          title: "Personal",
          line: { text: "Read OK just now", attention: false, note: "Read on its own schedule." },
        },
      ],
    },
  };
};

test("Check calls the command once with the kind, shows Rust's checking label while pending, and paints Rust's lines", async ({
  page,
  baseURL,
}) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, copilotCheckable);
  await page.evaluate(() => {
    window.__CHECK__ = () => new Promise((resolve) => { window.__CHECK_RELEASE__ = resolve; });
  });
  const labels = settings.connections.walkLabels;
  const rowStatus = await page.locator('.connection-row[data-kind="copilot"]').textContent();
  await page.locator('.connection-row[data-kind="copilot"]').click();
  const check = page.locator(".walk-check-button");
  await expect(check).toHaveText(labels.checkLabel);
  await expect(page.locator(".walk-check-help")).toHaveText(labels.checkHelp);
  await check.click();
  await expect(check, "Rust's checking label while pending").toHaveText(labels.checkingLabel);
  await expect(check).toBeDisabled();
  await page.evaluate((answer) => window.__CHECK_RELEASE__(answer), checkAnswer(settings));
  await expect(page.locator('[data-check="billed"]')).toHaveText(`Billed to you: ${CHECK_REFUSED}`);
  await expect(page.locator('[data-check="billed"]')).toHaveClass(/walk-problem/);
  await expect(page.locator('[data-check="personal"]')).toHaveText(
    "Personal: Read OK just now Read on its own schedule.",
  );
  await expect(page.locator(".walk-check-summary")).toHaveText("Checked just now.");
  await expect(page.locator(".walk-check-button"), "the button is back").toHaveText(labels.checkLabel);
  // The refreshed payload carries the fresh read onto the part's own line.
  await expect(pick(page, "billed").locator(".walk-pick-lastread")).toHaveText(CHECK_REFUSED);
  expect(await calls(page, "settings_check_source")).toEqual([
    { command: "settings_check_source", args: { kind: "copilot" } },
  ]);
  expect(await writesOf(page), "a Check writes nothing").toEqual(["settings_check_source"]);
  await page.locator(".walk-cancel").click();
  await expect(page.locator('.connection-row[data-kind="copilot"]'), "the row's status is unchanged").toHaveText(
    rowStatus,
  );
});

test("a source Rust does not offer a Check for shows no button", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, (edit) => {
    withoutAzure(edit);
    catalogEntry(edit, "azure").walk.checkable = false;
  });
  expect(catalogEntry(settings, "azure").walk.checkable).toBe(false);
  await addConnection(page, "azure");
  await expect(page.locator(".walk-check-button")).toHaveCount(0);
});

test("About's tab carries Rust's badge only while an update is waiting", async ({ page, baseURL }) => {
  // The dumped sample offers an update.
  const settings = await openSettings(page, baseURL);
  const word = navItem(settings, "about").badge;
  expect(settings.about.updates.available).toBeTruthy();
  expect(word).toBeTruthy();
  const badge = page.locator('.nav-item[data-page="about"] .nav-badge');
  await expect(badge).toHaveText(word);
  // Real text: a screen reader reads it with the tab's name.
  await expect(page.getByRole("button", { name: `About ${word}` })).toBeVisible();
  await expect(badge).not.toHaveAttribute("aria-hidden");
  await expect(page.locator('.nav-item[data-page="window"] .nav-badge')).toHaveCount(0);
});

test("About's tab has no badge when no update is waiting, and follows a re-check", async ({ page, baseURL }) => {
  await openSettings(page, baseURL, null, null, null, (settings) => {
    settings.about.updates.available = null;
    settings.about.updates.badge = null;
    navItem(settings, "about").badge = null;
  });
  const badge = page.locator('.nav-item[data-page="about"] .nav-badge');
  await expect(badge).toHaveCount(0);
  // A manual re-check that finds one, mid-session.
  const settings = await fixture(baseURL, 'sample-settings.json');
  await page.evaluate((updates) => { window.__UPDATES__ = updates; }, settings.about.updates);
  await tab(page, 'about').click();
  await expect(badge).toHaveText(navItem(settings, "about").badge);
});

test.describe("App page checkboxes and About's links (#870)", () => {
  test("each checkbox sits beside its label, not across the field", async ({ page, baseURL }) => {
    await openSettings(page, baseURL);
    for (const [on, id] of [["privacy", "general-crash-reporting"], ["window", "general-window-size"]]) {
      await tab(page, on).click();
      const box = await page.locator(`#${id}`).boundingBox();
      const label = await page.locator(`label[for="${id}"]`).boundingBox();
      const field = await page.locator(`.field:has(> #${id})`).boundingBox();
      // Within a few px of the label's right edge, and nowhere near field-wide.
      expect(box.x - (label.x + label.width), id).toBeGreaterThanOrEqual(0);
      expect(box.x - (label.x + label.width), id).toBeLessThan(16);
      expect(box.width, id).toBeLessThan(field.width / 4);
      // One row: the box is vertically level with its label.
      expect(Math.abs(box.y + box.height / 2 - (label.y + label.height / 2)), id).toBeLessThan(6);
    }
  });

  test("each About link is a button named by Rust's label and sends only its index", async ({ page, baseURL }) => {
    const settings = await openSettings(page, baseURL);
    await tab(page, "about").click();
    const links = settings.about.links;
    expect(links).toHaveLength(3);
    for (const [index, link] of links.entries()) {
      const control = page.getByRole("button", { name: link.label, exact: true });
      await expect(control).toHaveCount(1);
      await control.click();
      const sent = await calls(page, "open_about_link");
      expect(sent).toHaveLength(index + 1);
      // The argument is the index alone: no URL ever leaves the webview.
      expect(sent[index].args).toEqual({ index });
    }
    // The URL text beside each stays selectable and is not an anchor.
    await expect(page.locator(".link-row .link-url").first()).toHaveText(links[0].url);
    await expect(page.locator(".settings-body a")).toHaveCount(0);
  });
});

test("the setup route lists only the rows it names, whatever their kind", async ({ page, baseURL }) => {
  // The route is Rust's own (`settings::setup_route` over the fixture's rows).
  const settings = await openSettings(page, baseURL);
  const { rows: needing, heading } = settings.connectionRoute;
  expect(needing).toEqual(settings.connections.rows.filter(r => r.status.attention).map(r => r.id));
  expect(needing.length).toBeGreaterThan(0);
  await page.evaluate(() => window.__SOLADOR_SETTINGS_TEST__.open({ source: "setup" }));
  await expect(page.locator(".connection-heading h2")).toHaveText(heading);
  await expect(currentPage(page)).toHaveAttribute("data-page", "sources");
  await expect(page.locator(".all-connections")).toBeVisible();
  const listed = await page.locator(".connection-row").evaluateAll(rows => rows.map(r => r.dataset.connection));
  expect(listed).toEqual(needing);
  await expect(page.locator(".connection-group")).toHaveCount(0);
  // All sources leaves the route, and the groups are back.
  await page.locator(".all-connections").click();
  await expect(page.locator(".connection-group").first()).toBeVisible();
});

test("a setup route that names no row says so in Rust's words", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL, undefined, undefined, undefined, fixture => {
    fixture.connectionRoute = { ...fixture.connectionRoute, rows: [] };
  });
  await page.evaluate(() => window.__SOLADOR_SETTINGS_TEST__.open({ source: "setup" }));
  await expect(page.locator(".connection-row")).toHaveCount(0);
  await expect(page.locator(".connection-list")).toContainText(settings.connectionRoute.empty);
});

test("finishing a source on the setup page asks Rust for the page again", async ({ page, baseURL }) => {
  const settings = await openSettings(page, baseURL);
  const needing = settings.connectionRoute.rows;
  expect(needing).toContain("openclaw");
  await page.evaluate(() => window.__SOLADOR_SETTINGS_TEST__.open({ source: "setup" }));
  await expect(page.locator(".connection-row")).toHaveCount(needing.length);
  // After the save Rust's page no longer lists the row it just set up.
  const left = needing.filter(id => id !== "openclaw");
  await page.evaluate(view => { window.__SETTINGS_VIEW__ = () => view; },
    { ...settings, connectionRoute: { ...settings.connectionRoute, rows: left } });
  await page.locator('[data-connection="openclaw"]').click();
  await page.locator(".walk-remove").click();
  await page.locator(".walk-finish").click();
  await expect(page.locator(".walk")).toHaveCount(0);
  const asks = await page.evaluate(() => window.__CALLS__.filter(c => c.command === "settings_view").map(c => c.args));
  expect(asks.at(-1)).toEqual({ route: { source: "setup" } });
  await expect(page.locator(".connection-heading h2")).toHaveText(settings.connectionRoute.heading);
  const listed = await page.locator(".connection-row").evaluateAll(rows => rows.map(r => r.dataset.connection));
  expect(listed).toEqual(left);
});
