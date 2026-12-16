import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import fs from "node:fs";
import path from "node:path";
import { Window } from "happy-dom";

const XSS = `<script>alert("xss")</script><img src=x onerror="alert(1)">`;
const NOW = 1_700_000_000_000;

function makeFixtures(empty = false) {
  const zeroTotals = {
    requests: 0,
    ok: 0,
    failed: 0,
    aborted: 0,
    input_tokens: 0,
    output_tokens: 0,
    cached_tokens: 0,
    uncached_tokens: 0,
    cache_hit_rate: null,
    tokens: 0,
    usage_known: 0,
    cache_known: 0,
    cache_write_known: 0,
    cache_write_tokens: 0,
    avg_duration_ms: null,
    avg_ttft_ms: null,
    tokens_per_second: null,
    first_seen: null,
    last_seen: null,
    priced: 0,
    unpriced: 0,
    cost: 0,
    cost_components: { input: 0, cache_read: 0, cache_write: 0, output: 0 },
  };
  if (empty) {
    return {
      analytics: {
        summary: zeroTotals,
        buckets: [],
        daily: [],
        hours: [],
        models: [],
        providers: [],
        active_days: 0,
        range: "24h",
        updated_at: NOW,
        latest: [],
      },
      requests: { requests: [], has_more: false, limit: 500, updated_at: NOW, range: "24h" },
      errors: { requests: [], has_more: false, limit: 50, updated_at: NOW, range: "24h" },
      traces: { sessions: [], total: 0, has_more: false, limit: 50, updated_at: NOW, range: "24h" },
      tools: {
        summary: {
          calls: 0,
          args_chars: 0,
          tokens: 0,
          output_tokens: 0,
          usage_known: 0,
          cost: 0,
          priced: 0,
          unpriced: 0,
          last_seen: 0,
          errors: null,
          cancelled: null,
          executions: null,
          result_chars: null,
          result_calls: 0,
          avg_duration_ms: null,
          buckets: [],
          recent: [],
        },
        tools: [],
        requests_with_tools: 0,
        partial_requests: 0,
        updated_at: NOW,
        range: "24h",
      },
      hooks: {
        summary: {
          runs: 0,
          ok: 0,
          blocked: 0,
          errors: 0,
          modified: 0,
          total_duration_ms: 0,
          avg_duration_ms: null,
          max_duration_ms: null,
          first_seen: null,
          last_seen: null,
          sessions: 0,
        },
        buckets: [],
        events: [],
        projects: [],
        updated_at: NOW,
        range: "24h",
      },
      projects: { summary: zeroTotals, projects: [], updated_at: NOW, range: "24h" },
    };
  }
  const row = {
    id: 1,
    request_key: "rk-1",
    timestamp: NOW - 60_000,
    model: `claude-${XSS}`,
    provider: "anthropic",
    model_reference: "anthropic/claude",
    api: "messages",
    project: `pp-${XSS}`,
    cwd: `/tmp/${XSS}`,
    purpose: "task",
    session_file: "/tmp/session.jsonl",
    entry_id: null,
    duration_ms: 420,
    ttft_ms: 120,
    input_tokens: 1000,
    output_tokens: 200,
    cached_tokens: 400,
    cache_write_tokens: 100,
    status: "failed",
    stop_reason: "error",
    error_message: `Error ${XSS} 500`,
    cost: 0.015,
    cost_components: { input: 0.005, cache_read: 0.002, cache_write: 0.003, output: 0.005 },
    has_context: true,
  };
  const totals = {
    ...zeroTotals,
    requests: 1,
    failed: 1,
    input_tokens: 1000,
    output_tokens: 200,
    cached_tokens: 400,
    uncached_tokens: 500,
    cache_hit_rate: 0.4,
    tokens: 1200,
    usage_known: 1,
    cache_known: 1,
    cache_write_known: 1,
    cache_write_tokens: 100,
    avg_duration_ms: 420,
    avg_ttft_ms: 120,
    tokens_per_second: 476,
    first_seen: NOW - 60_000,
    last_seen: NOW - 60_000,
    priced: 1,
    cost: 0.015,
    cost_components: { input: 0.005, cache_read: 0.002, cache_write: 0.003, output: 0.005 },
  };
  const bucket = { ...totals, timestamp: Math.floor((NOW - 60_000) / 3_600_000) * 3_600_000 };
  const daily = { ...totals, timestamp: Math.floor(NOW / 86_400_000) * 86_400_000 };
  const hours = Array.from({ length: 24 }, (_, hour) => ({ ...zeroTotals, hour }));
  return {
    analytics: {
      summary: totals,
      buckets: [bucket],
      daily: [daily],
      hours,
      models: [
        {
          ...totals,
          key: "anthropic/claude",
          model: row.model,
          provider: "anthropic",
          rates: { input: 3, cached_input: 0.3, cache_write: 3.75, output: 15 },
          buckets: [bucket],
          daily: [daily],
          hours,
          models: 1,
        },
      ],
      providers: [
        {
          ...totals,
          key: "anthropic",
          provider: "anthropic",
          buckets: [bucket],
          daily: [daily],
          hours,
          models: 1,
        },
      ],
      active_days: 1,
      range: "24h",
      updated_at: NOW,
      latest: [row],
    },
    requests: { requests: [row], has_more: false, limit: 500, updated_at: NOW, range: "24h" },
    errors: { requests: [row], has_more: false, limit: 50, updated_at: NOW, range: "24h" },
    traces: {
      sessions: [
        {
          ...totals,
          id: 1,
          title: `Session ${XSS}`,
          session_file: "/tmp/session.jsonl",
          project: row.project,
          cwd: row.cwd,
          tool_calls: 1,
          agents: 0,
          wall_ms: 420,
          model_ms: 420,
          models: [{ key: "anthropic/claude", model: row.model, provider: "anthropic" }],
        },
      ],
      total: 1,
      has_more: false,
      limit: 50,
      updated_at: NOW,
      range: "24h",
    },
    tools: {
      summary: {
        calls: 1,
        args_chars: 24,
        tokens: 1200,
        output_tokens: 200,
        usage_known: 1,
        cost: 0.015,
        priced: 1,
        unpriced: 0,
        last_seen: NOW - 60_000,
        errors: 0,
        cancelled: 0,
        executions: 1,
        result_chars: 64,
        result_calls: 1,
        avg_duration_ms: 30,
        buckets: [{ timestamp: bucket.timestamp, requests: 1 }],
        error_buckets: [],
        recent: [],
      },
      tools: [
        {
          key: "read",
          tool: "read",
          calls: 1,
          args_chars: 24,
          tokens: 1200,
          output_tokens: 200,
          usage_known: 1,
          cost: 0.015,
          priced: 1,
          unpriced: 0,
          last_seen: NOW - 60_000,
          errors: 0,
          cancelled: 0,
          executions: 1,
          result_chars: 64,
          result_calls: 1,
          avg_duration_ms: 30,
          buckets: [{ timestamp: bucket.timestamp, requests: 1 }],
          error_buckets: [],
          recent: [],
          models: [
            {
              key: "anthropic/claude",
              model: row.model,
              provider: "anthropic",
              calls: 1,
              args_chars: 24,
              tokens: 1200,
              output_tokens: 200,
              usage_known: 1,
              cost: 0.015,
              priced: 1,
              unpriced: 0,
              last_seen: NOW - 60_000,
              errors: 0,
              cancelled: 0,
              executions: 1,
              result_chars: 64,
              result_calls: 1,
              avg_duration_ms: 30,
              buckets: [{ timestamp: bucket.timestamp, requests: 1 }],
              recent: [],
            },
          ],
        },
      ],
      requests_with_tools: 1,
      partial_requests: 1,
      updated_at: NOW,
      range: "24h",
    },
    hooks: {
      summary: {
        runs: 1,
        ok: 1,
        blocked: 0,
        errors: 0,
        modified: 0,
        total_duration_ms: 12,
        avg_duration_ms: 12,
        max_duration_ms: 12,
        first_seen: NOW - 60_000,
        last_seen: NOW - 60_000,
        sessions: 1,
      },
      buckets: [
        {
          timestamp: bucket.timestamp,
          runs: 1,
          ok: 1,
          blocked: 0,
          errors: 0,
          modified: 0,
          total_duration_ms: 12,
          avg_duration_ms: 12,
          max_duration_ms: 12,
          first_seen: NOW - 60_000,
          last_seen: NOW - 60_000,
        },
      ],
      events: [
        {
          event: "PreToolUse",
          sessions: 1,
          runs: 1,
          ok: 1,
          blocked: 0,
          errors: 0,
          modified: 0,
          total_duration_ms: 12,
          avg_duration_ms: 12,
          max_duration_ms: 12,
          first_seen: NOW - 60_000,
          last_seen: NOW - 60_000,
          tools: [],
        },
      ],
      projects: [
        {
          key: row.cwd,
          project: row.project,
          sessions: 1,
          events: 1,
          runs: 1,
          ok: 1,
          blocked: 0,
          errors: 0,
          modified: 0,
          total_duration_ms: 12,
          avg_duration_ms: 12,
          max_duration_ms: 12,
          first_seen: NOW - 60_000,
          last_seen: NOW - 60_000,
        },
      ],
      updated_at: NOW,
      range: "24h",
    },
    projects: {
      summary: totals,
      projects: [
        {
          ...totals,
          key: row.cwd,
          project: row.project,
          sessions: 1,
          requests_without_session: 0,
          recent: [row],
          buckets: [bucket],
          models: [{ ...totals, key: "anthropic/claude", model: row.model, provider: "anthropic" }],
        },
      ],
      updated_at: NOW,
      range: "24h",
    },
  };
}

