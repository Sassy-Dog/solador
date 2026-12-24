import { test, expect } from "@playwright/test";
import { openDashboard } from "./dashboard-stub.js";
import { boxes, lastArgs, swapReport } from "./tile-full.js";

const action = (page, name) =>
  page.locator(`#dashboardOverview [data-action="${name}"]`);
const tile = (page, source) => page.locator(`[data-tile="overview-${source}"]`);
const viewButton = (page, source) => tile(page, source).getByRole("button", { name: "View", exact: true });
// A tile's Full view the way an operator enters it: View, then Full view.
async function openFull(page, source) {
  await viewButton(page, source).click();
  await page.getByRole("menuitem", { name: "Full view", exact: true }).click();
  await expect(page.locator("#fullView")).toBeVisible();
}
async function openDetail(page, source) {
  await viewButton(page, source).click();
  await page.getByRole("menuitem", { name: "Detail", exact: true }).click();
}
const savedLayout = (page) =>
  page.evaluate(() => JSON.parse(localStorage.getItem("test-dashboard")));

// These are IPC response fixtures, not a test-side alert evaluator. Rust tests
// exercise severity, scoping and disk persistence; these exercise the real UI.
function warningFrame(view, acknowledged, critical = false) {
  const result = structuredClone(view), source = result.sources.find(s => s.id === 'hosts');
  const row = structuredClone(source.rows[0]);
  row.label = 'mac-n87k';
  row.attention = critical || !acknowledged;
  row.metrics[1] = {
    ...row.metrics[1], value: '25.2 / 32 GB', fraction: .7875,
    color: critical ? '#ef6b5b' : '#e9b44c',
    acknowledgement: {
      metric:'ram', acknowledged, available:acknowledged || !critical,
      badge: acknowledged && !critical ? 'Acknowledged' : '',
      actionLabel: acknowledged ? 'Clear RAM acknowledgement' : 'Acknowledge RAM warning',
      help: critical ? 'RAM is critical and needs attention. Only warnings are acknowledged.' :
        'RAM warnings acknowledged until cleared; critical alerts remain enabled.',
    },
  };
  row.color = row.valueColor = row.metrics[1].color;
  source.rows = [row];
  source.warnings = [];
  source.attentionCount = row.attention ? 1 : 0;
  result.attention = result.attention.filter(s => s.source !== 'hosts');
  if (row.attention) result.attention.push({source:'hosts', label:'Machines · 1', color:row.metrics[1].color, target:{tile:'overview-hosts'}});
  return result;
}

test('machine warnings can be acknowledged and cleared from details without changing the reading', async ({page, baseURL}) => {
  const initial = await openDashboard(page, baseURL, false, view => Object.assign(view, warningFrame(view, false)));
  const acknowledged = warningFrame(initial, true);
  await page.evaluate(next => { window.__ACK_RESPONSE__ = next; }, acknowledged);
  await tile(page, 'hosts').getByRole('button', {name:/^mac-n87k/}).click();
  const inspector = page.locator('.db-inspector');
  const acknowledge = inspector.getByRole('button', {name:'Acknowledge RAM warning', exact:true});
  await acknowledge.click();
  await expect(inspector.getByRole('button', {name:'Clear RAM acknowledgement'})).toBeVisible();
  await expect(tile(page, 'hosts').getByRole('img', {name:'RAM: Acknowledged', exact:true})).toBeVisible();
  await expect(page.locator('.db-end')).toHaveCount(0);
  expect(await page.locator('.db-live-note').evaluate(el => el.getBoundingClientRect().height)).toBeLessThanOrEqual(1);
  // A ✓ beside the value, never a standing line of text under the meter.
  await expect(tile(page, 'hosts').getByRole('img', {name:'RAM: Acknowledged', exact:true})).toHaveText('✓');
  await expect(tile(page, 'hosts').getByText('Acknowledged', {exact:true})).toHaveCount(0);
  await expect(tile(page, 'hosts').getByRole('meter', {name:'mac-n87k RAM'})).toHaveAttribute('aria-valuenow', '78.75');
  await expect(action(page, 'attention').filter({hasText:'Machines'})).toHaveCount(0);
  expect(await page.evaluate(() => window.__CALLS__.filter(c => c.command === 'machine_acknowledge_warning'))).toEqual([
    {command:'machine_acknowledge_warning', args:{hostId:initial.sources.find(s=>s.id==='hosts').rows[0].id, metric:'ram', acknowledged:true, width:expect.any(Number)}},
  ]);
  await page.evaluate(next => { window.__ACK_RESPONSE__ = next; }, initial);
  await inspector.getByRole('button', {name:'Clear RAM acknowledgement'}).click();
  await expect(inspector.getByRole('button', {name:'Acknowledge RAM warning'})).toBeVisible();
  await expect(action(page, 'attention').filter({hasText:'Machines'})).toBeVisible();
  expect(await page.evaluate(() => window.__CALLS__.filter(c => c.command === 'machine_acknowledge_warning').at(-1).args.acknowledged)).toBe(false);
});

test('failed acknowledgement keeps the warning actionable and allows retry', async ({page, baseURL}) => {
  const initial = await openDashboard(page, baseURL, false, view => Object.assign(view, warningFrame(view, false)));
  await page.evaluate(() => { window.__FAIL_ACK__ = true; });
  await tile(page, 'hosts').getByRole('button', {name:/^mac-n87k/}).click();
  const acknowledge = page.getByRole('button', {name:'Acknowledge RAM warning',exact:true});
  await acknowledge.click();
  const failure = page.locator('.db-warning-control .db-action-error');
  await expect(failure).toHaveText('Could not save the warning acknowledgement.');
  // The persistent live region announces once; repainting a reading must not
  // insert fresh live alerts or mutate that announcement on every poll.
  await expect(failure).not.toHaveAttribute('role', 'alert');
  await page.evaluate(() => {
    window.__ANNOUNCEMENTS__ = 0;
    new MutationObserver(() => window.__ANNOUNCEMENTS__++)
      .observe(document.querySelector('.db-live-note'), {subtree:true,childList:true,characterData:true});
  });
  await page.evaluate(() => refreshPanels());
  await expect(failure).toBeVisible();
  expect(await page.evaluate(() => window.__ANNOUNCEMENTS__)).toBe(0);
  await expect(acknowledge).toBeEnabled();
  await expect(action(page, 'attention').filter({hasText:'Machines'})).toBeVisible();
  await expect(tile(page, 'hosts').getByRole('img', {name:'RAM: Acknowledged', exact:true})).toHaveCount(0);
  await page.evaluate(next => { window.__FAIL_ACK__ = false; window.__ACK_RESPONSE__ = next; }, warningFrame(initial, true));
  await acknowledge.click();
  await expect(page.getByRole('button', {name:'Clear RAM acknowledgement'})).toBeEnabled();
  await expect(tile(page, 'hosts').getByRole('img', {name:'RAM: Acknowledged', exact:true})).toBeVisible();
});

test('an acknowledgement failure stays with its machine when changing inspectors', async ({page, baseURL}) => {
  await openDashboard(page, baseURL, false, view => Object.assign(view, warningFrame(view, false)));
  await page.evaluate(() => { window.__FAIL_ACK__ = true; });
  await tile(page, 'hosts').getByRole('button', {name:/^mac-n87k/}).click();
  await page.getByRole('button', {name:'Acknowledge RAM warning',exact:true}).click();
  await expect(page.locator('.db-action-error')).toBeVisible();
  await openDetail(page, 'ghWorkflows');
  await page.evaluate(() => refreshPanels());
  await expect(page.locator('.db-action-error')).toHaveCount(0);
});

test('an old poll cannot undo an acknowledgement and duplicate clicks cannot submit twice', async ({page, baseURL}) => {
  const initial = await openDashboard(page, baseURL, false, view => Object.assign(view, warningFrame(view, false)));
  await tile(page, 'hosts').getByRole('button', {name:/^mac-n87k/}).click();
  await page.evaluate(next => {
    window.__ACK_RESPONSE__ = next;
    window.__HOLD_ACK__ = true;
    window.__HOLD_READ__ = true;
  }, warningFrame(initial, true));
  await expect.poll(() => page.evaluate(() => typeof window.__RELEASE_READ__)).toBe('function');
  const acknowledge = page.getByRole('button', {name:'Acknowledge RAM warning',exact:true});
  await acknowledge.press('Enter');
  await expect(acknowledge).toBeDisabled();
  await page.evaluate(() => window.__RELEASE_ACK__());
  const clear = page.getByRole('button', {name:'Clear RAM acknowledgement'});
  await expect(clear).toBeEnabled();
  await expect(clear).toBeFocused();
  await page.evaluate(() => window.__RELEASE_READ__());
  await expect(clear).toBeVisible();
  await expect(action(page, 'attention').filter({hasText:'Machines'})).toHaveCount(0);
  expect(await page.evaluate(() => window.__CALLS__.filter(c => c.command === 'machine_acknowledge_warning').length)).toBe(1);
});

test('critical attention stays visible with a saved acknowledgement in table and list views', async ({page, baseURL}) => {
  const initial = await openDashboard(page, baseURL, false, view => Object.assign(view, warningFrame(view, true, true)));
  await tile(page, 'hosts').getByRole('button', {name:/^mac-n87k/}).click();
  const inspector = page.locator('.db-inspector');
  for (const view of ['Table', 'List']) {
    await inspector.getByRole('button', {name:view,exact:true}).click();
    await expect(inspector.getByText('RAM is critical and needs attention. Only warnings are acknowledged.', {exact:true})).toBeVisible();
    await expect(inspector.getByRole('button', {name:'Clear RAM acknowledgement'})).toBeVisible();
    await expect(inspector.getByRole('button', {name:'Acknowledge RAM warning',exact:true})).toHaveCount(0);
    await expect(action(page, 'attention').filter({hasText:'Machines'})).toBeVisible();
    await expect(tile(page, 'hosts').getByRole('img', {name:'RAM: Acknowledged', exact:true})).toHaveCount(0);
  }
  await page.evaluate(next => window.__SET_DASHBOARD__(next), warningFrame(initial, true));
  await expect(tile(page, 'hosts').getByRole('img', {name:'RAM: Acknowledged', exact:true})).toBeVisible();
  for (const width of [390, 240, 1280]) {
    await page.setViewportSize({width, height:900});
    await expect(inspector.getByRole('button', {name:'Clear RAM acknowledgement'})).toBeVisible();
    const controls = inspector.locator('.db-warning-controls');
    expect(await controls.evaluate(el => el.getBoundingClientRect().right)).toBeLessThanOrEqual(width);
    expect(await controls.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
    // Existing repository columns elsewhere have a minimum width below 390px.
    if (width >= 390)
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
  }
});

test("dashboard toolbar icons keep accessible labels and keyboard tooltips through editing", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  const toolbar = page.locator(".db-chrome");
  // There is no toolbar button for Solador's own Full view any more (#647).
  await expect(toolbar.getByRole("button", { name: "Full view", exact: true })).toHaveCount(0);
  for (const name of ["Fit window to tiles", "Edit dashboard", "Settings"]) {
    const button = toolbar.getByRole("button", { name, exact: true });
    await expect(button).toBeVisible();
    await button.focus();
    await expect(button.getByRole("tooltip")).toBeVisible();
  }
  const edit = toolbar.locator('[data-action="edit"]');
  await edit.press("Enter");
  for (const name of ["Add tile", "Undo"]) {
    const button = toolbar.getByRole("button", { name, exact: true });
    await expect(button.locator("svg")).toHaveCount(1);
    await expect(button.getByRole("tooltip", {includeHidden:true})).toHaveText(name);
  }
  await expect(edit).toHaveAccessibleName("Done editing");
  await expect(edit.getByRole("tooltip")).toHaveText("Done editing");
  await expect(edit).toHaveAttribute("aria-pressed", "true");
  await edit.press("Enter");
  await expect(edit).toHaveAccessibleName("Edit dashboard");
  await expect(edit).toHaveAttribute("aria-pressed", "false");
  // The toolbar carries no app icon or app-name heading; issues sit in its left
  // slot on the overview and hide in a tile's Full view.
  await expect(toolbar.locator(".brandmark")).toHaveCount(0);
  await expect(toolbar.locator("h1")).toHaveCount(0);
  await expect(toolbar.locator(".db-attention")).toBeVisible();
  await openFull(page, "hosts");
  await expect(toolbar.locator(".db-attention")).toBeHidden();
  await expect(toolbar.getByRole("img")).toHaveCount(0);
  await expect(toolbar.getByRole("button", {name:"Settings", exact:true}).locator("svg")).toHaveCount(1);
  await toolbar.getByRole("button", {name:"Settings", exact:true}).click();
  await page.locator('#settingsClose').click();
  await expect(page.locator('#fullView')).toBeVisible();
  // Edit in a tile's Full view goes to that tile's settings page and back.
  await edit.focus();
  await edit.press('Enter');
  await expect(page.locator('#tilePage h2')).toHaveText('Machines');
  await page.locator('#settingsClose').click();
  await expect(page.locator('#fullView')).toBeVisible();
});

test("Fit window to tiles sends the measured content height from either view, and a failure sits under the toolbar", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  // A window much taller than its tiles: the button must measure the tiles,
  // never the viewport.
  await page.setViewportSize({ width: 1280, height: 3000 });
  const toolbar = page.locator(".db-chrome");
  const fit = toolbar.getByRole("button", { name: "Fit window to tiles", exact: true });
  const fits = () => page.evaluate(() => window.__CALLS__.filter(c => c.command === "window_fit_height").map(c => c.args));
  const measured = () => page.evaluate(() => ({
    contentHeight: Math.ceil(document.body.getBoundingClientRect().height),
    viewportHeight: document.documentElement.clientHeight,
    auto: false,
  }));

  await fit.click();
  const overview = await measured();
  expect(overview.contentHeight).toBeLessThan(3000);
  expect(overview.viewportHeight).toBe(3000);
  expect(await fits()).toEqual([overview]);

  await openFull(page, "hosts");
  await fit.click();
  expect((await fits())[1]).toEqual(await measured());

  await page.evaluate(() => { window.__FAIL_FIT__ = true; });
  await fit.click();
  const notice = page.locator("#fullView > .db-chrome + .db-action-error");
  await expect(notice).toHaveText("Couldn't fit the window: exit full screen first");
  await page.evaluate(() => { window.__FAIL_FIT__ = false; });
  await fit.click();
  await expect(page.locator(".db-action-error")).toHaveCount(0);
});

test('Full runners share Detail tables and the saved view choice', { tag: '@webkit' }, async ({page, baseURL}) => {
  await openDashboard(page, baseURL, true);
  await tile(page, 'ghRunners').getByRole('button', {name:/MACOS · ARM64/}).click();
  await action(page, 'tileFull').click();
  const panel = page.locator('#runnersPanel');
  await expect(page.locator('#fullView > .topbar')).toBeHidden();
  await expect(panel.locator('.db-detail-table')).toBeVisible();
  await expect(panel.locator('thead th')).toHaveText(['Runner', 'Organization', 'OS', 'Architecture', 'Labels', 'Status']);
  const list = panel.getByRole('button', {name:'List', exact:true});
  await list.click();
  await expect(list).toHaveAttribute('aria-pressed', 'true');
  // The Full view's choice is the tile's own, and Detail's is separate.
  const runnersTile = async () => (await savedLayout(page)).tiles.find(t => t.id === 'overview-ghRunners');
  expect(await runnersTile()).toMatchObject({runnerFullView:'list', detailView:'table'});
  await page.keyboard.press('Escape');
  await openDetail(page, 'ghRunners');
  await expect(page.getByRole('button',{name:'Table',exact:true})).toHaveAttribute('aria-pressed','true');
  await page.getByRole('button',{name:'List',exact:true}).click();
  await expect.poll(async () => (await runnersTile()).detailView).toBe('list');
  expect((await runnersTile()).runnerFullView).toBe('list');
  await page.getByRole('button',{name:'Table',exact:true}).click();
  await expect.poll(async () => (await runnersTile()).detailView).toBe('table');
  await tile(page,'ghRunners').getByRole('button',{name:/MACOS · ARM64/}).click();
  await action(page, 'tileFull').click();
  await expect(panel.locator('.db-detail-table')).toHaveCount(0);
  await panel.getByRole('button',{name:'Table',exact:true}).click();
  await expect(panel.locator('.db-detail-table')).toBeVisible();
  for (const width of [375,1200]) {
    await page.setViewportSize({width,height:900});
    expect(await panel.locator('tbody tr').first().evaluate(el=>el.getBoundingClientRect().height)).toBeLessThanOrEqual(36);
    expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
  }
  const absent = panel.locator('tr[data-kind="absent"]').first();
  await absent.focus();
  await page.evaluate(()=>refreshPanels());
  await expect(absent).toBeFocused();
  await absent.press('Shift+F10');
  await expect(page.locator('.ctx-menu')).toBeVisible();
  await page.keyboard.press('Escape');
  await panel.getByRole('button',{name:'List',exact:true}).click();
  await expect(panel.locator('.db-detail-table')).toHaveCount(0);
  const statuses = await panel.evaluate(p => [...p.querySelectorAll('.gh-runner-status')].map(el => [el.scrollWidth, el.clientWidth]));
  expect(statuses.length).toBeGreaterThan(0);
  for (const [scroll, client] of statuses) expect(scroll).toBeLessThanOrEqual(client);
});

test("a GitHub Runners tile's Full table keeps Status in view, labels on one line", async ({page, baseURL}) => {
  await page.setViewportSize({width:1800, height:1200});
  await openDashboard(page, baseURL, true);
  await openFull(page, "ghRunners");
  const panel = page.locator('#runnersPanel');
  await expect(panel.locator('.db-detail-table')).toBeVisible();
  const edge = await panel.evaluate(el => el.getBoundingClientRect().right);
  expect(await panel.locator('thead th').last().evaluate(el => el.getBoundingClientRect().right)).toBeLessThanOrEqual(edge);
  const row = panel.locator('tbody tr', {hasText:'mac-s1'});
  expect(await row.evaluate(el => el.getBoundingClientRect().height)).toBeLessThanOrEqual(36);
  // The custom label leads; GitHub's own, which OS and Architecture already
  // say, are the ones a narrow cell gives up — and the tooltip still has all.
  await expect(row.locator('.db-label-chip').first()).toHaveText('xcode-16');
  await expect(row.locator('td.gh-runner-labels')).toHaveAttribute('title', 'self-hosted, macOS, ARM64, xcode-16');
});

test('machine volumes use sorted aligned columns in both Detail views', async ({page,baseURL}) => {
  const model = await openDashboard(page,baseURL);
  const host = model.sources.find(s=>s.id==='hosts').rows.find(r=>r.volumes?.length>1);
  await page.locator(`[data-action="row"][data-source="hosts"][data-id="${host.id}"]`).first().click();
  const volumes = page.locator('.db-volume-table');
  const mounts = host.volumes.map(v=>v.mount).sort();
  for (const view of ['Table','List']) {
    await page.getByRole('button',{name:view,exact:true}).click();
    // Both views draw this table, so the button says which one is up.
    await expect(page.getByRole('button',{name:view,exact:true})).toHaveAttribute('aria-pressed','true');
    await expect(volumes.locator('tbody th')).toHaveText(mounts);
    await expect(volumes.locator('thead th')).toHaveText(['Volume','Used','Total','Use','']);
    const columns = await page.locator('.db-inspector-body').evaluate(body=>[...body.querySelectorAll('.db-volume-table tbody tr')].map(row=>[...row.cells].map(c=>c.getBoundingClientRect().right)));
    expect(columns).toHaveLength(mounts.length);
    expect(columns[0][0]).toBeGreaterThan(0);
    for (const positions of columns) expect(positions).toEqual(columns[0]);
  }
});

test('a volume hidden from Detail leaves the table and can be unhidden there', async ({page,baseURL}) => {
  const model = await openDashboard(page,baseURL);
  const host = model.sources.find(s=>s.id==='hosts').rows.find(r=>r.volumes?.length>1);
  const mount = host.volumes[0].mount;
  await page.locator(`[data-action="row"][data-source="hosts"][data-id="${host.id}"]`).first().click();
  const inspector = page.locator('.db-inspector');
  const hide = inspector.getByRole('button',{name:`Hide ${mount}`,exact:true});
  // A refused save keeps the volume where it was and says why beside the
  // volumes, never inside the button it came from.
  await page.evaluate(() => { window.__FAIL_VOLUME__ = true; });
  await hide.click();
  const error = inspector.locator('.db-volumes > .db-action-error');
  await expect(error).toHaveText('Could not save the hidden volumes.');
  await expect(inspector.locator('button .db-action-error')).toHaveCount(0);
  await expect(hide).toHaveAccessibleName(`Hide ${mount}`);
  await expect(hide).toBeFocused();
  await page.evaluate(() => { window.__FAIL_VOLUME__ = false; });
  await hide.click();
  await expect(error).toHaveCount(0);
  await expect(inspector.locator('.db-volume-table tbody th')).toHaveText(host.volumes.map(v=>v.mount).filter(m=>m!==mount).sort());
  const line = inspector.locator('.db-hidden-volume');
  await expect(line).toHaveText(`Hidden: ${mount}Unhide`);
  const unhide = line.getByRole('button',{name:`Unhide ${mount}`});
  await expect(unhide).toBeFocused();
  await unhide.click();
  await expect(inspector.locator('.db-hidden-volume')).toHaveCount(0);
  await expect(inspector.locator('.db-volume-table tbody th')).toHaveText(host.volumes.map(v=>v.mount).sort());
  await expect(hide).toBeFocused();
  expect(await page.evaluate(() => window.__CALLS__.filter(c => c.command === 'machine_set_volume_hidden').map(c => c.args))).toEqual([
    {hostId:host.id, mount, hidden:true, width:expect.any(Number)},
    {hostId:host.id, mount, hidden:true, width:expect.any(Number)},
    {hostId:host.id, mount, hidden:false, width:expect.any(Number)},
  ]);
});

test('the Machines tile hides its Disk strip volume from the strip itself', async ({page,baseURL}) => {
  const model = await openDashboard(page,baseURL);
  const host = model.sources.find(s=>s.id==='hosts').rows.find(r=>r.metrics?.[4]?.mount);
  const mount = host.metrics[4].mount;
  const card = tile(page,'hosts').locator('.db-host').filter({has:page.locator(`[data-action="row"][data-id="${host.id}"]`)});
  const hide = card.getByRole('button',{name:`Hide ${mount}`,exact:true});
  // Held in place but invisible until the card is hovered or focused, so the
  // percentage never moves.
  await page.mouse.move(0,0);
  await expect(hide).toBeHidden();
  await card.hover();
  await expect(hide).toBeVisible();
  await page.evaluate(() => { window.__FAIL_VOLUME__ = true; });
  await hide.click();
  await expect(card.locator('.db-metric > .db-action-error')).toHaveText('Could not save the hidden volumes.');
  await page.evaluate(() => { window.__FAIL_VOLUME__ = false; });
  await hide.click();
  await expect(card.locator('.db-action-error')).toHaveCount(0);
  await expect(page.locator('.db-inspector')).toBeHidden();
  expect(await page.evaluate(() => window.__CALLS__.filter(c => c.command === 'machine_set_volume_hidden').map(c => c.args))).toEqual([
    {hostId:host.id, mount, hidden:true, width:expect.any(Number)},
    {hostId:host.id, mount, hidden:true, width:expect.any(Number)},
  ]);
});

test('each machine on the Machines tile sits in its own card', async ({page,baseURL}) => {
  await openDashboard(page,baseURL);
  // One read on the tile, here and below: the tile outlives the 1s repaint, the
  // elements in it do not, and one replaced since it was found measures 0 (#978).
  const cards = await tile(page,'hosts').evaluate(t => [...t.querySelectorAll('.db-host')].map(el => {
    const style = getComputedStyle(el), box = el.getBoundingClientRect();
    return {border:style.borderTopWidth, radius:parseFloat(style.borderTopLeftRadius), top:box.top, bottom:box.bottom};
  }));
  expect(cards.length).toBeGreaterThan(1);
  for (const [i, c] of cards.entries()) {
    expect(c.border).toBe('1px');
    expect(c.radius).toBeGreaterThan(0);
    if (i) expect(c.top - cards[i-1].bottom).toBeGreaterThanOrEqual(6);
  }
});

test('GPU memory reads VRAM, and a unified machine says so on RAM and VRAM', async ({page,baseURL}) => {
  // Rust authors the tooltip (only where the producer reports unified memory);
  // this holds the tile to painting it on exactly those two meters.
  const unified = 'Unified memory: the CPU and GPU share one pool, so VRAM is part of RAM';
  await openDashboard(page, baseURL, false, view => {
    const rows = view.sources.find(s => s.id === 'hosts').rows;
    for (const i of [1, 3]) rows[0].metrics[i].title = unified;
  });
  const cards = tile(page,'hosts').locator('.db-host');
  const metrics = cards.nth(0).locator('.db-metric');
  await expect(metrics.nth(3).locator('.db-stat-label')).toContainText('VRAM');
  await expect(metrics.nth(1)).toHaveAttribute('title', unified);
  await expect(metrics.nth(3)).toHaveAttribute('title', unified);
  for (const i of [0, 2]) await expect(metrics.nth(i)).not.toHaveAttribute('title', /./);
  await expect(cards.nth(1).locator('.db-metric').nth(3)).not.toHaveAttribute('title', /./);
  await expect(cards.nth(1).locator('.db-metric').nth(3)).toContainText('22.1 / 24 GB');
});

// An AI Usage tile in place of the Services one: the default overview has none.
const withAiUsageTile = (view) => {
  const services = view.layout.tiles.find(t => t.source === 'services');
  Object.assign(services, {id:'overview-aiUsage', source:'aiUsage', title:'AI Usage'});
};

test('the AI Usage tile leads with its plans as rows of the Machines tile\'s meters', async ({page,baseURL}) => {
  const view = await openDashboard(page, baseURL, false, withAiUsageTile);
  const source = view.sources.find(s => s.id === 'aiUsage');
  const plans = source.rows.filter(r => r.scopes.includes('plans'));
  expect(plans.map(r => r.id), 'Claude\'s plan, Codex\'s, the one Copilot card, then Antigravity, first').toEqual(['claude-plan', 'codex-plan', 'copilot-plan', 'antigravity-plan']);
  expect(plans.map(r => r.id), 'one row per plan, first').toEqual(source.rows.slice(0, plans.length).map(r => r.id));
  // Body order: plans, API spend, then the Claude Code line last. Copilot's
  // billing halves are the card's, not rows of their own.
  expect(source.rows.map(r => r.id)).toEqual(['claude-plan', 'codex-plan', 'copilot-plan', 'antigravity-plan', 'anthropic-api', 'openai-api', 'claude-today']);
  expect(source.rows.filter(r => r.label === 'Claude Code'), 'the tokens are one line').toHaveLength(1);
  // Every row answers to its vendor, so a tile can be narrowed to one.
  const vendors = Object.fromEntries(source.rows.map(r => [r.id, r.scopes.filter(s => s === 'anthropic' || s === 'openai' || s === 'copilot' || s === 'antigravity')]));
  expect(vendors).toEqual({'claude-plan': ['anthropic'], 'codex-plan': ['openai'], 'copilot-plan': ['copilot'], 'antigravity-plan': ['antigravity'], 'anthropic-api': ['anthropic'],
    'openai-api': ['openai'], 'claude-today': ['anthropic']});
  // The Copilot billing halves never ask for attention: they cannot raise the
  // red chip. The card is a plan, so only a red seat meter would (this one is green).
  const copilot = source.rows.find(r => r.id === 'copilot-plan');
  expect(copilot.attention).toBe(false);
  expect(copilot.halves.map(h => h.id)).toEqual(['copilot-org', 'copilot-personal']);
  // A row with meters is a card, as a machine is.
  const items = tile(page, 'aiUsage').locator('.db-host');
  await expect(items).toHaveCount(plans.length);
  for (const [i, plan] of plans.entries()) {
    const item = items.nth(i);
    await expect(item.locator('.db-value')).toHaveText(plan.value);
    const expected = await page.evaluate(hex => {
      const n = parseInt(hex.slice(1), 16);
      return `rgb(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255})`;
    }, plan.valueColor);
    await expect(item.locator('.db-value'), 'the verdict in Rust\'s colour').toHaveCSS('color', expected);
    const metrics = item.locator('.db-metric');
    await expect(metrics).toHaveCount(plan.metrics.length);
    for (const [j, m] of plan.metrics.entries()) {
      const meter = tile(page, 'aiUsage').getByRole('meter', {name:`${plan.label} ${m.label}`, exact:true});
      await expect(meter).toHaveAttribute('aria-valuetext', m.value);
      if (m.note) {
        await expect(meter).toHaveAttribute('aria-description', m.note);
        // The note is the hover title on the tile, not a line under the meter.
        await expect(metrics.nth(j)).toHaveAttribute('title', m.note);
      } else {
        await expect(meter).not.toHaveAttribute('aria-description');
        await expect(metrics.nth(j)).not.toHaveAttribute('title');
      }
      await expect(metrics.nth(j).locator('.db-meter-note')).toHaveCount(0);
      await expect(meter.locator('.db-meter-pace')).toHaveCount(m.pace === null ? 0 : 1);
    }
  }
  // An amber verdict is a forecast, so the tile asks for no attention for it.
  expect(plans.some(r => r.valueColor === '#e0a03a' && !r.attention)).toBe(true);

  // Detail lists each limit as a column of its own.
  await openDetail(page, 'aiUsage');
  const headers = await page.locator('#dashboardOverview .db-detail-table thead th').allTextContents();
  for (const label of new Set(plans.flatMap(r => r.metrics.map(m => m.label)))) {
    expect(headers.map(h => h.toLowerCase())).toContain(label.toLowerCase());
  }
});

