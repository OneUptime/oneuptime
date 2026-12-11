/*
 * PasswordHash has a known, pre-existing TS5.9 compile failure under
 * ts-jest (Buffer vs BinaryLike) that breaks every suite whose import
 * graph reaches it. Nothing here touches password hashing.
 */
jest.mock("Common/Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: class PasswordHashStub {},
  };
});

import OtelLogsIngestService from "../../FeatureSet/Telemetry/Services/OtelLogsIngestService";
import OtelMetricsIngestService from "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService";
import FluentLogsIngestService from "../../FeatureSet/Telemetry/Services/FluentLogsIngestService";
import SyslogIngestService from "../../FeatureSet/Telemetry/Services/SyslogIngestService";
import SecurityEventsIngestService from "../../FeatureSet/Telemetry/Services/SecurityEventsIngestService";
import LogDropFilterService from "../../FeatureSet/Telemetry/Services/LogDropFilterService";
import LogScrubRuleService from "../../FeatureSet/Telemetry/Services/LogScrubRuleService";
import LogPipelineService from "../../FeatureSet/Telemetry/Services/LogPipelineService";
import MetricPipelineRuleService from "../../FeatureSet/Telemetry/Services/MetricPipelineRuleService";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "Common/Server/Services/OpenTelemetryIngestService";
import NetworkDeviceService from "Common/Server/Services/NetworkDeviceService";
import SyslogDeviceMatcher from "Common/Server/Utils/Syslog/SyslogDeviceMatcher";
import ThreatIntelEnricher from "Common/Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelEnricher";
import RealTimeDetections from "Common/Server/Utils/SecurityEvent/RealTime/RealTimeDetections";
import TelemetryUtil from "Common/Server/Utils/Telemetry/Telemetry";
import TelemetryFanInWriter from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import TelemetryIngestionBudgetBatchMeter from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetBatchMeter";
import TelemetryUsageIngestTracker from "Common/Server/Utils/TelemetryUsage/TelemetryUsageIngestTracker";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * End-to-end regression tests verifying that every telemetry ingest service
 * feeds the exact billable ClickHouse row bytes (matching
 * TelemetryUsageIngestTracker.estimateBillableRowsBytes — the exact formula
 * TelemetryUsageBillingService bills by) into
 * req.telemetryIngestionBudgetMeter:
 *
 *   - OTLP Metrics with shared bulky host resource attributes (host.ip,
 *     host.mac) stamped across many datapoints expand 5x-50x vs wire bytes,
 *     and the budget meter records the exact expanded ClickHouse bytes.
 *   - OTLP Logs with drop filters count ONLY kept rows, and a batch where
 *     all logs are dropped settles to 0 stored bytes.
 *   - Syslog, Fluent Logs, and Security Events each record their exact
 *     stored ClickHouse row bytes on the batch meter.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const HOST_ID: ObjectID = ObjectID.generate();
const SERVICE_ID: ObjectID = ObjectID.generate();
const TIME_NANO: string = `${Date.UTC(2026, 10, 9, 12, 0, 0, 0)}000000`;

const AUTO_DISCOVERY_NULL_METHODS: Array<string> = [
  "autoDiscoverKubernetesCluster",
  "autoDiscoverDockerHost",
  "autoDiscoverPodmanHost",
  "autoDiscoverProxmoxCluster",
  "autoDiscoverVMwareVCenter",
  "autoDiscoverCephCluster",
  "autoDiscoverStorageArray",
  "autoDiscoverDockerSwarmCluster",
  "autoDiscoverOpenStackCloud",
  "autoDiscoverXcpNgPool",
  "autoDiscoverIoTFleet",
  "autoDiscoverHost",
  "autoDiscoverServerless",
  "autoDiscoverCloudResource",
  "autoDiscoverRum",
  "autoDiscoverDatabaseServer",
];

afterEach(() => {
  jest.restoreAllMocks();
  SyslogDeviceMatcher.clearCaches();
});

