use super::*;
use crate::dashboard::default_layout;
use serde_json::json;

fn tile(source: &str, scope: &str) -> DashboardTile {
    let mut t = default_layout().tiles.remove(0);
    t.id = format!("t-{source}");
    t.source = source.into();
    t.scope = scope.into();
    t
}

/// `store` carries saved Usage scopes onto the rows that replaced them by
/// literal id, because it cannot see this crate. This keeps the two in
/// step: renaming a row here fails this test instead of leaving the
/// migration to write an id no row has, which empties a scoped tile.
#[test]
fn the_store_migration_lands_saved_scopes_on_the_rows_this_crate_emits() {
    let mut data = store::StoreData {
        dashboard: Some(DashboardLayout {
            tiles: vec![
                tile("claudeUsage", "item:claude-plan:CLAUDE PLAN (5H)"),
                tile("claudeUsage", "item:codex-plan:CODEX PLAN (5H)"),
                tile("claudeUsage", "item:claude-WEEK"),
            ],
            ..default_layout()
        }),
        ..store::StoreData::default()
    };
    data.carry_usage_item_scopes_onto_plan_rows();
    let scopes: Vec<String> = data
        .dashboard
        .expect("layout")
        .tiles
        .into_iter()
        .map(|t| t.scope)
        .collect();
    assert_eq!(
        scopes,
        [
            format!("item:{}", crate::plan_usage::CLAUDE_ID),
            format!("item:{}", crate::plan_usage::CODEX_ID),
            format!("item:{CLAUDE_TODAY_ID}"),
        ]
    );
}

/// Same guard for the Copilot halves: `store` writes `item:copilot-plan` by
/// literal, so renaming `COPILOT_PLAN_ID` in `usage` fails here, not as an
/// empty tile. The inputs are literals, the ids earlier builds saved, which
/// must never change.
#[test]
fn the_store_migration_lands_copilot_half_scopes_on_the_card_this_crate_emits() {
    use crate::usage::COPILOT_PLAN_ID;
    let mut data = store::StoreData {
        dashboard: Some(DashboardLayout {
            tiles: vec![
                tile("aiUsage", "item:copilot-org"),
                tile("aiUsage", "item:copilot-personal"),
            ],
            ..default_layout()
        }),
        ..store::StoreData::default()
    };
    data.carry_copilot_item_scopes_onto_card();
    let scopes: Vec<String> = data
        .dashboard
        .expect("layout")
        .tiles
        .into_iter()
        .map(|t| t.scope)
        .collect();
    let card = format!("item:{COPILOT_PLAN_ID}");
    assert_eq!(scopes, [card.clone(), card]);
}

fn rows(p: &Value, key: &str) -> Vec<String> {
    p["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v[key].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn find_tile_refuses_a_missing_hidden_or_foreign_tile() {
    let mut layout = default_layout();
    let mut hidden = tile("services", "all");
    hidden.id = "h".into();
    hidden.hidden = true;
    let mut shown = tile("services", "all");
    shown.id = "s".into();
    layout.tiles = vec![hidden, shown];
    assert_eq!(
        find_tile(&layout, "nope", "services").unwrap_err(),
        TILE_GONE
    );
    assert_eq!(
        find_tile(&layout, "h", "services").unwrap_err(),
        TILE_HIDDEN
    );
    assert_eq!(
        find_tile(&layout, "s", "ghRunners").unwrap_err(),
        TILE_WRONG_SOURCE
    );
    assert_eq!(find_tile(&layout, "s", "services").unwrap().id, "s");
    // Order: a hidden tile of another source is hidden, not foreign.
    assert_eq!(
        find_tile(&layout, "h", "ghRunners").unwrap_err(),
        TILE_HIDDEN
    );
}

#[test]
fn an_unscoped_tile_gets_the_payload_back_unchanged() {
    let p = json!({"rows":[{"id":"a","label":"A"}],"footer":{"text":"x"}});
    assert_eq!(scope_payload(&tile("services", "all"), p.clone()), p);
}

fn repo(slug: &str, status: &str, issues: u64) -> Value {
    json!({"repo":slug,"name":slug.split('/').nth(1),"status":status,
        "statusLabel":status,"attention":status != "healthy","cells":[],
        "dotColor":if status == "healthy" { "#0f0" } else { "#f00" },
        "sortValues":{"status":if status == "healthy" { 4 } else { 1 },
            "issues":issues,"prs":0,"dependabot":0,"running":0}})
}

/// The rows are scoped, and so are the owner groups built over them: a
/// header counts the repos under it, never the owner's whole portfolio.
/// Everything else stays source-wide.
#[test]
fn repos_keep_only_the_scoped_repos() {
    let mut p = json!({"columns":[],"health":{"text":"2 of 3"},"trailing":"1 stuck",
        "rows":[repo("acme/a","healthy",2),repo("acme/b","failing",3),
            repo("globex/c","failing",1),repo("acme/d","healthy",0)]});
    crate::github::attach_owners(&mut p);
    assert_eq!(p["owners"].as_array().unwrap().len(), 2);
    let out = scope_payload(&tile("ghWorkflows", "healthy"), p.clone());
    assert_eq!(rows(&out, "repo"), ["acme/a", "acme/d"]);
    assert_eq!(out["health"], p["health"]);
    assert_eq!(out["trailing"], p["trailing"]);
    let owners = out["owners"].as_array().unwrap();
    assert_eq!(owners.len(), 1, "globex kept no row, so it has no header");
    assert_eq!(owners[0]["owner"], "acme");
    assert_eq!(owners[0]["totalsText"], "2 issues · 0 PRs · 0 Dependabot");
    assert_eq!(
        owners[0]["dotColor"], "#0f0",
        "the failed repo was scoped out"
    );
    assert_eq!(out["cardOrder"], json!([0]));
}

/// A scoped Full view keeps the source's owner label even when the scope
/// drops the repo that spelled it first, so the tile and its Full view
/// never name one owner two ways.
#[test]
fn a_scoped_repos_payload_keeps_the_sources_owner_label() {
    let mut p = json!({"rows":[repo("Acme/anvil","failing",1),repo("acme/zephyr","healthy",9)]});
    crate::github::attach_owners(&mut p);
    let out = scope_payload(&tile("ghWorkflows", "healthy"), p);
    assert_eq!(rows(&out, "repo"), ["acme/zephyr"]);
    assert_eq!(out["owners"][0]["owner"], "Acme");
    assert_eq!(out["rows"][0]["owner"], "Acme");
}

/// A tile's Full view lays its owners out the way the tile does — on the
/// unscoped path too, where every row is kept.
#[test]
fn a_scoped_repos_payload_carries_the_tiles_layout() {
    let mut p = json!({"layout":"sections","rows":[repo("acme/a","healthy",1)]});
    crate::github::attach_owners(&mut p);
    let mut sections = tile("ghWorkflows", "all");
    sections.repo_layout = "sections".into();
    assert_eq!(scope_payload(&sections, p.clone())["layout"], "sections");
    assert_eq!(
        scope_payload(&tile("ghWorkflows", "all"), p.clone())["layout"],
        "cards"
    );
    assert_eq!(
        scope_payload(&tile("ghWorkflows", "healthy"), p.clone())["layout"],
        "cards"
    );
    let payload_without_rows = json!({"layout":"sections","message":{"text":"loading…"}});
    assert_eq!(
        scope_payload(&tile("ghWorkflows", "all"), payload_without_rows)["layout"],
        "cards"
    );
}

#[test]
fn runners_keep_rows_by_org_and_name() {
    let r = |org: &str, name: &str, os: &str| json!({"org":org,"name":name,"os":os,"status":"online","cells":[]});
    let p = json!({"stats":[{"label":"online","value":"3"}],"chips":[{"text":"c"}],
        "rows":[r("o","a","LINUX"),r("o","b","MACOS"),r("p","a","LINUX")]});
    let out = scope_payload(&tile("ghRunners", "LINUX"), p.clone());
    assert_eq!(rows(&out, "org"), ["o", "p"]);
    assert_eq!(rows(&out, "name"), ["a", "a"]);
    assert_eq!(out["stats"], p["stats"]);
    assert_eq!(out["chips"], p["chips"]);
}

#[test]
fn a_scope_that_keeps_nothing_carries_the_tiles_sentence() {
    let p = json!({"rows":[{"id":"m1","label":"one","age":"1d","suppressed":false}]});
    let out = scope_payload(&tile("services", "item:gone"), p.clone());
    assert_eq!(out["rows"], json!([]));
    assert!(out["tileEmpty"]
        .as_str()
        .unwrap()
        .contains("no current reading"));
    // A scope that keeps a row, and one that filters nothing, add no key.
    assert!(scope_payload(&tile("services", "item:m1"), p.clone())
        .get("tileEmpty")
        .is_none());
    assert!(scope_payload(&tile("services", "all"), p)
        .get("tileEmpty")
        .is_none());
}

#[test]
fn services_and_crons_keep_rows_by_id() {
    let p = json!({"footer":{"text":"f"},"rows":[
        {"id":"m1","label":"one","age":"1d","suppressed":false},
        {"id":"m2","label":"two","age":"2d","suppressed":true}]});
    let out = scope_payload(&tile("sentryCrons", "active"), p.clone());
    assert_eq!(rows(&out, "id"), ["m1"]);
    assert_eq!(out["footer"], p["footer"]);
    let out = scope_payload(&tile("services", "item:m2"), p);
    assert_eq!(rows(&out, "id"), ["m2"]);
}

#[test]
fn containers_drop_a_section_left_empty() {
    let p = json!({"sections":[
        {"host":"hostA","label":"A","count":2,"rows":[{"name":"db","status":"up"},{"name":"web","status":"up"}]},
        {"host":"hostB","label":"B","count":1,"rows":[{"name":"db","status":"up"}]}]});
    let out = scope_payload(&tile("containers", "item:hostA|db"), p);
    let sections = out["sections"].as_array().unwrap();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0]["host"], "hostA");
    assert_eq!(sections[0]["rows"].as_array().unwrap().len(), 1);
    assert_eq!(sections[0]["rows"][0]["name"], "db");
    assert_eq!(sections[0]["count"], 2);
}

