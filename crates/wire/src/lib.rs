//! The Solador agent's JSON contract.
//!
//! One definition, serialised by the agent and deserialised by the app. That
//! is the point: the original app defines these types a second time, which is
//! why `HostMetricsError.decodeFailed` exists ("agent/app version skew").
//! Field names mirror the agent sources exactly — `agent/src/metrics.rs` for
//! [`Snapshot`], `agent/src/containers.rs` for [`Container`], and the `json!`
//! literal in `agent/src/server.rs::health_handler` for [`Health`].
//! [`Plans`] is the one payload with no endpoint behind it yet: the shape a
//! host will report Claude and Codex plan limits in.
//!
//! # Unknown is representable
//!
//! Every field a producer may be unable to measure — [`Memory::pressure`],
//! [`Memory::pressure_level`], [`Cpu::thermal_state`], the [`Gpu`] fields, the [`Disk`] and [`Network`]
//! rates — is an `Option` carrying [`Volume::fstype`]'s exact serde pair:
//! `#[serde(default)]` so an absent key decodes to `None` rather than failing,
//! and `skip_serializing_if = "Option::is_none"` so an unknown is *omitted*
//! rather than emitted as `null`. `Some(0.0)` therefore means measured zero —
//! an idle disk, a cool CPU — and `None` means nobody measured it. Consumers
//! render the two differently: a number and an em dash.
//!
//! **The limit:** this only stops the *contract* fabricating. Agents predating
//! #183 hardcode `pressure: 0.0` and `thermalState: 0` for figures Linux never
//! measures, and those literals decode here as `Some(0.0)`/`Some(0)` —
//! indistinguishable from a real reading, because on the wire they *are* one.
//! That fabrication can only die at the source, which is what #183 does; until
//! that agent is rolled out, a remote card can still paint a green
//! `Pressure: 0%`. Nothing on this side can tell.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub timestamp: String,
    pub cpu: Cpu,
    pub memory: Memory,
    /// `default` only, deliberately without `skip_serializing_if`: an agent
    /// that measures no rates at all may omit the whole object rather than
    /// sending one with both keys missing, and that must decode as unknown
    /// rather than fail. Same one-sided tolerance [`Container::image`] has —
    /// it adds nothing to what this contract *emits*.
    #[serde(default)]
    pub disk: Disk,
    /// Optional for the same reason as [`Snapshot::disk`].
    #[serde(default)]
    pub network: Network,
    /// Optional for the same reason as [`Snapshot::disk`]: a host with no
    /// adapter may omit the object outright. An omitted `gpu` and a
    /// [`Gpu::unknown`] are the same value, so [`Gpu::is_present`] reads both
    /// as "no GPU".
    #[serde(default)]
    pub gpu: Gpu,
    #[serde(default)]
    pub battery: Option<Battery>,
    #[serde(default)]
    pub volumes: Vec<Volume>,
    #[serde(default)]
    pub processes: Vec<Process>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Cpu {
    #[serde(rename = "totalUsage")]
    pub total_usage: f64,
    #[serde(rename = "coreUsages")]
    pub core_usages: Vec<f64>,
    pub model: String,
    /// The thermal pressure level, 0–3. `None` where the platform exposes no
    /// thermal source at all — Linux is that platform, which is why every
    /// pre-#183 agent sends a hardcoded `0` here and every remote card reads
    /// "Normal". See the module docs for why this side cannot undo that.
    #[serde(
        default,
        rename = "thermalState",
        skip_serializing_if = "Option::is_none"
    )]
    pub thermal_state: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Memory {
    #[serde(rename = "usedGB")]
    pub used_gb: f64,
    #[serde(rename = "totalGB")]
    pub total_gb: f64,
    #[serde(rename = "swapUsedGB")]
    pub swap_used_gb: f64,
    /// Memory pressure 0–100. `None` where the platform has no such figure —
    /// Linux again, and macOS's own is derived from mach page counts that
    /// `sysinfo` does not expose. A defaulted `0` paints a permanently green
    /// pressure badge, which is the fabrication this `Option` exists to stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressure: Option<f64>,
    /// The kernel's memory-pressure level (#544): `0` normal, `1` warning,
    /// `2` critical. `None` where the platform reports none (Linux, Windows) or
    /// from an agent predating the field; the absent key is the whole version
    /// check. `pressure` is not filled from it: the level and a free
    /// percentage are different claims.
    #[serde(
        default,
        rename = "pressureLevel",
        skip_serializing_if = "Option::is_none"
    )]
    pub pressure_level: Option<i64>,
}

/// Disk I/O rates. Both `None` before a producer has two cumulative readings to
/// diff — a rate is a delta, and the first sample has nothing to subtract from.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Disk {
    #[serde(default, rename = "readMBps", skip_serializing_if = "Option::is_none")]
    pub read_mbps: Option<f64>,
    #[serde(default, rename = "writeMBps", skip_serializing_if = "Option::is_none")]
    pub write_mbps: Option<f64>,
}

