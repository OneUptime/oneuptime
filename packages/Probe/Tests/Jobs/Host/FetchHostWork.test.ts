process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";
delete process.env["REGISTER_PROBE_KEY"];

import {
  FetchHostWorkDependencies,
  getRunningHostIds,
  isHostCollectionAllowedOnThisProbe,
  postHostCollectionReport,
  resetHostWorkState,
  runHostWorkTick,
  waitForRunningHostCollections,
} from "../../../Jobs/Host/FetchHostWork";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HostCollectionErrorCode from "Common/Types/HostCollection/HostCollectionErrorCode";
import HostCollectionProtocol from "Common/Types/HostCollection/HostCollectionProtocol";
import HostCredentialAuthMethod from "Common/Types/HostCollection/HostCredentialAuthMethod";
import {
  HOST_COLLECTION_MAX_PAYLOAD_BYTES,
  HostCollectionJob,
  HostCollectionReport,
  HostConnectionTestJob,
  HostConnectionTestReport,
} from "Common/Types/HostCollection/HostProbeCollection";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/Utils/API";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import zlib from "zlib";

function makeCollectionJob(hostId: string): HostCollectionJob {
  return {
    hostId,
    hostIdentifier: `host-${hostId}`,
    hostName: `Host ${hostId}`,
    protocol: HostCollectionProtocol.SSH,
    address: "10.0.0.10",
    port: 22,
    useTls: false,
    credentials: {
      protocol: HostCollectionProtocol.SSH,
      authMethod: HostCredentialAuthMethod.SshPassword,
      username: "oneuptime",
      password: "secret",
    },
    collectionIntervalInMinutes: 1,
    settingsVersion: 2,
  };
}

function makeTestJob(id: string): HostConnectionTestJob {
  return {
    hostConnectionTestId: id,
    protocol: HostCollectionProtocol.SSH,
    address: "10.0.0.10",
    port: 22,
    useTls: false,
    credentials: {
      protocol: HostCollectionProtocol.SSH,
      authMethod: HostCredentialAuthMethod.SshPassword,
      username: "oneuptime",
      password: "secret",
    },
  };
}

describe("FetchHostWork", () => {
  afterEach(() => {
    resetHostWorkState();
    jest.restoreAllMocks();
  });

  test("disables host collection on billing-enabled global probes only", () => {
    expect(
      isHostCollectionAllowedOnThisProbe({
        isAutoRegisteredGlobalProbe: true,
        isBillingEnabled: true,
      }),
    ).toBe(false);

    expect(
      isHostCollectionAllowedOnThisProbe({
        isAutoRegisteredGlobalProbe: false,
        isBillingEnabled: true,
      }),
    ).toBe(true);

    expect(
      isHostCollectionAllowedOnThisProbe({
        isAutoRegisteredGlobalProbe: true,
        isBillingEnabled: false,
      }),
    ).toBe(true);
  });

  test("runHostWorkTick fetches work, runs collections + tests, and uploads gzipped collection report", async () => {
    const fetchedUrls: Array<string> = [];
    let uploadedEncoding: string | undefined;
    let uploadedPayload: JSONObject | undefined;

    jest.spyOn(API, "fetch").mockImplementation(async (options: any) => {
      const urlStr: string = options.url.toString();
      fetchedUrls.push(urlStr);

      if (urlStr.endsWith("/probe/host/work")) {
        return new HTTPResponse<JSONObject>(
          200,
          {
            collections: [
              makeCollectionJob("h1"),
            ] as unknown as Array<JSONObject>,
            tests: [makeTestJob("t1")] as unknown as Array<JSONObject>,
          },
          {},
        );
      }

      if (urlStr.endsWith("/probe/host/collection")) {
        uploadedEncoding = options.headers?.["Content-Encoding"];
        const inflated: Buffer = zlib.gunzipSync(options.data as Buffer);
        uploadedPayload = JSON.parse(inflated.toString("utf8")) as JSONObject;
        return new HTTPResponse<JSONObject>(200, { accepted: true }, {});
      }

      if (urlStr.endsWith("/probe/host/test")) {
        return new HTTPResponse<JSONObject>(200, { accepted: true }, {});
      }

      return new HTTPResponse<JSONObject>(200, {}, {});
    });

    const deps: FetchHostWorkDependencies = {
      collect: async (
        job: HostCollectionJob,
      ): Promise<HostCollectionReport> => {
        return {
          hostId: job.hostId,
          settingsVersion: job.settingsVersion,
          succeeded: true,
          collectedAt: new Date().toISOString(),
          durationMs: 42,
          resourceMetrics: [{ resource: { attributes: [] }, scopeMetrics: [] }],
        };
      },
      test: async (
        job: HostConnectionTestJob,
      ): Promise<HostConnectionTestReport> => {
        return {
          hostConnectionTestId: job.hostConnectionTestId,
          succeeded: true,
          durationMs: 15,
        };
      },
    };

    await runHostWorkTick(deps);
    await waitForRunningHostCollections();
    // Flush microtasks for runTest
    await new Promise<void>((r: () => void) => {
      setTimeout(r, 10);
    });

    expect(
      fetchedUrls.some((u: string) => {
        return u.endsWith("/probe/host/work");
      }),
    ).toBe(true);
    expect(
      fetchedUrls.some((u: string) => {
        return u.endsWith("/probe/host/collection");
      }),
    ).toBe(true);
    expect(
      fetchedUrls.some((u: string) => {
        return u.endsWith("/probe/host/test");
      }),
    ).toBe(true);
    expect(uploadedEncoding).toBe("gzip");
    expect(uploadedPayload?.["hostId"]).toBe("h1");
    expect(uploadedPayload?.["succeeded"]).toBe(true);
    expect(getRunningHostIds()).toEqual([]);
  });

  test("postHostCollectionReport converts oversized payloads into PayloadTooLarge failure", async () => {
    let sentReport: JSONObject | undefined;

    jest.spyOn(API, "fetch").mockImplementation(async (options: any) => {
      const inflated: Buffer = zlib.gunzipSync(options.data as Buffer);
      sentReport = JSON.parse(inflated.toString("utf8")) as JSONObject;
      return new HTTPResponse<JSONObject>(200, { accepted: true }, {});
    });

    const hugeString: string = "x".repeat(
      HOST_COLLECTION_MAX_PAYLOAD_BYTES + 100,
    );
    const accepted: boolean = await postHostCollectionReport({
      hostId: "h-huge",
      settingsVersion: 1,
      succeeded: true,
      collectedAt: new Date().toISOString(),
      durationMs: 100,
      resourceMetrics: [{ huge: hugeString }],
    });

    expect(accepted).toBe(true);
    expect(sentReport?.["succeeded"]).toBe(false);
    expect(sentReport?.["errorCode"]).toBe(
      HostCollectionErrorCode.PayloadTooLarge,
    );
    expect(sentReport?.["resourceMetrics"]).toBeUndefined();
  });
});
