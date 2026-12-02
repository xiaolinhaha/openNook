//! Native Rune dashboard window displaying detailed Codex, MAP, and Antigravity usage.

use crate::usage_stats::{
    AggregatedView, CollectorPaths, ModelRow, ModelSort, SeriesPoint, SessionSummary,
    SourceSummary, TimeRange, UsageSnapshot, UsageSource,
};
use chrono::{Local, TimeZone};
use rune::tok::TextStyle;
use rune::{Align, Color, Cx, El, ScrollSpec, Tx, col, el, icon, row, text};
use std::time::Duration;

pub const SIZE: (f32, f32) = (980.0, 700.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Currency {
    Cny,
    Usd,
}

impl Currency {
    fn toggle(self) -> Self {
        match self {
            Self::Cny => Self::Usd,
            Self::Usd => Self::Cny,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Cny => "¥ CNY",
            Self::Usd => "$ USD",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartMetric {
    Tokens,
    Cost,
    Requests,
}

impl ChartMetric {
    const ALL: [Self; 3] = [Self::Tokens, Self::Cost, Self::Requests];

    fn label(self) -> &'static str {
        match self {
            Self::Tokens => "Token",
            Self::Cost => "费用",
            Self::Requests => "请求",
        }
    }
}

mod c {
    use rune::Color;
    pub fn hex(s: &str) -> Color {
        rune::color::hex(s).unwrap_or(Color::WHITE)
    }
    pub fn bg() -> Color {
        hex("#0c0c0d")
    }
    pub fn panel() -> Color {
        hex("#131418")
    }
    pub fn card() -> Color {
        hex("#191b22")
    }
    pub fn card_alt() -> Color {
        hex("#14161c")
    }
    pub fn line() -> Color {
        hex("#252833")
    }
    pub fn hover() -> Color {
        hex("#ffffff0f")
    }
    pub fn fg() -> Color {
        hex("#f2f2f3")
    }
    pub fn muted() -> Color {
        hex("#8e8e93")
    }
    pub fn faint() -> Color {
        hex("#5f636e")
    }
    pub fn accent() -> Color {
        hex("#3d6df5")
    }
    pub fn codex() -> Color {
        hex("#388bfd")
    }
    pub fn map() -> Color {
        hex("#30d158")
    }
    pub fn antigravity() -> Color {
        hex("#7c9bf8")
    }
    pub fn orange() -> Color {
        hex("#ff9f0a")
    }
    pub fn purple() -> Color {
        hex("#bf5af2")
    }
    pub fn cyan() -> Color {
        hex("#64d2ff")
    }
    pub fn track() -> Color {
        hex("#232630")
    }
}

pub struct UsageDashboard {
    pub range: TimeRange,
    pub source: Option<UsageSource>,
    pub sort: ModelSort,
    pub currency: Currency,
    pub chart_metric: ChartMetric,
    pub snapshot: UsageSnapshot,
    pub refreshing: bool,
}

impl UsageDashboard {
    pub fn new() -> Self {
        Self {
            range: TimeRange::Today,
            source: None,
            sort: ModelSort::TotalTokens,
            currency: Currency::Cny,
            chart_metric: ChartMetric::Tokens,
            snapshot: crate::services::latest_usage_snapshot(),
            refreshing: false,
        }
    }

    /// Re-reads the cached snapshot immediately when the window is opened.
    pub fn refresh_from_service(&mut self) {
        self.snapshot = crate::services::latest_usage_snapshot();
        self.refreshing = true;
        crate::services::refresh_usage_now();
    }
}

pub fn poll(s: &mut UsageDashboard, _t: f64, tx: &mut Tx) -> bool {
    tx.wake_after(Duration::from_secs(2));
    let latest = crate::services::latest_usage_snapshot();
    if latest.generation != s.snapshot.generation || latest.updated_ms != s.snapshot.updated_ms {
        s.snapshot = latest;
        s.refreshing = false;
        return true;
    }
    false
}

pub fn view(s: &UsageDashboard, _: &mut Cx<UsageDashboard>) -> El {
    let today = Local::now().date_naive();
    let agg = s.snapshot.aggregate(today, s.range, s.source, s.sort);

    let body = col()
        .w_full()
        .gap(12.0)
        .pb(14.0)
        .child(kpi_row(s, &agg, s.range))
        .child(quota_strip(&s.snapshot))
        .child(trend_card(s, &agg))
        .child(source_cards(s, &agg))
        .child(model_table(s, &agg))
        .child(recent_sessions_card(&agg));

    col()
        .key("usage-dashboard")
        .w_full()
        .h_full()
        .fill(c::bg())
        .pt(42.0)
        .px(16.0)
        .pb(14.0)
        .gap(10.0)
        .child(header_bar(s))
        .child(filter_bar(s))
        .child(
            col()
                .key("usage-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .radius(14.0)
                .fill(c::panel())
                .border(1.0, c::line())
                .px(18.0)
                .pt(16.0)
                .pb(12.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(16.0)
                .child(body),
        )
}

fn header_bar(s: &UsageDashboard) -> El {
    let updated = format_clock_time(s.snapshot.updated_ms);
    let refresh_label = if s.refreshing { "同步中…" } else { "↻ 刷新" };

    row()
        .w_full()
        .items_center()
        .justify_between()
        .child(
            row()
                .gap(10.0)
                .items_center()
                .child(
                    row()
                        .size(34.0, 34.0)
                        .radius(9.0)
                        .fill(c::accent().alpha(0.16))
                        .border(1.0, c::accent().alpha(0.35))
                        .items_center()
                        .justify_center()
                        .child(glyph("activity", 17.0, c::accent())),
                )
                .child(
                    col()
                        .gap(2.0)
                        .child(label("AI 使用量看板", 17.0, 700.0, c::fg()))
                        .child(label(
                            format!(
                                "统计 Codex · MAP · Antigravity 全维用量与参考费用（1 USD ≈ ¥{:.2}）",
                                s.snapshot.cny_rate
                            ),
                            11.5,
                            400.0,
                            c::muted(),
                        )),
                ),
        )
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(label(format!("更新于 {updated}"), 11.5, 400.0, c::faint()))
                .child(
                    row()
                        .key("usage/currency")
                        .h(30.0)
                        .px(10.0)
                        .radius(8.0)
                        .fill(c::card())
                        .border(1.0, c::line())
                        .hover(c::hover())
                        .items_center()
                        .on_press(|s: &mut UsageDashboard| s.currency = s.currency.toggle())
                        .child(label(s.currency.label(), 12.0, 600.0, c::map())),
                )
                .child(
                    row()
                        .key("usage/refresh")
                        .h(30.0)
                        .px(12.0)
                        .radius(8.0)
                        .fill(c::card())
                        .border(1.0, c::line())
                        .hover(c::hover())
                        .items_center()
                        .on_press(|s: &mut UsageDashboard| {
                            s.refreshing = true;
                            crate::services::refresh_usage_now();
                        })
                        .child(label(refresh_label, 12.0, 600.0, c::fg())),
                ),
        )
}

fn filter_bar(s: &UsageDashboard) -> El {
    let mut range_pills = row()
        .gap(4.0)
        .padding(3.0)
        .radius(10.0)
        .fill(c::panel())
        .border(1.0, c::line());

    for range in TimeRange::ALL {
        let active = s.range == range;
        range_pills = range_pills.child(
            row()
                .key(format!("range/{}", range.label()))
                .h(26.0)
                .px(12.0)
                .radius(7.0)
                .items_center()
                .fill(if active { c::accent() } else { Color::TRANSPARENT })
                .hover(if active { c::accent() } else { c::hover() })
                .on_press(move |s: &mut UsageDashboard| s.range = range)
                .child(label(
                    range.label(),
                    12.0,
                    if active { 600.0 } else { 500.0 },
                    if active { c::fg() } else { c::muted() },
                )),
        );
    }

    let sources: [(Option<UsageSource>, &str, Color); 4] = [
        (None, "全部来源", c::fg()),
        (Some(UsageSource::Codex), "Codex", c::codex()),
        (Some(UsageSource::Map), "MAP", c::map()),
        (Some(UsageSource::Antigravity), "Antigravity", c::antigravity()),
    ];
    let mut source_pills = row()
        .gap(4.0)
        .padding(3.0)
        .radius(10.0)
        .fill(c::panel())
        .border(1.0, c::line());

    for (src, name, dot) in sources {
        let active = s.source == src;
        let mut pill = row()
            .key(format!("src/{name}"))
            .h(26.0)
            .px(10.0)
            .gap(5.0)
            .radius(7.0)
            .items_center()
            .fill(if active { c::card() } else { Color::TRANSPARENT })
            .border(1.0, if active { c::line() } else { Color::TRANSPARENT })
            .hover(c::hover())
            .on_press(move |s: &mut UsageDashboard| s.source = src);
        if src.is_some() {
            pill = pill.child(el().size(6.0, 6.0).radius(3.0).fill(dot));
        }
        pill = pill.child(label(
            name,
            12.0,
            if active { 600.0 } else { 500.0 },
            if active { c::fg() } else { c::muted() },
        ));
        source_pills = source_pills.child(pill);
    }

    row()
        .w_full()
        .items_center()
        .justify_between()
        .child(range_pills)
        .child(source_pills)
}

fn kpi_row(s: &UsageDashboard, agg: &AggregatedView, range: TimeRange) -> El {
    let t = &agg.grand_total;
    let uncached = t.uncached_input();
    let delta_text = match (range, agg.prev_total) {
        (TimeRange::All, _) => format!("覆盖 {} 个活跃日", agg.active_days),
        (_, Some(prev)) if prev > 0 => {
            let diff = ((t.total as f64 - prev as f64) / prev as f64) * 100.0;
            let sign = if diff >= 0.0 { "+" } else { "" };
            format!(
                "较上周期 {sign}{diff:.1}% · 日均 {}",
                fmt_tokens(t.total / agg.active_days.max(1) as u64)
            )
        }
        _ => format!(
            "{} 个活跃日 · 日均 {}",
            agg.active_days,
            fmt_tokens(t.total / agg.active_days.max(1) as u64)
        ),
    };

    let comp_sum = (uncached + t.cache_read + t.output + t.thinking).max(1) as f64;
    let bar_w = 186.0f32;
    let w_in = ((uncached as f64 / comp_sum) * bar_w as f64) as f32;
    let w_cache = ((t.cache_read as f64 / comp_sum) * bar_w as f64) as f32;
    let w_out = ((t.output as f64 / comp_sum) * bar_w as f64) as f32;
    let w_think = (bar_w - w_in - w_cache - w_out).max(0.0);

    let cost_text = format!(
        "{}{}",
        fmt_money(t.cost_usd, s.currency, s.snapshot.cny_rate),
        if t.unpriced_requests > 0 { "+" } else { "" }
    );
    let cost_sub = if t.unpriced_requests > 0 {
        format!("{} 次调用未匹配单价", fmt_count(t.unpriced_requests))
    } else {
        "官方 API 参考单价估算".into()
    };
    let avg_req_cost = if t.requests > 0 {
        format!(
            "平均每次 {}",
            fmt_money(t.cost_usd / t.requests as f64, s.currency, s.snapshot.cny_rate)
        )
    } else {
        "暂无调用".into()
    };

    row()
        .w_full()
        .gap(10.0)
        .child(kpi_card(
            "Token",
            fmt_tokens(t.total),
            format!(
                "输入 {} · 输出 {} · 缓存 {}",
                fmt_tokens(uncached),
                fmt_tokens(t.output + t.thinking),
                fmt_tokens(t.cache_read)
            ),
            c::fg(),
            label(delta_text, 10.5, 500.0, c::faint()).truncate(),
        ))
        .child(kpi_card(
            "请求 / 轮次",
            fmt_count(t.requests),
            format!(
                "活跃模型 {} 个 · 活跃会话 {} 个",
                agg.active_models,
                agg.sessions.len()
            ),
            c::fg(),
            label(
                format!("平均每次 {}", fmt_tokens(t.total / t.requests.max(1))),
                10.5,
                500.0,
                c::faint(),
            ),
        ))
        .child(kpi_card(
            "估算费用",
            cost_text,
            cost_sub,
            c::map(),
            label(avg_req_cost, 10.5, 500.0, c::faint()),
        ))
        .child(kpi_card(
            "缓存命中率",
            format!("{:.2}%", t.cache_hit_pct()),
            format!(
                "占提示词 · 命中 {}/{}",
                fmt_tokens(t.cache_read),
                fmt_tokens(uncached + t.cache_read)
            ),
            c::cyan(),
            row()
                .w(bar_w)
                .h(5.0)
                .radius(2.5)
                .fill(c::track())
                .clip_rounded(2.5)
                .child(el().h(5.0).w(w_in).fill(c::codex()))
                .child(el().h(5.0).w(w_cache).fill(c::map()))
                .child(el().h(5.0).w(w_out).fill(c::orange()))
                .child(el().h(5.0).w(w_think).fill(c::purple())),
        ))
}

fn kpi_card(title: &str, value: String, sub: String, val_color: Color, footer: El) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .padding(12.0)
        .gap(5.0)
        .radius(12.0)
        .fill(c::card())
        .border(1.0, c::line())
        .child(label(title, 11.0, 500.0, c::muted()))
        .child(label_tnum(value, 22.0, 700.0, val_color))
        .child(label(sub, 10.5, 400.0, c::muted()).truncate())
        .child(footer)
}

fn quota_strip(snap: &UsageSnapshot) -> El {
    let codex_5h = snap.codex_quota.as_ref().and_then(|q| q.five_hour_remaining_pct);
    let codex_7d = snap.codex_quota.as_ref().and_then(|q| q.weekly_remaining_pct);

    let agy_text = match &snap.antigravity_plan {
        Some(p) => format!(
            "{} · Prompt {} · Flow {} · 本月账本 ${:.2}",
            p.tier_name,
            p.prompt_available.map_or("--".into(), |v| v.to_string()),
            p.flow_available.map_or("--".into(), |v| v.to_string()),
            p.month_cost_usd
        ),
        None => "Antigravity 订阅状态暂不可用".into(),
    };

    row()
        .w_full()
        .px(14.0)
        .py(9.0)
        .gap(18.0)
        .radius(10.0)
        .fill(c::card())
        .border(1.0, c::line())
        .items_center()
        .justify_between()
        .child(
            row()
                .gap(14.0)
                .items_center()
                .child(quota_bar_pill("Codex 5h", codex_5h, c::map()))
                .child(quota_bar_pill("Codex 7d", codex_7d, c::codex())),
        )
        .child(label(agy_text, 11.0, 500.0, c::muted()).truncate())
}

fn quota_bar_pill(name: &str, pct: Option<f64>, color: Color) -> El {
    let fill_w = pct.map_or(0.0, |p| (p / 100.0 * 72.0).clamp(0.0, 72.0) as f32);
    row()
        .gap(7.0)
        .items_center()
        .child(label(name, 11.0, 500.0, c::muted()))
        .child(
            row()
                .w(72.0)
                .h(5.0)
                .radius(2.5)
                .fill(c::track())
                .child(el().h(5.0).w(fill_w).radius(2.5).fill(color)),
        )
        .child(label_tnum(fmt_pct(pct), 11.0, 600.0, c::fg()))
}

fn trend_card(s: &UsageDashboard, agg: &AggregatedView) -> El {
    let metric = s.chart_metric;
    let val_of = |p: &SeriesPoint| -> (f64, f64, f64, f64) {
        match metric {
            ChartMetric::Tokens => (p.codex as f64, p.map as f64, p.antigravity as f64, p.total as f64),
            ChartMetric::Cost => (p.codex_cost, p.map_cost, p.antigravity_cost, p.total_cost),
            ChartMetric::Requests => (
                p.codex_reqs as f64,
                p.map_reqs as f64,
                p.antigravity_reqs as f64,
                p.total_reqs as f64,
            ),
        }
    };

    let max_val = agg
        .series
        .iter()
        .map(|p| val_of(p).3)
        .fold(0.0f64, f64::max)
        .max(1e-9);
    let fmt_axis = |v: f64| -> String {
        match metric {
            ChartMetric::Tokens => fmt_tokens(v.round() as u64),
            ChartMetric::Cost => fmt_money(v, s.currency, s.snapshot.cny_rate),
            ChartMetric::Requests => fmt_count(v.round() as u64),
        }
    };

    let chart_h = 122.0f32;
    let total_bars = agg.series.len().max(1);
    let label_step = if total_bars <= 10 {
        1
    } else if total_bars <= 24 {
        3
    } else {
        4
    };

    let y_axis = col()
        .w(56.0)
        .h(chart_h + 22.0)
        .justify_between()
        .pb(20.0)
        .pr(6.0)
        .child(label_tnum(fmt_axis(max_val), 9.5, 400.0, c::faint()).align(Align::End).w_full())
        .child(
            label_tnum(fmt_axis(max_val * 2.0 / 3.0), 9.5, 400.0, c::faint())
                .align(Align::End)
                .w_full(),
        )
        .child(
            label_tnum(fmt_axis(max_val / 3.0), 9.5, 400.0, c::faint())
                .align(Align::End)
                .w_full(),
        )
        .child(label_tnum("0", 9.5, 400.0, c::faint()).align(Align::End).w_full());

    let mut bars = row().grow(1.0).min_w(0.0).h(chart_h + 22.0).gap(4.0).items_end();
    for (idx, point) in agg.series.iter().enumerate() {
        let (v_codex, v_map, v_agy, v_total) = val_of(point);
        let total_h = if v_total <= 0.0 {
            2.0
        } else {
            ((v_total / max_val) * chart_h as f64)
                .max(4.0)
                .min(chart_h as f64) as f32
        };
        let scale = if v_total > 0.0 {
            total_h as f64 / v_total
        } else {
            0.0
        };
        let h_codex = (v_codex * scale) as f32;
        let h_map = (v_map * scale) as f32;
        let h_agy = (v_agy * scale) as f32;

        let show_lbl = idx % label_step == 0 || idx + 1 == total_bars;
        let x_lbl = if show_lbl { point.label.as_str() } else { "" };

        let stack = if v_total <= 0.0 {
            el().w_full().h(2.0).radius(1.0).fill(c::track())
        } else {
            col()
                .w_full()
                .h(total_h)
                .radius(3.0)
                .clip_rounded(3.0)
                .justify_end()
                .child(el().w_full().h(h_agy).fill(c::antigravity()))
                .child(el().w_full().h(h_map).fill(c::map()))
                .child(el().w_full().h(h_codex).fill(c::codex()))
        };

        bars = bars.child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h(chart_h + 22.0)
                .justify_end()
                .items_center()
                .gap(5.0)
                .child(stack)
                .child(
                    label(x_lbl, 9.5, 400.0, c::faint())
                        .h(14.0)
                        .align(Align::Center),
                ),
        );
    }

    let mut metric_pills = row()
        .gap(3.0)
        .padding(3.0)
        .radius(8.0)
        .fill(c::card_alt())
        .border(1.0, c::line());
    for m in ChartMetric::ALL {
        let active = s.chart_metric == m;
        metric_pills = metric_pills.child(
            row()
                .key(format!("metric/{}", m.label()))
                .h(22.0)
                .px(9.0)
                .radius(6.0)
                .items_center()
                .fill(if active { c::card() } else { Color::TRANSPARENT })
                .border(1.0, if active { c::line() } else { Color::TRANSPARENT })
                .hover(c::hover())
                .on_press(move |s: &mut UsageDashboard| s.chart_metric = m)
                .child(label(
                    m.label(),
                    10.5,
                    if active { 600.0 } else { 400.0 },
                    if active { c::fg() } else { c::muted() },
                )),
        );
    }

    let period_title = match s.range {
        TimeRange::Today => "今日 24 小时分布",
        TimeRange::Week => "近 7 天趋势",
        TimeRange::Month => "本月每日趋势",
        TimeRange::All => "历史按月趋势",
    };

    col()
        .w_full()
        .padding(14.0)
        .gap(10.0)
        .radius(12.0)
        .fill(c::card())
        .border(1.0, c::line())
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    row()
                        .gap(10.0)
                        .items_center()
                        .child(metric_pills)
                        .child(label(period_title, 13.0, 600.0, c::fg()))
                        .child(label(
                            format!("峰值 {}", fmt_axis(max_val)),
                            11.0,
                            400.0,
                            c::faint(),
                        )),
                )
                .child(
                    row()
                        .gap(12.0)
                        .items_center()
                        .child(legend_dot("Codex", c::codex()))
                        .child(legend_dot("MAP", c::map()))
                        .child(legend_dot("Antigravity", c::antigravity())),
                ),
        )
        .child(if agg.series.is_empty() {
            row()
                .w_full()
                .h(90.0)
                .items_center()
                .justify_center()
                .child(label("当前范围暂无用量记录", 12.0, 400.0, c::faint()))
        } else {
            row().w_full().items_end().child(y_axis).child(bars)
        })
}

