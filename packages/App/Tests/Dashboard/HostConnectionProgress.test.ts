import {
  HOST_ANDROID_CONNECTION_HELP_TEXT,
  HOST_CONNECTION_HELP_AFTER_MS,
  HOST_CONNECTION_HELP_TEXT,
  HOST_CONNECTION_STAGE_SENTENCES,
  HOST_FIRST_DATA_HELP_AFTER_MS,
  HOST_FIRST_DATA_HELP_TEXT,
  HostConnectionFields,
  HostConnectionStage,
  getHostConnectionErrorSummary,
  getHostConnectionStage,
  hasHostReportedSinceRegistering,
  shouldOfferHostConnectionHelp,
} from "../../FeatureSet/Dashboard/src/Components/HostCollector/HostConnectionProgress";
import { HOST_COLLECTOR_SILENT_AFTER_MS } from "../../FeatureSet/Dashboard/src/Components/HostCollector/HostCollectorStatus";
import {
  HOST_COLLECTOR_EXPORTER_ENDPOINT,
  HOST_COLLECTOR_OTLP_PATH,
  HOST_COLLECTOR_URL_REFERENCE,
  HostCollectorConfigStatus,
  HostCollectorOsType,
} from "Common/Types/HostCollector/HostCollector";
import { getHostCollectorDefaultConfig } from "Common/Utils/HostCollector/HostCollectorDefaultConfig";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Where a host being added stands, as the Add Host guide's last step says
 * it: waiting for it, connected (its collector registered), reporting (its
 * first data arrived since), or held back by what its collector says - and
 * when the step says what to check.
 */

const REGISTERED_AT: Date = new Date("2026-12-03T10:00:00.000Z");
const NOW: Date = new Date("2026-12-03T10:01:00.000Z");

function managedHost(
  fields: Partial<HostConnectionFields> = {},
): HostConnectionFields {
  return {
    collectorInstanceUid: "0190a1c2-77d4-7c11-8a3e-5b1f00000101",
    collectorRegisteredAt: REGISTERED_AT,
    collectorLastContactAt: REGISTERED_AT,
    collectorConfigStatus: HostCollectorConfigStatus.Waiting,
    isCollectorHealthy: null,
    lastSeenAt: null,
    ...fields,
  };
}

function secondsAfterRegistering(seconds: number): Date {
  return new Date(REGISTERED_AT.getTime() + seconds * 1000);
}

