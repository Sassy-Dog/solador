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
        control.spellcheck = false;
        if (def.kind === "number") Object.assign(control, { min: def.min, max: def.max, step: 1 });
      }
      const label = node("label", "lbl", def.id === "width" ? `${def.label} (${shown.sizeLabel})` : def.label);
      label.htmlFor = id;
      wrap.append(label);
    }
    control.id = id;
    wrap.append(control);
    if (def.help) wrap.append(node("p", "help", def.help));
    // `saved` is what Rust holds, `sent` the save on its way, `refused` the
    // value Rust would not take.
    const field = { def, wrap, control, choices: "", saved: null, sent: null, refused: null };
    // A text field's `change` comes on leaving it or on Enter; a menu's or a
    // tick's at once.
    control.addEventListener("change", () => save(field));
    if (typed(def)) {
      control.addEventListener("input", () => clearRefusal(field));
      control.addEventListener("keydown", (event) => {
        if (event.isComposing) return;
        if (event.key === "Enter") save(field);
        // Undoes the typing. With nothing typed, Escape leaves Settings.
        if (event.key !== "Escape" || shownIn(field) === field.saved) return;
        event.preventDefault();
        putBack(field);
      });
    }
    return field;
  }

  function clearRefusal(field) {
    if (field.refused === null) return;
    field.refused = null;
    field.wrap.querySelector('[role="alert"]')?.remove();
    field.control.removeAttribute("aria-describedby");
    field.control.removeAttribute("aria-invalid");
    window.soladorSettings.settleQuestion();
  }
  function refuse(field, value, why) {
    clearRefusal(field);
    field.refused = value;
    const alert = node("p", "field-problem", why);
    alert.id = `${field.control.id}-problem`;
    alert.setAttribute("role", "alert");
    field.wrap.append(alert);
    field.control.setAttribute("aria-describedby", alert.id);
    field.control.setAttribute("aria-invalid", "true");
  }
  function putBack(field) {
    if (field.def.kind !== "checks") field.control.value = field.saved;
    clearRefusal(field);
  }

  /** The value as the layout stores it: a number or true/false where it is one. */
  function stored(field, value) {
    const { def } = field;
    if (def.kind === "checks") return JSON.parse(value);
    if (def.kind === "number") return Number(value);
    const option = def.options.find((o) => String(o.value) === value);
    return option ? option.value : value;
  }

  /** Saves what a field shows, if that is news. */
  function save(field) {
    const value = shownIn(field);
    if (typed(field.def) && !value.trim()) { putBack(field); return; }
    if (value === field.sent?.value || value === field.refused) return;
    if (value === field.saved && !field.sent) { clearRefusal(field); return; }
    const page = open, sent = { value };
    clearRefusal(field);
    field.sent = sent;
    sent.done = dashboard().editTile(page.shown.tile.id, field.def.id, stored(field, value)).then(({ ok, error }) => {
      // A later change to this field is on its way: its answer is the one that counts.
      if (field.sent !== sent) return;
      field.sent = null;
      if (open !== page) return;
      if (ok) {
        field.saved = value;
        repaint();
      } else if (shownIn(field) === value) refuse(field, value, error);
    });
  }

  /** Saves what is typed and waits for every answer still on its way. */
  async function commit() {
    if (!open) return true;
    const fields = [...open.fields.values()];
    for (const field of fields) if (typed(field.def) && shownIn(field) !== field.saved) save(field);
    await Promise.all(fields.map((field) => field.sent?.done));
    return !refused();
  }
  const refused = () => Boolean(open) && [...open.fields.values()].some((field) => field.refused !== null);

  /** Puts what is saved into a field, unless it is being typed in, saved or was
   *  refused. */
  function paintField(field, shown) {
    const { def, control } = field;
    const value = asShown(def, shown.values[def.id]);
    if (def.id === "width") {
      const words = `${def.label} (${shown.sizeLabel})`, label = field.wrap.querySelector("label");
      if (label.textContent !== words) label.textContent = words;
    }
    const inUse = field.sent || field.refused !== null ||
      (typed(def) && field.saved !== null && shownIn(field) !== field.saved);
    field.saved = value;
    if (inUse) return;
    const choices = shown.choices[def.id] || def.options;
    const signature = JSON.stringify(choices);
    if (def.kind === "checks") {
      if (field.choices !== signature) {
        const held = control.contains(document.activeElement) ? document.activeElement.value : null;
        field.choices = signature;
        control.replaceChildren(...choices.map((choice) => {
          const label = node("label"), box = node("input");
          box.type = "checkbox";
          box.value = choice.value;
          label.append(box, node("span", "", choice.label));
          return label;
        }));
        if (held !== null) [...control.querySelectorAll("input")].find((box) => box.value === held)?.focus({ preventScroll: true });
      }
      const ticked = shown.values[def.id] || [];
      for (const box of control.querySelectorAll("input")) box.checked = ticked.includes(box.value);
      return;
    }
    // Replacing the options of a menu that is open would close it.
    if (def.kind === "select" && field.choices !== signature) {
      field.choices = signature;
      control.replaceChildren(...choices.map((choice) => {
        const option = node("option", "", choice.label);
        option.value = String(choice.value);
        return option;
      }));
    }
    if (control.value !== value) control.value = value;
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
    b.addEventListener("click", async () => {
      const page = open;
      page.problem.textContent = "";
      const { ok, error, id } = await act();
      if (open !== page) return;
      if (!ok) page.problem.textContent = error;
      else if (id) window.soladorSettings.goTo(`tile:${id}`);
    });
    return b;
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
    root.append(section(words.sharedByHeading.replace("{source}", () => source.title), node("p", "help", words.sharedNote)));
  }

  /** The page's nodes. With no reading yet it is empty, and the first fills it. */
  function build(page) {
    const root = node("div");
    root.id = "tilePage";
    open = { page, root, fields: new Map(), preview: null, shown: null, hide: null, problem: null, source: null };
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
