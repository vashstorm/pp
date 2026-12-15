/**
 * Shared metadata, chart palettes, token-mix derivation and overview plot primitives used across
 * stats styles (default, modern, folio, cyberpunk).
 */

import { fillBuckets, overviewTable } from "./analytics-shared.js";
import { h, icon, localTime, money, number } from "./format.js";
import { app } from "./state.js";

/** @typedef {import("../../web-types/api.d.ts").AggregateBucket} AggregateBucket */
/** @typedef {import("../../web-types/api.d.ts").RequestRow} RequestRow */
/** @typedef {import("../../web-types/api.d.ts").StatsRange} StatsRange */
/** @typedef {import("../../web-types/api.d.ts").StatsStyle} StatsStyle */

/** @typedef {"requests" | "tokens" | "cost"} ActivityMode */

/** @type {Record<StatsStyle, string>} */
export const STYLE_LABELS = {
  default: "Default",
  modern: "Modern",
  folio: "Folio",
  cyberpunk: "Cyberpunk",
};

/** @type {Record<ActivityMode, string>} */
export const ACTIVITY_LABELS = {
  requests: "Requests",
  tokens: "Tokens",
  cost: "API-equivalent cost",
};

export const DEFAULT_SERIES_COLORS = [
  "#5ad8e6",
  "#ed4abf",
  "#9d7bff",
  "#f5b54a",
  "#4ade80",
  "#5b8cff",
  "#ff7a59",
  "#2dd4bf",
  "#c3e94f",
  "#fb7185",
];

/** @type {Record<StatsStyle, { light: string[], dark: string[] }>} */
export const STYLE_PALETTES = {
  default: {
    light: DEFAULT_SERIES_COLORS,
    dark: DEFAULT_SERIES_COLORS,
  },
  modern: {
    light: [
      "#6240d6",
      "#078779",
      "#cc8018",
      "#cd457d",
      "#3978ce",
      "#d45637",
      "#728c26",
      "#2286a8",
      "#9c49b4",
      "#667797",
    ],
    dark: [
      "#b39aff",
      "#5ddbc2",
      "#ffc16a",
      "#ff91c5",
      "#74baff",
      "#ff907c",
      "#b6db77",
      "#88dfeb",
      "#e1a6f9",
      "#aab9d2",
    ],
  },
  folio: {
    light: [
      "#16665c",
      "#c34b2a",
      "#b38422",
      "#486eab",
      "#885a91",
      "#6c862d",
      "#b04c72",
      "#267d9b",
      "#97613b",
      "#72787c",
    ],
    dark: [
      "#78c6b1",
      "#ff926a",
      "#e1bc6a",
      "#9cb5e5",
      "#be9dcc",
      "#a7bf75",
      "#e58eaa",
      "#73bbd0",
      "#cd9974",
      "#aab5b8",
    ],
  },
  cyberpunk: {
    light: [
      "#007d78",
      "#c00d68",
      "#627600",
      "#6e3bce",
      "#bc4210",
      "#0564bf",
      "#008342",
      "#d4344d",
      "#9b6000",
      "#526682",
    ],
    dark: [
      "#35f6e4",
      "#ff55ab",
      "#e2fd44",
      "#ac8aff",
      "#ff965c",
      "#58aeff",
      "#72ef92",
      "#f87b81",
      "#ffce63",
      "#97a7c1",
    ],
  },
};

/**
 * Resolves the chart series palette for the given style and theme.
 * @param {string | undefined} style
 * @param {string | undefined} theme
 * @returns {string[]}
 */
export function styleSeriesColors(style, theme) {
  const key =
    style && Object.hasOwn(STYLE_PALETTES, style) ? /** @type {StatsStyle} */ (style) : "default";
  return theme === "dark" ? STYLE_PALETTES[key].dark : STYLE_PALETTES[key].light;
}

/**
 * Returns the bucket interval word for the given time range.
 * @param {StatsRange} [range]
 * @param {boolean} [abbreviateMinutes]
 * @returns {string}
 */
export function rangeIntervalLabel(range = app.range, abbreviateMinutes = false) {
  if (range === "1h") return abbreviateMinutes ? "5 min" : "5 minutes";
  return range === "24h" ? "hour" : "day";
}

/**
 * Formats a single bucket value for an Overview activity metric tooltip.
 * @param {ActivityMode} mode
 * @param {number | null | undefined} value
 * @returns {string}
 */
export function formatActivityValue(mode, value) {
  if (value == null) return "Not reported";
  return mode === "cost" ? money(value) : number(value);
}

/**
 * Renders a definition list of metric items (either `[label, value]` or `[label, value, note]`).
 * @param {string} className
 * @param {Array<[string, string] | [string, string, string]>} items
 * @returns {string}
 */