// The one Copilot card in the overview: the seat's meter, then each billing half
// as GitHub's term and its dollars on one line, with whose bill it is and what
// was used beneath, so the tile's width can never cut the dollars off.
test('the Copilot card paints each billing half with its dollars intact beside a very long organization login at the tile\'s minimum width', async ({page,baseURL}) => {
  const login = 'example-organization-with-a-very-long-login-that-used-to-fill-the-whole-line';
  const view = await openDashboard(page, baseURL, false, (prepared) => {
    withAiUsageTile(prepared);
    const row = prepared.sources.find(s => s.id === 'aiUsage').rows.find(r => r.id === 'copilot-plan');
    row.halves[0].owner = login;
  });
  const source = view.sources.find(s => s.id === 'aiUsage');
  const halves = source.rows.find(r => r.id === 'copilot-plan').halves;
  await page.setViewportSize({ width: 1400, height: 900 });
  // One atomic read per poll: the poll may replace the tile, so each attempt pins
  // the live node to AI Usage's `min_width` (340, `PanelKind::min_width`) and
  // measures in the same evaluation.
  const measure = () => page.evaluate((login) => {
    const t = document.querySelector('[data-tile="overview-aiUsage"]');
    Object.assign(t.style, { width: '340px', maxWidth: '340px', minWidth: '0', justifySelf: 'start' });
    const frame = t.getBoundingClientRect();
    const inside = (el) => { const r = el.getBoundingClientRect(); return r.left >= frame.left && r.right <= frame.right; };
    const card = [...t.querySelectorAll('.db-host')].find(c => c.querySelector('.db-half'));
    const owner = [...card.querySelectorAll('.db-half-owner')].find(o => o.textContent === login);
    const lineHeight = parseFloat(getComputedStyle(owner).lineHeight) || 12;
    return {
      tile: Math.round(frame.width),
      dollarsWhole: [...card.querySelectorAll('.db-half-value')].every(v => v.scrollWidth <= v.clientWidth && inside(v)),
      ownerInside: inside(owner),
      ownerWraps: owner.getBoundingClientRect().height > lineHeight * 1.5,
    };
  }, login);
  await expect.poll(measure, { message: 'the dollars stay whole and the long login wraps at a 340px tile' })
    .toEqual({ tile: 340, dollarsWhole: true, ownerInside: true, ownerWraps: true });
  const card = tile(page, 'aiUsage').locator('.db-host').nth(2);
  await expect(card.locator('.db-item-name')).toHaveText('Copilot · Business');
  await expect(card.locator('.db-half')).toHaveCount(halves.length);
  for (const [i, half] of halves.entries()) {
    const part = card.locator('.db-half').nth(i);
    await expect(part.locator('.db-half-label')).toHaveText(half.label);
    await expect(part.locator('.db-half-value')).toHaveText(half.value);
    if (half.note) await expect(part.locator('.db-half-note')).toHaveText(half.note);
  }
  // The meter and the halves are one card, the seat's meter first.
  const order = await card.evaluate(el => [...el.children].map(c => c.className));
  expect(order.indexOf('db-host-stats')).toBeLessThan(order.indexOf('db-halves'));
});

// A card with only a billing half (no seat read) has no meter, and still gets
// the card treatment, not the compact row's.
test('a Copilot card with only the organization half is a card with no meter', async ({page,baseURL}) => {
  await openDashboard(page, baseURL, false, (prepared) => {
    withAiUsageTile(prepared);
    const row = prepared.sources.find(s => s.id === 'aiUsage').rows.find(r => r.id === 'copilot-plan');
    Object.assign(row, { label: 'Copilot', value: '', metrics: [], halves: [row.halves[0]] });
  });
  const card = tile(page, 'aiUsage').locator('.db-host').filter({ has: page.locator('.db-half') });
  await expect(card).toHaveCount(1);
  await expect(card.locator('.db-item-name')).toHaveText('Copilot');
  await expect(card.locator('.db-host-stats')).toHaveCount(0);
  await expect(card.locator('.db-half')).toHaveCount(1);
  await expect(card.locator('.db-half-value')).toHaveText(/^\$/);
});

// Detail draws each half under the card's row: the table's expanded row and the
// list's, with the label, the dollars, the owner and the note.
for (const view of ['table', 'list']) {
test(`the tile's ${view} Detail shows the Copilot card's billing halves`, async ({page,baseURL}) => {
  const prepared = await openDashboard(page, baseURL, false, (v) => {
    withAiUsageTile(v);
    v.layout.tiles.find(t => t.id === 'overview-aiUsage').detailView = view;
    const t = v.tiles.find(t => t.id === 'overview-aiUsage');
    if (t) t.detailView = view;
  });
  const halves = prepared.sources.find(s => s.id === 'aiUsage').rows.find(r => r.id === 'copilot-plan').halves;
  await openDetail(page, 'aiUsage');
  const resource = page.locator(`#dashboardOverview [data-resource="copilot-plan"]`);
  if (view === 'table') await resource.first().locator('.db-table-toggle').click();
  else await page.locator('#dashboardOverview details[data-resource="copilot-plan"] summary').click();
  const shown = page.locator(`#dashboardOverview .db-detail-extra .db-half`);
  await expect(shown).toHaveCount(halves.length);
  for (const [i, half] of halves.entries()) {
    await expect(shown.nth(i).locator('.db-half-label')).toHaveText(half.label);
    await expect(shown.nth(i).locator('.db-half-value')).toHaveText(half.value);
    if (half.owner) await expect(shown.nth(i).locator('.db-half-owner')).toHaveText(half.owner);
    if (half.note) await expect(shown.nth(i).locator('.db-half-note')).toHaveText(half.note);
  }
});
}

// A meter whose period reset after its read is an empty, grey track beside last
// period's figure. Rust marks its note `noteShown` (viewmodel's
// `Metric::note_shown`) so every surface says why, not only a hover title. The
// frame is the Copilot card's seat meter in that state, in Rust's words
// (`plan_row`'s spend-only verdict, `spend_metric`'s note).
const RESET_NOTE = 'reset since read';
const resetSeat = (view, detailView = null) => {
  withAiUsageTile(view);
  const row = view.sources.find(s => s.id === 'aiUsage').rows.find(r => r.id === 'copilot-plan');
  Object.assign(row, { value: 'reset since read', valueColor: '#9caec5', color: '#9caec5',
    detail: 'Budget has reset since it was read; last period $85.00 / $85.00.' });
  Object.assign(row.metrics[0], { value: '$85.00 / $85.00 · 100%', fraction: null, color: '#9caec5',
    note: RESET_NOTE, noteShown: true });
  if (detailView) {
    view.layout.tiles.find(t => t.id === 'overview-aiUsage').detailView = detailView;
    const t = view.tiles.find(t => t.id === 'overview-aiUsage');
    if (t) t.detailView = detailView;
  }
};

test('the overview tile says why a meter is muted by its reset, and keeps a live note to its hover title', async ({page,baseURL}) => {
  await openDashboard(page, baseURL, false, resetSeat);
  const card = tile(page, 'aiUsage').locator('.db-host').nth(2);
  await expect(card.locator('.db-item-name')).toHaveText('Copilot · Business');
  await expect(card.locator('.db-meter-fill')).toHaveCount(0);
  await expect(card.locator('.db-meter-note')).toHaveText(RESET_NOTE);
  await expect(card.locator('.db-meter-note')).toBeVisible();
  // A live meter's note is not painted: Claude's and Codex's cards have none.
  await expect(tile(page, 'aiUsage').locator('.db-host').first().locator('.db-meter-note')).toHaveCount(0);
});

for (const view of ['table', 'list']) {
test(`the tile's ${view} Detail says why a meter is muted by its reset`, async ({page,baseURL}) => {
  await openDashboard(page, baseURL, false, (v) => resetSeat(v, view));
  await openDetail(page, 'aiUsage');
  const note = page.locator(`#dashboardInspector [data-resource="copilot-plan"] .db-meter-note`);
  await expect(note).toHaveCount(1);
  await expect(note).toHaveText(RESET_NOTE);
  await expect(note).toBeVisible();
  if (view === 'table') {
    // The cell's hover title is the figure alone, not run into its note.
    const cell = page.locator('#dashboardInspector tr[data-resource="copilot-plan"] td', { has: page.locator('.db-meter-note') });
    await expect(cell).toHaveAttribute('title', '$85.00 / $85.00 \u00b7 100%');
  }
  // A live row's figure carries none.
  await expect(page.locator('#dashboardInspector [data-resource="claude-plan"] .db-meter-note')).toHaveCount(0);
});
}

// Local usage on with no `~/.claude/projects` (#913): the tile keeps its Claude
// Code row as `—` with Rust's reason, and the warning names that same row.
// `sample-dashboard-missing-logs.json` is Rust's own view of that state
// (`--dump-dashboard … --missing-logs`).
test('the AI Usage tile keeps a Claude Code row, reading —, while the logs are missing, and its warning names it', async ({page,baseURL}) => {
  const view = await openDashboard(page, baseURL, 'missing-logs', (v) => {
    withAiUsageTile(v);
    const rows = v.sources.find(s => s.id === 'aiUsage').rows;
    // A sibling on the same card with a figure and no reason, to measure against.
    rows.push({ ...rows.find(x => x.id === 'claude-today'), id: 'plain-sibling', label: 'Plain sibling', value: '1.2M today', detail: '', reason: undefined });
  });
  const source = view.sources.find(s => s.id === 'aiUsage');
  const claude = source.rows.find(r => r.id === 'claude-today');
  expect(claude.label).toBe('Claude Code');
  expect(claude.value, 'no fabricated figure').toBe('\u2014');
  expect(claude.detail, "Rust's reason").not.toBe('');
  expect(source.warnings[0].text).toContain(claude.label);
  const row = tile(page, 'aiUsage').locator('.db-item', { has: page.locator('.db-item-name', { hasText: /^Claude Code$/ }) });
  await expect(row).toHaveCount(1);
  await expect(row.locator('.db-value')).toHaveText('\u2014');
  await expect(row).toHaveAttribute('title', `Claude Code \u00b7 \u2014 \u00b7 ${claude.detail}`);
  await expect(tile(page, 'aiUsage').locator('.db-warnings')).toContainText('Claude Code');
  // #925: the reason is visible text on the row's own line, ellipsised, not
  // only the title; the row stays one line.
  const reason = row.locator('.db-value-reason');
  expect(claude.reason, "Rust's own key").toBe(claude.detail);
  await expect(reason).toHaveText(claude.reason);
  await expect(reason).toBeVisible();
  await expect(reason).toHaveCSS('white-space', 'nowrap');
  await expect(reason).toHaveCSS('text-overflow', 'ellipsis');
  await expect(reason).toHaveCSS('overflow', 'hidden');
  await expect(reason, 'after the dash, not at the right edge').toHaveCSS('text-align', 'left');
  // Both in one read: the tile is rebuilt on every reading, and an element
  // replaced between finding and measuring it has no style.
  const [dash, plain] = await tile(page, 'aiUsage').evaluate(el => ['.db-item-reasoned', '.db-item:not(.db-item-reasoned)']
    .map(item => getComputedStyle(el.querySelector(`${item} > .db-value`)).fontSize));
  expect(dash, 'the dash is sized like any value').toBe(plain);
  expect(dash).toMatch(/px$/);
});

// #925: a long reason is cut by an ellipsis on the row's one line; the row is as
// tall as a row with no reason and the card does not overflow sideways.
test('a long reason is truncated on one line without growing the row or the card', { tag: '@webkit' }, async ({page,baseURL}) => {
  const long = 'no Claude usage was found in any log under the projects folder in the last seven days of use';
  await openDashboard(page, baseURL, 'missing-logs', (v) => {
    withAiUsageTile(v);
    const rows = v.sources.find(s => s.id === 'aiUsage').rows;
    // A sibling on the same card with a figure and no reason, to measure against.
    rows.push({ ...rows.find(x => x.id === 'claude-today'), id: 'plain-sibling', label: 'Plain sibling', value: '1.2M today', detail: '', reason: undefined });
    rows.find(x => x.id === 'claude-today').reason = long;
  });
  const card = tile(page, 'aiUsage');
  await expect(card.locator('.db-item-reasoned')).toHaveCount(1);
  // One `evaluate` on the card, which the 1s repaint keeps: the rows in it are
  // replaced, and one resolved in an earlier step measures 0 once detached (#957).
  const measured = await card.evaluate(el => {
    const height = row => row.getBoundingClientRect().height;
    const reasoned = el.querySelector('.db-item-reasoned');
    const reason = reasoned.querySelector('.db-value-reason');
    return {
      heightDifference: Math.abs(height(reasoned) - height(el.querySelector('.db-item:not(.db-item-reasoned)'))),
      truncated: reason.scrollWidth > reason.clientWidth,
      fits: el.scrollWidth <= el.clientWidth,
    };
  });
  expect(measured.heightDifference, 'same height as a row with no reason').toBeLessThanOrEqual(1);
  expect(measured.truncated, 'the ellipsis runs').toBe(true);
  expect(measured.fits, 'no sideways overflow').toBe(true);
});

// #925: `detail` is not always a reason. A Usage row's is its provider id, so a
// Usage `—` carries no `reason` from Rust and paints no reason text.
test('a Usage row reading — paints no reason, because Rust names none', async ({page,baseURL}) => {
  let unmeasured = null;
  const view = await openDashboard(page, baseURL, false, (v) => {
    const services = v.layout.tiles.find(t => t.source === 'services');
    Object.assign(services, {id:'overview-usage', source:'usage', title:'Usage'});
    unmeasured = v.sources.find(s => s.id === 'usage').rows[0];
    unmeasured.value = '\u2014';
  });
  const usage = view.sources.find(s => s.id === 'usage');
  expect(usage.rows.every(r => !('reason' in r)), 'no Usage row names a reason').toBe(true);
  const row = tile(page, 'usage').locator('.db-item', { has: page.locator('.db-item-name', { hasText: unmeasured.label }) }).first();
  await expect(row.locator('.db-value')).toHaveText('\u2014');
  await expect(tile(page, 'usage').locator('.db-value-reason')).toHaveCount(0);
});

// While Anthropic refuses the plan read, the Claude card shows Claude Code's
// status-line figures and Rust says so in the row's `source` (#808).
// `sample-dashboard-statusline.json` is Rust's own view of that state
// (`--dump-dashboard … --plan-statusline`). The card, Detail's list and its
// table each paint the note under the Claude card, in Rust's words.
const STATUS_LINE_NOTE = /^Figures from Claude Code's status line, written \d+m ago\.$/;

test('the AI Usage overview tile paints the Claude card\'s status-line note under its meters, inside a minimum-width tile', async ({page,baseURL}) => {
  const view = await openDashboard(page, baseURL, 'statusline', withAiUsageTile);
  const claude = view.sources.find(s => s.id === 'aiUsage').rows.find(r => r.id === 'claude-plan');
  expect(claude.source, "Rust's sentence").toMatch(STATUS_LINE_NOTE);
  await page.setViewportSize({ width: 1400, height: 900 });
  const card = tile(page, 'aiUsage').locator('.db-host').first();
  await expect(card.locator('.db-item-name')).toHaveText(claude.label);
  const note = card.locator('.db-source-note');
  await expect(note).toHaveText(claude.source);
  await expect(note).toBeVisible();
  const order = await card.evaluate(el => [...el.children].map(c => c.className));
  expect(order.indexOf('db-host-stats'), 'the note is under the meters').toBeLessThan(order.indexOf('db-source-note'));
  // AI Usage's `min_width` is 340 (`PanelKind::min_width`): the note wraps inside it.
  await expect.poll(() => page.evaluate(() => {
    const t = document.querySelector('[data-tile="overview-aiUsage"]');
    Object.assign(t.style, { width: '340px', maxWidth: '340px', minWidth: '0', justifySelf: 'start' });
    const frame = t.getBoundingClientRect();
    const n = t.querySelector('.db-host .db-source-note');
    const stats = t.querySelector('.db-host .db-host-stats').getBoundingClientRect();
    const r = n.getBoundingClientRect();
    return { tile: Math.round(frame.width), inside: r.left >= frame.left && r.right <= frame.right, whole: n.scrollWidth <= n.clientWidth,
      below: r.top >= stats.bottom };
  }), { message: 'the note sits whole inside a 340px tile, below the meters' })
    .toEqual({ tile: 340, inside: true, whole: true, below: true });
});

test('a plan row without a source note paints none on the overview tile', async ({page,baseURL}) => {
  await openDashboard(page, baseURL, false, withAiUsageTile);
  await expect(tile(page, 'aiUsage').locator('.db-host').first()).toBeVisible();
  await expect(tile(page, 'aiUsage').locator('.db-source-note')).toHaveCount(0);
});

for (const view of ['list', 'table']) {
test(`the tile's ${view} Detail paints the Claude card's status-line note`, async ({page,baseURL}) => {
  const prepared = await openDashboard(page, baseURL, 'statusline', (v) => {
    withAiUsageTile(v);
    v.layout.tiles.find(t => t.id === 'overview-aiUsage').detailView = view;
    const t = v.tiles.find(t => t.id === 'overview-aiUsage');
    if (t) t.detailView = view;
  });
  const claude = prepared.sources.find(s => s.id === 'aiUsage').rows.find(r => r.id === 'claude-plan');
  expect(claude.source).toMatch(STATUS_LINE_NOTE);
  await openDetail(page, 'aiUsage');
  const note = page.locator('#dashboardInspector .db-source-note');
  await expect(note).toHaveCount(1);
  await expect(note).toHaveText(claude.source);
  await expect(note).toBeVisible();
  // It belongs to the Claude card's own row.
  await expect(page.locator('#dashboardInspector [data-resource="claude-plan"] .db-source-note').first()).toHaveText(claude.source);
  // The sentence is `source` alone, so it reads once in the row's text, also
  // with the row expanded (`detail` no longer carries it).
  const rowText = async () => (await page.locator('#dashboardInspector [data-resource="claude-plan"]').allInnerTexts()).join('\n');
  const times = (text) => text.split(claude.source).length - 1;
  expect(times(await rowText()), 'once, collapsed').toBe(1);
  if (view === 'table') await page.locator('#dashboardInspector [data-resource="claude-plan"] .db-table-toggle').click();
  else await page.locator('#dashboardInspector details[data-resource="claude-plan"] summary').click();
  expect(times(await rowText()), 'once, expanded').toBe(1);
  if (view === 'table') {
    // The name cell's hover title stays the name, never the sentence.
    const title = await page.locator('#dashboardInspector tr[data-resource="claude-plan"] th').first().getAttribute('title');
    expect(title).toContain(claude.label);
    expect(title).not.toContain(claude.source);
    // A narrow inspector: the note wraps inside its cell instead of running
    // over the meter columns.
    await page.setViewportSize({ width: 700, height: 900 });
    await expect.poll(() => page.evaluate(() => {
      const n = document.querySelector('#dashboardInspector tr[data-resource="claude-plan"] .db-source-note');
      const cell = n.closest('th').getBoundingClientRect(), r = n.getBoundingClientRect();
      return { inside: r.left >= cell.left - 0.5 && r.right <= cell.right + 0.5, whole: n.scrollWidth <= n.clientWidth };
    }), { message: 'the note stays inside its name cell at 700px' }).toEqual({ inside: true, whole: true });
  }
});
}

test('the overview card in the detailed presentation paints the status-line note once', async ({page,baseURL}) => {
  const prepared = await openDashboard(page, baseURL, 'statusline', (v) => {
    withAiUsageTile(v);
    v.layout.tiles.find(t => t.id === 'overview-aiUsage').presentation = 'detailed';
    const t = v.tiles.find(t => t.id === 'overview-aiUsage');
    if (t) t.presentation = 'detailed';
  });
  const claude = prepared.sources.find(s => s.id === 'aiUsage').rows.find(r => r.id === 'claude-plan');
  const card = tile(page, 'aiUsage').locator('.db-host').first();
  await expect(card.locator('.db-source-note')).toHaveText(claude.source);
  const text = await card.innerText();
  expect(text.split(claude.source).length - 1, 'once in the card').toBe(1);
});

// A tile saved with `item:claude-plan`, from when Claude had one card, keeps
// every Claude card. `sample-dashboard-plan-hosts.json` is Rust's own view of two
// hosts signed in to two subscriptions with one plan name.
test("a tile saved for Claude's plan shows both Claude cards", async ({page,baseURL}) => {
  const view = await openDashboard(page, baseURL, 'plan-hosts');
  expect(view.layout.tiles.find(t => t.id === 'overview-aiUsage').scope).toBe('item:claude-plan');
  const rows = view.tiles.find(t => t.id === 'overview-aiUsage').rows;
  expect(rows.map(r => r.label)).toEqual(['Claude \u00b7 Ultra \u00b7 studio-mac', 'Claude \u00b7 Ultra \u00b7 build-box']);
  const cards = tile(page, 'aiUsage').locator('.db-host');
  await expect(cards).toHaveCount(2);
  for (const [i, row] of rows.entries()) {
    await expect(cards.nth(i).locator('.db-item-name')).toHaveText(row.label);
    await expect(cards.nth(i).locator('.db-source-note')).toHaveText(row.source);
  }
  await openDetail(page, 'aiUsage');
  for (const row of rows) {
    const item = page.locator(`#dashboardInspector [data-resource="${row.id}"]`).first();
    await expect(item).toContainText(row.label);
    await expect(item.locator('.db-source-note')).toHaveText(row.source);
  }
  await expect(page.locator('#dashboardInspector')).not.toContainText('no longer available');
});

// A tile's Detail warnings are source-level (its rows follow the scope): it
// paints the source's whole warnings, whatever the tile's scope, so an
// `anthropic` tile whose card shows nothing is still where the chip points and
// its Detail says why (the Codex plan's clock, in the amber a freshness clock
// carries).
test('a narrowed AI Usage tile\'s Detail paints the source\'s warnings, not its own card\'s', async ({page,baseURL}) => {
  await openDashboard(page, baseURL, false, (view) => {
    withAiUsageTile(view);
    view.layout.tiles.find(t => t.id === 'overview-aiUsage').scope = 'anthropic';
    view.sources.find(s => s.id === 'aiUsage').warnings = [{text: 'Codex \u00b7 Plus: as of 20m ago', color: '#e0a03a'}];
    // Rust's card for this tile: nothing to say.
    view.tiles.push({id: 'overview-aiUsage', source: 'aiUsage', cardWarnings: []});
  });
  await expect(tile(page, 'aiUsage')).toBeVisible();
  await expect(tile(page, 'aiUsage').locator('.db-warnings')).not.toContainText('Codex');
  await openDetail(page, 'aiUsage');
  await expect(page.locator('#dashboardInspector')).toContainText('Codex \u00b7 Plus: as of 20m ago');
});

test('a Machines tile can drop its Disk strip, and only Machines tiles offer it', async ({page,baseURL}) => {
  await openDashboard(page,baseURL);
  await onTilePage(page,'ghWorkflows',(own) => expect(own.locator('#tile-showDisk')).toHaveCount(0));
  await onTilePage(page,'hosts',async (own) => {
    await expect(own.locator('#tile-showDisk')).toHaveValue('true');
    await own.locator('#tile-showDisk').selectOption('false');
  });
  expect((await savedLayout(page)).tiles.find(t => t.source === 'hosts').showDisk).toBe(false);
  expect((await savedLayout(page)).tiles.find(t => t.source === 'ghWorkflows').showDisk).toBe(true);
  await page.reload();
  await onTilePage(page,'hosts',(own) => expect(own.locator('#tile-showDisk')).toHaveValue('false'));
});

test('the window-size readout sits next to the top-right icons without shifting the page, and leaves when turned off', async ({page,baseURL}) => {
  await page.setViewportSize({ width: 1024, height: 740 });
  await openDashboard(page, baseURL);
  // A fresh store's overview carries the key, and it is off.
  const pill = page.locator('.window-size');
  await expect(pill).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => window.dashboardReadsDone)).toBeGreaterThan(1);
  const page_ = ['.db-chrome', '.db-grid'];
  const before = await boxes(page, page_);

  await page.evaluate(() => window.__SET_DASHBOARD__({ windowSize: { label: 'Window size' } }));
  await expect(pill).toBeVisible();
  await expect(pill).toHaveAttribute('title', 'Window size');
  // The window, in CSS px, and it follows a resize.
  await expect(pill).toHaveText('1024 × 740');
  await expect(pill).toHaveAttribute('aria-label', 'Window size: 1024 × 740');
  await page.setViewportSize({ width: 640, height: 500 });
  await expect(pill).toHaveText('640 × 500');
  await page.setViewportSize({ width: 1024, height: 740 });
  await expect(pill).toHaveText('1024 × 740');
  // Showing the readout in the top bar does not shift the bar or the tiles.
  expect(await boxes(page, page_)).toEqual(before);
  // Next to the top-right icons, vertically aligned, and click-through.
  const box = await pill.boundingBox();
  const firstIcon = await page.locator('.db-chrome .db-actions button:visible').first().boundingBox();
  expect(box.x + box.width).toBeLessThanOrEqual(firstIcon.x);
  expect(firstIcon.x - (box.x + box.width)).toBeLessThanOrEqual(16);
  expect(Math.abs((box.y + box.height / 2) - (firstIcon.y + firstIcon.height / 2))).toBeLessThanOrEqual(2);
  await expect(pill).toHaveCSS('pointer-events', 'none');

  // It stays beside the top-right icons in a tile's Full view.
  await openFull(page, 'ghWorkflows');
  await expect(pill).toBeVisible();
  const fullBox = await pill.boundingBox();
  const fullIcon = await page.locator('.db-chrome .db-actions button:visible').first().boundingBox();
  expect(fullBox.x + fullBox.width).toBeLessThanOrEqual(fullIcon.x);
  await page.keyboard.press('Escape');

  await page.evaluate(() => window.__SET_DASHBOARD__({ windowSize: null }));
  await expect(pill).toBeHidden();
});

