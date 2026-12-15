/**
 * Providers page: per-provider aggregates, expandable per-model breakdown and token mix, stacked
 * burn chart and local hourly peaks.
 */

import { averageSpeed, cacheRate, fillBuckets, tokenPie } from "./analytics-shared.js";
import {
  pivotSeries,
  resetToolCharts,
  sharePie,
  TOOL_OTHER_COLOR,
  toolCard,
  toolChart,
  toolLegend,
  toolSeriesColors,
  toolStat,
} from "./charts.js";
import {
  $,
  duration,
  errorRateText,
  estimatedCost,
  h,
  icon,
  money,
  number,
  pad2,
  rangeWindows,
  ratioPercent,
  short,
  sum,
} from "./format.js";
import { app, hooks } from "./state.js";
import { renderSortHeader, renderTableMore, sortRows, xEmpty, xMeter } from "./table.js";

/** @typedef {import("../../web-types/api.d.ts").AnalyticsResponse} AnalyticsResponse */
/** @typedef {import("../../web-types/api.d.ts").ModelAggregate} ModelAggregate */
/** @typedef {import("../../web-types/api.d.ts").ProviderAggregate} ProviderAggregate */
/** @typedef {import("../../web-types/api.d.ts").SortState} SortState */

const PROVIDER_TOP = 6;
const PROVIDER_LIMIT = 12;

/** @type {"tokens" | "cost" | "requests"} */
let providerMetric = "tokens";
/** @type {Map<string, "tokens" | "cost" | "requests">} */
let providerModelMetrics = new Map();
let providerPeak = "";
/** @type {SortState} */
let providerSort = { key: "tokens", dir: "desc" };
/** @type {SortState} */
let providerModelSort = { key: "tokens", dir: "desc" };
/** @type {Set<string>} */
let providerExpanded = new Set();
let providerShown = PROVIDER_LIMIT;

export function resetProviders() {
  providerPeak = "";
  providerMetric = "tokens";
  providerModelMetrics = new Map();
  providerSort = { key: "tokens", dir: "desc" };
  providerModelSort = { key: "tokens", dir: "desc" };
  providerExpanded = new Set();
  providerShown = PROVIDER_LIMIT;
}

const providerBucketMs = () =>
  app.range === "1h" ? 300000 : app.range === "24h" ? 3600000 : 86400000;
const providerBucketUnit = () =>
  app.range === "1h" ? "5 minutes" : app.range === "24h" ? "hour" : "day";

/**
 * Colors are assigned by descending total tokens, so sorting and filtering never change the color
 * band.
 * @param {ProviderAggregate[]} groups
 * @returns {Map<string, string>}
 */
function providerColors(groups) {
  const palette = toolSeriesColors();
  return new Map(
    [...groups]
      .sort((a, b) => (b.tokens ?? 0) - (a.tokens ?? 0) || a.provider.localeCompare(b.provider))
      .map((group, index) => [group.provider, palette[index % palette.length]]),
  );
}

/** @param {"requests" | "tokens" | "cost"} field */
function providerSpark(field) {
  const payload = /** @type {AnalyticsResponse} */ (app.data);
  return fillBuckets(payload.buckets).map((bucket) => Number(bucket[field] ?? 0));
}

/** @param {ProviderAggregate[]} groups */
function providerStatGrid(groups) {
  const payload = /** @type {AnalyticsResponse} */ (app.data);
  const s = payload.summary;
  const unpriced = s.unpriced ?? 0;
  /** @type {ProviderAggregate | null} */
  const top = groups.reduce(
    (/** @type {ProviderAggregate | null} */ best, group) =>
      best === null || (group.tokens ?? 0) > (best.tokens ?? 0) ? group : best,
    null,
  );
  return `<div class="x-stat-grid x-rise" style="--stat-min:190px">${toolStat(
    "Providers",
    number(groups.length),
    top ? `Most tokens: ${top.provider}` : undefined,
  )}${toolStat("Requests", number(s.requests), `${number(s.failed)} failed`, {
    spark: providerSpark("requests"),
  })}${toolStat("Tokens", short(s.tokens), undefined, {
    title: "Uncached input + cache reads + cache writes + output",
    spark: providerSpark("tokens"),
  })}${toolStat(
    "API-equivalent cost",
    estimatedCost(s.cost, unpriced),
    unpriced > 0 ? `${number(unpriced)} unpriced` : undefined,
    {
      title: "What this usage would cost at public API rates",
      spark: providerSpark("cost"),
      sparkColor: "var(--chart-secondary)",
    },
  )}${toolStat(
    "Error rate",
    errorRateText(s.requests ? s.failed / s.requests : 0),
    `${number(s.requests - s.failed)} succeeded`,
  )}</div>`;
}

