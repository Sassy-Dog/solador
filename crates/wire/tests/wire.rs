use wire::{Container, Gpu, Health, Snapshot};

/// `GET /v1/snapshot` from an agent that predates #183: every unmeasurable
/// field present and fabricated (`"pressure": 0.0`, `"thermalState": 0`, an
/// all-zero `gpu`). Kept as the contract's backward-compatibility case — the
/// payload still on the wire today.
const FIXTURE: &str = include_str!("fixtures/snapshot.json");

/// The same endpoint from a #183-era agent: everything Linux cannot measure is
/// *omitted* rather than zeroed. Keys are copied from the `#[serde(rename)]`
/// attributes on this crate's own types (which `agent/src/metrics.rs`
/// re-exports) — `totalUsage`, `coreUsages`, `usedGB`, `downloadMBps`; do not
/// invent names. `thermalState`, `pressure`, both `disk` rates and every `gpu`
/// field are absent, and `/media/empty` is a volume with no capacity to divide
/// by.
const UNKNOWNS_FIXTURE: &str = include_str!("fixtures/snapshot-unknowns.json");

/// `GET /v1/containers`, in the agent's exact wire format. Keys are copied from
/// the `#[serde(rename)]` attributes on `agent/src/containers.rs::Container`
/// (`statusText`, `isRunning`, and the un-renamed `name`/`runtime`/`image`);
/// do not invent names. The three rows cover every runtime the agent can emit,
/// and the tart row carries the `"image": null` that only tart produces.
const CONTAINERS_FIXTURE: &str = include_str!("fixtures/containers.json");

/// `GET /v1/health`, in the agent's exact wire format. Keys are copied from the
/// `json!` literal in `agent/src/server.rs::health_handler` — `status`,
/// `hostname`, `version`, `sampleAgeSeconds`, `samplerStale`; do not invent
/// names.
const HEALTH_FIXTURE: &str = include_str!("fixtures/health.json");

#[test]
fn deserialises_the_agents_wire_format() {
    let s: Snapshot = serde_json::from_str(FIXTURE).expect("agent JSON must deserialise");
    assert_eq!(s.cpu.core_usages.len(), 16);
    assert_eq!(s.cpu.total_usage, 34.2);
    assert_eq!(s.memory.total_gb, 62.7);
    assert_eq!(s.disk.write_mbps, Some(88.1));
    assert_eq!(s.network.download_mbps, Some(2.1));
    assert_eq!(s.volumes.len(), 3);
    assert_eq!(s.processes[0].name, "cargo");
}

/// The headline of #191: a key the producer left out decodes to `None` — never
/// a decode failure, and never a zero standing in for a measurement.
#[test]
fn omitted_unmeasurable_keys_decode_to_none_rather_than_failing() {
    let s: Snapshot =
        serde_json::from_str(UNKNOWNS_FIXTURE).expect("a payload with omitted keys must decode");

    assert_eq!(s.cpu.thermal_state, None);
    assert_eq!(s.memory.pressure, None);
    assert_eq!(s.disk.read_mbps, None);
    assert_eq!(s.disk.write_mbps, None);
    assert_eq!(s.gpu.usage, None);
    assert_eq!(s.gpu.vram_total_gb, None);
    assert!(!s.gpu.is_present(), "an omitted GPU is an absent one");

    // …and the keys that ARE there still land, so "omitted" is doing the work
    // rather than the whole object failing over to a default.
    assert_eq!(s.cpu.total_usage, 11.5);
    assert_eq!(s.memory.total_gb, 16.0);
    assert_eq!(s.network.download_mbps, Some(0.9));
}