describe("where a host being added stands", () => {
  test("no host yet: waiting", () => {
    expect(getHostConnectionStage(null, NOW)).toBe(HostConnectionStage.Waiting);
    expect(getHostConnectionStage(undefined, NOW)).toBe(
      HostConnectionStage.Waiting,
    );
  });

  test("registered, nothing sent yet: connected", () => {
    expect(getHostConnectionStage(managedHost(), NOW)).toBe(
      HostConnectionStage.Connected,
    );
  });

  test("its first data since it registered: reporting", () => {
    expect(
      getHostConnectionStage(
        managedHost({ lastSeenAt: secondsAfterRegistering(40) }),
        NOW,
      ),
    ).toBe(HostConnectionStage.Reporting);
    // The same moment counts: both are the server's clock.
    expect(
      getHostConnectionStage(
        managedHost({ lastSeenAt: secondsAfterRegistering(0) }),
        NOW,
      ),
    ).toBe(HostConnectionStage.Reporting);
  });

  test("installed again, or handed over: data from before it registered does not count", () => {
    const host: HostConnectionFields = managedHost({
      lastSeenAt: secondsAfterRegistering(-1),
    });

    expect(hasHostReportedSinceRegistering(host)).toBe(false);
    expect(getHostConnectionStage(host, NOW)).toBe(
      HostConnectionStage.Connected,
    );
  });

  test("times as the API sends them, as text, read the same", () => {
    expect(
      getHostConnectionStage(
        managedHost({
          collectorRegisteredAt: REGISTERED_AT.toISOString(),
          lastSeenAt: secondsAfterRegistering(30).toISOString(),
          collectorLastContactAt: REGISTERED_AT.toISOString(),
        }),
        NOW,
      ),
    ).toBe(HostConnectionStage.Reporting);
  });

  test("a time it cannot read is no data", () => {
    expect(
      hasHostReportedSinceRegistering(
        managedHost({ lastSeenAt: "not a date" }),
      ),
    ).toBe(false);
    expect(
      hasHostReportedSinceRegistering(
        managedHost({
          collectorRegisteredAt: "not a date",
          lastSeenAt: secondsAfterRegistering(30),
        }),
      ),
    ).toBe(false);
    expect(
      hasHostReportedSinceRegistering(
        managedHost({
          collectorRegisteredAt: null,
          lastSeenAt: secondsAfterRegistering(30),
        }),
      ),
    ).toBe(false);
  });

  test("the config OneUptime sent did not start: that, even while the host sends what the last config that worked collects", () => {
    expect(
      getHostConnectionStage(
        managedHost({
          collectorConfigStatus: HostCollectorConfigStatus.Failed,
        }),
        NOW,
      ),
    ).toBe(HostConnectionStage.ConfigFailed);
    expect(
      getHostConnectionStage(
        managedHost({
          collectorConfigStatus: HostCollectorConfigStatus.Failed,
          lastSeenAt: secondsAfterRegistering(30),
        }),
        NOW,
      ),
    ).toBe(HostConnectionStage.ConfigFailed);
  });

  test("running its config, and the collector reports an error: a collector error", () => {
    expect(
      getHostConnectionStage(
        managedHost({
          collectorConfigStatus: HostCollectorConfigStatus.Applied,
          isCollectorHealthy: false,
          collectorHealthError: "exporter failed",
        }),
        NOW,
      ),
    ).toBe(HostConnectionStage.CollectorError);
  });

  test("a health report from before its config started is not a collector error", () => {
    /*
     * The collector it replaced said "The collector service stopped." as
     * it went: until the new one runs its config, that is not about it.
     */
    for (const status of [
      HostCollectorConfigStatus.Waiting,
      HostCollectorConfigStatus.Applying,
    ]) {
      expect(
        getHostConnectionStage(
          managedHost({
            collectorConfigStatus: status,
            isCollectorHealthy: false,
            collectorHealthError: "The collector service stopped.",
          }),
          NOW,
        ),
      ).toBe(HostConnectionStage.Connected);
    }
  });

  test("running its config, healthy: connected until its data arrives, then reporting", () => {
    const running: Partial<HostConnectionFields> = {
      collectorConfigStatus: HostCollectorConfigStatus.Applied,
      isCollectorHealthy: true,
    };

    expect(getHostConnectionStage(managedHost(running), NOW)).toBe(
      HostConnectionStage.Connected,
    );
    expect(
      getHostConnectionStage(
        managedHost({ ...running, lastSeenAt: secondsAfterRegistering(45) }),
        NOW,
      ),
    ).toBe(HostConnectionStage.Reporting);
  });

  test("a collector silent for long reads by its data, never as a problem it did not report", () => {
    const later: Date = new Date(
      REGISTERED_AT.getTime() + HOST_COLLECTOR_SILENT_AFTER_MS + 1000,
    );

    expect(getHostConnectionStage(managedHost(), later)).toBe(
      HostConnectionStage.Connected,
    );
  });
});

describe("when the step says what to check", () => {
  test("no host after five minutes", () => {
    expect(HOST_CONNECTION_HELP_AFTER_MS).toBe(5 * 60 * 1000);
    expect(
      shouldOfferHostConnectionHelp({
        stage: HostConnectionStage.Waiting,
        forMs: HOST_CONNECTION_HELP_AFTER_MS - 1,
      }),
    ).toBe(false);
    expect(
      shouldOfferHostConnectionHelp({
        stage: HostConnectionStage.Waiting,
        forMs: HOST_CONNECTION_HELP_AFTER_MS,
      }),
    ).toBe(true);
  });

  test("connected, and no data three minutes later", () => {
    expect(HOST_FIRST_DATA_HELP_AFTER_MS).toBe(3 * 60 * 1000);
    expect(
      shouldOfferHostConnectionHelp({
        stage: HostConnectionStage.Connected,
        forMs: HOST_FIRST_DATA_HELP_AFTER_MS - 1,
      }),
    ).toBe(false);
    expect(
      shouldOfferHostConnectionHelp({
        stage: HostConnectionStage.Connected,
        forMs: HOST_FIRST_DATA_HELP_AFTER_MS,
      }),
    ).toBe(true);
  });

  test("never once its data is in, or while its collector says why it is not", () => {
    for (const stage of [
      HostConnectionStage.Reporting,
      HostConnectionStage.ConfigFailed,
      HostConnectionStage.CollectorError,
    ]) {
      expect(
        shouldOfferHostConnectionHelp({
          stage: stage,
          forMs: 24 * 60 * 60 * 1000,
        }),
      ).toBe(false);
    }
  });
});

