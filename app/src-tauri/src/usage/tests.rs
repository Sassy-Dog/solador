use super::*;

const NOW: u64 = 1_700_000_000;

/// [`super::ai_usage_view`] with no host reporting plans.
fn ai_usage_view(state: &UsageState, inputs: PlanInputs, now: u64) -> Value {
    super::ai_usage_view(state, inputs, &[], now)
}

const QUOTA: u64 = 10_000;
/// The rates the measured-fixture tests price against, so the estimate
/// row (and the dumped `Fixture::Measured` payload) actually exercises
/// the arithmetic rather than staying permanently absent.
const RATES: NeonRates = NeonRates {
    usd_per_cu_hour: 0.106,
    usd_per_gib_month: 0.35,
};
/// The cadence every test below classifies the metered sections' freshness
/// against: their own default, which is what an unconfigured store polls
/// at. Read from `PanelInterval` rather than written out, so a change to
/// the default cannot leave these tests asserting against a cadence the app
/// no longer uses.
const CADENCE: u64 = store::settings::PanelInterval::UsageProviders
    .spec()
    .default_secs as u64;

const LOGS_ONLY: PlanInputs = PlanInputs {
    claude_local_logs: true,
    ..PlanInputs::OFF
};

/// The operator this rework is for: the subscription and nothing else.
const SUBSCRIPTION_ONLY: PlanInputs = PlanInputs {
    claude: true,
    ..PlanInputs::OFF
};

fn measured() -> UsageState {
    fixture_state(Fixture::Measured, NOW, NOW)
}

fn spend(usd: f64) -> ApiSpendSummary {
    ApiSpendSummary::Measured {
        usd,
        refreshed_at: None,
    }
}

/// A store with nothing added, after a pass has read both Admin keys.
fn nothing_added() -> UsageState {
    let mut state = UsageState::new();
    state.anthropic_api.unconfigure();
    state.openai_api.unconfigure();
    state.copilot_personal_unconfigure();
    state
}

/// The AI Usage panel with only local usage set up.
fn ai(state: &UsageState) -> Value {
    ai_usage_view(state, LOGS_ONLY, NOW)
}

/// The AI Usage panel with the Claude and Codex plan opt-ins on, so a test of the rollups' own
/// empty states reads them where the panel shows them.
fn ai_on(state: &UsageState) -> Value {
    ai_usage_view(state, FIXTURE_PLANS, NOW)
}

fn section<'a>(payload: &'a Value, id: &str) -> Option<&'a Value> {
    payload["providers"]
        .as_array()?
        .iter()
        .find(|s| s["id"] == id)
}

/// The Neon/Sentry/Vercel footers' window follows the cadence the panel is
/// rendered with (#635).
fn providers_footer(providers_at: u64, cadence: u64) -> Value {
    let state = fixture_state(Fixture::Measured, NOW, providers_at);
    view(&state, QUOTA, RATES, cadence, NOW)["footer"].clone()
}

#[test]
fn the_provider_window_is_one_and_a_half_cycles_of_the_cadence() {
    assert_eq!(
        provider_stale_after_secs(CADENCE),
        90 * 60,
        "no regression at 1h"
    );
    assert_eq!(provider_stale_after_secs(300), 450);
    assert_eq!(provider_stale_after_secs(2 * 3_600), 3 * 3_600);
    for cadence in [300, CADENCE, 2 * 3_600, 6 * 3_600] {
        let window = provider_stale_after_secs(cadence);
        assert!(
            providers_footer(NOW - window, cadence).is_null(),
            "{cadence}"
        );
        let text = providers_footer(NOW - window - 1, cadence)["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        assert!(text.contains("Neon: stale"), "{cadence}: {text}");
    }
}

#[test]
fn a_healthy_provider_loop_never_shows_a_stale_footer() {
    for cadence in [300, CADENCE, 2 * 3_600, 6 * 3_600] {
        assert!(
            providers_footer(NOW - cadence, cadence).is_null(),
            "{cadence}"
        );
    }
}

#[test]
fn at_the_floor_a_stuck_provider_poller_is_flagged_within_two_cycles() {
    let text = providers_footer(NOW - 2 * 300, 300)["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert_eq!(
        text,
        "⚠ Neon: stale · updated 10m ago ⚠ Sentry: stale · updated 10m ago"
    );
}

// MARK: plan block

/// Off is no plan section; on, the measured fixture's plans render as their
/// own sections, Claude's then Codex's, and the token rollups are untouched
/// either way.
#[test]
fn the_plan_block_is_its_own_reading_beside_the_rollups() {
    let off = ai_usage_view(
        &measured(),
        PlanInputs {
            copilot_personal: CopilotPersonalReads::BOTH,
            ..LOGS_ONLY
        },
        NOW,
    );
    assert_eq!(
        off["plans"].as_array().unwrap().len(),
        1,
        "only Copilot, which rides its own parts and token"
    );

    let on = ai_on(&measured());
    let ids: Vec<&str> = on["plans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            crate::plan_usage::CLAUDE_ID,
            crate::plan_usage::CODEX_ID,
            COPILOT_PLAN_ID,
            crate::plan_usage::ANTIGRAVITY_ID,
        ]
    );
    assert_eq!(on["plans"][0]["label"], "Claude · Ultra");
    assert_eq!(on["windows"], off["windows"], "the rollups do not move");
    assert_eq!(on["windows"][0]["label"], "LAST 5H");
    assert_eq!(on["machineHeading"], MACHINE_HEADING);
}

/// The measured fixture's plans are the edges the panel must get right: an
/// Ultra plan has no 5-hour window and so no `5h` meter, its Fable week is
/// burning fast enough to run out before the reset, and a Codex session
/// opened 20 minutes ago is too young to project.
#[test]
fn the_measured_plans_are_an_ultra_week_running_out_and_a_young_session() {
    let payload = ai_on(&measured());
    let claude = &payload["plans"][0];
    let labels: Vec<&str> = claude["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["Week", "Week · Fable"], "no 5h meter on Ultra");
    // 78% with 91 of 168 hours gone: the rest lasts 91 × 22/78 ≈ 25.7h.
    assert_eq!(claude["value"], "out in ~1d 1h");
    assert_eq!(claude["valueColor"], color::hex(color::AMBER));
    assert_eq!(claude["metrics"][1]["color"], color::hex(color::AMBER));

    let codex = &payload["plans"][1];
    assert_eq!(codex["label"], "Codex · Plus");
    assert_eq!(codex["metrics"][0]["label"], "5h");
    assert!(codex["metrics"][0]["pace"].is_null());
    assert_eq!(
        codex["metrics"][0]["note"],
        "resets in 4h 40m · too early to project"
    );
}

/// An Enterprise seat's budget with no plan name, and a Codex that failed
/// before any reading: one budget meter, and a dash with its reason in
/// the header.
#[test]
fn the_plan_edges_fixture_is_a_budget_and_a_dash() {
    let state = fixture_state(Fixture::PlanEdges, NOW, NOW);
    let v = ai_on(&state);
    let claude = &v["plans"][0];
    assert_eq!(claude["label"], "Claude");
    assert_eq!(claude["value"], "62% of budget");
    assert_eq!(claude["metrics"][0]["label"], "Budget");
    assert_eq!(claude["metrics"][0]["value"], "$312 / $500 · 62%");
    assert_eq!(claude["metrics"][0]["span"], "full");
    let codex = &v["plans"][1];
    assert_eq!(codex["value"], viewmodel::plan_usage::NO_READING_VALUE);
    assert_eq!(codex["metrics"], json!([]));
    assert!(v["footer"]["text"].as_str().unwrap().contains("Codex: "));
}

/// The header reads in body order: the plans lead and the Claude Code logs
/// come last, named `Claude Code` (the id only scopes the line).
#[test]
fn a_plan_warning_leads_and_the_rollups_warning_is_last() {
    let mut state = fixture_state(Fixture::Empty, NOW, NOW);
    state
        .plan_mut(Provider::Claude)
        .state
        .failed("Claude Code's sign-in has expired".into());
    let inputs = PlanInputs {
        claude: true,
        ..LOGS_ONLY
    };
    let payload = ai_usage_view(&state, inputs, NOW);
    let text = payload["footer"]["text"].as_str().unwrap();
    assert_eq!(
        text,
        format!(
            "⚠ Claude: Claude Code's sign-in has expired \
             ⚠ Claude Code: {NO_LOG_ROOT_MESSAGE}"
        )
    );
}

#[test]
fn a_plan_that_is_on_and_unanswered_keeps_its_panel_loading() {
    let mut state = fixture_state(Fixture::Measured, NOW, NOW);
    state.plan_mut(Provider::Claude).reset();
    state.plan_mut(Provider::Codex).reset();
    let both = PlanInputs {
        claude: true,
        codex: true,
        ..PlanInputs::OFF
    };
    assert_eq!(ai_usage_view(&state, both, NOW)["loading"], true);
    // Either part alone is enough: the panel is loading if any part is.
    for one in [
        PlanInputs {
            claude: true,
            ..PlanInputs::OFF
        },
        PlanInputs {
            codex: true,
            ..PlanInputs::OFF
        },
    ] {
        assert_eq!(ai_usage_view(&state, one, NOW)["loading"], true);
    }
    assert_eq!(ai(&state)["loading"], false);
    assert_eq!(
        ai_usage_view(&state, PlanInputs::OFF, NOW)["loading"],
        false
    );
}

// MARK: each panel's own data

/// Usage and AI Usage share one poller and nothing else: a failure in one
/// must not reach the other's chip or warning.
#[test]
fn each_view_warns_only_about_its_own_reading() {
    let mut state = fixture_state(Fixture::Empty, NOW, NOW);
    state.neon_mut().begin();
    state
        .neon_mut()
        .failed("Neon API request failed".to_owned());
    state
        .plan_mut(Provider::Codex)
        .state
        .failed("Codex's sign-in has expired".into());
    let on = PlanInputs {
        codex: true,
        ..LOGS_ONLY
    };

    let usage = view(&state, QUOTA, RATES, CADENCE, NOW);
    let line = usage["footer"]["text"].as_str().unwrap();
    assert!(line.contains("Neon: Neon API request failed"), "{line}");
    assert!(!line.contains(NO_LOG_ROOT_MESSAGE), "{line}");
    assert!(
        !line.contains(&section_name("codex-plan", NameOf::default())),
        "{line}"
    );

    let ai = ai_usage_view(&state, on, NOW);
    let line = ai["footer"]["text"].as_str().unwrap();
    assert!(line.contains("Codex: Codex's sign-in"), "{line}");
    assert!(
        !line.contains(&section_name(NEON_ID, NameOf::default())),
        "{line}"
    );
}

/// Each vendor's line is named by `section_name`, so a line about one is never read
/// as about another, and they come in body order with Claude Code last.
#[test]
fn each_vendor_warns_under_its_own_row_id_in_body_order() {
    let mut state = fixture_state(Fixture::Empty, NOW, NOW);
    state
        .plan_mut(Provider::Claude)
        .state
        .failed("Claude Code's sign-in has expired".into());
    state
        .plan_mut(Provider::Codex)
        .state
        .failed("Codex's sign-in has expired".into());
    state
        .anthropic_api
        .failed("Anthropic rejected it".to_owned());
    state.openai_api.failed("OpenAI rejected it".to_owned());
    let on = PlanInputs {
        claude: true,
        codex: true,
        ..LOGS_ONLY
    };
    let payload = ai_usage_view(&state, on, NOW);
    assert_eq!(
        payload["footer"]["text"],
        format!(
            "⚠ Claude: Claude Code's sign-in has expired \
             ⚠ Codex: Codex's sign-in has expired \
             ⚠ Anthropic API spend: Anthropic rejected it \
             ⚠ OpenAI API spend: OpenAI rejected it \
             ⚠ Claude Code: {NO_LOG_ROOT_MESSAGE}"
        )
    );
}

/// A stale plan's clock stays on the AI Usage tile; Usage's clock is the
/// metered providers' alone. Each clock names its row, in body order.
#[test]
fn each_view_dates_only_its_own_reading() {
    let state = fixture_state(Fixture::Measured, NOW, NOW - 7 * 3_600);
    let line = |v: Value| v["freshness"]["text"].as_str().unwrap_or("").to_owned();
    let usage = line(view(&state, QUOTA, RATES, CADENCE, NOW));
    assert!(usage.contains("Neon"), "{usage}");
    for id in [
        "claude-plan",
        "codex-plan",
        COPILOT_PLAN_ID,
        ANTHROPIC_API_ID,
        OPENAI_API_ID,
    ] {
        assert!(!usage.contains(&fixture_name(id)), "{id} in {usage}");
    }
    let ai = line(ai_on(&state));
    assert!(!ai.contains("Neon"), "{ai}");
    let at: Vec<usize> = [
        "Claude \u{b7} Ultra",
        "Codex \u{b7} Plus",
        "Anthropic API spend",
        "OpenAI API spend",
    ]
    .iter()
    .map(|id| ai.find(id).unwrap_or_else(|| panic!("{id} in {ai}")))
    .collect();
    assert!(at.windows(2).all(|w| w[0] < w[1]), "{ai}");
}

/// The tile covers several vendors, so its header figure names Claude Code
/// rather than leaving an unlabelled token count. `claudeToday` is the bare
/// figure the overview's own Claude Code row labels itself.
#[test]
fn the_header_figure_names_claude_code() {
    let state = measured();
    let payload = ai(&state);
    assert_eq!(payload["trailing"], "Claude Code · 1.2M today");
    assert_eq!(payload["claudeToday"], "1.2M today");
    assert_eq!(view(&state, QUOTA, RATES, CADENCE, NOW)["trailing"], "");
    // With the logs off there is no figure at all, never an unlabelled one.
    let off = ai_usage_view(&state, SUBSCRIPTION_ONLY, NOW);
    assert_eq!(off["trailing"], "");
    assert_eq!(off["claudeToday"], "");
}

/// Usage carries the metered providers and no plan or rollup key at all, so
/// nothing downstream can paint Claude's data under the wrong name.
#[test]
fn usage_carries_no_plan_or_rollup_key() {
    let payload = view(&measured(), QUOTA, RATES, CADENCE, NOW);
    assert_eq!(payload["id"], "usage");
    for key in [
        "plans",
        "apis",
        "windows",
        "projects",
        "machineHeading",
        "claudeToday",
    ] {
        assert!(payload.get(key).is_none(), "{key}");
    }
}

/// The four plans appear, Claude's, Codex's, Copilot's own limit then Antigravity's,
/// and the panel carries no metered provider section.
#[test]
fn the_ai_usage_view_carries_four_plans_in_order() {
    let payload = ai_on(&measured());
    assert_eq!(payload["id"], "aiUsage");
    assert_eq!(payload["title"], "AI Usage");
    let ids: Vec<&str> = payload["plans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            crate::plan_usage::CLAUDE_ID,
            crate::plan_usage::CODEX_ID,
            COPILOT_PLAN_ID,
            crate::plan_usage::ANTIGRAVITY_ID,
        ]
    );
    assert!(payload.get("providers").is_none());
    assert!(payload.get("api").is_none(), "the single block is gone");
}