fn ai_usage_payload() -> Value {
    json!({"trailing":"Claude Code · 1M today","claudeToday":"1M today","claudeLogsOn":true,
        "projects":[{"name":"p"}],
        "machineHeading":"THIS MACHINE",
        "apis":[
            {"id":"anthropic-api","label":"Anthropic API spend (MTD)","value":"$1.00"},
            {"id":"openai-api","label":"OpenAI API spend (MTD)","value":"$2.00"}],
        "windows":[{"label":"LAST 5H","value":"1"}],
        "plans":[
            {"id":"claude-plan","label":"Claude · Ultra","value":"resets in 3d",
                "metrics":[{"label":"Week","value":"10%","fraction":0.1}]},
            {"id":"codex-plan","label":"Codex · Plus","value":"ok","metrics":[]}]})
}

/// The ids of a payload's plans and spend blocks, in order, then the
/// billing halves the Copilot card carries (they are the card's, not
/// blocks of their own, but each is a source a scope speaks for).
fn blocks(v: &Value) -> Vec<String> {
    let id = |b: &Value| b["id"].as_str().unwrap().to_owned();
    let mut ids: Vec<String> = ["plans", "apis"]
        .iter()
        .flat_map(|key| v[*key].as_array().into_iter().flatten())
        .map(id)
        .collect();
    ids.extend(
        v["plans"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|plan| plan["halves"].as_array().into_iter().flatten())
            .map(id),
    );
    ids
}

/// The plan's real id, `claude-plan`, starts with `claude-`. Matching the
/// rollups by that prefix once kept a plans-only tile's projects.
#[test]
fn plans_scope_keeps_both_plans_and_drops_the_rollups() {
    let p = ai_usage_payload();
    let out = scope_payload(&tile("aiUsage", "plans"), p.clone());
    assert_eq!(out["windows"], json!([]));
    assert!(out.get("projects").is_none());
    assert!(out.get("machineHeading").is_none());
    assert_eq!(out["plans"], p["plans"]);
    assert_eq!(out["apis"], json!([]));
    let one = scope_payload(&tile("aiUsage", "item:claude-plan"), p.clone());
    assert_eq!(blocks(&one), ["claude-plan"]);
    assert!(one.get("projects").is_none());
}

#[test]
fn claude_scope_keeps_projects_and_drops_the_rest() {
    let out = scope_payload(&tile("aiUsage", "claude"), ai_usage_payload());
    assert_eq!(out["windows"].as_array().unwrap().len(), 1);
    assert_eq!(out["plans"], json!([]));
    assert_eq!(out["apis"], json!([]));
    assert_eq!(out["projects"], json!([{"name":"p"}]));
    assert_eq!(out["machineHeading"], "THIS MACHINE");
    // The row is kept, so the header still names Claude Code.
    assert_eq!(out["trailing"], "Claude Code · 1M today");
    assert_eq!(out["claudeToday"], "1M today");
}

#[test]
fn one_api_row_keeps_its_block_and_nothing_else() {
    let p = ai_usage_payload();
    let out = scope_payload(&tile("aiUsage", "item:anthropic-api"), p.clone());
    assert_eq!(out["apis"], json!([p["apis"][0].clone()]));
    assert_eq!(out["plans"], json!([]));
    assert_eq!(out["windows"], json!([]));
    let out = scope_payload(&tile("aiUsage", "item:openai-api"), p.clone());
    assert_eq!(out["apis"], json!([p["apis"][1].clone()]));
}

/// A vendor-scoped tile keeps only that vendor's blocks: its plan, its
/// spend, and for Anthropic the Claude Code rollups.
#[test]
fn a_vendor_scoped_tile_keeps_only_that_vendors_blocks() {
    let p = ai_usage_payload();
    let anthropic = scope_payload(&tile("aiUsage", "anthropic"), p.clone());
    assert_eq!(blocks(&anthropic), ["claude-plan", "anthropic-api"]);
    assert_eq!(anthropic["windows"].as_array().unwrap().len(), 1);
    assert_eq!(anthropic["projects"], json!([{"name":"p"}]));
    assert_eq!(anthropic["trailing"], "Claude Code · 1M today");

    let openai = scope_payload(&tile("aiUsage", "openai"), p.clone());
    assert_eq!(blocks(&openai), ["codex-plan", "openai-api"]);
    assert_eq!(openai["windows"], json!([]));
    assert!(openai.get("projects").is_none());
    assert!(openai.get("machineHeading").is_none());
}

/// A tile that does not keep `claude-today` must not still name this
/// machine's Claude usage in its header.
#[test]
fn a_tile_without_claude_today_drops_the_claude_header_figure() {
    for scope in [
        "plans",
        "openai",
        "item:claude-plan",
        "item:anthropic-api",
        "item:codex-plan",
    ] {
        let out = scope_payload(&tile("aiUsage", scope), ai_usage_payload());
        assert_eq!(out["trailing"], "", "{scope}");
        assert_eq!(out["claudeToday"], "", "{scope}");
    }
    for scope in ["claude", "anthropic", "item:claude-today"] {
        let out = scope_payload(&tile("aiUsage", scope), ai_usage_payload());
        assert_eq!(out["trailing"], "Claude Code · 1M today", "{scope}");
    }
}

/// On a payload with no per-row `lines` (a setup or error state, or an
/// `attention` tile, which keeps the whole tile's message), `message` speaks
/// for the rollups: a tile showing another block with the rollups scoped
/// out drops it, and a tile left with nothing keeps it, or its Full view
/// would be blank. A narrowed tile rebuilds its own message instead.
#[test]
fn an_ai_usage_tile_keeps_the_rollups_line_only_when_it_has_nothing_else() {
    let p = json!({"message":{"text":"no usage data"},"windows":[],"plans":[],"apis":[]});
    for scope in ["claude", "item:claude-today"] {
        let out = scope_payload(&tile("aiUsage", scope), p.clone());
        assert_eq!(out["message"]["text"], "no usage data", "{scope}");
    }
    let with_plan = json!({"message":{"text":"no usage data"},"windows":[],
        "plans":[{"id":"claude-plan","label":"Claude"}],"apis":[]});
    let plans = scope_payload(&tile("aiUsage", "plans"), with_plan);
    assert!(plans["message"].is_null());
    // A spend block is a block too.
    let with_spend = json!({"message":{"text":"no usage data"},"windows":[],
        "plans":[],"apis":[{"id":"openai-api","label":"OpenAI"}]});
    let spend = scope_payload(&tile("aiUsage", "openai"), with_spend);
    assert!(spend["message"].is_null());
    // Clearing the line invents no key on a payload that has none.
    let bare = scope_payload(&tile("aiUsage", "plans"), json!({"plans": null}));
    assert!(bare.get("message").is_none());
}

/// One plan row picks its plan out of the payload, and leaves the source's
/// own setup line where it is. A tile scoped to one provider row keeps that
/// row and its siblings go.
#[test]
fn an_ai_usage_tile_scopes_to_the_codex_plan_row() {
    let p = ai_usage_payload();
    let out = scope_payload(&tile("aiUsage", "item:codex-plan"), p.clone());
    assert_eq!(blocks(&out), ["codex-plan"]);
    let gone = scope_payload(&tile("aiUsage", "item:gone"), p);
    assert_eq!(gone["plans"], json!([]));
    assert_eq!(gone["apis"], json!([]));
}

const AI_NOW: u64 = 1_700_000_000;

/// Both vendors' plans, both vendors' spend and the Claude Code logs, every
/// one of them failing or stale, so each header segment exists and a leak
/// from one vendor to another's tile shows up as the wrong id in the text.
fn every_line_firing() -> Value {
    use crate::usage::{fixture_state, Fixture};
    let mut state = fixture_state(Fixture::Measured, AI_NOW - 3_600, AI_NOW - 7 * 3_600);
    state
        .plan_mut(subscription::Provider::Claude)
        .state
        .failed("Claude sign-in expired".into());
    state
        .plan_mut(subscription::Provider::Codex)
        .state
        .failed("Codex sign-in expired".into());
    state
        .plan_mut(subscription::Provider::Antigravity)
        .state
        .failed("Antigravity CLI not found".into());
    state
        .anthropic_api_mut()
        .failed("Anthropic key rejected".into());
    state.openai_api_mut().failed("OpenAI key rejected".into());
    crate::usage::ai_usage_view(&state, crate::usage::FIXTURE_PLANS, &[], AI_NOW)
}

fn header_text(v: &Value, key: &str) -> String {
    v[key]["text"].as_str().unwrap_or_default().to_owned()
}

/// A scope picks figures only: every row's warning is on every tile, with
/// the whole tile's wording and colour, and only the clocks are the scope's
/// rows'. `all` keeps everything.
#[test]
fn a_scoped_tile_carries_every_warning_but_only_its_own_clocks() {
    let p = every_line_firing();
    let all_ids = [
        "claude-plan",
        "codex-plan",
        "copilot-plan",
        "anthropic-api",
        "openai-api",
        "copilot-org",
        "copilot-personal",
        "claude-today",
    ];
    // (scope, the ids whose clock it may carry)
    let cases: [(&str, &[&str]); 6] = [
        (
            "copilot",
            &["copilot-org", "copilot-personal", "copilot-plan"],
        ),
        ("openai", &["codex-plan", "openai-api"]),
        ("item:openai-api", &["openai-api"]),
        ("item:codex-plan", &["codex-plan"]),
        (
            "anthropic",
            &["claude-plan", "anthropic-api", "claude-today"],
        ),
        ("claude", &["claude-today"]),
    ];
    for (scope, clocks) in cases {
        let out = scoped(&p, scope);
        assert_eq!(out["footer"], p["footer"], "{scope}");
        let footer = header_text(&out, "footer");
        for id in all_ids {
            assert!(
                footer.contains(&crate::usage::fixture_name(id)),
                "{scope} footer names {id}"
            );
        }
        let t = header_text(&out, "freshness");
        for id in all_ids.iter().filter(|id| !clocks.contains(id)) {
            assert!(
                !t.contains(&crate::usage::fixture_name(id)),
                "{scope} freshness must not name {id}"
            );
        }
    }
    let all = scoped(&p, "all");
    assert_eq!(all["footer"], p["footer"]);
    assert_eq!(all["freshness"], p["freshness"]);
}

