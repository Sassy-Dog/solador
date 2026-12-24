// The search box over Settings' list. Rust's index (`search.rs`) names every
// page and setting and says where each is; this file matches what is typed
// against it and paints the results in the list's place.
//
// What is typed is not an edit: leaving never asks about it, and closing
// Settings clears it.
(function () {
  const settings = () => window.soladorSettings;
  const $ = (id) => document.getElementById(id);
  const input = window.soladorFields.exact($("settingsSearch")), results = $("settingsResults"), status = $("settingsFound");

  /** The words of `text`, without case, accents or punctuation. */
  const words = (text) => (text || "").normalize("NFD").replace(/\p{M}/gu, "").toLowerCase()
    .split(/[^\p{L}\p{N}]+/u).filter(Boolean);
  const starts = (have, word) => have.some((one) => one.startsWith(word));

  /** Every page and setting, in the list's order, each with its own words
   *  (`mine`) and its page's (`around`). What every tile of a type shares is
   *  listed once, on the first of them. */
  function entries(nav, search) {
    const all = [], shared = new Set();
    const add = (item, path, about) => {
      const type = search.tiles[item.source], page = type || search.pages[item.page];
      const around = words(`${item.title} ${page?.words ?? ""}`);
      const put = (key, focus, label, where, extra) => all.push({ key, page: item.page, focus, label,
        where: where.filter(Boolean).join(" › "), mine: [...words(label), ...words(extra)], around });
      put(item.page, null, item.title, path, page?.words);
      const setting = (key, s) => put(key, s.focus, s.label, [...path, item.title, s.section], `${s.section ?? ""} ${s.words}`);
      const own = type ? (item.page.startsWith("tile:") ? type.own : []) : page?.settings ?? [];
      for (const s of own) setting(`${item.page} ${s.focus}`, s);
      if (!type || shared.has(item.source)) return;
      shared.add(item.source);
      for (const s of type.shared) setting(`every ${item.source} ${s.focus}`, s);
    };
    for (const group of nav.groups) {
      for (const item of group.items) add(item, [group.heading]);
      for (const section of group.sections) for (const item of section.items) add(item, [group.heading, section.heading]);
    }
    return all;
  }

  /** The entries `query` finds, best first. Every word typed starts a word of
   *  the entry or its page, and at least one a word of the entry's own. */
  function match(all, query) {
    const asked = words(query);
    if (!asked.length) return [];
    const rank = ({ label }) => {
      const own = words(label);
      if (own.join(" ").startsWith(asked.join(" "))) return 0;
      return asked.some((word) => starts(own, word)) ? 1 : 2;
    };
    return all
      .filter(({ mine, around }) => asked.some((word) => starts(mine, word))
        && asked.every((word) => starts(mine, word) || starts(around, word)))
      .map((entry) => ({ entry, at: rank(entry) }))
      .sort((a, b) => a.at - b.at)
      .map(({ entry }) => entry);
  }

  const find = (nav, search, query) => match(entries(nav, search), query)
    .map(({ page, focus, label, where }) => ({ page, focus, label, where }));

  let read = null;          // the last `{nav, search}` painted
  let shown = new Map();    // key -> {entry, button}, in the order shown
  let shownFor = "";        // the query they answer
  let chosen = null;        // the key last opened

  function build(entry) {
    const button = document.createElement("button");
    const label = document.createElement("span"), where = document.createElement("span");
    button.type = "button";
    button.className = "btn nav-result";
    label.className = "nav-title";
    where.className = "nav-note";
    button.append(label, where);
    const row = { entry, button };
    button.addEventListener("click", () => {
      const query = input.value;
      chosen = row.entry.key;
      // Typing on in the box meanwhile keeps the caret there.
      settings().openAt(row.entry.page, row.entry.focus, () => input.value === query);
    });
    return row;
  }

  function paint(nav = read?.nav, search = read?.search) {
    if (!nav) return;
    read = { nav, search };
    input.placeholder = search.label;
    input.setAttribute("aria-label", search.label);
    results.setAttribute("aria-label", search.label);
    const query = input.value.trim(), all = query ? entries(nav, search) : [];
    let wanted = match(all, query);
    // A reading while the same words are typed renames results where they are: a
    // press that saved a tile's name is still down on one of them.
    if (query === shownFor) {
      const now = new Map(all.map((entry) => [entry.key, entry]));
      const kept = [...shown.keys()].map((key) => now.get(key)).filter(Boolean);
      wanted = [...kept, ...wanted.filter((entry) => !shown.has(entry.key))];
    }
    shownFor = query;
    shown = new Map(wanted.map((entry) => {
      const row = shown.get(entry.key) || build(entry), [label, where] = row.button.children;
      row.entry = entry;
      if (label.textContent !== entry.label) label.textContent = entry.label;
      if (where.textContent !== entry.where) where.textContent = entry.where;
      row.button.title = entry.label;
      return [entry.key, row];
    }));
    window.soladorFields.arrange(results, null, [...shown.values()].map((row) => row.button));
    $("settingsTabs").hidden = Boolean(query);
    results.hidden = !wanted.length;
    status.hidden = !query;
    const said = !query ? "" : wanted.length === 1 ? search.one
      : wanted.length ? search.many.replace("{count}", String(wanted.length))
        : search.none.replace("{query}", () => query);
    if (status.textContent !== said) status.textContent = said;
  }

  function clear() {
    input.value = "";
    chosen = null;
    paint();
  }

  /** Focus to the result last opened, when the results are what is listed. */
  function back() {
    const row = shown.get(chosen) || [...shown.values()][0];
    if (row) row.button.focus();
    else if (input.value.trim()) input.focus();
    else return false;
    return true;
  }

  input.addEventListener("input", () => {
    paint();
    results.scrollTop = 0;
    if (!input.value.trim()) settings().revealCurrent();
  });
  $("settingsSide").addEventListener("keydown", (event) => {
    const at = document.activeElement, buttons = [...results.children], place = buttons.indexOf(at);
    if (event.isComposing || (at !== input && place < 0)) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      const to = buttons[place + (event.key === "ArrowDown" ? 1 : -1)] || (event.key === "ArrowUp" && place === 0 ? input : null);
      if (!buttons.length) return;
      event.preventDefault();
      to?.focus();
    } else if (event.key === "Enter" && at === input) {
      event.preventDefault();
      if (!event.repeat) buttons[0]?.click();
    } else if (event.key === "Escape" && input.value) {
      // Settings' own Escape leaves; this one only takes the search back. A
      // search field also clears itself, so the unsaved question goes first.
      event.preventDefault();
      if (event.repeat || settings().keepEditing()) return;
      clear();
      input.focus();
      settings().revealCurrent();
    }
  });

  window.soladorSettingsSearch = { find, paint, clear, back };
})();
