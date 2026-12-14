import {
  averageSpeed,
  cacheRate,
  costNote,
  fillBuckets,
  overviewTable,
  pricingNotice,
  segmentControls,
} from "./analytics-shared.js";
import {
  descriptions,
  detailed,
  duration,
  h,
  icon,
  localTime,
  money,
  number,
  percent,
  short,
  sum,
} from "./format.js";
import { app } from "./state.js";

/** @typedef {import("../../web-types/api.d.ts").AggregateTotals} AggregateTotals */

/** @param {AggregateTotals} s */
function summary(s) {
  const metrics = [
    ["API-equivalent cost", detailed(s.cost, money(s.cost), " USD"), costNote(s)],
    ["Requests", number(s.requests), `${number(s.ok)} succeeded · ${number(s.aborted)} aborted`],
    [
      "Conversation tokens",
      detailed(s.tokens),
      `${short(s.input_tokens)} in · ${short(s.output_tokens)} out`,
    ],
    ["Cache rate", cacheRate(s), `${short(s.cached_tokens)} read`],
    ["Error rate", percent(s.failed, s.requests), `${number(s.failed)} failed`],
  ];
  return `<dl class="folio-summary">${metrics
    .map(([label, value, note]) => `<div><dt>${label}</dt><dd>${value}</dd><dd>${note}</dd></div>`)
    .join("")}</dl>`;
}

/** @param {AggregateTotals} s */
function tokenMix(s) {
  /** @type {Array<[string, number | null, string]>} */
  const parts = [
    ["Cache read", s.cached_tokens, "var(--accent)"],
    ["Uncached input", s.uncached_tokens, "var(--blue)"],
    ["Output", s.output_tokens, "var(--pink)"],
    ["Cache write", s.cache_write_tokens, "var(--yellow)"],
  ];
  const known = sum(parts.map(([, count]) => count));
  const partial = Math.min(s.usage_known, s.cache_known, s.cache_write_known) < s.requests;
  let offset = 0;
  const arcs = parts
    .map(([, count, color]) => {
      if (!known || !count) return "";
      const share = (100 * count) / known;
      const arc = `<circle pathLength="100" r="42" stroke="${color}" stroke-dasharray="${share} 100" stroke-dashoffset="-${offset}"/>`;
      offset += share;
      return arc;
    })
    .join("");
  const rows = parts
    .map(
      ([label, count, color]) =>
        `<div><dt><i style="background:${color}"></i>${label}</dt><dd>${detailed(count)}</dd><dd>${percent(count, known)}</dd></div>`,
    )
    .join("");
  return `<section class="folio-mix">
    <h2>Token mix</h2>
    <div class="folio-composition">
      <div class="folio-wheel">
        <svg viewBox="-56 -56 112 112" fill="none" stroke-width="13" aria-hidden="true">
          <circle r="54" pathLength="100" stroke="var(--line-3)" stroke-width="3" stroke-dasharray=".16 .84"/>
          <circle r="42" stroke="var(--line-1)"/>
          <g transform="rotate(-90)">${arcs}</g>
        </svg>
        <div>${detailed(known)}<small>${partial ? "Reported" : "Tokens"}</small></div>
      </div>
      <dl>${rows}</dl>
    </div>
    ${partial ? '<p class="folio-note">Shares use reported counts only. Some token or cache data is missing.</p>' : ""}
  </section>`;
}

/** @param {import("../../web-types/api.d.ts").AggregateBucket[]} buckets */
function activityPlot(buckets) {
  const mode = app.activity;
  const peak = buckets.reduce((max, b) => Math.max(max, b[mode] ?? 0), 0);
  if (!peak) {
    const message = !buckets.length
      ? "No requests in this range"
      : buckets.some((b) => b[mode] != null)
        ? `No recorded ${mode} above zero`
        : `No ${mode} reported`;
    return `<div class="empty">${message}</div>`;
  }
  const points = fillBuckets(buckets);
  const unit = 10 ** Math.floor(Math.log10(peak / 4));
  const step = Math.max(mode === "cost" ? 0 : 1, Math.ceil(peak / 4 / unit) * unit);
  const scale = Array.from({ length: 5 }, (_, i) => {
    const value = (4 - i) * step;
    return `<span>${mode === "cost" ? money(value) : short(value)}</span>`;
  });
  const time = new Intl.DateTimeFormat(
    "en-US",
    app.range === "1h" || app.range === "24h"
      ? { hour: "2-digit", minute: "2-digit", hour12: false }
      : { month: "short", day: "numeric" },
  );
  const every = Math.ceil(points.length / 8);
  const bars = points.map((b, i) => {
    const value = b[mode];
    const failed = mode === "requests" ? b.failed : null;
    const label = value == null ? "Not reported" : mode === "cost" ? money(value) : number(value);
    const tip = h(
      `${localTime(b.timestamp)}\n${mode}: ${label}${failed != null ? `\nFailed: ${number(failed)}` : ""}`,
    );
    return `<div class="folio-bin" role="graphics-symbol" tabindex="0" aria-label="${tip}" data-tooltip="${tip}">
      ${value ? `<i style="height:${(25 * value) / step}%">${failed ? `<b style="height:${(100 * failed) / value}%"></b>` : ""}</i>` : ""}
      ${i % every === 0 ? `<span>${time.format(b.timestamp)}</span>` : ""}
    </div>`;
  });
  return `<div class="folio-plot" role="group" aria-label="${mode} over time">
    <div class="folio-scale">${scale.join("")}</div><div class="folio-bars">${bars.join("")}</div>
  </div>`;
}

/** @param {import("../../web-types/api.d.ts").AnalyticsResponse} payload */
export function folioOverview(payload) {
  const s = payload.summary;
  const date = new Date(payload.updated_at).toLocaleDateString("en-US", {
    month: "long",
    day: "numeric",
    year: "numeric",
  });
  const interval = app.range === "1h" ? "5 min" : app.range === "24h" ? "hour" : "day";
  const controls = segmentControls(
    "activity",
    [
      ["requests", "Requests"],
      ["tokens", "Tokens"],
      ["cost", "Cost"],
    ],
    app.activity,
    "Activity metric",
  );
  const performance = [
    ["Tokens/s", averageSpeed(s.tokens_per_second)],
    ["Avg latency", detailed(s.avg_duration_ms, duration(s.avg_duration_ms), " ms")],
    ["Avg TTFT", detailed(s.avg_ttft_ms, duration(s.avg_ttft_ms), " ms")],
    ["Models", number(payload.models.length)],
    ["Providers", number(payload.providers.length)],
  ];
  return `<div class="folio">
    <div class="folio-heading"><h1>Overview</h1><span>${descriptions[app.range]}</span><time>${date}</time></div>
    ${summary(s)}
    <div class="folio-plots">
      <section class="folio-activity">
        <div class="panel-heading"><h2>Activity <small>per ${interval}</small></h2>${controls}</div>
        <div class="chart">${activityPlot(payload.buckets)}</div>
        ${app.activity === "requests" && s.failed ? '<div class="folio-note"><i></i>Failed requests</div>' : ""}
      </section>
      ${tokenMix(s)}
    </div>
    <dl class="folio-performance">${performance
      .map(([label, value]) => `<div><dt>${label}</dt><dd>${value}</dd></div>`)
      .join("")}</dl>
    <section class="folio-latest">
      <div class="panel-heading"><h2>Latest requests</h2><a class="all-requests" href="#/requests?range=${app.range}">All requests ${icon("arrow")}</a></div>
      ${overviewTable(payload.latest || [])}
    </section>
    ${pricingNotice()}
  </div>`;
}
