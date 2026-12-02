//! Multi-source AI usage statistics collector across Codex, MAP, and Antigravity.
//!
//! Reads local session logs and ledgers incrementally, deduplicates overlapping
//! MAP-initiated Antigravity cascades, and aggregates token/cost/request totals by
//! day, hour, source, sub-channel, and model.

use chrono::{DateTime, Datelike, Duration as ChronoDuration, Local, NaiveDate, TimeZone, Timelike};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const QUOTA_REFRESH_INTERVAL: Duration = Duration::from_secs(300);

/// Primary AI tool source for a usage record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageSource {
    Codex,
    Map,
    Antigravity,
}

impl UsageSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Map => "MAP",
            Self::Antigravity => "Antigravity",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Map => "map",
            Self::Antigravity => "antigravity",
        }
    }
}

/// Time window selector for the detailed dashboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeRange {
    Today,
    Week,
    Month,
    All,
}

impl TimeRange {
    pub const ALL: [Self; 4] = [Self::Today, Self::Week, Self::Month, Self::All];

    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "今天",
            Self::Week => "本周 (7天)",
            Self::Month => "本月",
            Self::All => "全部历史",
        }
    }
}

/// Sort criteria for the per-model leaderboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelSort {
    TotalTokens,
    OutputTokens,
    Requests,
    Cost,
}

impl ModelSort {
    pub const ALL: [Self; 4] = [Self::TotalTokens, Self::OutputTokens, Self::Requests, Self::Cost];

    pub fn label(self) -> &'static str {
        match self {
            Self::TotalTokens => "按总 Token",
            Self::OutputTokens => "按输出 Token",
            Self::Requests => "按请求数",
            Self::Cost => "按估算费用",
        }
    }
}

/// Aggregated token, request, throughput, and estimated cost counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TokenTotals {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    pub thinking: u64,
    pub total: u64,
    pub requests: u64,
    pub unpriced_requests: u64,
    pub cost_usd: f64,
    pub ttft_ms_sum: u64,
    pub ttft_count: u64,
    pub streaming_ms_sum: u64,
    pub timed_output_tokens: u64,
}

impl TokenTotals {
    /// Accumulates another counter set into `self`.
    pub fn add(&mut self, other: &Self) {
        self.input = self.input.saturating_add(other.input);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.output = self.output.saturating_add(other.output);
        self.thinking = self.thinking.saturating_add(other.thinking);
        self.total = self.total.saturating_add(other.total);
        self.requests = self.requests.saturating_add(other.requests);
        self.unpriced_requests = self.unpriced_requests.saturating_add(other.unpriced_requests);
        self.cost_usd += other.cost_usd;
        self.ttft_ms_sum = self.ttft_ms_sum.saturating_add(other.ttft_ms_sum);
        self.ttft_count = self.ttft_count.saturating_add(other.ttft_count);
        self.streaming_ms_sum = self.streaming_ms_sum.saturating_add(other.streaming_ms_sum);
        self.timed_output_tokens = self
            .timed_output_tokens
            .saturating_add(other.timed_output_tokens);
    }

    /// Approximate percentage of input/context served from prompt cache (0.0..=100.0).
    pub fn cache_hit_pct(&self) -> f64 {
        let denom = if self.input >= self.cache_read {
            self.input
        } else {
            self.input.saturating_add(self.cache_read)
        };
        if denom == 0 {
            0.0
        } else {
            ((self.cache_read as f64 / denom as f64) * 100.0).clamp(0.0, 100.0)
        }
    }

    /// Direct non-cached input tokens for composition bars.
    pub fn uncached_input(&self) -> u64 {
        if self.input >= self.cache_read {
            self.input - self.cache_read
        } else {
            self.input
        }
    }

    /// Average streaming throughput in output tokens/sec when duration telemetry exists.
    pub fn avg_tps(&self) -> Option<f64> {
        if self.streaming_ms_sum == 0 || self.timed_output_tokens == 0 {
            return None;
        }
        Some(self.timed_output_tokens as f64 / (self.streaming_ms_sum as f64 / 1000.0))
    }

    /// Average time to first token in seconds when TTFT telemetry exists.
    pub fn avg_ttft_sec(&self) -> Option<f64> {
        if self.ttft_count == 0 {
            return None;
        }
        Some((self.ttft_ms_sum as f64 / self.ttft_count as f64) / 1000.0)
    }
}

/// Fine-grained usage bucket keyed by local date, hour, source, subsource, and model.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageBucket {
    pub day: NaiveDate,
    pub hour: u8,
    pub source: UsageSource,
    pub subsource: String,
    pub model: String,
    pub totals: TokenTotals,
}

/// Per-session summary for recent high-usage session inspection.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionSummary {
    pub id: String,
    pub source: UsageSource,
    pub subsource: String,
    pub model: String,
    pub title: String,
    pub cwd: String,
    pub updated_ms: u64,
    pub totals: TokenTotals,
}

/// Live Codex 5-hour / weekly rate limit snapshot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CodexQuota {
    pub five_hour_remaining_pct: Option<f64>,
    pub five_hour_resets_at: Option<u64>,
    pub weekly_remaining_pct: Option<f64>,
    pub weekly_resets_at: Option<u64>,
    pub plan_type: Option<String>,
}

/// Antigravity subscription plan and credit summary from `token_usage_archive_v2.json`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AntigravityPlan {
    pub tier_name: String,
    pub prompt_available: Option<u64>,
    pub prompt_monthly: Option<u64>,
    pub flow_available: Option<u64>,
    pub flow_monthly: Option<u64>,
    pub total_cost_usd: f64,
    pub month_cost_usd: f64,
    pub exchange_rate_cny: Option<f64>,
}

/// Complete immutable snapshot published by the background collector.
#[derive(Clone, Debug)]
pub struct UsageSnapshot {
    pub generation: u64,
    pub updated_ms: u64,
    pub cny_rate: f64,
    pub buckets: Vec<UsageBucket>,
    pub sessions: Vec<SessionSummary>,
    pub codex_quota: Option<CodexQuota>,
    pub antigravity_plan: Option<AntigravityPlan>,
}

impl Default for UsageSnapshot {
    fn default() -> Self {
        Self {
            generation: 0,
            updated_ms: 0,
            cny_rate: 6.72,
            buckets: Vec::new(),
            sessions: Vec::new(),
            codex_quota: None,
            antigravity_plan: None,
        }
    }
}

/// Aggregated summary per primary source with optional sub-channels.
#[derive(Clone, Debug, Default)]
pub struct SourceSummary {
    pub totals: TokenTotals,
    pub subchannels: Vec<(String, TokenTotals)>,
}

/// Model leaderboard row for the selected window and filter.
#[derive(Clone, Debug)]
pub struct ModelRow {
    pub model: String,
    pub source: UsageSource,
    pub subsources: Vec<String>,
    pub totals: TokenTotals,
    pub share_pct: f64,
}

/// Single time-series column broken down by source across tokens, cost, and requests.
#[derive(Clone, Debug, Default)]
pub struct SeriesPoint {
    pub label: String,
    pub codex: u64,
    pub map: u64,
    pub antigravity: u64,
    pub total: u64,
    pub codex_cost: f64,
    pub map_cost: f64,
    pub antigravity_cost: f64,
    pub total_cost: f64,
    pub codex_reqs: u64,
    pub map_reqs: u64,
    pub antigravity_reqs: u64,
    pub total_reqs: u64,
}

/// Query result computed for a specific `(TimeRange, Option<UsageSource>, ModelSort)`.
#[derive(Clone, Debug)]
pub struct AggregatedView {
    pub grand_total: TokenTotals,
    pub prev_total: Option<u64>,
    pub active_days: usize,
    pub active_models: usize,
    pub by_source: [(UsageSource, SourceSummary); 3],
    pub models: Vec<ModelRow>,
    pub series: Vec<SeriesPoint>,
    pub sessions: Vec<SessionSummary>,
}

impl UsageSnapshot {
    /// Aggregates the snapshot for `range`, optional `source_filter`, and `sort`.
    pub fn aggregate(
        &self,
        today: NaiveDate,
        range: TimeRange,
        source_filter: Option<UsageSource>,
        sort: ModelSort,
    ) -> AggregatedView {
        let mut grand_total = TokenTotals::default();
        let mut prev_total_acc = 0u64;
        let mut has_prev_window = false;
        let mut active_days = HashSet::new();

        let mut source_totals = [TokenTotals::default(); 3];
        let mut sub_maps: [BTreeMap<String, TokenTotals>; 3] = Default::default();
        let mut model_map: HashMap<(UsageSource, String), (TokenTotals, BTreeMap<String, ()>)> =
            HashMap::new();

        // Pre-seed series buckets so charts keep stable axes even for quiet hours/days.
        let mut series_map: BTreeMap<String, SeriesPoint> = BTreeMap::new();
        let mut seed = |key: String| {
            series_map.entry(key.clone()).or_insert_with(|| SeriesPoint {
                label: key,
                ..Default::default()
            });
        };
        match range {
            TimeRange::Today => {
                for h in 0..24 {
                    seed(format!("{h:02}"));
                }
            }
            TimeRange::Week => {
                for offset in (0..7).rev() {
                    let d = today - ChronoDuration::days(offset);
                    seed(d.format("%m-%d").to_string());
                }
            }
            TimeRange::Month => {
                let first = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today);
                let mut d = first;
                while d <= today {
                    seed(d.format("%m-%d").to_string());
                    d += ChronoDuration::days(1);
                }
            }
            TimeRange::All => {}
        }