// Settings' heading row is the window's top bar, so Done sits in its 40px band:
// centred, with the side gap the overview's toolbar has on either edge.
test('Settings header keeps space around the logo and Done button', async ({page,baseURL}) => {
  await openDashboard(page,baseURL);
  for (const width of [375,1200]) {
    await page.setViewportSize({width,height:900});
    await action(page,'settings').click();
    const settings = await page.locator('#settings > .topbar').evaluate(el=>{
      const bar=el.getBoundingClientRect(), logo=el.querySelector('img').getBoundingClientRect(), done=el.querySelector('#settingsClose').getBoundingClientRect();
      return {left:logo.left-bar.left,right:bar.right-done.right,above:done.top-bar.top,below:bar.bottom-done.bottom};
    });
    expect(Math.min(settings.left,settings.right)).toBeGreaterThanOrEqual(12);
    expect(Math.min(settings.above,settings.below)).toBeGreaterThanOrEqual(4);
    expect(Math.abs(settings.above-settings.below)).toBeLessThanOrEqual(1);
    await page.locator('#settingsClose').click();
  }
});

/**
 * macOS draws its traffic lights over the toolbar (`titleBarStyle: "Overlay"`),
 * so the toolbar is the window's title bar there: pinned to the top, clear of
 * the lights by Rust's inset, and Tauri's drag region with its buttons still
 * buttons. The numbers are `window_chrome`'s answer on macOS; Rust's tests in
 * `title_bar.rs` hold them. Whether a drag moves the window is the IPC boundary
 * and is the smoke checklist's, not this test's.
 */
test('on macOS the toolbar is the window title bar: pinned, clear of the traffic lights, and a drag region', async ({page,baseURL}) => {
  await page.addInitScript(() => { window.__WINDOW_CHROME__ = { titleBar: { height: 40, inset: 84 } }; });
  await page.setViewportSize({width:1024,height:600});
  await openDashboard(page,baseURL);
  const overview = page.locator('#dashboardOverview > .db-chrome');
  const at = (bar, first) => bar.evaluate((el, first) => {
    const box = el.getBoundingClientRect();
    return { top: box.top, height: box.height, left: box.left, first: el.querySelector(first).getBoundingClientRect().left };
  }, first);
  await expect(overview).toHaveAttribute('data-tauri-drag-region', 'deep');
  await expect(overview).toHaveCSS('user-select', 'none');
  // Attention chips sit directly in the top bar clear of the traffic lights,
  // with no app logo, app-name heading, "Needs Attention" label, or subtitle.
  await expect(overview.locator('.brandmark, h1, h2, .db-attention-note')).toHaveCount(0);
  expect(await at(overview, '.db-attention')).toEqual({ top: 0, height: 40, left: 0, first: 84 });
  // Scrolled, it stays: a bar that scrolled away would leave the window
  // nothing to drag by and the page under the lights.
  await page.evaluate(() => window.scrollTo(0, 400));
  await expect.poll(() => page.evaluate(() => window.scrollY)).toBeGreaterThan(0);
  expect(await at(overview, '.db-attention')).toEqual({ top: 0, height: 40, left: 0, first: 84 });
  // A Full view's way back takes the left slot clear of the lights.
  await openFull(page, 'hosts');
  const full = page.locator('#fullView > .db-chrome');
  await expect(full).toHaveAttribute('data-tauri-drag-region', 'deep');
  expect(await at(full, '.db-back')).toEqual({ top: 0, height: 40, left: 0, first: 84 });
  await page.keyboard.press('Escape');
  // Settings' heading row is the same bar.
  await action(page, 'settings').click();
  const settings = page.locator('#settings > .topbar');
  await expect(settings).toHaveAttribute('data-tauri-drag-region', 'deep');
  await expect(settings).toHaveCSS('user-select', 'none');
  expect(await at(settings, '.brandmark')).toEqual({ top: 0, height: 40, left: 0, first: 84 });
});

test('in macOS full screen, the top bar drops the traffic-light inset and aligns flush with the tiles', async ({page,baseURL}) => {
  await page.addInitScript(() => { window.__WINDOW_CHROME__ = { titleBar: { height: 40, inset: 84 } }; });
  await page.setViewportSize({width:1024,height:600});
  await openDashboard(page,baseURL);
  const overview = page.locator('#dashboardOverview > .db-chrome');
  const firstLeft = (bar, selector) => bar.evaluate((el, s) => el.querySelector(s).getBoundingClientRect().left, selector);
  expect(await firstLeft(overview, '.db-attention')).toBe(84);

  // Entering native full screen hides macOS's traffic lights, so Rust answers inset: 0.
  await page.evaluate(() => { window.__WINDOW_CHROME__ = { titleBar: { height: 40, inset: 0 } }; });
  await page.setViewportSize({width:1440,height:900});
  await expect.poll(() => firstLeft(overview, '.db-attention')).toBe(12);
  const tileLeft = await page.locator('.db-tile').first().evaluate((el) => el.getBoundingClientRect().left);
  expect(await firstLeft(overview, '.db-attention')).toBe(tileLeft);
  await expect(overview).toHaveAttribute('data-tauri-drag-region', 'deep');

  // Leaving full screen restores the traffic-light inset even when `is_fullscreen()`
  // only clears after macOS's exit animation (with no subsequent DOM resize).
  await page.evaluate(() => { window.__WINDOW_CHROME__ = { titleBar: { height: 40, inset: 84 } }; });
  await expect.poll(() => firstLeft(overview, '.db-attention')).toBe(84);
});

test('where the native title bar stays, the toolbar is the same bar with no inset and no drag region', async ({page,baseURL}) => {
  await page.setViewportSize({width:1024,height:600});
  await openDashboard(page,baseURL);
  // Asked once, at boot; the double answers null, as Windows does.
  expect(await page.evaluate(() => window.__CALLS__.filter((call) => call.command === 'window_chrome').length)).toBe(1);
  const overview = page.locator('#dashboardOverview > .db-chrome');
  await expect(overview).not.toHaveAttribute('data-tauri-drag-region');
  await expect(page.locator('#settings > .topbar')).not.toHaveAttribute('data-tauri-drag-region');
  expect(await overview.evaluate((el) => ({ top: el.getBoundingClientRect().top, first: el.querySelector('.db-attention').getBoundingClientRect().left }))).toEqual({ top: 0, first: 12 });
});

/**
 * `window_chrome` can answer after dashboard.js has built the toolbar. The bar
 * already on the page is marked then (`applyTitleBar`), not only a bar built
 * afterwards (`makeChrome`).
 */
test('a window_chrome answer that arrives after the toolbar is built still makes it the title bar', async ({page,baseURL}) => {
  await page.addInitScript(() => {
    window.__WINDOW_CHROME__ = new Promise((resolve) => { window.__answerChrome = resolve; });
  });
  await page.setViewportSize({width:1024,height:600});
  await openDashboard(page,baseURL);
  const overview = page.locator('#dashboardOverview > .db-chrome');
  await expect(overview).not.toHaveAttribute('data-tauri-drag-region');
  await page.evaluate(() => window.__answerChrome({ titleBar: { height: 40, inset: 84 } }));
  await expect(overview).toHaveAttribute('data-tauri-drag-region', 'deep');
  expect(await overview.evaluate((el) => el.querySelector('.db-attention').getBoundingClientRect().left)).toBe(84);
});

test('a refused window_chrome leaves the plain bar and names the command in the console', async ({page,baseURL}) => {
  const errors = [];
  page.on('console', (message) => { if (message.type() === 'error') errors.push(message.text()); });
  // A getter, so the rejection exists only once the command is asked.
  await page.addInitScript(() => {
    Object.defineProperty(window, '__WINDOW_CHROME__', { get: () => Promise.reject('window_chrome refused') });
  });
  await page.setViewportSize({width:1024,height:600});
  await openDashboard(page,baseURL);
  const overview = page.locator('#dashboardOverview > .db-chrome');
  await expect.poll(() => errors.some((text) => text.includes('window_chrome'))).toBe(true);
  await expect(overview).not.toHaveAttribute('data-tauri-drag-region');
  expect(await overview.evaluate((el) => el.querySelector('.db-attention').getBoundingClientRect().left)).toBe(12);
});

test('Detail column positions stay fixed as readings and expanded content change', async ({page,baseURL}) => {
  const model = await openDashboard(page,baseURL);
  await openDetail(page, 'hosts');
  const table = page.locator('#dashboardInspector > .db-inspector-body > .db-table-scroll > table');
  const positions = () => table.locator(':scope > thead th').evaluateAll(cells=>cells.map(c=>({x:c.getBoundingClientRect().x,width:c.getBoundingClientRect().width})));
  const before = await positions();
  const rows = structuredClone(model.sources.find(s=>s.id==='hosts').rows);
  rows[0].metrics[0].value = '100%';
  rows[0].metrics[1].value = '999.9 / 1024 GB';
  rows[0].value = 'Disconnected: waiting for a fresh reading';
  rows[0].label = 'a-machine-with-a-much-longer-name';
  await page.evaluate(rows=>window.__SET_SOURCE_ROWS__('hosts',rows),rows);
  await expect(table.locator(':scope > tbody')).toContainText('999.9 / 1024 GB');
  expect(await positions()).toEqual(before);
  await table.locator('[data-action="detail-toggle"]').first().click();
  expect(await positions()).toEqual(before);
});

test("attention chips toggle their inspector and keep expanded state through refresh", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  const chips = action(page, "attention");
  const first = chips.first(), second = chips.nth(1);
  await expect(first).toHaveAttribute("aria-expanded", "false");
  await first.click();
  await expect(first).toHaveAttribute("aria-expanded", "true");
  await expect(page.locator("#dashboardInspector")).toBeVisible();
  await page.evaluate(() => refreshPanels());
  await expect(first).toHaveAttribute("aria-expanded", "true");
  await first.click();
  await expect(page.locator("#dashboardInspector")).toBeHidden();
  await expect(first).toHaveAttribute("aria-expanded", "false");
  await first.focus();
  await page.keyboard.press("Enter");
  await second.click();
  await expect(first).toHaveAttribute("aria-expanded", "false");
  await expect(second).toHaveAttribute("aria-expanded", "true");
  await action(page, "close").click();
  await expect(second).toHaveAttribute("aria-expanded", "false");
});

test("Detail uses compact aligned table rows and preserves focus through live readings", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL);
  await openDetail(page, "ghWorkflows");
  const rows = page.locator('.db-detail-resource');
  await expect(rows).toHaveCount(6);
  await expect(page.locator('#dashboardOverview .db-detail-table')).toBeVisible();
  // Dependabot's share of PRS is a count column of its own (DEP), right
  // after PRS: the same slot the overview row and the Repos panel give it.
  const table = page.locator('#dashboardOverview .db-detail-table');
  const headers = await table.locator('thead th').allTextContents();
  expect(headers.filter(h => h === 'DEP')).toHaveLength(1);
  expect(headers).not.toContain('DEPENDABOT');
  const dependabotColumn = headers.indexOf('DEP');
  expect(headers[dependabotColumn - 1]).toBe('PRS');
  await expect(table.locator('tr.db-detail-resource[data-resource="acme/gadget"] > *').nth(dependabotColumn)).toHaveText('3');
  await expect(rows.first().locator('[data-action="detail-toggle"]')).toHaveAttribute('aria-expanded', 'false');
  for (const width of [375, 1440]) {
    await page.setViewportSize({width, height:950});
    const boxes = await rows.evaluateAll(els => els.map(el => { const r = el.getBoundingClientRect(); return {x:r.x,y:r.y,bottom:r.bottom,height:r.height}; }));
    expect(new Set(boxes.map(r => r.x)).size).toBe(1);
    for (let i=1; i<boxes.length; i++) expect(boxes[i].y).toBeGreaterThanOrEqual(boxes[i-1].bottom);
    expect(Math.max(...boxes.map(r=>r.height))).toBeLessThanOrEqual(36);
    const columns = await rows.evaluateAll(els=>els.map(el=>[...el.cells].map(c=>c.getBoundingClientRect().x)));
    for (const positions of columns) expect(positions).toEqual(columns[0]);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
  }
  await rows.first().locator('[data-action="detail-toggle"]').click();
  await expect(rows.first().locator('[data-action="detail-toggle"]')).toHaveAttribute('aria-expanded', 'true');
  await expect(rows.first().locator('[data-action="detail-toggle"]')).toBeFocused();
  await expect(page.locator('.db-detail-extra [data-action="openRepo"]').first()).toBeVisible();
  await page.setViewportSize({width:375, height:950});
  await page.locator('#dashboardInspector > .db-inspector-body > .db-table-scroll').evaluate(el => { el.scrollLeft = 200; });
  const scrollLeft = await page.locator('#dashboardInspector > .db-inspector-body > .db-table-scroll').evaluate(el => el.scrollLeft);
  expect(scrollLeft).toBeGreaterThan(0);
  const changed = structuredClone(model.sources.find(s => s.id === 'ghWorkflows').rows);
  changed[0].value = 'Running';
  // The stub keeps the swapped rows until the next swap, so the app's 1s read
  // cannot miss them; what can end the wait is a page that stopped reading,
  // and `swapReport` says which it was.
  await swapReport(page, 'the Running reading', async () => {
    await page.evaluate(rows => window.__SET_SOURCE_ROWS__('ghWorkflows', rows), changed);
    await expect(rows.first()).toContainText('Running');
  });
  await expect(rows.first().locator('[data-action="detail-toggle"]')).toHaveAttribute('aria-expanded', 'true');
  await expect(rows.first().locator('[data-action="detail-toggle"]')).toBeFocused();
  expect(await page.locator('#dashboardInspector > .db-inspector-body > .db-table-scroll').evaluate(el => el.scrollLeft)).toBe(scrollLeft);
  await page.locator('#dashboardInspector > .db-inspector-body > .db-table-scroll').focus();
  changed[0].value = 'Healthy';
  await swapReport(page, 'the Healthy reading', async () => {
    await page.evaluate(rows => window.__SET_SOURCE_ROWS__('ghWorkflows', rows), changed);
    await expect(rows.first()).toContainText('Healthy');
  });
  await expect(page.locator('#dashboardInspector > .db-inspector-body > .db-table-scroll')).toBeFocused();
  expect(await page.locator('#dashboardInspector > .db-inspector-body > .db-table-scroll').evaluate(el => el.scrollLeft)).toBe(scrollLeft);
  // Height reads re-resolve the node inside the evaluate (#793): a boundingBox()
  // on a node the 1 s render just replaced is null.
  const inspectorHeight = () => page.locator('.db-inspector-body').evaluate(el => el.getBoundingClientRect().height);
  const expandedHeight = await inspectorHeight();
  await rows.first().locator('[data-action="detail-toggle"]').click();
  await expect(rows.first().locator('[data-action="detail-toggle"]')).toHaveAttribute('aria-expanded', 'false');
  await expect.poll(inspectorHeight).toBeLessThan(expandedHeight);
});

test("Detail Table/List choice persists per tile and failed saves keep the selected view", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await openDetail(page, 'ghWorkflows');
  const table = page.locator('#dashboardOverview').getByRole('button', {name:'Table', exact:true});
  const list = page.locator('#dashboardOverview').getByRole('button', {name:'List', exact:true});
  await expect(table).toHaveAttribute('aria-pressed', 'true');
  await page.evaluate(() => { window.__FAIL_SAVE__ = true; });
  await list.click();
  await expect(table).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('#dashboardOverview .db-detail-table')).toBeVisible();
  await page.evaluate(() => { window.__FAIL_SAVE__ = false; });
  await list.click();
  await expect(list).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.db-detail-grid details')).toHaveCount(6);
  expect((await savedLayout(page)).tiles.find(t => t.id === 'overview-ghWorkflows').detailView).toBe('list');
  await page.reload();
  await openDetail(page, 'ghWorkflows');
  await expect(list).toHaveAttribute('aria-pressed', 'true');
  await openDetail(page, 'hosts');
  await expect(table).toHaveAttribute('aria-pressed', 'true');
  await openDetail(page, 'ghWorkflows');
  await table.click();
  await expect(table).toHaveAttribute('aria-pressed', 'true');
  expect((await savedLayout(page)).tiles.find(t => t.id === 'overview-ghWorkflows').detailView).toBe('table');
});

test("delayed Detail view saves preserve keyboard focus without stealing it after navigation", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await openDetail(page, 'ghWorkflows');
  const table = page.locator('#dashboardOverview').getByRole('button', {name:'Table', exact:true});
  const list = page.locator('#dashboardOverview').getByRole('button', {name:'List', exact:true});
  const hold = async fail => {
    await page.evaluate(fail => { window.__HOLD_SAVE__ = true; window.__FAIL_SAVE__ = fail; }, fail);
  };
  const release = async () => {
    await page.evaluate(async () => {
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      window.__RELEASE_SAVE__();
    });
  };
  await hold(false);
  await list.focus();
  await list.press('Enter');
  await expect(list).toBeDisabled();
  await release();
  await expect(list).toHaveAttribute('aria-pressed', 'true');
  await expect(list).toBeFocused();
  await hold(true);
  await table.press('Enter');
  await expect(table).toBeDisabled();
  await release();
  await expect(table).toBeEnabled();
  await expect(list).toHaveAttribute('aria-pressed', 'true');
  await expect(table).toBeFocused();
  await hold(false);
  await table.press('Enter');
  await expect(table).toBeDisabled();
  await action(page, 'attention').first().click();
  await expect(action(page, 'close')).toBeFocused();
  await release();
  await expect(action(page, 'close')).toBeFocused();
  await expect(action(page, 'attention').first()).toHaveAttribute('aria-expanded', 'true');
});

test("GitHub tile row limits and runner grouping are saved independently", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await onTilePage(page, "ghWorkflows", (own) => own.locator("#tile-rowLimit").selectOption("all"));
  expect((await savedLayout(page)).tiles.find(t => t.source === "ghWorkflows").rowLimit).toBe("all");
  await expect(tile(page,"ghWorkflows").locator('.db-item')).toHaveCount(6);
  await onTilePage(page, "ghRunners", async (own) => {
    await own.locator("#tile-runnerView").selectOption("list");
    await own.locator("#tile-rowLimit").selectOption("all");
  });
  expect((await savedLayout(page)).tiles.find(t => t.source === "ghRunners").runnerView).toBe("list");
  await page.reload();
  await onTilePage(page, "ghRunners", async (own) => {
    await expect(own.locator("#tile-runnerView")).toHaveValue("list");
    await expect(own.locator("#tile-rowLimit")).toHaveValue("all");
  });
});

// Opens a tile's settings page from its View menu, makes `change` there and
// comes back with Done. `which` is the tile's type or its id.
async function onTilePage(page, which, change) {
  await page.locator(`#dashboardOverview :is([data-source="${which}"], [data-tile="${which}"]) .db-view-button`).click();
  await page.getByRole("menuitem", { name: "Configure", exact: true }).click();
  await expect(page.locator("#tilePage h2")).toBeVisible();
  await change(page.locator("#tilePage"));
  await page.locator("#settingsClose").click();
  await expect(page.locator("#settings")).toBeHidden();
}
const commandArgs = (page, command) =>
  page.evaluate((c) => window.__CALLS__.filter(call => call.command === c).map(call => call.args), command);
// Several 1s polls: every render calls refreshDefaults on a kept block.
// Counts dashboard_view only: the 1s cockpit poll and OpenClaw's 2s poll go
// through the same stub and would satisfy a count of every call without a
// dashboard render (#623).
const afterRepaints = async (page) => {
  const count = () => page.evaluate(() => window.__CALLS__.filter(c => c.command === "dashboard_view").length);
  const start = await count();
  await expect.poll(count, { timeout: 8000 }).toBeGreaterThanOrEqual(start + 2);
};

test("a fresh dashboard groups GitHub Runners by OS and architecture, and an added GitHub Runners tile starts grouped with List one click away", async ({ page, baseURL }) => {
  const original = await openDashboard(page, baseURL);
  expect(original.tiles.find(t => t.source === "ghRunners").runnerView).toBe("grouped");
  await expect(tile(page, "ghRunners").locator('.db-item-name')).toHaveText(["LINUX · ARM64", "MACOS · ARM64"]);
  await action(page, "edit").click();
  await action(page, "catalog").click();
  await page.locator('[data-action="add"][data-id="ghRunners"]').click();
  await expect(page.getByLabel("Runner view", { exact: true })).toHaveValue("grouped");
  await page.getByLabel("Runner view", { exact: true }).selectOption("list");
  await expect(page.getByLabel("Runner view", { exact: true })).toHaveValue("list");
});

test("repo column sorts save direction, survive refresh, and support the keyboard", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  const repos = tile(page, "ghWorkflows");
  for (const column of ["issues", "ready", "prs", "status", "name"]) {
    const header = repos.locator(`[data-action="sort"][data-column="${column}"]`);
    await header.click();
    const saved = (await savedLayout(page)).tiles.find(t => t.source === "ghWorkflows");
    expect(saved.sortBy).toBe(column);
    expect(saved.sortDescending).toBe(!["name", "status"].includes(column));
    await expect(header).toHaveAttribute("aria-pressed", "true");
    await header.press("Enter");
    expect((await savedLayout(page)).tiles.find(t => t.source === "ghWorkflows").sortDescending).toBe(!saved.sortDescending);
    await expect(header).toBeFocused();
  }
  await page.reload();
  await expect(repos.locator('[data-column="name"]')).toHaveAccessibleName("Repo · Descending");
});

test("repo selections persist and filter the tile and its Details", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await onTilePage(page, "ghWorkflows", async (own) => {
    await own.getByLabel("acme/pipe-fitting", {exact:true}).check();
    await own.getByLabel("acme/widget", {exact:true}).check();
    await own.locator("#tile-rowLimit").selectOption("all");
  });
  expect((await savedLayout(page)).tiles.find(t => t.source === "ghWorkflows").selectedRepos).toEqual(["acme/pipe-fitting","acme/widget"]);
  await expect(tile(page,"ghWorkflows").locator('.db-item-name')).toHaveText(["pipe-fitting","widget"]);
  await openDetail(page, "ghWorkflows");
  await expect(page.locator('.db-detail-resource')).toHaveCount(2);
  await page.reload();
  await onTilePage(page, "ghWorkflows", (own) => expect(own.getByLabel("acme/widget", {exact:true})).toBeChecked());
});

test("Rust expanded view renders sorted repos, grouped runners and live meters at narrow and wide sizes", async ({ page, baseURL }) => {
  const expanded = await (await fetch(`${baseURL}/sample-dashboard-expanded.json`)).json();
  await page.route("**/sample-dashboard.json", route => route.fulfill({json:expanded}));
  await page.goto("/index.html");
  await expect(tile(page,"ghWorkflows").locator('.db-item-name')).toHaveText(["gadget","pipe-fitting","widget","flywheel","cogwheel","toolkit"]);
  await expect(tile(page,"ghRunners").locator('.db-item-name')).toHaveText(["LINUX · ARM64","MACOS · ARM64"]);
  // Summary grouped runners omit the redundant breakdown line beneath each row;
  // hover titles and Detailed presentation keep the full counts.
  await expect(tile(page,"ghRunners").locator('.db-row-description')).toHaveCount(0);
  await expect(tile(page,"ghRunners").locator('[data-action="runner-group"]').nth(0)).toHaveAttribute("title", /0 busy · 1 idle · 1 offline · 1 missing/);
  await expect(tile(page,"ghRunners").locator('[data-action="runner-group"]').nth(1)).toHaveAttribute("title", /1 busy · 1 idle · 0 offline · 1 recycling/);
  // Measured meters only: mac-studio has no GPU (CPU, RAM, Disk) and ubu-01
  // serves a model (CPU, RAM, GPU, VRAM, Disk). An unmeasured slot is a track
  // with no `meter` role, never a 0% one.
  await expect(tile(page,"hosts").getByRole("meter")).toHaveCount(8);
  for (const width of [375, 1024, 1440]) {
    await page.setViewportSize({width,height:900});
    const rects = await tile(page,"ghWorkflows").evaluate(t=>[...t.querySelectorAll('.db-repo-head button')].map(e=>({x:e.getBoundingClientRect().x,right:e.getBoundingClientRect().right})));
    expect(rects.length).toBeGreaterThan(1);
    for(let i=1;i<rects.length;i++) expect(rects[i].x).toBeGreaterThanOrEqual(rects[i-1].right);
    expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
  }
  await tile(page,"ghRunners").getByRole("button",{name:/LINUX · ARM64/}).click();
  await expect(page.locator('#dashboardOverview')).toBeVisible();
  await expect(page.locator('#fullView')).toBeHidden();
  await expect(page.locator('#dashboardInspector .db-table-name')).toHaveText(['ubu-01', 'ubu-1', 'ubu-spare']);
});

test('runner groups open the shared inline Detail panel like machines', async ({page, baseURL}) => {
  const model = await openDashboard(page, baseURL, true);
  const inspector = page.locator('#dashboardInspector');
  await tile(page, 'hosts').locator('[data-action="row"]').first().click();
  const machineControls = await inspector.locator('button[data-action]').evaluateAll(buttons =>
    buttons.map(b => b.dataset.action).filter(action => action !== 'detail-toggle'));
  await tile(page, 'ghRunners').getByRole('button', {name:/LINUX · ARM64/}).click();
  await expect(page.locator('#dashboardOverview')).toBeVisible();
  await expect(page.locator('#fullView')).toBeHidden();
  await expect(tile(page, 'hosts')).toBeVisible();
  await expect(inspector.getByRole('heading')).toHaveText('LINUX · ARM64');
  await expect(inspector.locator('.db-table-name')).toHaveText(['ubu-01', 'ubu-1', 'ubu-spare']);
  const controls = await inspector.locator('button[data-action]').evaluateAll(buttons =>
    buttons.map(b => b.dataset.action).filter(action => !['detail-toggle', 'manage-resource'].includes(action)));
  // Hiding a volume is a machine's own control; the shared panel is the rest.
  expect(controls).toEqual(machineControls.filter(action => !['manage-resource', 'volume-hidden'].includes(action)));
  await inspector.getByRole('button', {name:'List', exact:true}).click();
  await expect(inspector.locator('.db-detail-resource')).toHaveCount(3);
  await tile(page, 'ghRunners').getByRole('button', {name:/MACOS · ARM64/}).click();
  await expect(inspector.getByRole('heading')).toHaveText('MACOS · ARM64');
  await expect(inspector.getByRole('button', {name:'List', exact:true})).toHaveAttribute('aria-pressed', 'true');
  const macs = model.sources.find(s => s.id === 'ghRunners').rows.filter(r => r.os === 'MACOS');
  await expect(inspector.locator('.db-detail-title strong')).toHaveText(macs.map(r => r.label));
  await inspector.getByRole('button', {name:'Close', exact:true}).click();
  await expect(inspector).toBeHidden();
  await openDetail(page, 'ghRunners');
  await expect(inspector.getByRole('heading')).toHaveText('GitHub Runners');
  await expect(inspector.locator('.db-detail-resource')).toHaveCount(6);
});

