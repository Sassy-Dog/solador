<img src="brand/mark.svg" alt="" width="72" align="left" hspace="16" vspace="4">

# Solador

A cockpit for everything around your code — machines, CI, containers, spend,
vendor status, agents — read at a glance from a second monitor.
**[solador.app](https://solador.app)**

<br clear="left">

![The Solador overview](site/assets/screenshots/overview.png)

The mark is a tiler's 3×3 grid with **one tile out of true**, and the name is
Spanish: *solar* — to floor, to pave, to tile — plus *-dor*, the tradesperson
who lays them. The odd tile is the whole point. A grid where everything is
square says nothing; what you want from a wall of panels is to notice the one
thing that isn't right.

---

## Download

**[Get the latest release →](https://github.com/Sassy-Dog/solador/releases/latest)**

| Platform | You want | Notes |
|---|---|---|
| **macOS 14+** | `Solador-<version>.dmg` | Universal — Apple silicon and Intel. Signed, notarized and stapled, so it opens without a Gatekeeper argument. Open it and drag Solador onto the Applications shortcut beside it. Checks for an update on launch and never installs one behind your back. |
| **Windows 10/11** | `Solador_<version>_x64-setup.exe` | x64, Authenticode-signed. Checks for an update on launch and never installs one behind your back; Install closes Solador and reopens it on the new version. An install that predates the first release carrying this has to install that release by hand, once. |
| **Linux** | — | No cockpit build. Linux runs the [agent](agent/), which is how a Linux box appears in someone else's cockpit. |

**The agent is not in that release.** It has a release train of its own
(`agent-vYYYY.M.N`), found through a signed feed on a permanent `agent-latest`
release rather than through "latest release" above, which is the cockpit's.
[`agent/deploy/install.sh`](agent/README.md) does the finding, the signature
check and the install for you; `agent/README.md` is the reference.

Prefer to build it yourself? See [Build from source](#build-from-source).
Windows 10 also needs the WebView2 runtime; Windows 11 already has it.

## What you get right away

A fresh install of Solador reads nothing until you add it, and an upgrade keeps
what it already watched. Open **Settings → Sources → Add source**, and these
need no account, no sign-up, no server and no token:

- **This machine** — per-core CPU, memory, disk and network rates, GPU and
  battery, sparklined at 1 Hz, and whatever `docker`, `podman` or `tart` you
  already run.
- **Service health** — the public status pages of the vendors your cockpit is
  already reading, with a desktop notification when one changes in either
  direction (on by default, and easy to turn off). The list is *derived*, not
  shipped: add GitHub and GitHub appears, add Anthropic and Anthropic does. Add
  any Atlassian Statuspage of your own in Settings and it is watched alongside
  them.
- **AI Usage, with Anthropic's Local usage picked** — token rollups folded up from the
  Claude Code logs already on your disk. No key, no account, nothing leaves the
  machine.

Everything after that is opt-in, one credential at a time. A panel you haven't
set up shows a muted line saying what it wants — never a red error. *Setup is
not failure*, and the code says so in as many words.

## What it shows

The app opens on five compact tiles. **Edit dashboard** lets you move, hide,
duplicate and scope them, or add a view of any of the eleven sources below.
The arrow beside a tile's name, a repo owner, a machine or an AI Usage card
minimizes it to one line, and a GitHub Repos tile can leave a minimized owner's name
off the screen too. **Needs attention** includes hidden sources. A tile's **View** menu opens its
**Detail**, or its own **Full view**: the source's full panel holding only that
tile's scope, under the tile's name; **Escape** returns to the overview. Both
views keep the Solador logo and name and the same **Fit window to tiles**,
**Edit dashboard** and **Settings** icons at the top right. **Fit window to tiles** shrinks or grows the
window's height to the tiles, so no empty space is left below them; **Autosize**, in the menu
beside it, keeps doing that until you change the height yourself. Editing also offers **Add tile** and **Undo** icons; every icon has a
tooltip on hover or keyboard focus.
Sources stay in **Settings**.
Machines includes colored CPU/RAM utilization bars, GPU and GPU-memory meters
(VRAM, with a Unified memory tooltip on Apple Silicon) for machines running local models, a Disk
strip for the fullest volume, and persistent acknowledgements for expected
warnings on a specific machine and metric; critical alerts still need attention.
Volumes you don't care about can be hidden per machine from the tile, Detail or Settings,
and a Machines tile can drop its Disk strip. GitHub Repos groups
repos by the owner they live under, as one card per owner or one table with a section
per owner, and supports per-tile repository selection, sortable columns and an All rows option.
Runners can show every individual runner or counts grouped by OS and architecture,
optionally split by runner labels you list on the GitHub Runners tile's settings page — `runner-large`,
say, to see large and small runners apart. Only an OS and architecture where a runner
carries one splits, and Detail and Full show every runner's labels.

| Panel | Reads |
|---|---|
| **Hosts** | CPU, memory, disk, network, GPU, battery — this machine, plus any host you can reach that runs the [agent](agent/) |
| **Containers / VMs** | docker, podman and tart, locally and on every host |
| **GitHub Repos** | running workflows, open issues, ready work and PRs (with Dependabot's count), longest-running elapsed, branch and worktree counts, grouped by owner |
| **GitHub Runners** | your self-hosted runners, with an absence roster for the ones that should be there and aren't |
| **AI Usage** | every AI vendor in one tile, whichever parts you set up: Claude's, Codex's and Antigravity's plan limits (the plan's name where it has one, a meter per 5-hour and weekly window it has or an Enterprise seat's dollar budget, and whether the current pace runs out before the reset; Claude's and Codex's can also come from another machine's agent, one card per subscription), your Anthropic and OpenAI organizations' API spend this month, one Copilot card (your own plan or employer seat with its limit and reset, and the additional usage GitHub billed this month for an organization you administer, every product billed in credits, with the models using the most under their products, and for you personally), and this machine's Claude Code token rollups |
| **Usage** | Neon, Sentry and Vercel consumption |
| **Azure Cost** | the daily cost export, month to date: on its tile, a meter of the month's spend against your budget (or last month's total without one), with a tick for how far through the month you are, and a day-by-day spend chart; its Full view adds the prior month, the projection (against your budget if you set one), and the top resource groups and resource types |
| **Actions billing** | your GitHub organization's hosted Actions minutes and net spend this month, by SKU and by repo, against its Actions budget, flagging a repo's daily spike and hosted macOS minutes on repos you list as self-hosted, a day-by-day hosted-minutes line in its Full view, and how far behind the report is |
| **Sentry Crons** | every cron monitor that is not `ok`, and **how long it has been broken** |
| **Service Health** | availability for the vendors you already read — GitHub, Anthropic, Vercel, Neon, Azure — plus any Atlassian Statuspage you add |
| **OpenClaw** | an [OpenClaw](crates/openclaw/) agent farm, over a live WebSocket — the one panel that is event-driven rather than polled |

<details>
<summary>See the panels up close</summary>

| | |
|:--:|:--:|
| ![Repos](site/assets/screenshots/panel-repos.png) | ![GitHub Runners](site/assets/screenshots/panel-runners.png) |
| ![Containers](site/assets/screenshots/panel-containers.png) | ![Usage](site/assets/screenshots/panel-usage.png) |
| ![AI Usage](site/assets/screenshots/panel-ai-usage.png) | ![Sentry Crons](site/assets/screenshots/panel-crons.png) |
| ![Service Health](site/assets/screenshots/panel-services.png) | ![Azure Cost](site/assets/screenshots/panel-azure-cost.png) |
| ![OpenClaw](site/assets/screenshots/panel-openclaw.png) | |

Each tile has its own settings page (**View** → **Configure**), with a live preview.
Its **Full view** settings are how that panel is laid out: CPU core rows, row
spacing, host overflow, Table or List.

</details>

## Connect what you care about

Add these in **Settings**, in any order, whenever you feel like it.

| To see | Give it |
|---|---|
| **Repos and Runners** | a fine-grained GitHub token, read-only on Actions, Contents, Issues and Pull requests, plus the organization permission Projects (read) for the READY backlog column. Added in steps (the token and a name, then the organizations whose runners it watches) and saved only at Finish; you can add several accounts. It finds your repos itself — [step-by-step walkthrough](docs/github-setup.md) |
| **Other machines** | the [agent](agent/) running on that host, plus its address and bearer token |
| **Usage** | a Neon org key and its org ID, a Sentry `org:read` token and org slug, a Vercel token and its team ID — each optional and independent. Neon, Sentry and Vercel are added in steps and saved only at Finish |
| **Claude and Codex plan limits** | nothing to paste: Settings → Sources → Add source → **Anthropic** or **OpenAI**, pick **Plan limits**, and Solador reads that tool's own saved sign-in (Claude Code's keychain item on a Mac, which macOS may ask you to allow, or `~/.claude/.credentials.json`, whichever is newer; `~/.codex/auth.json` for Codex), and, for Claude, the plan's name from `~/.claude.json`. It also reads, about once a minute, which account the sign-in belongs to (the account and organization IDs in `~/.claude.json`, or the account and user IDs in Codex's `auth.json`) and keeps only a one-way hash of it, on this machine and sent nowhere, to notice when you switch accounts. It only reads: the sign-in is never copied, stored, refreshed or changed. Both plan endpoints are undocumented and may change. Off until you pick it and press Finish |
| **Claude and Codex plan limits from another machine** | the [agent](agent/) on that machine, told to report them: re-run its installer there with `install.sh --plan-usage=claude,codex` (or `bash bootstrap.sh --plan-usage=claude,codex` without a checkout), as the user who is signed in to those tools. Off until you do, and there is nothing to turn on in Solador: each subscription gets one card, with the most up-to-date reading from the machines you turned it on for. The agent reads that tool's saved sign-in there and asks Anthropic or OpenAI itself. What leaves that machine for Solador is the figures, the plan's name and a one-way hash that tells two subscriptions apart, never the sign-in or an account ID, and whoever holds the agent's token can read them. It needs an up-to-date Solador and an agent release that can report plans; the installer refuses an older agent. An agent installed with `--system-daemon` can't report them, because its service user has no Claude Code or Codex sign-in. [Details](agent/README.md#plan-limits) |
| **Google Antigravity plan limits** | nothing to paste: Settings → Sources → Add source → **Google Antigravity**, pick **Plan limits**, and Solador runs the official `agy usage --json` CLI on the plan-limits cadence with `agy`'s own sign-in, for a meter per model group's 5-hour and weekly limit. It never reads, stores or changes a credential. Off until you pick it and press Finish |
| **Anthropic and OpenAI API spend** | an Admin API key, in the same steps. Anthropic's starts `sk-ant-admin`, and only a Console organization can create one. OpenAI's comes from your organization's settings. An ordinary API key is refused. Kept in your OS credential store |
| **GitHub Copilot** | Settings → Sources → Add source → **GitHub Copilot**, in three independent parts. *Organization* shows the whole pool of an organization **you administer**, not your own usage, counting every GitHub product billed in AI credits (Copilot among them) and listing them by product. It needs nothing new: it reads with the **Actions billing** token and organization below (permission: Organization permissions → **Administration: Read**; no permission named for billing or Copilot does this), so set that up first (Solador refuses the part until you have). *Personal* covers your own Copilot plan **or a seat an employer assigns you** (its limit and what you've used of it). It needs a fine-grained PAT and your GitHub username, and no permission named for Copilot or billing; the figure comes from an endpoint GitHub doesn't document, so a change on GitHub's side shows `—` rather than a wrong figure. *Billed to you* shows anything billed to your own account, with the same token and username, which must then be owned by your own account with User permissions → **Plan: Read**; leave it off for a seat an employer pays for. Added in steps and saved only at Finish; the personal token is kept in your OS credential store; [how to create it](docs/github-setup.md#github-copilot-token). All three land on one **Copilot** card in the AI Usage tile: the seat's budget meter, then each billing part as an **Additional usage** line (GitHub's own term) with whose bill it is beneath |
| **Azure Cost** | a daily cost export in blob storage (its storage account and container) and, optionally, a monthly budget. There is no credential to paste: it signs each read itself with the `az` CLI you're already signed in to. Added in steps and saved only at Finish |
| **Actions billing** | a **billing token of its own** (not the GitHub account's) and the organization's login. The token is a fine-grained PAT whose resource owner is the organization, with Organization permissions → **Administration: Read** and nothing else, created by an organization admin. Added in steps and saved only at Finish; [how to create it](docs/github-setup.md#actions-billing-token) |
| **Sentry Crons** | the same Sentry token as above — one credential, two panels. Sentry's steps ask which of the two you want, and the token and slug once |

**On reaching other machines:** the cockpit speaks HTTP to a host and a port —
or HTTPS, for an agent you have paired with, in which case it trusts exactly
the certificate whose fingerprint you compared and approved — so **any network
path works**: a LAN, a VPN, WireGuard, ExpressRoute, Tailscale, an SSH tunnel.
It does not care how the packets get there. The agent
binds the host's Tailscale address when there is one, and only that, so a
machine that is not on your tailnet cannot reach it on the LAN until you
[bind all interfaces](agent/README.md#reaching-a-tailscale-host-from-the-lan-too)
and pair the LAN address. A TLS host with no
Tailscale binds all interfaces (`0.0.0.0`), protected by the bearer token and TLS,
so firewall its port or set `SOLADOR_AGENT_BIND` on a host with a public address.
The cockpit, for its part, never sends the token over plain HTTP anywhere but
loopback or Tailscale: a host you have not paired is only polled there. See
[`agent/README.md`](agent/README.md).

### Let a coding agent add a host

The app is also a command-line tool that adds a host over your own
ssh: `solador-app host add --ssh` reads the agent's certificate fingerprint and
token on the host and hands both to the open app, which checks the certificate
and the token itself before it saves anything
([reference](app/README.md#adding-a-host-from-the-command-line)). It changes the
host only where a flag allows it, and never runs `sudo`. To hand the job to a
coding agent (Claude Code, Codex, …), give it this, with your host filled in.
The prompt is written for macOS: on Windows, the same command runs from
`solador-app.exe` (the full path to it in Solador's install folder; a copy or
hard link of it named `solador.exe` works as `solador`), so replace the path in
its second line with that one (and "this Mac" in its first with "this PC").
Its ssh steps use Windows' own `ssh.exe`, which has not been tried on a real
Windows machine yet.

```text
Add <user>@<host> to Solador on this Mac with Solador's own command-line tool.
Below, solador-app means /Applications/Solador.app/Contents/MacOS/solador-app;
if Solador is installed somewhere else, ask me where.

1. Run: solador-app host add --ssh <user>@<host> --dry-run
   If it refuses and its message says to pass --install, --enable-tls,
   --bind-all or --address, show me the message word for word and ask me
   which, if any, to add: --bind-all has the agent listen on every network
   the host is on, a public one included, with only its token guarding it.
   --address takes a value: use the one the message names, or ask me; never
   guess one. Add only what I agree to, then run the dry run again. Repeat
   until it prints "Would pair ...". If a refusal names a flag the command
   already has, show me the message and stop.
2. Show me that plan, every "first:" and "note:" line included, and wait for
   my go-ahead. Then run the same command, with the same flags, without
   --dry-run.
3. Finish with: solador-app host list

Rules:
- Solador must be open. If the tool says it is not, ask me to open it. Never
  edit Solador's files or its keychain item.
- Never print, log or ask me for the agent's bearer token.
- Never use sudo. If the tool exits 3, show me the step it printed, wait for
  me to run it, then run the same command again.
- Any other refusal (an unknown ssh host key, an agent run by another user,
  SOLADOR_AGENT_REQUIRE_TAILNET, a Mac user with no login session): show me
  its message and stop. Re-run as another ssh user only if I say I can log
  in as them.
- Never remove SOLADOR_AGENT_REQUIRE_TAILNET, and never rotate or regenerate
  a token. If any message mentions --replace, show me and stop: pass
  --replace only if I ask.
- Do not accept a new ssh host key, edit ssh config, or install packages on
  the host.
```

## The one design rule

**Unknown is representable, and it is never rendered as zero.**

Every value a producer might fail to measure is optional the whole way down — an
absent reading decodes to nothing, and `0` means *measured zero*. A dash is a
dash:

- `—` means nobody could find out.
- A dimmed `0` means there are genuinely none.
- `≈` with an amber tint means the figure is inferred, not observed.
- An empty green panel is treated as a **bug**, because a panel that has never
  successfully read anything looks identical to one where all is well.

If you only take one idea from this repository, take that one.

## Your data stays yours

**No telemetry, no analytics, ever.** Nothing is collected about how you use it.

**Crash reporting is off until you turn it on** in Settings → Privacy. With it
off there is no client, no panic hook and no network path at all. Turn it on and
a crash is rebuilt from an allow-list of named fields before it leaves: host
addresses, host names, tokens, absolute paths, source lines and local variables
are not on that list.

**Credentials live in your OS credential store** — Keychain on macOS, Credential
Manager on Windows — never in the settings file. Apart from the vendors you
configure, with your own credentials, the app talks to nothing.

More detail in [SECURITY.md](SECURITY.md) and [docs/SECRETS.md](docs/SECRETS.md).

## Feedback

**This is the part I'd most like help with.** Solador has been shaped by one
stack, and the fastest way for it to become useful to more people is to hear
where it doesn't fit yours.

The single most useful thing you can tell me: **did you leave it open?** If it
earned a spot on your second monitor, which panels did the earning? If you
bounced off it, where — the download, the first launch, a panel that wanted a
credential you didn't want to create?

- **[Start a discussion](https://github.com/Sassy-Dog/solador/discussions)** —
  impressions, questions, a screenshot of your own cockpit, or an idea you
  haven't shaped into a request yet. No template, no ceremony.
- **[Open an issue](https://github.com/Sassy-Dog/solador/issues/new/choose)** —
  something's broken, or you have a concrete request. There's a **Feedback**
  template with no repro steps to fill in, if a bug report feels like the wrong
  shape for what you want to say.
- **Want a panel, or a vendor, that isn't here?** Say so. Panels are deliberately
  self-contained, so "watch X at a glance" is a tractable request rather than a
  rewrite.

Worth knowing up front, so nobody writes a proposal that was never going to
land: **alerting, history and retention, and anything requiring a server are
deliberately out of scope.** This is a window you leave open, not a monitoring
product. That boundary is what keeps it free of accounts, agents-as-a-service
and a bill.

## Contributing

Contributions are welcome, and [CONTRIBUTING.md](CONTRIBUTING.md) is written to
make a first PR straightforward: the dev loop, what CI runs, and the four
conventions here that are load-bearing rather than stylistic — chief among them
that **nothing may fabricate a value to fill a gap**.

A clean clone needs no credentials at all to build, run or test. Security
reports go through [SECURITY.md](SECURITY.md) rather than the issue tracker.

## Build from source

```bash
git clone https://github.com/Sassy-Dog/solador
cd solador
./dev                  # build and run (debug)
./dev run --release
```

You need [Rust via rustup](https://rustup.rs) — don't pick a version,
`rust-toolchain.toml` pins one and rustup installs it with `rustfmt` and
`clippy` on your first `cargo` run. On macOS you also need the Xcode Command
Line Tools (`xcode-select --install`; full Xcode is *not* required). On Windows,
the MSVC C++ Build Tools, plus the WebView2 runtime on Windows 10.

```bash
./dev test             # cargo test --workspace, plus the Playwright suite
./dev lint             # fmt + clippy — exactly what CI runs
./dev format
```

`./scripts/install-hooks.sh` wires lint to a pre-push hook.
[CONTRIBUTING.md](CONTRIBUTING.md) has the full table and the rationale.

Optional tools that simply make panels show more: `docker`, `podman` or `tart`,
and the Azure CLI. Every one of them is absent-tolerant — a missing tool makes
its panel say so, not crash.

<details>
<summary>How the code is laid out</summary>

```
app/src-tauri/   Tauri shell: one poll task per panel, plus the settings surface
app/ui/          Frontend — plain HTML/CSS/JS, no bundler
crates/          The real work: viewmodel, store, github, usage, subscription,
                 azurecost, actionsbilling, copilotusage, servicestatus, openclaw, localhost, wire,
                 agentclient
agent/           The per-host metrics agent (workspace member, Linux CI job)
tests/frontend/  Playwright suite for app/ui
tests/fixtures/  Wire-contract fixtures both agent/ and crates/ assert against
```

Every string and colour a panel paints is decided in Rust and published to the
frontend. The frontend lays out; it does not invent labels. The Tauri shell is
thin on purpose, so panels are testable without a UI —
[`app/README.md`](app/README.md) is the reference for the shell itself.

Screenshots in this README are generated, not captured
(`cd tests/frontend && npm run screenshots`). They render the real frontend
against showcase fixtures that Rust builds — a working morning with exactly one
thing wrong, which a test holds them to — so they cannot drift from the shipped
palette.

</details>

## Status

It ships, it's signed, and it runs all day — and it is still young.

**Working today:** signed and notarized universal macOS builds, a signed Windows
installer, an update check, and all eleven panels.

**Rough edges, stated plainly:**

- **Linux runs the agent, not the cockpit.**
- **The Service Health panel only watches what you actually read.** The vendor list is
  derived from your own configuration rather than shipped, so a cockpit with no
  credentials and no added status pages watches nothing and says so. That is
  deliberate — five hardcoded vendors are one maintainer's stack — but it does
  mean the panel fills in as you connect things rather than arriving full.
- **The Tauri IPC boundary has no automated coverage.** That is a decision, not
  an oversight: `tauri-driver` has no macOS support, so the only automatable
  host would be the Windows CI job — a large harness covering one build path.
  [`app/README.md`](app/README.md) carries the manual smoke checklist that
  covers it instead, along with a dated log of every run.

## License and the name

The code is **[Apache-2.0](LICENSE)**.

The Solador **name and mark are not** — Apache-2.0 §6 grants no trademark
rights. Use them to *refer* to Solador freely: a blog post, a comparison, a
talk, a package that integrates with it. Just don't put the mark on a fork, a
modified build, or a product of your own.

> Forks are welcome and the license permits them — just ship them under your own
> name.

Full terms, and the mark itself, in [brand/README.md](brand/README.md).
