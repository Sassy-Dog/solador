#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$( cd "$( dirname "${BASH_SOURCE[0]}" )" && pwd )"
source "$SCRIPT_DIR/lib.sh"
source "$SCRIPT_DIR/config.sh"

# `--webkit` (macOS) adds the WebKit Playwright project after the Chromium suite
# (#912). Off by default: ordinary `./dev test` stays Chromium-only and
# downloads no WebKit.
RUN_WEBKIT=0
for arg in "$@"; do
    case "$arg" in
        --webkit) RUN_WEBKIT=1 ;;
        *) log_error "Unknown option: $arg (supported: --webkit)"; exit 2 ;;
    esac
done
if [[ "$RUN_WEBKIT" == "1" && "$(uname -s)" != "Darwin" ]]; then
    log_error "--webkit is macOS-only: the shipped app renders in WKWebView (#912)"
    exit 2
fi

log_info "Running tests for $APP_NAME"

# Selection is cheap to test locally; local validation itself stays unconditional.
log_info "Running CI selection regression tests (Python 3.11+)…"
python3 -B -m unittest -v scripts.ci_changes_test

# --- Rust workspace (crates/*, app/src-tauri, agent). One workspace, so
# --workspace covers the agent too.
# Skip-with-a-warning when the toolchain is absent, matching how the frontend
# suite below handles a missing npm. This script is a convenience aggregator;
# CI gates each stack in its own job (rust-workspace, agent-tests), so a
# machine without Rust should get a loud skip, not a red run — the rule dates
# to PR #126, where hard-failing here turned a runner red over a toolchain it
# was never meant to have.
if command_exists cargo; then
    log_info "Running Rust workspace tests (crates/*, app/src-tauri)…"
    if cargo test --locked --workspace; then
        log_success "Rust workspace tests passed"
    else
        log_error "Rust workspace tests failed"
        exit 1
    fi
else
    log_warning "cargo not found — skipping Rust workspace tests (crates/*, app/src-tauri)"
fi

# --- agent/deploy helper tests. Mirrors CI's agent-tests job (#269). Needs
# nothing but bash: cargo, curl and sleep are stubbed, and the two cases that
# use the real cargo report themselves as skipped when it is absent. Since
# #392 the signature-rejection cases need the real minisign the same way, and
# skip — loudly, in the summary — without it; CI requires it.
if ! command_exists minisign; then
    log_warning "minisign not found — the install.sh signature cases will report SKIP (brew install minisign)"
fi
if ! command_exists jq; then
    log_warning "jq not found — the agent feed guard suite will SKIP (brew install jq); CI requires it"
fi
#
# On a Mac the suite runs under stock /bin/bash 3.2 — the interpreter the
# installer and its launcher actually execute under there — rather than
# whatever newer bash Homebrew put first on PATH; CI's macOS job does the same.
DEPLOY_TEST_SHELL="bash"
if [[ "$(uname -s)" == "Darwin" && -x /bin/bash ]]; then
    DEPLOY_TEST_SHELL="/bin/bash"
fi
log_info "Running agent deploy helper tests (agent/deploy/lib_test.sh, under $DEPLOY_TEST_SHELL)…"
if "$DEPLOY_TEST_SHELL" agent/deploy/lib_test.sh; then
    log_success "Agent deploy helper tests passed"
else
    log_error "Agent deploy helper tests failed"
    exit 1
fi

# --- The versioning scripts (#405): the CalVer derivation, the §4 mint and
# its output contract, the build number, and the release workflows' tag
# assertion (#404), against temporary bare origins: git only, pushes nowhere
# but those scratch origins. Mirrors the step all three CI legs run, under
# the same shell as above for the same reason.
log_info "Running versioning suite (scripts/versioning-test.sh, under $DEPLOY_TEST_SHELL)…"
if "$DEPLOY_TEST_SHELL" scripts/versioning-test.sh; then
    log_success "Versioning suite passed"
else
    log_error "Versioning suite failed"
    exit 1
fi

# --- The agent feed's publish-time guards (#491): the freeze guard (only the
# newest published agent release may publish a feed) and the latest guard (an
# agent release may not hold `releases/latest`), run against a stub `gh`. The
# release workflows cannot be exercised by a PR, so their logic is a script
# with a test. Mirrors the step both CI legs run, under the same shell as above.
log_info "Running agent feed guard tests (scripts/agent-feed-guard-test.sh, under $DEPLOY_TEST_SHELL)…"
if "$DEPLOY_TEST_SHELL" scripts/agent-feed-guard-test.sh; then
    log_success "Agent feed guard tests passed"
else
    log_error "Agent feed guard tests failed"
    exit 1
fi

# --- The agent train's feed step (#757): release-agent.yml's `feed` job runs
# scripts/agent-feed-dispatch.sh, which dispatches publish-agent-feed.yml at the
# tag and is green only when that run's conclusion is read as `success`. Run
# against a stub `gh`, under the same shell as above.
log_info "Running agent feed dispatch tests (scripts/agent-feed-dispatch-test.sh, under $DEPLOY_TEST_SHELL)…"
if "$DEPLOY_TEST_SHELL" scripts/agent-feed-dispatch-test.sh; then
    log_success "Agent feed dispatch tests passed"