        let (start_day, prev_start, prev_end) = date_bounds(today, range);
        if prev_start.is_some() {
            has_prev_window = true;
        }

        for b in &self.buckets {
            if let (Some(ps), Some(pe)) = (prev_start, prev_end)
                && b.day >= ps
                && b.day <= pe
                && source_filter.is_none_or(|f| f == b.source)
            {
                prev_total_acc = prev_total_acc.saturating_add(b.totals.total);
            }

            if let Some(start) = start_day
                && (b.day < start || b.day > today)
            {
                continue;
            }
            let idx = source_index(b.source);
            source_totals[idx].add(&b.totals);
            sub_maps[idx]
                .entry(b.subsource.clone())
                .or_default()
                .add(&b.totals);

            if source_filter.is_some_and(|f| f != b.source) {
                continue;
            }

            grand_total.add(&b.totals);
            active_days.insert(b.day);

            let entry = model_map
                .entry((b.source, b.model.clone()))
                .or_insert_with(|| (TokenTotals::default(), BTreeMap::new()));
            entry.0.add(&b.totals);
            entry.1.insert(b.subsource.clone(), ());

            let series_key = match range {
                TimeRange::Today => format!("{:02}", b.hour.min(23)),
                TimeRange::Week | TimeRange::Month => b.day.format("%m-%d").to_string(),
                TimeRange::All => b.day.format("%Y-%m").to_string(),
            };
            let slot = series_map.entry(series_key.clone()).or_insert_with(|| SeriesPoint {
                label: series_key,
                ..Default::default()
            });
            match b.source {
                UsageSource::Codex => {
                    slot.codex = slot.codex.saturating_add(b.totals.total);
                    slot.codex_cost += b.totals.cost_usd;
                    slot.codex_reqs = slot.codex_reqs.saturating_add(b.totals.requests);
                }
                UsageSource::Map => {
                    slot.map = slot.map.saturating_add(b.totals.total);
                    slot.map_cost += b.totals.cost_usd;
                    slot.map_reqs = slot.map_reqs.saturating_add(b.totals.requests);
                }
                UsageSource::Antigravity => {
                    slot.antigravity = slot.antigravity.saturating_add(b.totals.total);
                    slot.antigravity_cost += b.totals.cost_usd;
                    slot.antigravity_reqs = slot.antigravity_reqs.saturating_add(b.totals.requests);
                }
            }
            slot.total = slot
                .codex
                .saturating_add(slot.map)
                .saturating_add(slot.antigravity);
            slot.total_cost = slot.codex_cost + slot.map_cost + slot.antigravity_cost;
            slot.total_reqs = slot
                .codex_reqs
                .saturating_add(slot.map_reqs)
                .saturating_add(slot.antigravity_reqs);
        }

        let mut models: Vec<ModelRow> = model_map
            .into_iter()
            .map(|((source, model), (totals, subs))| {
                let share_pct = if grand_total.total == 0 {
                    0.0
                } else {
                    (totals.total as f64 / grand_total.total as f64) * 100.0
                };
                ModelRow {
                    model,
                    source,
                    subsources: subs.into_keys().collect(),
                    totals,
                    share_pct,
                }
            })
            .collect();

        models.sort_by(|a, b| {
            let ord = match sort {
                ModelSort::TotalTokens => b.totals.total.cmp(&a.totals.total),
                ModelSort::OutputTokens => b.totals.output.cmp(&a.totals.output),
                ModelSort::Requests => b.totals.requests.cmp(&a.totals.requests),
                ModelSort::Cost => b
                    .totals
                    .cost_usd
                    .partial_cmp(&a.totals.cost_usd)
                    .unwrap_or(std::cmp::Ordering::Equal),
            };
            ord.then_with(|| a.model.cmp(&b.model))
        });

        let by_source = [
            (
                UsageSource::Codex,
                build_source_summary(source_totals[0], &sub_maps[0]),
            ),
            (
                UsageSource::Map,
                build_source_summary(source_totals[1], &sub_maps[1]),
            ),
            (
                UsageSource::Antigravity,
                build_source_summary(source_totals[2], &sub_maps[2]),
            ),
        ];

        let series: Vec<SeriesPoint> = series_map.into_values().collect();

        let sessions: Vec<SessionSummary> = self
            .sessions
            .iter()
            .filter(|s| source_filter.is_none_or(|f| f == s.source))
            .filter(|s| {
                start_day.is_none_or(|start| {
                    local_day_from_ms(s.updated_ms).is_some_and(|d| d >= start && d <= today)
                })
            })
            .take(16)
            .cloned()
            .collect();

        let active_models = models.len();
        AggregatedView {
            grand_total,
            prev_total: has_prev_window.then_some(prev_total_acc),
            active_days: active_days.len(),
            active_models,
            by_source,
            models,
            series,
            sessions,
        }
    }

    /// Serializes a lightweight summary payload for the notch `ai-workbench` tab.
    pub fn to_summary_json(&self, today: NaiveDate) -> Value {
        let day_view = self.aggregate(today, TimeRange::Today, None, ModelSort::TotalTokens);
        let week_view = self.aggregate(today, TimeRange::Week, None, ModelSort::TotalTokens);
        let month_view = self.aggregate(today, TimeRange::Month, None, ModelSort::TotalTokens);

        let top_models: Vec<Value> = day_view
            .models
            .iter()
            .take(3)
            .map(|m| {
                json!({
                    "model": m.model,
                    "source": m.source.key(),
                    "total": m.totals.total,
                })
            })
            .collect();

        json!({
            "generation": self.generation,
            "updatedAt": self.updated_ms,
            "cnyRate": self.cny_rate,
            "today": {
                "total": day_view.grand_total.total,
                "input": day_view.grand_total.input,
                "output": day_view.grand_total.output,
                "cacheRead": day_view.grand_total.cache_read,
                "requests": day_view.grand_total.requests,
                "costUsd": day_view.grand_total.cost_usd,
                "codex": day_view.by_source[0].1.totals.total,
                "map": day_view.by_source[1].1.totals.total,
                "antigravity": day_view.by_source[2].1.totals.total,
                "topModels": top_models,
            },
            "week": {
                "total": week_view.grand_total.total,
                "codex": week_view.by_source[0].1.totals.total,
                "map": week_view.by_source[1].1.totals.total,
                "antigravity": week_view.by_source[2].1.totals.total,
                "costUsd": week_view.grand_total.cost_usd,
            },
            "month": {
                "total": month_view.grand_total.total,
                "codex": month_view.by_source[0].1.totals.total,
                "map": month_view.by_source[1].1.totals.total,
                "antigravity": month_view.by_source[2].1.totals.total,
                "costUsd": month_view.grand_total.cost_usd,
            },
            "codexQuota": self.codex_quota.as_ref().map(|q| json!({
                "fiveHourRemainingPct": q.five_hour_remaining_pct,
                "weeklyRemainingPct": q.weekly_remaining_pct,
            })),
            "antigravityPlan": self.antigravity_plan.as_ref().map(|p| json!({
                "tierName": p.tier_name,
                "promptAvailable": p.prompt_available,
                "flowAvailable": p.flow_available,
                "monthCostUsd": p.month_cost_usd,
            })),
        })
    }
}

fn source_index(source: UsageSource) -> usize {
    match source {
        UsageSource::Codex => 0,
        UsageSource::Map => 1,
        UsageSource::Antigravity => 2,
    }
}

fn build_source_summary(
    totals: TokenTotals,
    subs: &BTreeMap<String, TokenTotals>,
) -> SourceSummary {
    let mut subchannels: Vec<(String, TokenTotals)> =
        subs.iter().map(|(k, v)| (k.clone(), *v)).collect();
    subchannels.sort_by(|a, b| b.1.total.cmp(&a.1.total).then_with(|| a.0.cmp(&b.0)));
    SourceSummary {
        totals,
        subchannels,
    }
}

fn date_bounds(today: NaiveDate, range: TimeRange) -> (Option<NaiveDate>, Option<NaiveDate>, Option<NaiveDate>) {
    match range {
        TimeRange::Today => {
            let yday = today - ChronoDuration::days(1);
            (Some(today), Some(yday), Some(yday))
        }
        TimeRange::Week => {
            let start = today - ChronoDuration::days(6);
            let prev_end = start - ChronoDuration::days(1);
            let prev_start = prev_end - ChronoDuration::days(6);
            (Some(start), Some(prev_start), Some(prev_end))
        }
        TimeRange::Month => {
            let start = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today);
            let prev_end = start - ChronoDuration::days(1);
            let prev_start =
                NaiveDate::from_ymd_opt(prev_end.year(), prev_end.month(), 1).unwrap_or(prev_end);
            (Some(start), Some(prev_start), Some(prev_end))
        }
        TimeRange::All => (None, None, None),
    }
}

