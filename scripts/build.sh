#!/usr/bin/env bash
set -euo pipefail

# Build the Solador cockpit. Three shapes, deliberately different (#303):
#
#   ./dev build            plain `cargo build` — compile-only, unchanged. The
#                          fastest "does it still compile" loop.
#   ./dev build --bundle   `cargo tauri build --debug` — the same bundler the
#                          release path uses, at the debug profile's compile
#                          cost. This is what CI runs on every PR.
#   ./dev build --release  `cargo tauri build` — the RELEASE path. `./prd` is
#                          this. Produces
#                          target/universal-apple-darwin/release/bundle/macos/Solador.app.
#
# On Windows the same two bundling shapes produce an NSIS installer instead of
# a .app (#341) — see the "Windows bundle" section below. Linux still has no
# bundler here (#15).
#
# Why the CLI at all: the bundler is NOT in `tauri-build`. That build.rs helper
# reads `bundle.*` — deployment floor, the Info.plist embedded into the bare
# Mach-O — and assembles nothing: no Contents/MacOS, no Resources, no hdiutil
# anywhere in it. `bundle.active: true` on its own produces no artifact, which
# is why "flip the flag" was never the whole job. The bundler lives in
# `tauri-cli`, pinned by `TAURI_CLI_VERSION` in config.sh.
#
# `./dev run`, `./dev test` and `./dev lint` stay plain cargo, on purpose: the
# CLI has no test or lint command, and run.sh's `codesign --identifier
# solador-app` pinning — the thing that stops a 4+ prompt-per-run Keychain
# storm — has to keep applying to the dev loop's throwaway .app. `tauri build`
# signs as `app.solador.desktop` and moves the designated requirement.
#
# The bundle is unsigned by DEFAULT and signed on request: `--sign` applies the
# Developer ID identity, `--notarize` adds the .dmg, Apple's verdict and the
# staple (#306). Both are off unless asked for, so a contributor without the
# certificate still gets a bundle. `--sign` also produces the updater payload —
# a minisigned `.app.tar.gz` (#308) — because that file is a copy of the signed
# .app and there is no honest version of it before the signature. The release
# train is #15.
#
# One CLI side effect to know about: `cargo tauri build` EDITS TRACKED SOURCE.
# It rewrites app/src-tauri/Cargo.toml's `tauri` / `tauri-build` entries into
# table form (`{ version = "2", features = [] }`) to keep their feature list in
# sync with tauri.conf.json. That normalized form is committed, so the rewrite
# is now a no-op and a bundle leaves the tree clean; CI asserts that with a
# `git diff --exit-code` after the build.

SCRIPT_DIR="$( cd "$( dirname "${BASH_SOURCE[0]}" )" && pwd )"
source "$SCRIPT_DIR/lib.sh"
source "$SCRIPT_DIR/config.sh"

ROOT_DIR="$( cd "$SCRIPT_DIR/.." && pwd )"
TAURI_CONF="$ROOT_DIR/app/src-tauri/tauri.conf.json"

CARGO_PROFILE="debug"
WANT_BUNDLE=false
BUNDLE_REQUESTED=false
WANT_SIGN=false
WANT_NOTARIZE=false
PASSTHRU=()

while [[ $# -gt 0 ]]; do
    case $1 in
        --release)
            CARGO_PROFILE="release"
            # A release build IS the bundle path — there is no reason to
            # produce a bare optimized Mach-O nobody can install.
            WANT_BUNDLE=true
            shift
            ;;
        --bundle)
            WANT_BUNDLE=true
            BUNDLE_REQUESTED=true
            shift
            ;;
        --notarize)
            # Implies --sign: there is nothing to notarize about an unsigned
            # bundle, and Apple rejects one.
            WANT_NOTARIZE=true
            WANT_SIGN=true
            WANT_BUNDLE=true
            shift
            ;;
        --sign)
            # Off by default, and deliberately not implied by --release: a
            # contributor without the certificate must still be able to produce
            # a bundle. `--notarize` turns it on, as `./dev build --release --notarize`
            # and release.yml's build step run it (#306).
            WANT_SIGN=true
            WANT_BUNDLE=true
            shift
            ;;
        *)
            PASSTHRU+=("$1")
            shift
            ;;
    esac
done

# ---------------------------------------------------------------------------
# Plain cargo (no bundle)
# ---------------------------------------------------------------------------

build_with_cargo() {
    local cargo_args=()
    [[ "$CARGO_PROFILE" == "release" ]] && cargo_args+=("--release")

    log_info "Building $TAURI_PACKAGE ($CARGO_PROFILE)..."
    cargo build --manifest-path "$ROOT_DIR/Cargo.toml" -p "$TAURI_PACKAGE" \
        ${cargo_args[@]+"${cargo_args[@]}"} ${PASSTHRU[@]+"${PASSTHRU[@]}"}

    log_success "Built $ROOT_DIR/target/$CARGO_PROFILE/$TAURI_PACKAGE"
}

# ---------------------------------------------------------------------------
# The Tauri CLI
# ---------------------------------------------------------------------------

# Version-pinned, and the check is on the *installed* version, not on presence:
# a machine carrying some other project's cargo-tauri would otherwise bundle
# with a CLI that has never been paired with this lock file.
#
# This does a user-level `cargo install` into ~/.cargo/bin, so it replaces any
# cargo-tauri already there. That is the deliberate cost of a pin — a CLI that
# drifts from the `tauri` crate in Cargo.lock is its own class of bug, and the
# CLI's own mismatch detector only fires on a mismatch it can see.
ensure_tauri_cli() {
    local installed=""

    if command_exists cargo-tauri; then
        installed="$(cargo tauri --version 2>/dev/null | awk 'NR == 1 { print $2 }')"
    fi

    if [[ "$installed" == "$TAURI_CLI_VERSION" ]]; then
        log_debug "cargo-tauri $installed already installed"
        return 0
    fi

    if [[ -n "$installed" ]]; then
        log_warning "cargo-tauri $installed found, this repo pins $TAURI_CLI_VERSION — replacing it"
    else
        log_info "cargo-tauri not found — installing the pinned $TAURI_CLI_VERSION"
    fi

    cargo install --locked "tauri-cli@$TAURI_CLI_VERSION"

    installed="$(cargo tauri --version 2>/dev/null | awk 'NR == 1 { print $2 }')"
    if [[ "$installed" != "$TAURI_CLI_VERSION" ]]; then
        log_error "cargo-tauri is '${installed:-<missing>}' after installing $TAURI_CLI_VERSION — is ~/.cargo/bin on PATH?"
        exit 1
    fi
}

# Every bundle is universal (#335). The first release ever cut, v2026.8.110,
# was arm64-only — no `--target` was passed, so the bundle inherited whatever
# the builder happened to be, and a `macos-*-arm64` runner produced something
# an Intel Mac cannot execute. The bundle's own floor is macOS 14.0, which
# Intel Macs run, so "it built fine" and "our users can run it" were two
# different claims.
#
# `universal-apple-darwin` is a Tauri CLI pseudo-target: it builds both real
# triples and lipos them, which is why BOTH have to be installed. The triple
# itself is `MACOS_UNIVERSAL_TARGET` from config.sh — it is part of the output
# path, so release.yml has to agree with this file about it.
MACOS_UNIVERSAL_ARCHS=(x86_64 arm64)

ensure_universal_targets() {
    local triple
    for triple in aarch64-apple-darwin x86_64-apple-darwin; do
        if rustup target list --installed 2>/dev/null | grep -qx "$triple"; then
            log_debug "rust target $triple already installed"
            continue
        fi
        log_info "Installing rust target $triple (needed for $MACOS_UNIVERSAL_TARGET)"
        rustup target add "$triple"
    done
}

# ---------------------------------------------------------------------------
# Fail-closed checks on the produced bundle
#
# Every one of these is a claim the release makes about itself. A build that
# cannot prove them is a red build, never a warning: a version that silently
# falls back to a hardcoded number is exactly the failure #303 exists to
# remove, and it looks identical to success from the outside.
# ---------------------------------------------------------------------------

assert_plist_key() {
    local key="$1" want="$2" plist="$3" got
    got="$(plutil -extract "$key" raw -o - "$plist" 2>/dev/null || true)"
    if [[ "$got" != "$want" ]]; then
        log_error "Info.plist $key is '${got:-<missing>}', expected '$want'"
        exit 1
    fi
    log_success "$key = $got"
}