test('inline runner groups follow live membership and keep an empty group selected', async ({page, baseURL}) => {
  const model = await openDashboard(page, baseURL, true);
  const source = structuredClone(model.sources.find(s => s.id === 'ghRunners'));
  const linux = source.groups.find(g => g.label === 'LINUX · ARM64');
  const mac = source.groups.find(g => g.label === 'MACOS · ARM64');
  const inspector = page.locator('#dashboardInspector');
  const names = inspector.locator('.db-table-name');
  const subtitle = inspector.locator('.db-inspector-head .db-sub');
  await tile(page, 'ghRunners').getByRole('button', {name:/LINUX · ARM64/}).click();
  await expect(subtitle).toHaveText(`${linux.value} · ${linux.detail}`);
  const added = {...source.rows.find(r => r.groupId === linux.id), id:'acme/new-runner', label:'new-runner'};
  source.rows.push(added);
  linux.value = '0/2 busy';
  linux.detail = '0 busy · 2 idle · 1 offline · 1 missing';
  await page.evaluate(source => window.__SET_RUNNER_SOURCE__(source), source);
  await expect(names).toHaveText(['ubu-01', 'ubu-1', 'ubu-spare', 'new-runner']);
  await expect(subtitle).toHaveText(`${linux.value} · ${linux.detail}`);
  // A runner moving type must leave the open group, even though its ID stays.
  added.groupId = mac.id;
  const originalGroup = model.sources.find(s => s.id === 'ghRunners').groups.find(g => g.id === linux.id);
  Object.assign(linux, originalGroup);
  await page.evaluate(source => window.__SET_RUNNER_SOURCE__(source), source);
  await expect(names).toHaveText(['ubu-01', 'ubu-1', 'ubu-spare']);
  await expect(subtitle).toHaveText(`${linux.value} · ${linux.detail}`);
  source.groups = source.groups.filter(g => g.id !== linux.id);
  source.rows = source.rows.filter(r => r.groupId !== linux.id);
  await page.evaluate(source => window.__SET_RUNNER_SOURCE__(source), source);
  await expect(names).toHaveCount(0);
  await expect(inspector.getByRole('heading')).toHaveText('LINUX · ARM64');
  await expect(inspector).toContainText('No runners currently match this group.');
  await expect(subtitle).toBeEmpty();
  await expect(page.locator('#dashboardOverview')).toBeVisible();
  await inspector.getByRole('button', {name:'List', exact:true}).click();
  await expect(inspector.locator('.db-detail-resource')).toHaveCount(0);
  await expect(inspector).toContainText('No runners currently match this group.');
  // A connection problem must not look like a successfully read empty group.
  source.rows = [];
  source.groups = [];
  source.message = 'Configure a GitHub token in Settings to see runners.';
  await page.evaluate(source => window.__SET_RUNNER_SOURCE__(source), source);
  await expect(inspector).toContainText(source.message);
  await expect(inspector).not.toContainText('No runners currently match this group.');
});

test("runner group Full view preserves the filter, tracks membership, and clears it", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, true);
  const payload = await (await fetch(`${baseURL}/sample-runners.json`)).json();
  await tile(page,"ghRunners").getByRole("button",{name:/LINUX · ARM64/}).click();
  await action(page, 'tileFull').click();
  await expect(page.locator('#dashboardOverview')).toBeHidden();
  await expect(page.locator('#runnersPanel')).toBeVisible();
  await expect(page.locator('#reposPanel')).toBeHidden();
  const runners = page.locator('#runnersBody .gh-runner-name');
  await expect(runners).toHaveText(['ubu-01', 'ubu-1', 'ubu-spare']);
  const all = page.getByRole('button', {name:'All runners', exact:true});
  await all.focus();
  await page.evaluate(() => refreshPanels());
  await expect(all).toBeFocused();
  const added = {...payload.rows.find(r=>r.os==='LINUX'), name:'new-runner'};
  const changed = structuredClone(payload);
  changed.rows.push(added);
  await page.evaluate(async payload => { window.__SET_RUNNER_PAYLOAD__(payload); await refreshPanels(); }, changed);
  await expect(runners).toHaveCount(4);
  added.groupId = 'group:MACOS:ARM64';
  await page.evaluate(async payload => { window.__SET_RUNNER_PAYLOAD__(payload); await refreshPanels(); }, changed);
  await expect(runners).toHaveCount(3);
  for (const width of [375, 1440]) {
    await page.setViewportSize({width, height:950});
    expect(new Set(await runners.evaluateAll(els=>els.map(el=>el.getBoundingClientRect().x))).size).toBe(1);
    expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
  }
  changed.rows = [];
  changed.groups = [];
  await page.evaluate(async payload => { window.__SET_RUNNER_PAYLOAD__(payload); await refreshPanels(); }, changed);
  await expect(runners).toHaveCount(0);
  await expect(page.locator('#runnersBody')).toContainText('No runners currently match this group.');
  await page.evaluate(async payload => { window.__SET_RUNNER_PAYLOAD__(payload); await refreshPanels(); }, payload);
  await page.getByRole('button', {name:'All runners', exact:true}).click();
  await expect(runners).toHaveCount(6);
  await expect(page.locator('#runnersTitle')).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(page.locator('#dashboardOverview')).toBeVisible();
});

test("label-split runner groups open Detail and the full panel onto exactly their runners", async ({ page, baseURL }) => {
  // Rust stamps every runner row with its group; here two LINUX · ARM64
  // runners carry runner-large and the third carries none. The frontend must
  // follow the stamp — never parse an id or regroup by OS · architecture.
  const large = { id: "group:LINUX:ARM64:label:runner-large", label: "LINUX · ARM64 · runner-large" };
  const other = { id: "group:LINUX:ARM64:other", label: "LINUX · ARM64 · other" };
  const largeNames = ["ubu-01", "ubu-1"];
  const stamp = (rows) => rows.filter((r) => r.groupId === "group:LINUX:ARM64").forEach((r) => {
    const group = largeNames.includes(r.label ?? r.name) ? large : other;
    Object.assign(r, { groupId: group.id, groupLabel: group.label });
  });
  const split = (groups) => groups.flatMap((g) =>
    g.id === "group:LINUX:ARM64" ? [{ ...g, ...large }, { ...g, ...other }] : [g]);
  await openDashboard(page, baseURL, true, (view) => {
    const source = view.sources.find((s) => s.id === "ghRunners");
    stamp(source.rows);
    source.groups = split(source.groups);
    const runners = view.tiles.find((t) => t.source === "ghRunners");
    runners.rows = split(runners.rows);
  });
  const inspector = page.locator("#dashboardInspector");
  await tile(page, "ghRunners").getByRole("button", { name: /runner-large/ }).click();
  await expect(inspector.getByRole("heading")).toHaveText(large.label);
  await expect(inspector.locator(".db-table-name")).toHaveText(largeNames);
  await tile(page, "ghRunners").getByRole("button", { name: /LINUX · ARM64 · other/ }).click();
  await expect(inspector.getByRole("heading")).toHaveText(other.label);
  await expect(inspector.locator(".db-table-name")).toHaveText(["ubu-spare"]);

  const payload = await (await fetch(`${baseURL}/sample-runners.json`)).json();
  stamp(payload.rows);
  payload.groups = split(payload.groups);
  await page.evaluate((payload) => window.__SET_RUNNER_PAYLOAD__(payload), payload);
  await action(page, "tileFull").click();
  await page.evaluate(() => refreshPanels());
  await expect(page.locator("#runnersBody .gh-runner-name")).toHaveText(["ubu-spare"]);
});

// ubu-01 carries runner-large, stamped as Rust would: the row's group, its
// chips with the one that matched marked, and each group's match line. The
// frontend paints these and derives none of them. Returns `groups` split.
function stampRunnerLarge(rows, groups) {
  const large = { id: "group:LINUX:ARM64:label:runner-large", label: "LINUX · ARM64 · runner-large", match: "matched by runner-large" };
  const other = { id: "group:LINUX:ARM64:other", label: "LINUX · ARM64 · other", match: "carries none of your group labels · 1 not recorded" };
  const chips = ["self-hosted", "Linux", "ARM64"].map(text => ({ text, kind: "standard" }))
    .concat([{ text: "runner-large", kind: "match" }]);
  for (const r of rows.filter(r => r.groupId === "group:LINUX:ARM64")) {
    const carries = (r.label ?? r.name) === "ubu-01", group = carries ? large : other;
    Object.assign(r, { groupId: group.id, groupLabel: group.label, groupMatch: carries ? "runner-large" : null, groupSplit: true });
    if (!carries) continue;
    Object.assign(r, { labelChips: chips, labelsText: chips.map(c => c.text).join(", ") });
    const field = r.details?.find(d => d.label === "Labels");
    if (field) Object.assign(field, { chips, value: r.labelsText });
  }
  return groups.flatMap(g => g.id === "group:LINUX:ARM64" ? [{ ...g, ...large }, { ...g, ...other }] : [g]);
}
function splitRunnerFixture(view) {
  const source = view.sources.find(s => s.id === "ghRunners");
  source.groups = stampRunnerLarge(source.rows, source.groups);
  const runners = view.tiles.find(t => t.source === "ghRunners");
  runners.rows = stampRunnerLarge([], runners.rows);
}

test("Detail shows each runner's labels with the match highlighted", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, true, splitRunnerFixture);
  const inspector = page.locator("#dashboardInspector");
  await openDetail(page, "ghRunners");
  await expect(inspector.locator("thead th")).toContainText(["Labels"]);
  for (const view of ["Table", "List"]) {
    await inspector.getByRole("button", { name: view, exact: true }).click();
    const large = inspector.locator('[data-resource="acme/ubu-01"] .db-label-chips').first();
    await expect(large.locator('.db-label-chip[data-kind="match"]')).toHaveText("runner-large");
    await expect(large.locator('.db-label-chip[data-kind="standard"]').first()).toHaveText("self-hosted");
    await expect(inspector.locator('[data-resource="acme/ubu-1"]').first()).toContainText("— not recorded");
    await expect(inspector.locator('[data-resource="acme/ubu-1"] .db-label-chips')).toHaveCount(0);
  }
});

test("Detail opened on a group says what matched", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, true, splitRunnerFixture);
  const subtitle = page.locator("#dashboardInspector .db-inspector-head .db-sub");
  await tile(page, "ghRunners").getByRole("button", { name: /runner-large/ }).click();
  await expect(subtitle).toContainText("matched by runner-large");
  await tile(page, "ghRunners").getByRole("button", { name: /LINUX · ARM64 · other/ }).click();
  await expect(subtitle).toContainText("carries none of your group labels · 1 not recorded");
  // A plain, unsplit group has no match line.
  await tile(page, "ghRunners").getByRole("button", { name: /MACOS · ARM64/ }).click();
  await expect(subtitle).not.toContainText("matched");
  await expect(subtitle).not.toContainText("carries none");
});

test("a long group label wraps inside a small tile", async ({ page, baseURL }) => {
  const long = `LINUX · ARM64 · ${"x".repeat(48)}`;
  expect(long).toHaveLength(64);
  await openDashboard(page, baseURL, false, (view) => {
    view.layout.tiles.find(t => t.source === "ghRunners").width = "small";
    view.tiles.find(t => t.source === "ghRunners").rows[0].label = long;
  });
  await page.setViewportSize({ width: 1200, height: 900 });
  const runners = tile(page, "ghRunners");
  const name = runners.locator(".db-item-name").first();
  await expect(name).toHaveText(long);
  // Retrying reads of the node as it is now: a re-render between the wait above
  // and a one-shot read leaves a detached node (height 0, line height NaN) that
  // the wait cannot see (#793). The ratio is NaN until the node is painted.
  await expect.poll(() => name.evaluate(el => el.getBoundingClientRect().height / parseFloat(getComputedStyle(el).lineHeight)))
    .toBeGreaterThan(1.5);
  await expect.poll(() => runners.evaluate(el => el.clientWidth > 0 && el.scrollWidth <= el.clientWidth)).toBe(true);
});

test("Full runners table and list show labels", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, true);
  const payload = await (await fetch(`${baseURL}/sample-runners.json`)).json();
  const mac = payload.rows.find(r => r.name === "mac-s1");
  await openFull(page, "ghRunners");
  const panel = page.locator("#runnersPanel");
  await expect(panel.locator("thead th")).toContainText(["Labels"]);
  const cell = panel.locator(`tr[data-runner='${JSON.stringify(["acme", "mac-s1"])}'] .db-label-chip`);
  await expect(cell).toHaveText(mac.labelChips.map(c => c.text));
  await expect(cell.first()).toHaveAttribute("data-kind", "custom");
  await expect(cell.last()).toHaveAttribute("data-kind", "standard");
  await expect(panel.locator(`tr[data-runner='${JSON.stringify(["acme", "mac-s3"])}']`)).toContainText("— not recorded");
  await panel.getByRole("button", { name: "List", exact: true }).click();
  const row = panel.locator("#runnersBody .gh-row", { has: page.locator(".gh-runner-name", { hasText: "mac-s1" }) });
  await expect(row.locator(".db-label-chips .db-label-chip")).toHaveText(mac.labelChips.map(c => c.text));
});

test("Full filtered to a group says what matched", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, true, splitRunnerFixture);
  const payload = await (await fetch(`${baseURL}/sample-runners.json`)).json();
  payload.groups = stampRunnerLarge(payload.rows, payload.groups);
  await page.evaluate((payload) => window.__SET_RUNNER_PAYLOAD__(payload), payload);
  await tile(page, "ghRunners").getByRole("button", { name: /runner-large/ }).click();
  await action(page, "tileFull").click();
  await page.evaluate(() => refreshPanels());
  await expect(page.locator("#runnersBody .gh-group-match")).toHaveText("matched by runner-large");
  await page.keyboard.press("Escape");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await tile(page, "ghRunners").getByRole("button", { name: /MACOS · ARM64/ }).click();
  await action(page, "tileFull").click();
  await expect(page.locator("#runnersBody .gh-runner-filter")).toContainText("MACOS · ARM64");
  await expect(page.locator("#runnersBody .gh-group-match")).toHaveCount(0);
});

test("a vanished group in Full shows the empty-group message", async ({ page, baseURL }) => {
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await openDashboard(page, baseURL, true);
  const payload = await (await fetch(`${baseURL}/sample-runners.json`)).json();
  await tile(page, "ghRunners").getByRole("button", { name: /LINUX · ARM64/ }).click();
  await action(page, "tileFull").click();
  await expect(page.locator("#runnersBody .gh-runner-name")).toHaveText(["ubu-01", "ubu-1", "ubu-spare"]);
  // The group's identity moved (a label now splits it), so the stored filter
  // names a group this frame does not have.
  const moved = structuredClone(payload);
  moved.groups = moved.groups.filter(g => g.id !== "group:LINUX:ARM64");
  moved.rows = moved.rows.filter(r => r.groupId !== "group:LINUX:ARM64");
  await page.evaluate(async (payload) => { window.__SET_RUNNER_PAYLOAD__(payload); await refreshPanels(); }, moved);
  await expect(page.locator("#runnersBody .gh-runner-filter strong")).toHaveText("LINUX · ARM64");
  await expect(page.locator("#runnersBody")).toContainText(payload.emptyGroupMessage);
  await expect(page.locator("#runnersBody .gh-runner-name")).toHaveCount(0);
  expect(errors).toEqual([]);
});

test("hidden library previews the saved scope and restores the original slot", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 375, height: 812 });
  const original = await openDashboard(page, baseURL);
  await action(page, "edit").click();
  const title = '<img src=x onerror="alert(1)"> $& Remote';
  await onTilePage(page, "hosts", async (own) => {
    await own.locator("#tile-title").fill(title);
    await own.locator("#tile-scope").selectOption("remote");
    await own.locator("#tile-width").selectOption("wide");
  });
  const configured = (await savedLayout(page)).tiles[0];
  await tile(page, "hosts").locator('[data-action="hide"]').click();
  await tile(page, "ghRunners").locator('[data-action="hide"]').click();
  await page.locator(".db-hidden-count").click();
  await expect(page.locator(".db-hidden-list button")).toHaveCount(2);
  await expect(page.locator(".db-hidden-list strong").first()).toHaveText(title);
  await expect(page.locator(".db-hidden-list button").first()).toContainText("Full · Summary");
  await expect(page.locator(".db-hidden-preview .db-tile-title")).toHaveText(title);
  await expect(page.locator(".db-hidden-preview .db-item")).toHaveCount(3);
  await expect(page.locator(".db-hidden-library img")).toHaveCount(0);
  await page.locator('.db-hidden-list [data-id="overview-ghRunners"]').click();
  await expect(page.locator('.db-hidden-list [data-id="overview-ghRunners"]')).toBeFocused();
  await expect(page.locator(".db-hidden-preview .db-tile-title")).toHaveText("GitHub Runners");
  await page.locator('.db-hidden-list [data-id="overview-hosts"]').click();
  await action(page, "restore").focus();
  const reads = await page.evaluate(() => window.__CALLS__.filter(c => c.command === "dashboard_view").length);
  await expect.poll(() => page.evaluate(() => window.__CALLS__.filter(c => c.command === "dashboard_view").length)).toBeGreaterThan(reads);
  await expect(action(page, "restore")).toBeFocused();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(375);
  await action(page, "restore").click();
  expect((await savedLayout(page)).tiles[0]).toEqual(configured);
  await expect(tile(page, "hosts").locator('[data-action="configure"]')).toBeFocused();
  await expect(page.locator(".db-attention-items button")).toHaveText(original.attention.map(a => a.label));
});

test("removing a visible tile keeps source alerts, persists, and Undo restores its full configuration", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1024, height: 500 });
  const original = await openDashboard(page, baseURL);
  await action(page, "edit").click();
  const remove = (own) => own.locator('[data-do="remove"]').click();
  await onTilePage(page, "ghWorkflows", remove);
  // A save count tells a save that was never sent from one that was refused (#751).
  await expect.poll(() => commandArgs(page, "dashboard_save")).toHaveLength(1);
  expect((await savedLayout(page)).tiles).toEqual(original.layout.tiles.filter(t => t.source !== "ghWorkflows"));
  await expect(tile(page, "ghWorkflows")).toHaveCount(0);
  // There is no tile to go back to, so focus is on the toolbar.
  await expect(action(page, "edit")).toBeFocused();
  await expect(page.locator(".db-attention-items button")).toHaveText(original.attention.map(a => a.label));
  await action(page, "undo").click();
  await expect.poll(() => commandArgs(page, "dashboard_save")).toHaveLength(2);
  await expect.poll(async () => (await savedLayout(page)).tiles).toEqual(original.layout.tiles);
  await onTilePage(page, "ghWorkflows", remove);
  await expect.poll(() => commandArgs(page, "dashboard_save")).toHaveLength(3);
  await page.reload();
  await expect(tile(page, "hosts")).toBeVisible();
  await expect(tile(page, "ghWorkflows")).toHaveCount(0);
  await expect(page.locator(".db-grid .db-tile")).toHaveCount(4);
});

test("a long hidden library keeps the selected tile and its recovery controls in view", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  const original = await openDashboard(page, baseURL);
  await page.evaluate(layout => {
    const hidden = Array.from({ length: 12 }, (_, i) => ({ ...layout.tiles[0], id: `saved-hosts-${i}`, title: `Saved machines ${i + 1}`, scope:"remote", hidden:true }));
    window.__SET_LAYOUT__({ ...layout, revision:1, tiles:[...layout.tiles, ...hidden] });
  }, original.layout);
  await action(page, "edit").click();
  await expect(page.locator(".db-hidden-count")).toHaveText("Hidden tiles · 12");
  await page.locator(".db-hidden-count").click();
  const last = page.locator('.db-hidden-list [data-id="saved-hosts-11"]');
  await last.click();
  await expect(last).toBeFocused();
  await expect(last).toBeInViewport({ ratio:1 });
  await expect(page.locator(".db-hidden-preview .db-tile-title")).toHaveText("Saved machines 12");
  await expect(action(page, "restore")).toBeInViewport({ ratio:1 });
  await action(page, "restore").click();
  await expect(page.locator('[data-tile="saved-hosts-11"]')).toBeVisible();
  expect((await savedLayout(page)).tiles.filter(t => t.hidden)).toHaveLength(11);
});

test("a failed removal preserves the hidden library and Undo restores a removed hidden tile", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await action(page, "edit").click();
  await tile(page, "hosts").locator('[data-action="hide"]').click();
  const before = await savedLayout(page);
  await page.locator(".db-hidden-count").click();
  await page.evaluate(() => { window.__FAIL_SAVE__ = true; });
  await action(page, "remove").click();
  await expect(page.locator(".db-live-note")).toContainText("disk unavailable");
  expect(await savedLayout(page)).toEqual(before);
  await expect(page.locator(".db-hidden-preview .db-tile-title")).toHaveText("Machines");
  await expect(action(page, "restore")).toBeEnabled();
  await page.evaluate(() => { window.__FAIL_SAVE__ = false; });
  await action(page, "remove").click();
  await expect(page.locator(".db-hidden-preview")).toContainText("No hidden tiles.");
  await expect(page.locator(".db-hidden-list button")).toHaveCount(0);
  expect((await savedLayout(page)).tiles).toHaveLength(4);
  await action(page, "undo").click();
  expect((await savedLayout(page)).tiles).toEqual(before.tiles);
  await expect(tile(page, "hosts")).toHaveCount(0);
  await page.locator(".db-hidden-count").click();
  await action(page, "restore").click();
  await expect(tile(page, "hosts")).toBeVisible();
});

test("removing the final tile retains the empty dashboard and its independent alerts", async ({ page, baseURL }) => {
  const original = await openDashboard(page, baseURL);
  await action(page, "edit").click();
  for (const t of original.layout.tiles) {
    await onTilePage(page, t.source, (own) => own.locator('[data-do="remove"]').click());
  }
  await expect(page.locator(".db-grid .db-empty")).toBeVisible();
  await expect(page.locator(".db-attention-items button")).toHaveText(original.attention.map(a => a.label));
  await page.reload();
  await expect(page.locator(".db-grid .db-tile")).toHaveCount(0);
  await action(page, "edit").click();
  await action(page, "catalog").click();
  await page.locator('[data-action="preset"][data-id="remote-machines"]').click();
  await page.locator("#settingsClose").click();
  await expect(page.locator(".db-grid .db-tile")).toHaveCount(1);
});

test("each preset adds a scoped tile and opens its page", async ({ page, baseURL }) => {
  const original = await openDashboard(page, baseURL);
  await action(page, "edit").click();
  for (const preset of original.presets) {
    await action(page, "catalog").click();
    await page.locator(`[data-action="preset"][data-id="${preset.id}"]`).click();
    await expect(page.locator("#tile-title")).toHaveValue(preset.tile.title);
    await expect(page.locator("#tile-scope")).toHaveValue(preset.tile.scope);
    await expect(page.locator("#tile-width")).toHaveValue(preset.tile.width);
    const own = page.locator("#tilePage .tile-preview");
    await expect(own.locator(".db-tile-title")).toHaveText(preset.tile.title);
    const rows = original.sources.find(s => s.id === preset.tile.source).rows.filter(r => preset.tile.scope === "attention" ? r.attention : r.scopes.includes(preset.tile.scope));
    if (preset.tile.runnerView === "grouped") {
      // Group rows are Rust's; the double serves the fixture's own, which it does not scope.
      await expect(own.locator(".db-item-name")).toHaveText(["LINUX · ARM64", "MACOS · ARM64"]);
      await expect(page.locator("#tile-runnerView")).toHaveValue("grouped");
    } else {
      await expect(own.locator(".db-item-name")).toHaveText(rows.slice(0, preset.tile.source === "hosts" ? 4 : 5).map(r => r.label));
    }
    await page.locator("#settingsClose").click();
  }
  const added = (await savedLayout(page)).tiles.slice(original.layout.tiles.length);
  expect(added.map((t) => t.title)).toEqual(original.presets.map((p) => p.tile.title));
  expect(new Set(added.map((t) => t.id)).size, "each has an id of its own").toBe(added.length);
  expect(added.some((t) => t.id === "draft")).toBe(false);
});

test.beforeEach(async ({ page }) => {
  page.dashboardErrors = [];
  page.on("requestfailed", (request) =>
    page.dashboardErrors.push(
      `${request.url()}: ${request.failure()?.errorText}`,
    ),
  );
  page.on("pageerror", (error) => page.dashboardErrors.push(error.message));
  page.on("console", (msg) => {
    if (
      msg.type() === "error" &&
      /content security policy|refused to (apply|load)/i.test(msg.text())
    )
      page.dashboardErrors.push(msg.text());
  });
});
test.afterEach(async ({ page }) => {
  expect(page.dashboardErrors).toEqual([]);
});

test("the default overview uses page scrolling on a laptop and keeps all source alerts", { tag: "@webkit" }, async ({
  page,
  baseURL,
}) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  const model = await openDashboard(page, baseURL);
  await expect(page.locator("#fullView")).toBeHidden();
  await expect(page.locator(".db-tile-title")).toHaveText(
    model.tiles.map((t) => t.title),
  );
  await expect(page.locator(".db-attention-items button")).toHaveText(
    model.attention.map((a) => a.label),
  );
  expect(
    model.attention.some(
      (a) => !model.tiles.some((t) => t.source === a.source),
    ),
  ).toBe(true);
  const rects = await page.locator(".db-tile").evaluateAll((els) =>
    els.map((el) => {
      const r = el.getBoundingClientRect();
      return { x: r.x, y: r.y, width: r.width };
    }),
  );
  expect(rects[0].y).toBe(rects[1].y);
  expect(rects[2].y).toBe(rects[3].y);
  expect(rects[3].y).toBe(rects[4].y);
  expect(rects[2].y).toBeGreaterThan(rects[0].y);
  expect(
    await page.locator(".db-tile-content").evaluateAll(els => els.every(el => el.scrollHeight <= el.clientHeight + 1)),
  ).toBe(true);
  const row = tile(page, "hosts").locator('[data-action="row"]').first();
  await row.focus();
  const reads = await page.evaluate(
    () => window.__CALLS__.filter((c) => c.command === "dashboard_view").length,
  );
  await expect
    .poll(() =>
      page.evaluate(
        () =>
          window.__CALLS__.filter((c) => c.command === "dashboard_view").length,
      ),
    )
    .toBeGreaterThan(reads);
  await expect(row).toBeFocused();
});

test("hidden tiles survive reopening, keep alerts, and can be restored", async ({
  page,
  baseURL,
}) => {
  const model = await openDashboard(page, baseURL);
  await action(page, "edit").click();
  await tile(page, "ghWorkflows").locator('[data-action="hide"]').click();
  await expect(tile(page, "ghWorkflows")).toHaveCount(0);
  await expect(page.locator(".db-attention-items button")).toHaveText(
    model.attention.map((a) => a.label),
  );
  expect(
    (await savedLayout(page)).tiles.find((t) => t.source === "ghWorkflows")
      .hidden,
  ).toBe(true);
  await page.reload();
  await expect(page.locator(".db-tile")).toHaveCount(4);
  await action(page, "edit").click();
  await action(page, "catalog").click();
  await page.locator('.db-library-link').click();
  await action(page, "restore").click();
  await expect(tile(page, "ghWorkflows")).toBeVisible();
  expect((await savedLayout(page)).revision).toBe(2);
});

test("resource details open their editor while aggregate links show only relevant sources", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await page.evaluate(() => { window.__SETTINGS_ROUTE__ = {editor:null,kinds:["account"],heading:"GitHub sources",help:"Choose a source."}; });
  await openDetail(page, "ghWorkflows");
  await action(page, "manage").click();
  await expect(page.locator("#settingsBody > .connection-heading h2")).toHaveText("GitHub sources");
  await expect(page.locator(".connection-row:not([data-kind='account'])")).toHaveCount(0);
  await page.locator("#settingsClose").click();
  await page.evaluate(() => { window.__SETTINGS_ROUTE__ = {editor:{kind:"sentry"},kinds:["sentry"]}; });
  await action(page, "close").click();
  await tile(page, "sentryCrons").locator('[data-action="row"]').first().click();
  await action(page, "manage").click();
  await expect(page.locator("#settings .source-page")).toBeVisible();
  await expect(page.locator("#settingsBody h2").first()).toHaveText("Sentry");
  expect(await page.evaluate(() => window.__CALLS__.filter(c => c.command === "settings_view").at(-1).args.route.source)).toBe("sentryCrons");
});

