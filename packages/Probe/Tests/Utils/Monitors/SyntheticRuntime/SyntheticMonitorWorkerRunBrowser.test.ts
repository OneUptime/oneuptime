import fs from "fs";
import http, { IncomingMessage, Server, ServerResponse } from "http";
import { AddressInfo } from "net";
import os from "os";
import path from "path";
import {
  Browser,
  BrowserContext,
  BrowserContextOptions,
  BrowserType as PlaywrightBrowserType,
  chromium,
  firefox,
} from "playwright";
import BrowserType from "Common/Types/Monitor/SyntheticMonitors/BrowserType";
import ScreenSizeType from "Common/Types/Monitor/SyntheticMonitors/ScreenSizeType";
import SyntheticBrowser, {
  SyntheticBrowserSession,
} from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticBrowser";
import SyntheticMonitorWorkerRun from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticMonitorWorkerRun";
import {
  SyntheticMonitorWorkerResult,
  SyntheticMonitorWorkerScreenSize,
  SyntheticMonitorWorkerScreenSizeResult,
  isSyntheticMonitorWorkerResult,
} from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticMonitorWorkerTypes";
import FakeInternet from "./Fixtures/FakeInternet";

/*
 * #12309 in a real browser: one launch for a check's three screen sizes, a
 * context of its own for each - at its own viewport, with nothing an earlier
 * size's page left behind - and each size told only of the requests the
 * egress proxy refused while it ran. SyntheticMonitorWorkerRun.test.ts pins
 * the order of the same steps against stand-ins.
 *
 * The site is served the way SyntheticEgressBrowser.test.ts serves one:
 * through FakeInternet, the check's outbound proxy, for a public address.
 */

jest.setTimeout(300_000);

const PUBLIC_SITE: string = "93.184.215.14";

const SCREEN_SIZES: Array<SyntheticMonitorWorkerScreenSize> = [
  {
    screenSizeType: ScreenSizeType.Desktop,
    viewport: { width: 1_366, height: 768 },
  },
  {
    screenSizeType: ScreenSizeType.Mobile,
    viewport: { width: 360, height: 640 },
  },
  {
    screenSizeType: ScreenSizeType.Tablet,
    viewport: { width: 1_024, height: 768 },
  },
];

/*
 * Reads what an earlier screen size's page would have left on the site's
 * origin, leaves its own, and - at the first size alone - asks the browser
 * for a loopback address the egress proxy refuses.
 */
const SCRIPT: string = `
  await page.goto("http://${PUBLIC_SITE}:" + args.site + "/");
  const before = await page.evaluate(() => {
    return {
      cookie: document.cookie,
      stored: window.localStorage.getItem("seen-at"),
    };
  });
  await page.evaluate((size) => {
    document.cookie = "seen-at=" + size;
    window.localStorage.setItem("seen-at", size);
  }, screenSizeType);
  const innerWidth = await page.evaluate(() => window.innerWidth);
  let refused = null;
  if (screenSizeType === "${ScreenSizeType.Desktop}") {
    try {
      await page.goto("http://127.0.0.1:" + args.loopback + "/secret");
      refused = "loaded";
    } catch (error) {
      refused = error.message;
    }
  }
  return { data: {
    screenSizeType,
    viewport: page.viewportSize(),
    innerWidth,
    before,
    refused,
  } };
`;

const BROWSERS: Array<{
  browserType: BrowserType;
  launcher: PlaywrightBrowserType;
}> = [
  { browserType: BrowserType.Chromium, launcher: chromium },
  { browserType: BrowserType.Firefox, launcher: firefox },
];