/** @param {Pick<ProviderAggregate, "requests" | "failed">} group */
function providerErrorCell(group) {
  const rate = group.requests > 0 ? (group.failed ?? 0) / group.requests : 0;
  const tone =
    (group.failed ?? 0) > 0 ? (rate >= 0.05 ? "bad" : rate >= 0.01 ? "warn" : "ok") : "neutral";
  return `<span class="x-row" style="gap:8px;justify-content:flex-end"><span class="x-num x-dim">${number(group.failed)}</span><span class="x-badge" data-tone="${tone}" data-mono="true">${errorRateText(rate)}</span></span>`;
}

/**
 * Groups model aggregates by provider, pre-sorted by descending tokens then requests so ties remain
 * deterministic across nested sorts.
 * @param {ModelAggregate[]} models
 * @returns {Map<string, ModelAggregate[]>}
 */
function providerModelsMap(models) {
  /** @type {Map<string, ModelAggregate[]>} */
  const grouped = new Map();
  for (const model of models) {
    const list = grouped.get(model.provider);
    if (list) list.push(model);
    else grouped.set(model.provider, [model]);
  }
  for (const list of grouped.values()) {
    list.sort(
      (a, b) =>
        (b.tokens ?? -1) - (a.tokens ?? -1) ||
        (b.requests ?? 0) - (a.requests ?? 0) ||
        a.key.localeCompare(b.key),
    );
  }
  return grouped;
}

/**
 * Assigns stable color bands to models within a provider by descending tokens then requests.
 * @param {ModelAggregate[]} models
 * @returns {Map<string, string>}
 */
function providerModelColors(models) {
  const palette = toolSeriesColors();
  return new Map(
    [...models]
      .sort(
        (a, b) =>
          (b.tokens ?? -1) - (a.tokens ?? -1) ||
          (b.requests ?? 0) - (a.requests ?? 0) ||
          a.key.localeCompare(b.key),
      )
      .map((model, index) => [model.key, palette[index % palette.length]]),
  );
}

/**
 * @param {ProviderAggregate} group
 * @param {ModelAggregate[]} models
 * @param {Map<string, string>} colors
 * @returns {import("./table.js").TableColumn<ModelAggregate>[]}
 */