// The route is Rust's (`connection_route` sends a Usage row to neon, sentry or
// vercel); the fixture has no Usage tile, so a tile that has a row stands in
// and the stub supplies the route a Usage row would get.
test("Manage source on a Usage row opens Neon's, Sentry's or Vercel's page, or its steps when it is not added", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  // The fixture has Sentry and Vercel added, and not Neon.
  for (const [kind, title, at] of [["neon", "Neon", ".walk"], ["sentry", "Sentry", ".source-page"], ["vercel", "Vercel", ".source-page"]]) {
    await page.evaluate((k) => { window.__SETTINGS_ROUTE__ = {editor:{kind:k},kinds:["neon","sentry","vercel"]}; }, kind);
    await tile(page, "sentryCrons").locator('[data-action="row"]').first().click();
    await action(page, "manage").click();
    await expect(page.locator(`#settings ${at}`)).toBeVisible();
    await expect(page.locator("#settingsBody h2").first()).toHaveText(title);
    await expect(page.locator("#walk-secret")).toBeVisible();
    await page.locator("#settingsClose").click();
    await action(page, "close").click();
  }
});

test("keyboard ordering, undo and dragging persist the visible order", async ({
  page,
  baseURL,
}) => {
  const original = await openDashboard(page, baseURL);
  await action(page, "edit").click();
  await tile(page, "hosts").locator('[data-action="later"]').click();
  await expect(page.locator(".db-tile-title").first()).toHaveText(
    "GitHub Repos",
  );
  await action(page, "undo").click();
  await expect(page.locator(".db-tile-title")).toHaveText(
    original.tiles.map((t) => t.title),
  );
  await tile(page, "services")
    .locator(".db-drag")
    .dragTo(tile(page, "hosts").locator(".db-drag"));
  await expect(page.locator(".db-tile-title").first()).toHaveText(
    "Service Health",
  );
  expect((await savedLayout(page)).tiles[0].source).toBe("services");
});

test("dragging downward reaches the last position and Undo restores the order", async ({
  page,
  baseURL,
}) => {
  const original = await openDashboard(page, baseURL);
  await action(page, "edit").click();
  await tile(page, "hosts")
    .locator(".db-drag")
    .dragTo(tile(page, "sentryCrons").locator(".db-drag"));
  const moved = [...original.tiles.slice(1), original.tiles[0]];
  await expect(page.locator(".db-tile-title")).toHaveText(
    moved.map((t) => t.title),
  );
  expect((await savedLayout(page)).tiles.map((t) => t.id)).toEqual(
    moved.map((t) => t.id),
  );
  await action(page, "undo").click();
  await expect(page.locator(".db-tile-title")).toHaveText(
    original.tiles.map((t) => t.title),
  );
});

test("clicking or cancelling a move handle leaves the saved layout alone", async ({
  page,
  baseURL,
}) => {
  // Tall enough that the second tile row — the services handle — is on
  // screen: a drag that starts outside the viewport presses nothing.
  await page.setViewportSize({ width: 1280, height: 1100 });
  const original = await openDashboard(page, baseURL);
  await action(page, "edit").click();
  const handle = tile(page, "services").locator(".db-drag");
  await handle.click();
  expect(await savedLayout(page)).toBeNull();
  const [from, to] = await boxes(page, ['[data-tile="overview-services"] .db-drag', '[data-tile="overview-hosts"]']);
  await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await page.mouse.down();
  await page.mouse.move(to.x + 20, to.y + 20, { steps: 6 });
  await expect(tile(page, "hosts")).toHaveClass(/db-dragover/);
  await page.keyboard.press("Escape");
  await expect(page.locator(".db-dragover")).toHaveCount(0);
  await page.mouse.up();
  await expect(page.locator(".db-tile-title")).toHaveText(
    original.tiles.map((t) => t.title),
  );
  expect(await savedLayout(page)).toBeNull();
});

test("a pre-save poll arriving late cannot bring back the old layout", async ({
  page,
  baseURL,
}) => {
  await openDashboard(page, baseURL);
  await action(page, "edit").click();
  await page.evaluate(() => {
    window.__HOLD_READ__ = true;
  });
  await expect
    .poll(() => page.evaluate(() => typeof window.__RELEASE_READ__))
    .toBe("function");
  await tile(page, "hosts").locator('[data-action="hide"]').click();
  await expect(tile(page, "hosts")).toHaveCount(0);
  await page.evaluate(() => window.__RELEASE_READ__());
  await expect(tile(page, "hosts")).toHaveCount(0);
  await expect(action(page, "undo")).toBeEnabled();
});

test("details reach the tile's Full view and its source's settings", async ({
  page,
  baseURL,
}) => {
  await openDashboard(page, baseURL);
  await openDetail(page, "hosts");
  await expect(page.locator(".db-detail-resource")).toHaveCount(4);
  await expect(action(page, "tileFull")).toHaveText("Full view");
  await action(page, "tileFull").click();
  await expect(page.locator("#dashboardOverview")).toBeHidden();
  await expect(page.locator("#cockpit")).toBeVisible();
  await expect(page.locator("#reposPanel")).toBeHidden();
  await expect.poll(() => page.evaluate(() => window.__CALLS__.filter(c => c.command === "cockpit").at(-1).args))
    .toEqual({ width: expect.any(Number), tile: "overview-hosts" });
  await page.keyboard.press("Escape");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await action(page, "close").click();
  await openDetail(page, "ghWorkflows");
  await action(page, "manage").click();
  await expect(page.locator("#settings")).toBeVisible();
  await expect(
    page.locator('#settings .nav-item[data-page="sources"]'),
  ).toHaveAttribute("aria-current", "page");
  await expect(page.locator('#settings .connection-row[data-kind="account"]').first()).toBeVisible();
  await expect(page.locator("#dashboardOverview")).toBeHidden();
  await page.locator("#settingsClose").click();
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await expect(page.locator("#fullView")).toBeHidden();
});

// The Repos tile scoped to Healthy repos; Rust's note for it, word for word.
const HEALTHY = { title: "Healthy Repos", note: "Scope: Healthy repos. Totals still cover all of GitHub Repos." };
function healthyRepos(view) {
  Object.assign(view.layout.tiles.find((t) => t.source === "ghWorkflows"), { scope: "healthy", title: HEALTHY.title });
}
const detailFull = (page) =>
  page.locator("#dashboardInspector").getByRole("button", { name: "Full view", exact: true });
const callCount = (page, command) =>
  page.evaluate((command) => window.__CALLS__.filter((c) => c.command === command).length, command);
async function openTileFullViaDetail(page, tileId) {
  await page.locator(`[data-tile="${tileId}"]`).getByRole("button", { name: "View", exact: true }).click();
  await page.getByRole("menuitem", { name: "Detail", exact: true }).click();
  await detailFull(page).click();
  await expect(page.locator("#fullView")).toBeVisible();
}

test("Detail's Full view opens the tile's own scoped panel", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  await openDetail(page, "ghWorkflows");
  await detailFull(page).click();
  await expect(page.locator("#dashboardOverview")).toBeHidden();
  await expect(page.locator("#fullView")).toHaveAttribute("data-full-source", "ghWorkflows");
  await expect(page.locator("#reposPanel")).toBeVisible();
  await expect(page.locator("#runnersPanel")).toBeHidden();
  expect(await page.evaluate(() => window.__CALLS__)).toContainEqual({ command: "repos", args: { tile: "overview-ghWorkflows" } });
  // Only the tile's own source is asked for the tile.
  expect(await lastArgs(page, "runners")).toEqual({});
  await expect(page.locator("#reposTitle")).toHaveText(HEALTHY.title);
  await expect(page.locator("#fullView .db-full-note")).toHaveCount(1);
  await expect(page.locator("#reposPanel > .panel-hdr + .db-full-note")).toHaveText(HEALTHY.note);
  // The panel's own poll repaints its header; the tile's name stays. Read in
  // the same task as that repaint, so the overview's next read cannot be what
  // puts the name back.
  expect(await page.evaluate(async () => {
    await window.__SOLADOR_GITHUB_TEST__.refresh();
    return document.getElementById("reposTitle").textContent;
  })).toBe(HEALTHY.title);
  await expect(page.locator("#reposPanel > .panel-hdr + .db-full-note")).toHaveText(HEALTHY.note);
});

test("Escape returns to the overview and restores the panel", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  const back = viewButton(page, "ghWorkflows");
  for (const blur of [false, true]) {
    await openTileFullViaDetail(page, "overview-ghWorkflows");
    await expect(page.locator("#reposTitle")).toHaveText(HEALTHY.title);
    // From a control in the view, and from nothing focused at all.
    if (blur) await page.evaluate(() => document.activeElement.blur());
    await page.keyboard.press("Escape");
    await expect(page.locator("#dashboardOverview")).toBeVisible();
    await expect(page.locator("#fullView")).toBeHidden();
    await expect(page.locator("#reposTitle")).toHaveText("GitHub Repos");
    await expect(page.locator(".db-full-note")).toHaveCount(0);
    await expect(back).toBeFocused();
  }
});

// A distinctive repo, so a reading painted where it should not be is findable.
const STALE_REPO = "stale-marker/zzz";
// The held read is parked in the stub only once the Full view has asked for it:
// wait for that before pressing Escape or releasing it (#656, #407's class).
const heldReadParked = (page) => page.waitForFunction(() => window.__TILE_PARKED__ === true);
const holdRepos = (page) => page.evaluate(async (name) => {
  window.__TILE_PARKED__ = false;
  const held = await (await fetch("/sample-repos.json")).json();
  Object.assign(held.rows[0], { repo: name, name });
  window.__HELD_PAYLOAD__ = held;
  window.__HOLD_TILE__ = "repos";
}, STALE_REPO);

test("a tile's Full view shows a loading line, never the rows the panel last held (#640)", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  // An earlier Full view of the same source leaves its rows in the panel.
  await openTileFullViaDetail(page, "overview-ghWorkflows");
  await expect(page.locator("#reposBody")).toBeVisible();
  await expect(page.locator("#reposBody")).not.toBeEmpty();
  await page.keyboard.press("Escape");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await page.evaluate(() => { window.__TILE_PARKED__ = false; window.__HOLD_TILE__ = "repos"; });
  await openTileFullViaDetail(page, "overview-ghWorkflows");
  await heldReadParked(page);
  await expect(page.locator("#reposTitle")).toHaveText(HEALTHY.title);
  // Rust's line, under the note, in place of the body.
  await expect(page.locator("#reposPanel .db-full-state")).toHaveText(/first reading/);
  await expect(page.locator("#reposBody")).toBeHidden();
  await page.evaluate(() => window.__RELEASE_TILE__());
  await expect(page.locator("#reposBody")).toBeVisible();
  await expect(page.locator("#reposBody")).not.toBeEmpty();
  await expect(page.locator(".db-full-state")).toHaveCount(0);
});

test("a tile's reading that lands after Escape, or after another tile opens, paints nothing (#640)", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, (view) => {
    healthyRepos(view);
    const tiles = view.layout.tiles, repos = tiles.find((t) => t.source === "ghWorkflows");
    tiles.find((t) => t.source === "services").hidden = true;
    tiles.push({ ...repos, id: "repos-attention", title: "Repos Needing Attention", scope: "attention" });
  });
  const painted = () => page.evaluate(() => document.getElementById("reposBody").textContent);
  for (const next of ["escape", "other tile"]) {
    await holdRepos(page);
    await openTileFullViaDetail(page, "overview-ghWorkflows");
    await heldReadParked(page);
    // The reading is still out, so focus never reached the view: Escape from
    // nothing focused, as the view's own test does.
    await page.evaluate(() => document.activeElement.blur());
    await page.keyboard.press("Escape");
    await expect(page.locator("#dashboardOverview")).toBeVisible();
    if (next === "other tile") {
      await openTileFullViaDetail(page, "repos-attention");
      await expect(page.locator("#reposBody")).toBeVisible();
    }
    await page.evaluate(() => window.__RELEASE_TILE__());
    await afterRepaints(page);
    expect(await painted()).not.toContain(STALE_REPO);
    if (next === "other tile") await page.keyboard.press("Escape");
  }
});

test("a refused tile read keeps the body hidden and says so in Rust's words (#656)", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  // An earlier Full view of the same source leaves its rows in the panel.
  await openTileFullViaDetail(page, "overview-ghWorkflows");
  await expect(page.locator("#reposBody")).not.toBeEmpty();
  await page.keyboard.press("Escape");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  const words = await page.evaluate(async () => (await (await fetch("/sample-dashboard.json")).json()).labels.tileReadFailed);
  expect(words).toBeTruthy();
  await page.evaluate(() => { window.__REJECT_TILE__ = "repos"; });
  await openTileFullViaDetail(page, "overview-ghWorkflows");
  await expect(page.locator("#reposPanel .db-full-state")).toHaveText(words);
  // The loading rule stays: those rows must not show under this tile's name.
  await expect(page.locator("#fullView")).toHaveAttribute("data-tile-loading", "");
  await expect(page.locator("#reposBody")).toBeHidden();
  // A later success clears the sentence and shows the rows.
  await page.evaluate(async () => { window.__REJECT_TILE__ = null; await window.__SOLADOR_GITHUB_TEST__.refresh(); });
  await expect(page.locator("#reposBody")).toBeVisible();
  await expect(page.locator(".db-full-state")).toHaveCount(0);
});

test("a refusal that lands after its Full view closed says nothing in the next one (#656)", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  await page.evaluate(() => { window.__TILE_PARKED__ = false; window.__HOLD_TILE__ = "repos"; });
  await openTileFullViaDetail(page, "overview-ghWorkflows");
  await heldReadParked(page);
  await page.evaluate(() => document.activeElement.blur());
  await page.keyboard.press("Escape");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  // The same tile again, with its own reading still out: only callRust's view
  // counter tells the old view's refusal from this one's.
  await page.evaluate(() => { window.__TILE_PARKED__ = false; window.__HOLD_ALL_TILE__ = "repos"; });
  await openTileFullViaDetail(page, "overview-ghWorkflows");
  await heldReadParked(page);
  await page.evaluate(() => window.__FAIL_TILE__());
  await afterRepaints(page);
  await expect(page.locator("#reposPanel .db-full-state")).toHaveText(/first reading/);
  await page.evaluate(() => { window.__HOLD_ALL_TILE__ = null; window.__RELEASE_ALL__.forEach((release) => release()); });
  await expect(page.locator("#reposBody")).toBeVisible();
  await expect(page.locator(".db-full-state")).toHaveCount(0);
});

test("a Machines tile's Full view hides the host tabs until its first reading lands (#656)", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false);
  // The previous view's tab bar, left standing.
  await page.evaluate(() => {
    window.__TILE_PARKED__ = false;
    window.__HOLD_ALL_TILE__ = "cockpit";
    const bar = document.getElementById("hostTabs");
    bar.innerHTML = '<button class="tab">previous</button>';
    bar.hidden = false;
  });
  await openTileFullViaDetail(page, "overview-hosts");
  await heldReadParked(page);
  await expect(page.locator("#fullView")).toHaveAttribute("data-tile-loading", "");
  // Every `cockpit` read is parked, so no poll can hide the bar for the rule.
  expect(await page.evaluate(() => getComputedStyle(document.getElementById("hostTabs")).display)).toBe("none");
  await page.evaluate(() => { window.__HOLD_ALL_TILE__ = null; window.__RELEASE_ALL__.forEach((release) => release()); });
  await expect(page.locator("#fullView")).not.toHaveAttribute("data-tile-loading", /.*/);
});

test("a scope that keeps nothing shows the tile's own sentence in its Full view (#640)", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  // Rust writes this (`dashboard::scoped_empty`); the double only carries it.
  const sentence = "No attention items in available readings.";
  await page.evaluate((sentence) => { window.__TILE_EMPTY__ = sentence; }, sentence);
  await openTileFullViaDetail(page, "overview-ghWorkflows");
  await expect(page.locator("#reposPanel > .panel-hdr + .db-full-note + .db-full-state")).toHaveText(sentence);
  await expect(page.locator("#reposBody")).toBeEmpty();
  // A scope that keeps rows has no sentence.
  await page.keyboard.press("Escape");
  await page.evaluate(() => { window.__TILE_EMPTY__ = null; });
  await openTileFullViaDetail(page, "overview-ghWorkflows");
  await expect(page.locator("#reposBody")).not.toBeEmpty();
  await expect(page.locator(".db-full-state")).toHaveCount(0);
});

// Attention chips (#644). `sample-dashboard-chips.json` is Rust's own view of a
// layout built so each source's chip leads somewhere different (`chips_layout`
// in main.rs): Machines has two tiles that keep every row, Repos one tile
// scoped `healthy` (it misses the failing repos), Runners only a hidden tile,
// Service Health and Sentry Crons one covering tile each, and the rest no tile.
const chip = (page, text) => action(page, "attention").filter({ hasText: text });
const inspector = (page) => page.locator("#dashboardInspector");
const chipTarget = (model, source) => model.attention.find((a) => a.source === source).target;

test("a chip fully covered by one visible tile opens that tile's Detail, filtered to its scope", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  expect(chipTarget(model, "sentryCrons")).toEqual({ tile: "overview-sentryCrons" });
  await chip(page, "Sentry Crons").click();
  await expect(inspector(page)).toHaveAttribute("data-kind", "details");
  const rows = model.sources.find((s) => s.id === "sentryCrons").rows;
  const scoped = rows.filter((r) => r.scopes.includes("active"));
  expect(scoped.length).toBeLessThan(rows.length);
  await expect(inspector(page).locator(".db-detail-resource")).toHaveCount(scoped.length);
  for (const r of rows.filter((r) => !r.scopes.includes("active")))
    await expect(inspector(page)).not.toContainText(r.label);
  // Its Full view button is the tile's own.
  await detailFull(page).click();
  await expect(page.locator("#fullView")).toBeVisible();
  expect(await lastArgs(page, "crons")).toEqual({ tile: "overview-sentryCrons" });
});

test("a chip for a source with no tile opens the trouble panel with Add tile", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  const { trouble } = chipTarget(model, "containers");
  await chip(page, "Containers").click();
  await expect(inspector(page)).toHaveAttribute("data-kind", "trouble");
  await expect(inspector(page)).toHaveAccessibleName(trouble.title);
  await expect(inspector(page).locator("h3")).toHaveText(trouble.title);
  await expect(inspector(page)).toContainText(trouble.intro);
  for (const item of trouble.items) await expect(inspector(page)).toContainText(item.label);
  await expect(inspector(page).getByRole("button", { name: "Detail" })).toHaveCount(0);
  await inspector(page).getByRole("button", { name: trouble.add.label, exact: true }).click();
  await expect(page.locator("#tilePage h2")).toHaveText("Containers / VMs");
  await expect(page.locator("#fullView")).toBeHidden();
});

test("a trouble panel's Manage source opens the Settings route for that source", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  const { trouble } = chipTarget(model, "containers");
  expect(trouble.manage).toEqual({ source: "containers", label: model.labels.manage });
  await chip(page, "Containers").click();
  await inspector(page).getByRole("button", { name: trouble.manage.label, exact: true }).click();
  await expect(page.locator("#settings")).toBeVisible();
  const route = await page.evaluate(() => window.__CALLS__.filter((c) => c.command === "settings_view").at(-1).args.route);
  expect(route).toEqual({ source: "containers", scope: "all" });
});

test("the chip row paints in the order Rust sent", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  const reversed = structuredClone(model.attention).reverse();
  await page.evaluate((attention) => window.__SET_DASHBOARD__({ attention }), reversed);
  await expect(page.locator(".db-attention-items [data-action=\"attention\"]").first()).toHaveAttribute("data-id", reversed[0].source);
  const ids = await page.locator(".db-attention-items [data-action=\"attention\"]").evaluateAll((els) => els.map((e) => e.dataset.id));
  expect(ids).toEqual(reversed.map((a) => a.source));
});

test("a clipped chip row ends with a +N more button that lists every chip", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  await page.setViewportSize({ width: 1280, height: 900 });
  const more = action(page, "attentionAll");
  await expect(more).toBeVisible();
  const clipped = await page.evaluate(() => {
    const edge = document.querySelector(".db-attention-items").getBoundingClientRect().right;
    return [...document.querySelectorAll(".db-attention-items > button")].filter((b) => b.getBoundingClientRect().right > edge + 0.5).length;
  });
  expect(clipped).toBeGreaterThan(0);
  await expect(more).toHaveText(model.labels.attentionMore.replace("{count}", String(clipped)));
  await more.click();
  await expect(inspector(page)).toHaveAttribute("data-kind", "attentionAll");
  await expect(inspector(page).locator("h3")).toHaveText(model.attentionAll.title);
  const entries = inspector(page).locator('[data-action="attention"]');
  await expect(entries).toHaveText(model.attentionAll.items.map((i) => i.label));
  // Each entry opens its own chip's target.
  await entries.filter({ hasText: "Containers" }).click();
  await expect(inspector(page)).toHaveAttribute("data-kind", "trouble");
  await expect(inspector(page).locator("h3")).toHaveText(chipTarget(model, "containers").trouble.title);
  // At a width where the row fits, there is no button.
  await action(page, "close").click();
  await page.setViewportSize({ width: 2600, height: 900 });
  await expect(more).toHaveCount(1);
  await expect(more).toBeHidden();
});

test("no chip label is ellipsized", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "chips");
  await page.setViewportSize({ width: 1280, height: 900 });
  const widths = await page.locator(".db-attention-items").evaluate((row) =>
    [...row.querySelectorAll(".db-attention-label")].map((e) => [e.scrollWidth, e.clientWidth]));
  expect(widths.length).toBeGreaterThan(0);
  for (const [scroll, client] of widths) expect(scroll).toBeLessThanOrEqual(client);
});

test("a chip for a source with two tiles links to each tile's Detail", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  const { trouble } = chipTarget(model, "hosts");
  expect(trouble.tiles.map((t) => t.id)).toEqual(["overview-hosts", "hosts-second"]);
  await chip(page, "Machines").click();
  await expect(inspector(page)).toHaveAttribute("data-kind", "trouble");
  await expect(inspector(page).getByRole("button", { name: "Add tile" })).toHaveCount(0);
  for (const link of trouble.tiles) {
    await expect(inspector(page).getByRole("button", { name: link.label, exact: true })).toBeVisible();
  }
  await action(page, "close").click();
  for (const link of trouble.tiles) {
    await chip(page, "Machines").click();
    await inspector(page).getByRole("button", { name: link.label, exact: true }).click();
    await expect(inspector(page)).toHaveAttribute("data-kind", "details");
    // That tile's Detail: its Full view button opens that tile.
    await detailFull(page).click();
    await expect(page.locator("#fullView")).toBeVisible();
    expect(await lastArgs(page, "cockpit")).toMatchObject({ tile: link.id });
    await page.keyboard.press("Escape");
    await expect(page.locator("#dashboardOverview")).toBeVisible();
  }
});

test("a chip whose only tile misses an item opens the trouble panel, not that tile's Detail", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  const { trouble } = chipTarget(model, "ghWorkflows");
  await chip(page, "GitHub Repos").click();
  await expect(inspector(page)).toHaveAttribute("data-kind", "trouble");
  await expect(inspector(page)).toContainText("does not show every item");
  for (const item of trouble.items) await expect(inspector(page)).toContainText(item.label);
  // The link leads to the tile's Detail, which shows only its own scope.
  await inspector(page).getByRole("button", { name: trouble.tiles[0].label, exact: true }).click();
  await expect(inspector(page)).toHaveAttribute("data-kind", "details");
  const rows = model.sources.find((s) => s.id === "ghWorkflows").rows;
  await expect(inspector(page).locator(".db-detail-resource")).toHaveCount(rows.filter((r) => r.scopes.includes("healthy")).length);
  for (const item of trouble.items) await expect(inspector(page)).not.toContainText(item.label);
});

test("a hidden tile is never a chip's target", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  const hidden = model.layout.tiles.find((t) => t.source === "ghRunners");
  expect(hidden.hidden).toBe(true);
  const { trouble } = chipTarget(model, "ghRunners");
  await chip(page, "GitHub Runners").click();
  await expect(inspector(page)).toHaveAttribute("data-kind", "trouble");
  await expect(inspector(page).getByRole("button", { name: trouble.add.label, exact: true })).toBeVisible();
  await expect(inspector(page).locator(`[data-id="${hidden.id}"]`)).toHaveCount(0);
});

test("no chip reaches Solador's Full view, and the trouble panel paints only Rust's words", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  for (const { source, target } of model.attention) {
    // The Sources chip opens Settings, not an inspector (its own spec below).
    if (target.settings) continue;
    await action(page, "attention").nth(model.attention.findIndex((a) => a.source === source)).click();
    await expect(inspector(page)).toHaveAttribute("data-kind", target.tile ? "details" : "trouble");
    await expect(page.locator("#fullView")).toBeHidden();
    await expect(page.locator("#dashboardOverview")).toBeVisible();
    if (target.trouble) {
      const t = target.trouble;
      const allowed = new Set([
        ...Object.values(model.labels), t.title, t.intro,
        ...t.items.flatMap((i) => [i.label, i.value].filter(Boolean)),
        ...t.tiles.map((l) => l.label), ...(t.add ? [t.add.label] : []),
      ]);
      const painted = await inspector(page).locator("*").evaluateAll((els) =>
        els.filter((el) => !el.children.length).map((el) => el.textContent.trim()).filter(Boolean));
      for (const word of painted) expect(allowed.has(word), `"${word}" is not Rust's`).toBe(true);
      expect(painted).toContain(t.intro);
    }
    await action(page, "close").click();
  }
});

test("an open trouble panel follows the next reading", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  await chip(page, "Containers").click();
  const next = structuredClone(model.attention);
  const at = next.findIndex((a) => a.source === "containers");
  next[at].target.trouble.items[0].label = "vm-renamed";
  await page.evaluate((attention) => window.__SET_DASHBOARD__({ attention }), next);
  await expect(inspector(page)).toContainText("vm-renamed");
});

// A reading repaints the open trouble panel; focus that was inside it must stay
// inside it. `reshape` edits the trouble of the chip's source in a copy of the
// model's attention.
async function readingKeepsFocusInPanel(page, model, { chipText, source, ready, focus, reshape, expected }) {
  await chip(page, chipText).click();
  await expect(inspector(page)).toHaveAttribute("data-kind", "trouble");
  // Readings reach the page on its next poll: wait for the one this scenario starts from.
  if (ready) await ready(inspector(page));
  await focus(inspector(page)).focus();
  const next = structuredClone(model.attention);
  reshape(next.find((a) => a.source === source).target.trouble);
  await page.evaluate((attention) => window.__SET_DASHBOARD__({ attention }), next);
  await expect(expected(inspector(page))).toBeFocused();
  expect(await page.evaluate(() => document.activeElement === document.body)).toBe(false);
}

test("a trouble panel keeps focus inside when its focused tile link leaves the reading", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  const { tiles } = chipTarget(model, "hosts").trouble;
  expect(tiles.length).toBeGreaterThan(1);
  await readingKeepsFocusInPanel(page, model, {
    chipText: "Machines", source: "hosts",
    focus: (i) => i.locator(`[data-action="details"][data-id="${tiles[0].id}"]`),
    reshape: (t) => { t.tiles = t.tiles.slice(1); },
    expected: (i) => i.locator(`[data-action="details"][data-id="${tiles[1].id}"]`),
  });
});

test("a trouble panel keeps focus inside when its focused Add button leaves the reading", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  const { trouble } = chipTarget(model, "containers");
  expect(trouble.add).toBeTruthy();
  // The sample reading has no tile link beside Add; give the first reading one.
  const link = chipTarget(model, "hosts").trouble.tiles[0];
  const first = structuredClone(model.attention);
  first.find((a) => a.source === "containers").target.trouble.tiles = [link];
  await page.evaluate((attention) => window.__SET_DASHBOARD__({ attention }), first);
  await readingKeepsFocusInPanel(page, { attention: first }, {
    chipText: "Containers", source: "containers",
    ready: (i) => expect(i.locator('[data-action="details"]')).toHaveCount(1),
    focus: (i) => i.locator('[data-action="add"]'),
    reshape: (t) => { t.add = null; },
    expected: (i) => i.locator(`[data-action="details"][data-id="${link.id}"]`),
  });
});

