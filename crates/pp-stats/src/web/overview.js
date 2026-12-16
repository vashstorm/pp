/**
 * Overview page rendering and activity bar chart.
 */

import {
  averageSpeed,
  cacheRate,
  costNote,
  fillBuckets,
  metric,
  overviewTable,
  pricingNotice,
  tokenMixBreakdown,
} from "./analytics-shared.js";
import { cyberpunkOverview } from "./cyberpunk.js";
import { folioOverview } from "./folio.js";
import {
  chartHit,
  descriptions,
  duration,
  h,
  icon,
  localTime,
  money,
  number,
  percent,
  short,
  total,
} from "./format.js";
import { app } from "./state.js";
import { rangeIntervalLabel } from "./style-shared.js";

/** @typedef {import("../../web-types/api.d.ts").AnalyticsResponse} AnalyticsResponse */

/**
 * Renders the Overview activity bar chart SVG.
 * @param {Array<Partial<import("../../web-types/api.d.ts").AggregateBucket> & { timestamp: number }>} buckets
 * @param {"requests" | "tokens" | "cost" | "tokens_per_second" | "avg_ttft_ms"} [mode]
 * @returns {string}
 */
export function chart(buckets, mode = app.activity) {
  /** @type {Record<string, string>} */
  const labels = { tokens_per_second: "Tokens/s", avg_ttft_ms: "TTFT" };
  const label = labels[mode] || mode;
  /** @param {number} value */
  const formatted = (value) =>
    mode === "cost" ? money(value) : mode === "avg_ttft_ms" ? duration(value) : number(value);
  if (!buckets.some((b) => Number(b[mode] ?? 0) > 0)) {
    return '<div class="empty">No data in this range</div>';
  }
  const width = 900;
  const height = 270;
  const left = 42;
  const right = 7;
  const top = 16;
  const bottom = 34;
  const plotW = width - left - right;
  const plotH = height - top - bottom;
  let max = Math.max(...buckets.map((b) => Number(b[mode] ?? 0)), 0.000001);
  const magnitude = 10 ** Math.floor(Math.log10(max));
  max = Math.ceil(max / magnitude) * magnitude;
  const step = plotW / buckets.length;
  const bar = Math.min(60, step * 0.65);
  const labelEvery = Math.max(1, Math.ceil(buckets.length / 12));
  const grid = `<svg viewBox="0 0 ${width} ${height}" preserveAspectRatio="none" role="img" aria-label="${h(label)} over time">${Array.from(
    { length: 5 },
    (_, i) => {
      const y = top + plotH - (i * plotH) / 4;
      return `<line x1="${left}" y1="${y}" x2="${width - right}" y2="${y}"/><text x="${left - 8}" y="${y + 4}" text-anchor="end">${mode === "cost" ? money((max * i) / 4) : mode === "avg_ttft_ms" ? duration((max * i) / 4) : short((max * i) / 4)}</text>`;
    },
  ).join("")}`;
  let bars = "";
  let annotations = "";
  buckets.forEach((b, i) => {
    const raw = b[mode];
    const value = Number(raw ?? 0);
    const failed = Number(b.failed ?? 0);
    const bh = (value / max) * plotH;
    const x = left + step * (i + 0.5) - bar / 2;
    const y = top + plotH - bh;
    const bucketLabel = new Date(b.timestamp).toLocaleString(
      "en-US",
      app.range === "1h" || app.range === "24h"
        ? { hour: "2-digit", minute: "2-digit", hour12: false }
        : { month: "short", day: "numeric" },
    );
    const detail = `${localTime(b.timestamp)}\n${label}: ${raw == null ? "Not reported" : formatted(value)}${mode === "requests" ? `\nFailed: ${number(failed)}` : ""}`;
    bars += `<rect x="${x}" y="${y}" width="${bar}" height="${bh}" fill="var(--accent)"/>${mode === "requests" && failed ? `<rect x="${x}" y="${y}" width="${bar}" height="${(failed / max) * plotH}" fill="var(--red)"/>` : ""}`;
    annotations += `${chartHit(left + step * i, top, step, plotH, detail)}${i % labelEvery === 0 ? `<text x="${x + bar / 2}" y="${height - 12}" text-anchor="middle">${h(bucketLabel)}</text>` : ""}`;
  });
  return `${grid}<g class="chart-bars">${bars}</g>${annotations}</svg>`;
}

