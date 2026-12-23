use super::*;
use chrono::TimeDelta;
use github::runners::RunnerOs;
use github::workflows::{RepoCounts, WorkflowRun};

fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).expect("valid timestamp")
}

fn now_unix() -> u64 {
    u64::try_from(now().timestamp()).expect("post-epoch")
}

/// Every synthetic run decodes from JSON, so the DTO is on the path of
/// every assertion below rather than being bypassed by a struct literal.
fn run(status: &str, conclusion: Option<&str>, minutes_ago: i64) -> WorkflowRun {
    serde_json::from_value(json!({
        "id": 1,
        "name": "CI",
        "event": "push",
        "status": status,
        "conclusion": conclusion,
        "head_branch": "main",
        "html_url": "https://github.com/o/r/actions/runs/1",
        "created_at": (now() - TimeDelta::minutes(minutes_ago)).to_rfc3339(),
    }))
    .expect("fixture-shaped run")
}

fn health_of(slug: &str, runs: &[WorkflowRun], counts: RepoCounts) -> RepoWorkflowHealth {
    github::workflows::health(slug, runs, None, counts, now())
}

fn ready(health: Vec<RepoWorkflowHealth>) -> GitHubState {
    let mut state = GitHubState::new();
    state.apply_repos(health);
    state
}

fn rows(view: &Value) -> &Vec<Value> {
    view["rows"].as_array().expect("rows array")
}

fn cell(row: &Value, index: usize) -> &Value {
    &row["cells"][index]
}

fn cell_text(row: &Value, index: usize) -> &str {
    cell(row, index)["text"].as_str().expect("cell text")
}

/// The single row a one-repo state renders, owned — so a test can hold it
/// without keeping the whole payload alive alongside it.
fn only_row(state: &GitHubState, now: DateTime<Utc>) -> Value {
    let mut rows = repos_view(state, now)["rows"]
        .as_array()
        .expect("rows array")
        .clone();
    assert_eq!(rows.len(), 1, "this helper is for one-repo states");
    rows.remove(0)
}

/// Every row's `name`, in render order.
fn row_names(view: &Value) -> Vec<String> {
    rows(view)
        .iter()
        .map(|row| row["name"].as_str().expect("name").to_owned())
        .collect()
}

const ISSUES: usize = 0;
const READY: usize = 1;
const PRS: usize = 2;
const DEP: usize = 3;
const REMOTE: usize = 4;
const LOCAL: usize = 5;
const WT: usize = 6;
const JOBS: usize = 7;
const LONGEST: usize = 8;

// MARK: - Repos: states

/// The first frame, before any pass has read the credential store.
///
/// This used to assert [`UNAUTHENTICATED_MESSAGE`] — the panel told an
/// operator with a perfectly good token to go and connect one, on every
/// launch, because `authenticated: bool` defaulted to `false` and only a
/// *completed fetch* set it. A fresh state knows nothing about the token,
/// and "loading…" is the only line it can support.
#[test]
fn the_repos_panel_says_loading_before_it_has_looked_for_a_token() {
    let view = repos_view(&GitHubState::new(), now());
    assert_eq!(view["message"]["text"], REPOS_LOADING_MESSAGE);
    assert_eq!(view["loading"], true);
    assert!(
        view["trailing"].is_null(),
        "no counts before the first pass"
    );
    assert!(view["health"].is_null());
    assert!(rows(&view).is_empty());
    // The title is `PanelKind::GhWorkflows.title()`; the id stays the one
    // every payload and DOM section has always used.
    assert_eq!(view["title"], "GitHub Repos");
    assert_eq!(view["id"], "ghWorkflows");
}

/// …and the setup instruction still appears for the state that earned it:
/// a pass that read the store and found nothing.
#[test]
fn the_repos_panel_asks_for_a_token_once_a_pass_finds_none() {
    let mut state = GitHubState::new();
    state.apply_unauthenticated();
    let view = repos_view(&state, now());
    assert_eq!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
    assert_eq!(view["loading"], false, "we looked; this is not loading");
    assert!(view["trailing"].is_null(), "no counts without credentials");
    assert!(rows(&view).is_empty());
}

#[test]
fn the_repos_panel_says_loading_between_the_token_and_the_first_fetch() {
    let mut state = GitHubState::new();
    state.apply_token_present();
    // A failing org fetch is not repo health either — the repos panel
    // stays loading through a runners-side error.
    state.apply_org_runners_error("acme", "boom");
    let view = repos_view(&state, now());
    assert_eq!(view["message"]["text"], REPOS_LOADING_MESSAGE);
    assert_eq!(view["loading"], true);
    assert!(rows(&view).is_empty());
}

/// The window the `Credential::Present` arm closes: a token is in hand and
/// the fetch is still running. Reading the credential is what proves there
/// is one — waiting for the fetch to finish is what used to make this frame
/// indistinguishable from having no token at all.
#[test]
fn a_token_in_hand_reads_as_loading_for_the_whole_of_the_fetch() {
    let mut state = GitHubState::new();
    state.apply_token_present();
    for view in [
        repos_view(&state, now()),
        runners_view(&state, &[], now_unix()),
    ] {
        assert_ne!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
        assert_eq!(view["loading"], true);
    }
}

/// …and the state one step past that: the fetch finished, and there was
/// nothing to fetch. A token is in hand, so the connect line would be a
/// lie; the pass is done, so "loading…" would be one too. Without a line
/// of its own this rendered as a table with no rows — an empty panel that
/// looks identical to a healthy one, which is the failure this codebase
/// rejects wherever else it appears.
#[test]
fn a_finished_pass_with_no_tracked_repos_asks_for_a_repo() {
    let mut state = GitHubState::new();
    state.apply_token_present();
    state.apply_repos(Vec::new());
    let view = repos_view(&state, now());
    assert_eq!(view["message"]["text"], NO_REPOS_MESSAGE);
    assert_eq!(view["loading"], false, "the pass finished; not loading");
    assert!(view["trailing"].is_null(), "no counts to summarise");
    assert!(view["health"].is_null());
    assert!(rows(&view).is_empty());
}

/// Clearing the token must not leave the last-known table on screen
/// claiming knowledge the app no longer has.
#[test]
fn clearing_the_token_drops_back_to_the_connect_message() {
    let mut state = ready(vec![health_of("o/r", &[], RepoCounts::default())]);
    assert!(!rows(&repos_view(&state, now())).is_empty());
    state.apply_unauthenticated();
    assert_eq!(
        repos_view(&state, now())["message"]["text"],
        UNAUTHENTICATED_MESSAGE
    );
}

/// …and the case that is *not* that one: a credential store that would not
/// answer is not a cleared token, so the panel must not print the line that
/// tells the operator to go and configure what they already configured.
#[test]
fn an_unreadable_credential_store_names_the_store_instead_of_asking_for_a_token() {
    let mut state = ready(vec![health_of("o/r", &[], RepoCounts::default())]);
    state.apply_credential_unreadable(crate::CREDENTIAL_UNREADABLE_MESSAGE);
    let view = repos_view(&state, now());
    assert_eq!(
        view["message"]["text"],
        crate::CREDENTIAL_UNREADABLE_MESSAGE
    );
    assert_ne!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
}

/// The retention half: nothing fetched is dropped, so the moment a pass
/// reads the credential again the table is the one that was already there.
/// After `apply_unauthenticated` the same sequence would render "loading…"
/// over an empty panel instead.
#[test]
fn an_unreadable_credential_store_keeps_the_repo_table() {
    let mut state = ready(vec![health_of("o/r", &[], RepoCounts::default())]);
    state.apply_credential_unreadable(crate::CREDENTIAL_UNREADABLE_MESSAGE);
    // The next pass reads the token fine; only its runners fetch fails.
    state.apply_token_present();
    state.apply_org_runners_error("acme", RUNNERS_ERROR_MESSAGE);
    let view = repos_view(&state, now());
    assert!(
        view["message"].is_null(),
        "a readable store must not leave the reason behind"
    );
    assert_eq!(row_names(&view), vec!["r".to_owned()]);
}

// MARK: - Repos: the row's tap target

/// Character-for-character parity with `GHWorkflowsPanel.openActions(_:)`.
#[test]
fn a_row_carries_the_original_tap_target() {
    let state = ready(vec![health_of("acme/widget", &[], RepoCounts::default())]);
    let row = only_row(&state, now());
    assert_eq!(row["url"], "https://github.com/acme/widget/actions");
    assert_eq!(row["linkLabel"], "Open acme/widget on GitHub Actions");
}

/// Not being able to read a repo's runs is exactly when you want to go and
/// look at them, so the unreachable row is clickable too.
#[test]
fn an_unreachable_row_is_still_clickable() {
    let state = ready(vec![RepoWorkflowHealth::unreachable("acme/toolkit")]);
    assert_eq!(
        only_row(&state, now())["url"],
        "https://github.com/acme/toolkit/actions"
    );
}

/// The security half of tap-to-open, and the closest thing to an automated
/// check the ACL has (#123 still owns the IPC boundary itself).
///
/// Reads the **real** `capabilities/default.json`, rebuilds the granted
/// glob with the same `glob::Pattern` the plugin uses, and asserts it both
/// admits every URL [`actions_url`] and [`run_url`] can produce and refuses
/// everything else — including the About links, which the webview's scope
/// still refuses and which open from Rust through `open_about_link` instead
/// (#870).
/// Widening the scope in that file breaks this test, which is the point.
#[test]
fn actions_url_is_the_only_shape_the_granted_scope_admits() {
    const CAPABILITY: &str = include_str!("../../capabilities/default.json");
    let capability: Value = serde_json::from_str(CAPABILITY).expect("valid capability JSON");
    let permissions = capability["permissions"]
        .as_array()
        .expect("permissions array");

    // One grant, and it is the opener's. A second entry here is a widening
    // that has to be argued for in app/README.md first.
    assert_eq!(
        permissions.len(),
        1,
        "the ACL grants exactly one permission"
    );
    assert_eq!(permissions[0]["identifier"], "opener:allow-open-url");

    let allow = permissions[0]["allow"].as_array().expect("allow array");
    // Two shapes, one per function of ours that composes a URL: the Actions
    // page and a single run (#541). A third entry is a widening that has to
    // be argued for in app/README.md first.
    assert_eq!(allow.len(), 2, "two URL shapes: actions_url and run_url");
    // No `app` key: the entries keep `Application::Default`, so the webview
    // cannot name *which* program opens the URL either.
    assert!(
        allow.iter().all(|entry| entry.get("app").is_none()),
        "the scope must not let the caller pick an application"
    );
    let patterns: Vec<glob::Pattern> = allow
        .iter()
        .map(|entry| {
            glob::Pattern::new(entry["url"].as_str().expect("scope url")).expect("valid glob")
        })
        .collect();
    let admitted = |url: &str| patterns.iter().any(|p| p.matches(url));

    for slug in [
        "acme/widget",
        "acme/pipe-fitting",
        "o/r",
        "some-org/some.repo",
    ] {
        let url = actions_url(slug);
        assert!(admitted(&url), "the scope must admit {url}");
        for run_id in [1, 25_000_000_000] {
            let url = run_url(slug, run_id);
            assert!(admitted(&url), "the scope must admit {url}");
        }
    }

    for refused in [
        // The About page's links: the webview's scope still refuses them. They
        // open from Rust through `open_about_link` instead (#870).
        "https://github.com/acme/widget",
        "https://github.com/acme/widget/issues",
        "https://github.com/settings/tokens",
        // Anywhere else at all.
        "https://evil.example/actions",
        "http://github.com/o/r/actions",
        "https://github.com.evil.example/o/r/actions",
        "file:///etc/passwd",
        "javascript:alert(1)",
        // A run-shaped URL on another host, and one over http://.
        "https://evil.example/o/r/actions/runs/1",
        "https://github.com.evil.example/o/r/actions/runs/1",
        "http://github.com/o/r/actions/runs/1",
        // Neighbours of the run page that are not it.
        "https://github.com/o/r/actions/workflows/ci.yml",
        "https://github.com/o/r/actions/runs",
        "https://github.com/o/r/pull/1",
    ] {
        assert!(!admitted(refused), "the scope must refuse {refused}");
    }
}