/// Another vendor's failing request still warns on this tile, and a tile with
/// no clock of its own has no freshness line.
#[test]
fn a_failing_vendor_warns_on_every_tile_but_dates_only_its_own() {
    use crate::usage::{fixture_state, Fixture};
    let mut state = fixture_state(Fixture::Measured, AI_NOW, AI_NOW);
    state
        .anthropic_api_mut()
        .failed("Anthropic key rejected".into());
    let p = crate::usage::ai_usage_view(&state, crate::usage::FIXTURE_PLANS, &[], AI_NOW);
    for scope in ["openai", "item:codex-plan", "plans", "item:openai-api"] {
        let out = scoped(&p, scope);
        assert!(
            header_text(&out, "footer")
                .contains("\u{26a0} Anthropic API spend: Anthropic key rejected"),
            "{scope}"
        );
        assert!(out["freshness"].is_null(), "{scope} has no stale clock");
    }
}

/// A narrowed tile's `freshness` is its own rows' clocks, and it is not
/// empty: each scope names the kept rows whose clock fires.
#[test]
fn a_narrowed_tiles_freshness_names_the_kept_rows_that_are_stale() {
    use crate::usage::{fixture_state, Fixture};
    let state = fixture_state(Fixture::Measured, AI_NOW, AI_NOW - 7 * 3_600);
    let p = crate::usage::ai_usage_view(&state, crate::usage::FIXTURE_PLANS, &[], AI_NOW);
    let all_ids = ["claude-plan", "codex-plan", "anthropic-api", "openai-api"];
    let cases: [(&str, &[&str]); 7] = [
        ("openai", &["codex-plan", "openai-api"]),
        ("anthropic", &["claude-plan", "anthropic-api"]),
        ("plans", &["claude-plan", "codex-plan"]),
        ("item:claude-plan", &["claude-plan"]),
        ("item:codex-plan", &["codex-plan"]),
        ("item:anthropic-api", &["anthropic-api"]),
        ("item:openai-api", &["openai-api"]),
    ];
    for (scope, clocks) in cases {
        let t = header_text(&scoped(&p, scope), "freshness");
        assert!(!t.is_empty(), "{scope} has a clock to show");
        for id in all_ids {
            assert_eq!(
                t.contains(&crate::usage::fixture_name(id)),
                clocks.contains(&id),
                "{scope} {id}"
            );
        }
    }
    // The Claude Code row has no clock of its own.
    assert!(scoped(&p, "claude")["freshness"].is_null());
}

/// Stale Claude Code logs warn on an OpenAI tile too.
#[test]
fn stale_claude_code_logs_warn_on_an_openai_tile() {
    let p = every_line_firing();
    let out = scoped(&p, "openai");
    assert!(header_text(&out, "footer").contains(&crate::usage::fixture_name("claude-today")));
    for id in ["claude-plan", "claude-today"] {
        assert!(
            !header_text(&out, "freshness").contains(&crate::usage::fixture_name(id)),
            "{id}"
        );
    }
}

/// A key the credential store would not read has no section and so no
/// warning of its own; it warns under its row id on every tile, and its
/// reason is said exactly once: not again as the message or `tileEmpty`.
#[test]
fn an_unreadable_key_warns_on_every_tile_and_says_its_reason_once() {
    let reason = "keychain locked";
    let warn = "\u{26a0} Anthropic API spend: keychain locked";
    for (p, label) in [
        (
            ai_state(true, false, false, Key::Unreadable, Key::Absent),
            "a Claude plan showing",
        ),
        (
            ai_state(false, false, false, Key::Unreadable, Key::Absent),
            "nothing showing",
        ),
    ] {
        for scope in [
            "all",
            "anthropic",
            "openai",
            "item:codex-plan",
            "plans",
            "item:anthropic-api",
        ] {
            let out = scoped(&p, scope);
            assert!(
                header_text(&out, "footer").contains(warn),
                "{label} {scope}: footer"
            );
            let said = header_text(&out, "footer").matches(reason).count()
                + text(&out).matches(reason).count()
                + out["tileEmpty"]
                    .as_str()
                    .unwrap_or_default()
                    .matches(reason)
                    .count();
            assert_eq!(said, 1, "{label} {scope}: said {said} times");
        }
    }
    // A key merely unread warns of nothing: it is loading.
    let p = ai_state(false, false, false, Key::Unread, Key::Absent);
    assert!(!header_text(&scoped(&p, "all"), "footer")
        .contains(&crate::usage::fixture_name("anthropic-api")));
    assert!(!header_text(&scoped(&p, "openai"), "footer")
        .contains(&crate::usage::fixture_name("anthropic-api")));
}

/// The scoped parts stay scoped: an OpenAI tile is not held by Anthropic's
/// unread key, never says Anthropic is not set up, and dates only OpenAI.
#[test]
fn an_openai_tile_stays_scoped_for_loading_message_and_clocks() {
    let p = ai_state(false, false, false, Key::Unread, Key::Absent);
    let out = scoped(&p, "openai");
    assert_eq!(out["loading"], false);
    assert_eq!(text(&out), OPENAI_OFF);
    assert!(!text(&out).contains("Anthropic"));
    let p = every_line_firing();
    let t = header_text(&scoped(&p, "openai"), "freshness");
    for id in ["claude-plan", "claude-today", "anthropic-api"] {
        assert!(!t.contains(&crate::usage::fixture_name(id)), "{id}: {t}");
    }
}

/// How a test sets one vendor's Admin key before a pass has read it.
#[derive(Clone, Copy)]
enum Key {
    Unread,
    Absent,
    Unreadable,
    Stored,
}

/// A store state from the five things an operator can have on or off: the
/// two plans, the Claude Code logs and each vendor's Admin key.
fn ai_state(claude: bool, codex: bool, logs: bool, anthropic: Key, openai: Key) -> Value {
    use crate::plan_usage::PlanInputs;
    let mut state = crate::usage::UsageState::new();
    let set = |key: &mut crate::usage::ProviderState<::usage::ApiSpendSummary>, how: Key| match how
    {
        Key::Unread => {}
        Key::Absent => key.unconfigure(),
        Key::Unreadable => key.unreadable("keychain locked".into()),
        Key::Stored => {
            key.begin();
            key.succeeded(
                ::usage::ApiSpendSummary::Measured {
                    usd: 1.0,
                    refreshed_at: None,
                },
                AI_NOW,
                None,
            );
        }
    };
    set(state.anthropic_api_mut(), anthropic);
    set(state.openai_api_mut(), openai);
    // Copilot's token has been read and is absent, as on a store that never
    // added it: these tests are about the other vendors.
    state.copilot_personal_unconfigure();
    let inputs = PlanInputs {
        claude,
        codex,
        claude_local_logs: logs,
        ..PlanInputs::OFF
    };
    crate::usage::ai_usage_view(&state, inputs, &[], AI_NOW)
}

fn scoped(p: &Value, scope: &str) -> Value {
    scope_payload(&tile("aiUsage", scope), p.clone())
}

fn text(v: &Value) -> String {
    v["message"]["text"].as_str().unwrap_or_default().to_owned()
}

const ANTHROPIC_OFF: &str = "Anthropic isn\u{2019}t set up \u{2014} add it in Settings \u{2192} Sources \u{2192} Add source";
const OPENAI_OFF: &str =
    "OpenAI isn\u{2019}t set up \u{2014} add it in Settings \u{2192} Sources \u{2192} Add source";
const COPILOT_OFF: &str = "GitHub Copilot isn\u{2019}t set up \u{2014} add it in Settings \u{2192} Sources \u{2192} Add source";
const ANTIGRAVITY_OFF: &str = "Google Antigravity isn\u{2019}t set up \u{2014} add it in Settings \u{2192} Sources \u{2192} Add source";

/// Every scope: the ids it keeps, and what stays scoped (clocks, loading,
/// message, lines) beside what does not (every row's warning). The state has
/// every part on and every line firing.
#[test]
fn every_scope_keeps_its_rows_and_carries_only_their_header() {
    let p = every_line_firing();
    let all_ids = [
        "claude-plan",
        "codex-plan",
        "copilot-plan",
        "antigravity-plan",
        "anthropic-api",
        "openai-api",
        "copilot-org",
        "copilot-personal",
        "claude-today",
    ];
    // (scope, the ids it speaks for)
    let matrix: [(&str, &[&str]); 16] = [
        (
            "copilot",
            &["copilot-org", "copilot-personal", "copilot-plan"],
        ),
        // The one card's row speaks for all three of its sources. The
        // halves' own ids are retired rows: the store rewrites a saved
        // one to this (`carry_copilot_item_scopes_onto_card`).
        (
            "item:copilot-plan",
            &["copilot-org", "copilot-personal", "copilot-plan"],
        ),
        ("antigravity", &["antigravity-plan"]),
        ("item:antigravity-plan", &["antigravity-plan"]),
        ("all", &all_ids),
        ("attention", &all_ids),
        (
            "anthropic",
            &["claude-plan", "anthropic-api", "claude-today"],
        ),
        ("openai", &["codex-plan", "openai-api"]),
        ("claude", &["claude-today"]),
        (
            "plans",
            &[
                "claude-plan",
                "codex-plan",
                "copilot-plan",
                "antigravity-plan",
                "copilot-org",
                "copilot-personal",
            ],
        ),
        ("item:claude-plan", &["claude-plan"]),
        ("item:codex-plan", &["codex-plan"]),
        ("item:anthropic-api", &["anthropic-api"]),
        ("item:openai-api", &["openai-api"]),
        ("item:claude-today", &["claude-today"]),
        ("item:gone", &[]),
    ];
    for (scope, ids) in matrix {
        let out = scoped(&p, scope);
        if matches!(scope, "all" | "attention") {
            // Unchanged: the whole-tile header, lines and sentence.
            for key in [
                "footer",
                "freshness",
                "loading",
                "message",
                "lines",
                "rollupsMessage",
            ] {
                assert_eq!(out[key], p[key], "{scope} {key}");
            }
            continue;
        }
        // The rows kept.
        let mut kept = blocks(&out);
        if !out["windows"].as_array().unwrap().is_empty() {
            kept.push("claude-today".into());
        }
        kept.sort();
        let mut want: Vec<String> = ids.iter().map(|s| (*s).to_owned()).collect();
        want.sort();
        assert_eq!(kept, want, "{scope} keeps");
        // The scope picks figures only: every row's warning is on every
        // tile, as the whole tile has it. Only the clocks are the rows'.
        assert_eq!(out["footer"], p["footer"], "{scope} footer");
        let footer = header_text(&out, "footer");
        for id in all_ids {
            assert!(
                footer.contains(&crate::usage::fixture_name(id)),
                "{scope} footer names {id}"
            );
        }
        let clocks = header_text(&out, "freshness");
        for id in all_ids.iter().filter(|id| !ids.contains(id)) {
            assert!(
                !clocks.contains(&crate::usage::fixture_name(id)),
                "{scope} freshness must not name {id}"
            );
        }
        let line_ids: Vec<&str> = out["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            line_ids,
            all_ids
                .iter()
                .copied()
                .filter(|id| ids.contains(id))
                .collect::<Vec<_>>(),
            "{scope} lines"
        );
        assert!(out.get("rollupsMessage").is_none(), "{scope}");
        assert!(out.get("vendors").is_none(), "{scope}");
        let carried = out["lines"].to_string();
        for id in all_ids.iter().filter(|id| !ids.contains(id)) {
            assert!(!carried.contains(id), "{scope} lines must not carry {id}");
        }
        assert_eq!(out["loading"], false, "{scope} loading");
        assert!(
            out["message"].is_null(),
            "{scope} has content, so no message"
        );
    }
}