fn legend_dot(name: &str, color: Color) -> El {
    row()
        .gap(5.0)
        .items_center()
        .child(el().size(7.0, 7.0).radius(3.5).fill(color))
        .child(label(name, 11.0, 500.0, c::muted()))
}

fn source_cards(s: &UsageDashboard, agg: &AggregatedView) -> El {
    let total_all = agg
        .by_source
        .iter()
        .map(|(_, src_sum)| src_sum.totals.total)
        .sum::<u64>()
        .max(1);

    let mut grid = row().w_full().gap(10.0);
    for (src, summary) in &agg.by_source {
        let color = source_color(*src);
        let pct = (summary.totals.total as f64 / total_all as f64) * 100.0;
        let extra = match src {
            UsageSource::Codex => s.snapshot.codex_quota.as_ref().map(|q| {
                format!(
                    "5h 剩 {} · 周剩 {}",
                    fmt_pct(q.five_hour_remaining_pct),
                    fmt_pct(q.weekly_remaining_pct)
                )
            }),
            UsageSource::Map => Some(format_subchannels(summary)),
            UsageSource::Antigravity => {
                let mut parts = vec![format_subchannels(summary)];
                if let Some(p) = &s.snapshot.antigravity_plan {
                    parts.push(format!(
                        "{} · 本月参考 {}",
                        p.tier_name,
                        fmt_money(p.month_cost_usd, s.currency, s.snapshot.cny_rate)
                    ));
                }
                Some(parts.join(" | "))
            }
        };

        grid = grid.child(source_card_item(s, *src, summary, color, pct, extra));
    }
    grid
}