/// A run parked at a gate reads `Waiting`, and its click target is Rust's:
/// the run page for one, the Actions page for several, nothing otherwise.
#[test]
fn a_waiting_row_carries_its_own_click_target() {
    let waiting = |id: i64| -> WorkflowRun {
        serde_json::from_value(json!({
            "id": id, "name": "Deploy", "event": "push", "status": "waiting",
            "conclusion": null, "head_branch": "main",
            "html_url": "https://evil.example/not-ours",
            "created_at": now().to_rfc3339(),
        }))
        .expect("waiting run")
    };
    let one = only_row(
        &ready(vec![health_of(
            "acme/widget",
            &[waiting(42)],
            RepoCounts::default(),
        )]),
        now(),
    );
    assert_eq!(one["statusLabel"], "Waiting");
    assert_eq!(one["blinking"], true);
    assert_eq!(
        one["approvalUrl"],
        "https://github.com/acme/widget/actions/runs/42"
    );
    // The Detail views' url is unchanged.
    assert_eq!(one["url"], "https://github.com/acme/widget/actions");

    let two = only_row(
        &ready(vec![health_of(
            "acme/widget",
            &[waiting(42), waiting(43)],
            RepoCounts::default(),
        )]),
        now(),
    );
    assert_eq!(two["approvalUrl"], "https://github.com/acme/widget/actions");

    for (want, health) in [
        (
            "Running",
            health_of("o/r", &[run("in_progress", None, 5)], RepoCounts::default()),
        ),
        (
            "Healthy",
            health_of(
                "o/r",
                &[run("completed", Some("success"), 5)],
                RepoCounts::default(),
            ),
        ),
        ("Unreadable", RepoWorkflowHealth::unreachable("o/r")),
        // A stuck run outranks a parked one: the repo stays red and opens
        // Detail. (An earlier failure does not: see
        // `an_approval_gate_outranks_an_earlier_failure`.)
        (
            "Failed",
            health_of(
                "o/r",
                &[
                    run("queued", None, 120),
                    serde_json::from_value(json!({
                        "id": 7, "name": "Deploy", "event": "pull_request",
                        "status": "waiting", "conclusion": null,
                        "head_branch": "feat/x", "html_url": "https://x",
                        "created_at": now().to_rfc3339(),
                    }))
                    .expect("waiting pr run"),
                ],
                RepoCounts::default(),
            ),
        ),
    ] {
        let row = only_row(&ready(vec![health]), now());
        assert!(row["approvalUrl"].is_null(), "{row}");
        assert_eq!(row["statusLabel"], want, "{row}");
    }
}

// MARK: - Repos: the "—" vs dimmed-0 rule

/// The load-bearing distinction on every count cell. An unknown is a muted
/// em dash; a real zero is a dimmed zero; a real number is ink.
#[test]
fn unknown_renders_an_em_dash_and_a_real_zero_renders_a_dimmed_zero() {
    let state = ready(vec![health_of(
        "acme/gadget",
        &[],
        RepoCounts {
            remote_branches: Some(0),
            open_issues_including_prs: None,
            open_pull_requests: None,
            open_dependabot_prs: None,
            ready_issues: None,
            ready_error: None,
        },
    )]);
    let view = repos_view(&state, now());
    let row = &rows(&view)[0];

    assert_eq!(cell_text(row, ISSUES), "—", "a failed fetch is not zero");
    assert_eq!(cell(row, ISSUES)["color"], color::hex(color::MUTED));
    assert_eq!(
        cell_text(row, READY),
        "—",
        "no Projects permission is not an empty column"
    );
    assert_eq!(cell_text(row, PRS), "—");
    assert!(
        cell(row, PRS)["title"].is_null(),
        "no tooltip over an unknown"
    );
    assert_eq!(row["dependabotPrs"], "—");

    assert_eq!(cell_text(row, REMOTE), "0", "a genuine zero survives");
    assert_eq!(
        cell(row, REMOTE)["color"],
        color::hex(color::MUTED),
        "a real zero dims so a non-zero pops"
    );

    // Not checked out here: local counts are unknown, never zero.
    assert_eq!(cell_text(row, LOCAL), "—");
    assert_eq!(cell_text(row, WT), "—");
}

#[test]
fn a_non_zero_count_renders_in_ink() {
    let state = ready(vec![health_of(
        "o/gadget",
        &[],
        RepoCounts {
            remote_branches: Some(41),
            open_issues_including_prs: Some(9),
            open_pull_requests: Some(2),
            open_dependabot_prs: Some(1),
            ready_issues: None,
            ready_error: None,
        },
    )]);
    let row = &only_row(&state, now());
    assert_eq!(cell_text(row, ISSUES), "7", "9 inclusive − 2 PRs");
    assert_eq!(cell(row, ISSUES)["color"], color::hex(color::INK));
    assert_eq!(cell_text(row, PRS), "2");
    assert_eq!(cell(row, PRS)["title"], "2 open PRs · 1 from Dependabot");
    assert_eq!(row["dependabotPrs"], "1");
    assert_eq!(cell_text(row, REMOTE), "41");
}

/// The PRS tooltip says who opened them, in Rust's words, and says
/// nothing at all when the walk did not answer.
#[test]
fn the_pull_request_tooltip_names_dependabots_share() {
    assert_eq!(
        pull_request_title(Some(7), Some(5)).as_deref(),
        Some("7 open PRs · 5 from Dependabot")
    );
    assert_eq!(
        pull_request_title(Some(1), Some(0)).as_deref(),
        Some("1 open PR · none from Dependabot")
    );
    assert_eq!(
        pull_request_title(Some(0), Some(0)).as_deref(),
        Some("0 open PRs · none from Dependabot")
    );
    assert_eq!(pull_request_title(None, None), None);
    assert_eq!(pull_request_title(Some(3), None), None);
}

/// READY sits between ISSUES and PRS and follows the same three-way
/// rule: a count in ink, a genuine zero dimmed, an unknown as an em dash.
#[test]
fn the_ready_column_renders_a_count_a_zero_and_an_unknown_apart() {
    let with = |count: Option<u32>| {
        ready(vec![health_of(
            "o/gadget",
            &[],
            RepoCounts {
                remote_branches: Some(1),
                open_issues_including_prs: Some(9),
                open_pull_requests: Some(2),
                open_dependabot_prs: Some(0),
                ready_issues: count,
                ready_error: None,
            },
        )])
    };
    let row = &only_row(&with(Some(3)), now());
    assert_eq!(cell_text(row, READY), "3");
    assert_eq!(cell(row, READY)["color"], color::hex(color::INK));
    assert_eq!(cell(row, READY)["width"], READY_W);

    let row = &only_row(&with(Some(0)), now());
    assert_eq!(
        cell_text(row, READY),
        "0",
        "an empty Ready column is a real zero"
    );
    assert_eq!(cell(row, READY)["color"], color::hex(color::MUTED));

    let row = &only_row(&with(None), now());
    assert_eq!(
        cell_text(row, READY),
        "—",
        "a refused board read is unknown"
    );
    assert_eq!(cell(row, READY)["color"], color::hex(color::MUTED));
}

/// An unreachable repo knows nothing at all, and says so on every column
/// rather than reporting zeroes it never read.
#[test]
fn an_unreachable_repo_renders_every_github_count_as_an_em_dash() {
    let state = ready(vec![RepoWorkflowHealth::unreachable("o/platform")]);
    let view = repos_view(&state, now());
    let row = &rows(&view)[0];
    for index in [ISSUES, READY, PRS, REMOTE] {
        assert_eq!(cell_text(row, index), "—", "column {index}");
    }
    assert_eq!(cell_text(row, JOBS), "0", "no runs is a real zero");
    assert_eq!(row["dotColor"], color::hex(color::MUTED));
    assert_eq!(view["trailing"], "1 unreadable");
}

// MARK: - Repos: the local join

#[test]
fn local_counts_join_by_normalized_name() {
    let mut state = ready(vec![health_of(
        "acme/fly-wheel",
        &[],
        RepoCounts::default(),
    )]);
    // The directory on disk is spelled differently from the slug — which
    // is exactly what `normalize` exists to bridge.
    state.apply_local(BTreeMap::from([(
        "flywheel".to_owned(),
        LocalRepoCounts {
            local_branches: Some(5),
            worktrees: Some(2),
        },
    )]));
    let row = &only_row(&state, now());
    assert_eq!(cell_text(row, LOCAL), "5");
    assert_eq!(cell_text(row, WT), "2");
}

/// A repo whose scan half-failed reports the half it knows and an em dash
/// for the other — never a zero, and never both blanked.
#[test]
fn a_half_readable_repo_reports_the_half_it_knows() {
    let mut state = ready(vec![health_of("o/gadget", &[], RepoCounts::default())]);
    state.apply_local(BTreeMap::from([(
        "gadget".to_owned(),
        LocalRepoCounts {
            local_branches: Some(3),
            worktrees: None,
        },
    )]));
    let row = &only_row(&state, now());
    assert_eq!(cell_text(row, LOCAL), "3");
    assert_eq!(cell_text(row, WT), "—");
}

// MARK: - Repos: dot precedence

#[test]
fn the_status_dot_follows_the_urgency_ladder() {
    let cases = [
        (
            RepoStatus::Failed,
            health_of(
                "o/r",
                &[run("completed", Some("failure"), 5)],
                RepoCounts::default(),
            ),
        ),
        (
            RepoStatus::NeedsApproval,
            health_of("o/r", &[run("waiting", None, 5)], RepoCounts::default()),
        ),
        (
            RepoStatus::Running,
            health_of("o/r", &[run("in_progress", None, 5)], RepoCounts::default()),
        ),
        (
            RepoStatus::Healthy,
            health_of(
                "o/r",
                &[run("completed", Some("success"), 5)],
                RepoCounts::default(),
            ),
        ),
        (
            RepoStatus::Unreachable,
            RepoWorkflowHealth::unreachable("o/r"),
        ),
    ];
    for (want, health) in cases {
        assert_eq!(status_of(&health), want, "{health:?}");
    }
}

/// A run in flight outranks an earlier failure, so the dot says Running
/// until nothing is running. The failure is not hidden — the header still
/// counts it.
///
/// The in-flight run is a merge-queue run, the shape that read Failed on a
/// real repo while its fix was in the queue. Two push runs would not test
/// this at all: the newer one takes the `main` slot and supersedes the
/// older failure. A queue run takes that slot only once it succeeds.
#[test]
fn a_run_in_flight_outranks_an_earlier_failure() {
    let queue_run: WorkflowRun = serde_json::from_value(json!({
        "id": 2, "name": "CI", "event": "merge_group", "status": "in_progress",
        "conclusion": null, "head_branch": "gh-readonly-queue/main/pr-7-abc",
        "html_url": "https://x", "created_at": now().to_rfc3339(),
    }))
    .expect("run");
    let health = health_of(
        "o/r",
        &[run("completed", Some("failure"), 30), queue_run],
        RepoCounts::default(),
    );
    assert!(
        !health.running.is_empty(),
        "precondition: something is running"
    );
    assert!(
        health.main.as_ref().is_some_and(RunRef::is_failed),
        "precondition: main is red"
    );
    assert_eq!(status_of(&health), RepoStatus::Running);

    let state = ready(vec![health]);
    let row = &only_row(&state, now());
    assert_eq!(row["statusLabel"], "Running");
    assert_eq!(
        row["attention"], false,
        "a run in flight is not a problem yet"
    );
    assert_eq!(
        repos_view(&state, now())["trailing"],
        "1 running · 1 failed",
        "the earlier failure is still counted"
    );
}

/// A run parked at an approval gate outranks an earlier failure, as a
/// running one does. Unlike Running it still needs attention, because a
/// human must act, and the row still opens the gate.
#[test]
fn an_approval_gate_outranks_an_earlier_failure() {
    let parked: WorkflowRun = serde_json::from_value(json!({
        "id": 2, "name": "Release", "event": "workflow_run", "status": "waiting",
        "conclusion": null, "head_branch": "main",
        "html_url": "https://github.com/o/r/actions/runs/2",
        "created_at": now().to_rfc3339(),
    }))
    .expect("run");
    let health = health_of(
        "o/r",
        &[run("completed", Some("failure"), 30), parked],
        RepoCounts::default(),
    );
    assert!(
        health.main.as_ref().is_some_and(RunRef::is_failed),
        "precondition: main is red"
    );
    assert_eq!(status_of(&health), RepoStatus::NeedsApproval);
    let state = ready(vec![health]);
    let row = &only_row(&state, now());
    assert_eq!(row["statusLabel"], "Waiting");
    assert_eq!(row["attention"], true, "a human must act");
    assert!(row["approvalUrl"].is_string(), "{row}");
    assert_eq!(
        repos_view(&state, now())["trailing"],
        "1 needs approval · 1 failed",
        "the earlier failure is still counted"
    );
}