/// One vendor on, the other off: the off vendor's tiles say that vendor is
/// not set up, never the whole-tile sentence, and the on vendor's show rows.
#[test]
fn an_off_vendor_names_only_itself_whichever_vendor_is_on() {
    let whole = crate::settings::none_added_message();
    // Anthropic on (its plan), OpenAI's key absent and Codex off.
    let p = ai_state(true, false, false, Key::Absent, Key::Absent);
    for scope in ["openai", "item:codex-plan", "item:openai-api"] {
        let out = scoped(&p, scope);
        assert_eq!(text(&out), OPENAI_OFF, "{scope}");
        assert_ne!(text(&out), whole, "{scope}");
        assert_eq!(out["loading"], false, "{scope}");
    }
    let both_plans = scoped(&p, "plans");
    assert!(both_plans["message"].is_null(), "one plan is on");
    let anthropic = scoped(&p, "anthropic");
    assert_eq!(blocks(&anthropic), ["claude-plan"]);
    assert!(anthropic["message"].is_null());

    // Mirror: OpenAI on (Codex), Anthropic's key absent, Claude and logs off.
    let p = ai_state(false, true, false, Key::Absent, Key::Absent);
    for scope in [
        "anthropic",
        "claude",
        "item:claude-today",
        "item:claude-plan",
        "item:anthropic-api",
    ] {
        let out = scoped(&p, scope);
        assert_eq!(text(&out), ANTHROPIC_OFF, "{scope}");
        assert_ne!(text(&out), whole, "{scope}");
    }
    let openai = scoped(&p, "openai");
    assert_eq!(blocks(&openai), ["codex-plan"]);
    assert!(openai["message"].is_null());

    // `plans` with both plan parts off names each vendor with a part off,
    // in body order, and nothing of the whole-tile sentence. Copilot's plan
    // row is one of the plans, so it is named too.
    let p = ai_state(false, false, false, Key::Absent, Key::Absent);
    let out = scoped(&p, "plans");
    assert_eq!(
        text(&out),
        format!("{ANTHROPIC_OFF} {OPENAI_OFF} {COPILOT_OFF} {ANTIGRAVITY_OFF}")
    );
    assert_eq!(text(&scoped(&p, "antigravity")), ANTIGRAVITY_OFF);
    assert_eq!(text(&scoped(&p, "item:antigravity-plan")), ANTIGRAVITY_OFF);
    // The whole tile keeps its own sentence.
    assert_eq!(scoped(&p, "all")["message"]["text"], whole);
}

/// The other vendor's key not being read yet neither holds a tile loading nor
/// hides its own sentence, in both directions.
#[test]
fn an_unread_key_holds_only_its_own_vendors_tiles() {
    // Anthropic unread, OpenAI read and absent.
    let p = ai_state(false, false, false, Key::Unread, Key::Absent);
    for scope in ["openai", "item:codex-plan", "item:openai-api"] {
        let out = scoped(&p, scope);
        assert_eq!(out["loading"], false, "{scope}");
        assert_eq!(text(&out), OPENAI_OFF, "{scope}");
    }
    for scope in ["anthropic", "item:anthropic-api"] {
        let out = scoped(&p, scope);
        assert_eq!(out["loading"], true, "{scope}");
        assert_eq!(
            text(&out),
            crate::usage::PROVIDERS_LOADING_MESSAGE,
            "{scope}"
        );
    }
    // Parts with no key of their own are not held by it.
    for scope in ["claude", "item:claude-plan", "item:claude-today"] {
        assert_eq!(scoped(&p, scope)["loading"], false, "{scope}");
    }
    // Mirror.
    let p = ai_state(false, false, false, Key::Absent, Key::Unread);
    for scope in [
        "anthropic",
        "claude",
        "item:claude-plan",
        "item:anthropic-api",
    ] {
        let out = scoped(&p, scope);
        assert_eq!(out["loading"], false, "{scope}");
        assert_eq!(text(&out), ANTHROPIC_OFF, "{scope}");
    }
    for scope in ["openai", "item:openai-api"] {
        let out = scoped(&p, scope);
        assert_eq!(out["loading"], true, "{scope}");
        assert_eq!(
            text(&out),
            crate::usage::PROVIDERS_LOADING_MESSAGE,
            "{scope}"
        );
    }
    // The whole tile is held by either.
    assert_eq!(scoped(&p, "all")["loading"], true);
}

/// A Copilot tile keeps only Copilot: the one card with both halves and
/// their clocks, none of another vendor's, and not the Claude Code rollups.
#[test]
fn a_copilot_tile_keeps_only_copilot() {
    let p = every_line_firing();
    let out = scoped(&p, "copilot");
    // One card, in the `plans` block, and its halves inside it.
    assert_eq!(
        blocks(&out),
        ["copilot-plan", "copilot-org", "copilot-personal"]
    );
    assert_eq!(out["windows"], json!([]));
    assert!(out.get("projects").is_none());
    assert_eq!(out["trailing"], "");
    assert!(out.get("copilot").is_none(), "no list beside the card");
    // The card's own row shows the same card; a half's retired id is not a
    // row (the store rewrites a saved one to `item:copilot-plan`).
    let one = scoped(&p, "item:copilot-plan");
    assert_eq!(
        blocks(&one),
        ["copilot-plan", "copilot-org", "copilot-personal"]
    );
    assert!(blocks(&scoped(&p, "item:copilot-personal")).is_empty());
    // The scope picks figures only: every other row's warning is still here.
    assert_eq!(out["footer"], p["footer"]);
    assert!(header_text(&out, "footer").contains(&crate::usage::fixture_name("anthropic-api")));
    // The card is also the `plans` tile's: `plans` means every plan limit.
    // No other vendor's tile carries it, or its halves.
    let has_plan = |scope: &str| blocks(&scoped(&p, scope)).contains(&"copilot-plan".to_owned());
    assert!(has_plan("plans"));
    for scope in ["anthropic", "openai", "claude"] {
        assert!(!has_plan(scope), "{scope}");
        assert!(
            !blocks(&scoped(&p, scope)).contains(&"copilot-org".to_owned()),
            "{scope}"
        );
    }
}

/// A Copilot half that is on and not yet read holds only a Copilot tile
/// loading, and one that is off and read absent says only its own sentence.
#[test]
fn a_copilot_tile_is_held_by_its_own_key_only() {
    let mut state = crate::usage::UsageState::new();
    state.anthropic_api_mut().unconfigure();
    state.openai_api_mut().unconfigure();
    // Personal's parts ticked, so their token is the Copilot tile's to wait on.
    let personal = crate::plan_usage::PlanInputs {
        copilot_personal: crate::usage::CopilotPersonalReads::BOTH,
        ..crate::plan_usage::PlanInputs::OFF
    };
    let p = crate::usage::ai_usage_view(&state, personal, &[], AI_NOW);
    let out = scoped(&p, "copilot");
    assert_eq!(out["loading"], true);
    assert_eq!(text(&out), crate::usage::PROVIDERS_LOADING_MESSAGE);
    for scope in ["anthropic", "openai"] {
        assert_eq!(scoped(&p, scope)["loading"], false, "{scope}");
    }
    state.copilot_personal_unconfigure();
    let p = crate::usage::ai_usage_view(&state, personal, &[], AI_NOW);
    let out = scoped(&p, "copilot");
    assert_eq!(out["loading"], false);
    assert_eq!(
        text(&out),
        crate::settings::not_set_up_message(crate::settings::COPILOT_TITLE)
    );
}

/// A key failure is never a tile's message; it is its warning.
#[test]
fn a_key_failure_is_never_the_tiles_message() {
    let p = ai_state(false, false, false, Key::Unreadable, Key::Absent);
    for scope in ["anthropic", "item:anthropic-api"] {
        assert!(scoped(&p, scope)["message"].is_null(), "{scope}");
    }
    assert_eq!(text(&scoped(&p, "openai")), OPENAI_OFF);
    let p = ai_state(false, false, false, Key::Absent, Key::Unreadable);
    assert!(scoped(&p, "openai")["message"].is_null());
    assert_eq!(text(&scoped(&p, "anthropic")), ANTHROPIC_OFF);
    // The whole tile: nothing on and a key unreadable says nothing either.
    assert!(scoped(&p, "all")["message"].is_null());
    // A stored key is content, not a message.
    let p = ai_state(false, false, false, Key::Stored, Key::Absent);
    assert!(scoped(&p, "anthropic")["message"].is_null());
}

