/**
 * Costs page: API-equivalent cost estimates and rate coverage detail, grouped by model or billing
 * component.
 */

import {
  analyticsTable,
  breakdown,
  chartPanel,
  colors,
  componentNames,
  costNote,
  costPerRequest,
  groupRow,
  metric,
  numericCells,
  pieChart,
  pricingNotice,
  segmentControls,
  seriesLegend,
  stackedChart,
  tokenMixBreakdown,
  topSeries,
} from "./analytics-shared.js";
import { descriptions, detailed, h, money, number, percent } from "./format.js";
import { modelLabels } from "./models.js";
import { app } from "./state.js";

/** @typedef {import("../../web-types/api.d.ts").AnalyticsResponse} AnalyticsResponse */

/** @typedef {import("../../web-types/api.d.ts").ModelAggregate} ModelAggregate */

const MODEL_COLUMNS = ["Model", "Requests", "Estimate", "Per request", "Unpriced"];

/** @param {ModelAggregate} group */
function costDetail(group) {
  const { parts, partial } = tokenMixBreakdown(group);
  const slices = parts.map(({ key, label, color, value: tokens }) => ({
    label,
    color,
    tokens,
    rate: group.rates?.[key === "uncached" ? "input" : key === "cache_read" ? "cached_input" : key],
    value: group.cost_components?.[key === "uncached" ? "input" : key] ?? null,
  }));
  const rows = slices
    .map(
      ({ label, color, tokens, rate, value }) =>
        `<tr><td><i class="dot" style="background:${color}"></i>${h(label)}</td>${numericCells([
          detailed(tokens),
          detailed(rate, money(rate), " USD"),
          detailed(value, money(value), " USD"),
          percent(value, group.cost),
        ])}</tr>`,
    )
    .join("");
  const legend = `<table class="x-table" data-dense="true"><thead><tr><th>Token type</th><th>Tokens</th><th>USD / 1M</th><th>Cost</th><th>Cost share</th></tr></thead><tbody>${rows}</tbody></table>`;
  const note = partial ? '<div class="x-pie-note">Some token counts are unavailable.</div>' : "";
  return `<div class="group-details x-cost-detail">${pieChart("Cost by token type", slices, true, legend)}${note}</div>`;
}

/**
 * Renders the Costs page.
 * @returns {string}
 */
export function costsPage() {
  const payload = /** @type {AnalyticsResponse | null} */ (app.data);
  if (!payload) return '<div class="loading">Loading statistics…</div>';
  const s = payload.summary;
  const groups = [...payload.models].sort((a, b) => (b.cost ?? -1) - (a.cost ?? -1));
  const top = groups.find((g) => g.priced);
  const labels = modelLabels(groups);
  const series =
    app.costMode === "model"
      ? topSeries(groups, (g) => labels.get(g.key) ?? g.model)
      : componentNames.map(([key, label, color]) => ({
          color,
          key,
          label,
          cost: s.cost_components?.[key],
          daily: payload.daily.map((b) => ({
            timestamp: b.timestamp,
            cost: b.cost_components?.[key],
          })),
          buckets: [],
        }));
  const distribution =
    app.costMode === "model"
      ? chartPanel(
          "Cost by model",
          costNote(s),
          pieChart(
            "Estimated cost by model",
            series
              .map((group, index) => ({
                label: group.label ?? group.key,
                value: group.cost ?? null,
                color: colors[index % colors.length],
              }))
              .filter((part) => !s.cost || (part.value != null && part.value > 0)),
            true,
          ),
        )
      : chartPanel("Where it went", "Estimate by billing component", breakdown(s));
  return `<h1>Costs</h1><p class="subtitle">What the ${descriptions[app.range]} of usage cost at the API rates recorded with each request. Estimates are not subscription bills.</p><div class="panel metrics">${metric("API-equivalent estimate", money(s.cost), `${number(s.requests)} requests`)}${metric("Average per day", payload.active_days && s.cost != null ? money(s.cost / payload.active_days) : "—", `over ${number(payload.active_days)} active UTC days`)}${metric("Top model", top?.model || "—", top ? `${money(top.cost)} · ${percent(top.cost, s.cost)} of estimate` : "")}${metric("Per priced request", costPerRequest(s), `${number(s.priced)} priced`)}${metric("Unpriced requests", number(s.unpriced), s.unpriced ? "excluded from estimate" : "all usage priced")}</div><div class="graphs x-share-grid">${chartPanel(
    "Daily estimate",
    "Per UTC day, stacked by model or billing component",
    stackedChart(series, "cost", false, true) +
      seriesLegend(series, app.costMode === "model" ? undefined : "cost"),
    segmentControls(
      "cost-split",
      [
        ["model", "By model"],
        ["component", "By component"],
      ],
      app.costMode,
      "Split estimate",
    ),
  )}${distribution}</div><section class="panel analytics-panel"><div class="requests-heading"><h2>By model</h2><p class="panel-description">Select a row for rates, token usage and cost by token type.</p></div>${analyticsTable(
    MODEL_COLUMNS,
    groups
      .map((g) =>
        groupRow(
          g.key === `${g.provider}/${g.model}` ? { ...g, description: g.provider } : g,
          "cost",
          numericCells([
            number(g.requests),
            detailed(
              g.cost,
              money(g.cost),
              s.cost ? ` USD · ${percent(g.cost, s.cost)} of estimate` : " USD",
            ),
            costPerRequest(g),
            number(g.unpriced),
          ]),
          () => costDetail(g),
          MODEL_COLUMNS.length,
        ),
      )
      .join(""),
  )}</section>${pricingNotice()}`;
}
