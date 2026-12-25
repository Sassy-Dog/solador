#!/usr/bin/env python3
"""Exercise native geometry across processes; requires an unlocked desktop session.

First build: cargo build --locked -p solador-app --example window_state_smoke
This harness uses the production registration with a blank webview, no credentials.
An argument is the fewest displays it must find: CI passes one, so that a missing
display fails there rather than skipping what needs it.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

root = Path(__file__).resolve().parents[1]
(root / "tmp").mkdir(exist_ok=True)
# Windows ignores APPDATA when asked for the config directory, so the harness's
# own identifier isolates it there, and what an earlier run left is cleared.
state_dir = Path(os.environ["APPDATA"]) / "app.solador.window-state-smoke" if os.name == "nt" else None
if state_dir:
    (state_dir / ".window-state.json").unlink(missing_ok=True)
exe = root / "target" / "debug" / "examples" / ("window_state_smoke.exe" if os.name == "nt" else "window_state_smoke")
with tempfile.TemporaryDirectory(prefix="window-state-", dir=root / "tmp") as directory:
    scratch = Path(directory)
    env = dict(os.environ, HOME=directory, APPDATA=directory, XDG_CONFIG_HOME=directory,
               SOLADOR_WINDOW_SMOKE_DIR=directory)
    def launch(mode, *args):
        subprocess.run([str(exe), mode, *map(str, args)], env=env, check=True, timeout=60)
        return json.loads((scratch / f"{mode}.json").read_text())

    defaults = launch("read")
    assert defaults["visible"], "first launch must be visible"
    expected = launch("write")
    restored = launch("read")
    assert restored == expected, f"window geometry did not survive restart: {expected} -> {restored}"
    assert restored["visible"], "reopened window must be visible"
    launch("minimize")
    assert launch("read") == expected, "minimizing must preserve normal bounds and reopen restored"
    maximized = launch("maximize")
    assert maximized["maximized"], "native window did not maximize"
    assert launch("read")["maximized"], "maximized state must survive restart"
    assert launch("unmaximize") == expected, "unmaximizing after restart must restore normal bounds"
    assert launch("read") == expected, "unmaximized bounds must survive restart"
    # Their asserts are in the example: a panic there writes no result file.
    launch("autosize")
    left = launch("fullscreen")
    assert launch("read") == left, "the bounds after full screen must survive restart"
    if sys.platform == "darwin":
        # Windows saves the full-screen size instead (app/README.md).
        for ending in ("close", "quit"):
            expected = launch("write")
            launch("full", 0, ending)
            assert launch("read") == expected, f"{ending} in full screen must keep the bounds from before it"
    monitors = json.loads((scratch / "monitors.json").read_text())
    wanted = int(sys.argv[1]) if len(sys.argv) > 1 else 1
    assert len(monitors) >= wanted, f"expected {wanted} displays: {monitors}"
    scales = {monitor["scaleFactor"] for monitor in monitors}
    assert wanted < 2 or len(scales) > 1, f"expected displays at two scales: {monitors}"
    if len(monitors) > 1:
        launch("displays")
        print(f"PASS: autosize stays on and refits across {len(monitors)} displays")
    else:
        print("SKIP: autosize across displays needs a second one")
    launch("write")
    print("PASS: autosize fits a real window, stays on through its own resizes and a width change, "
          "stops at a height change or maximize, turns on over a maximized window, waits out full screen, "
          "and keeps the window on screen")
    state = list((state_dir or scratch).rglob(".window-state.json"))
    assert len(state) == 1, f"expected one isolated persistence file: {state}"
    saved = json.loads(state[0].read_text())
    saved["main"].update(x=1000000, y=1000000, visible=False, maximized=False)
    state[0].write_text(json.dumps(saved))
    recovered = launch("read")
    assert recovered["visible"], "saved hidden state must not hide the next launch"
    assert recovered["x"] != 1000000 and recovered["y"] != 1000000, "disconnected monitor placement must be ignored"
    state[0].write_text("{ invalid JSON")
    fallback = launch("read")
    assert fallback["visible"]
    assert (fallback["width"], fallback["height"]) == (defaults["width"], defaults["height"]), "corrupt state must restore configured size"
    for index, monitor in enumerate(monitors):
        expected = launch("write", index, "quit")
        for restart in range(3):
            restored = launch("read")
            assert restored == expected, f"monitor {index} ({monitor}), restart {restart}: {expected} -> {restored}"
        maximized = launch("maximize")
        assert launch("read") == maximized, f"maximized bounds must reopen on monitor {index}"
        assert launch("unmaximize") == expected, f"normal bounds must survive maximized restart on monitor {index}"
    print(f"PASS: three restarts on each of {len(monitors)} connected displays preserve bounds and scale")
    print("PASS: real native size/position and maximize survive restart; minimize preserves bounds; off-screen/hidden and corrupt state recover visibly")
