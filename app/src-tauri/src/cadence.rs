//! The refresh rates (#614, #615, #858): the one page that edits all nine, and
//! the line on a tile's page that says what its rate is and opens that page.
//!
//! A rate belongs to a source, not to a tile. A source can feed more than one
//! kind of tile (GitHub's single poll fills Repos and Runners alike) and a tile
//! can be fed by more than one poll (AI Usage shows local rollups, API spend and
//! the plans' limit windows, separate reads with separate floors), so App >
//! Refresh rates is the only place one is changed. It saves when the field is
//! left, through `panel_interval_save` / `panel_interval_clear`, outside the
//! dashboard's undo history. The floor and its reason are Rust's sentences; the
//! webview paints them and decides nothing.
//!
//! There is deliberately no control for the 1 Hz host poll or the 10s
//! agent-health poll. Neither has a [`PanelInterval`] to name it, because the
//! first is the sparklines' time axis and the second is liveness rather than a
//! panel.

use serde_json::{json, Value};
use store::settings::{interval_label, PanelInterval, Settings};

use crate::settings::OverviewTile;

/// The dashboard sources a cadence feeds. Exhaustive, so a new settable panel
/// cannot be added without stating which tiles it feeds.
///
/// A list, because one poll can fill several kinds of tile: `github_loop`'s one
/// pass is both the Repos tile and the GitHub Runners tile, one plan poll reads
/// both Claude's and Codex's, and the metered pass also reads both vendors' API
/// spend, which the AI Usage tile shows beside the Usage tile's own figures, so
/// each group shares one cadence: every tile's page links to the same rate,
/// worded for that tile (`reach`) where the tiles move different things.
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

/// What a cadence that feeds more than one kind of tile means on each of those tiles,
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
fn label_for(panel: PanelInterval, source_id: &str) -> String {
    reach(panel)
        .iter()
        .find(|(source, ..)| *source == source_id)
        .map_or_else(
            || panel.spec().label.to_owned(),
            |(_, moves, also, also_source)| {
                format!(
                    "{moves} \u{2014} also polls {also} for {}",
                    source_title(also_source)
                )
            },
        )
}