/// A stuck run is a live problem, not history, so a run in flight beside it
/// does not turn the repo amber: nothing can tell a stuck queue to move.
#[test]
fn a_stuck_run_outranks_a_run_in_flight() {
    let pr_run: WorkflowRun = serde_json::from_value(json!({
        "id": 2, "name": "CI", "event": "pull_request", "status": "in_progress",
        "conclusion": null, "head_branch": "feat/x",
        "html_url": "https://x", "created_at": now().to_rfc3339(),
    }))
    .expect("run");
    let health = health_of(
        "o/r",
        &[run("queued", None, 120), pr_run],
        RepoCounts::default(),
    );
    assert!(!health.stuck.is_empty(), "precondition: a run is stuck");
    assert!(
        !health.running.is_empty(),
        "precondition: something is running"
    );
    assert_eq!(status_of(&health), RepoStatus::Failed);
}

/// A queued run that has gone stale is a failure, not activity — the 17h51m
/// incident, where a blocked run sat looking like a healthy long build.
#[test]
fn a_stuck_run_reddens_the_repo() {
    let health = health_of("o/r", &[run("queued", None, 120)], RepoCounts::default());
    assert!(!health.stuck.is_empty());
    assert_eq!(status_of(&health), RepoStatus::Failed);
}

#[test]
fn only_the_approval_gate_blinks() {
    let approval = ready(vec![health_of(
        "o/r",
        &[run("waiting", None, 5)],
        RepoCounts::default(),
    )]);
    let row = &only_row(&approval, now());
    assert_eq!(row["blinking"], true);
    assert_eq!(row["dotColor"], color::hex(color::AMBER));

    let running = ready(vec![health_of(
        "o/r",
        &[run("in_progress", None, 5)],
        RepoCounts::default(),
    )]);
    let row = &only_row(&running, now());
    assert_eq!(
        row["blinking"], false,
        "running is activity, and must not pulse for attention"
    );
    assert_eq!(row["dotColor"], color::hex(color::AMBER));
}

// MARK: - Repos: JOBS + LONGEST

#[test]
fn jobs_is_amber_when_non_zero_and_dimmed_at_zero() {
    let busy = ready(vec![health_of(
        "o/r",
        &[run("in_progress", None, 5)],
        RepoCounts::default(),
    )]);
    let row = &only_row(&busy, now());
    assert_eq!(cell_text(row, JOBS), "1");
    assert_eq!(cell(row, JOBS)["color"], color::hex(color::AMBER));

    let idle = ready(vec![health_of("o/r", &[], RepoCounts::default())]);
    let row = &only_row(&idle, now());
    assert_eq!(cell_text(row, JOBS), "0");
    assert_eq!(cell(row, JOBS)["color"], color::hex(color::MUTED));
}

#[test]
fn longest_is_a_middle_dot_when_nothing_is_running() {
    let state = ready(vec![health_of("o/r", &[], RepoCounts::default())]);
    let row = &only_row(&state, now());
    assert_eq!(cell_text(row, LONGEST), "·");
    assert_eq!(cell(row, LONGEST)["color"], color::hex(color::MUTED));
}

/// LONGEST reports the OLDEST running run — the longest-running one, which
/// is the one worth looking at.
#[test]
fn longest_reports_the_oldest_running_run_in_amber() {
    let state = ready(vec![health_of(
        "o/r",
        &[run("in_progress", None, 4), run("in_progress", None, 95)],
        RepoCounts::default(),
    )]);
    let row = &only_row(&state, now());
    assert_eq!(cell_text(row, LONGEST), "1h35m");
    assert_eq!(cell(row, LONGEST)["color"], color::hex(color::AMBER));
}

/// The elapsed ladder keeps minutes past the hour, unlike the panel
/// footers' single-unit one: 3h and 3h50m are different situations.
#[test]
fn the_elapsed_ladder_keeps_minutes_past_the_hour() {
    assert_eq!(elapsed(0), "0s");
    assert_eq!(elapsed(45), "45s");
    assert_eq!(elapsed(59), "59s");
    assert_eq!(elapsed(60), "1m");
    assert_eq!(elapsed(3_599), "59m");
    assert_eq!(elapsed(3_600), "1h00m");
    assert_eq!(elapsed(13_020), "3h37m");
    assert_eq!(
        elapsed(90_000),
        "25h00m",
        "no day unit — hours keep climbing"
    );
    // A clock skew must not format as a negative age.
    assert_eq!(elapsed(-30), "0s");
}

/// The column advances between fetches: the same state rendered a minute
/// later says a minute more.
#[test]
fn longest_advances_with_render_time_rather_than_freezing_at_the_fetch() {
    let state = ready(vec![health_of(
        "o/r",
        &[run("in_progress", None, 1)],
        RepoCounts::default(),
    )]);
    assert_eq!(
        cell_text(&rows(&repos_view(&state, now()))[0], LONGEST),
        "1m"
    );
    let later = now() + TimeDelta::minutes(5);
    assert_eq!(
        cell_text(&rows(&repos_view(&state, later))[0], LONGEST),
        "6m"
    );
}

// MARK: - Repos: trailing + health line

#[test]
fn the_trailing_label_orders_problems_by_urgency() {
    let state = ready(vec![
        health_of("o/a", &[run("waiting", None, 5)], RepoCounts::default()),
        health_of("o/b", &[run("queued", None, 120)], RepoCounts::default()),
        health_of("o/c", &[run("in_progress", None, 5)], RepoCounts::default()),
        health_of(
            "o/d",
            &[run("completed", Some("failure"), 5)],
            RepoCounts::default(),
        ),
        RepoWorkflowHealth::unreachable("o/e"),
    ]);
    assert_eq!(
        repos_view(&state, now())["trailing"],
        "1 needs approval · 1 stuck · 1 running · 1 failed · 1 unreadable"
    );
}

#[test]
fn a_quiet_portfolio_says_all_green() {
    let state = ready(vec![health_of(
        "o/r",
        &[run("completed", Some("success"), 5)],
        RepoCounts::default(),
    )]);
    let view = repos_view(&state, now());
    assert_eq!(view["trailing"], "all green");
    assert_eq!(view["health"]["text"], "✓ all 1 healthy");
    assert_eq!(view["health"]["color"], color::hex(color::GREEN));
}

/// A repo with a build in flight is still healthy — the fraction must not
/// imply a problem just because something is running.
#[test]
fn a_running_repo_still_counts_healthy() {
    let state = ready(vec![
        health_of("o/a", &[run("in_progress", None, 5)], RepoCounts::default()),
        health_of(
            "o/b",
            &[run("completed", Some("success"), 5)],
            RepoCounts::default(),
        ),
    ]);
    let view = repos_view(&state, now());
    assert_eq!(view["health"]["text"], "✓ all 2 healthy");
    assert_eq!(view["trailing"], "1 running");
}

#[test]
fn the_health_line_becomes_a_fraction_once_something_is_wrong() {
    let state = ready(vec![
        health_of(
            "o/a",
            &[run("completed", Some("failure"), 5)],
            RepoCounts::default(),
        ),
        health_of(
            "o/b",
            &[run("completed", Some("success"), 5)],
            RepoCounts::default(),
        ),
        RepoWorkflowHealth::unreachable("o/c"),
    ]);
    assert_eq!(repos_view(&state, now())["health"]["text"], "✓ 1/3 healthy");
}

/// Failed *slots*, not failed repos: two broken things to fix is "2 failed"
/// even when they are on one repo.
#[test]
fn a_repo_failing_on_both_main_and_its_last_pr_counts_twice() {
    let pr_run: WorkflowRun = serde_json::from_value(json!({
        "id": 2, "name": "CI", "event": "pull_request", "status": "completed",
        "conclusion": "failure", "head_branch": "feat/x",
        "html_url": "https://x", "created_at": now().to_rfc3339(),
    }))
    .expect("run");
    let state = ready(vec![health_of(
        "o/r",
        &[run("completed", Some("failure"), 5), pr_run],
        RepoCounts::default(),
    )]);
    assert_eq!(repos_view(&state, now())["trailing"], "2 failed");
}

// MARK: - Repos: shape

#[test]
fn the_columns_are_the_original_widths_in_the_original_order() {
    let view = repos_view(&ready(Vec::new()), now());
    let columns = view["columns"].as_array().expect("columns");
    let labels: Vec<&str> = columns
        .iter()
        .map(|c| c["label"].as_str().expect("label"))
        .collect();
    assert_eq!(
        labels,
        vec!["REPO", "ISSUES", "READY", "PRS", "DEP", "REMOTE", "LOCAL", "WT", "JOBS", "LONGEST"]
    );
    // REPO is a reservation like every other column: a name column that
    // grew to its own text would drag all nine numeric columns right on
    // the one row whose name is longest (#206).
    assert_eq!(columns[0]["width"], REPO_NAME_W);

    // The nine numeric widths sum to the figure
    // `PanelKind::GhWorkflows.min_width` is built on — widen a column
    // without moving that breakpoint and the panel silently outgrows the
    // width it claims to need.
    let numeric: f64 = columns
        .iter()
        .skip(1)
        .filter_map(|c| c["width"].as_f64())
        .sum();
    assert!(
        (numeric - 252.0).abs() < f64::EPSILON,
        "numeric columns sum to {numeric}"
    );
    // …and the whole fixed block, name included, still fits inside it.
    assert!(PanelKind::GhWorkflows.min_width() >= numeric + REPO_NAME_W);
}

/// Every numeric column fits its own header — the widest fixed text it
/// holds — and no more than it needs. The upper bound is the half of this
/// that keeps the row compact: a column padded well past its label is what
/// spread the numbers apart and cost Repos its second column.
#[test]
fn every_numeric_column_fits_its_header_without_padding_it() {
    for (label, width) in COLUMNS.iter().skip(1) {
        let width = width.expect("numeric columns carry a width");
        let header = label.len() as f64 * REPO_MONO_CHAR_W;
        assert!(
            width >= header,
            "{label} is {header}pt of header in a {width}pt column"
        );
        assert!(
            width <= header + 12.0,
            "{label} reserves {width}pt for {header}pt of header"
        );
    }
}

/// The values have to fit too, and they are set at a larger size than the
/// headers — a three-digit count and the longest elapsed label.
#[test]
fn every_numeric_column_fits_the_widest_value_it_can_show() {
    let widest = |chars: usize| chars as f64 * MONO_11_CHAR_W;
    for (label, width) in COLUMNS.iter().skip(1) {
        let width = width.expect("numeric columns carry a width");
        // "999" everywhere, except LONGEST which holds an elapsed label.
        let value = if *label == "LONGEST" {
            widest(4) // "125m"
        } else {
            widest(3)
        };
        assert!(
            width >= value,
            "{label} holds {value}pt of value in a {width}pt column"
        );
    }
}

/// The reservation is sized from the text it has to hold, like the runner
/// status column — not picked to make a layout look right today.
#[test]
fn the_repo_name_column_fits_the_names_it_reserves_for() {
    let needed = REPO_NAME_CHARS as f64 * MONO_11_CHAR_W;
    assert!(
        REPO_NAME_W >= needed,
        "{REPO_NAME_W}pt reserved for {REPO_NAME_CHARS} chars needing {needed}pt"
    );
    // The names actually on the board today are far inside it, so nothing
    // ellipsizes in practice.
    for name in ["pipe-fitting", "flywheel", "acme-web", "cogwheel"] {
        let width = name.len() as f64 * MONO_11_CHAR_W;
        assert!(width <= REPO_NAME_W, "{name} needs {width}pt");
    }
}

/// Every row carries one cell per fixed column, in the header's order — the
/// frontend zips the two and cannot notice a mismatch.
#[test]
fn every_row_has_one_cell_per_fixed_column() {
    let state = ready(vec![health_of("o/r", &[], RepoCounts::default())]);
    let view = repos_view(&state, now());
    let fixed = view["columns"].as_array().expect("columns").len() - 1;
    for row in rows(&view) {
        assert_eq!(row["cells"].as_array().expect("cells").len(), fixed);
    }
}

