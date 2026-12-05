#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$( cd "$( dirname "${BASH_SOURCE[0]}" )" && pwd )"
source "$SCRIPT_DIR/lib.sh"
source "$SCRIPT_DIR/config.sh"

# Publish a release — the repo's §4 mode-2 LOCAL MINT (org Versioning spec
# v1.0; docs/VERSIONING.md). **This mints and pushes a real tag.** There is no
# dry run beyond `get-version-info.sh --tag` run by hand.
#
# Since #926 that is ALL it does, for both trains. `./dev publish` is the
# cockpit's `vYYYY.M.N` tag and `./dev publish --agent` is the agent's
# `agent-vYYYY.M.N`; neither builds, signs, notarizes or runs a test here. The
# tag push starts the workflow that does (release.yml, release-agent.yml), and
# pushing the tag, as the repository admin, is the approval (#749).
#
# Flow: pre-flight guards (clean tree, on `main`, local `main` == `origin/main`)
# → CI-green check on HEAD → mint (probe/reuse/bump ladder, creates + pushes the
# tag) → an epilogue that points at the run the push started. No Doppler, no
# signing keychain, no `SENTRY_DSN`, no `TAURI_SIGNING_*`: nothing here reads
# one, so the dev machine holds no production signing key for a release.
#
# What a green CI check on HEAD does and does not prove: CI selects its jobs by
# changed path (scripts/ci_changes.py), so it proves only the jobs the last
# change selected. The FULL suite runs where the release is built — release.yml's
# first job calls ci.yml with every job forced on, and both signing jobs wait
# for it. That job is also where `./dev test` used to run locally; the local
# run blocked three cuts on one machine's firewall (#814) and shipped nothing.
#
# Accepted trade-off: #402's pre-mint credential gate is gone. A missing or
# broken `prd` credential now fails release.yml AFTER the tag is pushed. The
# recovery is the existing one: re-run that workflow run. The tag is reused and
# nothing is re-minted (docs/VERSIONING.md §4 step 6).
#
# The signed, notarized .dmg on this machine is `./dev build --release
# --notarize` (scripts/build.sh): no tag, no mint, no release. That is also the
# rehearsal for the signed path that `--skip-mint` used to be.
#
# `--agent` (#490, part of #472) mints the AGENT's tag instead, through
# `get-version-info.sh --agent-tag --push`, after one pre-flight of its own (HEAD
# must carry the agent release workflow, whose file a tag push runs as it is at
# the tagged commit).
#
# `--skip-tests`, `--skip-sentry` and `--skip-mint` are refused (#926), each with
# the command that replaces it, because accepting them silently would read as
# having done something.

AGENT=0
REFUSED=""

# Parse arguments
while [[ $# -gt 0 ]]; do
    case $1 in
        --agent)
            AGENT=1
            shift
            ;;
        --skip-tests|--skip-sentry|--skip-mint)
            REFUSED="${REFUSED:-$1}"
            shift
            ;;
        --bump)
            log_error "--bump is gone: versions are CalVer minted from git (docs/VERSIONING.md)."
            exit 1
            ;;
        *)
            log_error "Unknown option: $1"
            exit 1
            ;;
    esac
done

# Refused before anything runs: no git call, no gh call, no tag.
if [[ -n "$REFUSED" ]]; then
    if [[ $AGENT -eq 1 ]]; then
        log_error "--agent mints and pushes the agent's tag and builds nothing, so --skip-tests, --skip-sentry and --skip-mint do not apply to it."
        exit 1
    fi
    case "$REFUSED" in
        --skip-tests)
            log_error "--skip-tests is gone: ./dev publish only mints the tag and runs no tests; the suite is ./dev test, and release.yml runs all of it before anything signs (#926)."
            ;;
        --skip-sentry)
            log_error "--skip-sentry is gone: ./dev publish only mints the tag and reads no SENTRY_DSN; the signed build is ./dev build --release --notarize, and release.yml reads the DSN from the prd environment (#926)."
            ;;
        --skip-mint)
            log_error "--skip-mint is gone: ./dev publish only mints the tag, so there is no build to run without one; the signed, notarized build with no tag is ./dev build --release --notarize (#926)."
            ;;
    esac
    exit 1
fi

if [[ $AGENT -eq 1 ]]; then
    log_info "Publishing the $APP_NAME agent (mints and pushes an agent-v* tag; builds nothing)"
else
    log_info "Publishing $APP_NAME (mints and pushes a v* tag; builds and tests nothing here)"
fi

# --- Pre-flight guards: fail before mutating anything ---------------------

