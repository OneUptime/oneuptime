import BrowserRun, {
  BrowserRunRequest,
  BrowserRunResponse,
} from "../src/BrowserRun";
import {
  BrowserRunnerKeyError,
  CHROMIUM_SANDBOX_DISABLED_WARNING,
  MAX_REQUEST_BYTES,
  carriesKey,
  createBrowserRunnerServer,
  establishKey,
  startBrowserRunner,
} from "../src/BrowserRunnerServer";
import {
  BrowserRunnerSettings,
  readBrowserRunnerSettings,
} from "../src/BrowserRunnerSettings";
import ProcessTreeMemory from "../src/SyntheticRuntime/ProcessTreeMemory";
import SyntheticBrowserTrust, {
  SyntheticBrowserTrustResult,
} from "../src/SyntheticRuntime/SyntheticBrowserTrust";
import logger from "../src/Utils/Logger";
import BrowserType from "../src/Types/BrowserType";
import ScreenSizeType from "../src/Types/ScreenSizeType";
import fs from "fs";
import http from "http";
import { AddressInfo } from "net";
import os from "os";
import path from "path";

// Made at run time: a secret scanner reads no key here.
const KEY: string = ["runner", "key", String(process.pid)].join("-");

const CHECK: BrowserRunRequest = {
  script: "return { data: 1 };",
  browserType: BrowserType.Chromium,
  screenSizeType: ScreenSizeType.Desktop,
  viewportWidth: 1920,
  viewportHeight: 1080,
  timeoutMs: 1000,
  allowPrivateNetworks: false,
};

interface Answer {
  status: number;
  headers: http.IncomingHttpHeaders;
  body: string;
}

function ask(
  port: number,
  options: {
    method?: string;
    path?: string;
    headers?: http.OutgoingHttpHeaders;
    body?: string | Buffer;
  },
): Promise<Answer> {
  return new Promise<Answer>(
    (resolve: (answer: Answer) => void, reject: (error: Error) => void) => {
      const req: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port,
          method: options.method || "POST",
          path: options.path || "/run",
          headers: options.headers || {},
        },
        (res: http.IncomingMessage) => {
          const chunks: Array<Buffer> = [];
          res.on("data", (chunk: Buffer) => {
            chunks.push(chunk);
          });
          res.on("end", () => {
            resolve({
              status: res.statusCode || 0,
              headers: res.headers,
              body: Buffer.concat(chunks).toString("utf8"),
            });
          });
        },
      );
      req.on("error", reject);
      req.end(options.body);
    },
  );
}

describe("establishKey", () => {
  let directory: string;

  beforeEach(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "runner-key-"));
  });

  afterEach(() => {
    fs.rmSync(directory, { recursive: true, force: true });
  });

  test("takes PROBE_BROWSER_RUNNER_KEY when it is set", () => {
    const keyFile: string = path.join(directory, "key");
    expect(establishKey({ key: KEY, keyFile })).toBe(KEY);
    expect(fs.existsSync(keyFile)).toBe(false);
  });

  test("writes a key of its own to PROBE_BROWSER_RUNNER_KEY_FILE, for its own user only", () => {
    const keyFile: string = path.join(directory, "shared", "key");
    const key: string = establishKey({ key: null, keyFile });

    expect(key).toMatch(/^[0-9a-f]{64}$/);
    expect(fs.readFileSync(keyFile, "utf8")).toBe(`${key}\n`);
    expect(fs.statSync(keyFile).mode & 0o777).toBe(0o600);
    // Nothing else is left beside it.
    expect(fs.readdirSync(path.dirname(keyFile))).toEqual(["key"]);

    // A new one each time it starts.
    expect(establishKey({ key: null, keyFile })).not.toBe(key);
  });

  test("refuses to start without a key, or with one it cannot write", () => {
    expect(() => {
      return establishKey({ key: null, keyFile: null });
    }).toThrow(BrowserRunnerKeyError);

    const blocker: string = path.join(directory, "file");
    fs.writeFileSync(blocker, "");
    expect(() => {
      return establishKey({ key: null, keyFile: path.join(blocker, "key") });
    }).toThrow(`Could not write the browser runner's key to ${blocker}/key`);
  });
});