/// Sorted by owner, then short name, both case-insensitively — a stable
/// order, so a row does not jump around as CI activity changes, and each
/// owner's repos sit together under its header.
#[test]
fn rows_are_sorted_by_owner_then_name() {
    let state = ready(vec![
        health_of("acme/widget", &[], RepoCounts::default()),
        health_of("Other-Org/apple", &[], RepoCounts::default()),
        health_of("acme/Gadget", &[], RepoCounts::default()),
    ]);
    assert_eq!(
        row_names(&repos_view(&state, now())),
        vec!["Gadget", "widget", "apple"]
    );
}

fn backlog(issues: u32, prs: u32, dependabot: u32) -> RepoCounts {
    RepoCounts {
        open_issues_including_prs: Some(issues + prs),
        open_pull_requests: Some(prs),
        open_dependabot_prs: Some(dependabot),
        ..RepoCounts::default()
    }
}

/// Dependabot's share of PRS is a column of its own, beside PRS, with the
/// same three renderings every count has.
#[test]
fn the_dep_column_shows_dependabots_share() {
    let state = ready(vec![
        health_of("acme/a", &[], backlog(1, 3, 2)),
        health_of("acme/b", &[], RepoCounts::default()),
        health_of("acme/c", &[], backlog(1, 3, 0)),
    ]);
    let view = repos_view(&state, now());
    let rows = rows(&view);
    assert_eq!(cell_text(&rows[0], DEP), "2");
    assert_eq!(cell_text(&rows[1], DEP), "—");
    assert_eq!(cell_text(&rows[2], DEP), "0");
    assert_eq!(cell(&rows[2], DEP)["color"], color::hex(color::MUTED));
    assert_eq!(rows[0]["sortValues"]["dependabot"], 2);
    assert_eq!(rows[1]["sortValues"]["dependabot"], Value::Null);
}

/// Each owner carries its totals, the worst member's dot and its repos in
/// row order, so every header counts exactly the rows under it.
#[test]
fn owners_carry_totals_dot_and_row_ids() {
    let state = ready(vec![
        health_of(
            "acme/a",
            &[run("completed", Some("success"), 5)],
            backlog(2, 1, 1),
        ),
        health_of(
            "jdoe/x",
            &[run("completed", Some("success"), 5)],
            backlog(1, 0, 0),
        ),
        health_of(
            "acme/b",
            &[run("completed", Some("failure"), 5)],
            backlog(3, 2, 0),
        ),
    ]);
    let view = repos_view(&state, now());
    let owners = view["owners"].as_array().expect("owners");
    assert_eq!(owners.len(), 2);
    assert_eq!(owners[0]["owner"], "acme");
    assert_eq!(owners[0]["rowIds"], json!(["acme/a", "acme/b"]));
    let failed = rows(&view)
        .iter()
        .find(|r| r["repo"] == "acme/b")
        .expect("failed row");
    assert_eq!(owners[0]["dotColor"], failed["dotColor"]);
    assert_eq!(owners[0]["totalsText"], "5 issues · 3 PRs · 1 Dependabot");
    assert_eq!(owners[0]["cells"][ISSUES]["text"], "5");
    assert_eq!(owners[0]["cells"][READY]["text"], "");
    assert_eq!(owners[0]["cells"][DEP]["text"], "1");
    assert_eq!(owners[0]["spans"], false);
    assert_eq!(owners[1]["owner"], "jdoe");
    assert_eq!(view["layout"], "cards");
}

/// An owner whose only repo could not be read has unknown totals — never
/// a zero that reads as "nothing open".
#[test]
fn an_unreadable_owner_totals_render_em_dashes() {
    let state = ready(vec![RepoWorkflowHealth::unreachable("ghost/x")]);
    let view = repos_view(&state, now());
    let owner = &view["owners"][0];
    assert_eq!(owner["totalsText"], "— issues · — PRs · — Dependabot");
    assert_eq!(owner["cells"][ISSUES]["text"], "—");
}

/// Owners compare case-insensitively, so every row carries its group's
/// label: a reader that matches a row to its owner by `owner` (the
/// tile's cards, Detail's headings) never loses one or splits it in two.
#[test]
fn every_row_carries_its_owner_groups_label() {
    let view = repos_view(&mixed_case_owner_state(now()), now());
    let owners: Vec<&str> = view["owners"]
        .as_array()
        .expect("owners")
        .iter()
        .map(|o| o["owner"].as_str().expect("owner"))
        .collect();
    assert_eq!(owners, ["Acme"]);
    for row in view["rows"].as_array().expect("rows") {
        assert_eq!(row["owner"], "Acme", "{}", row["repo"]);
    }
}

/// Small owners first, the big one last and spanning: the 4/2/18 picture.
#[test]
fn card_order_puts_the_big_owner_last() {
    let view = repos_view(&owners_fixture_state(now()), now());
    let owners = view["owners"].as_array().expect("owners");
    let order: Vec<(&str, bool)> = view["cardOrder"]
        .as_array()
        .expect("cardOrder")
        .iter()
        .map(|i| {
            let owner = &owners[usize::try_from(i.as_u64().expect("index")).expect("index")];
            (
                owner["owner"].as_str().expect("owner"),
                owner["spans"].as_bool().expect("spans"),
            )
        })
        .collect();
    assert_eq!(order, [("acme", false), ("jdoe", false), ("globex", true)]);
    assert_eq!(owners[1]["rowIds"].as_array().expect("ids").len(), 18);
}

// MARK: - Repos: per-account results

fn account_id(byte: u8) -> Uuid {
    Uuid::from_bytes([byte; 16])
}

/// One account that fetched cleanly, one repo each.
fn fetched(id: u8, label: &str, slug: &str) -> AccountResult {
    AccountResult::Ok {
        account: Some(account_id(id)),
        label: label.to_owned(),
        health: vec![health_of(
            slug,
            &[run("completed", Some("success"), 5)],
            RepoCounts::default(),
        )],
    }
}

fn failed(id: u8, label: &str, reason: &str, slugs: &[&str]) -> AccountResult {
    AccountResult::Failed {
        account: Some(account_id(id)),
        label: label.to_owned(),
        reason: reason.to_owned(),
        slugs: slugs.iter().map(|slug| (*slug).to_owned()).collect(),
    }
}

fn footer_text(view: &Value) -> String {
    view["footer"]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("a footer: {}", view["footer"]))
        .to_owned()
}

/// The house rule this issue exists for: one account's failure is that
/// account's failure. The others still render every row they fetched.
///
/// The failing account's own repos do **not** disappear either — they hold
/// their rows as *unreachable*, which is the state the panel already has
/// for "we could not read this repo", and the footer says whose credential
/// is behind it.
#[test]
fn one_failing_account_does_not_blank_the_other_accounts_repos() {
    let mut state = GitHubState::new();
    state.apply_repo_accounts(
        &[
            fetched(1, "personal", "acme/one"),
            failed(2, "work", "HTTP 401", &["other/two"]),
        ],
        now_unix(),
    );
    let view = repos_view(&state, now());

    assert_eq!(
        row_names(&view),
        vec!["one", "two"],
        "the working account keeps its rows and the failing one keeps its slots"
    );
    assert_eq!(
        rows(&view)[0]["dotColor"],
        color::hex(color::GREEN),
        "the account that answered is unaffected"
    );
    assert_eq!(
        rows(&view)[1]["dotColor"],
        color::hex(color::MUTED),
        "we know nothing about the failing account's repo — not that it is broken"
    );

    let footer = footer_text(&view);
    assert!(
        footer.contains("work"),
        "the footer names the account: {footer}"
    );
    assert!(footer.contains("HTTP 401"), "…and the reason: {footer}");
    assert!(
        !footer.contains("personal"),
        "…and blames nobody else: {footer}"
    );
}

/// A repo naming an account that is gone — or naming none at all — is an
/// honest error. Never a silent drop, and never a row fetched with some
/// other account's token.
#[test]
fn a_repo_with_no_resolvable_account_reports_rather_than_disappearing() {
    let mut state = GitHubState::new();
    state.apply_repo_accounts(
        &[AccountResult::Unattributed {
            slugs: vec!["acme/orphan".to_owned()],
        }],
        now_unix(),
    );
    let view = repos_view(&state, now());

    assert_eq!(row_names(&view), vec!["orphan"], "the row survives");
    let footer = footer_text(&view);
    assert!(
        footer.contains("orphan") || footer.contains(NO_ACCOUNT_FOOTER),
        "the footer surfaces it: {footer}"
    );
}

/// An unreadable row says why. A failed account's repos carry that
/// account's reason, an unattributed repo its own sentence, and a repo
/// that was read carries none: absent from the payload, never `""`.
#[test]
fn merged_health_gives_each_unreadable_repo_its_reason() {
    let health = merged_health(&[
        fetched(1, "personal", "acme/fine"),
        failed(2, "work", "HTTP 401", &["acme/two", "acme/three"]),
        AccountResult::Unattributed {
            slugs: vec!["acme/orphan".to_owned()],
        },
    ]);
    let reason = |slug: &str| {
        health
            .iter()
            .find(|h| h.repo == slug)
            .unwrap_or_else(|| panic!("{slug} has a row"))
            .unreadable_reason
            .clone()
    };
    assert_eq!(reason("acme/fine"), None);
    assert_eq!(reason("acme/two").as_deref(), Some("HTTP 401"));
    assert_eq!(reason("acme/three").as_deref(), Some("HTTP 401"));
    assert_eq!(reason("acme/orphan").as_deref(), Some(UNATTRIBUTED_REASON));

    let view = repos_view(&ready(health), now());
    let rows = view["rows"].as_array().expect("rows");
    let row = |name: &str| rows.iter().find(|r| r["name"] == name).expect("row");
    assert_eq!(row("two")["unreadableReason"], "HTTP 401");
    assert_eq!(row("orphan")["unreadableReason"], UNATTRIBUTED_REASON);
    assert!(
        row("fine").get("unreadableReason").is_none(),
        "a readable row carries no key at all"
    );
}

/// The clock in `⚠ … · last ok {age}` is **that account's** last success,
/// not the pass's. Two accounts, one that succeeded five minutes ago and
/// one that never has, and neither borrows the other's clock.
#[test]
fn a_failing_accounts_footer_names_its_own_last_success() {
    let mut state = GitHubState::new();
    state.apply_repo_accounts(
        &[
            fetched(1, "personal", "acme/one"),
            fetched(2, "work", "acme/two"),
        ],
        now_unix() - 300,
    );
    // `personal` keeps answering; `work` stops, and a third account that
    // has never once answered joins the pass.
    state.apply_repo_accounts(
        &[
            fetched(1, "personal", "acme/one"),
            failed(2, "work", "HTTP 401", &["acme/two"]),
            failed(3, "school", "no token saved", &["acme/three"]),
        ],
        now_unix(),
    );
    let footer = footer_text(&repos_view(&state, now()));

    assert!(
        footer.contains("work: HTTP 401 · last ok 5m ago"),
        "work's own clock, from when work last answered: {footer}"
    );
    assert!(
        footer.contains("school: no token saved")
            && !footer.contains("school: no token saved · last ok"),
        "an account that never succeeded has no last-ok to name: {footer}"
    );
}

/// A successful account never advances a *failing* one's clock, and a pass
/// with nothing to fetch advances nothing at all — "last ok" is a promise
/// about a fetch that happened.
#[test]
fn an_account_that_fetched_nothing_does_not_claim_a_success() {
    let mut state = GitHubState::new();
    state.apply_repo_accounts(
        &[AccountResult::Ok {
            account: Some(account_id(1)),
            label: "personal".to_owned(),
            health: Vec::new(),
        }],
        now_unix() - 300,
    );
    state.apply_repo_accounts(
        &[failed(1, "personal", "HTTP 500", &["acme/one"])],
        now_unix(),
    );
    let footer = footer_text(&repos_view(&state, now()));
    assert!(
        !footer.contains("last ok"),
        "no repo was ever fetched for this account: {footer}"
    );
}

/// A healthy multi-account pass renders no footer at all — the cockpit
/// stays glanceable, and a warning line means something because it is
/// absent the rest of the time.
#[test]
fn every_account_answering_renders_no_footer() {
    let mut state = GitHubState::new();
    state.apply_repo_accounts(
        &[
            fetched(1, "personal", "acme/one"),
            fetched(2, "work", "acme/two"),
        ],
        now_unix(),
    );
    assert!(repos_view(&state, now())["footer"].is_null());
}