function providerModelColumns(group, models, colors) {
  const maxRequests = Math.max(0, ...models.map((model) => model.requests ?? 0));
  const maxTokens = Math.max(0, ...models.map((model) => model.tokens ?? 0));
  const providerRequests = group.requests ?? 0;
  const providerTokens = group.tokens;
  /** @type {Map<string, number>} */
  const modelCounts = new Map();
  for (const model of models) {
    modelCounts.set(model.model, (modelCounts.get(model.model) ?? 0) + 1);
  }
  return [
    {
      key: "model",
      header: "Model",
      sort: (model) => model.model,
      render: (model) => {
        const color = colors.get(model.key) ?? TOOL_OTHER_COLOR;
        const showKey =
          Boolean(model.key) &&
          ((modelCounts.get(model.model) ?? 0) > 1 ||
            model.key !== `${group.provider}/${model.model}`);
        return showKey
          ? `<div class="x-row" style="gap:8px"><span class="x-swatch" style="background:${color}"></span><div class="x-stack" style="gap:0"><span class="x-mono x-cell-primary x-truncate">${h(model.model)}</span><span class="x-cell-secondary x-mono x-truncate">${h(model.key)}</span></div></div>`
          : `<span class="x-row" style="gap:8px"><span class="x-swatch" style="background:${color}"></span><span class="x-mono x-cell-primary x-truncate">${h(model.model)}</span></span>`;
      },
    },
    {
      key: "requests",
      header: "Requests",
      align: "right",
      sort: (model) => model.requests ?? 0,
      render: (model) =>
        `<span title="${h(`${ratioPercent(providerRequests > 0 ? (model.requests ?? 0) / providerRequests : 0)} of ${group.provider} requests`)}">${xMeter(model.requests ?? 0, maxRequests, number(model.requests))}</span>`,
    },
    {
      key: "errors",
      header: "Error rate",
      align: "right",
      sort: (model) => (model.requests > 0 ? (model.failed ?? 0) / model.requests : 0),
      render: (model) => providerErrorCell(model),
    },
    {
      key: "tokens",
      header: "Tokens",
      title: "Uncached input + cache reads + cache writes + output",
      align: "right",
      sort: (model) => model.tokens,
      render: (model) =>
        model.tokens == null
          ? '<span class="x-num x-dim" title="Usage not reported">—</span>'
          : `<span title="${h(number(model.tokens))}">${xMeter(model.tokens, maxTokens, short(model.tokens), colors.get(model.key) ?? TOOL_OTHER_COLOR)}</span>`,
    },
    {
      key: "share",
      header: "Share",
      title: "Fraction of this provider's tokens",
      align: "right",
      sort: (model) =>
        model.tokens != null && providerTokens != null && providerTokens > 0
          ? model.tokens / providerTokens
          : null,
      render: (model) =>
        model.tokens != null && providerTokens != null && providerTokens > 0
          ? `<span class="x-num x-muted">${ratioPercent(model.tokens / providerTokens)}</span>`
          : '<span class="x-num x-dim">—</span>',
    },
    {
      key: "cache",
      header: "Cache rate",
      title: "Cache read tokens ÷ total input tokens",
      align: "right",
      sort: (model) => model.cache_hit_rate,
      render: (model) => `<span class="x-num">${cacheRate(model)}</span>`,
    },
    {
      key: "cost",
      header: "Cost",
      title: "API-equivalent estimate",
      align: "right",
      sort: (model) => model.cost,
      render: (model) =>
        `<span class="x-num"${(model.unpriced ?? 0) > 0 ? ` title="${h(`${number(model.unpriced)} unpriced`)}"` : ""}>${estimatedCost(model.cost, model.unpriced ?? 0)}</span>`,
    },
    {
      key: "tps",
      header: "Tokens/s",
      title: "Average output throughput",
      align: "right",
      sort: (model) => model.tokens_per_second,
      render: (model) => `<span class="x-num">${averageSpeed(model.tokens_per_second)}</span>`,
    },
    {
      key: "ttft",
      header: "TTFT",
      title: "Average time to first token",
      align: "right",
      sort: (model) => model.avg_ttft_ms,
      render: (model) => `<span class="x-num">${duration(model.avg_ttft_ms)}</span>`,
    },
  ];
}

/**
 * @param {ProviderAggregate} group
 * @param {ModelAggregate[]} models
 * @param {Map<string, string>} colors
 */
function providerModelsTable(group, models, colors) {
  if (!models.length) {
    return '<div class="x-providers-models"><div class="x-section-label">Models (0)</div><div class="x-empty-hint">No model breakdown available for this provider.</div></div>';
  }
  const columns = providerModelColumns(group, models, colors);
  const rows = sortRows(models, columns, providerModelSort);
  const head = columns
    .map((column) =>
      renderSortHeader(column, providerModelSort, {
        sortAttr: "data-provider-model-sort",
        alignAttr: "data-provider-model-align",
        focusAttr: "data-provider-focus",
        focusPrefix: `model-sort-${encodeURIComponent(group.provider)}-`,
      }),
    )
    .join("");
  const body = rows
    .map(
      (model) =>
        `<tr>${columns
          .map(
            (column) =>
              `<td data-align="${column.align || "left"}" data-wrap="false">${column.render(model)}</td>`,
          )
          .join("")}</tr>`,
    )
    .join("");
  return `<div class="x-providers-models"><div class="x-section-label">Models (${number(models.length)})</div><div class="x-providers-models-wrap"><table class="x-table" data-dense="true" data-provider-models="${h(group.provider)}"><thead><tr>${head}</tr></thead><tbody>${body}</tbody></table></div></div>`;
}

