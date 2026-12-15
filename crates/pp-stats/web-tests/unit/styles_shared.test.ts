import { describe, expect, test } from "bun:test";
import { tokenMixBreakdown } from "../../src/web/analytics-shared.js";
import { app } from "../../src/web/state.js";
import {
  DEFAULT_SERIES_COLORS,
  rangeIntervalLabel,
  renderActivityPlot,
  STYLE_PALETTES,
  styleSeriesColors,
} from "../../src/web/style-shared.js";
import type { AggregateBucket } from "../../web-types/api.d.ts";

describe("shared style utilities", () => {
  test("styleSeriesColors resolves light/dark palettes and falls back to default", () => {
    expect(styleSeriesColors("default", "light")).toEqual(DEFAULT_SERIES_COLORS);
    expect(styleSeriesColors("default", "dark")).toEqual(DEFAULT_SERIES_COLORS);
    expect(styleSeriesColors("unknown", "dark")).toEqual(DEFAULT_SERIES_COLORS);

    for (const style of ["modern", "folio", "cyberpunk"] as const) {
      const light = styleSeriesColors(style, "light");
      const dark = styleSeriesColors(style, "dark");
      expect(light).toEqual(STYLE_PALETTES[style].light);
      expect(dark).toEqual(STYLE_PALETTES[style].dark);
      expect(light.length).toBe(10);
      expect(dark.length).toBe(10);
      expect(light).not.toEqual(dark);
    }
  });

  test("tokenMixBreakdown honors slice order, preserves null totals and detects partial coverage", () => {
    const complete = tokenMixBreakdown({
      uncached_tokens: 500,
      cached_tokens: 300,
      cache_write_tokens: 100,
      output_tokens: 200,
      usage_known: 2,
      cache_known: 2,
      cache_write_known: 2,
      requests: 2,
    });
    expect(complete.parts.map((part) => part.key)).toEqual([
      "uncached",
      "cache_read",
      "cache_write",
      "output",
    ]);
    expect(complete.known).toBe(1100);
    expect(complete.partial).toBe(false);

    const reordered = tokenMixBreakdown(
      {
        uncached_tokens: null,
        cached_tokens: null,
        cache_write_tokens: null,
        output_tokens: null,
        usage_known: 0,
        cache_known: 0,
        cache_write_known: 0,
        requests: 3,
      },
      ["cache_read", "uncached", "output", "cache_write"],
    );
    expect(reordered.parts.map((part) => part.key)).toEqual([
      "cache_read",
      "uncached",
      "output",
      "cache_write",
    ]);
    expect(reordered.known).toBeNull();
    expect(reordered.partial).toBe(true);
  });

  test("rangeIntervalLabel formats minute, hour and day buckets", () => {
    expect(rangeIntervalLabel("1h")).toBe("5 minutes");
    expect(rangeIntervalLabel("1h", true)).toBe("5 min");
    expect(rangeIntervalLabel("24h")).toBe("hour");
    expect(rangeIntervalLabel("7d")).toBe("day");
    expect(rangeIntervalLabel("all")).toBe("day");
  });

  test("renderActivityPlot handles empty data and nested vs sibling failed bars", () => {
    const prevRange = app.range;
    const prevData = app.data;
    const now = 1_700_000_000_000;
    app.range = "24h";
    app.data = {
      updated_at: now,
    } as typeof app.data;

    try {
      const empty = renderActivityPlot([], {
        mode: "requests",
        classes: {
          plot: "folio-plot",
          empty: "empty",
          scale: "folio-scale",
          bars: "folio-bars",
          bin: "folio-bin",
        },
        ariaLabel: "requests over time",
        tooltipLabel: "requests",
        emptyMessage: () => "No requests in this range",
        ceilingOf: (peak) => peak,
        formatAxis: (v) => String(v),
        tickLocale: "en-US",
        tickOptions: {
          timed: { hour: "2-digit", minute: "2-digit", hour12: false },
          dated: { month: "short", day: "numeric" },
        },
        showTick: () => true,
        tickTag: "span",
        failedPlacement: "nested",
      });
      expect(empty).toBe('<div class="empty">No requests in this range</div>');

      const bucket = {
        timestamp: Math.floor((now - 3_600_000) / 3_600_000) * 3_600_000,
        requests: 4,
        failed: 1,
        tokens: 100,
        cost: 0.5,
      } as AggregateBucket;

      const nested = renderActivityPlot([bucket], {
        mode: "requests",
        classes: {
          plot: "folio-plot",
          empty: "empty",
          scale: "folio-scale",
          bars: "folio-bars",
          bin: "folio-bin",
        },
        ariaLabel: "requests over time",
        tooltipLabel: "requests",
        emptyMessage: () => "empty",
        ceilingOf: () => 4,
        formatAxis: (v) => String(v),
        tickLocale: "en-US",
        tickOptions: {
          timed: { hour: "2-digit", minute: "2-digit", hour12: false },
          dated: { month: "short", day: "numeric" },
        },
        showTick: (i) => i === 0,
        tickTag: "span",
        failedPlacement: "nested",
      });
      expect(nested).toContain('class="style-plot folio-plot"');
      expect(nested).toContain('<i style="height:100%"><b style="height:25%"></b></i>');
      expect(nested).toContain('<span class="style-plot-tick">');

      const sibling = renderActivityPlot([bucket], {
        mode: "requests",
        classes: {
          plot: "cy-plot",
          empty: "style-plot cy-plot empty",
          scale: "cy-scale",
          bars: "cy-columns",
          bin: "cy-column",
        },
        ariaLabel: "Requests over time",
        tooltipLabel: "Requests",
        emptyMessage: () => "empty",
        ceilingOf: () => 4,
        formatAxis: (v) => String(v),
        tickLocale: "en-GB",
        tickOptions: {
          timed: { hour: "2-digit", minute: "2-digit" },
          dated: { day: "2-digit", month: "short" },
        },
        showTick: (i) => i === 0,
        tickTag: "time",
        failedPlacement: "sibling",
      });
      expect(sibling).toContain('class="style-plot cy-plot"');
      expect(sibling).toContain('<i style="height:100%"></i><b style="height:25%"></b>');
      expect(sibling).toContain('<time class="style-plot-tick">');
    } finally {
      app.range = prevRange;
      app.data = prevData;
    }
  });
});