# Ensure clean working tree
ensure_clean_working_tree

# Ensure on main branch
ensure_main_branch

# Verify local main is up to date with origin BEFORE minting — never tag a
# stale local HEAD.
log_info "Checking local main is up to date with origin..."
git fetch origin main
LOCAL_HEAD="$(git rev-parse HEAD)"
REMOTE_HEAD="$(git rev-parse origin/main)"
if [[ "$LOCAL_HEAD" != "$REMOTE_HEAD" ]]; then
    if git merge-base --is-ancestor "$REMOTE_HEAD" "$LOCAL_HEAD"; then
        log_error "Local main is ahead of origin/main (unpushed commits). Push them first."
    else
        log_error "Local main is not up to date with origin/main."
        log_error "Run 'git pull --ff-only' and re-run publish."
    fi
    exit 1
fi

# §4 mode 2: a local mint MUST verify default-branch CI is green before
# tagging. Fail closed — no gh, no verdict, no run found ⇒ no mint.
log_info "Verifying CI is green for $LOCAL_HEAD..."
if ! command_exists gh; then
    log_error "gh CLI is required to verify CI before minting (brew install gh)."
    exit 1
fi
CI_GREEN_COUNT="$(gh run list --workflow CI --commit "$LOCAL_HEAD" \
    --json status,conclusion \
    --jq '[.[] | select(.status == "completed" and .conclusion == "success")] | length')" || {
    log_error "Could not query CI runs for $LOCAL_HEAD (gh error). Refusing to mint blind."
    exit 1
}
if [[ "${CI_GREEN_COUNT:-0}" -lt 1 ]]; then
    log_error "No green 'CI' workflow run found for $LOCAL_HEAD."
    log_error "Wait for CI on main to pass (gh run list --workflow CI --commit $LOCAL_HEAD) and re-run."
    exit 1
fi
log_success "CI is green for HEAD"

# --- The agent's release: mint, push, and stop (#490) ---------------------
#
# The pre-flight above is shared by both trains on purpose: what makes a tag
# safe to push is the same for both. This branch adds the one check the agent's
# tag needs and ends the script; the cockpit's mint follows it.
if [[ $AGENT -eq 1 ]]; then
    # A tag push runs the workflow file AS IT IS AT THE TAGGED COMMIT (measured
    # against this repo's own runs, and why publish-feed.yml's header says a tag
    # cut before a fix never gets it). So a tag minted at a commit with no
    # agent release workflow builds and publishes nothing — and an `agent-v*`
    # number is never reusable (the mint's next number comes from the remote's
    # tags; never delete one). Refuse before burning one. The workflow is
    # release-agent.yml (#491); a commit that predates it gives this command
    # nothing to start.
    if ! git cat-file -e "HEAD:.github/workflows/release-agent.yml" 2>/dev/null; then
        log_error "HEAD has no .github/workflows/release-agent.yml, and a tag push runs the workflow as it is at the tagged commit."
        log_error "An agent-v* tag minted here would build and publish nothing, and its number could never be used again."
        log_error "That workflow arrived with #472's workflows (#491): mint from a commit that has it (current main does). Nothing was tagged."
        exit 1
    fi

    log_info "Minting the agent release tag (get-version-info.sh --agent-tag)..."
    MINT_OUTPUT="$("$SCRIPT_DIR/get-version-info.sh" --agent-tag --push)"
    VERSION="$(printf '%s\n' "$MINT_OUTPUT" | sed -n 's/^version=//p')"
    TAG="$(printf '%s\n' "$MINT_OUTPUT" | sed -n 's/^tag=//p')"
    ACTION="$(printf '%s\n' "$MINT_OUTPUT" | sed -n 's/^action=//p')"
    if [[ -z "$VERSION" || -z "$TAG" || -z "$ACTION" ]]; then
        log_error "Mint output contract violated (got: $MINT_OUTPUT)"
        exit 1
    fi
    log_success "Minted $TAG ($ACTION)"

    # What this run did, and what it did not: it has not observed the workflow,
    # which is triggered by the tag push and asynchronous (`prd` has no
    # reviewer since #749: the push is the approval). So this names what a push TRIGGERS and where to look,
    # never a result; a `reuse` pushed nothing and says so; and an action this
    # block does not recognise claims nothing rather than falling through to
    # "pushed".
    log_info ""
    case "$ACTION" in
        create)
            log_info "Pushing $TAG is what triggers .github/workflows/release-agent.yml."
            ;;
        reuse)
            log_info "$TAG already pointed at HEAD, so it was reused, not pushed again."
            log_info "If release-agent.yml ran for this tag, its ORIGINAL push triggered it —"
            log_info "this run pushed nothing and started nothing."
            ;;
        *)
            log_warning "The mint reported action '$ACTION' for $TAG, which this block does not"
            log_warning "know, so it is not claiming the tag was pushed this run."
            log_info "An agent-v* tag push is what triggers .github/workflows/release-agent.yml."
            ;;
    esac
    log_info "That workflow builds the agent's four binaries on CI, verifies them on"
    log_info "runners matching each target, signs them in the 'prd' environment,"
    log_info "attaches them to a draft release named $TAG, then PUBLISHES that release"
    log_info "(a normal release, never the latest one) and dispatches"
    log_info ".github/workflows/publish-agent-feed.yml from the tag, which signs"
    log_info "agent-latest.json onto the rolling 'agent-latest' release — the feed every"
    log_info "installed agent and install.sh reads. Nothing waits for a person: pushing"
    log_info "the tag was the approval. It is asynchronous and this script has not"
    log_info "observed it."
    log_info ""
    log_info "  Watch it:"
    log_info "       gh run list --workflow=release-agent.yml --branch $TAG"
    log_info "  Then confirm the release is public and NOT the latest, and the feed serves it:"
    log_info "       gh release view $TAG"
    log_info "  The feed refuses unless $TAG is the NEWEST published agent release (a"
    log_info "  replay of an older one needs publish-agent-feed.yml's force input)."
    log_info "  If a build, verify or signing job fails, re-run the failed jobs of that run"
    log_info "  — NOT ./dev publish --agent. If publishing the release fails, re-run the"
    log_info "  failed jobs too. The feed is its own run: the 'feed' job here dispatches"
    log_info "  publish-agent-feed.yml, prints that run's URL and fails when it fails, so"
    log_info "  if the feed's upload or read-back fails, re-run the failed jobs of THAT"
    log_info "  dispatched run (gh run list --workflow=publish-agent-feed.yml), or dispatch"
    log_info "  it again from the tag: the freeze guard passes while $TAG is still the"
    log_info "  newest. If the feed's freeze guard refuses, re-running refuses every time"
    log_info "  while a newer agent release is live: do nothing, or for a deliberate"
    log_info "  replay run"
    log_info "       gh workflow run publish-agent-feed.yml --ref $TAG -f tag=$TAG -f force=true"
    log_info ""
    log_info "Never delete an agent-v* tag: the mint's next number is read from the"
    log_info "remote's tags, and a deleted tag's number would otherwise be handed out"
    log_info "again for different bytes (the mint refuses a name whose RELEASE exists)."
    exit 0