describe("startBrowserRunner", () => {
  test("gives its browsers the certificate authorities of NODE_EXTRA_CA_CERTS, and warns as the Node probe warned, when it starts", async () => {
    const settings: BrowserRunnerSettings = {
      ...readBrowserRunnerSettings({ PROBE_BROWSER_RUNNER_KEY: KEY }, null),
      bindHost: "127.0.0.1",
      port: 0,
    };
    const trust: SyntheticBrowserTrustResult = {
      file: "/etc/oneuptime/trusted-ca-certificates.pem",
      certificates: 2,
      problems: [
        "Synthetic monitors in Firefox do not trust the certificate authorities in /etc/oneuptime/trusted-ca-certificates.pem: read-only.",
      ],
    };
    const install: jest.Mock<SyntheticBrowserTrustResult, []> = jest.fn(
      (): SyntheticBrowserTrustResult => {
        return trust;
      },
    );
    const info: jest.SpyInstance = jest
      .spyOn(logger, "info")
      .mockImplementation(() => {
        return undefined;
      });
    const warn: jest.SpyInstance = jest
      .spyOn(logger, "warn")
      .mockImplementation(() => {
        return undefined;
      });

    const memory: jest.SpyInstance = jest
      .spyOn(ProcessTreeMemory, "getStartupWarning")
      .mockReturnValue("Synthetic monitor memory helper is missing.");

    const runner: http.Server = await startBrowserRunner(
      { ...settings, chromiumSandboxEnabled: false },
      new BrowserRun({ settings }),
      install,
    );

    try {
      expect(install).toHaveBeenCalledTimes(1);
      expect(info).toHaveBeenCalledWith(SyntheticBrowserTrust.describe(trust));
      expect(warn).toHaveBeenCalledWith(trust.problems[0]);
      // And the warnings the Node probe gave of its synthetic checks at start.
      expect(warn).toHaveBeenCalledWith(CHROMIUM_SANDBOX_DISABLED_WARNING);
      expect(warn).toHaveBeenCalledWith(
        "Synthetic monitor memory helper is missing.",
      );
    } finally {
      info.mockRestore();
      warn.mockRestore();
      memory.mockRestore();
      await new Promise<void>((resolve: () => void) => {
        runner.close(() => {
          resolve();
        });
      });
    }
  });
});

describe("carriesKey", () => {
  test("takes only the runner's key, as a bearer token", () => {
    expect(carriesKey(`Bearer ${KEY}`, KEY)).toBe(true);
    expect(carriesKey(`bearer  ${KEY} `, KEY)).toBe(true);
    expect(carriesKey(undefined, KEY)).toBe(false);
    expect(carriesKey("", KEY)).toBe(false);
    expect(carriesKey(KEY, KEY)).toBe(false);
    expect(carriesKey(`Basic ${KEY}`, KEY)).toBe(false);
    expect(carriesKey(`Bearer ${KEY}x`, KEY)).toBe(false);
    expect(carriesKey(`Bearer ${KEY.slice(1)}`, KEY)).toBe(false);
    expect(carriesKey(`Bearer ${KEY} ${KEY}`, KEY)).toBe(false);
  });
});