describe("why its collector may never report, in one line", () => {
  test("the line of a failed start that says what went wrong", () => {
    expect(
      getHostConnectionErrorSummary(
        managedHost({
          collectorConfigStatus: HostCollectorConfigStatus.Failed,
          collectorConfigError:
            'collector exited\nError: cannot start pipelines: failed to start "journald" receiver: permission denied\n2026/12/03 10:00:01 collector server run finished with error',
        }),
        NOW,
      ),
    ).toBe(
      'cannot start pipelines: failed to start "journald" receiver: permission denied',
    );
  });

  test("the error a running collector reports", () => {
    expect(
      getHostConnectionErrorSummary(
        managedHost({
          collectorConfigStatus: HostCollectorConfigStatus.Applied,
          isCollectorHealthy: false,
          collectorHealthError:
            "Post https://oneuptime.example.com/otlp/v1/metrics: dial tcp: i/o timeout",
        }),
        NOW,
      ),
    ).toBe(
      "Post https://oneuptime.example.com/otlp/v1/metrics: dial tcp: i/o timeout",
    );
  });

  test("nothing for a host that is fine, or none at all", () => {
    expect(getHostConnectionErrorSummary(managedHost(), NOW)).toBeNull();
    expect(getHostConnectionErrorSummary(null, NOW)).toBeNull();
    // Failed, but the reason has not been read yet.
    expect(
      getHostConnectionErrorSummary(
        managedHost({
          collectorConfigStatus: HostCollectorConfigStatus.Failed,
          collectorConfigError: null,
        }),
        NOW,
      ),
    ).toBeNull();
  });
});

describe("what the step says", () => {
  const EN_JSON: Record<string, string> = JSON.parse(
    fs.readFileSync(
      path.join(
        __dirname,
        "..",
        "..",
        "FeatureSet",
        "Dashboard",
        "src",
        "Locales",
        "en.json",
      ),
      "utf8",
    ),
  ) as Record<string, string>;

  test("every stage after waiting names the host, and is a key of the Dashboard's", () => {
    expect(Object.keys(HOST_CONNECTION_STAGE_SENTENCES).sort()).toEqual(
      [
        HostConnectionStage.CollectorError,
        HostConnectionStage.ConfigFailed,
        HostConnectionStage.Connected,
        HostConnectionStage.Reporting,
      ].sort(),
    );

    for (const sentence of Object.values(HOST_CONNECTION_STAGE_SENTENCES)) {
      expect(sentence.startsWith("{{host}} ")).toBe(true);
      expect(EN_JSON[sentence]).toBe(sentence);
    }
  });

  test("the help ends where the command that reads the log goes, and the first-data help names the address to let through", () => {
    for (const text of [HOST_CONNECTION_HELP_TEXT, HOST_FIRST_DATA_HELP_TEXT]) {
      expect(text.endsWith(":")).toBe(true);
      expect(EN_JSON[text]).toBe(text);
    }
    expect(HOST_FIRST_DATA_HELP_TEXT).toContain("{{address}}");
    expect(HOST_CONNECTION_HELP_TEXT).not.toContain("{{");
  });

  test("the address it names is where every config OneUptime sends exports to", () => {
    expect(HOST_COLLECTOR_OTLP_PATH).toBe("/otlp");
    expect(HOST_COLLECTOR_EXPORTER_ENDPOINT).toBe(
      `${HOST_COLLECTOR_URL_REFERENCE}${HOST_COLLECTOR_OTLP_PATH}`,
    );

    for (const osType of [
      HostCollectorOsType.Linux,
      HostCollectorOsType.Windows,
      HostCollectorOsType.MacOS,
    ]) {
      expect(getHostCollectorDefaultConfig(osType)).toContain(
        `endpoint: ${HOST_COLLECTOR_EXPORTER_ENDPOINT}`,
      );
    }
  });

  test("an Android device has no OpAMP collector: reporting once lastSeenAt arrives, and its help names the OTLP address", () => {
    const reportingAndroid: HostConnectionFields = {
      osType: "android",
      collectorRegisteredAt: null,
      lastSeenAt: NOW,
    };
    expect(hasHostReportedSinceRegistering(reportingAndroid)).toBe(true);
    expect(getHostConnectionStage(reportingAndroid, NOW)).toBe(
      HostConnectionStage.Reporting,
    );

    const pendingAndroid: HostConnectionFields = {
      osType: "android",
      collectorRegisteredAt: null,
      lastSeenAt: null,
    };
    expect(hasHostReportedSinceRegistering(pendingAndroid)).toBe(false);
    expect(getHostConnectionStage(pendingAndroid, NOW)).toBe(
      HostConnectionStage.Connected,
    );

    expect(HOST_ANDROID_CONNECTION_HELP_TEXT).toContain("{{address}}");
    expect(EN_JSON[HOST_ANDROID_CONNECTION_HELP_TEXT]).toBe(
      HOST_ANDROID_CONNECTION_HELP_TEXT,
    );
  });
});
