# Secrets and credentials

This repository stores **no credentials**. Nothing here is a secret, and there
is no `.env` to fill in.

Two different things get called "secrets" below, and keeping them apart is the
whole point of this document:

- **Runtime credentials** — the tokens *you* give the app so it can read your
  GitHub (the Repos and Runners token, a separate billing token, and a personal Copilot token), Neon, Sentry, Vercel and Azure accounts. These live in your OS
  credential store. The app never writes them to disk.
- **Build-time configuration** — optional environment variables the
  maintainer's *release* build uses. Everything else builds without them.

## Runtime credentials

Entered in **Settings**, stored in the OS credential store (Keychain on macOS,
Credential Manager on Windows), never in `store.json`.

| Credential | Panel | Scope needed |
|---|---|---|
| GitHub fine-grained PAT | Repos, Runners | read: Actions, Contents, Issues, Pull requests; org: Projects (READY column), Self-hosted runners |
| Per-host bearer token | Hosts, Containers | whatever the agent was installed with |
| GitHub fine-grained PAT, **billing** (`actions_billing_token`) | Actions billing | resource owner the organization; Organization permissions: **Administration: read** only; created by an org admin. Its own item: the Repos / Runners token above never carries it |
| Neon API key | Usage | organization-scoped |
| Sentry auth token | Usage, Sentry Crons | `org:read` only |
| Vercel API token | Usage | read |
| Anthropic Admin API key (`sk-ant-admin…`) | AI Usage (Anthropic source) | Admin API, read here only for `GET /v1/organizations/analytics/cost`. Only a Console organization can create one. |
| OpenAI Admin API key | AI Usage (OpenAI source) | read here only for `GET /v1/organization/costs` |
| GitHub fine-grained PAT, **Copilot personal** (`copilot_personal_token`) | AI Usage (GitHub Copilot source) | for **Billed to you**: resource owner your own account, User permissions: **Plan: read** only, read here only for `GET /users/{username}/settings/billing/{ai_credit,premium_request}/usage` (what is billed to you personally). For **Personal**: no permission named for Copilot or billing (a token whose resource owner is the employer that assigns the seat has been read), read here only for `GET /copilot_internal/user` (your own plan or employer-seat limit; an endpoint GitHub does not document, asked for with this token as a bearer header and nothing else). Each request is made only while its part is ticked, and both go to `api.github.com` only. Its own item. **The account name is permanent once shipped** |
| OpenClaw bearer + device key | OpenClaw | gateway-dependent |

An Admin API key can do far more than Solador asks of it, and neither vendor
offers a narrower one for cost reporting. Solador sends each only to that
vendor's own endpoint.

The GitHub Copilot source's **organization** part owns no credential: it reads
`actions_billing_token` and the Actions billing organization on every pass and
keeps neither, so ticking it needs Actions billing set up, and removing it never
touches that token. Only its two **personal** parts, Personal (the seat) and
Billed to you, hold a key, and they share it (`copilot_personal_token` above):
the source's only typed key, kept while either part is ticked.

### Borrowed sign-ins (read, never stored)

The **plan limits** on the AI Usage tile are off until you pick
**Plan limits** in that source's steps (Settings → Sources → Add source) and
press Finish, or tick it on an added source's page and press **Save changes**. While one is on, each time Solador reads the plan it
reads that tool's *own* saved sign-in, sends one read-only request, and drops
the token. Once it has heard from a host whose agent has a current reading of the
same subscription, it makes no such read until that one is out of date. Before the
host has answered, as at launch, it may read once. Nothing is copied into
Solador's credential store, and the sign-in is never written, refreshed or rotated.

Solador also reads which account each sign-in belongs to, so one account's
figures are not shown as another's, as far as the files can tell.
Claude Code keeps its sign-in apart from its profile, `~/.claude.json` (on a
Mac, usually in a keychain item), so Solador can only go by the account that profile
names. It looks before and after each request, and about once a minute in
between while the provider is on; a look alone sends nothing and never opens the
keychain. A file caught half-written is read again (up to three tries, 50 ms apart) before it
counts as unreadable. It reads two IDs per tool:

