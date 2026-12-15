# Solador website (`site/`)

> Moved verbatim from `AGENTS.md` (#638), which is held under the org's 32 KiB guidance budget. Edit it here; `AGENTS.md` points at this file.

## Website (`site/`, solador.app)

The marketing site is **static, in this repo, and makes product claims**, so the
docs rule applies to it like any README: a change that alters something the site
says (a panel, a permission, an install step, a platform floor) updates `site/`
in the same PR. It is plain HTML/CSS and two modules (`site/assets/download.js`
for the download buttons, `site/assets/copy.js` for copy buttons that ship
`hidden` and appear only where the clipboard API exists), no bundler, under a
`<meta>` CSP as strict as the app's — GitHub Pages cannot
send headers, so `frame-ancestors` is the one directive it does not carry.
Paths are **root-absolute**, because Pages serves `404.html` at any missing
path and a relative stylesheet breaks below `/`. There are **no analytics**:
the README's "no telemetry, ever" is the product's promise, and the site keeps
it. Conversion is the release download counts.

**Deploy:** `.github/workflows/pages.yml`, on a push to `main` touching `site/`
(or by hand). `deploy-pages` authenticates with the job's OIDC token, scoped to
the `github-pages` environment, so it holds **no credential** and
`scripts/secrets-guard.sh` needs no allowance for it. The custom domain lives in
the repository's Pages settings, not a `CNAME` file (an Actions-deployed site
ignores one); DNS is on Cloudflare, DNS-only, so GitHub issues the certificate.

**Download buttons never fabricate a URL.** Each link's static href is the
releases page; `download.js` replaces it only with the `browser_download_url`
GitHub returned for an asset found by **exact name** in a `v*` latest release
(`Solador-<v>.dmg`, `Solador_<v>_x64-setup.exe`). The API down, a rate limit, a
missing asset or an unexpected tag all leave the releases page in place, and
`tests/frontend/site.spec.js` holds each of those cases — every routed API
response carries CORS headers, so a fallback cannot pass because the browser
refused the response. The same suite serves `site/` through `page.route` (no
second server, so no #401 bind stall) and asserts no CSP violation and no
missing local link or asset on every page.

**The coding-agent prompt lives in two files.** README.md's **Let a coding agent
add a host** and `/setup/#coding-agent` carry the same text, and `site.spec.js`
reads the README's block and requires the page's to match it word for word, and
the copy button to put exactly that on the clipboard. Change the prompt in the
README and the page together; a root `README.md` change selects the browser
suite in CI (`scripts/ci_changes.py`'s `FRONTEND_SOURCES`), so a README-only edit
cannot skip that comparison. It steers an agent by the CLI's own words, so the
same suite also requires every flag it names to be in `host add`'s usage
(`crates/hostsetup/src/cli.rs`'s `HELP`) and every line it quotes ("Would
pair", "first:", "note:") to be one `crates/hostsetup/src/remote.rs` prints.
What it cannot check is the flow: `--dry-run` refuses, rather than plans, while
a flag the host needs is missing, so the prompt loops on the refusal. A change
to how `remote::plan` refuses is a change to the prompt.

**Screenshots are the showcase fixtures.** `npm run screenshots` renders the
`--showcase` dumps — a working morning with exactly one tile out of true, held by
`the_showcase_dashboard_has_exactly_one_tile_out_of_true` — into
`site/assets/screenshots/`, which the README shares, plus `site/assets/og.png`
from `tests/frontend/og-card.html`. The hero, `overview.png`, is a 1440pt window
over the showcase's own layout (`SHOWCASE_TILES` in `app/src-tauri/src/main.rs`),
not the shipped default, so it shows what an operator can build beyond it:
GitHub Repos across the row, AI Usage narrow and two rows tall so its Claude,
Codex, Copilot and Antigravity cards stack, then Azure Cost's card, Machines,
Runners and Service Health. Sentry Crons is left out, where it would sit alone
on a fourth row; `the_showcase_layout_goes_beyond_the_defaults` holds the
shipped default unchanged and the showcase layout to the check an editor's
save must pass (`dashboard::validate`), and the generator asserts the stack
and Azure Cost's budget meter and daily chart. The ten `panel-*.png` are a tile's **Full
view** (View, then Full view) of the showcase readings. **Actions billing is the
eleventh tile and has a card on the home page but no screenshot yet**: it has no
showcase fixture, and generating its image rewrites every committed PNG, so it
is its own follow-up rather than a drive-by here. Full view lays a panel out
in columns across the whole window, so the window is sized per panel in
`tests/frontend/screenshots.spec.js` to the shape its card needs: `.tile-shot img`
crops each image into a box that keeps the 3-up aspect, 311:195, at every width
(311x195 at 1280, about 330x207 at 800, about 328x206 at 390; `aspect-ratio`
on the image, #699) with `object-fit: cover`, so the image's shape decides what the
card shows, and every card shows the same crop at all three layouts. 908pt for
Repos and Runners, 462pt for the panels that stack (Containers, AI Usage,
Azure Cost, Crons, Services, OpenClaw), 440pt for Usage, which is sized to the
box's shape so that `cover` keeps its right-aligned values, and 900pt for Hosts. Every
card is anchored top left. The limits are claimed on `/setup/` and in
the README. The showcase AI Usage and Usage payloads are `usage::Fixture::Showcase`:
the measured fixture with every plan meter green and under pace (the showcase's
one anomaly is a failing repo), plus a Vercel reading, which the e2e suite's
`Measured` deliberately lacks. Containers keeps the remote host under this machine's
(the generator asserts it is inside the crop). The Repos shot is a tile set to
**Sections**, because its owners stack down the left where the crop reaches,
while Cards would put the second owner past the crop's right edge; the generator
asserts every owner's name is inside the crop, and the overview keeps the
default Cards, so the site shows both layouts. The generator asserts that Usage's
Neon, Sentry and Vercel sections sit inside the crop with the panel's full
width (a two-column Usage at 908pt fails it), that the AI Usage crop keeps Claude's and Codex's plan sections (four plans lead the panel in one column at any width, and Copilot's breakdowns put Antigravity's past the crop at any width where the card stays legible, so it stays at 462pt; the 311x195 `cover` crop cuts Copilot's and Antigravity's, which the full PNG and the hero still show), and that the Azure Cost crop keeps its projected-vs-budget bar and daily spend chart, and `site.spec.js` asserts every
image is anchored top left, which ties the CSS to that assumption. The Hosts alt names only the CPU section ("overall and
per-core CPU sparklines"), because the CPU section is the one part of the card
that the crop is certain to show. The generator asserts that the whole CPU
section (the overall chart and every core sparkline) lies inside the crop (the
one 311:195 aspect, which `site.spec.js` measures at 1280, 800 and 390). Every
screenshot's `width`/`height` in `site/index.html` is the file's pixel size
(`site.spec.js` compares them; `mark.svg`'s sizes are not checked). The box
keeps its aspect at every width, so 1280, 800 and 390 are samples of 3-up,
2-up and 1-up, not the only widths where the crop holds. Azure
Cost's "Azure Database for PostgreSQL" is still cut by the panel's own ellipsis at
462pt. There are no other cockpit shots: `cockpit.png` and `cockpit-narrow.png`
went with Solador's Full view (#647).
Its cockpit stub refuses any grid width it has no dump for, rather than paint a
layout computed for another one; each viewport has its own `--width` dump in
`fixtures:showcase` (a tile's Full view asks at the window's own width as well as the
overview's, so each close-up's window has two dumps: Hosts' 900pt a 900 beside
an 876, and so on, 24pt of page margin apart).
