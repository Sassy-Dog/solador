import { test, expect } from "@playwright/test";
import fs from "node:fs/promises";
import path from "node:path";
import { dashboardWithTiles, openTileFull } from "./tile-full.js";

/**
 * Generates the product screenshots solador.app and the README show, from the
 * **showcase** fixtures (`npm run fixtures:showcase`, `--showcase` on the dump
 * flags).
 *
 * Not a test — it makes no claim about what is *right*, only a faithful
 * picture of what the frontend renders. It lives here because everything it
 * needs already does: `csp_server.py` serves `app/ui/` under the app's real
 * CSP, and every payload is dumped by Rust. So the screenshots are produced by
 * the shipped code from the shipped palette, on any machine, headless, with no
 * GUI session and nothing to capture by hand.
 *
 * The point of that is drift. A screenshot taken once with a window manager is
 * a photograph of a build that no longer exists — it survives re-palettes,
 * renames and layout changes without anyone noticing it has started lying.
 * Re-running `npm run screenshots` is how this one cannot.
 *
 * The showcase is not the e2e suite's fixture set. Those exercise every
 * failure a panel can render, which is right for a test and wrong for a
 * picture of the product; the showcase is a working morning with exactly one
 * tile out of true. That claim is asserted where the payload is built
 * (`the_showcase_dashboard_has_exactly_one_tile_out_of_true` in main.rs), and
 * the overview shot below checks the rendered chip row says the same.
 *
 * Excluded from `npm test` by `testMatch` in playwright.config.js; run it with
 * `npm run screenshots`.
 */

const OUT = path.resolve(__dirname, "..", "..", "site", "assets", "screenshots");

/** Every panel command the frontend issues, answered from the showcase dumps. */
const PAYLOADS = {
  dashboard_view: "sample-showcase-dashboard.json",
  repos: "sample-showcase-repos.json",
  runners: "sample-showcase-runners.json",
  containers: "sample-showcase-containers.json",
  ai_usage: "sample-showcase-ai-usage.json",
  usage: "sample-showcase-usage.json",
  azure_cost: "sample-showcase-azure.json",
  crons: "sample-showcase-crons.json",
  openclaw: "sample-showcase-openclaw.json",
  services: "sample-showcase-services.json",
};

/**
 * The cockpit payload, keyed by the grid width it was laid out for.
 *
 * `app.js` asks for the cockpit *at* its measured grid width, because Rust
 * sizes the host grid for it. Answering every width with one payload is how a
 * narrow shot once showed overlapping host cards: a layout computed for 2732px
 * painted into a 900px window. So each viewport below has its own dump, and a
 * width with none is refused, never approximated. The widths are what those
 * viewports measure (the hero's 1440, and 908, 900, 462 and 440 wide, less the page padding; a tile's Full view asks
 * at the window's own width too, which is why each close-up's width has a dump as well); a CSS change that
 * moves them fails here loudly, and the fix is to re-measure and re-pin them in package.json's `fixtures:showcase`.
 */
const COCKPITS = {
  1416: "sample-showcase-cockpit-1416.json",
  908: "sample-showcase-cockpit-908.json",
  900: "sample-showcase-cockpit-900.json",
  884: "sample-showcase-cockpit-884.json",
  876: "sample-showcase-cockpit-876.json",
  462: "sample-showcase-cockpit-462.json",
  440: "sample-showcase-cockpit-440.json",
  438: "sample-showcase-cockpit-438.json",
  416: "sample-showcase-cockpit-416.json",
};

/** The box `.tile-shot img` crops each panel image into on solador.app (site.css, 311x195 at the 3-up layout). */
const SHOT_W = 311;
const SHOT_H = 195;
/**
 * Every box the card is seen in, as [width, height]. `.tile-shot img` keeps one
 * aspect, 311:195 (site.css, #699), at every width, so the crop is the same at
 * 3-up (1280: 311 wide), 2-up (800: about 330) and 1-up (390: about 328): with
 * the aspect fixed, only the aspect decides what is cut. One entry,
 * not three; `site.spec.js` measures the real boxes at those widths.
 */
const SHOT_BOXES = [[SHOT_W, SHOT_H]];

const fixture = async (baseURL, name) => (await fetch(`${baseURL}/${name}`)).json();

/**
 * `tileSource` swaps the showcase overview for one `all`-scoped tile of that
 * source (the showcase overview has no Containers, Usage, Sentry Crons or
 * OpenClaw tile), so the panel shot is that tile's Full view of the showcase
 * readings. Without it the overview is the showcase's own.
 */