describe.each(BROWSERS)(
  "a $browserType check at three screen sizes (#12309)",
  ({
    browserType,
    launcher,
  }: {
    browserType: BrowserType;
    launcher: PlaywrightBrowserType;
  }) => {
    const originalHome: string | undefined = process.env["HOME"];
    let fakeInternet: FakeInternet;
    let site: Server;
    let sitePort: number;
    let loopback: Server;
    let loopbackPort: number;
    let loopbackConnections: number = 0;
    let runDirectory: string;

    beforeAll(async () => {
      site = http.createServer(
        (_request: IncomingMessage, response: ServerResponse): void => {
          response.writeHead(200, {
            "Content-Type": "text/html; charset=utf-8",
          });
          response.end("<!doctype html><title>Screen sizes</title><p>ok</p>");
        },
      );
      sitePort = await listen(site);
      loopback = http.createServer(
        (_request: IncomingMessage, response: ServerResponse): void => {
          response.end("loopback-sentinel");
        },
      );
      loopback.on("connection", (): void => {
        loopbackConnections++;
      });
      loopbackPort = await listen(loopback);

      fakeInternet = new FakeInternet();
      await fakeInternet.start();
      fakeInternet.route(PUBLIC_SITE, sitePort, sitePort);
    });

    afterAll(async () => {
      await fakeInternet.stop();
      await close(site);
      await close(loopback);
    });

    beforeEach(() => {
      // Where ProcessRunner puts a worker: HOME and its temporary directory.
      runDirectory = fs.mkdtempSync(
        path.join(os.tmpdir(), "synthetic-screen-sizes-"),
      );
      process.env["HOME"] = runDirectory;
      jest.spyOn(os, "tmpdir").mockReturnValue(runDirectory);
    });

    afterEach(() => {
      jest.restoreAllMocks();
      if (originalHome === undefined) {
        delete process.env["HOME"];
      } else {
        process.env["HOME"] = originalHome;
      }
      fs.rmSync(runDirectory, { recursive: true, force: true });
    });

    test("launches the browser once and runs each screen size in a fresh context at its own viewport", async () => {
      const launch: jest.SpyInstance = jest.spyOn(launcher, "launch");
      const contextOptions: Array<BrowserContextOptions | undefined> = [];
      const loopbackConnectionsBefore: number = loopbackConnections;
      const sessions: Array<SyntheticBrowserSession> = [];
      let result: SyntheticMonitorWorkerResult;

      try {
        result = await SyntheticMonitorWorkerRun.execute({
          config: {
            code: SCRIPT,
            browserType,
            screenSizes: SCREEN_SIZES,
            executablePath: launcher.executablePath(),
            timeoutInMs: 60_000,
            chromiumSandboxEnabled: false,
            proxy: { server: fakeInternet.url() },
            args: { site: sitePort, loopback: loopbackPort },
          },
          onLaunched: (browser: Browser): void => {
            const newContext: Browser["newContext"] =
              browser.newContext.bind(browser);
            jest
              .spyOn(browser, "newContext")
              .mockImplementation(
                async (
                  options?: BrowserContextOptions,
                ): Promise<BrowserContext> => {
                  contextOptions.push(options);
                  return await newContext(options);
                },
              );
          },
          onStarted: (session: SyntheticBrowserSession): void => {
            sessions.push(session);
          },
        });
      } finally {
        for (const session of sessions) {
          await SyntheticBrowser.close({
            browser: session.browser,
            egress: session.egress,
          });
        }
      }

      // One browser, and a context for each screen size, at its viewport.
      expect(launch).toHaveBeenCalledTimes(1);
      expect(contextOptions).toEqual(
        SCREEN_SIZES.map(
          (screenSize: SyntheticMonitorWorkerScreenSize): unknown => {
            return { acceptDownloads: false, viewport: screenSize.viewport };
          },
        ),
      );

      expect(isSyntheticMonitorWorkerResult(result)).toBe(true);
      const refusal: string =
        "Monitor target host 127.0.0.1 is not allowed: loopback address.";
      expect(
        result.screenSizes.map(
          (screenSize: SyntheticMonitorWorkerScreenSizeResult): unknown => {
            return {
              screenSizeType: screenSize.screenSizeType,
              failure: screenSize.failure,
              scriptError: screenSize.execution?.scriptError,
              returnValue: screenSize.execution?.returnValue,
              logMessages: screenSize.execution?.logMessages,
            };
          },
        ),
      ).toEqual(
        SCREEN_SIZES.map(
          (screenSize: SyntheticMonitorWorkerScreenSize): unknown => {
            const isFirst: boolean =
              screenSize.screenSizeType === ScreenSizeType.Desktop;
            return {
              screenSizeType: screenSize.screenSizeType,
              failure: undefined,
              scriptError: undefined,
              returnValue: {
                data: {
                  screenSizeType: screenSize.screenSizeType,
                  viewport: screenSize.viewport,
                  innerWidth: screenSize.viewport.width,
                  // Nothing an earlier screen size's page left behind.
                  before: { cookie: "", stored: null },
                  refused: isFirst ? refusal : null,
                },
              },
              /*
               * The refusal is told at the screen size whose page asked,
               * and not again at the sizes after it.
               */
              logMessages: isFirst
                ? [
                    `The probe did not send the browser's request to 127.0.0.1:${loopbackPort}: ${refusal}`,
                  ]
                : [],
            };
          },
        ),
      );
      for (const screenSize of result.screenSizes) {
        expect(screenSize.elapsedInMs).toBeGreaterThan(0);
      }
      expect(loopbackConnections).toBe(loopbackConnectionsBefore);
    });
  },
);

async function listen(server: Server): Promise<number> {
  await new Promise<void>((resolve: () => void): void => {
    server.listen(0, "127.0.0.1", resolve);
  });
  return (server.address() as AddressInfo).port;
}

async function close(server: Server): Promise<void> {
  server.closeAllConnections();
  await new Promise<void>((resolve: () => void): void => {
    server.close((): void => {
      resolve();
    });
  });
}