/**
 * Renders the per-provider model share pie chart with a provider-local metric selector.
 * @param {ProviderAggregate} group
 * @param {ModelAggregate[]} models
 * @param {Map<string, string>} colors
 */
function providerModelSharePie(group, models, colors) {
  if (!models.length) return "";
  /** @type {Map<string, number>} */
  const modelCounts = new Map();
  for (const model of models) {
    modelCounts.set(model.model, (modelCounts.get(model.model) ?? 0) + 1);
  }
  const metric = providerModelMetrics.get(group.provider) ?? "tokens";
  const cost = metric === "cost";
  const parts = models.map((model) => ({
    label:
      (modelCounts.get(model.model) ?? 0) > 1 && model.key
        ? `${model.model} (${model.key})`
        : model.model,
    color: colors.get(model.key) ?? TOOL_OTHER_COLOR,
    value: model[metric],
  }));
  const ariaLabel = cost
    ? `Estimated cost by model for ${group.provider}`
    : metric === "tokens"
      ? `Reported tokens by model for ${group.provider}`
      : `Requests by model for ${group.provider}`;
  const partialTokens =
    metric === "tokens" &&
    models.some((model) => model.tokens == null) &&
    models.some((model) => model.tokens != null && model.tokens > 0);
  const partialCost =
    cost &&
    models.some((model) => (model.unpriced ?? 0) > 0) &&
    models.some((model) => model.cost != null && model.cost > 0);
  const note = partialTokens
    ? '<div class="x-pie-note">Shares use reported token counts only.</div>'
    : partialCost
      ? '<div class="x-pie-note">Shares exclude unpriced requests.</div>'
      : "";
  const providerEncoded = encodeURIComponent(group.provider);
  const metricSwitcher = `<div class="x-segmented" data-size="sm" role="radiogroup" aria-label="${h(`Model share metric for ${group.provider}`)}"><span class="x-segmented-thumb"></span>${[
    ["tokens", "Tokens"],
    ["cost", "Cost", "API-equivalent estimate"],
    ["requests", "Requests"],
  ]
    .map(
      ([value, label, title]) =>
        `<button type="button" class="x-segmented-option" role="radio" aria-checked="${metric === value}" data-active="${metric === value}"${title ? ` title="${h(title)}"` : ""} data-provider-model-metric="${value}" data-provider-model-target="${h(group.provider)}" data-provider-focus="model-metric-${h(providerEncoded)}-${value}">${h(label)}</button>`,
    )
    .join("")}</div>`;
  return `<div class="x-providers-model-share" data-provider-model-pie="${h(group.provider)}"><div class="x-providers-pie-head"><div class="x-section-label">Model share</div>${metricSwitcher}</div>${sharePie(ariaLabel, parts, PROVIDER_TOP, cost)}${note}</div>`;
}

/**
 * @param {ProviderAggregate} group
 * @param {ModelAggregate[]} models
 */
function providerDetail(group, models) {
  const colors = providerModelColors(models);
  const modelPie = providerModelSharePie(group, models, colors);
  const pies = modelPie
    ? `<div class="x-providers-pies">${modelPie}<div class="x-providers-tokens">${tokenPie(group)}</div></div>`
    : `<div class="x-providers-tokens">${tokenPie(group)}</div>`;
  return `<div class="x-providers-mix x-providers-detail">${pies}${providerModelsTable(group, models, colors)}</div>`;
}

/**
 * @param {ProviderAggregate[]} groups
 * @param {Map<string, string>} colors
 * @param {Map<string, ModelAggregate[]>} modelsByProvider
 * @returns {import("./table.js").TableColumn<ProviderAggregate>[]}
 */