/// The one em dash the panel explains: a refused board read leaves the
/// rows painted and puts its reason in the footer, grouped by reason and
/// counted, so a whole portfolio missing the permission says so once.
#[test]
fn a_refused_board_read_is_said_in_the_footer_once_per_reason() {
    let forbidden = github::GitHubError::ProjectsForbidden("nope".into()).user_message();
    let capped =
        github::GitHubError::BoardUnavailable("acme/big has more than 1000 open issues".into())
            .user_message();
    let with_reason = |slug: &str, reason: Option<&str>| {
        let mut h = health_of("acme/x", &[], RepoCounts::default());
        h.repo = slug.to_owned();
        h.ready_error = reason.map(str::to_owned);
        h
    };
    let state = ready(vec![
        with_reason("acme/one", Some(&forbidden)),
        with_reason("acme/two", Some(&forbidden)),
        with_reason("acme/big", Some(&capped)),
        with_reason("acme/fine", None),
    ]);
    let view = repos_view(&state, now());
    assert_eq!(
        footer_text(&view),
        format!("⚠ READY for 2 repos: {forbidden} · ⚠ READY for 1 repo: {capped}")
    );
    // Every row is still there — the refusal is a footer, not an outage.
    assert_eq!(rows(&view).len(), 4);
    assert_eq!(cell_text(&rows(&view)[0], READY), "—");

    // A count that arrived carries no reason, and no footer.
    let state = ready(vec![with_reason("acme/fine", None)]);
    assert!(repos_view(&state, now())["footer"].is_null());
}

/// A pass that found no credential anywhere still reports *which* accounts
/// are missing one, rather than falling back to the panel-wide setup line
/// that would hide them.
#[test]
fn accounts_with_no_credential_are_named_instead_of_one_blanket_message() {
    let mut state = GitHubState::new();
    state.apply_unauthenticated();
    state.apply_repo_accounts(
        &[
            failed(1, "personal", "no token saved", &["acme/one"]),
            failed(2, "work", "no token saved", &["acme/two"]),
        ],
        now_unix(),
    );
    let view = repos_view(&state, now());
    assert!(
        view["message"].is_null(),
        "the per-account report outranks the blanket instruction: {}",
        view["message"]
    );
    assert_eq!(row_names(&view), vec!["one", "two"]);
    let footer = footer_text(&view);
    assert!(
        footer.contains("personal") && footer.contains("work"),
        "{footer}"
    );
}

// MARK: - Runners

fn runner(name: &str, os: RunnerOs, state: RunnerState) -> GhRunner {
    GhRunner {
        architecture: None,
        labels: None,
        id: 1,
        name: name.to_owned(),
        os,
        state,
    }
}

fn with_runners(registered: &[GhRunner], roster: &[RunnerRosterEntry]) -> GitHubState {
    let mut state = GitHubState::new();
    let update = roster::apply_fetch(
        roster,
        registered,
        now(),
        github::presence::DEFAULT_GRACE_SECS,
    );
    state.apply_org_runners("acme", &update, now_unix());
    state
}

/// The right-click "Forget": the row vanishes and the trailing missing
/// count follows it, without waiting for a fetch.
#[test]
fn forgetting_an_absent_runner_drops_its_row_and_the_missing_count() {
    let roster = [RunnerRosterEntry {
        architecture: None,
        labels: None,
        name: "ubu-9ec2".to_owned(),
        os: RunnerOs::Linux,
        // Well past grace, well short of the 24h age-out: a red
        // "missing" row, the state the affordance exists for.
        last_seen: now() - TimeDelta::seconds(16 * 3_600),
    }];
    let registered = [runner("ubu-1", RunnerOs::Linux, RunnerState::Idle)];
    let mut state = with_runners(&registered, &roster);

    let before = runners_view(&state, &[], now_unix());
    assert_eq!(row_names(&before), vec!["ubu-1", "ubu-9ec2"]);
    assert_eq!(before["trailing"], "1/1 · 1 missing");

    state.forget_absent("acme", "ubu-9ec2");
    let after = runners_view(&state, &[], now_unix());
    assert_eq!(row_names(&after), vec!["ubu-1"]);
    assert_eq!(after["trailing"], "1/1");
}

/// See `the_repos_panel_says_loading_before_it_has_looked_for_a_token` —
/// the same first frame, and the same line this used to get wrong.
#[test]
fn the_runners_panel_says_loading_before_it_has_looked_for_a_token() {
    let view = runners_view(&GitHubState::new(), &[], now_unix());
    assert_eq!(view["message"]["text"], RUNNERS_LOADING_MESSAGE);
    assert_eq!(view["loading"], true);
    assert!(view["trailing"].is_null());
    assert!(view["footer"].is_null(), "nothing to be stale yet");
    assert!(rows(&view).is_empty());
    assert_eq!(view["title"], "GitHub Runners");
    assert_eq!(view["id"], "ghRunners");
}

