use super::*;

#[test]
fn tile_connection_routes_follow_ownership_and_never_guess_an_account() {
    let mut data = store::StoreData {
        accounts: crate::dump_accounts(),
        ..store::StoreData::default()
    };
    let owner = data.accounts[1].id;
    data.repos.push(TrackedRepo {
        account_id: Some(owner),
        ..TrackedRepo::new("acme/widget")
    });
    data.repos.push(TrackedRepo::new("acme/orphan"));
    data.hosts.push(Host::new("build", "build.local"));
    data.status_vendors = crate::dump_status_vendors();
    let route = |source: &str, scope: &str, data: &store::StoreData| {
        connection_route(
            &ConnectionRoute {
                source: source.into(),
                scope: scope.into(),
            },
            data,
        )
    };
    assert_eq!(
        route("ghWorkflows", "item:acme/widget", &data)["editor"]["entityId"],
        owner.to_string()
    );
    assert_eq!(
        route("ghWorkflows", "item:acme/orphan", &data)["editor"]["kind"],
        "unattributed"
    );
    assert!(route("ghWorkflows", "item:acme/deleted", &data)["editor"].is_null());
    assert!(route("ghWorkflows", "all", &data)["editor"].is_null());
    assert_eq!(
        route("ghWorkflows", "all", &data)["kinds"],
        json!(["account"])
    );
    assert_eq!(
        route("ghRunners", "item:acme/runner-1", &data)["editor"]["entityId"],
        data.accounts[0].id.to_string()
    );
    data.accounts[1].orgs = Some(vec!["acme".into()]);
    assert!(route("ghRunners", "item:acme/runner-1", &data)["editor"].is_null());
    assert_eq!(
        route("hosts", &format!("item:{}", data.hosts[0].id), &data)["editor"]["entityId"],
        data.hosts[0].id.to_string()
    );
    assert_eq!(
        route("hosts", "item:local", &data)["editor"]["kind"],
        "local"
    );
    assert_eq!(
        route("containers", "item:this machine|cache", &data)["editor"]["kind"],
        "local"
    );
    assert_eq!(
        route("containers", "item:build|cache", &data)["editor"]["entityId"],
        data.hosts[0].id.to_string()
    );
    assert_eq!(
        route("usage", "item:neon:compute", &data)["editor"]["kind"],
        "neon"
    );
    assert!(route("usage", "all", &data)["editor"].is_null());
    assert_eq!(
        route("usage", "all", &data)["kinds"],
        json!(["neon", "sentry", "vercel"])
    );
    // A scope or row that names one vendor goes to that vendor's editor.
    for (scope, vendor) in [
        ("claude", "anthropic"),
        ("anthropic", "anthropic"),
        ("item:claude-plan", "anthropic"),
        ("item:claude-today", "anthropic"),
        ("item:anthropic-api", "anthropic"),
        ("openai", "openai"),
        ("item:codex-plan", "openai"),
        ("item:openai-api", "openai"),
        ("copilot", "copilot"),
        ("item:copilot-org", "copilot"),
        ("item:copilot-personal", "copilot"),
        ("item:copilot-plan", "copilot"),
        ("antigravity", "antigravity"),
        ("item:antigravity-plan", "antigravity"),
    ] {
        assert_eq!(
            route("aiUsage", scope, &data)["editor"]["kind"],
            vendor,
            "{scope}"
        );
    }
    // Anything that spans both, or names nothing, offers the chooser.
    for scope in ["all", "attention", "plans", "item:gone"] {
        let routed = route("aiUsage", scope, &data);
        assert!(routed["editor"].is_null(), "{scope}");
        assert_eq!(
            routed["kinds"],
            json!(["anthropic", "openai", "copilot", "antigravity"]),
            "{scope}"
        );
        assert_eq!(routed["heading"], "AI Usage sources", "{scope}");
    }
    assert_eq!(
        route("sentryCrons", "active", &data)["editor"]["kind"],
        "sentry"
    );
    assert_eq!(
        route(
            "services",
            &format!("item:vendor-{}", data.status_vendors[0].id),
            &data
        )["editor"]["entityId"],
        data.status_vendors[0].id.to_string()
    );
    data.hosts.push(Host::new("build", "another.local"));
    assert!(route("containers", "item:build|cache", &data)["editor"].is_null());
    data.hosts.push(Host::new("local", "remote.local"));
    assert_eq!(
        route("containers", "item:local|cache", &data)["editor"]["entityId"],
        data.hosts[2].id.to_string()
    );
    assert!(route("services", "item:vendor-removed", &data)["editor"].is_null());
}
use store::ContainerRuleAction as Action;

fn health(hostname: &str, version: &str, stale: Option<bool>) -> wire::Health {
    wire::Health {
        status: "ok".to_owned(),
        hostname: hostname.to_owned(),
        version: Some(version.to_owned()),
        sample_age_seconds: Some(2),
        sampler_stale: stale,
    }
}

// MARK: the Test button's five result strings

#[test]
fn a_healthy_agent_reports_its_hostname_and_version() {
    assert_eq!(
        health_result(&Ok(health("ubu-01", "0.4.0", Some(false)))),
        "✓ ubu-01 · agent v0.4.0"
    );
}

/// The suffix exists so a redeploy that left the sampler wedged is visible
/// from Settings — the agent still answers `/v1/health` with a 200 in that
/// state, so a bare ✓ would call a frozen agent healthy.
#[test]
fn a_stale_sampler_is_appended_not_swallowed() {
    assert_eq!(
        health_result(&Ok(health("ubu-01", "0.4.0", Some(true)))),
        "✓ ubu-01 · agent v0.4.0 · sampler stale"
    );
    // An agent too old to send the field is not "stale" — it is silent.
    assert_eq!(
        health_result(&Ok(health("ubu-01", "0.3.0", None))),
        "✓ ubu-01 · agent v0.3.0"
    );
}

/// An agent built outside a full git checkout serves no `version` (#390),
/// and the row says so with the repo's em dash. It must NOT read
/// `agent v` with nothing after it, and it must not borrow a number from
/// anywhere — the reachability the ✓ reports is still true.
#[test]
fn an_agent_that_cannot_name_itself_renders_an_em_dash_not_a_blank() {
    let unversioned = wire::Health {
        status: "ok".to_owned(),
        hostname: "ubu-01".to_owned(),
        version: None,
        sample_age_seconds: Some(2),
        sampler_stale: Some(false),
    };
    assert_eq!(
        health_result(&Ok(unversioned)),
        "✓ ubu-01 · agent version —"
    );
}

/// #856: Add Host and Save changes say the save, then exactly the line the
/// Test button prints, for every outcome the probe has.
#[test]
fn a_saved_host_status_is_the_save_then_the_test_line() {
    let results = [
        Ok(health("ubu-01", "0.4.0", Some(false))),
        Err(AgentError::AuthFailed),
        Err(AgentError::Unreachable("refused".into())),
        Err(AgentError::CertificateChanged),
        Err(AgentError::PlainHttpRefused(agentclient::Refused::new(
            Some("nas.example".into()),
            vec![],
        ))),
    ];
    for result in &results {
        let line = health_result(result);
        assert_eq!(
            host_saved_status("Added box.", Some(&line)),
            format!("Added box. {line}")
        );
        assert_eq!(
            host_saved_status("Saved.", Some(&line)),
            format!("Saved. {line}")
        );
    }
    assert_eq!(host_saved_status("Saved.", None), "Saved.");
}

#[test]
fn every_failure_names_the_layer_to_check() {
    assert_eq!(
        health_result(&Err(AgentError::AuthFailed)),
        "✗ auth failed (401) — check token"
    );
    assert_eq!(
        health_result(&Err(AgentError::DecodeFailed("expected `,`".into()))),
        "✗ decode failed — agent/app version skew?"
    );
    assert_eq!(
        health_result(&Err(AgentError::HttpStatus(503))),
        "✗ HTTP 503"
    );
    assert_eq!(
        health_result(&Err(AgentError::HttpStatus(500))),
        "✗ HTTP 500"
    );
    assert_eq!(
        health_result(&Err(AgentError::Unreachable("connection refused".into()))),
        "✗ unreachable — host down or agent stopped"
    );
}

/// The Test line for the two pairing states (#448) is its own, not
/// "unreachable": the machine answered, and "host down or agent stopped"
/// would send the operator to the wrong layer.
#[test]
fn the_pairing_failures_are_not_reported_as_unreachable() {
    let unreachable = health_result(&Err(AgentError::Unreachable("x".into())));
    let changed = health_result(&Err(AgentError::CertificateChanged));
    let no_tls = health_result(&Err(AgentError::NoTls));
    assert_eq!(
        changed,
        "✗ certificate changed — re-pair this host if that was expected"
    );
    assert_eq!(no_tls, "✗ no TLS — this agent answers plain HTTP");
    for line in [&changed, &no_tls] {
        assert_ne!(line, &unreachable);
        assert!(!line.contains("unreachable"), "{line}");
    }
}

/// An agent-release input that knows nothing: no version heard, no check run.
fn no_agent() -> AgentRelease<'static> {
    AgentRelease {
        versions: &[],
        latest: &viewmodel::agent_release::Latest::NotChecked,
    }
}

/// (#489) Every host row carries an `agentRelease` line, and the three
/// states the Settings fixture exists to show are three different lines:
/// behind (amber), up to date, and a host that has reported nothing. All of
/// the words and the colour are Rust's.
#[test]
fn each_host_row_carries_its_agent_release_line() {
    use viewmodel::agent_release::Latest;
    let (_, _, _, stored) = sample();
    let behind = Host::new("behind", "100.64.0.1");
    let current = Host::new("current", "100.64.0.2");
    let silent = Host::new("silent", "100.64.0.3");
    let hosts = [behind.clone(), current.clone(), silent.clone()];
    let versions = [
        (behind.id, "2026.10.13".to_owned()),
        (current.id, "2026.11.1".to_owned()),
    ];
    let latest = Latest::Published("2026.11.1".to_owned());
    let tab = hosts_tab(
        &hosts,
        &stored,
        &[],
        &[],
        AgentRelease {
            versions: &versions,
            latest: &latest,
        },
        &[],
        &MachineAlerts::default(),
    );
    let line = |i: usize| tab["rows"][i]["agentRelease"].clone();
    assert_eq!(line(0)["state"], "behind");
    assert_eq!(line(0)["text"], "Agent v2026.10.13 · 2026.11.1 available");
    assert_eq!(line(0)["color"], color::hex(color::AMBER));
    assert_eq!(line(1)["state"], "up-to-date");
    assert_eq!(line(1)["color"], color::hex(color::GREEN_DIM));
    // A host that has said nothing is its own line, matched by id and not
    // by position, and never given a version.
    assert_eq!(line(2)["state"], "host-unknown");
    assert!(line(2)["text"].as_str().unwrap().contains('—'));
    assert_ne!(line(2)["color"], color::hex(color::AMBER));
}

/// Each host row carries the sentence about the plans its agent reports, matched
/// by id, and `null` where there is none: the frontend has nothing to decide.
#[test]
fn each_host_row_says_which_plans_it_reports_or_carries_null() {
    let (_, _, _, stored) = sample();
    let quiet = Host::new("build-box", "100.64.0.1");
    let reports = Host::new("studio-mac", "100.64.0.2");
    let lines = [(reports.id, "Plan limits: Claude, Codex".to_owned())];
    let tab = hosts_tab(
        &[quiet, reports],
        &stored,
        &[],
        &[],
        no_agent(),
        &lines,
        &MachineAlerts::default(),
    );
    let rows = tab["rows"].as_array().unwrap();
    assert_eq!(rows[0].get("plans"), Some(&Value::Null));
    assert_eq!(rows[1]["plans"], "Plan limits: Claude, Codex");
}

/// (#865) Add Host names the terminal route, and nothing paints a backtick.
#[test]
fn add_host_help_names_the_cli_and_neither_help_carries_a_backtick() {
    let (_, _, _, stored) = sample();
    let tab = hosts_tab(
        &[],
        &stored,
        &[],
        &[],
        no_agent(),
        &[],
        &MachineAlerts::default(),
    );
    let add = tab["add"]["help"].as_str().unwrap();
    let pair = tab["pair"]["help"].as_str().unwrap();
    assert!(add.contains("host add --ssh"), "{add}");
    assert!(add.contains("adds the host here"), "{add}");
    for help in [add, pair] {
        assert!(!help.contains('`'), "{help}");
    }
}

/// (#865) Every host row in Sources carries the editor's agent-release line;
/// no other row does; and a host that is behind adds nothing to the count of
/// rows needing attention.
#[test]
fn each_sources_host_row_carries_the_editors_agent_release_line() {
    use viewmodel::agent_release::Latest;
    let (settings, _, repos, stored) = sample();
    let behind = Host::new("behind", "100.64.0.1");
    let current = Host::new("current", "100.64.0.2");
    let silent = Host::new("silent", "100.64.0.3");
    let mut stored = stored;
    stored.hosts.extend([behind.id, current.id, silent.id]);
    let hosts = [behind.clone(), current.clone(), silent.clone()];
    let versions = [
        (behind.id, "2026.10.13".to_owned()),
        (current.id, "2026.11.1".to_owned()),
    ];
    let latest = Latest::Published("2026.11.1".to_owned());
    let connections = |versions: &[(Uuid, String)], latest: &Latest| {
        let vm = view(
            StoreSections {
                agent_versions: versions,
                agent_release: latest,
                ..sections(&settings, &hosts, &repos)
            },
            &stored,
            &facts(),
            CrashFacts::default(),
            no_updates(),
        );
        vm
    };
    let vm = connections(&versions, &latest);
    let mut seen = 0;
    for row in vm["connections"]["rows"].as_array().unwrap() {
        if row["kind"] == "host" {
            let i = hosts
                .iter()
                .position(|h| row["id"] == format!("host:{}", h.id))
                .unwrap();
            assert_eq!(row["agentRelease"], vm["hosts"]["rows"][i]["agentRelease"]);
            seen += 1;
        } else {
            assert!(row.get("agentRelease").is_none(), "{}", row["id"]);
        }
    }
    assert_eq!(seen, 3);
    let state = |i: usize| vm["hosts"]["rows"][i]["agentRelease"]["state"].clone();
    assert_eq!(state(0), "behind");
    assert_eq!(state(2), "host-unknown");
    // Behind is informational: the same hosts, none behind, count the same.
    let calm = connections(&[], &Latest::NotChecked);
    assert_eq!(
        vm["connections"]["attentionCount"],
        calm["connections"]["attentionCount"]
    );
    assert_eq!(vm["connections"]["summary"], calm["connections"]["summary"]);
}

/// (#489) Before the first check settles, a host that *has* a version says
/// the check is pending; it is not "up to date", and not amber.
#[test]
fn a_host_row_before_the_first_check_is_not_checked() {
    let (_, _, _, stored) = sample();
    let host = Host::new("h", "100.64.0.1");
    let versions = [(host.id, "2026.10.13".to_owned())];
    let tab = hosts_tab(
        std::slice::from_ref(&host),
        &stored,
        &[],
        &[],
        AgentRelease {
            versions: &versions,
            latest: &viewmodel::agent_release::Latest::NotChecked,
        },
        &[],
        &MachineAlerts::default(),
    );
    assert_eq!(tab["rows"][0]["agentRelease"]["state"], "not-checked");
}

/// (#449) An unpaired host at an address the cockpit will not put the token
/// on plain HTTP for has its own Test line: nothing was sent, it is not
/// "unreachable", and it says how to fix it.
#[test]
fn a_refused_plain_http_host_is_told_to_pair_not_that_it_is_down() {
    let line = health_result(&Err(AgentError::PlainHttpRefused(
        agentclient::Refused::new(None, vec!["192.168.1.20".parse().unwrap()]),
    )));
    assert!(line.contains("not paired"), "{line}");
    assert!(line.contains("trust it"), "{line}");
    assert_ne!(
        line,
        health_result(&Err(AgentError::Unreachable("x".into())))
    );
    assert!(!line.contains("unreachable"), "{line}");
}

/// The row says so only for an UNPINNED host: a pinned one is dialled over
/// TLS, which the guard does not touch.
#[test]
fn only_an_unpinned_host_row_carries_the_plain_refused_flag() {
    let (_, mut hosts, _repos, stored) = sample();
    hosts[0].tls_fingerprint = Some("45:39:AF".into());
    let refused = [hosts[0].id, hosts[1].id];
    let tab = hosts_tab(
        &hosts,
        &stored,
        &[],
        &refused,
        no_agent(),
        &[],
        &MachineAlerts::default(),
    );
    assert_eq!(tab["rows"][0]["plainRefused"], false);
    assert_eq!(tab["rows"][1]["plainRefused"], true);
    let calm = hosts_tab(
        &hosts,
        &stored,
        &[],
        &[],
        no_agent(),
        &[],
        &MachineAlerts::default(),
    );
    assert_eq!(calm["rows"][1]["plainRefused"], false);
    assert!(tab["pair"]["unpairedHelp"].is_string());
}

