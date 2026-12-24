// How a field on a tile's settings page saves. There is no Apply: a menu saves
// at once, typed text when it is left or on Enter, and a value Rust refuses stays
// where it was typed with Rust's reason under it. A reading never changes a field
// that is being typed in, is on its way to Rust, or was refused.
(function () {
  // The mouse press in progress. A refusal pushes what is under it down the page,
  // and a button that moves between press and release never gets its click, so an
  // answer waits for the press to end. Followed by events, as `dashboard.js`
  // does for its repaints, and ended by anything that can end one: a release that
  // is never delivered shows itself as a move with no button down.
  let held = false;
  const waiting = [];
  function endPress() {
    held = false;
    // The click follows the release in the same task, so go on in a later one.
    if (waiting.length) setTimeout(() => waiting.splice(0).forEach((go) => go()));
  }
  // Not on a menu: it opens on the press, so there is no click to lose, and a
  // native one may keep the release to itself.
  addEventListener("pointerdown", (event) => {
    if (event.button === 0 && event.isPrimary && !event.target.closest?.("select")) held = true;
  }, true);
  addEventListener("pointermove", (event) => { if (held && event.isPrimary && !event.buttons) endPress(); }, true);
  for (const type of ["pointerup", "pointercancel", "contextmenu"]) addEventListener(type, endPress, true);
  // Not captured: the window's own, as when a dialog or another app takes it.
  addEventListener("blur", endPress);

  /**
   * `root` holds the control(s) and raises the events; `inputs` are what a
   * refusal is about and `alertIn` where it is written. `read` and `write` are
   * the shown value as one string. `send(value)` answers `{ok, error}` and
   * `after` runs once a save is in. `tidy(saved)` may put back an emptied field
   * before it is judged. `row` saves on leaving all of `root`, not each control.
   */
  function saving({ root, inputs, alertIn, read, write, send, after, tidy, typed = true, row = false }) {
    let saved = null, sent = null, refused = null, alert = null;
    const dirty = () => read() !== saved;

    function clear() {
      if (refused === null) return;
      refused = null;
      alert.remove();
      for (const input of inputs) {
        input.removeAttribute("aria-describedby");
        input.removeAttribute("aria-invalid");
      }
      window.soladorSettings.settleQuestion();
    }
    function refuse(value, why) {
      clear();
      refused = value;
      alert = document.createElement("p");
      alert.className = "field-problem";
      alert.id = `${inputs[0].id}-problem`;
      alert.setAttribute("role", "alert");
      alert.textContent = why;
      alertIn.append(alert);
      for (const input of inputs) {
        input.setAttribute("aria-describedby", alert.id);
        input.setAttribute("aria-invalid", "true");
      }
    }
    function putBack() {
      write(saved);
      clear();
    }
    /** `putBack` for a button that sets the value itself: a save still on its
     *  way no longer decides what the field holds; the readings after it do. */
    function reset() {
      sent = null;
      putBack();
    }
    /** Saves what is shown, if that is news. */
    function save() {
      tidy?.(saved);
      const value = read();
      if (value === sent?.value || value === refused) return;
      if (value === saved && !sent) { clear(); return; }
      clear();
      const mine = { value };
      sent = mine;
      mine.done = send(value).then(async ({ ok, error }) => {
        while (held) await new Promise((go) => waiting.push(go));
        // A later change is on its way: its answer is the one that counts.
        if (sent !== mine) return;
        sent = null;
        if (!root.isConnected) return;
        if (ok) {
          saved = value;
          after();
        } else if (read() === value) refuse(value, error);
      });
    }

    if (row) {
      root.addEventListener("focusout", (event) => {
        // Another app coming to the front is not leaving the row.
        if (!root.contains(event.relatedTarget) && document.hasFocus()) save();
      });
    } else root.addEventListener("change", save);
    if (typed) {
      root.addEventListener("input", clear);
      root.addEventListener("keydown", (event) => {
        if (event.isComposing || !inputs.includes(event.target)) return;
        if (event.key === "Enter") save();
        // Undoes the typing. With nothing typed, Escape leaves Settings.
        if (event.key !== "Escape" || !dirty()) return;
        event.preventDefault();
        putBack();
      });
    }
    return {
      root, reset,
      /** What Rust holds now. */
      paint(value) {
        const inUse = sent || refused !== null || (typed && saved !== null && dirty());
        saved = value;
        if (!inUse && read() !== value) write(value);
      },
      /** Saves what is typed and waits for the answer. */
      commit() {
        if (typed && dirty()) save();
        return sent?.done;
      },
      unsaved: () => refused !== null,
    };
  }

  /** Makes `nodes` the children of `parent` after `first`, moving only what is
   *  out of place: a moved node loses focus, and a press on it its click. */
  function arrange(parent, first, nodes) {
    const held = parent.contains(document.activeElement) ? document.activeElement : null;
    const keep = new Set(nodes);
    for (let at = first ? first.nextElementSibling : parent.firstElementChild; at;) {
      const next = at.nextElementSibling;
      if (!keep.has(at)) at.remove();
      at = next;
    }
    let after = first;
    for (const node of nodes) {
      const next = after ? after.nextElementSibling : parent.firstElementChild;
      if (next !== node) after ? after.after(node) : parent.prepend(node);
      after = node;
    }
    if (held?.isConnected && document.activeElement !== held) held.focus({ preventScroll: true });
  }

  /** Text read exactly as typed: names, labels and patterns, never prose, so
   *  macOS does not capitalize, correct or spell-check it (#435). */
  function exact(input) {
    input.autocapitalize = "off";
    input.setAttribute("autocorrect", "off");
    input.spellcheck = false;
    return input;
  }

  window.soladorFields = { saving, arrange, exact };
})();
