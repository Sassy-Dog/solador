import { expect } from "@playwright/test";

// Real UI and Rust-dumped readings under Tauri's CSP. The IPC double projects
// edited tiles; Rust tests separately cover policy and actual disk persistence.
export async function openDashboard(page, baseURL, expanded = false, prepare = null) {
  const names = {
    dashboard_view: expanded === "chips" ? "dashboard-chips" : expanded === "owners" ? "dashboard-owners" : expanded === "statusline" ? "dashboard-statusline" : expanded === "missing-logs" ? "dashboard-missing-logs" : expanded === "plan-hosts" ? "dashboard-plan-hosts" : expanded ? "dashboard-expanded" : "dashboard",
    cockpit: "cockpit",
    settings_view: "settings",
    repos: expanded === "owners" ? "repos-owners" : "repos",
    runners: "runners",
    containers: "containers",
    services: "services",
    crons: "crons",
    ai_usage: "ai-usage",
    usage: "usage",
    azure_cost: "azure",
    actions_billing: "actions-billing",
    openclaw: "openclaw",
  };
  const fixtures = {};
  for (const [command, name] of Object.entries(names)) {
    fixtures[command] = await (
      await fetch(`${baseURL}/sample-${name}.json`)
    ).json();
  }
  // The unscoped Repos panel belongs to no tile, so its owners have no arrows;
  // a tile's have the keys Rust gives the same owners on the overview.
  if (expanded === "owners") {
    const keys = new Map(fixtures.dashboard_view.tiles[0].ownerGroups.map((g) => [g.owner, g.minimizeKey]));
    for (const o of fixtures.repos.owners) o.minimizeKey = keys.get(o.owner);
  }
  prepare?.(fixtures.dashboard_view);
  await page.addInitScript(
    ({ fixtures }) => {
      const original = fixtures.dashboard_view;
      let layout =
        JSON.parse(localStorage.getItem("test-dashboard") || "null") ||
        original.layout;
      window.__CALLS__ = [];
      // Counted per `dashboard_view` read, for `swapReport` (tile-full.js).
      window.dashboardReads = 0;
      window.dashboardReadsDone = 0;
      window.__SET_LAYOUT__ = (next) => { layout = structuredClone(next); };
      window.__LAYOUT__ = () => structuredClone(layout);
      window.__SET_DASHBOARD__ = (next) => { Object.assign(original, structuredClone(next)); };
      window.__SET_SOURCE_ROWS__ = (id, rows) => { original.sources.find(s => s.id === id).rows = structuredClone(rows); };
      window.__SET_RUNNER_SOURCE__ = (source) => { Object.assign(original.sources.find(s => s.id === 'ghRunners'), structuredClone(source)); };
      window.__SET_RUNNER_PAYLOAD__ = (payload) => { fixtures.runners = payload; };
      // What `minimize::apply` does to a tile, over what this test minimized
      // (`tile` for the whole of it, else a section's key). Its words and what
      // it leaves out are pinned by its own Rust tests.
      const minimized = (window.__MINIMIZED__ = {});
      const label = (name, on) => `${on ? "Open" : "Minimize"} ${name}`;
      const shutOwner = (g, on, nothing, whole, under, unnamed) => ({ ...g, minimized: on,
        minimizeLabel: whole ? null : on && nothing ? "Open minimized owner" : label(g.owner, on),
        ...(on ? under : {}), ...(on && nothing ? { ...unnamed, owner: "Minimized", totalsText: null } : {}) });
      // `minimize::apply_full`, over the Repos panel's own payload.
      const minimizeFull = (payload, t) => {
        const state = minimized[t.id] || { tile: false, items: [] };
        const shut = (o) => state.tile || state.items.includes(o.minimizeKey);
        const gone = payload.owners.filter(shut).map((o) => o.owner);
        return { ...payload, layout: t.repoLayout, rows: payload.rows.filter((r) => !gone.includes(r.owner)),
          owners: payload.owners.map((o) => shutOwner(o, shut(o), t.minimizedOwners === "nothing", state.tile,
            { rowIds: [] }, { cells: o.cells.map((c) => ({ ...c, text: "" })) })) };
      };
      const minimize = (t) => {
        const state = minimized[t.id] || { tile: false, items: [] };
        t.minimized = state.tile;
        t.minimizeLabel = label(t.title, state.tile);
        const shut = (key) => (t.ownerGroups && state.tile) || state.items.includes(key);
        const keys = Object.fromEntries((t.ownerGroups || []).map((g) => [g.owner, g.minimizeKey]));
        if (t.ownerGroups) {
          const said = (w) => ({ ...w, text: w.text.replace(/([\w.-]+)\/[\w.-]+/g, (slug, owner) => (shut(keys[owner]) ? "a minimized repo" : slug)) });
          t.detailWarnings = original.sources.find((s) => s.id === "ghWorkflows").warnings.map(said);
          t.warnings = t.warnings.map(said);
        }
        if (t.ownerGroups) t.heldOwners = Object.fromEntries(t.ownerGroups.flatMap((g, i) => (shut(g.minimizeKey) ? [[g.owner, i]] : [])));
        t.ownerGroups &&= t.ownerGroups.map((g) => shutOwner(g, shut(g.minimizeKey), t.minimizedOwners === "nothing", state.tile,
          { rows: [], moreLabel: null }, { runningLabel: null, counts: g.counts.map((c) => ({ ...c, value: "" })) }));
        t.rows = t.ownerGroups ? t.rows.filter((r) => !shut(keys[r.owner])) : t.rows.map((r) => {
          if (!["hosts", "aiUsage"].includes(t.source) || !(r.metrics?.length || r.halves?.length)) return r;
          const on = shut(r.id);
          const { metrics, halves, details, detail, source, ...line } = r;
          return { ...(on ? line : r), minimizeKey: r.id, minimized: on, minimizeLabel: label(r.label, on) };
        });
        return t;
      };
      function project(previewTile) {
        const view = structuredClone(original);
        view.layout = structuredClone(layout);
        const projectTile = (t) => {
            const source = view.sources.find((s) => s.id === t.source);
            // A tile's own Rust view when the fixture has one (two tiles can
            // share a source), else the first of its source's.
            const base =
              original.tiles.find((old) => old.id === t.id) ||
              original.tiles.find((old) => old.source === t.source) || {};
            const scopedRows = source.rows.filter(r => !t.selectedRepos?.length || t.selectedRepos.includes(r.id)).filter(
              (r) =>
                t.scope === "all" ||
                (t.scope === "attention" && r.attention) ||
                t.scope === `item:${r.id}` ||
                r.scopes.includes(t.scope),
            );
            // Expanded group rows are produced by Rust; no test-side aggregator.
            const rows = t.runnerView === "grouped" && base.runnerView === "grouped" ? base.rows : scopedRows;
            const limit = t.rowLimit === "all" ? rows.length :
              Number(t.rowLimit) || (t.presentation === "detailed" ? 12 : t.source === "hosts" ? 4 : 5);
            const scopeLabel =
              source.scopes.find((s) => s.value === t.scope)?.label ||
              "Resource no longer available";
            // dashboard::scope_note's projection, for a tile the test re-scoped;
            // Rust's own test pins the wording.
            const picked = t.selectedRepos?.length || 0;
            const totals = t.source === "hosts" ? "" : ` Totals still cover all of ${source.title}.`;
            const fullNote = t.scope === "all" && !picked ? null :
              `Scope: ${t.scope !== "all" ? scopeLabel : picked === 1 ? "1 selected repo" : `${picked} selected repos`}.${totals}`;
            // A Repos tile's limit is per owner (dashboard::owner_groups), and
            // its overflow is each owner's own more line, from Rust's groups.
            const shown = base.ownerGroups
              ? Object.values(Object.groupBy(rows, (r) => r.owner.toLowerCase())).flatMap((g) => g.slice(0, limit))
              : rows.slice(0, limit);
            return {
              ...base,
              ...t,
              rows: shown,
              warnings: base.cardWarnings ?? source.warnings,
              scopeLabel,
              moreCount: base.ownerGroups ? 0 : Math.max(0, rows.length - limit),
              footer: `${shown.length} shown`,
              empty: source.message,
              views: base.views ?? original.tiles[0].views,
              fullNote,
              costCard:
                t.source === "azureCost" && t.scope === "all" && t.presentation === "summary" && shown.length
                  ? (source.costCard ?? null)
                  : null,
            };
          };
        view.tiles = (previewTile ? [previewTile] : layout.tiles.filter(t => !t.hidden)).map(projectTile).map(minimize);
        view.hiddenTiles = layout.tiles.filter(t => t.hidden).map(projectTile).map(minimize);
        // `dashboard::tiles_group`'s order; its own Rust tests pin the words.
        const entry = (t) => ({ page: `tile:${t.id}`, source: t.source, title: t.title, note: t.hidden ? "Hidden" : null });
        view.tilesGroup.items = [
          ...layout.tiles.filter((t) => !t.hidden).map(entry), ...layout.tiles.filter((t) => t.hidden).map(entry),
          ...view.sources.filter((s) => !layout.tiles.some((t) => t.source === s.id))
            .map((s) => ({ page: `tile-type:${s.id}`, source: s.id, title: s.title, note: "Not on dashboard" })),
        ];
        return view;
      }
      window.__TAURI__ = {
        core: {
          invoke: async (command, args) => {
            window.__CALLS__.push({ command, args });
            // The next call of one command waits until released.
            if (window.__HOLD__ === command) {
              window.__HOLD__ = null;
              await new Promise((resolve) => { window.__RELEASE__ = resolve; });
            }
            if (command === "machine_acknowledge_warning") {
              if (window.__HOLD_ACK__) await new Promise(resolve => { window.__RELEASE_ACK__ = resolve; });
              // Result<Value, String> rejects with a string across the Tauri boundary.
              if (window.__FAIL_ACK__) throw "Could not save the warning acknowledgement.";
              if (!window.__ACK_RESPONSE__) throw new Error("Missing acknowledgement response fixture");
              Object.assign(original, structuredClone(window.__ACK_RESPONSE__));
              return project();
            }
            if (command === "machine_set_volume_hidden") {
              if (window.__FAIL_VOLUME__) throw "Could not save the hidden volumes.";
              // What Rust does to the row: the mount leaves `volumes` for
              // `hiddenVolumes`, or comes back. Readings are not re-derived here.
              const row = original.sources.find(s => s.id === "hosts").rows.find(r => r.id === args.hostId);
              const all = [...(row.volumes || []), ...(window.__HIDDEN_VOLUMES__ ||= [])];
              const volume = all.find(v => v.mount === args.mount);
              if (args.hidden) {
                row.volumes = row.volumes.filter(v => v.mount !== args.mount);
                window.__HIDDEN_VOLUMES__.push(volume);
                row.hiddenVolumes = [...(row.hiddenVolumes || []), args.mount];
              } else {
                row.volumes = [...row.volumes, volume].sort((a, b) => a.mount.localeCompare(b.mount));
                row.hiddenVolumes = row.hiddenVolumes.filter(m => m !== args.mount);
              }
              return project();
            }
            if (command === "actions_billing_save_alerts") {
              if (window.__FAIL_BILLING_ALERTS__) throw "Could not save the billing alerts.";
              // The edit only. Validation is Rust's (`store::actions_billing_alerts`);
              // this double refuses with a STAND-IN sentence, so an assertion on its
              // text checks the webview's plumbing and says nothing about Rust's words.
              const a = args.alerts;
              if (!(a.spikeMultiple > 1)) throw "Enter a spike multiple above 1, such as 3.";
              const editor = original.sources.find(s => s.id === "actionsBilling").billingAlerts;
              for (const f of editor.fields) f.value = a[f.id];
              return project();
            }
            if (command === "machine_save_alerts") {
              if (window.__FAIL_ALERTS__) throw "Could not save the machine alert limits.";
              // The limits edit only; validation is Rust's (store::machine_alerts).
              const g = original.sources.find(s => s.id === "hosts").machineAlerts;
              const initial = (window.__INITIAL_LIMITS__ ||= structuredClone(g.defaults.fields));
              const paint = (editor, values) => editor.fields.forEach(f => { f.value = values[f.id]; });
              const shared = Object.fromEntries(g.defaults.fields.map(f => [f.id, f.value]));
              if (!args.hostId) {
                const next = args.thresholds || Object.fromEntries(initial.map(f => [f.id, f.value]));
                paint(g.defaults, next);
                g.defaults.defaults = next;
                for (const editor of Object.values(g.byHost)) {
                  editor.defaults = next;
                  if (editor.inherited) paint(editor, next);
                }
              } else {
                const editor = g.byHost[args.hostId];
                editor.inherited = args.thresholds === null;
                paint(editor, args.thresholds || shared);
              }
              return project();
            }
            if (command.startsWith("runner_group_label_")) {
              if (window.__FAIL_GROUP_LABEL__) throw "Could not save the group labels.";
              // The list edit only; carriers counts and grouping are Rust's
              // and are not re-derived here.
              const editor = original.sources.find(s => s.id === "ghRunners").groupLabels;
              const labels = editor.rows.map(r => r.label);
              if (command === "runner_group_label_add") labels.push(args.label.trim());
              if (command === "runner_group_label_remove") labels.splice(labels.indexOf(args.label), 1);
              if (command === "runner_group_label_move") {
                const at = labels.indexOf(args.label), to = at + (args.up ? -1 : 1);
                [labels[at], labels[to]] = [labels[to], labels[at]];
              }
              editor.rows = labels.map((label, i) => ({
                label, first: i === 0, last: i === labels.length - 1,
                carriers: editor.rows.find(r => r.label === label)?.carriers || "carried by 1 runner",
              }));
              editor.seen = editor.seen.filter(seen => !labels.some(l => l.toLowerCase() === seen.toLowerCase()));
              return project();
            }
            if (command === "panel_interval_save" || command === "panel_interval_clear") {
              if (window.__FAIL_CADENCE__) throw "Could not save the refresh rate.";
              // The rate, and every tile type's line saying what it is: one
              // value (GitHub's is on both the Repos and the Runners pages).
              const c = original.refreshRates.rows.find(x => x.id === args.panel);
              const says = [c, ...original.sources.flatMap(x => x.refreshRates || []).filter(x => x.id === args.panel)];
              if (command === "panel_interval_save") {
                // The duration decode and the floor are Rust's (`parse_interval`,
                // `PanelInterval::check_secs`); this double only refuses the way
                // they do. Its sentences, below, are STAND-INS: the wording is
                // Rust's and is guarded by the Rust tests, so an assertion on this
                // text checks the webview's plumbing and says nothing about Rust's
                // words. The typed text arrives as `args.text`, untouched.
                const typed = /^(\d+)\s*(s|seconds?|m|minutes?|h|hours?)$/i.exec(args.text.trim());
                if (!typed) throw `Not saved \u2014 ${c.name} needs a whole number and a unit, such as 90 seconds, 15 minutes or 4 hours (or 90s, 15m, 4h).`;
                const unit = typed[2][0].toLowerCase();
                const secs = Number(typed[1]) * (unit === "h" ? 3600 : unit === "m" ? 60 : 1);
                if (secs > 4294967295) throw `Not saved \u2014 ${c.name} polls at most every 4294967295 seconds, the largest cadence that can be stored. You asked for ${secs} seconds.`;
                if (secs < 60) throw `${c.name}: ${args.text} is below the 1 minute floor. ${c.help}`;
                const said = secs % 3600 === 0 ? `${secs / 3600} hour${secs === 3600 ? "" : "s"}`
                  : secs % 60 === 0 ? `${secs / 60} minute${secs === 60 ? "" : "s"}` : `${secs} seconds`;
                Object.assign(c, { valueText: said, configured: true });
                for (const x of says) x.status = `Set to ${said}.`;
              } else {
                Object.assign(c, { valueText: "the default", configured: false });
                for (const x of says) x.status = "Using the default.";
              }
              return project();
            }
            if (command.startsWith("container_rule_")) {
              if (window.__FAIL_CONTAINER_RULE__) throw "Could not save the container rules.";
              // Rust's own refusal sentence, as `container_rule_set` returns it.
              if (window.__REFUSE_CONTAINER_RULE__) throw window.__REFUSE_CONTAINER_RULE__;
              // The list edit only; host options and which fields a row has
              // are Rust's and are not re-derived here.
              const editor = original.sources.find(s => s.id === "containers").ruleEditor;
              // Which arrow is dead is Rust's `first` / `last`; the stub only
              // recomputes them for the list it just edited.
              const renumber = rows => rows.map((r, index) => ({ ...r, index, first: index === 0, last: index === rows.length - 1 }));
              if (command === "container_rule_add")
                editor.rows = renumber([...editor.rows, { action: "collapse", pattern: "", label: "", expected: "",
                  host: "", collapseOnly: true, hostOptions: editor.rows[0].hostOptions }]);
              if (command === "container_rule_remove")
                editor.rows = renumber(editor.rows.filter(r => r.index !== args.index));
              if (command === "container_rule_move") {
                const rows = [...editor.rows], to = args.index + (args.up ? -1 : 1);
                [rows[args.index], rows[to]] = [rows[to], rows[args.index]];
                editor.rows = renumber(rows);
              }
              if (command === "container_rule_set") {
                const row = editor.rows[args.index];
                row[args.field] = args.value;
                if (args.field === "action") row.collapseOnly = args.value === "collapse";
              }
              return project();
            }
            if (command === "settings_view" && window.__SETTINGS_VIEW__) return structuredClone(window.__SETTINGS_VIEW__);
            if (command === "settings_view" && args?.route) return { ...fixtures.settings_view, connectionRoute: window.__SETTINGS_ROUTE__ };
            if (command === "dashboard_view") {
              window.dashboardReads += 1;
              try {
                if (window.__FAIL_READ__) throw new Error("Reading unavailable");
                const snapshot = project();
                if (window.__HOLD_READ__) {
                  window.__HOLD_READ__ = false;
                  return await new Promise((resolve) => {
                    window.__RELEASE_READ__ = () => resolve(snapshot);
                  });
                }
                return snapshot;
              } finally {
                window.dashboardReadsDone += 1;
              }
            }
            if (command === "dashboard_minimize") {
              if (window.__REFUSE_MINIMIZE__) throw window.__REFUSE_MINIMIZE__;
              // Refused as `minimize::set` refuses it.
              if (!layout.tiles.some((t) => t.id === args.tile)) throw "That tile is no longer on the dashboard.";
              const state = (minimized[args.tile] ||= { tile: false, items: [] });
              if (args.item === null) state.tile = args.minimized;
              else state.items = [...state.items.filter((i) => i !== args.item), ...(args.minimized ? [args.item] : [])];
              return project();
            }
            if (command === "dashboard_save") {
              if (window.__HOLD_SAVE__) {
                window.__HOLD_SAVE__ = false;
                await new Promise(resolve => { window.__RELEASE_SAVE__ = resolve; });
              }
              if (window.__REFUSE_SAVE__) {
                const reason = window.__REFUSE_SAVE__;
                window.__REFUSE_SAVE__ = null;
                throw reason;
              }
              if (window.__FAIL_SAVE__)
                throw new Error(
                  "Could not save the dashboard: disk unavailable.",
                );
              if (args.expectedRevision !== layout.revision)
                throw new Error(
                  "The dashboard changed while you were editing.",
                );
              layout = {
                ...structuredClone(args.layout),
                revision: layout.revision + 1,
              };
              localStorage.setItem("test-dashboard", JSON.stringify(layout));
              return project();
            }
            if (command === "window_fit_height" && window.__FAIL_FIT__) throw "Couldn't fit the window: exit full screen first";
            // `false`: not on screen, so an automatic fit was skipped.
            if (command === "window_fit_height") return !(args.auto && window.__OFF_SCREEN__);
            if (command === "window_set_autosize") {
              if (window.__REFUSE_AUTOSIZE__) throw window.__REFUSE_AUTOSIZE__;
              original.autosize = args.enabled;
              return null;
            }
            // `title_bar.rs`'s answer: null where the native title bar stays,
            // which is every test but the ones that set the macOS one.
            if (command === "window_chrome") return window.__WINDOW_CHROME__ ?? null;
            if (command === "plugin:opener|open_url") return null;
            // A panel command asked for a tile refuses as tile_scope::find_tile
            // does. The payload itself is the unscoped fixture: Rust's tests
            // cover what a scope keeps.
            const panelSource = { cockpit:"hosts", repos:"ghWorkflows", runners:"ghRunners", containers:"containers",
              services:"services", crons:"sentryCrons", ai_usage:"aiUsage", usage:"usage", azure_cost:"azureCost", actions_billing:"actionsBilling", openclaw:"openclawAgents" };
            if (args?.tile !== undefined && Object.hasOwn(panelSource, command)) {
              const asked = layout.tiles.find(t => t.id === args.tile);
              if (!asked) throw "That tile is no longer on the overview.";
              if (asked.hidden) throw "That tile is hidden, so it has no views.";
              if (asked.source !== panelSource[command]) throw "That tile shows something else.";
              // A reading for the tile, as tile_scope hands it back. The rows are
              // the unscoped fixture's unless a test says the scope kept nothing
              // (`tileEmpty` is Rust's sentence; the test supplies the words) or
              // holds this one reading back to land later (#640).
              let scoped = fixtures[command];
              // Repos' owner groups are rebuilt from the kept rows
              // (`attach_owners`), so a scope that keeps none has none.
              if (window.__TILE_EMPTY__) {
                scoped = { ...scoped, rows: [], tileEmpty: window.__TILE_EMPTY__ };
                if (scoped.owners) Object.assign(scoped, { owners: [], cardOrder: [] });
              }
              if (command === "repos" && scoped.owners?.[0]?.minimizeKey) scoped = minimizeFull(scoped, asked);
              if (window.__REJECT_TILE__ === command) throw "The reading failed.";
              // Every read of this command parks until released, so a poll cannot
              // land between the hold and the assertion (#656).
              if (window.__HOLD_ALL_TILE__ === command) {
                return await new Promise(resolve => {
                  (window.__RELEASE_ALL__ ||= []).push(() => resolve(scoped));
                  window.__TILE_PARKED__ = true;
                });
              }
              if (window.__HOLD_TILE__ === command) {
                window.__HOLD_TILE__ = null;
                scoped = window.__HELD_PAYLOAD__ ?? scoped;
                // Set only once the call is parked, so a test can wait on it
                // before pressing Escape, releasing it or failing it (#656).
                return await new Promise((resolve, reject) => {
                  window.__RELEASE_TILE__ = () => resolve(scoped);
                  window.__FAIL_TILE__ = () => reject("The reading failed.");
                  window.__TILE_PARKED__ = true;
                });
              }
              return scoped;
            }
            return fixtures[command] || null;
          },
        },
      };
    },
    { fixtures },
  );
  await page.goto("/index.html");
  await expect(page.locator("#dashboardOverview")).toBeVisible();
  await expect(page.locator(".db-tile")).toHaveCount(expanded === "owners" ? 2 : expanded === "plan-hosts" ? 6 : 5);
  return fixtures.dashboard_view;
}