/// The other half of the same contract: a *measured* zero survives as
/// `Some(0.0)`. Unknown and idle must never collapse into one value here —
/// this is the distinction every "—" versus "0" rendering downstream reads.
#[test]
fn a_measured_zero_is_some_zero_and_never_confused_with_an_omitted_key() {
    let idle = r#"{
        "timestamp": "2026-08-01T09:15:44Z",
        "cpu": { "totalUsage": 0.0, "coreUsages": [], "model": "test", "thermalState": 0 },
        "memory": { "usedGB": 0.0, "totalGB": 1.0, "swapUsedGB": 0.0, "pressure": 0.0 },
        "disk": { "readMBps": 0.0, "writeMBps": 0.0 },
        "network": { "downloadMBps": 0.0, "uploadMBps": 0.0 }
    }"#;
    let s: Snapshot = serde_json::from_str(idle).expect("an idle host must decode");

    assert_eq!(s.memory.pressure, Some(0.0));
    assert_eq!(s.cpu.thermal_state, Some(0));
    assert_eq!(s.disk.read_mbps, Some(0.0));
    assert_eq!(s.network.upload_mbps, Some(0.0));

    let unknown: Snapshot = serde_json::from_str(UNKNOWNS_FIXTURE).unwrap();
    assert_ne!(s.memory.pressure, unknown.memory.pressure);
    assert_ne!(s.disk, unknown.disk);
}

/// The tolerance floor, one level up from the fields: an agent that measures no
/// rates and has no adapter may drop the whole `disk`/`network`/`gpu` object
/// rather than send one with every key missing. That must decode as unknown,
/// not as a version-skew failure.
#[test]
fn an_omitted_disk_network_or_gpu_object_decodes_as_unknown() {
    let json = r#"{
        "timestamp": "2026-08-01T09:15:44Z",
        "cpu": { "totalUsage": 3.0, "coreUsages": [3.0], "model": "test" },
        "memory": { "usedGB": 1.0, "totalGB": 4.0, "swapUsedGB": 0.0 }
    }"#;
    let s: Snapshot = serde_json::from_str(json).expect("a minimal payload must decode");

    assert_eq!(s.disk, wire::Disk::default());
    assert_eq!(s.network, wire::Network::default());
    assert_eq!(s.gpu, wire::Gpu::unknown());
    assert!(!s.gpu.is_present());
}

/// The mirror of [`Volume::fstype`]'s rule, applied to every field #191 lifted:
/// an unknown is OMITTED, never emitted as `"pressure": null`. A consumer that
/// only tolerates a missing key (the original decoder's `Double?` does both, but
/// a stricter one may not) must not start seeing nulls because this side
/// dropped a `skip_serializing_if`.
#[test]
fn an_unknown_field_omits_its_key_rather_than_emitting_null() {
    let s: Snapshot = serde_json::from_str(UNKNOWNS_FIXTURE).unwrap();
    let json = serde_json::to_value(&s).unwrap();

    for (object, key) in [
        (&json["cpu"], "thermalState"),
        (&json["memory"], "pressure"),
        (&json["disk"], "readMBps"),
        (&json["disk"], "writeMBps"),
        (&json["gpu"], "usage"),
        (&json["gpu"], "vramUsedGB"),
        (&json["gpu"], "vramTotalGB"),
        (&json["gpu"], "unifiedMemory"),
    ] {
        assert!(
            !object.as_object().unwrap().contains_key(key),
            "{key} must be omitted, got {object}"
        );
    }

    // …and a measured one keeps its key under the agent's own name.
    assert_eq!(json["network"]["downloadMBps"], 0.9);
}

/// `unifiedMemory` is how a consumer tells "Unified" from VRAM, and its absence
/// is how it recognises an agent predating the key — so the name both ways,
/// and an absent key reading as unknown rather than `false`, are the contract.
#[test]
fn unified_memory_round_trips_under_its_wire_name_and_absent_reads_unknown() {
    for value in [true, false] {
        let gpu = Gpu {
            unified_memory: Some(value),
            ..Gpu::unknown()
        };
        let json = serde_json::to_value(&gpu).unwrap();
        assert_eq!(json["unifiedMemory"], value);
        let back: Gpu = serde_json::from_value(json).unwrap();
        assert_eq!(back.unified_memory, Some(value));
    }
    let older: Gpu =
        serde_json::from_str(r#"{"usage": 40, "vramUsedGB": 2, "vramTotalGB": 24}"#).unwrap();
    assert_eq!(older.unified_memory, None);
}

/// The documented limit of this change, pinned so nobody mistakes the contract
/// for a fix. `agent/src/metrics.rs` hardcodes `pressure: 0.0` and
/// `thermal_state: 0` for figures Linux never measures; those literals decode
/// here as measurements, because on the wire that is exactly what they are.
/// Only #183 — agent-side — can stop them being sent.
#[test]
fn a_pre_183_agents_fabricated_zeros_still_decode_as_measurements() {
    let pre_183 = r#"{
        "timestamp": "2026-08-01T09:15:44Z",
        "cpu": { "totalUsage": 7.0, "coreUsages": [7.0], "model": "linux", "thermalState": 0 },
        "memory": { "usedGB": 4.0, "totalGB": 16.0, "swapUsedGB": 0.0, "pressure": 0.0 },
        "disk": { "readMBps": 1.2, "writeMBps": 0.3 },
        "network": { "downloadMBps": 0.2, "uploadMBps": 0.1 },
        "gpu": { "usage": 0.0, "vramUsedGB": 0.0, "vramTotalGB": 0.0 }
    }"#;
    let s: Snapshot = serde_json::from_str(pre_183).expect("today's agent must keep decoding");

    assert_eq!(
        s.memory.pressure,
        Some(0.0),
        "a hardcoded 0.0 is indistinguishable from a measured one"
    );
    assert_eq!(s.cpu.thermal_state, Some(0), "fabricated, but not unknown");

    // The one fabrication this side CAN see through, and only because absence
    // was already encodable in it: zero VRAM capacity is not a GPU.
    assert_eq!(s.gpu, Gpu::zeros());
    assert!(!s.gpu.is_present());
}