fn source_card_item(
    s: &UsageDashboard,
    src: UsageSource,
    summary: &SourceSummary,
    color: Color,
    pct: f64,
    extra: Option<String>,
) -> El {
    let t = &summary.totals;
    let cost_str = fmt_money(t.cost_usd, s.currency, s.snapshot.cny_rate);
    col()
        .grow(1.0)
        .min_w(0.0)
        .padding(12.0)
        .gap(6.0)
        .radius(12.0)
        .fill(c::card())
        .border(1.0, c::line())
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    row()
                        .gap(6.0)
                        .items_center()
                        .child(el().size(8.0, 8.0).radius(4.0).fill(color))
                        .child(label(src.label(), 13.0, 600.0, c::fg())),
                )
                .child(label_tnum(format!("{pct:.1}%"), 11.5, 600.0, color)),
        )
        .child(
            row()
                .w_full()
                .items_end()
                .justify_between()
                .child(label_tnum(fmt_tokens(t.total), 18.0, 700.0, c::fg()))
                .child(label_tnum(
                    format!("{} 次 · {cost_str}", fmt_count(t.requests)),
                    11.0,
                    500.0,
                    c::map(),
                )),
        )
        .child(
            label(
                format!(
                    "入 {} · 缓 {} ({:.0}%) · 出 {}",
                    fmt_tokens(t.uncached_input()),
                    fmt_tokens(t.cache_read),
                    t.cache_hit_pct(),
                    fmt_tokens(t.output + t.thinking)
                ),
                10.5,
                400.0,
                c::muted(),
            )
            .truncate(),
        )
        .child(
            label(
                extra.unwrap_or_else(|| "暂无子渠道明细".into()),
                10.0,
                400.0,
                c::faint(),
            )
            .truncate(),
        )
}

