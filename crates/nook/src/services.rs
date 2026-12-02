//! Live data for mods, from nook-core and the OS, published into the mods' store. Each source
//! has a thread that parks between changes; mods re-render only when what they read moves.

use base64::Engine;
use nook_core::agents::{AgentSession, AgentStatus};
use nook_core::models::RepeatMode;
use nook_core::NowPlayingData;
use nook_mods::Store;
use rune::OverlayHandle;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

static ISLAND_OVERLAYS: OnceLock<Mutex<Vec<OverlayHandle<crate::island::Island>>>> =
    OnceLock::new();
static AGENTS_STARTED: OnceLock<()> = OnceLock::new();
static USAGE_STARTED: OnceLock<()> = OnceLock::new();
static USAGE_SNAPSHOT: OnceLock<Mutex<crate::usage_stats::UsageSnapshot>> = OnceLock::new();
static USAGE_COLLECTOR: OnceLock<
    Mutex<(crate::usage_stats::UsageCollector, Option<Arc<Store>>)>,
> = OnceLock::new();

pub fn attach_islands(overlays: Vec<OverlayHandle<crate::island::Island>>, store: Arc<Store>) {
    let slot = ISLAND_OVERLAYS.get_or_init(|| Mutex::new(Vec::new()));
    *slot.lock().unwrap() = overlays;
    start_agents(store);
}

fn push_map_to_island(map: Value) {
    let handles = ISLAND_OVERLAYS
        .get()
        .map(|m| m.lock().unwrap().clone())
        .unwrap_or_default();
    for handle in handles {
        let map = map.clone();
        handle.update(move |s, tx| s.dolls.apply_map(&map, tx));
    }
}

fn push_codex_to_island(codex: Value, agents: Value) {
    let handles = ISLAND_OVERLAYS
        .get()
        .map(|m| m.lock().unwrap().clone())
        .unwrap_or_default();
    for handle in handles {
        let (codex, agents) = (codex.clone(), agents.clone());
        handle.update(move |s, tx| s.dolls.apply_codex(&codex, &agents, tx));
    }
}

/// Starts the parts of nook-core mods read. Not `nook_core::init`: that also installs the
/// system-HUD replacement, which hides macOS's volume HUD until a mod draws one.
pub fn start_core() {
    let _ = nook_core::runtime();
    if let Err(e) = nook_core::database::init_db() {
        log::warn!("database unavailable ({e}); settings won't persist");
    } else {
        nook_core::settings::load_from_db();
    }
    nook_core::audio::init_audio_state();
    #[cfg(target_os = "macos")]
    let _ = nook_core::audio::prime_media_apps();
}

/// The sources every island uses. Agents start on demand (`start_agents`): scanning processes
/// every two seconds is wasted when no mod reads `agents()`.
pub fn start(store: Arc<Store>) {
    let s = store.clone();
    spawn("nook-media", move || {
        let mut anchor = None;
        loop {
        let np = nook_core::runtime().block_on(nook_core::audio::get_now_playing());
        anchor = next_anchor(anchor, &np, now_ms());
        s.publish("media", media_json(&np, anchor));
        let cadence = if np.is_playing { Duration::from_secs(1) } else { Duration::from_secs(5) };
        nook_core::runtime().block_on(nook_core::audio::wait_media_or_timeout(cadence));
        }
    });
    spawn("nook-apps", move || loop {
        let (apps, map_started) = crate::platform::running_apps();
        store.publish("apps", Value::Array(apps));
        let map = crate::map_status::read(map_started, now_ms());
        if store.publish("mapStatus", map.clone()) {
            push_map_to_island(map);
        }
        std::thread::sleep(Duration::from_secs(2));
    });
}

/// Whether a mod has asked for `location`: a change of the setting publishes again only then.
static LOCATION_WANTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Publishes `location` again after its setting changed, if any mod reads it.
pub fn location_setting_changed(store: Arc<Store>) {
    if LOCATION_WANTED.load(std::sync::atomic::Ordering::Relaxed) {
        request_location(store);
    }
}

/// The system's time zone ("Europe/Berlin"), from /etc/localtime's link into zoneinfo.
fn local_timezone() -> Option<String> {
    let target = std::fs::read_link("/etc/localtime").ok()?;
    let path = target.to_string_lossy();
    Some(path.split_once("zoneinfo/")?.1.to_owned())
}