/// The Full view says a narrowed tile's sentence once: in `message`, which the
/// panel paints, and not again as `tileEmpty` (#656). Whatever the sentence
/// is: not set up, a read still in flight, or a key that could not be read.
#[test]
fn a_narrowed_tiles_sentence_is_said_once_never_as_tile_empty_too() {
    let cases: [(Value, &[&str], String); 6] = [
        // Anthropic on, OpenAI off.
        (
            ai_state(true, false, false, Key::Absent, Key::Absent),
            &["openai", "item:openai-api", "item:codex-plan"],
            OPENAI_OFF.into(),
        ),
        // Mirror: OpenAI on, Anthropic off.
        (
            ai_state(false, true, false, Key::Absent, Key::Absent),
            &[
                "anthropic",
                "claude",
                "item:claude-plan",
                "item:anthropic-api",
            ],
            ANTHROPIC_OFF.into(),
        ),
        // The other vendor on and this key unread.
        (
            ai_state(true, false, false, Key::Absent, Key::Unread),
            &["openai", "item:openai-api"],
            crate::usage::PROVIDERS_LOADING_MESSAGE.into(),
        ),
        (
            ai_state(false, true, false, Key::Unread, Key::Absent),
            &["anthropic", "item:anthropic-api"],
            crate::usage::PROVIDERS_LOADING_MESSAGE.into(),
        ),
        // This key unreadable: no message, its warning says why (once).
        (
            ai_state(true, false, false, Key::Absent, Key::Unreadable),
            &["openai", "item:openai-api"],
            String::new(),
        ),
        (
            ai_state(false, true, false, Key::Unreadable, Key::Absent),
            &["anthropic", "item:anthropic-api"],
            String::new(),
        ),
    ];
    for (p, scopes, sentence) in cases {
        for scope in scopes {
            let out = scoped(&p, scope);
            assert_eq!(text(&out), sentence, "{scope} message");
            if sentence.is_empty() {
                // No sentence: the tile's stock empty text is allowed, but
                // not the key's reason, which is its warning.
                let empty = out["tileEmpty"].as_str().unwrap_or_default();
                assert!(!empty.contains("keychain locked"), "{scope}");
            } else {
                assert!(
                    out.get("tileEmpty").is_none(),
                    "{scope}: the sentence is also painted as tileEmpty"
                );
            }
        }
    }
}

/// Parts that are on but have nothing to say yet, and the order the message
/// checks run in: an unread key of the tile leads even when a part is on, and
/// the rollups' own line comes after it.
#[test]
fn a_narrowed_tiles_message_checks_run_in_order() {
    // (a) Claude Code logs on, no summary yet: the rollups' own line.
    let p = ai_state(false, false, true, Key::Absent, Key::Absent);
    for scope in ["anthropic", "claude", "item:claude-today"] {
        assert_eq!(
            text(&scoped(&p, scope)),
            crate::usage::LOADING_MESSAGE,
            "{scope}"
        );
    }
    // Not about the other vendor: its tiles say it is not set up.
    assert_eq!(text(&scoped(&p, "openai")), OPENAI_OFF);
    // (b) A part on with its key unread: the key leads. Unreadable is a
    // warning, not a message.
    let p = ai_state(true, false, false, Key::Unread, Key::Absent);
    assert_eq!(
        text(&scoped(&p, "anthropic")),
        crate::usage::PROVIDERS_LOADING_MESSAGE
    );
    assert_eq!(scoped(&p, "anthropic")["loading"], true);
    let p = ai_state(true, false, false, Key::Unreadable, Key::Absent);
    assert!(scoped(&p, "anthropic")["message"].is_null());
    // The plan row alone has no key, so it is not held by it.
    assert!(scoped(&p, "item:claude-plan")["message"].is_null());
    // (c) Logs on with no summary and the key unreadable: the rollups' line.
    let p = ai_state(false, false, true, Key::Unreadable, Key::Absent);
    assert_eq!(
        text(&scoped(&p, "anthropic")),
        crate::usage::LOADING_MESSAGE
    );
    let p = ai_state(false, false, true, Key::Unread, Key::Absent);
    assert_eq!(
        text(&scoped(&p, "anthropic")),
        crate::usage::PROVIDERS_LOADING_MESSAGE
    );
    // A scope naming nothing says nothing and waits for nothing, however
    // many keys are unread.
    let p = ai_state(false, false, false, Key::Unread, Key::Unread);
    let gone = scoped(&p, "item:gone");
    assert!(gone["message"].is_null());
    assert_eq!(gone["loading"], false);
}

/// A stored key whose read failed is a warning in the header, not the
/// tile's message: the row is on and shows its figure.
#[test]
fn a_failed_read_of_a_stored_key_is_not_the_tiles_message() {
    use crate::plan_usage::PlanInputs;
    let mut state = crate::usage::UsageState::new();
    state.anthropic_api_mut().begin();
    state
        .anthropic_api_mut()
        .failed("Anthropic rejected it".into());
    state.openai_api_mut().unconfigure();
    let p = crate::usage::ai_usage_view(&state, PlanInputs::OFF, &[], AI_NOW);
    let out = scoped(&p, "anthropic");
    assert!(out["message"].is_null());
    assert!(header_text(&out, "footer").contains(&crate::usage::fixture_name("anthropic-api")));
}

/// The header figure on real narrowed payloads: only a tile that keeps the
/// Claude Code row names it.
#[test]
fn a_narrowed_payload_names_claude_code_only_when_it_keeps_the_row() {
    let p = every_line_firing();
    for (scope, names) in [
        ("anthropic", true),
        ("claude", true),
        ("item:claude-today", true),
        ("openai", false),
        ("copilot", false),
        ("item:copilot-plan", false),
        ("plans", false),
        ("item:claude-plan", false),
        ("item:anthropic-api", false),
        ("item:codex-plan", false),
        ("item:openai-api", false),
        ("item:gone", false),
    ] {
        let out = scoped(&p, scope);
        let (trailing, today) = (
            out["trailing"].as_str().unwrap(),
            out["claudeToday"].as_str().unwrap(),
        );
        if names {
            assert_eq!(trailing, "Claude Code \u{b7} 1.2M today", "{scope}");
            assert_eq!(today, "1.2M today", "{scope}");
        } else {
            assert_eq!((trailing, today), ("", ""), "{scope}");
        }
    }
}

/// `store` writes the AI Usage kind and title by literal, because it cannot
/// see this crate. They must be the ones `SOURCES` holds.
#[test]
fn the_store_spells_the_ai_usage_kind_and_title_as_sources_does() {
    let mut data = store::StoreData {
        dashboard: Some(DashboardLayout {
            tiles: vec![
                DashboardTile {
                    title: "Anthropic".into(),
                    ..tile("anthropic", "all")
                },
                tile("claudeUsage", "all"),
            ],
            ..default_layout()
        }),
        ..store::StoreData::default()
    };
    data.split_usage_tiles();
    data.merge_ai_tiles();
    let ai: Vec<DashboardTile> = data
        .dashboard
        .expect("layout")
        .tiles
        .into_iter()
        .filter(|t| t.source == "aiUsage")
        .collect();
    assert!(!ai.is_empty());
    let (source, title) = crate::dashboard::SOURCES
        .iter()
        .find(|(id, _)| *id == "aiUsage")
        .copied()
        .expect("aiUsage is a source");
    for tile in ai {
        assert_eq!((tile.source.as_str(), tile.title.as_str()), (source, title));
    }
}

#[test]
fn a_usage_tile_scopes_to_its_provider_rows() {
    let p = json!({"providers":[
        {"id":"neon","rows":[{"label":"Compute"},{"label":"Storage"}]},
        {"id":"sentry","rows":[{"label":"Errors"}]}]});
    let out = scope_payload(&tile("usage", "item:neon:Storage"), p);
    let sections = out["providers"].as_array().unwrap();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0]["rows"], json!([{"label":"Storage"}]));
}

/// `store` writes the new tiles by literal source id, title and scope,
/// because it cannot see this crate. Every shape of saved tile must land on
/// names the app knows, and pass the check every later save runs: a bad
/// scope or title here would refuse each edit to the dashboard from then on,
/// and no test in `store` could see it. Covers the old one-source Usage
/// tile and the Anthropic and OpenAI tiles that replaced it.
#[test]
fn every_migrated_layout_passes_the_check_each_save_runs() {
    let usage_scopes = [
        "all",
        "attention",
        "providers",
        "plans",
        "claude",
        "item:claude-plan",
        "item:claude-today",
        "item:codex-plan",
        "item:neon:Compute",
        "item:vercel:Bandwidth",
    ];
    let vendor_scopes = [
        "all",
        "attention",
        "plans",
        "claude",
        "item:claude-plan",
        "item:claude-today",
        "item:anthropic-api",
        "item:codex-plan",
        "item:openai-api",
        "copilot",
        "item:copilot-plan",
    ];
    let mut tiles: Vec<DashboardTile> = usage_scopes
        .iter()
        .enumerate()
        .map(|(i, scope)| DashboardTile {
            id: format!("u{i}"),
            title: "Usage".into(),
            ..tile("claudeUsage", scope)
        })
        .collect();
    for (source, title) in [("anthropic", "Anthropic"), ("openai", "OpenAI")] {
        for (i, scope) in vendor_scopes.iter().enumerate() {
            tiles.push(DashboardTile {
                id: format!("{source}{i}"),
                title: title.into(),
                ..tile(source, scope)
            });
        }
    }
    let mut data = store::StoreData {
        dashboard: Some(DashboardLayout {
            tiles,
            ..default_layout()
        }),
        ..store::StoreData::default()
    };
    data.split_usage_tiles();
    data.merge_ai_tiles();
    let layout = data.dashboard.unwrap();
    crate::dashboard::validate(&layout).unwrap();
    for tile in &layout.tiles {
        let title = crate::dashboard::SOURCES
            .iter()
            .find(|(id, _)| *id == tile.source)
            .unwrap_or_else(|| panic!("{} is not a source", tile.source))
            .1;
        // A name the operator chose, or a narrowed tile's, stays; every
        // other tile takes its source's.
        if tile.title == "Usage" || tile.title == "AI Usage" {
            assert_eq!(tile.title, title, "{}", tile.id);
        }
        assert!(
            !matches!(tile.source.as_str(), "anthropic" | "openai"),
            "{} was left on a retired source",
            tile.id
        );
    }
}

fn azure_payload() -> Value {
    json!({"headline":{"value":"$10","caption":"c"},
        "stats":[{"label":"Today","value":"$1"}],
        "budget":{"label":"Budget","value":"50%","bar":{"color":"#fff"}},
        "breakdowns":[{"title":"b"}]})
}

