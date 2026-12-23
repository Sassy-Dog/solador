//! The poll cadence controls on a tile's settings page (#614, #615).
//!
//! A cadence belongs to the source, not to a tile, so the control is shared by
//! every tile of that source, and its Detail and Full view. A source can feed more than one
//! kind of tile: GitHub's single poll fills Repos and Runners alike, so its one
//! cadence is offered, identically, on both tiles' pages. It says so, and saves on the
//! click through `panel_interval_save` / `panel_interval_clear`, outside the
//! tile's Apply and the dashboard's undo history. The floor and its reason are
//! Rust's sentences; the webview paints them and decides nothing.
//!
//! A source carries a **list** of them, `cadences`, because one tile can be fed
//! by more than one poll: the AI Usage tile shows local rollups, API spend and
//! the plans' limit windows, which are separate reads with separate floors.
//! Folding them into one number would make one read's floor the other's.
//!
//! There is deliberately no control for the 1 Hz host poll or the 10s
//! agent-health poll. Neither has a [`PanelInterval`] to name it, because the
//! first is the sparklines' time axis and the second is liveness rather than a
//! panel.

use serde_json::{json, Value};
use store::settings::{interval_label, PanelInterval, Settings};

use crate::settings::OverviewTile;

/// The dashboard sources a cadence feeds. Exhaustive, so a new settable panel
/// cannot be added without stating which tiles' pages host its control.
///
/// A list, because one poll can fill several kinds of tile: `github_loop`'s one
/// pass is both the Repos tile and the GitHub Runners tile, one plan poll reads
/// both Claude's and Codex's, and the metered pass also reads both vendors' API
/// spend, which the AI Usage tile shows beside the Usage tile's own figures, so
/// each group shares one cadence: every tile shows a control for the same
/// value, worded for that tile (`reach`) where the tiles move different things.
pub fn source_ids(panel: PanelInterval) -> &'static [&'static str] {
    match panel {
        PanelInterval::Containers => &["containers"],
        PanelInterval::GitHub => &["ghWorkflows", "ghRunners"],
        PanelInterval::Services => &["services"],
        PanelInterval::ClaudeRollups => &["aiUsage"],
        PanelInterval::UsageProviders => &["usage", "aiUsage"],
        PanelInterval::AzureCost => &["azureCost"],
        PanelInterval::ActionsBilling => &["actionsBilling"],
        PanelInterval::Crons => &["sentryCrons"],
        PanelInterval::PlanUsage => &["aiUsage"],
    }
}

/// What a cadence that more than one tile hosts means on each of those tiles,
/// as `(source id, what it moves here, what else the same poll reads, and the
/// source that else belongs to)`. The tile's name comes from [`source_title`].
/// The label leads with the first and names the second as also polled, so an
/// operator in either tile reads the cadence by what it refreshes in front of
/// them (#859). Exhaustive on the panel, like [`source_ids`], so a new panel
/// cannot be added without stating whether it needs per-tile wording. A panel
/// with no entry for a source is worded by its `IntervalSpec` `label` alone: it
/// moves the same thing everywhere it is shown.
type Reach = (&'static str, &'static str, &'static str, &'static str);

fn reach(panel: PanelInterval) -> &'static [Reach] {
    match panel {
        PanelInterval::UsageProviders => &[
            (
                "usage",
                "Neon, Sentry and Vercel",
                "API spend and Copilot",
                "aiUsage",
            ),
            (
                "aiUsage",
                "API spend and Copilot",
                "Neon, Sentry and Vercel",
                "usage",
            ),
        ],
        PanelInterval::Containers
        | PanelInterval::GitHub
        | PanelInterval::Services
        | PanelInterval::ClaudeRollups
        | PanelInterval::AzureCost
        | PanelInterval::ActionsBilling
        | PanelInterval::Crons
        | PanelInterval::PlanUsage => &[],
    }
}

/// The cadence's label on one tile: what it moves there, then what else it
/// polls; the spec's general name when the panel has nothing to tell apart.
fn label_for(panel: PanelInterval, source_id: Option<&str>) -> String {
    let name = source_id
        .and_then(|id| reach(panel).iter().find(|(source, ..)| *source == id))
        .map_or_else(
            || panel.spec().label.to_owned(),
            |(_, moves, also, also_source)| {
                format!(
                    "{moves} \u{2014} also polls {also} for {}",
                    source_title(also_source)
                )
            },
        );
    name
}

