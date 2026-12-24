import { expect } from "@playwright/test";

// What the Settings specs share: the IPC double over Rust's dumped payloads,
// the ways to a page, and the stores a source can be in.

/** The page is served under the app's real policy (csp_server.py), and a
 *  blocked style or script surfaces as a console error rather than a thrown
 *  exception. Settings builds its whole DOM at runtime, which is exactly the
 *  shape of code that reaches for an inline `style=""` and silently loses it
 *  under `style-src 'self'`. */
export function guardCsp(test) {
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
}

export const fixture = async (baseURL, name) => (await fetch(`${baseURL}/${name}`)).json();

// The overview's toolbar button: the only way into Settings (#647).
export const SETTINGS_BUTTON = '.db-chrome [data-action="settings"]';

export const TEST_RESULT = "✓ ubu-01 · agent v0.4.0";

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
export async function stubIpc(page, cockpit, settings, probe, updates, discover, search) {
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
            if (command === "settings_save_host" && window.__HOST_REFUSAL__) {
              return { status: window.__HOST_REFUSAL__, settings, saved: false };
            }
            // Rust says whether these two were saved, or refused.
            if (command === "settings_set_account_org" || command === "settings_save_host" && !window.__HOST_STATUS__) {
              return { status: "Saved.", settings, saved: true };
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
export const GRANTED = [
  ...Array.from({ length: 900 }, (_, i) => `acme/svc-${String(i + 1).padStart(3, "0")}`),
  "acme/claims-api", "acme/claims-batch", "acme/claims-docs", "acme/claims-etl", "acme/claims-web",
  "acme/legacy-vault", "acme/gadget", "acme/widget",
];
export const ARCHIVED = new Set(["acme/legacy-vault"]);
/** Watched by the fixture's other account, so its row names that account. */
export const FOREIGN = { "acme/claims-web": "personal" };
export const untrackPrompt = (slug) => `Stop tracking ${slug}? Its watched workflows (release.yml) are forgotten.`;

/** The summary `settings_discover_repos` answers with, for whichever account
 *  asked. A test passes its own object (a failure's `reason`, orgs) instead. */
export const defaultDiscovery = (settings, given) => async (args) =>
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
export const searchOver = (settings) => async ({ id, query }) => {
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

export const calls = (page, command) =>
  page.evaluate((c) => window.__CALLS__.filter((call) => call.command === c), command);

/** Loads the app with the IPC stub installed and opens Settings. */
export async function openSettings(page, baseURL, probe, updates, discover, edit, search) {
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
export async function goToPage(page, id) {
  const back = page.locator("#settingsBack");
  if (await back.isVisible()) await back.click();
  await page.locator(`.nav-item[data-page="${id}"]`).click();
}

/** One entry of the settings list in the payload, by its page. */
export const navGroup = (settings, id) => settings.nav.groups.find((g) => g.id === id);
export const navItem = (settings, id) => settings.nav.groups
  .flatMap((g) => [...g.items, ...g.sections.flatMap((section) => section.items)])
  .find((item) => item.page === id);

export async function openConnection(page, id) {
  await goToPage(page, "sources");
  await page.locator(`[data-connection="${id}"]`).click();
}

/** An account's card: a saved account's row opens it directly. */
export async function openAccountCard(page, id) {
  await openConnection(page, `account:${id}`);
}

/** An account's steps: its row opens the card, and the card's button leads to them. */
export async function openAccountSteps(page, id) {
  await openAccountCard(page, id);
  await page.locator(".edit-account").click();
}

export async function addConnection(page, kind) {
  await goToPage(page, "add-source");
  await page.locator(`.connection-catalog [data-kind="${kind}"]`).click();
}

// Exercise the visible route into the editor, including catalog-only providers.
export const tab = (page, id) => ({ click: async () => {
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

export const catalogEntry = (settings, kind) => settings.connections.catalog.find((entry) => entry.kind === kind);

export const partOf = (entry, id) => entry.walk.parts.find((part) => part.id === id);

export const saves = (page) => calls(page, "settings_save_source");

export const pick = (page, part) => page.locator(`.walk-pick[data-part="${part}"]`);

/** Makes Actions billing ready in the payload: Copilot's Organization part is no longer blocked. */
export const billingReady = (settings) => { delete partOf(catalogEntry(settings, "copilot"), "org").blockedBy; };

/** Rust's removal heading, `Remove {title}?`, for the source being removed. */
export const removeHeading = (labels, title) => labels.removeTitle.replace("{title}", title);

/** A store where Anthropic is added: the row the operator clicks, and the
 *  choices the steps read back. */
export function withAnthropic(settings) {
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

// Neon and Vercel: one part and one typed id each, so the question is skipped.
export const PROVIDERS = [
  { kind: "neon", part: "neon", title: "Neon", id: "orgId", field: "#walk-orgId", typed: "org-fond-sea-1" },
  { kind: "vercel", part: "vercel", title: "Vercel", id: "teamId", field: "#walk-teamId", typed: "team_abc" },
];

/** A store where the provider is not added, whatever the fixture holds. */
export function withoutProvider({ kind }) {
  return (settings) => {
    const part = catalogEntry(settings, kind).walk.parts[0];
    part.on = false;
    part.secret.stored = false;
    for (const input of part.inputs) input.value = "";
    settings.connections.rows = settings.connections.rows.filter((row) => row.kind !== kind);
  };
}

/** A store where the provider is added: its row, its key and its saved id. */
export function withProvider({ kind, id }, saved) {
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

/** The status object Rust gives a paused row, taken from the fixture's paused host. */
export const pausedStatus = (settings) =>
  settings.connections.rows.find((row) => row.kind === "host" && row.status.text === "Paused").status;

export const pausedMachine = (settings) => {
  const row = settings.connections.rows.find((item) => item.kind === "local");
  row.enabled = false;
  row.status = pausedStatus(settings);
};

/** The two accounts the fixture carries: one with a token and repos depending
 *  on it, one with neither. Named by what they are *for* rather than by index,
 *  so a fixture reordering fails loudly here instead of quietly asserting the
 *  wrong row. */
export const accountsOf = (settings) => {
  const rows = settings.accounts.rows;
  const owning = rows.find((row) => row.repos.length > 0);
  const spare = rows.find((row) => row.repos.length === 0);
  expect(owning, "the fixture has no account with repos attributed").toBeTruthy();
  expect(spare, "the fixture has no account with nothing attributed").toBeTruthy();
  return { owning, spare };
};

export const accountRow = (settings, id) => settings.connections.rows.find((row) => row.entityId === id);

/** A store where Azure Cost is not added, whatever the fixture holds. */
export function withoutAzure(settings) {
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
export const READS = new Set([
  "cockpit", "dashboard_view", "settings_view", "settings_test_host",
  // Asked once at boot for the window's title bar (app.js, `title_bar.rs`).
  "window_chrome",
  // The panels' own reads, which the overview polls under Settings.
  "containers", "repos", "runners", "ai_usage", "usage", "azure_cost", "actions_billing",
  "services", "crons", "openclaw",
  "settings_probe_status_vendor", "settings_probe_host_certificate",
  "settings_discover_repos", "settings_search_repos",
]);

export const writesOf = (page) =>
  page.evaluate(
    (reads) => window.__CALLS__.map((call) => call.command).filter((command) => !reads.includes(command)),
    [...READS],
  );

/** A store where Copilot's two personal parts are on, as one from before they were split
 *  reads: a token stored, the username saved. */
export function withCopilotPersonal(settings) {
  const entry = catalogEntry(settings, "copilot");
  entry.walk.added = true;
  for (const id of ["personal", "billed"]) {
    const part = partOf(entry, id);
    part.on = true;
    part.secret.stored = true;
    part.inputs[0].value = "example-user";
  }
}

/** Copilot added with Personal and Billed to you on, and its token stored, with
 *  a row on the Sources list to open it from. */
export function withCopilotRow(settings) {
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

/** Billed to you has a last read, in Rust's words; Personal has none. */
export const billedRefused = (settings) => {
  withCopilotRow(settings);
  partOf(catalogEntry(settings, "copilot"), "billed").lastRead = {
    text: "GitHub refused the token for this account.",
    attention: true,
    detail: "Last read OK 2h ago",
  };
};

/** A store where Sentry is not added, whatever the fixture holds. */
export function withoutSentry(settings) {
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

/** Rust's sentence for the tick that removes the tiles `nouns` name with the save. */
export const removeTickText = (labels, ...nouns) =>
  labels.removeTiles.replace("{tiles}", nouns.join(labels.removeTilesJoin));

/** A store where OpenClaw is not added: the steps Add source opens, blank. */
export function withoutOpenClaw(settings) {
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

/** A store where OpenClaw is added and its bearer token is (or is not) stored. */
export const withOpenClawToken = (stored) => (settings) => {
  const gateway = partOf(catalogEntry(settings, "openclaw"), "gateway");
  gateway.secret.stored = stored;
  gateway.inputs[0].value = "wss://saved.example";
};

/** Copilot set up, so Rust would offer its Check (`checkable`). */
export const copilotCheckable = (settings) => {
  withCopilotRow(settings);
  catalogEntry(settings, "copilot").walk.checkable = true;
};

export const checkAnswer = (settings) => {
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

// The Check button on a source's steps. Every word below is a fixture standing
// in for Rust's: the page adds none of its own.
export const CHECK_REFUSED = "GitHub refused the token for this account.";