/// Configurable file roots for testing and production collection.
#[derive(Clone, Debug)]
pub struct CollectorPaths {
    pub codex_home: PathBuf,
    pub map_db: PathBuf,
    pub antigravity_dir: PathBuf,
    pub antigravity_cli_dir: PathBuf,
    pub quota_script: Option<PathBuf>,
}

impl CollectorPaths {
    pub fn default_system() -> Self {
        let user_home = crate::home::home();
        let codex_home = std::env::var_os("CODEX_HOME")
            .filter(|v| !v.is_empty())
            .map_or_else(|| user_home.join(".codex"), PathBuf::from);
        let map_db = user_home
            .join("Library/Application Support")
            .join(crate::map_status::BUNDLE_ID)
            .join("monocode.db");
        let antigravity_dir = user_home.join(".gemini/antigravity");
        let antigravity_cli_dir = user_home.join(".gemini/antigravity-cli");
        let app_quota = crate::home::app_dir().join("mods/codex/quota.sh");
        let quota_script = app_quota.is_file().then_some(app_quota);
        Self {
            codex_home,
            map_db,
            antigravity_dir,
            antigravity_cli_dir,
            quota_script,
        }
    }
}

#[derive(Default)]
struct CachedCodexFile {
    modified: Option<SystemTime>,
    len: u64,
    scanned: u64,
    session_id: String,
    cwd: String,
    title: String,
    current_model: String,
    updated_ms: u64,
    seen_responses: HashSet<String>,
    usage_records: HashMap<(NaiveDate, u8, String), TokenTotals>,
    record_totals: TokenTotals,
    fallback_counts: HashMap<(NaiveDate, u8, String), TokenTotals>,
    fallback_totals: TokenTotals,
    last_total_usage: CodexRawUsage,
    latest_rate_limits: Option<(u64, CodexQuota)>,
}

#[derive(Default, Clone, Copy)]
struct CodexRawUsage {
    input: u64,
    cached_input: u64,
    cache_write: u64,
    output: u64,
    reasoning: u64,
    total: u64,
}

#[derive(Default)]
struct CachedAntigravityLedger {
    modified: Option<SystemTime>,
    len: u64,
    calls: Vec<AgyCall>,
}

#[derive(Clone)]
struct AgyCall {
    cascade_id: String,
    step_index: Option<u64>,
    source: String,
    model: String,
    day: NaiveDate,
    hour: u8,
    timestamp_ms: u64,
    totals: TokenTotals,
}

#[derive(Default)]
struct CachedTranscriptFile {
    modified: Option<SystemTime>,
    len: u64,
    scanned: u64,
    cascade_id: String,
    source: String,
    steps: Vec<TranscriptStep>,
}

#[derive(Clone)]
struct TranscriptStep {
    step_index: u64,
    model: String,
    day: NaiveDate,
    hour: u8,
    timestamp_ms: u64,
    totals: TokenTotals,
}

#[derive(Default)]
struct CachedAntigravityArchive {
    modified: Option<SystemTime>,
    len: u64,
    plan: Option<AntigravityPlan>,
}

#[derive(Default)]
struct CachedMapSession {
    updated_at: u64,
    harness: String,
    model: String,
    title: String,
    cwd: String,
    provider_session_id: Option<String>,
    buckets: HashMap<(NaiveDate, u8, String, String), TokenTotals>,
    session_totals: TokenTotals,
}

/// Incremental multi-source collector holding parsed file caches across polls.
pub struct UsageCollector {
    paths: CollectorPaths,
    generation: u64,
    codex_files: HashMap<PathBuf, CachedCodexFile>,
    agy_ledger: CachedAntigravityLedger,
    agy_archive: CachedAntigravityArchive,
    agy_transcripts: HashMap<PathBuf, CachedTranscriptFile>,
    map_sessions: HashMap<String, CachedMapSession>,
    last_quota_probe: Option<SystemTime>,
    app_server_quota: Option<CodexQuota>,
}

impl UsageCollector {
    pub fn new(paths: CollectorPaths) -> Self {
        Self {
            paths,
            generation: 0,
            codex_files: HashMap::new(),
            agy_ledger: CachedAntigravityLedger::default(),
            agy_archive: CachedAntigravityArchive::default(),
            agy_transcripts: HashMap::new(),
            map_sessions: HashMap::new(),
            last_quota_probe: None,
            app_server_quota: None,
        }
    }

    /// Refreshes all sources incrementally and builds a unified `UsageSnapshot`.
    pub fn collect(&mut self, force_quota: bool) -> UsageSnapshot {
        let now = SystemTime::now();
        let updated_ms = now
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        self.refresh_codex_rollouts();
        self.refresh_map_db();
        self.refresh_antigravity_ledger();
        self.refresh_antigravity_transcripts();
        self.refresh_antigravity_archive();

        if force_quota
            || self
                .last_quota_probe
                .is_none_or(|t| now.duration_since(t).unwrap_or_default() >= QUOTA_REFRESH_INTERVAL)
        {
            self.last_quota_probe = Some(now);
            if let Some(q) = self
                .paths
                .quota_script
                .as_deref()
                .and_then(probe_codex_quota)
            {
                self.app_server_quota = Some(q);
            }
        }

        self.generation = self.generation.saturating_add(1);
        self.build_snapshot(updated_ms)
    }

    fn refresh_codex_rollouts(&mut self) {
        let mut paths = Vec::new();
        for sub in ["sessions", "archived_sessions"] {
            let root = self.paths.codex_home.join(sub);
            collect_rollout_paths(&root, 4, &mut paths);
        }
        let live_set: HashSet<PathBuf> = paths.iter().cloned().collect();
        self.codex_files.retain(|k, _| live_set.contains(k));

        for path in paths {
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            let modified = meta.modified().ok();
            let len = meta.len();
            let unchanged = self
                .codex_files
                .get(&path)
                .is_some_and(|c| c.modified == modified && c.len == len);
            if unchanged {
                continue;
            }
            let reset = self
                .codex_files
                .get(&path)
                .is_none_or(|c| c.len > len);
            let entry = if reset {
                let mut fresh = CachedCodexFile {
                    session_id: path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("codex")
                        .to_owned(),
                    current_model: "gpt-codex".into(),
                    ..Default::default()
                };
                fresh.modified = modified;
                fresh.len = len;
                self.codex_files.insert(path.clone(), fresh);
                self.codex_files.get_mut(&path).unwrap()
            } else {
                let c = self.codex_files.get_mut(&path).unwrap();
                c.modified = modified;
                c.len = len;
                c
            };
            let _ = parse_codex_incremental(&path, entry);
        }
    }