describe("OtelMetricsIngestService stored bytes budget metering", () => {
  test("measures the full ClickHouse denormalized row bytes matching TelemetryUsageIngestTracker (multi-NIC host expansion)", async () => {
    const capturedRows: Array<JSONObject> = [];
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const service: Record<string, any> =
      OtelMetricsIngestService as unknown as {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        [key: string]: any;
      };

    for (const method of AUTO_DISCOVERY_NULL_METHODS) {
      if (typeof service[method] === "function") {
        jest.spyOn(service, method).mockResolvedValue(null);
      }
    }

    jest.spyOn(service, "resolveTelemetryResource").mockResolvedValue({
      serviceName: "host/srv03",
      primaryEntityId: HOST_ID,
      primaryEntityType: ServiceType.Host,
      dataRententionInDays: 15,
      serviceRetentionConfig: null,
      serviceRetentionInDays: null,
      projectRetentionConfig: null,
      projectRetentionInDays: 15,
    });
    jest
      .spyOn(MetricPipelineRuleService, "loadRules")
      .mockResolvedValue(null as never);
    jest
      .spyOn(TelemetryUtil, "indexMetricNameServiceNameMap")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(service, "submitMetricsBuffer")
      .mockImplementation((...args: Array<unknown>): Promise<void> => {
        const rows: Array<JSONObject> = args[0] as Array<JSONObject>;
        capturedRows.push(...rows.splice(0, rows.length));
        return Promise.resolve();
      });

    const hostIps: Array<JSONObject> = Array.from(
      { length: 60 },
      (_v: unknown, idx: number): JSONObject => {
        return {
          stringValue: `fe80::250:56ff:fe80:${idx.toString(16).padStart(4, "0")}`,
        };
      },
    );
    const hostMacs: Array<JSONObject> = Array.from(
      { length: 60 },
      (_v: unknown, idx: number): JSONObject => {
        return {
          stringValue: `00:50:56:80:${Math.floor(idx / 16)
            .toString(16)
            .padStart(2, "0")}:${(idx % 16).toString(16).padStart(2, "0")}`,
        };
      },
    );

    const body: JSONObject = {
      resourceMetrics: [
        {
          resource: {
            attributes: [
              { key: "host.name", value: { stringValue: "srv03" } },
              {
                key: "host.ip",
                value: { arrayValue: { values: hostIps } },
              },
              {
                key: "host.mac",
                value: { arrayValue: { values: hostMacs } },
              },
            ],
          },
          scopeMetrics: [
            {
              scope: { name: "hostmetricsreceiver" },
              metrics: Array.from(
                { length: 25 },
                (_v: unknown, idx: number): JSONObject => {
                  return {
                    name: `system.metric.${idx}`,
                    gauge: {
                      dataPoints: [
                        {
                          timeUnixNano: TIME_NANO,
                          asDouble: idx * 1.5,
                          attributes: [],
                        },
                      ],
                    },
                  };
                },
              ),
            },
          ],
        },
      ],
    };

    const wireBytes: number = Buffer.byteLength(JSON.stringify(body), "utf8");
    const meter: TelemetryIngestionBudgetBatchMeter =
      new TelemetryIngestionBudgetBatchMeter();

    await OtelMetricsIngestService.processMetricsFromQueue({
      projectId: PROJECT_ID,
      body: body,
      headers: {},
      telemetryIngestionBudgetMeter: meter,
    } as unknown as TelemetryRequest);

    expect(capturedRows.length).toBeGreaterThanOrEqual(25);
    expect(meter.hasStoredBytesMeasurement()).toBe(true);

    const billedBytes: number =
      TelemetryUsageIngestTracker.estimateBillableRowsBytes({
        tableName: AnalyticsTableName.Metric,
        rows: capturedRows,
      });

    // Budget meter matches billed ClickHouse row bytes byte-for-byte.
    expect(meter.getTotalStoredBytes()).toBe(billedBytes);
    // And captures the dramatic expansion over incoming OTLP wire bytes.
    expect(meter.getTotalStoredBytes()).toBeGreaterThan(wireBytes * 5);
  });
});