function providerColumns(groups, colors, modelsByProvider) {
  const maxRequests = Math.max(0, ...groups.map((group) => group.requests ?? 0));
  const maxTokens = Math.max(0, ...groups.map((group) => group.tokens ?? 0));
  const totalRequests = sum(groups.map((group) => group.requests)) ?? 0;
  const totalTokens = sum(groups.map((group) => group.tokens)) ?? 0;
  return [
    {
      key: "provider",
      header: "Provider",
      sort: (group) => group.provider,
      render: (group) => {
        const open = providerExpanded.has(group.provider);
        return `<span class="x-row" style="gap:8px"><span class="x-models-chevron" data-open="${open}">${icon("chevron", 14)}</span><span class="x-swatch" style="background:${colors.get(group.provider) ?? TOOL_OTHER_COLOR}"></span><span class="x-mono x-cell-primary">${h(group.provider)}</span></span>`;
      },
    },
    {
      key: "requests",
      header: "Requests",
      align: "right",
      sort: (group) => group.requests ?? 0,
      render: (group) =>
        `<span title="${ratioPercent(totalRequests > 0 ? (group.requests ?? 0) / totalRequests : 0)} of all requests">${xMeter(group.requests ?? 0, maxRequests, number(group.requests))}</span>`,
    },
    {
      key: "errors",
      header: "Error rate",
      align: "right",
      sort: (group) => (group.requests > 0 ? (group.failed ?? 0) / group.requests : 0),
      render: (group) => providerErrorCell(group),
    },
    {
      key: "models",
      header: "Models",
      title: "Distinct models used through this provider",
      align: "right",
      sort: (group) => group.models ?? 0,
      render: (group) => {
        const names = (modelsByProvider.get(group.provider) ?? []).map((model) => model.model);
        const title = names.length ? ` title="${h(names.join(", "))}"` : "";
        return `<span class="x-num"${title}>${number(group.models)}</span>`;
      },
    },
    {
      key: "tokens",
      header: "Tokens",
      title: "Uncached input + cache reads + cache writes + output",
      align: "right",
      sort: (group) => group.tokens ?? 0,
      render: (group) =>
        xMeter(
          group.tokens ?? 0,
          maxTokens,
          short(group.tokens),
          colors.get(group.provider) ?? TOOL_OTHER_COLOR,
        ),
    },
    {
      key: "share",
      header: "Share",
      title: "Fraction of all tokens in range",
      align: "right",
      sort: (group) => group.tokens ?? 0,
      render: (group) =>
        `<span class="x-num x-muted">${ratioPercent(totalTokens > 0 ? (group.tokens ?? 0) / totalTokens : 0)}</span>`,
    },
    {
      key: "cost",
      header: "Cost",
      title: "API-equivalent estimate",
      align: "right",
      sort: (group) => group.cost ?? -1,
      render: (group) =>
        `<span class="x-num"${(group.unpriced ?? 0) > 0 ? ` title="${number(group.unpriced)} unpriced"` : ""}>${estimatedCost(group.cost, group.unpriced ?? 0)}</span>`,
    },
    {
      key: "tps",
      header: "Tokens/s",
      title: "Average output throughput",
      align: "right",
      sort: (group) => group.tokens_per_second ?? -1,
      render: (group) => `<span class="x-num">${averageSpeed(group.tokens_per_second)}</span>`,
    },
    {
      // pp does not collect subscription multiplier units, so the missing value is not zero-filled.
      key: "premium",
      header: "Premium",
      title: "Premium requests (subscription multiplier units)",
      align: "right",
      sort: () => 0,
      render: () =>
        '<span class="x-num x-dim" title="Premium request units are not recorded by pp">—</span>',
    },
  ];
}

/**
 * @param {ProviderAggregate[]} groups
 * @param {Map<string, string>} colors
 * @param {Map<string, ModelAggregate[]>} modelsByProvider
 */
