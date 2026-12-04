import {
  APP_PLATFORMS_SUMMARY_DEPLOYS_WINDOW_HOURS,
  APP_PLATFORMS_SUMMARY_LIVE_WINDOW_MINUTES,
  APP_PLATFORMS_SUMMARY_MAX_DEPLOYS_WINDOW_HOURS,
  APP_PLATFORMS_SUMMARY_MAX_LIVE_WINDOW_MINUTES,
  APP_PLATFORMS_SUMMARY_ROUTE,
  AppPlatformsSummary,
  appPlatformsSummaryToJSON,
  countAppPlatformsEnvironmentGroups,
  readAppPlatformsSummary,
  readAppPlatformsSummaryWindows,
  summarizeAppPlatformsEnvironments,
} from "../../../Types/Cloud/AppPlatformsSummary";
import {
  CloudEnvironmentStatus,
  buildCloudEnvironmentStatusQuery,
  getCloudEnvironmentStatus,
  isCloudEnvironmentStatus,
} from "../../../Types/Cloud/CloudEnvironmentStatus";
import * as DashboardStatus from "../../../../App/FeatureSet/Dashboard/src/Components/AppPlatforms/AppPlatformsEnvironmentStatus";
import { CLOUD_INSTANCE_LIVE_WINDOW_MINUTES } from "../../../../App/FeatureSet/Dashboard/src/Pages/AppPlatforms/Utils/CloudResourceTelemetryScope";
import { CLOUD_FLEET_DEPLOYS_WINDOW_HOURS } from "../../../../App/FeatureSet/Dashboard/src/Pages/AppPlatforms/Utils/CloudFleetSummary";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * APP PLATFORMS AT A GLANCE, IN ONE READ (#12437): what
 * POST /cloud-resource/app-platforms-summary is asked, and what it answers.
 * The windows a request names - each a whole number, the default when left
 * out, refused otherwise - and the answer as written and read back: every
 * count a whole number of at least none, or no answer at all. The
 * environments' tiles are summed from the grouped count, as the strip
 * summed its counts: never more waiting than not connected, and the three
 * statuses adding up to the environments.
 */

const SUMMARY: AppPlatformsSummary = {
  liveWindowMinutes: 15,
  deploysWindowHours: 24,
  environments: 12_437,
  connectedEnvironments: 10_000,
  waitingEnvironments: 437,
  disconnectedEnvironments: 2_000,
  environmentsByProvider: { aws: 9_000, gcp: 3_000, azure: 437 },
  liveInstances: 31_000,
  apps: 25_000,
  runningApps: 24_000,
  deploys: 512,
};

describe("the route and its windows", () => {
  test("is answered beside the cloud resources' CRUD routes", () => {
    expect(APP_PLATFORMS_SUMMARY_ROUTE).toBe("/app-platforms-summary");
  });

  test("a request that names no window counts in the strip's own", () => {
    expect(readAppPlatformsSummaryWindows({})).toEqual({
      liveWindowMinutes: 15,
      deploysWindowHours: 24,
    });
    expect(readAppPlatformsSummaryWindows(undefined)).toEqual({
      liveWindowMinutes: 15,
      deploysWindowHours: 24,
    });
    expect(
      readAppPlatformsSummaryWindows({
        liveWindowMinutes: null,
        deploysWindowHours: null,
      }),
    ).toEqual({ liveWindowMinutes: 15, deploysWindowHours: 24 });
  });

  /*
   * The defaults are the strip's: a script that names no window reads the
   * numbers the Overview draws.
   */
  test("the defaults are the windows the Overview's strip counts in", () => {
    expect(APP_PLATFORMS_SUMMARY_LIVE_WINDOW_MINUTES).toBe(
      CLOUD_INSTANCE_LIVE_WINDOW_MINUTES,
    );
    expect(APP_PLATFORMS_SUMMARY_DEPLOYS_WINDOW_HOURS).toBe(
      CLOUD_FLEET_DEPLOYS_WINDOW_HOURS,
    );
  });

  test("a request may name its own windows, up to a year", () => {
    expect(
      readAppPlatformsSummaryWindows({
        liveWindowMinutes: 60,
        deploysWindowHours: 168,
      }),
    ).toEqual({ liveWindowMinutes: 60, deploysWindowHours: 168 });
    expect(
      readAppPlatformsSummaryWindows({
        liveWindowMinutes: APP_PLATFORMS_SUMMARY_MAX_LIVE_WINDOW_MINUTES,
        deploysWindowHours: APP_PLATFORMS_SUMMARY_MAX_DEPLOYS_WINDOW_HOURS,
      }),
    ).toEqual({
      liveWindowMinutes: 366 * 24 * 60,
      deploysWindowHours: 366 * 24,
    });
    expect(
      readAppPlatformsSummaryWindows({
        liveWindowMinutes: 1,
        deploysWindowHours: 1,
      }),
    ).toEqual({ liveWindowMinutes: 1, deploysWindowHours: 1 });
  });

  test.each([
    ["liveWindowMinutes", 0],
    ["liveWindowMinutes", -15],
    ["liveWindowMinutes", 1.5],
    ["liveWindowMinutes", "15"],
    ["liveWindowMinutes", true],
    ["liveWindowMinutes", [15]],
    ["liveWindowMinutes", APP_PLATFORMS_SUMMARY_MAX_LIVE_WINDOW_MINUTES + 1],
    ["liveWindowMinutes", Number.NaN],
    ["liveWindowMinutes", Number.POSITIVE_INFINITY],
    ["deploysWindowHours", 0],
    ["deploysWindowHours", 2.5],
    ["deploysWindowHours", "24"],
    ["deploysWindowHours", APP_PLATFORMS_SUMMARY_MAX_DEPLOYS_WINDOW_HOURS + 1],
  ])(
    "a request naming %s as %p is refused, never counted in another window",
    (field: string, value: unknown) => {
      let refusal: unknown = null;

      try {
        readAppPlatformsSummaryWindows({ [field]: value });
      } catch (error) {
        refusal = error;
      }

      expect(refusal).toBeInstanceOf(BadDataException);
      expect((refusal as Error).message).toContain(field);
      expect((refusal as Error).message).toContain("whole number");
    },
  );
});

describe("the answer", () => {
  test("is written as it is read back", () => {
    const json: JSONObject = appPlatformsSummaryToJSON(SUMMARY);

    expect(json).toEqual({ ...SUMMARY });
    expect(readAppPlatformsSummary(JSON.parse(JSON.stringify(json)))).toEqual(
      SUMMARY,
    );
  });

  test("never shares its clouds' counts with the summary it was written from", () => {
    const json: JSONObject = appPlatformsSummaryToJSON(SUMMARY);

    (json["environmentsByProvider"] as JSONObject)["aws"] = 1;

    expect(SUMMARY.environmentsByProvider["aws"]).toBe(9_000);
  });

  test("a cloud's count of none is kept, so the answer names every cloud", () => {
    expect(
      readAppPlatformsSummary({
        ...SUMMARY,
        environmentsByProvider: { aws: 0, gcp: 0, azure: 0 },
      })?.environmentsByProvider,
    ).toEqual({ aws: 0, gcp: 0, azure: 0 });
  });

  test.each([
    ["nothing", null],
    ["a page of text", "<html>Sign in to the Wi-Fi</html>"],
    ["a list", [SUMMARY]],
    ["an older server's count", { count: 12 }],
    ["a count left out", { ...SUMMARY, apps: undefined }],
    ["a count as text", { ...SUMMARY, deploys: "512" }],
    ["a negative count", { ...SUMMARY, runningApps: -1 }],
    ["a fraction", { ...SUMMARY, liveInstances: 2.5 }],
    ["no clouds", { ...SUMMARY, environmentsByProvider: undefined }],
    ["clouds as a list", { ...SUMMARY, environmentsByProvider: [9_000] }],
    [
      "a cloud's count as text",
      { ...SUMMARY, environmentsByProvider: { aws: "9000" } },
    ],
    ["a window left out", { ...SUMMARY, liveWindowMinutes: undefined }],
  ])("reads %s as no answer", (_what: string, json: unknown) => {
    expect(readAppPlatformsSummary(json)).toBeNull();
  });
});

describe("the environments' tiles, from what the database counted", () => {
  const PROVIDERS: Array<string> = ["aws", "gcp", "azure"];

  test("every group in the total, the connected ones by their status, each cloud's by its name", () => {
    expect(
      countAppPlatformsEnvironmentGroups({
        groups: [
          { cloudProvider: "aws", otelCollectorStatus: "connected", count: 40 },
          {
            cloudProvider: "aws",
            otelCollectorStatus: "disconnected",
            count: 3,
          },
          { cloudProvider: "aws", otelCollectorStatus: null, count: 2 },
          { cloudProvider: "gcp", otelCollectorStatus: "connected", count: 7 },
          // A cloud the strip does not name: in the total, in no cloud's.
          { cloudProvider: "oci", otelCollectorStatus: "connected", count: 5 },
          // No cloud at all.
          { cloudProvider: null, otelCollectorStatus: null, count: 1 },
          // Case counts: "AWS" is not "aws", as the strip's counts read it.
          { cloudProvider: "AWS", otelCollectorStatus: "Connected", count: 4 },
        ],
        providers: PROVIDERS,
      }),
    ).toEqual({
      total: 62,
      connected: 52,
      byProvider: { aws: 45, gcp: 7, azure: 0 },
    });
  });

  test("no groups is no environments, and every cloud is named with none", () => {
    expect(
      countAppPlatformsEnvironmentGroups({ groups: [], providers: PROVIDERS }),
    ).toEqual({
      total: 0,
      connected: 0,
      byProvider: { aws: 0, gcp: 0, azure: 0 },
    });
  });

  test("a count that is not one counts as none", () => {
    expect(
      countAppPlatformsEnvironmentGroups({
        groups: [
          {
            cloudProvider: "aws",
            otelCollectorStatus: "connected",
            count: Number.NaN,
          },
          { cloudProvider: "aws", otelCollectorStatus: "connected", count: 2 },
        ],
        providers: PROVIDERS,
      }),
    ).toEqual({
      total: 2,
      connected: 2,
      byProvider: { aws: 2, gcp: 0, azure: 0 },
    });
  });

  test("the waiting are never more than the environments not connected, and the three add up", () => {
    expect(
      summarizeAppPlatformsEnvironments({
        total: 10,
        connected: 6,
        waiting: 1,
        byProvider: { aws: 10 },
      }),
    ).toEqual({
      environments: 10,
      connectedEnvironments: 6,
      waitingEnvironments: 1,
      disconnectedEnvironments: 3,
      environmentsByProvider: { aws: 10 },
    });

    // Read apart, a connected environment not yet seen is not waiting.
    expect(
      summarizeAppPlatformsEnvironments({
        total: 2,
        connected: 2,
        waiting: 1,
        byProvider: {},
      }),
    ).toMatchObject({
      waitingEnvironments: 0,
      disconnectedEnvironments: 0,
    });

    // Never more connected than there are environments.
    expect(
      summarizeAppPlatformsEnvironments({
        total: 3,
        connected: 5,
        waiting: 0,
        byProvider: {},
      }),
    ).toMatchObject({
      environments: 3,
      connectedEnvironments: 3,
      disconnectedEnvironments: 0,
    });

    expect(
      summarizeAppPlatformsEnvironments({
        total: -1,
        connected: -1,
        waiting: -1,
        byProvider: { aws: -4 },
      }),
    ).toEqual({
      environments: 0,
      connectedEnvironments: 0,
      waitingEnvironments: 0,
      disconnectedEnvironments: 0,
      environmentsByProvider: { aws: 0 },
    });
  });
});

/*
 * Whether an environment reports is one rule (#9751), now Common's so the
 * server counts by it: All Environments' list and chip read the very same
 * functions through the Dashboard's module.
 */
describe("the environments' status rule", () => {
  test("the Dashboard hands on Common's rule, not a copy of it", () => {
    expect(DashboardStatus.CloudEnvironmentStatus).toBe(CloudEnvironmentStatus);
    expect(DashboardStatus.buildCloudEnvironmentStatusQuery).toBe(
      buildCloudEnvironmentStatusQuery,
    );
    expect(DashboardStatus.getCloudEnvironmentStatus).toBe(
      getCloudEnvironmentStatus,
    );
    expect(DashboardStatus.isCloudEnvironmentStatus).toBe(
      isCloudEnvironmentStatus,
    );
  });

  test("splits every environment between the three statuses", () => {
    expect(
      getCloudEnvironmentStatus({
        otelCollectorStatus: "connected",
        lastSeenAt: null,
      }),
    ).toBe(CloudEnvironmentStatus.Connected);
    expect(
      getCloudEnvironmentStatus({
        otelCollectorStatus: "disconnected",
        lastSeenAt: new Date(),
      }),
    ).toBe(CloudEnvironmentStatus.Disconnected);
    expect(
      getCloudEnvironmentStatus({
        otelCollectorStatus: null,
        lastSeenAt: null,
      }),
    ).toBe(CloudEnvironmentStatus.Waiting);
    expect(isCloudEnvironmentStatus("waiting")).toBe(true);
    expect(isCloudEnvironmentStatus("paused")).toBe(false);
  });
});