// MARK: the empty states

/// A part that is not set up says nothing at all: the operator chose it.
#[test]
fn a_subscription_only_card_shows_the_plan_and_nothing_about_the_rest() {
    let mut state = measured();
    state.apply_claude(None, NOW, Some(NO_LOG_ROOT_MESSAGE.to_owned()));
    state.anthropic_api.unconfigure();
    state.openai_api.unconfigure();
    state.copilot_personal_unconfigure();
    let payload = ai_usage_view(&state, SUBSCRIPTION_ONLY, NOW);
    assert_eq!(payload["plans"].as_array().unwrap().len(), 1);
    assert!(payload["message"].is_null());
    assert!(payload["footer"].is_null(), "the logs may not warn");
    assert_eq!(payload["apis"], json!([]));
}

/// The Claude Code row follows `claudeLogsOn`: with local usage off there is
/// no row for the tile to build, and nothing retained can reach the card.
#[test]
fn local_usage_off_shows_nothing_from_the_logs() {
    let payload = ai_usage_view(&measured(), SUBSCRIPTION_ONLY, NOW);
    assert_eq!(payload["trailing"], "");
    assert_eq!(payload["claudeToday"], "");
    assert!(payload["machineHeading"].is_null());
    assert_eq!(payload["windows"], json!([]));
    assert!(payload["projects"].is_null());
}

/// Waiting on a walk that will never run would pin the tile loading.
#[test]
fn local_usage_off_is_not_waiting_on_a_walk() {
    let mut state = UsageState::new();
    state.anthropic_api.unconfigure();
    state.openai_api.unconfigure();
    state.copilot_personal_unconfigure();
    let payload = ai_usage_view(&state, SUBSCRIPTION_ONLY, NOW);
    assert_ne!(payload["message"]["text"], LOADING_MESSAGE);
    state
        .plan_mut(Provider::Claude)
        .state
        .succeeded(subscription::PlanUsage::default(), NOW, None);
    assert_eq!(
        ai_usage_view(&state, SUBSCRIPTION_ONLY, NOW)["loading"],
        false
    );
}

/// Turning it back on must not repaint whatever the last walk left.
#[test]
fn clearing_the_rollups_starts_again_from_a_first_walk() {
    let mut state = measured();
    state.clear_claude();
    let payload = ai(&state);
    assert_eq!(payload["message"]["text"], LOADING_MESSAGE);
    assert_eq!(payload["trailing"], "");
}

/// One sentence, for the whole tile, once no part of any AI source is on and
/// every key has been read.
#[test]
fn a_tile_with_nothing_added_says_where_to_add_it() {
    let state = nothing_added();
    let text = ai_usage_view(&state, PlanInputs::OFF, NOW)["message"]["text"].clone();
    assert_eq!(
        text,
        "No AI usage yet \u{2014} add Anthropic, OpenAI, GitHub Copilot or Google Antigravity in Settings \u{2192} Sources \u{2192} Add source"
    );
    assert_eq!(text, crate::settings::none_added_message());
}

/// Any part on, of any vendor, means there is something to show instead.
#[test]
fn any_part_on_means_no_setup_sentence() {
    let setup = crate::settings::none_added_message();
    let plan = |claude, codex| PlanInputs {
        claude,
        codex,
        ..PlanInputs::OFF
    };
    let mut anthropic_spend = nothing_added();
    anthropic_spend
        .anthropic_api
        .succeeded(spend(1.0), NOW, None);
    let mut openai_spend = nothing_added();
    openai_spend.openai_api.succeeded(spend(1.0), NOW, None);
    for (state, inputs) in [
        (nothing_added(), LOGS_ONLY),
        (nothing_added(), plan(true, false)),
        (nothing_added(), plan(false, true)),
        (anthropic_spend, PlanInputs::OFF),
        (openai_spend, PlanInputs::OFF),
    ] {
        let payload = ai_usage_view(&state, inputs, NOW);
        assert_ne!(payload["message"]["text"], setup);
    }
}

/// Only `Absent` may paint a setup instruction: before the first pass an
/// Admin key may well be stored, and so the panel waits on **every** key.
#[test]
fn the_setup_sentence_waits_for_every_key() {
    let state = UsageState::new();
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);
    assert_eq!(payload["loading"], true);

    for settled in ["anthropic", "openai"] {
        let mut state = UsageState::new();
        if settled == "anthropic" {
            state.anthropic_api.unconfigure();
        } else {
            state.openai_api.unconfigure();
        }
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        assert_eq!(
            payload["message"]["text"], PROVIDERS_LOADING_MESSAGE,
            "{settled} is settled but the other key is not"
        );
        assert_eq!(payload["loading"], true);
    }
}

/// A locked keychain is not "not set up", and it has no section to warn in,
/// so it warns under its row's id and says nothing as the message: the
/// failure is said once.
#[test]
fn an_unreadable_key_warns_once_rather_than_offering_setup() {
    let mut state = UsageState::new();
    state.anthropic_api.unreadable("keychain locked".to_owned());
    state.openai_api.unconfigure();
    state.copilot_personal_unconfigure();
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    assert!(payload["message"].is_null());
    assert_eq!(
        payload["footer"]["text"],
        "⚠ Anthropic API spend: keychain locked"
    );
    assert_eq!(payload["loading"], false);

    let mut state = UsageState::new();
    state.anthropic_api.unconfigure();
    state.openai_api.unreadable("keychain locked".to_owned());
    state.copilot_personal_unconfigure();
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    assert!(payload["message"].is_null());
    assert_eq!(
        payload["footer"]["text"],
        "⚠ OpenAI API spend: keychain locked"
    );

    // Both unreadable: each warns, in body order.
    let mut state = UsageState::new();
    state.anthropic_api.unreadable("first".to_owned());
    state.openai_api.unreadable("second".to_owned());
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    assert_eq!(
        payload["footer"]["text"],
        "⚠ Anthropic API spend: first ⚠ OpenAI API spend: second"
    );

    // A key still unread is loading and warns of nothing, but a failure
    // that was already said still does.
    let state = UsageState::new();
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);
    assert!(payload["footer"].is_null());
}

/// Which check leads: a key still unread keeps the tile loading, whatever
/// another key's failure, and the failed key's reason is its warning.
#[test]
fn an_unread_key_outranks_another_keys_failure() {
    let mut state = UsageState::new();
    state.anthropic_api.unreadable("keychain locked".to_owned());
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);
    assert_eq!(payload["loading"], true);
    assert_eq!(
        payload["footer"]["text"],
        "⚠ Anthropic API spend: keychain locked"
    );
    // The mirror: OpenAI's failure, Anthropic's key unread.
    let mut state = UsageState::new();
    state.openai_api.unreadable("keychain locked".to_owned());
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);
    assert_eq!(payload["loading"], true);
    assert_eq!(
        payload["footer"]["text"],
        "⚠ OpenAI API spend: keychain locked"
    );
}

/// A walk still running is not a verdict: the rollups may yet have rows.
#[test]
fn ai_usage_keeps_saying_it_is_reading_until_the_walk_lands() {
    let payload = ai(&UsageState::new());
    assert_eq!(payload["message"]["text"], LOADING_MESSAGE);
}

// MARK: API spend

fn api<'a>(payload: &'a Value, id: &str) -> &'a Value {
    payload["apis"]
        .as_array()
        .expect("apis is always a list")
        .iter()
        .find(|a| a["id"] == id)
        .unwrap_or_else(|| panic!("no {id} in {}", payload["apis"]))
}

#[test]
fn api_spend_is_its_own_block_with_its_own_id_and_figure() {
    let mut state = nothing_added();
    state.anthropic_api.succeeded(spend(412.8), NOW, None);
    state.openai_api.succeeded(spend(1.5), NOW, None);
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    let ids: Vec<&str> = payload["apis"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [ANTHROPIC_API_ID, OPENAI_API_ID]);
    let anthropic = api(&payload, ANTHROPIC_API_ID);
    assert_eq!(anthropic["label"], "Anthropic API spend (MTD)");
    assert_eq!(anthropic["value"], "$412.80");
    let openai = api(&payload, OPENAI_API_ID);
    assert_eq!(openai["label"], "OpenAI API spend (MTD)");
    assert_eq!(openai["value"], "$1.50");
    assert!(payload["message"].is_null());
}

/// `apis` is always a list, so a consumer never branches on a missing key,
/// and a vendor with no key contributes nothing to it.
#[test]
fn apis_is_always_present_and_holds_only_the_vendors_that_are_on() {
    assert_eq!(
        ai_usage_view(&nothing_added(), PlanInputs::OFF, NOW)["apis"],
        json!([])
    );
    let mut state = nothing_added();
    state.openai_api.succeeded(spend(1.5), NOW, None);
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    assert_eq!(payload["apis"].as_array().unwrap().len(), 1);
    assert_eq!(payload["apis"][0]["id"], OPENAI_API_ID);
}

/// Unknown is not zero, and a real zero is not unknown.
#[test]
fn unmeasured_spend_is_a_dash_and_measured_zero_is_a_zero() {
    let mut state = nothing_added();
    state
        .anthropic_api
        .succeeded(ApiSpendSummary::Unmeasured, NOW, None);
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    let unknown = api(&payload, ANTHROPIC_API_ID);
    assert_eq!(unknown["value"], "\u{2014}");
    assert_eq!(unknown["valueColor"], color::hex(color::MUTED));
    state.anthropic_api.succeeded(spend(0.0), NOW, None);
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    assert_eq!(api(&payload, ANTHROPIC_API_ID)["value"], "$0.00");
}

/// Anthropic's figures lag by hours, so the block says how far they reach.
#[test]
fn anthropic_spend_says_how_far_its_figures_reach() {
    let mut state = nothing_added();
    let reach = chrono::DateTime::from_timestamp(NOW as i64 - 3 * 3600, 0).unwrap();
    state.anthropic_api.succeeded(
        ApiSpendSummary::Measured {
            usd: 1.0,
            refreshed_at: Some(reach),
        },
        NOW,
        None,
    );
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    assert_eq!(api(&payload, ANTHROPIC_API_ID)["note"], "counted 3h ago");
}

#[test]
fn a_failed_spend_read_warns_under_its_own_name_and_keeps_its_figure() {
    let mut state = nothing_added();
    state.anthropic_api.succeeded(spend(9.0), NOW, None);
    state
        .anthropic_api
        .failed("Anthropic rejected it".to_owned());
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    assert_eq!(api(&payload, ANTHROPIC_API_ID)["value"], "$9.00");
    let text = payload["footer"]["text"].as_str().unwrap();
    assert!(text.contains("Anthropic API spend"), "{text}");
    assert!(!text.contains("OpenAI API spend"), "{text}");
}

#[test]
fn a_spend_clock_is_dated_against_the_providers_cadence() {
    let mut state = nothing_added();
    state.openai_api.succeeded(spend(1.0), NOW - 7200, None);
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    assert!(payload["freshness"]["text"]
        .as_str()
        .unwrap()
        .contains("OpenAI API spend"));
}