#[test]
fn absent_battery_is_none_not_a_default() {
    let s: Snapshot = serde_json::from_str(FIXTURE).unwrap();
    assert!(
        s.battery.is_none(),
        "a host with no battery must be None, never a zeroed Battery"
    );
}

/// A volume with no capacity has no answer, and `None` is that answer. The
/// previous `0.0` both dodged the divide *and* claimed an empty volume — one
/// of them was a guard, the other was a fabricated reading.
#[test]
fn percent_used_is_none_for_a_zero_capacity_volume_never_a_reassuring_zero() {
    let s: Snapshot = serde_json::from_str(FIXTURE).unwrap();
    let root = s.volumes.iter().find(|v| v.mount == "/").unwrap();
    assert!((root.percent_used().expect("a real volume") - 44.978).abs() < 0.01);

    let empty = wire::Volume {
        mount: "/x".into(),
        used_gb: 1.0,
        total_gb: 0.0,
        fstype: None,
    };
    assert_eq!(empty.percent_used(), None, "must not divide by zero");

    // …and a volume that really is empty still reads 0%, which is a
    // measurement: capacity is the discriminator, exactly as it is for the GPU.
    let unused = wire::Volume {
        mount: "/y".into(),
        used_gb: 0.0,
        total_gb: 500.0,
        fstype: None,
    };
    assert_eq!(unused.percent_used(), Some(0.0));
}

/// Round-trips only this crate's own `Snapshot` (deserialise -> serialise ->
/// deserialise again) -- it exercises this type's serde impls, nothing more.
/// It CANNOT catch the app and the live agent drifting apart: that needs a
/// real agent payload, which is what `live_capture_deserialises_when_present`
/// below checks (and only when `snapshot-live.json` is actually present).
///
/// Every wire struct derives `PartialEq`, so this compares the whole
/// `Snapshot` rather than a hand-picked pair of fields -- a field that
/// serialised lossily (or not at all) used to survive here as long as
/// `core_usages` and the volume count came back intact.
#[test]
fn round_tripping_through_json_preserves_the_snapshot() {
    for (label, raw) in [("pre-#183", FIXTURE), ("omitted keys", UNKNOWNS_FIXTURE)] {
        let s: Snapshot = serde_json::from_str(raw).unwrap();
        let out = serde_json::to_string(&s).unwrap();
        let again: Snapshot = serde_json::from_str(&out).expect("re-read own output");
        assert_eq!(s, again, "{label}: every field must survive a round trip");
    }
}

