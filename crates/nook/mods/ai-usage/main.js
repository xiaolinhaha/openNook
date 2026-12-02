import { View, row, col, div, text, icon } from "nook/ui";
import { island, run, usageStats } from "nook";

function fmtTokens(n) {
  const v = Number(n) || 0;
  if (v >= 1_000_000_000) return `${(v / 1_000_000_000).toFixed(2)}B`;
  if (v >= 1_000_000) return `${(v / 1_000_000).toFixed(2)}M`;
  if (v >= 10_000) return `${(v / 1_000).toFixed(1)}K`;
  if (v >= 1_000) return `${(v / 1_000).toFixed(2)}K`;
  return String(v);
}

function fmtMoney(usd, cnyRate) {
  const val = (Number(usd) || 0) * (Number(cnyRate) || 6.72);
  return `¥${val.toFixed(2)}`;
}

function periodTile(id, title, summary, cnyRate, accent) {
  const total = summary ? fmtTokens(summary.total) : "--";
  const cost = summary ? fmtMoney(summary.costUsd, cnyRate) : "--";
  const sub = summary
    ? `Codex ${fmtTokens(summary.codex)} · MAP ${fmtTokens(summary.map)}`
    : "统计同步中…";
  return col().id(id).flex_1().min_w(0).px(10).py(8).gap(4).rounded(10)
    .bg("#0d0e12").border(1, "#1c1e26")
    .child(
      row().w_full().items_center().justify_between()
        .child(text(title).text_size(9).font_medium().text_color("#8e8e93"))
        .child(text(cost).text_size(9.5).font_bold().text_color("#30d158").tabular_nums())
    )
    .child(text(total).text_size(14).font_bold().text_color(accent).tabular_nums().truncate())
    .child(text(sub).text_size(8).text_color("#6e7681").truncate());
}

function sourceRow(id, name, dotColor, todayVal, weekVal, monthVal, extra) {
  return row().id(id).w_full().h(38).px(12).rounded(10)
    .bg("#0d0e12").border(1, "#1c1e26")
    .items_center().justify_between()
    .child(
      row().gap(8).items_center().min_w(0).flex_1()
        .child(div().size(6).rounded_full().bg(dotColor).flex_none())
        .child(text(name).text_size(10.5).font_bold().text_color("#ffffff").flex_none())
        .when(extra, (r) => r.child(text(extra).text_size(8.5).text_color("#6e7681").truncate()))
    )
    .child(
      row().gap(10).items_center().flex_none()
        .child(text(`日 ${fmtTokens(todayVal)}`).text_size(9).font_medium().text_color("#d1d5db").tabular_nums())
        .child(text(`周 ${fmtTokens(weekVal)}`).text_size(9).text_color("#8e8e93").tabular_nums())
        .child(text(`月 ${fmtTokens(monthVal)}`).text_size(9).text_color("#6e7681").tabular_nums())
    );
}

export default class AiUsage extends View {
  expanded() {
    const state = island();
    const width = (state?.page?.width ?? 560) - 24;
    const usage = usageStats();
    const cnyRate = Number(usage?.cnyRate) || 6.72;
    const today = usage?.today;
    const week = usage?.week;
    const month = usage?.month;
    const codex5h = usage?.codexQuota?.fiveHourRemainingPct;
    const codex7d = usage?.codexQuota?.weeklyRemainingPct;
    const agyPlan = usage?.antigravityPlan;

    const openDashboard = () => run("usage.open");

    const header = row().id("ai-usage-header").w_full().px(2).pb(2)
      .items_center().justify_between()
      .child(
        row().gap(6).items_center()
          .child(icon("chart-column", 13).color("#64d2ff"))
          .child(text("AI 使用量概览").text_size(11).font_bold().text_color("#ffffff"))
          .when(today?.requests, (r) =>
            r.child(text(`· 今日 ${today.requests} 次请求`).text_size(8.5).text_color("#6e7681").tabular_nums())
          )
      )
      .child(
        row().id("ai-usage-detail-btn").h(24).px(10).rounded(6)
          .bg("#152544").border(1, "#2b5cb8")
          .items_center().justify_center().cursor_pointer()
          .hover_bg("#1e3663")
          .on_click(openDashboard)
          .child(text("详细看板 ↗").text_size(8.5).font_bold().text_color("#8ec5ff"))
      );

    const periods = row().id("ai-usage-periods").w_full().gap(6)
      .child(periodTile("period-today", "今日", today, cnyRate, "#ffffff"))
      .child(periodTile("period-week", "本周 (7天)", week, cnyRate, "#64d2ff"))
      .child(periodTile("period-month", "本月", month, cnyRate, "#a5b4fc"));

    const codexExtra = Number.isFinite(codex5h)
      ? `5h 剩 ${Math.round(codex5h)}%${Number.isFinite(codex7d) ? ` · 周剩 ${Math.round(codex7d)}%` : ""}`
      : null;
    const agyExtra = agyPlan
      ? `${agyPlan.tierName} · Prompt ${agyPlan.promptAvailable ?? "--"}`
      : null;

    const sources = col().id("ai-usage-sources").w_full().gap(5)
      .child(sourceRow("src-codex", "Codex", "#388bfd", today?.codex ?? 0, week?.codex ?? 0, month?.codex ?? 0, codexExtra))
      .child(sourceRow("src-map", "MAP 多模型池", "#30d158", today?.map ?? 0, week?.map ?? 0, month?.map ?? 0, "Codex / Antigravity / Grok"))
      .child(sourceRow("src-agy", "Antigravity", "#7c9bf8", today?.antigravity ?? 0, week?.antigravity ?? 0, month?.antigravity ?? 0, agyExtra));

    return col().id("ai-usage-page").w(width).gap(6).px(4).py(6)
      .child(header)
      .child(periods)
      .child(sources);
  }
}