describe("OtelLogsIngestService stored bytes budget metering with drop filters", () => {
  function setupLogIngestMocks(): Array<JSONObject> {
    const capturedRows: Array<JSONObject> = [];
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const service: Record<string, any> = OtelLogsIngestService as unknown as {
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      [key: string]: any;
    };

    for (const method of AUTO_DISCOVERY_NULL_METHODS) {
      if (typeof service[method] === "function") {
        jest.spyOn(service, method).mockResolvedValue(null);
      }
    }

    jest.spyOn(service, "resolveTelemetryResource").mockResolvedValue({
      serviceName: "api",
      primaryEntityId: SERVICE_ID,
      primaryEntityType: ServiceType.OpenTelemetry,
      dataRententionInDays: 15,
      serviceRetentionConfig: null,
      serviceRetentionInDays: null,
      projectRetentionConfig: null,
      projectRetentionInDays: 15,
    });
    jest
      .spyOn(service, "submitLogsBuffer")
      .mockImplementation((...args: Array<unknown>): Promise<void> => {
        const rows: Array<JSONObject> = args[0] as Array<JSONObject>;
        capturedRows.push(...rows.splice(0, rows.length));
        return Promise.resolve();
      });
    jest
      .spyOn(service, "submitExceptionsBuffer")
      .mockImplementation((...args: Array<unknown>): Promise<void> => {
        const rows: Array<JSONObject> = args[0] as Array<JSONObject>;
        rows.splice(0, rows.length);
        return Promise.resolve();
      });
    jest.spyOn(LogDropFilterService, "loadDropFilters").mockResolvedValue([]);
    jest
      .spyOn(LogScrubRuleService, "loadScrubRules")
      .mockResolvedValue([] as never);
    jest
      .spyOn(LogPipelineService, "loadPipelines")
      .mockResolvedValue([] as never);

    return capturedRows;
  }

  test("counts only non-dropped log rows and matches billed ClickHouse bytes", async () => {
    const capturedRows: Array<JSONObject> = setupLogIngestMocks();
    jest
      .spyOn(LogDropFilterService, "loadDropFilters")
      .mockResolvedValue([{} as never]);
    jest
      .spyOn(LogDropFilterService, "shouldDropLog")
      .mockImplementation((row: JSONObject): boolean => {
        return row["body"] === "noisy debug line";
      });

    const meter: TelemetryIngestionBudgetBatchMeter =
      new TelemetryIngestionBudgetBatchMeter();

    await OtelLogsIngestService.processLogsFromQueue({
      projectId: PROJECT_ID,
      body: {
        resourceLogs: [
          {
            resource: {
              attributes: [
                { key: "service.name", value: { stringValue: "api" } },
              ],
            },
            scopeLogs: [
              {
                scope: { name: "app" },
                logRecords: [
                  {
                    timeUnixNano: TIME_NANO,
                    severityNumber: 5,
                    body: { stringValue: "noisy debug line" },
                    attributes: [],
                  },
                  {
                    timeUnixNano: TIME_NANO,
                    severityNumber: 17,
                    body: { stringValue: "payment failed" },
                    attributes: [],
                  },
                ],
              },
            ],
          },
        ],
      },
      headers: {},
      telemetryIngestionBudgetMeter: meter,
    } as unknown as TelemetryRequest);

    expect(capturedRows).toHaveLength(1);
    expect(meter.hasStoredBytesMeasurement()).toBe(true);
    expect(meter.getTotalStoredBytes()).toBe(
      TelemetryUsageIngestTracker.estimateBillableRowsBytes({
        tableName: AnalyticsTableName.Log,
        rows: capturedRows,
      }),
    );
  });

  test("records 0 stored bytes when a drop filter drops every log in the batch", async () => {
    const capturedRows: Array<JSONObject> = setupLogIngestMocks();
    jest
      .spyOn(LogDropFilterService, "loadDropFilters")
      .mockResolvedValue([{} as never]);
    jest.spyOn(LogDropFilterService, "shouldDropLog").mockReturnValue(true);

    const meter: TelemetryIngestionBudgetBatchMeter =
      new TelemetryIngestionBudgetBatchMeter();

    await OtelLogsIngestService.processLogsFromQueue({
      projectId: PROJECT_ID,
      body: {
        resourceLogs: [
          {
            resource: {
              attributes: [
                { key: "service.name", value: { stringValue: "api" } },
              ],
            },
            scopeLogs: [
              {
                scope: { name: "app" },
                logRecords: [
                  {
                    timeUnixNano: TIME_NANO,
                    severityNumber: 5,
                    body: { stringValue: "dropped" },
                    attributes: [],
                  },
                ],
              },
            ],
          },
        ],
      },
      headers: {},
      telemetryIngestionBudgetMeter: meter,
    } as unknown as TelemetryRequest);

    expect(capturedRows).toHaveLength(0);
    expect(meter.hasStoredBytesMeasurement()).toBe(true);
    expect(meter.getTotalStoredBytes()).toBe(0);
  });
});

