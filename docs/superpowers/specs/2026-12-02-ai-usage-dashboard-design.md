# AI 使用量统计与详情看板设计文档

## 1. 目标与范围

在 openNook 中新增统一的 **AI 使用量统计与原生看板** 功能，覆盖本地三套 AI 工具链：
- **Codex**（独立终端 / App 会话 `~/.codex/sessions/**/rollout-*.jsonl` + `codex app-server` 5h/7d 配额）
- **MAP**（`~/Library/Application Support/com.xiaolinhaha.map/monocode.db`，包含 `codex`、`antigravity`、`grok` 等全部调度池模型）
- **Antigravity**（`~/.gemini/antigravity/pricing_ledger_v1.json` 与 `token_usage_archive_v2.json`，覆盖 Desktop 与 CLI）

呈现方式分为两层：
1. **刘海 Tab 简略视图（`ai-workbench`）**：在顶部新增紧凑的「今日用量总览条」，展示今日总 Token、Codex / MAP / Antigravity 简略汇总，以及「用量详情 ↗」入口按钮；下方继续保留实时运行任务与待命卡片。
2. **原生弹出详细看板（`usage-dashboard` 独立窗口）**：点击「用量详情 ↗」后收起刘海并弹出深色原生 Rune 窗口，展示 **今天 / 本周 / 本月 / 全部** 多时间维度、来源筛选、Token 构成拆解（Input / Output / Cache / Reasoning）、分时段趋势柱状图、各模型详细排行榜与配额/估算费用。

---

## 2. 架构设计

### 2.1 数据流与共享状态

```text
~/.codex/sessions/**/rollout-*.jsonl ──┐
codex app-server (quota.sh) ───────────┼─▶ usage_stats.rs (增量采集 + 去重 + 按日/小时/模型聚合)
~/Library/.../map/monocode.db ─────────┤        │
~/.gemini/antigravity/*.json ──────────┘        ├──▶ Store("usageStats") ──▶ ai-workbench/main.js (刘海顶部总览)
                                                └──▶ UsageDashboard 窗口 (WindowSpec "usage-dashboard")
```

- **采集器 (`crates/nook/src/usage_stats.rs`)**：
  - 定义强类型结构 `UsageSnapshot`（供原生 `UsageDashboard` 窗口直接使用）以及紧凑的序列化方法 `to_summary_json()`（发布到 `Store` 的 `"usageStats"` 主题供 `ai-workbench` 模组读取）。
  - **增量缓存**：
    - Codex `rollout-*.jsonl` 按 `(path, modified, len)` 缓存已解析字节偏移量与按 `(date_local, hour, model)` 聚合的 Token 累加器；文件未增长则 O(1) 跳过。
    - Antigravity `pricing_ledger_v1.json` 与 `token_usage_archive_v2.json` 按 `(modified, len)` 缓存解析结果，避免每轮重复反序列化十几 MB JSON。
    - MAP `monocode.db` 使用 `SQLITE_OPEN_READ_ONLY` + `busy_timeout(100ms)` 只读查询 `sessions` 表，并按 `(session_id, updated_at)` 缓存 `blocks_json` 解析结果。
- **后台服务 (`crates/nook/src/services.rs`)**：
  - 提供 `start_usage(store)` 与 `refresh_usage()`（使用 `Arc<Mutex<UsageCollector>>` + `OnceLock` 保存最新 `UsageSnapshot` 供窗口按需读取和手动刷新）。
  - 首次有订阅者（`"usageStats"` 被 `ai-workbench` 读取）或用户打开看板窗口时启动后台采集线程，每 15 秒刷新一次增量数据（Codex 配额沿用 5 分钟间隔以免频繁拉起子进程），有变更才更新快照并发布 `"usageStats"`。

### 2.2 精确去重与归属规则

1. **Codex**：
   - 从 `session_meta` 提取 `session_id`（缺省用文件名）；从 `turn_context` 跟踪当前 `model`；解析 `event_msg` (`token_count`) 中的 `info.total_token_usage`（按相邻快照做单调增量 delta 计算，避免累计值重复叠加；若单行是 `token_usage_record` 且无 `token_count` 则兜底累加，同一 `turn_id`/文件不重复计入）。
   - 时间戳统一转换为本地时区（`chrono::Local`）得到 `YYYY-MM-DD` 与小时 `0..23`。
2. **MAP**：
   - `codex` / `grok` harness：读取 `sessions.blocks_json` 中 `role == "user"` 的块，提取 `startedAt`、`turnModel`（规范化模型名）、`turnMetrics`（`inputTokens`、`outputTokens`、`cacheReadTokens`、`cacheWriteTokens`）。记录所属来源 `Source::Map`，子来源 `codex` / `grok`。
   - `antigravity` harness：记录 `sessions.provider_session_id` 到集合 `map_agy_cascades`。
