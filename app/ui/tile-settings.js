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
    return { def, wrap, control, choices: "", saved: null };
  }

  /** Puts what is saved into a field, unless it is being typed in. */
  function paintField(field, shown) {
    const { def, control } = field;
    const value = asShown(def, shown.values[def.id]);
    if (def.id === "width") {
      const words = `${def.label} (${shown.sizeLabel})`, label = field.wrap.querySelector("label");
      if (label.textContent !== words) label.textContent = words;
    }
    const inUse = typed(def) && field.saved !== null && shownIn(field) !== field.saved;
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

  function fill(root, shown) {
    const { words, source, tile } = shown;
    const heading = node("div", "connection-heading");
    heading.append(node("h2"), node("p", "help", source.hint));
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
    open = { page, root, fields: new Map(), preview: null };
    repaint();
    return [root];
  }

  function repaint() {
    const shown = open && dashboard().page(open.page);
    if (!shown) return;
    if (!open.root.childElementCount) fill(open.root, shown);
    const title = shown.tile ? shown.card.title : shown.source.title, h2 = open.root.querySelector("h2");
    if (h2.textContent !== title) h2.textContent = title;
    if (shown.tile) paintPreview(shown);
    for (const field of open.fields.values()) paintField(field, shown);
  }

  window.soladorTileSettings = { build, repaint };
})();