async function stubShowcase(page, baseURL, tileSource = null, edit = null) {
  const answers = {};
  for (const [command, file] of Object.entries(PAYLOADS)) {
    answers[command] = await fixture(baseURL, file);
  }
  if (tileSource) answers.dashboard_view = dashboardWithTiles(answers.dashboard_view, [tileSource]);
  edit?.(answers);
  const cockpits = {};
  for (const [width, file] of Object.entries(COCKPITS)) {
    cockpits[width] = await fixture(baseURL, file);
  }
  await page.addInitScript(([vms, cockpits]) => {
    window.__showcaseMisses = [];
    window.__TAURI__ = {
      core: {
        invoke: async (command, args) => {
          if (command !== "cockpit") return vms[command] ?? null;
          const vm = cockpits[args?.width];
          if (!vm) {
            window.__showcaseMisses.push(args?.width);
            throw new Error(`no showcase cockpit dumped for width ${args?.width}`);
          }
          return vm;
        },
      },
    };
  }, [answers, cockpits]);
}

/** Every cockpit request so far was answered at its own width. */
async function expectNoMisses(page) {
  expect(await page.evaluate(() => window.__showcaseMisses)).toEqual([]);
}

/**
 * A panel as an operator sees it from a tile: the overview, the tile's View
 * button, then Full view (`tileFull`). Rust's showcase payload answers the
 * panel's command whatever the tile asked for.
 */
async function loadTileFull(page, baseURL, source, edit = null) {
  await stubShowcase(page, baseURL, source, edit);
  await page.goto("/index.html");
  await openTileFull(page, source);
  await page.waitForTimeout(300); // sparklines animate in
  await expectNoMisses(page);
}

/**
 * The Containers card says "on this machine and on a remote host", so the crop
 * the site shows must include a remote host's section, not only this machine's.
 * The image is scaled to cover the card box, anchored top left: whatever lies
 * past the covered region is cut.
 */
async function expectRemoteHostInCrop(panel) {
  const box = await panel.boundingBox();
  const sections = panel.locator(".cont-section");
  expect(await sections.count()).toBeGreaterThan(1);
  await expect(sections.last()).toBeVisible();
  const remote = await sections.last().boundingBox();
  const scale = Math.max(SHOT_W / box.width, SHOT_H / box.height);
  const visibleW = SHOT_W / scale;
  const visibleH = SHOT_H / scale;
  expect(remote.y - box.y + remote.height).toBeLessThanOrEqual(visibleH);
  expect(remote.x - box.x).toBeLessThan(visibleW / 2);
}

/**
 * The Hosts card's alt names only the CPU section ("overall and per-core CPU
 * sparklines", #692), because the CPU section is the one part of the card that
 * the crop is certain to show. So the overall CPU chart and every
 * core sparkline must lie wholly inside the top-left `cover` crop of every box
 * in SHOT_BOXES. The width bound cannot fail at these boxes (the scale is set by
 * the width, so `visibleW` equals the panel's width); it guards a future box.
 */
async function expectCpuSectionInCrop(panel) {
  const box = await panel.boundingBox();
  await expect(panel.locator(".cpuChart"), "the overall CPU chart the alt names").toHaveCount(1);
  const charts = panel.locator(".cpuChart, .cores .core .plot");
  const count = await charts.count();
  expect(await panel.locator(".cores .core .plot").count(), "per-core sparklines the alt names").toBeGreaterThan(0);
  for (let i = 0; i < count; i++) await expect(charts.nth(i)).toBeVisible();
  for (const [w, h] of SHOT_BOXES) {
    const scale = Math.max(w / box.width, h / box.height);
    const visibleW = w / scale;
    const visibleH = h / scale;
    for (let i = 0; i < count; i++) {
      const c = await charts.nth(i).boundingBox();
      expect(c.y - box.y + c.height, `chart ${i} ends inside the ${w}x${h} crop`).toBeLessThanOrEqual(visibleH);
      expect(c.x - box.x + c.width, `chart ${i} fits the ${w}x${h} crop's width`).toBeLessThanOrEqual(visibleW + 0.5);
    }
  }
}

/**
 * What a card says must lie wholly inside the crop the site shows: Usage's says
 * "Neon, Sentry and Vercel consumption", AI Usage's alt says a meter for each
 * limit. Every card is anchored top left: `cover` scales the image to fill the
 * box, and what lies below the top `visibleH` is cut. The crop must also keep
 * the panel's full width, because these panels' values are right-aligned.
 */