# The macOS deployment floor, read back out of the Mach-O this build actually
# produced — LC_BUILD_VERSION's minos is what the linker recorded.
#
# Which source wins here is NOT the obvious one, and it was measured rather
# than reasoned about. `.cargo/config.toml`'s `[env] MACOSX_DEPLOYMENT_TARGET`
# is *shadowed* under the CLI: tauri-cli exports MACOSX_DEPLOYMENT_TARGET from
# `bundle.macOS.minimumSystemVersion` into the environment cargo inherits
# (tauri-cli 2.12.1 src/build.rs:118), and cargo's `[env]` table yields to an
# inherited value unless it declares `force = true`. tauri-build then re-emits
# the same value as `cargo:rustc-env` for the app crate itself (tauri-build
# 2.7.1 src/lib.rs:782). Measured: with config.toml set to 15.0 and the config
# left at 14.0, every crate in a CLI build still came out 14.0, while a plain
# `cargo build` of the same crate came out 15.0.
#
# So `.cargo/config.toml` governs the plain-cargo paths (`./dev test`,
# `./dev lint`, CI's Rust jobs) and `tauri.conf.json` governs this one. Both
# declare 14.0, which is exactly the no-drift arrangement config.toml's own
# comment describes — but only one of them is in force at a time.
#
# Checked PER ARCHITECTURE, which a universal binary makes load-bearing (#335).
# `vtool -show-build-version` on a fat binary prints one block per slice, and
# this used to take the first `minos` and stop — so a build where one slice
# carried a different floor read as clean. That is the thin-binary failure in
# another costume: verifying one slice of two and reporting on the whole.
assert_deployment_floor() {
    local binary="$1" want="$2" arch minos
    if ! command_exists vtool; then
        log_error "vtool not found — cannot verify the macOS deployment floor (install the Xcode command line tools)"
        exit 1
    fi
    for arch in "${MACOS_UNIVERSAL_ARCHS[@]}"; do
        minos="$(vtool -arch "$arch" -show-build-version "$binary" 2>/dev/null \
                 | awk '$1 == "minos" { print $2; exit }')"
        if [[ "$minos" != "$want" ]]; then
            log_error "LC_BUILD_VERSION minos is '${minos:-<missing>}' for $arch, expected '$want' (MACOSX_DEPLOYMENT_TARGET did not reach the CLI build)"
            exit 1
        fi
        log_success "LC_BUILD_VERSION minos = $minos ($arch)"
    done
}

# The binary must actually be fat. Passing `--target universal-apple-darwin` is
# not evidence that it worked — a thin binary passes every other check in this
# file identically, ships, and fails only on a user's Intel Mac. Same standard
# as the version numbers: derive, then assert it back out of the artifact.
assert_universal_binary() {
    local binary="$1" got want
    if ! command_exists lipo; then
        log_error "lipo not found — cannot verify the binary is universal (install the Xcode command line tools)"
        exit 1
    fi
    # Sorted so the comparison does not depend on lipo's ordering.
    got="$(lipo -archs "$binary" 2>/dev/null | tr ' ' '\n' | sort | tr '\n' ' ' | sed 's/ $//')"
    want="$(printf '%s\n' "${MACOS_UNIVERSAL_ARCHS[@]}" | sort | tr '\n' ' ' | sed 's/ $//')"
    if [[ "$got" != "$want" ]]; then
        log_error "binary architectures are '${got:-<none>}', expected '$want'"
        log_error "(a thin binary here means Intel Macs get something they cannot run — #335)"
        exit 1
    fi
    log_success "architectures = $got"
}

# ---------------------------------------------------------------------------
# Bundle via the Tauri CLI
# ---------------------------------------------------------------------------

build_bundle() {
    ensure_tauri_cli

    # Both numbers come from git, from their single-source scripts. Neither is
    # written down anywhere a human edits (docs/VERSIONING.md): the marketing
    # CalVer rolls monthly, the build number is the monotonic commit count.
    local marketing_version build_number
    marketing_version="$(bash "$SCRIPT_DIR/get-version-info.sh" --version)"
    build_number="$(bash "$SCRIPT_DIR/get-build-number.sh")"

    # tauri.conf.json carries NO `version` key — the version is not authored,
    # it is derived — so it arrives as a `--config` overlay instead. Tauri 2.11
    # has no environment variable for this; `--config` takes a JSON string and
    # merges it over the file, which is the supported mechanism.
    local cli_args=(--config "{\"version\":\"$marketing_version\"}")

    # macOS only, and only the .app: a .dmg needs hdiutil plus the signing
    # story that is #306's, and an unsigned .dmg is not something anyone should
    # be handed. `--bundles` names what we can actually stand behind today.
    cli_args+=(--bundles app)

    # Universal, on every bundling path including CI's debug one (#335). CI
    # builds the same shape the release builds for the same reason #303 put the
    # bundler in CI at all: a path only exercised at release time is a path
    # where "all green" carries no information.
    ensure_universal_targets
    cli_args+=(--target "$MACOS_UNIVERSAL_TARGET")

    [[ "$CARGO_PROFILE" == "debug" ]] && cli_args+=(--debug)

    # productName is read back out of the config rather than assumed from
    # APP_NAME, the same way run.sh does it, so the two cannot drift.
    local product_name bundle_dir app_bundle plist executable min_os
    product_name="$(plutil -extract productName raw -o - "$TAURI_CONF")"
    # `--target` moves cargo's output under the triple, so the bundle is no
    # longer at target/<profile>/bundle. Derived from the same variable passed
    # to the CLI so the two cannot drift into a "reported success but produced
    # no bundle" failure.
    bundle_dir="$ROOT_DIR/target/$MACOS_UNIVERSAL_TARGET/$CARGO_PROFILE/bundle"
    app_bundle="$bundle_dir/macos/$product_name.app"
    plist="$app_bundle/Contents/Info.plist"

    # Delete first, so "it exists afterwards" means THIS build made it.
    #
    # Without this the checks below are worthless, and measurably so: setting
    # `bundle.active: false` made the CLI skip bundling entirely, and every
    # assertion then passed against the previous run's leftover .app —
    # `EXIT=0`, five green lines, no bundle produced. That is #269's shape
    # exactly, where a lenient fallback found a stale binary and reported
    # success. An artifact check has to be a check on *this* artifact.
    rm -rf "$app_bundle"

    log_info "Bundling $APP_NAME $marketing_version (build $build_number), $CARGO_PROFILE profile, unsigned..."

    # Run from app/src-tauri: the CLI locates tauri.conf.json relative to the
    # cwd, and `frontendDist: "../ui"` is relative to the config file.
    (
        cd "$ROOT_DIR/app/src-tauri"
        cargo tauri build "${cli_args[@]}" ${PASSTHRU[@]+"${PASSTHRU[@]}"}
    )

    if [[ ! -d "$app_bundle" ]]; then
        log_error "cargo tauri build reported success but produced no $app_bundle"
        log_error "(is bundle.active still true in app/src-tauri/tauri.conf.json?)"
        exit 1
    fi

    # CFBundleVersion. Tauri's config has exactly ONE version field, so the
    # bundler writes the marketing version into both plist keys. They are two
    # decoupled numbers here (docs/VERSIONING.md) and CFBundleVersion is the
    # machine-facing one, so stamp the build number over it.
    #
    # This MUST stay ahead of any codesign step (#306): editing Info.plist
    # after signing invalidates the signature, and the failure surfaces at
    # install time on someone else's machine.
    plutil -replace CFBundleVersion -string "$build_number" "$plist"

    assert_plist_key CFBundleShortVersionString "$marketing_version" "$plist"
    assert_plist_key CFBundleVersion "$build_number" "$plist"

    min_os="$(plutil -extract 'bundle.macOS.minimumSystemVersion' raw -o - "$TAURI_CONF")"
    assert_plist_key LSMinimumSystemVersion "$min_os" "$plist"

    executable="$app_bundle/Contents/MacOS/$(plutil -extract CFBundleExecutable raw -o - "$plist")"
    # Order matters: prove both slices exist BEFORE asserting a floor for each
    # of them, so a thin binary fails saying "not universal" rather than
    # "missing minos for arm64", which reads like a toolchain problem.
    assert_universal_binary "$executable"
    assert_deployment_floor "$executable" "$min_os"

    if [[ "$WANT_SIGN" == true ]]; then
        sign_app "$app_bundle" "$plist" "$marketing_version" "$build_number"
    fi

    if [[ "$WANT_NOTARIZE" == true ]]; then
        local dmg identity
        identity="$(resolve_signing_identity)" || exit 1
        dmg="$bundle_dir/dmg/${product_name}-${marketing_version}.dmg"
        mkdir -p "$(dirname "$dmg")"
        make_dmg "$app_bundle" "$dmg" "$identity"
        notarize_and_staple "$dmg"
        # The ticket Apple just issued covers every signed item in the
        # submission, the .app inside the .dmg included — so it can be stapled
        # into the .app too, which is what the updater ships.
        staple_app "$app_bundle"
    fi

    # The updater payload (#308), LAST — after the stamp, after the signature,
    # after the staple. See `make_updater_archive` for why the Tauri bundler
    # does not make this file.
    if [[ "$WANT_SIGN" == true ]]; then
        make_updater_archive "$app_bundle" "$marketing_version" "$build_number"
    fi

    log_success "Bundled $app_bundle"
}