/// Attaches to each source's payload (matched by `id`) a link to every rate that
/// feeds it, as `refreshRates` in [`PanelInterval::ALL`]'s order. A source no
/// rate feeds gets no key at all. Used by both `dashboard_view` and the
/// `--dump-dashboard` fixture, so the two cannot differ.
pub fn attach(payloads: &mut [Value], settings: &Settings) {
    for panel in PanelInterval::ALL {
        for id in source_ids(panel) {
            let Some(payload) = payloads.iter_mut().find(|p| p["id"] == *id) else {
                continue;
            };
            let label = label_for(panel, id);
            let link = json!({
                "id": panel.spec().key,
                "status": status(settings, panel),
                "changeLabel": "Change",
                "changeAria": format!("Change the refresh rate: {label}"),
                "label": label,
            });
            match payload["refreshRates"].as_array_mut() {
                Some(list) => list.push(link),
                None => payload["refreshRates"] = json!([link]),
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
/// tile": the tiles one rate moves, named, so a shared one says exactly what
/// it is shared by.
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
const SPEND_SENTENCE: &str = " A refresh rate on a metered source is a spend decision, so a value below the minimum is refused rather than rounded up.";

/// Whether a cadence is a choice or the default, and its value, in one
/// sentence. Refresh rates and a tile's page both say it, so both call this:
/// the two cannot drift.
///
/// It distinguishes the two states a bare number cannot: an override that
/// happens to equal today's constant, and a panel nobody has ever configured.
/// They render identically in the input and behave differently forever after:
/// the second follows the constant if it moves, the first pins the panel to
/// today's number, so the wording says which one it is.
fn status(settings: &Settings, panel: PanelInterval) -> String {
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

/// The host poll's sentence, said under the rates: it has no [`PanelInterval`],
/// so no row.
const HOST_NOTE: &str =
    "Host metrics poll every second regardless \u{2014} that rate is the charts\u{2019} time axis.";

/// App > Refresh rates: every rate, in [`PanelInterval::ALL`]'s order, with
/// what its field holds, its [`status`], and its floor with the reason for it.
///
/// A rate can be set before anything uses it. Its `note` then says so, which
/// takes a tile of a source it feeds, or `fed` naming one, to clear. `fed` is
/// `None` until the credentials have been read, and that is not "none set up".
pub fn rates(settings: &Settings, tiles: &[OverviewTile], fed: Option<&[&str]>) -> Value {
    let rows: Vec<Value> = PanelInterval::ALL
        .into_iter()
        .map(|panel| {
            let spec = panel.spec();
            let sources = source_ids(panel);
            let titles: Vec<&str> = sources.iter().map(|id| source_title(id)).collect();
            let unused = fed.is_some_and(|fed| !sources.iter().any(|id| fed.contains(id)))
                && !tiles.iter().any(|t| sources.contains(&t.source.as_str()));
            json!({
                "id": spec.key,
                "name": spec.label,
                // Said only where one rate moves more than one type of tile.
                "shared": (titles.len() > 1).then(|| format!("Applies to {}.", tiles_sentence(&titles))),
                // The saved rate in `interval_label`'s own words: what the text
                // input holds, and what the typed text is compared with (#860).
                "valueText": interval_label(settings.panel_interval_secs(panel)),
                "configured": settings.panel_interval_is_configured(panel),
                "status": status(settings, panel),
                "help": format!(
                    "No faster than {} \u{2014} {}.{}",
                    interval_label(spec.floor_secs),
                    spec.floor_reason,
                    if spec.metered { SPEND_SENTENCE } else { "" },
                ),
                "resetLabel": "Use default",
                "note": unused.then(|| {
                    format!("Nothing uses this yet: no source for {} is set up.", titles.join(" or "))
                }),
            })
        })
        .collect();
    json!({
        "heading": "Refresh rates",
        "help": "How often Solador reads each source. A change saves when you leave the field.",
        "rows": rows,
        "hostNote": HOST_NOTE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_rates(settings: &Settings) -> Value {
        rates(settings, &[], None)
    }

    fn row<'a>(rates: &'a Value, key: &str) -> &'a Value {
        rates["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == key)
            .unwrap()
    }

    fn rate(settings: &Settings, panel: PanelInterval) -> Value {
        row(&all_rates(settings), panel.spec().key).clone()
    }

    fn payloads() -> Vec<Value> {
        crate::dashboard::SOURCES
            .iter()
            .map(|(id, _)| json!({ "id": id }))
            .collect()
    }

    fn links<'a>(payloads: &'a [Value], source: &str) -> &'a [Value] {
        payloads.iter().find(|p| p["id"] == source).unwrap()["refreshRates"]
            .as_array()
            .map_or(&[], Vec::as_slice)
    }

    fn tile(source: &str, hidden: bool) -> OverviewTile {
        OverviewTile {
            id: format!("{source}-tile"),
            title: "Mine".to_owned(),
            source: source.to_owned(),
            hidden,
        }
    }

    #[test]
    fn rates_lists_all_nine_with_their_minimum() {
        let listed = all_rates(&Settings::default());
        let keys: Vec<&str> = listed["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        let wanted: Vec<&str> = PanelInterval::ALL.iter().map(|p| p.spec().key).collect();
        assert_eq!(keys.len(), 9);
        assert_eq!(keys, wanted);
        for panel in PanelInterval::ALL {
            let spec = panel.spec();
            let help = row(&listed, spec.key)["help"].as_str().unwrap();
            assert!(help.contains(&interval_label(spec.floor_secs)), "{help}");
            assert!(help.contains(spec.floor_reason), "{help}");
        }
        assert!(listed["hostNote"]
            .as_str()
            .unwrap()
            .starts_with("Host metrics poll every second"));
    }

    /// The spend sentence belongs to a metered source's rate alone.
    #[test]
    fn the_spend_sentence_closes_the_help_of_exactly_the_metered_rates() {
        let unmetered = [
            PanelInterval::Containers,
            PanelInterval::Services,
            PanelInterval::ClaudeRollups,
        ];
        for panel in PanelInterval::ALL {
            let rate = rate(&Settings::default(), panel);
            let help = rate["help"].as_str().unwrap();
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

    #[test]
    fn a_rate_two_tile_types_share_names_both() {
        let settings = Settings::default();
        assert_eq!(
            rate(&settings, PanelInterval::GitHub)["shared"],
            "Applies to every GitHub Repos tile and every GitHub Runners tile."
        );
        assert_eq!(
            rate(&settings, PanelInterval::UsageProviders)["shared"],
            "Applies to every Usage tile and every AI Usage tile."
        );
        assert!(rate(&settings, PanelInterval::Services)["shared"].is_null());
    }

    /// Sources not read yet are not sources that are missing.
    #[test]
    fn a_rate_nothing_uses_says_so() {
        let settings = Settings::default();
        let notes = |tiles: &[OverviewTile], fed: Option<&[&str]>| -> Vec<String> {
            rates(&settings, tiles, fed)["rows"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| !r["note"].is_null())
                .map(|r| r["id"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(notes(&[], Some(&[])).len(), 9);
        assert!(notes(&[], None).is_empty());
        assert!(!notes(&[tile("azureCost", true)], Some(&[])).contains(&"azure_cost".to_owned()));
        // One of the two GitHub tiles is enough.
        assert!(!notes(&[], Some(&["ghRunners"])).contains(&"github".to_owned()));
        let listed = rates(&settings, &[], Some(&[]));
        assert_eq!(
            row(&listed, "github")["note"],
            "Nothing uses this yet: no source for GitHub Repos or GitHub Runners is set up."
        );
    }

    /// An explicit choice that equals the default is still a choice.
    #[test]
    fn choosing_the_default_value_is_not_the_same_as_never_choosing() {
        let mut settings = Settings::default();
        let spec = PanelInterval::Containers.spec();
        let using = format!("Using the default, {}.", interval_label(spec.default_secs));
        assert_eq!(
            rate(&settings, PanelInterval::Containers)["status"],
            json!(using)
        );
        settings.set_panel_interval_secs(PanelInterval::Containers, spec.default_secs);
        let chosen = rate(&settings, PanelInterval::Containers);
        assert_eq!(chosen["configured"], json!(true));
        assert_ne!(chosen["status"], json!(using));
    }

    #[test]
    fn a_configured_rate_says_it_is_a_choice_and_names_the_default() {
        let mut settings = Settings::default();
        settings.set_panel_interval_secs(PanelInterval::AzureCost, 6 * 3600);
        let azure = rate(&settings, PanelInterval::AzureCost);
        assert_eq!(azure["valueText"], "6 hours");
        assert_eq!(azure["status"], "Set to 6 hours. The default is 4 hours.");
    }

    /// A rate hand-edited below the floor is shown floored: the loop polls at
    /// the floor, and a field showing the file's value would describe a rate
    /// nothing runs on.
    #[test]
    fn a_hand_edited_rate_below_the_floor_reads_as_the_floor() {
        let mut settings = Settings::default();
        assert_eq!(
            rate(&settings, PanelInterval::ActionsBilling)["valueText"],
            "1 hour"
        );
        for (key, panel, floor) in [
            ("azure_cost", PanelInterval::AzureCost, "1 hour"),
            (
                "actions_billing",
                PanelInterval::ActionsBilling,
                "5 minutes",
            ),
        ] {
            settings.panel_intervals.insert(key.to_owned(), 30);
            let rate = rate(&settings, panel);
            assert_eq!(rate["valueText"], floor);
            assert_eq!(rate["configured"], json!(true));
        }
    }

    #[test]
    fn every_source_links_to_the_rates_that_feed_it_and_nothing_else_does() {
        // Written out, not read from `source_ids`: that is what is under test.
        // The host poll must not be settable, so Machines has none.
        let table: [(&str, &[&str]); 11] = [
            ("hosts", &[]),
            ("ghWorkflows", &["github"]),
            ("ghRunners", &["github"]),
            ("services", &["services"]),
            ("sentryCrons", &["crons"]),
            ("containers", &["containers"]),
            (
                "aiUsage",
                &["claude_rollups", "usage_providers", "plan_usage"],
            ),
            ("usage", &["usage_providers"]),
            ("azureCost", &["azure_cost"]),
            ("actionsBilling", &["actions_billing"]),
            ("openclawAgents", &[]),
        ];
        let mut all = payloads();
        attach(&mut all, &Settings::default());
        for (source, _) in crate::dashboard::SOURCES {
            let (_, wanted) = table
                .iter()
                .find(|(listed, _)| *listed == source)
                .unwrap_or_else(|| panic!("{source} is missing from the table"));
            let ids: Vec<&str> = links(&all, source)
                .iter()
                .map(|c| c["id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, *wanted, "{source}");
        }
    }

    /// #859: a rate is worded for none of the sources it feeds or for every one,
    /// so a tile added to a shared rate must say what it moves there.
    #[test]
    fn a_shared_rate_is_worded_for_every_source_it_feeds_or_for_none() {
        for panel in PanelInterval::ALL {
            let mut worded: Vec<_> = reach(panel).iter().map(|(source, ..)| *source).collect();
            for (_, _, _, also) in reach(panel) {
                assert!(source_ids(panel).contains(also), "{panel:?}: {also}");
            }
            let mut fed = source_ids(panel).to_vec();
            worded.sort_unstable();
            fed.sort_unstable();
            assert!(worded.is_empty() || worded == fed, "{panel:?}: {worded:?}");
        }
    }

    /// A tile's page says what its rate is and where to change it. The value,
    /// its floor and its default are on Refresh rates alone.
    #[test]
    fn a_tile_page_only_links_to_its_rates() {
        let mut settings = Settings::default();
        settings.set_panel_interval_secs(PanelInterval::PlanUsage, 600);
        let mut all = payloads();
        attach(&mut all, &settings);
        assert_eq!(links(&all, "aiUsage").len(), 3);
        assert_eq!(links(&all, "usage").len(), 1);
        for link in links(&all, "aiUsage") {
            assert_eq!(link["changeLabel"], "Change");
            assert_eq!(
                link["changeAria"],
                json!(format!(
                    "Change the refresh rate: {}",
                    link["label"].as_str().unwrap()
                ))
            );
            assert!(link["valueText"].is_null() && link["resetLabel"].is_null());
        }
        let plan = links(&all, "aiUsage")
            .iter()
            .find(|l| l["id"] == "plan_usage")
            .unwrap();
        assert_eq!(
            plan["status"],
            rate(&settings, PanelInterval::PlanUsage)["status"]
        );
        // One poll, worded by what it refreshes on the tile being read (#859).
        let metered = |source| {
            links(&all, source)
                .iter()
                .find(|l| l["id"] == "usage_providers")
                .unwrap()["label"]
                .clone()
        };
        assert_eq!(
            metered("aiUsage"),
            "API spend and Copilot \u{2014} also polls Neon, Sentry and Vercel for Usage"
        );
        assert_eq!(
            metered("usage"),
            "Neon, Sentry and Vercel \u{2014} also polls API spend and Copilot for AI Usage"
        );
    }
}