/**
 * A Repos tile set to Sections (Configure → Layout): the tile and the payload
 * Rust scopes to it both carry the choice. The overview shot keeps the default
 * Cards, so the site shows both layouts.
 */
function inSections(answers) {
  const view = answers.dashboard_view;
  for (const tile of [...view.tiles, ...view.layout.tiles]) {
    if (tile.source === "ghWorkflows") tile.repoLayout = "sections";
  }
  answers.repos = { ...answers.repos, layout: "sections" };
}

/**
 * The GitHub Repos card says repos are "grouped by the organization or account
 * that owns it", so every owner's name must lie inside the top-left `cover` crop. Cards
 * put the second owner beside the first, past the crop's right edge; Sections
 * stack the owners down the left, which is why that shot is taken in Sections.
 */
async function expectEveryOwnerInCrop(panel) {
  const box = await panel.boundingBox();
  const names = panel.locator(".gh-owner-name, .gh-owner:not([data-continued]) .gh-repo-name");
  expect(await names.count(), "the showcase has two owners").toBeGreaterThan(1);
  for (const [w, h] of SHOT_BOXES) {
    const scale = Math.max(w / box.width, h / box.height);
    for (const name of await names.all()) {
      await expect(name).toBeVisible();
      const at = await name.boundingBox();
      const label = `${await name.textContent()} inside the ${w}x${h} crop`;
      expect(at.x - box.x + at.width, label).toBeLessThanOrEqual(w / scale + 0.5);
      expect(at.y - box.y + at.height, label).toBeLessThanOrEqual(h / scale + 0.5);
    }
  }
}

async function expectWholeInCrop(panel, selectors) {
  const box = await panel.boundingBox();
  for (const selector of selectors) {
    await expect(panel.locator(selector)).toHaveCount(1);
    await expect(panel.locator(selector)).toBeVisible();
  }
  for (const [w, h] of SHOT_BOXES) {
    const scale = Math.max(w / box.width, h / box.height);
    const visibleW = w / scale;
    const visibleH = h / scale;
    expect(visibleW, `${w}x${h} shows the panel's full width`).toBeGreaterThanOrEqual(box.width - 0.5);
    for (const selector of selectors) {
      const section = await panel.locator(selector).boundingBox();
      expect(section.y - box.y + section.height, `${selector} ends inside the ${w}x${h} crop`).toBeLessThanOrEqual(visibleH + 0.5);
    }
  }
}

test.beforeAll(async () => {
  await fs.mkdir(OUT, { recursive: true });
});

