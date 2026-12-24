// A tile's page in Settings: `tile:<id>`, and `tile-type:<source>` for a type
// with no tile. dashboard.js holds the readings, the layout and the saves; this
// file builds one page from them and repaints it without touching a field in
// use. Every word is Rust's (`dashboard::page_sections`).
//
// Settings' own rule holds here: no `innerHTML`, only createElement and
// textContent, because names and labels come from other machines.
(function () {
  const dashboard = () => window.soladorDashboard;
  // The page on screen: its id, its fields by id, and what the preview shows.
  let open = null;

  function node(tag, cls, text) {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null) n.textContent = text;
    return n;
  }

  /** A field's value as its control holds it: text, or the ticked values. */
  const asShown = (def, value) => (def.kind === "checks" ? JSON.stringify([...(value || [])].sort()) : String(value ?? ""));
  const shownIn = (field) => (field.def.kind === "checks"
    ? JSON.stringify([...field.control.querySelectorAll("input:checked")].map((box) => box.value).sort())
    : field.control.value);
  function showIn(field, value) {
    if (field.def.kind !== "checks") { field.control.value = value; return; }
    const ticked = JSON.parse(value);
    for (const box of field.control.querySelectorAll("input")) box.checked = ticked.includes(box.value);
  }
  const typed = (def) => def.kind === "text" || def.kind === "number";

  function buildField(def, shown) {
    const wrap = node("div", "field"), id = `tile-${def.id}`;
    wrap.dataset.field = def.id;
    let control;
    if (def.kind === "checks") {
      control = node("div", "tile-checks");
      control.setAttribute("role", "group");
      control.setAttribute("aria-label", def.label);
      wrap.classList.add("tile-wide");
      wrap.append(node("span", "lbl", def.label));
    } else {
      control = node(def.kind === "select" ? "select" : "input", "input");
      if (def.kind !== "select") {
        control.type = def.kind;
        window.soladorFields.exact(control);
        if (def.kind === "number") Object.assign(control, { min: def.min, max: def.max, step: 1 });
      }
      const label = node("label", "lbl", def.id === "width" ? `${def.label} (${shown.sizeLabel})` : def.label);
      label.htmlFor = id;
      wrap.append(label);
    }
    control.id = id;
    control.dataset.setting = def.id;
    wrap.append(control);
    if (def.help) wrap.append(node("p", "help", def.help));
    const field = { def, wrap, control, choices: "" };
    field.saving = window.soladorFields.saving({
      root: control, inputs: [control], alertIn: wrap, typed: typed(def),
      read: () => shownIn(field), write: (value) => showIn(field, value),
      tidy: (saved) => { if (typed(def) && !control.value.trim()) control.value = saved; },
      send: (value) => dashboard().editTile(open.shown.tile.id, def.id, stored(field, value)),
      after: repaint,
    });
    return field;
  }

  /** The value as the layout stores it: a number or true/false where it is one. */
  function stored(field, value) {
    const { def } = field;
    if (def.kind === "checks") return JSON.parse(value);
    if (def.kind === "number") return Number(value);
    const option = def.options.find((o) => String(o.value) === value);
    return option ? option.value : value;
  }

  /** Everything on the page that saves: its fields, then what its type shares. */
  const controls = () => (open ? [...[...open.fields.values()].map((field) => field.saving),
    ...open.shared.flatMap((part) => part.controls())] : []);
  /** Saves what is typed and waits for every answer still on its way. */
  const commit = () => Promise.all(controls().map((control) => control.commit()));
  /** Whether leaving would lose something: a refused value, or an entry typed
   *  and never added. */
  const refused = () => controls().some((control) => control.unsaved());

  function paintField(field, shown) {
    const { def } = field;
    if (def.id === "width") {
      const words = `${def.label} (${shown.sizeLabel})`, label = field.wrap.querySelector("label");
      if (label.textContent !== words) label.textContent = words;
    }
    paintChoices(field, shown.choices[def.id] || def.options);
    field.saving.paint(asShown(def, shown.values[def.id]));
  }

  function paintChoices(field, choices) {
    const { def, control } = field, signature = JSON.stringify(choices);
    // Replacing the choices of a menu would close it, so only when they differ.
    if (typed(def) || field.choices === signature) return;
    const value = shownIn(field), first = !field.choices;
    field.choices = signature;
    if (def.kind === "select") {
      control.replaceChildren(...choices.map((choice) => {
        const option = node("option", "", choice.label);
        option.value = String(choice.value);
        return option;
      }));
    } else {
      const held = control.contains(document.activeElement) ? document.activeElement.value : null;
      control.replaceChildren(...choices.map((choice) => {
        const label = node("label"), box = node("input");
        box.type = "checkbox";
        box.value = choice.value;
        label.append(box, node("span", "", choice.label));
        return label;
      }));
      if (held !== null) [...control.querySelectorAll("input")].find((box) => box.value === held)?.focus({ preventScroll: true });
    }
    if (!first) showIn(field, value);
  }

  function paintPreview(shown) {
    const signature = JSON.stringify([shown.card, shown.span]);
    if (open.preview.signature === signature) return;
    const old = open.preview.box.querySelector(".db-tile-content");
    const scrolled = old?.scrollTop || 0, focused = old && old === document.activeElement;
    const card = dashboard().previewCard(shown.card, "h4");
    card.style.width = `${Math.round(shown.span)}px`;
    open.preview.signature = signature;
    open.preview.box.replaceChildren(card);
    const content = card.querySelector(".db-tile-content");
    content.scrollTop = scrolled;
    if (focused) content.focus({ preventScroll: true });
  }

  function section(heading, ...content) {
    const box = node("section");
    box.append(node("h3", "", heading), ...content);
    return box;
  }

  function fieldGrid(defs, shown) {
    const grid = node("div", "tile-fields");
    for (const def of defs) {
      const field = buildField(def, shown);
      open.fields.set(def.id, field);
      grid.append(field.wrap);
    }
    return grid;
  }

  /** A header button: runs `act`, and says why under the header if it fails. */
  function headerButton(name, label, act, cls = "") {
    const b = node("button", `btn ${cls}`.trim(), label);
    b.type = "button";
    b.dataset.do = name;
    let acting = false;
    b.addEventListener("click", async () => {
      // A second press during a slow save would do it twice.
      if (acting) return;
      acting = true;
      const page = open;
      page.problem.textContent = "";
      const { ok, error, id } = await act();
      acting = false;
      if (open !== page) return;
      if (!ok) page.problem.textContent = error;
      else if (id) window.soladorSettings.goTo(`tile:${id}`);
    });
    return b;
  }

  /** What one of this tile's refresh rates is, and the way to where it is changed. */
  function rateLine(rate) {
    const line = node("div", "tile-rate"), words = node("div", "stack"), status = node("span", "help", rate.status);
    line.dataset.rate = rate.id;
    words.append(node("span", "lbl", rate.label), status);
    const change = node("button", "btn", rate.changeLabel);
    change.type = "button";
    change.setAttribute("aria-label", rate.changeAria);
    change.addEventListener("click", () => window.soladorSettings.goTo("refresh", { focus: `cadence:${rate.id}` }));
    line.append(words, change);
    return { id: rate.id, line, status };
  }

  function fill(root, shown) {
    const { words, source, tile, labels } = shown;
    const heading = node("div", "connection-heading"), actions = node("div", "row tile-actions");
    heading.append(node("h2"), node("p", "help", source.hint));
    if (tile) {
      open.hide = headerButton("hide", "", () => dashboard().setTileHidden(tile.id, !open.shown.tile.hidden));
      actions.append(
        headerButton("duplicate", labels.duplicate, () => dashboard().duplicateTile(tile.id)), open.hide,
        headerButton("remove", labels.remove, () => dashboard().removeTile(tile.id), "danger"));
    } else {
      actions.append(headerButton("add", labels.addToDashboard, () => dashboard().addTile(source.defaultTile, "end"), "primary"));
    }
    open.problem = node("p", "tile-problem");
    open.problem.setAttribute("role", "alert");
    heading.append(actions, open.problem);
    root.append(heading);
    if (tile) {
      open.preview = { box: node("div", "tile-preview"), signature: null };
      root.append(section(words.previewHeading, open.preview.box));
      const mine = (part) => part.fields.filter((def) => !def.sources || def.sources.includes(source.id));
      const views = section(words.otherViewsHeading);
      for (const part of words.sections) {
        const fields = mine(part);
        if (!fields.length) continue;
        const grid = fieldGrid(fields, shown);
        // Detail and Full view are the views other than the tile itself.
        if (part.id === "display" || part.id === "layout") root.append(section(part.heading, grid));
        else {
          grid.prepend(node("h4", "", part.heading));
          views.append(grid);
        }
      }
      root.append(views);
    }
    open.rates = (source.refreshRates || []).map(rateLine);
    if (open.rates.length) root.append(section(words.refreshHeading, ...open.rates.map((rate) => rate.line)));
    open.shared = window.soladorTileShared.build(source, labels, { repaint });
    if (open.shared.length) {
      root.append(section(words.sharedByHeading.replace("{source}", () => source.title),
        node("p", "help", words.sharedNote), ...open.shared.map((part) => part.node)));
    }
  }

  /** The page's nodes. With no reading yet it is empty, and the first fills it. */
  function build(page) {
    const root = node("div");
    root.id = "tilePage";
    open = { page, root, fields: new Map(), preview: null, rates: [], shared: [], shown: null, hide: null, problem: null, source: null };
    repaint();
    return [root];
  }

  function repaint() {
    const shown = open && dashboard().page(open.page);
    if (!shown) return;
    open.shown = shown;
    open.source = shown.source.id;
    if (!open.root.childElementCount) fill(open.root, shown);
    const title = shown.tile ? shown.card.title : shown.source.title, h2 = open.root.querySelector("h2");
    if (h2.textContent !== title) h2.textContent = title;
    if (shown.tile) {
      paintPreview(shown);
      const words = shown.labels[shown.tile.hidden ? "showTile" : "hide"];
      if (open.hide.textContent !== words) open.hide.textContent = words;
    }
    for (const field of open.fields.values()) paintField(field, shown);
    for (const { id, status } of open.rates) {
      const now = (shown.source.refreshRates || []).find((rate) => rate.id === id);
      if (now && status.textContent !== now.status) status.textContent = now.status;
    }
    for (const part of open.shared) part.paint(shown.source);
  }

  /** Of the pages that exist, the one that took this one's place: a removed
   *  tile's type, or the tile a type now has. */
  function successor(pages) {
    const type = `tile-type:${open?.source}`;
    if (pages.includes(type)) return type;
    return open?.page === type ? pages.find((page) => dashboard().page(page)?.source.id === open.source) : undefined;
  }

  window.soladorTileSettings = { build, repaint, commit, refused, successor };
})();