fn model_table(s: &UsageDashboard, agg: &AggregatedView) -> El {
    let mut sort_pills = row().gap(4.0).items_center();
    for sort in ModelSort::ALL {
        let active = s.sort == sort;
        sort_pills = sort_pills.child(
            row()
                .key(format!("sort/{}", sort.label()))
                .h(24.0)
                .px(8.0)
                .radius(6.0)
                .items_center()
                .fill(if active { c::accent().alpha(0.22) } else { Color::TRANSPARENT })
                .border(1.0, if active { c::accent() } else { c::line() })
                .hover(c::hover())
                .on_press(move |s: &mut UsageDashboard| s.sort = sort)
                .child(label(
                    sort.label(),
                    10.5,
                    if active { 600.0 } else { 400.0 },
                    if active { c::fg() } else { c::muted() },
                )),
        );
    }

    let header = row()
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(8.0)
        .items_center()
        .child(label("模型与来源", 11.0, 600.0, c::faint()).grow(1.0).min_w(0.0))
        .child(label("请求", 11.0, 600.0, c::faint()).w(54.0).align(Align::End))
        .child(label("输入", 11.0, 600.0, c::faint()).w(70.0).align(Align::End))
        .child(label("缓存(命中)", 11.0, 600.0, c::faint()).w(104.0).align(Align::End))
        .child(label("输出/思考", 11.0, 600.0, c::faint()).w(80.0).align(Align::End))
        .child(label("总计 & 占比", 11.0, 600.0, c::faint()).w(134.0).align(Align::End))
        .child(label("参考费用", 11.0, 600.0, c::faint()).w(74.0).align(Align::End));

    let mut list = col().w_full().gap(4.0);
    if agg.models.is_empty() {
        list = list.child(
            row()
                .w_full()
                .h(64.0)
                .items_center()
                .justify_center()
                .child(label("所选条件下没有模型使用记录", 12.0, 400.0, c::faint())),
        );
    } else {
        for (idx, row_data) in agg.models.iter().enumerate() {
            list = list.child(model_row_view(s, idx, row_data));
        }
    }

    col()
        .w_full()
        .padding(14.0)
        .gap(8.0)
        .radius(12.0)
        .fill(c::card())
        .border(1.0, c::line())
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(label(
                    format!("各模型详细用量（共 {} 个模型）", agg.models.len()),
                    13.5,
                    600.0,
                    c::fg(),
                ))
                .child(sort_pills),
        )
        .child(header)
        .child(el().w_full().h(1.0).fill(c::line()))
        .child(list)
}