/// Publishes `location`: the place set in Settings, else the Mac's own (reduced accuracy).
/// Must run on the main thread: CoreLocation answers there.
pub fn request_location(store: Arc<Store>) {
    LOCATION_WANTED.store(true, std::sync::atomic::Ordering::Relaxed);
    let setting = crate::home::read_layout(&crate::home::app_dir()).map(|(l, _)| l.location).unwrap_or_default();
    if let Some(place) = setting.place() {
        log::info!("location: set in Settings");
        store.publish("location", place);
        return;
    }
    let fix = nook_core::location::begin_request();
    spawn("nook-location", move || {
        // An unbundled binary (cargo run) gets no answer at all: CoreLocation needs the app's
        // Info.plist. Don't leave mods waiting forever.
        let answer = nook_core::runtime().block_on(async { tokio::time::timeout(Duration::from_secs(15), fix).await });
        let value = match answer.unwrap_or(Ok(Err("Location didn't answer. It needs openNook.app (scripts/bundle.sh), or set a place in Settings › General › Location.".into()))) {
            Ok(Ok((lat, lon))) => {
                let name = nook_core::runtime().block_on(nook_core::location::begin_reverse_geocode(lat, lon)).ok().flatten();
                json!({ "latitude": lat, "longitude": lon, "name": name, "timezone": local_timezone(), "live": true })
            }
            Ok(Err(e)) => json!({ "error": e }),
            Err(_) => json!({ "error": "Location request ended without an answer." }),
        };
        match value.get("error") {
            Some(e) => log::info!("location: {e}"),
            None => log::info!("location: found"),
        }
        store.publish("location", value);
    });
}

pub fn start_agents(store: Arc<Store>) {
    if AGENTS_STARTED.set(()).is_err() {
        return;
    }
    // Both topics share the same process scan, even if two mods first read different topics.
    store.publish("agents", json!([]));
    store.publish("codexStatus", Value::Null);
    spawn("nook-agents", move || {
        let mut codex = crate::codex_status::Monitor::new();
        loop {
            let (agents, codex_started) = nook_core::agents::snapshot_with_codex();
            let agents_json = Value::Array(agents.iter().map(agent_json).collect());
            let codex_json = codex.poll(SystemTime::now(), codex_started);
            let changed_agents = store.publish("agents", agents_json.clone());
            let changed_codex = store.publish("codexStatus", codex_json.clone());
            if changed_agents || changed_codex {
                push_codex_to_island(codex_json, agents_json);
            }
            let cadence = codex_started.map_or_else(nook_core::agents::poll_interval, |_| Duration::from_secs(2));
            std::thread::sleep(cadence);
        }
    });
}

/// Starts background incremental collection for Codex, MAP, and Antigravity usage.
pub fn start_usage(store: Arc<Store>) {
    let collector = USAGE_COLLECTOR.get_or_init(|| {
        Mutex::new((
            crate::usage_stats::UsageCollector::new(
                crate::usage_stats::CollectorPaths::default_system(),
            ),
            Some(store.clone()),
        ))
    });
    if let Ok(mut guard) = collector.lock() && guard.1.is_none() {
        guard.1 = Some(store.clone());
    }
    if USAGE_STARTED.set(()).is_err() {
        return;
    }
    let snapshot_slot = USAGE_SNAPSHOT.get_or_init(Default::default);
    spawn("nook-usage", move || loop {
        let snap = {
            let mut guard = collector.lock().unwrap();
            let snap = guard.0.collect(false);
            let summary = snap.to_summary_json(chrono::Local::now().date_naive());
            if let Some(st) = &guard.1 {
                st.publish("usageStats", summary);
            }
            snap
        };
        *snapshot_slot.lock().unwrap() = snap;
        std::thread::sleep(Duration::from_secs(15));
    });
}

/// Returns the latest collected usage snapshot without blocking on disk scans.
pub fn latest_usage_snapshot() -> crate::usage_stats::UsageSnapshot {
    let slot = USAGE_SNAPSHOT.get_or_init(Default::default);
    let current = slot.lock().unwrap().clone();
    if current.generation == 0 && USAGE_STARTED.get().is_none() {
        refresh_usage_now();
    }
    current
}