/// Network rates. `None` for the same reason as [`Disk`]'s.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Network {
    #[serde(
        default,
        rename = "downloadMBps",
        skip_serializing_if = "Option::is_none"
    )]
    pub download_mbps: Option<f64>,
    #[serde(
        default,
        rename = "uploadMBps",
        skip_serializing_if = "Option::is_none"
    )]
    pub upload_mbps: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Gpu {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<f64>,
    #[serde(
        default,
        rename = "vramUsedGB",
        skip_serializing_if = "Option::is_none"
    )]
    pub vram_used_gb: Option<f64>,
    #[serde(
        default,
        rename = "vramTotalGB",
        skip_serializing_if = "Option::is_none"
    )]
    pub vram_total_gb: Option<f64>,
    /// Whether `vramUsedGB` / `vramTotalGB` describe a pool the GPU shares with
    /// the CPU (Apple Silicon's unified memory: the GPU's resident share of
    /// system RAM, against all of RAM) rather than memory of its own. `false`
    /// where the producer read a dedicated pool. Omitted where it cannot say —
    /// and by every agent predating the key, so the absent key is the whole
    /// version check (#378's precedent): a consumer labels it plain VRAM rather
    /// than guessing from the numbers.
    #[serde(
        default,
        rename = "unifiedMemory",
        skip_serializing_if = "Option::is_none"
    )]
    pub unified_memory: Option<bool>,
}

impl Gpu {
    /// A GPU nobody measured: every field absent, so nothing about it is
    /// serialised at all. This is what a producer with no portable GPU read
    /// should emit — [`is_present`](Self::is_present) reads it as "no GPU" and
    /// the view-model renders "—".
    ///
    /// Identical to `Gpu::default()`, named so a call site says which of the
    /// two empty-looking GPUs it means.
    pub fn unknown() -> Self {
        Gpu::default()
    }

    /// The all-zero GPU **agents before #183 emit** when a host has no portable
    /// GPU metrics source: `usage`, `vramUsedGB` and `vramTotalGB` all present
    /// and all `0.0`.
    ///
    /// Kept because that payload is still on the wire and this crate has to be
    /// able to express (and test) it — not because it is what a producer should
    /// send. New producers want [`unknown`](Self::unknown), which omits the
    /// keys instead of claiming a measurement of zero.
    pub fn zeros() -> Self {
        Gpu {
            usage: Some(0.0),
            vram_used_gb: Some(0.0),
            vram_total_gb: Some(0.0),
            unified_memory: None,
        }
    }