fn model_row_view(s: &UsageDashboard, idx: usize, m: &ModelRow) -> El {
    let color = source_color(m.source);
    let t = &m.totals;
    let bar_fill = ((m.share_pct / 100.0) * 62.0).clamp(2.0, 62.0) as f32;
    let sub_text = m
        .subsources
        .iter()
        .map(|sub| format_subsource_tag(sub))
        .collect::<Vec<_>>()
        .join(" / ");
    let mut meta_parts = vec![format!("{} · {sub_text}", m.source.label())];
    if let Some(tps) = t.avg_tps() {
        meta_parts.push(format!("{tps:.0} tok/s"));
    }
    if let Some(ttft) = t.avg_ttft_sec() {
        meta_parts.push(format!("首字 {ttft:.1}s"));
    }

    let cost_display = if t.cost_usd > 0.0 {
        format!(
            "{}{}",
            fmt_money(t.cost_usd, s.currency, s.snapshot.cny_rate),
            if t.unpriced_requests > 0 { "+" } else { "" }
        )
    } else {
        "--".into()
    };

    row()
        .key(format!("model/{idx}/{}", m.model))
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .radius(8.0)
        .fill(if idx % 2 == 0 { c::card_alt() } else { Color::TRANSPARENT })
        .items_center()
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .items_center()
                .child(el().size(7.0, 7.0).radius(3.5).fill(color))
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .gap(2.0)
                        .child(label(&m.model, 12.5, 600.0, c::fg()).truncate())
                        .child(label(meta_parts.join(" · "), 10.0, 400.0, c::faint()).truncate()),
                ),
        )
        .child(
            label_tnum(fmt_count(t.requests), 11.5, 500.0, c::muted())
                .w(54.0)
                .align(Align::End),
        )
        .child(
            label_tnum(fmt_tokens(t.uncached_input()), 11.5, 500.0, c::muted())
                .w(70.0)
                .align(Align::End),
        )
        .child(
            label_tnum(
                format!("{} ({:.0}%)", fmt_tokens(t.cache_read), t.cache_hit_pct()),
                11.5,
                500.0,
                c::map(),
            )
            .w(104.0)
            .align(Align::End),
        )
        .child(
            label_tnum(fmt_tokens(t.output + t.thinking), 11.5, 500.0, c::orange())
                .w(80.0)
                .align(Align::End),
        )
        .child(
            row()
                .w(134.0)
                .gap(6.0)
                .items_center()
                .justify_end()
                .child(
                    row()
                        .w(62.0)
                        .h(5.0)
                        .radius(2.5)
                        .fill(c::track())
                        .child(el().h(5.0).w(bar_fill).radius(2.5).fill(color)),
                )
                .child(
                    label_tnum(fmt_tokens(t.total), 12.0, 600.0, c::fg())
                        .w(66.0)
                        .align(Align::End),
                ),
        )
        .child(
            label_tnum(
                cost_display,
                11.5,
                600.0,
                if t.cost_usd > 0.0 { c::map() } else { c::faint() },
            )
            .w(74.0)
            .align(Align::End),
        )
}