test.describe("at 2x: the shots people look at", () => {
  test.use({ deviceScaleFactor: 2 });

  test("the showcase overview", async ({ page, baseURL }) => {
    await page.setViewportSize({ width: 1440, height: 800 });
    await stubShowcase(page, baseURL);
    await page.goto("/index.html");
    await expect(page.locator("#dashboardOverview")).toBeVisible();
    // `SHOWCASE_TILES` in main.rs: a layout beyond the shipped default.
    await expect(page.locator(".db-tile")).toHaveCount(6);
    // The hero's two claims beyond the defaults: AI Usage's four provider
    // cards stacked one above the next (the tile is narrow on purpose: stacked
    // cards read as one list of plans, a row of them as a wall), and the Azure
    // Cost card's budget meter and daily spend chart.
    const plans = page.locator('.db-tile[data-source="aiUsage"] .db-host');
    await expect(plans).toHaveCount(4);
    const boxes = [];
    for (const card of await plans.all()) {
      await expect(card).toBeVisible();
      boxes.push(await card.boundingBox());
    }
    for (const [i, box] of boxes.entries()) {
      expect(Math.abs(box.x - boxes[0].x), "AI Usage's cards share one column").toBeLessThanOrEqual(0.5);
      if (i) expect(box.y, "each AI Usage card sits below the last").toBeGreaterThanOrEqual(boxes[i - 1].y + boxes[i - 1].height);
    }
    // The alt says "against its budget": the card's meter, beside its chart.
    for (const part of [".db-cost-meter", ".db-cost-chart"]) {
      await expect(page.locator(`.db-tile[data-source="azureCost"] ${part}`)).toBeVisible();
    }
    // The picture has to say what the copy beside it says: one thing is not
    // right, and it is the failing repo.
    const chips = page.locator(".db-attention-items [data-action=\"attention\"]");
    await expect(chips).toHaveCount(1);
    await expect(chips).toContainText("GitHub Repos");
    await expectNoMisses(page);
    await page.screenshot({ path: path.join(OUT, "overview.png"), fullPage: true });
  });

  // [selector, file name, viewport width, tile source]. A tile's Full view gives
  // its panel the whole window and lays it out in columns, so the window is sized
  // to the shape each image needs, not to the old card: `site/index.html` crops
  // every image into a 311x195 box with `object-fit: cover`, so the
  // image's shape decides what the card shows (#672). 908 for the panels whose
  // two-column rows read as a card (repos, runners), 462 for the rest, where a
  // panel stacks as it did in its old card: Containers keeps the remote host
  // under this machine's, Azure Cost keeps its projected-vs-budget bar and daily
  // spend chart (asserted below). Usage is 440, narrower: it is the one panel
  // shorter than the box's shape, so at 462 `cover` scaled it by its height and
  // cut its right-aligned values (expectWholeInCrop). AI Usage is 462: four
  // plans lead it in one column at any width, and Copilot's breakdowns put
  // Antigravity's past the crop at any width where the card stays legible, so
  // it is kept legible rather than wide:
  // the crop keeps Claude's and Codex's meters (asserted below) and cuts
  // Copilot's and Antigravity's, which the full PNG (the README's close-up)
  // and the hero still show.
  // Hosts is one card — this machine's — at 900: the whole host
  // grid at 1800 wide and 2x is a 3500px image for a tile that shows a few
  // hundred. Hosts asks Rust for the cockpit at the window's own width (900) as
  // well as the overview's (876), so both have a dump; every other window
  // asks at its own width and its overview's too.
  for (const [selector, name, width, source] of [
    ["#cockpit > .card >> nth=0", "hosts", 900, "hosts"],
    ["#reposPanel", "repos", 908, "ghWorkflows"],
    ["#runnersPanel", "runners", 908, "ghRunners"],
    ["#containersPanel", "containers", 462, "containers"],
    ["#aiUsagePanel", "ai-usage", 462, "aiUsage"],
    ["#usagePanel", "usage", 440, "usage"],
    ["#cronsPanel", "crons", 462, "sentryCrons"],
    ["#servicesPanel", "services", 462, "services"],
    ["#azurePanel", "azure-cost", 462, "azureCost"],
    ["#openclawPanel", "openclaw", 462, "openclawAgents"],
  ]) {
    test(`panel: ${name}`, async ({ page, baseURL }) => {
      await page.setViewportSize({ width, height: 1200 });
      await loadTileFull(page, baseURL, source, name === "repos" ? inSections : null);
      const panel = page.locator(selector);
      await expect(panel).toBeVisible();
      if (name === "containers") await expectRemoteHostInCrop(panel);
      if (name === "repos") await expectEveryOwnerInCrop(panel);
      if (name === "usage") {
        await expectWholeInCrop(panel, ["neon", "sentry", "vercel"].map((id) => `.pv-section[data-provider="${id}"]`));
      }
      if (name === "ai-usage") {
        await expectWholeInCrop(panel, ['.pv-section[data-plan="claude-plan"]', '.pv-section[data-plan="codex-plan"]']);
      }
      if (name === "azure-cost") {
        await expectWholeInCrop(panel, ["budget", "dailyTrend"].map((id) => `.pv-section[data-section="${id}"]`));
      }
      if (name === "hosts") await expectCpuSectionInCrop(panel);
      await panel.screenshot({ path: path.join(OUT, `panel-${name}.png`) });
    });
  }
});

/**
 * solador.app's social card, from `og-card.html` (not shipped). Its images are
 * answered from `site/` itself, so the card shows the same mark and the same
 * overview the site serves, the overview written by the test above in this run.
 * Runs last for that reason: Playwright runs a file's tests in order unless
 * told otherwise, and this config does not.
 */
test("the social card", async ({ page }) => {
  const site = path.resolve(__dirname, "..", "..", "site");
  await page.setViewportSize({ width: 1200, height: 630 });
  await page.route("https://og.test/**", async (route) => {
    const { pathname } = new URL(route.request().url());
    if (pathname === "/") return route.fulfill({ path: path.join(__dirname, "og-card.html") });
    return route.fulfill({ path: path.join(site, pathname) });
  });
  await page.goto("https://og.test/");
  await page.waitForLoadState("networkidle");
  await page.screenshot({ path: path.join(site, "assets", "og.png") });
});