# ---------------------------------------------------------------------------
# Windows bundle (#341)
#
# The same derive-then-assert contract as the macOS path above, translated to
# what a Windows artifact actually carries. There is no Info.plist; the
# analogue is the PE VERSIONINFO resource compiled into the NSIS installer
# itself — a fixed VS_FIXEDFILEINFO block of four 16-bit words, plus a string
# table. Tauri's NSIS template maps our two numbers onto it like this:
#
#   version "2026.8.14+152"  (semver build metadata carries the build number)
#     → VIProductVersion 2026.8.14.152   — the fixed block: marketing version
#                                          in words 1–3, build number in word 4
#     → ProductVersion / FileVersion string keys = "2026.8.14+152"
#
# (tauri-bundler 2.9.4, nsis/mod.rs `try_add_numeric_build_number` plus
# installer.nsi's VIProductVersion/VIAddVersionKey lines.) So unlike macOS —
# where Tauri's config has exactly ONE version field and the build number is
# stamped over CFBundleVersion after the fact — Windows takes both numbers in
# the front door. That makes the read-back in
# `assert_installer_version_resource` the ONLY evidence the stamp happened:
# trusting the `--config` flag we passed is precisely the failure #303 removed.
#
# NSIS and not MSI, and that is arithmetic rather than preference: MSI's
# ProductVersion caps its major field at 255, and CalVer's year (2026) does
# not fit — a .msi genuinely cannot carry the marketing version, so there is
# no second field to assert and no installer to build. The VERSIONINFO words
# are 16-bit, which holds every CalVer component and decades of build
# numbers; the guard in build_bundle_windows turns the day that stops being
# true into a red build instead of a silent truncation.
#
# This script never Authenticode-signs, deliberately (#342): the credential is
# a federated identity scoped to CI's `prd` environment and cannot exist on a
# laptop, so release.yml signs the produced installer AFTER this script
# finishes — and asserts the signature back out of the exact file it uploads.
# Local Windows builds therefore stay unsigned (SmartScreen warning and all).
# Updates are NOT protected by Authenticode anyway: tauri-plugin-updater
# verifies its payloads with minisign on every platform.
# ---------------------------------------------------------------------------

# Windows is a separate `--target`, never a second slice of the universal
# story (#335) — one triple, mirrored from ensure_universal_targets for the
# same reason: `--target` is part of the output path, and a missing rustup
# target fails minutes into the build with a message about std, not about
# setup.
ensure_windows_target() {
    if rustup target list --installed 2>/dev/null | grep -qx "$WINDOWS_TARGET"; then
        log_debug "rust target $WINDOWS_TARGET already installed"
        return 0
    fi
    log_info "Installing rust target $WINDOWS_TARGET"
    rustup target add "$WINDOWS_TARGET"
}

# The Windows analogue of assert_plist_key: read both numbers back OUT of the
# produced installer's version resource and compare against what was derived.
# `[System.Diagnostics.FileVersionInfo]` reads the compiled VERSIONINFO — the
# fixed block via the *Part properties, the string table via .ProductVersion —
# so a passing check is a fact about the artifact, not about the flags.
assert_installer_version_resource() {
    local installer="$1" want_version="$2" want_build="$3"
    local winpath want_fixed got_fixed got_product

    if ! command_exists powershell.exe; then
        log_error "powershell.exe not found — cannot read the installer's version resource"
        exit 1
    fi
    # FileVersionInfo needs a native path; this script runs under Git Bash,
    # whose /c/... paths PowerShell does not resolve.
    winpath="$(cygpath -w "$installer")"

    want_fixed="${want_version}.${want_build}"
    got_fixed="$(powershell.exe -NoProfile -Command \
        "\$v = [System.Diagnostics.FileVersionInfo]::GetVersionInfo('$winpath'); '{0}.{1}.{2}.{3}' -f \$v.ProductMajorPart, \$v.ProductMinorPart, \$v.ProductBuildPart, \$v.ProductPrivatePart" \
        2>/dev/null | tr -d '\r' || true)"
    if [[ "$got_fixed" != "$want_fixed" ]]; then
        log_error "VS_FIXEDFILEINFO ProductVersion is '${got_fixed:-<missing>}', expected '$want_fixed'"
        log_error "(the build metadata did not reach VIProductVersion — the build number is unproven)"
        exit 1
    fi
    log_success "VS_FIXEDFILEINFO ProductVersion = $got_fixed"

    # The string table too — it is what Explorer's Details pane and most
    # inventory tooling show a human, so it drifting from the fixed block is
    # its own bug even with the fixed block correct.
    got_product="$(powershell.exe -NoProfile -Command \
        "[System.Diagnostics.FileVersionInfo]::GetVersionInfo('$winpath').ProductVersion" \
        2>/dev/null | tr -d '\r' || true)"
    if [[ "$got_product" != "${want_version}+${want_build}" ]]; then
        log_error "string ProductVersion is '${got_product:-<missing>}', expected '${want_version}+${want_build}'"
        exit 1
    fi
    log_success "ProductVersion = $got_product"
}

build_bundle_windows() {
    # Fail the flags rather than ignore them: a caller asking for --sign got
    # a macOS promise this script cannot keep on Windows — Authenticode is
    # CI-only, applied by release.yml to the produced installer (#342).
    if [[ "$WANT_SIGN" == true || "$WANT_NOTARIZE" == true ]]; then
        log_error "--sign/--notarize are the macOS signing flow; Windows Authenticode signing is CI-only (release.yml signs the produced installer, #342) — drop the flag to build the unsigned installer"
        exit 1
    fi

    ensure_tauri_cli

    # Same two numbers, same single-source scripts as the macOS path.
    local marketing_version build_number
    marketing_version="$(bash "$SCRIPT_DIR/get-version-info.sh" --version)"
    build_number="$(bash "$SCRIPT_DIR/get-build-number.sh")"

    # VS_FIXEDFILEINFO words are 16-bit. Every component fits today (the year
    # is the largest at 2026) and the build number has decades of headroom —
    # but "fits today" is a claim to check, not remember: an overflowing word
    # would not fail the bundler, it would ship a wrong number that reads
    # exactly like a correct one.
    local component
    for component in ${marketing_version//./ } "$build_number"; do
        if (( component > 65535 )); then
            log_error "version component '$component' exceeds 65535 — VS_FIXEDFILEINFO words are 16-bit and cannot carry it"
            exit 1
        fi
    done

    # Both numbers ride the one `--config` overlay: Tauri maps semver build
    # metadata onto VIProductVersion's fourth word (see the section header).
    # There is no post-hoc stamp step here — the assert below is what keeps
    # this from being version-by-hope.
    local cli_args=(--config "{\"version\":\"$marketing_version+$build_number\"}")
    cli_args+=(--bundles nsis)

    ensure_windows_target
    cli_args+=(--target "$WINDOWS_TARGET")

    [[ "$CARGO_PROFILE" == "debug" ]] && cli_args+=(--debug)

    # `--target` moves cargo's output under the triple, same as macOS.
    local nsis_dir="$ROOT_DIR/target/$WINDOWS_TARGET/$CARGO_PROFILE/bundle/nsis"

    # Delete first, so "it exists afterwards" means THIS build made it — the
    # same stale-artifact hazard build_bundle documents (#269's shape).
    rm -rf "$nsis_dir"

    log_info "Bundling $APP_NAME $marketing_version (build $build_number), $CARGO_PROFILE profile, unsigned (Authenticode is applied in CI by release.yml, #342)..."

    # Run from app/src-tauri: the CLI locates tauri.conf.json relative to the
    # cwd, and `frontendDist: "../ui"` is relative to the config file.
    (
        cd "$ROOT_DIR/app/src-tauri"
        cargo tauri build "${cli_args[@]}" ${PASSTHRU[@]+"${PASSTHRU[@]}"}
    )

    # Exactly one installer — with the directory deleted above, a glob that
    # matches one file is proof this build produced it.
    local installers=()
    shopt -s nullglob
    installers=("$nsis_dir"/*-setup.exe)
    shopt -u nullglob
    if [[ ${#installers[@]} -ne 1 ]]; then
        log_error "expected exactly one NSIS installer in $nsis_dir, found ${#installers[@]}"
        log_error "(is bundle.active still true in app/src-tauri/tauri.conf.json?)"
        exit 1
    fi
    local installer="${installers[0]}"

    # The bundler names the file with the full overlay version, `+build`
    # included. Strip the metadata: GitHub release assets sanitize `+` to `.`,
    # which would rename the artifact into a four-part version disagreeing
    # with the .dmg's three-part naming. The build number's home is the
    # version resource inside the file — asserted next — not the filename.
    local final_installer="${installer/+$build_number/}"
    if [[ "$final_installer" != "$installer" ]]; then
        mv "$installer" "$final_installer"
    fi

    assert_installer_version_resource "$final_installer" "$marketing_version" "$build_number"

    log_success "Bundled $final_installer"
}

# ---------------------------------------------------------------------------
# Signing (#306)
# ---------------------------------------------------------------------------

# The identity is resolved from the keychain by PREFIX, not configured.
#
# A certificate's full name carries the team id, and its SHA-1 is per-machine;
# pinning either in the repo makes a second machine's build fail for a reason
# that reads like a code problem. `APPLE_SIGNING_IDENTITY` overrides for CI,
# where the keychain is built on the fly.
#
# `Developer ID Application` and nothing else: `Apple Distribution` is the Mac
# App Store lane and notarization refuses it, and this repo distributes
# directly (#15). The name Gatekeeper shows is derived by Apple from the team's
# legal entity, so it reads "Sassy Dog Enterprises LLC" and cannot be made to
# read anything else.
SIGNING_IDENTITY_PREFIX="Developer ID Application"

resolve_signing_identity() {
    if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
        printf '%s' "$APPLE_SIGNING_IDENTITY"
        return 0
    fi

    local matches count
    matches="$(security find-identity -v -p codesigning 2>/dev/null \
        | sed -n "s/.*\"\(${SIGNING_IDENTITY_PREFIX}[^\"]*\)\".*/\1/p")"
    count="$(printf '%s' "$matches" | grep -c . || true)"

    case "$count" in
        1) printf '%s' "$matches" ;;
        0)
            log_error "No '$SIGNING_IDENTITY_PREFIX' certificate in the keychain."
            log_error "Install the team's Developer ID cert, or set APPLE_SIGNING_IDENTITY."
            return 1
            ;;
        *)
            # Ambiguous is refused, never resolved by picking the first. Signing
            # with the wrong identity produces an artifact that installs fine
            # here and is rejected on every machine that is not this one.
            log_error "$count '$SIGNING_IDENTITY_PREFIX' certificates match — refusing to guess:"
            printf '%s\n' "$matches" | sed 's/^/    /' >&2
            log_error "Set APPLE_SIGNING_IDENTITY to the one you mean."
            return 1
            ;;
    esac
}