#[test]
fn azure_budget_scope_keeps_only_the_budget() {
    let p = azure_payload();
    let out = scope_payload(&tile("azureCost", "item:budget"), p.clone());
    assert_eq!(out["headline"], Value::Null);
    assert_eq!(out["stats"], json!([]));
    assert_eq!(out["budget"], p["budget"]);
    assert_eq!(out["breakdowns"], p["breakdowns"]);
}

#[test]
fn azure_headline_and_stat_scopes_drop_the_budget() {
    let p = azure_payload();
    let out = scope_payload(&tile("azureCost", "item:mtd"), p.clone());
    assert_eq!(out["headline"], p["headline"]);
    assert_eq!(out["budget"], Value::Null);
    let out = scope_payload(&tile("azureCost", "item:cost-Today"), p.clone());
    assert_eq!(out["stats"], p["stats"]);
    assert_eq!(out["headline"], Value::Null);
}

fn actions_billing_payload() -> Value {
    json!({"headline":{"value":"$10","caption":"c"},
        "stats":[{"label":"HOSTED MINUTES","value":"1 min"}],
        "budget":{"label":"BUDGET","value":"50%","bar":{"color":"#fff"}},
        "budgetNote":null,
        "dataThrough":{"text":"usage through Nov 14 19:00 UTC"},
        "breakdowns":[{"title":"b"}]})
}

#[test]
fn actions_billing_scopes_keep_only_the_rows_they_name() {
    let p = actions_billing_payload();
    let out = scope_payload(&tile("actionsBilling", "item:budget"), p.clone());
    assert_eq!(out["headline"], Value::Null);
    assert_eq!(out["stats"], json!([]));
    assert_eq!(out["budget"], p["budget"]);
    assert_eq!(out["dataThrough"], p["dataThrough"]);
    let out = scope_payload(&tile("actionsBilling", "item:mtd"), p.clone());
    assert_eq!(out["headline"], p["headline"]);
    assert_eq!(out["budget"], Value::Null);
    let out = scope_payload(
        &tile("actionsBilling", "item:stat-HOSTED MINUTES"),
        p.clone(),
    );
    assert_eq!(out["stats"], p["stats"]);
    assert_eq!(out["headline"], Value::Null);
}

#[test]
fn actions_billing_scopes_keep_only_the_rule_rows_they_name() {
    let mut p = actions_billing_payload();
    p["alerts"] = json!([
        {"id":"spike:repo-a:2026-11-21","label":"SPIKE"},
        {"id":"macos:repo-b:2026-11-21","label":"MACOS"},
    ]);
    let out = scope_payload(
        &tile("actionsBilling", "item:macos:repo-b:2026-11-21"),
        p.clone(),
    );
    assert_eq!(out["alerts"], json!([p["alerts"][1].clone()]));
    let out = scope_payload(&tile("actionsBilling", "item:budget"), p);
    assert_eq!(out["alerts"], json!([]));
}

#[test]
fn actions_billing_trend_belongs_to_a_tile_that_keeps_every_row_only() {
    let mut p = actions_billing_payload();
    p["trend"] = json!({"label":"HOSTED MINUTES PER DAY","values":[1.0,2.0]});
    p["trendNote"] = json!({"text":"n"});
    let out = scope_payload(&tile("actionsBilling", "item:budget"), p.clone());
    assert_eq!(out["trend"], Value::Null);
    assert_eq!(out["trendNote"], Value::Null);
    let out = scope_payload(&tile("actionsBilling", "all"), p.clone());
    assert_eq!(out["trend"], p["trend"]);
    assert_eq!(out["trendNote"], p["trendNote"]);
}

fn openclaw_payload() -> Value {
    let rt = |id: &str| {
        json!({"id":id,
            "agents":{"rows":[{"id":"a1","name":"A1","status":"ok"},{"id":"a2","name":"A2","status":"ok"}]},
            "channels":{"rows":[{"id":"c1","name":"C1","status":"ok"}]},
            "connection":{"text":"up"},"hint":{"text":"h"},"cron":{"title":"c"}})
    };
    json!({"runtimes":[rt("r1"),rt("r2")]})
}

#[test]
fn openclaw_keeps_one_agent_and_drops_other_runtimes() {
    let out = scope_payload(
        &tile("openclawAgents", "item:r1:agent:a1"),
        openclaw_payload(),
    );
    let runtimes = out["runtimes"].as_array().unwrap();
    assert_eq!(runtimes.len(), 1);
    let r = &runtimes[0];
    assert_eq!(r["id"], "r1");
    assert_eq!(r["agents"]["rows"].as_array().unwrap().len(), 1);
    assert_eq!(r["agents"]["rows"][0]["id"], "a1");
    assert_eq!(r["channels"]["rows"], json!([]));
    assert_eq!(r["connection"], Value::Null);
    assert_eq!(r["hint"], Value::Null);
    assert_eq!(r["cron"], Value::Null);
}

#[test]
fn openclaw_keeps_a_channel_and_a_status_object() {
    let out = scope_payload(
        &tile("openclawAgents", "item:r2:channel:c1"),
        openclaw_payload(),
    );
    assert_eq!(out["runtimes"].as_array().unwrap().len(), 1);
    assert_eq!(out["runtimes"][0]["channels"]["rows"][0]["id"], "c1");
    let out = scope_payload(
        &tile("openclawAgents", "item:r2-connection"),
        openclaw_payload(),
    );
    let r = &out["runtimes"][0];
    assert_eq!(r["connection"], json!({"text":"up"}));
    assert_eq!(r["agents"]["rows"], json!([]));
    assert_eq!(r["cron"], Value::Null);
}

/// The two states an attention-scoped OpenClaw tile keeps while a runtime
/// is not answering: a pairing request, and a red hint. Such a runtime has
/// no agents or channels (`null`, from `sample-openclaw-pairing.json`'s
/// shape, or the key absent), and the scope must not invent either.
#[test]
fn openclaw_attention_keeps_pairing_and_hint_without_inventing_sections() {
    let red = viewmodel::color::hex(viewmodel::color::RED);
    let p = json!({"runtimes":[
        {"id":"r1","agents":null,"channels":null,"connection":null,"hint":null,"cron":null,
            "pairing":{"title":"device pairing required","command":"openclaw devices approve req-7f31",
                "dotColor":"#e0a03a"}},
        {"id":"r2","agents":null,"connection":null,"pairing":null,
            "hint":{"text":"gateway refused","color":red}},
        {"id":"r3","agents":{"rows":[{"id":"a1","name":"A1","status":"ok"}]},
            "channels":{"rows":[]},"connection":{"text":"up"},"hint":null,"pairing":null,"cron":null}]});
    let out = scope_payload(&tile("openclawAgents", "attention"), p);
    let runtimes = out["runtimes"].as_array().unwrap();
    let ids: Vec<&str> = runtimes.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        ["r1", "r2"],
        "the healthy runtime has nothing in scope"
    );
    let (r1, r2) = (&runtimes[0], &runtimes[1]);
    assert_eq!(r1.get("agents"), Some(&Value::Null), "pairing: {r1}");
    assert_eq!(r1.get("channels"), Some(&Value::Null), "pairing: {r1}");
    assert_eq!(
        r1["pairing"]["command"],
        "openclaw devices approve req-7f31"
    );
    assert_eq!(r2.get("agents"), Some(&Value::Null), "hint: {r2}");
    assert_eq!(
        r2.get("channels"),
        None,
        "hint: an absent key stays absent: {r2}"
    );
    assert_eq!(r2["hint"]["text"], "gateway refused");
    assert_eq!(r2.get("hint").map(Value::is_null), Some(false));
    // A status key the scope drops is nulled where it exists, never added.
    assert_eq!(r1.get("cron"), Some(&Value::Null), "{r1}");
    assert_eq!(
        r2.get("cron"),
        None,
        "an absent status key stays absent: {r2}"
    );
}

/// A payload without the list a source's rows live in (a setup or error
/// state) comes back exactly as it went in: no `rows`, `sections`,
/// `runtimes`, `headline` or `budget` key is invented, and a `null` one
/// stays `null`.
#[test]
fn a_payload_without_rows_gets_no_rows_invented() {
    for (source, scope) in [
        ("services", "item:gone"),
        ("sentryCrons", "active"),
        ("ghWorkflows", "failing"),
        ("ghRunners", "LINUX"),
        ("containers", "item:hostA|db"),
        ("aiUsage", "claude"),
        ("aiUsage", "item:gone"),
        ("usage", "item:gone"),
        ("azureCost", "item:budget"),
        ("openclawAgents", "attention"),
    ] {
        // Rows to filter are absent, so the scope keeps nothing. What the
        // tile adds is `tileEmpty`, compared whole: a scope on one `item:`
        // is the tile's own claim and says so; any other scope leaves a
        // source's own message to its panel (key absent), and carries the
        // stock sentence only when there is no message to paint (#656).
        let item =
            "This resource has no current reading. Review its source or choose another scope.";
        let stock = "No readings are available yet.";
        let expect = |p: &Value, has_message: bool| {
            let mut p = p.clone();
            let sentence = match (scope.starts_with("item:"), has_message) {
                (true, _) => Some(item),
                (false, true) => None,
                (false, false) => Some(stock),
            };
            if let Some(sentence) = sentence {
                p.as_object_mut()
                    .unwrap()
                    .insert("tileEmpty".into(), json!(sentence));
            }
            p
        };
        let absent = json!({"message":{"text":"Add a token in Settings"},"footer":{"text":"f"}});
        let scoped = scope_payload(&tile(source, scope), absent.clone());
        assert_eq!(scoped, expect(&absent, true), "{source} {scope}: absent");
        let null = json!({"rows":null,"sections":null,"runtimes":null,"windows":null,
            "plans":null,"apis":null,"providers":null,"stats":null,
            "trailing":null,"claudeToday":null});
        let scoped = scope_payload(&tile(source, scope), null.clone());
        assert_eq!(scoped, expect(&null, false), "{source} {scope}: null");
    }
}

#[test]
fn a_scope_that_keeps_nothing_empties_the_panel() {
    let p = json!({"rows":[{"id":"a","label":"A"}]});
    let out = scope_payload(&tile("services", "item:gone"), p);
    assert_eq!(out["rows"], json!([]));
}