function providerTable(groups, colors, modelsByProvider) {
  if (!groups.length) return xEmpty("No requests in this range");
  const columns = providerColumns(groups, colors, modelsByProvider);
  const rows = sortRows(groups, columns, providerSort);
  const shown = rows.slice(0, providerShown);
  const head = columns
    .map((column) =>
      renderSortHeader(column, providerSort, {
        sortAttr: "data-provider-sort",
        alignAttr: "data-provider-align",
        focusAttr: "data-provider-focus",
      }),
    )
    .join("");
  const body = shown
    .map((group) => {
      const open = providerExpanded.has(group.provider);
      const cells = columns
        .map(
          (column) =>
            `<td data-align="${column.align || "left"}" data-wrap="false">${column.render(group)}</td>`,
        )
        .join("");
      const detail = open
        ? `<tr><td colspan="${columns.length}" data-wrap="true" style="padding:0">${providerDetail(group, modelsByProvider.get(group.provider) ?? [])}</td></tr>`
        : "";
      return `<tr data-clickable="true" data-selected="${open}" data-provider-row="${h(group.provider)}" data-provider-focus="row-${h(encodeURIComponent(group.provider))}" tabindex="0">${cells}</tr>${detail}`;
    })
    .join("");
  return `<div class="x-table-wrap"><table class="x-table" data-dense="false"><thead><tr>${head}</tr></thead><tbody>${body}</tbody></table></div>${renderTableMore(
    {
      total: rows.length,
      shown: shown.length,
      step: PROVIDER_LIMIT,
      moreAttr: 'data-providerpage="more"',
      lessAttr: 'data-providerpage="less"',
      focusAttr: "data-provider-focus",
      focusMore: "more",
      focusLess: "less",
    },
  )}`;
}

function providerMetricSegmented() {
  return `<div class="x-segmented" data-size="sm" role="radiogroup" aria-label="Provider burn metric"><span class="x-segmented-thumb"></span>${[
    ["tokens", "Tokens"],
    ["cost", "Cost", "API-equivalent estimate"],
    ["requests", "Requests"],
  ]
    .map(
      ([value, label, title]) =>
        `<button type="button" class="x-segmented-option" role="radio" aria-checked="${providerMetric === value}" data-active="${providerMetric === value}"${title ? ` title="${h(title)}"` : ""} data-provider-metric="${value}" data-provider-focus="metric-${value}">${h(label)}</button>`,
    )
    .join("")}</div>`;
}

/**
 * @param {ProviderAggregate[]} groups
 * @param {Map<string, string>} colors
 */
function providerBurn(groups, colors) {
  const payload = /** @type {AnalyticsResponse} */ (app.data);
  const buckets = fillBuckets(payload.buckets).map((bucket) => bucket.timestamp);
  const points = groups.flatMap((group) =>
    group.buckets.map((bucket) => ({
      timestamp: bucket.timestamp,
      provider: group.provider,
      value: Number(bucket[providerMetric] ?? 0),
    })),
  );
  const palette = toolSeriesColors();
  const series = pivotSeries(points, buckets, PROVIDER_TOP, {
    keyOf: (point) => point.provider,
    timestampOf: (point) => point.timestamp,
    valueOf: (point) => point.value,
    colorOf: (key, rank) => colors.get(key) ?? palette[rank % palette.length],
  }).map((item) => ({ ...item, values: item.values.map((value) => value || null) }));
  return { buckets, series };
}

/**
 * @param {ProviderAggregate[]} groups
 * @param {Map<string, string>} colors
 */
function providerBurnCard(groups, colors) {
  const payload = /** @type {AnalyticsResponse} */ (app.data);
  const burn = providerBurn(groups, colors);
  const cost = providerMetric === "cost";
  const unpriced = payload.summary.unpriced ?? 0;
  const format = cost ? money : short;
  const description =
    cost && unpriced > 0
      ? `API-equivalent estimate per ${providerBucketUnit()}; excludes unpriced subscription requests`
      : `Per ${providerBucketUnit()}, top ${PROVIDER_TOP} providers stacked`;
  const chart = toolChart(
    { buckets: burn.buckets, bucketMs: providerBucketMs() },
    burn.series,
    "No provider activity in this range",
    { format, formatTooltip: cost ? money : number },
  );
  const trend = toolCard(
    1,
    "Burn by provider",
    description,
    providerMetricSegmented(),
    `<div class="x-stack" style="gap:12px">${chart}${toolLegend(burn.series, format)}</div>`,
  );
  if (!groups.length) return trend;
  const parts = groups.map((group) => ({
    label: group.provider,
    color: colors.get(group.provider) ?? TOOL_OTHER_COLOR,
    value: group[providerMetric],
  }));
  const label = cost
    ? "Estimated cost by provider"
    : providerMetric === "tokens"
      ? "Reported tokens by provider"
      : "Requests by provider";
  const share = toolCard(
    2,
    "Provider share",
    label,
    "",
    sharePie(label, parts, PROVIDER_TOP, cost),
  );
  return `<div class="x-grid x-share-grid">${trend}${share}</div>`;
}

