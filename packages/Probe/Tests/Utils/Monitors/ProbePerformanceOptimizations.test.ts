process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import LocalFile from "Common/Server/Utils/LocalFile";
import SyntheticMonitor from "../../../Utils/Monitors/MonitorTypes/SyntheticMonitor";
import ProcessTreeMemory from "../../../Utils/Monitors/SyntheticRuntime/ProcessTreeMemory";
import MonitorUtil from "../../../Utils/Monitors/Monitor";
import logger from "Common/Server/Utils/Logger";
import ConfigLogLevel from "Common/Server/Types/ConfigLogLevel";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import API from "Common/Utils/API";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import ApiMonitor from "../../../Utils/Monitors/MonitorTypes/ApiMonitor";
import HttpMonitorRequest from "../../../Utils/Monitors/HttpMonitorRequest";
import URL from "Common/Types/API/URL";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import fs from "fs";
import http from "http";
import https from "https";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

describe("Probe CPU and memory performance optimizations", () => {
  const savedPlaywrightPath: string | undefined =
    process.env["PLAYWRIGHT_BROWSERS_PATH"];

  beforeEach(() => {
    SyntheticMonitor.clearBrowserExecutablePathCacheForTests();
  });

  afterEach(() => {
    jest.restoreAllMocks();
    SyntheticMonitor.clearBrowserExecutablePathCacheForTests();
    if (savedPlaywrightPath === undefined) {
      delete process.env["PLAYWRIGHT_BROWSERS_PATH"];
    } else {
      process.env["PLAYWRIGHT_BROWSERS_PATH"] = savedPlaywrightPath;
    }
  });

  test("SyntheticMonitor caches Chrome and Firefox executable discovery across calls", async () => {
    process.env["PLAYWRIGHT_BROWSERS_PATH"] = "/fake/playwright";

    const dirExistsSpy: jest.SpiedFunction<
      typeof LocalFile.doesDirectoryExist
    > = jest.spyOn(LocalFile, "doesDirectoryExist").mockResolvedValue(true);
    const listDirsSpy: jest.SpiedFunction<
      typeof LocalFile.getListOfDirectories
    > = jest
      .spyOn(LocalFile, "getListOfDirectories")
      .mockResolvedValue(["chromium-1140", "firefox-1460"]);
    const fileExistsSpy: jest.SpiedFunction<typeof LocalFile.doesFileExist> =
      jest
        .spyOn(LocalFile, "doesFileExist")
        .mockImplementation(async (filePath: string): Promise<boolean> => {
          return (
            filePath.endsWith("/chrome-linux/chrome") ||
            filePath.endsWith("/firefox/firefox")
          );
        });

    const chrome1: string = await SyntheticMonitor.getChromeExecutablePath();
    const chrome2: string = await SyntheticMonitor.getChromeExecutablePath();
    expect(chrome1).toBe("/fake/playwright/chromium-1140/chrome-linux/chrome");
    expect(chrome2).toBe(chrome1);

    const ff1: string = await SyntheticMonitor.getFirefoxExecutablePath();
    const ff2: string = await SyntheticMonitor.getFirefoxExecutablePath();
    expect(ff1).toBe("/fake/playwright/firefox-1460/firefox/firefox");
    expect(ff2).toBe(ff1);

    // One directory scan per browser type, not two.
    expect(dirExistsSpy).toHaveBeenCalledTimes(2);
    expect(listDirsSpy).toHaveBeenCalledTimes(2);
    expect(fileExistsSpy).toHaveBeenCalledTimes(2);

    // Changing PLAYWRIGHT_BROWSERS_PATH invalidates the cache.
    process.env["PLAYWRIGHT_BROWSERS_PATH"] = "/other/playwright";
    const chrome3: string = await SyntheticMonitor.getChromeExecutablePath();
    expect(chrome3).toBe("/other/playwright/chromium-1140/chrome-linux/chrome");
    expect(listDirsSpy).toHaveBeenCalledTimes(3);
  });

  test("ProcessTreeMemory.readResidentBytesAsync reads /proc/<pid>/status without sync I/O", async () => {
    const syncSpy: jest.SpiedFunction<typeof fs.readFileSync> = jest.spyOn(
      fs,
      "readFileSync",
    );
    const asyncSpy: jest.SpiedFunction<typeof fs.promises.readFile> = jest
      .spyOn(fs.promises, "readFile")
      .mockResolvedValue("Name:\tchrome\nVmRSS:\t   4096 kB\n" as never);

    const bytes: number | null =
      await ProcessTreeMemory.readResidentBytesAsync(12345);

    expect(bytes).toBe(4096 * 1024);
    expect(asyncSpy).toHaveBeenCalledWith("/proc/12345/status", "utf8");
    expect(syncSpy).not.toHaveBeenCalled();
  });

  test("MonitorUtil skips writeResultForLog when DEBUG logging is disabled", async () => {
    jest
      .spyOn(logger, "isLevelEnabled")
      .mockImplementation((level: ConfigLogLevel): boolean => {
        return level !== ConfigLogLevel.DEBUG;
      });
    const writeSpy: jest.SpiedFunction<typeof MonitorUtil.writeResultForLog> =
      jest.spyOn(MonitorUtil, "writeResultForLog");

    jest
      .spyOn(
        MonitorUtil as unknown as {
          probeMonitorStep: () => Promise<Record<string, unknown>>;
        },
        "probeMonitorStep",
      )
      .mockResolvedValue({
        monitorId: ObjectID.generate(),
        monitorStepId: ObjectID.generate(),
        probeId: ObjectID.generate(),
        isOnline: true,
        ingestedAt: new Date(),
      });

    jest
      .spyOn(API, "fetch")
      .mockResolvedValue(new HTTPResponse<JSONObject>(200, {}, {}));

    const step: MonitorStep = new MonitorStep();
    step.id = ObjectID.generate().toString();
    const steps: MonitorSteps = new MonitorSteps();
    steps.data = {
      monitorStepsInstanceArray: [step],
      defaultMonitorStatusId: ObjectID.generate(),
    };
    const monitor: Monitor = new Monitor();
    monitor.id = ObjectID.generate();
    monitor.projectId = ObjectID.generate();
    monitor.monitorType = MonitorType.API;
    monitor.monitorSteps = steps;

    await MonitorUtil.probeMonitor(monitor);

    expect(writeSpy).not.toHaveBeenCalled();
  });

  test("ApiMonitor destroys per-hop HTTP/HTTPS agents in finally on completion or failure", async () => {
    const httpAgent: http.Agent = new http.Agent({ keepAlive: false });
    const httpsAgent: https.Agent = new https.Agent({ keepAlive: false });
    const destroyHttpSpy: jest.SpiedFunction<typeof httpAgent.destroy> =
      jest.spyOn(httpAgent, "destroy");
    const destroyHttpsSpy: jest.SpiedFunction<typeof httpsAgent.destroy> =
      jest.spyOn(httpsAgent, "destroy");

    jest.spyOn(HttpMonitorRequest, "prepare").mockResolvedValue({
      url: URL.fromString("https://example.com/health"),
      dispatchUrl: "https://example.com/health",
      headers: {},
      httpAgent,
      httpsAgent,
      doNotFollowRedirects: true,
      disableProxy: true,
      maxContentLength: 1024 * 1024,
      maxBodyLength: 1024 * 1024,
    });

    jest
      .spyOn(API, "fetch")
      .mockResolvedValue(new HTTPResponse<JSONObject>(200, { ok: true }, {}));

    const res: Awaited<ReturnType<typeof ApiMonitor.ping>> =
      await ApiMonitor.ping(URL.fromString("https://example.com/health"), {
        requestType: HTTPMethod.GET,
        retry: 0,
      });

    expect(res?.isOnline).toBe(true);
    expect(destroyHttpSpy).toHaveBeenCalledTimes(1);
    expect(destroyHttpsSpy).toHaveBeenCalledTimes(1);
  });
});