- **Claude Code:** the account ID and organization ID (`accountUuid` and
  `organizationUuid` in `~/.claude.json`, where the plan's name is too).
- **Codex:** the account ID (`tokens.account_id` in `auth.json`) and the user ID
  inside that file's `id_token`.

Each pair is hashed on this machine and dropped. Only the one-way hash is kept,
in `plan-schedule.json` beside `store.json`, with when it was first seen, and
turning the provider off removes both. The app sends neither the hash nor the IDs
anywhere, except that Codex's account ID goes to ChatGPT with the request, as
Codex sends it itself. The IDs, and the email in the `id_token`, are never stored
or logged.

| Sign-in read | Where | Sent to |
|---|---|---|
| Claude Code | macOS keychain item `Claude Code-credentials` or `~/.claude/.credentials.json`, whichever sign-in expires later | `api.anthropic.com/api/oauth/usage` |
| Codex | `$CODEX_HOME/auth.json`, else `~/.codex/auth.json` | `chatgpt.com/backend-api/wham/usage` |

If macOS's keychain prompt is refused, the keychain is not asked again until the
part is turned off and on, or the app or agent restarts. A sign-in in
`~/.claude/.credentials.json` goes on being read meanwhile.

**A host's agent can read the same two sign-ins**, its own user's, and only where
its env file says so: `SOLADOR_AGENT_PLAN_USAGE=claude,codex`, unset by default,
is that host's opt-in and has nothing to do with the app's. It uses the same code
(`crates/subscription`), files, endpoints and rules: one read when it starts, one
every 15 minutes after that, and one within a minute of another account signing
in. A `429` puts an account's next read off, across a restart too. With
`install.sh --login-user` (#962) a helper in the desktop session does that reading
and waits out the 15 minutes across its restarts, and keeps the last figures in a
0600 hand-off file for the daemon; the token and IDs never enter it. What
differs is what leaves: the figures, the plan's name and the one-way hash are
served at `GET /v1/plans` to whoever holds that agent's bearer token. The token,
the IDs and the email are not. The hash and the read schedule are kept in
`solador-agent.plan-schedule.json` beside the env file. Turning one provider off
clears its part at the agent's next start, and turning both off removes the file. Details:
`agent/README.md`, "Plan limits".

There is a test asserting the settings file holds no secret material, and the
Azure blob client strips URLs out of transport errors on purpose — a SAS is a
query string, and error text gets pasted into issues.

**Azure Cost has no stored credential at all.** The panel mints a short-lived,
container-scoped, read-only SAS per poll by shelling out to the Azure CLI
(`az`, signed in as you), and stores nothing. It needs `az` installed and
`az login` done; the storage account and container are ordinary settings.

## Build-time configuration

All **optional**, all read from the **environment**. No build script knows where
they come from, and no contributor needs to. The table is the list — do not
count them in prose here, because the count is what went stale last time.

| Variable | Needed for | Without it |
|---|---|---|
| `SENTRY_DSN` | where opt-in crash reports go — see below | The crash reporter is a silent no-op: nothing is sent, nothing errors. This is the normal state of any build you compile yourself. |
| `DEVELOPMENT_TEAM` | picking a specific Apple signing team | `./dev run` signs with any installed Apple Development identity; with none installed it runs ad-hoc and the keychain prompts on every rebuild (see app/README.md, "Signing for ./dev run"). `./dev build` works either way. |
| `APPLE_ASC_KEY_ID`, `APPLE_ASC_ISSUER_ID`, `APPLE_ASC_KEY_BASE64` | notarizing a build (`./dev build --notarize`; `release.yml` for a release) | The build **fails before submitting** and names which of the three is unset. Everything short of notarization — including `--sign` — works without them. |
| `APPLE_SIGNING_IDENTITY` | overriding which certificate signs | The identity is resolved from the keychain by the prefix `Developer ID Application`. Only needed where that is ambiguous or absent (CI). |
| `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | minisigning the updater payload (`./dev build --sign`, `--notarize`; and `release.yml`'s two legs, the Windows one which minisigns the Authenticode-signed installer, #705) — Doppler `solador/prd` (#305) | `./dev build --sign` fails in `make_updater_archive`, after the bundle is signed. The password must be *set*: empty is valid only for an unencrypted key (say so with `TAURI_SIGNING_PRIVATE_KEY_PASSWORD=""`), and the `prd` key needs its password — `release.yml`'s preflight requires it non-empty. The raw signer would prompt on a tty for an unset password; `build.sh` substitutes empty, so the observable failure is a wrong-password error, late. Unset is what an `--only-secrets` list missing the name looks like. Plain `./dev build` never needs either, and neither does `./dev publish` (#926): `release.yml` fails closed on an empty one, after the tag is pushed. |

Nothing in the day-to-day loop needs any of them: `./dev`, `./dev test`,
`./dev lint` and `./dev build` all work on a clean clone with none of them set.
`./dev publish` is not an exception any more (#926): it mints and pushes the
tag and reads none of them, so it needs no Doppler. Until #926 its pre-flight
checked `SENTRY_DSN` and the `TAURI_SIGNING_PRIVATE_KEY` / `_PASSWORD` pair
**before the mint**, so a missing one cost a re-run and never a pushed tag
(#402); that gate is gone. A release's credentials are `release.yml`'s, from the
`prd` environment, and a missing or empty one fails its preflight **after the
tag is pushed**: fix the secret and re-run that workflow run, and the tag is
reused. What stays local is `./dev build --release --notarize`, the signed,
notarized, stapled `.dmg` with no tag: the three `APPLE_ASC_*` values are
checked by `build.sh` before it submits for notarization. The recipe an
operator uses for that build, sourcing all of them from Doppler
into that one process tree and nowhere else (`--no-fallback`, because by
default `doppler run` also writes an encrypted fallback copy of every fetched
secret under `~/.doppler/`):

```sh
doppler run --project solador --config prd --no-fallback \
  --only-secrets SENTRY_DSN,APPLE_ASC_KEY_ID,APPLE_ASC_ISSUER_ID,APPLE_ASC_KEY_BASE64,TAURI_SIGNING_PRIVATE_KEY,TAURI_SIGNING_PRIVATE_KEY_PASSWORD \
  -- ./dev build --release --notarize
```

That `--only-secrets` list is the whole set: `v2026.9.8` (2026-09-11) was cut
with the two `TAURI_SIGNING_*` names missing from it, and found out after the
tag, the build, the notarization and the staple (#402).

When using the shared local Sassy Dog signing keychain, follow
[Every notarized build](#every-notarized-build) below. It unlocks the
keychain for that build and locks it again on exit.

### Crash reporting is opt-in and off by default

`crates/crashreport` (#309) carries the Sentry SDK and installs a panic hook —
but **only** when both of these are true, checked in this order:

1. The operator has ticked **Settings → Privacy → Crash Reporting**. It is off
   in a fresh store and off in every store written before the feature existed.
   The toggle is the *only* opt-in: a DSN being compiled in is not consent, a
   release build is not consent, and neither ever becomes consent.
2. This build was compiled with `SENTRY_DSN`.

Anything else — including "the setting could not be read" — starts no client,
installs no panic hook, and reaches no network code. Turning the toggle **off**
takes effect immediately; turning it **on** takes effect at the next launch, and
that page says which of those states it is in rather than implying the
switch did more than it did.

`SENTRY_DSN` is read at **compile** time, and a `SENTRY_DSN` in your shell at
*run* time is deliberately ignored — an environment variable that could redirect
someone's crash reports to a third party is not a thing to leave lying around.
`release.yml` sets it from the `prd` environment's secrets and its preflight
fails closed on an empty one — so a release carries a DSN or does not happen.
(`scripts/publish.sh` stopped reading it in #926, along with `--skip-sentry`.)

**What a report may contain** is an allow-list, not a blocklist — see
`crates/crashreport/src/scrub.rs`. The event is rebuilt from a fixed set of
fields rather than edited, so `server_name` (the machine's hostname), `user`,
`request`, breadcrumbs, tags, extra, contexts, loaded modules, absolute paths,
source lines and local variables are gone by construction; the free text that
does survive (the panic message, symbol and file names) is then held to a
positive word rule that redacts addresses, URLs, host names, paths and
token-shaped strings. **No credential is ever collected in the first place** —
tokens live only in the OS credential store, and nothing puts one on an event.

> Do not confuse any of this with `crates/usage/src/sentry.rs`, which shares
> only a vendor name: that one *reads* Sentry's REST API for the Usage and
> Sentry Crons panels using the `org:read` token in the table above. It reports
> nothing, and it has no DSN.

### Locally — direnv

`.envrc` is committed and holds no values; it sources `.envrc.local`, which is
gitignored. Put real values there:

```bash
# .envrc.local
export SENTRY_DSN="https://…@….ingest.sentry.io/…"
export DEVELOPMENT_TEAM="XXXXXXXXXX"
# NOT the updater signing key pair: TAURI_SIGNING_PRIVATE_KEY and its password
# reach `./dev build --release --notarize` through the `doppler run
# --only-secrets` recipe above, scoped to that one process tree, rather than sitting in a file direnv exports
# into every shell opened in this checkout.
```

Then `direnv allow` once. If you pull `SENTRY_DSN` or `DEVELOPMENT_TEAM` from
a secret manager, do that in `.envrc.local` too — the build scripts never see
the difference. The release inputs (the signing pair, the `APPLE_ASC_*` triple)
go through the `doppler run` recipe above instead.

### Locally — the notarized build

`./dev build --release --notarize` needs exactly one
`Developer ID Application` identity in a keychain, and `build.sh` manages no
keychains: it resolves whatever is already there by that prefix (two matches is
refused). CI imports the identity into a throwaway keychain
(`release.yml`, "Import the signing certificate into a temporary keychain");
on a maintainer's Mac, Solador, Platform and other trusted local builds
share the operator's `~/Library/Keychains/sassy-dog-signing.keychain-db`.
Keep `login` as the default. CI continues to use its temporary keychain.
Apple Distribution, App Store Connect and updater keys have separate roles.

Check `security find-identity -v -p codesigning` and
`security list-keychains -d user` first. If the identity already exists,
skip creation and import. An older Mac may call the same keychain
`solador-signing.keychain-db`. Use its actual path until the operator has
renamed it and verified the search list. Never import a duplicate.

On a new Mac, the existing source is Doppler `solador/prd`. The .p12 and
its password are `APPLE_DEVELOPER_ID_APPLICATION_CERT_BASE64` and
`APPLE_DEVELOPER_ID_APPLICATION_CERT_PASSWORD`. The local keychain uses
`APPLE_KEYCHAIN_PASSWORD`, separate from the Mac login password. Retain the
existing secret permissions. Other projects can use the unlocked identity
without receiving these secrets. Run setup in a private, trusted session
without shell tracing. The setup tools take passwords on the command line.

1. **Create the keychain.** One `doppler run` pulls the three values into one
   process tree, decodes the .p12 into a private temp dir that is removed on
   exit, creates and unlocks the keychain, imports the identity, lets codesign
   use the key without a prompt, and adds the keychain to the search list:

   ```sh
   doppler run --project solador --config prd --no-fallback \
     --only-secrets APPLE_DEVELOPER_ID_APPLICATION_CERT_BASE64,APPLE_DEVELOPER_ID_APPLICATION_CERT_PASSWORD,APPLE_KEYCHAIN_PASSWORD \
     -- bash -c '
       set -euo pipefail
       KC="$HOME/Library/Keychains/sassy-dog-signing.keychain-db"
       test ! -e "$KC" && test ! -L "$KC" || exit 1
       created=no
       cleanup() {
         rc=$?
         if [ "$created" = yes ]; then
           security lock-keychain "$KC" || { echo "Relock failed" >&2; if [ "$rc" = 0 ]; then rc=1; fi; }
         fi
         rm -rf "$dir" || { echo "Temporary certificate cleanup failed" >&2; if [ "$rc" = 0 ]; then rc=1; fi; }
         exit "$rc"
       }
       dir="$(mktemp -d)"
       trap cleanup EXIT
       chmod 700 "$dir"
       ( umask 077; printf "%s" "$APPLE_DEVELOPER_ID_APPLICATION_CERT_BASE64" | base64 --decode > "$dir/cert.p12" )
       # create, no auto-lock timeout, unlock
       security create-keychain -p "$APPLE_KEYCHAIN_PASSWORD" "$KC"
       created=yes
       chmod 600 "$KC"
       security set-keychain-settings "$KC"
       security unlock-keychain -p "$APPLE_KEYCHAIN_PASSWORD" "$KC"
       # import, then let codesign use the key without a prompt
       security import "$dir/cert.p12" -k "$KC" -P "$APPLE_DEVELOPER_ID_APPLICATION_CERT_PASSWORD" \
         -T /usr/bin/codesign -T /usr/bin/security -f pkcs12
       security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$APPLE_KEYCHAIN_PASSWORD" "$KC" >/dev/null
       # Check that creation added the new keychain to the user search list.
       security list-keychains -d user | grep -Fq "$KC"
     '
   ```

   `set-keychain-settings` with no flags means no timeout: a locked keychain
   fails `codesign`, and the build is long.
2. **Install Apple's G2 intermediate into the login keychain** (below). This is
   the step that is easy to miss.
3. **Prove it.** `security find-identity -v -p codesigning` must list exactly
   one `Developer ID Application` identity, and a throwaway signature must
   verify. For this one-time test, enter the dedicated keychain password
   locally when prompted.

   ```sh
   (
     set -eu
     KC="$HOME/Library/Keychains/sassy-dog-signing.keychain-db"
     trap 'security lock-keychain "$KC"' EXIT
     security unlock-keychain "$KC"
     mkdir -p tmp
     probe=$(mktemp -d tmp/sign-probe.XXXXXXXX)
     cp /usr/bin/true "$probe/true"
     codesign --force --timestamp --options runtime \
       --sign "Developer ID Application" "$probe/true"
     codesign --verify --strict "$probe/true"
     codesign -dvv "$probe/true" 2>&1 | grep '^Authority='
     rm "$probe/true"
     rmdir "$probe"
   )
   ```

   The chain reads `Developer ID Application` → `Developer ID Certification
   Authority` → `Apple Root CA`.

#### The G2 intermediate, and the symptom of its absence

The leaf is issued by `Developer ID Certification Authority` (`OU=G2`). macOS
ships only the older G1 intermediate in its system roots, so after the import
`find-identity -v` lists **0 valid identities**. Fetch G2, check that it chains
to the system's `Apple Root CA`, and import it into the **login** keychain:

```sh
d="$(mktemp -d)"
curl -fsS -o "$d/g2.cer" https://www.apple.com/certificateauthority/DeveloperIDG2CA.cer
openssl x509 -inform der -in "$d/g2.cer" -out "$d/g2.pem"
security find-certificate -a -c "Apple Root CA" -p \
  /System/Library/Keychains/SystemRootCertificates.keychain > "$d/root.pem"
openssl verify -CAfile "$d/root.pem" "$d/g2.pem" \
  && security import "$d/g2.cer" -k ~/Library/Keychains/login.keychain-db
rm -rf "$d"
```

Putting G2 only in the signing keychain made `find-identity -v` report the
identity valid, **but `codesign` still failed**:

```
Warning: unable to build chain to self-signed root for signer "Developer ID Application: Sassy Dog Enterprises LLC (<TEAM_ID>)"
…: errSecInternalComponent
```

It signed only once G2 was **also** in the login keychain. That was observed
from a shell whose `launchctl managername` is `Background` (an agent session);
an Aqua Terminal session was not tested, where the signing keychain alone may
suffice. If you see `errSecInternalComponent` on an identity `find-identity`
calls valid, check the login keychain for G2, then check that the signing
keychain is unlocked.

#### Every notarized build

Only sign reviewed code. Run one signing operation at a time. Start with
the shared keychain locked. The following command passes its password
directly to macOS, excludes it from the build environment and locks the
keychain again even if the build fails. It uses the Python 3 supplied with
the Xcode command line tools. Adjust the path for an older local name.

```sh
doppler run --project solador --config prd --no-fallback \
  --only-secrets APPLE_KEYCHAIN_PASSWORD,SENTRY_DSN,APPLE_ASC_KEY_ID,APPLE_ASC_ISSUER_ID,APPLE_ASC_KEY_BASE64,TAURI_SIGNING_PRIVATE_KEY,TAURI_SIGNING_PRIVATE_KEY_PASSWORD \
  -- /usr/bin/python3 -I - <<'PYTHON'
import ctypes as c, os, subprocess
pw = os.fsencode(os.environ.pop("APPLE_KEYCHAIN_PASSWORD"))
kc = os.path.expanduser("~/Library/Keychains/sassy-dog-signing.keychain-db")
security = c.CDLL("/System/Library/Frameworks/Security.framework/Security")
keychain, status = c.c_void_p(), c.c_uint32()
if security.SecKeychainOpen(os.fsencode(kc), c.byref(keychain)):
    raise SystemExit("Cannot open signing keychain")
if security.SecKeychainGetStatus(keychain, c.byref(status)) or status.value & 1:
    raise SystemExit("Expected a locked signing keychain")
if not pw or security.SecKeychainUnlock(keychain, len(pw), pw, True):
    raise SystemExit("Cannot unlock signing keychain")
try:
    del pw
    subprocess.run(["./dev", "build", "--release", "--notarize"], check=True)
finally:
    if security.SecKeychainLock(keychain):
        raise SystemExit("Lock the signing keychain manually")
PYTHON
```

The notarization wait is up to **60 minutes** (`notarytool submit --wait
--timeout 60m`). If it runs out while Apple still reports `In Progress`, the
build exits non-zero and prints the submission id; locally, do **not**
resubmit. Finish with `xcrun notarytool wait <id>` using the `APPLE_ASC_*` key, then
`xcrun stapler staple`, `xcrun stapler validate` and `spctl -a -vvv --type
install` on the `.dmg`. That yields a notarized `.dmg` only: the build stopped
before stapling the `.app` and before making the updater payload
(`Solador-<version>.app.tar.gz`), and there is no standalone command for the
latter, so staple the `.app` with `xcrun stapler staple` too and treat the
local build as having no updater payload; the terminal message says both. On CI
(`GITHUB_ACTIONS=true`) none of these steps can be followed, because the runner
and its `.dmg` are gone when the job ends and the release also needs the
stapled `.app` and the updater payload the build never got to make: the message
says that and the remedy is re-running the release job, which is a fresh
submission. A non-zero
`notarytool` exit with Apple reporting `Accepted` continues to the staple with
a warning, and `Invalid` / `Rejected` fails with Apple's log.

#### Lock the shared identity after use

Deleting Solador does not retire the organization's Developer ID. Leave
the shared keychain and the public G2 intermediate in place. Any process
running as you while this keychain is unlocked may sign as Sassy Dog
Enterprises LLC. The import above also leaves the key potentially
exportable. With no timeout the keychain can stay unlocked until logout
or reboot after an interrupted session. To close that window manually,
run `security lock-keychain ~/Library/Keychains/sassy-dog-signing.keychain-db`.

### In CI — workflow secrets

A release workflow sets them from `secrets.*`:

```yaml
env:
  SENTRY_DSN: ${{ secrets.SENTRY_DSN }}
  DEVELOPMENT_TEAM: ${{ secrets.APPLE_TEAM_ID }}
```

**Deliberately not in `ci.yml`.** That workflow references **zero** secrets, and
that is a security property rather than an oversight: this repository is public,
so a fork's pull request runs CI, and a secret reachable from a fork PR is a
secret you have given away. `ci.yml` builds and tests — neither needs one.
Signing and releasing belong in workflows that do not run on `pull_request`.

Exactly three workflows hold a credential, and every job that does declares
`environment: prd`. **`prd` has no required reviewer (#749): pushing the tag is
the approval.** Two repository settings (not files) stand in its place. The
deployment policy is tag-only (`v*` for the cockpit's train and `agent-v*` for
the agent's, which the live policy lists since #492 step 6), so nothing on `main` or on a fork can
reach one. And a tag ruleset named "release tags" (id 26979876, active) covers
`refs/tags/v*` and `refs/tags/agent-v*` and restricts creating, updating and
deleting them to the repository admin role, so pushing a new release tag (the
approval) is admin-only, a release tag cannot be moved, and an `agent-v*` tag
cannot be deleted. The ruleset does **not** gate entry to `prd`: a dispatch or
re-run at an existing tag, or a hand-published draft, reaches it for any account
with write access. That is accepted while the admin is the only collaborator;
docs/AGENT-DISTRIBUTION.md §5 states it in full, including what to do before
anyone else is granted write access:

- `release.yml`, on a `v*` tag push (the cockpit's train): the Apple and Tauri
  updater secrets for the macOS leg, `SENTRY_DSN` for both cockpit legs, and
  the `AZURE_CLIENT_ID` / `AZURE_TENANT_ID` / `AZURE_SUBSCRIPTION_ID`
  identifiers the Windows leg's federated Trusted Signing login is minted from.
  Both of its jobs. It has no agent leg since #491.
- `release-agent.yml`, on an `agent-v*` tag push (the agent's train): its
  `publish` job reads `SOLADOR_AGENT_SIGNING_PRIVATE_KEY` to sign the agent's
  four binaries. Its `build` and `verify` jobs hold nothing.
- `publish-agent-feed.yml`, dispatched from the tag by `release-agent.yml`'s
  `feed` job once the release is public (#757; a `uses:` call does not give a
  called job `prd`'s secret), and on `release: published` / a manual
  `workflow_dispatch` for a release published by hand or a replay: its `agent-feed` job reads `SOLADOR_AGENT_SIGNING_PRIVATE_KEY` — the same
  key, no new scope — to sign `agent-latest.json`, which cannot be signed at
  build time because it is assembled from a public release's download URLs
  (#391, moved here by #491). Its `agent-eligibility` job reads nothing. A
  manual replay has to run *from* the tag, not from `main` with a tag typed in.

`publish-feed.yml` (the cockpit's `latest.json`) holds no credential and has no
allowance in the guard. The same goes for the jobs #749 added so that a tag push
publishes its own release: `release.yml`'s last job (a call to `publish-feed.yml`
with `publish: true`), and `release-agent.yml`'s `publish-release` (`gh release
edit` with the workflow token) and `feed` (`actions: write` and `contents: read`, dispatching and watching
`publish-agent-feed.yml`) jobs declare no environment and read no secret. The guard refuses a secret in
the latter two (`secrets-guard-test.sh` proves it); for `release.yml`, which it
allows by file, that rests on review.

`ci.yml`'s `secrets-guard` job (`scripts/secrets-guard.sh`) asserts this rather
than trusting it: any secret reference outside `release.yml`, or outside the two
allowed `file:job` pairs (`release-agent.yml:publish`,
`publish-agent-feed.yml:agent-feed`), or in either of those jobs without its
`environment: prd` line, fails CI; and a tree missing either scoped file is
refused rather than read as clean, per pair. `scripts/secrets-guard-test.sh`
runs those mutations against each pair on every PR. The same job asserts the
other deliberate absence in this area, that `agent/` does not resolve the feed
producer `crates/updatefeed` (`scripts/agent-deps-guard.sh`).

### The agent's two signing keys: active and standby (#393)

The agent binary's updater (`solador-agent update`) trusts **two** public keys
compiled in at build time, so that losing or burning the active key is a
release rather than a recall (`docs/AGENT-DISTRIBUTION.md` §5). The two halves
of each key live in different places on purpose, and this table is the
authority on where:

| Key | Public half (committed) | Private half (Doppler, the source of truth) | Synced to GitHub | Read by |
|---|---|---|---|---|
| **Active** | `agent/release-signing-key.pub` (id `B2E5C62B763FD2C4`) | project `solador`, config **`prd`**, secret `SOLADOR_AGENT_SIGNING_PRIVATE_KEY` | the repo's **`prd` environment** (environment-scoped sync, live since 2026-08-15) | `release-agent.yml` → `publish`; `publish-agent-feed.yml` → `agent-feed` |
| **Standby** | `agent/release-signing-key-next.pub` (written by the custody script; committed by the operator — until then a build is a one-key trust set) | project `solador`, config **`custody`**, secret `SOLADOR_AGENT_SIGNING_STANDBY_PRIVATE_KEY` | **nowhere** — the config has no integration, by design | nothing, until a rotation is separately authorised |

**Why a config that syncs nowhere.** Every value in a synced config reaches a
GitHub secret, and a GitHub secret is reachable by any job that declares the
right `environment:`. The standby exists precisely so that a compromise of the
routine release path does not also yield the *next* key; a standby sitting
beside the active key in `prd` would be one credential with two names. So the
standby is never in a synced config, never in `vars.*`, never in a
GitHub-only copy, and never a workflow input. A step in `release-agent.yml` or
`publish-agent-feed.yml` that referenced
`secrets.SOLADOR_AGENT_SIGNING_STANDBY_PRIVATE_KEY` would resolve to the empty
string (the `prd` environment does not carry it) and fail the key-shape
preflight — the guard is the sync's absence, not a naming rule.

**What was in place when the standby was designed (read on 2026-09-12; names
only, never values).** Doppler project `solador` had four configs — `dev` and
`dev_personal` (environment `dev`), `gh-actions-repo`, and `prd` (root,
locked). Only `prd` had a live GitHub Actions sync (its audit log: *Added
GitHub, Actions: Sassy-Dog / solador / prd integration*, 2026-08-15); `dev`
and `gh-actions-repo` had synced to the pre-rename repository and those
integrations were removed on 2026-07-14 and 2026-08-15; `dev_personal` had
never synced. On the GitHub side the repo had exactly one environment, `prd`,
whose 18 secret names were exactly Doppler `prd`'s, and three repository-level
secrets (`DOPPLER_CONFIG`, `DOPPLER_ENVIRONMENT`, `DOPPLER_PROJECT`). No
standby existed anywhere. `prd` is ruled out because it syncs; the `dev`
configs are ruled out because they are a different ownership axis (developer
`SENTRY_DSN`s), not custody. Hence a **new** environment, `custody`.

**What the operator creates, once** — nothing in this repository can, and the
custody script deliberately refuses to:

```sh
doppler environments create "Custody - never synced" custody --project solador   # Doppler rejects parentheses in environment names
```

That creates the environment and its root config, both named `custody`.
**Never attach an integration to it.** Confirm it syncs nowhere, before and
after provisioning:

```sh
doppler configs logs --project solador --config custody --json   # no "Added … integration" entry
gh api repos/Sassy-Dog/solador/environments/prd/secrets --jq '.secrets[].name'   # standby absent
gh api repos/Sassy-Dog/solador/actions/secrets --jq '.secrets[].name'            # standby absent
```

**Provisioning is `scripts/agent-standby-key.sh`, never a hand-run
`rsign generate`.** Run it from a checkout of the branch, signed in to Doppler
(`doppler login`) and GitHub (`gh auth status` — the org-secrets listing needs
`admin:org`), with the stock `minisign` and a Rust toolchain on `PATH` (the
pinned `rsign2` is installed with `cargo install` if missing, and the last
step is a `cargo test`):

```sh
scripts/agent-standby-key.sh            # defaults: --project solador --config custody --repo Sassy-Dog/solador
git add agent/release-signing-key-next.pub
```

What it does, and what it refuses, in order:

1. Preflight — `doppler`, `gh`, a real `minisign` (one that identifies itself
   as minisign; an `rsign` symlink would be an accept-everything verifier),
   the pinned `rsign2` (installed if missing, in a step that holds no key).
   The target config must exist, must not be `prd`, and its audit log's
   newest integration event — walked page by page to the end of the log,
   and a page that cannot be read is a refusal — must not be an *Added*.
   `set +x` is forced.
2. Looks for the standby **by name only** (`doppler secrets --only-names
   --json`). Never reads the value at this step.
3. State: secret present + public file present → **reuse**, no generation;
   secret present + file missing → **refuse** (restore the committed file
   from history, or delete the Doppler secret deliberately and re-run to mint
   a fresh pair — the script does not guess); file present + secret missing →
   **refuse** (a public key with no private half in custody is worthless;
   remove the file deliberately); neither → generate with `rsign generate -W`
   into a `mktemp -d`/`chmod 700` directory under `umask 077`, write the
   public half to `agent/release-signing-key-next.pub` with the key id (read
   out of the key **bytes**, not the comment) on line 1, and upload the
   private half with `doppler secrets set … --silent < file` — **on stdin**,
   never on argv, never printed, the CLI's own echo discarded.
4. Custody proof with the value **retrieved from Doppler** (`doppler secrets
   get --plain --raw` into the private temp dir): signs non-secret fixture
   bytes with it, verifies under the committed standby file with the stock
   `minisign` (must pass), verifies the same signature under the active key
   (must **fail** — distinct identities), and verifies an unrelated
   throwaway key's signature under the standby file (must **fail** — the
   verifier is verifying). The standby's key id must differ from the active
   key's, and the file's line-1 comment must name the id its bytes carry.
5. GitHub, by secret-name metadata (GitHub cannot return values): the standby
   must be absent from the `prd` environment, from repository secrets and
   from the organisation's secrets, and the active key must be present in
   `prd` (a warning if not — the release path looks broken). A listing that
   cannot be read is a refusal, never an "absent".
6. Every private-key copy is removed, **then** `cargo test -p solador-agent`
   runs the updater's trust-set test, so "two distinct real keys are
   embedded" is asserted by the binary that will verify under them — in a
   step that holds no secret, since a test build runs third-party build
   scripts.
7. `trap … EXIT` removes the temp directory — the generated key, the
   retrieved copy, the throwaway key, the fixture — on every exit path,
   success or failure.

A re-run is safe: it repeats 4–6 against what exists and changes nothing.
**Run it before the first `v*` tag after #393 merges**: a release cut from a
tree without `agent/release-signing-key-next.pub` ships agents with a
one-key trust set, and the rotation window §5 promises does not exist for
those hosts until they update again.
`agent/deploy/lib_test.sh` runs the whole script against a file-backed
`doppler` stub, a `gh` stub and a `cargo` recorder, with `rsign` stubbed onto
the real `minisign`, and asserts every clause above — including that the
private key appears in no output and on no argv, and that the temp directory
is empty afterwards.

**Custody and access.** The Doppler workplace owner holds both keys' private
halves; the CLI's own login is the only credential the script uses. No CI job
can read the standby, no GitHub copy exists, and adding one is a deliberate
act with a reviewer attached — which is what a rotation is. **Provisioning is
not rotation**: after this, releases still sign under the active key. The
staged rotation (ship trust in both keys → verify fleet uptake → separately
authorise the switch of `prd`'s active secret to the standby → distribute a
replacement standby) is described in `docs/AGENT-DISTRIBUTION.md` §5, and
each of its later steps is its own decision. The last of them retires the
old standby by deleting the custody secret **and** removing
`agent/release-signing-key-next.pub` before running the script again — it
refuses either half-state on its own, so a rotation is two removals, then
one run.

### Why the Apple team id is here at all

It is **not** confidential — a team id ships in the signature of every binary
Apple distributes, and you can read it out of any signed app. It lives outside
the repository because a copy of it in a build config goes stale silently.

That is also why its handling is soft: unset only stops `./dev run` narrowing
its choice of Apple Development identity to one team, never a failure. A hard requirement would make the repository
unbuildable for anyone who has not been handed a value — a real cost, to protect
something that is not protected anyway.

## Contributors

You need none of the above. `./dev`, `./dev test` and `./dev lint` work on a
clean clone with no credentials and no Azure CLI. Panels you have
not configured say so rather than failing.