export function renderMetricList(className, items) {
  return `<dl class="${className}">${items
    .map(([label, value, note]) =>
      note !== undefined
        ? `<div><dt>${label}</dt><dd>${value}</dd><dd>${note}</dd></div>`
        : `<div><dt>${label}</dt><dd>${value}</dd></div>`,
    )
    .join("")}</dl>`;
}

/**
 * Renders the Latest requests section shared by custom Overview layouts.
 * @param {RequestRow[]} rows
 * @param {{ sectionClass: string, headingClass: string, linkClass?: string }} options
 * @returns {string}
 */
export function renderLatestRequestsSection(rows, { sectionClass, headingClass, linkClass = "" }) {
  const linkAttr = linkClass ? ` class="${linkClass}"` : "";
  return `<section class="${sectionClass}">
      <div class="${headingClass}"><h2>Latest requests</h2><a${linkAttr} href="#/requests?range=${app.range}">All requests ${icon("arrow")}</a></div>
      ${overviewTable(rows)}
    </section>`;
}

/**
 * Renders a CSS flex-column activity plot with a 5-step Y-axis scale and interactive bucket bars,
 * shared by Folio and Cyberpunk overviews.
 * @param {AggregateBucket[]} buckets
 * @param {{
 *   mode?: ActivityMode,
 *   classes: { plot: string, empty: string, scale: string, bars: string, bin: string },
 *   ariaLabel: string,
 *   tooltipLabel: string,
 *   emptyMessage: () => string,
 *   ceilingOf: (peak: number, mode: ActivityMode) => number,
 *   formatAxis: (value: number, peak: number, mode: ActivityMode) => string,
 *   tickLocale: string,
 *   tickOptions: { timed: Intl.DateTimeFormatOptions, dated: Intl.DateTimeFormatOptions },
 *   showTick: (index: number, totalCount: number) => boolean,
 *   tickTag: "span" | "time",
 *   failedPlacement: "nested" | "sibling",
 *   showFailedInTooltip?: (bucket: Partial<AggregateBucket>, mode: ActivityMode) => boolean,
 * }} options
 * @returns {string}
 */
export function renderActivityPlot(buckets, options) {
  const mode = options.mode ?? app.activity;
  const peak = buckets.reduce((max, b) => Math.max(max, b[mode] ?? 0), 0);
  if (!peak) {
    return `<div class="${options.classes.empty}">${options.emptyMessage()}</div>`;
  }
  const points = fillBuckets(buckets);
  const ceiling = options.ceilingOf(peak, mode);
  const scale = [4, 3, 2, 1, 0]
    .map((i) => `<span>${options.formatAxis((ceiling * i) / 4, peak, mode)}</span>`)
    .join("");
  const timed = app.range === "1h" || app.range === "24h";
  const tickFormat = new Intl.DateTimeFormat(
    options.tickLocale,
    timed ? options.tickOptions.timed : options.tickOptions.dated,
  );
  const bars = points
    .map((b, i) => {
      const value = b[mode];
      const failed = mode === "requests" ? b.failed : null;
      const includeFailed = options.showFailedInTooltip
        ? options.showFailedInTooltip(b, mode)
        : mode === "requests" && failed != null;
      const tip = h(
        `${localTime(b.timestamp)}\n${options.tooltipLabel}: ${formatActivityValue(mode, value)}${includeFailed ? `\nFailed: ${number(failed)}` : ""}`,
      );
      let barMarkup = "";
      if (options.failedPlacement === "nested") {
        barMarkup = value
          ? `<i style="height:${(100 * value) / ceiling}%">${failed ? `<b style="height:${(100 * failed) / value}%"></b>` : ""}</i>`
          : "";
      } else {
        const mainBar = value ? `<i style="height:${(100 * value) / ceiling}%"></i>` : "";
        const failBar = failed ? `<b style="height:${(100 * failed) / ceiling}%"></b>` : "";
        barMarkup = `${mainBar}${failBar}`;
      }
      const tick = options.showTick(i, points.length)
        ? `<${options.tickTag} class="style-plot-tick">${tickFormat.format(b.timestamp)}</${options.tickTag}>`
        : "";
      return `<div class="style-plot-bin ${options.classes.bin}" role="graphics-symbol" tabindex="0" aria-label="${tip}" data-tooltip="${tip}">
      ${barMarkup}${tick}
    </div>`;
    })
    .join("");
  return `<div class="style-plot ${options.classes.plot}" role="group" aria-label="${h(options.ariaLabel)}">
    <div class="style-plot-scale ${options.classes.scale}">${scale}</div><div class="style-plot-bars ${options.classes.bars}">${bars}</div>
  </div>`;
}