    fn refresh_map_db(&mut self) {
        if !self.paths.map_db.is_file() {
            self.map_sessions.clear();
            return;
        }
        let Ok(db) = Connection::open_with_flags(&self.paths.map_db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        else {
            return;
        };
        let _ = db.busy_timeout(Duration::from_millis(100));
        let Ok(mut stmt) = db.prepare(
            "SELECT id, harness, model, title, cwd, updated_at, provider_session_id, blocks_json
             FROM sessions WHERE is_draft = 0",
        ) else {
            return;
        };
        let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, u64>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
            ))
        }) else {
            return;
        };

        let mut seen = HashSet::new();
        for row in rows.flatten() {
            let (id, harness, model_raw, title, cwd, updated_at, provider_session_id, blocks_json) =
                row;
            seen.insert(id.clone());
            let unchanged = self
                .map_sessions
                .get(&id)
                .is_some_and(|c| c.updated_at == updated_at);
            if unchanged {
                continue;
            }
            let model = normalize_model_slug(&model_raw);
            let mut cached = CachedMapSession {
                updated_at,
                harness: harness.clone(),
                model: model.clone(),
                title,
                cwd,
                provider_session_id,
                buckets: HashMap::new(),
                session_totals: TokenTotals::default(),
            };
            parse_map_blocks(&harness, &model, &blocks_json, &mut cached);
            self.map_sessions.insert(id, cached);
        }
        self.map_sessions.retain(|k, _| seen.contains(k));
    }

    fn refresh_antigravity_ledger(&mut self) {
        let path = self.paths.antigravity_dir.join("pricing_ledger_v1.json");
        let Ok(meta) = fs::metadata(&path) else {
            self.agy_ledger = CachedAntigravityLedger::default();
            return;
        };
        let modified = meta.modified().ok();
        let len = meta.len();
        if self.agy_ledger.modified == modified && self.agy_ledger.len == len {
            return;
        }
        let Ok(bytes) = fs::read(&path) else {
            return;
        };
        let calls = parse_antigravity_ledger(&bytes);
        self.agy_ledger = CachedAntigravityLedger {
            modified,
            len,
            calls,
        };
    }

    fn refresh_antigravity_archive(&mut self) {
        let path = self.paths.antigravity_dir.join("token_usage_archive_v2.json");
        let Ok(meta) = fs::metadata(&path) else {
            self.agy_archive = CachedAntigravityArchive::default();
            return;
        };
        let modified = meta.modified().ok();
        let len = meta.len();
        if self.agy_archive.modified == modified && self.agy_archive.len == len {
            return;
        }
        let Ok(bytes) = fs::read(&path) else {
            return;
        };
        let plan = parse_antigravity_archive(&bytes);
        self.agy_archive = CachedAntigravityArchive {
            modified,
            len,
            plan,
        };
    }

    fn refresh_antigravity_transcripts(&mut self) {
        let mut found: Vec<(PathBuf, String, &'static str)> = Vec::new();
        for (root, source) in [
            (&self.paths.antigravity_cli_dir, "cli"),
            (&self.paths.antigravity_dir, "desktop"),
        ] {
            let brain = root.join("brain");
            let Ok(entries) = fs::read_dir(&brain) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if !ft.is_dir() {
                    continue;
                }
                let Some(cascade_id) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let log_path = entry.path().join(".system_generated/logs/transcript.jsonl");
                if log_path.is_file() {
                    found.push((log_path, cascade_id, source));
                }
            }
        }

        let live_set: HashSet<PathBuf> = found.iter().map(|(p, _, _)| p.clone()).collect();
        self.agy_transcripts.retain(|k, _| live_set.contains(k));

        for (path, cascade_id, source) in found {
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            let modified = meta.modified().ok();
            let len = meta.len();
            let unchanged = self
                .agy_transcripts
                .get(&path)
                .is_some_and(|c| c.modified == modified && c.len == len);
            if unchanged {
                continue;
            }
            let reset = self
                .agy_transcripts
                .get(&path)
                .is_none_or(|c| c.len > len);
            let entry = if reset {
                let mut fresh = CachedTranscriptFile {
                    cascade_id,
                    source: source.to_owned(),
                    ..Default::default()
                };
                fresh.modified = modified;
                fresh.len = len;
                self.agy_transcripts.insert(path.clone(), fresh);
                self.agy_transcripts.get_mut(&path).unwrap()
            } else {
                let c = self.agy_transcripts.get_mut(&path).unwrap();
                c.modified = modified;
                c.len = len;
                c
            };
            let _ = parse_transcript_incremental(&path, entry);
        }
    }

    fn build_snapshot(&self, updated_ms: u64) -> UsageSnapshot {
        let mut merged: HashMap<(NaiveDate, u8, UsageSource, String, String), TokenTotals> =
            HashMap::new();
        let mut sessions: Vec<SessionSummary> = Vec::new();

        // 1. Codex standalone rollouts, deduplicated by session_id.
        let mut codex_by_sid: HashMap<String, &CachedCodexFile> = HashMap::new();
        for file in self.codex_files.values() {
            codex_by_sid
                .entry(file.session_id.clone())
                .and_modify(|prev| {
                    if file.updated_ms > prev.updated_ms {
                        *prev = file;
                    }
                })
                .or_insert(file);
        }
        let mut latest_rollout_quota: Option<(u64, CodexQuota)> = None;
        for file in codex_by_sid.values() {
            let (map, total) = if !file.usage_records.is_empty() {
                (&file.usage_records, file.record_totals)
            } else {
                (&file.fallback_counts, file.fallback_totals)
            };
            for ((day, hour, model), totals) in map {
                merged
                    .entry((
                        *day,
                        *hour,
                        UsageSource::Codex,
                        "codex:cli".into(),
                        model.clone(),
                    ))
                    .or_default()
                    .add(totals);
            }
            if total.total > 0 {
                let title = if file.title.is_empty() {
                    project_tail(&file.cwd)
                } else {
                    file.title.clone()
                };
                sessions.push(SessionSummary {
                    id: file.session_id.clone(),
                    source: UsageSource::Codex,
                    subsource: "codex:cli".into(),
                    model: file.current_model.clone(),
                    title,
                    cwd: file.cwd.clone(),
                    updated_ms: file.updated_ms,
                    totals: total,
                });
            }
            if let Some((at, q)) = &file.latest_rate_limits
                && latest_rollout_quota
                    .as_ref()
                    .is_none_or(|(prev_at, _)| *at > *prev_at)
            {
                latest_rollout_quota = Some((*at, q.clone()));
            }
        }

        // 2. MAP sessions (codex/grok turnMetrics) and MAP antigravity cascade mapping.
        let mut map_agy_cascades: HashMap<String, &CachedMapSession> = HashMap::new();
        let mut map_agy_totals: HashMap<String, TokenTotals> = HashMap::new();
        for (sid, ms) in &self.map_sessions {
            if ms.harness == "antigravity" {
                if let Some(psid) = &ms.provider_session_id {
                    map_agy_cascades.insert(psid.clone(), ms);
                }
                continue;
            }
            for ((day, hour, sub, model), totals) in &ms.buckets {
                merged
                    .entry((*day, *hour, UsageSource::Map, sub.clone(), model.clone()))
                    .or_default()
                    .add(totals);
            }
            if ms.session_totals.total > 0 {
                sessions.push(SessionSummary {
                    id: sid.clone(),
                    source: UsageSource::Map,
                    subsource: format!("map:{}", ms.harness),
                    model: ms.model.clone(),
                    title: clean_map_title(&ms.title),
                    cwd: ms.cwd.clone(),
                    updated_ms: ms.updated_at,
                    totals: ms.session_totals,
                });
            }
        }

        // 3. Antigravity ledger calls + real-time transcript fallback for un-flushed cascades.
        let mut agy_sessions: HashMap<String, SessionSummary> = HashMap::new();
        let mut ledger_steps: HashSet<(String, u64)> =
            HashSet::with_capacity(self.agy_ledger.calls.len());

        let mut push_agy_step = |cascade_id: &str,
                                 raw_source: &str,
                                 model: &str,
                                 day: NaiveDate,
                                 hour: u8,
                                 timestamp_ms: u64,
                                 totals: &TokenTotals| {
            let map_parent = map_agy_cascades.get(cascade_id);
            let (source, subsource) = if map_parent.is_some() {
                (UsageSource::Map, "map:antigravity".to_owned())
            } else {
                let src = if raw_source.is_empty() {
                    "desktop"
                } else {
                    raw_source
                };
                (UsageSource::Antigravity, format!("antigravity:{src}"))
            };

            merged
                .entry((day, hour, source, subsource.clone(), model.to_owned()))
                .or_default()
                .add(totals);

            if map_parent.is_some() {
                map_agy_totals
                    .entry(cascade_id.to_owned())
                    .or_default()
                    .add(totals);
            } else {
                let sess = agy_sessions
                    .entry(cascade_id.to_owned())
                    .or_insert_with(|| SessionSummary {
                        id: cascade_id.to_owned(),
                        source: UsageSource::Antigravity,
                        subsource,
                        model: model.to_owned(),
                        title: format!("Antigravity · {}", short_id(cascade_id)),
                        cwd: String::new(),
                        updated_ms: timestamp_ms,
                        totals: TokenTotals::default(),
                    });
                sess.updated_ms = sess.updated_ms.max(timestamp_ms);
                sess.model = model.to_owned();
                sess.totals.add(totals);
            }
        };

        for call in &self.agy_ledger.calls {
            if let Some(step) = call.step_index {
                ledger_steps.insert((call.cascade_id.clone(), step));
            }
            push_agy_step(
                &call.cascade_id,
                &call.source,
                &call.model,
                call.day,
                call.hour,
                call.timestamp_ms,
                &call.totals,
            );
        }

        for tf in self.agy_transcripts.values() {
            for step in &tf.steps {
                if ledger_steps.contains(&(tf.cascade_id.clone(), step.step_index)) {
                    continue;
                }
                push_agy_step(
                    &tf.cascade_id,
                    &tf.source,
                    &step.model,
                    step.day,
                    step.hour,
                    step.timestamp_ms,
                    &step.totals,
                );
            }
        }

        for (cascade_id, totals) in map_agy_totals {
            if let Some(ms) = map_agy_cascades.get(&cascade_id) {
                sessions.push(SessionSummary {
                    id: cascade_id,
                    source: UsageSource::Map,
                    subsource: "map:antigravity".into(),
                    model: ms.model.clone(),
                    title: clean_map_title(&ms.title),
                    cwd: ms.cwd.clone(),
                    updated_ms: ms.updated_at,
                    totals,
                });
            }
        }
        sessions.extend(agy_sessions.into_values());

        let mut buckets: Vec<UsageBucket> = merged
            .into_iter()
            .map(|((day, hour, source, subsource, model), totals)| UsageBucket {
                day,
                hour,
                source,
                subsource,
                model,
                totals,
            })
            .collect();
        buckets.sort_by(|a, b| {
            a.day
                .cmp(&b.day)
                .then(a.hour.cmp(&b.hour))
                .then(a.source.cmp(&b.source))
                .then(a.model.cmp(&b.model))
        });

        sessions.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms));
        sessions.truncate(60);

        let codex_quota = self
            .app_server_quota
            .clone()
            .or_else(|| latest_rollout_quota.map(|(_, q)| q));
        let cny_rate = self
            .agy_archive
            .plan
            .as_ref()
            .and_then(|p| p.exchange_rate_cny)
            .filter(|r| *r > 0.0)
            .unwrap_or(6.72);

        UsageSnapshot {
            generation: self.generation,
            updated_ms,
            cny_rate,
            buckets,
            sessions,
            codex_quota,
            antigravity_plan: self.agy_archive.plan.clone(),
        }
    }
}

