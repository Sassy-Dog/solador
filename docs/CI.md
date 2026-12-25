# Change-based CI

`.github/workflows/ci.yml` starts on every PR to `main`, main push, and merge
queue group. A manual dispatch runs the full suite, and so does a call from
`release.yml` (`workflow_call` with `full: true`, which reaches the selector as
`CI_FORCE_FULL=true`, #926): the release's test gate never narrows to the paths
a tag push happens to change. That call skips the unsigned bundle, WebKit
and native window jobs and runs everything else. `scripts/ci_changes.py`
selects jobs and steps from the complete Git diff; it never uses GitHub's
changed-files API or workflow-level path filters.

| Changed area | Selected work |
| --- | --- |
| Documentation only: Markdown anywhere outside `app/` and `site/` except the root `README.md` (`.claude/sassy-dog/*.md` included), `docs/` images and PDFs, `.github/dependabot.yml`, and the dependency-automation workflows | Selection tests and security/dependency guards; no compilation |
| `app/ui/`, `tests/frontend/`, the root `README.md` (`site.spec.js` holds the setup page's coding-agent prompt to it) | Rust view-model parity tests, frontend server tests and Playwright (Chromium) on macOS, including the Rust fixture generator; plus the non-required WebKit job below |
| `agent/` outside `deploy/`, agent build script | Agent Rust on Linux, macOS and Windows, with `crates/subscription`'s tests on Linux; Linux static musl build; build script changes also select helpers |
| `agent/deploy/`, explicit agent signing/feed helpers | Shell lint, deploy/versioning/feed/signing helper suites on Linux/macOS; versioning on Windows |
| `app/src-tauri/`, app build/run/icon helpers | Workspace Rust on macOS/Windows, frontend tests, unsigned universal macOS bundle, the non-required native window job below; helper script changes also select helpers |
| `crates/` | Workspace Rust, frontend, macOS bundle and the native window job; also Linux agent/musl when the crate is in the agent's local dependency graph; `crates/hostsetup/remote/` (shell the crate embeds) also selects helpers |
| Shared inputs, agent signing public keys, any other workflow, selection policy, or an unrecognized path | Full suite |

Mixed changes take the union. Shared inputs include `Cargo.toml`, `Cargo.lock`,
Rust toolchain/configuration, `dev`, `prd`, and scripts not explicitly assigned
to a narrower area. The classifier is the authoritative path list. It follows
local normal, build, dev and target-specific Cargo dependencies transitively,
including inherited workspace dependencies. New or unreadable paths fail toward
more testing, never less.

The dependency-automation workflows are matched by exact name:
`dependabot-auto-merge.yml`, `deps-cadence.yml`, `deps-cadence-impl.yml`,
`deps-cadence-codegen.yml`, `dependabot-*-lockfile.yml` and `lockfile-sync-*.yml`.
No build or test job exercises them, `dependabot.yml` or the plugin's
`.claude/sassy-dog/*.md` config. **Secrets guard** still runs on every change,
so a secret in any workflow and any other tracked `.claude` path are still
refused. Markdown under `app/` and `site/` keeps the rule for its tree, because
that tree serves or renders it.

For PRs the diff starts at the merge base; queue groups compare their base and
head, covering every queued PR together; main pushes compare `before` and
`after`. Deleted paths and both sides of renames count. Missing commits,
incomplete history or an unreadable needed dependency graph select everything.
The selection job fetches full history with a blob filter and writes its choices
to the Actions run summary.

The `frontend` selection output also selects **Frontend e2e (WebKit,
non-required)** (`frontend-webkit` in `ci.yml`, #912): the `@webkit`-tagged
specs under Playwright's WebKit project, on `macos-latest`, with the same Rust
fixture generator. It is a soak: not in `.github/required-checks.yml`, no
required job depends on it, and its failure is a red check that does not block
merge. It does not run for `merge_group`, because it cannot block a merge and
the queue should not wait on it; PRs and main pushes run it. Making it required
waits on the soak. Locally it is `./dev test --webkit` (`docs/TESTING.md`).

The `bundle` selection output also selects **Native window (…, non-required)**
(`native-window` in `ci.yml`, #972), on `macos-latest` and `windows-latest`. It
runs the window harness (`scripts/window-state-smoke.py`, described in
`app/README.md`) in the runner's own desktop session: saved bounds, full screen,
and Autosize. On macOS `scripts/window-smoke-displays.m` first opens two virtual
displays, at 1× and 2×, through a private macOS API, and the harness fails if it
does not find them. The Windows runner has one display, so changing display is
not covered there. Like WebKit it does not block a merge or a release, and does
not run for `merge_group`.

All five existing required check names remain unchanged. An unneeded job skips
through a job condition, which GitHub accepts for required checks. The required
**Secrets guard** uses `always()` and rejects selector failure or missing/invalid
outputs, then runs the selection regression suite and the existing guards.
Thus a broken selector cannot merge through skipped dependent jobs. No branch
rules or merge protections are relaxed. Selected tests retain their existing
commands and required-tool checks; agent-only Mac/Windows runs narrow Cargo to
`-p solador-agent`.

GitHub-managed default CodeQL is separate and remains enabled. Release workflows
are unchanged. Local `./dev test` and `./dev lint` still run their full suites,
including the selector tests (Python 3.11+ and Git, no third-party packages).
Run the selector tests alone with:

```sh
python3 -B -m unittest -v scripts.ci_changes_test
```

## Agent-guide size budget (#638)

`scripts/agent-guide-size-guard.sh` (with its negative control
`agent-guide-size-guard-test.sh`) fails when any chain of tracked
`AGENTS.md`/`CLAUDE.md` files exceeds 32,768 bytes, the org budget and Codex's
default `project_doc_max_bytes`. It runs in the always-running **Secrets guard**
job and in `./dev lint`; a docs-only PR, where the guide grows, therefore cannot
skip it.