#[test]
fn full_runner_types_keep_architectures_and_absences_separate() {
    let mut arm = runner("arm", RunnerOs::Linux, RunnerState::Idle);
    arm.architecture = Some("ARM64".into());
    let mut x64 = runner("x64", RunnerOs::Linux, RunnerState::Busy);
    x64.architecture = Some("X64".into());
    let missing = RunnerRosterEntry {
        name: "gone".into(),
        os: RunnerOs::Linux,
        architecture: Some("ARM64".into()),
        labels: None,
        last_seen: now() - TimeDelta::seconds(720),
    };
    let state = with_runners(&[arm, x64], &[missing]);
    let view = runners_view(&state, &[], now_unix());
    let groups = view["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0]["id"], "group:LINUX:ARM64");
    assert_eq!(groups[0]["summary"]["total"], 2);
    assert_eq!(groups[0]["summary"]["idle"], 1);
    assert_eq!(groups[0]["summary"]["missing"], 1);
    assert_eq!(groups[1]["summary"]["busy"], 1);
    let rows = view["rows"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .filter(|r| r["groupId"] == "group:LINUX:ARM64")
            .count(),
        2
    );
    assert!(rows
        .iter()
        .all(|r| r["platform"].as_str().unwrap().contains("LINUX · ")));
}

/// Under group labels each group must open onto exactly the runners it
/// counted: the Full panel and Detail filter rows by `groupId`, so a row
/// whose id no group carries — or a group whose total its rows do not
/// reach — is a group that opens empty or short.
#[test]
fn group_labels_split_groups_and_every_group_opens_onto_the_runners_it_counted() {
    let labels = |extra: &[&str]| {
        Some(
            ["self-hosted", "Linux", "X64"]
                .iter()
                .chain(extra)
                .map(|label| (*label).to_owned())
                .collect::<Vec<_>>(),
        )
    };
    let registered = |name: &str, extra: &[&str]| {
        let mut r = runner(name, RunnerOs::Linux, RunnerState::Idle);
        r.architecture = Some("X64".into());
        r.labels = labels(extra);
        r
    };
    let remembered = |name: &str, labels: Option<Vec<String>>| RunnerRosterEntry {
        name: name.into(),
        os: RunnerOs::Linux,
        architecture: Some("X64".into()),
        labels,
        last_seen: now() - TimeDelta::seconds(60),
    };
    let state = with_runners(
        &[
            registered("large-1", &["runner-large"]),
            registered("large-2", &["runner-large"]),
            registered("small-1", &[]),
        ],
        &[
            remembered("large-3", labels(&["runner-large"])),
            remembered("before-labels", None),
        ],
    );

    let view = runners_view(&state, &["runner-large".to_owned()], now_unix());
    let groups = view["groups"].as_array().unwrap();
    let totals: Vec<_> = groups
        .iter()
        .map(|g| {
            (
                g["label"].as_str().unwrap(),
                g["summary"]["total"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        totals,
        vec![
            ("LINUX · X64 · runner-large", 3),
            // `before-labels` was remembered before labels were: the
            // operator's "the rest", never a group of its own.
            ("LINUX · X64 · other", 2),
        ]
    );
    let rows = view["rows"].as_array().unwrap();
    for group in groups {
        let members = rows.iter().filter(|r| r["groupId"] == group["id"]).count();
        assert_eq!(
            Some(members as u64),
            group["summary"]["total"].as_u64(),
            "{} opens onto the rows it counted",
            group["id"]
        );
    }
}

#[test]
fn the_runners_panel_asks_for_a_token_once_a_pass_finds_none() {
    let mut state = GitHubState::new();
    state.apply_unauthenticated();
    let view = runners_view(&state, &[], now_unix());
    assert_eq!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
    assert_eq!(view["loading"], false, "we looked; this is not loading");
    assert!(view["trailing"].is_null());
    assert!(
        view["footer"].is_null(),
        "nothing to be stale without a token"
    );
    assert!(rows(&view).is_empty());
}

/// The org selection is a second setup step, and it has its own line. This
/// panel lists `GET /orgs/{org}/actions/runners`; with a token but no org
/// selected on any account there is nothing it could ask for.
#[test]
fn the_runners_panel_asks_for_an_org_selection_once_a_pass_finds_none() {
    let mut state = GitHubState::new();
    state.apply_token_present();
    state.apply_runner_selection(&[]);
    let view = runners_view(&state, &[], now_unix());
    assert_eq!(view["message"]["text"], NO_ORGS_SELECTED_MESSAGE);
    assert_ne!(
        view["message"]["text"], UNAUTHENTICATED_MESSAGE,
        "the token is fine; sending them to paste another is the old bug"
    );
    assert_eq!(view["loading"], false, "we looked; this is not loading");
    assert!(rows(&view).is_empty());
    assert!(view["footer"].is_null(), "nothing fetched, nothing stale");
}

/// The first frame, before any pass has planned a selection. `Unknown` is
/// not `Absent`: asserting a misconfiguration nobody has observed is the
/// same mistake the token side already made once.
#[test]
fn an_unread_org_selection_reads_as_loading_rather_than_as_misconfigured() {
    let mut state = GitHubState::new();
    state.apply_token_present();
    let view = runners_view(&state, &[], now_unix());
    assert_ne!(view["message"]["text"], NO_ORGS_SELECTED_MESSAGE);
    assert_eq!(view["loading"], true);
}

/// With neither, the credential is the step to name: an operator sent to
/// pick organizations first would be configuring something nothing could
/// yet query on their behalf.
///
/// (That a whitespace-only org never reaches the selection at all is the
/// planner's rule now — `an_accounts_selected_orgs_ride_its_own_fetch` in
/// `main.rs` pins the trim.)
#[test]
fn a_missing_token_outranks_a_missing_org_selection() {
    let mut state = GitHubState::new();
    state.apply_unauthenticated();
    state.apply_runner_selection(&[]);
    let view = runners_view(&state, &[], now_unix());
    assert_eq!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
}

#[test]
fn the_runners_panel_says_loading_between_the_token_and_the_first_fetch() {
    let mut state = GitHubState::new();
    state.apply_repos(Vec::new()); // authenticates without a runners fetch
    let view = runners_view(&state, &[], now_unix());
    assert_eq!(view["message"]["text"], RUNNERS_LOADING_MESSAGE);
    assert_eq!(view["loading"], true);
    assert!(view["footer"].is_null());
}

#[test]
fn the_summary_row_and_os_chips_come_from_the_registered_runners() {
    let state = with_runners(
        &[
            runner("mac-s1", RunnerOs::MacOs, RunnerState::Busy),
            runner("mac-s2", RunnerOs::MacOs, RunnerState::Idle),
            runner("ubu-1", RunnerOs::Linux, RunnerState::Idle),
            runner("ubu-2", RunnerOs::Linux, RunnerState::Offline),
        ],
        &[],
    );
    let view = runners_view(&state, &[], now_unix());
    assert_eq!(view["trailing"], "3/4");
    // No ONLINE stat — the trailing above already says 3/4. OFFLINE is the
    // count it does not give you: 4 registered, 3 online.
    assert_eq!(
        view["stats"],
        json!([
            { "label": "BUSY", "value": "1", "color": color::hex(color::AMBER) },
            { "label": "IDLE", "value": "2", "color": color::hex(color::GREEN) },
            { "label": "OFFLINE", "value": "1", "color": color::hex(color::AMBER) },
        ])
    );
    assert_eq!(
        view["chips"],
        json!(["macOS 2/2", "Linux 1/2", "Windows 0/0"])
    );
}

/// An org running on something we do not name still has to be accounted
/// for: it counts toward the total, so it gets a chip rather than
/// disappearing between the tracked three and the rollup.
#[test]
fn an_untracked_platform_appears_only_once_it_has_a_runner() {
    let state = with_runners(
        &[
            runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle),
            runner("bsd-1", RunnerOs::Other, RunnerState::Offline),
        ],
        &[],
    );
    assert_eq!(
        runners_view(&state, &[], now_unix())["chips"],
        json!(["macOS 1/1", "Linux 0/0", "Windows 0/0", "Other 0/1"])
    );
}

/// Zero busy and zero offline runners is a resting, healthy org — neither
/// stat is a warning at rest.
#[test]
fn a_resting_org_dims_the_busy_and_offline_stats() {
    let state = with_runners(&[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)], &[]);
    let view = runners_view(&state, &[], now_unix());
    assert_eq!(view["stats"][0]["label"], "BUSY");
    assert_eq!(view["stats"][0]["color"], color::hex(color::MUTED));
    assert_eq!(view["stats"][2]["label"], "OFFLINE");
    assert_eq!(view["stats"][2]["value"], "0");
    assert_eq!(view["stats"][2]["color"], color::hex(color::MUTED));
    // Every tracked platform holds its slot, including the two this org has
    // nothing on — an empty slot is what someone standing a runner up is
    // watching.
    assert_eq!(
        view["chips"],
        json!(["macOS 1/1", "Linux 0/0", "Windows 0/0"])
    );
}

#[test]
fn runner_rows_carry_their_state_word_and_colour() {
    let state = with_runners(
        &[
            runner("mac-s1", RunnerOs::MacOs, RunnerState::Busy),
            runner("ubu-1", RunnerOs::Linux, RunnerState::Idle),
            runner("ubu-2", RunnerOs::Linux, RunnerState::Offline),
        ],
        &[],
    );
    let view = runners_view(&state, &[], now_unix());
    assert_eq!(
        rows(&view)
            .iter()
            .map(|r| (
                r["name"].as_str().expect("name"),
                r["os"].as_str().expect("os"),
                r["status"].as_str().expect("status"),
                r["dotColor"].as_str().expect("dot"),
            ))
            .collect::<Vec<_>>(),
        vec![
            ("mac-s1", "MACOS", "busy", color::hex(color::AMBER).as_str()),
            ("ubu-1", "LINUX", "idle", color::hex(color::GREEN).as_str()),
            (
                "ubu-2",
                "LINUX",
                "offline",
                color::hex(color::MUTED).as_str()
            ),
        ]
    );
}

fn labelled(name: &str, os: RunnerOs, architecture: &str, labels: &[&str]) -> GhRunner {
    let mut r = runner(name, os, RunnerState::Idle);
    r.architecture = Some(architecture.into());
    r.labels = Some(labels.iter().map(|label| (*label).to_owned()).collect());
    r
}

fn with_org_runners(orgs: &[(&str, &[GhRunner])]) -> GitHubState {
    let mut state = GitHubState::new();
    for (org, registered) in orgs {
        let update =
            roster::apply_fetch(&[], registered, now(), github::presence::DEFAULT_GRACE_SECS);
        state.apply_org_runners(org, &update, now_unix());
    }
    state
}

fn group_ids(view: &Value) -> Vec<(&str, &str)> {
    rows(view)
        .iter()
        .map(|r| {
            (
                r["name"].as_str().expect("name"),
                r["groupId"].as_str().expect("groupId"),
            )
        })
        .collect()
}

/// Every view reads the group stamped on the row, so whether a platform
/// splits is decided over every org's runners, never one org's.
#[test]
fn the_split_is_decided_across_every_org() {
    let large = [labelled(
        "a-large",
        RunnerOs::Linux,
        "X64",
        &["self-hosted", "runner-large"],
    )];
    let small = [labelled(
        "b-small",
        RunnerOs::Linux,
        "X64",
        &["self-hosted"],
    )];
    let state = with_org_runners(&[("a", &large), ("b", &small)]);
    let view = runners_view(&state, &["runner-large".to_owned()], now_unix());
    assert_eq!(
        group_ids(&view),
        vec![
            ("a-large", "group:LINUX:X64:label:runner-large"),
            ("b-small", "group:LINUX:X64:other"),
        ]
    );
}

#[test]
fn a_platform_without_the_label_keeps_its_plain_group() {
    let large = [
        labelled(
            "ubu-large",
            RunnerOs::Linux,
            "X64",
            &["self-hosted", "runner-large"],
        ),
        labelled(
            "mac-1",
            RunnerOs::MacOs,
            "ARM64",
            &["self-hosted", "macOS", "ARM64"],
        ),
    ];
    let state = with_org_runners(&[("acme", &large)]);
    let view = runners_view(&state, &["runner-large".to_owned()], now_unix());
    let mac = rows(&view)
        .iter()
        .find(|r| r["name"] == "mac-1")
        .expect("mac row");
    assert_eq!(mac["groupId"], "group:MACOS:ARM64");
    assert_eq!(mac["groupLabel"], "MACOS · ARM64");
    assert_eq!(mac["groupSplit"], false);
}

/// The roster entry from before labels were stored: it joins `other`, says
/// its labels were not recorded instead of showing none, and keeps its
/// alarm.
#[test]
fn an_absence_without_recorded_labels_joins_other_and_says_so() {
    let state = with_runners(
        &[labelled(
            "ubu-large",
            RunnerOs::Linux,
            "X64",
            &["self-hosted", "runner-large"],
        )],
        &[RunnerRosterEntry {
            architecture: Some("X64".into()),
            labels: None,
            name: "ubu-old".to_owned(),
            os: RunnerOs::Linux,
            last_seen: now() - TimeDelta::seconds(3600),
        }],
    );
    let view = runners_view(&state, &["runner-large".to_owned()], now_unix());
    let old = rows(&view)
        .iter()
        .find(|r| r["name"] == "ubu-old")
        .expect("absent row");
    assert_eq!(old["groupId"], "group:LINUX:X64:other");
    assert_eq!(old["labels"], Value::Null);
    assert_eq!(old["labelChips"], Value::Null);
    assert_eq!(old["labelsText"], viewmodel::dashboard::LABELS_NOT_RECORDED);
    assert_eq!(old["attention"], true);
}

/// The label editor rides on every runners payload, setup ones included:
/// A tile's page must show the stored list even before a token is connected,
/// and the carriers count must come from the same runners the rows do.
#[test]
fn the_group_label_editor_rides_on_every_runners_payload() {
    let listed = ["runner-large".to_owned()];
    let mut setup = GitHubState::new();
    setup.apply_unauthenticated();
    let view = runners_view(&setup, &listed, now_unix());
    assert_eq!(view["groupLabels"]["rows"][0]["label"], "runner-large");
    assert_eq!(
        view["groupLabels"]["rows"][0]["carriers"],
        "runners not read yet"
    );
    let state = with_org_runners(&[(
        "acme",
        &[labelled(
            "ubu-large",
            RunnerOs::Linux,
            "X64",
            &["self-hosted", "runner-large", "gpu"],
        )][..],
    )]);
    let view = runners_view(&state, &listed, now_unix());
    assert_eq!(
        view["groupLabels"]["rows"][0]["carriers"],
        "carried by 1 runner"
    );
    assert_eq!(view["groupLabels"]["seen"], json!(["gpu"]));
}

#[test]
fn runner_rows_carry_their_label_chips() {
    let state = with_org_runners(&[(
        "acme",
        &[labelled(
            "ubu-large",
            RunnerOs::Linux,
            "X64",
            &["self-hosted", "runner-large", "gpu"],
        )][..],
    )]);
    let view = runners_view(&state, &["runner-large".to_owned()], now_unix());
    let row = &rows(&view)[0];
    let kinds: Vec<_> = row["labelChips"]
        .as_array()
        .expect("chips")
        .iter()
        .map(|chip| {
            (
                chip["text"].as_str().unwrap(),
                chip["kind"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("runner-large", "match"),
            ("gpu", "custom"),
            ("self-hosted", "standard")
        ]
    );
    assert_eq!(row["labelsText"], "self-hosted, runner-large, gpu");
    assert_eq!(row["groupMatch"], "runner-large");
    assert_eq!(row["groupSplit"], true);
}

/// #206: the status column is a *reservation*, not a measurement. A
/// registered row and an absent one hand the frontend the same footprint,
/// so the OS chip beside them cannot move when one runner starts recycling.
#[test]
fn every_runner_row_reserves_the_same_status_width() {
    let state = with_runners(
        &[
            runner("mac-s1", RunnerOs::MacOs, RunnerState::Busy),
            runner("ubu-1", RunnerOs::Linux, RunnerState::Idle),
            runner("ubu-2", RunnerOs::Linux, RunnerState::Offline),
        ],
        &[
            RunnerRosterEntry {
                architecture: None,
                labels: None,
                name: "mac-s2".to_owned(),
                os: RunnerOs::MacOs,
                last_seen: now() - TimeDelta::seconds(40),
            },
            RunnerRosterEntry {
                architecture: None,
                labels: None,
                name: "mac-s3".to_owned(),
                os: RunnerOs::MacOs,
                last_seen: now() - TimeDelta::seconds(720),
            },
        ],
    );
    let view = runners_view(&state, &[], now_unix());
    let rows = rows(&view);
    assert_eq!(rows.len(), 5, "idle, busy, offline, recycling and missing");
    for row in rows {
        assert_eq!(
            row["statusWidth"], RUNNER_STATUS_W,
            "{} sized its status column to its own text",
            row["name"]
        );
    }
}

/// And the reservation is big enough for every word that can land in it.
/// The state words are a closed set; the presence labels are a ladder, so
/// this walks the whole grace window a runner can recycle inside and years
/// of the one it can go missing for.
#[test]
fn the_reserved_status_column_fits_every_word_the_panel_can_say() {
    let base = now();
    let mut widest = [RunnerState::Idle, RunnerState::Busy, RunnerState::Offline]
        .into_iter()
        .map(|state| state.label().chars().count())
        .max()
        .expect("three states");

    let absences = (0..=RUNNER_GRACE_SECS)
        .chain((1..=3_650).map(|days| days * 86_400))
        .chain([3_599, 3_600, 86_399, 86_400, 999 * 86_400]);
    for absence_secs in absences {
        let state = github::presence::state(
            false,
            base,
            base + TimeDelta::seconds(absence_secs),
            RUNNER_GRACE_SECS,
        );
        let label = github::presence::label(state).expect("an absence has a label");
        widest = widest.max(label.chars().count());
    }

    assert_eq!(
        widest, RUNNER_STATUS_CHARS,
        "the widest status the panel can say moved; re-derive the reservation"
    );
    assert!(
        RUNNER_STATUS_W >= RUNNER_STATUS_CHARS as f64 * RUNNER_MONO_CHAR_W,
        "{RUNNER_STATUS_W}pt cannot hold {RUNNER_STATUS_CHARS} characters of 12pt monospace"
    );
}

/// A remembered runner that de-registered holds its slot, amber inside the
/// grace window and red past it — and only the red ones reach the trailing
/// count, because ephemeral churn is not news.
#[test]
fn absent_runners_hold_their_slot_and_escalate_past_grace() {
    let state = with_runners(
        &[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)],
        &[
            RunnerRosterEntry {
                architecture: None,
                labels: None,
                name: "mac-s2".to_owned(),
                os: RunnerOs::MacOs,
                last_seen: now() - TimeDelta::seconds(40),
            },
            RunnerRosterEntry {
                architecture: None,
                labels: None,
                name: "mac-s3".to_owned(),
                os: RunnerOs::MacOs,
                last_seen: now() - TimeDelta::seconds(720),
            },
        ],
    );
    let view = runners_view(&state, &[], now_unix());
    let rows = rows(&view);
    assert_eq!(
        rows.iter()
            .map(|r| (
                r["kind"].as_str().expect("kind"),
                r["name"].as_str().expect("name"),
                r["status"].as_str().expect("status"),
            ))
            .collect::<Vec<_>>(),
        vec![
            ("registered", "mac-s1", "idle"),
            ("absent", "mac-s2", "recycling 40s"),
            ("absent", "mac-s3", "missing 12m"),
        ]
    );
    assert_eq!(rows[1]["dotColor"], color::hex(color::AMBER));
    assert_eq!(rows[2]["dotColor"], color::hex(color::RED));
    assert_eq!(
        view["trailing"], "1/1 · 1 missing",
        "recycling churn must not inflate the missing count"
    );
}

/// The clock-freeze contract, from the panel's side: a failed fetch keeps
/// every row and every absence label exactly as the last successful one
/// left them, and only the footer changes.
#[test]
fn a_failed_fetch_keeps_the_last_good_rows_and_adds_a_footer() {
    let mut state = with_runners(
        &[runner("mac-s1", RunnerOs::MacOs, RunnerState::Busy)],
        &[RunnerRosterEntry {
            architecture: None,
            labels: None,
            name: "mac-s2".to_owned(),
            os: RunnerOs::MacOs,
            last_seen: now() - TimeDelta::seconds(40),
        }],
    );
    let before = runners_view(&state, &[], now_unix());

    state.apply_org_runners_error("acme", RUNNERS_ERROR_MESSAGE);
    // An hour later, still failing.
    let after = runners_view(&state, &[], now_unix() + 3_600);

    assert_eq!(after["rows"], before["rows"], "an outage ages nothing");
    assert_eq!(after["stats"], before["stats"]);
    assert_eq!(after["trailing"], before["trailing"]);
    assert!(before["footer"].is_null(), "it was fresh a moment ago");
    assert_eq!(
        after["footer"]["text"],
        format!("⚠ {RUNNERS_ERROR_MESSAGE} · last ok 1h ago")
    );
    assert!(
        after["message"].is_null(),
        "a failure is not a loading state"
    );
}

/// A refused walk (too many runners to count) takes the failure path with
/// its own sentence: rows and stats stay as the last good fetch left them
/// and the footer is not the PAT-scope hint.
#[test]
fn a_refused_runner_walk_keeps_rows_and_does_not_blame_the_token() {
    let mut state = with_runners(
        &[runner("mac-s1", RunnerOs::MacOs, RunnerState::Busy)],
        &[RunnerRosterEntry {
            architecture: None,
            labels: None,
            name: "mac-s2".to_owned(),
            os: RunnerOs::MacOs,
            last_seen: now() - TimeDelta::seconds(40),
        }],
    );
    let before = runners_view(&state, &[], now_unix());

    let refused = github::GitHubError::TooManyToCount("acme has more than 1000 runners".into());
    let message = runners_error_message(&refused);
    state.apply_org_runners_error("acme", message.clone());
    let after = runners_view(&state, &[], now_unix());

    assert_eq!(after["rows"], before["rows"]);
    assert_eq!(after["stats"], before["stats"]);
    assert_ne!(message, RUNNERS_ERROR_MESSAGE);
    assert!(!message.contains("token"), "got {message}");
    assert!(message.contains("more than"), "got {message}");
    let footer = after["footer"]["text"].as_str().expect("footer");
    assert!(footer.contains(&message), "got {footer}");
    assert!(!footer.contains(RUNNERS_ERROR_MESSAGE), "got {footer}");
    assert_eq!(
        runners_error_message(&github::GitHubError::HttpStatus(403)),
        RUNNERS_ERROR_MESSAGE,
        "the scope hint stays for the errors it describes"
    );
}

#[test]
fn a_stale_but_unbroken_panel_warns_only_past_its_own_window() {
    let state = with_runners(&[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)], &[]);
    assert!(runners_view(&state, &[], now_unix() + RUNNERS_STALE_AFTER_SECS)["footer"].is_null());
    assert_eq!(
        runners_view(&state, &[], now_unix() + RUNNERS_STALE_AFTER_SECS + 1)["footer"]["text"],
        "⚠ stale · updated 2m ago"
    );
}

/// The window follows the operator's GitHub cadence (#615): a healthy
/// 5-minute poll is not stale 151 seconds after its last pass.
#[test]
fn the_stale_window_follows_the_github_cadence() {
    let mut state = with_runners(&[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)], &[]);
    state.set_cadence_secs(300);
    assert!(
        runners_view(&state, &[], now_unix() + RUNNERS_STALE_AFTER_SECS + 1)["footer"].is_null(),
        "151s into a 300s cadence is a healthy gap"
    );
    assert!(
        runners_view(&state, &[], now_unix() + 750)["footer"].is_null(),
        "2.5 cycles is still the edge"
    );
    assert!(
        !runners_view(&state, &[], now_unix() + 751)["footer"].is_null(),
        "past 2.5 cycles the poller looks stuck"
    );
}

/// Clearing the token clears the rows but must NOT clear the roster, which
/// lives in the store — expectations resume intact when auth returns.
#[test]
fn clearing_the_token_clears_the_runner_rows() {
    let mut state = with_runners(&[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)], &[]);
    state.apply_unauthenticated();
    let view = runners_view(&state, &[], now_unix());
    assert_eq!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
    assert!(rows(&view).is_empty());
    assert!(view["stats"].as_array().expect("stats").is_empty());
}