fn recent_sessions_card(agg: &AggregatedView) -> El {
    let mut rows = col().w_full().gap(4.0);
    if agg.sessions.is_empty() {
        rows = rows.child(label("当前周期暂无会话明细", 12.0, 400.0, c::faint()).py(10.0));
    } else {
        for (idx, sess) in agg.sessions.iter().take(10).enumerate() {
            rows = rows.child(session_row(idx, sess));
        }
    }

    col()
        .w_full()
        .padding(14.0)
        .gap(8.0)
        .radius(12.0)
        .fill(c::card())
        .border(1.0, c::line())
        .child(label("近期活跃会话明细", 13.5, 600.0, c::fg()))
        .child(rows)
}

fn session_row(idx: usize, s: &SessionSummary) -> El {
    let color = source_color(s.source);
    row()
        .key(format!("sess/{idx}/{}", s.id))
        .w_full()
        .px(10.0)
        .py(7.0)
        .gap(10.0)
        .radius(8.0)
        .fill(c::card_alt())
        .items_center()
        .child(
            row()
                .px(6.0)
                .h(20.0)
                .radius(5.0)
                .fill(color.alpha(0.16))
                .border(1.0, color.alpha(0.35))
                .items_center()
                .child(label(format_subsource_tag(&s.subsource), 10.0, 600.0, color)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.5)
                .child(label(&s.title, 12.0, 500.0, c::fg()).truncate())
                .child(
                    label(
                        format!("{} · {}", s.model, format_clock_time(s.updated_ms)),
                        10.0,
                        400.0,
                        c::faint(),
                    )
                    .truncate(),
                ),
        )
        .child(label_tnum(
            format!("{} 次", fmt_count(s.totals.requests)),
            11.0,
            400.0,
            c::muted(),
        ))
        .child(
            label_tnum(fmt_tokens(s.totals.total), 12.0, 600.0, c::fg())
                .w(78.0)
                .align(Align::End),
        )
}