fn collect_rollout_paths(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_dir() && depth > 0 {
            collect_rollout_paths(&path, depth - 1, out);
        } else if ft.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(".jsonl"))
        {
            out.push(path);
        }
    }
}

fn parse_codex_incremental(path: &Path, state: &mut CachedCodexFile) -> std::io::Result<()> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(state.scanned))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    let Some(end) = buf.iter().rposition(|b| *b == b'\n') else {
        return Ok(());
    };
    for line in buf[..end].split(|b| *b == b'\n') {
        if line.is_empty() {
            continue;
        }
        parse_codex_line(line, state);
    }
    state.scanned += end as u64 + 1;
    Ok(())
}

fn parse_codex_line(line: &[u8], state: &mut CachedCodexFile) {
    let Ok(v) = serde_json::from_slice::<Value>(line) else {
        return;
    };
    let kind = v.get("type").and_then(Value::as_str).unwrap_or_default();
    let ts_str = v.get("timestamp").and_then(Value::as_str);
    let ts_ms = ts_str.and_then(parse_rfc3339_ms);
    if let Some(ms) = ts_ms {
        state.updated_ms = state.updated_ms.max(ms);
    }

    match kind {
        "session_meta" => {
            if let Some(payload) = v.get("payload") {
                if let Some(sid) = payload
                    .get("session_id")
                    .or_else(|| payload.get("id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    state.session_id = sid.to_owned();
                }
                if let Some(cwd) = payload.get("cwd").and_then(Value::as_str) {
                    state.cwd = cwd.to_owned();
                }
            }
        }
        "turn_context" => {
            if let Some(payload) = v.get("payload") {
                if let Some(model) = payload
                    .get("model")
                    .or_else(|| payload.pointer("/collaboration_mode/settings/model"))
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty())
                {
                    state.current_model = normalize_model_slug(model);
                }
                if state.cwd.is_empty()
                    && let Some(cwd) = payload.get("cwd").and_then(Value::as_str)
                {
                    state.cwd = cwd.to_owned();
                }
            }
        }
        "token_usage_record" => {
            let Some(payload) = v.get("payload") else {
                return;
            };
            let resp_id = payload
                .get("response_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !resp_id.is_empty() && !state.seen_responses.insert(resp_id.to_owned()) {
                return;
            }
            let Some(usage) = payload.get("usage").and_then(parse_codex_usage) else {
                return;
            };
            let Some((day, hour)) = ts_ms.and_then(local_day_hour_from_ms) else {
                return;
            };
            let totals = build_estimated_totals(
                &state.current_model,
                usage.input,
                usage.cached_input,
                usage.cache_write,
                usage.output,
                usage.reasoning,
                usage.total.max(usage.input.saturating_add(usage.output)),
                None,
                None,
            );
            state
                .usage_records
                .entry((day, hour, state.current_model.clone()))
                .or_default()
                .add(&totals);
            state.record_totals.add(&totals);
        }
        "event_msg" => {
            let Some(payload) = v.get("payload") else {
                return;
            };
            let ptype = payload.get("type").and_then(Value::as_str).unwrap_or_default();
            if ptype == "user_message"
                && state.title.is_empty()
                && let Some(msg) = payload.get("message").and_then(Value::as_str)
            {
                state.title = msg.lines().next().unwrap_or_default().chars().take(48).collect();
            }
            if ptype != "token_count" {
                return;
            }
            if let Some(rl) = payload.get("rate_limits")
                && let Some(q) = parse_codex_rate_limits(rl)
            {
                let at = ts_ms.unwrap_or(state.updated_ms);
                state.latest_rate_limits = Some((at, q));
            }
            let Some((day, hour)) = ts_ms.and_then(local_day_hour_from_ms) else {
                return;
            };
            if let Some(total_usage) = payload
                .pointer("/info/total_token_usage")
                .and_then(parse_codex_usage)
                && total_usage.total > state.last_total_usage.total
            {
                let delta = CodexRawUsage {
                    input: total_usage.input.saturating_sub(state.last_total_usage.input),
                    cached_input: total_usage
                        .cached_input
                        .saturating_sub(state.last_total_usage.cached_input),
                    cache_write: total_usage
                        .cache_write
                        .saturating_sub(state.last_total_usage.cache_write),
                    output: total_usage
                        .output
                        .saturating_sub(state.last_total_usage.output),
                    reasoning: total_usage
                        .reasoning
                        .saturating_sub(state.last_total_usage.reasoning),
                    total: total_usage.total.saturating_sub(state.last_total_usage.total),
                };
                state.last_total_usage = total_usage;
                let totals = build_estimated_totals(
                    &state.current_model,
                    delta.input,
                    delta.cached_input,
                    delta.cache_write,
                    delta.output,
                    delta.reasoning,
                    delta.total.max(delta.input.saturating_add(delta.output)),
                    None,
                    None,
                );
                state
                    .fallback_counts
                    .entry((day, hour, state.current_model.clone()))
                    .or_default()
                    .add(&totals);
                state.fallback_totals.add(&totals);
            }
        }
        _ => {}
    }
}