3. **Antigravity**：
   - 遍历 `pricing_ledger_v1.json` 的 `calls`（按 `callId` 去重）：
     - 若 `cascadeId` 存在于 `map_agy_cascades`，归属为 **MAP (`antigravity`)**（同时打标其源自 Antigravity 账本，不重复计入独立 Antigravity，确保总和严格不重不漏）。
     - 否则归属为 **Antigravity (`desktop` / `cli`)**。
   - 提取 `inputTokens`、`cacheTokens`（含 `cacheReadTokens`）、`outputTokens`、`thinkingTokens`、`totalTokens`、`costUSD`、`timestamp` / `date`、`modelLabel` / `model`。
   - 读取 `token_usage_archive_v2.json` 中的 `planStatus`（套餐名、`promptCredits`、`flowCredits`）与历史未在 `calls` 中列出的基线汇总（用于全部历史参考信息）。

### 2.3 时间维度与聚合视图

支持 4 个时间范围切换（均基于本地时区）：
- **今天 (`Today`)**：当天 `00:00` 至今，趋势图展示 24 小时（`00`–`23` 时）分时柱状分布。
- **本周 (`Week`)**：最近 7 天（含今天，或自然周—采用近 7 天滚动窗口更直观反映周消耗，附带日期标签 `MM-DD`），趋势图展示每天柱状分布。
- **本月 (`Month`)**：本月 1 日至今（当月自然月每天柱状分布），同时显示本月日均与估算月费。
- **全部 (`All`)**：历史全量记录，趋势图按月（`YYYY-MM`）聚合分布。

### 2.4 UI 设计

1. **刘海 Tab (`crates/nook/mods/ai-workbench/main.js`)**：
   - 在 `ai-workbench-page` 最上方加入 `usage-summary-bar`（高度约 42px，圆角 10px，深黑卡底 `#0d0e12`，`1px #1c1e26` 边框）：
     - 左侧显示今日总 Token（如 `今日 2.45M`）及三来源紧凑值：`Codex · MAP · Antigravity`，配小图标与颜色点；数据尚未就绪时显示 `统计同步中…`。
     - 右侧提供主操作按钮 **「用量详情 ↗」**，点击执行 `run("usage.open")`。
2. **独立看板窗口 (`crates/nook/src/usage_dashboard.rs` + `main.rs` + `island.rs`)**：
   - 在 [main.rs](file:///Users/zjl/develop/AI/tools/openNook/crates/nook/src/main.rs) 注册 `WindowSpec::new("usage-dashboard", ...)`，初始 `visible: false`，尺寸 `(940.0, 660.0)`，最小 `(740.0, 520.0)`。
   - 在 `Island` 新增 `open_usage_dashboard: Option<Box<dyn Fn()>>`，处理 `"usage.open"` 命令：收起刘海并打开聚焦看板窗口。
   - 看板视觉沿用 [settings.rs](file:///Users/zjl/develop/AI/tools/openNook/crates/nook/src/settings.rs) 暗色系（`#0c0c0d` 顶栏 / `#16171a` 画布 / `#1e2025` 卡片 / `#282b33` 边框）：
     - **顶栏**：标题「AI 使用量看板」、时间范围分段切换（今天 / 本周 / 本月 / 全部）、来源过滤（全部 / Codex / MAP / Antigravity）、刷新时间与「↻ 刷新」按钮。
     - **KPI 卡片行（4 张）**：总 Token、Token 构成条（Input / Output / Cache / Thinking）、请求与轮次数、配额与费用参考（Codex 5h/7d 进度 + Antigravity Credits / 估算费用）。
     - **趋势柱状图**：按时段展示总量柱体，按来源分段着色（Codex `#388bfd`、MAP `#30d158`、Antigravity `#7c9bf8`），带数值标注与图例。
     - **模型明细排行榜**：支持按「总 Token / 输出 / 请求数 / 费用」排序，展示每个模型的来源标签、输入、输出、缓存（及命中率）、思考 Token、占比进度条与估算费用。
     - **来源分组对比 & 近期活跃会话**：展示 Codex / MAP (Codex · Antigravity · Grok) / Antigravity (Desktop · CLI) 分组汇总与最近更新会话消耗。

---

## 3. 文件清单

- 新增：`crates/nook/src/usage_stats.rs` — 多源采集、增量缓存、去重归属、时间窗口聚合与单元测试
- 新增：`crates/nook/src/usage_dashboard.rs` — 原生 Rune 看板窗口状态与视图渲染
- 修改：`crates/nook/src/main.rs` — 注册 `usage_stats`、`usage_dashboard` 模块与 `WindowSpec::new("usage-dashboard", ...)`，转发 `Host::wants("usageStats")` 与 `open_usage_dashboard`
- 修改：`crates/nook/src/island.rs` — 新增 `open_usage_dashboard` 回调与 `"usage.open"` 命令处理
- 修改：`crates/nook/src/services.rs` — 新增 `start_usage`、`latest_usage_snapshot`、`refresh_usage_now`
- 修改：`crates/nook/mods/ai-workbench/main.js` — 顶部增加今日用量总览条与「用量详情 ↗」按钮
- 修改：`crates/nook-mods/src/js/nook.js`、`crates/nook-mods/src/js/nook.d.ts` — 暴露 `usageStats()` 读取函数与类型声明
