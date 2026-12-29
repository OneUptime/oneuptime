import { describe, expect, test } from "@jest/globals";
import {
  DEFAULT_SELF_MONITORING_SETTINGS,
  readSelfMonitoringFromAnswer,
  readSelfMonitoringSettings,
  readSelfMonitoringStatus,
  SELF_MONITORING_PROBE_ANSWER_FIELD,
  SelfMonitoringSettings,
  SelfMonitoringStatus,
  toSelfMonitoringProbeAnswer,
  toSelfMonitoringSettingsJSON,
} from "../../../Types/SelfMonitoring/SelfMonitoring";

/*
 * WHAT THE SERVER, THE GLOBAL PROBES AND THE ADMIN DASHBOARD SHARE ABOUT
 * MONITOR THIS ONEUPTIME (#12833): the settings the server keeps, what a
 * global probe's /alive answer tells it, and what the page shows. Each is
 * read defensively: what is missing or of another shape reads as off, or
 * none - never as on.
 */

const PROJECT_ID: string = "8a9b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const KEY_ID: string = "1b2c3d4e-5f6a-4b7c-8d9e-0f1a2b3c4d5e";
const MONITOR_ID: string = "2c3d4e5f-6a7b-4c8d-9e0f-1a2b3c4d5e6f";

describe("the settings the server keeps", () => {
  test("nothing kept, or a value of another shape, reads as off with nothing made", () => {
    for (const value of [null, undefined, "on", 1, true, [], [{}]]) {
      expect(readSelfMonitoringSettings(value)).toEqual(
        DEFAULT_SELF_MONITORING_SETTINGS,
      );
    }
  });

  test("on only when enabled is true itself, not a truthy value", () => {
    for (const enabled of ["true", 1, "yes", {}]) {
      expect(readSelfMonitoringSettings({ enabled }).enabled).toBe(false);
    }

    expect(readSelfMonitoringSettings({ enabled: true }).enabled).toBe(true);
  });

  test("ids are trimmed, blank ones read as none, and a monitor listed twice once", () => {
    const settings: SelfMonitoringSettings = readSelfMonitoringSettings({
      enabled: true,
      projectId: `  ${PROJECT_ID} `,
      telemetryIngestionKeyId: "   ",
      dashboardId: 42,
      monitorIds: [MONITOR_ID, ` ${MONITOR_ID}`, "", null, 7],
      changedAt: "2026-12-04T10:00:00.000Z",
      changedByUserId: null,
    });

    expect(settings).toEqual({
      enabled: true,
      projectId: PROJECT_ID,
      telemetryIngestionKeyId: null,
      dashboardId: null,
      monitorIds: [MONITOR_ID],
      changedAt: "2026-12-04T10:00:00.000Z",
      changedByUserId: null,
    });
  });

  test("read back as they were written", () => {
    const settings: SelfMonitoringSettings = {
      enabled: true,
      projectId: PROJECT_ID,
      telemetryIngestionKeyId: KEY_ID,
      dashboardId: null,
      monitorIds: [MONITOR_ID],
      changedAt: "2026-12-04T10:00:00.000Z",
      changedByUserId: PROJECT_ID,
    };

    expect(
      readSelfMonitoringSettings(toSelfMonitoringSettingsJSON(settings)),
    ).toEqual(settings);
  });

  test("the defaults are never shared, so a change to one read is never another's", () => {
    const first: SelfMonitoringSettings = readSelfMonitoringSettings(null);
    first.monitorIds.push(MONITOR_ID);

    expect(readSelfMonitoringSettings(null).monitorIds).toEqual([]);
    expect(DEFAULT_SELF_MONITORING_SETTINGS.monitorIds).toEqual([]);
  });
});

describe("what a global probe's /alive answer tells it", () => {
  test("the key it is told is the key it reads", () => {
    expect(
      readSelfMonitoringFromAnswer({
        pendingWork: false,
        ...toSelfMonitoringProbeAnswer("the-key"),
      }),
    ).toBe("the-key");
  });

  test("an answer from a server older than #12833, or of another shape, tells it nothing", () => {
    for (const answer of [
      null,
      undefined,
      "selfMonitoring",
      [],
      {},
      { [SELF_MONITORING_PROBE_ANSWER_FIELD]: null },
      { [SELF_MONITORING_PROBE_ANSWER_FIELD]: "the-key" },
      { [SELF_MONITORING_PROBE_ANSWER_FIELD]: ["the-key"] },
      { [SELF_MONITORING_PROBE_ANSWER_FIELD]: { ingestionKey: "  " } },
      { [SELF_MONITORING_PROBE_ANSWER_FIELD]: { ingestionKey: 42 } },
    ]) {
      expect(readSelfMonitoringFromAnswer(answer)).toBeNull();
    }
  });
});

describe("what Settings > Monitor This OneUptime shows", () => {
  test("an answer it cannot read shows it off, with nothing made and no heartbeat", () => {
    for (const answer of [null, "status", [], {}]) {
      const status: SelfMonitoringStatus = readSelfMonitoringStatus(answer);

      expect(status.enabled).toBe(false);
      expect(status.project).toBeNull();
      expect(status.monitors).toEqual([]);
      expect(status.services).toEqual([]);
      expect(status.isIngestionKeyUsable).toBe(false);
      expect(status.heartbeat).toEqual({
        host: null,
        lastSentAt: null,
        lastAnswered: null,
        lastStatusCode: null,
      });
    }
  });

  test("what it made, its services and its heartbeat, as the App answers them", () => {
    const status: SelfMonitoringStatus = readSelfMonitoringStatus({
      isAvailable: true,
      enabled: true,
      changedAt: "2026-12-04T10:00:00.000Z",
      changedBy: "Ada Admin",
      project: { id: PROJECT_ID, name: "OneUptime (this instance)" },
      dashboard: { id: KEY_ID },
      monitors: [
        { id: MONITOR_ID, name: "OneUptimeHighErrorRate" },
        { name: "no id" },
        null,
      ],
      ingestionKey: { id: KEY_ID, name: "OneUptime (this instance)" },
      isIngestionKeyUsable: true,
      services: [
        { name: "app", lastSeenAt: "2026-12-04T10:01:00.000Z" },
        { name: "probe" },
        { lastSeenAt: "2026-12-04T10:01:00.000Z" },
      ],
      isEnvironmentEndpointSet: false,
      isTelemetryIngestionDisabled: false,
      heartbeat: {
        host: "oneuptime.com",
        lastSentAt: "2026-12-04T10:00:30.000Z",
        lastAnswered: false,
        lastStatusCode: 401,
      },
    });

    expect(status).toEqual({
      isAvailable: true,
      enabled: true,
      changedAt: "2026-12-04T10:00:00.000Z",
      changedBy: "Ada Admin",
      project: { id: PROJECT_ID, name: "OneUptime (this instance)" },
      // A record with no name is shown by its id.
      dashboard: { id: KEY_ID, name: KEY_ID },
      monitors: [{ id: MONITOR_ID, name: "OneUptimeHighErrorRate" }],
      ingestionKey: { id: KEY_ID, name: "OneUptime (this instance)" },
      isIngestionKeyUsable: true,
      services: [
        { name: "app", lastSeenAt: "2026-12-04T10:01:00.000Z" },
        { name: "probe", lastSeenAt: null },
      ],
      isEnvironmentEndpointSet: false,
      isTelemetryIngestionDisabled: false,
      heartbeat: {
        host: "oneuptime.com",
        lastSentAt: "2026-12-04T10:00:30.000Z",
        lastAnswered: false,
        lastStatusCode: 401,
      },
    });
  });
});