fi

# --- The cockpit's release: mint, push, and stop (#926) -------------------
#
# Same shape as the agent's above, and for the same reason: the build runs on
# CI. release.yml builds, signs, notarizes and (through publish-feed.yml)
# publishes, so this script reads no credential, runs no suite and builds no
# bundle. The tests run at the tag, in release.yml's first job, ahead of both
# signing jobs; a local run proved nothing a user receives.
log_info "Minting release tag (probe/reuse/bump ladder)..."
MINT_OUTPUT="$("$SCRIPT_DIR/get-version-info.sh" --tag --push)"
VERSION="$(printf '%s\n' "$MINT_OUTPUT" | sed -n 's/^version=//p')"
TAG="$(printf '%s\n' "$MINT_OUTPUT" | sed -n 's/^tag=//p')"
ACTION="$(printf '%s\n' "$MINT_OUTPUT" | sed -n 's/^action=//p')"
if [[ -z "$VERSION" || -z "$TAG" || -z "$ACTION" ]]; then
    log_error "Mint output contract violated (got: $MINT_OUTPUT)"
    exit 1
fi
log_success "Minted $TAG ($ACTION)"

# --- Epilogue: what this run did, and what it did not ---------------------
#
# Careful about asynchrony. This script has NOT observed that release.yml ran,
# passed its tests, succeeded, or created the draft: the workflow is triggered
# by the tag push and it is asynchronous. Since #749 nothing in it waits for a
# person: `prd` has no required reviewer, pushing the tag is the approval, and
# the run publishes the release and its feed itself. So this names what a push
# *triggers* and where to look, never a result; a `reuse` mint pushed nothing
# and says so; and an action this block does not recognise claims nothing
# rather than falling through to "pushed".

