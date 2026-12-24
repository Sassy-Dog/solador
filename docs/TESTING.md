# Solador testing and dev commands

> Moved verbatim from `AGENTS.md` (#638), which is held under the org's 32 KiB guidance budget. Edit it here; `AGENTS.md` points at this file.

## Quick Commands (detail)

### Quick Commands
- `./dev` — Build and run (debug)
- `./dev run --release` — Run release build
- `./dev build` — Compile the cockpit binary (plain cargo, no bundle).
  `./dev build --bundle` and `./dev build --release` (= `./prd`) go through
  `cargo tauri build` and produce `Solador.app`; see `docs/RELEASING.md`
- `./dev agent` — Cross-compile the metrics agent's four published targets
  (#390). `--targets "<triples>"` narrows it, `--sign` minisigns each artifact;
  see `docs/RELEASING.md`
- `./dev test` — Root Rust workspace (`cargo test --locked --workspace` —
  `crates/*`, `app/src-tauri`), `agent/deploy/lib_test.sh`, the versioning
  suite (`scripts/versioning-test.sh`, #405 — the CalVer derivation, the
  mint and its output contract, the build number, and #404's release-tag
  assertion, plus the agent's derivation, mint, `--agent` assertion and
  `publish --agent` (#490), against temporary bare origins), the agent feed's
  publish-time guards (`scripts/agent-feed-guard-test.sh`, #491 — the freeze and
  latest guards against a stub `gh`), the agent train's feed step
  (`scripts/agent-feed-dispatch-test.sh`, #757 — the dispatch, the run's
  identification, the wait for it to be readable (#766) and the watch's outcomes against a stub `gh`), the local run/signing helper
  suite (`scripts/run-test.sh`), the signing-identity refusal test
  (`scripts/signing-identity-test.sh`, #474), the `.dmg` layout test
  (`scripts/dmg-layout-test.sh`, #539 — real images from a dummy bundle: the
  `Applications` symlink must be present and point at `/Applications`; and,
  #586, only `hdiutil attach`'s transient EAGAIN is retried; #629, a failed
  attempt's device is swept, unless it appears more than 2 s after the last
  failure; #708, the device an attach reports is the one `hdiutil info` lists,
  whichever order `hdiutil attach` names its entities in), the
  notarization outcome test (`scripts/notarize-outcome-test.sh`, #551 — a stub
  `xcrun`: a timed-out wait is "still in progress", never "rejected"), the cockpit release train's failure hint
  (`scripts/release-failure-hint-test.sh`, #756 — every branch of
  `scripts/release-failure-hint.sh` against a stub `gh` that checks the exact
  query and `--jq` filter, and compares the query (escapes included) and the
  `-f` tail of the step's inline fallback in `publish-feed.yml` with the script's; the
  fallback's branch condition and the env wiring are not covered), the e2e server's bind test
  (`tests/frontend/csp_server_test.py`), plus the `tests/frontend` Playwright
  e2e suite (Chromium; see the WebKit section below for `--webkit`)
- `./dev test --webkit` (macOS only) — the same, then the WebKit Playwright
  project (#912): installs WebKit (`npx playwright install webkit`, into
  Playwright's user cache; no `sudo`, no `--with-deps`) and runs only the
  `@webkit` specs. Plain `./dev test` never installs or runs WebKit
- `./dev lint` — `cargo fmt --check` + `cargo clippy`, plus `bash -n` and
  `shellcheck -S warning` over every shell source this repo ships
  (`agent/deploy/*.sh`, `scripts/*.sh`, `crates/hostsetup/remote/*.sh`, `dev`, `prd`), `scripts/shellcheck-pin-guard.sh`
  (#548: fails on any local ShellCheck other than `SHELLCHECK_VERSION`, naming both
  and how to install the pinned one; CI downloads that release and verifies
  `SHELLCHECK_SHA256_LINUX_X86_64` rather than using the runner image's) with its
  negative control `scripts/shellcheck-pin-guard-test.sh` (stub binaries), the secrets guard and
  its mutation corpus (`scripts/secrets-guard.sh`, `scripts/secrets-guard-test.sh`),
  `scripts/agent-deps-guard.sh`'s `cargo tree` assertion that `agent/`
  does not resolve `crates/updatefeed`, `crates/agentrelease`, `crates/hostsetup`, `crates/actionsbilling` or `crates/copilotusage`, and `scripts/tauri-cli-pin-guard.sh`
  (#485: `TAURI_CLI_VERSION` and `Cargo.lock`'s `tauri` must share major.minor,
  text-only) with its negative control `scripts/tauri-cli-pin-guard-test.sh`, and
  `scripts/claude-dir-guard.sh` (nothing named `.claude` is tracked except
  `.claude/sassy-dog/<name>.md`) with its negative control
  `scripts/claude-dir-guard-test.sh`, and `scripts/agent-guide-size-guard.sh`
  (#638: every chain of tracked `AGENTS.md`/`CLAUDE.md` files is at most
  32,768 bytes) with its negative control `scripts/agent-guide-size-guard-test.sh`
  — the scripts CI's `secrets-guard` job runs; mirrors CI
- `./dev format` — `cargo fmt`
- `./dev clean` — `cargo clean` (all of `target/`) plus the pre-Tauri `build/`
  and Playwright's `test-results/`. Cargo never prunes superseded dependency
  versions' artifacts, so `target/` only grows; `./dev clean --over-budget`
  cleans only above `TARGET_BUDGET_GB` (`scripts/config.sh`, 15), so the latest
  build survives and the accumulation does not. Both are run by hand: tidy-repo
  leaves `target/` and every other cache alone (`.claude/sassy-dog/tidy-repo.md`)
- `./dev publish` — mint the CalVer tag and push it, and nothing else (#926):
  no tests, no build, no credential. **Pushes a real tag**; release.yml then runs
  the full suite and signs. `./dev publish --agent` mints and pushes the agent's
  own `agent-vYYYY.M.N` tag the same way (#490), a **real tag** too.
  `--skip-tests`, `--skip-sentry` and `--skip-mint` are refused. The signed,
  notarized, stapled `.dmg` with no tag is `./dev build --release --notarize`
  (#306)

> `./dev lint` is the local mirror of CI's Rust lint gates, which live inside the
> `rust-workspace` and `agent-tests` jobs. `./scripts/install-hooks.sh`
> (one-time) wires it to a pre-push hook so lint failures never reach CI.
>
> `agent/` is a workspace member, so `./dev test` and `./dev lint` cover it.
> Its CI job (`agent-tests`) runs on Linux and is scoped `-p solador-agent`,
> plus the tests of `-p solador-subscription`, which the Linux agent carries:
> a bare `cargo build` there would resolve the whole workspace, including
> `app/src-tauri`, which needs webkit2gtk libraries the runner does not have.

## Testing

```bash
./dev test
```

Runs `cargo test --locked --workspace` (`crates/*`, `app/src-tauri`),
`agent/deploy/lib_test.sh`, `scripts/versioning-test.sh` (the versioning
scripts — #405 — against temporary bare origins: `get-version-info.sh`'s
derivation and §4 mint with the `action ∈ {create, reuse}` and
reuse-pushes-nothing contract, `get-build-number.sh`, and the release
workflows' tag assertion from #404, and since #490 the agent's derivation, mint, `--agent` assertion and `publish --agent` (`gh` stubbed through `PATH`); ~400 cases, run under bash 5, macOS
`/bin/bash` 3.2 and Git Bash in CI), `scripts/agent-feed-guard-test.sh` (#491:
the agent feed's freeze guard — only the newest published `agent-v*` release may
publish a feed, read from the paginated release list — and latest guard, against
a `gh` stub that serves one page unless asked to paginate; bash 5 and macOS
`/bin/bash` 3.2 in CI), `scripts/agent-feed-dispatch-test.sh` (#757:
`release-agent.yml`'s `feed` step, `scripts/agent-feed-dispatch.sh`, against a
`gh` stub that answers only the exact calls the script makes — the run's id from
the printed URL or the one-match fallback, the run read before it is watched (#766), and the job green only when the run's
conclusion is read as `success`; bash 5 and macOS `/bin/bash` 3.2 in CI), `scripts/run-test.sh` (`./dev run`'s
signing-identity choice: the exact-identity Apple certificate trust gate, and
codesign's own message when signing fails, and
the warned ad-hoc run where no Apple Development certificate is installed —
only an Apple-issued certificate stops the keychain prompts; see app/README.md,
"Signing for ./dev run"),
`scripts/signing-identity-test.sh`
(#474: `log_error` and `log_warning` write to stderr, so a refusal inside a
`$(fn)` caller such as `resolve_signing_identity` is seen, not captured),
`scripts/dmg-layout-test.sh` (#539: the `.dmg` is built from a staging
directory holding the `ditto`-copied app and an `Applications` symlink, and
`build.sh` mounts the finished image read-only and fails unless its root is
exactly those two; the test builds real images from a dummy bundle and proves
the assertion refuses a missing or mis-targeted link. The mount retries only
`hdiutil attach`'s "Resource temporarily unavailable", 5 tries with a 2-8s
backoff, because that transient error ejected a merge-queue group (#586); any
other failure is final at once, and a stub `hdiutil` proves both. **A failed
attempt's device is detached, not left behind (#629):** `hdiutil attach` can report failure after it
attached, and leaked devices were present both times the suite failed with
EAGAIN locally. Leaks are one observed correlate, not established as the
cause: the same EAGAIN was also seen with no fixture device attached, most
plausibly from concurrent `hdiutil attach` activity, so the retry stays. Every
failed attempt detaches whatever now stands on that image path before the next
one (never a device that stood there before the attach: the release image's
path repeats across builds and an earlier one may still be mounted), which is
what makes retrying safe. The last failure waits 2 s and sweeps once more; a
device that appears later than that is not covered. **Every failed attempt
records what it found (#642)**, before the sweep: one `dmg attach:` line on
stderr with the attempt number, how long `hdiutil attach` took, its exit status,
the (device, image) pairs standing on this image path (any that stood there
before the attach marked `pre-existing`), whether the mountpoint is mounted,
and the *count* of images attached in total (never another image's path), and the
first line of that attempt's error. Two more such lines end a give-up: one
after the final 2 s settle but *before* the last sweep (the sweep detaches
silently, so this is the only trace of a device that appeared during the
pause) and one after it, reading what remains. It exists to answer what macOS 27.0.1's
EAGAIN means: whether `hdiutil attach` reports it for an attach that succeeded,
and whether a device appears after the last failure. The lines are read-only
(they never detach), a read that fails prints `unknown` in its fields and
changes no outcome, and a first-try success prints none; search a log for
`dmg attach:`. The success test and the retry set are unchanged, so nothing
here is a fix. A re-run of the SAME
version names it (it is kept, never detached) on its next attach, successful or
not; once the CalVer moves the image path (`<product>-<version>.dmg`) changes
and nothing revisits the old one, so `hdiutil info` is how to see it. Detach is by the whole-disk device node
(`attach_dmg_readonly` leaves it in `ATTACHED_DEV`; a mount point names nothing
once the unmount succeeds and the eject does not). **`ATTACHED_DEV` is the
device `hdiutil info` lists, not the first entity of the attach (#708):** an APFS
image attaches as the whole disk plus a synthesized container disk, and
`hdiutil attach -plist` lists their entities in either order (about half the
attaches under load put the synthesized disk first). The first entity named a
number that no (device, image) pair ever matched, so a detach of it was a silent
no-op and the real device stayed attached, which failed the suite's keep-device
and reaper cases and its final "nothing still attached" check on roughly one run in a few
under load, passing on a retry. `dmg_attach_device` now takes the first entity that `hdiutil info`
lists for the image (the listing can lag the attach by a moment under load, so
a miss is re-read, up to 5 reads 1 s apart), and an attach whose entities the
listing never names for that image (or a listing that cannot be read) fails
closed rather than guessing: it records a `dmg attach:` line, sweeps by image,
and logs the attach's entities. An entity the listing gives to another image is
reported as not this build's to detach, with no command and without naming that
image (a device is the (device, image) pair, never its number); any other entity
gets a check-first command, `if 'hdiutil info' lists <dev> for <dmg>: hdiutil
detach -force <dev>`, and with an unreadable listing every entity does. Logged,
never run. The suite proves both orders, the lag
(the right device after n+1 reads, the read limit spent when never listed), an
entity listed only under another image, and an unreadable listing against a fake
`hdiutil`. Detach is retried with a backoff,
`-force` only on the last try, then checked against `hdiutil info -plist` (read
with `plutil`). A device is the pair (device, image path), never its number:
macOS hands a freed `/dev/diskN` to the next image at once, so the pair is
re-checked before every detach and none is sent, `-force` included, once it
no longer matches. A listing with no images (a CI runner's usual) is empty; one
that cannot be read is a failure, never "nothing attached". A device that will
not go fails `assert_dmg_layout`, naming it and `hdiutil detach -force <dev>`:
the check runs before signing, so a re-run is cheap, and a release machine that
shrugged would accumulate devices. That holds for a detach that fails after a
successful attach and a passing layout check: on GitHub Actions that case only
warns (the runner is thrown away, and failing would cost a full release rebuild
for a correct artifact). A device that cannot be detached during a
failed attempt fails the build everywhere. The
suite's EXIT trap detaches everything under its temp dir before deleting it,
ends by asserting nothing is left, and at start reaps earlier runs' leaks by
one rule (`dmg_is_leaked_fixture`: `$TMPDIR/tmp.*/<fixture>.dmg` with the
backing file gone — a live run's images, `~/Downloads` installers and the
simulator runtime images never match). **What `hdiutil create` leaves on a
fixture the suite has just written is cleared before anything attaches it
(#683):** under load the create can leave a device standing on the new image,
which the next attach would keep as `pre-existing` and then give up behind.
Every fixture the suite creates with its own `hdiutil create` goes through
`make_image`, which detaches every device on that exact path (no keep list: the
file is new, in the run's own temp dir, and nothing has attached it yet) and
prints one `cleared <device>: attached on <image> right after hdiutil create
wrote it` line per device, the `--probe-die` child's included; a listing it
cannot read, or a device that will not detach, fails the run instead. The
suite's two `make_dmg` cases build their images through `make_dmg`'s own
create, the one the release path runs. **`make_dmg` clears its own create's
leftover too (#690), but not with an empty keep list:** the release image's
path repeats across builds and an operator's Finder mount of the previous build
stands on it. It reads the devices on the path before `rm -f` (an unreadable
listing exits before anything is deleted), and after the create releases only
those not in that snapshot through `release_dmg_image`, logging each by device
and image, on a failed create as well as a successful one (best effort there:
the create's own failure is still what exits). Stub cases cover the unreadable
listing before the create, after it, a leftover that will not detach, and a
failed create that left a device. The main stub case lists `/dev/disk87` from the start and has the fake
create add `/dev/disk88`: exactly `disk88` is detached and `disk87` is
kept. Snapshotting after the create, or an empty keep list, fails it. `diskutil image attach`, the
replacement macOS 27 names, is deliberately not used: it works there but
returns bare `diskN` entries, has no `-noverify` and is unmeasured on the 14.0 floor and the runner,
so one `hdiutil` path serves the runner and the 14.0 floor. macOS only,
skips itself elsewhere), `scripts/notarize-outcome-test.sh` (#551: `notarize_and_staple`
classifies a failed `notarytool submit --wait` by Apple's submission status
from `notarytool info`, never by the exit code — the wait is 60 minutes, and
one that runs out reads "still in progress" and, locally, gives the
`notarytool wait` → staple resume path plus the two caveats that it yields a
`.dmg` only (staple the `.app` too, no updater payload), while with
`GITHUB_ACTIONS=true` it says the runner's artifacts are gone and the remedy is
re-running the release job, never "do NOT resubmit" (both cases are tested; the
suite pins `GITHUB_ACTIONS` itself); a rejection prints Apple's log, a submit with no id says it never
happened, and only Accepted staples; lifted out of `build.sh` and run against a
stub `xcrun`, so nothing is submitted; `NOTARIZE_SOURCE` points it at another
copy of `build.sh` for the negative control), `scripts/release-failure-hint-test.sh`
(#756: the cockpit release train's failure hint, `scripts/release-failure-hint.sh`
— no tag, an unreadable state, a draft, public and latest / not latest /
`isLatest` unreadable, each with the upload succeeding and failing and the
endpoint check failing; a `gh` stub that rejects any other call; the query
(escapes included) and the `-f` tail of the workflow's inline fallback,
compared with the script's, with `PUBLISH_FEED_WORKFLOW` pointing the check at another copy of
`publish-feed.yml` for the negative control; bash 5 and
macOS `/bin/bash` 3.2 in CI), `tests/frontend/csp_server_test.py`,
and the `tests/frontend` Playwright suite. Agent tests run via `cargo test` in
`agent/`.

**Diagnosing the macOS agent's non-loopback self-connect timeout (#814).**
Keep the full test failure, including the executable path, PID, raw TCP
connect time, and firewall listing. A fast TCP connect only shows that the
listen backlog accepted a handshake; it does not show that the TLS server
answered. A listed Allow rule does not rule out a delayed firewall verdict.
Record the test's time window and inspect the Application Firewall log
(`log show --last 10m --info --predicate 'subsystem == "com.apple.ALF.ApplicationFirewall"'`)
for that PID and the times of the flow and verdict. If comparing a second
executable, record its path and signing identifier and CDHash
(`codesign -d --verbose=4 <test-executable>`). Capture this evidence before
editing rules or rerunning: in #814, identical bytes at a second path passed,
and the original path passed later without a settings edit. A passing retry
does not establish a durable remedy.

**The e2e server binds without a name lookup, and the 60s webServer deadline
is not the knob (#401).** `tests/frontend/csp_server.py` serves `app/ui` under
the shipped CSP on a worktree-derived port, and its `LoopbackServer` overrides
`HTTPServer.server_bind` to skip the `socket.getfqdn()` the stdlib performs on
the bind address. On GitHub's hosted macOS runners that reverse lookup of
`127.0.0.1` goes to the VM's NAT resolver, which never answers, and it cost
**35.0s of a 36.6s readiness window** — measured in place and reproduced in
isolation, against 0.06s for the same bind without it. A `getfqdn()` of the
runner's own hostname took 70s on the same resolver, which is the shape of the
two 60s timeouts that opened the issue — consistent with them, not read out of
them, since those runs predate piped server output. The lookup answers in
milliseconds on a laptop, so `csp_server_test.py` **asserts** the bind
resolves no name (every resolver entry point patched to raise, plus a negative
control on the stock server) rather than timing anything; it runs from
`./dev test` and as its own CI step. The server prints a line before the bind
and one after it, each with its elapsed time, so a timeout names the phase it
reached and a creep-back is readable from any green run's `[WebServer]` lines.
Read those before touching the deadline: a larger one with no explanation
converts a loud failure into a slow one.

**A multi-frame cockpit stub is advanced by the test, never by call count
(#407).** `layout.spec.js`'s `stubCockpit(page, [frame1, frame2])` serves
frame 1 to every `invoke` until the test calls the returned `advance()`; only
then does the app's own 1s poll deliver frame 2. The call-counted stub it
replaced handed out frame 2 from the second `invoke` on, so every frame-1
assertion after `gotoApp` was racing the 1000ms cadence against Playwright's
latency, and a loaded merge-group runner lost that race and ejected #406.
The window is intra-test and independent of #401's server-startup one. A
longer timeout on the frame-1 assertion cannot help — once frame 2 has been
served, frame 1 is gone — so do not reach for one; hold the frame instead.

**The dashboard stubs hold a swapped answer, and `swapReport` says why a wait
ended (#722).** `dashboard.spec.js` (`__SET_DASHBOARD__`, `__SET_SOURCE_ROWS__`)
and `status-layout.spec.js` (`window.framesForTest.dashboard_view = …`) change
the answer in place and wait for the app's own 1s `dashboard_view` read to paint
it. Like `stubCockpit`, they keep the new answer until the test swaps again, so
the read cannot miss the frame. By a reading of the code, not a tested
guarantee, `refresh()` can skip a read in these ways, and in these tests each
costs one read, not a run of them: the early return on `pending`, `busy` or
`settingsOpen` (`app/ui/dashboard.js` ~798); the drops after a read completes,
`busy || version !== acknowledgementVersion` (~807, ~833), the shape check
(~808) and the older `layout.revision` check (~810); and the interval's own
gate (~2884: `mode === "overview" || fullTile`, `!settingsOpen`). Three of
these waits (the Detail focus test, the open-chip focus test, the runner
height-reservation test) each failed once or twice locally with no cause found
and never in CI; 36 runs of the three under eight CPU burners and ten workers
did not reproduce it. Every in-place swap in `status-layout.spec.js` runs its
paint wait inside `swapReport` (`tile-full.js`), as do the Detail focus and
open-chip focus tests in `dashboard.spec.js`; the other swaps in that file are
left as they were, because the waits #722 saw fail are the routed ones.
`swapReport` on failure appends how many reads the stub saw begun and answered
since the swap. None begun: a stalled renderer, a `refresh()` skip (~798,
~2884) or a `pending` flag stuck by a read that never answered. Begun but not
answered: a held or slow IPC read. Begun and answered: an app bug or a dropped
read (~807, ~810, ~833). Do not raise the timeout either way. The config keeps a failing
test's trace (`trace: "retain-on-failure"`) in `tests/frontend/test-results/`;
Playwright clears it at the start of the next run, so copy it out first and
read it with `npx playwright show-trace <trace.zip>`. CI keeps no artifact
(`ci.yml` has no upload step), so a CI occurrence leaves only `swapReport`'s
text.

**The WebKit project runs the focus-, scroll- and layout-sensitive specs (#912, #925).**
The shipped macOS app renders in WKWebView, and WebKit differs from Chromium
where this app depends on it: it clears a button's focus on the press (#854:
an armed Delete never fired) and has no scroll anchoring (#858: the cadence
input ended out of view). Both passed the Chromium suite.
`tests/frontend/playwright.config.js` therefore declares two projects:
`chromium` (every spec; `npm test` is `playwright test --project=chromium`) and
`webkit` (only specs whose title carries the `@webkit` tag). A bare
`npx playwright test` runs both. Tag a spec on its declaration line:
`test("...", { tag: "@webkit" }, async ({ page }) => { ... })`. The selection
rule for the focus half: a refresh-focus spec focuses an element, waits for a
`dashboard_view` read from the 1 s interval, then asserts focus. Tagged today
(107 specs in nine files; the two width loops, in `status-layout.spec.js` and
`tile-settings.spec.js`, that file's touch loop and the layout loop in
`minimize.spec.js` count as two each):

- twenty-four tile-page specs (`tile-settings.spec.js`): when a field saves and what
  keeps focus while it does (typing across a reading, leaving by **Done**, the
  list or Escape, a machine's row, a volume tick, a rule's arrows and its armed
  Delete, #854); a reset pressed during a slow save (two); a rule's menu and a label's Remove across a rebuild (two); the ways in and the way back; the preview's and the dashboard's real size; menus as tall
  as text boxes, at a touch screen's text size too (WebKit ignores a `<select>`'s
  vertical padding and least height, so Chromium cannot catch a short menu); and
  how the page and its rule rows line up;
- thirteen refresh-rate specs (`refresh-rates.spec.js`): a rate saved by leaving its
  field, a half-typed one left alone by a reading, a refused one asking first, **Use
  default** during a slow save, and a tile's link focusing the field in view (#858);
  a refusal leaving the click on a button further down, here and on a tile's page,
  and still shown when the press ends elsewhere (five), or was on a menu;
- thirteen search specs (`settings-search.spec.js`): landing on every setting in the
  index (once per sample), the result count in place before typing, an Add source
  result over its open steps in a narrow window, one in **Advanced options**, a
  machine's token and a repo search still
  loading; opening a result, by click and by keyboard; a result pressed while a
  rename is saved; Back to the results in a narrow window; the box staying in view; and a page that
  opens late leaving the caret in the box;
- four Autosize specs (`autosize.spec.js`): the menu's focus, a refit after a
  width change, the height given back once rows are gone for good, and the scroll
  position kept while that is measured;
- six minimize specs (`minimize.spec.js`): the arrow's focus through the answer and
  later readings, a minimized tile's neighbours keeping their height, the space going
  at once with Autosize on and in the Full view, and a search of the whole page for a held-back repo's
  name (two). The page's test double repeats what `minimize.rs` does; the alert
  panel's words and the notification's are covered by Rust tests only;
- refresh-focus specs: the
  six trouble-panel and chip specs, "the View
  menu survives a live repaint", "the default overview uses page scrolling on a
  laptop and keeps all source alerts", and "overview stays anchored through
  status and attention transitions" at 1024px and 1600px;
- one spec that keeps keyboard focus across a held save, not across a read:
  "delayed Detail view saves preserve keyboard focus without stealing it after
  navigation" holds the Detail-view save (`__HOLD_SAVE__`), releases it two
  animation frames later (`__RELEASE_SAVE__`) and then asserts focus;
- two specs that restore focus across a repaint forced with `refreshPanels()`
  (in `app.js` it runs every refresher a panel registered, and `dashboard.js`
  registers `refresh(true)`), not across the 1 s read, which leaves a Full
  view's panel in place: "Full runners share Detail tables and the saved
  view choice" and "runner group Full view preserves the filter, tracks
  membership, and clears it". Both are tagged and green on repeats;
- the Settings gear spec that repaints in a Full view on the 1 s read (#866);
- one layout spec (#925): "a long reason is truncated on one line without
  growing the row or the card" asserts that a `—` row carrying a long reason
  stays within 1px of a plain sibling's height, that the reason's `scrollWidth`
  exceeds its `clientWidth`, and that the card has no sideways overflow. The
  reason's visibility and ellipsis styling are asserted only in the untagged,
  Chromium-only spec for the Claude Code row;
- two settings-layout specs: a wrapped crash-reporting status shown whole, and the
  gap between a host's token row and its Save;
- twenty-two settings-list specs: the list staying and marking the open source;
  staying on screen while the page scrolls; the marked entry brought into sight
  from a tile's link and after adding a host; keyboard focus staying on it; the list
  and the page taking turns in a narrow window, and the unsaved question asked
  from the list there; a long list scrolling by itself; a long name cut on one
  line; a page starting at its top, a source's steps in a short window too (two); returning to the page already open in a
  narrow window, typed text and scroll position kept (two); focus landing on a
  page opened from All sources, or on a source's steps' first control, and going
  back to the field after Keep editing (two); and five for Escape (leaving at the same
  scroll position, asking first, clearing the repo search, and not closing the
  Full view underneath, pressed or held);
- three source-page specs (`source-page.spec.js`): fields locked during a save
  and focus back on Save after it; Cancel on the turn-off question; and the repo
  search keeping its focus and text while the page redraws;
- the three #957 press specs: a press held across the 1 s repaint (dragged off,
  and released on the button), a Space press whose focus moves away, and a
  release that is never reported;
- the two #888 edit-strip guard specs (a stationary second mouse click after an
  arrow move is ignored while a keyboard press is not, and a failed move arms nothing; real
  mouse coordinates, so they depend on pointer and hover behaviour per engine).

No "#866 gear-focus spec" exists: no gear spec asserts focus (none calls
`toBeFocused`, and no spec cites #866 by number), so the Full-view repaint spec
stands in for it.

Refresh-focus specs that are not tagged, each with its reason (assertions
unchanged, `app/ui` untouched):

- "Detail uses compact aligned table rows and preserves focus through live
  readings": clicks the Detail toggle, then asserts `toBeFocused()`; WebKit does
  not focus a clicked button.
- "hidden library previews the saved scope and restores the original slot":
  fails under WebKit at its click-then-`toBeFocused()` step
  (`expect(locator).toBeFocused() failed`), before the read it also covers.
- "overview stays anchored through status and attention transitions" at 375px
  (`status-layout.spec.js`, the `bounds(...)` `toEqual(before)` after a failed
  refresh, line 94, `expect(received).toEqual(expected)`): a geometry difference
  under WebKit at the narrow width, found on all three repeats, before the
  focus assertions at lines 100-106. Not investigated further; it may be a
  WKWebView layout difference worth a look. The 1024px and 1600px variants are
  tagged and green (the tag is `width === 375 ? [] : "@webkit"`).

To run it locally on a Mac:

```bash
./dev test --webkit                                  # everything, then WebKit
cd tests/frontend && npx playwright install webkit && npm run test:webkit
cd tests/frontend && npx playwright test --project=webkit    # fixtures already generated
```

It covers WebKit's DOM behaviour, not WKWebView's native shell: the Tauri IPC
boundary stays unautomated (#123). A Windows WebView2 project is not needed,
because WebView2 is Chromium. CI runs it as the separate, non-required job
`Frontend e2e (WebKit, non-required)` (see `docs/CI.md`). A mutation check
(2026-12-04): refusing nothing in the `mousedown` handler of `dashboard.js`
fails the four #854 specs under WebKit, and commenting out the
`keepCadenceInView()` call (`focusSetting` does its work today) fails the #858 input-in-view spec under WebKit.
Under Chromium the same `mousedown` change still passes the two real-press
specs (Chromium does not clear the focus) and fails only the hand-replayed two,
and the `keepCadenceInView()` change fails the in-view spec only because that
spec turns Chromium's scroll anchoring off. Running the whole suite under WebKit
(not just `@webkit`) is not green today, for reasons unrelated to #854/#858.
Most are focus: WebKit does not focus a button on click, so specs that click
then assert `toBeFocused()` fail, as do specs that depend on a click's focus.
Not all are: the 375px "overview stays anchored" variant fails at a geometry
check (above), and the whole-file runs recorded in the CSP note below also
failed on text-input assertions. Those specs are Chromium-only, not tagged.

**The CSP after-checks and WebKit's wording (#912).**
`settings.spec.js` and `dashboard.spec.js` fail a spec on any console error
matching `content security policy|refused to (apply|load)`. WebKit words a
violation differently from Chromium ("Refused to apply a stylesheet because
its hash, its nonce, or 'unsafe-inline' does not appear in the style-src
directive...", "Refused to load <url> because it does not appear in the
style-src directive..."), and the pattern matches both. Reviewers reported that
message on specs whose bodies passed; the cause is not established. What was
shown (2026-12-04): with this harness (`csp_server.py` sending exactly
`app.security.csp` from `tauri.conf.json`, which it reads rather than copies)
the report did not reproduce. The full `settings.spec.js` (189 specs) and
`dashboard.spec.js` (253) under Playwright's WebKit 27.2 emitted no CSP
message, and the five `dashboard.spec.js` and one `settings.spec.js` specs that
failed there failed on focus and text-input assertions, none on CSP. A positive
control (an injected `<style>` and a cross-origin stylesheet link under the
same server) logs both "Refused to ..." lines in WebKit and the Chromium
equivalents, so the after-check can fire. What was not shown: the reviewers'
configs were not seen, and the shipped WKWebView was not exercised (Playwright's
WebKit is not WKWebView). `app/ui/app.js` adopts a constructable stylesheet at
runtime, and its exemption from `style-src` is asserted only in a comment there;
it ran under Playwright's WebKit without a refusal. The after-checks are
unchanged and filter nothing: a real violation still fails, in either engine.
If the message comes back, capture the exact console text, the spec that
printed it, and the Playwright config and server used (a copied config, which
server, which headers) before changing anything.

**CI runs the e2e suite on one worker per logical CPU (#763).**
`playwright.config.js` sets `workers: "100%"` when `CI` is set and leaves it
unset otherwise, so local runs keep Playwright's default of half the logical
CPUs. The default gave one worker on the hosted arm64 macOS runner, so 535
tests ran serially in 11.5 min on the job that is the CI critical path. There
are no retries and no raised timeouts. The first failure under more workers was
a race against paint inside one test: `boundingBox()` does not wait, so a
test must await every element it measures itself, not just its parent, before
reading its box. Two more classes followed (#793). First, the element is
awaited and then replaced before the read: the dashboard and cockpit re-render
on a 1 s tick, and a read can land on a node the tick just detached. A
detached node reads `""` for `getComputedStyle`, 0 for geometry
(`scrollWidth`, `clientWidth`, a box) and `null` from `boundingBox()`, so a
one-shot read can go false-green as well as red. Never measure in a step
separate from the wait: use a retrying assertion (`toHaveCSS`, or
`expect.poll` around an `evaluate` that re-resolves the locator), and read
boxes that are compared with each other in ONE `evaluate` (`boxes()` in
`tile-full.js`) so they share one DOM. Second, a gate armed in one step with
its baseline read in another: a tick landing between them is counted in the
baseline and then held, and the overview's `refresh()` skips every later tick
while that read is pending, so the count can never rise. Arm the gate
(`__hold`) and read the baseline in the same `evaluate`; a longer poll timeout
only fails later. A fourth class is a baseline read before
`app/ui/layout-stability.js` has written its floor: it sets a panel's
`min-height` on the animation frame after a ResizeObserver delivery, so a test
that opens or repaints a panel and measures at once records a height nothing
holds yet, and the next 1 s read can paint an emptier frame below it (main's CI
run 46453715073: the hidden preview's inspector, 587 → 489px). Every `before`
in `status-layout.spec.js` is read after `layoutSettled` (two frames, exported
from `tile-full.js`) or an `expect.poll` on the floor itself. Delaying `requestAnimationFrame` by 1.5 s in
an init script reproduces it every time; 250 ms did not in six runs, because the
next read can be up to a second away. The AI Usage
stale-plan height spec (`ai-sources.spec.js`, #943) failed the same way in the
merge queue (737.8 → 723.3px; the 1.5 s delay reproduced those exact numbers
10 of 10) and now reads both of its boxes after `layoutSettled`, each in one
`boxes()` call. `status-layout.spec.js`'s `bounds()`, and its reads of
the attention chips, the row count strips and a row's name, query and measure in
ONE `evaluate` too: `locator.evaluate` and `locator.evaluateAll` query in one
round trip and measure in another, and `render()` rebuilds the attention chips
and every tile's `.db-item`s on each tick (`replaceChildren()` in
`dashboard.js`), so a tick between the two read the overview baseline as 0×0
boxes at 0,0 in the merge queue. Shrinking the 1 s tick
to 5 ms in an init script reproduces it (8 of 12 failed with the locator read,
12 of 12 passed with one `evaluate`). The repaint waits only while a button is
pressed (#957), so this still applies to every read; AI Usage's long-reason spec
failed this way on WebKit (`scrollWidth > clientWidth` false) and now measures
in one `evaluate` on its card. The one-shot reads of this kind in
`dashboard.spec.js`, and one in `minimize.spec.js`, now measure in one
`evaluate` on an element the repaint keeps (the tile, or the attention chips'
row), or use `toHaveCSS` (#978). They were found by repainting on purpose
between the two round trips and throwing on any measurement of a detached
element, which needs no load or luck and also catches the reads that pass on
zeros (`0 <= 0`).
Reads left as they were: two in `dashboard.spec.js` that find and then measure
inside `expect.poll`, because a detached element fails the check and the poll
tries again; `.db-tile-content` in
`status-layout.spec.js` is never replaced by a render, and the Settings specs
run while `settingsOpen` stops the overview and panel polls. The one poll
left running there is the About page's 1.5 s `update_status` (`settings.js`).
It rebuilds the tab whenever its answer differs from the `about.updates` it
last painted (the payload's, until an answer differs), so a test that hands
the stub its own `updates` gets one repaint at a moment it does not choose,
and another after it swaps `window.__UPDATES__`; the two About tests that
compare geometry across one read through `boxes()`. The
per-panel specs (`azure`, `github`, `usage`, `openclaw`, `actions-billing`, and
every `ai-sources` read other than the stale-plan height one) still
`boundingBox()` a panel after awaiting it; a panel
re-renders every 10 s (OpenClaw 2 s, any panel 1 s while loading, and Repos'
`#reposBody` whenever the payload's `panelColumns` or `repoCards` for it
change, `app.js` into `github.js`), so the window is narrower but real, and
they are not audited or fixed here. Fix a failure that appears only under
several workers at its cause, not with a retry or a longer timeout.
Watch the three #722 waits named above first (the Detail focus, open-chip focus
and runner height-reservation tests). `csp_server.py`
holds no request state, so parallel workers share one server.

**Per-panel specs enter a tile's Full view (#645); `?view=details` is gone (#647).**
`actions-billing`, `azure`, `containers`, `crons`, `github`, `openclaw`, `services` and `usage` use
`tests/frontend/tile-full.js`: it stubs the IPC, boots the overview with one
`all`-scoped tile per source, and opens the panel through the tile's View button
then **Full view** (`tileFull`), the one way in; there is no URL or hook that
skips the menu. `status-layout` keeps its own multi-frame stub but builds its
Full-view tiles with the same `dashboardWithTiles` and enters them with the same
`openTileFull`; its clipping test walks all eleven sources' Full views. The specs
that walk every source share `SOURCE_READS` from the same file, and
`overview-standalone.spec.js` fails if that list, `PANEL_READS` or
`PANEL_SECTIONS` stops matching the sources Rust declares. A tile's
Full view is headed by the tile's own name (#640), not the payload's `title`,
so a heading assertion needs a payload title that differs from the tile's name:
several fixtures' titles equal it, and an assertion that cannot tell the two
apart pins neither. The view shows only its own panel, so a spec about two
panels (`github.spec.js`) leaves and enters each tile, and a spec measuring a
panel first asserts it is visible: a panel the Full view hides has no box, and
a width or overflow check on it passes for any content. Each of the seven
tile-full.js specs asserts its renderer sends `{tile: <id>}`;
`{ __frames: [a, b] }` plus `advance(page, command)` holds a multi-frame panel
answer the way `stubCockpit` does. `layout.spec.js`, `settings.spec.js` and
`screenshots.spec.js` enter a tile's Full view the same way (`overview.png` and
the ten `panel-*.png` are the only shots).

**The overview and a tile's Full view are tested with a bare `cockpit`
(#646, #647).** Solador's Full view is gone, so `overview-standalone.spec.js` no
longer has anything to take away but the `cockpit` answer itself: its stub gives
the overview and Settings only what `dashboard_view` carries. `#fullView`, the
host of every panel, stays (`app/README.md`, "The overview and a tile's Full
view stand on one page"). What it asserts, each clause one test: Settings opens and
closes over the overview, and over Machines, GitHub Runners and Sentry Crons Full
views, which Escape then leaves for the overview with focus on the tile's View
button (Escape from the overview is not tested); the Settings button and the
gaps come from `dashboard_view` (`labels.settings`, each tile's `rowGapPx`,
`spacing`); a `cockpit` rejection leaves the overview up with
`labels.cockpitFailed`, and the line clears when `cockpit` answers again; a
Machines tile's Full view whose `cockpit` read failed shows that same sentence
rather than a loading line, and shows its cards once a read succeeds (#667); a Machines tile removed while its Full
view is open shows the tile-gone message and never that line, even when a
`dashboard_view` that still has the tile is in flight, and a `cockpit` read that
keeps failing asks whether the tile is gone once; a rejected `dashboard_view`
shows the `cockpit` payload's `overviewLoadFailed`, taking it the moment it
arrives if the notice is already up with the transport's text; opening a
tile's Full view reads its own source's command and no other, `cockpit`
included (Machines reads `cockpit` with its `tile`), over the reads made on
opening and the next 1s polls, not the slower panel timers; and `cockpit`'s
width falls back to the window's when `#cockpit` measures zero. A `{ __throw }`
answer to `cockpit` is how a spec makes it fail; `stubTileIpc`'s `dashboardKeys`
sets top-level `dashboard_view` keys the fixture does not.
`dashboard.spec.js`'s own stub holds one tile read (`__HOLD_TILE__`), sets
`window.__TILE_PARKED__` once the call is parked (wait on it before Escape or
`__RELEASE_TILE__()`, or fail it with `__FAIL_TILE__()`, #656), refuses a
tile's read with `__REJECT_TILE__`, and parks every tile read of one command
with `__HOLD_ALL_TILE__` (resolvers in `__RELEASE_ALL__`) so a poll cannot land
first.