test("a trouble panel with no action left puts focus on Close", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  expect(chipTarget(model, "containers").trouble.add).toBeTruthy();
  await readingKeepsFocusInPanel(page, model, {
    chipText: "Containers", source: "containers",
    focus: (i) => i.locator('[data-action="add"]'),
    reshape: (t) => { t.add = null; t.tiles = []; t.manage = null; },
    expected: (i) => i.locator('[data-action="close"]'),
  });
});

test("a reading that repaints a trouble panel does not move focus from outside it", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  await chip(page, "Containers").click();
  const grid = viewButton(page, "hosts");
  await grid.focus();
  const next = structuredClone(model.attention);
  const t = next.find((a) => a.source === "containers").target.trouble;
  t.add = null;
  t.tiles = [];
  await page.evaluate((attention) => window.__SET_DASHBOARD__({ attention }), next);
  await expect(inspector(page).locator('[data-action="add"]')).toHaveCount(0);
  await expect(grid).toBeFocused();
});

test("an open chip flips between a tile's Detail and the trouble panel with the next reading", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  // Rust's own view of the default layout: the Repos chip there leads to its tile.
  const covered = await (await fetch(`${baseURL}/sample-dashboard.json`)).json();
  expect(chipTarget(covered, "ghWorkflows")).toEqual({ tile: "overview-ghWorkflows" });
  const setAttention = (view) => page.evaluate((attention) => window.__SET_DASHBOARD__({ attention }), view.attention);
  await chip(page, "GitHub Repos").click();
  await expect(inspector(page)).toHaveAttribute("data-kind", "trouble");
  await setAttention(covered);
  await expect(inspector(page)).toHaveAttribute("data-kind", "details");
  await expect(chip(page, "GitHub Repos")).toHaveAttribute("aria-expanded", "true");
  await setAttention(model);
  await expect(inspector(page)).toHaveAttribute("data-kind", "trouble");
  await expect(inspector(page)).toContainText(chipTarget(model, "ghWorkflows").trouble.intro);
});

test("a reading that flips an open chip keeps focus outside the inspector and the status message", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  const covered = await (await fetch(`${baseURL}/sample-dashboard.json`)).json();
  // The stub keeps the swapped answer until the next swap, so the app's 1s
  // read cannot miss it; what can end the wait is a page that stopped reading,
  // and `swapReport` says which it was.
  const set = (attention, kind) => swapReport(page, "an attention swap", async () => {
    await page.evaluate((attention) => window.__SET_DASHBOARD__({ attention }), attention);
    if (kind) await expect(inspector(page)).toHaveAttribute("data-kind", kind);
  });
  await set(covered.attention);
  await chip(page, "GitHub Repos").click();
  await expect(inspector(page)).toHaveAttribute("data-kind", "details");
  // A failed save leaves its message up, under the open inspector.
  await page.evaluate(() => { window.__FAIL_SAVE__ = true; });
  await inspector(page).getByRole("button", { name: "List", exact: true }).click();
  const message = page.locator(".db-action-error");
  await expect(message).toHaveText("Could not save the dashboard: disk unavailable.");
  const grid = viewButton(page, "hosts");
  await grid.focus();
  await set(model.attention, "trouble");
  await expect(grid).toBeFocused();
  await expect(message).toHaveText("Could not save the dashboard: disk unavailable.");
  await set(covered.attention, "details");
  await expect(grid).toBeFocused();
  await expect(message).toHaveText("Could not save the dashboard: disk unavailable.");
  // The same for the way back, and for the panel closing.
  await set(model.attention, "trouble");
  await expect(grid).toBeFocused();
  await swapReport(page, "the chip going", async () => {
    await page.evaluate((attention) => window.__SET_DASHBOARD__({ attention }), model.attention.filter((a) => a.source !== "ghWorkflows"));
    await expect(inspector(page)).toBeHidden();
  });
  await expect(grid).toBeFocused();
  await expect(message).toHaveText("Could not save the dashboard: disk unavailable.");
});

test("an open trouble panel closes when its chip goes, and focus does not fall to the body", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  await chip(page, "Containers").click();
  await expect(inspector(page)).toHaveAttribute("data-kind", "trouble");
  await expect(action(page, "close")).toBeFocused();
  const attention = model.attention.filter((a) => a.source !== "containers");
  await page.evaluate((attention) => window.__SET_DASHBOARD__({ attention }), attention);
  await expect(inspector(page)).toBeHidden();
  await expect(chip(page, "Containers")).toHaveCount(0);
  expect(await page.evaluate(() => document.activeElement === document.body)).toBe(false);
  await expect(action(page, "edit")).toBeFocused();
});

test("a tile that disappears while its Full view is open returns to the overview", async ({ page, baseURL }) => {
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  const view = await openDashboard(page, baseURL, false, healthyRepos);
  await openTileFullViaDetail(page, "overview-ghWorkflows");
  await expect(page.locator("#reposTitle")).toHaveText(HEALTHY.title);
  // Hidden elsewhere: the next overview read no longer has the tile. Hold that
  // read, so the panel's own poll lands first and is refused.
  await page.evaluate((layout) => {
    const next = structuredClone(layout);
    next.tiles.find((t) => t.id === "overview-ghWorkflows").hidden = true;
    window.__SET_LAYOUT__(next);
    window.__HOLD_READ__ = true;
  }, view.layout);
  await expect.poll(() => page.evaluate(() => typeof window.__RELEASE_READ__)).toBe("function");
  await page.evaluate(() => window.__SOLADOR_GITHUB_TEST__.refresh());
  expect(await lastArgs(page, "repos")).toEqual({ tile: "overview-ghWorkflows" });
  // The refusal paints nothing under the tile's name.
  await expect(page.locator("#reposTitle")).toHaveText(HEALTHY.title);
  await expect(page.locator("#fullView")).not.toContainText("That tile");
  await page.evaluate(() => window.__RELEASE_READ__());
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await expect(page.locator("#fullView")).toBeHidden();
  await expect(page.locator(".db-action-error")).toHaveText("That tile is no longer on the overview.");
  await expect(page.locator(".db-live-note")).toHaveText("That tile is no longer on the overview.");
  await expect(page.locator("#reposTitle")).toHaveText("GitHub Repos");
  await expect(page.locator(".db-full-note")).toHaveCount(0);
  // A missing tile has no views: its Detail, and the Full view offered there, are gone.
  await expect(page.locator("#dashboardInspector")).toBeHidden();
  await expect(page.locator('[data-action="tileFull"]')).toHaveCount(0);
  await expect(page.locator('[data-action="tileFull"][data-id="overview-ghWorkflows"]')).toHaveCount(0);
  expect(errors).toEqual([]);
});

test("Detail opened from a row of a tile that disappears closes with it", async ({ page, baseURL }) => {
  const view = await openDashboard(page, baseURL, true);
  await tile(page, "ghRunners").getByRole("button", { name: /LINUX · ARM64/ }).click();
  await detailFull(page).click();
  await expect(page.locator("#runnersPanel")).toBeVisible();
  await page.evaluate((layout) => {
    window.__SET_LAYOUT__({ ...layout, tiles: layout.tiles.filter((t) => t.id !== "overview-ghRunners") });
  }, view.layout);
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await expect(page.locator(".db-live-note")).toHaveText("That tile is no longer on the overview.");
  await expect(page.locator("#dashboardInspector")).toBeHidden();
  await expect(page.locator('[data-action="tileFull"]')).toHaveCount(0);
});

test("Detail's Full view refuses a tile that left the overview while Detail was open", async ({ page, baseURL }) => {
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  const view = await openDashboard(page, baseURL, false, healthyRepos);
  await openDetail(page, "ghWorkflows");
  await page.evaluate((layout) => {
    const next = structuredClone(layout);
    next.tiles.find((t) => t.id === "overview-ghWorkflows").hidden = true;
    window.__SET_LAYOUT__(next);
  }, view.layout);
  await expect(tile(page, "ghWorkflows")).toHaveCount(0);
  await expect(page.locator(".db-live-note")).toHaveText("");
  const asked = await callCount(page, "repos");
  await detailFull(page).click();
  await expect(page.locator(".db-live-note")).toHaveText("That tile is no longer on the overview.");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await expect(page.locator("#fullView")).toBeHidden();
  expect(await callCount(page, "repos")).toBe(asked);
  expect(errors).toEqual([]);
});

test("the overview's read leaves a tile's Full view in place", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, true);
  await openTileFullViaDetail(page, "overview-ghRunners");
  const first = page.locator("#runnersBody .gh-runner-name").first();
  await expect(first).toBeVisible();
  await page.evaluate(() => { window.__RUNNER_NODE__ = document.querySelector("#runnersBody .gh-runner-name"); });
  // Two more overview reads: the first has rendered by the time the second
  // is asked (one read at a time), so at least one full tick has passed.
  const reads = await callCount(page, "dashboard_view");
  await expect.poll(() => callCount(page, "dashboard_view")).toBeGreaterThanOrEqual(reads + 2);
  expect(await page.evaluate(() =>
    window.__RUNNER_NODE__.isConnected &&
    document.querySelector("#runnersBody .gh-runner-name") === window.__RUNNER_NODE__)).toBe(true);
  // The tick still paints the tile's heading.
  await expect(page.locator("#runnersTitle")).toHaveText("GitHub Runners");
});

test("two tiles of one source each open their own scope", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, (view) => {
    healthyRepos(view);
    const tiles = view.layout.tiles, repos = tiles.find((t) => t.source === "ghWorkflows");
    tiles.find((t) => t.source === "services").hidden = true;
    tiles.push({ ...repos, id: "repos-attention", title: "Repos Needing Attention", scope: "attention" });
  });
  await openTileFullViaDetail(page, "overview-ghWorkflows");
  await expect(page.locator("#reposTitle")).toHaveText(HEALTHY.title);
  await page.keyboard.press("Escape");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await openTileFullViaDetail(page, "repos-attention");
  await expect(page.locator("#reposTitle")).toHaveText("Repos Needing Attention");
  await expect(page.locator(".db-full-note")).toHaveText("Scope: Needs Attention. Totals still cover all of GitHub Repos.");
  await page.evaluate(() => refreshPanels());
  const asked = await page.evaluate(() =>
    window.__CALLS__.filter((c) => c.command === "repos" && c.args?.tile).map((c) => c.args.tile));
  const firstB = asked.indexOf("repos-attention");
  expect(firstB).toBeGreaterThan(0);
  expect(asked.slice(0, firstB)).toContain("overview-ghWorkflows");
  expect(asked.slice(firstB)).not.toContain("overview-ghWorkflows");
});

test("a runner group carries into the tile's Full view", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, true);
  await tile(page, "ghRunners").getByRole("button", { name: /LINUX · ARM64/ }).click();
  await detailFull(page).click();
  await expect(page.locator("#runnersPanel")).toBeVisible();
  await expect.poll(() => lastArgs(page, "runners")).toEqual({ tile: "overview-ghRunners" });
  await expect(page.locator("#runnersBody .gh-runner-filter")).toContainText("LINUX · ARM64");
  await expect(page.locator("#runnersBody .gh-runner-name")).toHaveText(["ubu-01", "ubu-1", "ubu-spare"]);
  await expect(page.locator("#runnersTitle")).toHaveText("GitHub Runners");
  // The group filter repaints the panel before the tile's name is painted;
  // leaving still restores the panel's own title.
  await page.keyboard.press("Escape");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await expect(page.locator("#runnersTitle")).toHaveText("GitHub Runners");
});

test("narrow layouts wrap tiles and render saved names as text", async ({
  page,
  baseURL,
}) => {
  await page.setViewportSize({ width: 375, height: 812 });
  await openDashboard(page, baseURL);
  const title = '<img src=x onerror="alert(1)"> $& Long machine name';
  await onTilePage(page, "hosts", async (own) => {
    await own.locator("#tile-title").fill(title);
    await own.locator("#tile-title").press("Tab");
    await expect(own.locator(".db-tile-title")).toHaveText(title);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(375);
  });
  await expect(tile(page, "hosts").locator("h2")).toHaveText(title);
  await expect(tile(page, "hosts").locator("img")).toHaveCount(0);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(
    375,
  );
  const xs = await page
    .locator(".db-tile")
    .evaluateAll((els) => els.map((el) => el.getBoundingClientRect().x));
  expect(new Set(xs).size).toBe(1);
  await onTilePage(page, "ghWorkflows", (own) =>
    expect(own.locator('#tile-position option[value="after:overview-hosts"]')).toHaveText(`After ${title}`));
});

test("repo rows carry issues, ready and PRs on the row, in summary and in detail", async ({
  page,
  baseURL,
}) => {
  await openDashboard(page, baseURL);
  const repos = tile(page, "ghWorkflows");
  const item = (id) => repos.locator(`[data-id="${id}"]`);
  // Every row carries the three counts verbatim from the Rust cells: a real
  // zero is "0", an unreadable count is the em dash.
  await expect(item("acme/pipe-fitting").locator(".db-row-counts")).toHaveText("7 issues · 3 ready · 2 PRs · 1 dep");
  // Exactly one is singular; `ready` and `dep` have no plural.
  await expect(item("acme/flywheel").locator(".db-row-counts")).toHaveText("1 issue · 0 ready · 1 PR · 0 dep");
  await expect(item("acme/cogwheel").locator(".db-row-counts")).toHaveText("— issues · — ready · — PRs · — dep");
  // Dependabot's share is a column of its own, said in Rust's words.
  const depCount = (id) => item(id).locator('.db-count[data-header="DEP"]');
  await expect(depCount("acme/gadget")).toHaveAttribute("title", "3 from Dependabot");
  await expect(depCount("acme/cogwheel")).not.toHaveAttribute("title");
  // Who opened the PRs is the count's tooltip, in Rust's words, and absent
  // over an unknown count.
  const prsCount = (id) => item(id).locator('.db-count[data-header="PRS"]');
  await expect(prsCount("acme/gadget")).toHaveAttribute("title", "5 open PRs · 3 from Dependabot");
  await expect(prsCount("acme/flywheel")).toHaveAttribute("title", "1 open PR · none from Dependabot");
  await expect(prsCount("acme/cogwheel")).not.toHaveAttribute("title");
  await expect(item("acme/gadget")).toHaveAttribute("aria-label", /5 open PRs · 3 from Dependabot/);
  // The numbers are columns: every row's three numbers end at the same x as
  // every other row's, whether the row reads `1 PR`, `18 issues` or `—`.
  const rightEdges = await repos.evaluate((t) =>
    [...t.querySelectorAll(".db-item .db-row-counts")].map((strip) =>
      [...strip.querySelectorAll("strong")].map((n) => Math.round(n.getBoundingClientRect().right)),
    ),
  );
  expect(rightEdges.length).toBe(5);
  for (const edges of rightEdges) expect(edges).toEqual(rightEdges[0]);
  // …on the row itself: name, counts and status share one line, and the
  // status is not displaced by the strip.
  const [name, counts, status] = await repos.evaluate((t) =>
    [...t.querySelectorAll('[data-id="acme/pipe-fitting"] :is(.db-item-name, .db-row-counts, .db-value)')]
      .map((el) => el.getBoundingClientRect().toJSON()));
  const sameLine = (a, b) => Math.abs(a.y - b.y) <= 2 && Math.abs(a.y + a.height - (b.y + b.height)) <= 2;
  expect(sameLine(counts, name)).toBe(true);
  expect(sameLine(status, name)).toBe(true);
  expect(counts.x).toBeGreaterThan(name.x + name.width);
  expect(status.x).toBeGreaterThanOrEqual(counts.x + counts.width);
  await expect(item("acme/pipe-fitting").locator(".db-value")).toHaveText("Running");
  // Detailed adds the remaining columns beneath, without repeating the three.
  await onTilePage(page, "ghWorkflows", (own) => own.locator("#tile-presentation").selectOption("detailed"));
  const row = item("acme/pipe-fitting").locator("xpath=..");
  await expect(row.locator(".db-extra-metrics .db-muted")).toHaveText(["REMOTE", "LOCAL", "WT", "JOBS", "LONGEST"]);
  await expect(row.locator(".db-row-counts")).toHaveCount(1);
  expect(page.dashboardErrors).toEqual([]);
});

test("a failed refresh keeps the last view and clears its warning on recovery", async ({
  page,
  baseURL,
}) => {
  const model = await openDashboard(page, baseURL);
  await page.evaluate(() => {
    window.__FAIL_READ__ = true;
  });
  await expect(page.locator(".db-live-note")).toHaveText(
    model.labels.loadFailed,
  );
  await expect(page.locator(".db-tile")).toHaveCount(5);
  await page.evaluate(() => {
    window.__FAIL_READ__ = false;
  });
  await expect(page.locator(".db-live-note")).toHaveText("");
  await expect(page.locator(".db-tile-title")).toHaveText(
    model.tiles.map((t) => t.title),
  );
});

test("a repo waiting on approval reads Waiting, pulses, and opens GitHub at Rust's URL", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL);
  const rows = model.sources.find((s) => s.id === "ghWorkflows").rows;
  const waiting = rows.find((r) => r.value === "Waiting");
  expect(waiting.approvalUrl).toMatch(/^https:\/\/github\.com\/[^/]+\/[^/]+\/actions\/runs\/\d+$/);
  const item = (label) => tile(page, "ghWorkflows").locator(".db-item", { has: page.locator(".db-item-name", { hasText: new RegExp(`^${label}$`) }) });
  const row = item(waiting.label);
  await expect(row.locator(".db-value")).toHaveText("Waiting");
  await expect(row).toHaveAttribute("title", /Approval needed · acme\/flywheel · longest running/);
  // The label fits its column at every width the tile renders.
  for (const width of [375, 768, 1440]) {
    await page.setViewportSize({ width, height: 950 });
    await expect
      .poll(() => row.locator(".db-value").evaluate((el) => el.isConnected && el.clientWidth > 0 && el.scrollWidth <= el.clientWidth), { message: `${width}px` })
      .toBe(true);
  }
  // Only the waiting row pulses.
  await expect(row.locator(".db-dot")).toHaveClass(/db-dot-blink/);
  const running = rows.find((r) => r.value === "Running");
  await expect(item(running.label).locator(".db-dot")).not.toHaveClass(/db-dot-blink/);
  // Retrying reads: the dashboard re-renders its rows on a 1 s poll, so a one-shot
  // evaluate can land on a node the poll just replaced (a detached node reads "").
  await expect(row.locator(".db-dot")).toHaveCSS("animation-name", "gh-blink");
  await expect(item(running.label).locator(".db-dot")).toHaveCSS("animation-name", "none");
  await page.emulateMedia({ reducedMotion: "reduce" });
  await expect(row.locator(".db-dot")).toHaveCSS("animation-name", "none");

  // Clicking it hands Rust's string, byte for byte, to the opener, not to Detail.
  await row.click();
  await expect(page.locator("#dashboardInspector")).toBeHidden();
  const opened = () => page.evaluate(() => window.__CALLS__.filter((c) => c.command === "plugin:opener|open_url"));
  expect(await opened()).toEqual([{ command: "plugin:opener|open_url", args: { url: waiting.approvalUrl } }]);

  // Every other row still opens Detail and opens nothing.
  await item(running.label).click();
  await expect(page.locator("#dashboardInspector")).toBeVisible();
  expect(await opened()).toHaveLength(1);
});

test("a shared rate is labelled per tile and only a metered one carries the spend sentence (#859)", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL);
  const label = (source) => model.sources.find(s => s.id === source).refreshRates.find(c => c.id === "usage_providers").label;
  expect(label("aiUsage")).toMatch(/^API spend and Copilot .* also polls Neon, Sentry and Vercel for Usage/);
  expect(label("usage")).toMatch(/^Neon, Sentry and Vercel .* also polls API spend and Copilot for AI Usage/);
  const unmetered = new Set(["containers", "services", "claude_rollups"]);
  for (const rate of model.refreshRates.rows)
    expect(rate.help.includes("spend decision"), rate.id).toBe(!unmetered.has(rate.id));
});

const viewItems = (page, source) => tile(page, source).getByRole("menuitem");

test("the View button lists the tile's views and opens each", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  const button = viewButton(page, "ghWorkflows");
  await expect(button).toHaveAttribute("aria-haspopup", "menu");
  await expect(button).toHaveAttribute("aria-expanded", "false");
  await expect(page.locator("#dashboardOverview .db-tile-footer").first()).not.toContainText("Detail →");
  await button.click();
  await expect(button).toHaveAttribute("aria-expanded", "true");
  await expect(viewItems(page, "ghWorkflows")).toHaveText(["Detail", "Full view", "Configure"]);
  await page.getByRole("menuitem", { name: "Detail", exact: true }).click();
  await expect(page.locator("#dashboardInspector")).toBeVisible();
  await expect(page.locator(".db-detail-resource")).toHaveCount(2);
  await expect(viewItems(page, "ghWorkflows")).toHaveCount(0);
  await action(page, "close").click();
  await button.click();
  await page.getByRole("menuitem", { name: "Full view", exact: true }).click();
  await expect(page.locator("#fullView")).toBeVisible();
  await expect(page.locator("#reposTitle")).toHaveText(HEALTHY.title);
});

test("the View menu survives a live repaint", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  await viewButton(page, "ghWorkflows").click();
  await expect(viewItems(page, "ghWorkflows").first()).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(viewItems(page, "ghWorkflows").nth(1)).toBeFocused();
  const polls = await callCount(page, "dashboard_view");
  await expect.poll(() => callCount(page, "dashboard_view"), { timeout: 5000 }).toBeGreaterThan(polls);
  await page.waitForTimeout(1200);
  await expect(viewItems(page, "ghWorkflows")).toHaveCount(3);
  await expect(page.evaluate(() => document.activeElement.textContent)).resolves.toBe("Full view");
});

// #957: the 1s repaint replaces the overview's buttons, so it waits while one is
// pressed; a button replaced between press and release never gets its click.
const nextReads = async (page, count) => {
  const reads = () => page.evaluate(() => window.dashboardReadsDone);
  const before = await reads();
  await expect.poll(reads).toBeGreaterThanOrEqual(before + count);
};
// A reading that changes another tile's row, which only a repaint can show:
// opening the View menu repaints its own footer and nothing else. Returns the
// locator of the new value.
async function changeReading(page, view, value = "Changed reading") {
  const rows = structuredClone(view.sources.find((s) => s.id === "services").rows);
  rows[0].value = value;
  await page.evaluate((rows) => window.__SET_SOURCE_ROWS__("services", rows), rows);
  return tile(page, "services").getByText(value, { exact: true });
}

test("a press held across the 1s repaint still clicks, and the repaint resumes on release (#957)", { tag: "@webkit" }, async ({ page, baseURL }) => {
  const view = await openDashboard(page, baseURL, false, healthyRepos);
  const button = viewButton(page, "ghWorkflows");
  // Dragged off before the release: no click, so nothing but the release itself
  // can end this hold (a click that opens the menu replaces the button).
  await button.hover();
  await page.mouse.down();
  const abandoned = await changeReading(page, view, "Reading during a press");
  // Two answered reads: the later one began after the change.
  await nextReads(page, 2);
  expect(await abandoned.count(), "not painted while held").toBe(0);
  await page.mouse.move(1, 1);
  await page.mouse.up();
  // Fewer reads than the press's cap, so only the release can have painted it.
  await nextReads(page, 2);
  expect(await abandoned.count(), "painted after release").toBe(1);

  // Focused first: WebKit then fires focusout on the press, which must not end it.
  await button.focus();
  await button.hover();
  await page.mouse.down();
  const held = await button.elementHandle();
  const changed = await changeReading(page, view);
  await nextReads(page, 2);
  expect(await changed.count(), "not painted while held").toBe(0);
  expect(await held.evaluate((el) => el.isConnected), "the pressed button is not replaced").toBe(true);
  await page.mouse.up();
  await expect(viewItems(page, "ghWorkflows")).toHaveCount(3);
  await nextReads(page, 2);
  expect(await changed.count(), "painted after the click").toBe(1);
});

test("a Space press whose focus moves away does not leave the repaint held (#957)", { tag: "@webkit" }, async ({ page, baseURL, browserName }) => {
  const view = await openDashboard(page, baseURL, false, healthyRepos);
  const button = viewButton(page, "ghWorkflows");
  await button.focus();
  await page.keyboard.down(" ");
  // WebKit tabs between buttons with Option held.
  await page.keyboard.press(browserName === "webkit" ? "Alt+Tab" : "Tab");
  await expect(button).not.toBeFocused();
  const moved = await changeReading(page, view, "Reading after focus moved");
  await nextReads(page, 2);
  expect(await moved.count(), "painted once focus has left, Space still down").toBe(1);
  await page.keyboard.up(" ");
  const released = await changeReading(page, view);
  await nextReads(page, 2);
  expect(await released.count(), "painted after Space is released").toBe(1);
});

test("a press whose release is never reported holds the repaint only so long (#957)", { tag: "@webkit" }, async ({ page, baseURL }) => {
  // A faster tick, so the reads the cap counts arrive sooner. It starts only once
  // the button is held: from page load, a slow runner spends the whole test
  // repainting, and the hover and press never get their turn.
  await page.addInitScript(() => {
    const interval = window.setInterval;
    const ticks = [];
    window.setInterval = (fn, ms, ...args) => {
      if (ms === 1000) ticks.push(() => interval(fn, 100, ...args));
      return interval(fn, ms, ...args);
    };
    window.startFastTick = () => ticks.forEach((start) => start());
  });
  const view = await openDashboard(page, baseURL, false, healthyRepos);
  await viewButton(page, "ghWorkflows").hover();
  await page.mouse.down();
  await page.evaluate(() => window.startFastTick());
  const changed = await changeReading(page, view);
  await expect(changed).toHaveCount(1);
});

test("the View menu is keyboard operable: arrows wrap, Escape returns to View, Tab and outside clicks close it", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  const button = viewButton(page, "ghWorkflows");
  const items = viewItems(page, "ghWorkflows");
  await button.focus();
  await page.keyboard.press("Enter");
  await expect(items.first()).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(items.nth(2)).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(items.first()).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(items).toHaveCount(0);
  await expect(button).toBeFocused();
  await expect(button).toHaveAttribute("aria-expanded", "false");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await button.click();
  await expect(items).toHaveCount(3);
  await page.keyboard.press("Tab");
  await expect(items).toHaveCount(0);
  await button.click();
  await expect(items).toHaveCount(3);
  await page.locator(".db-chrome").click({ position: { x: 2, y: 2 } });
  await expect(items).toHaveCount(0);
});

// On macOS Tauri's drag script swallows the mousedown on the title bar's empty
// space, so no click follows it there. Pressing the bar closes the menu anyway.
test("on macOS pressing the empty title bar closes an open View menu", async ({ page, baseURL }) => {
  await page.addInitScript(() => { window.__WINDOW_CHROME__ = { titleBar: { height: 40, inset: 84 } }; });
  await openDashboard(page, baseURL, false, healthyRepos);
  const bar = page.locator("#dashboardOverview > .db-chrome");
  await expect(bar).toHaveAttribute("data-tauri-drag-region", "deep");
  const items = viewItems(page, "ghWorkflows");
  await viewButton(page, "ghWorkflows").click();
  await expect(items).toHaveCount(3);
  await bar.dispatchEvent("pointerdown");
  await expect(items).toHaveCount(0);
});

