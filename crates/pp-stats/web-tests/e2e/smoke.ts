import { Database } from "bun:sqlite";
import { type ChildProcess, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { chromium } from "playwright-core";

const REPO_ROOT = path.resolve(import.meta.dir, "../../../..");
const DEFAULT_BIN = path.join(REPO_ROOT, "target/debug/pp");

function resolvePpBinary(): string {
  const bin = process.env.PP_BIN || DEFAULT_BIN;
  if (!fs.existsSync(bin)) {
    throw new Error(`pp binary not found at ${bin}; run 'cargo build --locked' first`);
  }
  return bin;
}

function findCachedChromium(): string | undefined {
  if (process.env.PW_CHROMIUM_EXECUTABLE) return process.env.PW_CHROMIUM_EXECUTABLE;
  const cacheDirs = [
    path.join(os.homedir(), "Library/Caches/ms-playwright"),
    path.join(os.homedir(), ".cache/ms-playwright"),
  ];
  for (const dir of cacheDirs) {
    if (!fs.existsSync(dir)) continue;
    const entries = fs
      .readdirSync(dir)
      .filter((name) => name.startsWith("chromium_headless_shell-") || name.startsWith("chromium-"))
      .sort()
      .reverse();
    for (const entry of entries) {
      const candidates = [
        path.join(dir, entry, "chrome-headless-shell-mac-arm64/chrome-headless-shell"),
        path.join(dir, entry, "chrome-headless-shell-mac-x64/chrome-headless-shell"),
        path.join(dir, entry, "chrome-headless-shell-linux/chrome-headless-shell"),
        path.join(
          dir,
          entry,
          "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        ),
        path.join(dir, entry, "chrome-linux/chrome"),
      ];
      const found = candidates.find((p) => fs.existsSync(p));
      if (found) return found;
    }
  }
  return undefined;
}

interface StartedServer {
  child: ChildProcess;
  baseUrl: string;
}

async function startStatsServer(bin: string, homeDir: string): Promise<StartedServer> {
  const child = spawn(bin, ["stats", "--port", "0", "--no-open"], {
    cwd: homeDir,
    env: {
      ...process.env,
      HOME: homeDir,
      TMPDIR: "/tmp",
    },
    stdio: ["ignore", "pipe", "pipe"],
  });

  let stdout = "";
  let stderr = "";
  const baseUrl = await new Promise<string>((resolve, reject) => {
    const timer = setTimeout(() => {
      reject(
        new Error(`Timed out waiting for pp stats banner.\nstdout: ${stdout}\nstderr: ${stderr}`),
      );
    }, 10_000);
    child.stdout?.on("data", (chunk: Buffer) => {
      stdout += chunk.toString("utf8");
      const match = stdout.match(/pp stats: (http:\/\/127\.0\.0\.1:\d+)/);
      if (match?.[1]) {
        clearTimeout(timer);
        resolve(match[1]);
      }
    });
    child.stderr?.on("data", (chunk: Buffer) => {
      stderr += chunk.toString("utf8");
    });
    child.on("exit", (code) => {
      clearTimeout(timer);
      reject(
        new Error(`pp stats exited prematurely (${code}).\nstdout: ${stdout}\nstderr: ${stderr}`),
      );
    });
  });

  return { child, baseUrl };
}

function seedStatsDatabase(homeDir: string): void {
  const dbPath = path.join(homeDir, ".pp/stats/stats.db");
  const db = new Database(dbPath);
  const now = Date.now();
  const rootSession = path.join(homeDir, ".pp/agent/sessions/root.zst");
  const subSession = path.join(homeDir, ".pp/agent/sessions/root.subagents/sessions/child.zst");

  const costJson = JSON.stringify({
    input: 0.003,
    cache_read: 0.0005,
    cache_write: 0.001,
    output: 0.015,
  });
  const rateJson = JSON.stringify({ input: 3, cached_input: 0.3, cache_write: 3.75, output: 15 });

  db.query(
    `INSERT INTO requests (
      id, request_key, timestamp, model, provider, model_reference, api,
      project, cwd, purpose, session_file, entry_id, duration_ms, ttft_ms,
      input_tokens, output_tokens, cached_tokens, status, stop_reason, error_message,
      cache_write_tokens, cost_json, rate_json
    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
  ).run(
    1,
    "rk-1",
    now - 120_000,
    "claude-sonnet-4-5",
    "anthropic",
    "anthropic/claude-sonnet-4-5",
    "messages",
    "demo-app",
    "/tmp/demo-app",
    "task",
    rootSession,
    null,
    850,
    140,
    1000,
    400,
    500,
    "ok",
    "end_turn",
    null,
    100,
    costJson,
    rateJson,
  );

  db.query(
    `INSERT INTO requests (
      id, request_key, timestamp, model, provider, model_reference, api,
      project, cwd, purpose, session_file, entry_id, duration_ms, ttft_ms,
      input_tokens, output_tokens, cached_tokens, status, stop_reason, error_message,
      cache_write_tokens, cost_json, rate_json
    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
  ).run(
    2,
    "rk-2",
    now - 60_000,
    "gpt-5",
    "openai",
    "openai/gpt-5",
    "responses",
    "demo-app",
    "/tmp/demo-app",
    "subagent",
    subSession,
    null,
    420,
    90,
    600,
    120,
    0,
    "failed",
    "error",
    "HTTP 429 rate limit on req_12345678",
    0,
    costJson,
    rateJson,
  );

  db.query(
    "INSERT INTO request_contexts (request_id, request_json, skills_json) VALUES (?, ?, ?)",
  ).run(
    1,
    JSON.stringify({
      instructions: "System prompt smoke",
      messages: [{ role: "user", content: "Inspect codebase" }],
      tools: [{ type: "function", function: { name: "read", description: "Read file" } }],
    }),
    JSON.stringify([{ name: "rust", description: "Rust guidelines", uri: "skill://rust" }]),
  );

  db.query("INSERT INTO request_tools (request_id, tool, args_chars) VALUES (?, ?, ?)").run(
    1,
    "read",
    48,
  );

  db.query(
    `INSERT INTO tool_calls (
      request_key, session_file, call_id, tool, timestamp, status, error_message, duration_ms, result_chars
    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
  ).run("rk-1", rootSession, "call-1", "read", now - 119_000, "ok", null, 35, 1280);

  db.query(
    `INSERT INTO hook_runs (
      timestamp, session_file, project, cwd, event, tool, status, modified, duration_ms
    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
  ).run(now - 119_500, rootSession, "demo-app", "/tmp/demo-app", "PreToolUse", "read", "ok", 1, 12);

  // Exactly 50 failures (including rk-2 above) and every added row has unknown usage:
  // the browser verifies both the unknown value on Tools and the complete single-page boundary on
  // Errors.
  const insertUnknownFailure = db.query(
    `INSERT INTO requests (
      id, request_key, timestamp, model, provider, model_reference, api,
      project, cwd, purpose, session_file, entry_id, duration_ms, ttft_ms,
      input_tokens, output_tokens, cached_tokens, status, stop_reason, error_message,
      cache_write_tokens, cost_json, rate_json
    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
  );
  for (let id = 3; id <= 51; id += 1) {
    insertUnknownFailure.run(
      id,
      `rk-${id}`,
      now - id,
      "unknown-model",
      "unknown-provider",
      "unknown-provider/unknown-model",
      "responses",
      "demo-app",
      "/tmp/demo-app",
      "task",
      rootSession,
      null,
      20,
      null,
      null,
      null,
      null,
      "failed",
      "error",
      `unknown usage failure ${id}`,
      null,
      null,
      null,
    );
  }
  db.query("INSERT INTO request_tools (request_id, tool, args_chars) VALUES (?, ?, ?)").run(
    3,
    "unknown-tool",
    1,
  );

  db.close();
}

async function run(): Promise<void> {
  const bin = resolvePpBinary();
  const tempHome = fs.mkdtempSync("/tmp/pp-stats-e2e-");
  const executablePath = findCachedChromium();
  const browser = await chromium.launch({
    headless: true,
    ...(executablePath ? { executablePath } : {}),
  });

  const routes = [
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
  ];

  let server: StartedServer | null = null;
  const attachErrorListeners = (page: import("playwright-core").Page, errors: string[]): void => {
    page.on("pageerror", (err) => errors.push(`pageerror: ${err.message}`));
    page.on("console", (msg) => {
      if (msg.type() === "error") errors.push(`console.error: ${msg.text()}`);
    });
    page.on("response", (res) => {
      if (res.status() >= 400) errors.push(`HTTP ${res.status()} on ${res.url()}`);
    });
  };

  try {
    const errors: string[] = [];

    // 1. Empty HOME smoke: the server must start and render every route without config or history.
    server = await startStatsServer(bin, tempHome);
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    const page = await context.newPage();
    attachErrorListeners(page, errors);

    for (const route of routes) {
      await page.goto(`${server.baseUrl}/#/${route}?range=24h`, { waitUntil: "networkidle" });
      await page.waitForFunction(
        () => (document.getElementById("page")?.textContent?.trim().length ?? 0) > 0,
      );
    }

    await page.click('[data-page="overview"]');
    const emptyPicker = page.getByRole("combobox", { name: "Style" });
    await emptyPicker.selectOption("cyberpunk");
    await page.waitForSelector(".cy-plot.empty");
    await emptyPicker.selectOption("modern");
    await page.waitForSelector('html[data-style="modern"]');
    await emptyPicker.selectOption("folio");
    await page.waitForSelector(".folio-activity .empty");
    await emptyPicker.selectOption("default");
    await page.waitForSelector('html[data-style="default"]');
    await context.close();
    server.child.kill("SIGTERM");
    server = null;

    // 2. Seed real table data and exercise every page interaction plus style persistence.
    seedStatsDatabase(tempHome);
    server = await startStatsServer(bin, tempHome);
    const seededContext = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    const seededPage = await seededContext.newPage();
    attachErrorListeners(seededPage, errors);

    // Expected row selector, full-range share and selected row's token or cost share.
    const pieCases: Record<string, [string, string, string]> = {
      models: ["[data-model-row]", "96.1%", "35.7%"],
      providers: ["[data-provider-row]", "66.0%", "35.7%"],
      costs: ["[data-expand]", "50.0%", "76.9%"],
    };
    for (const route of routes) {
      await seededPage.goto(`${server.baseUrl}/#/${route}?range=24h`, { waitUntil: "networkidle" });
      await seededPage.waitForFunction(
        () =>
          !document.querySelector("#page .loading") &&
          (document.getElementById("page")?.textContent?.trim().length ?? 0) > 0,
      );
      const pieCase = pieCases[route];
      if (!pieCase) continue;
      const [row, share, detail] = pieCase;
      await seededPage.waitForSelector(`${row}:has-text("anthropic")`);
      await seededPage.waitForSelector(".x-share-grid .x-pie svg");
      const overview = seededPage.locator(".x-share-grid .x-pie");
      if (!(await overview.innerText()).includes(share)) {
        throw new Error(`Incorrect ${route} pie share`);
      }
      if (route === "providers") {
        await overview.locator("svg path").first().hover();
        await seededPage.waitForSelector('#stats-tooltip:has-text("1.4K")');
      }
      await seededPage.click(`${row}:has-text("anthropic")`);
      const mixSelector = route === "providers" ? "td .x-providers-tokens .x-pie" : "td .x-pie";
      await seededPage.waitForSelector(`${mixSelector} svg`);
      const mix = seededPage.locator(mixSelector);
      if (
        (await mix.locator("svg path").count()) !== 4 ||
        !(await mix.innerText()).includes(detail)
      ) {
        throw new Error(`Incorrect ${route} row breakdown`);
      }
      if (route === "costs") {
        const cacheRead = mix.locator('tr:has-text("Cache read") td');
        const values = await cacheRead.allTextContents();
        if (values.slice(1).join("|") !== "500|$0.30|$0.0005|2.6%") {
          throw new Error("Cost legend mismatches recorded cache usage, rate or cost");
        }
        const estimate = seededPage.locator(".group-row.expanded td:nth-child(3)");
        await estimate.hover();
        await seededPage.waitForSelector('#stats-tooltip:has-text("50.0%")');
        await seededPage.click('[data-expand]:has-text("unknown-model")');
        await seededPage.waitForSelector(".expanded-detail .x-pie-empty");
        await seededPage.click('[data-cost-split="component"]');
        await seededPage.waitForSelector(".graph .component-list");
        await seededPage.click('[data-cost-split="model"]');
      } else {
        if (route === "providers") {
          const modelsTable = seededPage.locator('[data-provider-models="anthropic"]');
          await modelsTable.waitFor();
          const modelsText = await modelsTable.innerText();
          if (
            !modelsText.includes("claude-sonnet-4-5") ||
            !modelsText.includes("100.0%") ||
            !modelsText.includes("50.0%") ||
            modelsText.includes("gpt-5")
          ) {
            throw new Error(`Incorrect provider per-model breakdown: ${modelsText}`);
          }
          const modelPie = seededPage.locator('[data-provider-model-pie="anthropic"] .x-pie');
          await modelPie.locator("svg").waitFor();
          const modelPieText = await modelPie.innerText();
          if (
            !modelPieText.includes("claude-sonnet-4-5") ||
            !modelPieText.includes("1.4K") ||
            !modelPieText.includes("100.0%")
          ) {
            throw new Error(`Incorrect provider model share pie: ${modelPieText}`);
          }
        }
        await seededPage.click(
          route === "models" ? '[data-model-metric="tokens"]' : '[data-provider-metric="requests"]',
        );
        if (
          !(await overview.innerText()).includes(route === "models" ? "66.0%" : "96.1%") ||
          !(await mix.innerText()).includes(detail)
        ) {
          throw new Error(`Switching ${route} metric lost the share or expanded row`);
        }
        if (route === "providers") {
          const modelPieAfterTopSwitch = seededPage.locator(
            '[data-provider-model-pie="anthropic"] .x-pie',
          );
          if (!(await modelPieAfterTopSwitch.innerText()).includes("1.4K")) {
            throw new Error("Top provider burn metric unexpectedly changed model share pie");
          }
          await seededPage.click(
            '[data-provider-model-pie="anthropic"] [data-provider-model-metric="cost"]',
          );
          const costModelPie = seededPage.locator('[data-provider-model-pie="anthropic"] .x-pie');
          if (
            !(await costModelPie.innerText()).includes("$0.02") ||
            !(await overview.innerText()).includes("96.1%")
          ) {
            throw new Error("Provider model share metric did not stay independent of burn metric");
          }
          await seededPage.click('[data-provider-expand-all="expand"]');
          await seededPage.waitForSelector('[data-provider-models="openai"]:has-text("gpt-5")');
          await seededPage.waitForSelector(
            '[data-provider-model-pie="openai"] .x-pie:has-text("720")',
          );
          await seededPage.waitForSelector(
            '[data-provider-model-pie="unknown-provider"] .x-pie-empty',
          );
          await seededPage.waitForSelector(
            '[data-provider-models="unknown-provider"]:has-text("unknown-model")',
          );
          await seededPage.click('[data-provider-expand-all="collapse"]');
          if ((await seededPage.locator("[data-provider-models]").count()) !== 0) {
            throw new Error("Collapse all did not collapse provider model details");
          }
        }
      }
    }

    const checkNavigation = async () => {
      for (const route of routes) {
        await seededPage.click(`#navigation [data-page="${route}"]`);
        await seededPage.waitForSelector(`[data-page="${route}"][aria-current="page"]`);
        await seededPage.waitForSelector("#page h1");
      }
    };

    // Verify the style switch persistence and theme toggle.
    const picker = seededPage.getByRole("combobox", { name: "Style" });
    await picker.selectOption("modern");
    await seededPage.waitForFunction(() => document.documentElement.dataset.style === "modern");
    await seededPage.reload({ waitUntil: "networkidle" });
    await seededPage.waitForFunction(() => document.documentElement.dataset.style === "modern");
    await seededPage.click("#theme");

    // Modern animates the data on range changes, keeping axes and controls stationary.
    await seededPage.emulateMedia({ reducedMotion: "no-preference" });
    await seededPage.click('[data-page="overview"]');
    await seededPage.waitForSelector(".chart svg");
    const mixColors = await seededPage
      .locator(".legend .dot")
      .evaluateAll((dots) => dots.map((dot) => getComputedStyle(dot).backgroundColor));
    if (new Set(mixColors).size !== 4) throw new Error("Indistinguishable token mix colors");
    await seededPage.click('[data-range="7d"]');
    await seededPage.waitForSelector('.graph .panel-description:text-is("Per day")');
    const barsAnimate = () =>
      seededPage
        .locator(".chart .chart-bars")
        .evaluate((bars) => getComputedStyle(bars).animationName !== "none");
    const panelAnimates = await seededPage
      .locator(".graphs")
      .evaluate((graphs) => getComputedStyle(graphs).animationName !== "none");
    if (panelAnimates || !(await barsAnimate())) throw new Error("Unexpected range animation");
    await seededPage.click('[data-activity="tokens"]');
    if (await barsAnimate()) throw new Error("Metric switch replayed the chart entrance");
    await seededPage.emulateMedia({ reducedMotion: "reduce" });
    await seededPage.click('[data-range="24h"]');
    await seededPage.waitForSelector('.graph .panel-description:text-is("Per hour")');
    if (await barsAnimate()) throw new Error("Chart ignored reduced motion");
    await seededPage.emulateMedia({ reducedMotion: null });

    // Real DOM: unknown usage is not folded into 0; exactly 50 rows with has_more=false shows no load
    // more control.
    await seededPage.goto(`${server.baseUrl}/#/tools?range=24h`, { waitUntil: "networkidle" });
    const unknownTool = seededPage.locator('[data-toolselect="unknown-tool"]');
    await unknownTool.waitFor();
    if (!(await unknownTool.textContent())?.includes("—")) {
      throw new Error("Tools page did not preserve unknown token usage as —");
    }
    if (!(await seededPage.locator("#page").textContent())?.includes("of calls known")) {
      throw new Error("Tools page did not report partial known-usage coverage");
    }

    await seededPage.goto(`${server.baseUrl}/#/errors?range=24h`, { waitUntil: "networkidle" });
    const errorsText = await seededPage.locator("#page").textContent();
    if (
      errorsText?.includes("older ones are not loaded") ||
      (await seededPage.locator("[data-errors-load]").count()) !== 0
    ) {
      throw new Error("Errors page marked an exact complete page as incomplete");
    }

    // Verify the Requests drawer + Context reader.
    await seededPage.goto(`${server.baseUrl}/#/requests?range=24h`, { waitUntil: "networkidle" });
    await seededPage.click('tr[data-id="1"]');
    await seededPage.waitForSelector('[data-context-id="1"]');
    await seededPage.click('[data-context-id="1"]');
    await seededPage.waitForSelector("#context-reader");
    await seededPage.keyboard.press("Escape");
    await seededPage.keyboard.press("Escape");

    // Verify the Errors signature folding and the Projects row expansion.
    await seededPage.goto(`${server.baseUrl}/#/errors?range=24h`, { waitUntil: "networkidle" });
    await seededPage.click("[data-error-signature]");
    await seededPage.waitForSelector(".errors-detail");

    await seededPage.goto(`${server.baseUrl}/#/projects?range=24h`, { waitUntil: "networkidle" });
    await seededPage.click("[data-expand]");
    await seededPage.waitForSelector(".expanded-detail:not([hidden])");

    // Verify the Traces timeline Canvas and the Span drawer.
    await seededPage.goto(`${server.baseUrl}/#/traces?range=24h`, { waitUntil: "networkidle" });
    await seededPage.click("[data-trace-open]");
    await seededPage.waitForSelector("[data-trace-canvas]");
    const canvasBox = await seededPage.locator("[data-trace-canvas]").boundingBox();
    if (!canvasBox || canvasBox.width < 100 || canvasBox.height < 40) {
      throw new Error(`Invalid trace canvas bounding box: ${JSON.stringify(canvasBox)}`);
    }
    await seededPage.click("[data-trace-row]");
    await seededPage.waitForSelector("[data-trace-sheet]");

    // Folio restores independently of the theme and keeps the full navigation and request drawer.
    await seededPage.goto(`${server.baseUrl}/#/overview?range=24h`, { waitUntil: "networkidle" });
    await picker.selectOption("folio");
    await seededPage.waitForSelector(".folio-summary");
    await seededPage.reload({ waitUntil: "networkidle" });
    await seededPage.waitForSelector('html[data-style="folio"] .folio-summary');
    const totals = await seededPage.locator(".folio-summary dd:first-of-type").allTextContents();
    if (totals.join("|") !== "$0.04|51|2.1K|31.3%|98.0%") {
      throw new Error(`Incorrect Folio totals: ${totals.join(", ")}`);
    }
    await seededPage.waitForSelector(".folio-mix .folio-note");
    await seededPage.click("#theme");
    await seededPage.waitForSelector('html[data-theme="dark"][data-style="folio"]');
    await seededPage.setViewportSize({ width: 1024, height: 800 });
    for (const metric of ["tokens", "cost"]) {
      await seededPage.click(`[data-activity="${metric}"]`);
      await seededPage.waitForSelector(
        `.folio-plot[aria-label="${metric} over time"] .folio-bin i`,
      );
      const clipped = await seededPage.locator(".folio-plot").evaluate((plot) => {
        const bounds = plot.getBoundingClientRect();
        return [...plot.querySelectorAll("span")].some((label) => {
          const rect = label.getBoundingClientRect();
          return rect.left < bounds.left || rect.right > bounds.right;
        });
      });
      if (clipped) throw new Error(`Clipped Folio axis labels for ${metric}`);
    }
    await seededPage.click(".folio-latest tr[data-id]");
    await seededPage.waitForSelector("#drawer .drawer-body");
    await seededPage.keyboard.press("Escape");
    await checkNavigation();
    await picker.selectOption("cyberpunk");
    await seededPage.waitForSelector('html[data-style="cyberpunk"]');
    await seededPage.goto(`${server.baseUrl}/#/overview?range=24h`, { waitUntil: "networkidle" });
    await seededPage.reload({ waitUntil: "networkidle" });
    await seededPage.waitForSelector(
      'html[data-theme="dark"][data-style="cyberpunk"] .cy-overview',
    );
    if ((await picker.locator("option:checked").textContent()) !== "Cyberpunk") {
      throw new Error("The style picker did not restore the active label");
    }
    const summary = await seededPage
      .locator(".cy-switch strong, .cy-rates strong")
      .allTextContents();
    if (summary.join("|") !== "51|2.1K|$0.04|31.3%|98.0%") {
      throw new Error(`Incorrect Cyberpunk totals: ${summary.join(", ")}`);
    }
    await seededPage.waitForSelector(".cy-mix p");
    for (const metric of ["tokens", "cost", "requests"]) {
      await seededPage.click(`[data-activity="${metric}"]`);
      await seededPage.waitForSelector(`[data-activity="${metric}"][aria-pressed="true"]`);
      await seededPage.waitForSelector(".cy-column i");
      const ticksFit = await seededPage.locator(".cy-plot").evaluate((plot) => {
        const bounds = plot.getBoundingClientRect();
        let right = bounds.left;
        const ticks = [...plot.querySelectorAll("time")];
        return (
          ticks.length > 1 &&
          ticks.every((tick) => {
            const rect = tick.getBoundingClientRect();
            const fits = rect.left >= right && rect.right <= bounds.right + 1;
            right = rect.right;
            return fits;
          })
        );
      });
      if (!ticksFit) throw new Error(`Clipped or overlapping time labels for ${metric}`);
    }
    await seededPage.waitForSelector(".cy-column b");
    await seededPage.click(".cy-latest tr[data-id]");
    await seededPage.waitForSelector("#drawer .drawer-body");
    await seededPage.keyboard.press("Escape");
    await seededPage.click("#theme");
    await seededPage.waitForSelector('html[data-theme="light"] .cy-overview');
    await checkNavigation();
    await picker.selectOption("default");
    await seededPage.waitForSelector('html[data-style="default"]');
    await seededContext.close();
    if (errors.length > 0) {
      throw new Error(`Browser smoke detected errors:\n${errors.join("\n")}`);
    }
    console.log(
      "pp-stats Playwright E2E smoke passed (empty + seeded, default + modern + folio + cyberpunk, all 10 routes).",
    );
  } finally {
    await browser.close();
    server?.child.kill("SIGTERM");
    fs.rmSync(tempHome, { recursive: true, force: true });
  }
}

run().catch((error) => {
  console.error(error);
  process.exit(1);
});