log_info ""
case "$ACTION" in
    create)
        log_info "Pushing $TAG is what triggers .github/workflows/release.yml."
        ;;
    reuse)
        log_info "$TAG already pointed at HEAD, so it was reused, not pushed again."
        log_info "If release.yml ran for this tag, its ORIGINAL push triggered it —"
        log_info "this run pushed nothing and started nothing."
        ;;
    *)
        log_warning "The mint reported action '$ACTION' for $TAG, which this epilogue"
        log_warning "does not know, so it is not claiming the tag was pushed this run."
        log_info "A v* tag push is what triggers .github/workflows/release.yml."
        ;;
esac
log_info "This machine built nothing and ran no test. That workflow runs the FULL"
log_info "test suite first (its 'Full test suite' job, ci.yml called with every job"
log_info "selected); only if that is green do the signing jobs start. They build the"
log_info "release on CI and attach all of it to a draft release: the macOS .dmg and"
log_info "its updater payload (.app.tar.gz and .sig), and the Windows installer with"
log_info "its minisign .sig. Its last job then calls"
log_info ".github/workflows/publish-feed.yml, which verifies BOTH updater signatures,"
log_info "PUBLISHES the release (as the latest one only when $TAG sorts at or above"
log_info "the newest published non-prerelease v* release, else --latest=false)"
log_info "and uploads latest.json, the in-app update feed for macOS and Windows (#705)."
log_info "Nothing waits for a person: pushing the tag was the approval. It is"
log_info "asynchronous and this script has not observed it."
log_info ""
log_info "  Watch it:"
log_info "       gh run list --workflow=release.yml --branch $TAG"
log_info "  The 'Full test suite' job must run first and both signing jobs must wait"
log_info "  for it. If it is red nothing was signed and nothing was published: fix"
log_info "  the cause and, if it is in the tree, cut a new tag; if it was a flake,"
log_info "  re-run the failed jobs."
log_info "  No credential is read here, so a missing or broken 'prd' secret now fails"
log_info "  release.yml AFTER the tag is pushed (its preflight says so), not before."
log_info "  Fix the secret and re-run that workflow run: the tag is reused and nothing"
log_info "  is re-minted."
log_info "  If a signature fails verification (or either payload or its .sig is"
log_info "  missing) the release STAYS A DRAFT, no feed is written and the run is red"
log_info "  with the reason; no installed cockpit is offered it. Re-running only the"
log_info "  failed jobs re-downloads the same assets and fails identically, so fix the"
log_info "  cause (the signing secret, or a missing payload/.sig) and re-run ALL jobs"
log_info "  (the legs re-attach with --clobber), or cut a new tag if the cause is in"
log_info "  the tree."
log_info "  The worse failure is one AFTER the release went public (the publish step's"
log_info "  publishedAt read-back, the manifest rebuild, the upload or the endpoint"
log_info "  check): the release is then public without a confirmed latest.json. If it"
log_info "  holds releases/latest, installed cockpits' update checks fail until the feed"
log_info "  is uploaded and served; if releases/latest was not moved to it, the job's"
log_info "  last step says so and does not check what that serves (it reads isDraft and"
log_info "  isLatest through GraphQL and says 'unknown' for anything it could not read)."
log_info "  It also says whether latest.json was uploaded. Use 'Re-run failed jobs': the"
log_info "  publish step finds the release already public and does nothing, then the"
log_info "  manifest is rebuilt and uploaded."
log_info "  When it is green, confirm the release and its feed:"
log_info "       gh release view $TAG"
log_info ""
log_info "A cockpit release carries NO agent. The agent is released on its own"
log_info "train (#472): ./dev publish --agent mints an agent-vYYYY.M.N tag,"
log_info "release-agent.yml builds, signs and publishes it, and dispatches"
log_info "publish-agent-feed.yml. Neither train triggers the other."
log_info ""
log_info "Neither workflow is month-bound. release.yml's every leg and"
log_info "publish-feed.yml's feed job assert the tag by re-running the"
log_info "mint's own ladder read-only, pinned to the tag's month (#404), so a"
log_info "re-run of release.yml for $TAG after the UTC month rolls passes, and"
log_info "so does a tag the ladder bumped past the bare derivation; each build"
log_info "leg then pins its artifact to the tag's number and reads it back out."
log_info "To redo a failed leg (a failed remote tag probe included — that one"
log_info "is only a re-run), re-run that workflow run — NOT ./dev publish: its"
log_info "own mint is wall-clock, so after a roll it would not reuse $TAG but"
log_info "mint the new month's floor slot at the same commit, a second release of this"
log_info "HEAD. Tags rejected before #404 landed are tidied per the recipe in"
log_info "that issue's comments; this epilogue deliberately prints no delete"
log_info "command."