test("Tab from an open View menu closes it and moves past that tile's View, as Tab from View does", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  const button = viewButton(page, "ghWorkflows");
  const items = viewItems(page, "ghWorkflows");
  // Described rather than held: a 1s repaint replaces the element itself.
  const focused = () =>
    page.evaluate(() => {
      const el = document.activeElement;
      return { tag: el?.tagName, action: el?.dataset?.action ?? null, id: el?.dataset?.id ?? null, text: el?.textContent ?? null };
    });
  await button.focus();
  await page.keyboard.press("Tab");
  const next = await focused();
  expect(next).not.toEqual({ tag: "BUTTON", action: "views", id: "overview-ghWorkflows", text: "View" });
  expect(next.tag).not.toBe("BODY");
  await button.click();
  await expect(items.first()).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(items).toHaveCount(0);
  await expect(button).not.toBeFocused();
  expect(await focused()).toEqual(next);
});

test("Escape closes the View menu and returns focus to View", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  await viewButton(page, "hosts").click();
  await expect(viewItems(page, "hosts").first()).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(viewItems(page, "hosts")).toHaveCount(0);
  await expect(viewButton(page, "hosts")).toBeFocused();
});

test("the View menu follows the menu button pattern: controls, labelledby, roving tabindex, Home and End", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  const button = viewButton(page, "ghWorkflows");
  const items = viewItems(page, "ghWorkflows");
  const menu = tile(page, "ghWorkflows").getByRole("menu");
  // Closed: nothing to control, and no dangling reference to a menu that is not there.
  await expect(button).not.toHaveAttribute("aria-controls", /.*/);
  await button.click();
  await expect(items).toHaveCount(3);
  const controls = await button.getAttribute("aria-controls");
  expect(controls).toBeTruthy();
  await expect(menu).toHaveAttribute("id", controls);
  const buttonId = await button.getAttribute("id");
  expect(buttonId).toBeTruthy();
  await expect(menu).toHaveAttribute("aria-labelledby", buttonId);
  await expect(menu).toHaveAccessibleName("View");
  // Arrow keys move through the items; Tab does not, so none is a tab stop.
  await expect(items.nth(0)).toHaveAttribute("tabindex", "-1");
  await expect(items.nth(1)).toHaveAttribute("tabindex", "-1");
  await expect(items.first()).toBeFocused();
  await page.keyboard.press("End");
  await expect(items.nth(2)).toBeFocused();
  await page.keyboard.press("End");
  await expect(items.nth(2)).toBeFocused();
  await page.keyboard.press("Home");
  await expect(items.first()).toBeFocused();
  await page.keyboard.press("Home");
  await expect(items.first()).toBeFocused();
  await expect(menu).toBeVisible();
});

test("a tile removed while its View menu is open leaves no open menu behind", async ({ page, baseURL }) => {
  const view = await openDashboard(page, baseURL, false, healthyRepos);
  await viewButton(page, "ghWorkflows").click();
  await expect(viewItems(page, "ghWorkflows")).toHaveCount(3);
  await page.evaluate((layout) => {
    window.__SET_LAYOUT__({ ...layout, tiles: layout.tiles.filter((t) => t.id !== "overview-ghWorkflows") });
  }, view.layout);
  await expect(tile(page, "ghWorkflows")).toHaveCount(0);
  // The same id coming back must not find a menu still marked open for it.
  await page.evaluate((layout) => window.__SET_LAYOUT__(layout), view.layout);
  await expect(tile(page, "ghWorkflows")).toHaveCount(1);
  await page.waitForTimeout(1200);
  await expect(viewButton(page, "ghWorkflows")).toHaveAttribute("aria-expanded", "false");
  await expect(viewItems(page, "ghWorkflows")).toHaveCount(0);
});

test("a view the frontend cannot open is not painted", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, (view) => {
    for (const t of view.tiles) t.views = [...t.views, { id: "chart", label: "Chart" }];
  });
  await viewButton(page, "hosts").click();
  await expect(viewItems(page, "hosts")).toHaveText(["Detail", "Full view", "Configure"]);
  await expect(page.getByRole("menuitem", { name: "Chart" })).toHaveCount(0);
});

test("View → Configure does not turn editing on in the sample preview", async ({ page }) => {
  // No `window.__TAURI__` stub: the page loads Rust's sample dump, where Edit is disabled.
  await page.goto("/index.html");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await expect(action(page, "edit")).toBeDisabled();
  await viewButton(page, "ghWorkflows").click();
  await page.getByRole("menuitem", { name: "Configure", exact: true }).click();
  await expect(page.locator("#dashboardInspector")).toBeHidden();
  await expect(page.locator(".db-editbar")).toBeHidden();
});

test("a tile's Full view has an Overview control that returns, and Escape still does", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, false, healthyRepos);
  const back = page.locator('#fullView [data-action="overview"]');
  await expect(page.locator('[data-action="overview"]')).toBeHidden();
  await openFull(page, "ghWorkflows");
  await expect(back).toBeVisible();
  await expect(back).toHaveText(new RegExp(model.labels.back));
  await expect(back).toHaveAccessibleName(/Overview/);
  await back.click();
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await expect(page.locator("#fullView")).toBeHidden();
  await expect(viewButton(page, "ghWorkflows")).toBeFocused();
  await expect(page.locator('[data-action="overview"]')).toBeHidden();
  await openFull(page, "ghWorkflows");
  await page.keyboard.press("Escape");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
});

test("no tile footer reads Detail →", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  await expect(tile(page, "hosts")).toBeVisible();
  await expect(page.getByText("Detail →")).toHaveCount(0);
});

test("Escape closes only the View menu: an open inspector stays and focus lands on that tile's View", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  await openDetail(page, "ghWorkflows");
  await expect(page.locator("#dashboardInspector")).toBeVisible();
  await viewButton(page, "hosts").click();
  await expect(viewItems(page, "hosts").first()).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(viewItems(page, "hosts")).toHaveCount(0);
  await expect(page.locator("#dashboardInspector")).toBeVisible();
  await expect(viewButton(page, "hosts")).toBeFocused();
});

test("the View menu of a bottom-row tile stays inside a fitted window and adds no scroll", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, healthyRepos);
  await page.setViewportSize({ width: 1280, height: 900 });
  // Fit window to tiles: the viewport is exactly as tall as the body.
  const fitted = await page.evaluate(() => Math.ceil(document.body.getBoundingClientRect().height));
  await page.setViewportSize({ width: 1280, height: fitted });
  const scrollHeight = () => page.evaluate(() => document.scrollingElement.scrollHeight);
  const before = await scrollHeight();
  const bottom = await page.evaluate(() => {
    const tiles = [...document.querySelectorAll("#dashboardOverview .db-tile")];
    return tiles.reduce((a, b) => (b.getBoundingClientRect().bottom > a.getBoundingClientRect().bottom ? b : a)).dataset.tile;
  });
  await page.locator(`[data-tile="${bottom}"]`).getByRole("button", { name: "View", exact: true }).click();
  const items = page.locator(`[data-tile="${bottom}"]`).getByRole("menuitem");
  await expect(items).toHaveCount(3);
  const viewport = page.viewportSize();
  // The open menu is rebuilt with its tile's footer on every reading.
  const menu = await page.locator(`[data-tile="${bottom}"]`).evaluate((t) =>
    [...t.querySelectorAll('[role="menuitem"]')].map((e) => e.getBoundingClientRect().toJSON()));
  expect(menu).toHaveLength(3);
  for (const box of menu) {
    expect(box.top).toBeGreaterThanOrEqual(0);
    expect(box.bottom).toBeLessThanOrEqual(viewport.height);
  }
  expect(await scrollHeight()).toBe(before);
});

const savedTile = async (page, id) => (await savedLayout(page)).tiles.find((t) => t.id === id);

test("a tile's Detail follows its own Table/List and the in-Detail toggle writes that value", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, false, (view) => {
    view.layout.tiles.find((t) => t.id === "overview-ghWorkflows").detailView = "list";
  });
  await openDetail(page, "ghWorkflows");
  await expect(page.getByRole("button", { name: "List", exact: true })).toHaveAttribute("aria-pressed", "true");
  await page.getByRole("button", { name: "Table", exact: true }).click();
  await expect.poll(() => savedTile(page, "overview-ghWorkflows")).toMatchObject({ detailView: "table" });
  // Another source's tile never read it.
  await page.locator('#dashboardOverview [data-action="close"]').click();
  await openDetail(page, "hosts");
  await expect(page.getByRole("button", { name: "Table", exact: true })).toHaveAttribute("aria-pressed", "true");
  expect(await savedTile(page, "overview-hosts")).toMatchObject({ detailView: "table" });
});

// The operator's settled names (#665): GitHub Runners, Service Health, Sentry
// Crons. They head the default tiles, the Add-tile picker and an added tile's
// starting title, and "GitHub Runners" is the longest of them, so it must
// survive a small tile and the Full view heading with every character.
const untruncated = (locator) =>
  locator.evaluate((el) => el.scrollWidth <= Math.ceil(el.getBoundingClientRect().width));

test("the settled panel names head the overview tiles, the Add-tile picker and an added tile (#665)", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 900, height: 900 });
  await openDashboard(page, baseURL);
  const runnersTitle = tile(page, "ghRunners").locator(".db-tile-title");
  await expect(runnersTitle).toHaveText("GitHub Runners");
  await expect(tile(page, "services").locator(".db-tile-title")).toHaveText("Service Health");
  await expect(tile(page, "sentryCrons").locator(".db-tile-title")).toHaveText("Sentry Crons");
  expect(await untruncated(runnersTitle), "a small tile keeps every character of its title").toBe(true);

  await action(page, "edit").click();
  await action(page, "catalog").click();
  for (const [id, name] of [["ghRunners", "GitHub Runners"], ["services", "Service Health"], ["sentryCrons", "Sentry Crons"]]) {
    await expect(page.locator(`[data-action="add"][data-id="${id}"] strong`)).toHaveText(name);
  }
  await page.locator('[data-action="add"][data-id="ghRunners"]').click();
  await expect(page.locator("#tile-title")).toHaveValue("GitHub Runners");
});

test("a GitHub Runners tile's Full view is headed by the whole name 'GitHub Runners' (#665)", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 900, height: 900 });
  await openDashboard(page, baseURL);
  await openFull(page, "ghRunners");
  const title = page.locator("#runnersTitle");
  await expect(title).toHaveText("GitHub Runners");
  expect(await untruncated(title), "the Full view heading is not ellipsised").toBe(true);
});

// Repos by owner. `sample-dashboard-owners.json` is Rust's view of two Repos
// tiles over three owners of 4, 2 and 18 repos (`dump_owners_dashboard`):
// `repos-all` is wide and shows every repo, `repos-five` is medium and shows
// 5 per owner.
const repoTile = (page, id) => page.locator(`[data-tile="${id}"]`);
const owners = (locator) => locator.evaluateAll((els) => els.map((e) => e.dataset.owner));

test("Repos tiles show one card per owner, big owners last", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  const all = repoTile(page, "repos-all");
  const cards = all.locator(".db-owner-card");
  await expect(cards).toHaveCount(3);
  expect(await owners(cards)).toEqual(["acme", "jdoe", "globex"]);
  const globex = all.locator('.db-owner-card[data-owner="globex"]');
  await expect(globex).toHaveAttribute("data-span", "true");
  await expect(globex.locator(".db-owner-col")).toHaveCount(3);
  await expect(globex.locator(".db-item")).toHaveCount(18);
  // The two small owners share a row, in two columns rather than three with
  // one left empty; the big one spans the next.
  // One evaluate for all three boxes: the overview rebuilds owner cards on
  // every render, so a box per locator can land on a replaced node (#793).
  const [acme, jdoe, big] = await boxes(
    page, ["acme", "jdoe", "globex"].map((o) => `.db-owner-card[data-owner="${o}"]`), '[data-tile="repos-all"]');
  expect(Math.round(acme.y)).toBe(Math.round(jdoe.y));
  expect(Math.round(acme.width)).toBe(Math.round(jdoe.width));
  expect(big.y).toBeGreaterThan(acme.y);
  expect(big.width).toBeGreaterThan(acme.width + jdoe.width);
  await expect(all.locator('.db-owner-card[data-owner="acme"] .db-owner-totals')).toHaveText(
    "17 issues · 9 PRs · 5 Dependabot · 1 running",
  );
  // Each card has its own column header, with DEP beside PRS. A card half
  // the window keeps the tile's whole strip and its status word.
  const acmeCard = all.locator('.db-owner-card[data-owner="acme"]');
  await expect(acmeCard.locator(".db-repo-head .db-count")).toHaveText(["Issues", "Ready", "PRs", "Dep"]);
  await expect(acmeCard.locator(".db-repo-head .db-value")).toHaveText("Status");
  await expect(acmeCard.locator('.db-item[data-id="acme/cogwheel"] > .db-value')).toHaveText("Running");
  expect(page.dashboardErrors).toEqual([]);
});

test("a sole owner's card fills its tile", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL);
  const repos = tile(page, "ghWorkflows");
  const card = repos.locator(".db-owner-card");
  await expect(card).toHaveCount(1);
  const [one, row] = await boxes(page, [".db-owner-card", ".db-owner-cards"], '[data-tile="overview-ghWorkflows"]');
  expect(Math.round(one.width)).toBe(Math.round(row.width));
});

test("a half-width Repos tile's cards keep owner and repo names whole", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1440, height: 1000 });
  await openDashboard(page, baseURL, "owners");
  const five = repoTile(page, "repos-five");
  await expect(five.locator(".db-owner-card")).toHaveCount(3);
  const cut = async (selector) => {
    const names = await five.evaluate((t, selector) => [...t.querySelectorAll(selector)]
      .map((el) => ({ text: el.textContent, cut: el.scrollWidth > el.clientWidth })), selector);
    expect(names.length, selector).toBeGreaterThan(0);
    return names.filter((n) => n.cut).map((n) => n.text);
  };
  // Two cards share each row of a medium tile, so a card is narrower than a
  // small tile; the totals wrap under the name rather than squeezing it.
  expect(await cut(".db-owner-name")).toEqual([]);
  expect(await cut(".db-item-name")).toEqual([]);
  // A quarter-window card keeps ISSUES, PRS and DEP (`cardCounts`), as the
  // half-width mockup does. READY and the status word are Sections' and
  // Detail's; the dot carries the status, and the row's name still says it.
  const acmeCard = five.locator('.db-owner-card[data-owner="acme"]');
  await expect(acmeCard.locator(".db-repo-head .db-count")).toHaveText(["Issues", "PRs", "Dep"]);
  await expect(acmeCard.locator(".db-repo-head .db-value")).toHaveCount(0);
  await expect(acmeCard.locator(".db-item .db-count")).toHaveCount(4 * 3);
  await expect(five.locator(".db-owner-card .db-item > .db-value")).toHaveCount(0);
  await expect(acmeCard.locator('.db-item[data-id="acme/cogwheel"]')).toHaveAttribute("aria-label", /Running/);
  // The strip ends a narrow card's row, and its " · " separators stay hidden.
  await expect(acmeCard.locator(".db-item .db-row-counts").first()).toHaveCSS("font-size", "0px");
});

test("a Sections tile lists owners in name order with totals in the count slots", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  await onTilePage(page, "repos-all", (own) => own.locator("#tile-repoLayout").selectOption("sections"));
  expect((await savedLayout(page)).tiles.find((t) => t.id === "repos-all").repoLayout).toBe("sections");
  const all = repoTile(page, "repos-all");
  await expect(all.locator(".db-owner-card")).toHaveCount(0);
  expect(await owners(all.locator(".db-owner"))).toEqual(["acme", "globex", "jdoe"]);
  const acme = all.locator('.db-owner[data-owner="acme"]');
  await expect(acme.locator('.db-count[data-header="ISSUES"] > strong')).toHaveText("17");
  await expect(acme.locator('.db-count[data-header="DEP"] > strong')).toHaveText("5");
  await expect(acme.locator(".db-value")).toHaveText("1 running");
  // One column header for the whole table, and its numbers line up with
  // the owners' totals.
  await expect(all.locator(".db-repo-head")).toHaveCount(1);
  const prs = '.db-count[data-header="PRS"] > strong';
  const [total, count] = await boxes(
    page,
    [`.db-owner[data-owner="acme"] ${prs}`, `.db-item[data-id="acme/cogwheel"] ${prs}`],
    '[data-tile="repos-all"]',
  );
  expect(Math.round(total.x + total.width)).toBe(Math.round(count.x + count.width));
  expect(page.dashboardErrors).toEqual([]);
});

test("each owner keeps its header under the row limit", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  const five = repoTile(page, "repos-five");
  await expect(five.locator(".db-owner")).toHaveCount(3);
  const globex = five.locator('.db-owner-card[data-owner="globex"]');
  await expect(globex.locator(".db-item")).toHaveCount(5);
  await expect(five.locator('.db-owner-card[data-owner="acme"] .db-owner-more')).toHaveCount(0);
  const more = globex.locator(".db-owner-more");
  await expect(more).toHaveText("13 more →");
  // No second, tile-wide more line.
  await expect(five.locator(".db-more:not(.db-owner-more)")).toHaveCount(0);
  await more.click();
  await expect(inspector(page)).toHaveAttribute("data-kind", "details");
});

test("Detail headings separate owners in both table and list", async ({ page, baseURL }) => {
  await openDashboard(page, baseURL, "owners");
  await repoTile(page, "repos-all").getByRole("button", { name: "View", exact: true }).click();
  await page.getByRole("menuitem", { name: "Detail", exact: true }).click();
  const headings = inspector(page).locator(".db-detail-owner");
  await expect(headings).toHaveText(["acme", "globex", "jdoe"]);
  await inspector(page).locator('[data-action="detail-view"][data-id="list"]').click();
  await expect(inspector(page)).toHaveAttribute("data-detail-view", "list");
  await expect(headings).toHaveText(["acme", "globex", "jdoe"]);
});

// The Actions billing budget row's label must fit the overview row at the tile's
// `min_width` (400): the deciding words (does the budget stop jobs) are the
// label, and the value beside it already gives the limit. Rust's own labels,
// from the fixtures it dumped, on a tile pinned to 400px.
for (const [fixtureName, deciding] of [
  ["sample-actions-billing.json", /STOPS JOBS/],
  ["sample-actions-billing-over-budget.json", /JOBS CONTINUE/],
]) {
  test(`the Actions billing budget label is not truncated at the tile's min_width (${fixtureName})`, async ({ page, baseURL }) => {
    const budget = (await (await fetch(`${baseURL}/${fixtureName}`)).json()).budget;
    expect(budget.label).toMatch(deciding);
    await openDashboard(page, baseURL, false, (view) => {
      // The Runners tile stands in for an Actions billing tile: same layout
      // slot, the source's own rows, the label Rust chose for the budget.
      for (const t of [view.layout.tiles.find(t => t.source === "ghRunners"), view.tiles.find(t => t.source === "ghRunners")]) {
        t.source = "actionsBilling";
        t.title = "Actions billing";
        delete t.runnerView; // not a grouped Runners tile: its rows are the source's
      }
      const source = view.sources.find(s => s.id === "actionsBilling");
      source.rows.find(r => r.id === "budget").label = budget.label;
    });
    await page.setViewportSize({ width: 1400, height: 900 });
    await expect(tile(page, "ghRunners").locator(".db-item-name", { hasText: budget.label })).toHaveCount(1);
    // One atomic read per poll: the 1 s poll may replace the tile, so each
    // attempt pins the live node to 400px (CSSOM, which the CSP allows) and
    // measures the label in the same evaluation.
    await expect.poll(
      () =>
        page.evaluate((label) => {
          const t = document.querySelector('[data-tile="overview-ghRunners"]');
          Object.assign(t.style, { width: "400px", maxWidth: "400px", minWidth: "0", justifySelf: "start" });
          const name = [...t.querySelectorAll(".db-item-name")].find((n) => n.textContent === label);
          return { tile: Math.round(t.getBoundingClientRect().width), fits: !!name && name.scrollWidth <= name.clientWidth };
        }, budget.label),
      { message: "the label is cut off by an ellipsis at a 400px tile" },
    ).toEqual({ tile: 400, fits: true });
  });
}

// The `--spike` fixture's SPIKE row must show its whole value (`<minutes> ·
// <multiple>×`) in the overview at the tile's `min_width` (400); the words that
// explain it live in the detail. `text-overflow: ellipsis` reacts to
// `scrollWidth > clientWidth`, which is what is measured, as azure.spec.js's fit().
// The widest value the compaction scheme produces is 18 characters
// (`9,999 min · 999.9×`, #786); the slot is 18ch, so it must not ellipsise either.
const WIDEST_ALERT_VALUE = "9,999 min · 999.9×";
for (const form of ["the fixture's value", "the widest value"]) {
test(`the Actions billing spike row's value is not truncated at the tile's min_width (${form})`, async ({ page, baseURL }) => {
  const [fixture] = (await (await fetch(`${baseURL}/sample-actions-billing-spike.json`)).json()).alerts;
  expect(fixture.value).toMatch(/×$/);
  const spike = form === "the widest value" ? { ...fixture, value: WIDEST_ALERT_VALUE } : fixture;
  expect([...spike.value].length).toBeLessThanOrEqual(18);
  await openDashboard(page, baseURL, false, (view) => {
    for (const t of [view.layout.tiles.find(t => t.source === "ghRunners"), view.tiles.find(t => t.source === "ghRunners")]) {
      t.source = "actionsBilling";
      t.title = "Actions billing";
      delete t.runnerView;
    }
    // Rust's own row for the spike: its label and value, in the budget row's slot.
    const row = view.sources.find(s => s.id === "actionsBilling").rows.find(r => r.id === "budget");
    Object.assign(row, { id: spike.id, label: spike.label, value: spike.value, color: spike.color });
  });
  await page.setViewportSize({ width: 1400, height: 900 });
  await expect(tile(page, "ghRunners").locator(".db-item-name", { hasText: spike.label })).toHaveCount(1);
  // One atomic read per poll: the 1 s poll may replace the tile, so each attempt
  // pins the live node to 400px and measures the value in the same evaluation.
  await expect.poll(
    () =>
      page.evaluate(({ label }) => {
        const t = document.querySelector('[data-tile="overview-ghRunners"]');
        Object.assign(t.style, { width: "400px", maxWidth: "400px", minWidth: "0", justifySelf: "start" });
        const item = [...t.querySelectorAll(".db-item")].find((i) => i.querySelector(".db-item-name")?.textContent === label);
        const val = item?.querySelector(".db-value");
        return {
          tile: Math.round(t.getBoundingClientRect().width),
          shown: val?.textContent,
          fits: !!val && val.scrollWidth <= val.clientWidth,
        };
      }, { label: spike.label }),
    { message: "the spike value is cut off by an ellipsis at a 400px tile" },
  ).toEqual({ tile: 400, shown: spike.value, fits: true });
});
}

test("a hide and an Undo paint their message visibly and the next action clears it", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL);
  const note = page.locator(".db-action-note");
  const live = page.locator(".db-live-note");
  await action(page, "edit").click();
  await tile(page, "hosts").locator('[data-action="hide"]').click();
  await expect(note).toHaveText(model.labels.hideSaved);
  await expect(note).toBeInViewport({ ratio: 1 });
  expect((await note.boundingBox()).height).toBeGreaterThan(8);
  await expect(page.locator(".db-action-error")).toHaveCount(0);
  // The announcement stays with the screen reader and is the only live region.
  await expect(live).toHaveText(model.labels.hideSaved);
  await expect(live).toHaveAttribute("aria-live", "polite");
  await expect(note.locator("xpath=ancestor-or-self::*[@aria-live or @role='status' or @role='alert']")).toHaveCount(0);

  await action(page, "undo").click();
  await expect(note).toHaveText(model.labels.saved);
  await action(page, "catalog").click();
  await expect(note).toHaveCount(0);
  await expect(live).toHaveText("");
  expect(page.dashboardErrors).toEqual([]);
});

test("a visible success notice does not suppress the cockpit failure line", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL);
  await action(page, "edit").click();
  await tile(page, "hosts").locator('[data-action="hide"]').click();
  await expect(page.locator(".db-action-note")).toHaveText(model.labels.hideSaved);
  await page.evaluate(() => {
    // The page asks again every second while the last read failed, so the reads
    // have to fail too, or the first good answer takes the line down.
    const { core } = window.__TAURI__, { invoke } = core;
    core.invoke = async (command, args) => {
      if (command === "cockpit") throw new Error("the cockpit broke");
      return invoke(command, args);
    };
    cockpitFailed = true;
    document.dispatchEvent(new Event("solador:cockpit"));
  });
  await expect(page.locator(".db-action-error")).toHaveText(model.labels.cockpitFailed);
  await expect(page.locator(".db-action-note")).toHaveCount(0);
});

test("Remove from Hidden tiles still shows the removed note", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL);
  await action(page, "edit").click();
  await tile(page, "hosts").locator('[data-action="hide"]').click();
  await page.locator(".db-hidden-count").click();
  await action(page, "remove").click();
  await expect(page.locator(".db-hidden-preview")).toContainText("No hidden tiles.");
  await expect(page.locator(".db-action-note")).toHaveText(model.labels.removed);
  await expect(page.locator(".db-action-note")).toBeInViewport({ ratio: 1 });
  await expect(page.locator(".db-live-note")).toHaveText(model.labels.removed);
});

test("an arrow keeps focus on the moved tile's arrow, then the other arrow at the end (#869)", async ({ page, baseURL }) => {
  const original = await openDashboard(page, baseURL);
  const visible = original.layout.tiles.filter((t) => !t.hidden);
  expect(visible.length).toBeGreaterThanOrEqual(3);
  const first = visible[0].id;
  const el = page.locator(`[data-tile="${first}"]`);
  await action(page, "edit").click();
  const focused = () =>
    page.evaluate(() => {
      const a = document.activeElement;
      return { tile: a.closest("[data-tile]")?.dataset.tile, action: a.dataset.action };
    });
  const order = async () => (await savedLayout(page)).tiles.filter((t) => !t.hidden).map((t) => t.id);
  // The first tile has no earlier place; walk it later one press at a time.
  await expect(el.locator('[data-action="earlier"]')).toBeDisabled();
  await el.locator('[data-action="later"]').focus();
  await page.keyboard.press("Enter");
  await expect.poll(order).toEqual([visible[1].id, first, ...visible.slice(2).map((t) => t.id)]);
  expect(await focused()).toEqual({ tile: first, action: "later" });
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await order()).indexOf(first)).toBe(2);
  expect(await focused()).toEqual({ tile: first, action: "later" });
  // Walk to the last place: the arrow disables, so focus moves to the other one.
  for (let i = 2; i < visible.length - 1; i++) {
    await page.keyboard.press("Enter");
    await expect.poll(async () => (await order()).indexOf(first)).toBe(i + 1);
  }
  await expect(el.locator('[data-action="later"]')).toBeDisabled();
  expect(await focused()).toEqual({ tile: first, action: "earlier" });
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await order()).indexOf(first)).toBe(visible.length - 2);
  expect(await focused()).toEqual({ tile: first, action: "earlier" });
});

test("a failed arrow save does not send focus to Configure and leaves the order alone (#869)", async ({ page, baseURL }) => {
  const original = await openDashboard(page, baseURL);
  await action(page, "edit").click();
  const id = original.layout.tiles.find((t) => !t.hidden).id;
  const order = () => page.locator(".db-grid .db-tile").evaluateAll((els) => els.map((e) => e.dataset.tile));
  const before = await order();
  await page.evaluate(() => { window.__FAIL_SAVE__ = true; });
  await page.locator(`[data-tile="${id}"] [data-action="later"]`).click();
  await expect(page.locator(".db-live-note")).toContainText("Could not save");
  expect(await savedLayout(page)).toBeNull();
  expect(await order()).toEqual(before);
  await expect(page.locator(`[data-tile="${id}"] [data-action="configure"]`)).not.toBeFocused();
});