# Sign the bundle, and prove the signature covers the stamped Info.plist.
#
# **This runs last, after the CFBundleVersion stamp, and the order is not a
# preference.** Info.plist is sealed by the signature, so editing it afterwards
# yields `invalid Info.plist (plist or signature have been modified)` — measured,
# not assumed. That is also why Tauri's own signing is left off: the CLI signs
# during bundling, which is before this script has stamped anything.
sign_app() {
    local app="$1" plist="$2" marketing_version="$3" build_number="$4"

    local identity
    identity="$(resolve_signing_identity)" || exit 1
    log_info "Signing $app"
    log_info "  identity: $identity"

    # --options runtime is the hardened runtime, which notarization requires.
    # --timestamp is a trusted timestamp, without which the signature stops
    # validating the day the certificate expires rather than surviving it.
    if ! codesign --force --options runtime --timestamp \
            --sign "$identity" "$app"; then
        log_error "codesign failed"
        exit 1
    fi

    if ! codesign --verify --strict --verbose=2 "$app" 2>&1 | sed 's/^/    /'; then
        log_error "the signature does not verify"
        exit 1
    fi

    # The ordering guard. If the stamp is ever moved after this call, these two
    # assertions still pass — the plist really does say the right thing — and
    # the verify above is what fails instead. Both are kept so the report names
    # which half broke.
    assert_plist_key CFBundleShortVersionString "$marketing_version" "$plist"
    assert_plist_key CFBundleVersion "$build_number" "$plist"

    # Assert the hardened runtime made it in, rather than trusting the flag we
    # passed: an unhardened bundle notarizes as a failure, minutes later, with
    # a message that does not mention this step.
    #
    # Captured, then matched — NOT piped into `grep -q`. Under `set -o pipefail`
    # grep exits at the first match, codesign takes SIGPIPE, and the pipeline
    # reports failure for a properly hardened bundle. Measured: this check
    # rejected a signature whose flags were `0x10000(runtime)`.
    local sig_flags
    sig_flags="$(codesign -d --verbose=2 "$app" 2>&1 || true)"
    case "$sig_flags" in
        *"flags="*"runtime"*) ;;
        *)
            log_error "the signature carries no hardened runtime — notarization would reject it"
            exit 1
            ;;
    esac

    log_success "Signed and hardened: $identity"
}

# ---------------------------------------------------------------------------
# DMG, notarization, staple (#306)
# ---------------------------------------------------------------------------

stage_dmg_source() {
    local app="$1" stage="$2"

    ditto "$app" "$stage/$(basename "$app")" || return 1
    ln -s /Applications "$stage/Applications"
}

# Every attached disk image, one "<whole-disk device>\t<image path>" line each,
# from `hdiutil info -plist` (plutil ships with macOS; no Python). An image
# with no device entry is skipped: there is nothing to detach. Three outcomes
# that must not read alike: a readable listing with images, a readable listing
# with NONE (a CI runner usually has none: the `images` key is an empty array
# or absent) which prints nothing and succeeds, and a listing that cannot be
# read at all, which fails. "Nothing attached" is never inferred from the last.
dmg_attached_images() {
    local info count i dev path
    info="$(hdiutil info -plist 2>/dev/null)" || return 1
    # A readable plist's dictionary prints starting with "{".
    case "$(printf '%s' "$info" | plutil -p - 2>/dev/null)" in
        "{"*) ;;
        *) return 1 ;;
    esac
    count="$(printf '%s' "$info" | plutil -extract images raw -o - - 2>/dev/null)" || return 0
    for ((i = 0; i < count; i++)); do
        dev="$(printf '%s' "$info" | plutil -extract "images.$i.system-entities.0.dev-entry" raw -o - - 2>/dev/null)" || continue
        path="$(printf '%s' "$info" | plutil -extract "images.$i.image-path" raw -o - - 2>/dev/null)" || continue
        printf '%s\t%s\n' "$dev" "$path"
    done
}