/// (#857) A host row reads the live flags the editor body reads, with
/// attention, and the Sources badge and summary count it.
#[test]
fn a_host_row_says_re_pair_needed_or_not_paired_from_the_live_flags() {
    let (settings, mut hosts, repos, mut stored) = sample();
    hosts[0].tls_fingerprint = Some("45:39:AF".into());
    let unpinned = Host::new("ubu-02", "192.168.1.20");
    stored.hosts.insert(unpinned.id);
    hosts.push(unpinned);
    let pinned_id = hosts[0].id;
    let unpinned_id = hosts[2].id;
    let connections = |changed: &[Uuid], refused: &[Uuid], hosts: &[Host]| {
        let vm = view(
            StoreSections {
                certificate_changed: changed,
                plain_refused: refused,
                ..sections(&settings, hosts, &repos)
            },
            &stored,
            &facts(),
            CrashFacts::default(),
            no_updates(),
        );
        vm["connections"].clone()
    };
    let status_of = |c: &Value, id: Uuid| {
        c["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == format!("host:{id}"))
            .unwrap()["status"]
            .clone()
    };

    let calm = connections(&[], &[], &hosts);
    assert_eq!(status_of(&calm, pinned_id)["text"], "Configured");
    assert_eq!(status_of(&calm, unpinned_id)["text"], "Configured");
    // Some other row in the sample already needs attention.
    let baseline: usize = calm["attentionCount"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap_or(0);

    let c = connections(&[pinned_id], &[unpinned_id], &hosts);
    let pinned = status_of(&c, pinned_id);
    assert_eq!(pinned["text"], "Re-pair needed");
    assert_eq!(pinned["attention"], true);
    let unpaired = status_of(&c, unpinned_id);
    assert_eq!(unpaired["text"], "Not paired \u{2014} not polled");
    assert_eq!(unpaired["attention"], true);
    let flagged = (baseline + 2).to_string();
    assert_eq!(c["attentionCount"], flagged.as_str());
    assert!(
        c["summary"]
            .as_str()
            .unwrap()
            .ends_with(&format!("{flagged} need attention")),
        "{}",
        c["summary"]
    );

    // A flag that does not fit the host's pairing says nothing.
    let wrong = connections(&[unpinned_id], &[pinned_id], &hosts);
    assert_eq!(status_of(&wrong, pinned_id)["text"], "Configured");
    assert_eq!(status_of(&wrong, unpinned_id)["text"], "Configured");

    // Paused wins: a paused host is not being polled on purpose.
    hosts[0].enabled = false;
    hosts[2].enabled = false;
    let paused = connections(&[pinned_id], &[unpinned_id], &hosts);
    for id in [pinned_id, unpinned_id] {
        let st = status_of(&paused, id);
        assert_eq!(st["text"], "Paused");
        assert_eq!(st["attention"], false);
    }
}

/// The probe's plain-HTTP finding no longer suggests "add it as it is" as
/// though that always worked: off loopback and the tailnet it is refused.
#[test]
fn the_no_tls_probe_answer_says_where_an_unpaired_host_is_polled() {
    let answer = probe_of(&Ok(agentclient::CertProbe::NoTls));
    let message = answer["message"].as_str().unwrap();
    assert!(message.contains("Tailscale"), "{message}");
    assert!(message.contains("never sends"), "{message}");
}

fn probe_of(outcome: &Result<agentclient::CertProbe, agentclient::ProbeError>) -> Value {
    host_probe_answer("100.100.100.100", 7878, outcome)
}

#[test]
fn a_found_certificate_is_offered_not_trusted() {
    let answer = probe_of(&Ok(agentclient::CertProbe::Tls {
        fingerprint: "45:39:AF".into(),
    }));
    assert_eq!(answer["status"], "tls");
    assert_eq!(answer["fingerprint"], "45:39:AF");
    assert_eq!(answer["address"], "100.100.100.100");
    assert_eq!(answer["port"], 7878);
    assert!(
        answer["message"]
            .as_str()
            .unwrap()
            .contains("tls-fingerprint"),
        "the sentence must say what to compare it with: {answer}"
    );
}

/// The three findings send an operator to three different places, so none
/// may read like another, and only `tls` carries a fingerprint at all —
/// "no TLS" is never a fingerprint of nothing.
#[test]
fn the_three_findings_stay_apart_and_only_one_has_a_fingerprint() {
    let tls = probe_of(&Ok(agentclient::CertProbe::Tls {
        fingerprint: "AA".into(),
    }));
    let none = probe_of(&Ok(agentclient::CertProbe::NoTls));
    let failed = probe_of(&Err(agentclient::ProbeError::Unreachable("refused".into())));
    let unproven = probe_of(&Err(agentclient::ProbeError::Unproven));
    assert_eq!(none["status"], "no-tls");
    assert_eq!(failed["status"], "failed");
    assert_eq!(unproven["status"], "failed");
    for answer in [&none, &failed, &unproven] {
        assert!(answer["fingerprint"].is_null(), "{answer}");
    }
    let messages: Vec<&str> = [&tls, &none, &failed, &unproven]
        .iter()
        .map(|a| a["message"].as_str().unwrap())
        .collect();
    for (i, a) in messages.iter().enumerate() {
        for b in &messages[i + 1..] {
            assert_ne!(a, b);
        }
    }
    // The transport's own text (a URL, an OS error) never reaches the form.
    assert!(!failed["message"].as_str().unwrap().contains("refused"));
}

#[test]
fn a_pin_is_stored_in_the_canonical_form_or_refused() {
    let canonical = certpin::format(&[0xAB; certpin::DIGEST_LEN]);
    assert_eq!(validated_pin(&canonical), Ok(canonical.clone()));
    assert_eq!(validated_pin(&canonical.to_lowercase()), Ok(canonical));
    for bad in ["", "AB:CD", "not a fingerprint"] {
        assert!(validated_pin(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_pinned_host_row_carries_its_fingerprint_and_an_unpinned_one_does_not() {
    let (_, mut hosts, _repos, stored) = sample();
    hosts[0].tls_fingerprint = Some("45:39:AF".into());
    let changed = [hosts[0].id, hosts[1].id];
    let tab = hosts_tab(
        &hosts,
        &stored,
        &changed,
        &[],
        no_agent(),
        &[],
        &MachineAlerts::default(),
    );
    assert_eq!(tab["rows"][0]["pinned"], true);
    // Only a *pinned* host can have a changed certificate: the second is
    // in the live set but unpinned, so it must not offer to replace a pin
    // it does not have.
    assert_eq!(tab["rows"][0]["certificateChanged"], true);
    assert_eq!(tab["rows"][1]["certificateChanged"], false);
    let calm = hosts_tab(
        &hosts,
        &stored,
        &[],
        &[],
        no_agent(),
        &[],
        &MachineAlerts::default(),
    );
    assert_eq!(calm["rows"][0]["certificateChanged"], false);
    assert_eq!(tab["rows"][0]["fingerprint"], "45:39:AF");
    assert_eq!(tab["rows"][1]["pinned"], false);
    assert!(tab["rows"][1]["fingerprint"].is_null());
    assert!(tab["pair"]["repairLabel"].is_string());
}

/// The transport detail inside `Unreachable`/`DecodeFailed` is diagnostic
/// noise for this line, and can carry a URL. It must not reach the row.
#[test]
fn a_failure_line_never_leaks_the_underlying_error_text() {
    let line = health_result(&Err(AgentError::Unreachable(
        "error sending request for url (http://100.100.100.100:7878/v1/health)".into(),
    )));
    assert!(!line.contains("100.100.100.100"), "{line}");
    assert!(!line.contains("http"), "{line}");
}

// MARK: the Add-Host form

#[test]
fn a_port_falls_back_to_the_agent_default_rather_than_rejecting_the_form() {
    assert_eq!(parse_port("9000"), 9000);
    assert_eq!(parse_port(" 9000 "), 9000);
    for raw in ["", "seven", "-1", "99999"] {
        assert_eq!(parse_port(raw), DEFAULT_AGENT_PORT, "raw {raw:?}");
    }
}

// MARK: the Portfolio form

#[test]
fn a_slug_must_look_like_owner_name() {
    let existing = [];
    assert_eq!(
        validated_slug("  acme/gadget  ", &existing).as_deref(),
        Some("acme/gadget")
    );
    for raw in ["gadget", "/gadget", "acme/", "", "   "] {
        assert_eq!(validated_slug(raw, &existing), None, "raw {raw:?}");
    }
}

/// Case-insensitive, because GitHub's own identity is: tracking both
/// spellings would double every count the slug feeds.
#[test]
fn a_duplicate_slug_is_rejected_whatever_its_case() {
    let existing = [TrackedRepo::new("acme/gadget")];
    assert_eq!(validated_slug("acme/gadget", &existing), None);
    assert_eq!(validated_slug("acme/GADGET", &existing), None);
    assert_eq!(
        validated_slug("acme/pipe-fitting", &existing).as_deref(),
        Some("acme/pipe-fitting")
    );
}

#[test]
fn the_watched_workflow_field_round_trips_through_its_text() {
    assert_eq!(
        parse_workflows("release.yml, deploy.yml"),
        Some(vec!["release.yml".to_owned(), "deploy.yml".to_owned()])
    );
    // Blank clears it back to the default push+PR view -- `Some(vec![])`
    // would persist an "empty list" the original model spells as `nil`.
    for raw in ["", "   ", ",,", "\n"] {
        assert_eq!(parse_workflows(raw), None, "raw {raw:?}");
    }
    let mut repo = TrackedRepo::new("acme/gadget");
    repo.watched_workflows = parse_workflows(" release.yml ,, deploy.yml\n");
    assert_eq!(workflows_text(&repo), "release.yml, deploy.yml");
    repo.watched_workflows = parse_workflows(&workflows_text(&repo));
    assert_eq!(workflows_text(&repo), "release.yml, deploy.yml");
}

// MARK: the App pages

#[test]
fn the_picker_labels_match_the_original_display_names() {
    assert_eq!(
        host_overflow_label(HostOverflowMode::Stack),
        "Stack vertically"
    );
    assert_eq!(host_overflow_label(HostOverflowMode::Tabs), "Show as tabs");
}

// MARK: the payload

fn sample() -> (Settings, Vec<Host>, Vec<TrackedRepo>, StoredSecrets) {
    let mut settings = Settings {
        neon_org_id: "org-abc".into(),
        sentry_org_slug: "acme".into(),
        sentry_monthly_event_quota: 50_000,
        sentry_usage_enabled: true,
        sentry_crons_enabled: true,
        azure_monthly_budget_usd: 250.0,
        azure_storage_account: "acmestorage".into(),
        azure_cost_container: "cost-exports".into(),
        neon_usd_per_cu_hour: 0.106,
        neon_usd_per_gib_month: 0.35,
        ..Settings::default()
    };
    settings.local_hidden_volume_mounts = vec!["/Volumes/Backup".into()];

    let mut host = Host::new("ubu-01", "100.100.100.100");
    host.port = 9000;
    host.hidden_volume_mounts = vec!["/mnt/scratch".into()];
    let mut off = Host::new("mac-mini", "100.64.0.2");
    off.enabled = false;

    let stored = StoredSecrets {
        neon: StoredKey::Absent,
        sentry: StoredKey::Stored,
        vercel: StoredKey::Absent,
        actions_billing: StoredKey::Absent,
        anthropic_admin: StoredKey::Absent,
        openai_admin: StoredKey::Absent,
        openclaw: StoredKey::Absent,
        hosts: [host.id].into_iter().collect(),
        // The Accounts tab's own tests name their accounts (see
        // `accounts_view`); every other test's store has none.
        ..StoredSecrets::default()
    };
    // Explicit, not `seeded_repos()`: nothing is seeded any more, and a
    // fixture built from an empty seed would leave every portfolio
    // assertion below passing over zero rows.
    let repos = vec![
        store::TrackedRepo::new("acme/widget"),
        store::TrackedRepo::new("acme/gadget"),
    ];
    (settings, vec![host, off], repos, stored)
}

/// The default OpenClaw facts: nothing connected, nothing paired, no key.
/// Tests that care about a live state build their own.
fn facts() -> openclaw::SettingsFacts {
    openclaw::SettingsFacts::default()
}

/// [`view`] over an otherwise empty store — what every test that is not
/// *about* one section wants. The rules, layout and vendor tests below name
/// the section they are about (see [`sections`]).
///
/// Empty rules rather than `store::seeded_rules()`, which is the same list:
/// nothing is seeded any more, deliberately.
fn view_of(
    settings: &Settings,
    hosts: &[Host],
    repos: &[TrackedRepo],
    stored: &StoredSecrets,
    openclaw: &openclaw::SettingsFacts,
) -> Value {
    view(
        sections(settings, hosts, repos),
        stored,
        openclaw,
        CrashFacts::default(),
        no_updates(),
    )
}

/// The Updates group a fresh app has: nothing checked yet.
///
/// Every helper below passes this, because every test below is about some
/// other tab. `about_updates_*` builds its own states — the point of a
/// separate argument is that this tab's live half can be named per test
/// instead of being whatever the last check happened to leave behind.
fn no_updates() -> Value {
    crate::update::view(&crate::update::UpdateState::new(), None)
}

/// The store's sections with everything the caller did not name left empty.
///
/// Tests that care about one of those sections put it back with struct
/// update syntax — `StoreSections { rules: &mine, ..sections(..) }` — which
/// keeps each test naming only the section it is about.
fn sections<'a>(
    settings: &'a Settings,
    hosts: &'a [Host],
    repos: &'a [TrackedRepo],
) -> StoreSections<'a> {
    StoreSections {
        settings,
        hosts,
        repos,
        vendors: &[],
        accounts: &[],
        tiles: &[],
        certificate_changed: &[],
        plain_refused: &[],
        agent_versions: &[],
        agent_release: &viewmodel::agent_release::Latest::NotChecked,
        plan_lines: &[],
        part_reads: &NO_READS,
    }
}

/// No part has been read: the payload every test that is not about last
/// reads is built from.
static NO_READS: PartReads = PartReads {
    now: 0,
    reads: Vec::new(),
    left_to: Vec::new(),
};

/// [`rules_section`] over one container-rule list -- every rules test's
/// shape. The editor is the dashboard's now (#613), so it is read from the
/// section itself, not from the Settings view.
fn rules_view(rules: &[ContainerGroupRule]) -> Value {
    let (_, hosts, _, _) = sample();
    json!({ "hosts": { "rules": rules_section(rules, &hosts) } })
}

/// Every page needs its section of the payload, or the frontend throws on a
/// page the list offers.
#[test]
fn the_payload_carries_every_section_the_pages_paint() {
    let vm = empty_view();
    for section in [
        "connections",
        "accounts",
        "hosts",
        "services",
        "openclaw",
        "about",
    ] {
        assert!(!vm[section].is_null(), "{section}");
    }
    for part in ["windowSize", "layoutBreakpoints", "crashReporting"] {
        assert!(!vm["general"][part].is_null(), "general.{part}");
    }
}

/// The pages the settings list names in one group, in the order it paints them.
fn nav_group<'a>(nav: &'a Value, id: &str) -> &'a Value {
    nav["groups"]
        .as_array()
        .expect("groups")
        .iter()
        .find(|g| g["id"] == id)
        .expect("group")
}

fn nav_pages(items: &Value) -> Vec<&str> {
    items
        .as_array()
        .expect("items")
        .iter()
        .map(|i| i["page"].as_str().expect("page"))
        .collect()
}

#[test]
fn the_nav_lists_every_source_once_in_the_sources_page_order() {
    let (settings, hosts, repos, stored) = sample();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    let sources = nav_group(&vm["nav"], "sources");
    let listed: Vec<&str> = sources["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .flat_map(|section| nav_pages(&section["items"]))
        .collect();
    let rows: Vec<String> = vm["connections"]["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| format!("source:{}", r["id"].as_str().expect("id")))
        .collect();
    assert!(rows.len() > 2, "the sample has sources to list");
    assert_eq!(listed, rows);
}

#[test]
fn the_nav_names_the_fixed_pages_in_order() {
    let vm = empty_view();
    let nav = &vm["nav"];
    assert_eq!(nav["groups"][0]["id"], "tiles");
    assert_eq!(
        nav_pages(&nav_group(nav, "sources")["items"]),
        ["add-source", "sources"]
    );
    assert_eq!(
        nav_pages(&nav_group(nav, "app")["items"]),
        ["refresh", "window", "privacy", "about"]
    );
}

/// Several hosts would all read "Remote host", so each goes by its own name. A
/// source there is one of goes by its title: its identity is an org or a URL.
#[test]
fn the_nav_names_a_source_by_its_own_name_only_where_there_can_be_several() {
    let (settings, hosts, repos, stored) = sample();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    let title_of = |page: String| {
        nav_group(&vm["nav"], "sources")["sections"]
            .as_array()
            .expect("sections")
            .iter()
            .flat_map(|section| section["items"].as_array().expect("items"))
            .find(|item| item["page"] == json!(page))
            .map(|item| item["title"].clone())
    };
    assert_eq!(
        title_of(format!("source:host:{}", hosts[0].id)),
        Some(json!("ubu-01"))
    );
    assert_eq!(title_of("source:sentry".into()), Some(json!("Sentry")));
}

/// The Containers tile reads the machines' own agents, so no source names it.
#[test]
fn a_tile_type_is_set_up_when_a_source_feeds_it() {
    let none = Settings::default();
    let stored = StoredSecrets::default();
    let host = [Host::new("ubu-01", "ubu-01.example")];
    assert_eq!(
        fed_tile_sources(&none, &[], &host, &[], &stored),
        ["hosts", "containers"]
    );
    assert!(fed_tile_sources(&none, &[], &[], &[], &stored)
        .iter()
        .all(|source| *source != "containers"));
    let (settings, _, _, stored) = sample();
    let fed = fed_tile_sources(&settings, &[], &[], &[], &stored);
    for source in ["usage", "sentryCrons", "azureCost"] {
        assert!(fed.contains(&source), "{source}");
    }
    assert!(!fed.contains(&"openclawAgents"));
}

#[test]
fn a_source_no_group_names_is_still_in_the_nav() {
    let status = row_status("Configured", false);
    let connections = json!({
        "attentionCount": "",
        "groups": [{"id": "hosts", "heading": "Machines", "rows": ["local"]}],
        "rows": [
            {"id": "local", "title": "This machine", "status": status},
            {"id": "new", "title": "New kind", "status": status},
        ],
    });
    let nav = nav_section(json!({"id": "tiles"}), &connections, &no_updates());
    let sections = nav_group(&nav, "sources")["sections"]
        .as_array()
        .expect("sections");
    assert_eq!(sections.len(), 2);
    assert_eq!(sections[1]["heading"], "");
    assert_eq!(nav_pages(&sections[1]["items"]), ["source:new"]);
}

#[test]
fn the_nav_counts_the_sources_that_need_attention() {
    let badge = |count: &str| {
        let connections = json!({"attentionCount": count, "groups": [], "rows": []});
        let nav = nav_section(json!({"id": "tiles"}), &connections, &no_updates());
        nav_group(&nav, "sources")["items"][1]["badge"].clone()
    };
    assert_eq!(badge("2"), "2");
    assert_eq!(badge(""), Value::Null);
}

#[test]
fn host_edits_preserve_identity_credentials_scope_and_monitoring_choices() {
    let mut host = Host::new("before", "old.example");
    host.enabled = false;
    host.hidden_volume_mounts.push("/backup".into());
    let original = host.clone();
    edit_host(&mut host, " After ", " new.example ", "9000").unwrap();
    assert_eq!(host.id, original.id);
    assert_eq!(host.created_at, original.created_at);
    assert_eq!(host.enabled, original.enabled);
    assert_eq!(host.hidden_volume_mounts, original.hidden_volume_mounts);
    assert_eq!(host.name, "After");
    assert_eq!(host.address, "new.example");
    assert_eq!(host.port, 9000);
    let edited = host.clone();
    assert!(edit_host(&mut host, "", "another.example", "80").is_err());
    assert_eq!(host, edited, "a rejected edit must not partially apply");
}

/// #864: Add Host and the host's editor name the three fields identically,
/// because both read `connections`' labels; Add Host carries no labels of
/// its own to drift from them.
#[test]
fn add_host_and_the_host_editor_draw_the_same_field_names() {
    let (settings, hosts, repos, stored) = sample();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    let add = &vm["hosts"]["add"];
    for own in ["nameLabel", "addressLabel", "portLabel"] {
        assert!(add.get(own).is_none(), "Add Host must not own {own}");
    }
    let c = &vm["connections"];
    assert_eq!(c["hostNameLabel"], "Source name");
    assert_eq!(c["hostAddressLabel"], "Address");
    assert_eq!(c["hostPortLabel"], "Agent port");
    assert_eq!(add["namePlaceholder"], "e.g. ubu-01");
    assert!(!add["addressPlaceholder"].as_str().unwrap().is_empty());
}

#[test]
fn connections_share_sources_and_never_infer_liveness_from_saved_tokens() {
    let (mut settings, hosts, repos, mut stored) = sample();
    settings.sentry_org_slug = "sample-org".into();
    stored.sentry = StoredKey::Stored;
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    let rows = vm["connections"]["rows"].as_array().unwrap();
    let sentry = rows.iter().find(|r| r["kind"] == "sentry").unwrap();
    assert_eq!(sentry["feeds"], "Usage · Scheduled jobs");
    assert_eq!(sentry["status"]["text"], "Configured");
    assert_eq!(sentry["status"]["attention"], false);
    let remote = rows
        .iter()
        .find(|r| r["entityId"] == hosts[0].id.to_string())
        .unwrap();
    assert_eq!(remote["id"], format!("host:{}", hosts[0].id));
    assert_eq!(remote["feeds"], "Machines · Containers / VMs");
    stored.sentry = StoredKey::Absent;
    let missing = view_of(&settings, &hosts, &repos, &stored, &facts());
    let sentry = missing["connections"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "sentry")
        .unwrap();
    assert_eq!(sentry["status"]["text"], "Token needed");
    assert_eq!(sentry["status"]["attention"], true);
    stored.hosts.clear();
    let missing = view_of(&settings, &hosts, &repos, &stored, &facts());
    for host in &hosts {
        let row = missing["connections"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["entityId"] == host.id.to_string())
            .unwrap();
        assert_eq!(row["status"]["attention"], host.enabled);
    }
}

#[test]
fn new_connections_are_offered_without_inventing_configured_providers() {
    let vm = view_of(
        &Settings::default(),
        &[],
        &[],
        &StoredSecrets::default(),
        &facts(),
    );
    assert_eq!(vm["connections"]["rows"], json!([]));
    assert_eq!(vm["connections"]["catalog"].as_array().unwrap().len(), 15);
    assert!(vm["connections"].get("automatic").is_none());
}

#[test]
fn the_connections_summary_agrees_with_its_count() {
    assert_eq!(connections_summary(3, 0), "3 configured");
    assert_eq!(
        connections_summary(3, 1),
        "3 configured · 1 needs attention"
    );
    assert_eq!(
        connections_summary(10, 3),
        "10 configured · 3 need attention"
    );
}

/// Settings says Sources, and an empty store's page follows: its labels
/// and catalog. Saved rows and `connection_route`'s editors are not
/// visited. The code keeps `connection` (see `SOURCES_LABEL`), so this
/// reads values only: a key or a tab id never reaches the screen.
#[test]
fn an_empty_sources_page_never_says_connection() {
    fn strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
        match value {
            Value::String(text) => out.push(text),
            Value::Array(items) => items.iter().for_each(|v| strings(v, out)),
            Value::Object(map) => map.values().for_each(|v| strings(v, out)),
            _ => {}
        }
    }
    let vm = view_of(
        &Settings::default(),
        &[],
        &[],
        &StoredSecrets::default(),
        &facts(),
    );
    let mut found = Vec::new();
    strings(&vm["connections"], &mut found);
    assert!(!found.is_empty());
    for text in found {
        assert!(!text.to_lowercase().contains("connection"), "{text}");
    }
    assert_eq!(vm["connections"]["heading"], "Sources");
    assert_eq!(nav_group(&vm["nav"], "sources")["heading"], "Sources");
}

fn empty_view() -> Value {
    view_of(
        &Settings::default(),
        &[],
        &[],
        &StoredSecrets::default(),
        &facts(),
    )
}

/// A store with every source kind added, built from the same pieces the
/// settings dump uses.
fn every_source_view() -> Value {
    let settings = Settings {
        neon_org_id: "org-abc".into(),
        vercel_team_id: "team-abc".into(),
        sentry_org_slug: "acme".into(),
        sentry_usage_enabled: true,
        azure_storage_account: "acmestorage".into(),
        azure_cost_container: "cost-exports".into(),
        actions_billing_org: "acme".into(),
        copilot_org_enabled: true,
        openclaw_gateway_url: "ws://gateway.invalid".into(),
        local_monitoring_enabled: true,
        service_health_enabled: true,
        claude_local_logs_enabled: true,
        codex_plan_usage_enabled: true,
        ..Settings::default()
    };
    let hosts = [Host::new("ubu-01", "100.100.100.100")];
    let accounts = crate::dump_accounts();
    let vendors = crate::dump_status_vendors();
    view(
        StoreSections {
            accounts: &accounts,
            vendors: &vendors,
            ..sections(&settings, &hosts, &[])
        },
        &StoredSecrets::default(),
        &facts(),
        CrashFacts::default(),
        no_updates(),
    )
}

fn group_kinds(vm: &Value, group: &Value) -> Vec<String> {
    group["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| {
            let row = vm["connections"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| &r["id"] == id)
                .expect("a group names a row that exists");
            row["kind"].as_str().unwrap().to_owned()
        })
        .collect()
}

/// The Sources list is painted under one heading per tile, in a fixed order,
/// each row once, and the flat `rows` agree with the painted order.
#[test]
fn sources_are_grouped_under_the_tile_they_feed_in_a_fixed_order() {
    let vm = every_source_view();
    let groups = vm["connections"]["groups"].as_array().unwrap();
    let headings: Vec<_> = groups
        .iter()
        .map(|g| g["heading"].as_str().unwrap())
        .collect();
    assert_eq!(
        headings,
        [
            "GitHub",
            "Machines",
            "Usage",
            "AI Usage",
            "Azure Cost",
            "Actions Billing",
            "Service Health",
            "OpenClaw"
        ]
    );
    let expected: [&[&str]; 8] = [
        &["account"],
        &["host", "local"],
        &["neon", "sentry", "vercel"],
        &["anthropic", "openai", "copilot"],
        &["azure"],
        &["actionsBilling"],
        &["services", "vendor"],
        &["openclaw"],
    ];
    for (group, wanted) in groups.iter().zip(expected) {
        let mut kinds = group_kinds(&vm, group);
        kinds.dedup();
        assert_eq!(kinds, wanted, "{}", group["heading"]);
    }
    let rows = vm["connections"]["rows"].as_array().unwrap();
    let grouped: Vec<&Value> = groups
        .iter()
        .flat_map(|g| g["rows"].as_array().unwrap())
        .collect();
    let flat: Vec<&Value> = rows.iter().map(|r| &r["id"]).collect();
    assert_eq!(grouped, flat, "every row is in exactly one group, in order");
    let summary = vm["connections"]["summary"].as_str().unwrap();
    assert!(
        summary.starts_with(&format!("{} configured", rows.len())),
        "{summary}"
    );
    assert_eq!(empty_view()["connections"]["groups"], json!([]));
}

/// A row whose kind no group names is kept: it is counted, so it must stay
/// on the page, after the grouped rows and under no heading.
#[test]
fn a_row_of_an_unknown_kind_is_kept_after_the_groups() {
    let row = |id: &str, kind: &str| json!({"id": id, "kind": kind});
    let input = vec![row("x", "mystery"), row("a", "account"), row("h", "host")];
    let (groups, rows) = group_rows(input.clone());
    assert_eq!(rows.len(), input.len());
    let ids: Vec<_> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["a", "h", "x"]);
    assert!(groups
        .iter()
        .all(|g| !g["rows"].as_array().unwrap().contains(&json!("x"))));
}

/// A row's group is fixed by its source's primary tile, not by which parts
/// are on: a Sentry with only Scheduled jobs on stays under Usage.
#[test]
fn a_sentry_with_only_scheduled_jobs_on_stays_under_usage() {
    let settings = Settings {
        sentry_org_slug: "acme".into(),
        sentry_crons_enabled: true,
        ..Settings::default()
    };
    let accounts = crate::dump_accounts();
    let stored = StoredSecrets {
        sentry: StoredKey::Stored,
        ..StoredSecrets::default()
    };
    let vm = view(
        StoreSections {
            accounts: &accounts,
            ..sections(&settings, &[], &[])
        },
        &stored,
        &facts(),
        CrashFacts::default(),
        no_updates(),
    );
    let groups = vm["connections"]["groups"].as_array().unwrap();
    let of = |kind: &str| {
        groups
            .iter()
            .find(|g| group_kinds(&vm, g).iter().any(|k| k == kind))
            .map(|g| g["id"].as_str().unwrap().to_owned())
    };
    assert_eq!(of("sentry").as_deref(), Some("usage"));
    assert_eq!(of("account").as_deref(), Some("ghWorkflows"));
    assert_eq!(row_of(&vm, "sentry").unwrap()["feeds"], "Scheduled jobs");
}

/// Each fails when a source or a tile is renamed or added without the group
/// table following.
#[test]
fn the_source_groups_cannot_drift_from_the_catalog_the_save_table_or_the_routes() {
    let vm = every_source_view();
    let group_of = |kind: &str| -> Vec<&str> {
        SOURCE_GROUPS
            .iter()
            .filter(|(_, kinds)| kinds.contains(&kind))
            .map(|(tile, _)| *tile)
            .collect()
    };
    for entry in vm["connections"]["catalog"].as_array().unwrap() {
        let kind = entry["kind"].as_str().unwrap();
        assert_eq!(group_of(kind).len(), 1, "{kind} is in exactly one group");
    }
    for spec in &store::source_save::SOURCES {
        assert_eq!(group_of(spec.kind), [spec.tile_source], "{}", spec.kind);
    }
    let data = store::StoreData::default();
    for (tile_source, kinds) in SOURCE_GROUPS {
        let route = connection_route(
            &ConnectionRoute {
                source: tile_source.into(),
                scope: "all".into(),
            },
            &data,
        );
        let listed: Vec<&str> = route["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k.as_str().unwrap())
            .collect();
        for kind in kinds {
            assert!(listed.contains(kind), "{tile_source} route lacks {kind}");
        }
        if tile_source != "ghWorkflows" {
            let title = crate::dashboard::SOURCES
                .iter()
                .find(|(id, _)| *id == tile_source)
                .map(|(_, title)| crate::dashboard::title_case(title))
                .expect("a group's tile source is a dashboard source");
            assert_eq!(group_heading(tile_source), title);
        }
    }
    assert_eq!(
        group_heading("ghWorkflows"),
        store::source_save::GITHUB_TITLE
    );
}
fn catalog_entry(vm: &Value, kind: &str) -> Value {
    vm["connections"]["catalog"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == kind)
        .cloned()
        .unwrap_or_else(|| panic!("{kind} is not in the catalog"))
}

fn part_ids(entry: &Value) -> Vec<&str> {
    entry["walk"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect()
}

fn row_of(vm: &Value, kind: &str) -> Option<Value> {
    vm["connections"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == kind)
        .cloned()
}

/// Copilot is three parts, and the two personal ones share its one key, the
/// personal token. The organization half owns none and reads Actions
/// billing's, which its summary says before the operator ticks it.
#[test]
fn copilot_is_three_parts_with_one_key_and_reads_the_billing_org() {
    let none = StoredSecrets::default();
    let fresh = view_of(&Settings::default(), &[], &[], &none, &facts());
    assert!(row_of(&fresh, "copilot").is_none(), "nothing is built in");
    let entry = catalog_entry(&fresh, "copilot");
    assert_eq!(entry["title"], "GitHub Copilot");
    assert_eq!(part_ids(&entry), ["org", "personal", "billed"]);
    let parts = entry["walk"]["parts"].as_array().unwrap();
    assert!(parts[0]["secret"].is_null(), "the org half owns no key");
    assert_eq!(
        parts[0]["summary"],
        "Needs Actions billing \u{2014} set it up first"
    );
    assert_eq!(parts[0]["on"], false);
    // The seat and what is billed to you share one token and one username,
    // so each part carries both and the steps ask them once.
    for part in &parts[1..] {
        assert!(!part["secret"].is_null());
        assert_eq!(part["inputs"][0]["id"], "username");
        assert_eq!(part["on"], false);
    }
    // What each part says it is, so a member is not sent hunting for a
    // permission that does not exist: the organization is the whole pool of
    // one you administer, read with Administration: Read; personal covers an
    // employer's seat and says its plan figure is from an undocumented endpoint.
    let said = |part: &Value| {
        format!(
            "{} {}",
            part["need"].as_str().unwrap(),
            part["help"].as_str().unwrap()
        )
    };
    let org_help = said(&parts[0]);
    assert!(parts[0]["need"]
        .as_str()
        .unwrap()
        .contains("Administration: Read"));
    assert!(org_help.contains("Administration: Read"));
    assert!(org_help.contains("administer"));
    assert!(org_help.contains("no permission named for billing or for Copilot"));
    assert!(org_help.contains("not your own usage"));
    assert!(org_help.contains("with the organization\u{2019}s login beneath it"));
    assert!(org_help.contains("every GitHub product billed in AI credits"));
    assert!(org_help.contains("Nothing new is stored"));
    // The seat asks for no permission it is not known to need: a token
    // whose owner is the employer, with none for Copilot or billing, reads
    // it. Plan: Read is Billed to you's alone, and that part says an
    // employer's seat has nothing billed to the person.
    let personal_help = said(&parts[1]);
    assert!(personal_help.contains("a seat an employer assigns you"));
    assert!(personal_help.contains("no permission named for Copilot"));
    assert!(!personal_help.contains("Plan: Read"));
    assert!(personal_help.contains("doesn\u{2019}t document"));
    assert_eq!(parts[1]["summary"], "Your plan or employer seat");
    let billed_help = said(&parts[2]);
    // The one permission leads Billed to you's step: it is what #839 keeps visible.
    assert!(parts[2]["need"]
        .as_str()
        .unwrap()
        .contains("User permissions \u{2192} Plan: Read"));
    assert!(billed_help.contains("User permissions \u{2192} Plan: Read"));
    assert!(billed_help.contains("your own account owns"));
    assert!(billed_help.contains("billed to the employer"));
    assert!(billed_help.contains("leave this off"));
    assert_eq!(parts[2]["title"], "Billed to you");
    assert_eq!(
        parts[2]["summary"],
        "Additional usage billed to your account"
    );
    assert!(row_of(&fresh, "copilot").is_none());
    // Actions billing's walk says its token's permission feeds Copilot too.
    let billing_part = catalog_entry(&fresh, "actionsBilling")["walk"]["parts"][0].clone();
    let billing = said(&billing_part);
    assert!(billing_part["need"]
        .as_str()
        .unwrap()
        .contains("Administration: Read"));
    assert!(billing.contains("Administration: Read"));
    assert!(billing.contains("Copilot"));

    let settings = Settings {
        actions_billing_org: "example-org".into(),
        copilot_org_enabled: true,
        ..Settings::default()
    };
    let stored = StoredSecrets {
        actions_billing: StoredKey::Stored,
        ..StoredSecrets::default()
    };
    let vm = view_of(&settings, &[], &[], &stored, &facts());
    let parts = catalog_entry(&vm, "copilot")["walk"]["parts"].clone();
    assert_eq!(parts[0]["on"], true);
    assert!(parts[0]["summary"]
        .as_str()
        .unwrap()
        .contains("example-org"));
    assert_eq!(parts[1]["on"], false);
    let row = row_of(&vm, "copilot").expect("an org part on is a source");
    assert_eq!(row["status"]["text"], "Configured");
    assert_eq!(row["feeds"], "Organization");

    // Actions billing gone: the half is still on, and the row says why it
    // cannot be read.
    let vm = view_of(&settings, &[], &[], &none, &facts());
    let row = row_of(&vm, "copilot").expect("row");
    assert_eq!(row["status"]["text"], "Needs Actions billing");
    assert_eq!(row["status"]["attention"], true);

    // The personal token alone is a source too, and its row names which
    // of the two parts it feeds: the token cannot say.
    let stored = StoredSecrets {
        copilot_personal: StoredKey::Stored,
        ..StoredSecrets::default()
    };
    for (seat, billing, feeds) in [
        (true, false, "Personal"),
        (false, true, "Billed to you"),
        (true, true, "Personal \u{b7} Billed to you"),
        (false, false, "No part picked"),
    ] {
        let settings = Settings {
            copilot_username: "example-user".into(),
            copilot_seat_enabled: seat,
            copilot_personal_billing_enabled: billing,
            ..Settings::default()
        };
        let vm = view_of(&settings, &[], &[], &stored, &facts());
        let row = row_of(&vm, "copilot").expect("a stored token is a source");
        assert_eq!(row["feeds"], feeds);
        assert_eq!(row["status"]["text"], "Configured");
        let entry = catalog_entry(&vm, "copilot");
        let parts = entry["walk"]["parts"].clone();
        assert_eq!(parts[1]["on"], seat, "{feeds}");
        assert_eq!(parts[2]["on"], billing, "{feeds}");
        assert_eq!(
            parts[2]["summary"],
            "Additional usage billed to example-user"
        );
    }

    // A flag on with no token is not a part on: the token is what reads.
    let settings = Settings {
        copilot_seat_enabled: true,
        copilot_personal_billing_enabled: true,
        ..Settings::default()
    };
    let vm = view_of(&settings, &[], &[], &none, &facts());
    assert!(row_of(&vm, "copilot").is_none());
    let entry = catalog_entry(&vm, "copilot");
    assert_eq!(entry["walk"]["parts"][1]["on"], false);
    assert_eq!(entry["walk"]["parts"][2]["on"], false);

    // A store that won't answer is one entry, whichever parts are on.
    let unread = StoredSecrets {
        copilot_personal: StoredKey::Unread,
        ..StoredSecrets::default()
    };
    let vm = view_of(&settings, &[], &[], &unread, &facts());
    let row = row_of(&vm, "copilot").expect("row");
    assert_eq!(row["feeds"], "Personal token not read");
}

/// The organization part is blocked, with the action to unblock it, only
/// while Actions billing is known to be missing; an unreadable store is
/// unknown, and `Requires` still refuses at Finish if it truly is.
#[test]
fn copilot_org_part_is_blocked_by_actions_billing_only_while_it_is_missing() {
    let org_of = |settings: &Settings, stored: &StoredSecrets| {
        let vm = view_of(settings, &[], &[], stored, &facts());
        catalog_entry(&vm, "copilot")["walk"]["parts"][0].clone()
    };
    let org_set = Settings {
        actions_billing_org: "example-org".into(),
        ..Settings::default()
    };
    let stored = |key| StoredSecrets {
        actions_billing: key,
        ..StoredSecrets::default()
    };
    for (settings, secrets, why) in [
        (Settings::default(), stored(StoredKey::Absent), "neither"),
        (
            Settings::default(),
            stored(StoredKey::Stored),
            "no organization",
        ),
        (org_set.clone(), stored(StoredKey::Absent), "no token"),
    ] {
        let org = org_of(&settings, &secrets);
        assert_eq!(org["blockedBy"]["kind"], "actionsBilling", "{why}");
        assert!(
            !org["blockedBy"]["label"].as_str().unwrap().is_empty(),
            "{why}"
        );
    }
    for key in [StoredKey::Stored, StoredKey::Unread] {
        let org = org_of(&org_set, &stored(key));
        assert!(org.get("blockedBy").is_none(), "{key:?} is not blocked");
    }
    let org = org_of(&Settings::default(), &stored(StoredKey::Unread));
    assert_eq!(
        org["blockedBy"]["kind"], "actionsBilling",
        "no organization"
    );
}

fn azure_view(settings: &Settings) -> Value {
    view_of(settings, &[], &[], &StoredSecrets::default(), &facts())
}

/// Azure Cost holds no credential, so a part exists exactly when its values
/// are saved, and a fresh store has neither.
#[test]
fn azure_cost_has_two_parts_with_no_key_and_each_is_on_only_when_saved() {
    let fresh = azure_view(&Settings::default());
    assert!(row_of(&fresh, "azure").is_none(), "no source is built in");
    let entry = catalog_entry(&fresh, "azure");
    assert_eq!(part_ids(&entry), ["export", "budget"]);
    for part in entry["walk"]["parts"].as_array().unwrap() {
        assert_eq!(part["on"], false);
        assert!(
            part["secret"].is_null(),
            "the az CLI session signs each read"
        );
    }

    let saved = Settings {
        azure_storage_account: "acmestorage".into(),
        azure_cost_container: "cost-exports".into(),
        ..Settings::default()
    };
    let parts = catalog_entry(&azure_view(&saved), "azure")["walk"]["parts"].clone();
    assert_eq!(parts[0]["on"], true);
    assert_eq!(parts[1]["on"], false);
    assert_eq!(parts[1]["inputs"][0]["value"], "", "zero is no budget");
    let row = row_of(&azure_view(&saved), "azure").unwrap();
    assert_eq!(row["status"]["text"], "Uses Azure CLI");
    assert_eq!(row["status"]["attention"], false);
}

/// A token stored with the input beside it still empty is a row that names the
/// empty input, in Rust's words, and still needs attention.
#[test]
fn a_token_without_its_org_slug_or_org_says_which_input_is_missing() {
    let sentry = StoredSecrets {
        sentry: StoredKey::Stored,
        ..StoredSecrets::default()
    };
    let vm = view_of(&Settings::default(), &[], &[], &sentry, &facts());
    let row = row_of(&vm, "sentry").expect("a stored token is a source");
    assert_eq!(row["status"]["text"], "Organization slug needed");
    assert_eq!(row["status"]["attention"], true);

    let billing = StoredSecrets {
        actions_billing: StoredKey::Stored,
        ..StoredSecrets::default()
    };
    let vm = view_of(&Settings::default(), &[], &[], &billing, &facts());
    let row = row_of(&vm, "actionsBilling").expect("a stored token is a source");
    assert_eq!(row["status"]["text"], "Organization needed");
    assert_eq!(row["status"]["attention"], true);
}

/// A budget with no export to read, or half an export, is a source that
/// exists and is not finished: its row says so.
#[test]
fn a_budget_alone_or_half_an_export_is_a_row_that_needs_attention() {
    for settings in [
        Settings {
            azure_monthly_budget_usd: 100.0,
            ..Settings::default()
        },
        Settings {
            azure_storage_account: "acmestorage".into(),
            ..Settings::default()
        },
    ] {
        let vm = azure_view(&settings);
        let row = row_of(&vm, "azure").expect("saved values are a source");
        assert_eq!(row["status"]["text"], "Cost export needed");
        assert_eq!(row["status"]["attention"], true);
    }
    let budget_only = catalog_entry(
        &azure_view(&Settings {
            azure_monthly_budget_usd: 100.0,
            ..Settings::default()
        }),
        "azure",
    );
    assert_eq!(budget_only["walk"]["parts"][1]["on"], true);
    assert_eq!(budget_only["walk"]["parts"][1]["inputs"][0]["value"], "100");
    assert_eq!(budget_only["walk"]["parts"][0]["on"], false);
}

/// No source is built in: a new store has none, and each one is in Add
/// source like any other.
#[test]
fn every_source_is_added_from_the_catalog() {
    let vm = empty_view();
    assert!(vm["connections"].get("automaticHeading").is_none());
    for kind in ["local", "anthropic", "openai", "services"] {
        assert!(row_of(&vm, kind).is_none(), "{kind}");
        catalog_entry(&vm, kind);
    }
}

fn this_machine_view(monitoring: bool, paused: bool) -> Value {
    let settings = Settings {
        local_monitoring_enabled: monitoring,
        local_source_paused: paused,
        ..Settings::default()
    };
    view_of(&settings, &[], &[], &StoredSecrets::default(), &facts())
}

/// #873: a paused This machine is a row that stays, in the words a paused
/// host's row uses, and its editor is handed the toggle's state and help.
#[test]
fn a_paused_this_machine_is_a_row_reading_paused_and_not_enabled() {
    let vm = this_machine_view(false, true);
    let row = row_of(&vm, "local").expect("paused is still added");
    assert_eq!(row["status"]["text"], "Paused");
    assert_eq!(row["status"]["attention"], false);
    assert_eq!(row["enabled"], false);
    assert_eq!(row["help"], local_help());

    let on = row_of(&this_machine_view(true, false), "local").unwrap();
    assert_eq!(on["status"]["text"], "Configured");
    assert_eq!(on["enabled"], true);
    assert_eq!(
        on["help"],
        local_entry(&Settings::default(), &[])["walk"]["parts"][0]["help"]
    );
}

#[test]
fn a_paused_this_machine_is_still_added_and_removal_names_the_toggle() {
    let vm = this_machine_view(false, true);
    assert!(row_of(&vm, "local").is_some());
    let paused = catalog_entry(&vm, "local");
    assert_eq!(paused["walk"]["parts"][0]["on"], false);
    let help = paused["walk"]["removeHelp"].as_str().unwrap();
    assert!(help.contains(MONITOR_LABEL), "{help}");
    assert!(help.contains("hidden volumes"), "{help}");
    assert!(help.contains("alert override"), "{help}");
    assert!(row_of(&empty_view(), "local").is_none());
}

/// The steps follow what the operator picks, and each vendor offers only
/// what it has.
#[test]
fn each_source_offers_its_own_parts_to_pick_from() {
    let vm = empty_view();
    assert_eq!(
        part_ids(&catalog_entry(&vm, "anthropic")),
        ["api", "subscription", "local"]
    );
    assert_eq!(
        part_ids(&catalog_entry(&vm, "openai")),
        ["api", "subscription"]
    );
    assert_eq!(part_ids(&catalog_entry(&vm, "local")), ["local"]);
    assert_eq!(part_ids(&catalog_entry(&vm, "services")), ["services"]);
}

#[test]
fn a_source_with_any_part_on_is_an_ordinary_row_naming_those_parts() {
    let settings = Settings {
        claude_plan_usage_enabled: true,
        ..Settings::default()
    };
    let vm = view_of(&settings, &[], &[], &StoredSecrets::default(), &facts());
    let row = row_of(&vm, "anthropic").expect("a row");
    assert_eq!(row["feeds"], "Plan limits");
    assert_eq!(row["status"]["text"], "Configured");
    assert!(row["entityId"].is_null());
    assert!(row_of(&vm, "openai").is_none());

    let settings = Settings {
        claude_plan_usage_enabled: true,
        claude_local_logs_enabled: true,
        ..Settings::default()
    };
    let stored = StoredSecrets {
        anthropic_admin: StoredKey::Stored,
        openai_admin: StoredKey::Stored,
        ..StoredSecrets::default()
    };
    let vm = view_of(&settings, &[], &[], &stored, &facts());
    assert_eq!(
        row_of(&vm, "anthropic").unwrap()["feeds"],
        "API key \u{b7} Plan limits \u{b7} Local usage"
    );
    assert_eq!(row_of(&vm, "openai").unwrap()["feeds"], "API key");
}

#[test]
fn this_machine_and_service_health_are_rows_once_added() {
    let settings = Settings {
        local_monitoring_enabled: true,
        service_health_enabled: true,
        ..Settings::default()
    };
    let vm = view_of(&settings, &[], &[], &StoredSecrets::default(), &facts());
    assert_eq!(row_of(&vm, "local").unwrap()["title"], "This machine");
    assert_eq!(row_of(&vm, "services").unwrap()["title"], "Service health");
}

/// A store that won't answer is not "no key". A source whose one part is
/// the key stays a row that says so, and its key step stays ticked, so
/// Finish leaves the key alone rather than being refused for removing it.
#[test]
fn an_admin_key_the_store_would_not_read_keeps_its_row_and_its_tick() {
    let stored = StoredSecrets {
        anthropic_admin: StoredKey::Unread,
        ..StoredSecrets::default()
    };
    let vm = view_of(&Settings::default(), &[], &[], &stored, &facts());

    let row = row_of(&vm, "anthropic").expect("the row stays");
    assert_eq!(row["feeds"], "API key not read");
    assert_eq!(row["status"]["attention"], true);
    assert!(row_of(&vm, "openai").is_none(), "an observed absence");

    let part = &catalog_entry(&vm, "anthropic")["walk"]["parts"][0];
    assert_eq!(part["on"], true);
    assert_eq!(part["secret"]["stored"], true);
    assert!(part["secret"]["storedLabel"]
        .as_str()
        .unwrap()
        .contains("credential store"));
}

/// The steps the catalog draws and the save table that applies them are two
/// lists, and a part or input in one and not the other is a step whose
/// Finish drops what was typed, or a save that waits for a step never drawn.
#[test]
fn every_walk_in_the_catalog_matches_its_row_in_the_save_table() {
    let vm = empty_view();
    for spec in &store::source_save::SOURCES {
        let entry = catalog_entry(&vm, spec.kind);
        let wanted: Vec<_> = spec.parts.iter().map(|part| part.id).collect();
        assert_eq!(part_ids(&entry), wanted, "{}", spec.kind);
        for (drawn, part) in entry["walk"]["parts"]
            .as_array()
            .unwrap()
            .iter()
            .zip(spec.parts)
        {
            let inputs: Vec<_> = drawn["inputs"]
                .as_array()
                .map(|inputs| {
                    inputs
                        .iter()
                        .map(|i| {
                            (
                                i["id"].as_str().unwrap(),
                                i["number"].as_bool().unwrap(),
                                i["advanced"].as_bool().unwrap(),
                                i["required"].as_str(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let saved: Vec<_> = part
                .inputs
                .iter()
                .map(|input| (input.id, input.number, input.advanced, input.required))
                .collect();
            assert_eq!(inputs, saved, "{} {}", spec.kind, part.id);
            if let Some(key) = &part.key {
                assert_eq!(
                    drawn["secret"]["missing"].as_str(),
                    (!key.optional).then_some(key.missing),
                    "{} {}",
                    spec.kind,
                    part.id
                );
            }
            assert_eq!(
                !drawn["secret"].is_null(),
                part.key.is_some(),
                "{} {}",
                spec.kind,
                part.id
            );
        }
    }
}

/// An existing account's steps are built apart from the catalog's, so the
/// sentences Next refuses with are pinned on them too: without
/// `secret.missing` a blank key passes Next, and without the name's
/// `required` the early Finish is offered with a blank name.
#[test]
fn an_existing_accounts_walk_carries_the_save_tables_sentences() {
    let spec = store::source_save::spec("account").expect("the account source");
    for key in [StoredKey::Absent, StoredKey::Stored] {
        let walk = account_walk(Some(&account("work")), key, None, &[]);
        let token = &walk["parts"][0];
        assert_eq!(
            token["secret"]["missing"].as_str(),
            spec.parts[0].key.as_ref().map(|key| key.missing)
        );
        assert_eq!(
            token["inputs"][0]["required"].as_str(),
            Some(store::accounts::NAME_REQUIRED)
        );
        assert_eq!(
            token["inputs"][0]["required"].as_str(),
            spec.parts[0].inputs[0].required
        );
    }
}

/// The account's page changes its organizations one at a time. A form that
/// carried the list too would put back one dropped since it was opened, so only
/// the steps that create an account ask for it.
#[test]
fn a_saved_accounts_form_carries_no_organizations() {
    let mut saved = account("work");
    saved.orgs = Some(vec!["acme".to_owned()]);
    let walk = account_walk(Some(&saved), StoredKey::Stored, None, &[]);
    assert!(walk["parts"][1]["inputs"].is_null());
    assert!(!walk.to_string().contains("acme"));
    let new = account_walk(None, StoredKey::Absent, None, &[]);
    assert_eq!(new["parts"][1]["inputs"][0]["id"], "orgs");
}

/// The status every row shows for a store that would not answer, from one
/// definition.
#[test]
fn every_key_the_store_would_not_read_paints_the_one_not_read_status() {
    assert_eq!(row_status_not_read(), row_status("Not read", true));
    let stored = StoredSecrets {
        neon: StoredKey::Unread,
        sentry: StoredKey::Unread,
        vercel: StoredKey::Unread,
        anthropic_admin: StoredKey::Unread,
        openai_admin: StoredKey::Unread,
        ..StoredSecrets::default()
    };
    let (settings, hosts, repos, _) = sample();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    for kind in ["neon", "sentry", "vercel", "anthropic", "openai"] {
        let row = vm["connections"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == kind)
            .unwrap_or_else(|| panic!("{kind} must stay a row"));
        assert_eq!(row["status"], row_status_not_read(), "{kind}");
    }
}

/// A host's Sources row: stored is Configured, a store that would not
/// answer is Not read (never "Token needed"), absent is Token needed.
#[test]
fn a_hosts_sources_row_does_not_call_an_unread_token_missing() {
    let stored_host = Host::new("lab-a", "100.64.0.1");
    let unread_host = Host::new("lab-b", "100.64.0.2");
    let absent_host = Host::new("lab-c", "100.64.0.3");
    let hosts = [
        stored_host.clone(),
        unread_host.clone(),
        absent_host.clone(),
    ];
    let stored = StoredSecrets {
        hosts: [stored_host.id].into_iter().collect(),
        hosts_unread: [unread_host.id].into_iter().collect(),
        ..StoredSecrets::default()
    };
    let (settings, _, repos, _) = sample();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    let status = |host: &Host| {
        vm["connections"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == json!(format!("host:{}", host.id)))
            .unwrap_or_else(|| panic!("{} must be a row", host.name))["status"]
            .clone()
    };
    assert_eq!(status(&stored_host), row_status("Configured", false));
    assert_eq!(status(&unread_host), row_status_not_read());
    assert_eq!(status(&absent_host), row_status("Token needed", true));
}

/// An unread bearer token is neither "a token is stored" nor "no token" on
/// the gateway step: it says the store did not answer, and that leaving the
/// field empty keeps whatever it holds.
#[test]
fn openclaws_token_field_claims_neither_a_token_nor_its_absence_when_unread() {
    let (settings, hosts, repos, _) = sample();
    let secret = |key: StoredKey| {
        let stored = StoredSecrets {
            openclaw: key,
            ..StoredSecrets::default()
        };
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        walk_part_of(&vm, "openclaw", "gateway")["secret"].clone()
    };
    let unread = secret(StoredKey::Unread);
    assert!(unread["storedLabel"]
        .as_str()
        .is_some_and(|label| label.contains("didn\u{2019}t answer")));
    let stored = secret(StoredKey::Stored);
    assert_eq!(stored["stored"], json!(true));
    assert_eq!(
        stored["storedLabel"],
        json!("A token is stored. Leave this empty to keep it.")
    );
    assert_eq!(secret(StoredKey::Absent)["stored"], json!(false));
}

/// OpenClaw is on the steps (#867): one `gateway` part with a required URL
/// and an optional bearer token, a tile offer, and the requirement on the
/// part's own help (above the URL field) rather than on the token's.
#[test]
fn openclaw_has_steps_with_a_required_url_an_optional_token_and_the_requirement_on_the_part() {
    let (mut settings, hosts, repos, stored) = sample();
    settings.openclaw_gateway_url = "ws://gateway.invalid".into();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    let entry = catalog_entry(&vm, "openclaw");
    assert_eq!(part_ids(&entry), ["gateway"]);
    assert_eq!(
        entry["walk"]["tile"]["source"],
        json!("openclawAgents"),
        "it offers the OpenClaw tile"
    );
    assert_eq!(
        entry["walk"]["tile"]["label"],
        json!("Add an OpenClaw tile")
    );
    assert_eq!(entry["walk"]["checkable"], json!(false));
    let part = &entry["walk"]["parts"][0];
    let inputs = part["inputs"].as_array().unwrap();
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0]["id"], json!("gatewayUrl"));
    assert_eq!(
        inputs[0]["required"],
        json!("Enter the gateway\u{2019}s ws:// or wss:// address."),
        "the URL's refusal is the save table's own sentence"
    );
    assert!(part["secret"].is_object(), "the bearer token is asked");
    assert!(
        part["secret"]["missing"].is_null(),
        "an optional token has no sentence refusing its absence"
    );
    assert!(part["help"]
        .as_str()
        .is_some_and(|help| help.contains("controlUi.allowedOrigins")));
    assert!(part["secret"]["help"]
        .as_str()
        .is_some_and(|help| !help.contains("allowedOrigins") && !help.contains("pairing")));
    assert!(part["secret"]["help"]
        .as_str()
        .is_some_and(|help| help.contains("A blank field keeps the saved token")));
    // The same steps open from a configured source's row.
    let row = row_of(&vm, "openclaw").expect("a saved URL is a row");
    assert_eq!(row["kind"], json!("openclaw"));
    assert_eq!(part["on"], json!(true));
    assert_eq!(
        part["inputs"][0]["value"],
        json!(settings.openclaw_gateway_url)
    );
}

/// The Forget control and the reuse warning are Rust's words, and the steps
/// show them only while `secret.stored` says a token is there (#911).
#[test]
fn openclaws_forget_control_and_reuse_warning_are_rusts_words_beside_the_stored_badge() {
    let (settings, hosts, repos, mut stored) = sample();
    for (key, there) in [(StoredKey::Absent, false), (StoredKey::Stored, true)] {
        stored.openclaw = key;
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        let secret = walk_part_of(&vm, "openclaw", "gateway")["secret"].clone();
        assert_eq!(secret["stored"], json!(there));
        assert_eq!(secret["forget"]["label"], json!("Forget the saved token"));
        assert_eq!(
            secret["reuse"]["warning"],
            json!(store::source_save::OPENCLAW_REUSE_WARNING)
        );
        assert_eq!(
            secret["reuse"]["label"],
            json!(store::source_save::OPENCLAW_REUSE_LABEL)
        );
    }
}

/// With no gateway URL saved, the bearer token alone keeps OpenClaw's row;
/// a store that won't answer must not read as "no token".
#[test]
fn openclaw_with_an_unreadable_keychain_and_no_url_reads_not_read() {
    let (mut settings, hosts, repos, mut stored) = sample();
    settings.openclaw_gateway_url.clear();
    let row_of = |stored: &StoredSecrets| {
        view_of(&settings, &hosts, &repos, stored, &facts())["connections"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "openclaw")
            .cloned()
    };
    stored.openclaw = StoredKey::Absent;
    assert!(row_of(&stored).is_none(), "no URL and no token is no row");
    stored.openclaw = StoredKey::Unread;
    let row = row_of(&stored).expect("an unread token may be there");
    assert_eq!(row["status"], row_status_not_read());
    stored.openclaw = StoredKey::Stored;
    let row = row_of(&stored).expect("a stored token keeps the row");
    assert_ne!(row["status"], row_status_not_read());
}

#[test]
fn sentry_with_an_unreadable_keychain_stays_a_row_even_with_no_slug() {
    let (mut settings, hosts, repos, mut stored) = sample();
    settings.sentry_org_slug.clear();
    stored.sentry = StoredKey::Unread;
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    let row = vm["connections"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "sentry")
        .expect("a store that won't answer says nothing about whether Sentry exists");
    assert_eq!(row["status"]["text"], "Not read");
    assert_eq!(row["status"]["attention"], true);

    let part = &catalog_entry(&vm, "sentry")["walk"]["parts"][0];
    assert_eq!(part["on"], true, "an unticked part would remove a key");
    assert_eq!(part["secret"]["stored"], true);
    assert!(part["secret"]["storedLabel"]
        .as_str()
        .unwrap()
        .contains("didn\u{2019}t answer"));
}

/// Sentry is two parts over one token and one slug, each with its own tile;
/// a store written before the parts keeps both on, and a Sentry that was
/// never set up shows neither on.
#[test]
fn sentry_is_two_parts_over_one_token_that_read_back_what_is_on() {
    let (mut settings, hosts, repos, stored) = sample();
    settings.sentry_crons_enabled = false;
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    let walk = &catalog_entry(&vm, "sentry")["walk"];
    assert_eq!(walk["parts"][0]["id"], "usage");
    assert_eq!(walk["parts"][1]["id"], "crons");
    assert_eq!(walk["parts"][0]["on"], true);
    assert_eq!(walk["parts"][1]["on"], false);
    assert_eq!(walk["parts"][0]["tile"]["source"], "usage");
    assert_eq!(walk["parts"][1]["tile"]["source"], "sentryCrons");
    assert_eq!(walk["parts"][1]["tile"]["present"], false);
    let row = vm["connections"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "sentry")
        .unwrap();
    assert_eq!(row["feeds"], "Usage");

    let fresh = Settings {
        sentry_usage_enabled: true,
        sentry_crons_enabled: true,
        ..Settings::default()
    };
    let vm = view_of(&fresh, &hosts, &repos, &StoredSecrets::default(), &facts());
    assert!(vm["connections"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["kind"] != "sentry"));
    let walk = &catalog_entry(&vm, "sentry")["walk"];
    assert_eq!(walk["parts"][0]["on"], false);
    assert_eq!(walk["parts"][1]["on"], false);
}

/// A stored token (or slug) with both parts off is still an added source: its
/// steps must offer Remove, which they only do for one that is added.
#[test]
fn a_sentry_token_with_both_parts_off_is_still_an_added_source() {
    let off = Settings::default();
    for (key, slug, added) in [
        (StoredKey::Stored, "", true),
        (StoredKey::Unread, "", true),
        (StoredKey::Absent, "acme", true),
        (StoredKey::Absent, "", false),
    ] {
        let settings = Settings {
            sentry_org_slug: slug.into(),
            ..off.clone()
        };
        let stored = StoredSecrets {
            sentry: key,
            ..StoredSecrets::default()
        };
        let vm = view_of(&settings, &[], &[], &stored, &facts());
        let walk = &catalog_entry(&vm, "sentry")["walk"];
        assert_eq!(row_of(&vm, "sentry").is_some(), added, "{key:?} {slug:?}");
        assert_eq!(walk["parts"][0]["on"], false);
        assert_eq!(walk["parts"][1]["on"], false);
    }
}

/// A keychain that won't answer is not "no key": the source stays added,
/// the step says it didn't answer, and Finish needs no typed key.
#[test]
fn neon_and_vercel_with_an_unreadable_keychain_keep_the_source_and_its_key() {
    let stored = StoredSecrets {
        neon: StoredKey::Unread,
        vercel: StoredKey::Unread,
        ..StoredSecrets::default()
    };
    let vm = view_of(&Settings::default(), &[], &[], &stored, &facts());
    for kind in ["neon", "vercel"] {
        let part = &catalog_entry(&vm, kind)["walk"]["parts"][0];
        assert_eq!(part["on"], true, "{kind}");
        assert_eq!(part["secret"]["stored"], true, "{kind}");
        assert!(
            part["secret"]["storedLabel"]
                .as_str()
                .unwrap()
                .contains("didn\u{2019}t answer"),
            "{kind}"
        );
        let row = row_of(&vm, kind).unwrap_or_else(|| panic!("{kind} stays a row"));
        assert_eq!(row["status"]["text"], "Not read", "{kind}");
        assert_eq!(row["status"]["attention"], true, "{kind}");
    }
}

/// Neon and Vercel are one part each, so their steps skip the question; the
/// current organization or team, and whether a key exists, read back.
#[test]
fn neon_and_vercel_read_back_their_ids_and_only_whether_a_key_exists() {
    let settings = Settings {
        neon_org_id: "org-1".into(),
        neon_usd_per_cu_hour: 0.106,
        vercel_team_id: "team_1".into(),
        ..Settings::default()
    };
    let stored = StoredSecrets {
        neon: StoredKey::Stored,
        ..StoredSecrets::default()
    };
    let vm = view_of(&settings, &[], &[], &stored, &facts());
    let neon = &catalog_entry(&vm, "neon")["walk"]["parts"][0];
    assert_eq!(neon["on"], true);
    assert_eq!(neon["secret"]["stored"], true);
    assert_eq!(neon["inputs"][0]["value"], "org-1");
    assert_eq!(neon["inputs"][1]["value"], "0.106");
    assert_eq!(neon["inputs"][2]["value"], "");
    let vercel = &catalog_entry(&vm, "vercel")["walk"]["parts"][0];
    assert_eq!(vercel["on"], true, "a team with no token is half made");
    assert_eq!(vercel["secret"]["stored"], false);
    assert_eq!(vercel["inputs"][0]["value"], "team_1");
    assert_eq!(
        catalog_entry(&vm, "neon")["walk"]["tile"]["label"],
        "Add a Usage tile"
    );

    let vm = empty_view();
    for kind in ["neon", "vercel"] {
        let part = &catalog_entry(&vm, kind)["walk"]["parts"][0];
        assert_eq!(part["on"], false, "{kind}");
        assert_eq!(part["secret"]["stored"], false, "{kind}");
    }
}

/// Reopening a source shows what it has, without showing the key.
#[test]
fn a_walk_reads_back_the_current_choices_and_only_whether_a_key_exists() {
    let settings = Settings {
        claude_plan_usage_enabled: true,
        ..Settings::default()
    };
    let stored = StoredSecrets {
        anthropic_admin: StoredKey::Stored,
        ..StoredSecrets::default()
    };
    let vm = view_of(&settings, &[], &[], &stored, &facts());
    let entry = catalog_entry(&vm, "anthropic");
    let parts = entry["walk"]["parts"].as_array().unwrap();
    assert_eq!(parts[0]["on"], true);
    assert_eq!(parts[0]["secret"]["stored"], true);
    assert_eq!(parts[1]["on"], true);
    assert_eq!(
        parts[1]["status"],
        "On. Reads Claude Code's sign-in every 15 minutes, and checks its account every minute."
    );
    assert_eq!(parts[2]["on"], false);
}

/// The likely mistake is an ordinary API key, so the step says which kind.
#[test]
fn the_key_step_names_the_kind_of_key_it_needs() {
    let vm = empty_view();
    for kind in ["anthropic", "openai"] {
        let entry = catalog_entry(&vm, kind);
        let part = &entry["walk"]["parts"][0];
        let help = format!(
            "{} {}",
            part["need"].as_str().unwrap(),
            part["help"].as_str().unwrap()
        );
        assert!(
            part["need"].as_str().unwrap().contains("Admin API key"),
            "{kind}"
        );
        assert!(help.contains("Admin API key"), "{kind}: {help}");
        assert!(help.contains("ordinary API key"), "{kind}: {help}");
    }
}

/// Each step leads with one line, its requirement (#826): a part that asks
/// for a credential or has a prerequisite carries a `need` of one short
/// sentence, `help` does not say it again, and a part with neither has no
/// `need` key at all.
#[test]
fn every_step_with_a_credential_or_prerequisite_leads_with_one_line() {
    let vm = empty_view();
    // The parts that ask for nothing and need nothing: absent, not empty.
    let needless = [
        ("local", "local"),
        ("services", "services"),
        ("anthropic", "local"),
        ("azure", "budget"),
    ];
    let mut seen = 0;
    for entry in vm["connections"]["catalog"].as_array().unwrap() {
        let kind = entry["kind"].as_str().unwrap();
        for part in entry["walk"]["parts"].as_array().into_iter().flatten() {
            let id = part["id"].as_str().unwrap();
            let at = format!("{kind}/{id}");
            if needless.contains(&(kind, id)) {
                assert!(part.get("need").is_none(), "{at} has a need");
                assert!(part["secret"].is_null(), "{at}");
                continue;
            }
            let need = part["need"]
                .as_str()
                .unwrap_or_else(|| panic!("{at} has no need"));
            assert!(!need.is_empty(), "{at}");
            assert!(need.ends_with('.'), "{at}: {need}");
            assert!(
                !need.contains(". "),
                "{at} is more than one sentence: {need}"
            );
            assert!(need.split_whitespace().count() <= 30, "{at}: {need}");
            assert!(
                !part["help"].as_str().unwrap().contains(need),
                "{at} says its need twice"
            );
            seen += 1;
        }
    }
    // Every part but the four above, so a new part cannot skip the rule.
    assert_eq!(seen, 17);
}

fn tile(id: &str, title: &str, source: &str) -> OverviewTile {
    OverviewTile {
        id: id.to_owned(),
        title: title.to_owned(),
        source: source.to_owned(),
        hidden: false,
    }
}

/// The Sources payload for `settings`, `accounts` and `stored`, with `tiles`
/// on the overview.
fn view_with_tiles(
    settings: &Settings,
    accounts: &[VendorAccount],
    stored: &StoredSecrets,
    tiles: &[OverviewTile],
) -> Value {
    view(
        StoreSections {
            tiles,
            accounts,
            ..sections(settings, &[], &[])
        },
        stored,
        &facts(),
        CrashFacts::default(),
        no_updates(),
    )
}

/// #834: a removal names the tiles only this source feeds, in Rust's words.
#[test]
fn a_walk_names_the_tiles_a_removal_could_take_and_says_so_in_rusts_words() {
    let tiles = [tile("added-usage-1", "Usage", "usage")];
    let vm = view_with_tiles(&Settings::default(), &[], &StoredSecrets::default(), &tiles);
    let labels = &vm["connections"]["walkLabels"];
    assert_eq!(labels["removeHelp"], "This removes the source.");
    assert_eq!(labels["removeTiles"], "Also remove {tiles}");
    assert_eq!(labels["removeTilesJoin"], " and ");
    let walk = catalog_entry(&vm, "neon")["walk"].clone();
    assert_eq!(
        walk["removeTiles"],
        json!([{
            "id": "added-usage-1", "title": "Usage", "source": "usage",
            "noun": "the Usage tile",
        }])
    );
    assert!(walk["removeKeeps"].is_null());
    // Sentry's parts feed two tile sources, and only the one that exists is named.
    let sentry = catalog_entry(&vm, "sentry")["walk"].clone();
    assert_eq!(sentry["removeTiles"].as_array().unwrap().len(), 1);
}

#[test]
fn a_walk_lists_no_candidate_when_no_tile_exists_and_says_why() {
    let vm = view_with_tiles(
        &Settings::default(),
        &[],
        &StoredSecrets::default(),
        &[tile("overview-hosts", "Machines", "hosts")],
    );
    let walk = catalog_entry(&vm, "neon")["walk"].clone();
    assert_eq!(walk["removeTiles"], json!([]));
    assert_eq!(walk["removeKeeps"], "It has no tile on the overview.");
}

#[test]
fn a_tile_another_source_still_feeds_is_not_offered_and_the_step_says_it_stays() {
    let settings = Settings {
        vercel_team_id: "team_x".to_owned(),
        ..Settings::default()
    };
    let vm = view_with_tiles(
        &settings,
        &[],
        &StoredSecrets::default(),
        &[tile("added-usage-1", "Usage", "usage")],
    );
    // Vercel is set up and feeds Usage, so Neon's removal leaves it alone.
    let walk = catalog_entry(&vm, "neon")["walk"].clone();
    assert_eq!(walk["removeTiles"], json!([]));
    assert_eq!(
        walk["removeKeeps"],
        "Its tile stays on the overview, because another source still feeds it."
    );
    // Vercel is the last one feeding it, so its removal offers the tile.
    let vercel = catalog_entry(&vm, "vercel")["walk"].clone();
    assert_eq!(vercel["removeTiles"].as_array().unwrap().len(), 1);
}

#[test]
fn an_account_row_offers_the_tiles_only_when_it_is_the_last_account() {
    let work = VendorAccount::new(VendorKind::GitHub, "work", "vendor-work");
    let personal = VendorAccount::new(VendorKind::GitHub, "personal", "vendor-personal");
    let tiles = [
        tile("overview-ghWorkflows", "GitHub Repos", "ghWorkflows"),
        tile("overview-ghRunners", "GitHub Runners", "ghRunners"),
    ];
    let stored = StoredSecrets::default();
    let vm = view_with_tiles(
        &Settings::default(),
        &[work.clone(), personal.clone()],
        &stored,
        &tiles,
    );
    for row in vm["connections"]["rows"].as_array().unwrap() {
        assert_eq!(row["walk"]["removeTiles"], json!([]), "{}", row["id"]);
        assert_eq!(
            row["walk"]["removeKeeps"],
            "Its tiles stay on the overview, because another source still feeds them.",
            "two tiles stay, so the sentence is plural"
        );
    }
    let vm = view_with_tiles(&Settings::default(), &[work], &stored, &tiles);
    let row = row_of(&vm, "account").unwrap();
    let ids: Vec<_> = row["walk"]["removeTiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tile| tile["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["overview-ghWorkflows", "overview-ghRunners"]);
}

/// One definition of "set up": the save's answer and the Sources list's row
/// agree for every source, over states that each switch one thing on.
#[test]
fn the_save_and_the_sources_list_agree_on_which_sources_are_set_up() {
    let on = |edit: fn(&mut Settings)| {
        let mut settings = Settings::default();
        edit(&mut settings);
        (settings, StoredSecrets::default())
    };
    let keyed = |edit: fn(&mut StoredSecrets)| {
        let mut stored = StoredSecrets::default();
        edit(&mut stored);
        (Settings::default(), stored)
    };
    let states: Vec<(Settings, StoredSecrets)> = vec![
        (Settings::default(), StoredSecrets::default()),
        on(|s| s.claude_plan_usage_enabled = true),
        on(|s| s.claude_local_logs_enabled = true),
        on(|s| s.codex_plan_usage_enabled = true),
        on(|s| s.copilot_org_enabled = true),
        on(|s| s.local_monitoring_enabled = true),
        on(|s| s.service_health_enabled = true),
        on(|s| s.neon_org_id = "org".to_owned()),
        on(|s| s.vercel_team_id = "team".to_owned()),
        on(|s| s.sentry_org_slug = "acme".to_owned()),
        on(|s| s.azure_storage_account = "sa".to_owned()),
        on(|s| s.azure_cost_container = "c".to_owned()),
        on(|s| s.azure_monthly_budget_usd = 10.0),
        on(|s| s.actions_billing_org = "acme".to_owned()),
        keyed(|k| k.neon = StoredKey::Stored),
        keyed(|k| k.sentry = StoredKey::Unread),
        keyed(|k| k.vercel = StoredKey::Stored),
        keyed(|k| k.actions_billing = StoredKey::Stored),
        keyed(|k| k.anthropic_admin = StoredKey::Stored),
        keyed(|k| k.openai_admin = StoredKey::Unread),
        keyed(|k| k.copilot_personal = StoredKey::Stored),
    ];
    let accounts = [VendorAccount::new(
        VendorKind::GitHub,
        "work",
        "vendor-work",
    )];
    for (settings, stored) in &states {
        for accounts in [&[][..], &accounts[..]] {
            let vm = view_with_tiles(settings, accounts, stored, &[]);
            let there = |key: SecretKey| stored_there(stored, key);
            let facts = store::source_save::FeedFacts {
                settings,
                accounts,
                hosts: &[],
                vendors: &[],
                there: &there,
            };
            for spec in &store::source_save::SOURCES {
                assert_eq!(
                    store::source_save::source_added(spec.kind, &facts, None),
                    row_of(&vm, spec.kind).is_some(),
                    "{}",
                    spec.kind
                );
            }
        }
    }
}

/// Ready offers a tile only for a source that has none on the overview.
#[test]
fn a_walk_offers_a_tile_unless_one_exists() {
    let vm = empty_view();
    // Both vendors feed the one AI Usage tile, so both offer that tile.
    for kind in ["anthropic", "openai"] {
        let tile = catalog_entry(&vm, kind)["walk"]["tile"].clone();
        assert_eq!(tile["source"], "aiUsage", "{kind}");
        assert_eq!(tile["label"], "Add an AI Usage tile", "{kind}");
        assert_eq!(tile["present"], false, "{kind}");
    }
    let local = catalog_entry(&vm, "local")["walk"]["tile"].clone();
    assert_eq!(local["source"], "hosts");
    assert_eq!(local["label"], "Add a Machines tile");

    let settings = Settings::default();
    let tiles = [tile("overview-aiUsage", "AI Usage", "aiUsage")];
    let vm = view(
        StoreSections {
            tiles: &tiles,
            ..sections(&settings, &[], &[])
        },
        &StoredSecrets::default(),
        &facts(),
        CrashFacts::default(),
        no_updates(),
    );
    // One AI Usage tile satisfies both vendors: adding the second source
    // never offers a second tile.
    for kind in ["anthropic", "openai"] {
        assert_eq!(
            catalog_entry(&vm, kind)["walk"]["tile"]["present"],
            true,
            "{kind}"
        );
    }
}

/// The help says what is read, that nothing is stored or refreshed, and
/// that the endpoint is not a documented one.
#[test]
fn plan_limit_help_names_the_source_and_what_is_never_done_with_it() {
    let vm = view_of(
        &Settings::default(),
        &[],
        &[],
        &StoredSecrets::default(),
        &facts(),
    );
    let help = |kind: &str| -> String {
        let part = &catalog_entry(&vm, kind)["walk"]["parts"][1];
        // The consent leads the step, so it is in `need`, never behind the details.
        let need = part["need"].as_str().unwrap();
        for needle in [
            "Each plan read sends",
            "one read-only request to",
            "never storing, refreshing or changing",
            "checks the account each minute",
            "keeping only a one-way hash",
        ] {
            assert!(need.contains(needle), "{kind}: {needle}: {need}");
        }
        // The consent names who receives the request.
        let recipient = if kind == "anthropic" {
            "Anthropic"
        } else {
            "ChatGPT"
        };
        assert!(
            need.contains(&format!("request to {recipient}")),
            "{kind}: {need}"
        );
        format!("{need} {}", part["help"].as_str().unwrap())
    };
    let claude = help("anthropic");
    for needle in [
        "Claude Code-credentials",
        ".credentials.json",
        "never storing",
        "account and organization IDs",
        "only the one-way hash is kept",
        "about once a minute",
        "undocumented",
    ] {
        assert!(claude.contains(needle), "{needle}: {claude}");
    }
    let codex = help("openai");
    for needle in [
        "auth.json",
        "CODEX_HOME",
        "never storing",
        "keyring",
        "account ID in that file",
        "user ID",
        "only the one-way hash is kept",
        "about once a minute",
        "undocumented",
    ] {
        assert!(codex.contains(needle), "{needle}: {codex}");
    }
}

#[test]
fn the_general_tab_shows_the_stored_values_and_the_offered_choices() {
    let (settings, hosts, repos, stored) = sample();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    let general = &vm["general"];
    // The refresh rates page is painted from the dashboard's readings
    // (`cadence::rates`), so a second copy here could only disagree with it.
    for gone in ["refreshInterval", "cadenceNote", "cadences"] {
        assert!(general[gone].is_null(), "{gone}");
    }
    // CPU core rows and Row spacing left Settings for each tile's
    // Configure (#647); nothing here may offer them, or it would write a
    // setting nothing reads.
    for gone in ["coreRowSpan", "rowGapPx", "hostOverflow", "saveLabel"] {
        assert!(general[gone].is_null(), "{gone} is a tile setting now");
    }
    assert!(vm["layout"].is_null(), "the Full view layout tab is gone");
}

// MARK: - crash reporting

/// The Privacy page's crash section, for one combination of stored toggle
/// and live facts.
fn crash_section(enabled: bool, crash: CrashFacts) -> Value {
    let settings = Settings {
        crash_reporting_enabled: enabled,
        ..Settings::default()
    };
    view(
        sections(&settings, &[], &[]),
        &StoredSecrets::default(),
        &facts(),
        crash,
        no_updates(),
    )["general"]["crashReporting"]
        .clone()
}

#[test]
fn crash_reporting_renders_off_on_a_default_store() {
    // The acceptance item as the operator meets it: a store nobody has
    // touched shows the box unticked and says nothing is sent.
    let section = crash_section(false, CrashFacts::default());
    assert_eq!(section["value"], false);
    assert_eq!(section["status"], "Off. Nothing is sent.");
    // And a DSN in the build changes none of that. The DSN is not consent.
    let with_dsn = crash_section(
        false,
        CrashFacts {
            build_has_dsn: true,
            ..CrashFacts::default()
        },
    );
    assert_eq!(with_dsn["value"], false);
    assert_eq!(with_dsn["status"], "Off. Nothing is sent.");
}

#[test]
fn crash_reporting_says_when_it_is_on_but_going_nowhere() {
    // The common local build: opted in, no DSN compiled in. "On" without
    // this sentence would be a claim the build cannot keep.
    let section = crash_section(true, CrashFacts::default());
    assert_eq!(section["value"], true);
    let status = section["status"].as_str().expect("status");
    assert!(status.contains("no reporting destination"), "{status}");
    assert!(status.contains("nothing is sent"), "{status}");
}

#[test]
fn crash_reporting_distinguishes_running_from_waiting_for_a_relaunch() {
    let waiting = crash_section(
        true,
        CrashFacts {
            build_has_dsn: true,
            active: false,
            needs_restart: true,
        },
    );
    let status = waiting["status"].as_str().expect("status");
    assert!(status.contains("next launch"), "{status}");

    let running = crash_section(
        true,
        CrashFacts {
            build_has_dsn: true,
            active: true,
            needs_restart: false,
        },
    );
    assert_eq!(running["status"], "On. Panics are scrubbed and sent.");

    // Stored yes, DSN present, and yet nothing is running and nothing is
    // pending a relaunch. Somebody's DSN did not parse. Say the true thing.
    let refused = crash_section(
        true,
        CrashFacts {
            build_has_dsn: true,
            active: false,
            needs_restart: false,
        },
    );
    let status = refused["status"].as_str().expect("status");
    assert!(status.contains("not running in this session"), "{status}");
}

// MARK: - window size

fn window_size_group(shown: bool) -> Value {
    let settings = Settings {
        show_window_size: shown,
        ..Settings::default()
    };
    view(
        sections(&settings, &[], &[]),
        &StoredSecrets::default(),
        &facts(),
        CrashFacts::default(),
        no_updates(),
    )["general"]["windowSize"]
        .clone()
}

#[test]
fn the_window_size_box_is_unticked_and_paints_nothing_on_a_default_store() {
    let group = window_size_group(false);
    assert_eq!(group["value"], false);
    assert!(group["readout"].is_null(), "{group}");
}

#[test]
fn a_ticked_window_size_box_hands_the_page_its_readout() {
    let group = window_size_group(true);
    assert_eq!(group["value"], true);
    assert_eq!(group["readout"], json!({ "label": "Window size" }));
}

#[test]
fn the_hosts_tab_lists_every_host_enabled_or_not_with_its_endpoint() {
    let (settings, hosts, repos, stored) = sample();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    let rows = vm["hosts"]["rows"].as_array().expect("rows");
    // Settings edits a *configuration*, so a disabled host must still be
    // listed -- the cockpit is what filters on `enabled`.
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], "ubu-01");
    assert_eq!(rows[0]["endpoint"], "100.100.100.100:9000");
    assert_eq!(rows[0]["enabled"], true);
    assert_eq!(rows[0]["tokenStored"], true);
    assert!(
        rows[0].get("volumes").is_none() && rows[0].get("machineAlerts").is_none(),
        "volumes and alert limits are the Machines tile's Configure (#612), not a source's"
    );
    assert_eq!(rows[0]["id"], hosts[0].id.to_string());

    assert_eq!(rows[1]["enabled"], false);
    assert_eq!(rows[1]["tokenStored"], false);
    assert!(vm["hosts"].get("localVolumes").is_none());
    assert!(vm["hosts"].get("localMachineAlerts").is_none());
    assert!(vm["general"].get("machineAlerts").is_none());
    assert_eq!(vm["hosts"]["add"]["portDefault"], "7878");
}

// MARK: the container group rules editor

/// A rule list covering all three actions, both host-scope shapes and both
/// sides of the expected-count field.
fn rules() -> Vec<ContainerGroupRule> {
    let mut collapse =
        ContainerGroupRule::new("api-*", "workflow jobs", Action::Collapse).on_host("ubu-01");
    collapse.expected_count = Some(4);
    vec![
        collapse,
        ContainerGroupRule::new("ghcr.io/*", "", Action::Hide),
        ContainerGroupRule::new("build-vm", "", Action::Expect).on_host(LOCAL_HOST_SCOPE),
    ]
}

fn rules_of(vm: &Value) -> &Value {
    &vm["hosts"]["rules"]
}

#[test]
fn the_rules_editor_shows_every_persisted_field_of_every_rule() {
    let vm = rules_view(&rules());
    let rows = rules_of(&vm)["rows"].as_array().expect("rule rows");
    assert_eq!(rows.len(), 3);

    // Rows are addressed by index, and the index is the position in the
    // persisted list — order is the rule engine's contract (first match
    // wins), so a row that reported the wrong one would edit the wrong rule.
    assert_eq!(rows[0]["index"], 0);
    assert_eq!(rows[0]["action"], "collapse");
    assert_eq!(rows[0]["pattern"], "api-*");
    assert_eq!(rows[0]["label"], "workflow jobs");
    assert_eq!(rows[0]["host"], "ubu-01");
    assert_eq!(rows[0]["collapseOnly"], true);

    assert_eq!(rows[1]["index"], 1);
    assert_eq!(rows[1]["action"], "hide");
    // "All hosts" is the empty string on the wire, not null: a `<select>`
    // can only carry a string, and null would arrive as the literal "null".
    assert_eq!(rows[1]["host"], "");
    assert_eq!(rows[1]["collapseOnly"], false);

    assert_eq!(rows[2]["action"], "expect");
    assert_eq!(rows[2]["host"], LOCAL_HOST_SCOPE);
    assert_eq!(rows[2]["collapseOnly"], false);

    // The picker offers exactly the three actions the engine implements.
    let actions: Vec<&str> = rules_of(&vm)["actions"]
        .as_array()
        .expect("actions")
        .iter()
        .map(|a| a["value"].as_str().expect("value"))
        .collect();
    assert_eq!(actions, vec!["collapse", "hide", "expect"]);
    assert_eq!(rules_of(&vm)["actions"][0]["label"], "Collapse");
    assert_eq!(rules_of(&vm)["actions"][2]["label"], "Expect");
    assert_eq!(rules_of(&vm)["addLabel"], "Add Rule");
    assert_eq!(rules_of(&vm)["patternPrompt"], "api-*");
    assert_eq!(rules_of(&vm)["expectedPrompt"], "expected ×");
}

/// An expectation is a **string** in the payload, and its unset state is
/// empty — never `0`. A `0` here would render as an expectation the
/// operator never set, which is the fabricated number the whole
/// `Option<u32>` exists to refuse.
#[test]
fn an_unset_expected_count_is_empty_not_zero() {
    let vm = rules_view(&rules());
    let rows = rules_of(&vm)["rows"].as_array().expect("rule rows");
    assert_eq!(rows[0]["expected"], "4");
    assert_eq!(rows[1]["expected"], "");
    assert_eq!(rows[2]["expected"], "");
    for row in rows {
        assert!(row["expected"].is_string(), "{row}");
    }
}

/// A picker whose selection is absent from its options renders blank — so a
/// rule scoped to a host that has since been removed would read as
/// unscoped while still matching nothing on every host.
#[test]
fn the_host_picker_keeps_a_scope_whose_host_no_longer_exists() {
    let orphan = vec![
        ContainerGroupRule::new("legacy-*", "legacy", Action::Collapse).on_host("retired-box"),
    ];
    let vm = rules_view(&orphan);
    let options: Vec<&str> = rules_of(&vm)["rows"][0]["hostOptions"]
        .as_array()
        .expect("host options")
        .iter()
        .map(|o| o["value"].as_str().expect("value"))
        .collect();
    // "All hosts", this machine, both stored hosts by name, then the orphan.
    assert_eq!(
        options,
        vec!["", LOCAL_HOST_SCOPE, "mac-mini", "ubu-01", "retired-box"]
    );
    assert_eq!(
        rules_of(&vm)["rows"][0]["hostOptions"][0]["label"],
        "All hosts"
    );

    // A scope that *does* exist is not duplicated into the list.
    let scoped = vec![ContainerGroupRule::new("api-*", "jobs", Action::Collapse).on_host("ubu-01")];
    let vm = rules_view(&scoped);
    let options = rules_of(&vm)["rows"][0]["hostOptions"]
        .as_array()
        .expect("host options")
        .clone();
    assert_eq!(options.len(), 4);
}

#[test]
fn an_empty_rule_list_renders_the_editor_with_no_rows() {
    let vm = rules_view(&[]);
    assert!(rules_of(&vm)["rows"]
        .as_array()
        .expect("rule rows")
        .is_empty());
    // The chrome is still there: an emptied list is a configuration, and
    // Add Rule is how it stops being one.
    assert_eq!(rules_of(&vm)["addLabel"], "Add Rule");
}

// MARK: the rule mutations

#[test]
fn every_rule_field_id_round_trips() {
    for field in RuleField::ALL {
        assert_eq!(RuleField::parse(field.id()), Some(field));
    }
    assert_eq!(RuleField::parse(""), None);
    assert_eq!(RuleField::parse("expectedCount"), None);
}

/// One field at a time, into a freshly-read list — the port of the original's
/// per-`keyPath` bindings. Editing the label must leave the pattern,
/// action, scope and count exactly as they were on disk.
#[test]
fn an_edit_writes_one_field_and_leaves_the_rest_of_the_rule_alone() {
    let mut list = rules();
    let before = list[0].clone();
    apply_rule_edit(&mut list, 0, RuleField::Label, "ci jobs").expect("applies");
    assert_eq!(list[0].label, "ci jobs");
    assert_eq!(list[0].pattern, before.pattern);
    assert_eq!(list[0].action, before.action);
    assert_eq!(list[0].host, before.host);
    assert_eq!(list[0].expected_count, before.expected_count);
    // …and no other rule moved.
    assert_eq!(list[1], rules()[1]);
    assert_eq!(list[2], rules()[2]);
}

#[test]
fn each_field_writes_the_value_it_names() {
    let mut list = rules();
    apply_rule_edit(&mut list, 1, RuleField::Action, "expect").expect("applies");
    assert_eq!(list[1].action, Action::Expect);
    apply_rule_edit(&mut list, 1, RuleField::Pattern, "vm-*").expect("applies");
    assert_eq!(list[1].pattern, "vm-*");
    apply_rule_edit(&mut list, 1, RuleField::Host, "ubu-01").expect("applies");
    assert_eq!(list[1].host.as_deref(), Some("ubu-01"));
    apply_rule_edit(&mut list, 1, RuleField::Expected, "7").expect("applies");
    assert_eq!(list[1].expected_count, Some(7));
}

/// "All hosts" is the empty string, and it must reach the store as `None`
/// — a rule scoped to the literal `""` would apply to no host at all.
#[test]
fn the_empty_host_scope_means_every_host() {
    let mut list = rules();
    apply_rule_edit(&mut list, 0, RuleField::Host, "").expect("applies");
    assert_eq!(list[0].host, None);
    assert!(list[0].applies_to("ubu-01"));
    assert!(list[0].applies_to(LOCAL_HOST_SCOPE));
}

/// Blank clears the expectation and a positive whole number sets it; a
/// non-blank value that is neither is refused (#832), where it used to be
/// saved as "no expectation" without a word.
#[test]
fn a_blank_expected_count_clears_and_a_bad_one_is_refused() {
    assert_eq!(parse_expected_count("4"), Ok(Some(4)));
    assert_eq!(parse_expected_count("  12  "), Ok(Some(12)));
    for raw in ["", "   "] {
        assert_eq!(parse_expected_count(raw), Ok(None), "raw {raw:?}");
    }
    for raw in ["0", "-1", "two", "abc", "3.5", "99999999999999999999"] {
        assert_eq!(parse_expected_count(raw), Err(NotACount), "raw {raw:?}");
    }

    let mut list = rules();
    assert_eq!(list[0].expected_count, Some(4));
    apply_rule_edit(&mut list, 0, RuleField::Expected, "").expect("blank clears");
    assert_eq!(list[0].expected_count, None, "cleared, never coerced to 0");
    apply_rule_edit(&mut list, 0, RuleField::Expected, "4").expect("sets");
    assert_eq!(list[0].expected_count, Some(4));

    for raw in ["abc", "-1", "0"] {
        let before = list.clone();
        let refusal = apply_rule_edit(&mut list, 0, RuleField::Expected, raw)
            .expect_err("a bad count is refused");
        assert_eq!(list, before, "raw {raw:?} leaves the rule unchanged");
        assert_eq!(
            refusal,
            "Skipped \u{2014} rule 1: Expected count must be a positive whole number, or blank for no expectation."
        );
    }
}

/// An index that no longer names a rule, or an action no picker can
/// produce, must change nothing and say so — the original's `guard let
/// index … else { return }`, made audible, and the reason an unknown action
/// is rejected here where the *file* decoder tolerates one.
#[test]
fn an_edit_that_addresses_nothing_leaves_the_list_untouched() {
    let mut list = rules();
    let before = list.clone();
    let unknown = Err("Skipped \u{2014} unknown rule.".to_owned());

    assert_eq!(
        apply_rule_edit(&mut list, 3, RuleField::Pattern, "x"),
        unknown
    );
    assert_eq!(
        apply_rule_edit(&mut list, usize::MAX, RuleField::Label, "x"),
        unknown
    );
    for raw in ["quarantine", ""] {
        assert_eq!(
            apply_rule_edit(&mut list, 0, RuleField::Action, raw),
            Err(
                "Skipped \u{2014} rule 1: Action must be one of Collapse, Hide, Expect.".to_owned()
            )
        );
    }
    assert_eq!(list, before);

    assert_eq!(
        apply_rule_edit(&mut Vec::new(), 0, RuleField::Pattern, "x"),
        unknown
    );
}

/// Position is priority, so a move swaps with the neighbour, refuses at the
/// ends and for a stale index, and touches no other rule's fields (#832).
#[test]
fn move_rule_swaps_with_the_neighbour_and_refuses_at_the_edges() {
    let original = rules();
    assert_eq!(original.len(), 3);

    let mut list = original.clone();
    move_rule(&mut list, 0, false).expect("down");
    assert_eq!(
        list,
        [
            original[1].clone(),
            original[0].clone(),
            original[2].clone()
        ]
    );

    let mut list = original.clone();
    move_rule(&mut list, 2, true).expect("up");
    assert_eq!(
        list,
        [
            original[0].clone(),
            original[2].clone(),
            original[1].clone()
        ]
    );

    let mut list = original.clone();
    assert_eq!(
        move_rule(&mut list, 0, true),
        Err("Skipped \u{2014} rule 1 is already first.".to_owned())
    );
    assert_eq!(
        move_rule(&mut list, 2, false),
        Err("Skipped \u{2014} rule 3 is already last.".to_owned())
    );
    for index in [3, usize::MAX] {
        assert_eq!(
            move_rule(&mut list, index, true),
            Err("Skipped \u{2014} unknown rule.".to_owned())
        );
        assert_eq!(
            move_rule(&mut list, index, false),
            Err("Skipped \u{2014} unknown rule.".to_owned())
        );
    }
    assert_eq!(list, original, "every refusal leaves the list alone");
    assert_eq!(
        move_rule(&mut [], 0, true),
        Err("Skipped \u{2014} unknown rule.".to_owned())
    );
}

/// Rust decides which arrow is dead, and says what each one is called.
#[test]
fn the_rules_section_flags_the_ends_and_words_the_arrows() {
    let section = rules_section(&rules(), &[]);
    assert_eq!(section["moveUpLabel"], "Move up");
    assert_eq!(section["moveDownLabel"], "Move down");
    let rows = section["rows"].as_array().expect("rows");
    let flags: Vec<(bool, bool)> = rows
        .iter()
        .map(|row| (row["first"] == true, row["last"] == true))
        .collect();
    assert_eq!(flags, [(true, false), (false, false), (false, true)]);
    let only = rules_section(&rules()[..1], &[]);
    assert_eq!(only["rows"][0]["first"], true);
    assert_eq!(only["rows"][0]["last"], true);
}

/// A rule's Delete asks first, in Rust's words (#854).
#[test]
fn the_rules_section_words_the_delete_confirm() {
    let section = rules_section(&rules(), &[]);
    assert_eq!(section["deleteLabel"], "Delete");
    assert_eq!(section["deleteConfirmLabel"], "Delete this rule?");
}

/// **Add Rule** appends a blank Collapse rule, and its empty pattern is
/// load-bearing: it matches only the empty name, so a half-typed row cannot
/// start collapsing or hiding containers before the operator is done.
#[test]
fn a_new_rule_starts_blank_and_matches_nothing_real() {
    let rule = new_rule();
    assert_eq!(rule.action, Action::Collapse);
    assert_eq!(rule.pattern, "");
    assert_eq!(rule.label, "");
    assert_eq!(rule.host, None);
    assert_eq!(rule.expected_count, None);
    assert!(!rule.matches("api-1"));
    assert!(!rule.matches("anything"));
}

#[test]
fn repo_rows_carry_their_watched_workflows_and_enabled_state() {
    let (settings, hosts, mut repos, stored) = sample();
    repos[0].watched_workflows = Some(vec!["release.yml".into()]);
    repos[1].enabled = false;
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    // The sample store has no accounts, so every repo sits in the
    // unattributed section — the Portfolio tab's rows, relocated.
    let rows = vm["accounts"]["unattributed"].as_array().expect("rows");
    assert_eq!(rows.len(), repos.len());
    assert_eq!(rows[0]["slug"], repos[0].slug);
    assert_eq!(rows[0]["workflows"], "release.yml");
    assert_eq!(rows[1]["enabled"], false);
    assert_eq!(rows[1]["workflows"], "");
}

// MARK: - the account picker (the retired Portfolio tab's, relocated)

/// [`view`]'s Accounts tab over a given portfolio and account list.
fn portfolio_view(accounts: &[VendorAccount], repos: &[TrackedRepo]) -> Value {
    let (settings, _, _, stored) = sample();
    view(
        StoreSections {
            accounts,
            ..sections(&settings, &[], repos)
        },
        &stored,
        &facts(),
        CrashFacts::default(),
        no_updates(),
    )["accounts"]
        .clone()
}

/// A newly tracked repo takes the only account there is. One option is not
/// a choice — it is the answer, and asking for it is a dialog with one
/// button.
#[test]
fn a_new_repo_is_attributed_automatically_when_there_is_only_one_account() {
    let only = account("work");
    let repo = new_repo("acme/new", std::slice::from_ref(&only));
    assert_eq!(repo.slug, "acme/new");
    assert_eq!(repo.account_id, Some(only.id));
}

/// The load-bearing one. Two accounts and no correct default: not the
/// first, not the most recently added, not the enabled one. An invented
/// owner is the fabrication rule applied to configuration, and it would
/// undo the property #290 shipped — that a repo is only ever fetched with
/// its own account's token.
#[test]
fn a_new_repo_with_two_accounts_is_not_guessed() {
    let accounts = [account("work"), account("personal")];
    assert_eq!(new_repo("acme/new", &accounts).account_id, None);
}

/// Disabling an account pauses its polling; it does not stop the account
/// owning repos. Two accounts with one switched off is still two possible
/// owners, so it is still a question.
#[test]
fn a_disabled_second_account_still_makes_the_answer_ambiguous() {
    let paused = VendorAccount {
        enabled: false,
        ..account("personal")
    };
    let accounts = [account("work"), paused];
    assert_eq!(new_repo("acme/new", &accounts).account_id, None);

    // …and one account that happens to be paused is still the only one it
    // could belong to.
    let only = VendorAccount {
        enabled: false,
        ..account("work")
    };
    assert_eq!(
        new_repo("acme/new", std::slice::from_ref(&only)).account_id,
        Some(only.id)
    );
}

/// No accounts at all is the v1 store, where every repo is the single
/// GitHub token's. There is nothing to attribute to, and `None` is what
/// that pass reads.
#[test]
fn a_store_with_no_accounts_attributes_nothing_and_offers_no_picker() {
    let repos = [TrackedRepo::new("acme/new")];
    assert_eq!(new_repo("acme/new", &[]).account_id, None);

    let tab = portfolio_view(&[], &repos);
    assert_eq!(
        tab["accountOptions"],
        json!([]),
        "a picker over nothing is a control that can only be wrong"
    );
    assert_eq!(tab["unattributed"].as_array().expect("rows").len(), 1);
}

/// A repo sits under the card of the account that fetches it, orphans sit
/// in their own section, and the picker offers every account plus the
/// unattributed state it starts in at N > 1.
#[test]
fn a_repo_sits_under_the_account_that_fetches_it() {
    let work = account("work");
    let personal = account("personal");
    let repos = [owned_by(&work, "acme/widget"), TrackedRepo::new("acme/new")];

    let tab = portfolio_view(&[work.clone(), personal.clone()], &repos);
    let rows = tab["rows"].as_array().expect("account rows");
    assert_eq!(rows[0]["repos"][0]["slug"], "acme/widget");
    assert_eq!(
        rows[1]["repos"],
        json!([]),
        "personal fetches nothing, and its card says so with an empty list"
    );
    let orphans = tab["unattributed"].as_array().expect("unattributed");
    assert_eq!(orphans.len(), 1);
    assert_eq!(
        orphans[0]["slug"], "acme/new",
        "an unattributed repo sits apart rather than under the first account"
    );

    assert_eq!(
        tab["accountOptions"],
        json!([
            { "value": "", "label": UNATTRIBUTED_LABEL },
            { "value": work.id.to_string(), "label": "work" },
            { "value": personal.id.to_string(), "label": "personal" },
        ]),
        "the unattributed state is an option, not an absence"
    );
}

/// A repo pointing at an account that has since been removed is neither
/// silently re-homed nor quietly rendered as a deliberate "unattributed":
/// the row says the account is gone, which is what makes picking a new one
/// an obvious next step rather than a mystery.
#[test]
fn a_row_naming_a_removed_account_says_so_rather_than_reading_as_unattributed() {
    let work = account("work");
    let removed = account("personal");
    let repos = [owned_by(&removed, "acme/orphan")];

    let tab = portfolio_view(std::slice::from_ref(&work), &repos);
    let row = &tab["unattributed"][0];
    assert_eq!(row["slug"], "acme/orphan");
    assert_eq!(row["accountMissing"], json!(true));

    // …and an honestly unattributed row is not accused of it.
    let tab = portfolio_view(std::slice::from_ref(&work), &[TrackedRepo::new("acme/new")]);
    assert_eq!(tab["unattributed"][0]["accountMissing"], json!(false));
}

#[test]
fn a_stored_credential_is_a_badge_and_nothing_more() {
    let (settings, hosts, repos, stored) = sample();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    // The Usage providers have no form of their own any more: their steps say
    // only whether a key exists.
    assert!(vm["usage"].is_null());
    let step =
        |kind: &str, part: usize| catalog_entry(&vm, kind)["walk"]["parts"][part]["secret"].clone();
    assert_eq!(step("neon", 0)["stored"], false);
    assert_eq!(step("sentry", 0)["stored"], true);
    assert_eq!(step("sentry", 1)["stored"], true);

    // The retired GitHub tab must stay retired: its token lives on
    // accounts, and a resurrected top-level section would be a second
    // place a GitHub credential could be written.
    assert!(vm["github"].is_null());
}

/// The whole reason `StoredSecrets` is booleans: a payload that could
/// carry a credential is a payload that will eventually be logged, and it
/// crosses into a webview where the DOM is inspectable.
#[test]
fn the_payload_can_carry_no_credential_value_at_all() {
    let (settings, hosts, repos, stored) = sample();
    let raw = view_of(&settings, &hosts, &repos, &stored, &facts()).to_string();
    // Every credential-store account name, so a section that ever grew a
    // value field under its own key would be caught here too.
    for account in [
        SecretKey::GitHubAccessToken.account(),
        SecretKey::NeonApiKey.account(),
        SecretKey::SentryUsageToken.account(),
        SecretKey::OpenClawBearerToken.account(),
        // The one credential that is raw key material. Nothing on this
        // surface may name it, let alone carry it.
        SecretKey::OpenClawDeviceKey.account(),
        SecretKey::HostToken(hosts[0].id).account(),
    ] {
        assert!(
            !raw.contains(&account),
            "payload must not name any credential-store account"
        );
    }

    // …and structurally: a step's credential is a label, a placeholder, a
    // boolean and the sentences about it. The moment one grows a field that
    // could *hold* a value, this fails — which a substring search over the
    // rendered payload could not do, because it cannot know what the value
    // would have been.
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    for secret in [
        &catalog_entry(&vm, "neon")["walk"]["parts"][0]["secret"],
        &catalog_entry(&vm, "sentry")["walk"]["parts"][0]["secret"],
        &catalog_entry(&vm, "sentry")["walk"]["parts"][1]["secret"],
    ] {
        let mut keys: Vec<&str> = secret
            .as_object()
            .expect("a step's credential")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["label", "missing", "placeholder", "stored", "storedLabel"]
        );
        assert!(secret["missing"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(secret["stored"].is_boolean());
    }
    // …and OpenClaw's, which has the same shape plus its own help line and the two intents' words (#911).
    let secret = &walk_part_of(&vm, "openclaw", "gateway")["secret"];
    let mut keys: Vec<&str> = secret
        .as_object()
        .expect("a step's credential")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "forget",
            "help",
            "label",
            "missing",
            "placeholder",
            "reuse",
            "stored",
            "storedLabel"
        ]
    );
    assert!(secret["stored"].is_boolean());
}

/// The device id is a *public* SHA-256 fingerprint the operator has to read
/// off this screen and approve on the gateway — the opposite of a secret,
/// and the reason the Device Pairing block exists. The seed behind it never
/// appears here in any form.
#[test]
fn the_pairing_block_shows_the_fingerprint_and_the_approve_command() {
    let (settings, hosts, repos, stored) = sample();
    let live = openclaw::fixture_state(openclaw::Fixture::Pairing).settings_facts();
    let vm = view_of(&settings, &hosts, &repos, &stored, &live);
    let tab = &vm["openclaw"];

    assert_eq!(tab["deviceId"], live.device_id.expect("a device id"));
    assert_eq!(
        tab["pairing"]["explanation"],
        "This device isn't paired yet. Approve it on the gateway host:"
    );
    assert_eq!(
        tab["pairing"]["command"],
        "openclaw devices approve req-7f31"
    );
    assert_eq!(tab["pairing"]["retryLabel"], "Retry now");
    assert_eq!(tab["status"]["text"], "awaiting device pairing");
}

/// Nothing configured yet: no pairing block at all, and a sentence saying
/// the key does not exist rather than an empty Device ID row claiming an
/// identity that has never been minted.
#[test]
fn with_no_device_key_the_tab_says_so_instead_of_showing_a_blank_id() {
    let (settings, hosts, repos, stored) = sample();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    let tab = &vm["openclaw"];

    assert!(tab["deviceId"].is_null());
    assert_eq!(
        tab["noDeviceLabel"],
        "Device key is generated on first connect."
    );
    assert!(tab["pairing"].is_null());
    assert_eq!(tab["status"]["text"], "Idle");
}

/// The status row is amber for a disconnect where the *panel* is red. Two
/// audiences: the cockpit glance says "go look", and this screen — the one
/// you went and looked at — says what to fix without shouting it twice.
#[test]
fn the_status_row_names_each_connection_state_in_its_own_colour() {
    use self::openclaw::RuntimeConnectionState as State;
    let hex = viewmodel::color::hex;
    assert_eq!(
        openclaw_status(&State::Connected),
        ("Connected".to_owned(), viewmodel::color::GREEN)
    );
    assert_eq!(
        openclaw_status(&State::Connecting),
        ("Connecting…".to_owned(), viewmodel::color::AMBER)
    );
    assert_eq!(
        openclaw_status(&State::Idle),
        ("Idle".to_owned(), viewmodel::color::MUTED)
    );
    let (text, colour) = openclaw_status(&State::Disconnected {
        reason: "gateway rejected: nope".to_owned(),
    });
    assert_eq!(text, "gateway rejected: nope", "the gateway's own words");
    assert_eq!(hex(colour), hex(viewmodel::color::AMBER));
}

#[test]
fn the_non_secret_provider_settings_are_shown_so_they_can_be_edited() {
    let (settings, hosts, repos, stored) = sample();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    let neon = &catalog_entry(&vm, "neon")["walk"]["parts"][0]["inputs"];
    assert_eq!(neon[0]["value"], "org-abc");
    assert_eq!(neon[1]["value"], "0.106");
    assert_eq!(neon[1]["label"], "$ per CU-hour");
    assert_eq!(neon[2]["value"], "0.35");
    assert_eq!(neon[2]["label"], "$ per GiB-month storage");
    let sentry = &catalog_entry(&vm, "sentry")["walk"]["parts"];
    assert_eq!(sentry[0]["inputs"][0]["value"], "acme");
    assert_eq!(sentry[0]["inputs"][1]["value"], "50000");
    assert_eq!(sentry[1]["inputs"][0]["value"], "acme");
    assert_eq!(sentry[1]["inputs"].as_array().unwrap().len(), 1);
    let azure = &catalog_entry(&vm, "azure")["walk"]["parts"];
    assert_eq!(azure[0]["inputs"][0]["value"], "acmestorage");
    assert_eq!(azure[0]["inputs"][1]["value"], "cost-exports");
    assert_eq!(azure[1]["inputs"][0]["value"], "250");
    assert!(vm["azure"].is_null(), "Azure Cost has no tab of its own");
}

#[test]
fn an_underivable_version_renders_an_em_dash_not_a_number() {
    // The branch a shallow CI checkout takes. Before build.rs, this build
    // reported `Version 0.1.0` — Cargo.toml's unpublished placeholder,
    // shown with the confidence of a release that existed.
    assert_eq!(label_for(None), "Version —");
    assert!(!label_for(None).contains("0.1.0"));
}

#[test]
fn the_wired_version_is_calver_or_absent_never_the_cargo_placeholder() {
    // The regression guard. Reverting build.rs to `env!("CARGO_PKG_VERSION")`
    // compiles, renders "Version 0.1.0", and passes every other test here —
    // this is the one that notices. `None` is allowed because a shallow
    // checkout must refuse to derive rather than invent a count.
    if let Some(v) = VERSION {
        assert_ne!(
            v,
            env!("CARGO_PKG_VERSION"),
            "About is back on the Cargo placeholder"
        );
        let parts: Vec<&str> = v.split('.').collect();
        assert_eq!(parts.len(), 3, "not CalVer: {v}");
        for p in &parts {
            assert!(
                p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty(),
                "not CalVer: {v}"
            );
        }
        assert!(parts[0].len() == 4, "year is not four digits: {v}");
        assert!(!parts[1].starts_with('0'), "month must be non-padded: {v}");
        assert_ne!(parts[2], "0", "patch is floored at 1: {v}");
    }
}

#[test]
fn a_derived_version_is_rendered_verbatim() {
    assert_eq!(label_for(Some("2026.8.105")), "Version 2026.8.105");
}

#[test]
fn the_about_copyright_names_the_holder_in_notice() {
    // `NOTICE` is the authoritative attribution and it named the LLC while
    // this string named an individual — a disagreement nothing was checking,
    // in the one place a user actually reads it. Comparing against the file
    // rather than a second literal is the point: a transcribed copy would
    // agree with itself and keep passing after the holder changed.
    const NOTICE: &str = include_str!("../../../../NOTICE");
    let holder = NOTICE
        .lines()
        .find_map(|l| l.strip_prefix("Copyright "))
        .expect("NOTICE carries a `Copyright <year> <holder>` line")
        .trim();
    // Drop the leading year; what has to match is who owns it.
    let holder = holder
        .split_once(' ')
        .map_or(holder, |(_year, rest)| rest)
        .trim();
    assert!(!holder.is_empty(), "NOTICE names no holder");

    let shown = about_tab(no_updates())["copyright"]
        .as_str()
        .expect("copyright is a string")
        .to_owned();
    assert!(
        shown.contains(holder),
        "About shows {shown:?}, which does not name NOTICE's holder {holder:?}"
    );
}

#[test]
fn an_about_link_opens_only_the_url_the_tab_rendered_at_that_index() {
    let rendered = about_tab(no_updates());
    let links = rendered["links"].as_array().expect("links");
    assert_eq!(links.len(), 3);
    for (index, link) in links.iter().enumerate() {
        let mut opened = Vec::new();
        open_about_link(index, |url| {
            opened.push(url.to_string());
            true
        })
        .expect("a rendered index opens");
        assert_eq!(opened, vec![link["url"].as_str().unwrap().to_string()]);
    }
}

#[test]
fn an_out_of_range_about_link_is_refused_before_the_opener_is_reached() {
    for index in [3, 4, 1000, usize::MAX] {
        let mut reached = false;
        let answer = open_about_link(index, |_| {
            reached = true;
            true
        });
        assert_eq!(answer, Err(ABOUT_LINK_UNKNOWN.to_string()));
        assert!(!reached, "index {index} reached the opener");
    }
}

#[test]
fn a_failed_open_answers_with_rusts_sentence() {
    assert_eq!(
        open_about_link(0, |_| false),
        Err(ABOUT_LINK_FAILED.to_string())
    );
}

#[test]
fn the_about_tab_names_the_app_and_its_version() {
    let (settings, hosts, repos, stored) = sample();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    assert_eq!(vm["about"]["name"], "Solador");
    assert_eq!(vm["about"]["version"], version_label());
    assert_eq!(vm["about"]["links"].as_array().expect("links").len(), 3);
}

/// The About page's badge is Rust's, and present only while an update is
/// waiting (#866).
#[test]
fn the_about_tab_is_badged_only_while_an_update_is_waiting() {
    let (settings, hosts, repos, stored) = sample();
    let badge_of = |updates: Value| {
        let vm = view(
            sections(&settings, &hosts, &repos),
            &stored,
            &facts(),
            CrashFacts::default(),
            updates,
        );
        let about = &nav_group(&vm["nav"], "app")["items"][3];
        assert_eq!(about["page"], "about");
        about["badge"].clone()
    };
    assert_eq!(badge_of(no_updates()), Value::Null);
    let mut state = crate::update::UpdateState::new();
    state.found("2026.8.114".to_string(), None);
    assert_eq!(
        badge_of(crate::update::view(&state, None)),
        json!(crate::update::WAITING_BADGE)
    );
    state.installed();
    assert_eq!(badge_of(crate::update::view(&state, None)), Value::Null);
}
/// The Updates group rides the settings payload, so the About page renders
/// complete the moment it opens rather than blank until the first
/// `update_status` poll lands.
#[test]
fn the_about_tab_carries_the_updates_group_it_was_given() {
    let (settings, hosts, repos, stored) = sample();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    let updates = &vm["about"]["updates"];
    assert_eq!(updates["heading"], json!(crate::update::HEADING));
    assert_eq!(
        updates["help"],
        json!(viewmodel::update::help(crate::update::install_effect()))
    );
    // `no_updates()` is a state nothing has checked in, which must read as
    // "checking", not as "up to date" — the distinction this whole feature
    // rests on, asserted where the tab is assembled and not only where the
    // sentence is chosen.
    assert_eq!(updates["status"]["text"], json!("Checking for updates…"));
    assert_eq!(updates["installLabel"], Value::Null);
}

/// And the group really is a parameter, not a constant the tab rebuilds:
/// two different app states have to produce two different tabs.
#[test]
fn the_updates_group_reflects_the_state_it_is_handed() {
    let mut found = crate::update::UpdateState::new();
    found.found("2026.9.1".to_owned(), None);
    let offered = about_tab(crate::update::view(&found, Some("2026.8.113")));
    // The label is the current platform's: Windows says the app reopens
    // (#705), macOS keeps its exact string.
    let label = if cfg!(windows) {
        "Install 2026.9.1 and reopen"
    } else {
        "Install 2026.9.1"
    };
    assert_eq!(offered["updates"]["installLabel"], json!(label));
    assert_ne!(
        offered["updates"]["status"],
        about_tab(no_updates())["updates"]["status"]
    );
}

// MARK: - adding a status vendor by probing it

fn api() -> Component {
    Component {
        id: "k8w3r06qmzrp".to_owned(),
        name: "API".to_owned(),
    }
}

/// Every finding crosses the IPC boundary as its own sentence.
///
/// `discover`'s own tests hold the two *shape* failures apart at the
/// source; this one holds all six apart where the operator actually reads
/// them, because a payload that flattened them to "probe failed" would pass
/// every test in that crate. The strings are asserted verbatim rather than
/// merely for distinctness — a second source of these sentences here is how
/// the two copies start disagreeing, which is why
/// [`ProbeError::user_message`] is the only one.
#[test]
fn every_probe_failure_reaches_the_ui_as_its_own_reason() {
    let reasons: Vec<String> = [
        ProbeError::Malformed,
        ProbeError::Insecure,
        ProbeError::Unreachable("dns error: no record".to_owned()),
        ProbeError::Http(503),
        ProbeError::NotJson,
        ProbeError::NoComponents,
    ]
    .into_iter()
    .map(|e| {
        probe_answer("https://status.example.com", &Err(e))["reason"]
            .as_str()
            .expect("a reason")
            .to_owned()
    })
    .collect();

    assert_eq!(
        reasons,
        vec![
            "that isn't a URL — try something like https://status.example.com",
            "only https URLs can be probed",
            "couldn't reach that host",
            // A 5xx is one of the two status classes that mean the same
            // thing wherever they come from, so #354 has it name the state
            // as well as the code.
            "that host is failing on its side (HTTP 503)",
            "that host answered, but not with JSON",
            "that page is JSON but lists no components, so it isn't a Statuspage",
        ]
    );

    let distinct: HashSet<&String> = reasons.iter().collect();
    assert_eq!(
        distinct.len(),
        reasons.len(),
        "two findings would read identically to the operator: {reasons:?}"
    );
}

/// The transport detail inside `Unreachable` can carry the operator's own
/// URL. It is diagnostic noise for this line and must not ride it.
#[test]
fn a_reason_never_carries_the_transport_detail() {
    let reason = probe_answer(
        "https://status.example.com",
        &Err(ProbeError::Unreachable(
            "dns error: no record found for status.internal.example".to_owned(),
        )),
    )["reason"]
        .as_str()
        .expect("a reason")
        .to_owned();
    assert_eq!(reason, "couldn't reach that host");
}

/// A failure and an empty list are different facts, and only one of them is
/// "this page has nothing worth watching". The payload carries a non-empty
/// list **or** a reason — never both, and never neither.
#[test]
fn a_failed_probe_never_arrives_as_an_empty_component_list() {
    let failed = probe_answer(
        "https://status.example.com",
        &Err(ProbeError::Unreachable("dns".to_owned())),
    );
    assert!(
        failed["components"].is_null(),
        "a page nothing could read has no list, not an empty one"
    );
    assert!(failed["reason"].is_string());

    let found = probe_answer("https://status.example.com", &Ok(vec![api()]));
    assert!(found["reason"].is_null());
    assert_eq!(
        found["components"],
        json!([{ "id": "k8w3r06qmzrp", "name": "API" }])
    );
}

/// The second lock on the same shape. `parse_components` already refuses an
/// empty success, so this is unreachable through `probe` — and an empty
/// list with no reason beside it is exactly the rendering this flow exists
/// to prevent, so it is refused here too rather than trusted upstream.
#[test]
fn an_empty_success_is_reported_as_the_finding_it_is() {
    let answer = probe_answer("https://status.example.com", &Ok(Vec::new()));
    assert!(answer["components"].is_null());
    assert_eq!(
        answer["reason"],
        json!(ProbeError::NoComponents.user_message())
    );
}

/// The field is refilled from the answer, so what comes back has to be
/// what was probed: normalised when it validated, and exactly what was
/// typed when it did not — a rejected URL the operator can no longer see
/// is a URL they cannot correct.
#[test]
fn the_answer_echoes_what_was_probed() {
    assert_eq!(
        probe_answer("  https://status.example.com/  ", &Ok(vec![api()]))["baseUrl"],
        json!("https://status.example.com")
    );
    assert_eq!(
        probe_answer("  status.example.com  ", &Err(ProbeError::Malformed))["baseUrl"],
        json!("status.example.com")
    );
}

#[test]
fn this_machine_help_names_where_hidden_volumes_live_in_the_dashboards_words() {
    let vm = view_of(
        &Settings::default(),
        &[],
        &[],
        &StoredSecrets::default(),
        &facts(),
    );
    let part = catalog_entry(&vm, "local")["walk"]["parts"][0].clone();
    let help = part["help"].as_str().unwrap();
    // The words are the dashboard's own, read from the labels it ships to
    // the tile's page, so renaming the setting there fails here.
    let setting = crate::dashboard::labels()["hiddenVolumes"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(setting, crate::dashboard::HIDDEN_VOLUMES_LABEL);
    let machines = crate::dashboard::SOURCES
        .iter()
        .find(|(id, _)| *id == "hosts")
        .map(|(_, title)| *title)
        .unwrap();
    assert!(
        help.contains(&format!("{machines} tile\u{2019}s page, under {setting}")),
        "the help does not point at the Machines tile's setting"
    );
}

#[test]
fn the_plan_opt_in_has_one_name_on_its_step_and_its_section() {
    let vm = view_of(
        &Settings::default(),
        &[],
        &[],
        &StoredSecrets::default(),
        &facts(),
    );
    for kind in ["anthropic", "openai"] {
        let part = catalog_entry(&vm, kind)["walk"]["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "subscription")
            .cloned()
            .unwrap();
        assert_eq!(part["title"], "Plan limits");
        assert_eq!(part["ready"], "Plan limits");
    }
    assert_eq!(
        plan_usage_section(&Settings::default())["heading"],
        "Plan limits"
    );
}

fn store_with_one_status_page(enabled: bool) -> (tempfile::TempDir, Store, Uuid) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open_in(dir.path(), false).unwrap();
    let mut vendor = StatusVendor::new("Railway", "https://status.railway.app", "abc123", "API");
    vendor.enabled = enabled;
    let id = vendor.id;
    store.upsert_status_vendor(vendor);
    (dir, store, id)
}

#[test]
fn a_status_page_change_replaces_the_component_and_name_and_keeps_the_rest() {
    let (_dir, mut store, id) = store_with_one_status_page(false);
    let before = store.status_vendors().len();

    let said = save_status_vendor(
        &mut store,
        Some(&id.to_string()),
        " Railway Builds ",
        // A different address is ignored: a change never repoints a row.
        "https://elsewhere.example.com",
        "def456",
        "Builds",
    )
    .expect("a change");
    assert_eq!(said, "Saved Railway Builds.");

    let vendors = store.status_vendors();
    assert_eq!(vendors.len(), before, "replaced, not appended");
    assert_eq!(vendors[0].id, id);
    assert_eq!(vendors[0].label, "Railway Builds");
    assert_eq!(vendors[0].component_id, "def456");
    assert_eq!(vendors[0].component_label, "Builds");
    assert_eq!(vendors[0].base_url, "https://status.railway.app");
    assert!(!vendors[0].enabled, "a paused page stays paused");
}

#[test]
fn a_status_page_change_with_an_unknown_id_is_refused_and_writes_nothing() {
    let (_dir, mut store, id) = store_with_one_status_page(true);
    let before = store.status_vendors().to_vec();

    for unknown in [Uuid::new_v4().to_string(), "not-a-uuid".to_owned()] {
        let refused = save_status_vendor(
            &mut store,
            Some(&unknown),
            "Other",
            "https://status.railway.app",
            "def456",
            "Builds",
        );
        assert_eq!(
            refused,
            Err("Skipped \u{2014} unknown status page.".to_owned())
        );
    }
    assert_eq!(store.status_vendors(), before.as_slice());
    assert_eq!(store.status_vendors()[0].id, id);
}

#[test]
fn a_status_page_change_still_needs_a_name_and_a_component() {
    let (_dir, mut store, id) = store_with_one_status_page(true);
    let before = store.status_vendors().to_vec();
    let id = id.to_string();
    assert!(save_status_vendor(&mut store, Some(&id), " ", "", "def456", "Builds").is_err());
    assert!(save_status_vendor(&mut store, Some(&id), "Railway", "", "", "").is_err());
    assert_eq!(store.status_vendors(), before.as_slice());
}

#[test]
fn a_status_page_with_no_id_is_added_under_a_new_one() {
    let (_dir, mut store, id) = store_with_one_status_page(true);
    let said = save_status_vendor(
        &mut store,
        None,
        "Neon",
        "https://neonstatus.com",
        "x1",
        "Compute",
    )
    .expect("an add");
    assert_eq!(said, "Added Neon.");
    assert_eq!(store.status_vendors().len(), 2);
    assert_ne!(store.status_vendors()[1].id, id);
}
#[test]
fn a_vendor_needs_a_name_a_component_and_an_https_url() {
    let vendor = validated_vendor(
        "  Railway ",
        " https://status.railway.app/ ",
        "abc123",
        "API",
    )
    .expect("a complete form");
    assert_eq!(vendor.label, "Railway");
    assert_eq!(
        vendor.base_url, "https://status.railway.app",
        "stored normalised, so the adapter's own path is never doubled"
    );
    assert_eq!(vendor.component_id, "abc123");
    assert_eq!(vendor.component_label, "API");
    assert!(vendor.enabled);

    assert_eq!(
        validated_vendor("  ", "https://status.railway.app", "abc123", "API"),
        Err("Skipped — a name is required.".to_owned())
    );
    // Both halves, because a stored id with no label hides a later rename
    // and a stored label with no id polls nothing.
    assert_eq!(
        validated_vendor("Railway", "https://status.railway.app", "", "API"),
        Err("Skipped — pick a component first.".to_owned())
    );
    assert_eq!(
        validated_vendor("Railway", "https://status.railway.app", "abc123", ""),
        Err("Skipped — pick a component first.".to_owned())
    );
}

/// The URL is re-checked at save, and says the same thing it said at probe:
/// the field stays editable after an answer lands, so what was probed and
/// what is about to be stored are not necessarily the same string.
#[test]
fn a_rejected_url_is_refused_at_save_in_the_probes_own_words() {
    assert_eq!(
        validated_vendor("Railway", "http://status.railway.app", "abc123", "API"),
        Err(format!(
            "Skipped — {}.",
            ProbeError::Insecure.user_message()
        ))
    );
    assert_eq!(
        validated_vendor("Railway", "status.railway.app", "abc123", "API"),
        Err(format!(
            "Skipped — {}.",
            ProbeError::Malformed.user_message()
        ))
    );
}

/// #819: removing a host or a status page asks first, in Rust's words, and
/// the act has the one name the walk's removal step uses.
#[test]
fn removing_a_host_or_a_status_page_says_what_it_costs_in_rusts_words() {
    let (mut settings, hosts, repos, stored) = sample();
    // One host carries an alert override, keyed the way the store keys it.
    settings.machine_alerts.overrides.insert(
        hosts[0].id.to_string(),
        store::machine_alerts::MachineThresholds::default(),
    );
    let vendor = StatusVendor::new("Example Cloud", "https://status.example.com", "abc", "API");
    let vm = view(
        StoreSections {
            vendors: std::slice::from_ref(&vendor),
            ..sections(&settings, &hosts, &repos)
        },
        &stored,
        &facts(),
        CrashFacts::default(),
        no_updates(),
    );
    // The row's sentence is the one built for that host's own facts.
    for (i, host) in hosts.iter().enumerate() {
        assert_eq!(
            vm["hosts"]["rows"][i]["removePrompt"],
            json!(host_remove_prompt(
                host,
                stored.host_token(host.id),
                &settings.machine_alerts
            ))
        );
    }
    let first = vm["hosts"]["rows"][0]["removePrompt"].as_str().unwrap();
    assert!(
        first.ends_with("its alert settings are forgotten."),
        "{first}"
    );
    for row in &vm["hosts"]["rows"].as_array().unwrap()[1..] {
        let prompt = row["removePrompt"].as_str().unwrap();
        assert!(!prompt.contains("alert"), "{prompt}");
    }
    assert_eq!(
        vm["services"]["rows"][0]["removePrompt"],
        "Remove Example Cloud? It leaves the Service Health tile."
    );
    let walk = &vm["connections"]["walkLabels"]["removeFinishLabel"];
    assert_eq!(vm["hosts"]["removeLabel"], *walk);
    assert_eq!(vm["services"]["removeLabel"], *walk);
    assert!(vm["hosts"]["deleteLabel"].is_null());
    assert!(vm["services"]["deleteLabel"].is_null());
}

/// #819: a host's token in all three states, through the rendered rows and
/// not through the helper production calls.
#[test]
fn each_host_row_says_its_token_state_in_the_remove_prompt() {
    let stored_host = Host::new("lab-a", "100.64.0.1");
    let unread_host = Host::new("lab-b", "100.64.0.2");
    let bare_host = Host::new("lab-c", "100.64.0.3");
    let hosts = [stored_host.clone(), unread_host.clone(), bare_host.clone()];
    let stored = StoredSecrets {
        hosts: [stored_host.id].into_iter().collect(),
        hosts_unread: [unread_host.id].into_iter().collect(),
        ..StoredSecrets::default()
    };
    let tab = hosts_tab(
        &hosts,
        &stored,
        &[],
        &[],
        no_agent(),
        &[],
        &MachineAlerts::default(),
    );
    let prompt = |i: usize| tab["rows"][i]["removePrompt"].as_str().unwrap().to_owned();
    assert_eq!(
        prompt(0),
        "Remove lab-a? It leaves the cockpit and its token is deleted from the credential store."
    );
    assert_eq!(
        prompt(1),
        "Remove lab-b? It leaves the cockpit and any token it has is deleted from the credential store."
    );
    assert_eq!(prompt(2), "Remove lab-c? It leaves the cockpit.");
    // The Hosts badge still reads an unread token as no token; the Sources
    // row is pinned in `a_hosts_sources_row_does_not_call_an_unread_token_missing`.
    assert_eq!(tab["rows"][1]["tokenStored"], false);
}

/// #819: the host confirm names only what removing THAT host costs.
#[test]
fn a_hosts_remove_prompt_names_only_what_it_has() {
    let mut alerts = MachineAlerts::default();
    let bare = Host::new("lab-edge", "100.64.0.9");
    assert_eq!(
        host_remove_prompt(&bare, StoredKey::Absent, &alerts),
        "Remove lab-edge? It leaves the cockpit."
    );
    // A plain-HTTP host with a token: no pin is mentioned.
    assert_eq!(
        host_remove_prompt(&bare, StoredKey::Stored, &alerts),
        "Remove lab-edge? It leaves the cockpit and its token is deleted from the credential store."
    );
    // A paired host without a token: no token is mentioned.
    let mut paired = Host::new("ubu-01", "100.64.0.1");
    paired.tls_fingerprint = Some("45:39:AF".into());
    assert_eq!(
        host_remove_prompt(&paired, StoredKey::Absent, &alerts),
        "Remove ubu-01? It leaves the cockpit and its pinned certificate is forgotten."
    );
    // A store that would not answer is not "no token": removal deletes
    // whatever is there.
    assert_eq!(
        host_remove_prompt(&bare, StoredKey::Unread, &alerts),
        "Remove lab-edge? It leaves the cockpit and any token it has is deleted from the credential store."
    );
    // Alert overrides, or only an acknowledged warning, are a cost too.
    alerts.overrides.insert(
        bare.id.to_string(),
        store::machine_alerts::MachineThresholds::default(),
    );
    assert_eq!(
        host_remove_prompt(&bare, StoredKey::Absent, &alerts),
        "Remove lab-edge? It leaves the cockpit and its alert settings are forgotten."
    );
    let mut acked = MachineAlerts::default();
    acked.acknowledged_warnings.insert(
        paired.id.to_string(),
        store::machine_alerts::AcknowledgedWarnings::default(),
    );
    assert_eq!(
        host_remove_prompt(&paired, StoredKey::Stored, &acked),
        "Remove ubu-01? It leaves the cockpit, its token is deleted from the credential store, its pinned certificate is forgotten and its alert settings are forgotten."
    );
}

#[test]
fn the_services_tab_lists_every_configured_vendor() {
    let (settings, hosts, repos, stored) = sample();
    let mut vendor = StatusVendor::new("Railway", "https://status.railway.app", "abc123", "API");
    vendor.enabled = false;
    let vm = view(
        StoreSections {
            vendors: std::slice::from_ref(&vendor),
            ..sections(&settings, &hosts, &repos)
        },
        &stored,
        &facts(),
        CrashFacts::default(),
        no_updates(),
    );
    let rows = vm["services"]["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], json!(vendor.id.to_string()));
    assert_eq!(rows[0]["label"], "Railway");
    assert_eq!(rows[0]["baseUrl"], "https://status.railway.app");
    assert_eq!(
        rows[0]["component"], "API",
        "the component's name at the moment it was picked, so a vendor's \
         later rename is visible rather than resolved by guesswork"
    );
    assert_eq!(rows[0]["enabled"], json!(false));
}

/// A store with no vendors says so — it does not render an empty list under
/// a heading and leave the operator to infer whether anything is watched.
#[test]
fn a_store_with_no_vendors_says_so_rather_than_showing_nothing() {
    let (settings, hosts, repos, stored) = sample();
    let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
    assert_eq!(vm["services"]["rows"].as_array().expect("rows").len(), 0);
    assert!(vm["services"]["empty"]
        .as_str()
        .expect("an empty line")
        .contains("No status pages"));
}

// MARK: - the Accounts tab

/// One GitHub account pointing at its own credential item — what
/// `store::source_save` mints for a created account.
fn account(label: &str) -> VendorAccount {
    let account = VendorAccount::new(VendorKind::GitHub, label, "");
    VendorAccount {
        secret_account: SecretKey::VendorToken(account.id).account(),
        ..account
    }
}

fn owned_by(account: &VendorAccount, slug: &str) -> TrackedRepo {
    TrackedRepo {
        account_id: Some(account.id),
        ..TrackedRepo::new(slug)
    }
}

/// The issue's fixture: one account and the two repos it fetches.
fn one_account_and_two_repos() -> (VendorAccount, Vec<TrackedRepo>) {
    let account = account("work");
    let repos = vec![
        owned_by(&account, "acme/widget"),
        owned_by(&account, "acme/gadget"),
    ];
    (account, repos)
}

/// [`view`] over one account list — every Accounts-tab test's shape.
fn accounts_view(
    accounts: &[VendorAccount],
    repos: &[TrackedRepo],
    stored: &StoredSecrets,
) -> Value {
    let settings = sample().0;
    view(
        StoreSections {
            accounts,
            ..sections(&settings, &[], repos)
        },
        stored,
        &facts(),
        CrashFacts::default(),
        no_updates(),
    )
}

fn account_rows(vm: &Value) -> Vec<Value> {
    vm["accounts"]["rows"].as_array().expect("rows").clone()
}

/// The sentence the account's Remove source step shows, if removal costs
/// something.
fn remove_help(vm: &Value, id: Uuid) -> Option<String> {
    vm["connections"]["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["entityId"] == id.to_string())
        .expect("the account's row")["walk"]["removeHelp"]
        .as_str()
        .map(str::to_owned)
}

/// #863: the bulk re-home picks exactly what the unattributed list shows
/// (no account, or one that was removed) and nothing already attributed.
#[test]
fn rehome_unattributed_picks_exactly_the_listed_repos() {
    let (work, mut repos) = one_account_and_two_repos();
    let accounts = vec![work.clone(), account("personal")];
    repos.push(TrackedRepo::new("acme/orphan"));
    let mut gone = TrackedRepo::new("acme/removed");
    gone.account_id = Some(Uuid::from_u128(404));
    repos.push(gone);
    let target = accounts[1].id;

    let moved = rehome_unattributed(&repos, &accounts, target).expect("moves");
    assert_eq!(
        moved,
        vec!["acme/orphan".to_owned(), "acme/removed".to_owned()]
    );
    let tab = accounts_tab(&accounts, &repos, &StoredSecrets::default());
    assert_eq!(
        tab["unattributed"].as_array().expect("rows").len(),
        moved.len()
    );
}

#[test]
fn rehome_unattributed_refuses_an_unknown_account_and_an_empty_list() {
    let (work, mut repos) = one_account_and_two_repos();
    repos.push(TrackedRepo::new("acme/orphan"));
    assert_eq!(
        rehome_unattributed(&repos, std::slice::from_ref(&work), Uuid::from_u128(1)),
        Err(store::accounts::UNKNOWN_ACCOUNT.to_owned())
    );
    let (work, repos) = one_account_and_two_repos();
    assert_eq!(
        rehome_unattributed(&repos, std::slice::from_ref(&work), work.id),
        Err(NOTHING_TO_REHOME_MESSAGE.to_owned())
    );
}

/// #863: the card, the unwatch button and the bulk re-home are all worded
/// by Rust.
#[test]
fn the_accounts_tab_words_fetch_here_unwatch_and_fetch_all() {
    let (work, repos) = one_account_and_two_repos();
    let tab = accounts_tab(&[work], &repos, &StoredSecrets::default());
    for field in ["fetchHereLabel", "orgRemoveButtonLabel", "fetchAllLabel"] {
        assert!(
            tab[field].as_str().is_some_and(|label| !label.is_empty()),
            "{field} is empty"
        );
    }
    let options = tab["fetchAllOptions"].as_array().expect("options");
    assert_eq!(
        options[0]["value"],
        json!(""),
        "the placeholder comes first"
    );
    assert!(options
        .iter()
        .all(|o| o["label"] != json!(UNATTRIBUTED_LABEL)));
}

#[test]
fn rehomed_status_counts() {
    assert_eq!(rehomed_status(1, "work"), "Moved 1 repo to work.");
    assert_eq!(rehomed_status(3, "work"), "Moved 3 repos to work.");
}

/// The reason this function exists at all: a repo whose account is removed
/// is unattributed, and the operator is owed that list *before* the removal
/// rather than after.
#[test]
fn removing_an_account_reports_the_repos_it_orphans() {
    let (account, repos) = one_account_and_two_repos();
    assert_eq!(
        account_removal_impact(&repos, account.id),
        vec!["acme/widget".to_owned(), "acme/gadget".to_owned()]
    );
}

/// Only the repos this account actually fetches. An unattributed repo is
/// already unattributed — counting it would overstate the damage — and one
/// belonging to another account is not this removal's business.
#[test]
fn the_impact_counts_only_the_repos_this_account_fetches() {
    let (work, mut repos) = one_account_and_two_repos();
    let personal = account("personal");
    repos.push(owned_by(&personal, "acme/pipe-fitting"));
    repos.push(TrackedRepo::new("acme/orphan"));

    assert_eq!(
        account_removal_impact(&repos, personal.id),
        vec!["acme/pipe-fitting".to_owned()]
    );
    assert_eq!(account_removal_impact(&repos, work.id).len(), 2);
    assert!(account_removal_impact(&repos, Uuid::from_u128(999)).is_empty());
}

/// `stored` is the credential badge and is never defaulted: an account with
/// no token yet is `false`, not a row missing the key.
#[test]
fn the_settings_view_reports_whether_each_account_has_a_credential() {
    let (account, repos) = one_account_and_two_repos();
    let one = std::slice::from_ref(&account);

    let vm = accounts_view(one, &repos, &StoredSecrets::default());
    let rows = account_rows(&vm);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], json!(account.id.to_string()));
    assert_eq!(rows[0]["label"], "work");
    assert_eq!(rows[0]["vendor"], "github");
    assert_eq!(rows[0]["enabled"], json!(true));
    assert_eq!(
        rows[0]["stored"],
        json!(false),
        "an account with no token yet is false, not absent from the payload"
    );

    let stored = StoredSecrets {
        account_keys: [(account.id, StoredKey::Stored)].into_iter().collect(),
        ..StoredSecrets::default()
    };
    let rows = account_rows(&accounts_view(one, &repos, &stored));
    assert_eq!(rows[0]["stored"], json!(true));
}

/// The row carries the consequence before anything is clicked, so the
/// operator decides knowingly rather than discovering it afterwards.
#[test]
fn an_account_row_names_the_repos_its_removal_would_orphan() {
    let (account, repos) = one_account_and_two_repos();
    let rows = account_rows(&accounts_view(
        std::slice::from_ref(&account),
        &repos,
        &StoredSecrets::default(),
    ));
    let slugs: Vec<&str> = rows[0]["repos"]
        .as_array()
        .expect("repo rows")
        .iter()
        .map(|repo| repo["slug"].as_str().expect("slug"))
        .collect();
    assert_eq!(
        slugs,
        vec!["acme/widget", "acme/gadget"],
        "the slugs themselves, not just a count — a number names nothing"
    );
    let vm = accounts_view(
        std::slice::from_ref(&account),
        &repos,
        &StoredSecrets::default(),
    );
    let prompt = remove_help(&vm, account.id).expect("a prompt");
    assert!(prompt.contains("acme/widget"), "{prompt}");
    assert!(prompt.contains("acme/gadget"), "{prompt}");
}

fn discovered(full_name: &str, owner: &str, is_org: bool, archived: bool) -> github::RepoRef {
    github::RepoRef {
        full_name: full_name.into(),
        owner_login: owner.into(),
        owner_is_org: is_org,
        archived,
    }
}

/// The search's whole vocabulary in one answer: checked (tracked by this
/// account, with the untrack consequence when workflows are configured),
/// foreign (another account's, named), by-name (tracked but not in this
/// token's grants), archived, and offered (granted, untracked).
#[test]
fn search_marks_tracked_foreign_and_archived() {
    let mut mine = account("work");
    mine.orgs = Some(vec!["acme".into()]);
    let other = account("personal");
    let repos = vec![
        TrackedRepo {
            account_id: Some(mine.id),
            watched_workflows: Some(vec!["release.yml".into()]),
            ..TrackedRepo::new("acme/gadget")
        },
        TrackedRepo {
            account_id: Some(other.id),
            ..TrackedRepo::new("acme/other")
        },
        TrackedRepo {
            account_id: Some(mine.id),
            ..TrackedRepo::new("acme/byname")
        },
    ];
    let found = github::AccessibleRepos {
        repos: vec![
            discovered("acme/fresh", "acme", true, false),
            discovered("acme/gadget", "acme", true, false),
            discovered("acme/other", "acme", true, true),
            discovered("beta/tool", "beta", true, false),
            discovered("jdoe/dotfiles", "jdoe", false, false),
        ],
        truncated: false,
    };
    let accounts = [mine.clone(), other.clone()];

    let answer = search_answer(&mine, &found, &repos, &accounts, "ACME");
    assert_eq!(answer["id"], json!(mine.id.to_string()));
    assert_eq!(answer["query"], "ACME");
    let rows = answer["results"].as_array().expect("result rows");
    assert!(
        !rows.iter().any(|row| row["slug"] == "beta/tool"),
        "only what matches"
    );
    let row = |slug: &str| {
        rows.iter()
            .find(|row| row["slug"] == slug)
            .unwrap_or_else(|| panic!("no row for {slug}"))
            .clone()
    };
    let gadget = row("acme/gadget");
    assert_eq!(gadget["tracked"], json!(true));
    assert!(gadget["trackedBy"].is_null());
    assert_eq!(gadget["granted"], json!(true));
    let prompt = gadget["untrackPrompt"].as_str().expect("a consequence");
    assert!(prompt.contains("release.yml"), "{prompt}");
    assert_eq!(
        (gadget["matchStart"].clone(), gadget["matchEnd"].clone()),
        (json!(0), json!(4))
    );

    let foreign = row("acme/other");
    assert_eq!(foreign["tracked"], json!(false));
    assert_eq!(foreign["trackedBy"], json!("personal"));
    assert_eq!(foreign["archived"], json!(true));

    let byname = row("acme/byname");
    assert_eq!(byname["tracked"], json!(true));
    assert_eq!(
        byname["granted"],
        json!(false),
        "tracked by name, outside this token's grants — shown, not vanished"
    );
    assert!(byname["untrackPrompt"].is_null(), "no workflows, no prompt");

    let fresh = row("acme/fresh");
    assert_eq!(fresh["tracked"], json!(false));
    assert!(fresh["trackedBy"].is_null());
    // Three granted acme repos and the tracked-by-name one, of the five
    // the token can read.
    assert_eq!(answer["countLabel"], "4 of 5 match");
    assert!(answer["moreLabel"].is_null());
}

#[test]
fn search_puts_this_accounts_tracked_first_then_slug_order() {
    let mine = account("work");
    let repos = vec![owned_by(&mine, "acme/zeta")];
    let found = github::AccessibleRepos {
        repos: vec![
            discovered("acme/mid", "acme", true, false),
            discovered("acme/zeta", "acme", true, false),
            discovered("Acme/Alpha", "Acme", true, false),
        ],
        truncated: false,
    };
    let answer = search_answer(&mine, &found, &repos, std::slice::from_ref(&mine), "acme");
    let slugs: Vec<&str> = answer["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["slug"].as_str().unwrap())
        .collect();
    assert_eq!(slugs, ["acme/zeta", "Acme/Alpha", "acme/mid"]);
}

#[test]
fn search_caps_results_and_says_how_many_more() {
    let mine = account("work");
    let found = github::AccessibleRepos {
        repos: (0..900)
            .map(|i| discovered(&format!("acme/repo-{i:03}"), "acme", true, false))
            .collect(),
        truncated: false,
    };
    let answer = search_answer(&mine, &found, &[], std::slice::from_ref(&mine), "repo");
    assert_eq!(
        answer["results"].as_array().unwrap().len(),
        SEARCH_RESULT_CAP
    );
    assert_eq!(SEARCH_RESULT_CAP, 50);
    assert_eq!(answer["countLabel"], "900 of 900 match");
    assert_eq!(answer["moreLabel"], "850 more match — keep typing");
    // An empty box answers nothing and says nothing.
    let empty = search_answer(&mine, &found, &[], std::slice::from_ref(&mine), "  ");
    assert!(empty["results"].as_array().unwrap().is_empty());
    assert!(empty["countLabel"].is_null());
    assert!(empty["moreLabel"].is_null());
}

#[test]
fn search_offers_add_by_name_only_for_an_unlisted_full_slug() {
    let mine = account("work");
    let other = account("personal");
    let repos = vec![owned_by(&other, "beta/elsewhere")];
    let found = github::AccessibleRepos {
        repos: vec![discovered("acme/gadget", "acme", true, false)],
        truncated: false,
    };
    let accounts = [mine.clone(), other];
    let ask =
        |query: &str| search_answer(&mine, &found, &repos, &accounts, query)["addByName"].clone();
    let offer = ask(" globex/ledger ");
    assert_eq!(offer["slug"], "globex/ledger");
    assert_eq!(offer["label"], "Add globex/ledger by name");
    assert!(ask("acme/gadget").is_null(), "listed: tick it instead");
    assert!(ask("ACME/Gadget").is_null(), "listed, in any case");
    assert!(ask("beta/elsewhere").is_null(), "already tracked");
    assert!(ask("cargo").is_null(), "not a full owner/name");
    assert!(ask("acme/").is_null());
}

#[test]
fn the_truncated_note_names_the_cap() {
    assert!(
        DISCOVERY_TRUNCATED_NOTE.contains("5,000"),
        "{DISCOVERY_TRUNCATED_NOTE}"
    );
}

/// The organizations offered on the card: one this account watches, one
/// another account watches (named), and never a person's login.
#[test]
fn discovered_orgs_say_who_watches_them() {
    let mut mine = account("work");
    mine.orgs = Some(vec!["acme".into()]);
    let mut home = account("home");
    home.orgs = Some(vec!["BETA".into()]);
    let found = github::AccessibleRepos {
        repos: vec![
            discovered("acme/r", "acme", true, false),
            discovered("beta/x", "beta", true, false),
            discovered("jdoe/dotfiles", "jdoe", false, false),
        ],
        truncated: false,
    };
    let summary = discovery_summary(&mine, &found, &[mine.clone(), home]);
    assert_eq!(
        summary["orgs"],
        json!([
            {"name": "acme", "selected": true, "selectedBy": null},
            {"name": "beta", "selected": false, "selectedBy": "home"},
        ])
    );
}

#[test]
fn the_summary_counts_and_formats_the_total() {
    let mut mine = account("work");
    mine.orgs = Some(vec!["acme".into()]);
    let found = github::AccessibleRepos {
        repos: (0..1031)
            .map(|i| discovered(&format!("acme/r{i}"), "acme", true, false))
            .collect(),
        truncated: false,
    };
    let summary = discovery_summary(&mine, &found, std::slice::from_ref(&mine));
    assert_eq!(summary["id"], json!(mine.id.to_string()));
    assert_eq!(summary["total"], json!(1031));
    assert_eq!(summary["totalLabel"], "This token can read 1,031 repos");
    assert!(summary["truncatedNote"].is_null());
    assert!(summary["reason"].is_null());
    assert_eq!(
        summary["orgs"],
        json!([{"name": "acme", "selected": true, "selectedBy": null}])
    );
    let one = github::AccessibleRepos {
        repos: vec![discovered("acme/r", "acme", true, false)],
        truncated: false,
    };
    assert_eq!(
        discovery_summary(&mine, &one, std::slice::from_ref(&mine))["totalLabel"],
        "This token can read 1 repo"
    );
}

#[test]
fn a_truncated_discovery_says_so_rather_than_reading_as_complete() {
    let mine = account("work");
    let found = github::AccessibleRepos {
        repos: Vec::new(),
        truncated: true,
    };
    let summary = discovery_summary(&mine, &found, std::slice::from_ref(&mine));
    assert!(
        summary["truncatedNote"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "a capped walk must say so, or it reads as covered-everything"
    );
}

#[test]
fn account_rows_group_repos_by_owner() {
    let mine = account("work");
    let repos = vec![
        owned_by(&mine, "acme/b"),
        owned_by(&mine, "jdoe/x"),
        owned_by(&mine, "acme/a"),
    ];
    let rows = account_rows(&accounts_view(
        std::slice::from_ref(&mine),
        &repos,
        &StoredSecrets::default(),
    ));
    let groups = rows[0]["repoGroups"].as_array().expect("groups");
    let shape: Vec<(String, String, Vec<String>)> = groups
        .iter()
        .map(|g| {
            (
                g["owner"].as_str().unwrap().to_owned(),
                g["label"].as_str().unwrap().to_owned(),
                g["repos"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r["slug"].as_str().unwrap().to_owned())
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        vec![
            (
                "acme".into(),
                "acme · 2".into(),
                vec!["acme/a".into(), "acme/b".into()]
            ),
            ("jdoe".into(), "jdoe · 1".into(), vec!["jdoe/x".into()]),
        ]
    );
    // The flat list stays, for the tracked check.
    assert_eq!(rows[0]["repos"].as_array().unwrap().len(), 3);
}

#[test]
fn the_repos_screen_labels_are_rusts() {
    let mine = account("work");
    let vm = accounts_view(std::slice::from_ref(&mine), &[], &StoredSecrets::default());
    let tab = &vm["accounts"];
    assert_eq!(tab["reposHeading"], "Watched repos");
    assert_eq!(tab["searchLabel"], "Add a repo");
    assert_eq!(tab["searchPlaceholder"], "Type part of a repo name");
    assert_eq!(tab["untrackLabel"], "Stop tracking");
    assert_eq!(tab["watchingLabel"], "watching");
    assert!(
        tab["pollLabel"].as_str().is_some_and(|s| !s.is_empty()),
        "the watched-repo checkbox needs a caption and accessible name"
    );
    assert_eq!(
        tab["discoverFailedLabel"],
        "Couldn't read what this token can access. Open this account again to retry."
    );
    // The modal's own words went with it.
    for retired in [
        "configureReposLabel",
        "pickerHeading",
        "closeLabel",
        "slugLabel",
        "addLabel",
    ] {
        assert!(tab.get(retired).is_none(), "{retired} outlived the modal");
    }
}

/// Every branch of the checkbox: add, adopt, refuse-foreign, remove, and
/// the idempotent no-ops that make a double-click harmless.
#[test]
fn a_tracked_checkbox_change_resolves_to_exactly_one_action() {
    let mine = account("work");
    let other = account("personal");
    let accounts = [mine.clone(), other.clone()];
    let repos = vec![
        TrackedRepo {
            account_id: Some(mine.id),
            ..TrackedRepo::new("acme/mine")
        },
        TrackedRepo {
            account_id: Some(other.id),
            ..TrackedRepo::new("acme/theirs")
        },
        TrackedRepo::new("acme/orphan"),
    ];

    match tracked_change("acme/new", mine.id, true, &repos, &accounts) {
        Ok(TrackChange::Add(repo)) => {
            assert_eq!(repo.slug, "acme/new");
            assert_eq!(repo.account_id, Some(mine.id));
        }
        wrong => panic!("expected Add, got {wrong:?}"),
    }
    assert!(
        matches!(
            tracked_change("acme/mine", mine.id, true, &repos, &accounts),
            Ok(TrackChange::Noop)
        ),
        "re-checking what is already checked is not an error"
    );
    assert!(
        matches!(
            tracked_change("acme/orphan", mine.id, true, &repos, &accounts),
            Ok(TrackChange::Adopt(slug)) if slug == "acme/orphan"
        ),
        "checking an unattributed repo is the explicit adoption the pass refuses to guess"
    );
    let err = tracked_change("acme/theirs", mine.id, true, &repos, &accounts)
        .expect_err("another account's repo is refused");
    assert!(err.contains("personal"), "the refusal names the owner");
    assert!(
        tracked_change("not-a-slug", mine.id, true, &repos, &accounts).is_err(),
        "an invalid name is refused, not stored"
    );

    assert!(matches!(
        tracked_change("acme/mine", mine.id, false, &repos, &accounts),
        Ok(TrackChange::Remove(slug)) if slug == "acme/mine"
    ));
    assert!(
        matches!(
            tracked_change("acme/gone", mine.id, false, &repos, &accounts),
            Ok(TrackChange::Noop)
        ),
        "unchecking what is not tracked is not an error"
    );
    assert!(
        tracked_change("acme/theirs", mine.id, false, &repos, &accounts).is_err(),
        "another account's repo is not this checkbox's to remove"
    );
    assert!(
        tracked_change("acme/orphan", mine.id, false, &repos, &accounts).is_err(),
        "an unattributed repo's removal belongs to the portfolio, not a picker"
    );
}

/// The stored selection always renders — the panel must be editable
/// offline, so the checked rows never depend on a discovery request.
#[test]
fn an_accounts_row_carries_its_selected_orgs() {
    let mut watching = account("work");
    watching.orgs = Some(vec!["acme".into(), "beta".into()]);
    let fresh = account("personal");
    let rows = account_rows(&accounts_view(
        &[watching, fresh],
        &[],
        &StoredSecrets::default(),
    ));
    assert_eq!(rows[0]["orgs"], json!(["acme", "beta"]));
    assert_eq!(
        rows[1]["orgs"],
        json!([]),
        "never-configured renders as an empty list, not a missing key"
    );
}

/// First-owner-wins-at-poll was the alternative; a refusal at the gate is
/// visible, testable, and keeps the poll planner free of tie-break policy.
#[test]
fn an_org_already_watched_by_another_account_is_refused() {
    let mut work = account("work");
    work.orgs = Some(vec!["acme".into()]);
    let personal = account("personal");
    let accounts = [work.clone(), personal.clone()];

    let err = validated_org("acme", personal.id, &accounts).expect_err("must refuse");
    assert!(err.contains("work"), "the refusal names the owner: {err}");
    assert_eq!(
        validated_org(" acme ", work.id, &accounts).expect("own selection is fine"),
        "acme",
        "trimmed, and re-selecting on the owning account is not a conflict"
    );
    assert!(
        validated_org("   ", personal.id, &accounts).is_err(),
        "a stray space is not an organization"
    );
    assert_eq!(
        validated_org("beta", personal.id, &accounts).expect("a free org"),
        "beta"
    );
    // One name a time: a list would be stored as one organization that no
    // read can find.
    for list in ["beta, gamma", "beta gamma", "beta,gamma"] {
        assert_eq!(
            validated_org(list, personal.id, &accounts),
            Err("Skipped \u{2014} watch one organization at a time.".to_owned())
        );
    }
}

/// The removal consequence now has two halves, worded from one place: the
/// repos that become unattributed, and the orgs whose runner watching
/// stops with the account's token.
#[test]
fn the_removal_prompt_names_the_orgs_that_stop_being_watched() {
    let mut watching = account("work");
    watching.orgs = Some(vec!["acme".into()]);
    let vm = accounts_view(
        std::slice::from_ref(&watching),
        &[],
        &StoredSecrets::default(),
    );
    let prompt = remove_help(&vm, watching.id).expect("a prompt");
    assert!(prompt.contains("acme"), "{prompt}");

    let status = account_removed_status("work", &[], &["acme".to_owned()]);
    assert!(status.contains("acme"), "status should name removed org");
    assert_eq!(
        account_removed_status("work", &[], &[]),
        "Removed work.",
        "no orgs, no repos — no clause invented for either"
    );
}

/// Null, not an empty warning: an account nothing depends on is removed the
/// way a host is, and a confirmation step over no consequence is noise that
/// teaches the operator to click through the one that matters.
#[test]
fn an_account_with_no_repos_has_nothing_to_warn_about() {
    let account = account("spare");
    let vm = accounts_view(
        std::slice::from_ref(&account),
        &[],
        &StoredSecrets::default(),
    );
    assert_eq!(account_rows(&vm)[0]["repos"], json!([]));
    assert_eq!(remove_help(&vm, account.id), None);
}

/// The removal's own receipt names them too. The row said it beforehand;
/// this is what the operator is left holding after.
#[test]
fn the_removal_status_names_what_was_left_unattributed() {
    let line = account_removed_status("work", &[], &[]);
    assert_eq!(line, "Removed work.");

    let line = account_removed_status("work", &["acme/widget".to_owned()], &[]);
    assert!(
        line.starts_with("Removed work."),
        "line should start with Removed work."
    );
    assert!(
        line.contains("acme/widget"),
        "line should name orphaned repo"
    );
    assert!(
        line.contains("unattributed"),
        "line should explain repos are unattributed"
    );
}

/// A credential store that would not answer is not "no token stored": the
/// steps say so and Next does not demand a new token, so the account can
/// still be renamed or its organizations changed. The row says `Not read`.
#[test]
fn a_store_that_will_not_answer_is_not_a_missing_token_on_the_steps() {
    let (work, repos) = one_account_and_two_repos();
    let stored = StoredSecrets {
        account_keys: [(work.id, StoredKey::Unread)].into_iter().collect(),
        ..StoredSecrets::default()
    };
    let vm = accounts_view(std::slice::from_ref(&work), &repos, &stored);
    let row = vm["connections"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["entityId"] == work.id.to_string())
        .unwrap()
        .clone();
    let secret = &row["walk"]["parts"][0]["secret"];
    assert_eq!(secret["stored"], true, "the step must not demand a token");
    assert!(secret["storedLabel"]
        .as_str()
        .unwrap()
        .contains("didn\u{2019}t answer"));
    assert_eq!(row["status"], row_status_not_read());
    // ...and the card's token badge, which is neither "stored" nor "none".
    let card = &account_rows(&vm)[0];
    assert_eq!(card["unread"], true);
    assert_eq!(card["stored"], false);

    // An account whose item name nothing recognises is a distinct finding:
    // it stays absent, so the repair path still asks for a token.
    let vm = accounts_view(
        std::slice::from_ref(&work),
        &repos,
        &StoredSecrets::default(),
    );
    let walk = &vm["connections"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["entityId"] == work.id.to_string())
        .unwrap()["walk"];
    assert_eq!(walk["parts"][0]["secret"]["stored"], false);
    assert_eq!(account_rows(&vm)[0]["unread"], false);
}

/// A store with no accounts has no row, and the steps Add source opens have
/// none either: the account is created at Finish, so they name no row.
#[test]
fn a_store_with_no_accounts_offers_steps_that_name_no_row() {
    let vm = accounts_view(&[], &[], &StoredSecrets::default());
    assert!(account_rows(&vm).is_empty());
    let walk = &catalog_entry(&vm, "account")["walk"];
    assert!(walk["row"].is_null());
    assert_eq!(walk["pick"], false);
    assert_eq!(walk["parts"][0]["secret"]["stored"], false);
    assert_eq!(walk["parts"][0]["inputs"][0]["value"], "");
    assert_eq!(walk["parts"][1]["inputs"][0]["value"], "");
}

/// Each account's row carries its own steps, filled from that account, so
/// opening one cannot show or edit another's.
#[test]
fn each_account_row_carries_steps_keyed_by_that_account() {
    let (mut work, repos) = one_account_and_two_repos();
    work.orgs = Some(vec!["acme".to_owned(), "globex".to_owned()]);
    let personal = account("personal");
    let stored = StoredSecrets {
        account_keys: [(work.id, StoredKey::Stored)].into_iter().collect(),
        ..StoredSecrets::default()
    };
    let vm = accounts_view(&[work.clone(), personal.clone()], &repos, &stored);
    let rows = vm["connections"]["rows"].as_array().unwrap();
    let walk_of = |id: Uuid| {
        rows.iter()
            .find(|row| row["entityId"] == id.to_string())
            .unwrap()["walk"]
            .clone()
    };
    let (a, b) = (walk_of(work.id), walk_of(personal.id));
    assert_eq!(a["row"], work.id.to_string());
    assert_eq!(b["row"], personal.id.to_string());
    assert_eq!(a["parts"][0]["inputs"][0]["value"], "work");
    assert_eq!(a["parts"][0]["secret"]["stored"], true);
    assert_eq!(b["parts"][0]["inputs"][0]["value"], "personal");
    assert_eq!(b["parts"][0]["secret"]["stored"], false);
    // The removal that costs something says so on the Remove step.
    assert!(a["removeHelp"].as_str().unwrap().contains("acme/widget"));
    assert!(b["removeHelp"].is_null());
}

/// The vendor id on the wire is the store's own spelling. Two copies of it
/// is how the payload starts naming a vendor `VendorKind` refuses.
#[test]
fn the_vendor_id_is_the_one_the_store_serialises() {
    assert_eq!(
        serde_json::to_value(VendorKind::GitHub).expect("serialize"),
        json!(vendor_id(VendorKind::GitHub))
    );
}

// MARK: each part's last read (#855)

/// The part each source's walk can say a last read for, as `(kind, id)`:
/// every one of the parts whose module keeps a last read. GitHub's Token
/// and Organizations, Azure's Monthly budget, This machine and Service
/// health are not here, because nothing records one.
const READ_PARTS: [(&str, &str); 15] = [
    ("anthropic", "api"),
    ("anthropic", "subscription"),
    ("anthropic", "local"),
    ("openai", "api"),
    ("openai", "subscription"),
    ("antigravity", "subscription"),
    ("copilot", "org"),
    ("copilot", "personal"),
    ("copilot", "billed"),
    ("neon", "neon"),
    ("sentry", "usage"),
    ("sentry", "crons"),
    ("vercel", "vercel"),
    ("azure", "export"),
    ("actionsBilling", "billing"),
];

/// A store with every source set up and every part on.
fn everything_on() -> (Settings, StoredSecrets) {
    let settings = Settings {
        neon_org_id: "org-abc".into(),
        sentry_org_slug: "acme".into(),
        sentry_usage_enabled: true,
        sentry_crons_enabled: true,
        vercel_team_id: "team-abc".into(),
        azure_storage_account: "acmestorage".into(),
        azure_cost_container: "cost-exports".into(),
        actions_billing_org: "acme".into(),
        claude_plan_usage_enabled: true,
        claude_local_logs_enabled: true,
        codex_plan_usage_enabled: true,
        antigravity_plan_usage_enabled: true,
        copilot_org_enabled: true,
        copilot_seat_enabled: true,
        copilot_personal_billing_enabled: true,
        copilot_username: "octocat".into(),
        ..Settings::default()
    };
    let stored = StoredSecrets {
        neon: StoredKey::Stored,
        sentry: StoredKey::Stored,
        vercel: StoredKey::Stored,
        actions_billing: StoredKey::Stored,
        anthropic_admin: StoredKey::Stored,
        openai_admin: StoredKey::Stored,
        copilot_personal: StoredKey::Stored,
        ..StoredSecrets::default()
    };
    (settings, stored)
}

fn view_with_reads(settings: &Settings, stored: &StoredSecrets, reads: &PartReads) -> Value {
    view(
        StoreSections {
            part_reads: reads,
            ..sections(settings, &[], &[])
        },
        stored,
        &facts(),
        CrashFacts::default(),
        no_updates(),
    )
}

fn walk_part_of(vm: &Value, kind: &str, id: &str) -> Value {
    catalog_entry(vm, kind)["walk"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("{kind} has no part {id}"))
}

fn failed(text: &str) -> PartRead {
    PartRead {
        last_updated: None,
        last_error: Some(text.into()),
    }
}

#[test]
fn a_part_never_read_has_no_line_and_so_never_says_ok() {
    assert_eq!(last_read_line(&PartRead::default(), 1_000), None);
}

#[test]
fn an_error_is_the_stored_sentence_exactly() {
    let line = last_read_line(&failed("GitHub refused the token."), 1_000).unwrap();
    assert_eq!(
        line,
        json!({"text": "GitHub refused the token.", "attention": true})
    );
}

#[test]
fn a_success_is_a_short_line_with_its_age_frozen_at_the_payload() {
    let read = PartRead {
        last_updated: Some(700),
        last_error: None,
    };
    assert_eq!(
        last_read_line(&read, 1_000).unwrap(),
        json!({"text": "Read OK 5m ago", "attention": false})
    );
}

#[test]
fn a_success_that_carries_an_explanation_keeps_it_beside_its_age() {
    let read = PartRead {
        last_updated: Some(2_800),
        last_error: Some("Answered, but nothing was measured.".into()),
    };
    let line = last_read_line(&read, 10_000).unwrap();
    assert_eq!(line["text"], "Answered, but nothing was measured.");
    assert_eq!(line["detail"], "Last read OK 2h ago");
}

#[test]
fn a_clock_behind_the_read_is_zero_seconds_and_not_a_wrap() {
    let read = PartRead {
        last_updated: Some(2_000),
        last_error: None,
    };
    assert_eq!(
        last_read_line(&read, 1_000).unwrap()["text"],
        "Read OK 0s ago"
    );
}

/// Neon's consumption and invoice, and Actions billing's usage and budget,
/// are one part each: a failure of either is the part's, and a half that
/// has not read cannot hide the other's.
#[test]
fn two_reads_that_make_one_part_report_a_failure_of_either() {
    let ok = |at| PartRead {
        last_updated: Some(at),
        last_error: None,
    };
    let both = PartRead::both(Some(ok(900)), Some(failed("Invoice refused."))).unwrap();
    assert_eq!(both.last_error.as_deref(), Some("Invoice refused."));
    assert_eq!(both.last_updated, Some(900));
    let older = PartRead::both(Some(ok(900)), Some(ok(500))).unwrap();
    assert_eq!(older.last_updated, Some(500));
    assert_eq!(PartRead::both(None, None), None);
    assert_eq!(PartRead::both(Some(ok(1)), None), Some(ok(1)));
}

/// For every part whose module records a last read, a recorded error
/// reaches that part of the walk, in the stored words.
#[test]
fn every_read_part_carries_its_recorded_error_on_the_walk() {
    let (settings, stored) = everything_on();
    let reads = PartReads {
        now: 1_000,
        reads: READ_PARTS
            .iter()
            .map(|(kind, id)| (*kind, *id, failed(&format!("error for {kind}/{id}"))))
            .collect(),
        ..PartReads::default()
    };
    let vm = view_with_reads(&settings, &stored, &reads);
    for (kind, id) in READ_PARTS {
        let part = walk_part_of(&vm, kind, id);
        assert_eq!(part["on"], true, "{kind}/{id} is on in this store");
        assert_eq!(
            part["lastRead"]["text"],
            json!(format!("error for {kind}/{id}")),
            "{kind}/{id}"
        );
    }
    // Nothing else carries one: the parts whose module keeps no last read.
    let carrying: usize = vm["connections"]["catalog"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|e| e["walk"]["parts"].as_array().cloned().unwrap_or_default())
        .filter(|p| !p["lastRead"].is_null())
        .count();
    assert_eq!(carrying, READ_PARTS.len());
}

/// The Sources row's status is configuration alone: the same with and
/// without a recorded read.
#[test]
fn a_last_read_never_changes_a_sources_row() {
    let (settings, stored) = everything_on();
    let reads = PartReads {
        now: 1_000,
        reads: READ_PARTS
            .iter()
            .map(|(kind, id)| (*kind, *id, failed("failed")))
            .collect(),
        ..PartReads::default()
    };
    let without = view_with_reads(&settings, &stored, &PartReads::default());
    let with = view_with_reads(&settings, &stored, &reads);
    assert_eq!(
        with["connections"]["rows"], without["connections"]["rows"],
        "the rows are unchanged"
    );
}

/// A part that is off has nothing read, even if a state is still held for
/// it, and a part that is on with nothing recorded carries no key at all.
#[test]
fn no_line_is_built_for_a_part_that_is_off_or_not_read() {
    let reads = PartReads {
        now: 1_000,
        reads: READ_PARTS
            .iter()
            .map(|(kind, id)| (*kind, *id, failed("stale")))
            .collect(),
        ..PartReads::default()
    };
    let vm = view_with_reads(&Settings::default(), &StoredSecrets::default(), &reads);
    for (kind, id) in READ_PARTS {
        let part = walk_part_of(&vm, kind, id);
        assert!(
            part.get("lastRead").is_none(),
            "{kind}/{id} is off, so nothing was read"
        );
    }
    let (settings, stored) = everything_on();
    let vm = view_with_reads(&settings, &stored, &PartReads::default());
    for (kind, id) in READ_PARTS {
        assert!(walk_part_of(&vm, kind, id).get("lastRead").is_none());
    }
}

/// Each polling state reaches the part of the walk it belongs to, and only
/// that one: a distinct message in every state, read back by `(kind, id)`.
#[test]
fn every_polling_state_maps_to_its_own_part() {
    use crate::usage::UsageState;
    use subscription::Provider;
    let msg = |kind: &str, id: &str| format!("failed {kind}/{id}");
    let mut state = UsageState::new();
    state.anthropic_api_mut().failed(msg("anthropic", "api"));
    state
        .plan_mut(Provider::Claude)
        .state
        .failed(msg("anthropic", "subscription"));
    state.apply_claude(None, 900, Some(msg("anthropic", "local")));
    state.openai_api_mut().failed(msg("openai", "api"));
    state
        .plan_mut(Provider::Codex)
        .state
        .failed(msg("openai", "subscription"));
    state
        .plan_mut(Provider::Antigravity)
        .state
        .failed(msg("antigravity", "subscription"));
    state.copilot_org_mut().read.failed(msg("copilot", "org"));
    state
        .copilot_plan_mut()
        .read
        .failed(msg("copilot", "personal"));
    state
        .copilot_personal_mut()
        .read
        .failed(msg("copilot", "billed"));
    state.neon_mut().failed(msg("neon", "neon"));
    state.sentry_mut().failed(msg("sentry", "usage"));
    state.vercel_mut().failed(msg("vercel", "vercel"));

    let reads = state.part_reads();
    let usage_parts: Vec<_> = READ_PARTS
        .iter()
        .filter(|(k, id)| {
            !matches!(
                (*k, *id),
                ("sentry", "crons") | ("azure", "export") | ("actionsBilling", "billing")
            )
        })
        .collect();
    assert_eq!(reads.len(), usage_parts.len(), "one read for each part");
    for (kind, id) in usage_parts {
        let read = reads
            .iter()
            .find(|(k, p, _)| k == kind && p == id)
            .unwrap_or_else(|| panic!("{kind}/{id} has no read"));
        assert_eq!(read.2.last_error, Some(msg(kind, id)), "{kind}/{id}");
    }

    // Neon is one part over two reads: the invoice alone failing is its failure.
    let mut invoice_only = UsageState::new();
    invoice_only.neon_mut().begin();
    invoice_only
        .neon_invoice_mut()
        .failed("invoice refused".into());
    assert_eq!(
        invoice_only.part_reads(),
        [("neon", "neon", failed("invoice refused"))]
    );
}

/// The three panels that keep their own state: each read maps to its own
/// part, and a panel that gave `None` adds nothing. Whether a panel gives
/// `None` without a credential is each module's own test.
#[test]
fn the_panel_reads_map_to_their_parts_and_none_adds_nothing() {
    let mapped = panel_reads(
        Some(failed("crons")),
        Some(failed("azure")),
        Some(failed("billing")),
    );
    assert_eq!(
        mapped,
        [
            ("sentry", "crons", failed("crons")),
            ("azure", "export", failed("azure")),
            ("actionsBilling", "billing", failed("billing")),
        ]
    );
    assert_eq!(panel_reads(None, Some(failed("azure")), None).len(), 1);
    assert!(panel_reads(None, None, None).is_empty());
}

/// The states the loops keep become reads only for a part a pass found
/// configured and has settled: a fresh state, a provider with no key and a
/// read still in flight all say nothing.
#[test]
fn the_polling_states_give_a_read_only_to_a_part_that_was_read() {
    use crate::usage::UsageState;
    let mut state = UsageState::new();
    assert!(state.part_reads().is_empty(), "nothing has been looked at");

    state.sentry_mut().unconfigure();
    assert!(
        state.part_reads().is_empty(),
        "no credential, so nothing was read"
    );

    state.sentry_mut().begin();
    assert!(
        state.part_reads().is_empty(),
        "loading has neither a success nor an error, so there is nothing to say"
    );

    state
        .sentry_mut()
        .failed("Sentry refused the token.".into());
    let reads = state.part_reads();
    assert_eq!(
        reads[0],
        ("sentry", "usage", failed("Sentry refused the token."))
    );

    state.apply_claude(None, 900, Some("No Claude Code logs here.".into()));
    let reads = state.part_reads();
    let local = reads.iter().find(|(_, id, _)| *id == "local").unwrap();
    assert_eq!(local.2.last_updated, None, "an error is not a success");
    assert_eq!(
        local.2.last_error.as_deref(),
        Some("No Claude Code logs here.")
    );
}

fn walk_of(kind: &str, on: &[&str], off: &[&str]) -> Value {
    let part =
        |id: &&str, is_on: bool| json!({"id": id, "title": format!("{id} title"), "on": is_on});
    json!({
        "kind": kind,
        "parts": on.iter().map(|id| part(id, true))
            .chain(off.iter().map(|id| part(id, false)))
            .collect::<Vec<_>>(),
    })
}

fn checked(id: &str, outcome: CheckOutcome) -> CheckedPart {
    CheckedPart {
        id: id.to_owned(),
        title: format!("{id} title"),
        outcome,
    }
}

#[test]
fn a_check_lists_only_the_parts_that_are_on_and_never_the_subscription_loop() {
    let walk = walk_of("anthropic", &["api"], &["subscription", "local"]);
    let targets = check_targets("anthropic", &walk);
    assert_eq!(
        targets,
        vec![("api".into(), "api title".into(), Some(ReadLoop::Providers))]
    );
    // An opt-in that is on is listed but belongs to no loop a Check wakes.
    let walk = walk_of("openai", &["subscription"], &[]);
    assert_eq!(check_targets("openai", &walk)[0].2, None);
    assert_eq!(part_loop("anthropic", "subscription"), None);
    assert_eq!(part_loop("anthropic", "local"), Some(ReadLoop::Rollups));
    assert_eq!(part_loop("sentry", "crons"), Some(ReadLoop::Crons));
    assert!(check_targets("neon", &walk_of("neon", &[], &["neon"])).is_empty());
}

#[test]
fn a_pass_counts_from_the_one_a_wake_forces() {
    let pass = ReadPass::default();
    let target = pass.next();
    assert!(!pass.reached(target));
    pass.begin();
    assert!(!pass.reached(target), "begun is not finished");
    pass.end();
    assert!(pass.reached(target));
    // A pass already in flight at the wake does not count: the forced one
    // is the next.
    pass.begin();
    let target = pass.next();
    pass.end();
    assert!(
        !pass.reached(target),
        "the in-flight pass is not the forced one"
    );
    pass.begin();
    pass.end();
    assert!(pass.reached(target));
}

#[test]
fn a_check_that_ran_out_says_still_reading_never_an_earlier_ok() {
    let reads = PartReads {
        now: 1_000,
        reads: vec![(
            "vercel",
            "vercel",
            PartRead {
                last_updated: Some(900),
                last_error: None,
            },
        )],
        ..PartReads::default()
    };
    let reply = check_reply(
        "vercel",
        &[checked("vercel", CheckOutcome::Pending)],
        &reads,
    );
    assert_eq!(reply["pending"], true);
    assert_eq!(reply["summary"], CHECK_STILL_READING);
    let line = &reply["parts"][0]["line"];
    assert_eq!(line["text"], CHECK_STILL_READING);
    assert_eq!(line["attention"], false);
    assert!(!reply.to_string().contains("Read OK"));
}

#[test]
fn a_settled_check_carries_the_stored_sentence_or_the_fresh_ok() {
    let reads = PartReads {
        now: 1_000,
        reads: vec![
            ("neon", "neon", failed("Neon refused the key.")),
            (
                "sentry",
                "usage",
                PartRead {
                    last_updated: Some(990),
                    last_error: None,
                },
            ),
        ],
        ..PartReads::default()
    };
    let reply = check_reply("neon", &[checked("neon", CheckOutcome::Settled)], &reads);
    assert_eq!(reply["pending"], false);
    assert_eq!(reply["summary"], CHECK_DONE);
    assert_eq!(reply["parts"][0]["line"]["text"], "Neon refused the key.");
    assert_eq!(reply["parts"][0]["line"]["attention"], true);
    let reply = check_reply("sentry", &[checked("usage", CheckOutcome::Settled)], &reads);
    assert_eq!(reply["parts"][0]["line"]["attention"], false);
    assert!(reply["parts"][0]["line"]["text"]
        .as_str()
        .unwrap()
        .starts_with("Read OK"));
}

#[test]
fn a_settled_part_with_nothing_recorded_says_so_and_a_scheduled_one_stays_quiet() {
    let none = PartReads::default();
    let reply = check_reply("neon", &[checked("neon", CheckOutcome::Settled)], &none);
    assert_eq!(reply["parts"][0]["line"]["text"], CHECK_NOTHING_READ);
    let reply = check_reply(
        "openai",
        &[checked("subscription", CheckOutcome::Scheduled)],
        &none,
    );
    assert_eq!(reply["parts"], json!([]), "nothing recorded, nothing woken");
    let reads = PartReads {
        now: 10,
        reads: vec![("openai", "subscription", failed("Codex refused."))],
        ..PartReads::default()
    };
    let reply = check_reply(
        "openai",
        &[checked("subscription", CheckOutcome::Scheduled)],
        &reads,
    );
    assert_eq!(reply["parts"][0]["line"]["note"], CHECK_SCHEDULED);
    assert_eq!(reply["parts"][0]["line"]["text"], "Codex refused.");
    assert_eq!(check_reply("neon", &[], &none)["summary"], CHECK_NOTHING_ON);
}

#[test]
fn a_plan_opt_in_alone_is_not_checkable_in_the_view() {
    let checkable = |settings: &Settings, kind: &str| {
        let vm = view_with_reads(settings, &StoredSecrets::default(), &PartReads::default());
        let entry = catalog_entry(&vm, kind);
        entry["walk"]["checkable"] == true
    };
    let settings = Settings {
        claude_plan_usage_enabled: true,
        codex_plan_usage_enabled: true,
        ..Settings::default()
    };
    assert!(!checkable(&settings, "anthropic"));
    assert!(!checkable(&settings, "openai"));
    // Beside a part a loop reads, the source is checkable again.
    let settings = Settings {
        claude_local_logs_enabled: true,
        ..settings
    };
    assert!(checkable(&settings, "anthropic"));
    // And beside an Admin API key, for either vendor.
    let stored = StoredSecrets {
        anthropic_admin: StoredKey::Stored,
        openai_admin: StoredKey::Stored,
        ..StoredSecrets::default()
    };
    let plans = Settings {
        claude_plan_usage_enabled: true,
        codex_plan_usage_enabled: true,
        ..Settings::default()
    };
    let vm = view_with_reads(&plans, &stored, &PartReads::default());
    for kind in ["anthropic", "openai"] {
        assert_eq!(
            catalog_entry(&vm, kind)["walk"]["checkable"],
            true,
            "{kind}"
        );
    }
}

#[test]
fn a_settled_part_with_no_record_is_not_a_checked_summary() {
    let reply = check_reply(
        "neon",
        &[checked("neon", CheckOutcome::Settled)],
        &PartReads::default(),
    );
    assert_eq!(reply["parts"][0]["line"]["text"], CHECK_NOTHING_READ);
    assert_eq!(reply["summary"], CHECK_NO_RECORD);
    let reads = PartReads {
        now: 10,
        reads: vec![("neon", "neon", failed("Neon refused the key."))],
        ..PartReads::default()
    };
    let reply = check_reply(
        "neon",
        &[
            checked("neon", CheckOutcome::Settled),
            checked("other", CheckOutcome::Settled),
        ],
        &reads,
    );
    assert_eq!(reply["summary"], CHECK_DONE, "one part has a record");
}

#[test]
fn a_plan_opt_in_alone_has_no_loop_and_a_reply_of_scheduled_parts_is_not_done() {
    let has_loop = |kind: &str, on: &[&str]| {
        let walk = walk_of(kind, on, &[]);
        check_targets(kind, &walk)
            .iter()
            .any(|(_, _, l)| l.is_some())
    };
    assert!(!has_loop("anthropic", &["subscription"]));
    assert!(!has_loop("openai", &["subscription"]));
    assert!(has_loop("antigravity", &["subscription"]));
    assert!(has_loop("anthropic", &["subscription", "api"]));
    assert!(has_loop("openai", &["subscription", "api"]));
    let reads = PartReads {
        now: 10,
        reads: vec![("openai", "subscription", failed("Codex refused."))],
        ..PartReads::default()
    };
    let reply = check_reply(
        "openai",
        &[checked("subscription", CheckOutcome::Scheduled)],
        &reads,
    );
    assert_eq!(reply["summary"], CHECK_NONE_FORCED);
    assert_ne!(reply["summary"], CHECK_DONE);
}

#[test]
fn only_a_source_with_a_part_on_offers_a_check() {
    let catalog_of = |vm: &Value| vm["connections"]["catalog"].as_array().unwrap().clone();
    let vm = view_with_reads(
        &Settings::default(),
        &StoredSecrets::default(),
        &PartReads::default(),
    );
    for entry in catalog_of(&vm) {
        assert_ne!(
            entry["walk"]["checkable"], true,
            "{}: nothing is on",
            entry["kind"]
        );
    }
    let (settings, stored) = everything_on();
    let vm = view_with_reads(&settings, &stored, &PartReads::default());
    for entry in catalog_of(&vm) {
        let kind = entry["kind"].as_str().unwrap();
        assert_eq!(
            entry["walk"]["checkable"] == true,
            CHECKABLE.contains(&kind),
            "{kind}"
        );
    }
    let labels = &vm["connections"]["walkLabels"];
    assert_eq!(labels["checkLabel"], "Check");
    assert_eq!(labels["checkingLabel"], "Checking\u{2026}");
}

/// Anthropic's and OpenAI's plan reads both left to studio-mac.
fn left_to_studio(reads: Vec<(&'static str, &'static str, PartRead)>) -> PartReads {
    let left = |kind, holder| {
        let host = "studio-mac".to_owned();
        (kind, "subscription", LeftToHost { holder, host })
    };
    PartReads {
        now: 1_000,
        reads,
        left_to: vec![left("anthropic", "Claude Code"), left("openai", "Codex")],
    }
}

/// The status line may not claim a read that is not being made.
#[test]
fn a_plan_left_to_a_host_says_so_instead_of_claiming_a_read() {
    let settings = Settings {
        claude_plan_usage_enabled: true,
        codex_plan_usage_enabled: true,
        ..Settings::default()
    };
    let stored = StoredSecrets::default();
    let vm = view_with_reads(&settings, &stored, &left_to_studio(Vec::new()));
    for (kind, holder) in [("anthropic", "Claude Code"), ("openai", "Codex")] {
        let part = walk_part_of(&vm, kind, "subscription");
        assert_eq!(
            part["status"],
            format!("On. Its limits aren't requested from here while studio-mac has a current reading of the same plan. {holder}'s account is still checked every minute.")
        );
        assert!(part.get("lastRead").is_none(), "{kind}: nothing was read");
    }
    // Off is off, whoever has the plan.
    let vm = view_with_reads(&Settings::default(), &stored, &left_to_studio(Vec::new()));
    for kind in ["anthropic", "openai"] {
        let part = walk_part_of(&vm, kind, "subscription");
        assert_eq!(part["status"], "Off. Nothing is read.", "{kind}");
    }
}

/// A Check does not force a plan read, and "on its own schedule" is not why a
/// covered one is not made.
#[test]
fn a_check_says_a_host_has_the_plan() {
    let line = |reads: &PartReads| {
        let part = [checked("subscription", CheckOutcome::Scheduled)];
        check_reply("openai", &part, reads)["parts"][0]["line"].clone()
    };
    let note = "Not requested from here while studio-mac has a current reading of the same plan.";
    assert_eq!(
        line(&left_to_studio(Vec::new())),
        json!({"text": note, "attention": false})
    );
    let read = PartRead {
        last_updated: Some(900),
        last_error: None,
    };
    let reads = left_to_studio(vec![("openai", "subscription", read)]);
    assert_eq!(line(&reads)["note"], note);
    assert!(line(&reads)["text"]
        .as_str()
        .unwrap()
        .starts_with("Read OK"));
}

// MARK: - the search index

fn labels_of(entries: &Value) -> Vec<&str> {
    entries
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["label"].as_str().unwrap())
        .collect()
}

fn focuses_of(entries: &Value) -> Vec<&str> {
    entries
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["focus"].as_str().unwrap())
        .collect()
}

#[test]
fn every_tile_setting_is_in_the_index_for_its_source() {
    let search = &empty_view()["search"];
    let configure = crate::dashboard::configure();
    for (source, title) in &crate::dashboard::SOURCES {
        let mut wanted = Vec::new();
        for part in configure["sections"].as_array().unwrap() {
            // The page shows the last two together, under one heading.
            let section = match part["id"].as_str().unwrap() {
                "display" | "layout" => &part["heading"],
                _ => &configure["otherViewsHeading"],
            };
            for field in part["fields"].as_array().unwrap() {
                let sources = field["sources"].as_array();
                if sources.is_none_or(|ids| ids.iter().any(|id| id == source)) {
                    wanted.push((&field["label"], section, &field["id"]));
                }
            }
        }
        let own: Vec<_> = search["tiles"][*source]["own"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (&e["label"], &e["section"], &e["focus"]))
            .collect();
        assert_eq!(own, wanted, "{source}");
        // A tile keeps being found by its type once it is renamed.
        assert_eq!(search["tiles"][*source]["words"], *title);
    }
}

#[test]
fn shared_settings_use_the_words_on_the_page() {
    let tiles = &empty_view()["search"]["tiles"];
    let shared = |source: &str| &tiles[source]["shared"];
    assert_eq!(
        focuses_of(shared("hosts")),
        [
            "limit:cpuWarning",
            "limit:cpuCritical",
            "limit:ramWarning",
            "limit:ramCritical",
            "volumes"
        ]
    );
    assert_eq!(shared("hosts")[0]["label"], "CPU warning (%)");
    assert_eq!(shared("hosts")[0]["section"], "Machine alerts");
    assert_eq!(labels_of(shared("hosts"))[4], "Volumes shown");
    assert_eq!(labels_of(shared("containers")), ["Container Group Rules"]);
    assert_eq!(focuses_of(shared("containers")), ["rules"]);
    assert_eq!(focuses_of(shared("ghRunners")), ["group-label"]);
    assert_eq!(shared("ghRunners")[0]["section"], "Group by labels");
    assert_eq!(
        focuses_of(shared("actionsBilling")),
        [
            "billing:spikeMultiple",
            "billing:spikeFloorMinutes",
            "billing:selfHostedRepos"
        ]
    );
    for (source, _) in &crate::dashboard::SOURCES {
        if !["hosts", "containers", "ghRunners", "actionsBilling"].contains(source) {
            assert!(labels_of(shared(source)).is_empty(), "{source}");
        }
    }
}

#[test]
fn every_page_in_the_list_can_be_found() {
    let vm = every_source_view();
    let mut seen = 0;
    for group in vm["nav"]["groups"].as_array().unwrap() {
        let sections = group["sections"].as_array().unwrap().iter();
        for item in std::iter::once(group)
            .chain(sections)
            .flat_map(|g| g["items"].as_array().unwrap())
        {
            let found = item["source"].as_str().map_or_else(
                || &vm["search"]["pages"][item["page"].as_str().unwrap()],
                |source| &vm["search"]["tiles"][source],
            );
            assert!(found["words"].is_string(), "{item}");
            seen += 1;
        }
    }
    assert!(seen > 20, "{seen}");
}

#[test]
fn every_rate_is_found_by_cadence_poll_and_interval() {
    let vm = empty_view();
    let page = &vm["search"]["pages"]["refresh"];
    let entries = page["settings"].as_array().unwrap();
    assert_eq!(entries.len(), 9);
    for words in entries
        .iter()
        .map(|e| &e["words"])
        .chain(std::iter::once(&page["words"]))
    {
        for word in ["cadence", "poll", "interval"] {
            assert!(words.as_str().unwrap().contains(word), "{words}");
        }
    }
    assert_eq!(entries[1]["focus"], "cadence:github");
    assert!(entries[1]["words"]
        .as_str()
        .unwrap()
        .contains("GitHub Runners"));
}

/// A field is on the page only while a part that uses it is ticked, so an off
/// part is found by its fields' names and leads to its tick.
#[test]
fn a_part_that_is_off_offers_its_tick_and_not_its_fields() {
    let sentry = |crons: bool| {
        let settings = Settings {
            sentry_usage_enabled: true,
            sentry_crons_enabled: crons,
            ..Settings::default()
        };
        let stored = StoredSecrets {
            sentry: StoredKey::Stored,
            ..StoredSecrets::default()
        };
        view_of(&settings, &[], &[], &stored, &facts())["search"]["pages"]["source:sentry"]
            ["settings"]
            .clone()
    };
    let one = sentry(false);
    assert_eq!(
        focuses_of(&one),
        [
            "part:usage",
            "part:crons",
            "secret",
            "input:orgSlug",
            "input:quota"
        ]
    );
    let off = one[1]["words"].as_str().unwrap().to_owned();
    assert!(
        off.contains("Organization slug") && off.contains("API token"),
        "{off}"
    );
    assert!(!one[0]["words"]
        .as_str()
        .unwrap()
        .contains("Organization slug"));
    assert_eq!(one[4]["section"], "Advanced options");
    // Both parts ask for the organization, and the page asks once.
    assert_eq!(focuses_of(&sentry(true)), focuses_of(&one));
}

#[test]
fn an_off_part_that_needs_a_credential_is_found_by_token() {
    let settings = Settings {
        copilot_org_enabled: true,
        ..Settings::default()
    };
    let vm = view_of(&settings, &[], &[], &StoredSecrets::default(), &facts());
    let found = &vm["search"]["pages"]["source:copilot"]["settings"];
    for id in ["part:personal", "part:billed"] {
        let part = found
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["focus"] == id)
            .unwrap();
        assert!(part["words"].as_str().unwrap().contains("token"), "{part}");
    }
}

#[test]
fn a_source_not_added_is_found_under_add_source() {
    let vm = empty_view();
    let add = &vm["search"]["pages"]["add-source"]["settings"];
    assert!(labels_of(add).contains(&"Neon"));
    let vm = every_source_view();
    let add = focuses_of(&vm["search"]["pages"]["add-source"]["settings"]);
    // There can always be one more of these; there is only one Azure Cost.
    for kind in ["add:account", "add:host", "add:vendor"] {
        assert!(add.contains(&kind), "{add:?}");
    }
    assert!(!add.contains(&"add:azure"), "{add:?}");
}

#[test]
fn the_index_never_holds_a_saved_value() {
    let account = crate::dump_accounts().remove(0);
    let view = |stored: bool| {
        let settings = Settings {
            neon_org_id: "zz-neon".into(),
            neon_usd_per_cu_hour: 4242.5,
            sentry_org_slug: "zz-sentry".into(),
            sentry_monthly_event_quota: 424_242,
            sentry_usage_enabled: true,
            sentry_crons_enabled: true,
            azure_storage_account: "zzazure".into(),
            azure_cost_container: "zz-container".into(),
            azure_monthly_budget_usd: 4343.0,
            openclaw_gateway_url: "ws://zz-gateway.invalid".into(),
            vercel_team_id: "zz-team".into(),
            actions_billing_org: "zz-billing".into(),
            copilot_org_enabled: true,
            copilot_username: "zz-user".into(),
            copilot_personal_billing_enabled: true,
            ..Settings::default()
        };
        let mut host = Host::new("box", "zz-address.invalid");
        host.port = 4949;
        host.id = Uuid::from_u128(7);
        let accounts = [account.clone()];
        let secrets = StoredSecrets {
            sentry: if stored {
                StoredKey::Stored
            } else {
                StoredKey::Absent
            },
            actions_billing: if stored {
                StoredKey::Stored
            } else {
                StoredKey::Absent
            },
            // On either way: a part whose tick is "a key is stored" follows it.
            copilot_personal: StoredKey::Stored,
            hosts: stored.then_some(host.id).into_iter().collect(),
            ..StoredSecrets::default()
        };
        let hosts = [host];
        super::view(
            StoreSections {
                accounts: &accounts,
                ..sections(&settings, &hosts, &[])
            },
            &secrets,
            &facts(),
            CrashFacts::default(),
            no_updates(),
        )["search"]
            .clone()
    };
    for text in [view(true).to_string(), view(false).to_string()] {
        for value in ["zz", "4242", "424242", "4343", "4949"] {
            assert!(!text.contains(value), "{value}");
        }
    }
    // Nor do these say whether a credential is stored. An API key part is the
    // exception: its tick is "a key is stored", which the page already shows.
    assert_eq!(view(true), view(false));
}
