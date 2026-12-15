import {
  averageSpeed,
  cacheRate,
  costNote,
  pricingNotice,
  segmentControls,
  tokenMixBreakdown,
} from "./analytics-shared.js";
import { descriptions, detailed, duration, money, number, percent, short } from "./format.js";
import { app } from "./state.js";
import {
  rangeIntervalLabel,
  renderActivityPlot,
  renderLatestRequestsSection,
  renderMetricList,
} from "./style-shared.js";

/** @typedef {import("../../web-types/api.d.ts").AggregateBucket} AggregateBucket */
/** @typedef {import("../../web-types/api.d.ts").AggregateTotals} AggregateTotals */
/** @typedef {import("../../web-types/api.d.ts").AnalyticsResponse} AnalyticsResponse */

/** @param {AggregateTotals} s */
function summary(s) {
  /** @type {Array<[string, string, string]>} */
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
  return renderMetricList("folio-summary", metrics);
}

/** @param {AggregateTotals} s */
function tokenMix(s) {
  const { parts, known, partial } = tokenMixBreakdown(s, [
    "cache_read",
    "uncached",
    "output",
    "cache_write",
  ]);
  let offset = 0;
  const arcs = parts
    .map(({ value, color }) => {
      if (!known || !value) return "";
      const share = (100 * value) / known;
      const arc = `<circle pathLength="100" r="42" stroke="${color}" stroke-dasharray="${share} 100" stroke-dashoffset="-${offset}"/>`;
      offset += share;
      return arc;
    })
    .join("");
  const rows = parts
    .map(
      ({ label, value, color }) =>
        `<div><dt><i style="background:${color}"></i>${label}</dt><dd>${detailed(value)}</dd><dd>${percent(value, known)}</dd></div>`,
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
      <dl class="style-mix-list">${rows}</dl>
    </div>
    ${partial ? '<p class="folio-note">Shares use reported counts only. Some token or cache data is missing.</p>' : ""}
  </section>`;
}

/** @param {AggregateBucket[]} buckets */
function activityPlot(buckets) {
  const mode = app.activity;
  return renderActivityPlot(buckets, {
    mode,
    classes: {
      plot: "folio-plot",
      empty: "empty",
      scale: "folio-scale",
      bars: "folio-bars",
      bin: "folio-bin",
    },
    ariaLabel: `${mode} over time`,
    tooltipLabel: mode,
    emptyMessage: () =>
      !buckets.length
        ? "No requests in this range"
        : buckets.some((b) => b[mode] != null)
          ? `No recorded ${mode} above zero`
          : `No ${mode} reported`,
    ceilingOf: (peak, metric) => {
      const unit = 10 ** Math.floor(Math.log10(peak / 4));
      const step = Math.max(metric === "cost" ? 0 : 1, Math.ceil(peak / 4 / unit) * unit);
      return step * 4;
    },
    formatAxis: (value, _peak, metric) => (metric === "cost" ? money(value) : short(value)),
    tickLocale: "en-US",
    tickOptions: {
      timed: { hour: "2-digit", minute: "2-digit", hour12: false },
      dated: { month: "short", day: "numeric" },
    },
    showTick: (index, totalCount) => index % Math.ceil(totalCount / 8) === 0,
    tickTag: "span",
    failedPlacement: "nested",
  });
}

/** @param {AnalyticsResponse} payload */
export function folioOverview(payload) {
  const s = payload.summary;
  const date = new Date(payload.updated_at).toLocaleDateString("en-US", {
    month: "long",
    day: "numeric",
    year: "numeric",
  });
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
  /** @type {Array<[string, string]>} */
  const performance = [
    ["Tokens/s", averageSpeed(s.tokens_per_second)],
    ["Avg latency", detailed(s.avg_duration_ms, duration(s.avg_duration_ms), " ms")],
    ["Avg TTFT", detailed(s.avg_ttft_ms, duration(s.avg_ttft_ms), " ms")],
    ["Models", number(payload.models.length)],
    ["Providers", number(payload.providers.length)],
  ];
  return `<div class="style-overview folio">
    <div class="folio-heading"><h1>Overview</h1><span>${descriptions[app.range]}</span><time>${date}</time></div>
    ${summary(s)}
    <div class="folio-plots">
      <section class="folio-activity">
        <div class="panel-heading"><h2>Activity <small>per ${rangeIntervalLabel(app.range, true)}</small></h2>${controls}</div>
        <div class="chart">${activityPlot(payload.buckets)}</div>
        ${app.activity === "requests" && s.failed ? '<div class="folio-note"><i></i>Failed requests</div>' : ""}
      </section>
      ${tokenMix(s)}
    </div>
    ${renderMetricList("folio-performance", performance)}
    ${renderLatestRequestsSection(payload.latest || [], {
      sectionClass: "folio-latest",
      headingClass: "panel-heading",
      linkClass: "all-requests",
    })}
    ${pricingNotice()}
  </div>`;
}