let happyWindow: Window;
let activeFixture: Record<string, unknown> = makeFixtures(false);
let failStylePost = false;

const TOOL_METRIC_BASE = {
  calls: 1,
  args_chars: 10,
  cost: 0.5,
  priced: 1,
  unpriced: 0,
  last_seen: NOW,
  errors: 0,
  cancelled: 0,
  executions: 1,
  result_chars: 8,
  result_calls: 1,
  avg_duration_ms: 5,
  buckets: [],
  error_buckets: [],
  recent: [],
};

function toolRow(tool: string, calls: number, tokens: number | null, usageKnown: number) {
  const metric = {
    ...TOOL_METRIC_BASE,
    calls,
    tokens,
    output_tokens: tokens == null ? null : Math.round(tokens / 5),
    usage_known: usageKnown,
  };
  return {
    ...metric,
    key: tool,
    tool,
    models: [
      {
        ...metric,
        key: "anthropic/claude",
        model: "claude",
        provider: "anthropic",
        buckets: [],
      },
    ],
  };
}

function toolsFixture(rows: ReturnType<typeof toolRow>[]) {
  const calls = rows.reduce((sum, row) => sum + row.calls, 0);
  const knownTokens = rows.flatMap((row) => (row.tokens == null ? [] : [row.tokens]));
  return {
    ...makeFixtures(false).tools,
    summary: {
      ...TOOL_METRIC_BASE,
      calls,
      tokens: knownTokens.length ? knownTokens.reduce((sum, value) => sum + value, 0) : null,
      usage_known: rows.reduce((sum, row) => sum + row.usage_known, 0),
      buckets: [],
    },
    tools: rows,
    updated_at: NOW,
  };
}