/// An unreadable credential store keeps every row the last good fetch left
/// — this panel's failure policy for a bad *fetch*, applied one layer up to
/// a read that never happened — and says why on top of them.
#[test]
fn an_unreadable_credential_store_keeps_the_runner_rows_and_names_the_cause() {
    let mut state = with_runners(&[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)], &[]);
    let before = runners_view(&state, &[], now_unix());

    state.apply_credential_unreadable(crate::CREDENTIAL_UNREADABLE_MESSAGE);
    let after = runners_view(&state, &[], now_unix());

    assert_eq!(
        after["message"]["text"],
        crate::CREDENTIAL_UNREADABLE_MESSAGE
    );
    assert_eq!(
        after["rows"], before["rows"],
        "a locked keychain ages nothing"
    );
    assert_eq!(after["stats"], before["stats"]);
    assert_eq!(after["trailing"], before["trailing"]);
}

/// The worst moment for the old collapse: a launch into a locked keychain,
/// where there is nothing retained to soften it. Neither panel has heard
/// anything, so neither may assert there is no token — the only honest line
/// is the one that names the store.
#[test]
fn an_unreadable_credential_store_at_launch_never_asks_for_a_token() {
    let mut state = GitHubState::new();
    state.apply_credential_unreadable(crate::CREDENTIAL_UNREADABLE_MESSAGE);

    let repos = repos_view(&state, now());
    let runners = runners_view(&state, &[], now_unix());
    for view in [&repos, &runners] {
        assert_eq!(
            view["message"]["text"],
            crate::CREDENTIAL_UNREADABLE_MESSAGE
        );
        assert_ne!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
        assert!(rows(view).is_empty(), "nothing was ever fetched");
    }
    assert!(
        runners["footer"].is_null(),
        "no successful fetch to be stale"
    );
}

/// Nothing sticks: the reason is the last read's, never a previous one's.
#[test]
fn a_credential_the_store_hands_over_clears_the_reason() {
    let mut state = GitHubState::new();
    state.apply_credential_unreadable(crate::CREDENTIAL_UNREADABLE_MESSAGE);
    let update = roster::apply_fetch(
        &[],
        &[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)],
        now(),
        github::presence::DEFAULT_GRACE_SECS,
    );
    state.apply_org_runners("acme", &update, now_unix());
    assert!(runners_view(&state, &[], now_unix())["message"].is_null());

    // …and the same for the branch that clears it by dropping back to the
    // zero-credential state.
    state.apply_credential_unreadable(crate::CREDENTIAL_UNREADABLE_MESSAGE);
    state.apply_unauthenticated();
    assert_eq!(
        runners_view(&state, &[], now_unix())["message"]["text"],
        UNAUTHENTICATED_MESSAGE
    );
}

/// Settings' "carried by N runners" reads this, so it must not answer
/// before anything was read, and a runner whose labels are unknown is left
/// out rather than counted as carrying none.
#[test]
fn runner_labels_are_unknown_until_read_and_skip_unknown_runners() {
    assert_eq!(
        GitHubState::new().runner_labels(),
        None,
        "no org has been read, so no label count can be claimed"
    );

    let labelled = |name: &str, labels: &[&str]| GhRunner {
        labels: Some(labels.iter().map(|&l| l.to_owned()).collect()),
        ..runner(name, RunnerOs::Linux, RunnerState::Idle)
    };
    let remembered = |name: &str, labels: Option<Vec<String>>| RunnerRosterEntry {
        architecture: None,
        labels,
        name: name.to_owned(),
        os: RunnerOs::Linux,
        last_seen: now() - TimeDelta::seconds(40),
    };
    let state = with_runners(
        &[
            labelled("ubu-large", &["self-hosted", "large"]),
            runner("ubu-unknown", RunnerOs::Linux, RunnerState::Idle),
        ],
        &[
            remembered(
                "ubu-small",
                Some(vec!["self-hosted".into(), "small".into()]),
            ),
            remembered("ubu-old", None),
        ],
    );

    let mut labels = state.runner_labels().expect("an org was read");
    labels.sort();
    assert_eq!(
        labels,
        vec![
            vec!["self-hosted".to_owned(), "large".to_owned()],
            vec!["self-hosted".to_owned(), "small".to_owned()],
        ],
        "registered and remembered labels both count; unknown labels count as nothing"
    );
}

// MARK: - Roster persistence bridge

#[test]
fn the_roster_round_trips_through_the_stored_records() {
    let entries = vec![
        RunnerRosterEntry {
            architecture: Some("ARM64".into()),
            // Remembered labels are what keep an absent runner in its
            // group across a restart; dropping them on either side of the
            // bridge would drop every one into `other` as not recorded.
            labels: Some(vec!["self-hosted".into(), "large".into()]),
            name: "mac-s1".to_owned(),
            os: RunnerOs::MacOs,
            last_seen: now(),
        },
        RunnerRosterEntry {
            architecture: None,
            labels: None,
            name: "ubu-1".to_owned(),
            os: RunnerOs::Linux,
            last_seen: now() - TimeDelta::seconds(60),
        },
        RunnerRosterEntry {
            architecture: None,
            labels: None,
            name: "win-1".to_owned(),
            os: RunnerOs::Other,
            last_seen: now(),
        },
    ];
    let records = roster_to_records(&entries, "acme");
    assert_eq!(
        records.iter().map(|r| r.os.as_str()).collect::<Vec<_>>(),
        vec!["macOS", "linux", "other"],
        "the stored spelling is the original raw value, not the display label"
    );
    assert!(
        records.iter().all(|r| r.org == "acme"),
        "every stored record names the org it was fetched from"
    );
    assert_eq!(roster_for_org(&records, "acme"), entries);
    assert!(
        roster_for_org(&records, "beta").is_empty(),
        "another org's read sees none of them"
    );
}

/// One unreadable entry must cost us that entry, not the whole roster.
#[test]
fn an_undatable_record_is_dropped_without_taking_the_roster_with_it() {
    let records = vec![
        RunnerRosterRecord {
            architecture: None,
            labels: None,
            name: "mac-s1".to_owned(),
            os: "macOS".to_owned(),
            last_seen: u64::MAX,
            org: "acme".to_owned(),
        },
        RunnerRosterRecord {
            architecture: None,
            labels: None,
            name: "ubu-1".to_owned(),
            os: "linux".to_owned(),
            last_seen: now_unix(),
            org: "acme".to_owned(),
        },
    ];
    let roster = roster_from_records(&records);
    assert_eq!(
        roster.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        vec!["ubu-1"]
    );
}

#[test]
fn an_unrecognised_stored_os_reads_as_other() {
    let roster = roster_from_records(&[RunnerRosterRecord {
        architecture: None,
        labels: None,
        name: "bsd-1".to_owned(),
        os: "freebsd".to_owned(),
        last_seen: now_unix(),
        org: "acme".to_owned(),
    }]);
    assert_eq!(roster[0].os, RunnerOs::Other);
}

/// The store half of the right-click "Forget": one name gone, every other
/// record untouched.
#[test]
fn forgetting_a_runner_record_drops_that_name_only() {
    let records = vec![
        RunnerRosterRecord {
            architecture: None,
            labels: None,
            name: "ubu-9ec2".to_owned(),
            os: "linux".to_owned(),
            last_seen: now_unix(),
            org: "acme".to_owned(),
        },
        RunnerRosterRecord {
            architecture: None,
            labels: None,
            name: "ubu-29ca".to_owned(),
            os: "linux".to_owned(),
            last_seen: now_unix(),
            org: "acme".to_owned(),
        },
    ];
    let kept = forget_runner_record(&records, "acme", "ubu-9ec2");
    assert_eq!(
        kept.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
        vec!["ubu-29ca"]
    );
}