/// Volume without fstype key exercises #[serde(default)] on the omitted field.
/// The agent uses #[serde(skip_serializing_if)] so fstype is absent when unknown;
/// deserialization must default to None, not fail.
#[test]
fn volume_without_fstype_deserialises_to_none() {
    let json = r#"{
        "timestamp": "2026-07-27T14:03:12Z",
        "cpu": { "totalUsage": 0.0, "coreUsages": [], "model": "test", "thermalState": 0 },
        "memory": { "usedGB": 0.0, "totalGB": 1.0, "swapUsedGB": 0.0, "pressure": 0.0 },
        "disk": { "readMBps": 0.0, "writeMBps": 0.0 },
        "network": { "downloadMBps": 0.0, "uploadMBps": 0.0 },
        "gpu": { "usage": 0.0, "vramUsedGB": 0.0, "vramTotalGB": 0.0 },
        "battery": null,
        "volumes": [
            { "mount": "/", "usedGB": 10.0, "totalGB": 100.0 }
        ],
        "processes": []
    }"#;
    let s: Snapshot = serde_json::from_str(json).expect("volume without fstype must deserialise");
    let vol = &s.volumes[0];
    assert_eq!(vol.mount, "/");
    assert!(
        vol.fstype.is_none(),
        "omitted fstype key must deserialize to None via #[serde(default)]"
    );
}

/// The crate-local `fixtures/snapshot-unknowns.json` is a copy of the shared
/// `tests/fixtures/snapshot_unknowns.json` — this crate's tests `include_str!`
/// fixtures from inside their own crate, so the copy has to exist.
///
/// A test in the original macOS app used to assert the two decoded to the same
/// snapshot. It left CI on 2026-08-04 when that app was frozen, and went with it
/// when the app was deleted — and in the gap the copies **did** drift: the
/// rename updated this crate's copy to `solador-agent` and left the shared file
/// on `devcanopy-agent`. Nothing failed, because nothing was still checking.
///
/// So this is byte-identity, not decode-equivalence. It is the cheaper
/// assertion and the stricter one, and unlike its predecessor it runs.
///
/// Note the direction: when this guard was added the two were reconciled onto
/// the *stale* name by mistake, and the guard passed — byte-identity is a
/// statement about agreement, never about which side is right. If they diverge
/// again, check which one the rename actually touched before copying either
/// over the other.
#[test]
fn the_local_unknowns_fixture_is_byte_identical_to_the_shared_one() {
    let shared_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/snapshot_unknowns.json"
    );
    let shared = std::fs::read_to_string(shared_path)
        .unwrap_or_else(|e| panic!("read shared unknowns fixture {shared_path}: {e}"));
    assert_eq!(
        shared, UNKNOWNS_FIXTURE,
        "crates/wire/tests/fixtures/snapshot-unknowns.json has drifted from \
         tests/fixtures/snapshot_unknowns.json — copy the shared one over it"
    );
}

/// Non-null battery deserialization using the shared cross-language contract fixture.
/// The agent and this crate both decode tests/fixtures/battery_contract.json, so a
/// change to the contract fails on both sides rather than silently on neither.
#[test]
fn battery_deserialises_from_shared_contract_fixture() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/battery_contract.json"
    );
    let raw = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("read shared battery fixture {path}: {e}"));
    let battery: wire::Battery =
        serde_json::from_str(&raw).expect("shared fixture must deserialize into Battery");
    assert_eq!(battery.level, 82.5, "battery level must be 82.5");
    assert!(battery.is_charging, "battery must be charging");
}

/// Guards against the committed fixture drifting from what the agent sends.
/// Skipped when the live capture is absent so CI stays hermetic.
///
/// # Capturing the live fixture
///
/// The capture is deliberately gitignored (`.gitignore`: `crates/wire/tests/
/// fixtures/snapshot-live.json`) — do **not** commit it. Capture it locally
/// before merging a change to the wire types, then re-run this test:
///
/// ```bash
/// curl -fsS -H "Authorization: Bearer $SOLADOR_AGENT_TOKEN" \
///   http://<agent-host>:7878/v1/snapshot \
///   > crates/wire/tests/fixtures/snapshot-live.json
/// cargo test -p solador-wire --locked
/// ```
///
/// Write straight to the path below: a capture that lands anywhere else makes
/// this test silently return instead of failing (#144). `<agent-host>` is the
/// address of any host running `agent/`.
///
/// If this then fails, the committed `snapshot.json` is wrong — fix the types
/// or the fixture, not the test.
#[test]
fn live_capture_deserialises_when_present() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/snapshot-live.json"
    );
    let Ok(raw) = std::fs::read_to_string(path) else {
        return;
    };
    let s: Snapshot = serde_json::from_str(&raw).expect("live agent JSON must deserialise");
    assert!(!s.cpu.core_usages.is_empty());
}