#[test]
fn ai_usage_with_only_spend_added_has_no_setup_line() {
    let personal = PlanInputs {
        copilot_personal: CopilotPersonalReads::BOTH,
        ..PlanInputs::OFF
    };
    let payload = ai_usage_view(&measured(), personal, NOW);
    assert!(payload["message"].is_null());
    let ids: Vec<&str> = payload["plans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [COPILOT_PLAN_ID],
        "Personal's own-limit row is a plan row"
    );
    assert_eq!(payload["apis"].as_array().unwrap().len(), 2);
    assert_eq!(payload["loading"], false);
}
/// Unknown stays unknown. Before a pass has read the keychain, the panel
/// has nothing to say about how it is configured, so it must not tell a
/// configured operator to set up.
#[test]
fn usage_paints_no_setup_sentence_before_a_pass_has_read_the_keys() {
    let payload = view(&UsageState::new(), QUOTA, RATES, CADENCE, NOW);
    assert_eq!(payload["loading"], true);
    assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);

    let mut state = UsageState::new();
    state.neon_unconfigure();
    state.sentry_mut().unconfigure();
    let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
    assert_eq!(payload["loading"], true, "Vercel is still unknown");
    assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);
}

/// With every key read and none found, the Full view says what to do rather
/// than rendering blank.
#[test]
fn usage_with_no_provider_says_what_to_add() {
    let payload = view(
        &fixture_state(Fixture::Empty, NOW, NOW),
        QUOTA,
        RATES,
        CADENCE,
        NOW,
    );
    assert_eq!(payload["loading"], false);
    assert_eq!(
        payload["message"]["text"],
        "No cloud usage yet — add Neon, Sentry or Vercel in Settings → Sources → Add source"
    );
    assert!(payload["providers"].as_array().unwrap().is_empty());
}

#[test]
fn usage_with_a_provider_has_no_message() {
    let payload = view(&measured(), QUOTA, RATES, CADENCE, NOW);
    assert!(payload["message"].is_null());
}

/// A locked keychain never reaches `begin` or `unconfigure`, so a provider
/// nobody has seen stays `Unknown`. It must settle, or Usage waits for a
/// first reading forever and a healthy dashboard never leaves its fast
/// refresh. It says what happened, and never that nothing is set up.
#[test]
fn a_locked_keychain_settles_usage_with_its_reason_and_no_setup_sentence() {
    let reason = "couldn't read the credential store";
    let mut state = UsageState::new();
    state.neon_mut().unreadable(reason.to_owned());
    state.neon_invoice_mut().unreadable(reason.to_owned());
    state.sentry_mut().unreadable(reason.to_owned());
    state.vercel_mut().unreadable(reason.to_owned());
    let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
    assert_eq!(payload["loading"], false);
    assert_eq!(payload["message"]["text"], reason);
    assert!(payload["providers"].as_array().unwrap().is_empty());
}

// MARK: formatting

#[test]
fn token_counts_abbreviate_the_way_the_original_panel_does() {
    assert_eq!(tokens(0), "0");
    assert_eq!(tokens(999), "999");
    assert_eq!(tokens(1_000), "1k");
    assert_eq!(tokens(1_234), "1k");
    assert_eq!(tokens(12_400), "12k");
    assert_eq!(tokens(999_999), "1000k");
    assert_eq!(tokens(1_000_000), "1.0M");
    assert_eq!(tokens(1_240_000), "1.2M");
}

#[test]
fn provider_figures_carry_their_units_and_one_decimal() {
    assert_eq!(cu_hours(Some(12.44)), Some("12.4 CU-h".to_owned()));
    assert_eq!(gibibytes(Some(3.25)), Some("3.2 GiB".to_owned()));
    assert_eq!(events(Some(9_400)), Some("9k".to_owned()));
}

/// `None` in, `None` out — an unmeasured figure never becomes a string
/// here, so the em dash is decided in exactly one place.
#[test]
fn an_unmeasured_figure_never_formats_into_a_number() {
    assert_eq!(cu_hours(None), None);
    assert_eq!(gibibytes(None), None);
    assert_eq!(events(None), None);
}

/// Non-USD invoices name their currency instead of wearing a $.
#[test]
fn a_non_usd_invoice_names_its_currency() {
    assert_eq!(
        invoice_amount(Some(&NeonInvoiceSummary::Latest {
            total: 12.5,
            currency: "EUR".into(),
        })),
        Some("12.50 EUR".into())
    );
}

// MARK: Claude states

/// The Claude footer's staleness window follows the rollup cadence the loop
/// last told the state (#615): 150s with none set and at 60s, 750s at 300s.
#[test]
fn the_claude_stale_window_follows_the_rollup_cadence() {
    let footer = |cadence: Option<u64>, age: u64| {
        let mut state = fixture_state(Fixture::Measured, NOW - age, NOW);
        if let Some(secs) = cadence {
            state.set_claude_cadence_secs(secs);
        }
        ai(&state)["footer"].clone()
    };
    for cadence in [None, Some(60)] {
        assert!(footer(cadence, 150).is_null(), "{cadence:?} at the edge");
        assert!(!footer(cadence, 151).is_null(), "{cadence:?} past it");
    }
    assert!(footer(Some(300), 151).is_null(), "a healthy 5-minute gap");
    assert!(footer(Some(300), 750).is_null(), "2.5 cycles is the edge");
    assert!(
        !footer(Some(300), 751).is_null(),
        "past it the walk looks stuck"
    );
}

#[test]
fn before_the_first_walk_the_panel_says_it_is_reading() {
    let payload = ai(&UsageState::new());
    assert_eq!(payload["message"]["text"], LOADING_MESSAGE);
    assert_eq!(payload["loading"], true);
    assert_eq!(payload["trailing"], "");
    assert!(payload["windows"].as_array().unwrap().is_empty());
    assert!(payload["projects"].is_null());
    assert!(
        payload["machineHeading"].is_null(),
        "no heading over no rows"
    );
    assert!(payload["footer"].is_null(), "nothing to be stale yet");
}

/// A provider whose key nobody has read yet contributes no section — the
/// same silence as one that is genuinely unconfigured, and deliberately so:
/// materialising a section here would put a row of em dashes on screen for
/// a provider we cannot yet say exists.
#[test]
fn a_provider_contributes_nothing_until_a_pass_has_read_its_key() {
    let payload = view(&UsageState::new(), 0, NeonRates::default(), CADENCE, NOW);
    assert!(payload["providers"]
        .as_array()
        .expect("providers")
        .is_empty());
}

/// …and once a pass holds the key the section appears *loading*, not as the
/// row of em dashes under an error it used to be. `failed()` flipping the
/// provider configured is what made a first failure its debut.
#[test]
fn a_provider_section_appears_as_loading_before_its_first_read_settles() {
    let mut state = UsageState::new();
    state.neon_mut().begin();
    let payload = view(&state, 0, NeonRates::default(), CADENCE, NOW);
    assert!(
        section(&payload, "neon").is_some(),
        "the section is present"
    );
    assert_eq!(payload["loading"], true);
    assert!(state.neon.is_loading());
    // Before the first read there is no age to show: no warning, and no
    // `ago` anywhere in the section's freshness.
    assert!(payload["footer"].is_null());
    let text = payload["freshness"]["text"].as_str().unwrap_or_default();
    assert!(!text.contains("ago"), "no fabricated age: {text}");
}

/// A read that begins drops the credential store's refusal, so a recovered
/// keychain is not shown under its old error for one more read.
#[test]
fn beginning_a_read_clears_a_credential_store_reason() {
    let mut state = UsageState::new();
    state.neon_mut().begin();
    state
        .neon_mut()
        .unreadable("the keychain is locked".to_owned());
    assert!(!state.neon.is_loading());
    state.neon_mut().begin();
    assert!(state.neon.last_error.is_none());
    assert!(state.neon.is_loading());
}

/// A vendor failure that persists keeps its own reason while the next read
/// is in flight, rather than flipping to loading for each round trip.
#[test]
fn beginning_a_read_keeps_a_vendor_failures_reason() {
    let mut state = UsageState::new();
    state.neon_mut().begin();
    state
        .neon_mut()
        .failed("Neon API request failed".to_owned());
    state.neon_mut().begin();
    assert_eq!(
        state.neon.last_error.as_deref(),
        Some("Neon API request failed")
    );
    assert!(!state.neon.is_loading());
}

/// The log root could not even be located, so nothing was read. Distinct
/// from an empty week, which *is* a measurement.
#[test]
fn a_missing_log_root_says_no_usage_data_and_names_itself_in_the_footer() {
    let payload = ai_on(&fixture_state(Fixture::Empty, NOW, NOW));
    assert_eq!(payload["message"]["text"], NO_DATA_MESSAGE);
    // No `· last ok 0s ago`. There is no log root, so no walk has ever
    // succeeded, and the suffix used to be a reassurance about a reading
    // that never happened — restated on every pass, forever.
    // Named `Claude Code` (#846), the label of the tile's Claude Code row,
    // which the tile paints as `—` with `rollupsMessage` while local usage is
    // on (#913). The line is the `claude-today` row's, so it never reads as
    // the plan's.
    assert!(payload["machineHeading"].is_null());
    assert_eq!(
        payload["footer"]["text"],
        format!("⚠ Claude Code: {NO_LOG_ROOT_MESSAGE}")
    );
}

#[test]
fn a_measured_but_empty_week_says_so_rather_than_rendering_zero_rows() {
    let mut state = UsageState::new();
    state.apply_claude(Some(UsageSummary::default()), NOW, None);
    let payload = ai_on(&state);
    assert_eq!(payload["message"]["text"], EMPTY_MESSAGE);
    assert!(payload["windows"].as_array().unwrap().is_empty());
    // No `0 today` inferred from an empty week (#913): the figure and the
    // header are empty, and the row says why in `rollupsMessage`.
    assert_eq!(payload["claudeToday"], "");
    assert_eq!(payload["trailing"], "");
    assert_eq!(payload["claudeLogsOn"], true);
    assert_eq!(payload["rollupsMessage"]["text"], EMPTY_MESSAGE);
}