function errorsFixture(count: number, hasMore: boolean) {
  const base = makeFixtures(false).errors;
  return {
    ...base,
    requests: Array.from({ length: count }, (_, index) => ({
      ...base.requests[0],
      id: index + 1,
      timestamp: NOW - (index + 1) * 60_000,
      error_message: `upstream 500 after ${index + 1} attempts`,
    })),
    has_more: hasMore,
    updated_at: NOW,
  };
}

function statText(pageEl: HTMLElement, label: string) {
  const stat = [...pageEl.querySelectorAll(".x-stat")].find(
    (element) => element.querySelector(".x-stat-label")?.textContent === label,
  );
  return {
    value: stat?.querySelector(".x-stat-value")?.textContent?.trim() ?? null,
    hint: stat?.querySelector(".x-stat-foot")?.textContent?.trim() ?? null,
  };
}

function columnTexts(pageEl: HTMLElement, sortKey: string, table: string) {
  const header = pageEl.querySelector(`th[data-toolsort="${sortKey}"][data-tooltable="${table}"]`);
  const scope = header?.closest("table");
  if (!header || !scope) return [];
  const index = [...scope.querySelectorAll("thead th")].indexOf(header);
  return [...scope.querySelectorAll("tbody tr")].map(
    (row) => row.querySelectorAll("td")[index]?.textContent?.trim() ?? "",
  );
}