/// The agent omits `fstype` entirely when a volume has none, rather than
/// emitting `"fstype": null`. That is wire behaviour, not a formatting detail:
/// this crate is the single definition of the contract, so dropping
/// `skip_serializing_if` here would silently change what every agent sends.
#[test]
fn a_volume_without_fstype_omits_the_key_rather_than_emitting_null() {
    let absent = wire::Volume {
        mount: "/x".into(),
        used_gb: 1.0,
        total_gb: 2.0,
        fstype: None,
    };
    let json = serde_json::to_string(&absent).unwrap();
    assert!(
        !json.contains("fstype"),
        "fstype must be omitted, got {json}"
    );

    let present = wire::Volume {
        mount: "/y".into(),
        used_gb: 1.0,
        total_gb: 2.0,
        fstype: Some("ext4".into()),
    };
    assert!(serde_json::to_string(&present)
        .unwrap()
        .contains(r#""fstype":"ext4""#));
}

/// "Does this host have a GPU" now has ONE definition, shared by the agent that
/// produces the data and the app that decides between a number and an em dash.
#[test]
fn gpu_absence_is_one_definition_shared_by_producer_and_consumer() {
    assert!(!Gpu::zeros().is_present(), "an all-zero GPU is absent");
    assert!(!Gpu::unknown().is_present(), "so is an unmeasured one");

    // A real GPU sitting idle reports usage 0.0 and must still count as present
    // — it renders "0%", not an em dash. VRAM capacity is the discriminator.
    let idle = Gpu {
        usage: Some(0.0),
        vram_used_gb: Some(0.5),
        vram_total_gb: Some(24.0),
        unified_memory: None,
    };
    assert!(idle.is_present());
}

/// `unknown()` omits everything; `zeros()` sends three zeros. Both read as
/// absent, which is what carries a mixed fleet through the #183 rollout — but
/// they are NOT the same payload, and a producer that swaps one for the other
/// is changing what it sends.
#[test]
fn an_unknown_gpu_serialises_to_nothing_while_the_old_zeros_still_serialise() {
    let unknown = serde_json::to_value(Gpu::unknown()).unwrap();
    assert!(
        unknown.as_object().unwrap().is_empty(),
        "an unmeasured GPU claims nothing, got {unknown}"
    );

    let zeros = serde_json::to_value(Gpu::zeros()).unwrap();
    assert_eq!(zeros["usage"], 0.0);
    assert_eq!(zeros["vramTotalGB"], 0.0);
    assert_ne!(Gpu::unknown(), Gpu::zeros());
}

/// #378's version signal, on the decode side. Every agent on the wire before
/// that fix omits `cpuCores`, and the *only* correct reading of that payload is
/// "this producer did not answer" — which is what the committed fixture, an
/// unmodified pre-#378 sample, must decode to.
///
/// `cpuPercent` still lands, because it is still sent. The point is that the
/// two are separate answers: one present and unusable, one absent and honest.
#[test]
fn a_pre_378_agents_process_row_has_no_core_count() {
    let s: Snapshot = serde_json::from_str(FIXTURE).unwrap();
    let cargo = &s.processes[0];

    assert_eq!(cargo.cpu_percent, 184.0, "the old key still decodes");
    assert_eq!(
        cargo.cpu_cores, None,
        "an omitted cpuCores is unknown, never derived from cpuPercent"
    );
    assert!(
        s.processes.iter().all(|p| p.cpu_cores.is_none()),
        "one absent key means the whole payload predates #378"
    );
}

/// The other direction, and the rule that makes the signal readable: a producer
/// with no answer OMITS the key. `"cpuCores": null` would decode to the same
/// `None` here, but it is a different payload — and a stricter consumer than
/// this crate may not tolerate it. Same pair, same reason, as `Volume::fstype`.
#[test]
fn a_process_without_a_core_count_omits_the_key_rather_than_emitting_null() {
    let unknown = wire::Process {
        pid: 1,
        name: "sqlservr".into(),
        cpu_percent: 210.8,
        cpu_cores: None,
        memory_mb: 1900.0,
    };
    let json = serde_json::to_value(&unknown).unwrap();
    assert!(
        !json.as_object().unwrap().contains_key("cpuCores"),
        "cpuCores must be omitted, got {json}"
    );
    assert_eq!(json["cpuPercent"], 210.8, "the old key is still emitted");

    // …and it survives the round trip as the unknown it was, rather than
    // reappearing as a zero.
    let again: wire::Process = serde_json::from_value(json).unwrap();
    assert_eq!(again, unknown);
}

/// `from_cpu_percent` is the one place the two CPU keys are derived from each
/// other, so they cannot disagree — and it is a unit conversion, not a
/// correction: a saturated core is `1.0`, four of them are `4.0`, and 3.55% of
/// one core is the `0.0355` that used to reach the panel as `210.8`.
#[test]
fn from_cpu_percent_fills_both_keys_from_one_reading() {
    let four = wire::Process::from_cpu_percent(1, "builder".into(), 400.0, 800.0);
    assert_eq!(four.cpu_percent, 400.0);
    assert_eq!(four.cpu_cores, Some(4.0));

    let sliver = wire::Process::from_cpu_percent(2, "sqlservr".into(), 3.55, 1900.0);
    assert_eq!(sliver.cpu_cores, Some(0.0355));

    // A measured zero is a reading, exactly as everywhere else in this
    // contract: an idle process is `Some(0.0)`, never the absent key above.
    let idle = wire::Process::from_cpu_percent(3, "sleeper".into(), 0.0, 4.0);
    assert_eq!(idle.cpu_cores, Some(0.0));

    let json = serde_json::to_value(&four).unwrap();
    assert_eq!(json["cpuCores"], 4.0);
    assert_eq!(json["cpuPercent"], 400.0);
    let again: wire::Process = serde_json::from_value(json).unwrap();
    assert_eq!(again, four, "a present core count survives a round trip");
}

#[test]
fn deserialises_the_agents_container_list() {
    let cs: Vec<Container> =
        serde_json::from_str(CONTAINERS_FIXTURE).expect("agent JSON must deserialise");
    assert_eq!(cs.len(), 3);

    assert_eq!(cs[0].name, "llm");
    assert_eq!(cs[0].status_text, "Up 2 days");
    assert!(cs[0].is_running);
    assert_eq!(cs[0].runtime, "podman");
    assert_eq!(cs[0].image.as_deref(), Some("llama-swap:latest"));

    assert!(
        !cs[1].is_running,
        "an exited container must not read running"
    );
    assert_eq!(cs[1].runtime, "docker");

    // tart VMs have no image, and the agent sends the key as JSON null.
    assert_eq!(cs[2].runtime, "tart");
    assert!(cs[2].image.is_none());
}

/// The mirror image of `a_volume_without_fstype_omits_the_key_rather_than_
/// emitting_null`: `agent/src/containers.rs` has no `skip_serializing_if` on
/// `image`, and its `container_serializes_to_exact_wire_keys` test asserts the
/// key survives as null. Adding `skip_serializing_if` here would silently
/// change the contract in the opposite direction.
#[test]
fn an_imageless_container_emits_a_null_image_rather_than_omitting_the_key() {
    let vm = Container {
        name: "build-runner".into(),
        status_text: "running".into(),
        is_running: true,
        runtime: "tart".into(),
        image: None,
    };
    let json = serde_json::to_value(&vm).unwrap();
    assert!(
        json.as_object().unwrap().contains_key("image"),
        "image key must be present, got {json}"
    );
    assert!(json["image"].is_null(), "image must be null, got {json}");
}

/// Why `runtime` is a `String` and not an enum. A future agent that learns a
/// fourth runtime must not break the *whole* list's decode for an app that
/// hasn't shipped yet — the unknown label arrives intact and renders as itself.
#[test]
fn an_unknown_runtime_label_decodes_instead_of_failing_the_whole_list() {
    let json = r#"[
        { "name": "ci", "statusText": "Up 1 hour", "isRunning": true, "runtime": "containerd", "image": null }
    ]"#;
    let cs: Vec<Container> = serde_json::from_str(json).expect("unknown runtime must decode");
    assert_eq!(cs[0].runtime, "containerd");
}

/// A host with no containers at all serves `[]`. That is a legitimate answer,
/// not skew — it must never surface as `DecodeFailed`.
#[test]
fn an_empty_container_list_is_not_a_decode_failure() {
    let cs: Vec<Container> = serde_json::from_str("[]").expect("empty list must decode");
    assert!(cs.is_empty());
}

#[test]
fn deserialises_the_agents_health_payload() {
    let h: Health = serde_json::from_str(HEALTH_FIXTURE).expect("agent JSON must deserialise");
    assert_eq!(h.status, "ok");
    assert_eq!(h.hostname, "ubu-01");
    assert_eq!(h.version.as_deref(), Some("0.4.0"));
    assert_eq!(h.sample_age_seconds, Some(2));
    assert_eq!(h.sampler_stale, Some(false));
}

/// An agent built outside a full git checkout cannot name itself and omits
/// `version` entirely (#390). That decodes as `None` — never a decode failure,
/// and never a fabricated string the cockpit would render as a real version.
/// The round trip must omit it again rather than emitting `"version": null`:
/// a null is a claim, an absent key is the absence of one.
#[test]
fn health_without_a_version_decodes_as_none_and_re_encodes_as_an_absent_key() {
    let json = r#"{ "status": "ok", "hostname": "dev-box", "sampleAgeSeconds": 1, "samplerStale": false }"#;
    let h: Health = serde_json::from_str(json).expect("an unversioned agent must decode");
    assert!(h.version.is_none());

    let back = serde_json::to_value(&h).expect("re-encodes");
    assert!(
        !back.as_object().expect("an object").contains_key("version"),
        "None must omit the key, not null it: {back}"
    );
}

/// `sampleAgeSeconds`/`samplerStale` arrived in #35; an agent that predates the
/// redeploy omits them. Decoding must yield `None` — the same tolerance the
/// The original `HealthInfo` gives them (`Int?`/`Bool?`) — never a decode failure and
/// never a fabricated `0`/`false`, which would read as a healthy fresh sampler.
#[test]
fn health_from_a_pre_35_agent_decodes_with_none_sampler_fields() {
    let json = r#"{ "status": "ok", "hostname": "old-host", "version": "0.1.0" }"#;
    let h: Health = serde_json::from_str(json).expect("older agent payload must decode");
    assert_eq!(h.hostname, "old-host");
    assert!(h.sample_age_seconds.is_none());
    assert!(h.sampler_stale.is_none());
}

/// Whole-value round trips, for the same reason
/// `round_tripping_through_json_preserves_the_snapshot` compares whole
/// `Snapshot`s: a field that serialised lossily (or under the wrong key) would
/// otherwise survive behind a hand-picked assertion.
#[test]
fn round_tripping_through_json_preserves_containers_and_health() {
    let cs: Vec<Container> = serde_json::from_str(CONTAINERS_FIXTURE).unwrap();
    let again: Vec<Container> = serde_json::from_str(&serde_json::to_string(&cs).unwrap())
        .expect("re-read own container output");
    assert_eq!(cs, again);

    let h: Health = serde_json::from_str(HEALTH_FIXTURE).unwrap();
    let again: Health = serde_json::from_str(&serde_json::to_string(&h).unwrap())
        .expect("re-read own health output");
    assert_eq!(h, again);
}
/// A Mac agent's snapshot (#544): `memory.pressureLevel` present. A snapshot
/// without the key (every other fixture here, and every agent predating the
/// field) decodes it as unknown, and an unknown re-encodes as an omitted key.
const MAC_FIXTURE: &str = include_str!("fixtures/snapshot-mac.json");

#[test]
fn the_mac_fixture_carries_a_pressure_level_and_the_others_do_not() {
    let mac: Snapshot = serde_json::from_str(MAC_FIXTURE).unwrap();
    assert_eq!(mac.memory.pressure_level, Some(0));
    // The percentage is a different claim and is not filled from the level.
    assert_eq!(mac.memory.pressure, None);
    for fixture in [FIXTURE, UNKNOWNS_FIXTURE] {
        let s: Snapshot = serde_json::from_str(fixture).unwrap();
        assert_eq!(s.memory.pressure_level, None);
        let v = serde_json::to_value(&s).unwrap();
        assert!(!v["memory"]
            .as_object()
            .unwrap()
            .contains_key("pressureLevel"));
    }
    let v = serde_json::to_value(&mac).unwrap();
    assert_eq!(v["memory"]["pressureLevel"], 0);
}

/// The wire crate's copy of the Mac fixture must not drift from the shared one.
#[test]
fn the_local_mac_fixture_is_byte_identical_to_the_shared_one() {
    let shared_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/snapshot_mac.json"
    );
    let shared = std::fs::read_to_string(shared_path)
        .unwrap_or_else(|e| panic!("read shared mac fixture {shared_path}: {e}"));
    assert_eq!(
        shared, MAC_FIXTURE,
        "crates/wire/tests/fixtures/snapshot-mac.json has drifted from \
         tests/fixtures/snapshot_mac.json — copy the shared one over it"
    );
}