/** @param {AnalyticsResponse} payload */
function agentBreakdown(payload) {
  const s = payload.summary;
  const main = payload.by_agent?.main ?? s;
  const sub = payload.by_agent?.subagent ?? {
    requests: 0,
    tokens: 0,
    input_tokens: 0,
    output_tokens: 0,
  };
  const mainTokens = main.tokens ?? total(main);
  const subTokens = sub.tokens ?? total(sub);
  const bothTokensKnown =
    (main.requests === 0 || mainTokens != null) && (sub.requests === 0 || subTokens != null);
  const knownTokens = bothTokensKnown ? (mainTokens ?? 0) + (subTokens ?? 0) : null;
  const totalReqs = main.requests + sub.requests;
  const useTokens = knownTokens != null && knownTokens > 0;
  const denom = useTokens ? knownTokens : totalReqs;
  const mainShare = denom > 0 ? (useTokens ? (mainTokens ?? 0) : main.requests) : null;
  const subShare = denom > 0 ? (useTokens ? (subTokens ?? 0) : sub.requests) : null;
  /** @param {number | null} value */
  const barWidth = (value) => (value != null && denom > 0 ? (100 * value) / denom : 0);
  /** @param {number | null} value */
  const shareText = (value) =>
    value != null && denom > 0 ? `${Math.round((100 * value) / denom)}%` : "—";
  return `<div class="agent-label">By agent</div><div class="token-bar"><span style="width:${barWidth(mainShare)}%;background:var(--accent)" title="${h(`Main agent: ${number(main.requests)} req · ${short(mainTokens)}`)}"></span><span style="width:${barWidth(subShare)}%;background:var(--pink)" title="${h(`Subagents: ${number(sub.requests)} req · ${short(subTokens)}`)}"></span></div><div class="agent-row"><i class="dot" style="background:var(--accent)"></i>Main agent <span class="muted num">${number(main.requests)} req</span><span class="num">${short(mainTokens)}</span><span class="percentage">${shareText(mainShare)}</span></div><div class="agent-row"><i class="dot" style="background:var(--pink)"></i>Subagents <span class="muted num">${number(sub.requests)} req</span><span class="num">${short(subTokens)}</span><span class="percentage">${shareText(subShare)}</span></div>`;
}

/**
 * Renders the Overview page.
 * @returns {string}
 */
export function overview() {
  const payload = /** @type {AnalyticsResponse | null} */ (app.data);
  if (!payload) return '<div class="loading">Loading statistics…</div>';
  if (app.style === "cyberpunk") return cyberpunkOverview(payload);
  if (app.style === "folio") return folioOverview(payload);
  const s = payload.summary;
  const buckets = fillBuckets(payload.buckets);
  const tokenTotal = total(s);
  const { parts: mix, known: mixTotal, partial: mixPartial } = tokenMixBreakdown(s);
  return `<h1>Overview</h1><p class="subtitle">Everything pp did across your sessions in the ${descriptions[app.range]}.</p><div class="panel metrics">${metric(
    "API-equivalent cost",
    money(s.cost),
    costNote(s),
    buckets.map((b) => Number(b.cost ?? 0)),
    "var(--pink)",
  )}${metric(
    "Requests",
    number(s.requests),
    `${number(s.failed)} failed`,
    buckets.map((b) => Number(b.requests ?? 0)),
  )}${metric(
    "Conversation tokens",
    short(tokenTotal),
    `${short(s.output_tokens)} output`,
    buckets.map((b) => Number(b.tokens ?? 0)),
  )}${metric("Cache rate", cacheRate(s), "— saved")}${metric(
    "Error rate",
    s.requests ? percent(s.failed, s.requests) : "0.0%",
    `${number(s.ok)} succeeded`,
    buckets.map((b) => (b.requests ? Number(b.failed ?? 0) / Number(b.requests) : 0)),
    "var(--red)",
  )}</div><div class="panel metrics small-metrics">${[
    ["Uncached input", short(s.uncached_tokens)],
    ["Cache read", short(s.cached_tokens)],
    ["Cache write", short(s.cache_write_tokens)],
    ["Output", short(s.output_tokens)],
    ["Premium requests", "—"],
    ["Tokens/s", averageSpeed(s.tokens_per_second)],
    ["Avg latency", duration(s.avg_duration_ms)],
    ["Avg TTFT", duration(s.avg_ttft_ms)],
  ]
    .map(([label, value]) => metric(label, value))
    .join(
      "",
    )}</div><div class="graphs"><section class="panel graph"><div class="panel-heading"><div><h2>Activity</h2><p class="panel-description">Per ${rangeIntervalLabel(app.range)}</p></div><div class="segmented" role="radiogroup" aria-label="Activity metric">${["requests", "tokens", "cost"].map((v) => `<button role="radio" aria-checked="${app.activity === v}" data-activity="${v}">${v[0].toUpperCase() + v.slice(1)}</button>`).join("")}</div></div><div class="chart">${chart(buckets)}</div></section><section class="panel graph"><h2>Token mix</h2><p class="panel-description">Where conversation tokens went</p><div class="token-bar">${mix.map((m) => `<span style="width:${mixTotal ? (100 * (m.value ?? 0)) / mixTotal : 0}%;background:${m.color}" title="${h(m.label)}: ${number(m.value)}"></span>`).join("")}</div><div class="legend">${mix.map((m) => `<span><i class="dot" style="background:${m.color}"></i>${m.label} ${m.value == null ? "—" : mixTotal ? `${Math.round((100 * m.value) / mixTotal)}%` : "—"}</span>`).join("")}</div>${mixPartial ? '<div class="unavailable">Some requests did not report token or cache usage.</div>' : ""}${agentBreakdown(payload)}</section></div><section class="panel"><div class="requests-heading panel-heading"><div><h2><i class="live-dot"></i> &nbsp;Latest requests</h2><p class="panel-description">Most recent model calls across every session</p></div><a class="all-requests" href="#/requests?range=${app.range}">All requests ${icon("arrow")}</a></div>${overviewTable(payload.latest || [])}</section>${pricingNotice()}`;
}