/// Triggers an asynchronous usage refresh on a background worker thread.
pub fn refresh_usage_now() {
    let collector = USAGE_COLLECTOR.get_or_init(|| {
        Mutex::new((
            crate::usage_stats::UsageCollector::new(
                crate::usage_stats::CollectorPaths::default_system(),
            ),
            None,
        ))
    });
    let snapshot_slot = USAGE_SNAPSHOT.get_or_init(Default::default);
    spawn("nook-usage-refresh", move || {
        let Ok(mut guard) = collector.try_lock() else {
            return;
        };
        let snap = guard.0.collect(true);
        let summary = snap.to_summary_json(chrono::Local::now().date_naive());
        if let Some(st) = &guard.1 {
            st.publish("usageStats", summary);
        }
        *snapshot_slot.lock().unwrap() = snap;
    });
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().name(name.into()).spawn(f).expect("service thread");
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Playback position as `(elapsed seconds, at ms)`. Kept while playback follows the clock,
/// so polling doesn't change the published value every second; moves on a seek, a pause or
/// a new track.
pub fn next_anchor(prev: Option<(f64, u64)>, np: &NowPlayingData, now: u64) -> Option<(f64, u64)> {
    let elapsed = np.elapsed_time?;
    if np.is_playing {
        if let Some((e, at)) = prev.filter(|(_, at)| *at > 0) {
            let projected = e + (now.saturating_sub(at)) as f64 / 1000.0;
            if (projected - elapsed).abs() < 1.5 {
                return prev;
            }
        }
        Some((elapsed, now))
    } else {
        // Paused: the position holds; `at` 0 says "don't advance".
        Some((elapsed.floor(), 0))
    }
}

pub fn media_json(np: &NowPlayingData, anchor: Option<(f64, u64)>) -> Value {
    if np.title.as_deref().is_none_or(str::is_empty) {
        return Value::Null;
    }
    let bytes = np.artwork_base64.as_deref()
        .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b.trim()).ok())
        .filter(|b| !b.is_empty());
    let colors = bytes.as_deref().and_then(colors_of);
    let artwork = bytes.map(crate::images::put_art);
    json!({
        "title": np.title,
        "artist": np.artist,
        "album": np.album,
        "duration": np.duration,
        "elapsed": anchor.map(|a| a.0),
        "sampledAt": anchor.map_or(0, |a| a.1),
        "playing": np.is_playing,
        "app": np.app_name,
        "bundleId": np.bundle_id,
        "artwork": artwork,
        "colors": colors,
        "shuffle": np.shuffle,
        "repeat": np.repeat.map(|r| match r { RepeatMode::Off => "off", RepeatMode::One => "one", RepeatMode::All => "all" }),
    })
}

/// The cover's colours, worked out once per cover (the poll repeats the same one every second).
fn colors_of(bytes: &[u8]) -> Option<[String; 3]> {
    static LAST: std::sync::Mutex<Option<(u64, Option<[String; 3]>)>> = std::sync::Mutex::new(None);
    let key = bytes.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
    let mut last = LAST.lock().unwrap();
    if let Some((_, c)) = last.as_ref().filter(|(k, _)| *k == key) {
        return c.clone();
    }
    let c = crate::palette::of(bytes);
    *last = Some((key, c.clone()));
    c
}

pub fn agent_json(a: &AgentSession) -> Value {
    let kind = a.kind.label();
    json!({
        "kind": kind,
        "pid": a.pid,
        "title": a.title(),
        "project": a.project,
        "cwd": a.cwd,
        "status": match a.status { AgentStatus::Working => "working", AgentStatus::Waiting => "waiting" },
        "sessionId": a.session_id,
        "model": a.model,
        "icon": agent_icon(kind),
    })
}

/// The agent's logo, or a terminal for agents without one rune can draw.
fn agent_icon(kind: &str) -> String {
    let name = format!("agent-{}", kind.to_lowercase());
    if crate::icons::get(&name, std::path::Path::new("/")).is_some() { name } else { "terminal".into() }
}

/// Media and agent commands mods `run`. Returns false for a command this doesn't know.
pub fn command(command: &str, args: &Value) -> bool {
    use nook_core::audio;
    type Command = fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>;
    let media = |f: Command| {
        nook_core::runtime().spawn(async move {
            if let Err(e) = f().await {
                log::warn!("media command: {e}");
            }
            audio::note_media_event();
        });
    };
    match command {
        "media.toggle" | "media.play" | "media.pause" => media(|| Box::pin(audio::media_play_pause())),
        "media.next" => media(|| Box::pin(audio::media_next_track())),
        "media.previous" => media(|| Box::pin(audio::media_previous_track())),
        "media.shuffle" => media(|| Box::pin(audio::media_toggle_shuffle())),
        "media.repeat" => media(|| Box::pin(audio::media_toggle_repeat())),
        "media.seek" => {
            let seconds = args.get("seconds").and_then(Value::as_f64).unwrap_or(0.0).max(0.0);
            nook_core::runtime().spawn(async move {
                let _ = audio::media_seek(seconds).await;
                audio::note_media_event();
            });
        }
        "agents.focus" => {
            let pid = args.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32;
            std::thread::spawn(move || nook_core::agents::focus(pid));
        }
        "agents.reveal" => {
            let cwd = args.get("cwd").and_then(Value::as_str).unwrap_or_default().to_owned();
            std::thread::spawn(move || nook_core::agents::reveal(&cwd));
        }
        "open" => {
            let target = args.get("target").and_then(Value::as_str).unwrap_or_default().to_owned();
            if !target.is_empty() {
                std::thread::spawn(move || open::that_detached(target));
            }
        }
        _ => return false,
    }
    true
}