/** @param {ProviderAggregate[]} groups */
function providerPeakHours(groups) {
  const selected = groups.some((group) => group.provider === providerPeak) ? providerPeak : "";
  const tokens = Array.from({ length: 24 }, () => 0);
  const output = Array.from({ length: 24 }, () => 0);
  const requests = Array.from({ length: 24 }, () => 0);
  for (const group of groups) {
    if (selected && group.provider !== selected) continue;
    for (const bucket of group.hours ?? []) {
      const hour = bucket.hour;
      if (!(hour >= 0 && hour < 24)) continue;
      tokens[hour] += bucket.tokens ?? 0;
      output[hour] += bucket.output_tokens ?? 0;
      requests[hour] += bucket.requests ?? 0;
    }
  }
  let peak = 0;
  for (let hour = 1; hour < 24; hour++) if (tokens[hour] > tokens[peak]) peak = hour;
  return { selected, tokens, output, requests, peak, hasData: tokens[peak] > 0 };
}

/** @param {ProviderAggregate[]} groups */
function providerPeakCard(groups) {
  const peak = providerPeakHours(groups);
  const series = [
    {
      key: "tokens",
      label: "Tokens",
      color: "var(--chart-primary)",
      values: peak.tokens.map((value, hour) => (peak.hasData && hour === peak.peak ? null : value)),
    },
    {
      key: "peak",
      label: "Tokens (peak hour)",
      color: "var(--chart-secondary)",
      values: peak.tokens.map((value, hour) => (peak.hasData && hour === peak.peak ? value : null)),
    },
  ];
  const chart = toolChart(
    { buckets: Array.from({ length: 24 }, (_, hour) => hour) },
    series,
    "No activity in this range",
    {
      format: short,
      formatTooltip: number,
      showTotal: false,
      tickLabel: (hour) => pad2(hour),
      tooltipTitle: (hour) => `${pad2(hour)}:00–${pad2((hour + 1) % 24)}:00`,
      extraRows: (hour) =>
        `<div class="x-chart-tooltip-row"><span class="x-chart-tooltip-label">Output</span><span class="x-chart-tooltip-value">${number(peak.output[hour])}</span></div><div class="x-chart-tooltip-row"><span class="x-chart-tooltip-label">Requests</span><span class="x-chart-tooltip-value">${number(peak.requests[hour])}</span></div>`,
    },
  );
  const select = `<select class="x-input x-providers-select" id="provider-peak" aria-label="Provider"><option value="">All providers</option>${groups.map((group) => `<option value="${h(group.provider)}"${group.provider === peak.selected ? " selected" : ""}>${h(group.provider)}</option>`).join("")}</select>`;
  return toolCard(
    4,
    "Peak burn hours",
    peak.hasData
      ? `Tokens by local hour of day; peak at ${pad2(peak.peak)}:00`
      : "Tokens by local hour of day",
    select,
    chart,
  );
}

/**
 * Renders the Providers page.
 * @returns {string}
 */
export function providersPage() {
  const payload = /** @type {AnalyticsResponse | null} */ (app.data);
  if (!payload) return '<div class="loading">Loading statistics…</div>';
  resetToolCharts();
  const groups = [...payload.providers].sort(
    (a, b) => (b.tokens ?? 0) - (a.tokens ?? 0) || a.provider.localeCompare(b.provider),
  );
  const colors = providerColors(groups);
  const modelsByProvider = providerModelsMap(payload.models ?? []);
  const unpriced = payload.summary.unpriced ?? 0;
  const description =
    unpriced > 0
      ? `Cost is an API-equivalent estimate and excludes ${number(unpriced)} unpriced subscription request${unpriced === 1 ? "" : "s"}. Select a row for its models and token mix.`
      : "Cost is an API-equivalent estimate. Select a row for its models and token mix.";
  const allExpanded =
    groups.length > 0 && groups.every((group) => providerExpanded.has(group.provider));
  const tableActions = groups.length
    ? `<button type="button" class="x-btn" data-size="sm" data-variant="ghost" data-provider-expand-all="${allExpanded ? "collapse" : "expand"}" data-provider-focus="expand-all">${allExpanded ? "Collapse all" : "Expand all"}</button>`
    : "";
  return `<div class="x-page"><header class="x-page-header x-rise"><div><h1 class="x-page-title">Providers</h1><p class="x-page-description">Burn, reliability and subscription headroom per provider over ${h(rangeWindows[app.range])}.</p></div></header>${providerStatGrid(groups)}${providerBurnCard(groups, colors)}${toolCard(3, "Provider totals", description, tableActions, providerTable(groups, colors, modelsByProvider), true)}${providerPeakCard(groups)}</div>`;
}

