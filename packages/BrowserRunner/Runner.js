"use strict";

const vm = require("node:vm");
const { assertUrlAllowed } = require("./SsrfGuard");

const MAX_TIMEOUT_MS = 120_000;
const MAX_SCREENSHOT_BYTES = 10 * 1024 * 1024;

function defaultPlaywrightLoader() {
  return require("playwright-core");
}

class BrowserRunner {
  constructor(options = {}) {
    this.maxRuns = Math.max(1, Number(options.maxRuns || 50));
    this.maxRssBytes = Math.max(
      64 * 1024 * 1024,
      Number(options.maxRssBytes || 1024 * 1024 * 1024),
    );
    this.loadPlaywright = options.loadPlaywright || defaultPlaywrightLoader;
    this.memoryUsageFn = options.memoryUsage || (() => process.memoryUsage());
    this.lookupFn = options.lookup;
    this.onRecycle = options.onRecycle || (() => {});
    this.runsCompleted = 0;
    this.recycling = false;
    this.browsers = new Map();
  }

  getHealth() {
    const rssBytes = this.memoryUsageFn().rss;
    return {
      status: this.recycling ? "recycling" : "ok",
      runsCompleted: this.runsCompleted,
      maxRuns: this.maxRuns,
      rssBytes,
      maxRssBytes: this.maxRssBytes,
      recycling: this.recycling,
    };
  }

  async getBrowser(browserType) {
    const key = browserType === "Firefox" ? "firefox" : "chromium";
    const existing = this.browsers.get(key);
    if (existing && (!existing.isConnected || existing.isConnected())) {
      return existing;
    }
    const pw = this.loadPlaywright();
    const launcher = pw[key] || pw.chromium;
    const browser = await launcher.launch({ headless: true });
    this.browsers.set(key, browser);
    return browser;
  }

  async closeAll() {
    const closing = [];
    for (const browser of this.browsers.values()) {
      if (browser && typeof browser.close === "function") {
        closing.push(browser.close().catch(() => {}));
      }
    }
    this.browsers.clear();
    await Promise.all(closing);
  }

  async runJob(job) {
    const startedAt = Date.now();
    const logMessages = [];
    const capturedMetrics = [];
    const screenshots = {};
    let screenshotBytes = 0;

    if (this.recycling) {
      return {
        result: null,
        scriptError: "Browser runner is recycling; retry shortly",
        logMessages,
        capturedMetrics,
        executionTimeInMS: 0,
      };
    }

    const rssNow = this.memoryUsageFn().rss;
    if (rssNow > this.maxRssBytes) {
      await this.triggerRecycle();
      return {
        result: null,
        scriptError: `Browser runner exceeded RSS memory limit (${rssNow} > ${this.maxRssBytes})`,
        logMessages,
        capturedMetrics,
        executionTimeInMS: 0,
      };
    }

    const timeoutMs = Math.max(
      100,
      Math.min(MAX_TIMEOUT_MS, Number(job.timeoutMs || 30_000)),
    );
    const allowPrivate = Boolean(job.allowPrivateNetworks);
    let context = null;
    let timer = null;

    try {
      const browser = await this.getBrowser(job.browserType);
      context = await browser.newContext({
        viewport: {
          width: Number(job.viewportWidth || 1440),
          height: Number(job.viewportHeight || 900),
        },
      });
      if (typeof context.route === "function") {
        await context.route("**/*", async (route) => {
          try {
            await assertUrlAllowed(route.request().url(), {
              allowPrivateNetworks: allowPrivate,
              lookup: this.lookupFn,
            });
            await route.continue();
          } catch {
            await route.abort("blockedbyclient");
          }
        });
      }
      const page = await context.newPage();
      const guardedGoto = page.goto.bind(page);
      page.goto = async (url, opts) => {
        await assertUrlAllowed(url, {
          allowPrivateNetworks: allowPrivate,
          lookup: this.lookupFn,
        });
        return guardedGoto(url, opts);
      };

      const sandbox = vm.createContext({
        page,
        console: {
          log: (...a) => logMessages.push(a.map(String).join(" ")),
          warn: (...a) => logMessages.push(a.map(String).join(" ")),
          error: (...a) => logMessages.push(a.map(String).join(" ")),
        },
        oneuptime: {
          captureMetric: (name, value, attributes) => {
            capturedMetrics.push({
              name: String(name),
              value: Number(value),
              attributes,
            });
          },
          captureScreenshot: async (name) => {
            const buf = await page.screenshot({ type: "png" });
            const b64 = Buffer.from(buf).toString("base64");
            if (screenshotBytes + b64.length <= MAX_SCREENSHOT_BYTES) {
              screenshots[String(name || "screenshot")] = b64;
              screenshotBytes += b64.length;
            }
          },
        },
      });

      const runnerFn = vm.runInContext(
        `(async () => {\n${String(job.script || "")}\n})`,
        sandbox,
        {
          timeout: timeoutMs,
        },
      );
      const timeoutPromise = new Promise((_, reject) => {
        timer = setTimeout(
          () =>
            reject(
              new Error(`Synthetic script timed out after ${timeoutMs}ms`),
            ),
          timeoutMs,
        );
      });

      const result = await Promise.race([runnerFn(), timeoutPromise]);
      const safeResult =
        result === undefined ? null : JSON.parse(JSON.stringify(result));
      return {
        result: safeResult,
        scriptError: null,
        logMessages,
        capturedMetrics,
        screenshots:
          Object.keys(screenshots).length > 0 ? screenshots : undefined,
        executionTimeInMS: Date.now() - startedAt,
      };
    } catch (err) {
      return {
        result: null,
        scriptError: err instanceof Error ? err.message : String(err),
        logMessages,
        capturedMetrics,
        screenshots:
          Object.keys(screenshots).length > 0 ? screenshots : undefined,
        executionTimeInMS: Date.now() - startedAt,
      };
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
      if (context && typeof context.close === "function") {
        await context.close().catch(() => {});
      }
      this.runsCompleted += 1;
      if (
        this.runsCompleted >= this.maxRuns ||
        this.memoryUsageFn().rss > this.maxRssBytes
      ) {
        await this.triggerRecycle();
      }
    }
  }

  async triggerRecycle() {
    if (this.recycling) {
      return;
    }
    this.recycling = true;
    await this.closeAll();
    this.onRecycle();
  }
}

module.exports = { BrowserRunner, MAX_TIMEOUT_MS };
