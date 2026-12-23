//! Applies the current machine preferences to cached readings on every render.

use serde_json::{json, Value};
use store::machine_alerts::{MachineAlerts, MachineMetric, MachineThresholds};
use viewmodel::color::{self, MemoryPressure};

pub fn apply(payload: &mut Value, alerts: &MachineAlerts) {
    let Some(hosts) = payload["hosts"].as_array_mut() else {
        return;
    };
    for host in hosts {
        let id = host["id"].as_str().unwrap_or_default();
        let cpu_acknowledged = alerts.acknowledged(id, MachineMetric::Cpu);
        let ram_acknowledged = alerts.acknowledged(id, MachineMetric::Ram);
        host["cpuWarningAcknowledged"] = json!(cpu_acknowledged);
        host["memWarningAcknowledged"] = json!(ram_acknowledged);
        // Pending/unreachable cards carry no readings. Their connection owns the alert.
        if host.get("cpuFraction").is_none() {
            continue;
        }
        let limits = alerts.for_host(host["id"].as_str().unwrap_or_default());
        for (fraction, tint, warning, critical) in [
            (
                "cpuFraction",
                "cpuValueColor",
                limits.cpu_warning,
                limits.cpu_critical,
            ),
            (
                "memFraction",
                "memValueColor",
                limits.ram_warning,
                limits.ram_critical,
            ),
        ] {
            // Where the host reports the kernel's memory-pressure level (#544),
            // it decides the RAM colour and the RAM thresholds do not apply:
            // a Mac keeps RAM full on purpose, so `used ÷ total` is not the
            // question. The meter's fill is untouched.
            if fraction == "memFraction" {
                if let Some(level) = host["memPressureLevel"]
                    .as_i64()
                    .and_then(MemoryPressure::from_wire)
                {
                    host[tint] = json!(color::hex(level.color()));
                    continue;
                }
            }
            // CPU is judged on the sustained figure (#545), not the live
            // sample: a build crossing the line for a few seconds is not an
            // alert. With no sustained claim yet the CPU raises none (green,
            // not muted: the live reading exists and the meter shows it).
            // The fill and `%` text stay the live sample.
            let value = if fraction == "cpuFraction" {
                // An unmeasured live CPU stays muted, as before, whatever the
                // history still holds from earlier samples.
                match host["cpuSustainedFraction"]
                    .as_f64()
                    .filter(|_| !host[fraction].is_null())
                {
                    Some(sustained) => Some(sustained),
                    None if host[fraction].is_null() => None,
                    None => {
                        host[tint] = json!(color::hex(color::GREEN));
                        continue;
                    }
                }
            } else {
                host[fraction].as_f64()
            };
            host[tint] = json!(color::hex(value.map_or(color::MUTED, |v| {
                color::usage_fraction_color(v, warning, critical)
            })));
        }
    }
}

pub fn save(
    store: &mut store::Store,
    host_id: Option<&str>,
    input: Option<&Value>,
) -> Result<(), String> {
    validate_host(store, host_id)?;
    let thresholds = input.map(MachineThresholds::parse).transpose()?;
    let previous = store.settings().machine_alerts.clone();
    let alerts = &mut store.settings_mut().machine_alerts;
    match (host_id, thresholds) {
        (None, value) => alerts.defaults = value.unwrap_or_default(),
        (Some(id), Some(value)) => {
            alerts.overrides.insert(id.to_owned(), value);
        }
        (Some(id), None) => {
            alerts.overrides.remove(id);
        }
    }
    persist(store, previous)
}

fn validate_host(store: &store::Store, host_id: Option<&str>) -> Result<(), String> {
    if let Some(id) = host_id.filter(|id| *id != "local") {
        let found = uuid::Uuid::parse_str(id).ok().and_then(|id| store.host(id));
        if found.is_none() {
            return Err("Unknown machine. Reopen Settings and try again.".into());
        }
    }
    Ok(())
}

pub fn acknowledge(
    store: &mut store::Store,
    host_id: &str,
    metric: MachineMetric,
    acknowledged: bool,
) -> Result<(), String> {
    validate_host(store, Some(host_id))?;
    let previous = store.settings().machine_alerts.clone();
    store
        .settings_mut()
        .machine_alerts
        .acknowledge(host_id, metric, acknowledged);
    persist(store, previous)
}

