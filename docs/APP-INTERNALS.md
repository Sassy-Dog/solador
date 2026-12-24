# Solador app internals

> Moved verbatim from `AGENTS.md` (#638), which is held under the org's 32 KiB guidance budget. Edit it here; `AGENTS.md` points at this file.

## Technology Stack
- **Language**: Rust (Tauri v2, tokio, axum for the agent)
- **Frontend**: plain HTML/CSS/JS, no bundler
- **Credential storage**: OS credential store (macOS Keychain, Windows
  Credential Manager)
- **Transport**: HTTPS pinned to the agent's certificate for a paired host,
  guarded by a bearer token; Tailscale is optional. Plain HTTP/JSON still exists — the agent serves
  it unless `SOLADOR_AGENT_TLS=1` (#447) is set, which serves HTTPS instead, with a self-signed
  certificate the agent keeps for the host's lifetime, and the cockpit dials a
  host over HTTPS only once the operator has **paired** it (#448): the
  certificate is fetched, its fingerprint shown, and pinned only when the
  operator presses Trust. An unpaired host is still dialled over plain HTTP,
  but only on loopback or Tailscale (below).
  Two different defaults, deliberately: the AGENT ITSELF is plain HTTP unless
  that env var is set; `install.sh` is what opts a *fresh* install into TLS
  (capability permitting — see `docs/AGENT-DEPLOYMENT.md`), which is not the
  same claim. **Plain HTTP is protected by the network, and only two networks
  qualify (#449).** Without TLS the agent binds only the Tailscale IP and
  refuses to start without one; with TLS on and no Tailscale it binds all
  interfaces instead, an explicit `SOLADOR_AGENT_BIND` always winning. That
  exposes the authenticated agent on every network the host is on (a cloud VM's
  public interface included), so `install.sh` names the interface it bound and
  says "all interfaces" when that is the result, and the docs tell the operator
  to firewall the port or pin `SOLADOR_AGENT_BIND`. **The cockpit enforces the
  other half: it never sends the bearer token over plain HTTP to an address that
  is not loopback or Tailscale** (`crates/agentclient`'s `plain`: IPv4
  `100.64.0.0/10`, IPv6 `fd7a:115c:a1e0::/48` minus Tailscale's 4via6 prefix
  `fd7a:115c:a1e0:b1a::/64`, whose last hop can leave the tailnet in cleartext.
  It trusts the address range, not tailnet membership: `100.64.0.0/10` is RFC
  6598 CGNAT space that some ISP, hotel and VPC networks also use, so pairing is
  the stronger protection. A host name counts only if
  *every* address it resolves to does, and the connection is made to the
  addresses that were vetted, so check and connect cannot disagree; a name that
  does not resolve sends nothing). So a **paired** host uses pinned TLS, and an
  **unpaired** host is only ever dialled over plain HTTP on loopback or
  Tailscale — that, not "the token plus the pinned certificate", is the whole
  defence, and it holds for an agent listening on any interface. An unpaired
  host anywhere else is not polled and reads "unpaired, off-tailnet — pair it in
  Settings" (`Fault::PlainHttpRefused`), never *Unreachable*; Settings fixes it
  with the existing Check certificate / Trust flow.

## Key Implementation Notes

### Hosts & metrics
- Remote hosts run the Rust agent (`agent/`), polled over any address the
  cockpit can reach — Tailscale, a LAN, a VPN. A **paired** host (#448) is
  dialled over HTTPS pinned to its agent's certificate; an **unpaired** host is
  dialled over plain HTTP, and only when its address is loopback or Tailscale —
  anywhere else the cockpit sends nothing until the host is paired (#449).
- **The agent measures a GPU on a Mac and on an NVIDIA host** — IOKit through
  `crates/accelerator` (the cockpit's own reader, so a Mac host's remote card
  matches its local one) and `nvidia-smi` respectively, on a probe task off the
  1s sample path. It only knew `nvidia-smi` before 0.5.1, so every Mac host's
  Graphics card read `—`. `crates/accelerator` must not reference a symbol newer
  than the agent's macOS 11.0 floor: `kIOMainPortDefault` is 12.0, so the walk
  passes its value, `0`, instead — a check `vtool` cannot make.
- **A Mac's RAM alert follows the kernel's memory-pressure level, not used ÷
  total (#544).** macOS keeps RAM full on purpose, so `used ÷ total` left every
  healthy Mac amber. `crates/mempressure` (modelled on `crates/thermal`: one OS
  query shared by `crates/localhost` and `agent/`, no sampler dependency) reads
  `sysctlbyname("kern.memorystatus_vm_pressure_level")` — `1`/`2`/`4` map to
  normal/warning/critical, anything else or a failed read is `None` — and the
  wire carries it as `memory.pressureLevel`, an `Option<i64>` (`0`/`1`/`2`, the
  thermal encoding) omitted when unknown. **The absent key is the whole version
  check** (#378's precedent; the agent's wire-contract marker moved to 0.6.0 for
  it). `memory.pressure` (the percentage) is deliberately **not** filled from the
  level: they are different claims. Where the level is known the RAM colour and
  the host's attention follow it and the RAM thresholds do not apply; where it is
  unknown (Linux, Windows, an older agent) `used ÷ total` against the thresholds
  is unchanged. The meter's fill stays used ÷ total everywhere. The rule lives in
  `viewmodel::card` and is re-applied with the operator's limits by
  `machine_alerts::apply`, which reads the card's `memPressureLevel`.
- **Thermal pressure is measured on local and remote Macs** through the shared
  `crates/thermal` reader (`NSProcessInfo.thermalState`, available since macOS
  10.10.3, below the agent's 11.0 floor). The agent reads it each sample;
  unsupported platforms and unknown future OS states omit `cpu.thermalState`.
  Linux temperatures are not converted into a guessed pressure level. Machines
  Detail renders an unavailable state as `—`; the full host card omits its
  badge. A remote Mac needs the updated agent to begin reporting this field.
- **A host is pinned to its agent's certificate, or it is plain HTTP — never
  both, and never a fallback (#448).** `Host.tls_fingerprint` (`store.json`,
  non-secret, canonical form from `crates/certpin`) makes `Host::base_url()`
  `https://`; `None` is `http://`, so a store from before pairing polls
  exactly as it did — **on loopback or Tailscale only (#449):** the unpaired
  client (`AgentClient::new`) is built with the guard's resolver, refuses an IP
  literal that fails the rule before opening a socket, follows no redirects and
  uses no proxy (a proxy would receive the token and resolve the name where the
  guard cannot see it), and reports the refusal as `AgentError::PlainHttpRefused`,
  whose `error.kind` (`plain-http-refused`) — like the two pairing kinds — the
  dashboard paints as its own state and does not count toward "All remote hosts
  unreachable": nothing was tried, so nothing was learned about the network.
  The refusal carries its evidence (#461) — `AgentError::PlainHttpRefused(Refused)`
  holds the looked-up name and only the addresses the guard refused — and the
  shell logs one `eprintln!` line naming the host and those addresses on the
  poll that *enters* the refused state, never on later refused polls, never with
  the token (`refusal_transition` in `app/src-tauri/src/main.rs`); the card's
  words are unchanged. `AgentClient::pinned` accepts **exactly one certificate**
  (SHA-256 of the end-entity DER; a chain is refused) with no system roots and
  no hostname check — the agent's SANs are fixed at first start, so the
  certificate is the identity, not the name — and still verifies the handshake
  signature with that certificate's key, so a copy without the key fails. It
  all happens inside the handshake, so an impostor never sees the
  `Authorization` header. `https_only` plus no redirects means a pinned host is
  never dialled over `http://`, including after a failure (a `302` to `http://`
  is a downgrade the client would otherwise take itself). The rustls provider
  is `ring`, passed to the config builder explicitly — the one backend the
  workspace already resolves — never `aws-lc-rs`, whose C/cmake build the
  macOS and Windows cockpit builds should not gain. **Pairing is
  confirm-on-add**: `agentclient::probe_certificate` fetches the certificate
  without trusting it (one unauthenticated request; it also falls back to one
  plain-HTTP request to tell "no TLS" from "nothing there", which is allowed
  only because no pin exists yet), Settings shows the fingerprint, and only the
  **Trust** click puts one in the arguments of Add / Save. A probe alone
  persists nothing; an untrusted found certificate holds Add back; editing the
  address drops the answer. The one other way a pin is set is
  `solador-app host pair` (next bullet), and it keeps the same rule: the app
  pins only a fingerprint it found itself *and* the request named. Two `Fault` states — `CertificateChanged` and
  `NoTls` — are their own sentences and never `Unreachable`; the host card's
  `error.kind` tags them so the dashboard's Machines row reads `Cert changed` /
  `No TLS`, and **neither counts as "the network is down"** for the
  all-remote-hosts-unreachable hint (the machine answered, and the hint asks
  about the VPN). **Re-pair** (Settings → the host) appears only when the
  certificate changed and replaces the pin through the same probe → Trust flow.
  There is no unpin: to go back to plain HTTP, delete the host and add it again.
- **`solador-app host …` asks the running app; it never writes the store or the
  keychain itself.**
  The app's executable in a command mode (`crates/hostsetup`), dispatched on
  `main()`'s first line — before `open_store`, whose migration writes the file —
  when argv[1] is `host`/`help`/`--help`/`-h` or argv[0] is named `solador`
  (the documented symlink; on Windows `solador.exe`, a copy or hard link of
  `solador-app.exe`, since `file_stem` ignores the extension). Every request
  goes over the hand-off channel to the
  open instance (`src/handoff.rs`) — `<store dir>/run/cli.sock` on Unix, a
  named pipe on Windows (below) — which writes through `add_host_connection` /
  `save_host_connection` — the Settings form's own functions — and reloads, so
  the app stays the **only writer** of `store.json` and `secrets_v1` (no
  keychain prompts from a second binary, no clobbered store). Not running is
  exit `4` and a sentence; there is no fallback writer, by design. On Unix the
  socket's directory is `0700`, both sides refuse it otherwise, and the server
  checks the peer's uid. **On Windows the channel is a named pipe**
  (`crates/hostsetup/src/channel/windows.rs`; `channel/unix.rs` is the socket,
  and `channel.rs` the shared interface, error type and one-line exchange —
  `protocol`, `pairing` and `server` do not know which they are on): the name is
  `\\.\pipe\solador-handoff-<FNV-1a hash of the store dir>` (not a secret; the
  directory is first made absolute and normalised lexically — separators to `\`,
  trailing ones dropped but a drive root kept, case folded — so spellings of one
  directory share a pipe; junctions and 8.3 names are not resolved),
  created with an **owner-only DACL** (`D:P(A;;GA;;;<this user's SID>)`), as the
  *first* instance (`FILE_FLAG_FIRST_PIPE_INSTANCE`, so a process that took the
  name first, or a second Solador, makes the app's create fail — one log line,
  the window carries on, as for a socket bind failure) and with remote clients
  rejected. The server resolves each client's user SID
  (`GetNamedPipeClientProcessId` → process token → `TokenUser`) and drops one that
  is not this process's; **the command mode does the same to the server before it
  sends anything**, because a request carries a token. The decision is the pure
  `channel::admit_sid` (tested on every platform, with a negative control), the
  Win32 calls a thin layer around it. **No reply carries a token** on either. `host pair` probes the address
  itself, pins only if that equals `--fingerprint`, proves the token over the
  pinned connection (`/v1/health`) before saving, and reads the token from
  stdin only. `hostsetup::pairing::decide` refuses a second row for one machine
  (same address, paired or not, or the same certificate elsewhere) unless
  `--replace`, and `Pairing::confirm` asks it again under the store's lock
  just before the write, so a Settings edit during the network checks is
  refused rather than duplicated or overwritten. Both channels are exercised by
  tests in `./dev test` on macOS and by the `Windows workspace tests` job on
  Windows; **`host add --ssh` against a real Windows `ssh.exe` has not been
  observed** (CI cannot), so what the code assumes — `ssh -G` output, `host.sh`
  on stdin, `collect`'s token line, `BatchMode`/`StrictHostKeyChecking` — is
  unverified there. `host.sh` is `eol=lf` in `.gitattributes`: a CRLF checkout
  would embed it with a `\r` on every line.
- **Settings' Add Host and Save changes probe after saving, the opposite of
  `host pair` (#856).** They save first, then run the Test button's probe
  (`probe_saved_host`, the same `agent_client` and `HostKey`) and append its line
  to the status (`settings::host_saved_status`); a down host is still saved, a
  host with no stored token is not probed, and a credential store that will not
  answer says so in the poll loop's words rather than reading as "no token". The
  hand-off calls `add_host_connection` / `save_host_connection` directly, so it
  does not run this post-save probe (it proves the token before saving, through
  `host pair`'s pinned `/v1/health`).
- **`host add --ssh` is `host pair` with the fingerprint and token read over
  ssh, and it changes the host only behind a flag.** `hostsetup::remote` sends
  `crates/hostsetup/remote/host.sh` (embedded, `include_str!`) on ssh's stdin as
  `ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -T -- <target> /bin/sh -s
  -- <mode>`: `discover` (never the token), `rebind`, `install`, and `collect`,
  the one mode that prints the token, captured and never shown. The pure
  `remote::plan` decides from `discover` what must change for the address the
  app will dial (default `ssh -G`'s `HostName`; `--address` behind a
  ProxyJump) and refuses, with nothing changed, anything a flag does not
  allow: `--install` (bootstrap.sh with stdin closed, so the host generates its
  token), `--bind-all` (the "LAN too" rewrite and restart; the only way the
  command itself asks for `0.0.0.0` — a plain `--install` on a host with no
  tailnet gets the installer's own provisional wildcard, which `plan` notes
  first), `--enable-tls` (an installer re-run). It **never
  removes `SOLADOR_AGENT_REQUIRE_TAILNET`**, never rotates a token, never
  shadows another user's agent, installs no packages and never runs `sudo`: a
  system daemon's restart is printed with exit `3`. The installer runs with the
  bind/port/TLS/tailnet/release/launchd-label/plan-limits variables unset, so a login
  rc file cannot decide them. The app is asked first (exit `4` before any ssh), the agent's
  fingerprint is sent as `expectedFingerprint`, and the app's own probe still
  has to match it. **After a step, only a TLS answer at the address ends the
  wait** (15 s, `remote::SETTLE`): an agent that never gives one is its own
  failure, the change named and no add sent. Every failure after a step says
  what changed on the host, and ssh dropping (255) during a step that changes
  it says the host *may* have changed, never "could not reach". Text from the
  host is made printable before it reaches the terminal, and ssh gives up on
  a silent host (`ConnectTimeout`, `ServerAlive*`). `tests/ssh_flow.rs` runs
  the script under a stand-in ssh with `env -i` and every host command stubbed
  first on PATH, against a real hand-off server; nothing there reaches a real service manager or agent.
  `host.sh` restates where `install.sh` puts an agent and how `lib.sh` reads
  the env file, so `agent/deploy/lib_test.sh` holds it to both: the path and
  label lines word for word, `env_value` against `lib.sh`'s over one fixture,
  and the tailnet lookup run beside `install.sh`'s `detect_tailscale_ip` under
  `install.sh`'s own `pipefail`, which is what decides that a CLI that fails
  is no answer. CI selects that suite for a change on either side.
- **"Reach it on the LAN and the tailnet" is configuration, not code.**
  `SOLADOR_AGENT_BIND` is one address (`resolve_bind_host`; a list fails to
  bind), and `install.sh` writes a detected tailnet IP into the env file, so a
  cockpit off the tailnet reads `✗ not paired` at the host's LAN address and
  **Check certificate** finds nothing. The answer is TLS on,
  `SOLADOR_AGENT_BIND=0.0.0.0`, no `SOLADOR_AGENT_REQUIRE_TAILNET` (it refuses a
  wildcard: FATAL at start, a restart loop under the service manager; it is a
  deliberate tailnet-only policy, so its presence is a question for the
  operator, never a key to drop silently) and no
  `SOLADOR_AGENT_BIND_AUTO` (the next installer run would resolve back to the
  tailnet IP), a restart, then pairing the LAN address. The certificate is not
  regenerated and the pin checks no hostname, so existing pairings survive and
  the LAN IP need not be a SAN. `agent/README.md`'s **Reaching a Tailscale host
  from the LAN too** is the operator procedure. A real agent bound to `0.0.0.0`
  may be bound there on purpose: report it, never "fix" it.
- Agent endpoints: `GET /v1/snapshot` (CPU/mem/disk/net/gpu/battery),
  `GET /v1/containers`, `GET /v1/health`, and `GET /v1/plans` (Claude and Codex
  plan limits, empty unless the host opted in; `agent/README.md`). All require `Authorization: Bearer <token>`.
- **Each host with a token is asked for `/v1/plans` once a minute**
  (`host_plans_loop`, `HOST_PLANS_INTERVAL`, fixed; a resume from sleep asks at
  once), on a loop of its own over the same client, pin and plain-HTTP rules as
  its other requests. The answer is kept in memory as `HostState.plans`:
  `Unknown` (no answer yet, a host nobody can reach included), `NotAsked` (no
  token), `Unsupported` (a 404: the agent is from before the
  route, and it replaces an older answer) or `Reported`, empty when the host
  reads no plans. The AI Usage tile's Claude and Codex cards are built from these
  and this machine's own reads (`plan_usage::view`; `docs/PANELS.md`), and
  they can put this machine's own read off (**Not reading twice**, under the plan
  limits below), which its Settings line then says. The host's own row in Settings
  names each plan it reports, with the reason beside one that failed
  (`plan_usage::host_line`; only `Reported` with an entry gives a line, and the
  first entry per provider counts). A failed read changes nothing, the host's
  card and health included; the last answer stays and ages. Each reading is dated
  by the wall clock when the reply landed, less the age the host sent, so a sleep
  counts. An answer the machine slept through, a 404 included, is dropped like a
  failed read and not logged (`slept_through`: a wall-clock round trip over twice
  the client's `REQUEST_TIMEOUT`), because nobody can say how long it waited in
  the socket. A reply is filed in the state of the host that was asked, so one that
  lands after the host was removed, or its address, token or pin changed, is
  dropped; a removed or disabled host's plans go with it. Only a failure of this
  route alone (an HTTP status, an unreadable body) is logged, once until it
  answers again, and never with anything the host sent.
  **A host's answer is untrusted and bounded**: `AgentClient::plans` refuses a
  body over 256 KiB, takes at most 16 entries, and skips an entry or a window it
  cannot read without losing the rest; a body with no `plans` list is an error,
  never "reports none". `subscription::report::from_wire` then checks every
  figure and name, and keeps the first of two windows with one span and scope.
  `plan_usage::host_source` turns a report into a `viewmodel::plan_sources`
  source: a reading with no window and no spend is no figures and says
  `no plan windows reported`, and a failure is
  worded for another machine (`PlanUsageError::host_message`). Only a host's first
  report for a provider counts.
- **`/v1/health`'s `version` is the agent's own version, and it is optional
  (#390, #490).** The agent is a published artifact with a release train of its
  own, so a release's binary carries that release's `YYYY.M.N` (`agent-v…`), and
  a source build carries `<base>+dev.<k>.g<sha>` — the Settings row prints
  either verbatim as `v{version}`. `agent/Cargo.toml`'s semver stopped naming a
  release and survives only as the wire-contract marker its comment block
  describes. A build made outside a full git checkout cannot count the commits
  since its base, so it **omits** the key — never `null`, never the crate semver
  as a stand-in — and the Settings row reads `agent version —`.
- **Each host's Settings row says whether its agent is behind the newest
  *verified* release (#489), without pressing Test.** `HostState.version` keeps
  the `version` of each successful `/v1/health` read on `sampler_stale`'s
  lifecycle (a failed read changes nothing; a successful one overwrites it,
  `None` included). `crates/agentrelease` fetches `agent-latest.json` and its
  `.minisig` from the `agent-latest` release **once at startup, then hourly**
  (`AGENT_RELEASE_CHECK_INTERVAL`, a fixed constant, not an operator setting)
  and verifies the exact bytes under the compiled-in **agent** keys before
  reading `version`; `viewmodel::agent_release` owns the eight states, their
  words and their colour. They are never alike: not checked, host version
  unknown (`—`), source build (`+dev`), version that is not a CalVer, check
  failed (with the classified sentence), no agent release published yet (a 404
  on `agent-latest`, true until the first `agent-v*` release — neutral, never a
  failure), up to date, behind. **Only *behind* is amber and nothing is ever
  red**: a host that is behind is healthy, and on an org host run at a pinned
  version it is the expected state between re-pins, so the sentence says a
  newer release *exists* (`2026.11.2 available`) and never that the host should
  have moved. CalVer compares numerically `(year, month, n)`, never through
  `update::is_newer`'s semver. The line reaches the row through
  `settings_payload` → `StoreSections` → `hosts_tab` (the host's editor) and
  `connections_section` (the host's Sources row, as its last line), as
  `agentRelease` (`state`, `text`, `color`) from one builder, and
  `app/ui/settings.js` paints it (`agentReleaseLine`) and nothing more. Only a
  host row carries one, and *behind* stays out of `attentionCount`.
- **Unknown is representable.** Every metric a producer may not be able to
  measure (memory used/swap/pressure/pressureLevel, thermal state, the GPU fields,
  disk/network rates, `processes[].cpuCores`) is an `Option` in `crates/wire`:
  an absent key decodes to `None`, `None` re-encodes as an *omitted* key, and
  `0` means measured zero.
  Unmeasured samples never enter a history buffer. Known limit: agents
  predating #183 send literal zeros, which decode as measurements — only the
  agent can fix that.
- **An added `Option` is also how the wire carries a version (#378).**
  `processes[].cpuCores` is a core count and the only per-process CPU figure the
  Hosts card renders; `cpuPercent` stays beside it, unredefined. An agent
  predating the fix omits the new key and its `cpuPercent` is inflated 60× on
  Linux (a 60s numerator over a 1s denominator, from sharing one sysinfo
  `System` between the two sampler cadences), so `None` renders `—` rather than
  `cpuPercent / 100`. **The absent key is the whole version check** — no version
  parsing, no extra `/v1/health` request, fails closed. The agent's fix is
  structural (`SamplerSystems` gives the process refresh its own `System`),
  never a correction constant, because the arithmetic being corrected is a
  sysinfo internal. `crates/localhost` has the same two-cadence shape and is not
  wrong only because macOS and Windows take the denominator from the process
  refresh; the comment on `PROCESS_SAMPLE_INTERVAL` records that.
- **Local collection is unknown-first too**, not just the wire: `crates/localhost`
  returns `None` for a reading the kernel declined, and logs the failure on the
  *transition* rather than once per 1 Hz poll. Capacity figures come from
  infallible sources and stay non-Optional.
- **Configuration is unknown-first as well**: `panel::Configured` is
  `Unknown` / `Absent` / `Present`, defaulting to `Unknown`, and `Present` is
  recorded **when the credential is read, before the request**. Every panel used
  to store this as a `bool` a completed fetch set, so the first frame — before
  any pass had looked — was indistinguishable from "there is no credential":
  Repos and Runners opened on `connect a GitHub token in Settings`, Azure on
  `Add an Azure Cost SAS URL in Settings` (now `Add an Azure storage account in
  Settings`), Containers on `no containers
  detected`, on a machine where all of it was fine. Only `Absent` may paint a
  setup instruction; `Unknown` renders the panel's loading line. **A defaulted
  state is as much a fabrication as a defaulted number.**
- **`status_footer`'s `last_updated` is the last success, not the last attempt.**
  It renders `last ok {age}`, which is a promise only the caller can keep.
  Containers and Usage passed "when we last looked", so a Docker daemon that had
  never once answered reported `⚠ couldn't read docker · last ok 0s ago` (now `⚠ this machine: docker exited with an error`) — on
  every poll, forever. A panel needing both clocks keeps them as separate fields
  (`local_last_updated` vs `local_last_success`).

### Containers
- **The footer names the machine, the runtime and why, from the process outcome
  alone (#848).** `local::run` returns `Result<String, parse::ReadFailure>`:
  not installed (spawn found no binary; `Fault::ToolUnavailable`'s sentence),
  exited with an error (non-zero status; the vocabulary has no word, so its own
  sentence), output could not be read (not UTF-8; `Fault::Undecodable`'s
  sentence), plus `Unexpected` for any other spawn error or a signal kill, which
  keeps `Fault::Unexpected`'s sentence rather than being rounded to a neighbour.
  `poll` only runs a tool `tool_path` found executable, so "not installed"
  appears only when the tool vanishes or cannot be executed after detection;
  uninstalling a runtime skips it with no footer. `merge` carries the class per runtime and `error_message` renders
  `this machine: docker exited with an error`. stderr stays `Stdio::null()`, so
  no tool text, path or environment value can reach the payload; the accepted
  cost is that the commonest cause, a stopped Docker daemon, reads as "exited
  with an error", because matching stderr phrases is brittle across Docker,
  Podman and OrbStack versions. Local-only by design.
- **No seeded grouping rules.** A store that has never configured any starts
  with none, deliberately: the rules that used to ship named one operator's
  machines, and a shipped example rule silently groups a stranger's containers
  by a rule they never wrote — harder to diagnose than no grouping at all,
  because the panel looks like it is working while hiding or folding rows.
- **Order is the contract**: matching is first-match-wins, so a hide rule above
  a collapse rule changes what the panel shows.
- **The rules are edited on a Containers tile's settings page (#613)**, under
  **Container Group Rules**. They are shared by every Containers tile and the
  Full view, and each change saves by itself (`container_rule_add` / `_set` /
  `_move` / `_remove`), outside the undo history. A rule's position is its priority, so the editor moves one up
  or down (`container_rule_move`, swapping with its neighbour; Rust's `first` /
  `last` flags disable the arrow at an end), and a non-blank expected count that
  is not a positive whole number is refused in Rust's words rather than saved
  as "no expectation" (blank still clears it) (#832).

### CI & usage data
- GitHub Actions data: `crates/github` (workflow health, self-hosted runners,
  remote branch / open-issue / open-PR counts).
- Claude Code usage rollups: `crates/usage` (tokens only — USD is computed and
  unit-tested but never displayed, since the account is subscription-based).
- Neon, Sentry, Vercel consumption: `crates/usage`. Own 1h cadence, not the
  Claude rollups'; render `—` when the key is missing or the API fails.
- Claude and Codex plan limits: `crates/subscription`, one task
  (`plan_usage_loop` in `app/src-tauri/src/main.rs`) on its own cadence
  (`panel_intervals.plan_usage`, 15 min by default, floor 5 min). Each provider
  keeps its own schedule and a generation counter, so a reading that lands after
  its toggle flipped is dropped rather than painted under the new setting. No
  read starts for a provider that is off, and it never wakes the loop; a read
  already out when it is turned off finishes, its second look at the account
  included, and is dropped. **A 429 backs the provider
  off**: after the n-th in a row the next read waits `cadence × 2^n`, capped at
  `8 × cadence` (30 min, 1 h, 2 h, then 2 h at the default), and a longer
  `Retry-After` (itself capped at a day by `subscription`) still wins; a success
  resets n, any other failure leaves it (`subscription::poller::Poller::settle`,
  `backoff_secs`). **The schedule survives a relaunch.** Each provider's last
  attempt, consecutive-429 count and not-before instant, and whether its latest
  outcome was a 429, are three numbers and a flag in `plan-schedule.json`, with
  the account's one-way fingerprint and when it was first seen (below), beside
  `store.json` (`subscription::schedule`; its own file because it is rewritten
  after every read, and `store.json` is the operator's settings). It holds no
  token, no account ID and nothing from a response, is loaded once when the loop
  starts and rewritten after a pass only when it changed, and an absent or unreadable file
  is "no wait owed". A provider that is off at launch drops what it held, and a
  restored time no wait could honestly have is dropped with one log line (a
  `not_before` further ahead than the longer of `8 × cadence` and a
  `Retry-After`'s day), so a clock set ahead and corrected cannot park a
  provider. The gate keeps the same rule while running (`Poller::gate`, the app's
  and the agent's): a last read dated more than a minute ahead of the clock
  (`statusline::FUTURE_SKEW_SECS`) is no last read, so a clock set back costs one
  read and the cadence runs from there, and an impossible `not_before` is no wait.
  One that could be honest is waited out. For the same reason an agent sends no
  reading or status line dated that far ahead (`subscription::report::to_wire`):
  as age 0 it would look new here every minute while neither machine read. The
  cards keep the rule too (`plan_sources::dated_ahead`, for this machine's readings
  and the hosts'): such a reading is never shown, never current and never given an
  age, or after a clock is set back it would hide every true one. What is a 429's
  running wait is likewise one answer for the gate and for Settings
  (`Poller::rate_limited_until`).
  On relaunch only an active `not_before` backoff defers the first
  read — a healthy `last_attempt` is not restored because readings are not
  persisted across restarts, so healthy providers populate immediately on launch
  instead of sitting blank for up to a full cadence. When a provider has no
  reading in memory yet and is sleeping out a restored wait, its row says
  `next read in …` (`viewmodel::plan_usage::waiting_row`) rather than
  `reading…`. **Turning the Plan limits part off and on again is
  not a relaunch**: any toggle calls `PlanSource::reset`, which clears the count
  and the wait, so the provider reads at once; a relaunch keeps both. A save
  that fails is logged once and tried again on the next pass, and once more when
  it recovers (`plan_usage::SchedulePersistence`).
  **A card belongs to one account.** While Claude or Codex is on, the loop wakes at
  least every minute (`plan_usage::loop_sleep`) and reads whose the sign-in is
  (`subscription::machine::identity_of`: files only, never the keychain, and
  nothing is sent). A different account than last time drops the old one's
  figures and its wait, and the provider reads at once; a provider parked by a
  refused keychain drops its figures and stays parked. The wait of an account
  switched away from inside a 429 is remembered, in memory and for one account:
  if that account comes back while the wait is still running it is not asked
  again until the wait ends, and its card says it is rate-limited. These rules
  are `subscription::account::Account`'s, kept beside the schedule
  (`subscription::poller`) and apart from the app's state. An early wake never
  makes an early request: the gate still decides. `subscription::machine::read` also takes the account before
  and after the request, and a reading whose two differ, or that names another
  account than the card's, is dropped as `PlanErrorKind::AccountChanged`. The
  first of those in a row leaves the provider due on the next pass; a second
  waits the cadence (`Poller::settle`). **A reading that names nobody at either
  end is kept**, and the card forgets its account rather than refuse every read
  from then on (`Account::settle`). The next account seen does not inherit
  such figures: they go, and it is read at once. With no reading held, a wait
  restored from a file that names no account is kept. A look between reads that
  finds nobody changes nothing. Turning the
  provider off forgets the account. Antigravity names none.
  **Not reading twice.** Two machines polling one account earn it 429s, so a
  Claude or Codex read that is due is not made while a host has a current plan
  reading of the same subscription (`plan_usage::covered_by_a_host`: the whole
  fingerprint must match, and current is the card's own rule,
  `plan_sources::is_current`). A host's status line, failure or empty reading
  puts off nothing, and neither does a reading dated more than a
  minute ahead of this machine's clock, nor any when this machine's last look
  named no account. The opt-in is asked first, then the schedule, then this,
  at each provider's own turn and with no lock held. A covered pass is
  `Gate::Covered`: it logs nothing and changes nothing, so a park, a 429's wait
  and the cadence all stand, and the first pass to find the provider uncovered
  reads it if it is due. The look at the account goes on each minute, and a switch
  to an account the host does not read is read on that pass. `PlanSource::force_due`,
  an operator's own check, always reads (`Poller::forced`; today only Antigravity's
  Check calls it). What a host has is known only once it has answered, so a launch,
  or a wake from a sleep longer than its reading stays current, can read once
  beside it. Two hosts on one subscription do not know of each other, and both
  read. In Settings the part's status names the host instead of claiming a read,
  and its last-read line drops a failure, except a refused keychain's and a 429's
  whose wait is still running (`plan_usage::part_reads`).
  **Claude Code's status line is one of the Claude card's sources** (below).
- **AI Usage is one tile over four sources.** The Anthropic, OpenAI, GitHub
  Copilot and Google Antigravity sources (Settings → Sources) all set `tile_source: "aiUsage"`, so
  `with_source_tile` offers one AI Usage tile and never two. Anthropic and OpenAI
  each keep an Admin key, Copilot keeps its personal token, and Google Antigravity
  stores no credential: its `Plan limits` opt-in (`antigravity_plan_usage_enabled`,
  off by default) runs the official Antigravity CLI (`agy usage --json`) on the
  `PanelInterval::PlanUsage` loop (`crates/subscription::antigravity`), rendering
  an `Antigravity` card (`antigravity-plan`) with each reported model group's
  5-hour and weekly quota meters. The tile is read by
  one command, `ai_usage` (fixture `sample-ai-usage.json`, dump flag
  `--dump-ai-usage`), whose payload is `usage::ai_usage_view`: `plans` (Claude's
  then Codex's `plan_usage::view` sections, then the one Copilot card
  `copilot-plan` once any Copilot part is set up: `plan_usage::copilot_card`
  puts the seat section (`plan_usage::copilot_seat_section` through
  `viewmodel::plan_usage::plan_row`, or a bare `Copilot` header when only a
  billing half is set up) together with `halves`), `apis` (always a list: one
  `Anthropic API spend (MTD)` / `OpenAI API spend (MTD)` section per key found).
  The card's `halves` (always a list) are one `Additional usage` entry for the
  organization and one for the person, each when set up, with an `owner` (the
  organization's login, none when no login is known, as after Actions billing
  is removed; or `billed to {login}`), a `note` and `products` (`[{name, value,
  dotColor, models: [{name, value, dotColor}]}]`: every GitHub product the report
  names, at most three models across the half beneath their products, `Product
  not named` last), and no meter. The overview tile's one Copilot row carries the
  same `halves`, and the overview and Detail (table and list) paint each half as its
  term and dollars on one line with the owner and the note under it. The rollups (`windows`,
  `projects`, `machineHeading`), `trailing`
  (`Claude Code · 1.2M today`), `claudeToday` (the bare figure the overview's
  Claude Code row paints, `""` while it reads `—`), `claudeLogsOn` (the operator's switch: the row is painted whenever it is true), `message`, `footer`, `freshness` and `loading`. The
  source ids (the keys of `lines`, and what a scope speaks for; the header lines are named by the words their block shows on the card, `usage::section_name`, never by an id, #846)
  are `claude-plan`, `codex-plan`, `copilot-plan`, `anthropic-api`,
  `openai-api`, `copilot-org`, `copilot-personal` and `claude-today`; the tile's
  rows are all of them but the two Copilot halves, which the card carries. The Anthropic and OpenAI
  ones are unchanged from the two tiles this replaced, so saved `item:` scopes keep
  working, and a saved `item:copilot-org` or `item:copilot-personal` is rewritten to
  `item:copilot-plan` when the store is read
  (`StoreData::carry_copilot_item_scopes_onto_card`, one-shot and idempotent like
  the other scope carries); `tile_scope::scope_ai_usage` narrows `plans` and `apis`
  by id and drops the rollups block, `trailing` and `claudeToday` when
  `claude-today` is not kept. `scope_payload` ignores a kind it has no arm for,
  so that arm is what keeps a vendor-scoped tile from showing the other
  vendor's figures. **A scope picks figures only.** The payload's `footer`, the
  merged all-rows `⚠` line (all four plans, both API rows, both Copilot billing halves,
  `claude-today`, each named by its card's words (`Claude · Ultra`, `Anthropic API spend`, `Additional usage · {owner}`, `Claude Code`), wording and colour as the
  `all` tile's), is on every AI Usage tile, and an overview card's `⚠` entry is
  the source's for every scope; the card's clock entry is the kept rows' clocks,
  the same line its Full view paints (`dashboard::tile_warnings`). A key the
  credential store would not read has no section, so
  `ai_usage_view` gives its row a `⚠ Anthropic API spend: <reason>` segment itself; a
  key merely unread warns of nothing. The payload also carries `lines` (the
  nine row ids in body order, where a Claude or Codex with cards has one line per
  card, by the card's id, and one with none keeps its own with `on` false; each `{id, on, warning, clock, loading,
  undecided, unreadable}`: `on` is the part being set up; `warning` its `⚠`
  segment, merged into `footer`; `clock` its freshness segment; `undecided` and
  `unreadable` its own key's read; a Claude or Codex line with no card also has
  `awaiting`, the hosts yet to answer (`studio-mac hasn’t answered`) or null) and `rollupsMessage`. A tile narrowed by any
  scope but `all` and `attention` rebuilds only `freshness`, `loading` and
  `message` from the rows its scope speaks for (`dashboard::ai_line_in_scope`,
  `tile_scope::ai_header`), with the same `merged_freshness`; its payload keeps
  only those rows' `lines` and drops `rollupsMessage`. Per scope: loading is the
  OR of the relevant rows' loading (an unread key holds its API row loading);
  the message is, in order: (1) the
  loading line if a relevant key is unread, else (2) the rollups' own line
  (`reading logs…`, the no-logs line) when the Claude Code logs are relevant and
  on but have no data yet (both are said even beside a kept plan with content),
  else, only when no relevant part is on, (3) `Anthropic isn’t set up — …` /
  `OpenAI isn’t set up — …` / `GitHub Copilot isn’t set up — …` for each vendor
  with a relevant part off (every relevant key read and absent; `plans` with
  every plan part off names each vendor with a part off, GitHub Copilot included, in body order),
  or `No Anthropic usage yet — studio-mac hasn’t answered` for a vendor with an
  `awaiting` line among them, else (4) none. A key's failure
  is said once, as its `⚠` line, never also as a message. The overview's empty
  text (`ai_narrowed_source`, into `empty_state`) comes from the same function as
  the Full view's `message`, so the two cannot disagree; `all` and `attention`
  tiles are unchanged. A tile's Detail warnings stay source-level (its rows
  follow the scope), as every source's are: `fillDetails` paints the source's
  whole `warnings`, so `chip_target` may point at a narrowed tile whose own card
  shows nothing and its Detail says why.
  Copilot's two halves are `UsageState.copilot_{org,personal}`, each a
  `CopilotState { login, read: ProviderState<CopilotUsage> }`: `note_login`
  drops the figures when the login changes, the organization half is shown only
  while `PlanInputs::copilot_org` (the flag, read at render time) is on, and the
  personal half and the seat while their own parts are on
  (`PlanInputs::copilot_personal`, a `usage::CopilotPersonalReads` of
  `copilot_seat_enabled` and `copilot_personal_billing_enabled`, read at render
  time); both go with their key (`unconfigure_spend`). Both are polled by
  `poll_usage_providers` (`poll_copilot_org`, `poll_copilot_personal`), after the
  two `poll_api_spend` calls. The personal token feeds a **second reading with
  its own state**, `UsageState.copilot_plan`, a `CopilotPlanState { login, read:
  ProviderState<copilotusage::Seat> }` read by `read_copilot_seat` on the same
  pass: its figures, warning and clock are `copilot-plan`'s alone, so neither
  endpoint's failure touches the other's row. Each pass first drops the
  reading of a part that is off (`copilot_personal_keep_only`), leaving it
  undecided rather than absent, so a part ticked again waits on its pass and a
  credential store that then will not answer says so under it. Each reading
  has its own generation (`usage::CopilotPersonalGeneration`): dropping one
  moves only its own, so its answer still in flight is dropped when it lands
  and the other part's lands. Saving the source applies the same
  drop at once (`save_source_intending_in`), so an answer cannot beat the woken
  pass, and a pass takes its generation before it reads the flags, so one
  that read a part as on just before the save unticked it neither begins nor
  keeps that part's reading. Then the pass begins and requests only the parts that are on, and with
  neither on it reads no credential. The tile's setup sentence waits only on
  the readings whose parts are on. `copilot_personal_unconfigure`
  drops both on the same frame (removing the token, or no username), and
  `note_login` drops the plan figures when the username changes. A failure that
  makes the figure untrustworthy or no longer true (a 404, a plan not billed in
  credits, a missing or invalid figure, a login that is not the configured one,
  an undecodable body) clears the figure with the failure
  (`SeatError::keeps_last_figure`), so the row reads `—` and the reason; the
  rest (unreachable, a rate limit, a refused 401/403 token, a 5xx or another
  unexpected status) keep the last good figure beside its `⚠`. The three
  sentences for a login mismatch, a plan billed in premium requests (`token_based_billing: false`; an absent field is a missing figure instead) and a 404 are the
  crate's own, not the vocabulary's: the first two are 200 answers, so nothing was
  rejected and nothing was unreadable, and a 404 has no account in its path.
  The whole tile's setup sentence waits on every vendor's key (`ProviderState::key_read`,
  `nothing_added_message`): any key undecided is loading, else any key the
  credential store would not read gives no message (its `⚠` line says why),
  else every key was read and is absent and `settings::none_added_message`. Cadences are
  unchanged on disk: `claude_rollups`, `plan_usage` and `usage_providers` now
  each list `aiUsage` in `cadence::source_ids` (the last beside `usage`). The
  store migration is `StoreData::merge_ai_tiles` (`crates/store/src/lib.rs`),
  after `split_usage_tiles`, which now writes `aiUsage` itself; see
  `docs/PANELS.md`, **AI Usage**. One-way: downgrade is not supported.
- **Nine cadences are the operator's, not constants**: containers, GitHub
  (Repos and Runners), Services, the Claude rollups, the metered providers,
  Azure cost, Actions billing, Sentry crons and the plan limits are `store.json`'s `panel_intervals`,
  each clamped to a floor stated beside the source it protects
  (`PanelInterval::spec`). Today's constants are their *defaults*, so an
  unconfigured store polls exactly as it always did. Every loop re-reads its
  cadence **after each pass** through `panel_interval` in
  `app/src-tauri/src/main.rs` — capturing it at spawn is what would make a
  change take up to one full interval (four hours, on Azure) to apply. All nine are
  edited on **Settings → Refresh rates** (`cadence::rates`, `PanelInterval::ALL`
  order, painted by `app/ui/refresh-rates.js`), one field each, and nowhere else (they
  used to be on the page of the tile(s) each feeds, #614). `cadence::source_ids` maps a rate to the sources it
  feeds (`github` to Repos *and* Runners; the metered providers' to Usage *and* AI
  Usage, since it also reads both vendors' API spend and the Copilot card's two halves
  and its seat meter); a row names the types of tile it applies to when there is more
  than one, and says when nothing feeds it. A tile's page has a **Refresh rate** line
  per rate (`cadence::attach`; AI Usage has three) with the same status sentence
  (`cadence::status`, one function for both) and a **Change** link that opens the field
  (`goTo`, so an unsaved editor asks first). A rate saves when the field is left (`panel_interval_save` / `panel_interval_clear`,
  answering with the re-rendered dashboard). It shows
  its floor *and why that floor exists* (`app/src-tauri/src/cadence.rs`), and a
  below-floor value is **refused with that reason** rather than clamped to a
  number the operator did not choose. On a tile's page the label is worded for that
  tile where one cadence is shared (#859): the metered providers' reads as
  "API spend and Copilot — also polls Neon, Sentry and Vercel for Usage" on AI
  Usage and the reverse on Usage (`cadence::reach`, an exhaustive `match`), and
  the help ends with the "spend decision" sentence only when the cadence's
  `IntervalSpec::metered` is set, which Containers, Services and the Claude
  rollups leave off. The field is text holding the saved
  cadence in `interval_label`'s words (`valueText`; "4 hours", not 14400), and
  `panel_interval_save` takes the typed `text` (#860): Rust reads it with
  `parse_interval` (a whole number and `second`/`minute`/`hour` or `s`/`m`/`h`),
  text it cannot read is refused as `IntervalRejection::Unreadable` in Rust's
  sentence, which names the accepted forms, and a value over the largest
  storable cadence (`u32::MAX` seconds) is still refused in Rust's own sentence
  as `AboveCeiling` (#649), never in serde's. The webview parses nothing, and a
  successful save refills the box with Rust's words. `set_panel_interval_secs` still clamps and
  `panel_interval_secs` still clamps on read, because a hand-edited `store.json`
  reaches neither gate. The host-metrics sentence is a line under
  the rows.
  **The GitHub, Services and Claude-rollup cadences were one setting until
  #615** — the shared Refresh Interval (30s / 1m / 5m), which drove
  `github_loop` (Repos, Runners, and the Services pass inside it) and
  `usage_loop`'s outer sleep. Each defaults to that interval's 60s with a 30s
  floor, so an unconfigured store polls as it did. A store that had chosen 30s
  or 5m is carried over once: on load, `Settings::seed_cadences_from_legacy_refresh_interval`
  copies a non-default `refresh_interval_secs` into each of the three keys not
  already set (a stored 60
  is "never chosen" and seeds nothing), then empties the field, which is never
  serialised — so the first save drops the key and a cadence cleared afterwards
  is not seeded again. The GitHub, Services and Claude-rollup footers' staleness windows follow
  their cadence (`panel::stale_after_for_cadence`, 2.5 cycles, never under 150s)
  rather than a flat 150s; Containers, Azure Cost, Actions billing and the plan limits have their
  own rules (see the footer list under Services in `docs/PANELS.md`).
- Sentry cron monitors: `crates/usage/src/sentry.rs`'s `cron_monitors()` /
  `summarize_monitors()` plus `app/src-tauri/src/crons.rs`. Three wire traps are
  documented there and each has a test: there is **no** flat `projectSlug` (it is
  `project.slug`), **no** `hasMoreEnvironments` and no environment-truncation
  signal at all, and `activeIncident` is a key on every environment that holds
  `null` on the healthy ones. Build fixtures from the raw REST payload — the
  Sentry MCP server normalises the response and synthesises the first two, so
  fixtures derived from it are self-consistent and wrong.

### Authentication
- **Repos / GitHub Runners**: a fine-grained PAT with read-only access to
  **Actions**, **Contents**, **Issues**, and **Pull requests**, plus the
  *organization* permission **Projects** (read) for the READY column — without
  it that one column reads `—` and everything else is unaffected.
- **Remote hosts**: per-host bearer token, plus — once paired (#448) — the
  pinned certificate fingerprint, which is public and lives in `store.json`.
- **Anthropic → Claude Code rollups**: no credential — and **no account either**. The rollups
  are a walk of `~/.claude/projects`, and those logs record what was consumed,
  never who paid for it: a full key survey of a real session file — 50+
  top-level fields including `cwd`, `gitBranch`, `sessionId`, `version`,
  `userType`, `requestId`, `messageId` — carries no `account`, `organization`,
  `email`, `plan`, `tier` or API-key field of any kind. So the panel's numbers
  are **one machine-local aggregate**, and two subscriptions used on one machine
  are *inherently* unseparable from this source — impossible, not
  unimplemented; per-subscription attribution needs a source that knows who
  paid. The Anthropic source's **API key** doesn't change that: it is one Admin
  key in the credential store that `crates/usage/src/api_spend.rs` reads one
  month-to-date figure for the whole organization with, not a `VendorAccount`
  (the vendor-accounts epic, #283, closed with `VendorKind::GitHub` as its only
  variant), so it attributes nothing here, and per-key attribution doesn't
  exist. **A subscription is not an account
  and must not be modelled as one**: an account id on these rollups would be an
  attribution invented to fill a gap — the unknown-as-zero error in another
  costume. If a number cannot be attributed, say so rather than attributing it.
- **The source switches and a downgrade**: `claude_local_logs_enabled`,
  `local_monitoring_enabled`, `service_health_enabled`, Sentry's two part flags
  and Copilot's two personal part flags (`copilot_seat_enabled`,
  `copilot_personal_billing_enabled`) read as on when their key is missing from
  `store.json` (`on_before_sources_were_added`), so a downgrade to a build that
  drops them followed by an upgrade turns them back on, whatever they were set
  to before. `local_source_paused` (This machine added but not sampled, #873)
  has no field-level default, so a file without it was never paused; a build
  that predates it drops it on save, so a paused This machine reads as removed
  after a downgrade.
- **Anthropic and OpenAI → plan limits**: **another program's credential,
  read only while the operator has opted in** (`store.json`'s
  `claude_plan_usage_enabled` / `codex_plan_usage_enabled`, both `false` in a
  fresh store and on any store written before them; **Plan limits** in the
  source's steps, or on its page once it is added, applied by
  `settings_save_source` (`store::source_save`), which changes it only when it differs, so reopening
  a source neither re-reads a sign-in nor un-parks a refused keychain). Claude: the macOS keychain item `Claude
  Code-credentials` (account `$USER`), read by `/usr/bin/security`, or
  `~/.claude/.credentials.json`, whichever sign-in expires later (a Mac whose
  keychain refused a write can have both, with the old one in the keychain); then `GET
  https://api.anthropic.com/api/oauth/usage`. Codex: `$CODEX_HOME/auth.json`,
  else `~/.codex/auth.json`; then `GET
  https://chatgpt.com/backend-api/wham/usage`. Both endpoints are
  undocumented. **Solador only reads**: it never writes, refreshes or rotates
  either sign-in, never starts `claude` or `codex` (Codex's RPC path can
  rewrite `auth.json`), and never copies a token into `crates/store::secrets`;
  the token lives in a redacting `AccessToken` (no `Display`, no `Clone`, a
  `Debug` that prints `AccessToken(<redacted>)`) for one request and is dropped. An expired
  sign-in is `Fault::SignInExpired` (`run it to refresh`), never
  *unreachable*. Reading the keychain item from another binary may make macOS
  ask (unverified: `subscription::keychain` explains why it cannot be); after a refusal the keychain is not asked again until the app restarts, or until the
  Plan limits part is turned off in one save and back on in another (on the
  source's page: untick it, **Save changes**, **Save and turn off**, then tick
  it and save again), so a
  refused prompt is never asked again on a timer. The memory is the
  schedule's (`Poller::keychain_refusal`, kept through an account switch,
  dropped by a reset, never persisted), and the read records into it before the
  request is made. With a sign-in in the file the reads go on from it and the
  card says so in its `source` line (`viewmodel::plan_sources::card_note`), and
  an expired or rejected file sign-in then says to have the keychain asked again
  (`PlanUsageError::user_message_reading_the_file`, this machine only: a host's
  reply carries the plain `sign-in-expired`); with
  none the provider is **parked**.
  Windows and Linux have no keychain step: the file is the only source, and a
  Codex that keeps its sign-in in the OS keyring reads as not signed in. Like
  the rollups, the reading is machine-local: it is whichever account the tool
  is signed in as, and is not modelled as an account.
  **The plan's name** comes from the same gate. The usage reply carries none,
  so Solador takes it from Claude Code's cached profile, `~/.claude.json`
  (`%USERPROFILE%\.claude.json` on Windows). It reads that file before and after
  each request, and about once a minute while the provider is on, to see whose
  account it is (above), and keeps exactly
  one field of it, `oauthAccount.planDisplayName` (`"Ultra"`; of the two IDs
  below only a one-way hash is kept), trimmed, and
  dropped (no name shown) if it is longer than 40 characters or carries a
  control, bidirectional or zero-width character
  (`subscription::bounded_name`, the rule for every name the crate takes). That file can also hold an API key, the account's
  identity and every project's history, so it is parsed into a typed struct
  that names that field plus `accountUuid` and `organizationUuid` and skips the
  rest unread (the two IDs are hashed on this machine into a one-way fingerprint,
  `identity::fingerprint`, and dropped; the fingerprint is kept in
  `plan-schedule.json` and not sent anywhere, and a wrongly typed field loses
  only itself), its size is checked
  before it is opened (32 MiB), and a parse failure is `None` with no serde
  error formatted (one can quote a value). Codex's name is the reply's own
  `plan_type`. Neither is ever derived from a tier code: Anthropic renamed
  Max 20x to Ultra on 2026-10-30 while `organizationRateLimitTier` still
  read `default_claude_max_20x`. **An Enterprise seat** has no windows; its
  limit is a currency cap, read from the reply's `spend` (`used`, `limit` or
  `cap.money`, `percent`, `enabled`), else the older `extra_usage` (whose
  `utilization` is never read: its unit is ambiguous). An amount with no
  currency is a bare number, never dollars, and no reset date is invented for
  it, so it has no pace.
  **Claude Code's status line fills the card while no plan read of that
  subscription is current.** Anthropic answers this private endpoint with 429s
  even at the default cadence, so while Claude's opt-in is on, whatever its
  latest read said, the `five_hour` / `seven_day` utilisation
  Claude Code hands its status-line command as `rate_limits`
  (<https://code.claude.com/docs/en/statusline>) is a source of the Claude card.
  A plan read within twice its interval outranks it, because only that carries
  the model's week and the spend; with none, the newest figures win. With the
  opt-in off the file is not opened, even when a host reports Claude. The figures reach Solador through one small file in its own data
  directory, `claude-statusline.json` (beside `store.json`: macOS
  `~/Library/Application Support/app.solador.desktop/`, Linux
  `${XDG_CONFIG_HOME:-~/.config}/app.solador.desktop/`, Windows
  `%APPDATA%\app.solador.desktop\`, or `SOLADOR_STORE_DIR`),
  **which the operator's own status-line command writes**. Solador never edits the
  operator's status line or `~/.claude/settings.json`, and never writes the file.
  It is not a credential. The snippet keeps `rate_limits` and the instant it ran
  and nothing else from the status-line input (which also carries paths and
  session ids), through a temporary file in the same directory and a rename, so a
  reader never sees half a file; add it to the status-line script after it has
  read its input into `input` (`input=$(cat)`). It needs `jq`, and the Solador
  data directory to exist (it does once the app has run). Tested on macOS with a
  sample input. Under Git Bash on Windows `uname -s` is not `Darwin`, so the
  bash snippet falls to the `*)` branch, looks in `~/.config/app.solador.desktop`,
  finds no directory and writes nothing without reporting an error: set
  `SOLADOR_STORE_DIR` to the Windows directory in the form Git Bash reads
  (`/c/Users/<you>/AppData/Roaming/app.solador.desktop`), or use the PowerShell
  snippet below:

  ```bash
  if command -v jq >/dev/null 2>&1; then
    case "$(uname -s)" in
      Darwin) base="$HOME/Library/Application Support" ;;
      *) base="${XDG_CONFIG_HOME:-$HOME/.config}" ;;
    esac
    dir="${SOLADOR_STORE_DIR:-$base/app.solador.desktop}"
    if [ -d "$dir" ]; then
      tmp="$dir/.claude-statusline.json.$$.tmp"
      if printf '%s' "$input" \
        | jq -c --argjson now "$(date +%s)" \
          'select(.rate_limits != null) | {written_at: $now, rate_limits: .rate_limits}' \
          > "$tmp" 2>/dev/null && [ -s "$tmp" ]; then
        mv -f "$tmp" "$dir/claude-statusline.json"
      else
        rm -f "$tmp"
      fi
    fi
  fi
  ```

  On Windows with PowerShell (works in both Windows PowerShell 5.1 and PowerShell
  7+, writing UTF-8 without a BOM and requiring no `jq`; add after reading stdin
  into `$inputText`, e.g. `$inputText = [Console]::In.ReadToEnd()`):

  ```powershell
  $dir = if ($env:SOLADOR_STORE_DIR) { $env:SOLADOR_STORE_DIR } else { Join-Path $env:APPDATA 'app.solador.desktop' }
  if (Test-Path -LiteralPath $dir -PathType Container) {
    try {
      $data = $inputText | ConvertFrom-Json
      if ($null -ne $data.rate_limits) {
        $payload = @{
          written_at  = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
          rate_limits = $data.rate_limits
        } | ConvertTo-Json -Compress -Depth 6
        $tmp = Join-Path $dir ".claude-statusline.json.$PID.tmp"
        [System.IO.File]::WriteAllText($tmp, $payload, [System.Text.UTF8Encoding]::new($false))
        Move-Item -LiteralPath $tmp -Destination (Join-Path $dir 'claude-statusline.json') -Force
      }
    } catch {
      if ($tmp -and (Test-Path -LiteralPath $tmp)) { Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue }
    }
  }
  ```

  What Solador reads is a typed parse (`subscription::statusline`) that names
  `written_at` and, in `rate_limits`, `five_hour` / `seven_day` with their
  `used_percentage` and `resets_at`, and skips every other key unread
  (`spend_limit` included, and no model-scoped week). Absent is no meter and never
  0%: an absent file, field or window shows nothing, and a window whose
  `resets_at` has passed is not shown; a window that states no `resets_at` is
  shown only while the file is younger than the window's span (under 5 hours for
  `5h`, under 7 days for `Week`). **A file written more than a week ago
  (`statusline::MAX_AGE_SECS`, inclusive) is not used**, nor one dated more than a
  minute ahead of the clock; the card is then whatever its other sources have.
  **A file
  is used only if it was written while the card's account is known to have been
  signed in**, because it does not say whose figures it holds: no earlier than the
  account was first seen, and no later than the last look that named it
  (`Account::accepts_status_line`; the app and the agent look once a minute). After
  a switch the card therefore waits for a write made since the new account was
  seen. That is as much as can be promised: a Claude Code session opened under the
  old account and still running may write the file again after the switch, and its
  figures then show as the new account's until a plan read or another session's
  write replaces them. A line newer than the last look waits for the next, and
  the one already held stays meanwhile (`Account::status_line_to_hold`); the file
  is read at each look too, before the account, because one that is rewritten
  every few seconds is nearly always too new at a render. With no account known,
  any file is taken. When the status line is what is shown, the card says so in
  Rust's words (`viewmodel::plan_sources::figures_note`: where the figures are
  from and how old the file is), shows only `5h` and `Week`, keeps the plan's name
  from the last reading that had one, and judges pace at the file's write time.
  It counts as current for 30 minutes (`plan_sources::STATUS_LINE_CURRENT_SECS`),
  and the header says nothing of the refused read until then. The
  sentence is the plan payload's `source` and nowhere else (never folded into
  `detail`): `dashboard::plan_rows` copies it onto the overview row, and it is
  painted once as a note line under the meters of the overview tile's Claude card,
  in the tile's Detail (list and table) and on the Full view (#808). It is
  read at each look at the account and as the panel is built
  (`plan_usage::refresh_status_line`), so it is at most a minute behind the status
  line's last write. The Codex card has no such
  source.
- **Anthropic and OpenAI → API spend**: an **Admin API key the operator gave
  Solador**, kept in the OS credential store (`SecretKey::AnthropicAdminKey`,
  `OpenAiAdminKey`) and never in `store.json`. `crates/usage::api_spend` asks
  `GET /v1/organizations/analytics/cost` (Anthropic: `amount` is a decimal
  string in cents, and figures can lag 24 hours; the endpoint is in beta and is
  the one Anthropic recommends, while `cost_report` is its legacy API) and `GET
  /v1/organization/costs` (OpenAI: a currency other than `usd` is an error,
  never a `$`). Month to date, on `PanelInterval::UsageProviders`. No spend
  reported is `ApiSpendSummary::Unmeasured`, never `$0`: a vendor's "nothing yet"
  is a present, empty `data`, and a reply missing a key the reader needs is
  `Fault::Undecodable`, because a defaulted field would turn a rename into a
  wrong figure stamped fresh. Both readers were written from the vendors'
  documentation and have not been run against a live key. OpenAI's own sources
  disagree on one name: its endpoint example and cookbook say a bucket's list is
  `results`, which the reader uses, and its published `UsageTimeBucket` schema
  says `result`.
- **GitHub Copilot → organization and personal additional usage, and the seat**:
  three parts, one key. The **Personal** part (the seat) and the **Billed to
  you** part (the personal half) share a fine-grained PAT
  (`SecretKey::CopilotPersonalToken`, item `copilot_personal_token`; **that name
  is permanent**) and a username (`copilot_username`, a normal preference), as
  Sentry's two parts share theirs, each with its own flag. Billed to you needs
  the token to be owned by the operator's own account with the user permission
  Plan: read; the seat has been read with a token whose resource owner is the
  employer and which holds no permission for Copilot or billing. The
  **organization** half owns no credential: it reads the Actions billing token
  (`actions_billing_token`) and organization fresh on every pass
  (`poll_copilot_org`), and the source's `org` part carries a read-only
  `Requires` precondition instead of a key, so ticking it is refused while
  Actions billing is not set up or its token cannot be read, and unticking it
  can never delete that token. Both go straight into
  `copilotusage::CopilotUsageClient` (whose `Debug` redacts the token and whose
  errors carry a kind and a status, never a URL, body or token) and appear in no
  payload. `crates/copilotusage` is app-only (`scripts/agent-deps-guard.sh`).
  The reads are `GET /organizations/{org}/settings/billing/{ai_credit,premium_request}/usage`
  and the `/users/{username}/…` pair, `year` and `month`, with
  `X-GitHub-Api-Version: 2026-03-10` (this crate only), month to date on
  `PanelInterval::UsageProviders`. The reader was written from the documentation
  and has not been run against a live token: the exact `product` and `sku`
  strings are unconfirmed, so it does not branch on them (the endpoints are
  already Copilot-only), and the manual smoke rows in `app/README.md` are owed.
  The **personal token also goes to `GET https://api.github.com/copilot_internal/user`**
  (`copilotusage::CopilotUsageClient::seat`), the Copilot card's seat read (`copilot-plan`): the
  owner's own plan or employer-seat limit, which the documented billing
  endpoints cannot give a member of an organization (they are admin-only, and
  the user-level one leaves such a seat out). **That endpoint is undocumented**
  (Copilot's own clients use it), so it is asked for with the bearer token only
  and no `X-GitHub-Api-Version`, decoded into a typed model that keeps only
  `login`, `copilot_plan`, `quota_reset_date_utc` / `quota_reset_date` and
  `quota_snapshots.premium_interactions.{credits_used, entitlement, unlimited,
  token_based_billing}` (the two reset fields are held as raw JSON and read as
  a date only when they are text, so a reset of another type costs the date and
  never the figure; `has_quota` is not decoded at all; the body's organization
  list, enterprise ids and tracking ids are never decoded), and every rule on
  it degrades to `—`
  with a reason rather than to a figure that might be wrong (see `docs/PANELS.md`,
  AI Usage). Credits are `credits × $0.01`, held as exact thousandths of a credit
  (`copilotusage::Credits`) so no float reaches the meter. It adds no key or
  cadence: it is the Personal part, and rides `poll_copilot_personal` on
  `PanelInterval::UsageProviders` beside Billed to you.
- **Repos / GitHub Runners → accounts**: one token **per account**, each its own
  credential-store item (`SecretKey::VendorToken`, keyed by the account's id). A
  GitHub account is added, changed and removed through the same save table as
  every other source (`store::source_save`, kind `account`), which takes the row
  as an argument: `settings_save_source`'s `row` is the account's id, or absent
  for one that does not exist yet and is created, under an id minted at Finish.
  Its key is `KeyAt::Row`, resolved from the row (`VendorAccount::secret_key`);
  its name and organizations are inputs written into the row, not the settings;
  no parts is that row removed, with its token, and a partial list is refused
  before the first write. Back and Cancel write nothing,
  and a token minted for a row whose save then failed is deleted again. Repos
  are tracked on the account's page (`settings_set_repo_tracked`), after Finish.
- **Source steps (the walk) and source pages**: every sentence is Rust's
  (`walkLabels`, `sourcePage`, and each part's `help` / `ready`). The steps
  (`walkEditor` in `app/ui/settings.js`) only add a source; an added one is a
  page (`sourcePage`), and both keep one draft shape (`S.walk`, `form` on a page)
  and send the same `settings_save_source` call (`sendSource`). A refusal from
  Rust keeps either open and is drawn above its buttons (`walk.refusal`) as well
  as in the top bar.
  Next refuses a missing key and a blank required input at the step that asks,
  in the save table's own sentences: `stamp_from_save_table` puts `secret.missing`
  and each input's `required` on the payload (the catalog test pins them), so no
  sentence is authored in `app/ui`. A part `walkCovered` folds into an earlier
  step has its `need` shown on that step under `walkLabels.alsoFor`
  (`walkFolded`). A part that asks for a credential or has a prerequisite
  carries a one-sentence `need` (`with_need`), which the step paints first
  (`p.walk-need`); the rest of its `help` is behind `walkLabels.moreLabel`. A part with
  neither has no `need` key. Advanced options open when an advanced input was edited.
  The page asks a field that several parts share once, above them
  (`sharedFields`), and refuses every blank at once (`partProblems`). Turning a
  part off and removing the source go through one question on the page
  (`askBeforeSave`), whose tile ticks come from Rust's `removeTiles`; a capture
  listener on the page's fieldset takes the question down when anything is
  edited, so it never describes a save that has changed, and Escape answers it
  no. A save landing on a reopened page of its source rebuilds that page only
  while nothing on it has changed (`untouched`). Leaving goes through
  `navigate`, the guard Done uses, so a typed key is not discarded unasked.
- **Check (`settings_check_source`)**: the page of a source that reads a vendor
  (`settings::CHECKABLE`, and only while a part that has a loop is on:
  `walk.checkable`, so a plan opt-in alone shows none) carry a
  Check button, worded by `walkLabels`. It is not a second client: it wakes the
  loops that read the source through `wake_source_loops`, the same match a
  save uses minus the Services wake, and waits up to `CHECK_WAIT` (15 s) for
  the pass it forced to finish. "Finished" is `ReadPass` (`settings::ReadPasses`,
  one begin/end counter pair per loop, bumped by the loops themselves around
  each pass): the part states keep only the last success and the last failure,
  so a repeated failure looks the same twice and cannot say that a pass ended.
  The pass counted is the first to start after the wake, or the one after a
  pass already in flight, never an earlier one. The answer is `check_reply`: for
  each part that is **on**, the part's `lastRead` line once its loop finished, or
  Rust's "still reading" sentence when the wait ran out, never an earlier OK. A
  part that is off is neither waited for nor answered. Claude and Codex's
  sign-in plan reads (`part_loop` gives them no loop) are not woken: they sit on
  the plan loop's rate-limit schedule, and forcing a read of another program's
  token past it is not a Check's to do, so such a part answers its last recorded
  line with a note saying so, or nothing; a reply with no settled part is never
  "Checked just now." (`CHECK_NONE_FORCED`). Google Antigravity invokes the
  local `agy` CLI rather than a rate-limited borrowed sign-in, so it is in
  `CHECKABLE` (`ReadLoop::AntigravityPlan`): Check clears only Antigravity's
  wait (`PlanSource::force_due`) and wakes the plan loop without touching
  Claude's or Codex's schedules. A source whose parts are all off wakes
  nothing. The usage loop's providers half is one pass for every provider in
  it, so a Check on one of Neon, Sentry, Vercel or Copilot reads all of them,
  as a save does.
- **Usage → Neon**: an *organization* API key. The non-secret `org_id` is a
  normal preference, not a credential-store item. Neon and Vercel (a token and
  a team id) are saved from the source's steps or page, so the key and the id are
  written together by `store::source_save`, never by a Save beside the
  key.
- **Usage → Sentry** and **Sentry Crons**: the *same* read-only `org:read`
  token and org slug — one credential, two panels, so saving or clearing it
  wakes both poll loops or one keeps describing the previous token for an hour.
  Sentry is added in steps with two parts (Usage, Scheduled jobs) that share the
  token and the slug: the save table keeps a shared key while any part naming it
  is ticked, and each part's own flag (`sentry_usage_enabled`,
  `sentry_crons_enabled`) is what switches its loop on, since the token alone
  cannot say which one was picked.
- All credentials live in the OS credential store (`crates/store::secrets`),
  never in `store.json`. On macOS they are consolidated into one item,
  `secrets_v1`, under service `app.solador.desktop`; see `app/README.md`'s
  "Consolidated credential item".
- **`LEGACY_APP_DIR_NAME` must not be renamed.** It names the config dir from
  before the rename, and is what the store migration reads *from*. The
  keychain side of that rename (adopting credentials from the pre-rename
  service) has been removed: nothing reads `com.sassydog.devcanopy` any more,
  so `SERVICE` itself is now the one name that must never move — a move
  orphans every stored credential at once, and orphaned is worse than
  deleted, because they stay there being useless.
- The Actions billing panel reads the organization's billing endpoints with a
  dedicated fine-grained PAT (`SecretKey::ActionsBillingToken`, item
  `actions_billing_token`; Organization → Administration: read, created by an
  org admin) and the organization's login (`actions_billing_org`). The token is
  never the GitHub account's, is re-read from the credential store on every
  pass by `poll_actions_billing`, goes straight into
  `actionsbilling::ActionsBillingClient` (whose `Debug` redacts it and whose
  errors carry no string a transport produced) and appears in no payload. The
  crate is app-only (`scripts/agent-deps-guard.sh`). The panel's view is
  `app/src-tauri/src/actions_billing.rs`; see `docs/PANELS.md` for the two
  clocks (the poller's footer and freshness, and the report's `usage through`
  line, which is in neither).
- The Azure Cost panel stores no credential: it mints a short-lived,
  container-scoped SAS per poll by shelling out to the Azure CLI (`az`, signed
  in as the operator).

### Responsive layout (a tile's Full view)
- `crates/viewmodel/src/cockpit.rs` holds the sizing math. Pure values, no UI:
  it decides column counts, never how anything is drawn. There is no
  arrangement of panels to decide any more: a tile's Full view is one panel
  across the window (Solador's Full view, which arranged all of them, is gone,
  #647).
- The model is CSS `repeat(auto-fit, minmax(<min>, 1fr))`, **not** global
  `sm/md/lg` tiers: every panel declares its own `PanelKind::min_width` and
  breaks only when *its* content stops fitting. A new kind that omits it fails
  to compile (the `match` is exhaustive), and
  `every_panel_kind_declares_a_positive_min_width` fails on a zero.
- **`panel_columns(kind, width, spacing)`** is how many content columns one
  panel affords at the width it is given: the same `auto-fit` arithmetic over
  that panel's own `min_width`, capped at `PANEL_MAX_COLUMNS` (two). The
  `cockpit` payload carries one figure per panel (`panelColumns`) and the
  frontend applies it; it never derives a column count itself.
- **`host_columns`** is how many host cards sit side by side in a Machines
  tile's Full view (`hostColumns`), over `HOST_CARD_MIN_WIDTH`
  (`hostCardMinWidth`). **`host_tabs`** collapses the cards into a tab bar
  (`host_tab_bar`) only when the tile's `hostOverflow` is `tabs`, the cards have
  stacked to one column and there is more than one host; stacking stays the
  default so an unset preference keeps every host visible.
- **`volume_slots`** (`app/src-tauri/src/main.rs`) is the longest visible volume
  list across the cards when they are side by side, `0` when they stack or tab,
  so sibling cards reserve the same number of slots and their volume blocks
  align by construction. It is re-derived after the operator's hidden volumes
  are filtered out.
- All of it is sized from the window inside the Full view. The tile's own
  `coreRowSpan`, `hostOverflow` and `rowGapPx` reach it through `HostLook`; the
  tile owns the settings, the window owns the width.
- **A read that names a tile is the Full view's read.** The frontend sends
  `{tile}` only from a tile's Full view (`tileArgs` in `app/ui/dashboard.js`),
  so Full-view-only content is decided in Rust, never hidden by the page. The
  Machines look (`coreRowSpan`, `hostOverflow`, `rowGapPx`) is applied only by
  `cockpit_for_tile`; a read that names no tile takes `HostLook::default()`. The
  Actions billing daily trend (#771) works the other way round: `view` builds
  `trend` and `trendNote` on every path, and `actions_billing::for_read` removes
  them from the `actions_billing` command's answer when the read names no tile
  (`actions_billing_read`). The dashboard does not go through that command: it
  builds its rows from `actions_billing_unscoped`, trend included, and the
  overview has no chart because **no row carries the trend**
  (`the_daily_trend_is_in_no_overview_row`, `dashboard.rs`). The overview never
  calls `actions_billing` (`panelWanted` is false there); a read with no tile is
  the boot read made before `dashboard.js` loads.
- **Unknown width (`<= 0` or NaN) stacks**: `host_columns` and `panel_columns`
  both answer 1, because stacking can never be unreadable. Assuming wide is what
  let a dead measurement pass for a deliberate layout.
- The per-core CPU grid picks its columns from `core_column_ladder`, which obeys
  the same two invariants `core_columns` documents: divide the core count
  evenly, stay at or below `CORE_MAX_COLUMNS`, and leave **at least two rows**.
  Until the one-row fix it offered every divisor, including the count itself,
  rendering a 10-core M1 Max as one row of ten stretched cells while
  `core_columns` was answering 5 × 2 and passing all of its own tests.
  `aligned_core_ladders` aligns sibling cards' rungs so cards in a row share one
  core-block height.
- The retired `layout` key (and the global `core_row_span`, `row_gap_px` and
  `host_overflow_mode`) is read once, by `lenient_layout_overflow`
  (`crates/store/src/lib.rs`) and its siblings, for the upgrade copy onto tiles,
  and is never written (#647). A value with no tile to apply to is dropped, not
  kept: a configured overview with no Machines tile (core rows, host overflow),
  an overview with no tiles, or a `detailViews` entry for a source no tile shows.
  Solador's Full view, the only other place they applied, is gone, and the next
  save writes none of the legacy keys (`carry_view_settings_onto_tiles`).

### UI Design
- Dark mode optimized; glanceable tiles on an overview, each opening into a Full view of its panel.
- Status indicated by color: green (good), orange (warning), red (error).
- Designed for persistent full-screen display on a second monitor.
- **Minimizing** (`app/src-tauri/src/minimize.rs`) is a last step over a finished
  payload: `apply` for `dashboard_view`, `apply_full` for a Repos tile's Full view.
  It drops what a minimized tile, owner, machine or AI card no longer shows, so
  scopes, totals and alerts are worked out as if nothing were minimized. **A new
  place that prints a repo's name goes through it**: `held_back` answers for text
  outside the tiles (the approval notification, the alert panel), and an owner's key
  in the page is `owner_key`, a stored hash that must not change. JS shows a click
  before it is saved, by blanking the same rows, and never opens anything before
  Rust answers.
- Overview Machines has numeric CPU/RAM meters, GPU and GPU-memory meters below
  them (never threshold-coloured; GPU memory always reads `VRAM`, and only when
  the producer sets `gpu.unifiedMemory` do RAM and VRAM carry a "Unified memory"
  tooltip; both totals are whole GB), and a full-width Disk strip for the fullest visible
  volume (`disk_volume` in `app/src-tauri/src/dashboard.rs`). **Hidden volumes**
  (`Host.hidden_volume_mounts` / `Settings.local_hidden_volume_mounts`) are
  filtered once per frame by the `cockpit` command's `apply_machine_preferences`
  (via `app/src-tauri/src/volumes.rs`, on `cockpit_with`'s payload), before the
  Hosts panel or the dashboard reads a card, so a hidden volume never
  colours the strip, names itself in the status or raises attention. The list's
  one home is the Machines tile's page → **Volumes shown** (rule 4: shared
  by every Machines tile, saved on the click); Hide on the tile's Disk strip and
  Hide / Unhide in Detail are shortcuts to the same list, all through
  `machine_set_volume_hidden`. A Machines tile's
  `showDisk: false` (its page's **Disk strip**) drops the strip from that tile's
  rows only, in `tile_view`; status, attention and Detail are unchanged. Each
  machine renders as an inset card. GitHub tiles persist row limits
  (including All); Repos also persists selected repository identities, column
  sorting and its **Layout** (`repoLayout`: `cards` or `sections`, `cards` for a
  store written before it), and groups its rows by owner, with the row limit
  applied per owner and each owner's totals counted over the tile's scope (the
  rows past the limit included, nothing outside it); Runners supports OS +
  architecture groups, split by the runner group labels above. `viewmodel::dashboard` owns sorting/aggregation.
  Architecture is carried from GitHub's standard labels through the runner
  roster so absences retain their type, and every label is carried the same way
  so absences retain their group; unknown stays unknown.
  See `app/README.md` for controls, count meanings and responsive behavior.
- **A tile's settings page** (`tile-settings.js`, `tile-shared.js`, `fields.js`)
  has no Apply. `fields.js`'s `saving` is the one rule for when a field saves, what a
  refusal does and when a reading may repaint it. Tile edits go through
  `soladorDashboard`'s queue in `dashboard.js`, one `dashboard_save` at a time;
  shared settings use their own commands and are outside Undo. **Configure**
  (`openTilePage`) calls `soladorSettings.open({page, focus})`, and closing
  Settings calls `soladorDashboard.returnTo` to go back to the tile.
- **Where a setting lives**: see `app/README.md`'s section of that name — what
  changes a tile goes on its settings page, what reaches a source in Settings →
  Sources, what is app-wide and every refresh rate in Settings → App. What every tile of a type shares is
  on each of their pages, under **Every <source> tile**. Its inventory names the follow-up (#616) for the
  settings that do not fit yet.
- **Settings search** (`app/src-tauri/src/search.rs`, `app/ui/settings-search.js`):
  the index is derived from the finished settings payload, `dashboard::configure` and
  the shared editors' own builders, so a setting added there is found without another
  edit. Written out in `search.rs` is only what no payload lists: the controls of a
  host's, an account's and a status page's own page, and the other words people use.
  It holds names, **never a saved value or a token**
  (`the_index_never_holds_a_saved_value`), and says whether a credential is stored only
  where the page's own tick does: an API key part's tick is "a key is stored". A part's
  `summary` is not indexed, because Copilot's quote the saved username and organization. A focus
  key is a control's `data-setting`; `focusSetting` opens any closed `<details>` around
  it and falls back to the page's heading. Two specs in `settings-search.spec.js` hold
  the index and the controls to each other, both ways, over two Rust dumps: the ordinary
  sample settings, which have parts that are off, and `--dump-settings --every-source`,
  which has every source added (a third spec fails if a kind in the catalog has no row).
- **A save's answer waits for the mouse** (`app/ui/fields.js`): a press on a button
  leaves the field, which saves, and a refusal inserted above that button would move it
  before the release and lose the click. `saving` holds every answer while a press is in
  progress, other than one on a menu; a release, a cancel, a context menu, the window losing focus or a move with
  no button down ends it.
- The Actions billing tile's page → **Billing alerts** (#770), modelled on
  Machine alerts, has the spike rule's multiple and floor and the list of repos
  that should run no hosted macOS minutes (`store::actions_billing_alerts`;
  defaults 3, 1,000 minutes and empty). It is shared by every Actions
  billing tile, its Detail and its Full view, and each control saves on its
  `change` through `actions_billing_save_alerts`, answering with the re-rendered
  dashboard, outside the undo history; Settings → Sources
  carries none of it, because these settings change what a tile flags, not how a
  source is reached. Saving **refuses, never clamps**, one sentence each: a
  multiple not above 1, a floor that is not a positive whole number of minutes,
  an empty repo name, and a repo name with an owner (`owner/repo`, which the usage report's bare `repositoryName` could never match); duplicates fold, case-insensitively. A store written
  before the key loads the defaults. The rules run in `actionsbilling::hosted`
  and are evaluated at view time (`actions_billing::view` takes the settings),
  their rows riding the tile's payload (`alerts`) into the `actionsBilling` arm
  of `dashboard::source_rows` (red when tripped). No banner: `deliver_banners`
  does not see them.
- The Machines tile's page → **Machine alerts** has the shared CPU/RAM alert
  thresholds and a per-machine override for each machine, including the local
  one, saved a row at a time as the row is left (`machine_save_alerts`, answering
  with the re-rendered dashboard; Settings carries neither). Defaults remain 70/90%.
  The CPU pair applies to **sustained** load (#545): the minimum of the last
  `CPU_SUSTAIN_SAMPLES` (60, about a minute) samples in `HostHistories.cpu`,
  carried on the card as `cpuSustainedFraction`, so a build or test run does
  not flap the row. With fewer samples than the window (just launched or just
  added; it counts successful samples, so an outage does not reset it) it is
  absent and the CPU raises no alert; the meter's fill and `%` stay the live
  sample. The RAM pair applies only to machines that do not report the
  kernel's memory-pressure level (a Mac does; see Hosts & metrics).
  `store::machine_alerts` owns persistence/validation; the shell applies the
  resolved limits to cached numeric fractions on every render, so meter colors
  and dashboard attention agree without restarting host pollers.
- Machine Details (Table/List) can acknowledge CPU/RAM warnings independently
  per stable host ID. `settings.machine_alerts.acknowledged_warnings` persists
  until explicitly cleared, even across recovery/critical episodes. Only warning
  severity is excluded from attention: colours remain truthful, critical always
  breaks through, and disk/thermal/connection problems are unaffected. The
  overview meter and Detail both mark an acknowledged warning with a muted ✓
  beside the value (tooltip), never a standing text line.
  `machine_acknowledge_warning` saves before rendering, rolls back on failure,
  and does not enter dashboard layout undo history. Host deletion removes its
  acknowledgements. Polls started before the save cannot overwrite its response.
- Attention chips toggle an inspector whose target Rust authors (`target` on
  each `attention` entry, `dashboard::chip_target`): `{tile}` opens that tile's
  Detail when exactly one visible tile keeps every row needing attention (the
  `in_scope` / `matching_rows` row ids), otherwise `{trouble}` is a panel not
  tied to a tile (items, links to each tile's Detail, **Add tile** with no
  visible tile, and `manage`, the source id and label behind **Manage source**
  on every trouble panel). `attention` is ordered by Rust (red, amber, muted,
  stable by source order) and the frontend paints it as sent; `attentionAll`
  and the `attentionMore` label (`{count}` placeholder) back the **+N more**
  button, where JS only measures how many chips are clipped. A hidden tile is never a target and no chip opens Solador's Full
  view. One chip is not a source's (#871): `Sources · N`, built by
  `dashboard::view_with_setup`, whose target is `{settings: {source: "setup"}}`,
  so `openChip` calls `soladorSettings.open` rather than opening an inspector
  (`settings::view_route` answers a `rows` list that Settings → Sources lists
  alone). N is `settings::setup_rows`, the Sources page's own rows whose status
  needs attention (`status.attention`: `Token needed`, a missing input, `Needs
  Actions billing`, `Re-pair needed`, `Not paired — not polled`, `Not read` for a credential
  store that did not answer, OpenClaw's pending pairing), over `App::stored_secrets`: a `StoredSecrets` snapshot
  (`None`, so no chip, until filled) that `refresh_stored_secrets` fills at launch
  and `settings_payload` refreshes, so Settings opening and every settings
  command's answer refresh it, and the hand-off channel's host add does too.
  `dashboard_view_in` reads that snapshot and never the credential store (a
  refresh must add no credential-store read, `settings::connection_route`'s rule),
  and takes OpenClaw's raw `settings_facts`, not `openclaw_settings_facts`,
  whose device-key fallback does read it. The snapshot's lock is a leaf, and the
  credential store is read with no other lock held, never under the store's.
  A credential changed outside the app is stale until the next refresh point. Detail defaults to compact
  tables, with a Table/List choice persisted per tile (`detailView`, and
  `runnerFullView` for a GitHub Runners tile's Full view); a Repos tile's
  Detail lists each owner's repos under its name in either.
  Summary stays compact and Full keeps source-specific controls.
  Grouped runners open inline Detail, like Machines, filtered by the Rust-authored
  group identity each runner row carries (`groupId`, label split included);
  membership and counts refresh together.
  A tile's footer ends in a **View** button (`views` in the tile JSON,
  authored in `dashboard.rs`'s `TILE_VIEWS` plus `CONFIGURE_ACTION`) whose menu opens Detail, Full
  view or the tile's settings page (`VIEW_ACTIONS.configure`, #820); the frontend paints only the view ids its `VIEW_ACTIONS` can open, and
  an open menu is rebuilt with the footer on each repaint. The overview's
  unforced 1s repaint waits while one of its buttons is pressed (`pressHolds()`
  in `dashboard.js`): a button replaced between press and release never gets its
  click (#957). The reading is still stored, and the next tick paints it. The
  press is followed by events, not `:active`, which WebKit leaves matching when
  focus moves off a button held with Space. It ends on `pointerup`,
  `pointercancel`, `contextmenu`, the Space `keyup`, focus leaving a
  Space-pressed button (not a mouse-pressed one: WebKit clears its focus on the
  press, #854) and the window losing focus. It holds nothing once the button is
  removed or disabled, and at most five reads (about 5s), so a release no event
  reports cannot leave old readings on screen. The menu follows
  the WAI-ARIA menu button pattern: the button carries `aria-controls` (only
  while the menu exists) and the menu `aria-labelledby`, items hold a roving
  `tabindex="-1"`, and Arrow keys wrap while Home and End go to the first and
  last item; Escape and Tab close it. A tile that leaves the overview takes
  its open menu with it.
  Detail opened from a tile (View, `N more`, a row or a runner group) offers
  **Full view**, the tile's Full view: its source's panel holding only the tile's
  rows (the panel command takes the tile id, refuses a gone, hidden or
  foreign tile before it builds or prints anything, and `tile_scope` filters,
  never inserting a key the payload lacks; the ids it keeps are the ones
  `dashboard::source_rows` names, which `tile_scope`'s drift test checks per
  source; Machines cards are built once per poll and filtered before layout,
  while `No hosts configured` still counts the configured hosts, not the
  kept cards),
  titled with the tile's name, with Rust's `fullNote` under the header row when
  the scope filters (`Scope: …`, plus the totals clause on every source but
  Machines, which has no totals). Until the tile's own first reading lands the
  body (and Machines' host tabs) is hidden under Rust's `fullLoading` line, a
  read the backend refuses keeps the body hidden and swaps that line for
  `labels.tileReadFailed` (`tileFailed`, #656; a failing Machines read first
  asks `tileGone`, which closes the view when the tile has left the overview,
  and any other failing `cockpit` read swaps the line for `cockpitFailed`),
  and a reading that returns
  after Escape or a switch to another tile is dropped in `callRust`
  (`app.js`), once for every renderer; a scope that keeps nothing shows the
  tile's own `empty` sentence, carried as `tileEmpty` (`scoped_empty`, #640);
  the sentences that are the source's (its loading line, its own message) are
  left to the panel body (#656).
  It keeps the selected group, and Full's
  All runners clears that filter. Escape, the toolbar's Overview button (`labels.back`, painted first in the
  toolbar only in a Full view, #820) or the toolbar toggle returns to the
  overview, focused on that tile's View button; a tile hidden or removed meanwhile sends the
  overview back with `tileGone` and closes the Detail opened from it. The
  overview's 1s read keeps running in a tile's Full view only to notice that,
  and repaints nothing there but the tile's heading: `updateView` runs on a
  forced render, so the open panel is not rebuilt every second. Detail from an
  attention chip carries its tile like any other, so its Full view is that
  tile's. (The `full` action, a whole source's panel, is gone with Solador's Full
  view, #647.) A trouble panel
  closes when Rust stops reporting its source's trouble.
  Full Runners shares the same Table/List preference and table styling. Detail
  columns have fixed widths so live readings cannot shift their neighbors.
  Machine Detail volumes sort by mount and align used/total/percentage, each
  with Hide, and hidden mounts listed beneath with Unhide; Full
  host cards retain their fullest-first order. Overview and Full view share one
  compact wrapping toolbar without a background frame or divider: the attention
  chips on the left in the overview (or the **Overview** button in a Full view)
  and the actions at the top right (with the optional window-size readout next
  to them when enabled) in a 40px band pinned to the top of the window. It is the window's top bar. On
  macOS it is the title bar itself: `titleBarStyle: "Overlay"` puts the traffic
  lights over its left end, the bar clears them by Rust's inset
  (`window_chrome`, `src/title_bar.rs`), and Tauri's
  `data-tauri-drag-region="deep"` makes it drag the window. On Windows the
  native title bar stays above it (app/README.md, **The title bar**). Fit window to tiles, Edit dashboard
  and Settings use the same icons in both views, with Add tile and Undo icons
  during editing. Fit window to tiles sends `document.body`'s
  measured height and the viewport's to the `window_fit_height` command
  (`src/window_fit.rs`), which moves the window's height by the difference (a
  relative resize, because macOS Tauri counts the title bar in `inner_size`)
  and keeps its width. No `core:window:*` permission that resizes is granted
  (the only window grants are macOS's two drag-region ones,
  `capabilities/macos-titlebar.json`), so the frontend never resizes the window
  itself. The arrow beside it opens **Fit now** and **Autosize**
  (`app/ui/autosize.js`): the same command asked for whenever the content's height
  settles, until Rust sees the window's height leave the one it last set
  (app/README.md, **Remembered window size and position**).
  Tooltips appear on hover or keyboard focus. Dashboard action successes are
  announced and also painted as a non-live `.db-action-note` in the open
  inspector (else directly under the sticky toolbar) until
  the next action clears it; failures stay beside their controls, and reading failures
  under the top bar. About puts update controls above naturally flowing
  status/help/notes without nested scrolling. Notes format headings, lists,
  emphasis and code through DOM nodes; HTML stays text, and URLs stay selectable.
  Settings' heading row is the same pinned bar, with Done centred in its band
  and the overview's 12px side gap.

### Error vocabulary (`crates/fault`)

3. Handle errors gracefully with user-friendly messages; `user_message()` on
   error types is the repo-wide convention. **Error enums classify; `crates/fault`
   owns the words** (#352, #354): every state the `Fault` vocabulary names
   renders `Fault::message(vendor)`, with the one thing only that crate knows
   appended — a stock sentence is the floor a message may not fall below, never
   a cap on how specific one may be. A `self.to_string()` fallback is how a
   transport error, a request URL and a storage path each reached a panel
   footer, so `user_message()` writes out every arm. Reading 401/403/404 as
   *account* states is true of an org-scoped read and false of a host agent's
   endpoint or a public status page, so that classifier is **private** to
   `crates/fault` (#364) — a caller with no sharper reading takes
   `fault::http_status_message`, which classifies only the two status classes
   that mean the same thing everywhere. The vendor slot is an untyped `&str`
   carrying two grammatical categories, and `Fault::ToolUnavailable` and
   `Fault::SignInExpired` are the two sentences that need a program's name
   rather than `"that host"` (one says to install it, the other to run it).