else
    log_error "Agent feed dispatch tests failed"
    exit 1
fi

# --- Local macOS run/signing helpers. The suite stubs `security`, so it runs
# on every host while proving code-signing trust is checked against the exact
# SHA-1 identity rather than another same-name renewal.
log_info "Running local run helper tests (scripts/run-test.sh, under $DEPLOY_TEST_SHELL)…"
if "$DEPLOY_TEST_SHELL" scripts/run-test.sh; then
    log_success "Local run helper tests passed"
else
    log_error "Local run helper tests failed"
    exit 1
fi

# --- Signing-identity refusals (#474). `log_error` writes to stderr, so a
# refusal inside `identity="$(resolve_signing_identity)" || exit 1` is seen
# rather than captured; the suite stubs `security` and pins that.
log_info "Running signing-identity refusal tests (scripts/signing-identity-test.sh, under $DEPLOY_TEST_SHELL)…"
if "$DEPLOY_TEST_SHELL" scripts/signing-identity-test.sh; then
    log_success "Signing-identity refusal tests passed"
else
    log_error "Signing-identity refusal tests failed"
    exit 1
fi

# --- .dmg layout (#539): the image must hold the app and an `Applications`
# symlink to /Applications. Builds real images from a dummy bundle; no
# credentials. Skips itself off macOS (hdiutil).
log_info "Running .dmg layout tests (scripts/dmg-layout-test.sh, under $DEPLOY_TEST_SHELL)…"
if "$DEPLOY_TEST_SHELL" scripts/dmg-layout-test.sh; then
    log_success ".dmg layout tests passed"
else
    log_error ".dmg layout tests failed"
    exit 1
fi

# --- Notarization outcomes (#551): a timed-out wait is "still in progress",
# never "rejected". Stub `xcrun`; no credentials, nothing submitted to Apple.
log_info "Running notarization outcome tests (scripts/notarize-outcome-test.sh, under $DEPLOY_TEST_SHELL)…"
if "$DEPLOY_TEST_SHELL" scripts/notarize-outcome-test.sh; then
    log_success "Notarization outcome tests passed"
else
    log_error "Notarization outcome tests failed"
    exit 1
fi

# --- The cockpit release train's failure hint (#753, #756): what a failed
# publish-feed.yml run says about a release that already went public, run
# against a stub `gh`. The workflow only runs on a tag push, so this is the
# only coverage its last step gets before a cut.
log_info "Running release failure hint tests (scripts/release-failure-hint-test.sh, under $DEPLOY_TEST_SHELL)…"
if "$DEPLOY_TEST_SHELL" scripts/release-failure-hint-test.sh; then
    log_success "Release failure hint tests passed"
else
    log_error "Release failure hint tests failed"
    exit 1
fi

# --- Frontend e2e (Playwright), tests/frontend --- the only thing that
# exercises app/ui/ under the app's real CSP; mirrors CI's rust-workspace job.
# Needs BOTH npm and cargo: the suite's `pretest` shells out to
# `cargo run -p solador-app -- --dump` to generate its fixtures, so npm alone
# is not enough. Checking only npm let the original-only runner get as far as
# downloading 94 MB of Chromium before dying on `cargo: command not found`.
if command_exists npm && command_exists cargo; then
    if [[ ! -d "tests/frontend/node_modules" ]]; then
        log_info "Installing frontend test dependencies…"
        (cd tests/frontend && npm ci)
    fi

    # The e2e server's bind must resolve no name (#401): the stdlib's
    # reverse-DNS lookup cost 35s of the readiness window on the hosted macOS
    # runner and is invisible on a laptop, so this is asserted, not timed.
    # Stdlib unittest, no dependencies -- python3 is already what serves the
    # suite. Mirrors CI's "Frontend server bind test" step.
    log_info "Running frontend server bind test (tests/frontend/csp_server_test.py)…"
    if (cd tests/frontend && python3 -m unittest -v csp_server_test); then
        log_success "Frontend server bind test passed"
    else
        log_error "Frontend server bind test failed"
        exit 1
    fi

    log_info "Running frontend e2e tests (tests/frontend)…"
    if (cd tests/frontend && npx playwright install chromium && npm test); then
        log_success "Frontend e2e tests passed"
    else
        log_error "Frontend e2e tests failed"
        exit 1
    fi

    # The focus-, scroll- and layout-sensitive specs tagged @webkit, under WebKit
    # (#912, #925). Reuses the fixtures `npm test`'s pretest just wrote, so it runs
    # the Playwright project directly rather than `npm run test:webkit`.
    if [[ "$RUN_WEBKIT" == "1" ]]; then
        log_info "Running frontend WebKit project (tests/frontend, @webkit specs)…"
        if (cd tests/frontend && npx playwright install webkit && npx playwright test --project=webkit); then
            log_success "Frontend WebKit project passed"
        else
            log_error "Frontend WebKit project failed"
            exit 1
        fi
    fi
else
    log_warning "npm and/or cargo not found — skipping frontend e2e tests (tests/frontend)"
fi

log_success "All tests passed"