fn parse_codex_usage(v: &Value) -> Option<CodexRawUsage> {
    let input = v.get("input_tokens").and_then(Value::as_u64)?;
    let cached_input = v
        .get("cached_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write = v
        .get("cache_write_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = v.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
    let reasoning = v
        .get("reasoning_output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total = v
        .get("total_tokens")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| input.saturating_add(output));
    Some(CodexRawUsage {
        input,
        cached_input,
        cache_write,
        output,
        reasoning,
        total,
    })
}

fn parse_codex_rate_limits(rl: &Value) -> Option<CodexQuota> {
    let extract_rem = |key: &str| -> (Option<f64>, Option<u64>) {
        let Some(w) = rl.get(key) else {
            return (None, None);
        };
        let used = w.get("used_percent").or_else(|| w.get("usedPercent")).and_then(Value::as_f64);
        let rem = used.map(|u| (100.0 - u).clamp(0.0, 100.0));
        let reset = w
            .get("resets_at")
            .or_else(|| w.get("resetsAt"))
            .and_then(Value::as_u64);
        (rem, reset)
    };
    let (p_rem, p_reset) = extract_rem("primary");
    let (s_rem, s_reset) = extract_rem("secondary");
    if p_rem.is_none() && s_rem.is_none() {
        return None;
    }
    Some(CodexQuota {
        five_hour_remaining_pct: p_rem,
        five_hour_resets_at: p_reset,
        weekly_remaining_pct: s_rem,
        weekly_resets_at: s_reset,
        plan_type: rl
            .get("plan_type")
            .or_else(|| rl.get("planType"))
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn probe_codex_quota(script: &Path) -> Option<CodexQuota> {
    let output = Command::new("sh")
        .arg(script)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v.get("id").and_then(Value::as_u64) != Some(2) {
            continue;
        }
        let Some(rates) = v
            .pointer("/result/rateLimitsByLimitId/codex")
            .or_else(|| v.pointer("/result/rateLimits"))
        else {
            continue;
        };
        if let Some(q) = parse_codex_rate_limits(rates) {
            return Some(q);
        }
    }
    None
}

fn parse_map_blocks(
    default_harness: &str,
    default_model: &str,
    blocks_json: &str,
    out: &mut CachedMapSession,
) {
    let Ok(blocks) = serde_json::from_str::<Vec<Value>>(blocks_json) else {
        return;
    };
    for block in blocks {
        let Some(tm) = block.get("turnMetrics").filter(|v| v.is_object()) else {
            continue;
        };
        let input = tm.get("inputTokens").and_then(Value::as_u64).unwrap_or(0);
        let output = tm.get("outputTokens").and_then(Value::as_u64).unwrap_or(0);
        let cache_read = tm
            .get("cacheReadTokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cache_write = tm
            .get("cacheWriteTokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if input == 0 && output == 0 && cache_read == 0 {
            continue;
        }
        let ts_ms = block
            .get("startedAt")
            .and_then(Value::as_u64)
            .unwrap_or(out.updated_at);
        let Some((day, hour)) = local_day_hour_from_ms(ts_ms) else {
            continue;
        };
        let harness = block
            .pointer("/turnModel/harness")
            .and_then(Value::as_str)
            .unwrap_or(default_harness);
        let model_raw = block
            .pointer("/turnModel/id")
            .and_then(Value::as_str)
            .unwrap_or(default_model);
        let model = normalize_model_slug(model_raw);
        let sub = format!("map:{harness}");
        let duration_ms = block.get("durationMs").and_then(Value::as_u64);
        let totals = build_estimated_totals(
            &model,
            input,
            cache_read,
            cache_write,
            output,
            0,
            input.saturating_add(output),
            None,
            duration_ms,
        );
        out.buckets
            .entry((day, hour, sub, model))
            .or_default()
            .add(&totals);
        out.session_totals.add(&totals);
    }
}

fn parse_antigravity_ledger(bytes: &[u8]) -> Vec<AgyCall> {
    let Ok(root) = serde_json::from_slice::<Value>(bytes) else {
        return Vec::new();
    };
    let Some(calls) = root.get("calls").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(calls.len());
    let mut seen_ids = HashSet::with_capacity(calls.len());
    for (key, call) in calls {
        let call_id = call
            .get("callId")
            .and_then(Value::as_str)
            .unwrap_or(key.as_str());
        if !seen_ids.insert(call_id.to_owned()) {
            continue;
        }
        let ts_ms = call
            .get("timestamp")
            .and_then(Value::as_u64)
            .or_else(|| {
                call.get("created_at")
                    .and_then(Value::as_str)
                    .and_then(parse_rfc3339_ms)
            })
            .unwrap_or(0);
        let day_hour = local_day_hour_from_ms(ts_ms).or_else(|| {
            call.get("date")
                .and_then(Value::as_str)
                .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                .map(|d| (d, 12))
        });
        let Some((day, hour)) = day_hour else {
            continue;
        };

        let uncached_input = call.get("inputTokens").and_then(Value::as_u64).unwrap_or(0);
        let cache = call.get("cacheTokens").and_then(Value::as_u64).unwrap_or(0);
        let cache_read = call
            .get("cacheReadTokens")
            .and_then(Value::as_u64)
            .unwrap_or(cache)
            .max(cache);
        let input = uncached_input.saturating_add(cache_read);
        let output = call.get("outputTokens").and_then(Value::as_u64).unwrap_or(0);
        let thinking = call
            .get("thinkingTokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total = call
            .get("totalTokens")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| input.saturating_add(output));
        let model_raw = call
            .get("model")
            .or_else(|| call.get("modelLabel"))
            .or_else(|| call.get("modelKey"))
            .and_then(Value::as_str)
            .unwrap_or("gemini");
        let model = normalize_model_slug(model_raw);
        let is_priced = call.get("isPriced").and_then(Value::as_bool).unwrap_or(true);
        let ledger_cost = call.get("costUSD").and_then(Value::as_f64).filter(|c| *c > 0.0);
        let (cost_usd, unpriced_requests) = match ledger_cost {
            Some(c) if is_priced => (c, 0),
            _ => match estimate_api_cost_usd(&model, uncached_input, cache_read, 0, output + thinking) {
                Some(est) => (est, 0),
                None => (0.0, 1),
            },
        };
        let step_index = call
            .get("stepIndex")
            .and_then(Value::as_u64)
            .or_else(|| call_id.rsplit_once('#').and_then(|(_, s)| s.parse().ok()));
        let ttft_ms = call
            .get("ttftSec")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .map(|s| (s * 1000.0).round() as u64);
        let streaming_ms = call
            .get("streamingSec")
            .or_else(|| call.get("durationSec"))
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .map(|s| (s * 1000.0).round() as u64);
        let cascade_id = call
            .get("cascadeId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let source = call
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("desktop")
            .to_owned();

        out.push(AgyCall {
            cascade_id,
            step_index,
            source,
            model,
            day,
            hour,
            timestamp_ms: ts_ms,
            totals: TokenTotals {
                input,
                cache_read,
                cache_write: 0,
                output,
                thinking,
                total,
                requests: 1,
                unpriced_requests,
                cost_usd,
                ttft_ms_sum: ttft_ms.unwrap_or(0),
                ttft_count: u64::from(ttft_ms.is_some()),
                streaming_ms_sum: streaming_ms.unwrap_or(0),
                timed_output_tokens: if streaming_ms.is_some() { output } else { 0 },
            },
        });
    }
    out
}

fn parse_antigravity_archive(bytes: &[u8]) -> Option<AntigravityPlan> {
    let root: Value = serde_json::from_slice(bytes).ok()?;
    let plan = root.get("planStatus")?;
    let tier_name = plan
        .get("tierName")
        .or_else(|| plan.get("planName"))
        .and_then(Value::as_str)
        .unwrap_or("Antigravity")
        .to_owned();
    let prompt_available = plan
        .pointer("/effectivePromptCredits/available")
        .or_else(|| plan.pointer("/promptCredits/available"))
        .and_then(Value::as_u64);
    let prompt_monthly = plan
        .pointer("/effectivePromptCredits/monthly")
        .or_else(|| plan.pointer("/promptCredits/monthly"))
        .and_then(Value::as_u64);
    let flow_available = plan
        .pointer("/effectiveFlowCredits/available")
        .or_else(|| plan.pointer("/flowCredits/available"))
        .and_then(Value::as_u64);
    let flow_monthly = plan
        .pointer("/effectiveFlowCredits/monthly")
        .or_else(|| plan.pointer("/flowCredits/monthly"))
        .and_then(Value::as_u64);
    let total_cost_usd = root
        .pointer("/costEstimate/pricedCostUSD")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let month_cost_usd = root
        .pointer("/costEstimateCurrentMonth/pricedCostUSD")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let exchange_rate_cny = plan
        .get("exchangeRateToCNY")
        .and_then(Value::as_f64)
        .filter(|r| *r > 0.0);
    Some(AntigravityPlan {
        tier_name,
        prompt_available,
        prompt_monthly,
        flow_available,
        flow_monthly,
        total_cost_usd,
        month_cost_usd,
        exchange_rate_cny,
    })
}

/// Standard API pricing table (USD per 1M tokens: input, cached_input, output) for models whose
/// local session logs do not record `costUSD`.
fn model_pricing_per_million(model: &str) -> Option<(f64, f64, f64)> {
    let key = model.to_ascii_lowercase().replace([' ', '_'], "-");
    if key.contains("gpt-6-astra") {
        Some((10.0, 1.0, 50.0))
    } else if key.contains("gpt-6") && key.contains("astra") {
        Some((8.0, 0.40, 40.0))
    } else if key.contains("gpt-6") && key.contains("sol") {
        Some((2.0, 0.10, 10.0))
    } else if key.contains("gpt-6") && key.contains("terra") {
        Some((1.0, 0.05, 5.0))
    } else if (key.contains("gpt-6") || key.contains("gpt-5.6") || key.contains("gpt-5.5"))
        && key.contains("luna")
    {
        Some((0.10, 0.01, 0.50))
    } else if key.contains("gpt-5.4-nano") {
        Some((0.20, 0.02, 1.25))
    } else if key.contains("gpt-5.4-mini") {
        Some((0.75, 0.075, 4.50))
    } else if key.contains("gpt-5.4") {
        Some((2.50, 0.25, 15.0))
    } else if key.contains("gpt-5.3") || key.contains("gpt-5.2") {
        Some((1.75, 0.175, 14.0))
    } else if key.contains("gpt-5") {
        Some((1.25, 0.125, 10.0))
    } else if key.contains("grok-4.1-fast") || key.contains("grok-4-fast") {
        Some((0.20, 0.02, 0.50))
    } else if key.contains("grok-4.6") || key.contains("grok-4.7") {
        Some((2.0, 0.50, 6.0))
    } else if key.contains("grok-4") {
        Some((3.0, 0.75, 15.0))
    } else if key.contains("gemini-4-hydrogen") {
        Some((1.50, 0.075, 7.50))
    } else if key.contains("gemini-4-neon") {
        Some((3.0, 0.30, 15.0))
    } else if key.contains("gemini-4-carbon") {
        Some((4.0, 0.40, 20.0))
    } else if key.contains("gemini-3.8-flash") || key.contains("gemini-3.7-flash") {
        Some((0.75, 0.075, 3.75))
    } else if key.contains("claude-opus") {
        Some((5.0, 0.50, 25.0))
    } else if key.contains("claude-sonnet") {
        Some((3.0, 0.30, 15.0))
    } else if key.contains("claude-haiku") {
        Some((0.80, 0.08, 4.0))
    } else {
        None
    }
}

fn parse_transcript_incremental(path: &Path, state: &mut CachedTranscriptFile) -> std::io::Result<()> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(state.scanned))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    let Some(end) = buf.iter().rposition(|b| *b == b'\n') else {
        return Ok(());
    };
    for line in buf[..end].split(|b| *b == b'\n') {
        if line.is_empty() || !line.windows(16).any(|w| w == b"PLANNER_RESPONSE") {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if v.get("type").and_then(Value::as_str) != Some("PLANNER_RESPONSE") {
            continue;
        }
        let Some(step_index) = v.get("step_index").and_then(Value::as_u64) else {
            continue;
        };
        let uncached_input = v.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
        let cache_read = v
            .get("cache_read_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let output = v.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
        let total = uncached_input.saturating_add(cache_read).saturating_add(output);
        if total == 0 {
            continue;
        }
        let Some(ts_ms) = v
            .get("created_at")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_ms)
        else {
            continue;
        };
        let Some((day, hour)) = local_day_hour_from_ms(ts_ms) else {
            continue;
        };
        let model = normalize_model_slug(
            v.get("model")
                .and_then(Value::as_str)
                .unwrap_or("gemini"),
        );
        let input = uncached_input.saturating_add(cache_read);
        let totals = build_estimated_totals(&model, input, cache_read, 0, output, 0, total, None, None);
        state.steps.push(TranscriptStep {
            step_index,
            model,
            day,
            hour,
            timestamp_ms: ts_ms,
            totals,
        });
    }
    state.scanned += end as u64 + 1;
    Ok(())
}

/// Computes reference API cost in USD from token counts.
pub fn estimate_api_cost_usd(
    model: &str,
    uncached_input: u64,
    cache_read: u64,
    cache_write: u64,
    output_and_thinking: u64,
) -> Option<f64> {
    let (in_rate, cache_rate, out_rate) = model_pricing_per_million(model)?;
    let cost = (uncached_input as f64 * in_rate
        + cache_read as f64 * cache_rate
        + cache_write as f64 * in_rate * 1.25
        + output_and_thinking as f64 * out_rate)
        / 1_000_000.0;
    Some(cost)
}

#[allow(clippy::too_many_arguments)]
fn build_estimated_totals(
    model: &str,
    input: u64,
    cache_read: u64,
    cache_write: u64,
    output: u64,
    thinking: u64,
    total: u64,
    ttft_ms: Option<u64>,
    duration_ms: Option<u64>,
) -> TokenTotals {
    let uncached = input.saturating_sub(cache_read);
    let est = estimate_api_cost_usd(model, uncached, cache_read, cache_write, output);
    TokenTotals {
        input,
        cache_read,
        cache_write,
        output,
        thinking,
        total,
        requests: 1,
        unpriced_requests: u64::from(est.is_none()),
        cost_usd: est.unwrap_or(0.0),
        ttft_ms_sum: ttft_ms.unwrap_or(0),
        ttft_count: u64::from(ttft_ms.is_some()),
        streaming_ms_sum: duration_ms.unwrap_or(0),
        timed_output_tokens: if duration_ms.is_some() { output } else { 0 },
    }
}

fn parse_rfc3339_ms(s: &str) -> Option<u64> {
    DateTime::parse_from_rfc3339(s)
        .ok()?
        .timestamp_millis()
        .try_into()
        .ok()
}

pub fn local_day_from_ms(ms: u64) -> Option<NaiveDate> {
    local_day_hour_from_ms(ms).map(|(d, _)| d)
}

fn local_day_hour_from_ms(ms: u64) -> Option<(NaiveDate, u8)> {
    if ms == 0 {
        return None;
    }
    let dt = Local.timestamp_millis_opt(ms as i64).single()?;
    Some((dt.date_naive(), dt.hour() as u8))
}

/// Normalizes provider prefixes and casing into a clean display model identifier.
pub fn normalize_model_slug(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .strip_prefix("antigravity:")
        .or_else(|| raw.trim().strip_prefix("codex:"))
        .or_else(|| raw.trim().strip_prefix("grok:"))
        .unwrap_or(raw.trim());
    if trimmed.is_empty() {
        return "Unknown".into();
    }
    // Preserve already formatted display titles like "Claude Opus 4.6 (Thinking)".
    if trimmed.contains(' ') {
        return trimmed.to_owned();
    }
    let mut parts = Vec::new();
    for seg in trimmed.split(['-', '_']).filter(|s| !s.is_empty()) {
        let lower = seg.to_ascii_lowercase();
        let word = match lower.as_str() {
            "gpt" => "GPT".to_owned(),
            _ => {
                let mut chars = lower.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            }
        };
        parts.push(word);
    }
    parts.join(" ")
}

fn clean_map_title(title: &str) -> String {
    let t = title.trim();
    for prefix in ["antigravity · ", "codex · ", "grok · ", "Antigravity · ", "Codex · ", "Grok · "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            return rest.trim().to_owned();
        }
    }
    if t.is_empty() {
        "未命名会话".into()
    } else {
        t.to_owned()
    }
}

fn project_tail(cwd: &str) -> String {
    Path::new(cwd)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Codex 会话")
        .to_owned()
}

fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "nook-usage-{name}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn codex_incremental_parser_prefers_usage_records_and_dedups_responses() {
        let dir = TempDir::new("codex");
        let sessions = dir.0.join("sessions/2026/12/02");
        fs::create_dir_all(&sessions).unwrap();
        let rollout = sessions.join("rollout-2026-12-02T10-00-00-abc.jsonl");

        let mut f = File::create(&rollout).unwrap();
        writeln!(
            f,
            "{}",
            json!({
                "timestamp": "2026-12-02T02:00:00Z",
                "type": "session_meta",
                "payload": { "session_id": "sess-1", "cwd": "/tmp/demo" }
            })
        )
        .unwrap();
        writeln!(
            f,
            "{}",
            json!({
                "timestamp": "2026-12-02T02:00:01Z",
                "type": "turn_context",
                "payload": { "model": "gpt-6.1-sol" }
            })
        )
        .unwrap();
        writeln!(
            f,
            "{}",
            json!({
                "timestamp": "2026-12-02T02:00:05Z",
                "type": "token_usage_record",
                "payload": {
                    "response_id": "resp-1",
                    "usage": {
                        "input_tokens": 1000,
                        "cached_input_tokens": 400,
                        "cache_write_input_tokens": 0,
                        "output_tokens": 120,
                        "reasoning_output_tokens": 50,
                        "total_tokens": 1120
                    }
                }
            })
        )
        .unwrap();
        // Matching token_count event should NOT double-count when token_usage_record exists.
        writeln!(
            f,
            "{}",
            json!({
                "timestamp": "2026-12-02T02:00:06Z",
                "type": "event_msg",
                "payload": {
                    "type": "token_count",
                    "info": {
                        "total_token_usage": {
                            "input_tokens": 1000,
                            "cached_input_tokens": 400,
                            "output_tokens": 120,
                            "total_tokens": 1120
                        }
                    },
                    "rate_limits": {
                        "primary": { "used_percent": 25.0, "resets_at": 1796200000u64 },
                        "secondary": { "used_percent": 10.0, "resets_at": 1796600000u64 }
                    }
                }
            })
        )
        .unwrap();

        let mut collector = UsageCollector::new(CollectorPaths {
            codex_home: dir.0.clone(),
            map_db: dir.0.join("missing.db"),
            antigravity_dir: dir.0.join("agy"),
            antigravity_cli_dir: dir.0.join("agy-cli"),
            quota_script: None,
        });
        let snap1 = collector.collect(false);
        assert_eq!(snap1.buckets.len(), 1);
        assert_eq!(snap1.buckets[0].totals.total, 1120);
        assert_eq!(snap1.buckets[0].totals.requests, 1);
        assert_eq!(snap1.buckets[0].model, "GPT 6.1 Sol");
        assert_eq!(
            snap1.codex_quota.as_ref().and_then(|q| q.five_hour_remaining_pct),
            Some(75.0)
        );

        // Append duplicate response_id + a new response_id; only the new one counts.
        writeln!(
            f,
            "{}",
            json!({
                "timestamp": "2026-12-02T02:01:00Z",
                "type": "token_usage_record",
                "payload": {
                    "response_id": "resp-1",
                    "usage": { "input_tokens": 1000, "output_tokens": 120, "total_tokens": 1120 }
                }
            })
        )
        .unwrap();
        writeln!(
            f,
            "{}",
            json!({
                "timestamp": "2026-12-02T02:02:00Z",
                "type": "token_usage_record",
                "payload": {
                    "response_id": "resp-2",
                    "usage": { "input_tokens": 2000, "cached_input_tokens": 1500, "output_tokens": 300, "total_tokens": 2300 }
                }
            })
        )
        .unwrap();

        let snap2 = collector.collect(false);
        assert_eq!(snap2.buckets[0].totals.total, 3420);
        assert_eq!(snap2.buckets[0].totals.requests, 2);
    }

    #[test]
    fn map_and_antigravity_attribution_avoids_double_counting() {
        let dir = TempDir::new("map-agy");
        let db_path = dir.0.join("monocode.db");
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                cwd TEXT NOT NULL,
                harness TEXT NOT NULL,
                model TEXT NOT NULL,
                title TEXT NOT NULL,
                provider_session_id TEXT,
                blocks_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL,
                is_draft INTEGER NOT NULL DEFAULT 0
            );",
        )
        .unwrap();

        let ts_ms = Local
            .with_ymd_and_hms(2026, 12, 2, 10, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        let codex_blocks = json!([{
            "role": "user",
            "startedAt": ts_ms,
            "turnModel": { "harness": "codex", "id": "codex:gpt-6.1-sol" },
            "turnMetrics": { "inputTokens": 5000, "cacheReadTokens": 4000, "outputTokens": 200 }
        }])
        .to_string();
        db.execute(
            "INSERT INTO sessions VALUES ('s1', '/tmp', 'codex', 'codex:gpt-6.1-sol', 'Fix bug', 'prov-1', ?, ?, 0)",
            rusqlite::params![codex_blocks, ts_ms],
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES ('s2', '/tmp', 'antigravity', 'antigravity:gemini-4-hydrogen-high', 'antigravity · Chat', 'cascade-from-map', '[]', ?, 0)",
            rusqlite::params![ts_ms],
        )
        .unwrap();
        drop(db);

        let agy_dir = dir.0.join("agy");
        fs::create_dir_all(&agy_dir).unwrap();
        fs::write(
            agy_dir.join("pricing_ledger_v1.json"),
            serde_json::to_vec(&json!({
                "version": "1.0.0",
                "calls": {
                    "c1": {
                        "callId": "c1",
                        "cascadeId": "cascade-from-map",
                        "source": "cli",
                        "model": "gemini-4-hydrogen-high",
                        "inputTokens": 3000,
                        "cacheTokens": 1000,
                        "outputTokens": 500,
                        "totalTokens": 4500,
                        "costUSD": 0.12,
                        "timestamp": ts_ms
                    },
                    "c2": {
                        "callId": "c2",
                        "cascadeId": "cascade-desktop-only",
                        "source": "desktop",
                        "model": "gemini-4-neon-high",
                        "inputTokens": 2000,
                        "cacheTokens": 0,
                        "outputTokens": 100,
                        "totalTokens": 2100,
                        "costUSD": 0.05,
                        "timestamp": ts_ms
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let mut collector = UsageCollector::new(CollectorPaths {
            codex_home: dir.0.join("codex"),
            map_db: db_path,
            antigravity_dir: agy_dir,
            antigravity_cli_dir: dir.0.join("agy-cli"),
            quota_script: None,
        });
        let snap = collector.collect(false);
        let today = Local.timestamp_millis_opt(ts_ms as i64).single().unwrap().date_naive();
        let view = snap.aggregate(today, TimeRange::Today, None, ModelSort::TotalTokens);

        // MAP total = 5200 (codex) + 4500 (attributed antigravity) = 9700
        // Antigravity standalone = 2100
        // Cost = 0.12 (agy map) + 0.05 (agy desktop) + 0.0044 (gpt-6.1-sol est) = 0.1744
        assert_eq!(view.by_source[1].1.totals.total, 9700);
        assert_eq!(view.by_source[2].1.totals.total, 2100);
        assert_eq!(view.grand_total.total, 11800);
        assert!((view.grand_total.cost_usd - 0.1744).abs() < 1e-6);
    }

    #[test]
    fn aggregate_filters_today_week_month_correctly() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let snap = UsageSnapshot {
            buckets: vec![
                UsageBucket {
                    day: today,
                    hour: 9,
                    source: UsageSource::Codex,
                    subsource: "codex:cli".into(),
                    model: "GPT 6.1 Sol".into(),
                    totals: TokenTotals {
                        input: 900,
                        output: 100,
                        total: 1000,
                        requests: 1,
                        ..Default::default()
                    },
                },
                UsageBucket {
                    day: NaiveDate::from_ymd_opt(2026, 11, 28).unwrap(),
                    hour: 15,
                    source: UsageSource::Map,
                    subsource: "map:grok".into(),
                    model: "Grok 4.6".into(),
                    totals: TokenTotals {
                        input: 1800,
                        output: 200,
                        total: 2000,
                        requests: 1,
                        ..Default::default()
                    },
                },
                UsageBucket {
                    day: NaiveDate::from_ymd_opt(2026, 11, 10).unwrap(),
                    hour: 11,
                    source: UsageSource::Antigravity,
                    subsource: "antigravity:cli".into(),
                    model: "Gemini 3.8 Flash High".into(),
                    totals: TokenTotals {
                        input: 4500,
                        output: 500,
                        total: 5000,
                        requests: 2,
                        cost_usd: 0.25,
                        ..Default::default()
                    },
                },
            ],
            ..Default::default()
        };

        let d_view = snap.aggregate(today, TimeRange::Today, None, ModelSort::TotalTokens);
        assert_eq!(d_view.grand_total.total, 1000);
        assert_eq!(d_view.series.len(), 24);

        let w_view = snap.aggregate(today, TimeRange::Week, None, ModelSort::TotalTokens);
        assert_eq!(w_view.grand_total.total, 3000);
        assert_eq!(w_view.series.len(), 7);

        let m_view = snap.aggregate(today, TimeRange::Month, None, ModelSort::TotalTokens);
        assert_eq!(m_view.grand_total.total, 1000);
        assert_eq!(m_view.series.len(), 2);

        let a_view = snap.aggregate(today, TimeRange::All, None, ModelSort::TotalTokens);
        assert_eq!(a_view.grand_total.total, 8000);
        assert_eq!(a_view.series.len(), 2);
    }

    #[test]
    fn estimates_gpt_and_grok_costs_accurately() {
        // GPT 6.1 Sol: $2.00/M input, $0.10/M cached, $10.00/M output
        let sol = estimate_api_cost_usd("GPT 6.1 Sol", 1_000_000, 10_000_000, 0, 100_000).unwrap();
        assert!((sol - 4.0).abs() < 1e-6);

        // GPT 6 Luna: $0.10/M input, $0.01/M cached, $0.50/M output
        let luna = estimate_api_cost_usd("GPT 6 Luna", 1_000_000, 10_000_000, 0, 200_000).unwrap();
        assert!((luna - 0.30).abs() < 1e-6);

        // Grok 4.6: $2.00/M input, $0.50/M cached, $6.00/M output
        let grok = estimate_api_cost_usd("Grok 4.6", 500_000, 2_000_000, 0, 500_000).unwrap();
        assert!((grok - 5.0).abs() < 1e-6);

        // Unknown model tracks unpriced request count cleanly
        let unknown = build_estimated_totals("unknown-custom", 1000, 0, 0, 100, 0, 1100, None, None);
        assert_eq!(unknown.unpriced_requests, 1);
        assert_eq!(unknown.cost_usd, 0.0);
    }

    #[test]
    fn live_antigravity_transcripts_attribute_to_map_without_duplicating_ledger() {
        let dir = TempDir::new("transcript-live");
        let db_path = dir.0.join("monocode.db");
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                cwd TEXT NOT NULL,
                harness TEXT NOT NULL,
                model TEXT NOT NULL,
                title TEXT NOT NULL,
                provider_session_id TEXT,
                blocks_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL,
                is_draft INTEGER NOT NULL DEFAULT 0
            );",
        )
        .unwrap();
        let ts_ms = Local
            .with_ymd_and_hms(2026, 12, 2, 14, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        db.execute(
            "INSERT INTO sessions VALUES ('m1', '/tmp', 'antigravity', 'antigravity:gemini-4-hydrogen-high', 'MAP Chat', 'live-cascade-1', '[]', ?, 0)",
            rusqlite::params![ts_ms],
        )
        .unwrap();
        drop(db);

        let agy_dir = dir.0.join("agy");
        let agy_cli_dir = dir.0.join("agy-cli");
        let log_dir = agy_cli_dir.join("brain/live-cascade-1/.system_generated/logs");
        fs::create_dir_all(&agy_dir).unwrap();
        fs::create_dir_all(&log_dir).unwrap();

        // Step 1 is already in pricing_ledger_v1.json; Step 2 is only in live transcript.jsonl.
        fs::write(
            agy_dir.join("pricing_ledger_v1.json"),
            serde_json::to_vec(&json!({
                "version": "1.0.0",
                "calls": {
                    "live-cascade-1#1": {
                        "callId": "live-cascade-1#1",
                        "cascadeId": "live-cascade-1",
                        "stepIndex": 1,
                        "source": "cli",
                        "model": "gemini-4-hydrogen-high",
                        "inputTokens": 1000,
                        "cacheTokens": 2000,
                        "outputTokens": 100,
                        "totalTokens": 3100,
                        "costUSD": 0.01,
                        "timestamp": ts_ms
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let mut tf = File::create(log_dir.join("transcript.jsonl")).unwrap();
        writeln!(
            tf,
            "{}",
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-12-02T06:00:00Z",
                "model": "gemini-4-hydrogen-high",
                "input_tokens": 1000,
                "cache_read_tokens": 2000,
                "output_tokens": 100
            })
        )
        .unwrap();
        writeln!(
            tf,
            "{}",
            json!({
                "step_index": 2,
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-12-02T06:05:00Z",
                "model": "gemini-4-hydrogen-high",
                "input_tokens": 500,
                "cache_read_tokens": 3000,
                "output_tokens": 200
            })
        )
        .unwrap();

        let mut collector = UsageCollector::new(CollectorPaths {
            codex_home: dir.0.join("codex"),
            map_db: db_path,
            antigravity_dir: agy_dir,
            antigravity_cli_dir: agy_cli_dir,
            quota_script: None,
        });
        let snap = collector.collect(false);
        let today = Local.timestamp_millis_opt(ts_ms as i64).single().unwrap().date_naive();
        let view = snap.aggregate(today, TimeRange::Today, None, ModelSort::TotalTokens);

        // Step 1 (3100) from ledger + Step 2 (3700) from transcript = 6800, all attributed to MAP.
        assert_eq!(view.by_source[1].1.totals.total, 6800);
        assert_eq!(view.by_source[1].1.totals.requests, 2);
        assert_eq!(view.by_source[2].1.totals.total, 0);
    }
}