    /// Whether this host actually reports a GPU.
    ///
    /// VRAM capacity is the discriminator, not `usage`: a real GPU sitting idle
    /// reports `usage == 0.0` and must still render as `0%`, while a host with
    /// no adapter reports zeros (or, post-#183, nothing) and must render as
    /// unknown. Consumers deciding "number or em dash" should ask this, never
    /// re-derive it.
    ///
    /// Absent capacity and a capacity of zero are the same answer here — which
    /// is what keeps [`zeros`](Self::zeros) and [`unknown`](Self::unknown) both
    /// reading as absent across the #183 rollout.
    pub fn is_present(&self) -> bool {
        self.vram_total_gb.is_some_and(|total| total > 0.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Battery {
    pub level: f64,
    #[serde(rename = "isCharging")]
    pub is_charging: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Volume {
    pub mount: String,
    #[serde(rename = "usedGB")]
    pub used_gb: f64,
    #[serde(rename = "totalGB")]
    pub total_gb: f64,
    // `default` for lenient decoding, `skip_serializing_if` to preserve the
    // agent's wire behaviour: a volume with no fstype OMITS the key rather than
    // emitting `"fstype": null`. Dropping either half is a wire change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fstype: Option<String>,
}

impl Volume {
    /// How full this volume is, 0–100.
    ///
    /// `None` when it reports no capacity: a share of nothing is not zero
    /// percent, it is unanswerable, and the old `0.0` painted a volume nobody
    /// could measure as a comfortably empty green bar. Same rule as every other
    /// unknown in this contract — the caller renders "—".
    pub fn percent_used(&self) -> Option<f64> {
        (self.total_gb > 0.0).then(|| self.used_gb / self.total_gb * 100.0)
    }
}

/// One row of `processes[]` — the union of the top-N by CPU and the top-N by
/// memory, as `GET /v1/snapshot` reports it.
///
/// # Two CPU keys, and only one of them is a unit a reader can act on
///
/// `cpuPercent` is sysinfo's convention: **percent of one core**, so a program
/// saturating four cores reads `400`. Beside a machine-wide `totalUsage` that
/// looks like the same kind of number and is not, that is unreadable — which is
/// why [`cpu_cores`](Self::cpu_cores) exists and is what a consumer renders
/// (#378).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Process {
    pub pid: i64,
    pub name: String,
    /// Percent of **one core**, over the window the producer sampled it.
    ///
    /// Kept on the wire, and kept meaning exactly what it has always meant: a
    /// key this contract already emits is not silently redefined. #378 changed
    /// what the agent *puts* here on Linux; it did not change the unit.
    #[serde(rename = "cpuPercent")]
    pub cpu_percent: f64,
    /// How many cores this process is using — `cpuPercent / 100`, and the
    /// field a consumer should render.
    ///
    /// **The absent key is the version signal, and the only one there is.**
    /// Agents predating #378 do not send it, and on Linux their `cpuPercent`
    /// is inflated by the ratio between the sampler's two cadences: a
    /// 60-second numerator over a 1-second denominator, measured at 210.8% for
    /// a process genuinely using 3.55% of one core. So `None` renders as `—`.
    /// Deriving a core count from that agent's `cpuPercent` would launder the
    /// exact number this field was added to replace, and asking `/v1/health`
    /// for a version would add a request to answer a question the missing key
    /// already answers — fail-closed, for free.
    ///
    /// `default` for lenient decoding, `skip_serializing_if` so a producer
    /// that cannot answer OMITS the key rather than sending `"cpuCores": null`
    /// — the same pair, for the same reason, as [`Volume::fstype`].
    #[serde(rename = "cpuCores", default, skip_serializing_if = "Option::is_none")]
    pub cpu_cores: Option<f64>,
    #[serde(rename = "memoryMB")]
    pub memory_mb: f64,
}

impl Process {
    /// Build a row from a CPU reading in sysinfo's percent-of-one-core, filling
    /// both CPU keys from it.
    ///
    /// The one place the two are derived from each other, so they cannot
    /// disagree — and it is a **unit conversion, never a correction**. The
    /// percent handed in is already measured over the window it is reported
    /// for; a producer that has to scale a reading to make it true has the bug
    /// #378 fixed structurally, and a constant here would only hide it.
    #[must_use]
    pub fn from_cpu_percent(pid: i64, name: String, cpu_percent: f64, memory_mb: f64) -> Self {
        Process {
            pid,
            name,
            cpu_percent,
            cpu_cores: Some(cpu_percent / 100.0),
            memory_mb,
        }
    }
}

/// One container or VM from `GET /v1/containers`.
///
/// Keys are copied from the `#[serde(rename)]` attributes on
/// `agent/src/containers.rs::Container` and match the original `ContainerInfo`
/// decoder (`ContainerInfo`) key for key.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Container {
    pub name: String,
    #[serde(rename = "statusText")]
    pub status_text: String,
    #[serde(rename = "isRunning")]
    pub is_running: bool,
    /// One of `"docker"`, `"podman"`, `"tart"`. Deliberately the agent's
    /// `String` rather than an enum: a runtime added agent-side would then
    /// fail the whole list's decode instead of arriving as an unknown label.
    pub runtime: String,
    /// Image reference; `null` for tart VMs.
    ///
    /// Note the asymmetry with [`Volume::fstype`]: the agent has no
    /// `skip_serializing_if` here, so an imageless container emits
    /// `"image": null` rather than omitting the key (pinned by
    /// `container_serializes_to_exact_wire_keys` in `agent/src/containers.rs`).
    /// `default` only adds decode tolerance; it must not gain a
    /// `skip_serializing_if`, which would change what this contract emits.
    #[serde(default)]
    pub image: Option<String>,
}

/// The `GET /v1/health` payload — the Settings "Test" probe.
///
/// Keys are copied from the `json!` literal in
/// `agent/src/server.rs::health_handler` and match the original `HealthInfo`
/// decoder (`RemoteHostMetricsService`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Health {
    /// `"ok"`, or `"degraded"` when the agent's sampler has gone stale and is
    /// therefore serving frozen numbers.
    pub status: String,
    pub hostname: String,
    /// The agent's own version — a release's CalVer (`YYYY.M.N`, the
    /// `agent-v<version>` tag it was built from, #472), or, for a **source
    /// build**, `<base>+dev.<k>.g<sha>`: the highest reachable `agent-v*` tag
    /// (before one exists, the last combined release) plus the commits since it
    /// and HEAD's short commit (#490). The `+dev` suffix is how a source build
    /// never claims to be a release, so a consumer that compares this against a
    /// release must treat it as "not comparable", never parse it as a CalVer;
    /// the cockpit's Settings row prints it verbatim as `v{version}`.
    ///
    /// **Omitted** by an agent that cannot name itself (#390): one built
    /// outside a full git checkout, where `scripts/get-version-info.sh` cannot
    /// count the commits since its base. Every published binary carries one; a
    /// `cargo build` from a shallow clone does not, and the agent omits the key
    /// rather than serving `agent/Cargo.toml`'s wire-contract number as a
    /// stand-in.
    ///
    /// Optional in both directions, like every other unmeasured field here: an
    /// absent key decodes to `None`, and `None` re-encodes as an omitted key —
    /// never `null`. Agents predating #390 always send it, so nothing about
    /// decoding an older payload changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Optional because agents older than #35 don't send it — same tolerance
    /// The original decoder gives it (`let sampleAgeSeconds: Int?`). An older
    /// agent must decode, not fail.
    #[serde(default, rename = "sampleAgeSeconds")]
    pub sample_age_seconds: Option<u64>,
    /// Optional for the same reason as [`Health::sample_age_seconds`].
    #[serde(default, rename = "samplerStale")]
    pub sampler_stale: Option<bool>,
}

/// The plan-limits payload: the Claude and Codex subscription limits a host
/// reports for the people signed in on it. Not part of the host snapshot.
///
/// Every `Option` below carries the same `default` + `skip_serializing_if` pair
/// as [`Volume::fstype`]: unknown is an omitted key, never `null` and never `0`.
/// The one identity on the wire is [`PlanReport::fingerprint`], a one-way hash;
/// no token, account ID, organization ID or email is ever part of this payload.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Plans {
    /// One report per provider the host reads. Empty when it reads none.
    #[serde(default)]
    pub plans: Vec<PlanReport>,
}

