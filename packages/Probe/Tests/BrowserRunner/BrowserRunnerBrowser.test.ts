import { BrowserRunRequest } from "../../BrowserRunner/BrowserRun";
import {
  BrowserRunnerSettings,
  readBrowserRunnerSettings,
} from "../../BrowserRunner/BrowserRunnerSettings";
import { startBrowserRunner } from "../../BrowserRunner/BrowserRunnerServer";
import FakeInternet from "../Utils/Monitors/SyntheticRuntime/Fixtures/FakeInternet";
import BrowserType from "Common/Types/Monitor/SyntheticMonitors/BrowserType";
import ScreenSizeType from "Common/Types/Monitor/SyntheticMonitors/ScreenSizeType";
import http, { IncomingMessage, Server, ServerResponse } from "http";
import { AddressInfo } from "net";

jest.setTimeout(600_000);

/*
 * The browser runner, end to end: a check sent over HTTP, as the Rust probe
 * sends it, runs in a worker process of its own, in Chromium, behind the
 * check's egress proxy, with nothing of the runner's in its script's reach.
 *
 * The egress proxy refuses loopback, so the test's pages are served as an
 * operator's network serves them: by an outbound proxy (FakeInternet, the
 * runner's HTTP_PROXY_URL) that answers for a public and a private address
 * from a server on loopback.
 */
const PUBLIC_ADDRESS: string = "93.184.215.14";
const PRIVATE_ADDRESS: string = "10.23.45.67";
const KEY: string = ["browser", "runner", "test", String(process.pid)].join(
  "-",
);

interface RunAnswer {
  status: number;
  body: Record<string, unknown>;
}

describe("the browser runner, with a browser", () => {
  let page: Server;
  let pagePort: number;
  let fakeInternet: FakeInternet;
  let runner: Server;
  let runnerPort: number;

  beforeAll(async () => {
    page = http.createServer((_req: IncomingMessage, res: ServerResponse) => {
      res.writeHead(200, {
        "content-type": "text/html; charset=utf-8",
        connection: "close",
      });
      res.end("<!doctype html><title>Synthetic target</title>");
    });
    await new Promise<void>((resolve: () => void) => {
      page.listen(0, "127.0.0.1", resolve);
    });
    pagePort = (page.address() as AddressInfo).port;

    fakeInternet = new FakeInternet();
    await fakeInternet.start();
    fakeInternet.route(PUBLIC_ADDRESS, pagePort, pagePort);
    fakeInternet.route(PRIVATE_ADDRESS, pagePort, pagePort);

    const settings: BrowserRunnerSettings = {
      ...readBrowserRunnerSettings(
        {
          PROBE_BROWSER_RUNNER_KEY: KEY,
          HTTP_PROXY_URL: fakeInternet.url(),
          PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY: "1",
        },
        null,
      ),
      port: 0,
    };
    runner = await startBrowserRunner(settings);
    runnerPort = (runner.address() as AddressInfo).port;
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      runner.close(() => {
        resolve();
      });
    });
    await fakeInternet.stop();
    await new Promise<void>((resolve: () => void) => {
      page.close(() => {
        resolve();
      });
    });
  });

  async function run(
    request: Partial<BrowserRunRequest>,
    key: string = KEY,
  ): Promise<RunAnswer> {
    const response: Response = await fetch(
      `http://127.0.0.1:${runnerPort}/run`,
      {
        method: "POST",
        headers: {
          authorization: `Bearer ${key}`,
          "content-type": "application/json",
        },
        body: JSON.stringify({
          browserType: BrowserType.Chromium,
          screenSizeType: ScreenSizeType.Mobile,
          viewportWidth: 360,
          viewportHeight: 640,
          timeoutMs: 60_000,
          allowPrivateNetworks: false,
          ...request,
        }),
      },
    );

    return {
      status: response.status,
      body: (await response.json()) as Record<string, unknown>,
    };
  }

  test("runs the script in the browser, out of the runner's reach", async () => {
    const answer: RunAnswer = await run({
      script: `
        await page.goto("http://${PUBLIC_ADDRESS}:${pagePort}/");
        console.log("visited");
        return { data: {
          title: await page.title(),
          width: page.viewportSize().width,
          processType: typeof process,
          requireType: typeof require,
          functionRealm: Function("return typeof process")(),
        } };
      `,
    });

    expect(answer.status).toBe(200);
    expect(answer.body["scriptError"]).toBeUndefined();
    expect(answer.body["result"]).toEqual({
      title: "Synthetic target",
      width: 360,
      processType: "undefined",
      requireType: "undefined",
      functionRealm: "undefined",
    });
    expect(answer.body["logMessages"]).toEqual(["visited"]);
    expect(answer.body["executionTimeInMS"]).toEqual(expect.any(Number));
  });

  test("keeps the check off the runner's own addresses, and off private ones unless the probe allows them", async () => {
    const loopback: RunAnswer = await run({
      script: `await page.goto("http://127.0.0.1:${runnerPort}/healthz"); return { data: "reached" };`,
    });
    expect(loopback.status).toBe(200);
    expect(loopback.body["result"]).toBeUndefined();
    expect(loopback.body["scriptError"]).toBe(
      "Monitor target host 127.0.0.1 is not allowed: loopback address.",
    );

    const script: string = `await page.goto("http://${PRIVATE_ADDRESS}:${pagePort}/"); return { data: await page.title() };`;
    const refused: RunAnswer = await run({ script });
    expect(refused.body["result"]).toBeUndefined();
    expect(String(refused.body["scriptError"])).toContain(
      `Monitor target host ${PRIVATE_ADDRESS} is not allowed`,
    );
    expect(String(refused.body["scriptError"])).toContain(
      "Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it.",
    );

    const allowed: RunAnswer = await run({
      script,
      allowPrivateNetworks: true,
    });
    expect(allowed.body["scriptError"]).toBeUndefined();
    expect(allowed.body["result"]).toBe("Synthetic target");
  });

  test("runs nothing sent without its key", async () => {
    const answer: RunAnswer = await run(
      { script: `return { data: "ran" };` },
      "not-the-key",
    );
    expect(answer.status).toBe(401);
  });
});
