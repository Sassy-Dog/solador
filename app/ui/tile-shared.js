// What every tile of one type shares: machine limits and volumes, container
// rules, runner group labels, billing alerts and refresh rates. The same section
// is on each tile's page and on the page of a type with no tile. None of it is
// the tile's, so none of it is in the layout and Undo does not cover it.
//
// Every word is Rust's, and Rust judges every value; this file only sends them.
(function () {
  const dashboard = () => window.soladorDashboard;
  const { saving, arrange } = window.soladorFields;

  function node(tag, cls, text) {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null) n.textContent = text;
    return n;
  }
  function button(name, label, act) {
    const b = node("button", "btn", label);
    b.type = "button";
    b.dataset.do = name;
    b.addEventListener("click", act);
    return b;
  }
  function textInput(id, type = "text") {
    const input = node("input", "input");
    input.id = id;
    input.type = type;
    input.autocomplete = "off";
    input.spellcheck = false;
    return input;
  }
  function options(select, choices) {
    const signature = JSON.stringify(choices);
    if (select.dataset.choices === signature) return;
    const value = select.value;
    select.dataset.choices = signature;
    select.replaceChildren(...choices.map((choice) => {
      const option = node("option", "", choice.label);
      option.value = choice.value;
      return option;
    }));
    if (choices.some((choice) => choice.value === value)) select.value = value;
  }
  function setText(el, words) {
    if (el.textContent !== words) el.textContent = words;
  }
  /** A group of its own under the section's heading. */
  function group(cls, heading, ...content) {
    const box = node("fieldset", `tile-shared ${cls}`);
    box.append(node("legend", "", heading), ...content);
    return box;
  }
  /** Where a button or a list says why a change failed: an alert only while it
   *  has something to say. */
  const problem = () => node("p", "field-problem");
  function tell(why, words) {
    why.textContent = words;
    if (words) why.setAttribute("role", "alert");
    else why.removeAttribute("role");
  }

  /** A list whose commands go by position. It takes no other change until the
   *  one asked for is answered: a second could name a row that has moved. */
  async function inTurn(box, why, change, focus) {
    tell(why, "");
    box.disabled = true;
    const { ok, error } = await change();
    box.disabled = false;
    if (!ok) tell(why, error);
    // Disabling the list drops focus in one engine and leaves it on the pressed
    // button in the other. Focus that has gone elsewhere since stays there.
    const at = document.activeElement;
    if (box.isConnected && (at === document.body || box.contains(at))) focus(ok)?.focus({ preventScroll: true });
    return ok;
  }

  /** A button that asks before it acts: the first press puts Rust's question on
   *  it, the second acts, and leaving it takes the question back. */
  function askingButton(name, label, question, about, act) {
    const b = button(name, "", () => {
      if (b.dataset.armed !== "true") {
        arm(true);
        // WebKit does not focus a pressed button, and leaving is what disarms.
        b.focus({ preventScroll: true });
        return;
      }
      arm(false);
      act();
    });
    function arm(on) {
      b.dataset.armed = String(on);
      b.textContent = on ? question : label;
      b.setAttribute("aria-label", `${b.textContent} ${about()}`.trim());
    }
    // A mouse press on it must not take its focus first, as WebKit's would.
    b.addEventListener("mousedown", (event) => { if (b.dataset.armed === "true") event.preventDefault(); });
    b.addEventListener("blur", () => arm(false));
    arm(false);
    return b;
  }

  // Each builder takes the source's part of the reading and answers
  // `{node, paint(source), controls()}`; `controls` are what leaving must save
  // or ask about.

  function limits(source, page) {
    const { defaults } = source.machineAlerts, rows = new Map();
    const names = defaults.fields.map((f) => f.id);
    const table = node("table", "tile-limits"), head = node("tr"), body = node("tbody"), thead = node("thead");
    head.append(node("td"), ...defaults.fields.map((f) => {
      const th = node("th", "", f.label);
      th.scope = "col";
      return th;
    }), node("td"));
    thead.append(head);
    table.append(thead, body);
    const scroll = node("div", "tile-limits-scroll");
    scroll.append(table);

    function build(key, hostId) {
      const tr = node("tr"), name = node("th", "tile-machine"), title = node("span"), actions = node("td", "tile-limit-actions");
      tr.dataset.machine = key;
      name.scope = "row";
      name.append(title);
      const inputs = names.map((id) => {
        const input = textInput(`tile-limit-${key}-${id}`, "number");
        input.dataset.limit = id;
        Object.assign(input, { min: defaults.min, max: defaults.max, step: 1 });
        return input;
      });
      const change = (thresholds) => dashboard().change(`limits:${key}`, "machine_save_alerts", { hostId, thresholds }, "machineAlertsFailed");
      const field = saving({
        root: tr, inputs, alertIn: name, row: true,
        read: () => JSON.stringify(inputs.map((input) => input.value)),
        write: (value) => JSON.parse(value).forEach((v, i) => { inputs[i].value = v; }),
        tidy: (saved) => JSON.parse(saved).forEach((v, i) => { if (!inputs[i].value) inputs[i].value = v; }),
        send: (value) => change(Object.fromEntries(JSON.parse(value).map((v, i) => [names[i], Number(v)]))),
        after: page.repaint,
      });
      const why = problem();
      const reset = button(hostId ? "follow" : "reset", "", async () => {
        tell(why, "");
        field.reset();
        const { ok, error } = await change(null);
        if (!ok) tell(why, error);
        else if (document.activeElement === document.body) inputs[0].focus({ preventScroll: true });
      });
      actions.append(reset, why);
      tr.append(name, ...inputs.map((input) => {
        const td = node("td");
        td.append(input);
        return td;
      }), actions);
      return {
        tr, field,
        paint(label, editor, words) {
          setText(title, label);
          inputs.forEach((input, i) => input.setAttribute("aria-label", `${label} ${defaults.fields[i].label}`));
          field.paint(JSON.stringify(editor.fields.map((f) => String(f.value))));
          tr.dataset.follows = String(editor.inherited);
          setText(reset, words);
          reset.setAttribute("aria-label", `${words} ${label}`);
          reset.hidden = Boolean(hostId) && editor.inherited;
        },
      };
    }

    function paint(from) {
      const g = from.machineAlerts, wanted = [];
      const row = (key, hostId, label, editor, words) => {
        if (!rows.has(key)) rows.set(key, build(key, hostId));
        rows.get(key).paint(label, editor, words);
        wanted.push(key);
      };
      row("all", null, g.allLabel, g.defaults, g.defaults.resetLabel);
      for (const r of from.rows) if (g.byHost[r.id]) row(r.id, r.id, r.label, g.byHost[r.id], g.followLabel);
      for (const key of [...rows.keys()]) if (!wanted.includes(key)) rows.delete(key);
      arrange(body, null, wanted.map((key) => rows.get(key).tr));
    }
    return {
      node: group("tile-alerts", source.machineAlerts.heading, scroll,
        node("p", "help", defaults.rangeHelp), node("p", "help", defaults.help)),
      paint, controls: () => [...rows.values()].map((r) => r.field),
    };
  }

  function volumes(source, page, labels) {
    const picker = node("select", "input"), label = node("label", "lbl", labels.volumeMachine), field = node("div", "field");
    picker.id = "tile-volumes-machine";
    label.htmlFor = picker.id;
    field.append(label, picker);
    const list = node("div", "tile-checks"), why = problem(), sending = new Map();
    let now = source;
    picker.addEventListener("change", () => { tell(why, ""); paint(now); });

    function tick(mount) {
      const wrap = node("label"), box = node("input");
      box.type = "checkbox";
      box.value = mount;
      box.addEventListener("change", async () => {
        const hostId = picker.value, key = `volume:${hostId}:${mount}`, asked = {};
        tell(why, "");
        sending.set(key, asked);
        const { ok, error } = await dashboard().change(key, "machine_set_volume_hidden",
          { hostId, mount, hidden: !box.checked }, "volumeHideFailed");
        if (sending.get(key) !== asked) return;
        sending.delete(key);
        if (!ok) tell(why, error);
        page.repaint();
      });
      wrap.append(box, node("span", "", mount));
      return wrap;
    }
    function paint(from) {
      now = from;
      options(picker, from.rows.map((r) => ({ value: r.id, label: r.label })));
      const row = from.rows.find((r) => r.id === picker.value);
      const hidden = row?.hiddenVolumes || [];
      const mounts = [...new Set([...(row?.volumes || []).map((v) => v.mount), ...hidden])].sort();
      const have = new Map([...list.children].map((el) => [el.querySelector("input")?.value, el]));
      arrange(list, null, mounts.length ? mounts.map((mount) => {
        const el = have.get(mount) || tick(mount), box = el.querySelector("input");
        if (!sending.has(`volume:${picker.value}:${mount}`)) box.checked = !hidden.includes(mount);
        return el;
      }) : [node("p", "help", labels.hiddenVolumesNone)]);
    }
    // Start on a machine that has volumes to tick.
    options(picker, source.rows.map((r) => ({ value: r.id, label: r.label })));
    picker.value = (source.rows.find((r) => r.volumes?.length || r.hiddenVolumes?.length) || source.rows[0])?.id ?? "";
    return {
      node: group("tile-volumes", labels.hiddenVolumes, field, list, why, node("p", "help", labels.hiddenVolumesHelp)),
      paint, controls: () => [],
    };
  }

  function rules(source, page, labels) {
    const why = problem(), list = node("div", "tile-rules"), empty = node("p", "help", labels.noContainerRules);
    let shown = [];
    const change = (command, args) => () => dashboard().change(null, command, args, "containerRulesFailed");
    // A move or a removal puts other rules at these places. Their rows are built
    // again, so a refused value is not left beside a rule it was not typed for.
    const reorder = (command, args, places) => async () => {
      const answer = await change(command, args)();
      if (answer.ok) {
        for (const at of places()) delete shown[at];
        page.repaint();
      }
      return answer;
    };
    const rowAt = (index) => list.querySelector(`[data-rule="${index}"]`);
    const box = group("tile-container-rules", source.ruleEditor.heading,
      node("p", "help", source.ruleEditor.firstMatch), empty, list, why,
      button("rule-add", source.ruleEditor.addLabel, () => inTurn(box, why, change("container_rule_add", {}),
        () => list.lastElementChild?.querySelector('[data-rule-field="pattern"]'))),
      node("p", "help", source.ruleEditor.help));

    function build(rule, r) {
      const row = node("div", "tile-rule"), controls = new Map();
      row.dataset.rule = String(rule.index);
      const add = (name, title, control, typed) => {
        const cell = node("div", "field"), label = node("label", "lbl", title);
        cell.dataset.cell = name;
        control.id = `tile-rule-${rule.index}-${name}`;
        control.dataset.ruleField = name;
        label.htmlFor = control.id;
        cell.append(label, control);
        row.append(cell);
        controls.set(name, saving({
          root: control, inputs: [control], alertIn: cell, typed,
          read: () => control.value, write: (value) => { control.value = value; },
          send: (value) => dashboard().change(`rule:${rule.index}:${name}`, "container_rule_set",
            { index: rule.index, field: name, value }, "containerRulesFailed"),
          after: page.repaint,
        }));
        return control;
      };
      const pick = (choices) => {
        const select = node("select", "input");
        options(select, choices);
        return select;
      };
      const text = (prompt) => Object.assign(textInput(""), { placeholder: prompt });
      add("action", r.actionLabel, pick(r.actions), false);
      add("pattern", r.patternLabel, text(r.patternPrompt), true);
      // Whether a rule has a group to name and count is Rust's `collapseOnly`.
      if (rule.collapseOnly) {
        add("label", r.labelLabel, text(r.labelPrompt), true);
        // Text, not a number: empty means nothing is expected, and Rust reads it.
        add("expected", r.expectedLabel, text(r.expectedPrompt), true);
      }
      add("host", r.hostLabel, pick(rule.hostOptions), false);
      const actions = node("div", "row tile-rule-actions");
      const about = () => row.querySelector('[data-rule-field="pattern"]').value;
      for (const [symbol, name, title, edge] of [["↑", "up", r.moveUpLabel, rule.first], ["↓", "down", r.moveDownLabel, rule.last]]) {
        const b = button(name, symbol, () => {
          const up = name === "up", to = rule.index + (up ? -1 : 1);
          // Focus follows the rule; at an end its other arrow takes it.
          inTurn(box, why, reorder("container_rule_move", { index: rule.index, up }, () => [rule.index, to]), (ok) =>
            rowAt(ok ? to : rule.index)?.querySelector(`[data-do="${name}"]:enabled`) || rowAt(to)?.querySelector("[data-do]:enabled"));
        });
        b.disabled = edge;
        b.setAttribute("aria-label", `${title} ${rule.pattern}`.trim());
        actions.append(b);
      }
      actions.append(askingButton("rule-remove", r.deleteLabel, r.deleteConfirmLabel, about, () =>
        inTurn(box, why, reorder("container_rule_remove", { index: rule.index }, () => [...shown.keys()].filter((at) => at >= rule.index)), () => box.querySelector('[data-do="rule-add"]'))));
      row.append(actions);
      return { row, controls };
    }
    function paint(from) {
      const r = from.ruleEditor;
      empty.hidden = r.rows.length > 0;
      // A row is rebuilt only when what it consists of changes; its values are
      // painted in place, so text typed in the next field survives a save.
      const used = list.contains(document.activeElement) ? document.activeElement : null;
      const place = used?.closest("[data-rule]").dataset.rule;
      shown = r.rows.map((rule, at) => {
        const shape = JSON.stringify([rule.collapseOnly, rule.first, rule.last, r.actions]);
        const row = shown[at]?.shape === shape ? shown[at] : { ...build(rule, r), shape };
        options(row.controls.get("host").root, rule.hostOptions);
        for (const [name, field] of row.controls) field.paint(String(rule[name] ?? ""));
        return row;
      });
      arrange(list, null, shown.map((s) => s.row));
      // A new action rebuilds its row under the menu that chose it.
      if (used?.dataset.ruleField && !used.isConnected) {
        rowAt(place)?.querySelector(`[data-rule-field="${used.dataset.ruleField}"]`)?.focus({ preventScroll: true });
      }
    }
    return { node: box, paint, controls: () => shown.flatMap((s) => [...s.controls.values()]) };
  }

  function groupLabels(source) {
    const g = source.groupLabels, why = problem(), rows = node("ol", "tile-labels"), seen = node("div", "row tile-seen");
    const empty = node("p", "help", g.empty), input = textInput("tile-group-label");
    const change = (command, args) => () => dashboard().change(null, command, args, "groupLabelsFailed");
    let seenShown = null;
    const sync = () => { add.disabled = !input.value.trim(); };
    const add = button("label-add", g.addLabel, async () => {
      const label = input.value;
      if (await inTurn(box, why, change("runner_group_label_add", { label }), () => input)) input.value = "";
      sync();
      window.soladorSettings.settleQuestion();
    });
    input.addEventListener("input", sync);
    input.addEventListener("keydown", (event) => {
      if (event.isComposing) return;
      if (event.key === "Enter" && !add.disabled) add.click();
      if (event.key !== "Escape" || !input.value) return;
      event.preventDefault();
      input.value = "";
      sync();
      window.soladorSettings.settleQuestion();
    });
    const field = node("div", "field"), label = node("label", "lbl", g.inputLabel), line = node("div", "tile-line");
    label.htmlFor = input.id;
    line.append(input, add);
    field.append(label, line);
    const box = group("tile-group-labels", g.heading, node("p", "help", g.firstMatch), rows, empty, field, seen, why, node("p", "help", g.help));

    const rowOf = (name) => rows.querySelector(`[data-group-label="${CSS.escape(name)}"]`);
    function build(name, words) {
      const li = node("li", "row");
      li.dataset.groupLabel = name;
      li.append(node("span", "tile-label-name", name), node("span", "help"));
      for (const [symbol, way, title] of [["↑", "up", words.upLabel], ["↓", "down", words.downLabel]]) {
        const b = button(way, symbol, () => inTurn(box, why, change("runner_group_label_move", { label: name, up: way === "up" }), () =>
          rowOf(name)?.querySelector(`[data-do="${way}"]:enabled`) || rowOf(name)?.querySelector("button:enabled")));
        b.setAttribute("aria-label", `${title} ${name}`);
        li.append(b);
      }
      li.append(askingButton("label-remove", words.removeLabel, words.removeConfirmLabel, () => name, () =>
        inTurn(box, why, change("runner_group_label_remove", { label: name }), () => input)));
      return li;
    }
    // A label keeps its row while it is listed: a reading that changes a count
    // must not take focus, or an answered question, from its buttons.
    function paint(from) {
      const next = from.groupLabels;
      empty.hidden = next.rows.length > 0;
      arrange(rows, null, next.rows.map((row) => {
        const li = rowOf(row.label) || build(row.label, next);
        setText(li.querySelector(".help"), row.carriers);
        li.querySelector('[data-do="up"]').disabled = row.first;
        li.querySelector('[data-do="down"]').disabled = row.last;
        return li;
      }));
      seen.hidden = !next.seen.length;
      const now = JSON.stringify(next.seen);
      if (seenShown === now) return;
      seenShown = now;
      seen.replaceChildren(node("span", "help", next.seenLabel), ...next.seen.map((name) =>
        button("label-seen", name, () => inTurn(box, why, change("runner_group_label_add", { label: name }), () => input))));
    }
    sync();
    // A label typed and not added is not saved by leaving: an Add box asks.
    return { node: box, paint, controls: () => [{ commit() {}, unsaved: () => Boolean(input.value.trim()) }] };
  }

  function billing(source, page) {
    const g = source.billingAlerts, fields = new Map(), grid = node("div", "tile-fields");
    for (const f of g.fields) {
      const wrap = node("div", "field"), label = node("label", "lbl", f.label), input = textInput(`tile-billing-${f.id}`, f.kind);
      wrap.dataset.billing = f.id;
      if (f.step) input.step = f.step;
      label.htmlFor = input.id;
      wrap.append(label, input);
      grid.append(wrap);
      fields.set(f.id, saving({
        root: input, inputs: [input], alertIn: wrap,
        read: () => input.value, write: (value) => { input.value = value; },
        // An empty number is not a value; an empty list is one.
        tidy: (saved) => { if (f.kind === "number" && !input.value) input.value = saved; },
        // Rust takes all of them at once: this one, over what it holds of the
        // others when the save's turn comes.
        send: (value) => dashboard().change(`billing:${f.id}`, "actions_billing_save_alerts", (sources) => {
          const held = sources.find((s) => s.id === source.id).billingAlerts.fields;
          return { alerts: { ...Object.fromEntries(held.map((x) => [x.id, x.value])), [f.id]: f.kind === "number" ? Number(value) : value } };
        }, "billingAlertsFailed"),
        after: page.repaint,
      }));
    }
    return {
      node: group("tile-billing", g.heading, grid, node("p", "help", g.help)),
      paint(from) { for (const f of from.billingAlerts.fields) fields.get(f.id)?.paint(String(f.value)); },
      controls: () => [...fields.values()],
    };
  }

  function cadence(source, page, labels, id) {
    const c = source.cadences.find((x) => x.id === id);
    const input = textInput(`tile-cadence-${id}`), label = node("label", "lbl", c.label), line = node("div", "tile-line");
    const status = node("p", "help"), why = problem(), wrap = node("div", "field");
    label.htmlFor = input.id;
    const field = saving({
      root: input, inputs: [input], alertIn: wrap,
      read: () => input.value, write: (value) => { input.value = value; },
      tidy: (saved) => { if (!input.value.trim()) input.value = saved; },
      // As typed: Rust reads the duration and says why it cannot.
      send: (text) => dashboard().change(`cadence:${id}`, "panel_interval_save", { panel: id, text }, "cadenceFailed"),
      after: page.repaint,
    });
    const reset = button("cadence-reset", c.resetLabel, async () => {
      tell(why, "");
      field.reset();
      const { ok, error } = await dashboard().change(`cadence:${id}`, "panel_interval_clear", { panel: id }, "cadenceFailed");
      if (!ok) tell(why, error);
      else if (document.activeElement === document.body) input.focus({ preventScroll: true });
    });
    reset.setAttribute("aria-label", `${c.resetLabel} ${c.label}`);
    line.append(input, reset);
    wrap.append(label, line, status);
    const box = group("tile-cadence", c.heading, wrap, why, node("p", "help", c.help), ...(c.shared ? [node("p", "help", c.shared)] : []));
    box.dataset.cadence = id;
    return {
      node: box,
      paint(from) {
        const now = from.cadences.find((x) => x.id === id);
        if (!now) return;
        field.paint(now.valueText);
        setText(status, now.status);
        reset.disabled = !now.configured;
      },
      controls: () => [field],
    };
  }

  /** The parts `source` has, in page order. */
  function build(source, labels, page) {
    return [
      ...(source.machineAlerts ? [limits, volumes] : []),
      ...(source.ruleEditor ? [rules] : []),
      ...(source.groupLabels ? [groupLabels] : []),
      ...(source.billingAlerts ? [billing] : []),
      ...(source.cadences || []).map((c) => (from, on, words) => cadence(from, on, words, c.id)),
    ].map((part) => part(source, page, labels));
  }

  window.soladorTileShared = { build };
})();