/// One provider's plan limits as a host knows them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlanReport {
    /// `"claude"` or `"codex"`. A provider this build does not know is skipped
    /// by the reader, not treated as an error.
    pub provider: String,
    /// A one-way fingerprint of the subscription the figures belong to: 64
    /// lowercase hex characters. Absent when the host could not tell whose
    /// subscription it read. Anything that is not 64 lowercase hex characters
    /// is read as absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// How often the host reads, in seconds. A reading counts as current for
    /// twice this long, so the reader bounds it.
    #[serde(rename = "intervalSeconds")]
    pub interval_seconds: u64,
    /// The latest plan read from the service, when the host has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<PlanReading>,
    /// Claude Code's status-line limits (windows only), when the host has them.
    #[serde(
        default,
        rename = "statusLine",
        skip_serializing_if = "Option::is_none"
    )]
    pub status_line: Option<PlanReading>,
    /// Why the last read failed, as one fixed word (`"rate-limited"`,
    /// `"http-status 503"`, ...). Never a detail string, a URL or a token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One set of figures and how old it is.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PlanReading {
    /// Seconds between the host taking the figures and the host sending them.
    /// The reader subtracts it from its own clock, so the two clocks never
    /// need to agree.
    #[serde(rename = "ageSeconds")]
    pub age_seconds: u64,
    /// The plan's name as the owning program displays it (`"Ultra"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// The limit windows in the order the service presents them. At most 32 are
    /// read.
    #[serde(default)]
    pub windows: Vec<PlanWindow>,
    /// A spend against a cap, when the plan has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend: Option<PlanSpend>,
}

/// One limit window.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlanWindow {
    /// The window's length in whole minutes (300 is the 5-hour session, 10080
    /// the week). Absent when the service stated none; then `slot` says which
    /// window it is.
    #[serde(
        default,
        rename = "spanMinutes",
        skip_serializing_if = "Option::is_none"
    )]
    pub span_minutes: Option<u32>,
    /// `"primary"` or `"secondary"`: Codex's window slot, sent when the length
    /// is unstated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    /// The model the window is scoped to, or absent for a whole-plan window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Utilisation as a percentage of the allowance. Not clamped to 100: a
    /// service reporting 104 is saying something true.
    #[serde(rename = "usedPercent")]
    pub used_percent: f64,
    /// When the window resets, Unix seconds. Absent when not stated.
    #[serde(default, rename = "resetsAt", skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
}

/// A spend against a cap.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PlanSpend {
    /// What has been spent, when stated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<PlanMoney>,
    /// The cap, when stated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<PlanMoney>,
    /// The service's own percentage of the cap, when it stated one.
    #[serde(
        default,
        rename = "statedPercent",
        skip_serializing_if = "Option::is_none"
    )]
    pub stated_percent: Option<f64>,
    /// Whether spending past the plan's windows is switched on, when stated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// An amount of money: whole minor units at a stated exponent, so `50000` at
/// exponent `2` is 500.00.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlanMoney {
    /// Non-negative, in minor units.
    pub minor: i64,
    /// Decimal places, 0 to 6.
    pub exponent: u8,
    /// An ISO 4217 code (`"USD"`). Absent when none was stated: a bare amount,
    /// never dollars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
}
