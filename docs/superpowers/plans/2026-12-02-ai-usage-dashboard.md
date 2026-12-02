# AI Usage Statistics & Native Dashboard Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Collect detailed token, request, cost, and quota usage for Codex, MAP, and Antigravity across day/week/month/all-time windows, show a compact today summary in the notch `ai-workbench` tab, and open a native Rune `usage-dashboard` window on click.

**Architecture:** A Rust collector (`usage_stats.rs`) incrementally parses local Codex rollout JSONL files, MAP `monocode.db`, and Antigravity `pricing_ledger_v1.json` / `token_usage_archive_v2.json` with source attribution and deduplication. `services.rs` publishes a compact summary topic (`usageStats`) for `ai-workbench` and caches the full `UsageSnapshot` for a dedicated `WindowSpec("usage-dashboard")` rendered by `usage_dashboard.rs`.

**Tech Stack:** Rust (`nook`, `nook-mods`, `rune`, `rusqlite`, `serde_json`, `chrono`), QuickJS mod JS (`crates/nook/mods/ai-workbench/main.js`).

---

### Task 1: Usage Collector & Aggregation (`crates/nook/src/usage_stats.rs`)

**Files:**
- Create: `crates/nook/src/usage_stats.rs`

- [ ] **Step 1: Write core data types (`UsageSource`, `TimeRange`, `ModelUsage`, `BucketUsage`, `UsageSnapshot`) and unit tests for time-window filtering, Codex incremental delta parsing, MAP `turnMetrics` extraction, and Antigravity `cascadeId` attribution.**
- [ ] **Step 2: Run `cargo test -p nook usage_stats` to verify initial tests fail before implementation is filled in (or compile & test incrementally).**
- [ ] **Step 3: Implement incremental Codex rollout reader (`~/.codex/sessions/**/rollout-*.jsonl`), MAP `monocode.db` reader, Antigravity `pricing_ledger_v1.json` + `token_usage_archive_v2.json` reader, and `codex app-server` quota reader.**
- [ ] **Step 4: Run `cargo test -p nook usage_stats` and verify all tests pass.**

### Task 2: Service Loop, Store Topic & Window Command Wiring

**Files:**
- Modify: `crates/nook/src/services.rs`
- Modify: `crates/nook/src/island.rs`
- Modify: `crates/nook/src/main.rs`
- Modify: `crates/nook-mods/src/js/nook.js`
- Modify: `crates/nook-mods/src/js/nook.d.ts`

- [ ] **Step 1: Add `start_usage`, `latest_usage_snapshot`, and `refresh_usage_now` to `services.rs`.**
- [ ] **Step 2: Export `usageStats()` in `nook.js` and `nook.d.ts`, and start `services::start_usage` from `OverlayHost::wants("usageStats")` and `services::start` / `check`.**
- [ ] **Step 3: Add `open_usage_dashboard` to `Island` and handle `"usage.open"` in `Island::command`.**
- [ ] **Step 4: Register `WindowSpec::new("usage-dashboard", ...)` in `main.rs` and bind `open_usage_dashboard` on every island overlay.**

### Task 3: Native Usage Dashboard Window (`crates/nook/src/usage_dashboard.rs`)

**Files:**
- Create: `crates/nook/src/usage_dashboard.rs`

- [ ] **Step 1: Implement `UsageDashboard` state (`range`, `source_filter`, `sort_by`, `snapshot`, `refresh`) and `poll`.**
- [ ] **Step 2: Build header controls (Today/Week/Month/All, All/Codex/MAP/Antigravity, Refresh), 4 KPI cards, trend bar chart, source breakdown cards, quota/plan section, sortable model table, and recent high-usage sessions.**
- [ ] **Step 3: Verify compilation and visual layout with `cargo check -p nook` and `cargo test -p nook`.**

### Task 4: Notch `ai-workbench` Summary Bar (`crates/nook/mods/ai-workbench/main.js`)

**Files:**
- Modify: `crates/nook/mods/ai-workbench/main.js`

- [ ] **Step 1: Read `usageStats()` in `ai-workbench/main.js` and render a compact top summary bar showing today's total tokens, Codex/MAP/Antigravity breakdown, and a clickable `"用量详情 ↗"` button triggering `run("usage.open")`.**
- [ ] **Step 2: Run `cargo test` across workspace and `cargo run -p nook -- check crates/nook/mods/ai-workbench` to verify the mod compiles, loads, and passes icon/layout validation.**

### Task 5: End-to-End Verification & Build Check

- [ ] **Step 1: Run full `cargo test` across the workspace.**
- [ ] **Step 2: Run `cargo run -p nook -- check crates/nook/mods/ai-workbench` and inspect rendered output / snapshot metrics.**
- [ ] **Step 3: Check `git status` and review diff cleanliness.**