# A comparable spelling of <path>: its directory resolved when that exists (the
# file itself may be gone), then /private dropped from /private/var, /private/tmp
# and /private/etc, so /var/folders/... and /private/var/folders/... agree.
# hdiutil echoes the spelling it was given; a caller may hold either.
dmg_norm_path() {
    local p="$1" dir
    dir="$(cd "$(dirname "$p")" 2>/dev/null && pwd -P)" && p="$dir/$(basename "$p")"
    case "$p" in
        /private/var/*|/private/tmp/*|/private/etc/*) p="${p#/private}" ;;
    esac
    printf '%s' "$p"
}

# Do <a> and <b> name the same image file?
dmg_same_image() {
    [[ "$1" == "$2" || "$(dmg_norm_path "$1")" == "$(dmg_norm_path "$2")" ]]
}

# Is <dev> a line of the newline-separated <list>?
dmg_in_list() {
    case $'\n'"$2"$'\n' in
        *$'\n'"$1"$'\n'*) return 0 ;;
    esac
    return 1
}

# The devices attached for exactly <dmg>, one per line. Fails when the listing
# cannot be read, so a caller can never mistake that for "nothing attached".
dmg_devices_for_image() {
    local dmg="$1" listing dev path
    listing="$(dmg_attached_images)" || return 1
    while IFS=$'\t' read -r dev path; do
        [[ -n "$dev" ]] || continue
        if dmg_same_image "$path" "$dmg"; then
            printf '%s\n' "$dev"
        fi
    done <<< "$listing"
}

# Is <dev> attached AS <dmg> right now? 0 yes, 1 no (gone, or the number has
# been reused by another image), 2 the listing could not be read. macOS hands a
# freed /dev/diskN to the next image at once, so a device is identified by the
# (device, image path) pair and never by its number alone (#629): matching the
# number would send a detach, `-force` included, to whoever holds it next.
dmg_device_state() {
    local dev="$1" dmg="$2" listing d p
    listing="$(dmg_attached_images)" || return 2
    while IFS=$'\t' read -r d p; do
        if [[ "$d" == "$dev" ]] && dmg_same_image "$p" "$dmg"; then
            return 0
        fi
    done <<< "$listing"
    return 1
}

# Detach <dev> as <dmg> BY DEVICE NODE (a mount point stops naming anything once
# the unmount succeeds and the eject does not, which is how a device leaked,
# #629), retrying a busy/EAGAIN answer with a backoff, `-force` only on the last
# try. The pair is re-checked immediately before EVERY detach call, and none is
# sent once it no longer matches. An unreadable listing sends nothing. A device
# that will not go is reported with the command that removes it, never
# swallowed.
detach_dmg_device() {
    local dev="$1" dmg="$2" attempt attempts=4 state
    for ((attempt = 1; attempt <= attempts; attempt++)); do
        state=0
        dmg_device_state "$dev" "$dmg" || state=$?
        if ((state == 1)); then
            return 0
        fi
        if ((state == 0)); then
            if ((attempt < attempts)); then
                hdiutil detach "$dev" >/dev/null 2>&1 || true
            else
                hdiutil detach -force "$dev" >/dev/null 2>&1 || true
            fi
        fi
        if ((attempt < attempts)); then
            sleep "$((attempt * 2))"
        fi
    done
    state=0
    dmg_device_state "$dev" "$dmg" || state=$?
    if ((state == 1)); then
        return 0
    elif ((state == 2)); then
        log_error "could not read 'hdiutil info' to confirm $dev ($dmg) is detached; if it is still attached: hdiutil detach -force $dev"
    else
        log_error "could not detach $dev ($dmg); remove it with: hdiutil detach -force $dev"
    fi
    return 1
}

# Detach whatever is attached for <dmg>, by device, except the devices in the
# newline-separated <keep> (the ones that stood there before this run attached).
# Fails when the listing cannot be read.
release_dmg_image() {
    local dmg="$1" keep="${2:-}" devs dev status=0
    devs="$(dmg_devices_for_image "$dmg")" || {
        log_error "could not read 'hdiutil info' to look for devices attached for $dmg"
        return 1
    }
    while IFS= read -r dev; do
        [[ -n "$dev" ]] || continue
        if dmg_in_list "$dev" "$keep"; then
            continue
        fi
        detach_dmg_device "$dev" "$dmg" || status=1
    done <<< "$devs"
    return "$status"
}

# Mount <dmg> read-only at <mnt>. Leaves the whole-disk device it attached in
# ATTACHED_DEV and the devices that already stood on this image before it
# attached in ATTACH_PREEXISTING: the release image's path repeats across builds
# and an operator's earlier build may still be mounted in Finder, which nothing
# here may detach. hdiutil can answer "Resource temporarily unavailable"
# (EAGAIN) while diskimages-helper is still busy, which ejected a merge-queue
# group in #586; only that error is retried, with a short backoff. Any other
# failure is final at once, and the last hdiutil error is printed. A failed
# attempt can still have attached the device (#629), so every failure detaches
# what is now attached for this image (beyond the pre-existing ones) before the
# next attempt or the return: a retry never stacks on a half-attached device,
# and the last failure waits 2 s and sweeps once more. A device that appears
# later than that is not covered; a re-run of the same version warns about it
# by name once its attach succeeds (or fails: see below). EAGAIN has also been
# seen with nothing leaked (concurrent attaches), so the retry stays regardless.
# Measured on macOS 27.0.1, `diskutil image attach` (the replacement the
# deprecation warning names) works but returns bare `diskN` entries, has no
# -noverify analogue and is unmeasured on the 14.0 floor and the runner; it is
# not used, so one code path serves the runner and the 14.0 floor.
# Say, for each device in the newline-separated <list>, that it stands on <dmg>,
# is left alone, and how to remove it if it is not an image the operator opened.
warn_kept_dmg_devices() {
    local dmg="$1" list="$2" kept
    while IFS= read -r kept; do
        [[ -n "$kept" ]] || continue
        log_warning "$kept was already attached for $dmg and is left alone; if this is not an image you opened: hdiutil detach $kept"
    done <<< "$list"
}

# One read-only line on stderr saying what stands on <dmg> right now, for
# attach_dmg_readonly's failed attempts (#642): macOS 27.0.1 answered EAGAIN on
# every attempt of a real run, and whether that attach had in fact succeeded
# (a device on this path, <mnt> mounted) could not be told afterwards. Every
# line starts `dmg attach:` so a log can be searched for it. It records the
# (device, image) pairs on THIS image path (marking any in the newline-separated
# <keep>, which stood there before the attach), the first line of the attempt's
# error when one is passed, whether <mnt> is a mountpoint,
# and only the COUNT of images attached in total: other images' paths are the
# operator's own. It never detaches anything, and a read that fails prints
# `unknown` for its fields; callers add `|| true` and no outcome depends on it.
dmg_attach_diag() {
    local what="$1" mnt="$2" dmg="$3" keep="${4:-}" errtext="${5:-}" listing mounts line mp nmnt dev path tag
    local devs="unknown" total="unknown" mounted="unknown"
    if listing="$(dmg_attached_images)"; then
        devs="" total=0
        while IFS=$'\t' read -r dev path; do
            [[ -n "$dev" ]] || continue
            total=$((total + 1))
            if dmg_same_image "$path" "$dmg"; then
                tag=""
                if dmg_in_list "$dev" "$keep"; then tag=" (pre-existing)"; fi
                devs="$devs${devs:+, }$dev$tag"
            fi
        done <<< "$listing"
        devs="${devs:-none}"
    fi
    if mounts="$(mount 2>/dev/null)"; then
        mounted=no
        nmnt="$(dmg_norm_path "$mnt")"
        while IFS= read -r line; do
            case "$line" in
                *" on "*" ("*)
                    mp="${line#* on }"
                    mp="${mp% (*}"
                    if [[ "$mp" == "$mnt" || "$mp" == "$nmnt" || "$mp" == "/private$nmnt" ]]; then
                        mounted=yes
                        break
                    fi
                    ;;
            esac
        done <<< "$mounts"
    fi
    printf 'dmg attach: %s: devices on %s: %s; %s mounted: %s; images attached in total: %s%s\n' \
        "$what" "$dmg" "$devs" "$mnt" "$mounted" "$total" "${errtext:+; error: $errtext}" >&2
}

# The device `hdiutil info` lists for <dmg>, picked out of the entities of the
# `hdiutil attach -plist` output <plist> (#708). The order of those entities is
# not stable: an APFS image attaches as the whole disk (/dev/disk18, the one
# `hdiutil info` lists) plus a synthesized container disk (/dev/disk20, with the
# mounted volume /dev/disk20s1), and either may come first. Taking the first
# entity named the synthesized disk about half the time, a number no detach by
# (device, image) pair ever matched, so the real device stayed attached (#629's
# identity rule, applied to the wrong number). So each entity, its slice suffix
# dropped, is looked up in the listing for this image, and the first one there
# wins. The listing can lag the attach by a moment under load (measured: the
# first attach of a run, the image not listed yet), so a miss is retried, up to
# 5 reads 1 s apart. It prints nothing and fails when the listing never names
# one of them (status 1), or when the last read could not be read (status 2):
# a device it cannot match is not a device it may detach.
dmg_attach_device() {
    local plist="$1" dmg="$2" listed i dev read_try status=1
    for ((read_try = 1; read_try <= 5; read_try++)); do
        status=1
        if ! listed="$(dmg_devices_for_image "$dmg")"; then
            status=2
        else
            for ((i = 0; ; i++)); do
                dev="$(printf '%s' "$plist" | plutil -extract "system-entities.$i.dev-entry" raw -o - - 2>/dev/null)" || break
                dev="${dev%s[0-9]*}"
                if dmg_in_list "$dev" "$listed"; then
                    printf '%s\n' "$dev"
                    return 0
                fi
            done
        fi
        if ((read_try < 5)); then
            sleep 1
        fi
    done
    return "$status"
}

# The whole-disk devices named by the entities of an `hdiutil attach -plist`
# output, slice suffixes dropped, space-separated and unique. For a message that
# says what to look for: never used to pick a device to detach.
dmg_attach_entities() {
    local plist="$1" i dev out=""
    for ((i = 0; ; i++)); do
        dev="$(printf '%s' "$plist" | plutil -extract "system-entities.$i.dev-entry" raw -o - - 2>/dev/null)" || break
        dev="${dev%s[0-9]*}"
        case " $out " in
            *" $dev "*) ;;
            *) out="$out${out:+ }$dev" ;;
        esac
    done
    printf '%s' "$out"
}

attach_dmg_readonly() {
    local mnt="$1" dmg="$2" attempt out err="" attempts=5 errfile rc started dev_rc ents cmds notes other_listing other d p dev
    ATTACHED_DEV=""
    ATTACH_PREEXISTING="$(dmg_devices_for_image "$dmg")" || {
        log_error "could not read 'hdiutil info' before attaching $dmg"
        return 1
    }
    errfile="$(mktemp)"
    for ((attempt = 1; attempt <= attempts; attempt++)); do
        rc=0
        started=$SECONDS
        out="$(hdiutil attach -plist -nobrowse -readonly -noverify -mountpoint "$mnt" "$dmg" 2>"$errfile")" || rc=$?
        if ((rc == 0)); then
            rm -f "$errfile"
            dev_rc=0
            ATTACHED_DEV="$(dmg_attach_device "$out" "$dmg")" || dev_rc=$?
            if [[ -n "$ATTACHED_DEV" ]]; then
                return 0
            fi
            # Attached, but no entity is a device this run can match to the
            # image. Read the state BEFORE the sweep (it detaches silently, #642),
            # then detach by image, then fail closed naming what to look for.
            # `|| true`: release_dmg_image has already reported any failure on
            # stderr, and the return below is unconditional.
            ents="$(dmg_attach_entities "$out")"
            dmg_attach_diag "attached, but no attach entity was matched to the image (status $dev_rc)" "$mnt" "$dmg" "$ATTACH_PREEXISTING" || true
            release_dmg_image "$dmg" "$ATTACH_PREEXISTING" || true
            # What to tell the operator, by the (device, image) rule (#629): a
            # device is never just a number. Against the last readable listing,
            # an entity it lists for ANOTHER image is not this build's to
            # detach, so it gets no command and the other image is not named.
            # Any other entity gets a command that starts with the check, since
            # the number may be someone else's by the time it is read. With no
            # listing to classify against (status 2) every entity gets the
            # check. Logged, never run.
            cmds="" notes="" other_listing=""
            if ((dev_rc != 2)); then
                other_listing="$(dmg_attached_images)" || other_listing=""
            fi
            for dev in $ents; do
                other=0
                while IFS=$'\t' read -r d p; do
                    if [[ -n "$d" && "$d" == "$dev" ]] && ! dmg_same_image "$p" "$dmg"; then other=1; fi
                done <<< "$other_listing"
                if ((other)); then
                    notes="$notes${notes:+; }$dev is listed for another image and is not this build's to detach"
                else
                    cmds="$cmds${cmds:+; }if 'hdiutil info' lists $dev for $dmg: hdiutil detach -force $dev"
                fi
            done
            if ((dev_rc == 2)); then
                log_error "hdiutil attached $dmg (entities: ${ents:-none}) but 'hdiutil info' could not be read to find which is its device; ${cmds:-run hdiutil info}"
            else
                log_error "hdiutil attached $dmg (entities: ${ents:-none}) but 'hdiutil info' lists none of them for it; ${cmds}${cmds:+${notes:+; }}${notes}"
            fi
            return 1
        fi
        err="$(cat "$errfile")"
        dmg_attach_diag "attempt $attempt/$attempts failed after $((SECONDS - started))s, hdiutil exit $rc" "$mnt" "$dmg" "$ATTACH_PREEXISTING" "$(printf '%s' "$err" | head -n 1)" || true
        if ! release_dmg_image "$dmg" "$ATTACH_PREEXISTING"; then
            rm -f "$errfile"
            printf '%s\n' "$err" >&2
            return 1
        fi
        case "$err" in
            *"Resource temporarily unavailable"*) ;;
            *) break ;;
        esac
        if ((attempt < attempts)); then
            log_warning "hdiutil attach is busy; retrying ($attempt/$attempts)"
            sleep "$((attempt * 2))"
        fi
    done
    rm -f "$errfile"
    printf '%s\n' "$err" >&2
    # A device can finish attaching after hdiutil reported the last failure
    # (seen: a failed attach, nothing listed, the device present seconds later).
    # Look once more, after a pause, before giving up on this image.
    sleep 2
    # Read before the sweep: `release_dmg_image` detaches silently, so a device
    # that appeared during the pause would otherwise leave no trace (#642).
    dmg_attach_diag "after the 2 s settle, before the final sweep" "$mnt" "$dmg" "$ATTACH_PREEXISTING" || true
    # `|| true`: a failure here was already reported on stderr by the helper,
    # and the return is unconditional; the original attach error is printed above.
    release_dmg_image "$dmg" "$ATTACH_PREEXISTING" || true
    dmg_attach_diag "after the final sweep (what remains)" "$mnt" "$dmg" "$ATTACH_PREEXISTING" || true
    warn_kept_dmg_devices "$dmg" "$ATTACH_PREEXISTING"
    return 1
}

# Mount the finished image read-only and require its root to hold exactly the
# app and an `Applications` symlink whose target is `/Applications`. The
# `.DS_Store`-style Finder metadata is not expected: no window layout is built.
# A device that will not detach is a failure even when the layout passed, except
# on GitHub Actions: the artifact is fine, but locally (a release machine) the
# devices pile up until attaches fail (#629), and the check runs before
# signing, so a re-run is cheap. A hosted runner is thrown away, and failing
# there would cost a full release rebuild for a correct artifact,
# so it warns instead. Either way the message names the device and the command
# that removes it. Devices that stood on this image before the attach (an
# earlier build still mounted) are never swept or detached.
assert_dmg_layout() {
    local dmg="$1" app_name="$2"
    local mnt entries target dev status=0 detach_failed=0
    mnt="$(mktemp -d)"

    if ! attach_dmg_readonly "$mnt" "$dmg"; then
        rm -rf "$mnt"
        log_error "could not mount $dmg to check its layout"
        return 1
    fi
    dev="$ATTACHED_DEV"
    local preexisting="$ATTACH_PREEXISTING"
    # Never detached, but never silent either. A device that appeared late
    # during an earlier failed attempt is named here on a re-run of the SAME
    # version (the image path is ${product}-${version}.dmg; once the version
    # moves nothing revisits the old path).
    warn_kept_dmg_devices "$dmg" "$preexisting"

    entries="$(ls -A "$mnt" | LC_ALL=C sort)"
    target="$(readlink "$mnt/Applications" 2>/dev/null || true)"
    if [[ "$entries" != "$(printf 'Applications\n%s' "$app_name" | LC_ALL=C sort)" ]]; then
        log_error "the disk image must hold exactly '$app_name' and 'Applications'; found: $(printf '%s' "$entries" | tr '\n' ' ')"
        status=1
    elif [[ ! -L "$mnt/Applications" || "$target" != "/Applications" ]]; then
        log_error "'Applications' in the disk image must be a symlink to /Applications; target: ${target:-<not a symlink>}"
        status=1
    elif [[ ! -d "$mnt/$app_name" ]]; then
        log_error "'$app_name' in the disk image is not a directory"
        status=1
    fi

    # An attach that landed on a device that was already there is not ours.
    if ! dmg_in_list "$dev" "$preexisting"; then
        detach_dmg_device "$dev" "$dmg" || detach_failed=1
    fi
    # A failed attempt's device can finish attaching after hdiutil reported
    # failure; sweep anything new standing on this image.
    release_dmg_image "$dmg" "$preexisting" || detach_failed=1
    if ((detach_failed)); then
        if [[ "${GITHUB_ACTIONS:-}" == "true" ]]; then
            log_warning "a disk image device is still attached; continuing on a throwaway runner"
        else
            status=1
        fi
    fi
    rmdir "$mnt" 2>/dev/null || true
    return "$status"
}

# Release the devices `hdiutil create` left on <dmg> (#690): every device on
# that exact path not in the newline-separated <before>, one log line each, by
# (device, image) pair (#629). `attach_dmg_readonly` would keep a leftover as
# pre-existing and give up behind it. Fails, saying why, when the listing
# cannot be read or a device will not go.
release_dmg_create_leftover() {
    local dmg="$1" before="${2:-}" now dev
    # `hdiutil create` can leave a device attached on the image it wrote (#683).
    if ! now="$(dmg_devices_for_image "$dmg")"; then
        log_error "could not read 'hdiutil info' after creating $dmg"
        return 1
    fi
    while IFS= read -r dev; do
        [[ -n "$dev" ]] || continue
        if ! dmg_in_list "$dev" "$before"; then
            log_info "releasing $dev, left attached on $dmg by hdiutil create"
        fi
    done <<< "$now"
    if ! release_dmg_image "$dmg" "$before"; then
        log_error "could not release the devices hdiutil create left on $dmg"
        return 1
    fi
}

# The .dmg is built HERE rather than by `cargo tauri build --bundles dmg`, for
# the same ordering reason signing is: the CLI would package the app it just
# bundled, which is before the CFBundleVersion stamp and before the signature.
# A .dmg wrapping an unsigned, unstamped .app is not the artifact we ship.
make_dmg() {
    local app="$1" dmg="$2" identity="$3"

    # The devices already standing on this image path, read BEFORE the old
    # image is deleted (#690). The path repeats across builds, so an operator's
    # Finder mount of the previous build is one of them and is kept on purpose
    # (attach_dmg_readonly); only what the create below adds is released, on
    # success and on a failed create alike.
    local before
    if ! before="$(dmg_devices_for_image "$dmg")"; then
        log_error "could not read 'hdiutil info' to look for devices attached for $dmg; nothing was deleted or built"
        exit 1
    fi
    rm -f "$dmg"
    log_info "Building $dmg"
    # The image is built from a staging directory holding the app and an
    # `Applications` symlink (#539), so the mounted volume has a drag-to-install
    # target. Staged with `ditto`, which keeps the already-applied signature
    # and extended attributes; removed on every exit path.
    local stage
    stage="$(mktemp -d)"
    trap 'rm -rf "$stage"' EXIT
    if ! stage_dmg_source "$app" "$stage"; then
        log_error "could not stage the disk image contents"
        exit 1
    fi
    # UDZO is compressed and read-only. No fancy window layout (background,
    # icon positions): that is what Tauri's dmg bundler adds, and we cannot
    # use it (above). The symlink alone is the drag target.
    if ! hdiutil create -volname "$APP_NAME" -srcfolder "$stage" \
            -ov -format UDZO "$dmg" >/dev/null; then
        log_error "hdiutil failed to build the disk image"
        # A failed create can leave a device too; a re-run would record it in
        # its own `before` as the operator's and keep it. Best effort.
        release_dmg_create_leftover "$dmg" "$before" || true
        exit 1
    fi
    rm -rf "$stage"
    trap - EXIT

    release_dmg_create_leftover "$dmg" "$before" || exit 1

    # Assert the artifact, not the step (the plist and lipo rule).
    assert_dmg_layout "$dmg" "$(basename "$app")" || exit 1

    # The .dmg is signed too. Notarization staples to the container that is
    # actually distributed, and Gatekeeper checks the container a user
    # double-clicks — an unsigned .dmg around a signed .app still warns.
    # No --options runtime here: the hardened runtime is a property of
    # executable code, and a disk image is not.
    if ! codesign --force --timestamp --sign "$identity" "$dmg"; then
        log_error "could not sign the disk image"
        exit 1
    fi
    log_success "Built and signed $dmg"
}

# Submit to Apple, wait for the verdict, staple it into the artifact.
#
# Credentials are the **ASC API key**, never an Apple ID plus app-specific
# password: the key is revocable on its own, scoped, and carries no account
# password. Names are the org-canonical `APPLE_ASC_*` (docs/RELEASING.md); the value
# lives in Doppler `_stores/apple` and reaches this script through the
# environment, never through the repo.
notarize_and_staple() {
    local dmg="$1"

    local missing=()
    [[ -z "${APPLE_ASC_KEY_ID:-}" ]]     && missing+=(APPLE_ASC_KEY_ID)
    [[ -z "${APPLE_ASC_ISSUER_ID:-}" ]]  && missing+=(APPLE_ASC_ISSUER_ID)
    [[ -z "${APPLE_ASC_KEY_BASE64:-}" ]] && missing+=(APPLE_ASC_KEY_BASE64)
    if (( ${#missing[@]} )); then
        log_error "notarization needs the App Store Connect API key: ${missing[*]} unset"
        log_error "source it from Doppler _stores/apple (see docs/SECRETS.md)"
        exit 1
    fi

    # The .p8 exists only as a file because notarytool takes a path. 0600, in a
    # private temp dir, removed on every exit path including a failed submit.
    local keydir keyfile
    keydir="$(mktemp -d)"
    keyfile="$keydir/asc.p8"
    trap 'rm -rf "$keydir"' EXIT
    ( umask 077; printf '%s' "$APPLE_ASC_KEY_BASE64" | base64 --decode > "$keyfile" )
    if [[ ! -s "$keyfile" ]]; then
        log_error "APPLE_ASC_KEY_BASE64 did not decode to a key"
        exit 1
    fi

    log_info "Submitting $dmg to Apple (this waits for the verdict)…"
    # --wait turns "submitted" into "Apple has finished, or the wait ran out".
    # It does NOT mean accepted-or-rejected: a non-zero exit is also what a
    # timeout, a dead network and a bad key look like, so the exit code alone
    # says nothing about the verdict (#551). Without --wait the staple below
    # would run against a ticket Apple has not issued yet.
    #
    # 60 minutes, not 30: Apple's queue took longer than 30 on 2026-10-06
    # (accepted about 40 minutes after upload). A longer wait costs nothing
    # when Apple is fast, and release.yml sets no timeout-minutes. A slower day
    # is still possible, which is why a timeout is classified below instead.
    local creds=(--key "$keyfile" --key-id "$APPLE_ASC_KEY_ID" --issuer "$APPLE_ASC_ISSUER_ID")
    local out="$keydir/submit.out" submit_ok=1
    # tee keeps the progress visible; pipefail makes notarytool's status the
    # pipeline's.
    (set -o pipefail; xcrun notarytool submit "$dmg" "${creds[@]}" --wait --timeout 60m 2>&1 | tee "$out") || submit_ok=0
    # A zero exit is not trusted either when the output names a final status
    # that is not Accepted.
    if (( submit_ok )) && [[ -n "$(sed -n 's/^[[:space:]]*status:[[:space:]]*//p' "$out" | tail -n 1 | grep -v '^Accepted' || true)" ]]; then
        submit_ok=0
    fi

    if (( ! submit_ok )); then
        # Classify by Apple's status, never by the exit code.
        local id status
        id="$(sed -n 's/^[[:space:]]*id:[[:space:]]*\([0-9A-Fa-f-]\{36\}\).*/\1/p' "$out" | head -n 1)"
        if [[ -z "$id" ]]; then
            log_error "the notarization submission did not happen: notarytool never returned a submission id (network, credentials, or the upload itself) — see its error above"
            exit 1
        fi
        status="$(xcrun notarytool info "$id" "${creds[@]}" 2>&1 | sed -n 's/^[[:space:]]*status:[[:space:]]*//p' | head -n 1)" || status=""
        case "$status" in
            Accepted)
                log_warning "notarytool exited non-zero but Apple reports submission $id Accepted; continuing to staple"
                ;;
            Invalid|Rejected)
                log_error "notarization was rejected by Apple (submission $id, status $status). Apple's log:"
                xcrun notarytool log "$id" "${creds[@]}" >&2 || log_error "could not fetch the log; run: xcrun notarytool log $id"
                exit 1
                ;;
            "In Progress")
                log_error "notarization is still in progress at Apple (submission $id): the wait ran out before Apple gave a verdict"
                if [[ "${GITHUB_ACTIONS:-}" == "true" ]]; then
                    # The resume steps below need this runner's .dmg, and the
                    # runner is discarded when the job fails. The release also
                    # needs the stapled .app and the updater payload, which
                    # this build exits before making, so a stapled .dmg alone
                    # would not be a release.
                    log_error "this runner and its $dmg are gone when this job ends, and the release also needs the stapled .app and the updater payload this build never got to make"
                    log_error "re-run the release job; that is a fresh submission to Apple"
                else
                    log_error "do NOT resubmit. Finish with the App Store Connect API key (APPLE_ASC_*):"
                    log_error "  xcrun notarytool wait $id --key <AuthKey.p8> --key-id <key id> --issuer <issuer id>"
                    log_error "  xcrun stapler staple \"$dmg\""
                    log_error "  xcrun stapler validate \"$dmg\""
                    log_error "  spctl -a -vvv --type install \"$dmg\""
                    log_error "That yields a notarized .dmg only: also staple the .app (xcrun stapler staple <the .app>)."
                    log_error "There is no updater payload (Solador-<version>.app.tar.gz) for this build."
                fi
                exit 1
                ;;
            *)
                log_error "notarytool failed and the status of submission $id is unrecognised or unreadable (got: ${status:-nothing}); it is not known to be rejected"
                log_error "check it with: xcrun notarytool info $id --key <AuthKey.p8> --key-id <key id> --issuer <issuer id>"
                exit 1
                ;;
        esac
    fi

    rm -rf "$keydir"
    trap - EXIT

    # Staple, so the artifact validates offline. Without it Gatekeeper has to
    # reach Apple on first launch, and a user opening it on a plane sees the
    # unidentified-developer refusal.
    if ! xcrun stapler staple "$dmg"; then
        log_error "could not staple the notarization ticket"
        exit 1
    fi

    # Verify against the artifact, not against our own record of what we did.
    if ! xcrun stapler validate "$dmg"; then
        log_error "the stapled ticket does not validate"
        exit 1
    fi
    # `--type install` is the disk-image assessment; the default (`execute`)
    # answers a different question and passes on things Gatekeeper would block.
    if ! spctl -a -vvv --type install "$dmg" 2>&1 | sed 's/^/    /'; then
        log_error "Gatekeeper rejects the disk image"
        exit 1
    fi

    log_success "Notarized and stapled: $dmg"
}