/// Row ids are built twice: by `dashboard::source_rows`, which names every
/// row a scope can pick, and by this module's filters, which must rebuild
/// the same id to keep that row (#641). For each scoped source this runs one
/// sample payload through both. Every id `source_rows` gives is used as an
/// `item:` scope, and the scoped payload must hold exactly one entry: none
/// means this module derives a different id for it, more means two entries
/// share one. The last assertion is that the sample holds nothing
/// `source_rows` does not name, so a new kind of entry cannot slip past.
#[test]
fn each_scoped_source_rebuilds_the_ids_the_dashboard_gives_its_rows() {
    fn item(v: &Value, key: &str) -> usize {
        v[key].as_array().map_or(0, Vec::len)
    }
    fn nested(v: &Value, key: &str) -> usize {
        v[key]
            .as_array()
            .map_or(0, |groups| groups.iter().map(|g| item(g, "rows")).sum())
    }
    fn present(v: &Value) -> usize {
        usize::from(!v.is_null())
    }
    type Held = Box<dyn Fn(&Value) -> usize>;
    let sources: Vec<(&str, Value, Held, &[&str])> = vec![
        (
            "ghWorkflows",
            json!({"rows":[
                {"repo":"o/a","name":"a"},{"repo":"o/b","name":"b"}]}),
            Box::new(move |v| item(v, "rows")),
            &[],
        ),
        (
            "ghRunners",
            json!({"rows":[
                {"org":"o","name":"a"},{"org":"o","name":"b"},{"org":"p","name":"a"}]}),
            Box::new(move |v| item(v, "rows")),
            &[],
        ),
        (
            "services",
            json!({"rows":[{"id":"s1","label":"One"},{"id":"s2","label":"Two"}]}),
            Box::new(move |v| item(v, "rows")),
            &[],
        ),
        (
            "sentryCrons",
            json!({"rows":[{"id":"m1","label":"One"},{"id":"m2","label":"Two"}]}),
            Box::new(move |v| item(v, "rows")),
            &[],
        ),
        (
            "containers",
            json!({"sections":[
                {"host":"hostA","label":"A","rows":[{"name":"db"},{"name":"web"}]},
                {"host":"hostB","label":"B","rows":[{"name":"db"}]}]}),
            Box::new(move |v| nested(v, "sections")),
            &[],
        ),
        (
            "aiUsage",
            json!({"trailing":"Claude Code · 1M","claudeToday":"1M","claudeLogsOn":true,
                "projects":[{"name":"p"}],
                "windows":[{"label":"LAST 5H"},{"label":"LAST 7D"}],
                "plans":[
                    {"id":"claude-plan","label":"Claude · Ultra","metrics":[{"label":"Week"}]},
                    {"id":"codex-plan","label":"Codex · Plus","metrics":[]}],
                "apis":[
                    {"id":"anthropic-api","label":"Anthropic API spend (MTD)","value":"$1"},
                    {"id":"openai-api","label":"OpenAI API spend (MTD)","value":"$2"}]}),
            // The `claude-today` row stands for the whole rollup block, so
            // its windows count as one entry.
            Box::new(move |v| {
                usize::from(item(v, "windows") > 0) + item(v, "plans") + item(v, "apis")
            }),
            &[],
        ),
        (
            "usage",
            json!({"providers":[
                {"id":"neon","rows":[{"label":"Compute"}]},
                {"id":"sentry","rows":[{"label":"Compute"}]}]}),
            Box::new(move |v| nested(v, "providers")),
            &[],
        ),
        (
            "azureCost",
            json!({"headline":{"value":"$10"},
                "stats":[{"label":"Today","value":"$1"},{"label":"Yesterday","value":"$2"}],
                "budget":{"label":"Budget","value":"50%"}}),
            Box::new(move |v| present(&v["headline"]) + item(v, "stats") + present(&v["budget"])),
            &[],
        ),
        (
            "openclawAgents",
            json!({"runtimes":[
                {"id":"r1",
                    "agents":{"rows":[{"id":"a1"},{"id":"a2"}]},
                    "channels":{"rows":[{"id":"c1"}]},
                    "connection":{"text":"up"},"hint":{"text":"h"},
                    "pairing":{"title":"p"},"cron":{"title":"c"}},
                {"id":"r2",
                    "agents":{"rows":[{"id":"a1"}]},
                    "channels":{"rows":[{"id":"c1"}]},
                    "connection":{"text":"up"},"hint":null,"pairing":null,"cron":null}]}),
            Box::new(move |v| {
                v["runtimes"].as_array().map_or(0, |runtimes| {
                    runtimes
                        .iter()
                        .map(|r| {
                            nested_one(r, "agents")
                                + nested_one(r, "channels")
                                + ["connection", "hint", "pairing", "cron"]
                                    .iter()
                                    .filter(|k| !r[**k].is_null())
                                    .count()
                        })
                        .sum()
                })
            }),
            &[],
        ),
    ];
    fn nested_one(runtime: &Value, key: &str) -> usize {
        runtime[key]["rows"].as_array().map_or(0, Vec::len)
    }
    for (source, payload, held, unfiltered) in &sources {
        let ids = crate::dashboard::all_row_ids(source, payload);
        let distinct: BTreeSet<&String> = ids.iter().collect();
        assert_eq!(distinct.len(), ids.len(), "{source}: ids are distinct");
        assert_eq!(
            held(payload),
            ids.len() - unfiltered.len(),
            "{source}: the sample holds exactly what source_rows names: {ids:?}"
        );
        for id in ids.iter().filter(|id| !unfiltered.contains(&id.as_str())) {
            let scoped = scope_payload(&tile(source, &format!("item:{id}")), payload.clone());
            assert_eq!(
                held(&scoped),
                1,
                "{source}: scoping to {id:?} must keep that entry and no other: {scoped}"
            );
        }
    }
}

/// Machines are cards, and a Machines tile keeps them by the card's `id`
/// (`CockpitFrame::payload`); `source_rows` must name each by the same key.
#[test]
fn machines_are_named_by_their_card_id() {
    let cards = json!({"hosts":[
        {"id":"local","hostName":"Studio","connection":{"state":"live"}},
        {"id":"2b1c","error":{"hostName":"nuc"},"connection":{"state":"unreachable"}}]});
    assert_eq!(
        crate::dashboard::all_row_ids("hosts", &cards),
        ["local", "2b1c"]
    );
}

#[test]
fn hosts_come_back_unchanged() {
    let p = json!({"hosts":[{"hostName":"a"}]});
    assert_eq!(scope_payload(&tile("hosts", "item:gone"), p.clone()), p);
}

// MARK: one card per subscription

const ONE_HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const TWO_HEX: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

/// An overview over `claudes` Claude subscriptions and one Codex, each on a
/// host of its own.
fn plans_on_hosts(claudes: &[(&str, &str)]) -> Value {
    use subscription::report::{Report, Timed};
    use subscription::{PlanUsage, PlanWindow, Provider, WindowSpan, WEEK_MINUTES};
    let report = |provider, hex: &str, plan: &str| Report {
        provider,
        fingerprint: subscription::identity::Fingerprint::parse(hex),
        interval_secs: 900,
        reading: Some(Timed {
            usage: PlanUsage {
                plan: Some(plan.into()),
                windows: vec![PlanWindow {
                    span: WindowSpan::Minutes(WEEK_MINUTES),
                    scope: None,
                    used_percent: 31.0,
                    resets_at: None,
                }],
                spend: None,
            },
            read_at: AI_NOW - 60,
        }),
        status_line: None,
        error: None,
    };
    let mut hosts: Vec<(uuid::Uuid, String, crate::HostPlans)> = (1..)
        .zip(claudes)
        .map(|(n, (hex, plan))| {
            (
                uuid::Uuid::from_u128(n),
                format!("studio-{n}"),
                crate::HostPlans::Reported(vec![report(Provider::Claude, hex, plan)]),
            )
        })
        .collect();
    hosts.push((
        uuid::Uuid::from_u128(99),
        "studio-mac".into(),
        crate::HostPlans::Reported(vec![report(Provider::Codex, ONE_HEX, "plus")]),
    ));
    crate::usage::ai_usage_view(
        &crate::usage::UsageState::new(),
        crate::plan_usage::PlanInputs::OFF,
        &hosts,
        AI_NOW,
    )
}

fn plan_labels(p: &Value) -> Vec<&str> {
    let plans = p["plans"].as_array().unwrap();
    plans.iter().map(|v| v["label"].as_str().unwrap()).collect()
}

/// What the overview makes of one AI Usage tile over `p`.
fn overview_tile(p: &Value, scope: &str) -> (Vec<String>, Value) {
    let layout = DashboardLayout {
        revision: 0,
        legacy_detail_views: Default::default(),
        tiles: vec![tile("aiUsage", scope)],
    };
    let view = crate::dashboard::view(&layout, std::slice::from_ref(p));
    let shown = view["tiles"][0].clone();
    let rows = shown["rows"].as_array().unwrap();
    let labels = rows
        .iter()
        .map(|r| r["label"].as_str().unwrap().to_owned())
        .collect();
    (labels, shown)
}

/// A tile saved before a subscription had a card of its own keeps them all, on
/// the overview and in its Full view, with their header lines.
#[test]
fn a_tile_saved_for_claudes_plan_keeps_every_claude_card() {
    let p = plans_on_hosts(&[(ONE_HEX, "Ultra"), (TWO_HEX, "Pro")]);
    let both = ["Claude · Ultra", "Claude · Pro"];
    let full = scoped(&p, "item:claude-plan");
    assert_eq!(plan_labels(&full), both);
    assert_eq!(full["lines"].as_array().unwrap().len(), 2);
    let (rows, shown) = overview_tile(&p, "item:claude-plan");
    assert_eq!(rows, both);
    assert_eq!(shown["scopeLabel"], "All Claude plans");
    assert_eq!(
        plan_labels(&scoped(&p, "item:codex-plan")),
        ["Codex · Plus"]
    );
}

