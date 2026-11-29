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
import WebsiteMonitor from "../../../Utils/Monitors/MonitorTypes/WebsiteMonitor";
import HttpMonitorRequest from "../../../Utils/Monitors/HttpMonitorRequest";
import {
  MonitorCheckLane,
  SplitMonitorCheckSlots,
} from "../../../Utils/Monitors/MonitorCheckSlots";
import { CheckOn, FilterType } from "Common/Types/Monitor/CriteriaFilter";
import MonitorCriteria from "Common/Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import MonitorTest from "Common/Models/DatabaseModels/MonitorTest";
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

    const dirExistsSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(LocalFile, "doesDirectoryExist")
      .mockResolvedValue(true);
    const listDirsSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(LocalFile, "getListOfDirectories")
      .mockResolvedValue(["chromium-1140", "firefox-1460"]);
    const fileExistsSpy: ReturnType<typeof jest.spyOn> = jest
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
    const syncSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      fs,
      "readFileSync",
    );
    const asyncSpy: ReturnType<typeof jest.spyOn> = jest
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
    const writeSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      MonitorUtil,
      "writeResultForLog",
    );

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
    step.id = ObjectID.generate();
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
    const destroyHttpSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      httpAgent,
      "destroy",
    );
    const destroyHttpsSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      httpsAgent,
      "destroy",
    );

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

  test("MonitorUtil skips writeResultForLog in probeMonitorTest when DEBUG logging is disabled (#10956)", async () => {
    jest
      .spyOn(logger, "isLevelEnabled")
      .mockImplementation((level: ConfigLogLevel): boolean => {
        return level !== ConfigLogLevel.DEBUG;
      });
    const writeSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      MonitorUtil,
      "writeResultForLog",
    );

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
    step.id = ObjectID.generate();
    const steps: MonitorSteps = new MonitorSteps();
    steps.data = {
      monitorStepsInstanceArray: [step],
      defaultMonitorStatusId: ObjectID.generate(),
    };
    const monitorTest: MonitorTest = new MonitorTest();
    monitorTest.id = ObjectID.generate();
    monitorTest.projectId = ObjectID.generate();
    monitorTest.monitorType = MonitorType.API;
    monitorTest.monitorSteps = steps;

    await MonitorUtil.probeMonitorTest(monitorTest);

    expect(writeSpy).not.toHaveBeenCalled();
  });

  test("MonitorUtil.isHeadRequest and needsDnssecCheck honor precomputed flags when criteria is stripped (#11745)", () => {
    const emptyCriteria: MonitorCriteria = new MonitorCriteria();
    emptyCriteria.data = { monitorCriteriaInstanceArray: [] };

    const headFalseStep: MonitorStep = new MonitorStep();
    headFalseStep.data!.requestType = HTTPMethod.GET;
    headFalseStep.data!.monitorCriteria = emptyCriteria;
    headFalseStep.data!.useHeadRequest = false;
    expect(MonitorUtil.isHeadRequest(headFalseStep)).toBe(false);

    const headTrueStep: MonitorStep = new MonitorStep();
    headTrueStep.data!.requestType = HTTPMethod.POST;
    headTrueStep.data!.monitorCriteria = emptyCriteria;
    headTrueStep.data!.useHeadRequest = true;
    expect(MonitorUtil.isHeadRequest(headTrueStep)).toBe(true);

    const dnsTrueStep: MonitorStep = new MonitorStep();
    dnsTrueStep.data!.monitorCriteria = emptyCriteria;
    dnsTrueStep.data!.checkDnssec = true;
    expect(MonitorUtil.needsDnssecCheck(dnsTrueStep)).toBe(true);

    const dnsFalseStep: MonitorStep = new MonitorStep();
    dnsFalseStep.data!.monitorCriteria = emptyCriteria;
    dnsFalseStep.data!.checkDnssec = false;
    expect(MonitorUtil.needsDnssecCheck(dnsFalseStep)).toBe(false);

    // Fallback when flag is absent (older server): inspects monitorCriteria directly.
    const legacyDnsStep: MonitorStep = new MonitorStep();
    const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
    instance.data!.filters = [
      {
        checkOn: CheckOn.DnssecIsValid,
        filterType: FilterType.True,
        value: undefined,
      },
    ];
    const criteria: MonitorCriteria = new MonitorCriteria();
    criteria.data!.monitorCriteriaInstanceArray = [instance];
    legacyDnsStep.data!.monitorCriteria = criteria;
    expect(MonitorUtil.needsDnssecCheck(legacyDnsStep)).toBe(true);
  });

  test("SplitMonitorCheckSlots isolates Synthetic checks from lightweight checks (#11745)", async () => {
    const slots: SplitMonitorCheckSlots = new SplitMonitorCheckSlots({
      lightweightCapacity: 10,
      syntheticCapacity: 2,
    });

    expect(
      SplitMonitorCheckSlots.laneForMonitorType(MonitorType.SyntheticMonitor),
    ).toBe(MonitorCheckLane.Synthetic);
    expect(SplitMonitorCheckSlots.laneForMonitorType(MonitorType.Website)).toBe(
      MonitorCheckLane.Lightweight,
    );

    // Saturate synthetic lane completely.
    expect(await slots.synthetic.reserve(2, 2)).toBe(2);
    expect(slots.synthetic.getFree()).toBe(0);

    // Lightweight lane remains 100% available.
    expect(slots.lightweight.getFree()).toBe(10);
    expect(await slots.lightweight.reserve(5, 5)).toBe(5);

    slots.reset();
    expect(slots.lightweight.getInUse()).toBe(0);
    expect(slots.synthetic.getInUse()).toBe(0);
  });

  test("WebsiteMonitor.ping omits huge responseBody from logger.error while returning it on response (#11745)", async () => {
    const hugeBody: string = "A".repeat(256 * 1024);
    const errorLogs: Array<unknown> = [];
    jest.spyOn(logger, "error").mockImplementation((msg: unknown) => {
      errorLogs.push(msg);
    });

    jest.spyOn(HttpMonitorRequest, "prepare").mockResolvedValue({
      url: URL.fromString("https://example.com/slow"),
      dispatchUrl: "https://example.com/slow",
      headers: {},
      httpAgent: new http.Agent({ keepAlive: false }),
      httpsAgent: new https.Agent({ keepAlive: false }),
      doNotFollowRedirects: true,
      disableProxy: true,
      maxContentLength: 1024 * 1024,
      maxBodyLength: 1024 * 1024,
    });

    const axiosLikeError: Error & {
      response?: {
        status: number;
        data: string;
        headers: Record<string, string>;
      };
    } = Object.assign(new Error("Request failed with status code 500"), {
      response: {
        status: 500,
        data: hugeBody,
        headers: { "content-type": "text/html" },
      },
    });

    jest.spyOn(API, "fetch").mockRejectedValue(axiosLikeError);

    await WebsiteMonitor.ping(URL.fromString("https://example.com/slow"), {
      isHeadRequest: false,
      retry: 0,
      isOnlineCheckRequest: true,
    });

    const serializedLogs: string = errorLogs.map(String).join("\n");
    expect(serializedLogs).not.toContain("A".repeat(1024));
  });
});