/**
 * Handles interaction clicks on the Providers page.
 * @param {MouseEvent} e
 * @returns {boolean}
 */
export function providersClick(e) {
  if (!(e.target instanceof Element)) return false;
  const metricEl = e.target.closest("[data-provider-metric]");
  if (metricEl instanceof HTMLElement) {
    providerMetric = /** @type {"tokens" | "cost" | "requests"} */ (
      metricEl.dataset.providerMetric || "tokens"
    );
    hooks.render();
    return true;
  }
  const modelMetricEl = e.target.closest("[data-provider-model-metric]");
  if (modelMetricEl instanceof HTMLElement) {
    const provider = modelMetricEl.dataset.providerModelTarget ?? "";
    const metric = /** @type {"tokens" | "cost" | "requests"} */ (
      modelMetricEl.dataset.providerModelMetric || "tokens"
    );
    if (provider) providerModelMetrics.set(provider, metric);
    hooks.render();
    return true;
  }
  const expandAll = e.target.closest("[data-provider-expand-all]");
  if (expandAll instanceof HTMLElement) {
    const payload = /** @type {AnalyticsResponse | null} */ (app.data);
    if (expandAll.dataset.providerExpandAll === "collapse") {
      providerExpanded.clear();
    } else {
      for (const group of payload?.providers ?? []) providerExpanded.add(group.provider);
    }
    hooks.render();
    return true;
  }
  const modelHeader = e.target.closest("[data-provider-model-sort]");
  if (modelHeader instanceof HTMLElement) {
    const key = modelHeader.dataset.providerModelSort ?? "";
    providerModelSort = {
      key,
      dir:
        providerModelSort.key === key
          ? providerModelSort.dir === "asc"
            ? "desc"
            : "asc"
          : modelHeader.dataset.providerModelAlign === "right"
            ? "desc"
            : "asc",
    };
    hooks.render();
    return true;
  }
  const header = e.target.closest("[data-provider-sort]");
  if (header instanceof HTMLElement) {
    const key = header.dataset.providerSort ?? "";
    providerSort = {
      key,
      dir:
        providerSort.key === key
          ? providerSort.dir === "asc"
            ? "desc"
            : "asc"
          : header.dataset.providerAlign === "right"
            ? "desc"
            : "asc",
    };
    hooks.render();
    return true;
  }
  const row = e.target.closest("[data-provider-row]");
  if (row instanceof HTMLElement) {
    const key = row.dataset.providerRow ?? "";
    if (providerExpanded.has(key)) providerExpanded.delete(key);
    else if (key) providerExpanded.add(key);
    hooks.render();
    return true;
  }
  const pageButton = e.target.closest("[data-providerpage]");
  if (pageButton instanceof HTMLElement) {
    providerShown =
      pageButton.dataset.providerpage === "more"
        ? providerShown + PROVIDER_LIMIT * 4
        : PROVIDER_LIMIT;
    hooks.render();
    return true;
  }
  return false;
}

/**
 * Handles changes of the Providers peak-hour filter dropdown.
 * @param {Event} e
 * @returns {boolean}
 */
export function providersChange(e) {
  if (!(e.target instanceof HTMLSelectElement) || e.target.id !== "provider-peak") return false;
  providerPeak = e.target.value;
  hooks.render();
  $("provider-peak")?.focus({ preventScroll: true });
  return true;
}