/// Attaches each source's cadence sections to its payload (matched by `id`),
/// as `cadences` in [`PanelInterval::ALL`]'s order. A source no cadence feeds
/// gets no key at all. Used by both `dashboard_view` and the `--dump-dashboard`
/// fixture, so the two cannot differ.
pub fn attach(payloads: &mut [Value], settings: &Settings) {
    for panel in PanelInterval::ALL {
        let ids = source_ids(panel);
        let titles: Vec<&str> = ids.iter().map(|id| source_title(id)).collect();
        for id in ids {
            if let Some(payload) = payloads.iter_mut().find(|p| p["id"] == *id) {
                let section = section_for(settings, panel, Some(id), &titles);
                match payload["cadences"].as_array_mut() {
                    Some(list) => list.push(section),
                    None => payload["cadences"] = json!([section]),
                }
            }
        }
    }
}

fn source_title(id: &str) -> &'static str {
    crate::dashboard::SOURCES
        .iter()
        .find(|(source, _)| *source == id)
        .map_or("", |(_, title)| title)
}

/// "every Containers / VMs tile", "every GitHub Repos tile and every GitHub Runners
/// tile": the tiles one cadence moves, named, so a shared control says exactly
/// what it is shared by.
fn tiles_sentence(titles: &[&str]) -> String {
    match titles {
        [] => String::new(),
        [only] => format!("every {only} tile"),
        [head @ .., last] => format!(
            "every {} tile and every {last} tile",
            head.join(" tile, every ")
        ),
    }
}

/// Closes the help of a cadence that spends something (`IntervalSpec::metered`).
const SPEND_SENTENCE: &str = " A cadence on a metered source is a spend decision, so a value below the floor is refused rather than rounded up.";

/// Whether a cadence is a choice or the default, and its value, in one
/// sentence. The page's control and the Settings index both say it, so both
/// call this: the two cannot drift.
///
/// It distinguishes the two states a bare number cannot: an override that
/// happens to equal today's constant, and a panel nobody has ever configured.
/// They render identically in the input and behave differently forever after:
/// the second follows the constant if it moves, the first pins the panel to
/// today's number, so the wording says which one it is.
pub(crate) fn status(settings: &Settings, panel: PanelInterval) -> String {
    let spec = panel.spec();
    let secs = settings.panel_interval_secs(panel);
    if settings.panel_interval_is_configured(panel) {
        format!(
            "Set to {}. The default is {}.",
            interval_label(secs),
            interval_label(spec.default_secs)
        )
    } else {
        format!("Using the default, {}.", interval_label(secs))
    }
}

/// The host poll's sentence, said under the index: it has no [`PanelInterval`],
/// so no row.
const HOST_NOTE: &str = "Host metrics poll every second regardless \u{2014} that cadence is the charts\u{2019} time axis.";

/// The settings page of `source`, and what it is called.
fn page_of(tiles: &[OverviewTile], fed: &[&str], source: &str) -> Option<(String, String)> {
    let mut own = tiles.iter().filter(|t| t.source == source);
    let hidden = own.clone().next();
    if let Some(tile) = own.find(|t| !t.hidden).or(hidden) {
        return Some((format!("tile:{}", tile.id), tile.title.clone()));
    }
    fed.contains(&source).then(|| {
        (
            format!("tile-type:{source}"),
            source_title(source).to_owned(),
        )
    })
}

/// Settings -> Refresh rates' read-only index of every poll cadence (#858): one
/// row per [`PanelInterval::ALL`], in that order, each with its name, its
/// [`status`], and per source in [`source_ids`] a link to a settings page that
/// has the field: the first tile of that source on the dashboard, else the first
/// hidden one, else the type's own page if `fed` says something feeds it. A
/// cadence with no page says why. A cadence is still edited only there.
pub fn index(settings: &Settings, tiles: &[OverviewTile], fed: &[&str]) -> Value {
    let rows: Vec<Value> = PanelInterval::ALL
        .into_iter()
        .map(|panel| {
            let spec = panel.spec();
            let name = spec.label;
            let links: Vec<Value> = source_ids(panel)
                .iter()
                .filter_map(|source| page_of(tiles, fed, source))
                .map(|(page, title)| {
                    json!({
                        "page": page,
                        "focus": format!("cadence:{}", spec.key),
                        "label": format!("Configure {title}"),
                        "ariaLabel": format!("Configure {title}: {name}"),
                    })
                })
                .collect();
            let note = links.is_empty().then(|| {
                let titles: Vec<&str> = source_ids(panel)
                    .iter()
                    .map(|id| source_title(id))
                    .collect();
                format!("No source for {} is set up yet.", titles.join(" or "))
            });
            json!({
                "id": spec.key,
                "name": name,
                "status": status(settings, panel),
                "links": links,
                "note": note,
            })
        })
        .collect();
    json!({
        "heading": "Poll cadences",
        "help": "Each cadence is changed on the settings page of a tile it feeds. This list only shows them; a link opens that page at its cadence.",
        "rows": rows,
        "hostNote": HOST_NOTE,
    })
}