test("the edit strip's width control saves one width change and Undo restores it (#869)", async ({ page, baseURL }) => {
  const original = await openDashboard(page, baseURL);
  const target = original.layout.tiles.find((t) => !t.hidden && t.width !== "wide");
  const el = page.locator(`[data-tile="${target.id}"]`);
  await action(page, "edit").click();
  const group = el.getByRole("group", { name: /^Width/ });
  const shortLabel = { tiny: "1/4", small: "1/3", medium: "1/2", large: "2/3", xlarge: "3/4", wide: "Full" };
  await expect(group.getByRole("button", { name: shortLabel[target.width], exact: true })).toHaveAttribute("aria-pressed", "true");
  const before = (await commandArgs(page, "dashboard_save")).length;
  await group.getByRole("button", { name: "Full", exact: true }).click();
  await expect.poll(() => commandArgs(page, "dashboard_save")).toHaveLength(before + 1);
  const saved = (await commandArgs(page, "dashboard_save")).at(-1);
  expect(saved.layout.tiles).toEqual(
    original.layout.tiles.map((t) => (t.id === target.id ? { ...t, width: "wide" } : t)),
  );
  await expect(group.getByRole("button", { name: "Full", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect(group.getByRole("button", { name: shortLabel[target.width], exact: true })).toHaveAttribute("aria-pressed", "false");
  await action(page, "undo").click();
  await expect.poll(async () => (await savedLayout(page)).tiles.find((t) => t.id === target.id).width).toBe(target.width);
  await expect(group.getByRole("button", { name: shortLabel[target.width], exact: true })).toHaveAttribute("aria-pressed", "true");
});

// A tile's warnings link to its source (#845). The warning text is Rust's own,
// off the stale Usage fixture (`--dump-usage --stale`); the button's words and
// action are the `warningAction` Rust's `tile_view` sends, which the overview
// double carries through from the tile Rust dumped, so it is set on that tile.
async function staleWarnings(baseURL) {
  const stale = await (await fetch(`${baseURL}/sample-usage-stale.json`)).json();
  return [stale.footer, stale.freshness].map((w) => ({ text: w.text, color: w.color }));
}

test("a tile with warnings and rows has a Manage source button that opens its own source and scope", async ({ page, baseURL }) => {
  const warningText = await staleWarnings(baseURL);
  const model = await openDashboard(page, baseURL, false, (view) => {
    view.sources.find((s) => s.id === "services").warnings = warningText;
    view.tiles.find((t) => t.source === "services").warningAction = { action: "manage", source: "services", label: view.labels.manage };
  });
  const own = tile(page, "services");
  expect(await own.locator(".db-warning").count()).toBeGreaterThan(0);
  const link = own.locator(".db-tile-head").getByRole("button", { name: model.labels.manage, exact: true });
  await expect(link).toBeVisible();
  // Its enlarged hit area stays in the header: the top of the first row, under
  // the button, is the row's, not the button's.
  await link.scrollIntoViewIfNeeded();
  const hitArea = await own.evaluate((el) => {
    const b = el.querySelector(".db-warning-action").getBoundingClientRect();
    const first = el.querySelector(".db-tile-rows").firstElementChild.getBoundingClientRect();
    const hit = document.elementFromPoint(b.left + b.width / 2, first.top + 1);
    const a = getComputedStyle(el.querySelector(".db-warning-action"), "::after");
    return { height: a.height, onButton: !!hit?.closest(".db-warning-action") };
  });
  expect(hitArea).toEqual({ height: "44px", onButton: false });
  // Beside the warnings line, not inside the clipped block.
  expect(await own.locator(".db-warnings .db-warning-action").count()).toBe(0);
  // A tile with no warnings has none.
  await expect(tile(page, "hosts").locator(".db-warning-action")).toHaveCount(0);
  await link.click();
  await expect(page.locator("#settings")).toBeVisible();
  const route = await page.evaluate(() => window.__CALLS__.filter((c) => c.command === "settings_view").at(-1).args.route);
  expect(route).toEqual({ source: "services", scope: "all" });
});

// The dedupe itself is Rust's (`tile_warnings_shown`, covered by its Rust test);
// this pins that the page paints a row-less failing tile's sentence once, and no
// button, when Rust sends no card warnings.
test("a row-less tile whose card carries no warnings paints the source's sentence once and no button", async ({ page, baseURL }) => {
  const crons = await (await fetch(`${baseURL}/sample-crons-error.json`)).json();
  const sentence = crons.message.text;
  await openDashboard(page, baseURL, false, (view) => {
    const source = view.sources.find((s) => s.id === "sentryCrons");
    source.rows = [];
    source.message = sentence;
    source.warnings = [{ text: sentence, color: crons.message.color }];
    const card = view.tiles.find((t) => t.source === "sentryCrons");
    card.cardWarnings = [];
    card.warningAction = null;
  });
  const own = tile(page, "sentryCrons");
  await expect(own.getByText(sentence)).toHaveCount(1);
  await expect(own.locator(".db-warning-action")).toHaveCount(0);
});

/**
 * Rust says an update is waiting (`updateAvailable`, with `labels.settingsUpdate`
 * for the words). The gear's accessible name and tooltip change, a decorative
 * dot appears, and the bar does not change size for it. Both bars: the plain
 * one and the macOS title bar. The gear is the same size in both (28 wide by
 * 32 tall: border-box, and the base `min-height: 32px` beats the compact
 * `height: 28px`).
 */
for (const chrome of [false, true]) {
  test(`the Settings gear names and marks a waiting update${chrome ? ' in the macOS title bar' : ''}`, async ({page,baseURL}) => {
    if (chrome) await page.addInitScript(() => { window.__WINDOW_CHROME__ = { titleBar: { height: 40, inset: 84 } }; });
    await page.setViewportSize({width:1024,height:600});
    await openDashboard(page,baseURL);
    const labels = (await (await fetch(`${baseURL}/sample-dashboard.json`)).json()).labels;
    const gear = action(page, 'settings');
    const dot = () => gear.evaluate((el) => {
      const after = getComputedStyle(el, '::after');
      return { content: after.content, width: after.width, position: after.position };
    });
    // No offer: plain "Settings", no dot.
    await expect(gear).toHaveAttribute('aria-label', labels.settings);
    await expect(gear).not.toHaveAttribute('data-update-waiting');
    expect((await dot()).content).toBe('none');
    const before = await boxes(page, ['.db-chrome']);
    const gearBefore = await gear.boundingBox();

    await page.evaluate(() => window.__SET_DASHBOARD__({ updateAvailable: '2026.8.114' }));
    await expect(gear).toHaveAttribute('aria-label', labels.settingsUpdate);
    expect(labels.settingsUpdate).not.toBe(labels.settings);
    await expect(gear.locator('.db-tooltip')).toHaveText(labels.settingsUpdate);
    await expect(gear).toHaveAttribute('data-update-waiting', 'true');
    expect(await dot()).toEqual({ content: '""', width: '7px', position: 'absolute' });
    // The dot is drawn, never read: no element of its own for a screen reader.
    await expect(gear.locator('[role="img"], img')).toHaveCount(0);
    expect(await boxes(page, ['.db-chrome'])).toEqual(before);
    expect(await gear.boundingBox()).toEqual(gearBefore);

    // The offer clears (installing, applied): back to plain.
    await page.evaluate(() => window.__SET_DASHBOARD__({ updateAvailable: null }));
    await expect(gear).toHaveAttribute('aria-label', labels.settings);
    await expect(gear).not.toHaveAttribute('data-update-waiting');
    await expect(gear.locator('.db-tooltip')).toHaveText(labels.settings);
  });
}

// The gear is on screen in a tile's Full view too, where the 1s read renders
// without a force and used to return before painting it.
test('the Settings gear picks up a waiting update inside a tile Full view', { tag: '@webkit' }, async ({page,baseURL}) => {
  await page.setViewportSize({width:1024,height:600});
  await openDashboard(page,baseURL);
  const labels = (await (await fetch(`${baseURL}/sample-dashboard.json`)).json()).labels;
  await openFull(page, 'hosts');
  const gear = page.locator('#fullView [data-action="settings"]');
  await expect(gear).toBeVisible();
  await expect(gear).toHaveAttribute('aria-label', labels.settings);
  const reads = await page.evaluate(() => window.dashboardReadsDone);
  await page.evaluate(() => window.__SET_DASHBOARD__({ updateAvailable: '2026.8.114' }));
  await expect.poll(() => page.evaluate(() => window.dashboardReadsDone)).toBeGreaterThan(reads);
  await expect(gear).toHaveAttribute('aria-label', labels.settingsUpdate);
  await expect(gear).toHaveAttribute('data-update-waiting', 'true');
  await expect(page.locator('#fullView')).toBeVisible();
});

// The "Sources · N" chip (#871). Rust counts the sources whose Sources row
// needs setup from its cached credential snapshot and words the chip; the
// chips fixture carries it with the Settings fixture's own marked rows.
test("a Sources chip counts the sources that need setup and opens Settings on only those rows", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL, "chips");
  const settings = await (await fetch(`${baseURL}/sample-settings.json`)).json();
  const needing = settings.connections.rows.filter((r) => r.status.attention);
  const others = settings.connections.rows.filter((r) => !r.status.attention);
  expect(needing.length).toBeGreaterThan(0);
  expect(others.length).toBeGreaterThan(0);
  const entry = model.attention.find((a) => a.source === "setup");
  expect(entry.label).toBe(`Sources · ${needing.length}`);
  expect(entry.target).toEqual({ settings: { source: "setup" } });
  expect(settings.connectionRoute.rows).toEqual(needing.map((r) => r.id));
  await page.evaluate((route) => {
    window.__SETTINGS_ROUTE__ = route;
  }, settings.connectionRoute);
  const sources = chip(page, "Sources");
  await expect(sources).toHaveText(entry.label);
  // It opens Settings, not an inspector, so it claims neither.
  await expect(sources).not.toHaveAttribute("aria-controls");
  await expect(sources).not.toHaveAttribute("aria-expanded");
  await sources.click();
  await expect(page.locator("#settings")).toBeVisible();
  await expect(inspector(page)).toBeHidden();
  const route = await page.evaluate(() => window.__CALLS__.filter((c) => c.command === "settings_view").at(-1).args.route);
  expect(route).toEqual({ source: "setup" });
  await expect(page.locator(".connection-row")).toHaveCount(needing.length);
  const listed = await page.locator(".connection-row").evaluateAll((rows) => rows.map((r) => r.dataset.connection));
  expect(listed).toEqual(needing.map((r) => r.id));
  for (const r of others) await expect(page.locator(`[data-connection="${r.id}"]`)).toHaveCount(0);
  await expect(page.locator(".connection-group")).toHaveCount(0);
});

test("the Sources chip is absent when nothing needs setup", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL);
  expect(model.attention.some((a) => a.source === "setup")).toBe(false);
  await expect(chip(page, "Sources")).toHaveCount(0);
});

test("the Sources chip leaves the row when a reading says nothing needs setup", async ({ page, baseURL }) => {
  const chips = await openDashboard(page, baseURL, "chips");
  await expect(chip(page, "Sources")).toHaveCount(1);
  const without = chips.attention.filter((a) => a.source !== "setup");
  await page.evaluate((attention) => window.__SET_DASHBOARD__({ attention }), without);
  await expect(page.locator(".db-attention-items [data-action=\"attention\"]")).toHaveCount(without.length);
  await expect(chip(page, "Sources")).toHaveCount(0);
});

// #888: a mouse press on an arrow leaves the pointer where it was while the tile
// slides away, so the next click lands on a neighbour's strip.
const centreOf = async (page, selector) => {
  const box = await page.locator(selector).boundingBox();
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
};
const mouseClick = async (page, at) => {
  await page.mouse.move(at.x, at.y);
  await page.mouse.down();
  await page.mouse.up();
};

test("a second mouse click at the same point after an arrow move is ignored until the pointer moves, and the keyboard is exempt (#888)", { tag: "@webkit" }, async ({ page, baseURL }) => {
  // Tall enough that the moved tile never needs scrolling into view, which would move the strips too.
  await page.setViewportSize({ width: 1280, height: 2400 });
  const original = await openDashboard(page, baseURL);
  const visible = original.layout.tiles.filter((t) => !t.hidden);
  // Two same-width neighbours in one row, so the swapped-in tile's strip sits where the
  // pressed arrow was (the strip is right-aligned in its tile).
  const [i, j] = visible.flatMap((t, n) => (n + 1 < visible.length && t.width === visible[n + 1].width ? [[n, n + 1]] : []))[0];
  const first = visible[i].id;
  await action(page, "edit").click();
  const order = async () => (await savedLayout(page)).tiles.filter((t) => !t.hidden).map((t) => t.id);
  const saves = async () => (await commandArgs(page, "dashboard_save")).length;
  // The first save paints a sticky "Dashboard saved." note that pushes the grid down once. Take it
  // out of the way with a keyboard move there and back, so the next move shifts nothing.
  await page.locator(`[data-tile="${first}"] [data-action="later"]`).focus();
  await page.keyboard.press("Enter");
  await expect(page.locator(".db-grid .db-tile").nth(j)).toHaveAttribute("data-tile", first);
  await page.locator(`[data-tile="${first}"] [data-action="earlier"]`).focus();
  await page.keyboard.press("Enter");
  await expect(page.locator(".db-grid .db-tile").nth(i)).toHaveAttribute("data-tile", first);
  await expect(page.locator(".db-action-note")).toHaveText("Dashboard saved.");
  const before = await saves();
  const at = await centreOf(page, `[data-tile="${first}"] [data-action="later"]`);
  await mouseClick(page, at);
  await expect.poll(order).toEqual(visible.map((t) => (t.id === first ? visible[j].id : t.id === visible[j].id ? first : t.id)));
  // Wait for the repaint too: the click must land on the repainted strips.
  await expect(page.locator(".db-grid .db-tile").nth(j)).toHaveAttribute("data-tile", first);
  await expect(page.locator(`[data-tile="${first}"] [data-action="later"]`)).toBeFocused();
  // A neighbour's strip control now sits under the stationary pointer; the same click does nothing.
  expect(await page.evaluate(([x, y]) => !!document.elementFromPoint(x, y)?.closest("button[data-action]")?.closest(".db-tools"), [at.x, at.y])).toBe(true);
  await mouseClick(page, at);
  await page.waitForTimeout(300);
  expect(await saves()).toBe(before + 1);
  expect((await order()).indexOf(first)).toBe(j);
  // A keyboard activation is exempt and does not disarm: Enter on the control under the pointer
  // acts, and the next click with the pointer still is ignored again.
  await page.evaluate(([x, y]) => document.elementFromPoint(x, y).closest("button").focus(), [at.x, at.y]);
  await page.keyboard.press("Enter");
  await expect.poll(saves).toBe(before + 2);
  await expect(page.locator(".db-grid .db-tile").nth(i)).toHaveAttribute("data-tile", first);
  await mouseClick(page, at);
  await page.waitForTimeout(300);
  expect(await saves()).toBe(before + 2);
  // Once the pointer has moved the guard is gone and the arrow works.
  const later = await centreOf(page, `[data-tile="${first}"] [data-action="later"]`);
  await page.mouse.move(later.x + 20, later.y + 20);
  await mouseClick(page, later);
  await expect.poll(async () => (await order()).indexOf(first)).toBe(j);
});

test("a failed arrow move arms nothing, so the same click works once saves do (#888)", { tag: "@webkit" }, async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1280, height: 2400 });
  const original = await openDashboard(page, baseURL);
  const first = original.layout.tiles.find((t) => !t.hidden).id;
  await action(page, "edit").click();
  const order = async () => (await savedLayout(page)).tiles.filter((t) => !t.hidden).map((t) => t.id);
  const arrow = `[data-tile="${first}"] [data-action="later"]`;
  await page.evaluate(() => { window.__FAIL_SAVE__ = true; });
  // The first failure paints an error line that drops the grid once; fail again so that the
  // failure the guard is judged on shifts nothing, and the pointer stays on the arrow.
  await mouseClick(page, await centreOf(page, arrow));
  await expect(page.locator(".db-action-error")).toContainText("Could not save");
  const at = await centreOf(page, arrow);
  await page.mouse.move(at.x + 30, at.y + 30);
  await mouseClick(page, at);
  await expect(page.locator(".db-action-error")).toContainText("Could not save");
  expect(await centreOf(page, arrow)).toEqual(at);
  expect(await savedLayout(page)).toBeNull();
  await page.evaluate(() => { window.__FAIL_SAVE__ = false; });
  // Same point, pointer still: a guard armed by the failed move would swallow this.
  await mouseClick(page, at);
  await expect.poll(async () => (await order()).indexOf(first)).toBe(1);
});

test("a 2-row tile spans two grid rows and packs shorter tiles beside it", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1280, height: 1400 });
  await openDashboard(page, baseURL, false, (view) => {
    const tiles = view.layout.tiles.filter((t) => !t.hidden);
    // Make the first tile tall (2 rows, small) and the next four small (1 row).
    tiles[0].width = "small";
    tiles[0].rowSpan = 2;
    view.tiles.find((t) => t.id === tiles[0].id).width = "small";
    view.tiles.find((t) => t.id === tiles[0].id).rowSpan = 2;
    for (let i = 1; i < Math.min(5, tiles.length); i++) {
      tiles[i].width = "small";
      tiles[i].rowSpan = 1;
      const vt = view.tiles.find((t) => t.id === tiles[i].id);
      if (vt) {
        vt.width = "small";
        vt.rowSpan = 1;
      }
    }
  });
  const gridTiles = page.locator(".db-grid .db-tile");
  await expect(gridTiles.nth(0)).toHaveAttribute("data-row-span", "2");
  const boxes = await gridTiles.evaluateAll((els) => els.slice(0, 5).map((e) => e.getBoundingClientRect()));
  // Tile 0 (row-span 2) sits in column 1 across both rows; tiles 1 & 2 fill row 1 cols 2-3,
  // and tiles 3 & 4 pack into row 2 cols 2-3 beside tile 0 (never pushed under tile 0).
  expect(boxes[3].left).toBeGreaterThan(boxes[0].right - 2);
  expect(boxes[3].top).toBeLessThan(boxes[0].bottom);
  expect(boxes[0].height).toBeGreaterThan(boxes[1].height * 1.4);

  // Its page persists Height = 2 rows.
  await onTilePage(page, await gridTiles.nth(1).getAttribute("data-source"), (own) => own.locator("#tile-rowSpan").selectOption("2"));
  await expect.poll(async () => (await savedLayout(page))?.tiles.filter((t) => !t.hidden)[1]?.rowSpan).toBe(2);
});

test("wide AI Usage and Machines tiles pack inset cards into side-by-side columns", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1280, height: 1400 });
  await openDashboard(page, baseURL, false, (view) => {
    withAiUsageTile(view);
    for (const src of ["hosts", "aiUsage"]) {
      const lt = view.layout.tiles.find((t) => t.source === src);
      if (lt) lt.width = "wide";
      const vt = view.tiles.find((t) => t.source === src);
      if (vt) vt.width = "wide";
    }
  });
  // AI Usage: plan cards flow side-by-side on the first row; compact API/log rows span full width below.
  const [aiCards, compact] = await tile(page, "aiUsage").evaluate((t) => [
    [...t.querySelectorAll(".db-host")].map((e) => e.getBoundingClientRect().toJSON()),
    t.querySelector(".db-compact-row").getBoundingClientRect().toJSON(),
  ]);
  expect(aiCards.length).toBeGreaterThanOrEqual(4);
  expect(Math.abs(aiCards[0].top - aiCards[1].top)).toBeLessThan(2);
  expect(aiCards[1].left).toBeGreaterThan(aiCards[0].right - 2);
  expect(compact.width).toBeGreaterThan(aiCards[0].width * 1.5);

  // Machines: host cards flow side-by-side when wide.
  const hostCards = await tile(page, "hosts").evaluate((t) =>
    [...t.querySelectorAll(".db-host")].map((e) => e.getBoundingClientRect().toJSON()));
  expect(hostCards.length).toBeGreaterThanOrEqual(2);
  expect(Math.abs(hostCards[0].top - hostCards[1].top)).toBeLessThan(2);
  expect(hostCards[1].left).toBeGreaterThan(hostCards[0].right - 2);
});

test("All 6 per-breakpoint tile widths (1/4 through Full), compact Runners, and Azure Cost pace + daily chart", async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1028, height: 1165 });
  await openDashboard(page, baseURL, true);
  // Summary Runners keeps each group compact with no redundant second line.
  await expect(tile(page, "ghRunners").locator(".db-row-description")).toHaveCount(0);
  // Enter edit mode, add an Azure Cost tile, and verify its pace meter + 20-day chart.
  await action(page, "edit").click();
  await expect(page.locator(".db-editbar-hint")).toContainText("Standard");
  await action(page, "catalog").click();
  await page.locator('[data-action="add"][data-id="azureCost"]').click();
  await page.locator("#settingsClose").click();
  const cost = page.locator('.db-tile[data-source="azureCost"]');
  await expect(cost.locator(".db-cost-card .db-meter-pace")).toHaveCount(1);
  await expect(cost.locator(".db-cost-svg rect")).toHaveCount(20);
  // Switching Runners to Detailed reveals the full breakdown under each group.
  await onTilePage(page, "ghRunners", (own) => own.locator("#tile-presentation").selectOption("detailed"));
  await expect(tile(page, "ghRunners").locator(".db-row-description")).toHaveCount(2);

  // Set Service Health to Tiny (1/4) at Standard (1028px) and Azure Cost to Large (2/3) then X-Large (3/4).
  await tile(page, "services").locator('[data-action="width"][data-width="tiny"]').click();
  await expect(tile(page, "services")).toHaveAttribute("data-width", "tiny");
  expect((await savedLayout(page)).tiles.find((t) => t.source === "services").width).toBe("tiny");

  await cost.locator('[data-action="width"][data-width="large"]').click();
  await expect(cost).toHaveAttribute("data-width", "large");
  await cost.locator('[data-action="width"][data-width="xlarge"]').click();
  await expect(cost).toHaveAttribute("data-width", "xlarge");

  // Resize to Wide (>= 1360px) and give Service Health a Wide-only override without changing Standard.
  await page.setViewportSize({ width: 1500, height: 1000 });
  await expect(page.locator(".db-editbar-hint")).toContainText("Wide");
  await tile(page, "services").locator('[data-action="width"][data-width="medium"]').click();
  await expect(tile(page, "services")).toHaveAttribute("data-width", "medium");
  const savedAfterWide = (await savedLayout(page)).tiles.find((t) => t.source === "services");
  expect(savedAfterWide.width).toBe("tiny");
  expect(savedAfterWide.widths.wide).toBe("medium");

  // Back at 1028px (Standard), Service Health snaps back to Tiny (1/4) and Azure Cost is X-Large (3/4).
  await page.setViewportSize({ width: 1028, height: 1165 });
  await expect(tile(page, "services")).toHaveAttribute("data-width", "tiny");
  await action(page, "edit").click();
  const [grid, tinyTile, xlargeTile] = await boxes(page, [
    ".db-grid",
    '.db-tile[data-source="services"]',
    '.db-tile[data-source="azureCost"]',
  ]);
  // 3 of 12 columns = 1/4 width; 9 of 12 columns = 3/4 width.
  const col = (grid.width - 11 * 12) / 12;
  expect(Math.abs(tinyTile.width - (col * 3 + 2 * 12))).toBeLessThan(2);
  expect(Math.abs(xlargeTile.width - (col * 9 + 8 * 12))).toBeLessThan(2);

  // Below 800px (Compact, no explicit override): Tiny falls back to 6 cols (1/2); below 560px, full 12.
  await page.setViewportSize({ width: 760, height: 900 });
  await expect(tile(page, "services")).toHaveAttribute("data-width", "medium");
  const [midGrid, midTiny] = await boxes(page, [".db-grid", '.db-tile[data-source="services"]']);
  expect(Math.round(midTiny.width)).toBe(Math.round((midGrid.width - 12) / 2));
  await page.setViewportSize({ width: 500, height: 900 });
  const [narrowGrid, narrowTiny] = await boxes(page, [".db-grid", '.db-tile[data-source="services"]']);
  expect(Math.round(narrowTiny.width)).toBe(Math.round(narrowGrid.width));
});

// One save queue for everything the dashboard writes: a change made while
// another is being saved waits its turn, and the newest value of a setting wins.
const dashboardSaves = (page) => page.evaluate(() => window.__CALLS__.filter((c) => c.command === "dashboard_save").map((c) => c.args));
const edits = (page, list) => page.evaluate((all) => Promise.all(
  all.map(([id, field, value]) => window.soladorDashboard.editTile(id, field, value))), list);
const tileOf = (model, source) => model.layout.tiles.find((t) => t.source === source);

test("changes made during a slow save all arrive, newest value last", async ({ page, baseURL }) => {
  const id = tileOf(await openDashboard(page, baseURL), "hosts").id;
  await page.evaluate(() => { window.__HOLD_SAVE__ = true; });
  const answers = edits(page, [[id, "rowSpan", 2], [id, "title", "One"], [id, "title", "Two"]]);
  await page.waitForFunction(() => window.__RELEASE_SAVE__);
  expect(await dashboardSaves(page)).toHaveLength(1);
  await page.evaluate(() => window.__RELEASE_SAVE__());
  expect((await answers).map((a) => a.ok)).toEqual([true, true, true]);
  const saves = await dashboardSaves(page);
  expect(saves).toHaveLength(2);
  const saved = saves[1].layout.tiles.find((t) => t.id === id);
  expect([saved.rowSpan, saved.title]).toEqual([2, "Two"]);
});

test("a refused change is answered with the reason and the ones after it still save", async ({ page, baseURL }) => {
  const id = tileOf(await openDashboard(page, baseURL), "hosts").id;
  await page.evaluate(() => { window.__REFUSE_SAVE__ = "Use a tile name between 1 and 64 characters."; });
  const [refused, saved] = await edits(page, [[id, "title", ""], [id, "rowSpan", 2]]);
  expect(refused).toEqual({ ok: false, error: "Use a tile name between 1 and 64 characters." });
  expect(saved.ok).toBe(true);
  const last = (await dashboardSaves(page)).at(-1).layout.tiles.find((t) => t.id === id);
  expect(last.title).not.toBe("");
  expect(last.rowSpan).toBe(2);
});

test("a change made against an old layout is applied to the new one, once", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL);
  const id = tileOf(model, "hosts").id, other = tileOf(model, "ghWorkflows").id;
  // Something else saves a name for another tile between our read and our save.
  await page.evaluate((other) => {
    const next = structuredClone(window.__LAYOUT__());
    next.revision += 1;
    next.tiles.find((t) => t.id === other).title = "Renamed elsewhere";
    window.__SET_LAYOUT__(next);
  }, other);
  const [answer] = await edits(page, [[id, "rowSpan", 2]]);
  expect(answer.ok).toBe(true);
  const saves = await dashboardSaves(page);
  expect(saves.length).toBeLessThanOrEqual(2);
  const tiles = saves.at(-1).layout.tiles;
  expect(tiles.find((t) => t.id === other).title).toBe("Renamed elsewhere");
  expect(tiles.find((t) => t.id === id).rowSpan).toBe(2);
});

test("Undo names the last change and takes back only that", async ({ page, baseURL }) => {
  const model = await openDashboard(page, baseURL);
  const { id, title } = tileOf(model, "ghWorkflows");
  expect(await page.evaluate(() => window.soladorDashboard.undoName())).toBeNull();
  await edits(page, [[id, "rowSpan", 2], [id, "detailView", "list"]]);
  expect(await page.evaluate(() => window.soladorDashboard.undoName())).toBe(`Undo ${title} Detail layout`);
  expect((await page.evaluate(() => window.soladorDashboard.undo())).ok).toBe(true);
  const last = (await dashboardSaves(page)).at(-1).layout.tiles.find((t) => t.id === id);
  expect([last.rowSpan, last.detailView]).toEqual([2, "table"]);
  expect(await page.evaluate(() => window.soladorDashboard.undoName())).toBe(`Undo ${title} height`);
});
