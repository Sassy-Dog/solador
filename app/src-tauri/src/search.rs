//! The settings window's search index: every page and every setting by name,
//! and the focus key that lands on it.
//!
//! Built from the payloads the pages are painted from, so a setting that is
//! added, renamed or dropped there is in here without another edit. What is
//! written out below is only what no payload lists: which controls a machine, an
//! account or a status page has, and the other words people use.
//!
//! It holds names, never values: nothing here reads what a field contains, and a
//! part's `summary` is left out because Copilot's quote saved names. Which
//! fields a part has on the page follows its tick, and an API key part's tick is
//! "a key is stored"; nothing else says whether a credential is. The page does the matching
//! (`app/ui/settings-search.js`), and a focus key is a control's
//! `data-setting`.

use serde_json::{json, Map, Value};

use crate::dashboard::{configure, labels, SOURCES};

fn entry(label: &Value, section: &Value, focus: &str, words: &str) -> Value {
    json!({"label": label, "section": section, "focus": focus, "words": words})
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// The index over `view`, the finished settings payload. A tile's settings are
/// listed by its source and not by its page: tiles come and go, and are
/// renamed, while Settings is open, and the list's own entries say which
/// source each is of.
pub fn index(view: &Value) -> Value {
    let tiles: Map<String, Value> = SOURCES
        .iter()
        .map(|(source, title)| {
            let found = json!({
                "words": title,
                "own": own_settings(source),
                "shared": shared_settings(source),
            });
            ((*source).to_owned(), found)
        })
        .collect();
    let mut pages = Map::new();
    let mut page = |id: &str, words: &str, settings: Vec<Value>| {
        pages.insert(id.to_owned(), json!({"words": words, "settings": settings}));
    };
    page("add-source", "new", add_source(&view["connections"]));
    page("sources", "", Vec::new());
    for row in list(&view["connections"]["rows"]) {
        let heading = list(&view["connections"]["groups"])
            .iter()
            .find(|group| list(&group["rows"]).contains(&row["id"]))
            .map_or("", |group| text(&group["heading"]));
        page(
            &format!("source:{}", text(&row["id"])),
            &format!("{heading} {}", text(&row["title"])),
            source_settings(view, row),
        );
    }
    page("refresh", RATE_WORDS, rates());
    let general = &view["general"];
    let (size, widths) = (&general["windowSize"], &general["layoutBreakpoints"]);
    page(
        "window",
        "size width breakpoint layout",
        vec![
            entry(&size["label"], &size["heading"], "window-size", "readout"),
            entry(
                &widths["compactLabel"],
                &widths["heading"],
                "bp-compact",
                "",
            ),
            entry(&widths["wideLabel"], &widths["heading"], "bp-wide", ""),
        ],
    );
    let crash = &general["crashReporting"];
    page(
        "privacy",
        "crash telemetry",
        vec![entry(
            &crash["label"],
            &crash["heading"],
            "crash-reports",
            "telemetry",
        )],
    );
    page("about", "version update release notes", Vec::new());
    json!({
        "label": "Search settings",
        "none": "No setting matches \u{201c}{query}\u{201d}.",
        "one": "1 result",
        "many": "{count} results",
        "pages": pages,
        "tiles": tiles,
    })
}

/// What a tile of `source` has of its own, in its page's order.
fn own_settings(source: &str) -> Vec<Value> {
    let configure = configure();
    list(&configure["sections"])
        .iter()
        .flat_map(|part| {
            // The page puts Detail's and Full view's under one heading.
            let section = match text(&part["id"]) {
                "display" | "layout" => &part["heading"],
                _ => &configure["otherViewsHeading"],
            };
            list(&part["fields"])
                .iter()
                .filter(|field| {
                    let only = field["sources"].as_array();
                    only.is_none_or(|ids| ids.iter().any(|id| id == source))
                })
                .map(move |field| entry(&field["label"], section, text(&field["id"]), ""))
        })
        .collect()
}

/// What every tile of `source` shares. The editors' own builders name them,
/// over an empty store.
fn shared_settings(source: &str) -> Vec<Value> {
    let fields = |heading: &Value, fields: &Value, key: &str, words: &str| -> Vec<Value> {
        list(fields)
            .iter()
            .map(|field| {
                let focus = format!("{key}:{}", text(&field["id"]));
                entry(&field["label"], heading, &focus, words)
            })
            .collect()
    };
    match source {
        "hosts" => {
            let mut payload = json!({});
            crate::machine_alerts::attach(&mut payload, &Default::default());
            let alerts = &payload["machineAlerts"];
            let mut all = fields(
                &alerts["heading"],
                &alerts["defaults"]["fields"],
                "limit",
                "limit threshold",
            );
            all.push(entry(
                &labels()["hiddenVolumes"],
                &Value::Null,
                "volumes",
                "disk hidden hide",
            ));
            all
        }
        "containers" => {
            let rules = crate::settings::rules_section(&[], &[]);
            vec![entry(
                &rules["heading"],
                &Value::Null,
                "rules",
                "hide collapse",
            )]
        }
        "ghRunners" => {
            let groups = crate::runner_groups::section(&[], None);
            vec![entry(
                &groups["inputLabel"],
                &groups["heading"],
                "group-label",
                "",
            )]
        }
        "actionsBilling" => {
            let alerts = crate::actions_billing::alerts_section(&Default::default());
            fields(&alerts["heading"], &alerts["fields"], "billing", "limit")
        }
        _ => Vec::new(),
    }
}

const RATE_WORDS: &str = "cadence poll interval frequency";

fn rates() -> Vec<Value> {
    store::settings::PanelInterval::ALL
        .into_iter()
        .map(|panel| {
            let spec = panel.spec();
            let feeds: Vec<&str> = crate::cadence::source_ids(panel)
                .iter()
                .filter_map(|id| SOURCES.iter().find(|(source, _)| source == id))
                .map(|(_, title)| *title)
                .collect();
            entry(
                &json!(spec.label),
                &Value::Null,
                &format!("cadence:{}", spec.key),
                &format!("{RATE_WORDS} {}", feeds.join(" ")),
            )
        })
        .collect()
}

/// The kinds there can be several of, so there is always another to add.
const MANY: [&str; 3] = ["account", "host", "vendor"];

fn add_source(connections: &Value) -> Vec<Value> {
    let added = |kind: &Value| {
        list(&connections["rows"])
            .iter()
            .any(|row| row["kind"] == *kind)
    };
    list(&connections["catalog"])
        .iter()
        .filter(|kind| MANY.contains(&text(&kind["kind"])) || !added(&kind["kind"]))
        .map(|kind| {
            entry(
                &kind["title"],
                &Value::Null,
                &format!("add:{}", text(&kind["kind"])),
                text(&kind["feeds"]),
            )
        })
        .collect()
}

const SECRET_WORDS: &str = "token key credential password";

/// The settings on one added source's page.
fn source_settings(view: &Value, row: &Value) -> Vec<Value> {
    let (connections, none) = (&view["connections"], &Value::Null);
    let monitor = entry(
        &connections["monitorLabel"],
        none,
        "monitor",
        "pause enable disable",
    );
    let walk = if row["walk"].is_null() {
        &list(&connections["catalog"])
            .iter()
            .find(|kind| kind["kind"] == row["kind"])
            .unwrap_or(none)["walk"]
    } else {
        &row["walk"]
    };
    match text(&row["kind"]) {
        "local" => vec![monitor],
        "vendor" => vec![
            monitor,
            entry(&view["services"]["change"]["label"], none, "component", ""),
        ],
        "host" => vec![
            entry(&connections["hostNameLabel"], none, "host-name", ""),
            entry(
                &connections["hostAddressLabel"],
                none,
                "host-address",
                "ip hostname",
            ),
            entry(&connections["hostPortLabel"], none, "host-port", ""),
            entry(
                &view["hosts"]["add"]["tokenLabel"],
                none,
                "host-token",
                SECRET_WORDS,
            ),
            monitor,
        ],
        "account" => {
            let words = &view["accounts"];
            let mut all = vec![monitor];
            // Its organizations are watched one by one, under the form.
            all.extend(
                part_settings(connections, walk)
                    .into_iter()
                    .filter(|e| e["focus"] != "input:orgs"),
            );
            all.push(entry(
                &words["searchLabel"],
                &words["reposHeading"],
                "repo-search",
                "repository watch",
            ));
            all.push(entry(
                &words["orgAddLabel"],
                &words["orgsHeading"],
                "org-add",
                "watch",
            ));
            all
        }
        _ => part_settings(connections, walk),
    }
}

/// A form's parts: a tick for each when there are several to pick from, then
/// each field the ticked ones ask for, once. A part that is off has no field on
/// the page, so its fields' names find its tick.
fn part_settings(connections: &Value, walk: &Value) -> Vec<Value> {
    let none = &Value::Null;
    let parts = list(&walk["parts"]);
    let picks = walk["pick"] != false && parts.len() > 1;
    let mut all = Vec::new();
    if picks {
        for part in parts {
            let mut words = vec![text(&part["ready"])];
            if part["on"] != true {
                if !part["secret"].is_null() {
                    words.extend([text(&part["secret"]["label"]), SECRET_WORDS]);
                }
                words.extend(list(&part["inputs"]).iter().map(|i| text(&i["label"])));
            }
            let focus = format!("part:{}", text(&part["id"]));
            all.push(entry(&part["title"], none, &focus, &words.join(" ")));
        }
    }
    let mut add = |found: Value| {
        if !all.iter().any(|e| e["focus"] == found["focus"]) {
            all.push(found);
        }
    };
    for part in parts.iter().filter(|part| !picks || part["on"] == true) {
        if !part["secret"].is_null() {
            add(entry(
                &part["secret"]["label"],
                none,
                "secret",
                SECRET_WORDS,
            ));
        }
        for input in list(&part["inputs"]) {
            let section = if input["advanced"] == true {
                &connections["advancedLabel"]
            } else {
                none
            };
            let focus = format!("input:{}", text(&input["id"]));
            add(entry(&input["label"], section, &focus, ""));
        }
    }
    all
}