fn persist(store: &mut store::Store, previous: MachineAlerts) -> Result<(), String> {
    if let Err(error) = store.save() {
        store.settings_mut().machine_alerts = previous;
        return Err(error.to_string());
    }
    Ok(())
}

/// The Machines tile's Configure section: the shared defaults, and one
/// override editor per machine on the payload's cards.
///
/// The limits are not the tile's. They judge every Machines tile, its Detail and
/// its Full view, so the section says it is shared and every edit saves on the
/// click through `machine_save_alerts`, never with the tile's Apply. Attached to
/// the Hosts payload by both `dashboard_view` and the `--dump-dashboard`
/// fixture, so the two cannot differ.
pub fn attach(payload: &mut Value, alerts: &MachineAlerts) {
    let by_host: serde_json::Map<String, Value> = payload["hosts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|card| card["id"].as_str())
        .map(|id| (id.to_owned(), settings(alerts, Some(id))))
        .collect();
    payload["machineAlerts"] = json!({
        "heading": "Machine alerts",
        "shared": "Shared · saved immediately · applies to every Machines tile, its Detail and its Full view.",
        "allLabel": "All machines",
        "followLabel": "Follow all machines",
        "defaults": settings(alerts, None),
        "byHost": by_host,
    });
}

pub fn settings(alerts: &MachineAlerts, host_id: Option<&str>) -> Value {
    let values = host_id.map_or(alerts.defaults, |id| alerts.for_host(id));
    json!({
        "heading": if host_id.is_none() { "Shared defaults" } else { "This machine" },
        "help": if host_id.is_none() {
            "Warning (amber) and critical (red) percentages for overall CPU and used RAM. Warnings need attention unless acknowledged for that machine and metric; critical always needs attention. CPU counts only sustained load: it must stay at or above a threshold for about a minute (60 samples), so a build or test run does not raise it, and a machine with fewer samples than that raises no CPU alert yet. A machine that reports the kernel's memory-pressure level (a Mac) is coloured by that level instead, so the RAM thresholds apply only to machines that do not report one. Changes apply on the next refresh. Type in a machine's own row to give it its own limits."
        } else {
            "Choose this machine's CPU and RAM limits, or follow the shared defaults. Warnings need attention unless acknowledged for this metric; critical always needs attention. CPU counts only if it stays there for about a minute. The RAM limits apply only if this machine does not report memory pressure; a Mac does, and is coloured by that level."
        },
        "rangeHelp": "Use whole percentages from 1 to 100. Each warning must be lower than its critical threshold.",
        "hostId": host_id,
        "shared": host_id.is_none(),
        "inherited": host_id.is_some_and(|id| !alerts.overrides.contains_key(id)),
        "defaults": alerts.defaults,
        "useDefaultsLabel": "Use shared defaults",
        "saveLabel": "Save thresholds now",
        "resetLabel": "Reset defaults",
        "min": 1, "max": 100,
        "fields": [
            {"id":"cpuWarning", "label":"CPU warning (%)", "value":values.cpu_warning},
            {"id":"cpuCritical", "label":"CPU critical (%)", "value":values.cpu_critical},
            {"id":"ramWarning", "label":"RAM warning (%)", "value":values.ram_warning},
            {"id":"ramCritical", "label":"RAM critical (%)", "value":values.ram_critical},
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use store::machine_alerts::{MachineAlerts, MachineThresholds};
    use viewmodel::color;

    fn readings() -> serde_json::Value {
        let mut payload = crate::dump_cockpit(1400.0, 1, store::HostOverflowMode::Stack);
        payload["id"] = json!("hosts");
        for host in payload["hosts"].as_array_mut().unwrap() {
            host["cpuFraction"] = json!(0.45);
            host["cpuSustainedFraction"] = json!(0.45);
            host["memFraction"] = json!(0.83);
            host["volumes"] = json!([]);
            host["thermalColor"] = json!(color::hex(color::GREEN));
        }
        payload
    }

    #[test]
    fn the_tile_section_is_marked_shared_and_carries_an_editor_per_card() {
        let mut alerts = MachineAlerts::default();
        alerts.overrides.insert(
            "ubu-01".into(),
            MachineThresholds::parse(
                &json!({"cpuWarning":60,"cpuCritical":80,"ramWarning":65,"ramCritical":85}),
            )
            .unwrap(),
        );
        let mut payload = readings();
        attach(&mut payload, &alerts);
        let section = &payload["machineAlerts"];
        assert!(section["shared"]
            .as_str()
            .unwrap()
            .starts_with("Shared · saved immediately"));
        assert_eq!(section["allLabel"], "All machines");
        assert_eq!(section["followLabel"], "Follow all machines");
        assert_eq!(section["defaults"]["hostId"], json!(null));
        assert_eq!(section["defaults"]["shared"], true);
        let cards = payload["hosts"].as_array().unwrap();
        assert!(cards.len() >= 2, "local plus a remote host");
        let by_host = section["byHost"].as_object().unwrap();
        assert_eq!(by_host.len(), cards.len());
        for card in cards {
            let id = card["id"].as_str().unwrap();
            assert_eq!(by_host[id]["hostId"], id);
        }
        assert_eq!(by_host["ubu-01"]["inherited"], false);
        assert_eq!(by_host["ubu-01"]["fields"][0]["value"], 60);
        assert_eq!(by_host["local"]["inherited"], true);
    }

    #[test]
    fn settings_edits_persist_inherit_and_reject_without_changing_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = store::Store::open_in(dir.path(), false).unwrap();
        let host = store::Host::new("mac", "mac.local");
        let id = host.id.to_string();
        store.upsert_host(host);
        let limits = json!({"cpuWarning":80,"cpuCritical":95,"ramWarning":90,"ramCritical":98});
        save(&mut store, None, Some(&limits)).unwrap();
        let local = json!({"cpuWarning":70,"cpuCritical":90,"ramWarning":85,"ramCritical":95});
        save(&mut store, Some("local"), Some(&local)).unwrap();
        save(&mut store, Some(&id), Some(&local)).unwrap();
        let reopened = store::Store::open_in(dir.path(), false).unwrap();
        assert_eq!(
            reopened
                .settings()
                .machine_alerts
                .for_host("other")
                .ram_warning,
            90
        );
        assert_eq!(
            reopened
                .settings()
                .machine_alerts
                .for_host("local")
                .ram_warning,
            85
        );
        assert_eq!(
            reopened.settings().machine_alerts.for_host(&id).ram_warning,
            85
        );
        let before = store.settings().machine_alerts.clone();
        assert!(save(&mut store, Some("missing-host"), Some(&limits)).is_err());
        assert!(save(&mut store, None, Some(&json!({}))).is_err());
        assert_eq!(store.settings().machine_alerts, before);
        save(&mut store, Some(&id), None).unwrap();
        assert_eq!(
            store.settings().machine_alerts.for_host(&id).ram_warning,
            90
        );
        save(&mut store, None, None).unwrap();
        assert_eq!(
            store.settings().machine_alerts.for_host(&id).ram_warning,
            70
        );
        assert_eq!(
            store
                .settings()
                .machine_alerts
                .for_host("local")
                .ram_warning,
            85
        );
    }

    #[test]
    fn a_failed_save_restores_the_effective_thresholds() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = store::Store::open_in(dir.path(), false).unwrap();
        // A directory where the destination file should be makes the atomic rename fail.
        std::fs::remove_file(dir.path().join("store.json")).unwrap();
        std::fs::create_dir(dir.path().join("store.json")).unwrap();
        let limits = json!({"cpuWarning":80,"cpuCritical":95,"ramWarning":90,"ramCritical":98});
        assert!(save(&mut store, None, Some(&limits)).is_err());
        assert_eq!(store.settings().machine_alerts, MachineAlerts::default());
    }

    fn machine_rows(payload: serde_json::Value) -> Vec<serde_json::Value> {
        let view = crate::dashboard::view(&crate::dashboard::default_layout(), &[payload]);
        view["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "hosts")
            .unwrap()["rows"]
            .as_array()
            .unwrap()
            .clone()
    }

    #[test]
    fn acknowledged_ram_warning_stays_amber_but_only_critical_needs_attention() {
        let alerts: MachineAlerts = serde_json::from_value(json!({
            "acknowledged_warnings": {"local": {"ram": true}}
        }))
        .unwrap();
        // Recovery and a critical episode do not erase the persistent acknowledgement.
        for (fraction, attention, tint) in [
            (0.79, false, color::AMBER),
            (0.90, true, color::RED),
            (0.50, false, color::GREEN),
            (0.79, false, color::AMBER),
        ] {
            let mut payload = readings();
            payload["hosts"][0]["memFraction"] = json!(fraction);
            apply(&mut payload, &alerts);
            let rows = machine_rows(payload);
            assert_eq!(rows[0]["attention"], attention, "RAM {fraction}");
            assert_eq!(rows[0]["metrics"][1]["color"], color::hex(tint));
            assert_eq!(
                rows[0]["metrics"][1]["acknowledgement"]["acknowledged"],
                true
            );
            assert_eq!(rows[1]["attention"], true, "another host is independent");
        }
    }

    #[test]
    fn ram_acknowledgement_cannot_hide_other_machine_problems() {
        let alerts: MachineAlerts = serde_json::from_value(json!({
            "acknowledged_warnings": {"local": {"ram": true}}
        }))
        .unwrap();
        for (key, value) in [
            ("cpuSustainedFraction", json!(0.75)),
            ("thermalColor", json!(color::hex(color::AMBER))),
            (
                "volumes",
                json!([{"mount":"/", "fraction":0.9, "tint":color::hex(color::AMBER)}]),
            ),
            (
                "connection",
                json!({"state":"stale", "color":color::hex(color::AMBER)}),
            ),
            ("error", json!({"message":"Unreachable"})),
        ] {
            let mut payload = readings();
            payload["hosts"][0][key] = value;
            apply(&mut payload, &alerts);
            assert_eq!(machine_rows(payload)[0]["attention"], true, "{key}");
        }
    }

    #[test]
    fn acknowledged_memory_pressure_warning_still_escalates_to_critical() {
        let alerts: MachineAlerts = serde_json::from_value(json!({
            "acknowledged_warnings": {"local": {"ram": true}}
        }))
        .unwrap();
        // Wire levels are 0/1/2, normalized from the kernel's 1/2/4.
        for (pressure, attention) in [(1, false), (2, true), (0, false), (1, false)] {
            let mut payload = readings();
            payload["hosts"][0]["memPressureLevel"] = json!(pressure);
            apply(&mut payload, &alerts);
            assert_eq!(
                machine_rows(payload)[0]["attention"],
                attention,
                "pressure {pressure}"
            );
        }
    }

    #[test]
    fn acknowledgement_saves_clear_independently_and_roll_back_on_disk_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = store::Store::open_in(dir.path(), false).unwrap();
        let host = store::Host::new("mac", "mac.local");
        let id = host.id.to_string();
        store.upsert_host(host);
        acknowledge(&mut store, "local", MachineMetric::Ram, true).unwrap();
        acknowledge(&mut store, "local", MachineMetric::Cpu, true).unwrap();
        acknowledge(&mut store, &id, MachineMetric::Ram, true).unwrap();
        acknowledge(&mut store, "local", MachineMetric::Ram, false).unwrap();
        let reopened = store::Store::open_in(dir.path(), false).unwrap();
        let alerts = &reopened.settings().machine_alerts;
        assert!(!alerts.acknowledged("local", MachineMetric::Ram));
        assert!(alerts.acknowledged("local", MachineMetric::Cpu));
        assert!(alerts.acknowledged(&id, MachineMetric::Ram));
        let before = store.settings().machine_alerts.clone();
        assert!(acknowledge(&mut store, "missing", MachineMetric::Ram, true).is_err());
        assert_eq!(store.settings().machine_alerts, before);
        std::fs::remove_file(dir.path().join("store.json")).unwrap();
        std::fs::create_dir(dir.path().join("store.json")).unwrap();
        assert!(acknowledge(&mut store, "local", MachineMetric::Cpu, false).is_err());
        assert_eq!(store.settings().machine_alerts, before);
    }

    #[test]
    fn cpu_acknowledgement_only_quiets_sustained_warning_and_clear_restores_attention() {
        let mut alerts = MachineAlerts::default();
        alerts.acknowledge("local", MachineMetric::Cpu, true);
        for (sustained, attention) in [(0.75, false), (0.90, true), (0.20, false)] {
            let mut payload = readings();
            payload["hosts"][0]["memFraction"] = json!(0.2);
            payload["hosts"][0]["cpuSustainedFraction"] = json!(sustained);
            apply(&mut payload, &alerts);
            assert_eq!(machine_rows(payload)[0]["attention"], attention);
        }
        alerts.acknowledge("local", MachineMetric::Cpu, false);
        let mut payload = readings();
        payload["hosts"][0]["memFraction"] = json!(0.2);
        payload["hosts"][0]["cpuSustainedFraction"] = json!(0.75);
        apply(&mut payload, &alerts);
        assert_eq!(machine_rows(payload)[0]["attention"], true);
    }

    #[test]
    fn acknowledgement_controls_never_offer_to_dismiss_critical_or_claim_it_is_acknowledged() {
        for (fraction, acknowledged, available, badge) in [
            (0.79, false, true, ""),
            (0.90, false, false, ""),
            (0.90, true, true, ""),
            (0.79, true, true, "Acknowledged"),
            (0.50, true, true, ""),
            (0.50, false, false, ""),
        ] {
            let mut alerts = MachineAlerts::default();
            alerts.acknowledge("local", MachineMetric::Ram, acknowledged);
            let mut payload = readings();
            payload["hosts"][0]["memFraction"] = json!(fraction);
            apply(&mut payload, &alerts);
            let rows = machine_rows(payload);
            let control = &rows[0]["metrics"][1]["acknowledgement"];
            assert_eq!(control["available"], available);
            assert_eq!(control["badge"], badge);
        }
    }

    #[test]
    fn a_ram_override_clears_attention_and_only_changes_the_named_machine() {
        let mut payload = readings();
        let mut alerts = MachineAlerts::default();
        apply(&mut payload, &alerts);
        assert!(machine_rows(payload.clone())
            .iter()
            .all(|r| r["attention"] == true));
        alerts.overrides.insert(
            "local".into(),
            MachineThresholds {
                ram_warning: 90,
                ram_critical: 98,
                ..MachineThresholds::default()
            },
        );
        apply(&mut payload, &alerts);
        let rows = machine_rows(payload);
        assert_eq!(rows[0]["attention"], false);
        assert_eq!(rows[0]["value"], "Connected");
        assert_eq!(rows[0]["metrics"][1]["color"], color::hex(color::GREEN));
        assert_eq!(rows[1]["attention"], true);
        assert_eq!(rows[1]["value"], "Connected");
        assert_eq!(rows[1]["color"], color::hex(color::AMBER));
    }

    #[test]
    fn custom_limits_are_inclusive_and_unknown_metrics_remain_muted() {
        let mut payload = readings();
        let mut alerts = MachineAlerts::default();
        alerts.defaults.cpu_warning = 80;
        alerts.defaults.cpu_critical = 95;
        for (fraction, expected) in [
            (Some(0.799), color::GREEN),
            (Some(0.8), color::AMBER),
            (Some(0.95), color::RED),
            (None, color::MUTED),
        ] {
            payload["hosts"][0]["cpuFraction"] = json!(fraction);
            payload["hosts"][0]["cpuSustainedFraction"] = json!(fraction);
            apply(&mut payload, &alerts);
            assert_eq!(payload["hosts"][0]["cpuValueColor"], color::hex(expected));
        }
    }

    /// #545: the colour and attention follow the sustained figure; the live
    /// fraction (the meter's fill) is not consulted, and a missing sustained
    /// figure is no alert (green), not muted.
    #[test]
    fn cpu_colour_and_attention_follow_the_sustained_figure_not_the_live_sample() {
        let alerts = MachineAlerts::default();
        // Live 95% but not sustained: a spike. Green, and the fill is intact.
        let mut payload = readings();
        payload["hosts"][0]["memFraction"] = json!(0.2);
        payload["hosts"][0]["cpuFraction"] = json!(0.95);
        payload["hosts"][0]["cpuSustainedFraction"] = json!(0.3);
        apply(&mut payload, &alerts);
        assert_eq!(
            payload["hosts"][0]["cpuValueColor"],
            color::hex(color::GREEN)
        );
        assert_eq!(payload["hosts"][0]["cpuFraction"], 0.95);
        // Live 20% but sustained 75%: amber; sustained 92%: red.
        for (sustained, expected) in [(0.75, color::AMBER), (0.92, color::RED)] {
            payload["hosts"][0]["cpuFraction"] = json!(0.2);
            payload["hosts"][0]["cpuSustainedFraction"] = json!(sustained);
            apply(&mut payload, &alerts);
            assert_eq!(payload["hosts"][0]["cpuValueColor"], color::hex(expected));
            assert_eq!(
                machine_rows(payload.clone())[0]["metrics"][0]["color"],
                color::hex(expected)
            );
            assert_eq!(machine_rows(payload.clone())[0]["attention"], true);
        }
        // No sustained claim yet: no alert, attention clear, live number kept.
        payload["hosts"][0]["cpuFraction"] = json!(0.99);
        payload["hosts"][0]["cpuSustainedFraction"] = json!(null);
        apply(&mut payload, &alerts);
        assert_eq!(
            payload["hosts"][0]["cpuValueColor"],
            color::hex(color::GREEN)
        );
        assert_eq!(machine_rows(payload)[0]["attention"], false);
        // An unmeasured live CPU is muted even with a sustained history.
        let mut payload = readings();
        payload["hosts"][0]["memFraction"] = json!(0.2);
        payload["hosts"][0]["cpuFraction"] = json!(null);
        payload["hosts"][0]["cpuSustainedFraction"] = json!(0.95);
        apply(&mut payload, &alerts);
        assert_eq!(
            payload["hosts"][0]["cpuValueColor"],
            color::hex(color::MUTED)
        );
    }

    /// #544: on a host reporting the kernel's level, the level colours the RAM
    /// meter and raises (or does not raise) attention, whatever `used ÷ total`
    /// and the RAM thresholds say; the fill stays the fraction.
    #[test]
    fn a_reported_memory_pressure_level_replaces_the_ram_thresholds() {
        let alerts = MachineAlerts::default();
        for (level, expected, attention) in [
            (json!(0), color::GREEN, false),
            (json!(1), color::AMBER, true),
            (json!(2), color::RED, true),
        ] {
            let mut payload = readings();
            payload["hosts"][0]["memPressureLevel"] = level.clone();
            // 83% used is amber on the thresholds alone; at 20% used a
            // critical level must still be red.
            if level == json!(2) {
                payload["hosts"][0]["memFraction"] = json!(0.2);
            }
            apply(&mut payload, &alerts);
            assert_eq!(payload["hosts"][0]["memValueColor"], color::hex(expected));
            let rows = machine_rows(payload);
            assert_eq!(rows[0]["attention"], attention, "level {level}");
            assert_eq!(rows[0]["metrics"][1]["color"], color::hex(expected));
        }
    }

    /// The operator's RAM limits do not matter on a host that reports a level:
    /// strict limits cannot redden a normal Mac, lax limits cannot hide a
    /// critical one.
    #[test]
    fn operator_ram_limits_do_not_override_a_reported_level() {
        let mut strict = MachineAlerts::default();
        strict.defaults.ram_warning = 10;
        strict.defaults.ram_critical = 20;
        let mut payload = readings();
        payload["hosts"][0]["memPressureLevel"] = json!(0);
        apply(&mut payload, &strict);
        assert_eq!(
            payload["hosts"][0]["memValueColor"],
            color::hex(color::GREEN)
        );
        assert_eq!(machine_rows(payload)[0]["attention"], false);

        let mut lax = MachineAlerts::default();
        lax.defaults.ram_warning = 99;
        lax.defaults.ram_critical = 100;
        let mut payload = readings();
        payload["hosts"][0]["memPressureLevel"] = json!(2);
        apply(&mut payload, &lax);
        assert_eq!(payload["hosts"][0]["memValueColor"], color::hex(color::RED));
        assert_eq!(machine_rows(payload)[0]["attention"], true);
    }

    #[test]
    fn an_absent_or_out_of_contract_level_leaves_the_thresholds_in_charge() {
        let alerts = MachineAlerts::default();
        for level in [json!(null), json!(3), json!("normal")] {
            let mut payload = readings();
            payload["hosts"][0]["memPressureLevel"] = level;
            apply(&mut payload, &alerts);
            assert_eq!(
                payload["hosts"][0]["memValueColor"],
                color::hex(color::AMBER)
            );
        }
    }

    #[test]
    fn higher_ram_limits_do_not_hide_disk_thermal_or_connection_problems() {
        let mut alerts = MachineAlerts::default();
        alerts.defaults.ram_warning = 90;
        alerts.defaults.ram_critical = 98;
        for problem in ["disk", "thermal", "connection"] {
            let mut payload = readings();
            match problem {
                "disk" => {
                    payload["hosts"][0]["volumes"] =
                        json!([{"mount":"/","fraction":0.96,"tint":color::hex(color::RED)}])
                }
                "thermal" => payload["hosts"][0]["thermalColor"] = json!(color::hex(color::RED)),
                _ => payload["hosts"][0]["connection"]["state"] = json!("stale"),
            }
            apply(&mut payload, &alerts);
            assert_eq!(machine_rows(payload)[0]["attention"], true, "{problem}");
        }
    }
}