/// A name two orgs share is only forgotten where the operator clicked:
/// the forget is computed over one org's slice, and
/// `Store::set_runner_roster_for_org` replaces only that slice.
#[test]
fn forgetting_a_runner_forgets_it_in_one_org_only() {
    let shared = |org: &str| RunnerRosterRecord {
        architecture: None,
        labels: None,
        name: "runner-x".to_owned(),
        os: "linux".to_owned(),
        last_seen: now_unix(),
        org: org.to_owned(),
    };
    let records = vec![shared("acme"), shared("beta")];
    let kept = forget_runner_record(&records, "acme", "runner-x");
    assert!(kept.is_empty(), "acme's slice loses the name");
    assert_eq!(
        roster_for_org(&records, "beta").len(),
        1,
        "beta's slice was never part of the computation"
    );
}

// MARK: - Fixture

/// The runner fixture carries what the label UI paints — a custom label, a
/// GitHub one, a remembered absence nobody recorded labels for, a listed
/// group label and labels a click could add — and splits nothing, because
/// its listed label is one no runner carries. The suite's group assertions
/// read the plain `OS · ARCH` groups.
#[test]
fn the_runner_fixture_covers_every_label_rendering() {
    let view = runners_view(
        &fixture_state(now()),
        &[FIXTURE_GROUP_LABEL.to_owned()],
        now_unix(),
    );
    let editor = &view["groupLabels"];
    assert_eq!(editor["rows"][0]["label"], FIXTURE_GROUP_LABEL);
    assert_eq!(
        editor["rows"][0]["carriers"],
        "no runner carries this label"
    );
    assert_eq!(editor["seen"], json!(["gpu", "xcode-16"]));
    let rows = rows(&view);
    assert!(rows
        .iter()
        .all(|row| !row["groupSplit"].as_bool().unwrap_or(true)));
    assert!(rows
        .iter()
        .any(|row| row["labelsText"] == viewmodel::dashboard::LABELS_NOT_RECORDED));
    let kinds: Vec<&str> = rows
        .iter()
        .filter_map(|row| row["labelChips"].as_array())
        .flatten()
        .filter_map(|chip| chip["kind"].as_str())
        .collect();
    assert!(kinds.contains(&"custom") && kinds.contains(&"standard"));
}

/// The dumped fixtures are what the Playwright suite renders, so the state
/// behind them has to actually contain the cases those tests claim to
/// cover — otherwise the suite passes against a payload with nothing in it.
#[test]
fn the_fixture_covers_every_rendering_the_panels_have() {
    let state = fixture_state(now());
    let repos = repos_view(&state, now());
    let rows = rows(&repos);
    assert_eq!(rows.len(), 6);

    let texts: Vec<Vec<&str>> = rows
        .iter()
        .map(|row| {
            row["cells"]
                .as_array()
                .expect("cells")
                .iter()
                .map(|c| c["text"].as_str().expect("text"))
                .collect()
        })
        .collect();
    let flat: Vec<&str> = texts.iter().flatten().copied().collect();
    assert!(flat.contains(&"—"), "an unknown count");
    assert!(flat.contains(&"0"), "a genuine zero beside it");
    assert!(flat.contains(&"·"), "a repo with nothing running");
    assert!(
        rows.iter().any(|r| r["blinking"] == true),
        "a repo parked at an approval gate"
    );
    assert!(
        rows.iter().any(|r| r["dotColor"] == color::hex(color::RED)),
        "a failing repo"
    );
    assert!(
        rows.iter()
            .any(|r| r["dotColor"] == color::hex(color::MUTED)),
        "an unreachable repo"
    );
    assert_eq!(repos["health"]["text"], "✓ 4/6 healthy");

    let runners = runners_view(
        &state,
        &[],
        u64::try_from(now().timestamp()).expect("post-epoch"),
    );
    let kinds: Vec<&str> = super::tests::rows(&runners)
        .iter()
        .map(|r| r["kind"].as_str().expect("kind"))
        .collect();
    assert!(kinds.contains(&"registered"));
    assert!(kinds.contains(&"absent"));
    assert_eq!(runners["trailing"], "3/4 · 1 missing");
    assert_eq!(
        runners["chips"],
        json!(["macOS 2/2", "Linux 1/2", "Windows 0/0"]),
        "the Windows slot is empty on purpose — the fixture has to prove a \
         tracked platform still gets its chip at zero"
    );
    // `ubu-spare` is the offline runner, so the dumped fixture exercises a
    // non-zero OFFLINE stat. A fixture that only ever showed 0 could not
    // tell the amber rule from the muted one.
    assert_eq!(
        runners["stats"][2],
        json!({ "label": "OFFLINE", "value": "1", "color": color::hex(color::AMBER) })
    );
}

// MARK: - GitHub availability (the conjunction chip)

fn service_status(actions: servicestatus::ComponentStatus) -> servicestatus::ServiceStatus {
    servicestatus::ServiceStatus {
        component: Some(actions),
        incident: None,
    }
}

/// A fleet in the 2026-08-06 shape: both macs up, every Linux runner dark.
fn linux_dark() -> GitHubState {
    with_runners(
        &[
            runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle),
            runner("ubu-1", RunnerOs::Linux, RunnerState::Offline),
        ],
        &[],
    )
}

/// Both panels carry the chip — a tile's Full view shows only one of
/// them, so one shared element would be orphaned from the other.
#[test]
fn both_panels_carry_the_availability_chip() {
    let state = linux_dark();
    for view in [
        repos_view(&state, now()),
        runners_view(&state, &[], now_unix()),
    ] {
        assert!(
            view["availability"]["label"].is_string(),
            "every payload carries a verdict"
        );
    }
}

/// The row that earns the feature: GitHub says Actions is fine, our Linux
/// runners are dark anyway. Red, and it names the platform.
#[test]
fn operational_github_with_a_dark_platform_is_red_and_blames_us() {
    let mut state = linux_dark();
    state.apply_service_status(service_status(servicestatus::ComponentStatus::Operational));
    let chip = &runners_view(&state, &[], now_unix())["availability"];
    assert_eq!(chip["label"], github::status::ITS_US_LABEL);
    assert_eq!(chip["color"], color::hex(color::RED));
    assert!(
        chip["detail"].as_str().expect("detail").contains("Linux"),
        "{chip}"
    );
}

/// The 2026-08-06 reading: same dark fleet, but GitHub is admitting to it.
/// Amber, not red — nobody needs to SSH anywhere.
#[test]
fn a_major_outage_is_red_and_says_so_even_with_a_dark_platform() {
    let mut state = linux_dark();
    state.apply_service_status(servicestatus::ServiceStatus {
        component: Some(servicestatus::ComponentStatus::MajorOutage),
        incident: Some(servicestatus::Incident {
            name: "Incident with Actions".to_owned(),
            impact: "critical".to_owned(),
        }),
    });
    let chip = &runners_view(&state, &[], now_unix())["availability"];
    assert_eq!(chip["label"], github::status::MAJOR_OUTAGE_LABEL);
    assert_eq!(chip["color"], color::hex(color::RED));
    // Red is shared with `Fleet Down`; the label is what says whose problem
    // it is, and the detail is what says the dark runners are expected.
    let detail = chip["detail"].as_str().expect("detail");
    assert!(detail.contains("expected"), "{detail}");
    assert!(detail.contains("Linux"), "{detail}");
    assert!(detail.contains("Incident with Actions"), "{detail}");
}

/// The 2026-08-07 screenshot, pinned at the panel. A laptop woke from a
/// night's sleep, the runner list was hours old, and the chip painted a red
/// "Fleet Down" while all twelve runners were online.
///
/// The freshness window is the Runners footer's own, so the two agree by
/// construction: one second inside it the chip still blames the fleet, one
/// second outside it stops.
#[test]
fn a_runner_list_older_than_its_stale_window_stops_blaming_the_fleet() {
    let mut state = linux_dark();
    state.apply_service_status(service_status(servicestatus::ComponentStatus::Operational));

    let fresh = &runners_view(&state, &[], now_unix() + RUNNERS_STALE_AFTER_SECS)["availability"];
    assert_eq!(
        fresh["label"],
        github::status::ITS_US_LABEL,
        "at the edge of the window the reading still counts"
    );
    assert_eq!(fresh["color"], color::hex(color::RED));

    let stale =
        &runners_view(&state, &[], now_unix() + RUNNERS_STALE_AFTER_SECS + 1)["availability"];
    assert_ne!(
        stale["label"],
        github::status::ITS_US_LABEL,
        "one second past it, the fleet half can no longer be vouched for"
    );
    assert_ne!(stale["color"], color::hex(color::RED));
    assert!(
        stale["detail"]
            .as_str()
            .expect("detail")
            .contains("says nothing about our own fleet"),
        "…and it must not claim the fleet is healthy either: {stale}"
    );
}

/// Amber is reserved for "GitHub is slow" — the two middle Statuspage
/// states — so it reads apart from a major outage at a glance.
#[test]
fn a_degraded_github_is_amber_and_named_as_degraded() {
    for actions in [
        servicestatus::ComponentStatus::DegradedPerformance,
        servicestatus::ComponentStatus::PartialOutage,
    ] {
        let mut state = linux_dark();
        state.apply_service_status(service_status(actions));
        let chip = &runners_view(&state, &[], now_unix())["availability"];
        assert_eq!(chip["label"], github::status::DEGRADED_LABEL, "{actions:?}");
        assert_eq!(chip["color"], color::hex(color::AMBER), "{actions:?}");
    }
}

/// Green is the dim one: this sits on two headers permanently, and the
/// resting state of an always-on cockpit should not shout.
#[test]
fn a_healthy_fleet_under_a_healthy_github_is_dim_green() {
    let mut state = with_runners(&[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)], &[]);
    state.apply_service_status(service_status(servicestatus::ComponentStatus::Operational));
    let chip = &runners_view(&state, &[], now_unix())["availability"];
    assert_eq!(chip["label"], github::status::ALL_GOOD_LABEL);
    assert_eq!(chip["color"], color::hex(color::GREEN_DIM));
}

/// Unreachable is not operational. Before the first read — and after a
/// failed one — the chip is muted and says so, never green.
#[test]
fn an_unread_status_page_is_muted_and_never_green() {
    let state = linux_dark();
    let chip = &runners_view(&state, &[], now_unix())["availability"];
    assert_eq!(chip["label"], github::status::UNKNOWN_LABEL);
    assert_eq!(chip["color"], color::hex(color::MUTED));
    assert_ne!(chip["color"], color::hex(color::GREEN_DIM));
}

/// A failed refresh keeps the last good reading rather than falling back to
/// unknown — GitHub's status does not change on the timescale of one
/// dropped request, and flipping "it's GitHub" back to a red "it's us" on a
/// single timeout is the misdirection this verdict exists to prevent.
#[test]
fn a_failed_refresh_keeps_the_last_good_verdict_and_notes_why() {
    let mut state = linux_dark();
    state.apply_service_status(service_status(servicestatus::ComponentStatus::MajorOutage));
    state.apply_service_status_error("couldn't reach GitHub's status page");
    let chip = &runners_view(&state, &[], now_unix())["availability"];
    assert_eq!(
        chip["label"],
        github::status::MAJOR_OUTAGE_LABEL,
        "the verdict survives"
    );
    assert!(
        chip["detail"]
            .as_str()
            .expect("detail")
            .contains("couldn't reach"),
        "…and explains why it is not newer: {chip}"
    );
}

/// The chip renders with no token at all. "GitHub is on fire" is most
/// useful precisely when the panel is otherwise blank, and the statuspage
/// needs no credential to say it.
#[test]
fn the_chip_renders_on_an_unauthenticated_panel() {
    let mut state = GitHubState::new();
    state.apply_unauthenticated();
    state.apply_service_status(service_status(servicestatus::ComponentStatus::MajorOutage));
    let view = runners_view(&state, &[], now_unix());
    assert_eq!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
    assert_eq!(
        view["availability"]["label"],
        github::status::MAJOR_OUTAGE_LABEL
    );
    assert_eq!(view["availability"]["color"], color::hex(color::RED));
}