use wire::{PlanMoney, PlanReading, PlanReport, PlanSpend, PlanWindow, Plans};

fn one_plan() -> Plans {
    Plans {
        plans: vec![PlanReport {
            provider: "claude".into(),
            fingerprint: Some("a".repeat(64)),
            interval_seconds: 300,
            reading: Some(PlanReading {
                age_seconds: 12,
                plan: Some("Ultra".into()),
                windows: vec![PlanWindow {
                    span_minutes: Some(300),
                    slot: Some("primary".into()),
                    scope: Some("Fable".into()),
                    used_percent: 42.5,
                    resets_at: Some(1_792_850_000),
                }],
                spend: Some(PlanSpend {
                    used: Some(PlanMoney {
                        minor: 1_250,
                        exponent: 2,
                        currency: Some("USD".into()),
                    }),
                    limit: None,
                    stated_percent: Some(12.5),
                    enabled: Some(true),
                }),
            }),
            status_line: Some(PlanReading::default()),
            error: Some("rate-limited".into()),
        }],
    }
}

#[test]
fn absent_plan_fields_are_omitted_never_null() {
    let bare = Plans {
        plans: vec![PlanReport {
            provider: "codex".into(),
            fingerprint: None,
            interval_seconds: 60,
            reading: Some(PlanReading {
                age_seconds: 0,
                plan: None,
                windows: vec![PlanWindow {
                    span_minutes: None,
                    slot: None,
                    scope: None,
                    used_percent: 0.0,
                    resets_at: None,
                }],
                spend: Some(PlanSpend::default()),
            }),
            status_line: None,
            error: None,
        }],
    };
    let text = serde_json::to_string(&bare).unwrap();
    assert!(!text.contains("null"), "no null on the wire: {text}");
    let v = serde_json::to_value(&bare).unwrap();
    let report = v["plans"][0].as_object().unwrap();
    for key in ["fingerprint", "statusLine", "error"] {
        assert!(!report.contains_key(key), "{key} must be omitted");
    }
    let w = v["plans"][0]["reading"]["windows"][0].as_object().unwrap();
    assert_eq!(w["usedPercent"], 0.0, "a measured zero stays on the wire");
    for key in ["spanMinutes", "slot", "scope", "resetsAt"] {
        assert!(!w.contains_key(key), "{key} must be omitted");
    }
    assert!(v["plans"][0]["reading"]["spend"]
        .as_object()
        .unwrap()
        .is_empty());
    let back: Plans = serde_json::from_str(&text).unwrap();
    assert_eq!(back, bare);
}

#[test]
fn the_plan_keys_are_spelled_as_documented() {
    let v = serde_json::to_value(one_plan()).unwrap();
    let report = &v["plans"][0];
    for key in [
        "provider",
        "fingerprint",
        "intervalSeconds",
        "reading",
        "statusLine",
        "error",
    ] {
        assert!(report.get(key).is_some(), "report key {key}");
    }
    let reading = &report["reading"];
    for key in ["ageSeconds", "plan", "windows", "spend"] {
        assert!(reading.get(key).is_some(), "reading key {key}");
    }
    let w = &reading["windows"][0];
    for key in ["spanMinutes", "slot", "scope", "usedPercent", "resetsAt"] {
        assert!(w.get(key).is_some(), "window key {key}");
    }
    let spend = &reading["spend"];
    for key in ["used", "statedPercent", "enabled"] {
        assert!(spend.get(key).is_some(), "spend key {key}");
    }
    for key in ["minor", "exponent", "currency"] {
        assert!(spend["used"].get(key).is_some(), "money key {key}");
    }
}

#[test]
fn a_plans_payload_with_no_plans_key_decodes_to_none_of_them() {
    let plans: Plans = serde_json::from_str("{}").unwrap();
    assert!(plans.plans.is_empty());
}
