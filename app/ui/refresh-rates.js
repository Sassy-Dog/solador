// Settings > App > Refresh rates: how often each source is read, and the one
// place that changes it. dashboard.js holds the readings and the saves, as it
// does for a tile's page; every word is Rust's (`cadence::rates`), and Rust
// reads what was typed, judges it, and says why when it refuses.
(function () {
  const dashboard = () => window.soladorDashboard;
  // The page on screen, and its rows by id.
  let open = null;

  function node(tag, cls, text) {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null) n.textContent = text;
    return n;
  }
  /** The words of `el`, which has no place on the page while it has none. */
  function say(el, words) {
    if (el.textContent !== (words ?? "")) el.textContent = words ?? "";
    el.hidden = !words;
  }

  function buildRow(rate) {
    const id = rate.id, box = node("section", "rate"), wrap = node("div", "field"), line = node("div", "tile-line");
    box.dataset.cadence = id;
    const input = node("input", "input"), label = node("label", "lbl", rate.name);
    Object.assign(input, { id: `rate-${id}`, type: "text", autocomplete: "off" });
    window.soladorFields.exact(input);
    input.dataset.setting = `cadence:${id}`;
    label.htmlFor = input.id;
    const status = node("p", "help"), shared = node("p", "help"), note = node("p", "help"), why = node("p", "field-problem");
    const change = (command, args) => dashboard().change(`cadence:${id}`, command, { panel: id, ...args }, "cadenceFailed");
    const saving = window.soladorFields.saving({
      root: input, inputs: [input], alertIn: wrap,
      read: () => input.value, write: (value) => { input.value = value; },
      tidy: (saved) => { if (!input.value.trim()) input.value = saved; },
      // As typed: Rust reads the duration and says why it cannot.
      send: (text) => change("panel_interval_save", { text }),
      // A rate that saved answers whatever Use default last failed at.
      after: () => { failed(""); repaint(); },
    });
    const reset = node("button", "btn", rate.resetLabel);
    reset.type = "button";
    reset.setAttribute("aria-label", `${rate.resetLabel} ${rate.name}`);
    const failed = (words) => {
      why.textContent = words;
      if (words) why.setAttribute("role", "alert");
      else why.removeAttribute("role");
    };
    reset.addEventListener("click", async () => {
      failed("");
      saving.reset();
      const { ok, error } = await change("panel_interval_clear");
      if (!ok) failed(error);
      // The button goes off once the default is in use, and drops focus.
      else if (document.activeElement === document.body) input.focus({ preventScroll: true });
    });
    line.append(input, reset);
    wrap.append(label, line, status);
    box.append(wrap, why, node("p", "help", rate.help), shared, note);
    return {
      box, saving,
      paint(now) {
        saving.paint(now.valueText);
        say(status, now.status);
        say(shared, now.shared);
        say(note, now.note);
        reset.disabled = !now.configured;
      },
    };
  }

  const fields = () => (open ? [...open.rows.values()].map((row) => row.saving) : []);

  /** The page's nodes. With no reading yet it is empty, and the first fills it. */
  function build() {
    const root = node("div", "group");
    root.id = "ratesPage";
    open = { root, rows: new Map() };
    repaint();
    return [root];
  }

  function repaint() {
    const rates = open && dashboard()?.refreshRates();
    if (!rates) return;
    if (!open.rows.size) {
      for (const rate of rates.rows) open.rows.set(rate.id, buildRow(rate));
      open.root.append(node("h2", "group-hdr", rates.heading), node("p", "help", rates.help),
        ...[...open.rows.values()].map((row) => row.box), node("p", "help", rates.hostNote));
    }
    for (const rate of rates.rows) open.rows.get(rate.id)?.paint(rate);
  }

  window.soladorRefreshRates = {
    build, repaint,
    /** Saves what is typed and waits for every answer still on its way. */
    commit: () => Promise.all(fields().map((field) => field.commit())),
    /** Whether leaving would lose something: a value Rust refused. */
    refused: () => fields().some((field) => field.unsaved()),
  };
})();