describe("Syslog, Fluent Logs, and Security Events stored bytes metering", () => {
  test("Syslog, Fluent Logs, and Security Events each record exact billable ClickHouse row bytes", async () => {
    const submittedByTable: Map<string, Array<JSONObject>> = new Map();

    jest.spyOn(NetworkDeviceService, "findBy").mockResolvedValue([] as never);
    jest
      .spyOn(OTelIngestService, "telemetryServiceFromName")
      .mockResolvedValue({
        serviceName: "svc",
        primaryEntityId: SERVICE_ID,
        primaryEntityType: ServiceType.OpenTelemetry,
        dataRententionInDays: 30,
        serviceRetentionConfig: null,
        serviceRetentionInDays: 30,
        projectRetentionConfig: null,
        projectRetentionInDays: 15,
      } as TelemetryServiceMetadata);
    jest
      .spyOn(LogPipelineService, "loadPipelines")
      .mockResolvedValue([] as never);
    jest
      .spyOn(LogDropFilterService, "loadDropFilters")
      .mockResolvedValue([] as never);
    jest
      .spyOn(LogScrubRuleService, "loadScrubRules")
      .mockResolvedValue([] as never);
    jest
      .spyOn(ThreatIntelEnricher, "enrichNormalizedEvents")
      .mockResolvedValue(undefined as never);
    jest.spyOn(RealTimeDetections, "screen").mockResolvedValue([] as never);

    jest.spyOn(TelemetryFanInWriter, "submit").mockImplementation((async (
      target: { model?: { tableName?: string } },
      rows: Array<JSONObject>,
    ): Promise<{ flushed: Promise<void> }> => {
      const table: string = target?.model?.tableName || "unknown";
      const list: Array<JSONObject> = submittedByTable.get(table) || [];
      list.push(...rows);
      submittedByTable.set(table, list);
      return { flushed: Promise.resolve() };
    }) as never);

    // 1. Syslog
    const syslogMeter: TelemetryIngestionBudgetBatchMeter =
      new TelemetryIngestionBudgetBatchMeter();
    await SyslogIngestService.processSyslogFromQueue({
      projectId: PROJECT_ID,
      body: {
        messages: [
          "<13>1 2026-11-22T10:00:00Z web-01 api - - - user signed in",
        ],
      },
      headers: {},
      telemetryIngestionBudgetMeter: syslogMeter,
    } as unknown as TelemetryRequest);

    const syslogRows: Array<JSONObject> =
      submittedByTable.get(AnalyticsTableName.Log) || [];
    expect(syslogRows).toHaveLength(1);
    expect(syslogMeter.getTotalStoredBytes()).toBe(
      TelemetryUsageIngestTracker.estimateBillableRowsBytes({
        tableName: AnalyticsTableName.Log,
        rows: syslogRows,
      }),
    );

    submittedByTable.clear();

    // 2. Fluent Logs
    const fluentMeter: TelemetryIngestionBudgetBatchMeter =
      new TelemetryIngestionBudgetBatchMeter();
    await FluentLogsIngestService.processFluentLogsFromQueue({
      projectId: PROJECT_ID,
      body: {
        entries: [{ message: "worker finished batch", level: "info" }],
      },
      headers: { "x-oneuptime-service-name": "worker" },
      telemetryIngestionBudgetMeter: fluentMeter,
    } as unknown as TelemetryRequest);

    const fluentRows: Array<JSONObject> =
      submittedByTable.get(AnalyticsTableName.Log) || [];
    expect(fluentRows).toHaveLength(1);
    expect(fluentMeter.getTotalStoredBytes()).toBe(
      TelemetryUsageIngestTracker.estimateBillableRowsBytes({
        tableName: AnalyticsTableName.Log,
        rows: fluentRows,
      }),
    );

    submittedByTable.clear();

    // 3. Security Events
    const securityMeter: TelemetryIngestionBudgetBatchMeter =
      new TelemetryIngestionBudgetBatchMeter();
    await SecurityEventsIngestService.processSecurityEventsFromQueue({
      projectId: PROJECT_ID,
      body: {
        events: [
          {
            message: "failed ssh login attempt",
            severity: "high",
            source_ip: "203.0.113.5",
          },
        ],
      },
      headers: {},
      telemetryIngestionBudgetMeter: securityMeter,
    } as unknown as TelemetryRequest);

    const securityRows: Array<JSONObject> =
      submittedByTable.get(AnalyticsTableName.SecurityEvent) || [];
    expect(securityRows).toHaveLength(1);
    expect(securityMeter.getTotalStoredBytes()).toBe(
      TelemetryUsageIngestTracker.estimateBillableRowsBytes({
        tableName: AnalyticsTableName.SecurityEvent,
        rows: securityRows,
      }),
    );
  });
});