async function openRoute(route: string) {
  const hash = `#/${route}?range=24h`;
  if (happyWindow.location.hash === hash) {
    const { onRoute } = await import("../../src/stats.js");
    onRoute();
  } else {
    const hashChanged = new Promise<void>((resolve) => {
      happyWindow.addEventListener("hashchange", () => resolve(), { once: true });
    });
    happyWindow.location.hash = hash;
    await hashChanged;
  }
  await new Promise((r) => setTimeout(r, 15));
  return happyWindow.document.getElementById("page") as unknown as HTMLElement;
}

describe("pp-stats DOM smoke & invariants", () => {
  beforeAll(async () => {
    const html = fs.readFileSync(path.resolve(import.meta.dir, "../../src/index.html"), "utf8");
    happyWindow = new Window({ url: "http://127.0.0.1:3848/#/overview?range=24h" });
    happyWindow.document.write(html);

    const g = globalThis as Record<string, unknown>;
    g.window = happyWindow;
    g.document = happyWindow.document;
    g.localStorage = happyWindow.localStorage;
    g.HTMLElement = happyWindow.HTMLElement;
    g.HTMLInputElement = happyWindow.HTMLInputElement;
    g.HTMLSelectElement = happyWindow.HTMLSelectElement;
    g.HTMLTableCellElement = happyWindow.HTMLTableCellElement;
    g.HTMLTableRowElement = happyWindow.HTMLTableRowElement;
    g.HTMLDetailsElement = happyWindow.HTMLDetailsElement;
    g.HTMLButtonElement = happyWindow.HTMLButtonElement;
    g.Element = happyWindow.Element;
    g.SVGElement = happyWindow.SVGElement;
    g.CSS = { escape: (s: string) => s.replace(/[^a-zA-Z0-9_-]/g, "\\$&") };
    g.ResizeObserver = class {
      observe() {}
      disconnect() {}
    };
    g.MutationObserver = happyWindow.MutationObserver;
    g.matchMedia = () => ({ matches: false, addEventListener() {} });

    g.fetch = async (input: string | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/stats/style") {
        if (init?.method === "POST" && failStylePost) {
          return new Response(JSON.stringify({ error: "unavailable" }), { status: 503 });
        }
        return new Response(JSON.stringify({ style: "default" }), { status: 200 });
      }
      const route = url.split("?")[0]?.replace("/api/stats/", "") ?? "overview";
      const payload =
        route === "overview" || route === "models" || route === "providers" || route === "costs"
          ? activeFixture.analytics
          : activeFixture[route as keyof typeof activeFixture];
      return new Response(JSON.stringify(payload ?? {}), { status: 200 });
    };

    await import("../../src/stats.js");
    const stylePicker = happyWindow.document.querySelector("#style:disabled");
    if (stylePicker) {
      // The initial style request may redraw the current page when it completes.
      await new Promise<void>((resolve) => {
        const observer = new happyWindow.MutationObserver(() => {
          observer.disconnect();
          resolve();
        });
        observer.observe(stylePicker, { attributeFilter: ["disabled"] });
      });
    }
  });

  afterAll(() => {
    happyWindow?.close();
  });

  test("all routes render cleanly without script injection on XSS fixtures", async () => {
    activeFixture = makeFixtures(false);
    const routes = [
      "models",
      "providers",
      "costs",
      "requests",
      "errors",
      "traces",
      "tools",
      "hooks",
      "projects",
      "overview",
    ];
    for (const route of routes) {
      const pageEl = await openRoute(route);
      expect(pageEl).not.toBeNull();
      expect(pageEl?.textContent?.length).toBeGreaterThan(0);
      expect(pageEl?.dataset.enter).toBe("true");
      expect(pageEl?.querySelectorAll("script").length).toBe(0);
      expect(pageEl?.querySelectorAll("img[onerror]").length).toBe(0);
    }
  });

  test("models display the reported cache hit rate and sort unknown rates last", async () => {
    const fixture = makeFixtures(false);
    const [model] = fixture.analytics.models;
    if (!model) throw new Error("Expected a model fixture");
    activeFixture = {
      ...fixture,
      analytics: {
        ...fixture.analytics,
        models: [
          model,
          { ...model, key: "unknown", cache_hit_rate: null },
          { ...model, key: "zero", cache_hit_rate: 0 },
        ],
      },
    };

    const page = await openRoute("models");
    const cacheHeader = () => page.querySelector<HTMLTableCellElement>('[data-model-sort="cache"]');
    const cacheCells = () =>
      Array.from(page.querySelectorAll<HTMLTableRowElement>("[data-model-row]")).map(
        (row) => row.cells[cacheHeader()?.cellIndex ?? -1]?.textContent,
      );
    cacheHeader()?.click();
    expect(cacheCells()).toEqual(["40.0%", "0.00%", "—"]);
    cacheHeader()?.click();
    expect(cacheCells()).toEqual(["0.00%", "40.0%", "—"]);
  });

  test("projects row expansion renders recent requests without ReferenceError and clears data-enter", async () => {
    activeFixture = makeFixtures(false);
    const pageEl = await openRoute("projects");
    const row = pageEl?.querySelector("[data-expand]") as HTMLElement | null;
    expect(row).not.toBeNull();
    row?.click();
    expect(pageEl?.dataset.enter).toBe("false");
    expect(pageEl?.textContent).toContain("Latest requests");
  });

  test("empty database renders all pages without errors", async () => {
    activeFixture = makeFixtures(true);
    for (const route of [
      "overview",
      "models",
      "providers",
      "costs",
      "requests",
      "errors",
      "traces",
      "tools",
      "hooks",
      "projects",
    ]) {
      await openRoute(route);
      const errorEl = happyWindow.document.getElementById("error") as unknown as HTMLElement | null;
      expect(errorEl?.hidden).toBe(true);
    }
  });

  test("failed style save keeps the applied style and allows retry", async () => {
    const picker = happyWindow.document.querySelector("#style");
    if (!(picker instanceof happyWindow.HTMLSelectElement)) throw new Error("Missing style picker");
    expect(picker.value).toBe("default");
    failStylePost = true;
    picker.value = "cyberpunk";
    picker.dispatchEvent(new happyWindow.Event("change"));
    expect(picker.disabled).toBe(true);
    expect(picker.value).toBe("default");
    await new Promise((r) => setTimeout(r, 15));
    expect(happyWindow.document.documentElement.dataset.style).toBe("default");
    expect(picker.value).toBe("default");
    expect(picker.disabled).toBe(false);
    failStylePost = false;
  });

  test("tools page shows unknown attributed usage as — and keeps known coverage", async () => {
    activeFixture = {
      ...makeFixtures(false),
      tools: toolsFixture([toolRow("read", 3, 3000, 3), toolRow("bash", 1, null, 0)]),
    };
    const pageEl = await openRoute("tools");
    const tokens = statText(pageEl, "Attributed tokens");
    expect(tokens.value).toBe("3K");
    expect(tokens.hint).toContain("75% of calls known");

    const toolTokens = columnTexts(pageEl, "tokens", "tool");
    expect(toolTokens[0]).toContain("3K");
    expect(toolTokens[1]).toBe("—");
    const modelTokens = columnTexts(pageEl, "tokens", "model");
    expect(modelTokens[0]).toContain("3K");
    expect(modelTokens[1]).toBe("—");

    activeFixture = {
      ...makeFixtures(false),
      tools: toolsFixture([toolRow("read", 3, null, 0), toolRow("bash", 1, null, 0)]),
    };
    const unknownPage = await openRoute("tools");
    const unknownTokens = statText(unknownPage, "Attributed tokens");
    expect(unknownTokens.value).toBe("—");
    expect(unknownTokens.hint).toBe("No token usage recorded");
  });

  test("tools page sorts unknown usage below known zero tokens", async () => {
    activeFixture = {
      ...makeFixtures(false),
      tools: toolsFixture([toolRow("read", 2, 0, 2), toolRow("bash", 1, null, 0)]),
    };
    const pageEl = await openRoute("tools");
    const order = () =>
      [...pageEl.querySelectorAll("tr[data-toolselect]")].map((row) =>
        row.getAttribute("data-toolselect"),
      );
    const tokensHeader = pageEl.querySelector('[data-toolsort="tokens"]');
    expect(tokensHeader).not.toBeNull();
    expect(statText(pageEl, "Attributed tokens").value).toBe("0");
    (tokensHeader as HTMLElement).click();
    await new Promise((r) => setTimeout(r, 15));
    expect(order()).toEqual(["read", "bash"]);
    (pageEl.querySelector('[data-toolsort="tokens"]') as HTMLElement).click();
    await new Promise((r) => setTimeout(r, 15));
    expect(order()).toEqual(["bash", "read"]);
  });

  test("errors page reports completeness from has_more, not from the loaded count", async () => {
    for (const count of [50, 200, 1000]) {
      activeFixture = { ...makeFixtures(false), errors: errorsFixture(count, false) };
      const pageEl = await openRoute("errors");
      expect(pageEl.textContent).not.toContain("older ones are not loaded");
      expect(pageEl.querySelector("[data-errors-load]")).toBeNull();
      expect(statText(pageEl, "Failures").hint).toBe("in the last 24 hours");
    }

    for (const count of [50, 200]) {
      activeFixture = { ...makeFixtures(false), errors: errorsFixture(count, true) };
      const pageEl = await openRoute("errors");
      expect(pageEl.textContent).toContain("older ones are not loaded");
      const load = pageEl.querySelector("[data-errors-load]");
      expect(load?.textContent?.trim()).toBe("Load latest 200");
      expect(statText(pageEl, "Failures").hint).toBe(`latest ${count} loaded`);
    }
  });

  test("providers page expands per-model stats, sorts unknown values last, and toggles expand all", async () => {
    const fixture = makeFixtures(false);
    const [baseModel] = fixture.analytics.models;
    const [baseProvider] = fixture.analytics.providers;
    if (!baseModel || !baseProvider) throw new Error("Expected base analytics fixtures");

    const sonnet = {
      ...baseModel,
      key: "anthropic/claude-sonnet-4-5",
      model: "claude-sonnet-4-5",
      provider: "anthropic",
      requests: 3,
      ok: 3,
      failed: 0,
      tokens: 3000,
      cache_hit_rate: 0.6,
      cost: 0.03,
      tokens_per_second: 62.5,
      avg_ttft_ms: 150,
    };
    const sonnetAlias = {
      ...baseModel,
      key: "anthropic/sonnet-fast",
      model: "claude-sonnet-4-5",
      provider: "anthropic",
      requests: 1,
      ok: 1,
      failed: 0,
      tokens: 1000,
      cache_hit_rate: 0,
      cost: 0.01,
      tokens_per_second: 80.0,
      avg_ttft_ms: 90,
    };
    const unknownAnthropic = {
      ...baseModel,
      key: `anthropic/unknown-${XSS}`,
      model: `unknown-${XSS}`,
      provider: "anthropic",
      requests: 2,
      ok: 0,
      failed: 2,
      tokens: null,
      input_tokens: null,
      output_tokens: null,
      cached_tokens: null,
      uncached_tokens: null,
      cache_hit_rate: null,
      cost: null,
      priced: 0,
      unpriced: 2,
      tokens_per_second: null,
      avg_ttft_ms: null,
    };
    const gpt = {
      ...baseModel,
      key: "openai/gpt-5",
      model: "gpt-5",
      provider: "openai",
      requests: 2,
      ok: 2,
      failed: 0,
      tokens: 2000,
      cache_hit_rate: 0.25,
      cost: 0.02,
      tokens_per_second: 95.0,
      avg_ttft_ms: 110,
    };

    activeFixture = {
      ...fixture,
      analytics: {
        ...fixture.analytics,
        models: [sonnet, sonnetAlias, unknownAnthropic, gpt],
        providers: [
          {
            ...baseProvider,
            key: "anthropic",
            provider: "anthropic",
            requests: 6,
            ok: 4,
            failed: 2,
            tokens: 4000,
            cost: 0.04,
            priced: 4,
            unpriced: 2,
            models: 3,
          },
          {
            ...baseProvider,
            key: "openai",
            provider: "openai",
            requests: 2,
            ok: 2,
            failed: 0,
            tokens: 2000,
            cost: 0.02,
            priced: 2,
            unpriced: 0,
            models: 1,
          },
        ],
      },
    };

    const pageEl = await openRoute("providers");
    expect(pageEl.querySelector("[data-provider-models]")).toBeNull();

    const anthropicRow = pageEl.querySelector<HTMLElement>('[data-provider-row="anthropic"]');
    expect(anthropicRow).not.toBeNull();
    anthropicRow?.click();
    expect(pageEl.dataset.enter).toBe("false");
    expect(pageEl.querySelectorAll("script").length).toBe(0);
    expect(pageEl.querySelectorAll("img[onerror]").length).toBe(0);

    const anthropicTable = () =>
      pageEl.querySelector<HTMLTableElement>('[data-provider-models="anthropic"]');
    const anthropicPie = () =>
      pageEl.querySelector<HTMLElement>('[data-provider-model-pie="anthropic"]');
    expect(anthropicTable()).not.toBeNull();
    expect(anthropicPie()?.querySelector(".x-pie svg")).not.toBeNull();
    expect(pageEl.querySelector('[data-provider-models="openai"]')).toBeNull();

    const pieText = anthropicPie()?.textContent ?? "";
    expect(pieText).toContain("claude-sonnet-4-5 (anthropic/claude-sonnet-4-5)");
    expect(pieText).toContain("claude-sonnet-4-5 (anthropic/sonnet-fast)");
    expect(pieText).toContain("75.0%");
    expect(pieText).toContain("25.0%");
    expect(pieText).toContain("Shares use reported token counts only.");
    expect(pieText).not.toContain("gpt-5");

    anthropicPie()?.querySelector<HTMLElement>('[data-provider-model-metric="requests"]')?.click();
    const requestPieText = anthropicPie()?.textContent ?? "";
    expect(requestPieText).toContain("50.0%");
    expect(requestPieText).toContain("33.3%");
    expect(requestPieText).toContain("16.7%");
    expect(requestPieText).not.toContain("Shares use reported token counts only.");
    expect(
      pageEl.querySelector('[data-provider-metric="tokens"]')?.getAttribute("data-active"),
    ).toBe("true");

    anthropicPie()?.querySelector<HTMLElement>('[data-provider-model-metric="cost"]')?.click();
    const costPieText = anthropicPie()?.textContent ?? "";
    expect(costPieText).toContain("$0.03");
    expect(costPieText).toContain("$0.01");
    expect(costPieText).toContain("Shares exclude unpriced requests.");

    pageEl.querySelector<HTMLElement>('[data-provider-metric="requests"]')?.click();
    expect(
      pageEl.querySelector('[data-provider-metric="requests"]')?.getAttribute("data-active"),
    ).toBe("true");
    expect(
      anthropicPie()
        ?.querySelector('[data-provider-model-metric="cost"]')
        ?.getAttribute("data-active"),
    ).toBe("true");
    expect(anthropicPie()?.textContent).toContain("$0.03");

    const text = anthropicTable()?.textContent ?? "";
    expect(text).toContain("claude-sonnet-4-5");
    expect(text).toContain("anthropic/sonnet-fast");
    expect(text).toContain("75.0%");
    expect(text).toContain("25.0%");
    expect(text).not.toContain("gpt-5");

    const cacheHeader = () =>
      anthropicTable()?.querySelector<HTMLTableCellElement>('[data-provider-model-sort="cache"]');
    const cacheCells = () => {
      const table = anthropicTable();
      const index = cacheHeader()?.cellIndex ?? -1;
      return Array.from(table?.querySelectorAll<HTMLTableRowElement>("tbody tr") ?? []).map(
        (row) => row.cells[index]?.textContent?.trim() ?? "",
      );
    };
    cacheHeader()?.click();
    expect(cacheCells()).toEqual(["60.0%", "0.00%", "—"]);
    cacheHeader()?.click();
    expect(cacheCells()).toEqual(["0.00%", "60.0%", "—"]);

    const expandAll = pageEl.querySelector<HTMLElement>('[data-provider-expand-all="expand"]');
    expect(expandAll).not.toBeNull();
    expandAll?.click();
    expect(pageEl.querySelector('[data-provider-models="anthropic"]')).not.toBeNull();
    expect(pageEl.querySelector('[data-provider-models="openai"]')?.textContent).toContain("gpt-5");

    const collapseAll = pageEl.querySelector<HTMLElement>('[data-provider-expand-all="collapse"]');
    expect(collapseAll).not.toBeNull();
    collapseAll?.click();
    expect(pageEl.querySelector("[data-provider-models]")).toBeNull();
  });

  test("overview renders real Main agent vs Subagents breakdown and avoids zero-filling unknown tokens", async () => {
    const base = makeFixtures(false);
    const main = {
      ...base.analytics.summary,
      requests: 3,
      ok: 3,
      failed: 0,
      input_tokens: 2400,
      output_tokens: 600,
      tokens: 3000,
    };
    const sub = {
      ...base.analytics.summary,
      requests: 1,
      ok: 1,
      failed: 0,
      input_tokens: 800,
      output_tokens: 200,
      tokens: 1000,
    };
    activeFixture = {
      ...base,
      analytics: {
        ...base.analytics,
        summary: { ...main, requests: 4, input_tokens: 3200, output_tokens: 800, tokens: 4000 },
        by_agent: { main, subagent: sub },
      },
    };

    const readAgentRows = (root: HTMLElement) =>
      Array.from(root.querySelectorAll(".agent-row")).map((row) =>
        Array.from(row.childNodes)
          .map((node) => (node.textContent ?? "").replace(/\s+/g, " ").trim())
          .filter(Boolean),
      );

    const pageEl = await openRoute("overview");
    expect(readAgentRows(pageEl)).toEqual([
      ["Main agent", "3 req", "3K", "75%"],
      ["Subagents", "1 req", "1K", "25%"],
    ]);

    // When one side has unknown tokens, shares fall back to request counts rather than zero-filling.
    activeFixture = {
      ...base,
      analytics: {
        ...base.analytics,
        by_agent: {
          main,
          subagent: { ...sub, input_tokens: null, output_tokens: null, tokens: null },
        },
      },
    };
    const unknownPageEl = await openRoute("overview");
    expect(readAgentRows(unknownPageEl)).toEqual([
      ["Main agent", "3 req", "3K", "75%"],
      ["Subagents", "1 req", "—", "25%"],
    ]);
  });
});