/// With one Claude subscription the picker offers what it always did: the
/// provider's own item, under the card's name.
#[test]
fn one_claude_card_is_offered_as_it_always_was() {
    let p = plans_on_hosts(&[(ONE_HEX, "Ultra")]);
    let (rows, shown) = overview_tile(&p, "item:claude-plan");
    assert_eq!(rows, ["Claude · Ultra"]);
    assert_eq!(shown["scopeLabel"], "Claude · Ultra");
}

#[test]
fn a_tile_saved_for_one_card_keeps_only_it() {
    let p = plans_on_hosts(&[(ONE_HEX, "Ultra"), (TWO_HEX, "Pro")]);
    let pro = format!("item:claude-plan:{}", &TWO_HEX[..12]);
    let full = scoped(&p, &pro);
    assert_eq!(plan_labels(&full), ["Claude · Pro"]);
    assert_eq!(full["lines"].as_array().unwrap().len(), 1);
    let (rows, shown) = overview_tile(&p, &pro);
    assert_eq!(rows, ["Claude · Pro"]);
    assert_eq!(shown["scopeLabel"], "Claude · Pro");

    // The other one went away: the tile still names what it shows.
    let alone = plans_on_hosts(&[(TWO_HEX, "Pro")]);
    let (rows, shown) = overview_tile(&alone, &pro);
    assert_eq!(rows, ["Claude · Pro"]);
    assert_eq!(shown["scopeLabel"], "Claude · Pro");
}

/// Its one card left is offered beside the provider's own item, which keeps
/// whatever Claude cards there are: two choices, so two names. The tile's own
/// choice stands.
#[test]
fn the_last_card_of_a_saved_tile_is_not_offered_under_the_providers_name() {
    let alone = plans_on_hosts(&[(TWO_HEX, "Pro")]);
    let saved = format!("item:claude-plan:{}", &TWO_HEX[..12]);
    let offered = |scopes: &[&str]| -> Vec<(String, String)> {
        let layout = DashboardLayout {
            revision: 0,
            legacy_detail_views: Default::default(),
            tiles: scopes.iter().map(|s| tile("aiUsage", s)).collect(),
        };
        let view = crate::dashboard::view(&layout, std::slice::from_ref(&alone));
        let sources = view["sources"].as_array().unwrap();
        let source = sources.iter().find(|s| s["id"] == "aiUsage").unwrap();
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        source["scopes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| (text(&s["value"]), text(&s["label"])))
            .filter(|(value, _)| value.starts_with("item:claude-plan"))
            .collect()
    };
    let one = ("item:claude-plan".to_owned(), "Claude · Pro".to_owned());
    let both = [
        ("item:claude-plan".to_owned(), "All Claude plans".to_owned()),
        (saved.clone(), "Claude · Pro".to_owned()),
    ];
    assert_eq!(offered(&["item:claude-plan"]), [one]);
    assert_eq!(offered(&[&saved]), both);
    // Whichever tile comes first, and however many keep it.
    assert_eq!(offered(&["item:claude-plan", &saved, &saved]), both);
    let (_, shown) = overview_tile(&alone, &saved);
    assert_eq!(shown["scopeLabel"], "Claude · Pro");
}

/// Its subscription is gone: what a missing selection says, with nothing of
/// another subscription's.
#[test]
fn a_tile_saved_for_a_card_that_is_gone_says_so() {
    let p = plans_on_hosts(&[(ONE_HEX, "Ultra")]);
    let gone = format!("item:claude-plan:{}", &TWO_HEX[..12]);
    let full = scoped(&p, &gone);
    assert_eq!(full["plans"], json!([]));
    assert_eq!(full["loading"], false);
    let (rows, shown) = overview_tile(&p, &gone);
    assert!(rows.is_empty());
    let (_, missing) = overview_tile(&p, "item:gone");
    for key in ["empty", "scopeLabel", "emptyAction"] {
        assert_eq!(shown[key], missing[key], "{key}");
    }
    assert_eq!(full["tileEmpty"], shown["empty"]);
}

/// A saved scope reaches the source that owns it, whichever card it names.
#[test]
fn a_cards_row_belongs_to_its_providers_vendor() {
    use crate::dashboard::{ai_line_in_scope, vendor_of};
    assert_eq!(vendor_of("claude-plan:0123456789ab"), Some("anthropic"));
    assert_eq!(vendor_of("codex-plan:host-x"), Some("openai"));
    assert_eq!(vendor_of("claude-planner"), None);
    for (line, scope, want) in [
        ("claude-plan:0123456789ab", "item:claude-plan", true),
        ("claude-plan:0123456789ab", "plans", true),
        ("claude-plan:0123456789ab", "anthropic", true),
        ("claude-plan:0123456789ab", "openai", false),
        ("claude-plan:0123456789ab", "claude", false),
        (
            "claude-plan:0123456789ab",
            "item:claude-plan:0123456789ab",
            true,
        ),
        (
            "claude-plan:0123456789ab",
            "item:claude-plan:ba9876543210",
            false,
        ),
        ("claude-plan", "item:claude-plan:0123456789ab", false),
        ("copilot-org", "item:copilot-plan", true),
        ("codex-plan", "item:gone", false),
    ] {
        assert_eq!(ai_line_in_scope(line, scope), want, "{line} in {scope}");
    }
}

// MARK: hosts that have not answered

const ONE_WAITING: &str = "studio-mac hasn\u{2019}t answered";

/// Every key read and absent, every switch of this machine's off, and `hosts`.
fn nothing_here(hosts: &[(&str, crate::HostPlans)]) -> Value {
    let mut state = crate::usage::UsageState::new();
    state.anthropic_api_mut().unconfigure();
    state.openai_api_mut().unconfigure();
    let hosts: Vec<(uuid::Uuid, String, crate::HostPlans)> = (1..)
        .zip(hosts)
        .map(|(n, (name, plans))| (uuid::Uuid::from_u128(n), (*name).into(), plans.clone()))
        .collect();
    crate::usage::ai_usage_view(&state, crate::plan_usage::PlanInputs::OFF, &hosts, AI_NOW)
}

/// Only a known absence may paint a setup instruction, and a host that has not
/// answered may be the one with the plan. Negative control: drop `Unknown` with
/// `Unsupported` and every sentence here is the setup one.
#[test]
fn a_host_yet_to_answer_holds_back_the_setup_sentences() {
    use crate::HostPlans::{Reported, Unknown, Unsupported};
    let p = nothing_here(&[
        ("build-mac", Reported(vec![])),
        ("studio-mac", Unknown),
        ("den-mac", Unsupported),
    ]);
    let whole = format!("No AI usage yet \u{2014} {ONE_WAITING}");
    assert_eq!(text(&scoped(&p, "all")), whole);
    assert_eq!(overview_tile(&p, "all").1["empty"], whole);
    assert_eq!(p["loading"], false);

    let anthropic = format!("No Anthropic usage yet \u{2014} {ONE_WAITING}");
    let openai = format!("No OpenAI usage yet \u{2014} {ONE_WAITING}");
    for (scopes, want) in [
        (&["anthropic", "item:claude-plan"][..], &anthropic),
        (&["openai", "item:codex-plan"], &openai),
    ] {
        for scope in scopes {
            assert_eq!(&text(&scoped(&p, scope)), want, "{scope}");
            assert_eq!(overview_tile(&p, scope).1["empty"], **want, "{scope}");
        }
    }
    // What no host can supply is still not set up.
    assert_eq!(
        text(&scoped(&p, "plans")),
        format!("{anthropic} {openai} {COPILOT_OFF} {ANTIGRAVITY_OFF}")
    );
    for (scope, want) in [
        ("antigravity", ANTIGRAVITY_OFF),
        ("copilot", COPILOT_OFF),
        ("claude", ANTHROPIC_OFF),
        ("item:anthropic-api", ANTHROPIC_OFF),
        ("item:openai-api", OPENAI_OFF),
    ] {
        assert_eq!(text(&scoped(&p, scope)), want, "{scope}");
    }

    let two = nothing_here(&[("studio-mac", Unknown), ("build-mac", Unknown)]);
    assert_eq!(
        text(&scoped(&two, "all")),
        "No AI usage yet \u{2014} 2 hosts haven\u{2019}t answered"
    );
    assert_eq!(
        text(&scoped(&two, "item:codex-plan")),
        "No OpenAI usage yet \u{2014} 2 hosts haven\u{2019}t answered"
    );
}

/// Once nobody is left to wait for, the absence is known. A host that is never
/// asked is nobody to wait for.
#[test]
fn hosts_with_nothing_to_say_leave_the_setup_sentences() {
    use crate::HostPlans::{NotAsked, Reported, Unsupported};
    for hosts in [
        &[][..],
        &[("studio-mac", Unsupported)],
        &[("studio-mac", Reported(vec![]))],
        &[("studio-mac", NotAsked)],
    ] {
        let p = nothing_here(hosts);
        let whole = crate::settings::none_added_message();
        assert_eq!(text(&scoped(&p, "all")), whole, "{hosts:?}");
        assert_eq!(text(&scoped(&p, "anthropic")), ANTHROPIC_OFF, "{hosts:?}");
        assert_eq!(
            text(&scoped(&p, "item:codex-plan")),
            OPENAI_OFF,
            "{hosts:?}"
        );
    }
}

/// Anything else on the tile, or still to be read, is said as it was.
#[test]
fn a_host_yet_to_answer_changes_nothing_that_is_already_said() {
    let studio = [(
        uuid::Uuid::from_u128(1),
        "studio-mac".to_owned(),
        crate::HostPlans::Unknown,
    )];
    let off = crate::plan_usage::PlanInputs::OFF;
    let mut unread = crate::usage::UsageState::new();
    unread.openai_api_mut().unconfigure();
    let p = crate::usage::ai_usage_view(&unread, off, &studio, AI_NOW);
    for scope in ["all", "anthropic"] {
        assert_eq!(
            text(&scoped(&p, scope)),
            crate::usage::PROVIDERS_LOADING_MESSAGE,
            "{scope}"
        );
    }

    let state = crate::usage::fixture_state(crate::usage::Fixture::Measured, AI_NOW, AI_NOW);
    let shown = |hosts: &[(uuid::Uuid, String, crate::HostPlans)]| {
        crate::usage::ai_usage_view(&state, crate::usage::FIXTURE_PLANS, hosts, AI_NOW)
    };
    assert_eq!(shown(&studio), shown(&[]));
}