/// One panel's cadence control. `titles` are the tiles of every source the
/// cadence feeds, which the shared note names, and `source_id` is the tile it is
/// worded for (`None`: the spec's general name).
///
/// `status` is [`status`], shared with the Settings index.
pub(crate) fn section_for(
    settings: &Settings,
    panel: PanelInterval,
    source_id: Option<&str>,
    titles: &[&str],
) -> Value {
    let spec = panel.spec();
    let secs = settings.panel_interval_secs(panel);
    let configured = settings.panel_interval_is_configured(panel);
    json!({
        "id": spec.key,
        "heading": "Poll cadence",
        // Said only where one cadence moves more than the type its page is for.
        "shared": (titles.len() > 1).then(|| format!("Applies to {}.", tiles_sentence(titles))),
        "label": label_for(panel, source_id),
        // The saved cadence in `interval_label`'s own words: what the text input
        // holds, and what the typed text is compared with (#860).
        "valueText": interval_label(secs),
        "configured": configured,
        "status": status(settings, panel),
        "help": format!(
            "No faster than {} \u{2014} {}.{}",
            interval_label(spec.floor_secs),
            spec.floor_reason,
            if spec.metered { SPEND_SENTENCE } else { "" },
        ),
        "resetLabel": "Use default",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`section_for`] with the spec's general name, no tile.
    fn section(settings: &Settings, panel: PanelInterval, titles: &[&str]) -> Value {
        section_for(settings, panel, None, titles)
    }

    fn payloads() -> Vec<Value> {
        crate::dashboard::SOURCES
            .iter()
            .map(|(id, _)| json!({ "id": id }))
            .collect()
    }

    /// Every settable cadence lands on exactly one source, and no other source
    /// (the host poll above all) is offered one.
    #[test]
    fn every_settable_cadence_is_attached_to_its_source_and_nothing_else_is() {
        let mut all = payloads();
        attach(&mut all, &Settings::default());
        let mut got: Vec<(&str, &str)> = all
            .iter()
            .flat_map(|p| {
                let source = p["id"].as_str().unwrap();
                p["cadences"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(move |c| (source, c["id"].as_str().unwrap()))
            })
            .collect();
        let mut wanted: Vec<(&str, &str)> = PanelInterval::ALL
            .into_iter()
            .flat_map(|panel| {
                source_ids(panel)
                    .iter()
                    .map(move |source| (*source, panel.spec().key))
            })
            .collect();
        wanted.sort_unstable();
        got.sort_unstable();
        assert_eq!(got, wanted);
        assert!(
            all.iter()
                .filter(|p| p["cadences"].is_null())
                .any(|p| p["id"] == "hosts"),
            "the host poll must not be settable"
        );
    }

    /// Each tile's page carries the polls that feed it, in
    /// [`PanelInterval::ALL`]'s order. None overwrites another, which is what a
    /// single `cadence` key did.
    #[test]
    fn the_ai_and_usage_tiles_carry_only_the_polls_that_feed_them() {
        let mut all = payloads();
        attach(&mut all, &Settings::default());
        let ids = |source: &str| -> Vec<String> {
            all.iter().find(|p| p["id"] == source).unwrap()["cadences"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["id"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(
            ids("aiUsage"),
            ["claude_rollups", "usage_providers", "plan_usage"]
        );
        assert_eq!(ids("usage"), ["usage_providers"]);
    }

    /// One poll reads both plans, so the AI Usage tile carries one plan key and
    /// names itself as the tile it moves. The metered pass is shared with the
    /// Usage tile, and says so.
    #[test]
    fn the_plan_cadence_is_one_key_on_the_ai_usage_tile() {
        let mut settings = Settings::default();
        settings.set_panel_interval_secs(PanelInterval::PlanUsage, 600);
        let mut all = payloads();
        attach(&mut all, &settings);
        let section = |source: &str, key: &str| {
            all.iter().find(|p| p["id"] == source).unwrap()["cadences"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["id"] == key)
                .unwrap()
                .clone()
        };
        let plan = section("aiUsage", "plan_usage");
        assert_eq!(plan["valueText"], "10 minutes");
        assert!(plan["shared"].is_null(), "it moves this type alone");
        // The metered pass moves the Usage tile and the AI Usage tile alike.
        let metered = section("aiUsage", "usage_providers");
        // The same cadence (key, value, floor, shared note), worded per tile.
        let mut on_usage = section("usage", "usage_providers");
        assert_ne!(metered["label"], on_usage["label"]);
        on_usage["label"] = metered["label"].clone();
        assert_eq!(metered, on_usage);
        assert!(metered["shared"]
            .as_str()
            .unwrap()
            .contains("every Usage tile and every AI Usage tile"));
    }

    /// One GitHub poll fills Repos and Runners, so both tiles carry the very
    /// same cadence (one key, one value) and each names both tiles it moves.
    #[test]
    fn the_github_cadence_is_one_key_on_both_of_its_tiles() {
        let mut settings = Settings::default();
        settings.set_panel_interval_secs(PanelInterval::GitHub, 300);
        let mut all = payloads();
        attach(&mut all, &settings);
        let sections: Vec<&Value> = ["ghWorkflows", "ghRunners"]
            .iter()
            .map(|id| {
                let tile = all.iter().find(|p| p["id"] == *id).unwrap();
                let list = tile["cadences"].as_array().unwrap();
                assert_eq!(list.len(), 1, "{id} carries exactly the GitHub cadence");
                &list[0]
            })
            .collect();
        assert_eq!(sections[0], sections[1]);
        assert_eq!(sections[0]["id"], json!("github"));
        assert_eq!(sections[0]["valueText"], json!("5 minutes"));
        assert_eq!(
            sections[0]["shared"],
            json!("Applies to every GitHub Repos tile and every GitHub Runners tile.")
        );
    }

    /// The Services tile has a cadence of its own, independent of GitHub's.
    #[test]
    fn the_services_tile_carries_only_the_services_cadence() {
        let mut all = payloads();
        attach(&mut all, &Settings::default());
        let tile = all.iter().find(|p| p["id"] == "services").unwrap();
        let list = tile["cadences"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["id"], json!("services"));
    }

    /// An unconfigured store shows today's constant and says it is the default,
    /// with the floor and its reason before anybody trips over it.
    #[test]
    fn an_unconfigured_cadence_shows_the_default_the_floor_and_the_reason() {
        for panel in PanelInterval::ALL {
            let spec = panel.spec();
            let s = section(&Settings::default(), panel, &["Tile"]);
            assert_eq!(
                s["valueText"],
                json!(interval_label(spec.default_secs)),
                "{panel:?}"
            );
            assert_eq!(s["configured"], json!(false), "{panel:?}");
            assert_eq!(
                s["status"],
                json!(format!(
                    "Using the default, {}.",
                    interval_label(spec.default_secs)
                ))
            );
            let help = s["help"].as_str().unwrap();
            assert!(help.contains(&interval_label(spec.floor_secs)), "{help}");
            assert!(help.contains(spec.floor_reason), "{help}");
        }
    }

    /// #859: the metered cadence is worded per tile. AI Usage's leads with API
    /// spend and Copilot, Usage's with Neon, Sentry and Vercel, and each names
    /// the other's reads as also polled. Every other cadence keeps the spec's name.
    #[test]
    fn a_shared_cadence_is_worded_by_what_it_moves_on_each_tile() {
        let mut all = payloads();
        attach(&mut all, &Settings::default());
        let label = |source: &str, key: &str| -> String {
            all.iter().find(|p| p["id"] == source).unwrap()["cadences"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["id"] == key)
                .unwrap()["label"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let ai = label("aiUsage", "usage_providers");
        assert!(ai.starts_with("API spend and Copilot"), "{ai}");
        assert!(
            ai.contains("also polls Neon, Sentry and Vercel for Usage"),
            "{ai}"
        );
        let usage = label("usage", "usage_providers");
        assert!(usage.starts_with("Neon, Sentry and Vercel"), "{usage}");
        assert!(
            usage.contains("also polls API spend and Copilot for AI Usage"),
            "{usage}"
        );
        assert_ne!(ai, usage);
        // Cadences with nothing to tell apart keep the spec's general name.
        assert_eq!(
            label("aiUsage", "plan_usage"),
            "Claude and Codex plan limits"
        );
        assert_eq!(label("ghRunners", "github"), label("ghWorkflows", "github"));
        // Every source a cadence is worded for is a source it is attached to.
        for panel in PanelInterval::ALL {
            for (source, _, _, also_source) in reach(panel) {
                assert!(source_ids(panel).contains(source), "{panel:?}: {source}");
                assert!(source_ids(panel).contains(also_source), "{panel:?}");
            }
            // And the other direction: worded for none of a cadence's tiles or
            // for every one, so a tile added to a shared cadence must say what
            // it moves rather than fall back to the general name.
            let worded = reach(panel).len();
            assert!(
                worded == 0 || worded == source_ids(panel).len(),
                "{panel:?}: {worded} of {} tiles worded",
                source_ids(panel).len()
            );
            for source in source_ids(panel) {
                let has = reach(panel).iter().any(|(s, ..)| s == source);
                assert_eq!(has, worded > 0, "{panel:?}: {source}");
            }
        }
    }

    /// #859: the spend sentence closes the help of exactly the metered cadences.
    #[test]
    fn the_spend_sentence_closes_the_help_of_exactly_the_metered_cadences() {
        let unmetered = [
            PanelInterval::Containers,
            PanelInterval::Services,
            PanelInterval::ClaudeRollups,
        ];
        for panel in PanelInterval::ALL {
            let help = section(&Settings::default(), panel, &["T"])["help"]
                .as_str()
                .unwrap()
                .to_owned();
            assert_eq!(
                panel.spec().metered,
                !unmetered.contains(&panel),
                "{panel:?}"
            );
            assert_eq!(
                help.contains("spend decision"),
                panel.spec().metered,
                "{panel:?}: {help}"
            );
        }
    }

    /// An explicit choice that equals the default is still a choice.
    #[test]
    fn choosing_the_default_value_is_not_the_same_as_never_choosing() {
        let mut settings = Settings::default();
        let spec = PanelInterval::Containers.spec();
        settings.set_panel_interval_secs(PanelInterval::Containers, spec.default_secs);
        let s = section(&settings, PanelInterval::Containers, &["Containers / VMs"]);
        assert_eq!(s["configured"], json!(true));
        assert_ne!(
            s["status"],
            json!(format!(
                "Using the default, {}.",
                interval_label(spec.default_secs)
            ))
        );
    }

    #[test]
    fn a_configured_cadence_says_it_is_a_choice_and_names_the_default() {
        let mut settings = Settings::default();
        settings.set_panel_interval_secs(PanelInterval::AzureCost, 6 * 3600);
        let s = section(&settings, PanelInterval::AzureCost, &["Azure Cost"]);
        assert_eq!(s["id"], json!("azure_cost"));
        assert_eq!(s["valueText"], json!("6 hours"));
        assert_eq!(
            s["status"],
            json!("Set to 6 hours. The default is 4 hours.")
        );
    }

    /// Actions billing hosts its cadence on its own tile's page, at the
    /// hour and the five-minute floor the store declares.
    #[test]
    fn actions_billing_hosts_its_cadence_at_an_hour_with_a_five_minute_floor() {
        assert_eq!(
            source_ids(PanelInterval::ActionsBilling),
            ["actionsBilling"]
        );
        let mut settings = Settings::default();
        let s = section(
            &settings,
            PanelInterval::ActionsBilling,
            &["Actions billing"],
        );
        assert_eq!(s["id"], json!("actions_billing"));
        assert_eq!(s["valueText"], json!("1 hour"));
        settings
            .panel_intervals
            .insert("actions_billing".to_owned(), 30);
        let s = section(
            &settings,
            PanelInterval::ActionsBilling,
            &["Actions billing"],
        );
        assert_eq!(
            s["valueText"],
            json!("5 minutes"),
            "a hand-edited value reads as the floor"
        );
    }

    /// A cadence hand-edited below the floor is shown floored: the loop polls
    /// at the floor, and a control showing the file's value would describe a
    /// cadence nothing runs on.
    #[test]
    fn a_hand_edited_below_floor_cadence_renders_as_the_floor() {
        let mut settings = Settings::default();
        settings.panel_intervals.insert("azure_cost".to_owned(), 30);
        let s = section(&settings, PanelInterval::AzureCost, &["Azure Cost"]);
        assert_eq!(s["valueText"], json!("1 hour"));
        assert_eq!(s["configured"], json!(true));
    }

    fn tile(id: &str, title: &str, source: &str, hidden: bool) -> OverviewTile {
        OverviewTile {
            id: id.to_owned(),
            title: title.to_owned(),
            source: source.to_owned(),
            hidden,
        }
    }

    fn row<'a>(index: &'a Value, key: &str) -> &'a Value {
        index["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == key)
            .unwrap()
    }

    fn link_pages(row: &Value) -> Vec<String> {
        row["links"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["page"].as_str().unwrap().to_owned())
            .collect()
    }

    /// #858: nine rows in `PanelInterval::ALL` order, Actions billing among
    /// them; a row links to the first tile on the dashboard of each owning
    /// source, then to a hidden one, then to the type's own page when something
    /// feeds it; with none of those it says so. The host-metrics line is still said.
    #[test]
    fn the_index_has_every_cadence_and_links_a_page_of_each_source() {
        let tiles = [
            tile("gh-hidden", "Hidden Repos", "ghWorkflows", true),
            tile("gh-a", "Repos A", "ghWorkflows", false),
            tile("gh-b", "Repos B", "ghWorkflows", false),
            tile("ai", "AI Usage", "aiUsage", false),
            tile("usage-hidden", "Usage", "usage", true),
            tile("billing", "Actions billing", "actionsBilling", false),
            tile("services-hidden", "Services", "services", true),
        ];
        let listed = index(&Settings::default(), &tiles, &["hosts", "containers"]);
        let keys: Vec<&str> = listed["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        let wanted: Vec<&str> = PanelInterval::ALL.iter().map(|p| p.spec().key).collect();
        assert_eq!(keys.len(), 9);
        assert_eq!(keys, wanted);
        assert!(keys.contains(&"actions_billing"));
        // GitHub: Repos has two visible tiles (the first visible one wins, the
        // hidden one before it is skipped); Runners has none.
        let github = row(&listed, "github");
        assert_eq!(link_pages(github), ["tile:gh-a"]);
        assert!(github["note"].is_null());
        assert_eq!(github["links"][0]["focus"], "cadence:github");
        assert_eq!(github["links"][0]["label"], "Configure Repos A");
        // A hidden tile has a page too, so Usage links beside AI Usage.
        assert_eq!(
            link_pages(row(&listed, "usage_providers")),
            ["tile:usage-hidden", "tile:ai"]
        );
        assert_eq!(
            link_pages(row(&listed, "services")),
            ["tile:services-hidden"]
        );
        assert_eq!(
            link_pages(row(&listed, "actions_billing")),
            ["tile:billing"]
        );
        // No Containers tile, but something feeds one: its type's page.
        let containers = row(&listed, "containers");
        assert_eq!(link_pages(containers), ["tile-type:containers"]);
        assert_eq!(
            containers["links"][0]["label"],
            "Configure Containers / VMs"
        );
        // Neither: no link, and Rust's sentence says so.
        let azure = row(&listed, "azure_cost");
        assert!(azure["links"].as_array().unwrap().is_empty());
        assert_eq!(azure["note"], "No source for Azure Cost is set up yet.");
        assert!(listed["hostNote"]
            .as_str()
            .unwrap()
            .starts_with("Host metrics poll every second"));
    }

    /// #858: the index's wording is the page control's, for the same
    /// panel and settings, set or default.
    #[test]
    fn the_index_value_wording_is_the_page_controls() {
        let mut settings = Settings::default();
        settings.set_panel_interval_secs(PanelInterval::AzureCost, 6 * 3600);
        let listed = index(&settings, &[], &[]);
        for panel in PanelInterval::ALL {
            assert_eq!(
                row(&listed, panel.spec().key)["status"],
                section(&settings, panel, &["T"])["status"],
                "{panel:?}"
            );
        }
        assert_eq!(
            row(&listed, "azure_cost")["status"],
            "Set to 6 hours. The default is 4 hours."
        );
    }
}
