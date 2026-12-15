import {
  averageSpeed,
  cacheRate,
  costNote,
  pricingNotice,
  tokenMixBreakdown,
} from "./analytics-shared.js";
import { descriptions, duration, icon, money, number, percent, short, total } from "./format.js";
import { app } from "./state.js";
import {
  ACTIVITY_LABELS,
  rangeIntervalLabel,
  renderActivityPlot,
  renderLatestRequestsSection,
  renderMetricList,
} from "./style-shared.js";

/** @typedef {import("../../web-types/api.d.ts").AnalyticsResponse} AnalyticsResponse */
/** @typedef {AnalyticsResponse["summary"]} Summary */

/** @param {Summary} s */
function metricSwitch(s) {
  const tokens = total(s);
  /** @type {Array<[typeof app.activity, string, string]>} */
  const metrics = [
    [
      "requests",
      number(s.requests),
      `${number(s.ok)} succeeded · ${number(s.failed)} failed${s.aborted ? ` · ${number(s.aborted)} aborted` : ""}`,
    ],
    ["tokens", short(tokens), `${short(s.input_tokens)} input · ${short(s.output_tokens)} output`],
    ["cost", money(s.cost), costNote(s)],
  ];
  return `<div class="cy-switch" role="group" aria-label="Activity metric">${metrics
    .map(
      ([key, value, note]) =>
        `<button type="button" data-activity="${key}" aria-pressed="${app.activity === key}">
      <span>${ACTIVITY_LABELS[key]}</span><strong${key === "tokens" ? ` title="${number(tokens)} tokens"` : ""}>${value}</strong><small>${note}</small>
    </button>`,
    )
    .join("")}</div>`;
}

/** @param {AnalyticsResponse} data */
function activityChart(data) {
  const mode = app.activity;
  return renderActivityPlot(data.buckets, {
    mode,
    classes: {
      plot: "cy-plot",
      empty: "style-plot cy-plot empty",
      scale: "cy-scale",
      bars: "cy-columns",
      bin: "cy-column",
    },
    ariaLabel: `${ACTIVITY_LABELS[mode]} over time`,
    tooltipLabel: ACTIVITY_LABELS[mode],
    emptyMessage: () =>
      !data.summary.requests
        ? "No requests in this range"
        : data.summary[mode] == null
          ? `${ACTIVITY_LABELS[mode]} not reported`
          : `No ${ACTIVITY_LABELS[mode].toLowerCase()} in this range`,
    ceilingOf: (peak, metric) => (metric === "cost" ? peak : Math.ceil(peak / 4) * 4),
    formatAxis: (value, peak, metric) =>
      metric === "cost"
        ? value > 0 && peak < 0.04
          ? `$${Number(value.toPrecision(3))}`
          : money(value)
        : short(value),
    tickLocale: "en-GB",
    tickOptions: {
      timed: { hour: "2-digit", minute: "2-digit" },
      dated: { day: "2-digit", month: "short" },
    },
    showTick: (index, totalCount) => {
      const last = totalCount - 1;
      const step = Math.max(1, Math.ceil(last / 6));
      return index === last || (index % step === 0 && last - index >= step);
    },
    tickTag: "time",
    failedPlacement: "sibling",
    showFailedInTooltip: (_bucket, metric) => metric === "requests",
  });
}

/** @param {Summary} s */
function tokenMix(s) {
  const { parts, known: reported, partial } = tokenMixBreakdown(s);
  return `<section class="cy-mix">
    <h2>Token mix</h2>
    <dl class="style-mix-list">${parts
      .map(
        ({ label, value, color }) => `<div style="--signal:${color}">
      <dt>${label}</dt><dd title="${number(value)} tokens">${short(value)}</dd><dd>${percent(value, reported)}</dd>
      <dd class="cy-track" aria-hidden="true"><i style="width:${reported && value != null ? (100 * value) / reported : 0}%"></i></dd>
    </div>`,
      )
      .join("")}</dl>
    ${partial ? "<p>Partial usage. Shares use reported counts only.</p>" : ""}
    <div class="cy-rates"><div>Cache rate<strong>${cacheRate(s)}</strong></div>
      <a href="#/errors?range=${app.range}">Error rate ${icon("arrow", 13)}<strong${s.failed ? ' class="cy-failed"' : ""}>${percent(s.failed, s.requests)}</strong></a>
    </div>
  </section>`;
}

/** @param {AnalyticsResponse} data */
export function cyberpunkOverview(data) {
  const s = data.summary;
  /** @type {Array<[string, string]>} */
  const performance = [
    ["Tokens/s", averageSpeed(s.tokens_per_second)],
    ["Avg latency", duration(s.avg_duration_ms)],
    ["Avg TTFT", duration(s.avg_ttft_ms)],
    ["Active days", number(data.active_days)],
  ];
  return `<div class="style-overview cy-overview">
    <header class="cy-banner"><h1>Overview</h1><span>${descriptions[app.range]}</span></header>
    <div class="cy-grid">
      <section class="cy-activity">
        ${metricSwitch(s)}
        <div class="cy-heading"><h2>Activity</h2><span>${ACTIVITY_LABELS[app.activity]} per ${rangeIntervalLabel(app.range)}</span>
        ${app.activity === "requests" && s.failed ? '<span class="cy-failed">Failed</span>' : ""}</div>
        ${activityChart(data)}
        ${renderMetricList("cy-performance", performance)}
      </section>
      ${tokenMix(s)}
    </div>
    ${renderLatestRequestsSection(data.latest || [], {
      sectionClass: "cy-latest",
      headingClass: "cy-heading",
    })}${pricingNotice()}
  </div>`;
}
