# Solador panels

> Moved verbatim from `AGENTS.md` (#638), which is held under the org's 32 KiB guidance budget. Edit it here; `AGENTS.md` points at this file.

### The panels

- **Hosts** — this machine's card plus one per configured agent, in a
  width-aware grid (1s poll).
- **Containers/VMs** — local docker/podman/tart plus every host's agent, with
  grouping rules and presence memory (10s by default).
- **GitHub Repos + GitHub Runners** — per-repo CI health and counts (open
  issues, the board's **Ready** backlog, open PRs — the three also ride on the
  compact dashboard's repo rows in every presentation), local branch/worktree
  counts, self-hosted runners with the absence roster (one poll, one cadence:
  `PanelInterval::GitHub`, edited in Settings → Refresh rates, #615). READY is a GraphQL read (`crates/github::ready`),
  issue-side so no board identity lives in config; it needs the PAT's org
  Projects permission and renders `—`, never `0`, without it — and, alone
  among the four counts, says why in the panel footer (`ready_error`); an
  **Unreadable** repo also says why, on its own row (`unreadable_reason`, emitted
  as `unreadableReason`, and the overview Detail line `owner/name · reason`): the
  classified `user_message()` of the failed runs fetch, the failed account's
  reason, or a constant for a repo no account owns, never a raw error. Open PRs
  are a walk of `/pulls` (100 per page, refused past `PULLS_PAGE_CAP` rather
  than truncated), not the `per_page=1` trick, because the walk also yields how
  many Dependabot opened: the PRs count's tooltip (`7 open PRs · 5 from
  Dependabot`) and a **DEP** column after PRS in every Repos layout (the
  overview tile, Detail and the Full view).
  Repos are **grouped by owner**, the part of `owner/name` before the slash
  (compared case-insensitively, labelled with its first spelling in
  owner/name order, never defaulted), decided once in `viewmodel::repo_owners`.
  Every row carries its group's label (`github::attach_owners`), so `Acme/x`
  and `acme/z` sit under one owner in the tile, Detail and the Full view. A Repos tile's
  page has **Layout** (`repoLayout`, `cards` by default and for a store
  written before it), which chooses **Cards**, one box per owner, or **Sections**, one
  table with a header row per owner; the tile and its Full view both follow it,
  and Detail lists each owner's repos under its name. Each owner's header
  carries its totals: issues, PRs, Dependabot and how many workflows are
  running, over every repo **in the tile's scope**, the ones past the row limit
  included. A total that includes an unknown count is unknown and reads `—`.
  The tile's row limit applies **per owner**, each owner keeping its own
  "N more" line. In Cards, owners that fit share a row; one showing more than
  `CARD_SPAN_ROWS` (8) rows spans the width and splits its rows into columns.
  When any card or split column the tile paints is narrower than a small
  tile, every card in that tile keeps ISSUES, PRS and DEP only, so the columns
  line up (its dot still carries the status). The Full view's cards show REPO, ISSUES, PRS,
  DEP, JOBS and LONGEST, as many cards across as `cockpit::repo_cards` allows
  at the window's width (a second card only when each gets 320pt, at most 4), dropping LONGEST
  below 380pt and JOBS below 300pt; its Sections keep every column and repeat
  an owner's header at the top of a column that continues it.
  An owner can be **minimized** in a tile (`minimize.rs`): its repos leave that tile,
  its Detail and its Full view, and the header stays, as its name and totals or, with
  the tile's **Minimized owners show** (`minimizedOwners`) on `nothing`, as
  `Minimized` alone. The totals, the panel's counts and its alerts still include
  them. An approval notification does not name a repo that visible tiles cover only minimized.
  The org's runners are walked the same way (`org_runners`: 100 per page,
  `Link: rel="next"`, de-duplicated by `id`, refused past `RUNNERS_PAGE_CAP`
  pages with `TooManyToCount`): the roster reads a fetch as the complete
  registered set, so a partial list would walk every runner beyond it to
  `missing`. A refused walk takes the failure path, rows and absence clocks
  frozen, and its footer says so (`runners_error_message`) instead of the
  PAT-scope hint.
  Runner groups are OS · architecture, split by the operator's **runner group
  labels** (`store.json`'s `runner_group_labels`, edited on a GitHub Runners tile's
  page and shared by them all — see **Where a setting lives** in
  `app/README.md`). **An OS · architecture splits only where a listed label
  appears**: into one group per listed label a runner carries, plus `other`;
  one where no runner carries any stays a plain `group:OS:ARCH` with no
  `· other`. That split is decided once across every org's runners and
  remembered absences (`split_platforms`), never per tile scope. A runner
  joins the group of the first listed label it carries (ASCII
  case-insensitive, as GitHub matches `runs-on`), one carrying none is
  `other`, and so is one whose labels were never recorded — a roster entry
  from before labels were remembered — which keeps its alarm and reads
  `— not recorded` in the Labels column Detail and Full show. Nothing is
  seeded, for the container rules' reason. `viewmodel::dashboard::runner_group`
  decides a row's group once, in `runner_row`, and every view reads its
  `groupId`/`groupLabel`/`groupRank` rather than re-deriving it — which is
  what keeps a group opening onto the runners it counted. A group's colour is
  its load, busy ÷ online (`group_load_color`, value `2/3 busy`): gray idle,
  green, amber from half busy, red once no runner is free — all busy, or none
  online. Saturation is colour only; a missing runner is still the one thing
  that raises attention, and a group holding one leads with it (value
  `1 missing`, red) rather than a load figure, which moves to the line under
  it. Individual rows keep their state colours.
- **AI Usage** — every AI vendor in one tile (`aiUsage`, command `ai_usage`,
  `usage::ai_usage_view`). The **Anthropic**, **OpenAI**, **GitHub Copilot** and
  **Google Antigravity** sources in Settings all feed it, so a part is set up in the source that owns it
  and a source adds the one tile, never two. The body reads, in this order: the
  **plan limits** (Claude's, Codex's, Copilot's one card, `copilot-plan`,
  which carries its billing halves too, then Antigravity's `antigravity-plan`), the **API spend** (`apis`,
  Anthropic's then OpenAI's, each from its own Admin key), then this machine's
  Claude Code rollups last.
  Plans are **opt-in and off in a fresh store** (15 min by default, see
  `docs/APP-INTERNALS.md`, **Authentication**). **A 429 backs a plan's read off**
  (Claude's and Codex's alike): after the n-th in a row the next read waits
  `cadence × 2^n`, at most `8 × cadence` (30 min, 1 h, 2 h at the default), a
  longer `Retry-After` still wins, a success resets the count, and the wait
  survives a relaunch (`plan-schedule.json`). **Claude and Codex have one card per
  subscription, from whichever machine has the most up-to-date reading**
  (`viewmodel::plan_sources`). The sources are this machine's own read while its
  Plan limits switch is on, and each host whose agent reports plans, whatever this
  machine's switch says: turning it on at the host is the opt-in. Two readings are
  one subscription only when their account fingerprints match; a reading with no
  fingerprint keeps a card of its own, labelled with its machine (this machine's
  says `from this machine · …` only while another card is beside it), and a machine
  with neither a fingerprint nor figures adds no card beside another. The newest plan read wins while it is
  within twice its own reader's interval; failing that, the newest of everything,
  Claude Code's status line included. A reading dated more than a minute ahead of
  this machine's clock counts for nothing: the clock was set back, and its age is
  not known. Figures are never mixed or summed. A card
  whose figures are not this machine's own read says so on a note line
  (`from studio-mac · 4m ago`). **A card warns only when none of its sources is
  current**, so an expired sign-in here, or a 429, is silent while another reading
  stands in (a host's own failure is still named on its row in Settings).
  It names the machine whose read failed, never the one whose figures
  are shown: `Claude · Ultra (studio-mac)`, or plain `Claude · Ultra` for this
  machine, which is named too (`Claude · Ultra (This machine)`) when two cards share
  that title and this one shows another machine's figures. This machine's card comes first, then the hosts' in Settings' order.
  **A plan a host has is not read here too.** While a host has a current plan
  reading (not a status line's) of the subscription Claude Code or Codex is
  signed in to here, this machine does not ask the vendor for it; once that
  reading is out of date it does, within about a minute and on the schedule it
  already had. Its card shows the host's figures meanwhile, never `reading…`.
  Antigravity and Copilot are always read here (`docs/APP-INTERNALS.md`).
  **Claude Code's status line** (`5h` and `Week` only, read from a file the
  operator's status line writes, `claude-statusline.json`, whenever Claude is on
  here) is one of those sources, and counts as current for 30 minutes:
  its note line says the figures are from Claude Code's status line and how
  old they are (under the meters on the overview tile's card, in the tile's
  Detail list and table, and on the Full view: one Rust sentence,
  `plan.source`, copied onto the overview row by `dashboard::plan_rows`; the
  same line says when the keychain refused and this machine is reading Claude
  Code's saved file instead), a
  window whose reset has passed is not
  shown (nor one that states no reset, once the file is as old as the window: 5
  hours for `5h`, 7 days for `Week`), and a file older than a week, or written before
  the signed-in account was first seen, is not used, and one written since the
  account was last looked at (once a minute) is shown after the next look
  (`docs/APP-INTERNALS.md` has the snippet and the rules).
  Turning Plan limits off and on again clears the count and the wait and reads at
  once (any toggle resets the provider); a relaunch does not. Signing Claude Code
  or Codex in to another account is noticed within a minute: the old account's
  figures and wait are dropped and the new one is read at once
  (`docs/APP-INTERNALS.md`).
  The app asks each host's agent for the plan limits it reads once a minute
  and not on an operator's cadence (the agent reads the vendors on its own
  15-minute timer; `docs/APP-INTERNALS.md`, **Hosts & metrics**).
  A plan is one row named by its provider and plan (`Claude · Ultra`,
  `Codex · Plus`; the name is the one the tool itself displays, never mapped from
  a tier code) carrying one meter per limit: `5h`, `Week`, a per-model weekly
  such as `Week · Fable`, or, for an Enterprise seat with no windows, a `Budget`
  (`$312 / $500 · 62%`; spend beside windows is `Extra usage`). The meters are the
  Machines tile's CPU/RAM meters (`app/ui/meter.js`, 70/90%). A meter exists only
  for a window the reply carries: a verified Ultra account has no 5-hour window,
  so it has no `5h` meter. Each window also gets a **pace**: the average burn
  since the window opened, judged at the reading's own time (never at render),
  shown as a tick on the track once a tenth of the window has passed and hidden
  once the reading is stale. The row's verdict is the tightest one: `limit
  reached` (red), else the earliest run-out (`out in ~1d 1h`, amber), else the
  busiest window's reset, and `reset since read` when every window rolled over
  after its read; never blank. Attention follows the row's colour, which is its
  worst live meter's, and not the verdict: a red meter (90% or more) is the only
  plan state that raises it, and the chip reads `AI Usage · N`. Spend above a
  cap of zero has no share but is over its limit, so its meter is red and full,
  for Claude's `Budget` and `Extra usage` as for Copilot's, and it reads the
  amounts alone (`$5.00 / $0.00`, no `· N%`, whatever share the service
  stated); on a row whose only limit it is, the headline reads the same amounts
  in red. A reset that has passed since the read still mutes it, and its note is
  painted wherever the meter is (`noteShown`). Nothing spent
  against a zero cap stays muted. A spend cap has no pace: no
  source states when its period began (Claude's reply states no reset for it,
  `no reset date reported`; Copilot's does state one, and the note says
  `resets in …`), so there is no elapsed share to measure. Under `THIS
  MACHINE`, Claude Code's token rollups (`LAST 5H`, `LAST
  7D`, top projects; their own `PanelInterval::ClaudeRollups`, #615), which the
  tile folds into one `Claude Code` row. The header's figure is labelled, because
  the tile covers several vendors: `trailing` is `Claude Code · 1.2M today` and
  `claudeToday` carries the bare `1.2M today` for that row; both are empty while the logs
  are loading, missing or measured an empty week, and the row then reads `—`. The plan endpoints
  are undocumented, and degrade like any best-effort read: the plan row reads `—`
  with no meters and the header names the reason. **API spend** is each vendor's
  `Anthropic API spend (MTD)` / `OpenAI API spend (MTD)` from its Admin key, on
  `PanelInterval::UsageProviders`, with a note saying how far the figure reaches
  (`counted 3h ago`), which is not when it was read: Anthropic's lag by hours.
  `apis` is always a list, empty when neither key is there.
  **GitHub Copilot** (`crates/copilotusage`) is **one card**, `copilot-plan`, in
  `plans` after Codex's, whenever any Copilot part is set up (Organization, the
  organization half; Personal, the seat read; or Billed to you, the personal
  half). It is headed `Copilot`, or
  `Copilot · Business` when the seat read names the plan, and drawn as Claude's
  and Codex's are in the overview tile and in the Full view. Under its header sit
  the seat's `Budget` meter when there is one (described below), then a `halves`
  entry for each billing half that is set up. A card with only a billing half has
  no meter and no figure of its own in its header (nothing asked of the seat, so
  nothing said about it; the `—` is for a seat that was asked and is unknown).
  The billing is month-to-date AI credits, **every
  GitHub product's, Copilot among them** (the `ai_credit` report is one shared
  pool, and Code Quality, Code Security and others draw on it), in two
  halves that answer to the one `copilot` scope: the organization's
  (`copilot-org`: the whole pool of an organization **you administer**, not your
  own usage) and the person's (`copilot-personal`: what GitHub **billed to that
  account**, whose owner line says `billed to {login}` so an employer's seat, which is
  not billed to the person, cannot read as "used nothing"). Each half is one
  line labelled `Additional usage` (GitHub's own term for the billed figure, on any
  plan, with or without included credits) with its dollars as the value; the
  half's `owner` (the organization's login, or `billed to {login}`) and its note
  are lines under it, never beside the dollars, so no tile width can cut the
  dollars off or leave a truncated login as the only text. `halves` is empty when
  neither half is set up, and the halves are not in `apis`. The
  **organization half owns no credential**: it is a flag
  (`copilot_org_enabled`) that reads the **Actions billing** token and
  organization fresh on every pass and keeps neither, so its part is refused
  until Actions billing is set up (`store::source_save::Requires`, a
  read-only precondition that never writes or deletes that token). Removing
  Actions billing drops the figure on the same frame, and the half then reads `—`
  and says `Actions billing isn't set up` (a `⚠` line named `Additional usage · {organization}`, or plain `Additional usage` until a login is known);
  unticking the part removes its half from the card on the same frame, because the flag is read at
  render time. The **personal half** is the **Billed to you** part
  (`copilot_personal_billing_enabled`). It shares the source's only key, a
  fine-grained token (`copilot_personal_token`), and a username with the
  **Personal** part, the seat read below (`copilot_seat_enabled`), as Sentry's
  two parts share theirs: asked once, kept while either part is ticked, and
  deleted when neither is. Each part's flag is read at render time and by the
  pass, so unticking one removes its piece of the card on the same frame and its
  request from the next pass, drops any answer for it still in flight, and the
  token stays for the other. A store written
  before the two were split reads both flags on. Billed to you needs the token's
  user permission Plan: read, which a token whose resource owner is an
  organization cannot be given, and its read covers only usage billed to the
  person themselves: the user-level billing endpoint leaves out a seat an
  employer assigns and pays for (GitHub: usage for a license "managed and billed
  through an organization or enterprise" is not in user-level endpoints), which is
  why that half reads a measured `$0.00` for such a seat, and why an operator on
  an employer's seat leaves it off and ticks only Personal. Both halves ride
  `PanelInterval::UsageProviders`
  (there is no tenth cadence) and read the `ai_credit` usage report and, beside
  it, the `premium_request` one, pinned to API version `2026-03-10` in this crate
  only. The organization half's owner is its login (no owner line when no login is
  known, as after Actions billing is removed); the personal half's is `billed to
  {login}` (`billed to you` with no login). The report is **not
  filtered to Copilot** and nothing matches a product, SKU or unit string, so a
  guessed name can never silently read zero; the live Copilot `product` string is
  still unknown (the one recorded live string is `Code Quality`). Each has the
  billed USD as its value (`—` when
  any item lacks its net amount, never a zero), a note of `N credits used · N
  included · N premium requests` that names only what was measured, and a
  `products` breakdown underneath (the shape GitHub's billing page uses): **every**
  product, by GitHub's own string trimmed and never merged by guessing, so, when
  every item is measured, the lines add up to the note's `N credits used` (up
  to display rounding); its credits are `—` when any of its items lacks a
  quantity; ordered by credits, ties by name, unmeasured after measured; items
  with no `product` (absent or blank) are one last line, `Product not named`.
  At most the three largest models across the whole half are named, each
  indented under its own product (the same model under two products is two
  entries). The premium-request line is there only when
  that report has items (an annual Pro/Pro+ plan still bills them); a 404 on it is
  no line and no claim, never an error. **The halves have no plan meter**:
  the billing API reports no allowance and no pool, so a bar would be a share of
  an invented number. A figure belongs to its login: changing the organization or
  the username drops the previous figures. **The halves never ask for
  attention**, so they cannot raise the red chip (only the seat's red meter does);
  a failed read, a stale clock and a token the credential store would not read
  are `⚠` lines like any other row's, named by their card's words
  (`Additional usage · {organization}` and `Additional usage · billed to you`,
  or `billed to {login}`), so the two never read alike.
  **The card's seat meter is the owner's own limit.** It is the **Personal**
  part, read from the **same token** as Billed to you, on the one pass
  `poll_copilot_personal` runs for both (`PanelInterval::UsageProviders`), from
  `GET /copilot_internal/user`: the one source that answers for a member of an
  organization whose seat an employer assigns (the documented usage and budget
  endpoints are admin-only). It has been read with a token whose resource owner
  is that employer and which holds no permission for Copilot or billing. It adds
  no key or cadence. It is the card's plan section in `plans`, after Claude's and
  Codex's, built by `viewmodel::plan_usage::plan_row` like theirs (`plan_usage::copilot_card`
  then adds the halves), so it takes
  their meter, their colours and the red rule `dashboard::plan_rows` reads, with no
  attention code of its own: from 90% of its limit (`usage_color`'s edges are 70%/90%, as for the other plan meters; `credits_used` equal to `entitlement` is 100%), its
  meter is red and the row raises attention. It reads `Copilot · Business` (the
  plan's string with its first letter raised, a display transform that nothing
  branches on; plain `Copilot` with no plan name) and carries **one `Budget`
  meter**, a spend cap in US dollars: used and limit are `credits × $0.01`, kept
  as exact integer minor units (`copilotusage::Credits`, thousandths of a credit,
  no float reaches the meter), so a figure reads `$12.35 / $39.00 · 32%`. An
  `unlimited` seat has no limit: `$X spent` with no fill, never red. The meter's
  note is `resets in …` from `quota_reset_date_utc` (else the date-only
  `quota_reset_date`), `reset date unreadable` when GitHub sent a reset that
  could not be read, text that is no date or a value that is not text (the
  figure still shows), or `no reset date reported` when it sent none, and a
  reset that has passed since the read mutes the meter (`reset since read`, no
  fill) and the card's verdict says so as a window's does (value `reset since
  read`, muted; detail `Budget has reset since it was read; last period $85.00 /
  $85.00.`) instead of reading last period's share. Rust marks that note
  `noteShown`, so the tile and Detail's table and list print it under the meter
  (or the figure), where a live note stays a hover title; the Full view prints
  every note regardless. That
  usually lasts minutes, not a cadence: the usage loop reads the
  seat once more five minutes after its reset (`seat_rollover_in`). If that
  one read fails, or GitHub still serves the old period, the meter stays muted
  until the next providers pass; it is not retried, so a failing read is not
  repeated every turn. **`has_quota` is never read**: it turns `false` once the
  quota is used up, which is a figure to show. **The endpoint is undocumented**, so it
  degrades like the Claude and Codex plan readers: anything the row cannot trust
  reads `—` and says why, never a zero, and the figure goes with it. Most say it
  in the `Fault` vocabulary (vendor `GitHub`); three keep the crate's own
  sentences, because the vocabulary has no word for them (AGENTS.md convention 4):
  a login mismatch and a plan billed in premium requests (GitHub answered 200, so
  nothing was rejected or unreadable), and a 404 (no Copilot plan or seat for
  this token's account, or the endpoint changed; there is no account in its
  path). The cases are: `token_based_billing: false`
  (an annual premium-request plan, whose figures are requests and never dollars),
  a missing, negative or non-finite figure (a missing or null
  `token_based_billing`, `unlimited` or `login`, a blank `login` included, is a
  missing figure, never a plan type, an uncapped seat or another account; only
  a stated `false` is a cap), a body that no longer decodes, and a
  present `login` that is not the configured username (ASCII case-insensitive; the
  token belongs to a different account, and that account's figures are never
  shown under this username). **Kept:** a failure to reach GitHub, a refused
  token (401/403), a rate limit, a 5xx or another unexpected status keeps the
  last good figure beside its reason. **Cleared:** a 404 (the seat or the
  endpoint is gone, so the old limit is no longer true), an undecodable body,
  a plan not billed in credits, a missing or invalid figure and a login
  mismatch each clear it, and the row reads `—`. Only the named fields are decoded: the body also carries
  the user's organization list, enterprise ids and tracking ids, and none of it
  is kept. The request carries the bearer token only, no
  `X-GitHub-Api-Version`. **Its state, `⚠` line and clock are its own**
  (`copilot-plan`, apart from `copilot-personal`'s), so one endpoint failing never
  blanks or ages the other's figure. The card answers to `plans` *and* `copilot`, so a
  tile scoped `plans` also shows it once any Copilot part is set up (`plans` means
  every plan limit); removing the token (unticking both personal parts) hides
  the seat meter and the personal half on the same frame, unticking one hides
  only its own piece, and a username change drops their figures. A personal
  part that is off reads nothing and says nothing: no request, no `⚠` line,
  and no loading, even before the first pass.
  The header's warning and clock lines read in body order and each is named by the
  words its block shows on the card (#846), never by its row id
  (`usage::section_name`): the plan lines by their card title (`Claude · Ultra`,
  `Codex · Plus`, `Copilot · Business`), API spend by its label without `(MTD)`
  (`Anthropic API spend`, `OpenAI API spend`), the Copilot halves by `Additional usage`
  and their owner line, and the rollups last as `Claude Code` (the label of the
  tile's Claude Code row and the prefix of its header figure; the Full view's
  `THIS MACHINE` heading is not its name), so a
  line about one vendor is never read as another's. The Usage panel uses the
  source titles `Neon`, `Sentry` and `Vercel`. While local usage is on the tile
  always paints a Claude Code row (`claude-today`), so the warning (for example
  `⚠ Claude Code: no ~/.claude/projects`) names a block that is on screen. The row's figure is
  `<n> today` once the logs have been read and have something to list, and `—` while they are
  loading, missing, or measured an empty week, with Rust's own reason as the row's detail
  (`reading logs…`, `no usage data`, `no Claude usage in the last 7 days`): "today" with no
  summary is unknown, and `0 today` is never inferred from an empty weekly rollup. The
  header's `trailing` and `claudeToday` stay empty in those states. With local usage off there
  is no row (`claudeLogsOn` is the switch the tile reads, not whether a figure exists). Ids stay the keys, scopes (`item:…`) and
  line matching, and no code parses the prefix.
  `loading` is the OR of every enabled part's. **A part that is not set up says
  nothing**: no row, no warning, no setup line, no walk of the logs, and no
  `Claude Code` row on the tile. Only **no part at all** paints the one sentence
  (`No AI usage yet — add Anthropic, OpenAI or GitHub Copilot in Settings →
  Sources → Add source`, built from `settings::AI_SOURCE_TITLES`), and only once
  **every** key read is `Absent` (Copilot's organization flag counts as a part
  that is on, and its personal token as a key): any key still unread keeps the
  tile loading, and otherwise a
  key that could not be read says why, first in body order, instead of the setup
  sentence. While a host that is asked for its plans has not answered, the sentence
  is `No AI usage yet — studio-mac hasn’t answered` (`2 hosts haven’t answered`)
  instead, since that host may have one; a host with no token, or disabled, is never
  asked and holds nothing back. Plans are their own block (`crates/subscription`,
  `app/src-tauri/src/plan_usage.rs`, `crates/viewmodel/src/plan_usage.rs`): a plan
  is not an account, and its figures never merge into the rollups.
  *Scopes.* Besides `all` and `attention`, a tile can be narrowed to `plans`
  (every plan limit: Claude's, Codex's, the Copilot card and Antigravity's), `claude` (the Claude
  Code row and its rollups), `anthropic` or `openai`
  (that vendor's plan, spend and, for Anthropic, the Claude Code row), `copilot`
  (the one Copilot card), `antigravity` (the Antigravity plan card), or one row (`item:<id>`).
  A Claude or Codex card whose account is known has an id of its own
  (`claude-plan:` and 12 characters). `item:claude-plan` keeps every Claude card,
  and is what the tile's page offers while there is one; with more, or while a tile is
  saved for that one card, it reads `All Claude plans` and each card is offered
  after it. The Anthropic and OpenAI row
  ids are unchanged from the two tiles this one replaced, so a saved `item:`
  scope keeps working. The Copilot card is the one row `copilot-plan`; a saved
  `item:copilot-org` or `item:copilot-personal` (each a row of its own before the
  card was one) is rewritten to `item:copilot-plan` when the store is read
  (`StoreData::carry_copilot_item_scopes_onto_card`), so the one id is the only
  mechanism (`dashboard::vendor_of` maps each id to its vendor scope, and all
  three Copilot sources speak for the card's header lines and loading). A tile that does not keep `claude-today` also drops the
  header's Claude Code figure. **A tile's scope picks only which
  figures it shows.** Every `⚠` warning from a configured AI source (all four plans,
  both keys, each Copilot source, the Claude Code logs, and a key the credential
  store would not read) shows on every AI Usage tile, overview card and Full view
  alike, in body order and named as the header names it (see above; the row ids `claude-plan`, `codex-plan`,
  `copilot-plan`, `antigravity-plan`, `anthropic-api`, `openai-api`, `copilot-org`, `copilot-personal`,
  `claude-today` stay the keys). A key whose read failed has no
  section, so it warns as `⚠ Anthropic API spend: <reason>`; a key merely unread warns
  of nothing, it is loading. Only the freshness clock, `loading` and the
  "isn’t set up" sentence follow the scope (an overview card's clock entry is the
  kept rows' clocks, the line its Full view paints). `all` and `attention` keep
  the whole-tile values. Any `⚠` line or freshness clock, from any row, lights
  the Needs Attention chip: amber "AI Usage · check readings", or red "AI Usage ·
  N" when a plan row is red. A key the credential store would not read counts as a
  `⚠` line. **A tile's Detail warnings are source-level** (its rows follow the
  scope), as every other source's are: it paints the source's whole `warnings`
  (every row's `⚠` lines and freshness clocks), whatever the tile's scope. So a
  narrowed tile whose card shows nothing can still be where the chip points, and
  its Detail says why: an `anthropic` tile, with only the Antigravity plan's clock
  late, has an empty card, the amber chip points at that tile, and its Detail
  shows `Antigravity: as of …`. (A Claude or Codex card's clock is never late
  alone: it starts with that card's `⚠`, at twice its reader's interval.)
  Every scope but `all` and `attention` looks at its **relevant set**
  (`anthropic`: the Anthropic vendor, meaning its plan, key and logs; `claude`
  and `item:claude-today`: the logs; `item:claude-plan`, `item:codex-plan`,
  `item:antigravity-plan`: that provider's every card; `item:claude-plan:…`: that
  one card; `item:anthropic-api`, `item:openai-api`:
  that key; `openai`: the OpenAI vendor; `antigravity`: the Google Antigravity
  vendor; `copilot`, and an `item:` naming any Copilot id: the card's three
  sources and the personal key; `plans`: all four plans (Copilot's included, so
  a `plans` tile also waits on the personal key and, with nothing set up, names
  GitHub Copilot among the vendors it says are not set up);
  an unknown `item:`: nothing, so no message and not loading). Its `freshness`
  carries only the relevant rows' clocks; it is loading when a relevant row is or
  a relevant key is unread; and its message is, in order: (1) the loading line if
  a relevant key is unread, else (2) the rollups' own line
  (`reading logs…`, the no-logs line) when the Claude Code logs are relevant and
  on but have no data yet (both are said even beside a kept plan with content),
  else, only when no relevant part is on, (3) `Anthropic isn’t set up — …` /
  `OpenAI isn’t set up — …` / `GitHub Copilot isn’t set up — …` for each vendor
  with a relevant part off (every
  relevant key read and absent; `plans` with every plan part off names each
  vendor, in body order), or `No Anthropic usage yet — studio-mac hasn’t answered` /
  `No OpenAI usage yet — …` while a host that may have that vendor's plan has not
  answered, else (4) none. A key's failure is said once, as its `⚠` line,
  never also as a message, so a key the credential store would not read gives
  no message and no "isn’t set up" (only an `Absent` key may paint a setup
  sentence). The whole-tile "No AI usage yet" sentence is never used on a
  narrowed tile, and the overview tile's empty text is that same message and
  loading (one function, `tile_scope::ai_header`). The Full view says its
  sentence once: it is the payload's `message`, and `tileEmpty` is not set when
  the narrowed `message` is what the panel paints.
  *Migration* (`StoreData::merge_ai_tiles`, after `split_usage_tiles`). The
  Anthropic and OpenAI tiles an earlier build saved become `aiUsage`, and none is
  left behind, since a leftover kind would make every later save fail
  `validate`. The first `anthropic` and first `openai` tile of the same scope
  (`all`, or `attention`) collapse into one: the earlier in layout order survives
  with its id, place and view settings, hidden only if both were. `anthropic` +
  `plans` becomes `item:claude-plan` (so it does not widen to Codex's plan);
  `claude` and every `item:*` scope are kept. **A lone `all` or `attention`
  vendor tile widens on purpose**: it now also shows the other vendor's
  configured parts, which is the "one tile" request, and it stops `with_source_tile`
  from counting a narrowed tile as the AI Usage tile and withholding the offer.
  Only the default titles (`Anthropic`, `OpenAI`) are renamed, and only on
  `all`/`attention` tiles. One-way: an older build does not know `aiUsage` and
  refuses every save, so downgrade is not supported.
- **Usage** — Neon, Sentry + Vercel (hourly by default, `PanelInterval::UsageProviders`).
  Vercel reads the FOCUS billing export: month-to-date spend and what falls
  beyond the plan. Neon renders compute/storage MTD, `NEON EST. CHARGES (MTD)`
  from operator-entered rates, and a best-effort `NEON LAST INVOICE` off an
  undocumented endpoint — that one failing degrades to `—` plus a footer, never
  the consumption rows. A provider with no key has no section. Before a pass has
  read every key the panel is loading, because only a key seen to be missing may
  paint a setup sentence; with all three missing it says what to add, and a
  credential store that would not answer says that instead.
- **Azure Cost** — the daily cost export, on its own cadence (4h by default).
  The prior month is its own export: when only that read fails, the tile keeps
  the figure it had for that month (`—` when it had none), warns
  `⚠ prior month: …`, and reads it again on the next pass.
- **Actions billing** — a GitHub organization's month-to-date hosted Actions
  minutes and **net** spend (the headline), a bar of net spend over the org's
  organization-scoped Actions budget, a per-SKU breakdown, the top repos by
  minutes and a plain `usage through <newest item time>` line. Its own loop and
  cadence (`PanelInterval::ActionsBilling`, 1h by default, floor 300s, the same
  figures and reason as `UsageProviders`: a vendor API against a rate-limit
  budget, with figures that move over hours), its own credential (a dedicated
  billing token, never the GitHub account's) and the organization's login, both
  re-read from the store on every pass. It is two reads, kept as two halves of
  state (`usage` and `budget`; a pass also reads the previous month's usage, as
  a result of its own, only when the Billing alerts' 7-day window crosses a month
  start), so a failed budget read never hides the usage
  and the reverse, and each half retains its last good figure, unless the
  organization changed: a pass for a different org drops both halves' figures
  first (before the credential is read, and without recording an absence, so an
  unreadable store says the keychain refused and never shows the old org's
  figures), while the same org's refused keychain read keeps its last good
  figures. **Staleness:** the footer and the freshness line are about the
  *poller* and keep the meaning every panel gives them: the last successful
  read (per half, attributed `usage:` / `budget:`), the footer's window 1.5
  cycles of the cadence, and the freshness line at one cycle. **`usage through`
  is the *report's* lag, which is separate and is fed into neither:** any
  non-empty footer or freshness is a Needs Attention warning
  (`dashboard::source_view`), and a report that always lags by hours would
  light the tile permanently. The bar is amber from 0.9 and red from 1.0 of the
  budget (Azure Cost's constants) and flags the tile row exactly as Azure's
  does; its label says whether the budget stops jobs (`prevent_further_usage`;
  `BUDGET · STOPS JOBS` / `BUDGET · JOBS CONTINUE`). A budget whose amount is 0
  is GitHub's "no paid usage" setting, and the crate names its states
  (`BudgetSpend`), never a ratio: measured net spend above 0 paints
  `<spend> / $0.00` with a full red bar, which flags the row and raises Needs
  Attention; measured spend of exactly 0 paints `$0.00 / $0.00` with no bar and
  no flag, and a measured credit (below 0) paints that spend over `$0.00` with
  no bar and no flag; an unmeasured spend paints `—` with no bar. The measured
  spend is printed whenever it was measured, except against a negative amount
  (which GitHub does not issue), where nothing is compared and it paints `—`.
  No budget shows `no Actions budget set` and no bar, never a 0% one; a month
  with no Actions usage says so in words, never `$0.00`.
  **Billing alerts (#770)** are two rules over the report's per-repo, per-day
  hosted minutes (`actionsbilling::hosted`; `Minutes` items of the `actions`
  product, every SKU, `Actions storage` never counts; a day with no item for a
  repo inside the read range is a measured 0). They judge the report's newest
  day (the `usage through` day, which may still be partial) and the day before
  it, so a flag clears by itself after about two days. **Spike:** a repo's day
  trips when its hosted minutes are at least the floor (default **1,000**) AND
  more than the multiple (default **3×**) of its average over the 7 days before
  that day; exactly 3× does not trip, and the 7-day window is fixed. **macOS on
  self-hosted:** a repo on the operator's list (empty by default, which is the
  rule off and says nothing; enter bare repo names, `headroom` and not
  `owner/headroom`, which is refused) with any hosted macOS minutes (a `Minutes` item
  whose SKU names macOS) on those two days; names match `repositoryName` as the
  report gives it, case-insensitively after trimming. Each tripped rule is a
  **red row** (`SPIKE · <repo>`, `MACOS ON SELF-HOSTED · <repo>`) that flags the
  tile and feeds Needs Attention through `dashboard::source_rows`, as the budget
  bar does. A spike's value carries the figures only so the overview row is not
  ellipsised (`<minutes> · <multiple>×`, or `<minutes> · from 0` when the 7 days
  before held none); a macOS row's is `<minutes> on <MM-DD>`. **Large figures
  compact** so the value fits the overview's 18-character slot: minutes print
  exactly up to 9,999, then `12.3k min`, `100k min`, `1.2M min`; a multiple
  prints to a tenth up to 999.9, then `1.0k×`, `7.1k×`, `123k×`. Figures below
  those thresholds print exactly as `minutes()` and `{:.1}` always did (the
  threshold is judged on that printed figure, so the value agrees with the
  detail); only the compaction step rounds half up, on the whole number in
  integer arithmetic. Every row's detail leads with the exact
  minute count (`1,500 min on 11-14 against a 7-day average of 300 min`;
  `<minutes> of hosted macOS on a repo listed as self-hosted only`), so the
  hover title and the Full view keep it. `OVERVIEW_VALUE_SLOT_CH` in
  `actions_billing.rs` tests every value against the slot, and a second test
  fails if `dashboard.css` narrows it. **No OS banner** is sent
  (`deliver_banners` is untouched). The rules
  are judged when the view is built, from the retained fold and the settings of
  that moment, so a save re-flags the tile without waiting for a poll. When the
  7-day window reaches into the previous month, that month is read too, as its
  own result (`PreviousMonth`, never fetched when the window stays inside the
  current month); if that read fails the affected days' spike verdict is
  **unknown**: a muted `SPIKE CHECK  —` row says the baseline could not be read,
  and nothing is evaluated over a shortened window or with the missing days as 0.
  The unknown row flags nothing (a failed read says so; it is not a spike). When
  the self-hosted list is non-empty and the day before the newest day falls in
  the unreadable month, a second muted row, `MACOS CHECK  —`, says the macOS
  minutes for that day are unknown; it flags nothing either. The
  multiple, the floor and the list are on the tile's page → **Billing alerts**, shared by
  every Actions billing tile (`store::actions_billing_alerts`).
  **The daily trend (#771)** is one line of the month's **total hosted minutes
  per day**, drawn in the tile's **Full view only** with the host sparkline
  painter (`spark()`); the overview tile and Detail show no chart. It sums every
  `actions` SKU whose `unitType` is `Minutes` over every repo, from the same
  per-repo, per-day fold the rules use (`HostedDays::daily_total`; storage never
  counts, and there is no per-SKU split). The series runs from the **1st through
  the `usage through` day, inclusive**: a day in that range with no item is a
  measured **0**, and a day after it is not drawn at all (no point, no zero). With
  fewer than 2 days (the newest day is the 1st) there is no line and the Full
  view says `the daily trend starts on the 2nd`. A failed read, a month with no
  Actions usage and the setup state have no chart and no sentence: the tile's own
  message stands. Org-level items (no `repositoryName`) are counted in each
  day's total, as the `HOSTED MINUTES` stat counts them, though they feed no
  per-repo rule. A month whose minutes are all zero (storage only) keeps a flat
  line at the floor with the caption `peak 0 min`: a measured zero is a value,
  not a gap. The y range is `0` to the series maximum. The decision is
  Rust's: the `actions_billing` command keeps `trend` and `trendNote` only in a
  read that names a tile (which only the Full view sends) and nulls them in any
  other, `tile_scope` drops them for a tile that picked rows (the trend is not
  a row), no overview row carries them, and the JS only paints them.
  Setup (no token or organization) is a muted sentence naming Settings →
  Sources; a rejected token is the red `Fault` sentence and names Administration:
  Read and an org admin; a response missing a field the read decides on is
  unreadable, not softened.
- **Sentry Crons** — every cron monitor environment that is not `ok`, and **how
  long it has been broken** (its own cadence, 1h by default). The age comes from
  `activeIncident.startingTimestamp`, never from `lastCheckIn` — measuring from
  the last attempt is what made day 6 of an outage look identical to day 1, and
  on the monitor that motivated the panel the two read 7d 22h and 0d 22h. A
  check-in-derived age is a *different* enum variant and renders as the weaker
  claim it is (`≈`, amber, and a row that says why). Suppressed entries
  (`disabled`, or a strict `isMuted: true`, at either monitor or environment
  level) are counted and shown with their reason, never dropped; and a **blind
  read** — no monitors at all, or a monitor carrying no environments — is red,
  because an empty green panel is the failure this exists to remove.
- **Services** — third-party availability, on a loop and a cadence of its own
  (`services_loop`, `PanelInterval::Services`, #615; it used to ride the top of
  the GitHub pass), which runs with no GitHub token.
  Three transports behind one vocabulary (`crates/servicestatus`), and a change
  in either direction fires a desktop notification. **The watched list is
  derived from configuration, never shipped** (#284, wired up in #375):
  `services::active_vendors` answers it every pass from the credentials and
  accounts already in the cockpit — plus any part of the Anthropic source, each
  of which is Anthropic's evidence (`anthropic_configured`) — and appends the operator's own Atlassian Statuspages
  (`store.json`'s `status_vendors`). `poll_service_status` reads exactly that
  list through `read_vendor`, and `readings`/`view` render exactly that list, so
  a vendor cannot be polled and then dropped from the panel. A cockpit with
  nothing configured watches nothing and **says so** rather than painting an
  empty body under "all clear". `ServiceStatuses::watching` forgets the readings
  of a vendor that leaves the set, which is what stops a re-added vendor
  rendering the status it had when it left — the same rule `StatusWatch` applies
  to its baseline, and what keeps #297's seed-don't-alert true. Saving a
  source wakes the Services loop, because any part of it can add or
  remove a watched vendor. The panel carries a
  **staleness footer** on `ServiceStatuses`' last-success clock against
  `stale_after_for_cadence` of the Services cadence. A pass succeeds when it
  watched nothing or read at least one vendor (one vendor down is its own row);
  a pass that watched vendors and read none keeps the clock and says so with
  `last ok`. Before any pass there is the loading line, never an age. The
  windows cached in panel state (GitHub, Claude rollups, Services) are set from
  the store by `sync_cadences` both at the top of each pass and in
  `panel_interval_save`/`_clear` before they re-render, so a shortened cadence
  moves the window with the save and not one pass later. Every other
  cadence-following footer reads its cadence at render time, so a save already
  moves it: Containers (2.5 cycles, never under 30s; the shared 150s floor would
  loosen the 10s default five-fold, #633), Azure Cost (cadence + 1h), Actions billing (1.5 cycles, per half) and the plan limits (twice the
  cadence). Sentry Crons and the metered Usage providers (Neon, Sentry, Vercel)
  read it at render time too, each its own (`PanelInterval::Crons` and
  `UsageProviders`): the window is 1.5 cycles
  (`panel::stale_after_for_slow_cadence`; 90 minutes at the 1h default, 7.5
  minutes at the 300s floor), so a healthy loop is not stale between polls
  and a stuck one is flagged within two cycles (#635). The usage loop runs
  its two halves on their own cadences: each turn runs only the half that is
  due (the Claude rollups never ride the providers' turn, so a slow rollups
  cadence is honoured), then sleeps until the next half is, and each provider
  is stamped as its read completes. A saved provider credential forces the
  providers onto the next turn; a resume from sleep forces both. The providers
  also run once five minutes after the Copilot seat's period resets
  (`seat_rollover_in`), so the seat's meter does not sit muted until the next
  cadence; a pass that started after that point clears it, so a failing read
  is not repeated every turn.
- **OpenClaw** — an agent farm over a live WebSocket. **Event-driven, on no
  cadence at all**, which is why it is the one panel with no staleness signal of
  any kind (the polling panels carry a `status_footer`; Hosts warns per card,
  via `sampler_stale` and unreachable).

Each panel is sized by `viewmodel::cockpit` for the window it fills in its tile's
Full view (`panel_columns`; Machines also `host_columns`), and sibling host cards
are the same height. An in-app Settings surface over `crates/store`
(hosts CRUD, portfolio, credentials, general prefs; the
container group rules are edited on a Containers tile's page, #613) applies changes without a restart. The main window also remembers
its size, position and maximized state across normal launches through the
Rust-only window-state module (logical points on macOS, the window-state plugin
on Windows); see app/README.md for storage and the isolated
native smoke check.

The Tauri IPC boundary itself is **not** automatically tested — `app/README.md`
carries a five-minute manual smoke checklist, plus a dated observation log, and
that is the only thing covering it. This is a **decision, not a gap left open**:
#123 closed on it deliberately, because `tauri-driver` has no macOS support
(WKWebView ships no WebDriver), so the only automatable host would be the
Windows CI job — an oversized harness covering one build path. A test claiming
coverage it does not have would be worse than the checklist.