# Staple the notarization ticket into the .app as well as the .dmg.
#
# The .dmg is what a human downloads; the .app inside it is what the *updater*
# ships (as a tarball, below), and `stapler staple <dmg>` staples the disk image
# only. A ticket is looked up by the code signature's cdhash, and the notary
# service issues one covering every signed item in the submission — so the .app
# that was inside the .dmg we just submitted has a ticket waiting, and this is
# the call that fetches and attaches it.
#
# Without it an updated app has to reach Apple on first launch to be assessed.
# That is exactly the machine-on-a-plane failure the .dmg's staple exists to
# prevent, arriving through the other door.
staple_app() {
    local app="$1"

    log_info "Stapling the notarization ticket into $(basename "$app")"
    if ! xcrun stapler staple "$app"; then
        log_error "could not staple the ticket into the .app"
        log_error "(the .dmg is notarized, so the ticket exists — this is a lookup, not a submission)"
        exit 1
    fi
    if ! xcrun stapler validate "$app"; then
        log_error "the .app's stapled ticket does not validate"
        exit 1
    fi
    log_success "Stapled $(basename "$app")"
}

# ---------------------------------------------------------------------------
# The updater payload (#308)
# ---------------------------------------------------------------------------

# Build and minisign the `.app.tar.gz` the in-app updater downloads.
#
# **Why this is not `bundle.createUpdaterArtifacts: true`.** That flag does
# produce a `.app.tar.gz` plus a `.sig` — but it produces them *inside*
# `cargo tauri build`, from the `.app` as it exists at that moment, which is
# before this script stamps CFBundleVersion, before it signs, and before it
# staples. The tarball would therefore carry a DIFFERENT artifact from the one
# in the .dmg: same release, same name, `CFBundleVersion` still holding the
# marketing version, no staple. A mislabelled artifact is the failure
# `release.yml`'s tag assertion exists to prevent, and shipping it as the update
# payload would put it on every machine rather than in one download.
#
# It is the same ordering argument the .dmg already lost: `make_dmg` uses
# `hdiutil` here rather than `--bundles dmg` because the CLI would package the
# app before the stamp. This is that argument a second time, and the answer is
# the same one.
#
# The flag has a second cost worth recording: with it set, `tauri-cli` **errors**
# when `TAURI_SIGNING_PRIVATE_KEY` is unset ("A public key has been found, but
# no private key"), which would fail CI's unsigned bundle job on every PR.
#
# The mechanism is unchanged from what #308 specified — minisign, through the
# pinned Tauri CLI's own signer, with the key already in `release.yml`'s job
# env. Only the moment moves.
make_updater_archive() {
    local app="$1" marketing_version="$2" build_number="$3"

    local product out_dir archive
    product="$(basename "$app" .app)"
    out_dir="$(dirname "$app")"
    # Versioned like the .dmg. The updater does not care what the file is
    # called — it reads the URL out of `latest.json` — but a release whose two
    # artifacts are named on different schemes is a release someone has to
    # decode.
    archive="$out_dir/${product}-${marketing_version}.app.tar.gz"

    if [[ -z "${TAURI_SIGNING_PRIVATE_KEY:-}" ]]; then
        log_error "the updater payload needs the minisign signing key: TAURI_SIGNING_PRIVATE_KEY unset"
        log_error "source it from Doppler solador/prd (#305), or drop --sign to build an unsigned bundle"
        exit 1
    fi
    # Empty rather than unset, deliberately. `cargo tauri signer sign` reads
    # this from the environment. With it *unset*, tauri-cli prompts on a
    # terminal but, when stdin is not one (a runner), assumes an empty password
    # on its own (`helpers/updater_signature.rs`, 2.12.1); an encrypted key then
    # fails with a wrong-password error either way. Exporting it makes the
    # behaviour identical on a terminal and off one: no prompt, an immediate
    # failure that says so.
    export TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}"

    # Delete first, so "it exists afterwards" means THIS build made it — the
    # same reason `build_bundle` removes the .app before bundling.
    rm -f "$archive" "$archive.sig"

    log_info "Building $archive"
    # The archive's single top-level entry must be `<product>.app`: the plugin
    # extracts every entry with its FIRST path component stripped and renames
    # the result over the installed bundle (tauri-plugin-updater 2.10.1,
    # `install_inner`). `-C` to the parent is what produces that shape.
    #
    # `--no-mac-metadata` / COPYFILE_DISABLE: without them bsdtar adds an
    # AppleDouble `._` sibling for every file carrying an extended attribute,
    # which the plugin would faithfully extract into the installed bundle.
    # Tauri's own tar (the Rust `tar` crate) writes no xattrs at all, so this
    # keeps the archive byte-comparable with what the bundler would have made.
    if ! ( cd "$out_dir" && COPYFILE_DISABLE=1 tar --no-mac-metadata -czf "$archive" "$product.app" ); then
        log_error "could not build the updater archive"
        exit 1
    fi

    # Assert the archive really contains THIS build's app, not a leftover.
    # Reading the version back out of the artifact is the same standard
    # `assert_plist_key` holds the bundle to — and here it also proves the
    # ordering, because an archive made before the stamp carries the marketing
    # version in CFBundleVersion and would fail this line.
    local extracted archived_version archived_build
    extracted="$(mktemp -d)"
    if ! tar -xzf "$archive" -C "$extracted" "$product.app/Contents/Info.plist"; then
        log_error "the updater archive has no $product.app/Contents/Info.plist — wrong archive shape"
        rm -rf "$extracted"
        exit 1
    fi
    archived_version="$(plutil -extract CFBundleShortVersionString raw -o - "$extracted/$product.app/Contents/Info.plist" 2>/dev/null || true)"
    archived_build="$(plutil -extract CFBundleVersion raw -o - "$extracted/$product.app/Contents/Info.plist" 2>/dev/null || true)"
    rm -rf "$extracted"
    if [[ "$archived_version" != "$marketing_version" || "$archived_build" != "$build_number" ]]; then
        log_error "the updater archive carries version '${archived_version:-<missing>}' build '${archived_build:-<missing>}', expected '$marketing_version' / '$build_number'"
        log_error "(the archive was made before the CFBundleVersion stamp — see this function's header)"
        exit 1
    fi
    # And that the signature travelled with it. `_CodeSignature/CodeResources`
    # is a plain file inside the bundle, so tar carries it; its absence means
    # the archived app is unsigned and every install would be a downgrade in
    # trust.
    if ! tar -tzf "$archive" | grep -q "^$product.app/Contents/_CodeSignature/CodeResources$"; then
        log_error "the updater archive carries no code signature"
        exit 1
    fi
    log_success "Archived $marketing_version (build $archived_build), signed"

    # minisign, through the pinned CLI's own signer — the same code path
    # `createUpdaterArtifacts` would have used, and the same key. Output
    # discarded: it prints the signature (public, but noise) and the key's
    # location.
    if ! cargo tauri signer sign "$archive" >/dev/null; then
        log_error "could not sign the updater archive with the minisign key"
        exit 1
    fi
    if [[ ! -s "$archive.sig" ]]; then
        log_error "the signer reported success but produced no $archive.sig"
        exit 1
    fi

    log_success "Updater payload: $archive (+ .sig)"
}

# ---------------------------------------------------------------------------

ensure_project_root

if [[ "$WANT_BUNDLE" != true ]]; then
    build_with_cargo
    exit 0
fi

case "$(uname -s)" in
    Darwin)
        build_bundle
        ;;
    MINGW*|MSYS*|CYGWIN*)
        # Git Bash / MSYS — what `shell: bash` on a windows-* runner is, and
        # the only bash a Windows machine is expected to carry (#341).
        build_bundle_windows
        ;;
    *)
        # Linux packaging is #15's, and it has no bundler configured here
        # yet. Loud, never silent: a release build that quietly degrades to a
        # bare binary is a release nobody can install.
        if [[ "$BUNDLE_REQUESTED" == true ]]; then
            log_error "--bundle is macOS/Windows-only today (Linux packaging is #15) — nothing to bundle on $(uname -s)"
            exit 1
        fi
        log_warning "Bundling is macOS/Windows-only today (Linux packaging is #15) — building the bare $CARGO_PROFILE binary instead"
        build_with_cargo
        ;;
esac