#[test]
fn content_renders_both_windows_and_at_most_four_projects() {
    let payload = ai(&measured());
    assert!(payload["message"].is_null());

    let windows = payload["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["label"], "LAST 5H");
    assert_eq!(windows[0]["value"], "820k");
    assert_eq!(windows[1]["label"], "LAST 7D");
    assert_eq!(windows[1]["value"], "4.3M");
    assert_eq!(windows[0]["valueColor"], color::hex(color::GREEN));

    assert_eq!(payload["projects"]["label"], "TOP PROJECTS (7D)");
    let rows = payload["projects"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "the fifth project is cut");
    assert_eq!(rows[0]["name"], "solador");
    assert_eq!(rows[0]["value"], "2.1M");
    assert_eq!(rows[0]["dotColor"], color::hex(color::GREEN_DIM));

    assert_eq!(payload["claudeToday"], "1.2M today");
    assert_eq!(payload["trailing"], "Claude Code \u{b7} 1.2M today");
}

/// The subscription publishes no ceiling, so the window rows carry no bar
/// at all — not a null one, which would read as a feature half-wired.
#[test]
fn window_rows_carry_no_progress_bar() {
    let payload = ai(&measured());
    for row in payload["windows"].as_array().unwrap() {
        assert!(row.get("bar").is_none(), "got {row}");
    }
}

#[test]
fn a_project_list_that_is_empty_renders_no_heading_at_all() {
    let mut summary = fixture_summary();
    summary.projects_last_7d.clear();
    let mut state = UsageState::new();
    state.apply_claude(Some(summary), NOW, None);
    assert!(ai(&state)["projects"].is_null());
}

// MARK: provider sections

/// An unconfigured provider contributes nothing — no heading, no em dash,
/// no divider.
#[test]
fn an_unconfigured_provider_renders_no_section() {
    let payload = view(
        &fixture_state(Fixture::Empty, NOW, NOW),
        QUOTA,
        NeonRates::default(),
        CADENCE,
        NOW,
    );
    assert!(payload["providers"].as_array().unwrap().is_empty());
}

#[test]
fn a_measured_provider_renders_its_figures_in_ink() {
    let payload = view(&measured(), QUOTA, RATES, CADENCE, NOW);
    let neon = section(&payload, "neon").expect("neon section");
    assert_eq!(neon["rows"][0]["label"], "NEON COMPUTE (MTD)");
    assert_eq!(neon["rows"][0]["value"], "12.4 CU-h");
    assert_eq!(neon["rows"][0]["valueColor"], color::hex(color::INK));
    assert_eq!(neon["rows"][1]["label"], "NEON STORAGE");
    assert_eq!(neon["rows"][1]["value"], "3.2 GiB");

    let sentry = section(&payload, "sentry").expect("sentry section");
    assert_eq!(sentry["rows"][0]["label"], "SENTRY ERRORS (30D)");
    assert_eq!(sentry["rows"][0]["value"], "9k");
}

/// The whole point of the enums in `crates/usage`: an API that answered but
/// measured nothing renders an em dash, never a 0.
#[test]
fn an_unmeasured_provider_renders_an_em_dash_and_says_why() {
    let payload = view(
        &fixture_state(Fixture::Unmeasured, NOW, NOW),
        QUOTA,
        NeonRates::default(),
        CADENCE,
        NOW,
    );

    let neon = section(&payload, "neon").expect("neon section");
    for row in neon["rows"].as_array().unwrap() {
        assert_eq!(row["value"], "—", "got {row}");
        assert_eq!(row["valueColor"], color::hex(color::MUTED));
    }
    // …in the header, naming the section it belongs to. Not under the rows,
    // where it would make the card taller than the panel beside it.
    assert!(neon["footer"].is_null(), "no section carries its own line");
    assert!(payload["footer"]["text"]
        .as_str()
        .expect("a header line")
        .contains(&format!(
            "⚠ Neon: {NEON_NO_CONSUMPTION_MESSAGE} · last ok 0s ago"
        )));

    let sentry = section(&payload, "sentry").expect("sentry section");
    assert_eq!(sentry["rows"][0]["value"], "—");
}

// MARK: Neon estimate + invoice rows

/// The estimate row appears only when rates are set AND usage is measured.
#[test]
fn the_estimate_row_needs_rates_and_a_measurement() {
    let payload = view(&measured(), QUOTA, RATES, CADENCE, NOW);
    let neon = section(&payload, "neon").expect("neon section");
    let rows = neon["rows"].as_array().unwrap();
    let est = rows
        .iter()
        .find(|r| r["label"] == "NEON EST. CHARGES (MTD)")
        .expect("estimate row");
    // Measured fixture: 12.4 CU-h × 0.106 + 3.25 GiB × 0.35 = 2.4519
    assert_eq!(est["value"], "≈ $2.45");

    let unpriced = view(&measured(), QUOTA, NeonRates::default(), CADENCE, NOW);
    let neon = section(&unpriced, "neon").expect("neon section");
    assert!(
        neon["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["label"] != "NEON EST. CHARGES (MTD)"),
        "no rates ⇒ the row is absent, not —"
    );
}

/// The invoice row: real dollars when known, — before the first read or
/// for an org with no invoices yet.
#[test]
fn the_invoice_row_shows_the_latest_total_or_a_dash() {
    let mut state = measured();
    state.neon_invoice_mut().succeeded(
        NeonInvoiceSummary::Latest {
            total: 15.91,
            currency: "USD".into(),
        },
        NOW,
        None,
    );
    let payload = view(&state, QUOTA, NeonRates::default(), CADENCE, NOW);
    let neon = section(&payload, "neon").expect("neon section");
    let row = neon["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["label"] == "NEON LAST INVOICE")
        .expect("invoice row");
    assert_eq!(row["value"], "$15.91");

    let mut fresh = measured();
    fresh
        .neon_invoice_mut()
        .succeeded(NeonInvoiceSummary::NoInvoices, NOW, None);
    let payload = view(&fresh, QUOTA, NeonRates::default(), CADENCE, NOW);
    let neon = section(&payload, "neon").expect("neon section");
    let row = neon["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["label"] == "NEON LAST INVOICE")
        .expect("invoice row");
    assert_eq!(row["value"], "—");
}

/// Consumption's error owns the warning; the invoice's shows only when
/// consumption is healthy. The rule is unchanged by the hoist — only where
/// the line it produces ends up (`payload["footer"]`, not the section's).
#[test]
fn the_consumption_error_outranks_the_invoice_error_in_the_footer() {
    let mut state = measured();
    state
        .neon_invoice_mut()
        .failed("invoices: Neon API request failed (HTTP 404)".to_owned());
    state
        .neon_mut()
        .failed("Neon API request failed (HTTP 500)".to_owned());
    let payload = view(&state, QUOTA, NeonRates::default(), CADENCE, NOW);
    let text = payload["footer"]["text"].as_str().unwrap();
    assert!(text.contains("HTTP 500"));
    assert!(
        !text.contains("404"),
        "the invoice's error text must be absent when consumption's error wins: {text}"
    );
    assert!(text.contains("Neon:"), "and it says whose failure it is");
}

/// When consumption is healthy but the invoice read failed, the invoice's
/// error is the only one available and must still reach the header line —
/// the `.or(invoice.last_error.as_deref())` fallback in `neon_section`.
#[test]
fn the_invoice_error_reaches_the_footer_when_consumption_is_healthy() {
    let mut state = measured();
    state
        .neon_invoice_mut()
        .failed("invoices: Neon API request failed (HTTP 404)".to_owned());
    let payload = view(&state, QUOTA, NeonRates::default(), CADENCE, NOW);
    assert!(payload["footer"]["text"]
        .as_str()
        .unwrap()
        .contains("invoices:"));
}

// MARK: the quota bar

#[test]
fn the_quota_bar_needs_both_a_quota_and_a_known_count() {
    // Quota set, count known -> a bar.
    let with_bar = view(&measured(), QUOTA, RATES, CADENCE, NOW);
    let bar = &section(&with_bar, "sentry").expect("sentry")["bar"];
    assert_eq!(bar["fraction"], 0.94);
    assert_eq!(bar["color"], color::hex(color::AMBER), "9400/10000 is 94%");

    // No quota -> no bar, however well measured the count is.
    let no_quota = view(&measured(), 0, RATES, CADENCE, NOW);
    assert!(section(&no_quota, "sentry").expect("sentry")["bar"].is_null());

    // Quota set, count unknown -> no bar. A bar at a defaulted 0 would
    // read "comfortably under quota" when the truth is "we don't know".
    let unknown = view(
        &fixture_state(Fixture::Unmeasured, NOW, NOW),
        QUOTA,
        NeonRates::default(),
        CADENCE,
        NOW,
    );
    assert!(section(&unknown, "sentry").expect("sentry")["bar"].is_null());
}

#[test]
fn the_quota_bar_reds_at_quota_and_pins_full_past_it() {
    let mut state = measured();
    state.sentry.succeeded(
        SentryUsageSummary::Measured {
            accepted_error_events: 25_000,
            outcome_group_count: std::num::NonZeroUsize::new(1).expect("non-zero"),
        },
        NOW,
        None,
    );
    let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
    let bar = &section(&payload, "sentry").expect("sentry")["bar"];
    assert_eq!(bar["fraction"], 1.0);
    assert_eq!(bar["color"], color::hex(color::RED));
}

/// A real zero is a measurement and does get a bar — an empty one.
#[test]
fn a_measured_zero_still_draws_its_bar() {
    let mut state = measured();
    state.sentry.succeeded(
        SentryUsageSummary::Measured {
            accepted_error_events: 0,
            outcome_group_count: std::num::NonZeroUsize::new(2).expect("non-zero"),
        },
        NOW,
        None,
    );
    let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
    let sentry = section(&payload, "sentry").expect("sentry");
    assert_eq!(sentry["rows"][0]["value"], "0");
    assert_eq!(sentry["bar"]["fraction"], 0.0);
}

// MARK: freshness

/// The two clocks, side by side. Ten minutes into an hourly cycle the
/// figures are still current and nothing is added; one second past the
/// cadence they are dated, in amber, while the footer stays silent —
/// the window neither field can express on its own.
#[test]
fn each_metered_section_dates_its_figures_once_a_whole_cycle_has_passed() {
    let live = view(&measured(), QUOTA, RATES, CADENCE, NOW + 600);
    assert!(
        live["freshness"].is_null(),
        "current figures paint as they always did"
    );

    let at = NOW + CADENCE + 1;
    let stale = view(&measured(), QUOTA, RATES, CADENCE, at);
    assert_eq!(
        stale["freshness"]["text"],
        "Neon: as of 1h ago · Sentry: as of 1h ago"
    );
    assert_eq!(stale["freshness"]["color"], color::hex(color::AMBER));
    // …and the *warning* has not fired: the window is 90m, the cadence an
    // hour. Folding the two into one field would have to pick which of
    // those two edges to keep.
    assert!(
        stale["footer"].is_null(),
        "the panel's warning stays clean: dated is not late"
    );
}

/// Neither line may live under the body. Both used to — the warning until
/// #351, the clock until #355 — and both appear only when something is
/// wrong, so each cost the card a line of height the moment it fired, which
/// `.panel-row` then spent on every other card in the row.
#[test]
fn a_section_carries_neither_line_of_its_own() {
    // Far enough past the 90m window that both lines are firing, so the
    // assertions below are about where they went rather than about a
    // fixture with nothing to say.
    let at = NOW + 23 * 3_600;
    let payload = view(&measured(), QUOTA, RATES, CADENCE, at);
    assert_eq!(
        payload["footer"]["text"],
        "⚠ Neon: stale · updated 23h ago ⚠ Sentry: stale · updated 23h ago"
    );
    assert_eq!(
        payload["freshness"]["text"],
        "Neon: as of 23h ago · Sentry: as of 23h ago"
    );
    for id in [NEON_ID, SENTRY_ID] {
        let provider = section(&payload, id).expect(id);
        assert!(provider["footer"].is_null(), "{id} warning");
        assert!(provider["freshness"].is_null(), "{id} clock");
    }
}

/// The failure this field exists to prevent: a section that has never once
/// answered publishing an age of zero, which would paint it as the freshest
/// thing on the card — and, in the header, a named blank reserving a line
/// for a measurement nobody took.
#[test]
fn a_section_that_has_never_read_publishes_no_age_rather_than_a_zero() {
    let mut state = UsageState::new();
    state.neon_mut().begin();
    let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
    assert!(
        section(&payload, NEON_ID).is_some(),
        "the section itself is rendered"
    );
    assert!(
        payload["freshness"].is_null(),
        "there is no figure to qualify"
    );
}

/// `freshness` is additive: a failed read still dates the figure it is
/// carrying forward, and the footer still names the failure. Two fields,
/// two strings, both in the header, and never joined.
#[test]
fn a_dated_figure_and_a_failure_are_reported_side_by_side() {
    let at = NOW + CADENCE + 1;
    let mut state = measured();
    state
        .neon
        .failed("Neon API request failed (HTTP 500)".to_owned());
    let payload = view(&state, QUOTA, RATES, CADENCE, at);
    let neon = section(&payload, "neon").expect("neon");
    assert_eq!(neon["rows"][0]["value"], "12.4 CU-h", "last good is kept");
    assert_eq!(
        payload["freshness"]["text"], "Neon: as of 1h ago · Sentry: as of 1h ago",
        "both sections are dated; only one of them failed"
    );
    assert_eq!(
        payload["footer"]["text"],
        "⚠ Neon: Neon API request failed (HTTP 500) · last ok 1h ago"
    );
    assert_ne!(payload["freshness"]["text"], payload["footer"]["text"]);
}

/// The age is classified against the operator's cadence, not a constant
/// here: an operator who polls every four hours must not be told a
/// two-hour-old reading is stale.
#[test]
fn a_longer_configured_cadence_keeps_a_reading_live_for_longer() {
    let two_hours = 2 * 3_600;
    let payload = view(&measured(), QUOTA, RATES, 4 * 3_600, NOW + two_hours);
    assert!(payload["freshness"].is_null(), "still live at four hours");
    let payload = view(&measured(), QUOTA, RATES, CADENCE, NOW + two_hours);
    assert_eq!(
        payload["freshness"]["text"],
        "Neon: as of 2h ago · Sentry: as of 2h ago"
    );
}

/// Two sections, two clocks, one line — and each names the block it dates.
/// Unattributed they are the byte-identical `as of 23h ago` twice over: a
/// header saying the same thing twice and identifying neither, which is the
/// failure that made the warnings' attribution load-bearing in #351.
#[test]
fn two_dated_sections_are_distinguishable_on_the_one_clock_line() {
    let at = NOW + 23 * 3_600;
    let payload = view(&measured(), QUOTA, RATES, CADENCE, at);
    let line = payload["freshness"]["text"].as_str().expect("a clock line");
    for id in [NEON_ID, SENTRY_ID] {
        assert!(
            line.contains(&format!("{}: ", section_name(id, NameOf::default()))),
            "{id} is named"
        );
        assert!(
            section(&payload, id).is_some(),
            "{id} is named after a section that exists"
        );
    }
    // Two questions, two strings — same header, never the same line.
    assert_ne!(payload["freshness"]["text"], payload["footer"]["text"]);
}

// MARK: footers

/// Each reading is still measured against **its own window**, the whole
/// reason the window is an argument: 10 minutes is stale for Claude (150s)
/// and perfectly fine for the hourly providers, so only the Claude Code
/// rollups warn.
#[test]
fn each_panel_measures_its_reading_on_its_own_window() {
    let later = NOW + 600;
    let payload = view(&measured(), QUOTA, RATES, CADENCE, later);
    assert!(payload["footer"].is_null(), "{}", payload["footer"]);
    for id in [NEON_ID, SENTRY_ID] {
        assert!(section(&payload, id).expect(id)["footer"].is_null(), "{id}");
    }
    assert_eq!(
        ai_usage_view(&measured(), LOGS_ONLY, later)["footer"]["text"],
        "⚠ Claude Code: stale · updated 10m ago"
    );
}

/// Two sections degrading at once. Hoisted unattributed these were the
/// byte-identical `⚠ stale · updated 23h ago` twice over — a header line
/// that said the same thing twice and identified neither. Each names itself
/// with the very id its section is keyed by, so the line points at a block a
/// reader can find.
#[test]
fn two_degraded_sections_are_distinguishable_on_the_one_line() {
    let at = NOW + 23 * 3_600;
    let payload = view(&measured(), QUOTA, RATES, CADENCE, at);
    assert_eq!(
        payload["footer"]["text"],
        "⚠ Neon: stale · updated 23h ago ⚠ Sentry: stale · updated 23h ago"
    );
    for id in [NEON_ID, SENTRY_ID] {
        assert!(
            section(&payload, id).is_some(),
            "{id} is named after a section that exists"
        );
    }
}

#[test]
fn a_provider_failure_keeps_the_last_good_figure_and_dates_it() {
    let mut state = measured();
    state
        .neon
        .failed("Neon API request failed (HTTP 500)".to_owned());
    let payload = view(&state, QUOTA, RATES, CADENCE, NOW + 300);
    let neon = section(&payload, "neon").expect("neon");
    assert_eq!(neon["rows"][0]["value"], "12.4 CU-h", "last good is kept");
    assert_eq!(
        payload["footer"]["text"],
        "⚠ Neon: Neon API request failed (HTTP 500) · last ok 5m ago"
    );
}

/// Clearing a credential must take the figures with it, or the next time
/// the key is saved the section reappears showing an hour-old number as if
/// it had just been read. That includes the invoice: a stale dollar figure
/// must not outlive the credential that read it, so the drop goes through
/// `neon_unconfigure()`, not a bare `state.neon.unconfigure()`.
#[test]
fn unconfiguring_a_provider_drops_its_retained_figure() {
    let mut state = measured();
    state.neon_unconfigure();
    let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
    assert!(section(&payload, "neon").is_none());

    state.neon.begin();
    let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
    let neon = section(&payload, "neon").expect("neon");
    assert_eq!(neon["rows"][0]["value"], "—");
    assert_eq!(
        neon["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["label"] == "NEON LAST INVOICE")
            .expect("invoice row")["value"],
        "—",
        "the invoice figure must not outlive the credential that read it"
    );
}

/// A keychain that will not answer is not a user without a Neon key.
/// Reading it as one deletes a live section, and its retained figure, for a
/// full hour with nothing on screen to say why.
#[test]
fn an_unreadable_credential_store_keeps_the_section_and_says_so() {
    let mut state = measured();
    state
        .neon_mut()
        .unreadable("couldn't read the credential store".to_owned());

    let payload = view(&state, QUOTA, RATES, CADENCE, NOW + 120);
    let neon = section(&payload, "neon").expect("the section stays");
    assert_eq!(neon["rows"][0]["value"], "12.4 CU-h", "last good is kept");
    assert_eq!(
        payload["footer"]["text"],
        "⚠ Neon: couldn't read the credential store · last ok 2m ago"
    );
}

/// …and must not conjure a section for a provider nobody configured.
#[test]
fn an_unreadable_credential_store_stays_silent_when_nothing_was_configured() {
    let mut state = fixture_state(Fixture::Empty, NOW, NOW);
    state
        .sentry_mut()
        .unreadable("couldn't read the credential store".to_owned());
    assert!(
        view(&state, QUOTA, NeonRates::default(), CADENCE, NOW)["providers"]
            .as_array()
            .expect("providers")
            .is_empty()
    );
}

// MARK: the fixtures

/// The showcase is `Measured` plus a Vercel reading (#685): the website's
/// Usage card is framed on the three providers.
#[test]
fn the_showcase_fixture_is_measured_plus_a_vercel_reading() {
    let measured = view(
        &fixture_state(Fixture::Measured, NOW, NOW),
        QUOTA,
        RATES,
        CADENCE,
        NOW,
    );
    let showcase = view(
        &fixture_state(Fixture::Showcase, NOW, NOW),
        QUOTA,
        RATES,
        CADENCE,
        NOW,
    );
    let ids: Vec<&str> = showcase["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["neon", "sentry", "vercel"]);
    for id in ["neon", "sentry"] {
        assert_eq!(section(&showcase, id), section(&measured, id), "{id}");
    }
    let rows = section(&showcase, "vercel").expect("vercel")["rows"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(rows[0]["label"], "VERCEL SPEND (MTD)");
    assert_eq!(rows[1]["label"], "VERCEL BEYOND PLAN");
    assert_eq!(rows.len(), 5, "two totals then three service rows");
    let labels: Vec<&str> = rows[2..]
        .iter()
        .map(|r| r["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["PRO", "FUNCTION INVOCATIONS", "FLUID ACTIVE CPU"]);
    for row in &rows {
        let value = row["value"].as_str().expect("a string value");
        assert!(value.starts_with('$'), "{row}");
    }
}

/// The Playwright suite renders these payloads, so a fixture that quietly
/// lost the case it claims to exercise would leave that suite green while
/// covering nothing. Asserted here, where a Rust test can see it.
#[test]
fn the_fixtures_cover_every_rendering_the_panel_has() {
    let state = fixture_state(Fixture::Measured, NOW, NOW);
    let rollups = ai(&state);
    assert!(rollups["message"].is_null(), "content, not a state line");
    assert_eq!(rollups["windows"].as_array().unwrap().len(), 2);
    assert!(!rollups["projects"]["rows"].as_array().unwrap().is_empty());
    let measured = view(&state, QUOTA, RATES, CADENCE, NOW);
    assert!(measured["message"].is_null(), "content, not a state line");
    assert_eq!(measured["providers"].as_array().unwrap().len(), 2);
    assert!(
        !section(&measured, "sentry").expect("sentry")["bar"].is_null(),
        "the quota bar is only exercised by this fixture"
    );
    let neon_rows = section(&measured, "neon").expect("neon")["rows"]
        .as_array()
        .unwrap()
        .clone();
    assert!(
        neon_rows
            .iter()
            .any(|r| r["label"] == "NEON EST. CHARGES (MTD)"),
        "priced rates must produce an estimate row in the fixture"
    );
    assert_eq!(
        neon_rows
            .iter()
            .find(|r| r["label"] == "NEON LAST INVOICE")
            .expect("invoice row")["value"],
        "$15.91"
    );

    let unmeasured = view(
        &fixture_state(Fixture::Unmeasured, NOW, NOW),
        QUOTA,
        NeonRates::default(),
        CADENCE,
        NOW,
    );
    assert_eq!(unmeasured["providers"].as_array().unwrap().len(), 2);
    assert!(
        section(&unmeasured, "sentry").expect("sentry")["bar"].is_null(),
        "a quota with no count must suppress the bar"
    );
    let unmeasured_line = unmeasured["footer"]["text"]
        .as_str()
        .expect("both blank sections explain themselves");
    for id in [NEON_ID, SENTRY_ID] {
        let s = section(&unmeasured, id).expect(id);
        assert!(
            s["footer"].is_null(),
            "{id} must not carry a line of its own"
        );
        assert!(
            unmeasured_line.contains(&format!("⚠ {}: ", section_name(id, NameOf::default()))),
            "{id} explains why it is blank, and says it is {id}: {unmeasured_line}"
        );
        assert_eq!(s["rows"][0]["value"], "—");
    }
    assert!(
        section(&unmeasured, "neon").expect("neon")["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["label"] != "NEON EST. CHARGES (MTD)"),
        "unpriced/unmeasured fixture must not show an estimate row"
    );

    let state = fixture_state(Fixture::Empty, NOW, NOW);
    let empty = ai_on(&state);
    assert_eq!(empty["message"]["text"], NO_DATA_MESSAGE);
    assert_eq!(empty["trailing"], "");
    let empty = view(&state, QUOTA, NeonRates::default(), CADENCE, NOW);
    assert!(empty["providers"].as_array().unwrap().is_empty());
    assert_eq!(empty["loading"], false, "a pass has read every key");
}
// ---- GitHub Copilot ----

const COPILOT_ON: PlanInputs = PlanInputs {
    copilot_org: true,
    ..PERSONAL_ON
};

/// A personal part that is off says nothing at all, not even that it is
/// waiting: before the first pass its reading is undecided, and that is
/// only the ticked parts' to wait on.
#[test]
fn a_personal_part_that_is_off_is_not_waiting_before_the_first_pass() {
    let state = UsageState::new();
    let seat_only = PlanInputs {
        copilot_personal: CopilotPersonalReads {
            seat: true,
            billing: false,
        },
        ..PlanInputs::OFF
    };
    let payload = ai_usage_view(&state, seat_only, NOW);
    assert_eq!(line(&payload, COPILOT_PLAN_ID)["loading"], true);
    let billing = line(&payload, COPILOT_PERSONAL_ID);
    assert_eq!(billing["loading"], false);
    assert_eq!(billing["undecided"], false);
    assert!(billing["warning"].is_null());
    let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
    for id in [COPILOT_PLAN_ID, COPILOT_PERSONAL_ID] {
        assert_eq!(line(&payload, id)["loading"], false, "{id}");
    }
}

/// Unticking one personal part drops only its reading and its answer in
/// flight: the other part's answer is still its own, because the token it
/// was read with has not gone. The dropped reading is left undecided, not
/// absent: ticked again before a pass, it is waiting, never "not set up".
#[test]
fn keeping_one_personal_part_drops_only_the_other_and_its_answer_in_flight() {
    let mut state = both_readings();
    let generation = state.copilot_personal_begin_now(CopilotPersonalReads::BOTH);
    state.copilot_personal_keep_only(CopilotPersonalReads {
        seat: true,
        billing: false,
    });
    assert_eq!(state.copilot_personal, CopilotState::default());
    assert!(state.copilot_plan.read.summary.is_some());
    assert!(!state.copilot_billing_is_current(generation));
    assert!(state.copilot_seat_is_current(generation));
    // The seat unticked in turn: now its answer goes too, and the billing
    // half's generation does not move a second time.
    let generation = state.copilot_personal_begin_now(CopilotPersonalReads::BOTH);
    state.copilot_personal_keep_only(CopilotPersonalReads {
        seat: false,
        billing: true,
    });
    assert!(state.copilot_billing_is_current(generation));
    assert!(!state.copilot_seat_is_current(generation));
    // Billed to you ticked again before a pass: waiting, and the seat's
    // figure is still there.
    let mut state = both_readings();
    state.copilot_personal_keep_only(CopilotPersonalReads {
        seat: true,
        billing: false,
    });
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert!(copilot_row(&payload, COPILOT_PERSONAL_ID).is_none());
    assert_eq!(line(&payload, COPILOT_PERSONAL_ID)["loading"], true);
    assert!(plan_row_of(&payload).unwrap()["metrics"][0].is_object());
}

/// A pass takes its generation before it reads the flags. Billed to you
/// unticked at Finish in between (the pass still read it as on): the pass
/// does not begin it, and its answer would be dropped; the seat begins.
#[test]
fn a_part_unticked_after_the_pass_took_its_generation_is_not_begun() {
    let mut state = UsageState::new();
    let generation = state.copilot_personal_generation();
    state.copilot_personal_keep_only(CopilotPersonalReads {
        seat: true,
        billing: false,
    });
    state.copilot_personal_begin(CopilotPersonalReads::BOTH, generation);
    assert!(!state.copilot_personal.read.is_loading());
    assert!(!state.copilot_billing_is_current(generation));
    assert!(state.copilot_plan.read.is_loading());
    assert!(state.copilot_seat_is_current(generation));
}

/// Unticking the seat alone hides its meter and its warning on the same
/// frame, before any pass has dropped the figure, and keeps Billed to you.
#[test]
fn unticking_the_seat_hides_its_meter_at_once_and_keeps_the_half() {
    let state = both_readings();
    let billed_only = PlanInputs {
        copilot_personal: CopilotPersonalReads {
            seat: false,
            billing: true,
        },
        ..PlanInputs::OFF
    };
    let payload = ai_usage_view(&state, billed_only, NOW);
    let card = plan_row_of(&payload).unwrap();
    assert_eq!(card["label"], "Copilot");
    assert!(card["metrics"].as_array().unwrap().is_empty());
    assert!(copilot_row(&payload, COPILOT_PERSONAL_ID).is_some());
    let seat = line(&payload, COPILOT_PLAN_ID);
    assert_eq!(seat["on"], false);
    assert_eq!(seat["loading"], false);
    assert!(seat["warning"].is_null());
}

/// Both of Personal's parts ticked, the seat and Billed to you, as a store
/// from before they were split reads: what every reading below assumes
/// unless it is about a part being off.
const PERSONAL_ON: PlanInputs = PlanInputs {
    copilot_personal: CopilotPersonalReads::BOTH,
    ..PlanInputs::OFF
};

fn copilot_usage(used: Option<f64>, billed: Option<f64>) -> CopilotUsage {
    CopilotUsage {
        credits: ::copilotusage::Usage {
            used,
            included: Some(30.0),
            billed_usd: billed,
            products: vec![::copilotusage::ProductUse {
                product: Some("Product-one".into()),
                quantity: used,
                models: vec![
                    ::copilotusage::ModelUse {
                        model: "model-alpha".into(),
                        quantity: 70.0,
                    },
                    ::copilotusage::ModelUse {
                        model: "model-beta".into(),
                        quantity: 30.0,
                    },
                ],
            }],
        },
        premium: None,
    }
}

/// A billing half, which rides the one Copilot card's `halves`.
fn copilot_row<'a>(payload: &'a Value, id: &str) -> Option<&'a Value> {
    payload["plans"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == COPILOT_PLAN_ID)?["halves"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
}

/// Copilot's sources keep their own ids in the lines, after API spend, and
/// a half that is not set up is no entry at all. The halves ride the one
/// card after Codex, and no `copilot` list is left beside it.
#[test]
fn copilot_halves_ride_the_one_card_with_their_own_line_ids() {
    let payload = ai_usage_view(&measured(), FIXTURE_PLANS, NOW);
    let ids: Vec<&str> = payload["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "claude-plan",
            "codex-plan",
            "copilot-plan",
            "antigravity-plan",
            "anthropic-api",
            "openai-api",
            "copilot-org",
            "copilot-personal",
            "claude-today"
        ]
    );
    assert!(payload.get("copilot").is_none(), "the halves left the list");
    let plan_ids: Vec<&str> = payload["plans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        plan_ids,
        [
            "claude-plan",
            "codex-plan",
            "copilot-plan",
            "antigravity-plan"
        ]
    );
    let org = copilot_row(&payload, COPILOT_ORG_ID).expect("org row");
    assert_eq!(org["label"], "Additional usage");
    assert_eq!(org["owner"], "example-org");
    assert_eq!(org["value"], "$9.90");
    assert_eq!(
        org["note"],
        "1100 credits used \u{b7} 110 included \u{b7} 40 premium requests"
    );
    // Products, each with its models beneath; the half has no flat list.
    assert!(org.get("models").is_none());
    let products = org["products"].as_array().unwrap();
    assert_eq!(products.len(), 2);
    assert_eq!(products[0]["name"], "Copilot");
    assert_eq!(products[0]["value"], "900");
    assert_eq!(products[0]["models"][0]["name"], "model-alpha");
    assert_eq!(products[0]["models"][0]["value"], "600");
    assert_eq!(products[0]["models"][1]["name"], "model-beta");
    assert_eq!(products[1]["name"], "Code Quality");
    assert_eq!(products[1]["value"], "200");
    assert_eq!(products[1]["models"].as_array().unwrap().len(), 1);
    assert_eq!(products[1]["models"][0]["name"], "model-gamma");
    let personal = copilot_row(&payload, COPILOT_PERSONAL_ID).expect("personal row");
    assert_eq!(personal["label"], "Additional usage");
    assert_eq!(personal["owner"], "billed to example-user");
    assert!(personal.get("models").is_none());
    assert!(
        !personal["note"].as_str().unwrap().contains("premium"),
        "no premium line when that report had none"
    );
    // Nothing here is a meter: the API reports no pool.
    assert!(org.get("bar").is_none() && org.get("metrics").is_none());
}

#[test]
fn an_unmeasured_copilot_figure_is_a_dash_and_the_note_names_only_what_was_measured() {
    let mut state = nothing_added();
    state.copilot_personal.login = "example-user".into();
    state
        .copilot_personal
        .read
        .succeeded(copilot_usage(None, None), NOW, None);
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    let row = copilot_row(&payload, COPILOT_PERSONAL_ID).expect("row");
    assert_eq!(row["value"], "\u{2014}");
    assert_eq!(row["note"], "30 included");
    // Not even an included figure: no note at all, never a zero.
    let mut none = copilot_usage(None, None);
    none.credits.included = None;
    state.copilot_personal.read.succeeded(none, NOW, None);
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert!(copilot_row(&payload, COPILOT_PERSONAL_ID).expect("row")["note"].is_null());
}

/// A half that is set up but has no reading yet, or whose first read
/// failed, is a line in `halves` that reads `—` with no owner-less figure:
/// no note, no products, never `$0.00`.
#[test]
fn a_half_still_loading_or_failed_on_its_first_read_reads_a_dash() {
    let mut state = nothing_added();
    state.copilot_personal.login = "example-user".into();
    state.copilot_personal.read.begin();
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    let half = copilot_row(&payload, COPILOT_PERSONAL_ID).expect("half");
    assert_eq!(half["value"], "\u{2014}");
    assert!(half["note"].is_null());
    assert!(half["products"].as_array().unwrap().is_empty());
    assert_eq!(half["owner"], "billed to example-user");
    assert_eq!(payload["loading"], true);

    let mut state = nothing_added();
    state.copilot_personal.login = "example-user".into();
    state
        .copilot_personal
        .read
        .failed("GitHub is failing".into());
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    let half = copilot_row(&payload, COPILOT_PERSONAL_ID).expect("half");
    assert_eq!(half["value"], "\u{2014}");
    assert!(half["note"].is_null());
    assert!(half["products"].as_array().unwrap().is_empty());
}

#[test]
fn the_org_row_says_actions_billing_is_not_set_up_and_reads_a_dash() {
    let mut state = nothing_added();
    state.copilot_org_mut().note_enabled();
    state.copilot_org_mut().note_login("example-org");
    state
        .copilot_org_mut()
        .needs("Actions billing isn't set up");
    let payload = ai_usage_view(&state, COPILOT_ON, NOW);
    let row = copilot_row(&payload, COPILOT_ORG_ID).expect("row");
    assert_eq!(row["value"], "\u{2014}");
    assert_eq!(
        payload["footer"]["text"],
        "\u{26a0} Additional usage \u{b7} example-org: Actions billing isn't set up"
    );
    assert_eq!(payload["message"], Value::Null);
}

/// Unticking the organization part removes its half from the card, and its
/// warning, on the same frame, before any pass has dropped the figure.
#[test]
fn unticking_org_hides_its_row_and_its_warning_at_once() {
    let mut state = nothing_added();
    state
        .copilot_org_mut()
        .read
        .failed("GitHub is rate-limiting".into());
    let on = ai_usage_view(&state, COPILOT_ON, NOW);
    assert!(copilot_row(&on, COPILOT_ORG_ID).is_some());
    assert!(on["footer"]["text"]
        .as_str()
        .unwrap()
        .contains("Additional usage"));
    let off = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert!(copilot_row(&off, COPILOT_ORG_ID).is_none());
    assert!(off["footer"].is_null());
    let line = off["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == COPILOT_ORG_ID)
        .unwrap();
    assert_eq!(line["on"], false);
    assert_eq!(line["loading"], false);
}

#[test]
fn a_changed_login_drops_the_previous_figures_and_the_same_login_keeps_them() {
    let mut half = CopilotState::default();
    half.note_login("org-one");
    half.read
        .succeeded(copilot_usage(Some(100.0), Some(1.0)), NOW, None);
    half.note_login("org-one");
    assert!(
        half.read.summary.is_some(),
        "the same login keeps its figure"
    );
    half.note_login("org-two");
    assert!(half.read.summary.is_none());
    assert!(half.read.last_updated.is_none());
    assert_eq!(half.login, "org-two");
}

#[test]
fn a_failed_credit_read_keeps_the_last_figure_and_a_failed_premium_read_keeps_the_credits() {
    use copilotusage::{CopilotRead, CopilotUsageError, ErrorKind, Level};
    let mut half = CopilotState::default();
    let usage = copilot_usage(Some(100.0), Some(1.0));
    half.record(
        CopilotRead {
            period: (2026, 11),
            ai_credit: Ok(usage.credits.clone()),
            premium_request: Ok(None),
        },
        NOW,
    );
    assert_eq!(half.read.summary, Some(usage.clone()));
    half.record(
        CopilotRead {
            period: (2026, 11),
            ai_credit: Err(CopilotUsageError::new(Level::User, ErrorKind::Forbidden)),
            premium_request: Ok(None),
        },
        NOW + 1,
    );
    assert_eq!(half.read.summary, Some(usage.clone()), "retained");
    assert!(half
        .read
        .last_error
        .as_deref()
        .unwrap()
        .contains("Plan: read"));
    half.record(
        CopilotRead {
            period: (2026, 11),
            ai_credit: Ok(usage.credits.clone()),
            premium_request: Err(CopilotUsageError::new(Level::User, ErrorKind::RateLimited)),
        },
        NOW + 2,
    );
    assert_eq!(half.read.summary, Some(usage));
    assert!(half
        .read
        .last_error
        .as_deref()
        .unwrap()
        .starts_with("premium requests: "));
}

/// The personal token the store would not read has no section, so it warns,
/// named by `section_name`, and is not the tile's message.
#[test]
fn an_unreadable_copilot_token_warns_once_and_is_not_the_setup_sentence() {
    let mut state = nothing_added();
    state.copilot_personal = CopilotState::default();
    state
        .copilot_personal
        .read
        .unreadable("keychain locked".to_owned());
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert!(payload["message"].is_null());
    assert_eq!(
        payload["footer"]["text"],
        "\u{26a0} Additional usage \u{b7} billed to you: keychain locked"
    );
    assert!(copilot_row(&payload, COPILOT_PERSONAL_ID).is_none());
}

/// With one personal part on, its own reading is the one that holds the
/// token: an unreadable token there is not "nothing added", whichever part
/// it is, and the reading of the part that is off is no evidence at all.
#[test]
fn an_unreadable_token_under_one_personal_part_is_not_the_setup_sentence() {
    for (reads, id) in [
        (
            CopilotPersonalReads {
                seat: true,
                billing: false,
            },
            COPILOT_PLAN_ID,
        ),
        (
            CopilotPersonalReads {
                seat: false,
                billing: true,
            },
            COPILOT_PERSONAL_ID,
        ),
    ] {
        let mut state = nothing_added();
        if reads.seat {
            state.copilot_plan = CopilotPlanState::default();
            state
                .copilot_plan
                .read
                .unreadable("keychain locked".to_owned());
        } else {
            state.copilot_personal = CopilotState::default();
            state
                .copilot_personal
                .read
                .unreadable("keychain locked".to_owned());
        }
        let inputs = PlanInputs {
            copilot_personal: reads,
            ..PlanInputs::OFF
        };
        let payload = ai_usage_view(&state, inputs, NOW);
        assert!(payload["message"].is_null(), "{id}: {payload}");
        assert_eq!(
            payload["footer"]["text"],
            format!(
                "\u{26a0} {}: keychain locked",
                section_name(id, NameOf::default())
            ),
            "{id}"
        );
    }
}

#[test]
fn the_setup_sentence_names_github_copilot_and_waits_on_its_token() {
    assert!(crate::settings::none_added_message().contains("GitHub Copilot"));
    let mut state = nothing_added();
    state.copilot_personal = CopilotState::default();
    // Its token is not read yet: the tile waits, it does not say "none".
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);
    // The organization flag counts as a part that is on.
    let payload = ai_usage_view(&nothing_added(), COPILOT_ON, NOW);
    assert_ne!(
        payload["message"]["text"],
        crate::settings::none_added_message()
    );
}

/// A ticked organization half that no pass has reached (just ticked, or its
/// figure just dropped) is waiting, not off; unticked, it is neither.
#[test]
fn a_ticked_org_half_not_yet_read_is_loading_not_off() {
    let mut state = nothing_added();
    state.copilot_org_mut().unconfigure();
    let line = |payload: &Value| {
        payload["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == COPILOT_ORG_ID)
            .unwrap()
            .clone()
    };
    let ticked = ai_usage_view(&state, COPILOT_ON, NOW);
    let org = line(&ticked);
    assert_eq!(org["on"], false);
    assert_eq!(org["loading"], true);
    assert_eq!(org["undecided"], true);
    assert_eq!(ticked["loading"], true);
    assert!(copilot_row(&ticked, COPILOT_ORG_ID).is_none());

    let unticked = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert_eq!(line(&unticked)["loading"], false);
    assert_eq!(line(&unticked)["undecided"], false);
    // The personal half, absent, is simply not set up.
    let personal = ticked["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == COPILOT_PERSONAL_ID)
        .unwrap();
    assert_eq!(personal["loading"], false);
}

/// Copilot is the stale clock's too: its freshness is dated against the
/// metered cadence, named by `section_name`.
#[test]
fn a_stale_copilot_reading_dates_itself_under_its_own_id() {
    let mut state = nothing_added();
    state.copilot_personal.login = "example-user".into();
    state.copilot_personal.read.succeeded(
        copilot_usage(Some(100.0), Some(1.0)),
        NOW - 7 * 3_600,
        None,
    );
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert!(payload["footer"]["text"]
        .as_str()
        .unwrap()
        .starts_with("\u{26a0} Additional usage \u{b7} billed to example-user: "));
    assert!(payload["freshness"]["text"]
        .as_str()
        .unwrap()
        .contains("Additional usage \u{b7} billed to example-user"));
}

// ---- the Copilot plan row (the owner's own limit) ----

use copilotusage::{Allowance, Credits, Seat, SeatError, SeatErrorKind};

fn credits(c: f64) -> Credits {
    Credits::from_f64(c).expect("credits")
}

/// An invented seat: 1,234.56 of 3,900 credits, resetting in 9 days.
fn seat(used: f64, allowance: Allowance) -> Seat {
    Seat {
        plan: Some("business".into()),
        used: credits(used),
        allowance,
        resets_at: Some(i64::try_from(NOW).unwrap() + 9 * 86_400),
        reset_unreadable: false,
    }
}

fn capped() -> Allowance {
    Allowance::Capped(credits(3_900.0))
}

fn plan_row_of(payload: &Value) -> Option<&Value> {
    payload["plans"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == COPILOT_PLAN_ID)
}

fn line<'a>(payload: &'a Value, id: &str) -> &'a Value {
    payload["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == id)
        .unwrap()
}

/// A state with Personal set up and both of its readings answering.
fn both_readings() -> UsageState {
    let mut state = nothing_added();
    state.copilot_personal.login = "example-user".into();
    state
        .copilot_personal
        .read
        .succeeded(copilot_usage(Some(100.0), Some(1.0)), NOW, None);
    state.copilot_plan.login = "example-user".into();
    state
        .copilot_plan
        .read
        .succeeded(seat(1_234.56, capped()), NOW, None);
    state
}

#[test]
fn the_copilot_plan_row_is_a_plan_with_one_spend_cap_meter() {
    let payload = ai_usage_view(&both_readings(), PERSONAL_ON, NOW);
    let row = plan_row_of(&payload).expect("a plan row");
    assert_eq!(row["label"], "Copilot \u{b7} Business");
    let metrics = row["metrics"].as_array().unwrap();
    assert_eq!(metrics.len(), 1);
    assert_eq!(metrics[0]["label"], "Budget");
    // Fractional credits are exact dollars: $12.3456, shown to the cent.
    assert_eq!(metrics[0]["value"], "$12.35 / $39.00 \u{b7} 32%");
    assert_eq!(metrics[0]["note"], "resets in 9d 0h");
    assert_eq!(metrics[0]["color"], color::hex(color::GREEN));
    // Last of the plans, after Claude and Codex.
    let state_with_all = {
        let mut s = both_readings();
        s.plan_mut(Provider::Claude)
            .state
            .succeeded(subscription::PlanUsage::default(), NOW, None);
        s
    };
    let payload = ai_usage_view(
        &state_with_all,
        PlanInputs {
            claude: true,
            ..PERSONAL_ON
        },
        NOW,
    );
    let ids: Vec<&str> = payload["plans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["claude-plan", "copilot-plan"]);
}

/// A reset GitHub sent and the app could not read keeps the figure and says
/// so, rather than claiming none was sent.
#[test]
fn an_unreadable_seat_reset_is_said_on_the_row_through_the_section() {
    let mut state = both_readings();
    let unreadable = Seat {
        resets_at: None,
        reset_unreadable: true,
        ..seat(1_234.56, capped())
    };
    state.copilot_plan.read.succeeded(unreadable, NOW, None);
    let section = crate::plan_usage::copilot_seat_section(state.copilot_plan_mut(), NOW);
    let metric = &section["metrics"][0];
    assert_eq!(metric["value"], "$12.35 / $39.00 \u{b7} 32%");
    assert_eq!(metric["note"], "reset date unreadable");
    // None sent at all is a different note.
    let none_sent = Seat {
        resets_at: None,
        reset_unreadable: false,
        ..seat(1_234.56, capped())
    };
    state.copilot_plan.read.succeeded(none_sent, NOW, None);
    let section = crate::plan_usage::copilot_seat_section(state.copilot_plan_mut(), NOW);
    assert_eq!(section["metrics"][0]["note"], "no reset date reported");
}

/// Spend above a zero cap: the card's headline and meter read the amounts,
/// red, with no share.
#[test]
fn a_copilot_seat_over_a_zero_cap_reads_its_amounts_in_red() {
    let mut state = both_readings();
    let zero = Seat {
        used: credits(500.0),
        ..seat(0.0, Allowance::Capped(credits(0.0)))
    };
    state.copilot_plan.read.succeeded(zero, NOW, None);
    let section = crate::plan_usage::copilot_seat_section(state.copilot_plan_mut(), NOW);
    assert_eq!(section["value"], "$5.00 / $0.00");
    assert_eq!(section["valueColor"], color::hex(color::RED));
    assert_eq!(section["metrics"][0]["value"], "$5.00 / $0.00");
    assert_eq!(section["metrics"][0]["color"], color::hex(color::RED));
}

/// One Copilot card whatever parts are set up: the seat's meter then the
/// halves when both are, a header with no figure of its own when only a
/// billing half is (nothing asked of the seat, so nothing said about it),
/// and no card at all when no part is. Billing leaves the API spend list.
#[test]
fn one_copilot_card_carries_the_seat_meter_and_the_halves_that_are_set_up() {
    // Both: `Copilot · Business`, the Budget meter, then the one half.
    let payload = ai_usage_view(&both_readings(), PERSONAL_ON, NOW);
    let card = plan_row_of(&payload).expect("the card");
    assert_eq!(card["label"], "Copilot \u{b7} Business");
    assert_eq!(card["metrics"][0]["label"], "Budget");
    let halves = card["halves"].as_array().unwrap();
    assert_eq!(halves.len(), 1);
    assert_eq!(halves[0]["id"], COPILOT_PERSONAL_ID);
    assert_eq!(halves[0]["label"], "Additional usage");
    assert_eq!(halves[0]["value"], "$1.00");
    assert!(
        card.get("aliases").is_none(),
        "one id is the only mechanism"
    );
    assert!(payload["apis"].as_array().unwrap().is_empty());

    // Only the organization half: a header, no meter, no value of its own.
    let mut state = nothing_added();
    state.copilot_org.login = "example-org".into();
    state
        .copilot_org
        .read
        .succeeded(copilot_usage(Some(100.0), Some(1.0)), NOW, None);
    let payload = ai_usage_view(&state, COPILOT_ON, NOW);
    let card = plan_row_of(&payload).expect("the card");
    assert_eq!(card["label"], "Copilot");
    assert_eq!(card["value"], "");
    assert!(card["metrics"].as_array().unwrap().is_empty());
    assert_eq!(card["halves"][0]["id"], COPILOT_ORG_ID);
    assert_eq!(card["halves"][0]["owner"], "example-org");
    assert!(!line(&payload, COPILOT_PLAN_ID)["on"].as_bool().unwrap());

    // Only the seat: the meter and no halves.
    let mut state = nothing_added();
    state.copilot_plan.login = "example-user".into();
    state
        .copilot_plan
        .read
        .succeeded(seat(1_234.56, capped()), NOW, None);
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    let card = plan_row_of(&payload).expect("the card");
    assert_eq!(card["metrics"].as_array().unwrap().len(), 1);
    assert!(card["halves"].as_array().unwrap().is_empty());

    // Nothing set up: no card.
    let payload = ai_usage_view(&nothing_added(), PERSONAL_ON, NOW);
    assert!(plan_row_of(&payload).is_none());
}

#[test]
fn amber_and_red_follow_the_other_plan_meters_thresholds() {
    for (used, shade) in [
        (1_000.0, color::GREEN),
        (2_800.0, color::AMBER),
        (3_900.0, color::RED),
    ] {
        let mut state = both_readings();
        state
            .copilot_plan
            .read
            .succeeded(seat(used, capped()), NOW, None);
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        let row = plan_row_of(&payload).expect("row");
        assert_eq!(row["color"], color::hex(shade), "{used}");
    }
    let mut state = both_readings();
    state
        .copilot_plan
        .read
        .succeeded(seat(3_900.0, capped()), NOW, None);
    let row = ai_usage_view(&state, PERSONAL_ON, NOW);
    let row = plan_row_of(&row).expect("row");
    assert_eq!(row["metrics"][0]["value"], "$39.00 / $39.00 \u{b7} 100%");
    assert_eq!(row["value"], "100% of budget");
}

#[test]
fn an_unlimited_seat_says_spent_with_no_fill_and_is_not_red() {
    let mut state = both_readings();
    state
        .copilot_plan
        .read
        .succeeded(seat(5_000.0, Allowance::Unlimited), NOW, None);
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    let row = plan_row_of(&payload).expect("row");
    let meter = &row["metrics"][0];
    assert_eq!(meter["value"], "$50.00 spent");
    assert!(meter["fraction"].is_null(), "no fill");
    assert_ne!(row["color"], color::hex(color::RED));
    assert_ne!(meter["color"], color::hex(color::RED));
}

#[test]
fn a_seat_with_no_stated_reset_says_so_and_one_that_passed_is_muted() {
    let mut state = both_readings();
    let mut no_reset = seat(1_234.56, capped());
    no_reset.resets_at = None;
    state.copilot_plan.read.succeeded(no_reset, NOW, None);
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert_eq!(
        plan_row_of(&payload).unwrap()["metrics"][0]["note"],
        "no reset date reported"
    );
    let mut gone = seat(3_900.0, capped());
    gone.resets_at = Some(i64::try_from(NOW).unwrap() - 60);
    state.copilot_plan.read.succeeded(gone, NOW, None);
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    let meter = &plan_row_of(&payload).unwrap()["metrics"][0];
    assert_eq!(meter["note"], "reset since read");
    assert_ne!(
        meter["color"],
        color::hex(color::RED),
        "an old 100% is not red"
    );
}

/// The personal half says whose bill it is, so an employer seat's `$0.00`
/// beside the seat's meter cannot read as "used nothing". Its id is
/// unchanged, and it sits in the same card as the seat.
#[test]
fn the_personal_half_says_it_is_billed_to_the_account() {
    let payload = ai_usage_view(&both_readings(), PERSONAL_ON, NOW);
    let billed = copilot_row(&payload, COPILOT_PERSONAL_ID).expect("billing half");
    assert_eq!(billed["label"], "Additional usage");
    assert_eq!(billed["owner"], "billed to example-user");
    assert!(plan_row_of(&payload).is_some());
    // The half is GitHub's term, the card is `Copilot`: never the other's label.
    assert_ne!(billed["label"], plan_row_of(&payload).unwrap()["label"]);
}

/// Both halves say GitHub's `Additional usage`, and whose bill it is as a
/// line of its own, with and without a login: the dollars never share a
/// line with a name a tile's width could cut off. No login, no owner line
/// for the organization (it names no one), and `billed to you` for the
/// person.
#[test]
fn the_halves_say_additional_usage_and_whose_bill_it_is_with_or_without_a_login() {
    let mut state = nothing_added();
    state
        .copilot_org
        .read
        .succeeded(copilot_usage(Some(100.0), Some(1.0)), NOW, None);
    state
        .copilot_personal
        .read
        .succeeded(copilot_usage(Some(100.0), Some(1.0)), NOW, None);
    let payload = ai_usage_view(&state, COPILOT_ON, NOW);
    let org = copilot_row(&payload, COPILOT_ORG_ID).unwrap();
    assert_eq!(org["label"], "Additional usage");
    assert!(org["owner"].is_null(), "no login known, none invented");
    let personal = copilot_row(&payload, COPILOT_PERSONAL_ID).unwrap();
    assert_eq!(personal["label"], "Additional usage");
    assert_eq!(personal["owner"], "billed to you");
    state.copilot_org.login = "example-org".into();
    state.copilot_personal.login = "example-user".into();
    let payload = ai_usage_view(&state, COPILOT_ON, NOW);
    let org = copilot_row(&payload, COPILOT_ORG_ID).unwrap();
    assert_eq!(org["label"], "Additional usage");
    assert_eq!(org["owner"], "example-org");
    let personal = copilot_row(&payload, COPILOT_PERSONAL_ID).unwrap();
    assert_eq!(personal["label"], "Additional usage");
    assert_eq!(personal["owner"], "billed to example-user");
}

/// An unnamed product reads `Product not named`, an unmeasured one `—`, and
/// a report with no products paints none (and still a measured zero).
#[test]
fn product_lines_say_when_a_product_is_unnamed_or_unmeasured() {
    let mut state = nothing_added();
    let mut usage = copilot_usage(Some(100.0), Some(1.0));
    usage.credits.products = vec![
        ::copilotusage::ProductUse {
            product: Some("Code Quality".into()),
            quantity: None,
            models: vec![],
        },
        ::copilotusage::ProductUse {
            product: None,
            quantity: Some(40.0),
            models: vec![],
        },
    ];
    state.copilot_personal.read.succeeded(usage, NOW, None);
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    let row = copilot_row(&payload, COPILOT_PERSONAL_ID).unwrap();
    assert_eq!(row["products"][0]["name"], "Code Quality");
    assert_eq!(row["products"][0]["value"], "\u{2014}");
    assert_eq!(row["products"][1]["name"], "Product not named");
    assert_eq!(row["products"][1]["value"], "40");
    assert!(row["products"][1]["models"].as_array().unwrap().is_empty());

    // An empty report as the reader folds it, not a hand-built zero: its
    // sums must be positive zeros, or the row reads `$-0.00`.
    let empty = CopilotUsage {
        credits: ::copilotusage::summarize(&[]),
        premium: None,
    };
    state.copilot_personal.read.succeeded(empty, NOW, None);
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    let row = copilot_row(&payload, COPILOT_PERSONAL_ID).unwrap();
    assert!(row["products"].as_array().unwrap().is_empty());
    assert_eq!(row["value"], "$0.00");
    assert_eq!(row["note"], "0 credits used \u{b7} 0 included");
}

/// Each endpoint's failure is its own: the seat's `⚠` line is under
/// `copilot-plan`, the billing half keeps its figure and says nothing, and
/// the reverse holds.
#[test]
fn one_copilot_reading_failing_never_blanks_or_ages_the_other() {
    let mut state = both_readings();
    state.copilot_plan.record(
        Err(SeatError::new(SeatErrorKind::Request(
            ::copilotusage::ErrorKind::Unreachable,
        ))),
        NOW,
    );
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert!(line(&payload, COPILOT_PLAN_ID)["warning"]["text"]
        .as_str()
        .unwrap()
        .starts_with("\u{26a0} Copilot \u{b7} Business: "));
    assert!(line(&payload, COPILOT_PERSONAL_ID)["warning"].is_null());
    let billed = copilot_row(&payload, COPILOT_PERSONAL_ID).expect("billing half");
    assert_eq!(billed["value"], "$1.00", "the billing figure is intact");
    // The plan row keeps its last good figure beside the reason: GitHub
    // could not be reached, which says nothing about the figure.
    assert_eq!(
        plan_row_of(&payload).unwrap()["metrics"][0]["value"],
        "$12.35 / $39.00 \u{b7} 32%"
    );

    // The reverse: the billing read fails, the plan row is untouched.
    let mut state = both_readings();
    state
        .copilot_personal
        .read
        .failed("GitHub is failing on its side".into());
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert!(line(&payload, COPILOT_PERSONAL_ID)["warning"]["text"]
        .as_str()
        .unwrap()
        .starts_with("\u{26a0} Additional usage \u{b7} billed to example-user: "));
    assert!(line(&payload, COPILOT_PLAN_ID)["warning"].is_null());
    assert!(plan_row_of(&payload).unwrap()["metrics"][0]["value"]
        .as_str()
        .unwrap()
        .starts_with("$12.35"));
}

/// Its clock is its own: an old plan reading dates `copilot-plan`, and a
/// fresh billing reading does not.
#[test]
fn the_copilot_plan_row_has_its_own_clock() {
    let mut state = both_readings();
    state
        .copilot_plan
        .read
        .succeeded(seat(1_234.56, capped()), NOW - 7 * 3_600, None);
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert!(line(&payload, COPILOT_PLAN_ID)["clock"]["text"]
        .as_str()
        .unwrap()
        .contains("Copilot"));
    assert!(line(&payload, COPILOT_PERSONAL_ID)["warning"].is_null());
    assert!(!line(&payload, COPILOT_PERSONAL_ID)["clock"]["text"]
        .as_str()
        .unwrap_or_default()
        .contains("Copilot"));
}

/// A failure that says the response no longer means what it did takes the
/// figure with it: the row reads `—` and says why, never a stale or wrong
/// figure and never `$0.00`.
#[test]
fn a_figure_that_cannot_be_trusted_goes_and_the_row_reads_a_dash() {
    for kind in [
        SeatErrorKind::NotCreditBilled,
        SeatErrorKind::MissingFigure,
        SeatErrorKind::InvalidFigure,
        SeatErrorKind::WrongAccount,
        SeatErrorKind::Request(::copilotusage::ErrorKind::Undecodable),
    ] {
        let mut state = both_readings();
        state.copilot_plan.record(Err(SeatError::new(kind)), NOW);
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        let row = plan_row_of(&payload).expect("the row stays, as a dash");
        assert_eq!(row["value"], "\u{2014}", "{kind:?}");
        assert_eq!(row["label"], "Copilot", "{kind:?}");
        assert!(row["metrics"].as_array().unwrap().is_empty(), "{kind:?}");
        assert!(
            !row.to_string().contains("$0"),
            "{kind:?} must never be a zero"
        );
        let warning = line(&payload, COPILOT_PLAN_ID)["warning"]["text"]
            .as_str()
            .unwrap();
        assert!(warning.starts_with("\u{26a0} Copilot: "), "{kind:?}");
        assert!(
            warning.contains("GitHub") || warning.contains("Copilot plan"),
            "{kind:?}: the vocabulary's vendor"
        );
    }
    // A login mismatch says whose token it is.
    let mut state = both_readings();
    state
        .copilot_plan
        .record(Err(SeatError::new(SeatErrorKind::WrongAccount)), NOW);
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert!(line(&payload, COPILOT_PLAN_ID)["warning"]["text"]
        .as_str()
        .unwrap()
        .contains("different account"));
    // The billing half's figure is not another endpoint's to remove.
    assert_eq!(
        copilot_row(&payload, COPILOT_PERSONAL_ID).unwrap()["value"],
        "$1.00"
    );
}

/// A username change drops the plan row's figures, as it does the billing
/// row's: they were another account's.
#[test]
fn a_username_change_drops_the_plan_figures() {
    let mut state = both_readings();
    state.copilot_plan.note_login("example-user");
    assert!(
        state.copilot_plan.read.summary.is_some(),
        "same login keeps"
    );
    state.copilot_plan.note_login("someone-else");
    assert!(state.copilot_plan.read.summary.is_none());
    assert_eq!(state.copilot_plan.login, "someone-else");
}

/// Removing Personal's token takes both readings, on the same frame.
#[test]
fn removing_personal_hides_the_plan_row_with_the_billing_row() {
    let mut state = both_readings();
    state.copilot_personal_unconfigure();
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert!(plan_row_of(&payload).is_none());
    assert!(copilot_row(&payload, COPILOT_PERSONAL_ID).is_none());
    assert_eq!(line(&payload, COPILOT_PLAN_ID)["on"], false);
    assert!(state.copilot_plan.login.is_empty());
}

/// A key the store would not hand over is a warning named by `section_name`,
/// not an absent key and not the setup sentence.
#[test]
fn an_unreadable_token_warns_under_the_plan_row_too() {
    let mut state = nothing_added();
    state.copilot_personal.note_enabled();
    state.copilot_plan.read.configured = Configured::Unknown;
    state
        .copilot_personal
        .read
        .unreadable("keychain locked".into());
    state.copilot_plan.read.unreadable("keychain locked".into());
    let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
    assert!(plan_row_of(&payload).is_none());
    assert!(line(&payload, COPILOT_PLAN_ID)["warning"]["text"]
        .as_str()
        .unwrap()
        .contains("Copilot: keychain locked"));
    assert_eq!(line(&payload, COPILOT_PLAN_ID)["unreadable"], true);
    assert!(payload["message"].is_null());
}

/// Every internal id a header line used to be named by (#846).
const INTERNAL_IDS: [&str; 11] = [
    "claude-plan",
    "codex-plan",
    "copilot-plan",
    "anthropic-api",
    "openai-api",
    "copilot-org",
    "copilot-personal",
    "claude-today",
    "neon:",
    "sentry:",
    "vercel:",
];

/// The failing and stale fixture for the AI Usage panel: every plan, key
/// and Copilot part failed, and the rollups stale.
fn every_ai_line_firing() -> Value {
    let mut state = fixture_state(Fixture::Measured, NOW - 3_600, NOW - 7 * 3_600);
    state
        .plan_mut(Provider::Claude)
        .state
        .failed("Claude failed".into());
    state
        .plan_mut(Provider::Codex)
        .state
        .failed("Codex failed".into());
    state.anthropic_api_mut().failed("Anthropic failed".into());
    state.openai_api_mut().failed("OpenAI failed".into());
    state.copilot_org_mut().read.failed("Org failed".into());
    state
        .copilot_personal_mut()
        .read
        .failed("Billing failed".into());
    state.copilot_plan_mut().read.failed("Seat failed".into());
    ai_on(&state)
}

#[test]
fn no_ai_usage_warning_or_clock_carries_an_internal_id_and_each_begins_with_its_name() {
    let payload = every_ai_line_firing();
    let mut seen = 0;
    for l in payload["lines"].as_array().unwrap() {
        let id = l["id"].as_str().unwrap();
        let name = fixture_name(id);
        for (key, lead) in [
            ("warning", format!("\u{26a0} {name}: ")),
            ("clock", format!("{name}: ")),
        ] {
            let Some(text) = l[key]["text"].as_str() else {
                continue;
            };
            seen += 1;
            assert!(text.starts_with(&lead), "{id} {key} begins with its name");
            for internal in INTERNAL_IDS {
                assert!(!text.contains(internal), "{id} {key} names an internal id");
            }
        }
    }
    assert!(seen >= 8, "the fixture fires warnings and clocks: {seen}");
    for key in ["footer", "freshness"] {
        let text = payload[key]["text"].as_str().unwrap();
        for internal in INTERNAL_IDS {
            assert!(!text.contains(internal), "the merged {key} names an id");
        }
    }
}

#[test]
fn no_usage_warning_or_clock_carries_an_internal_id_and_each_begins_with_its_name() {
    let state = fixture_state(Fixture::Measured, NOW, NOW - 7 * 3_600);
    let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
    let footer = payload["footer"]["text"].as_str().expect("stale warnings");
    let clock = payload["freshness"]["text"].as_str().expect("stale clocks");
    assert!(footer.starts_with("\u{26a0} Neon: "), "{footer}");
    assert!(footer.contains("\u{26a0} Sentry: "), "{footer}");
    assert!(clock.starts_with("Neon: "), "{clock}");
    assert!(clock.contains("Sentry: "), "{clock}");
    for text in [footer, clock] {
        for internal in INTERNAL_IDS {
            assert!(!text.contains(internal), "{text}");
        }
    }
}

#[test]
fn the_copilot_halves_are_named_apart_and_every_section_name_is_text_on_its_card() {
    let payload = every_ai_line_firing();
    let org = fixture_name(COPILOT_ORG_ID);
    let personal = fixture_name(COPILOT_PERSONAL_ID);
    assert_ne!(org, personal, "the two halves never read the same");
    // A half's name is its label and its owner line, as the card paints them.
    for (id, name) in [(COPILOT_ORG_ID, &org), (COPILOT_PERSONAL_ID, &personal)] {
        let half = copilot_row(&payload, id).expect("half");
        let painted = format!(
            "{} \u{b7} {}",
            half["label"].as_str().unwrap(),
            half["owner"].as_str().unwrap()
        );
        assert_eq!(&painted, name, "{id}");
    }
    // The API spend rows are named by their label without the suffix.
    for (id, label) in [
        (ANTHROPIC_API_ID, ANTHROPIC_API_LABEL),
        (OPENAI_API_ID, OPENAI_API_LABEL),
    ] {
        let shown = api(&payload, id)["label"].as_str().unwrap().to_owned();
        assert_eq!(shown, label);
        assert!(shown.starts_with(&fixture_name(id)), "{id}");
    }
    // The plan blocks are named by the title their card shows.
    for id in ["claude-plan", "codex-plan", COPILOT_PLAN_ID] {
        let card = payload["plans"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .expect("plan card");
        assert_eq!(card["label"], json!(fixture_name(id)), "{id}");
    }
    // Neon, Sentry and Vercel: the vendor leads each section's first row label,
    // in capitals (`NEON COMPUTE (MTD)`), so the name is on the card too.
    let usage = view(
        &fixture_state(Fixture::Showcase, NOW, NOW),
        QUOTA,
        RATES,
        CADENCE,
        NOW,
    );
    for id in [NEON_ID, SENTRY_ID, VERCEL_ID] {
        let first = section(&usage, id).expect("section")["rows"][0]["label"]
            .as_str()
            .unwrap()
            .to_uppercase();
        let name = section_name(id, NameOf::default()).to_uppercase();
        assert!(first.starts_with(&name), "{id}");
    }
}

/// `claude-today` is named `Claude Code`: the label of the tile's row for it
/// (`dashboard`'s `claude-today` row) and the prefix of `trailing`, both built
/// from `CLAUDE_CODE_LABEL`. The Full view's `THIS MACHINE` heading is not its name.
#[test]
fn the_rollups_name_is_the_label_the_tile_and_trailing_show_with_data() {
    let state = fixture_state(Fixture::Measured, NOW - 3_600, NOW);
    let payload = ai_on(&state);
    let name = fixture_name("claude-today");
    assert!(payload["trailing"]
        .as_str()
        .unwrap()
        .starts_with(&format!("{name} \u{b7} ")));
    assert_ne!(payload["machineHeading"], json!(name));
    let warning = line(&payload, "claude-today")["warning"]["text"]
        .as_str()
        .unwrap();
    assert!(
        warning.starts_with("\u{26a0} Claude Code: stale"),
        "{warning}"
    );
}