describe("the browser runner's server", () => {
  let server: http.Server;
  let port: number;
  let runs: Array<BrowserRunRequest>;
  let answer: () => Promise<BrowserRunResponse>;

  beforeEach(async () => {
    runs = [];
    answer = async (): Promise<BrowserRunResponse> => {
      return {
        result: 1,
        logMessages: ["ran"],
        capturedMetrics: [],
        screenshots: {},
        executionTimeInMS: 5,
      };
    };
    server = createBrowserRunnerServer({
      key: KEY,
      run: (request: BrowserRunRequest): Promise<BrowserRunResponse> => {
        runs.push(request);
        return answer();
      },
      maxScriptTimeoutInMs: 600_000,
    });
    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    port = (server.address() as AddressInfo).port;
  });

  afterEach(async () => {
    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
      server.closeAllConnections();
    });
  });

  test("runs a check the probe sends with the key", async () => {
    const response: Answer = await ask(port, {
      headers: {
        authorization: `Bearer ${KEY}`,
        "content-type": "application/json",
      },
      body: JSON.stringify(CHECK),
    });

    expect(response.status).toBe(200);
    expect(response.headers["content-type"]).toBe("application/json");
    expect(JSON.parse(response.body)).toEqual({
      result: 1,
      logMessages: ["ran"],
      capturedMetrics: [],
      screenshots: {},
      executionTimeInMS: 5,
    });
    expect(runs).toEqual([CHECK]);
  });

  test("refuses a check without the key, before reading it", async () => {
    for (const authorization of [undefined, "Bearer wrong", KEY]) {
      const response: Answer = await ask(port, {
        headers: authorization ? { authorization } : {},
        body: JSON.stringify(CHECK),
      });

      expect(response.status).toBe(401);
      expect(response.headers["www-authenticate"]).toBe("Bearer");
      expect(JSON.parse(response.body)).toEqual({
        error: "The browser runner's key is missing or wrong.",
      });
    }

    expect(runs).toEqual([]);
  });

  test("says it is up without the key, and answers nothing else", async () => {
    const health: Answer = await ask(port, {
      method: "GET",
      path: "/healthz",
    });
    expect(health.status).toBe(200);
    expect(JSON.parse(health.body)).toEqual({ status: "ok" });
    expect(
      (await ask(port, { method: "HEAD", path: "/healthz?x=1" })).status,
    ).toBe(200);

    expect((await ask(port, { method: "GET", path: "/" })).status).toBe(404);
    expect((await ask(port, { method: "POST", path: "/healthz" })).status).toBe(
      404,
    );
    const wrongMethod: Answer = await ask(port, {
      method: "GET",
      headers: { authorization: `Bearer ${KEY}` },
    });
    expect(wrongMethod.status).toBe(405);
    expect(wrongMethod.headers["allow"]).toBe("POST");
    expect(runs).toEqual([]);
  });

  test("says what is wrong with a request it cannot run", async () => {
    const headers: http.OutgoingHttpHeaders = {
      authorization: `Bearer ${KEY}`,
    };

    const notJson: Answer = await ask(port, { headers, body: "{" });
    expect(notJson.status).toBe(400);
    expect(JSON.parse(notJson.body)).toEqual({
      error: "The request is not JSON.",
    });

    const notACheck: Answer = await ask(port, {
      headers,
      body: JSON.stringify({ ...CHECK, timeoutMs: 600_001 }),
    });
    expect(notACheck.status).toBe(400);
    expect(JSON.parse(notACheck.body)).toEqual({
      error: "timeoutMs must be a whole number from 1 to 600000.",
    });

    const tooLarge: Answer = await ask(port, {
      headers,
      body: Buffer.alloc(MAX_REQUEST_BYTES + 1, "a"),
    });
    expect(tooLarge.status).toBe(413);
    expect(runs).toEqual([]);
  });

  test("says so when a run fails", async () => {
    answer = async (): Promise<BrowserRunResponse> => {
      throw new Error("unexpected");
    };

    const response: Answer = await ask(port, {
      headers: { authorization: `Bearer ${KEY}` },
      body: JSON.stringify(CHECK),
    });
    expect(response.status).toBe(500);
    expect(JSON.parse(response.body)).toEqual({
      error: "The browser runner failed to run it.",
    });
  });

  test("exposes effective concurrency on /healthz and POST /run for probe synchronization", async () => {
    const concurrentServer: http.Server = createBrowserRunnerServer({
      key: KEY,
      run: async (): Promise<BrowserRunResponse> => {
        return {
          result: 1,
          logMessages: [],
          capturedMetrics: [],
          screenshots: {},
          executionTimeInMS: 2,
        };
      },
      maxScriptTimeoutInMs: 600_000,
      concurrency: 6,
    });
    await new Promise<void>((resolve: () => void) => {
      concurrentServer.listen(0, "127.0.0.1", resolve);
    });
    const concurrentPort: number = (concurrentServer.address() as AddressInfo)
      .port;

    try {
      const getHealth: Answer = await ask(concurrentPort, {
        method: "GET",
        path: "/healthz",
      });
      expect(getHealth.status).toBe(200);
      expect(JSON.parse(getHealth.body)).toEqual({
        status: "ok",
        concurrency: 6,
      });
      expect(getHealth.headers["x-browser-runner-concurrency"]).toBe("6");

      const headHealth: Answer = await ask(concurrentPort, {
        method: "HEAD",
        path: "/healthz",
      });
      expect(headHealth.status).toBe(200);
      expect(headHealth.headers["x-browser-runner-concurrency"]).toBe("6");

      const runResp: Answer = await ask(concurrentPort, {
        headers: {
          authorization: `Bearer ${KEY}`,
          "content-type": "application/json",
        },
        body: JSON.stringify(CHECK),
      });
      expect(runResp.status).toBe(200);
      expect(runResp.headers["x-browser-runner-concurrency"]).toBe("6");
    } finally {
      await new Promise<void>((resolve: () => void) => {
        concurrentServer.close(() => {
          resolve();
        });
        concurrentServer.closeAllConnections();
      });
    }
  });
});
