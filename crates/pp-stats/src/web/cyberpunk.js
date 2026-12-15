import {
  averageSpeed,
  cacheRate,
  costNote,
  fillBuckets,
  overviewTable,
  pricingNotice,
} from "./analytics-shared.js";
import {
  descriptions,
  duration,
  h,
  icon,
  localTime,
  money,
  number,
  percent,
  short,
  sum,
  total,
} from "./format.js";
import { app } from "./state.js";

/** @typedef {import("../../web-types/api.d.ts").AnalyticsResponse} AnalyticsResponse */
/** @typedef {AnalyticsResponse["summary"]} Summary */

const labels = { requests: "Requests", tokens: "Tokens", cost: "API-equivalent cost" };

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
      <span>${labels[key]}</span><strong${key === "tokens" ? ` title="${number(tokens)} tokens"` : ""}>${value}</strong><small>${note}</small>
    </button>`,
    )
    .join("")}</div>`;
}

/** @param {AnalyticsResponse} data */
function activityChart(data) {
  const mode = app.activity;
  const buckets = fillBuckets(data.buckets);
  const peak = buckets.reduce((max, b) => Math.max(max, b[mode] ?? 0), 0);
  if (!peak) {
    const message = !data.summary.requests
      ? "No requests in this range"
      : data.summary[mode] == null
        ? `${labels[mode]} not reported`
        : `No ${labels[mode].toLowerCase()} in this range`;
    return `<div class="cy-plot empty">${message}</div>`;
  }
  const timed = app.range === "1h" || app.range === "24h";
  const tick = new Intl.DateTimeFormat(
    "en-GB",
    timed ? { hour: "2-digit", minute: "2-digit" } : { day: "2-digit", month: "short" },
  );
  const axis =
    mode === "cost"
      ? (/** @type {number} */ n) =>
          n > 0 && peak < 0.04 ? `$${Number(n.toPrecision(3))}` : money(n)
      : short;
  const ceiling = mode === "cost" ? peak : Math.ceil(peak / 4) * 4;
  const scale = [4, 3, 2, 1, 0].map((i) => `<span>${axis((ceiling * i) / 4)}</span>`).join("");
  const last = buckets.length - 1;
  const step = Math.max(1, Math.ceil(last / 6));
  const columns = buckets
    .map((b, i) => {
      const value = b[mode];
      const amount =
        value == null ? "Not reported" : mode === "cost" ? money(value) : number(value);
      const tip = h(
        `${localTime(b.timestamp)}\n${labels[mode]}: ${amount}${mode === "requests" ? `\nFailed: ${number(b.failed)}` : ""}`,
      );
      const failed =
        mode === "requests" && b.failed
          ? `<b style="height:${(100 * b.failed) / ceiling}%"></b>`
          : "";
      const showTick = i === last || (i % step === 0 && last - i >= step);
      const time = showTick ? `<time>${tick.format(b.timestamp)}</time>` : "";
      return `<div class="cy-column" tabindex="0" role="graphics-symbol" aria-label="${tip}" data-tooltip="${tip}">
      ${value ? `<i style="height:${(100 * value) / ceiling}%"></i>` : ""}${failed}${time}
    </div>`;
    })
    .join("");
  return `<div class="cy-plot" role="group" aria-label="${labels[mode]} over time">
    <div class="cy-scale">${scale}</div><div class="cy-columns">${columns}</div>
  </div>`;
}

/** @param {Summary} s */
function tokenMix(s) {
  /** @type {Array<[string,number|null,string]>} */
  const parts = [
    ["Uncached input", s.uncached_tokens, "blue"],
    ["Cache read", s.cached_tokens, "accent"],
    ["Cache write", s.cache_write_tokens, "yellow"],
    ["Output", s.output_tokens, "pink"],
  ];
  const reported = sum(parts.map(([, value]) => value));
  const partial = Math.min(s.usage_known, s.cache_known, s.cache_write_known) < s.requests;
  return `<section class="cy-mix">
    <h2>Token mix</h2>
    <dl>${parts
      .map(
        ([name, value, color]) => `<div style="--signal:var(--${color})">
      <dt>${name}</dt><dd title="${number(value)} tokens">${short(value)}</dd><dd>${percent(value, reported)}</dd>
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
  const interval = app.range === "1h" ? "5 minutes" : app.range === "24h" ? "hour" : "day";
  const performance = [
    ["Tokens/s", averageSpeed(s.tokens_per_second)],
    ["Avg latency", duration(s.avg_duration_ms)],
    ["Avg TTFT", duration(s.avg_ttft_ms)],
    ["Active days", number(data.active_days)],
  ];
  return `<div class="cy-overview">
    <header class="cy-banner"><h1>Overview</h1><span>${descriptions[app.range]}</span></header>
    <div class="cy-grid">
      <section class="cy-activity">
        ${metricSwitch(s)}
        <div class="cy-heading"><h2>Activity</h2><span>${labels[app.activity]} per ${interval}</span>
        ${app.activity === "requests" && s.failed ? '<span class="cy-failed">Failed</span>' : ""}</div>
        ${activityChart(data)}
        <dl class="cy-performance">${performance.map(([name, value]) => `<div><dt>${name}</dt><dd>${value}</dd></div>`).join("")}</dl>
      </section>
      ${tokenMix(s)}
    </div>
    <section class="cy-latest">
      <div class="cy-heading"><h2>Latest requests</h2><a href="#/requests?range=${app.range}">All requests ${icon("arrow")}</a></div>
      ${overviewTable(data.latest || [])}
    </section>${pricingNotice()}
  </div>`;
}