fn glyph(name: &str, size: f32, color: Color) -> El {
    match crate::icons::get(name, std::path::Path::new("/")) {
        Some(i) => icon(i, size).color(color),
        None => el().size(size, size),
    }
}

fn label(s: impl Into<String>, size: f32, weight: f32, color: Color) -> El {
    text(s.into()).font(TextStyle::new(size, weight)).color(color)
}

fn label_tnum(s: impl Into<String>, size: f32, weight: f32, color: Color) -> El {
    let mut style = TextStyle::new(size, weight);
    style.features = "'tnum' 1";
    text(s.into()).font(style).color(color)
}

fn source_color(source: UsageSource) -> Color {
    match source {
        UsageSource::Codex => c::codex(),
        UsageSource::Map => c::map(),
        UsageSource::Antigravity => c::antigravity(),
    }
}

fn format_subsource_tag(sub: &str) -> String {
    match sub {
        "codex:cli" => "Codex CLI/App".into(),
        "map:codex" => "MAP·Codex".into(),
        "map:antigravity" => "MAP·Antigravity".into(),
        "map:grok" => "MAP·Grok".into(),
        "antigravity:desktop" => "Agy Desktop".into(),
        "antigravity:cli" => "Agy CLI".into(),
        other => other.to_owned(),
    }
}

fn format_subchannels(summary: &SourceSummary) -> String {
    if summary.subchannels.is_empty() {
        return "暂无细项".into();
    }
    summary
        .subchannels
        .iter()
        .map(|(k, v)| format!("{} {}", format_subsource_tag(k), fmt_tokens(v.total)))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn fmt_money(usd: f64, currency: Currency, cny_rate: f64) -> String {
    match currency {
        Currency::Cny => format!("¥{:.2}", usd * cny_rate),
        Currency::Usd => format!("${usd:.2}"),
    }
}

fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2}B", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else if n >= 1_000 {
        format!("{:.2}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn fmt_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn fmt_pct(v: Option<f64>) -> String {
    match v {
        Some(p) => format!("{p:.0}%"),
        None => "--".into(),
    }
}

fn format_clock_time(ms: u64) -> String {
    if ms == 0 {
        return "--:--".into();
    }
    Local
        .timestamp_millis_opt(ms as i64)
        .single()
        .map_or_else(|| "--:--".into(), |dt| dt.format("%m-%d %H:%M:%S").to_string())
}

#[allow(dead_code)]
fn _keep_paths_used() -> CollectorPaths {
    CollectorPaths::default_system()
}
