import { describe, expect, it } from "@jest/globals";
import { SpanStatus } from "Common/Models/AnalyticsModels/Span";
import Hostname from "Common/Types/API/Hostname";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import URL from "Common/Types/API/URL";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import Includes from "Common/Types/BaseDatabase/Includes";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import Search from "Common/Types/BaseDatabase/Search";
import Dictionary from "Common/Types/Dictionary";
import IP from "Common/Types/IP/IP";
import LogSeverity from "Common/Types/Log/LogSeverity";
import OcsfSeverity from "Common/Types/SecurityEvent/OcsfSeverity";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import MetricsViewConfig from "Common/Types/Metrics/MetricsViewConfig";
import { DatabaseMetricGroup } from "Common/Types/Monitor/DatabaseMetricCatalog";
import DnsRecordType from "Common/Types/Monitor/DnsMonitor/DnsRecordType";
import DomainLookupMethod from "Common/Types/Monitor/DomainMonitor/DomainLookupMethod";
import ExternalStatusPageProviderType from "Common/Types/Monitor/ExternalStatusPageProviderType";
import MonitorStep, { MonitorStepType } from "Common/Types/Monitor/MonitorStep";
import MonitorRequestBodyFormat from "Common/Types/Monitor/MonitorRequestBodyFormat";
import { LlmAnswerIssue } from "Common/Types/Telemetry/LlmAnswerIssue";
import { MonitorStepExceptionMonitorUtil } from "Common/Types/Monitor/MonitorStepExceptionMonitor";
import { MonitorStepTraceMonitorUtil } from "Common/Types/Monitor/MonitorStepTraceMonitor";
import { IoTResourceScope } from "Common/Types/Monitor/MonitorStepIoTMonitor";
import { KubernetesResourceScope } from "Common/Types/Monitor/MonitorStepKubernetesMonitor";
import { ProxmoxResourceScope } from "Common/Types/Monitor/MonitorStepProxmoxMonitor";
import MonitorStepVMwareMonitor from "Common/Types/Monitor/MonitorStepVMwareMonitor";
import MonitorStepXcpNgMonitor from "Common/Types/Monitor/MonitorStepXcpNgMonitor";
import { XcpNgScope } from "Common/Types/XcpNg/XcpNgTelemetry";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import SqlDatabaseType from "Common/Types/Monitor/SqlDatabaseType";
import BrowserType from "Common/Types/Monitor/SyntheticMonitors/BrowserType";
import ScreenSizeType from "Common/Types/Monitor/SyntheticMonitors/ScreenSizeType";
import ObjectID from "Common/Types/ObjectID";
import Port from "Common/Types/Port";
import RollingTime from "Common/Types/RollingTime/RollingTime";
import MonitorStepMetricQueries, {
  MonitorStepMetricReads,
} from "Common/Utils/Monitor/MonitorStepMetricQueries";
import {
  buildDictionaryValue,
  DictionaryEntryValue,
  DictionaryFilterOperator,
} from "Common/UI/Components/Dictionary/DictionaryFilterOperator";
import { formatDictionaryFilterSentence } from "Common/UI/Components/Dictionary/DictionaryFilterSentence";
import { createTranslator, Translator } from "Common/Types/Translator";
import { readDashboardLocale } from "Common/Tests/Helpers/DashboardLocales";
import MonitorStepViewModel, {
  MonitorStepViewRow,
  MonitorStepViewValueType,
} from "../../FeatureSet/Dashboard/src/Utils/MonitorStepViewModel";

// No language: each filter's sentence reads English, word for word.
const ENGLISH: Translator = createTranslator(undefined);

/*
 * WHAT THIS FILE PROTECTS
 *
 * The monitor "Criteria" page renders the step configuration above the
 * criteria. Before MonitorStepViewModel existed, that rendering was an
 * if/else chain in the viewer component covering roughly a third of the
 * monitor types we ship. Every other type — Metrics, the nine
 * infrastructure/telemetry types, DNS, Exceptions, Network Device, SSL
 * Certificate — fell off the end of the chain and rendered NOTHING: the
 * page showed a "Monitor Details" heading with empty space under it while
 * the edit modal showed the full configuration.
 *
 * The failure was silent in the worst way. Nothing threw, nothing warned;
 * a monitor type shipped, its form was built, and the read-only view of it
 * simply never existed. Adding a type is the moment the gap opens, and
 * nothing about adding a type forces anyone to look at the viewer.
 *
 * So the central test here is `getRows` over EVERY active monitor type at
 * once: a type either produces rows, or it is on the explicit list of types
 * that genuinely have no step configuration. There is no third outcome, and
 * a new monitor type cannot quietly become one.
 */

/*
 * Monitor types with no per-step configuration at all. Manual monitors
 * cannot be checked; Server, Incoming Request and Incoming Email are pushed
 * TO us, so there is nothing to configure about the request we send; the
 * Profiles picker is deliberately unbuilt (see MonitorTypeHelper). Anything
 * else showing zero rows is the bug this file exists to catch.
 */
const MONITOR_TYPES_WITHOUT_STEP_CONFIG: Array<MonitorType> = [
  MonitorType.Manual,
  MonitorType.Server,
  MonitorType.IncomingRequest,
  MonitorType.IncomingEmail,
  MonitorType.Profiles,
];

// An XCP-ng pool, by the XAPI UUID its telemetry carries.
const XCP_NG_POOL: string = "6b3e4a1c-2f9d-4e8b-a7c5-0d1e2f3a4b5c";

const METRIC_VIEW_CONFIG: MetricsViewConfig = {
  queryConfigs: [
    {
      metricAliasData: {
        metricVariable: "a",
        title: "CPU Usage",
        description: undefined,
        legend: undefined,
        legendUnit: undefined,
      },
      metricQueryData: {
        filterData: {
          metricName: "container.cpu.usage",
          aggegationType: AggregationType.Avg,
        },
        groupByAttributeKeys: ["host.name"],
      },
    },
    {
      metricQueryData: {
        filterData: {
          metricName: "container.memory.usage",
          aggegationType: AggregationType.Max,
        },
      },
    },
  ],
  formulaConfigs: [
    {
      metricAliasData: {
        metricVariable: "c",
        title: "CPU Percent",
        description: undefined,
        legend: undefined,
        legendUnit: undefined,
      },
      metricFormulaData: {
        metricFormula: "a * 100",
      },
    },
  ],
};

function buildStep(data: Partial<MonitorStepType>): MonitorStep {
  const monitorStep: MonitorStep = new MonitorStep();

  monitorStep.data = {
    ...(monitorStep.data as MonitorStepType),
    ...data,
  } as MonitorStepType;

  return monitorStep;
}

/*
 * A fully-configured step for every monitor type that has one. Used by the
 * coverage test below and by the per-type assertions.
 */
function buildStepForMonitorType(monitorType: MonitorType): MonitorStep {
  switch (monitorType) {
    case MonitorType.API:
      return buildStep({
        monitorDestination: URL.fromString("https://api.example.com/health"),
        requestType: HTTPMethod.POST,
        requestBody: '{"ping":true}',
        requestHeaders: { Authorization: "Bearer token" },
        doNotFollowRedirects: true,
        allowSelfSignedCertificates: true,
        requestTimeoutInMs: 5000,
        retryCount: 2,
      });
    case MonitorType.Website:
      return buildStep({
        monitorDestination: URL.fromString("https://example.com"),
        doNotFollowRedirects: false,
      });
    case MonitorType.Ping:
      return buildStep({
        monitorDestination: new Hostname("ping.example.com"),
      });
    case MonitorType.IP:
      return buildStep({ monitorDestination: new IP("10.0.0.4") });
    case MonitorType.Port:
      return buildStep({
        monitorDestination: new Hostname("db.example.com"),
        monitorDestinationPort: new Port(5432),
      });
    case MonitorType.NTP:
      return buildStep({
        monitorDestination: new Hostname("time.example.com"),
        requestTimeoutInMs: 2000,
        retryCount: 1,
      });
    case MonitorType.SSLCertificate:
      return buildStep({
        monitorDestination: URL.fromString("https://secure.example.com"),
      });
    case MonitorType.CustomJavaScriptCode:
      return buildStep({ customCode: "return { data: 1 };" });
    case MonitorType.SyntheticMonitor:
      return buildStep({
        customCode: "await page.goto('https://example.com');",
        browserTypes: [BrowserType.Chromium],
        screenSizeTypes: [ScreenSizeType.Desktop],
        retryCountOnError: 2,
      });
    case MonitorType.Domain:
      return buildStep({
        domainMonitor: {
          domainName: "example.com",
          lookupMethod: DomainLookupMethod.Auto,
          timeout: 10000,
          retries: 3,
        },
      });
    case MonitorType.DNS:
      return buildStep({
        dnsMonitor: {
          queryName: "example.com",
          recordType: DnsRecordType.A,
          hostname: "8.8.8.8",
          port: 53,
          timeout: 5000,
          retries: 3,
        },
      });
    case MonitorType.DNSSEC:
      return buildStep({
        dnssecMonitor: {
          domainName: "example.com",
          resolvers: ["1.1.1.1", "8.8.8.8"],
          checkNameserverConsistency: true,
          signatureExpiryWarningDays: 7,
          timeout: 10000,
          retries: 3,
        },
      });
    case MonitorType.SQLQuery:
      return buildStep({
        sqlMonitor: {
          databaseType: SqlDatabaseType.PostgreSQL,
          host: "db.example.com",
          port: 5432,
          databaseName: "orders",
          username: "readonly",
          password: "super-secret-password",
          useWindowsIntegratedAuthentication: false,
          useSsl: true,
          rejectUnauthorizedSsl: true,
          query: "SELECT count(*) FROM orders;",
          connectionTimeoutInMs: 10000,
          statementTimeoutInMs: 15000,
          maxRows: 100,
        },
      });
    case MonitorType.Database:
      return buildStep({
        databaseMonitor: {
          databaseType: SqlDatabaseType.MySQL,
          host: "replica.example.com",
          port: 3306,
          databaseName: "warehouse",
          username: "oneuptime_monitor",
          password: "super-secret-database-password",
          useWindowsIntegratedAuthentication: false,
          useSsl: true,
          rejectUnauthorizedSsl: true,
          connectionTimeoutInMs: 10000,
          statementTimeoutInMs: 5000,
          enabledMetricGroups: [
            DatabaseMetricGroup.Connections,
            DatabaseMetricGroup.Throughput,
            DatabaseMetricGroup.Locks,
          ],
        },
      });
    case MonitorType.ExternalStatusPage:
      return buildStep({
        externalStatusPageMonitor: {
          statusPageUrl: "https://status.example.com",
          provider: ExternalStatusPageProviderType.Auto,
          componentGroupName: "APIs",
          componentName: "Checkout API",
          timeout: 10000,
          retries: 3,
        },
      });
    case MonitorType.Logs:
      return buildStep({
        logMonitor: {
          attributes: { "service.name": "checkout" },
          body: "timeout",
          severityTexts: [LogSeverity.Error],
          telemetryServiceIds: [
            new ObjectID("11111111-1111-4111-8111-111111111111"),
          ],
          entityKeys: ["host:web-1"],
          lastXSecondsOfLogs: 300,
        },
      });
    case MonitorType.SecurityEvents:
      return buildStep({
        securityEventsMonitor: {
          attributes: { "principal.hostname": "web-1" },
          messageContains: "failed login",
          severityNames: [OcsfSeverity.High],
          classNames: ["Authentication"],
          telemetryServiceIds: [
            new ObjectID("11111111-1111-4111-8111-111111111111"),
          ],
          lastXSecondsOfEvents: 300,
        },
      });
    case MonitorType.Traces:
      return buildStep({
        traceMonitor: {
          attributes: { "http.route": "/checkout" },
          spanStatuses: [SpanStatus.Error],
          telemetryServiceIds: [
            new ObjectID("22222222-2222-4222-8222-222222222222"),
          ],
          entityKeys: ["pod:checkout-1"],
          lastXSecondsOfSpans: 120,
          spanName: "POST /checkout",
        },
      });
    case MonitorType.Llm:
      return buildStep({
        llmMonitor: {
          telemetryServiceIds: [
            new ObjectID("55555555-5555-4555-8555-555555555555"),
          ],
          issues: [LlmAnswerIssue.Refused, LlmAnswerIssue.Failed],
          slowAnswerSeconds: 30,
          model: "gpt-4o",
          lastXSecondsOfCalls: 1800,
        },
      });
    case MonitorType.Exceptions:
      return buildStep({
        exceptionMonitor: {
          telemetryServiceIds: [
            new ObjectID("33333333-3333-4333-8333-333333333333"),
          ],
          entityKeys: ["container:api"],
          environments: ["production", "staging"],
          exceptionTypes: ["TypeError"],
          message: "undefined is not a function",
          includeResolved: true,
          includeArchived: false,
          lastXSecondsOfExceptions: 600,
        },
      });
    case MonitorType.NetworkDevice:
      return buildStep({
        networkDeviceMonitor: {
          networkDeviceId: "44444444-4444-4444-8444-444444444444",
          monitorInterfaces: true,
          collectEndpoints: false,
          oids: [],
        },
      });
    case MonitorType.Metrics:
      return buildStep({
        metricMonitor: {
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past30Minutes,
          telemetryServiceIds: [
            new ObjectID("55555555-5555-4555-8555-555555555555"),
          ],
        },
      });
    case MonitorType.Kubernetes:
      return buildStep({
        kubernetesMonitor: {
          clusterIdentifier: "prod-cluster",
          resourceScope: KubernetesResourceScope.Workload,
          resourceFilters: {
            namespace: "payments",
            workloadType: "deployment",
            workloadName: "checkout",
          },
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past5Minutes,
        },
      });
    case MonitorType.Docker:
      return buildStep({
        dockerMonitor: {
          hostIdentifier: "docker-host-1",
          containerFilters: {
            containerName: "checkout",
            containerImage: "checkout:latest",
          },
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past5Minutes,
        },
      });
    case MonitorType.Podman:
      return buildStep({
        podmanMonitor: {
          hostIdentifier: "podman-host-1",
          containerFilters: { containerName: "billing" },
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past5Minutes,
        },
      });
    case MonitorType.Host:
      return buildStep({
        hostMonitor: {
          hostIdentifier: "web-1",
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past15Minutes,
        },
      });
    case MonitorType.Proxmox:
      return buildStep({
        proxmoxMonitor: {
          clusterIdentifier: "pve-cluster",
          resourceFilters: {
            scope: ProxmoxResourceScope.Guest,
            guestId: "qemu/100",
          },
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past1Hour,
        },
      });
    case MonitorType.OpenStack:
      return buildStep({
        openstackMonitor: {
          cloudIdentifier: "prod",
          resourceFilters: {
            regionName: "RegionOne",
            hypervisorName: "compute-01.example.internal",
          },
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past15Minutes,
        },
      });
    case MonitorType.VMware:
      return buildStep({
        vmwareMonitor: {
          vcenterIdentifier: "vcsa-prod",
          resourceFilters: {
            clusterName: "Prod-Cluster",
            hostName: "esxi-01.example.com",
            vmName: "web-01",
          },
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past30Minutes,
        },
      });
    case MonitorType.XcpNg:
      return buildStep({
        xcpNgMonitor: {
          poolIdentifier: XCP_NG_POOL,
          resourceFilters: {
            scope: XcpNgScope.StorageRepository,
            hostName: "xcp-host-01",
          },
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past2Hours,
        },
      });
    case MonitorType.DockerSwarm:
      return buildStep({
        dockerSwarmMonitor: {
          clusterIdentifier: "swarm-cluster",
          resourceFilters: { serviceName: "api", nodeName: "swarm-node-2" },
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past5Minutes,
        },
      });
    case MonitorType.Ceph:
      return buildStep({
        cephMonitor: {
          clusterIdentifier: "ceph-cluster",
          resourceFilters: { osdId: "osd.3", poolId: "2" },
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past5Minutes,
        },
      });
    case MonitorType.IoTDevice:
      return buildStep({
        iotMonitor: {
          fleetIdentifier: "fleet-a",
          resourceFilters: {
            scope: IoTResourceScope.Device,
            deviceId: "device-9",
            deviceType: "sensor",
          },
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past10Minutes,
        },
      });
    case MonitorType.ProbeStatus:
      return buildStep({
        probeStatusMonitor: {
          probeIds: [
            "77000000-0000-4000-8000-000000000001",
            "77000000-0000-4000-8000-000000000002",
          ],
        },
      });
    default:
      return buildStep({});
  }
}

function getRows(monitorType: MonitorType): Array<MonitorStepViewRow> {
  return MonitorStepViewModel.getRows({
    monitorStep: buildStepForMonitorType(monitorType),
    monitorType: monitorType,
  });
}

function getRow(
  monitorType: MonitorType,
  key: string,
): MonitorStepViewRow | undefined {
  return getRows(monitorType).find((row: MonitorStepViewRow) => {
    return row.key === key;
  });
}

function getRowTitles(monitorType: MonitorType): Array<string> {
  return getRows(monitorType).map((row: MonitorStepViewRow) => {
    return row.title;
  });
}

describe("MonitorStepViewModel.getRows — coverage across monitor types", () => {
  it.each(
    MonitorTypeHelper.getActiveMonitorTypes().filter(
      (monitorType: MonitorType) => {
        return !MONITOR_TYPES_WITHOUT_STEP_CONFIG.includes(monitorType);
      },
    ),
  )(
    "renders at least one configuration row for %s monitors",
    (monitorType: MonitorType) => {
      const rows: Array<MonitorStepViewRow> = getRows(monitorType);

      expect(rows.length).toBeGreaterThan(0);
    },
  );

  it.each(MONITOR_TYPES_WITHOUT_STEP_CONFIG)(
    "renders no configuration rows for %s monitors, which have no step config",
    (monitorType: MonitorType) => {
      expect(
        MonitorStepViewModel.getRows({
          monitorStep: buildStep({}),
          monitorType: monitorType,
        }),
      ).toEqual([]);
    },
  );

  it("gives every row a unique key so Detail cannot collapse two rows into one", () => {
    for (const monitorType of MonitorTypeHelper.getActiveMonitorTypes()) {
      const keys: Array<string> = getRows(monitorType).map(
        (row: MonitorStepViewRow) => {
          return row.key;
        },
      );

      expect(new Set(keys).size).toBe(keys.length);
    }
  });

  it("gives every row a title, a description and a placeholder", () => {
    for (const monitorType of MonitorTypeHelper.getActiveMonitorTypes()) {
      for (const row of getRows(monitorType)) {
        expect(row.title.length).toBeGreaterThan(0);
        expect(row.description.length).toBeGreaterThan(0);
        expect(row.placeholder.length).toBeGreaterThan(0);
      }
    }
  });

  it("returns no rows when the step carries no data at all", () => {
    const emptyStep: MonitorStep = new MonitorStep();
    emptyStep.data = undefined;

    expect(
      MonitorStepViewModel.getRows({
        monitorStep: emptyStep,
        monitorType: MonitorType.API,
      }),
    ).toEqual([]);

    expect(
      MonitorStepViewModel.getRows({
        monitorStep: undefined,
        monitorType: MonitorType.API,
      }),
    ).toEqual([]);
  });
});

describe("MonitorStepViewModel.getRows — probe monitors", () => {
  it("shows the API destination, method, body and headers", () => {
    expect(getRow(MonitorType.API, "monitorDestination")?.value).toBe(
      "https://api.example.com/health",
    );
    expect(getRow(MonitorType.API, "requestType")?.value).toBe(HTTPMethod.POST);
    expect(getRow(MonitorType.API, "requestBody")?.value).toBe('{"ping":true}');
    expect(getRow(MonitorType.API, "requestHeaders")?.value).toEqual({
      Authorization: "Bearer token",
    });
  });

  it("shows a JSON body as JSON, with no format row: JSON is the default", () => {
    expect(getRow(MonitorType.API, "requestBody")?.valueType).toBe(
      MonitorStepViewValueType.JSON,
    );
    expect(getRow(MonitorType.API, "requestBodyFormat")).toBeUndefined();
  });

  it("shows a text body as written, and that it is sent as text (#10736)", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({
        monitorDestination: URL.fromString("https://api.example.com/soap"),
        requestType: HTTPMethod.POST,
        requestBody: "<ping/>",
        requestBodyFormat: MonitorRequestBodyFormat.Text,
      }),
      monitorType: MonitorType.API,
    });
    const keys: Array<string> = rows.map((row: MonitorStepViewRow): string => {
      return row.key;
    });
    const body: MonitorStepViewRow | undefined = rows.find(
      (row: MonitorStepViewRow): boolean => {
        return row.key === "requestBody";
      },
    );
    const format: MonitorStepViewRow | undefined = rows.find(
      (row: MonitorStepViewRow): boolean => {
        return row.key === "requestBodyFormat";
      },
    );

    expect(body?.valueType).toBe(MonitorStepViewValueType.Code);
    expect(body?.value).toBe("<ping/>");
    expect(format?.value).toBe("Text");
    // Said in the reader's words.
    expect(format?.translateValue).toBe(true);
    // Just before the body it describes.
    expect(keys.indexOf("requestBodyFormat")).toBe(
      keys.indexOf("requestBody") - 1,
    );
  });

  it("shows configured retries and names the inherited default when omitted", () => {
    expect(getRow(MonitorType.API, "requestTimeoutInMs")?.value).toBe(
      "5,000\u00A0ms",
    );
    expect(getRow(MonitorType.API, "retryCount")?.value).toBe(2);

    const withoutOverrides: Array<MonitorStepViewRow> =
      MonitorStepViewModel.getRows({
        monitorStep: buildStep({
          monitorDestination: URL.fromString("https://example.com"),
        }),
        monitorType: MonitorType.API,
      });

    expect(
      withoutOverrides.find((row: MonitorStepViewRow) => {
        return row.key === "requestTimeoutInMs";
      }),
    ).toBeUndefined();

    expect(
      withoutOverrides.find((row: MonitorStepViewRow) => {
        return row.key === "retryCount";
      }),
    ).toMatchObject({
      value: undefined,
      placeholder: "Probe default (usually 3)",
    });
  });

  it("shows the port monitor's destination and port", () => {
    expect(getRow(MonitorType.Port, "monitorDestination")?.value).toBe(
      "db.example.com",
    );
    expect(getRow(MonitorType.Port, "monitorDestinationPort")?.value).toBe(
      "5432",
    );
  });

  it("says that a directory has to answer behind the port, where the step requires it", () => {
    const keysAndValues: (
      monitorType: MonitorType,
      requireLdapAnswer: boolean | undefined,
    ) => Array<unknown> = (
      monitorType: MonitorType,
      requireLdapAnswer: boolean | undefined,
    ): Array<unknown> => {
      return MonitorStepViewModel.getRows({
        monitorStep: buildStep({
          monitorDestination: new Hostname("dc01.corp.example.com"),
          monitorDestinationPort: new Port(389),
          requireLdapAnswer,
        }),
        monitorType,
      }).map((row: MonitorStepViewRow): unknown => {
        return [row.key, row.title, row.value];
      });
    };

    expect(keysAndValues(MonitorType.Port, true)).toContainEqual([
      "requireLdapAnswer",
      "Require an LDAP answer",
      true,
    ]);

    // Every other step reads as it did: no row for what most never turn on.
    const isShown: (rows: Array<unknown>) => boolean = (
      rows: Array<unknown>,
    ): boolean => {
      return JSON.stringify(rows).includes("requireLdapAnswer");
    };

    expect(isShown(keysAndValues(MonitorType.Port, false))).toBe(false);
    expect(isShown(keysAndValues(MonitorType.Port, undefined))).toBe(false);
    expect(isShown(keysAndValues(MonitorType.NTP, true))).toBe(false);
    expect(isShown(keysAndValues(MonitorType.Ping, true))).toBe(false);
  });

  it("shows an NTP monitor's server, its port, timeout and retries", () => {
    expect(
      getRows(MonitorType.NTP).map((row: MonitorStepViewRow) => {
        return [row.key, row.title, row.value];
      }),
    ).toEqual([
      ["monitorDestination", "NTP Server", "time.example.com"],
      ["monitorDestinationPort", "Port", "123"],
      ["requestTimeoutInMs", "Request Timeout", "2,000\u00A0ms"],
      ["retryCount", "Retry Count", 1],
    ]);
  });

  it("an NTP step left at its defaults shows the port and timeout the probe uses", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({
        monitorDestination: new IP("192.0.2.10"),
      }),
      monitorType: MonitorType.NTP,
    });

    const byKey: (key: string) => MonitorStepViewRow | undefined = (
      key: string,
    ): MonitorStepViewRow | undefined => {
      return rows.find((row: MonitorStepViewRow) => {
        return row.key === key;
      });
    };

    expect(byKey("monitorDestination")?.value).toBe("192.0.2.10");
    expect(byKey("monitorDestinationPort")?.value).toBe("123");
    expect(byKey("requestTimeoutInMs")?.value).toBe("5,000\u00A0ms");
    expect(byKey("retryCount")).toMatchObject({
      value: undefined,
      placeholder: "Probe default (usually 3)",
    });
  });

  it("an NTP step with its own port shows that port", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({
        monitorDestination: new Hostname("time.example.com"),
        monitorDestinationPort: new Port(1123),
      }),
      monitorType: MonitorType.NTP,
    });

    expect(
      rows.find((row: MonitorStepViewRow) => {
        return row.key === "monitorDestinationPort";
      })?.value,
    ).toBe("1123");
  });

  it("shows the SSL certificate monitor's destination, which used to render nothing", () => {
    expect(
      getRow(MonitorType.SSLCertificate, "monitorDestination")?.value,
    ).toBe(
      // URL.toString() renders the root path explicitly.
      "https://secure.example.com/",
    );
  });

  it("labels the IP monitor's destination as an IP address", () => {
    expect(getRow(MonitorType.IP, "monitorDestination")?.title).toBe(
      "IP Address",
    );
    expect(getRow(MonitorType.IP, "monitorDestination")?.value).toBe(
      "10.0.0.4",
    );
  });

  it("renders a destination row with a placeholder rather than dropping it when unset", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({}),
      monitorType: MonitorType.Ping,
    });

    const destination: MonitorStepViewRow | undefined = rows.find(
      (row: MonitorStepViewRow) => {
        return row.key === "monitorDestination";
      },
    );

    expect(destination).toBeDefined();
    expect(destination?.value).toBeUndefined();
    expect(destination?.placeholder).toBe("No data entered");
  });

  it("confirms mTLS is configured without ever exposing the certificate", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({
        monitorDestination: URL.fromString("https://mtls.example.com"),
        tlsClientCertificate: "-----BEGIN CERTIFICATE-----SECRET",
        tlsClientKey: "-----BEGIN PRIVATE KEY-----SECRET",
        tlsClientKeyPassphrase: "passphrase",
      }),
      monitorType: MonitorType.API,
    });

    const certificateRow: MonitorStepViewRow | undefined = rows.find(
      (row: MonitorStepViewRow) => {
        return row.key === "tlsClientCertificate";
      },
    );

    expect(certificateRow?.value).toBe("Configured");

    const serialized: string = JSON.stringify(rows);
    expect(serialized).not.toContain("BEGIN CERTIFICATE");
    expect(serialized).not.toContain("BEGIN PRIVATE KEY");
    expect(serialized).not.toContain("passphrase");
  });

  it("omits the mTLS row entirely when no client certificate is configured", () => {
    expect(getRow(MonitorType.Website, "tlsClientCertificate")).toBeUndefined();
  });

  it("shows synthetic monitor browsers, screen sizes and retry count", () => {
    expect(getRow(MonitorType.SyntheticMonitor, "browserTypes")?.value).toEqual(
      [BrowserType.Chromium],
    );
    expect(
      getRow(MonitorType.SyntheticMonitor, "screenSizeTypes")?.value,
    ).toEqual([ScreenSizeType.Desktop]);
    expect(
      getRow(MonitorType.SyntheticMonitor, "retryCountOnError")?.value,
    ).toBe(2);
  });

  it("renders custom code as JavaScript so it is syntax highlighted", () => {
    expect(
      getRow(MonitorType.CustomJavaScriptCode, "customCode")?.valueType,
    ).toBe(MonitorStepViewValueType.JavaScript);
  });
});

describe("MonitorStepViewModel.getRows — DNS, domain and database monitors", () => {
  it("shows the DNS query, record type and resolver, which used to render nothing", () => {
    expect(getRow(MonitorType.DNS, "queryName")?.value).toBe("example.com");
    expect(getRow(MonitorType.DNS, "recordType")?.value).toBe(DnsRecordType.A);
    expect(getRow(MonitorType.DNS, "dnsServer")?.value).toBe("8.8.8.8");
  });

  it("tells the operator the system resolver is used when no DNS server is set", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({
        dnsMonitor: {
          queryName: "example.com",
          recordType: DnsRecordType.CNAME,
          hostname: "",
          port: 53,
          timeout: 5000,
          retries: 3,
        },
      }),
      monitorType: MonitorType.DNS,
    });

    const dnsServer: MonitorStepViewRow | undefined = rows.find(
      (row: MonitorStepViewRow) => {
        return row.key === "dnsServer";
      },
    );

    expect(dnsServer?.value).toBeUndefined();
    expect(dnsServer?.placeholder).toBe("System default resolver");
  });

  it("shows the domain name and lookup method", () => {
    expect(getRow(MonitorType.Domain, "domainName")?.value).toBe("example.com");
    expect(getRow(MonitorType.Domain, "lookupMethod")?.value).toBe(
      DomainLookupMethod.Auto,
    );
  });

  it("falls back to the Auto lookup method for steps saved before it existed", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({
        domainMonitor: {
          domainName: "legacy.example.com",
        } as MonitorStepType["domainMonitor"],
      }),
      monitorType: MonitorType.Domain,
    });

    expect(
      rows.find((row: MonitorStepViewRow) => {
        return row.key === "lookupMethod";
      })?.value,
    ).toBe(DomainLookupMethod.Auto);
  });

  it("shows the DNSSEC zone and its resolvers", () => {
    expect(getRow(MonitorType.DNSSEC, "dnssecDomainName")?.value).toBe(
      "example.com",
    );
    expect(getRow(MonitorType.DNSSEC, "dnssecResolvers")?.value).toEqual([
      "1.1.1.1",
      "8.8.8.8",
    ]);
  });

  it("summarizes the SQL connection and shows the query", () => {
    expect(getRow(MonitorType.SQLQuery, "sqlDatabase")?.value).toBe(
      "PostgreSQL · db.example.com:5432/orders",
    );
    expect(getRow(MonitorType.SQLQuery, "sqlQuery")?.value).toBe(
      "SELECT count(*) FROM orders;",
    );
  });

  it("never exposes the SQL password", () => {
    expect(JSON.stringify(getRows(MonitorType.SQLQuery))).not.toContain(
      "super-secret-password",
    );
  });

  it("summarizes the database connection and the groups it collects", () => {
    expect(getRow(MonitorType.Database, "databaseConnection")?.value).toBe(
      "MySQL · replica.example.com:3306/warehouse",
    );
    expect(getRow(MonitorType.Database, "databaseUsername")?.value).toBe(
      "oneuptime_monitor",
    );
    expect(getRow(MonitorType.Database, "databaseMetricGroups")?.value).toEqual(
      [
        DatabaseMetricGroup.Connections,
        DatabaseMetricGroup.Throughput,
        DatabaseMetricGroup.Locks,
      ],
    );
    expect(
      getRow(MonitorType.Database, "databaseStatementTimeoutInMs")?.value,
    ).toBe("5,000\u00A0ms");
  });

  /*
   * The credential never reaches this page in any form. There is not even a
   * masked row for it: a row titled "Password" whose value is dots still
   * tells a reader the field is set, and a step often holds a
   * {{monitorSecrets.name}} reference there, which names the secret.
   */
  it("never exposes the database password", () => {
    const rows: Array<MonitorStepViewRow> = getRows(MonitorType.Database);

    expect(JSON.stringify(rows)).not.toContain(
      "super-secret-database-password",
    );

    for (const row of rows) {
      expect(row.key.toLowerCase()).not.toContain("password");
      expect(row.title.toLowerCase()).not.toContain("password");
    }
  });

  it("shows the external status page URL, provider, group and components", () => {
    expect(getRow(MonitorType.ExternalStatusPage, "statusPageUrl")?.value).toBe(
      "https://status.example.com",
    );
    expect(
      getRow(MonitorType.ExternalStatusPage, "componentGroupName")?.value,
    ).toBe("APIs");
    /*
     * A monitor saved with one Component Name Filter watches every
     * component whose name contains it: that name between stars.
     */
    expect(getRow(MonitorType.ExternalStatusPage, "componentNames")).toEqual(
      expect.objectContaining({
        title: "Components",
        valueType: MonitorStepViewValueType.ArrayOfText,
        value: ["*Checkout API*"],
        placeholder: "All components",
      }),
    );
    // The filter row it replaced is gone.
    expect(
      getRow(MonitorType.ExternalStatusPage, "componentName"),
    ).toBeUndefined();
  });

  /*
   * Issue #5156: a monitor watches the components it chose, shown as a
   * list; one that chose none watches the whole page, which the row says.
   */
  it("shows the chosen components as a list, and All components for none", () => {
    const rowsFor: (
      externalStatusPageMonitor: Record<string, unknown>,
    ) => Array<MonitorStepViewRow> = (
      externalStatusPageMonitor: Record<string, unknown>,
    ): Array<MonitorStepViewRow> => {
      return MonitorStepViewModel.getRows({
        monitorType: MonitorType.ExternalStatusPage,
        monitorStep: buildStep({
          externalStatusPageMonitor: {
            statusPageUrl: "https://status.example.com",
            provider: ExternalStatusPageProviderType.Auto,
            timeout: 10000,
            retries: 3,
            ...externalStatusPageMonitor,
          } as MonitorStepType["externalStatusPageMonitor"],
        }),
      });
    };

    const componentsRow: (
      rows: Array<MonitorStepViewRow>,
    ) => MonitorStepViewRow | undefined = (
      rows: Array<MonitorStepViewRow>,
    ): MonitorStepViewRow | undefined => {
      return rows.find((row: MonitorStepViewRow): boolean => {
        return row.key === "componentNames";
      });
    };

    expect(
      componentsRow(
        rowsFor({ componentNames: ["Git Operations", "Pull Requests"] }),
      )?.value,
    ).toEqual(["Git Operations", "Pull Requests"]);
    // None chosen: still shown, as the whole page.
    expect(componentsRow(rowsFor({ componentNames: [] }))?.value).toEqual([]);
    expect(componentsRow(rowsFor({}))?.placeholder).toBe("All components");
  });

  /*
   * Side by side on the card, the group and the components read alike.
   * Unset, each is its placeholder, which the card draws grey and in the
   * reader's language: the group's "All groups" was a value, drawn black
   * and in English on every page, above a grey "All components". And each
   * says what setting it does in the same words.
   */
  it("an unset group reads as its placeholder, as unset components do, and both say what setting them does alike", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorType: MonitorType.ExternalStatusPage,
      monitorStep: buildStep({
        externalStatusPageMonitor: {
          statusPageUrl: "https://status.example.com",
          provider: ExternalStatusPageProviderType.Auto,
          timeout: 10000,
          retries: 3,
        },
      }),
    });

    const row: (key: string) => MonitorStepViewRow | undefined = (
      key: string,
    ): MonitorStepViewRow | undefined => {
      return rows.find((candidate: MonitorStepViewRow): boolean => {
        return candidate.key === key;
      });
    };

    expect(row("componentGroupName")).toEqual(
      expect.objectContaining({
        title: "Component Group Filter",
        value: undefined,
        placeholder: "All groups",
        description:
          "If set, only components in this group are monitored and incidents elsewhere are ignored.",
      }),
    );
    expect(row("componentNames")).toEqual(
      expect.objectContaining({
        title: "Components",
        value: [],
        placeholder: "All components",
        description:
          "If set, only these components are monitored and incidents elsewhere are ignored.",
      }),
    );
  });
});

describe("MonitorStepViewModel.getRows — telemetry monitors", () => {
  it("shows the log filter, window, severity and attributes", () => {
    expect(getRow(MonitorType.Logs, "logBody")?.value).toBe("timeout");
    expect(getRow(MonitorType.Logs, "lastXSecondsOfLogs")?.value).toBe(
      "5\u00A0minutes",
    );
    expect(getRow(MonitorType.Logs, "severityTexts")?.value).toEqual([
      LogSeverity.Error,
    ]);
    expect(getRow(MonitorType.Logs, "logAttributes")?.value).toEqual({
      "service.name": "checkout",
    });
  });

  it("carries telemetry service ids as strings for the viewer to resolve", () => {
    const row: MonitorStepViewRow | undefined = getRow(
      MonitorType.Logs,
      "logTelemetryServices",
    );

    expect(row?.valueType).toBe(MonitorStepViewValueType.TelemetryServices);
    expect(row?.value).toEqual(["11111111-1111-4111-8111-111111111111"]);
  });

  it("names span statuses instead of printing their numeric OTel codes", () => {
    expect(getRow(MonitorType.Traces, "spanStatuses")?.value).toEqual([
      "Error",
    ]);
    expect(getRow(MonitorType.Traces, "spanName")?.value).toBe(
      "POST /checkout",
    );
    expect(getRow(MonitorType.Traces, "lastXSecondsOfSpans")?.value).toBe(
      "2\u00A0minutes",
    );
  });

  it("shows exception monitor configuration, which used to render nothing", () => {
    expect(getRow(MonitorType.Exceptions, "exceptionMessage")?.value).toBe(
      "undefined is not a function",
    );
    expect(getRow(MonitorType.Exceptions, "exceptionTypes")?.value).toEqual([
      "TypeError",
    ]);
    expect(
      getRow(MonitorType.Exceptions, "lastXSecondsOfExceptions")?.value,
    ).toBe("10\u00A0minutes");
    expect(getRow(MonitorType.Exceptions, "includeResolved")?.value).toBe(true);
    expect(getRow(MonitorType.Exceptions, "includeArchived")?.value).toBe(
      false,
    );
    expect(getRow(MonitorType.Exceptions, "exceptionEnvironments")).toEqual(
      expect.objectContaining({
        title: "Environments",
        valueType: MonitorStepViewValueType.ArrayOfText,
        value: ["production", "staging"],
      }),
    );
  });

  // #9711: a Traces monitor grouped per install says so, as a Logs one does.
  it("names a Traces monitor's group-by, and hides it when it is not grouped", () => {
    const rowsOf: (
      groupByAttributes: Array<string> | undefined,
    ) => Array<MonitorStepViewRow> = (
      groupByAttributes: Array<string> | undefined,
    ): Array<MonitorStepViewRow> => {
      return MonitorStepViewModel.getRows({
        monitorStep: buildStep({
          traceMonitor: {
            ...MonitorStepTraceMonitorUtil.getDefault(),
            groupByAttributes: groupByAttributes,
          },
        }),
        monitorType: MonitorType.Traces,
      });
    };

    expect(
      rowsOf(["resource.app.installation.id"]).find(
        (row: MonitorStepViewRow) => {
          return row.key === "traceGroupByAttributes";
        },
      ),
    ).toEqual(
      expect.objectContaining({
        title: "Group by Attributes",
        valueType: MonitorStepViewValueType.ArrayOfText,
        value: ["resource.app.installation.id"],
      }),
    );

    for (const ungrouped of [undefined, []]) {
      expect(
        rowsOf(ungrouped).find((row: MonitorStepViewRow) => {
          return row.key === "traceGroupByAttributes";
        }),
      ).toBeUndefined();
    }
  });

  it("hides the environments row when the exception monitor watches every environment", () => {
    for (const environments of [[], undefined]) {
      const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
        monitorStep: buildStep({
          exceptionMonitor: {
            ...MonitorStepExceptionMonitorUtil.getDefault(),
            environments: environments,
          },
        }),
        monitorType: MonitorType.Exceptions,
      });

      expect(
        rows.find((row: MonitorStepViewRow) => {
          return row.key === "exceptionEnvironments";
        }),
      ).toBeUndefined();
    }
  });

  /*
   * #9713: an Exceptions monitor's two newer filters are named on its
   * summary as on its form: App Crashes reads "Only Unhandled Exceptions:
   * Yes" and "Leave Out Exception Types: ANR, Hang".
   */
  it("names unhandled only and the types left out, as the form does", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({
        exceptionMonitor: {
          ...MonitorStepExceptionMonitorUtil.getDefault(),
          unhandledOnly: true,
          excludedExceptionTypes: ["ANR", "Hang"],
        },
      }),
      monitorType: MonitorType.Exceptions,
    });

    const rowOf: (key: string) => MonitorStepViewRow | undefined = (
      key: string,
    ): MonitorStepViewRow | undefined => {
      return rows.find((row: MonitorStepViewRow) => {
        return row.key === key;
      });
    };

    expect(rowOf("unhandledOnly")).toEqual(
      expect.objectContaining({
        title: "Only Unhandled Exceptions",
        valueType: MonitorStepViewValueType.Boolean,
        value: true,
      }),
    );
    expect(rowOf("excludedExceptionTypes")).toEqual(
      expect.objectContaining({
        title: "Leave Out Exception Types",
        valueType: MonitorStepViewValueType.ArrayOfText,
        value: ["ANR", "Hang"],
      }),
    );
  });

  it("an exception monitor without them says No, and lists no type left out", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({
        exceptionMonitor: MonitorStepExceptionMonitorUtil.getDefault(),
      }),
      monitorType: MonitorType.Exceptions,
    });

    expect(
      rows.find((row: MonitorStepViewRow) => {
        return row.key === "unhandledOnly";
      })?.value,
    ).toBe(false);
    expect(
      rows.find((row: MonitorStepViewRow) => {
        return row.key === "excludedExceptionTypes";
      }),
    ).toBeUndefined();
  });

  it("shows the network device the monitor alerts on, which used to render nothing", () => {
    const row: MonitorStepViewRow | undefined = getRow(
      MonitorType.NetworkDevice,
      "networkDeviceId",
    );

    expect(row?.valueType).toBe(MonitorStepViewValueType.NetworkDevice);
    expect(row?.value).toBe("44444444-4444-4444-8444-444444444444");
  });
});

describe("MonitorStepViewModel.getRows — Probe Status monitors", () => {
  it("shows the probes it watches, as ids for the viewer to name", () => {
    const rows: Array<MonitorStepViewRow> = getRows(MonitorType.ProbeStatus);

    expect(rows).toHaveLength(1);
    expect(rows[0]).toEqual({
      key: "probeIds",
      title: "Probes to Watch",
      description:
        "This monitor goes offline when one of these probes disconnects.",
      valueType: MonitorStepViewValueType.Probes,
      value: [
        "77000000-0000-4000-8000-000000000001",
        "77000000-0000-4000-8000-000000000002",
      ],
      placeholder: "No probes picked",
    });
  });

  it("keeps the row when it watches nothing: that is the thing worth saying", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({ probeStatusMonitor: { probeIds: [] } }),
      monitorType: MonitorType.ProbeStatus,
    });

    expect(rows).toHaveLength(1);
    expect(rows[0]?.value).toEqual([]);
    expect(rows[0]?.placeholder).toBe("No probes picked");

    // A step saved without the field at all reads the same way.
    expect(
      MonitorStepViewModel.getRows({
        monitorStep: buildStep({}),
        monitorType: MonitorType.ProbeStatus,
      })[0]?.value,
    ).toEqual([]);
  });

  it("lists each probe once, whatever the step was written with", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({
        probeStatusMonitor: {
          probeIds: [
            " 77000000-0000-4000-8000-000000000001 ",
            "77000000-0000-4000-8000-000000000001".toUpperCase(),
            "",
          ],
        },
      }),
      monitorType: MonitorType.ProbeStatus,
    });

    expect(rows[0]?.value).toEqual(["77000000-0000-4000-8000-000000000001"]);
  });
});

/*
 * WHY THIS BLOCK EXISTS
 *
 * "Filter by Attributes" grew an operator dropdown, and only the implicit
 * `=` still stores a bare string. Every other operator stores an operator
 * instance (`Search`, `Includes`, `IsNull`, ...) — or, once the step has
 * been read back from storage, the `{_type, value}` JSON those serialize to.
 *
 * The three attribute rows used to leave the view model typed JSON, so
 * `Detail` ran them through `JSON.stringify` and the criteria page printed
 * the wire shape where the operator belonged:
 *
 *   { "env": { "_type": "Search", "value": "web" } }
 *
 * for a monitor that means `env: contains web`. Nothing threw — the JSON
 * branch stringifies rather than handing an object to React — so the row
 * was unreadable without ever being a failure that showed up anywhere but
 * on the page itself. That is why it outlived the fix for the criteria
 * modal crash sitting right next to it.
 *
 * Every operator is pinned here, on every monitor type that has an
 * attribute row, because "renders as its own internals" is exactly the bug
 * that a spot check of one operator walks straight past.
 */

interface AttributeFilterFixture {
  label: string;
  monitorType: MonitorType;
  rowKey: string;
  buildStepWithAttributes: (
    attributes: Dictionary<DictionaryEntryValue>,
  ) => MonitorStep;
}

/*
 * The step shapes declare `attributes` as a map of scalars, which stopped
 * being true when the operator dropdown shipped. Production reads it back
 * through that same lie (see `toAttributeFilters`), so the fixtures store
 * values the way the form actually writes them rather than the way the
 * type claims.
 */
function asStoredAttributes(
  attributes: Dictionary<DictionaryEntryValue>,
): Dictionary<string | number | boolean> {
  return attributes as unknown as Dictionary<string | number | boolean>;
}

const ATTRIBUTE_FILTER_FIXTURES: Array<AttributeFilterFixture> = [
  {
    label: "log",
    monitorType: MonitorType.Logs,
    rowKey: "logAttributes",
    buildStepWithAttributes: (
      attributes: Dictionary<DictionaryEntryValue>,
    ): MonitorStep => {
      const step: MonitorStep = buildStepForMonitorType(MonitorType.Logs);
      const data: MonitorStepType = step.data as MonitorStepType;

      data.logMonitor = {
        ...data.logMonitor!,
        attributes: asStoredAttributes(attributes),
      };

      return step;
    },
  },
  {
    label: "trace",
    monitorType: MonitorType.Traces,
    rowKey: "spanAttributes",
    buildStepWithAttributes: (
      attributes: Dictionary<DictionaryEntryValue>,
    ): MonitorStep => {
      const step: MonitorStep = buildStepForMonitorType(MonitorType.Traces);
      const data: MonitorStepType = step.data as MonitorStepType;

      data.traceMonitor = {
        ...data.traceMonitor!,
        attributes: asStoredAttributes(attributes),
      };

      return step;
    },
  },
  {
    label: "security events",
    monitorType: MonitorType.SecurityEvents,
    rowKey: "securityEventAttributes",
    buildStepWithAttributes: (
      attributes: Dictionary<DictionaryEntryValue>,
    ): MonitorStep => {
      const step: MonitorStep = buildStepForMonitorType(
        MonitorType.SecurityEvents,
      );
      const data: MonitorStepType = step.data as MonitorStepType;

      data.securityEventsMonitor = {
        ...data.securityEventsMonitor!,
        attributes: asStoredAttributes(attributes),
      };

      return step;
    },
  },
];

interface AttributeOperatorCase {
  label: string;
  operator: DictionaryFilterOperator;
  rawValue: string;
  rawValues?: Array<string> | undefined;
  // The sentence the viewer says it as, for an "env" filter, in English.
  saysInEnglish: string;
}

const ATTRIBUTE_OPERATOR_CASES: Array<AttributeOperatorCase> = [
  {
    label: "equals",
    operator: DictionaryFilterOperator.EqualTo,
    rawValue: "web",
    // A symbol: the sentence is the key and the value either side of it.
    saysInEnglish: "env = web",
  },
  {
    label: "does not equal",
    operator: DictionaryFilterOperator.NotEqual,
    rawValue: "web",
    saysInEnglish: "env != web",
  },
  {
    label: "is any of",
    operator: DictionaryFilterOperator.IsAnyOf,
    rawValue: "",
    rawValues: ["web", "api"],
    saysInEnglish: "env is any of: web, api",
  },
  {
    label: "is none of",
    operator: DictionaryFilterOperator.IsNoneOf,
    rawValue: "",
    rawValues: ["web", "api"],
    saysInEnglish: "env is none of: web, api",
  },
  {
    label: "contains",
    operator: DictionaryFilterOperator.Contains,
    rawValue: "web",
    saysInEnglish: "env contains web",
  },
  {
    label: "does not contain",
    operator: DictionaryFilterOperator.NotContains,
    rawValue: "web",
    saysInEnglish: "env does not contain web",
  },
  {
    label: "starts with",
    operator: DictionaryFilterOperator.StartsWith,
    rawValue: "web",
    saysInEnglish: "env starts with web",
  },
  {
    label: "ends with",
    operator: DictionaryFilterOperator.EndsWith,
    rawValue: "web",
    saysInEnglish: "env ends with web",
  },
  {
    label: "matches",
    operator: DictionaryFilterOperator.Matches,
    rawValue: "web-*",
    saysInEnglish: "env matches web-*",
  },
  {
    label: "does not match",
    operator: DictionaryFilterOperator.NotMatches,
    rawValue: "web-*",
    saysInEnglish: "env does not match web-*",
  },
  {
    label: "greater than",
    operator: DictionaryFilterOperator.GreaterThan,
    rawValue: "500",
    saysInEnglish: "env > 500",
  },
  {
    label: "greater than or equal",
    operator: DictionaryFilterOperator.GreaterThanOrEqual,
    rawValue: "500",
    saysInEnglish: "env >= 500",
  },
  {
    label: "less than",
    operator: DictionaryFilterOperator.LessThan,
    rawValue: "500",
    saysInEnglish: "env < 500",
  },
  {
    label: "less than or equal",
    operator: DictionaryFilterOperator.LessThanOrEqual,
    rawValue: "500",
    saysInEnglish: "env <= 500",
  },
  {
    label: "is empty",
    operator: DictionaryFilterOperator.IsEmpty,
    rawValue: "",
    saysInEnglish: "env is empty",
  },
  {
    label: "is not empty",
    operator: DictionaryFilterOperator.IsNotEmpty,
    rawValue: "",
    saysInEnglish: "env is not empty",
  },
];

function getAttributeRow(
  fixture: AttributeFilterFixture,
  attributes: Dictionary<DictionaryEntryValue>,
): MonitorStepViewRow | undefined {
  return MonitorStepViewModel.getRows({
    monitorStep: fixture.buildStepWithAttributes(attributes),
    monitorType: fixture.monitorType,
  }).find((row: MonitorStepViewRow) => {
    return row.key === fixture.rowKey;
  });
}

describe("MonitorStepViewModel.getRows — attribute filter operators", () => {
  /*
   * The cases below are the whole point of this block, so an operator added
   * to the dropdown must not be able to slip past them untested.
   */
  it("names every operator the dropdown offers", () => {
    const covered: Array<string> = ATTRIBUTE_OPERATOR_CASES.map(
      (operatorCase: AttributeOperatorCase) => {
        return String(operatorCase.operator);
      },
    ).sort();

    expect(covered).toEqual(Object.values(DictionaryFilterOperator).sort());
  });

  it("covers every monitor type whose step carries attribute filters", () => {
    const covered: Array<MonitorType> = ATTRIBUTE_FILTER_FIXTURES.map(
      (fixture: AttributeFilterFixture) => {
        return fixture.monitorType;
      },
    );

    expect(covered).toEqual([
      MonitorType.Logs,
      MonitorType.Traces,
      MonitorType.SecurityEvents,
    ]);
  });
});

describe.each(ATTRIBUTE_FILTER_FIXTURES)(
  "MonitorStepViewModel.getRows — $label monitor attribute filters",
  (fixture: AttributeFilterFixture) => {
    /*
     * The row hands the viewer the filters as stored, and the viewer says
     * each one as a sentence in the reader's language (#8309). Formatted
     * here, as "contains web", the operator read English in every language:
     * this file translates nothing.
     */
    it.each(ATTRIBUTE_OPERATOR_CASES)(
      'hands "$label" over as stored, for the viewer to say',
      (operatorCase: AttributeOperatorCase) => {
        const stored: DictionaryEntryValue = buildDictionaryValue({
          operator: operatorCase.operator,
          rawValue: operatorCase.rawValue,
          rawValues: operatorCase.rawValues,
        });
        const row: MonitorStepViewRow | undefined = getAttributeRow(fixture, {
          env: stored,
        });

        /*
         * A JSON row would be handed to `JSON.stringify`, and a dictionary
         * of strings tabulated in English: an AttributeFilters row is said.
         */
        expect(row?.valueType).toBe(MonitorStepViewValueType.AttributeFilters);
        expect((row?.value as Dictionary<unknown>)["env"]).toBe(stored);

        // What the viewer then says for it, in English.
        expect(
          formatDictionaryFilterSentence({
            attributeKey: "env",
            value: (row?.value as Dictionary<unknown>)["env"],
            translator: ENGLISH,
          }),
        ).toBe(operatorCase.saysInEnglish);
      },
    );

    it("hands a step read back from storage over as its raw JSON, which the sentence reads", () => {
      /*
       * What the API actually returns: the operator instances serialized to
       * their `{_type, value}` form, never rehydrated into classes. That
       * shape printed verbatim on the page before #7931's fix.
       */
      const stored: Dictionary<unknown> = {
        env: new Search<string>("web").toJSON(),
        tier: new Includes(["web", "api"]).toJSON(),
        region: new IsNull().toJSON(),
      };
      const row: MonitorStepViewRow | undefined = getAttributeRow(
        fixture,
        stored as Dictionary<DictionaryEntryValue>,
      );

      expect(row?.value).toEqual(stored);

      const said: Array<string> = Object.entries(
        row?.value as Dictionary<unknown>,
      ).map(([key, value]: [string, unknown]): string => {
        return formatDictionaryFilterSentence({
          attributeKey: key,
          value: value,
          translator: ENGLISH,
        });
      });

      expect(said).toEqual([
        "env contains web",
        "tier is any of: web, api",
        "region is empty",
      ]);
    });

    it("never formats a value into the operator's English label", () => {
      const attributes: Dictionary<DictionaryEntryValue> = {};

      for (const operatorCase of ATTRIBUTE_OPERATOR_CASES) {
        attributes[operatorCase.label] = buildDictionaryValue({
          operator: operatorCase.operator,
          rawValue: operatorCase.rawValue,
          rawValues: operatorCase.rawValues,
        });
      }

      const row: MonitorStepViewRow | undefined = getAttributeRow(
        fixture,
        attributes,
      );
      const values: Dictionary<unknown> = row?.value as Dictionary<unknown>;

      expect(Object.keys(values)).toHaveLength(ATTRIBUTE_OPERATOR_CASES.length);

      for (const operatorCase of ATTRIBUTE_OPERATOR_CASES) {
        // As stored: the same value, never "contains web" and the like.
        expect(values[operatorCase.label]).toBe(attributes[operatorCase.label]);
      }
    });

    it("hands an empty membership filter over as it is", () => {
      /*
       * An empty `Includes` is a no-op downstream - StatementGenerator skips
       * the predicate rather than emitting `IN ()` - and the row keeps it,
       * as stored, rather than a dangling English label.
       */
      const empty: DictionaryEntryValue = buildDictionaryValue({
        operator: DictionaryFilterOperator.IsAnyOf,
        rawValue: "",
        rawValues: [],
      });
      const row: MonitorStepViewRow | undefined = getAttributeRow(fixture, {
        env: empty,
      });

      expect((row?.value as Dictionary<unknown>)["env"]).toBe(empty);
    });

    it("keeps a plain string filter unchanged, as saved before operators shipped", () => {
      const row: MonitorStepViewRow | undefined = getAttributeRow(fixture, {
        "service.name": "checkout",
      });

      expect(row?.value).toEqual({ "service.name": "checkout" });
    });

    it("drops the row when no attributes are configured", () => {
      expect(getAttributeRow(fixture, {})).toBeUndefined();
    });
  },
);

describe("MonitorStepViewModel.getRows — metric-backed monitors", () => {
  const METRIC_MONITOR_TYPES: Array<MonitorType> = [
    MonitorType.Metrics,
    MonitorType.Kubernetes,
    MonitorType.Docker,
    MonitorType.Podman,
    MonitorType.Host,
    MonitorType.Proxmox,
    MonitorType.OpenStack,
    MonitorType.VMware,
    MonitorType.XcpNg,
    MonitorType.DockerSwarm,
    MonitorType.Ceph,
    MonitorType.IoTDevice,
  ];

  it.each(METRIC_MONITOR_TYPES)(
    "names the metrics a %s monitor queries",
    (monitorType: MonitorType) => {
      expect(getRow(monitorType, "metricNames")?.value).toEqual([
        "CPU Usage (container.cpu.usage · Avg)",
        "container.memory.usage · Max",
      ]);
    },
  );

  it.each(METRIC_MONITOR_TYPES)(
    "shows the rolling window a %s monitor evaluates over",
    (monitorType: MonitorType) => {
      const row: MonitorStepViewRow | undefined = getRow(
        monitorType,
        "rollingTime",
      );

      expect(row?.title).toBe("Time Range");
      expect(typeof row?.value).toBe("string");
      expect((row?.value as string).length).toBeGreaterThan(0);
    },
  );

  /*
   * #22195: the page showed the stored value, "Past 30 Minutes", in every
   * language.
   */
  it.each(METRIC_MONITOR_TYPES)(
    "names a %s monitor's rolling window in the reader's language",
    (monitorType: MonitorType) => {
      const row: MonitorStepViewRow = getRow(monitorType, "rollingTime")!;
      const german: Record<string, string> = readDashboardLocale("de");

      expect(Object.values(RollingTime)).toContain(row.value);
      expect(
        MonitorStepViewModel.translateRowValue(
          row,
          row.value,
          (text: string): string | undefined => {
            return german[text];
          },
        ),
      ).toMatch(/^Letzte/);
    },
  );

  it.each(METRIC_MONITOR_TYPES)(
    "shows formulas and group-by keys for a %s monitor",
    (monitorType: MonitorType) => {
      expect(getRow(monitorType, "metricFormulas")?.value).toEqual([
        "CPU Percent (a * 100)",
      ]);
      expect(getRow(monitorType, "metricGroupBy")?.value).toEqual([
        "host.name",
      ]);
    },
  );

  it("shows the Kubernetes cluster, scope and resource filters", () => {
    expect(getRow(MonitorType.Kubernetes, "clusterIdentifier")?.value).toBe(
      "prod-cluster",
    );
    expect(getRow(MonitorType.Kubernetes, "resourceScope")?.value).toBe(
      KubernetesResourceScope.Workload,
    );
    expect(getRow(MonitorType.Kubernetes, "namespace")?.value).toBe("payments");
    expect(getRow(MonitorType.Kubernetes, "workloadName")?.value).toBe(
      "checkout",
    );
  });

  it("drops Kubernetes filter rows that are not set instead of showing blanks", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({
        kubernetesMonitor: {
          clusterIdentifier: "prod-cluster",
          resourceScope: KubernetesResourceScope.Cluster,
          resourceFilters: {},
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past5Minutes,
        },
      }),
      monitorType: MonitorType.Kubernetes,
    });

    const keys: Array<string> = rows.map((row: MonitorStepViewRow) => {
      return row.key;
    });

    expect(keys).toContain("clusterIdentifier");
    expect(keys).not.toContain("namespace");
    expect(keys).not.toContain("podName");
  });

  it("shows the Docker host and container filters", () => {
    expect(getRow(MonitorType.Docker, "hostIdentifier")?.value).toBe(
      "docker-host-1",
    );
    expect(getRow(MonitorType.Docker, "containerName")?.value).toBe("checkout");
    expect(getRow(MonitorType.Docker, "containerImage")?.value).toBe(
      "checkout:latest",
    );
  });

  it("shows the Podman host and container filter", () => {
    expect(getRow(MonitorType.Podman, "hostIdentifier")?.value).toBe(
      "podman-host-1",
    );
    expect(getRow(MonitorType.Podman, "containerName")?.value).toBe("billing");
  });

  it("shows the Host monitor's host", () => {
    expect(getRow(MonitorType.Host, "hostIdentifier")?.value).toBe("web-1");
    expect(getRowTitles(MonitorType.Host)).toContain("Host");
  });

  it("shows the Proxmox cluster, scope and guest", () => {
    expect(getRow(MonitorType.Proxmox, "clusterIdentifier")?.value).toBe(
      "pve-cluster",
    );
    expect(getRow(MonitorType.Proxmox, "proxmoxScope")?.value).toBe(
      ProxmoxResourceScope.Guest,
    );
    expect(getRow(MonitorType.Proxmox, "proxmoxGuestId")?.value).toBe(
      "qemu/100",
    );
  });

  it("shows the XCP-ng pool by its UUID, its scope in the form's words, and every filter that is set", () => {
    expect(getRow(MonitorType.XcpNg, "poolIdentifier")?.value).toBe(
      XCP_NG_POOL,
    );
    // Never the bare "Pool", a Ceph or OpenStack storage pool's word.
    expect(getRowTitles(MonitorType.XcpNg)).toContain("XCP-ng Pool");
    expect(getRowTitles(MonitorType.XcpNg)).not.toContain("Pool");

    // "sr" is drawn as the Resource Scope field names it, looked up.
    const scope: MonitorStepViewRow | undefined = getRow(
      MonitorType.XcpNg,
      "xcpNgScope",
    );
    expect(scope?.value).toBe("Storage Repository");
    expect(scope?.translateValue).toBe(true);

    expect(getRow(MonitorType.XcpNg, "xcpNgHostName")?.value).toBe(
      "xcp-host-01",
    );
    // A filter nobody set is not a row.
    expect(getRow(MonitorType.XcpNg, "xcpNgId")).toBeUndefined();
  });

  it("names every XCP-ng scope in the form's words", () => {
    const expected: Record<XcpNgScope, string> = {
      [XcpNgScope.Pool]: "XCP-ng Pool",
      [XcpNgScope.Host]: "Host",
      [XcpNgScope.VM]: "VM",
      [XcpNgScope.StorageRepository]: "Storage Repository",
      [XcpNgScope.VDI]: "Virtual Disk",
      [XcpNgScope.Xostor]: "XOSTOR",
    };

    for (const scope of Object.values(XcpNgScope)) {
      const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
        monitorStep: buildStep({
          xcpNgMonitor: {
            poolIdentifier: XCP_NG_POOL,
            resourceFilters: { scope: scope },
            metricViewConfig: METRIC_VIEW_CONFIG,
            rollingTime: RollingTime.Past5Minutes,
          },
        }),
        monitorType: MonitorType.XcpNg,
      });
      const row: MonitorStepViewRow | undefined = rows.find(
        (candidate: MonitorStepViewRow) => {
          return candidate.key === "xcpNgScope";
        },
      );

      expect({
        scope,
        value: row?.value,
        translated: row?.translateValue,
      }).toEqual({ scope, value: expected[scope], translated: true });
    }
  });

  it("shows an XCP-ng scope the form does not offer as written, and a UUID filter", () => {
    const xcpNgMonitor: MonitorStepXcpNgMonitor = {
      poolIdentifier: XCP_NG_POOL,
      resourceFilters: {
        // Written through the API: no scope the form offers.
        scope: "network" as XcpNgScope,
        xcpNgId: "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d",
      },
      metricViewConfig: METRIC_VIEW_CONFIG,
      rollingTime: RollingTime.Past5Minutes,
    };
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({ xcpNgMonitor }),
      monitorType: MonitorType.XcpNg,
    });
    const byKey: Record<string, MonitorStepViewRow> = {};
    for (const row of rows) {
      byKey[row.key] = row;
    }

    expect(byKey["xcpNgScope"]?.value).toBe("network");
    expect(byKey["xcpNgScope"]?.translateValue).toBeUndefined();
    expect(byKey["xcpNgId"]?.value).toBe(
      "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d",
    );
    expect(byKey["xcpNgHostName"]).toBeUndefined();
  });

  it("shows an XCP-ng step that names no pool yet with its placeholder", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({}),
      monitorType: MonitorType.XcpNg,
    });

    expect(rows[0]?.key).toBe("poolIdentifier");
    expect(rows[0]?.value).toBeUndefined();
    expect(rows[0]?.placeholder).toBe("No pool selected");
  });

  it("shows the OpenStack cloud and every resource filter that is set", () => {
    expect(getRow(MonitorType.OpenStack, "cloudIdentifier")?.value).toBe(
      "prod",
    );
    expect(getRowTitles(MonitorType.OpenStack)).toContain("Cloud");
    expect(getRow(MonitorType.OpenStack, "openstackRegion")?.value).toBe(
      "RegionOne",
    );
    expect(getRow(MonitorType.OpenStack, "openstackHypervisor")?.value).toBe(
      "compute-01.example.internal",
    );

    // A filter nobody set is not a row.
    expect(
      getRow(MonitorType.OpenStack, "openstackAvailabilityZone"),
    ).toBeUndefined();
    expect(getRow(MonitorType.OpenStack, "openstackService")).toBeUndefined();
    expect(getRow(MonitorType.OpenStack, "openstackProject")).toBeUndefined();
  });

  it("shows the VMware vCenter and every resource filter that is set", () => {
    expect(getRow(MonitorType.VMware, "vcenterIdentifier")?.value).toBe(
      "vcsa-prod",
    );
    expect(getRowTitles(MonitorType.VMware)).toContain("vCenter");
    expect(getRow(MonitorType.VMware, "vmwareClusterName")?.value).toBe(
      "Prod-Cluster",
    );
    expect(getRow(MonitorType.VMware, "vmwareHostName")?.value).toBe(
      "esxi-01.example.com",
    );
    expect(getRow(MonitorType.VMware, "vmwareVmName")?.value).toBe("web-01");

    // Filters that were not set are dropped rather than shown as blanks.
    expect(getRow(MonitorType.VMware, "vmwareDatacenterName")).toBeUndefined();
    expect(getRow(MonitorType.VMware, "vmwareDatastoreName")).toBeUndefined();
    expect(
      getRow(MonitorType.VMware, "vmwareResourcePoolPath"),
    ).toBeUndefined();
  });

  it("shows every VMware resource filter key when all six are set", () => {
    const vmwareMonitor: MonitorStepVMwareMonitor = {
      vcenterIdentifier: "vcsa-prod",
      resourceFilters: {
        datacenterName: "DC-East",
        clusterName: "Prod-Cluster",
        hostName: "esxi-01.example.com",
        vmName: "web-01",
        datastoreName: "vsanDatastore",
        resourcePoolPath: "/DC-East/host/Prod-Cluster/Resources/web-tier",
      },
      metricViewConfig: METRIC_VIEW_CONFIG,
      rollingTime: RollingTime.Past5Minutes,
    };
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({ vmwareMonitor }),
      monitorType: MonitorType.VMware,
    });
    const byKey: Dictionary<MonitorStepViewRow> = {};
    for (const row of rows) {
      byKey[row.key] = row;
    }

    expect(byKey["vmwareDatacenterName"]?.value).toBe("DC-East");
    expect(byKey["vmwareClusterName"]?.value).toBe("Prod-Cluster");
    expect(byKey["vmwareHostName"]?.value).toBe("esxi-01.example.com");
    expect(byKey["vmwareVmName"]?.value).toBe("web-01");
    expect(byKey["vmwareDatastoreName"]?.value).toBe("vsanDatastore");
    expect(byKey["vmwareResourcePoolPath"]?.value).toBe(
      "/DC-East/host/Prod-Cluster/Resources/web-tier",
    );
  });

  it("shows the Docker Swarm cluster, service and node", () => {
    expect(getRow(MonitorType.DockerSwarm, "clusterIdentifier")?.value).toBe(
      "swarm-cluster",
    );
    expect(getRow(MonitorType.DockerSwarm, "swarmServiceName")?.value).toBe(
      "api",
    );
    expect(getRow(MonitorType.DockerSwarm, "swarmNodeName")?.value).toBe(
      "swarm-node-2",
    );
  });

  it("shows the Ceph cluster, OSD and pool", () => {
    expect(getRow(MonitorType.Ceph, "clusterIdentifier")?.value).toBe(
      "ceph-cluster",
    );
    expect(getRow(MonitorType.Ceph, "cephOsdId")?.value).toBe("osd.3");
    expect(getRow(MonitorType.Ceph, "cephPoolId")?.value).toBe("2");
  });

  it("shows the IoT fleet, scope and device", () => {
    expect(getRow(MonitorType.IoTDevice, "fleetIdentifier")?.value).toBe(
      "fleet-a",
    );
    expect(getRow(MonitorType.IoTDevice, "iotScope")?.value).toBe(
      IoTResourceScope.Device,
    );
    expect(getRow(MonitorType.IoTDevice, "iotDeviceId")?.value).toBe(
      "device-9",
    );
  });

  it("still renders the identity row when a metric monitor has no metrics selected yet", () => {
    const rows: Array<MonitorStepViewRow> = MonitorStepViewModel.getRows({
      monitorStep: buildStep({
        hostMonitor: {
          hostIdentifier: "web-9",
          metricViewConfig: { queryConfigs: [], formulaConfigs: [] },
          rollingTime: RollingTime.Past5Minutes,
        },
      }),
      monitorType: MonitorType.Host,
    });

    const metricNames: MonitorStepViewRow | undefined = rows.find(
      (row: MonitorStepViewRow) => {
        return row.key === "metricNames";
      },
    );

    expect(metricNames?.value).toEqual([]);
    expect(metricNames?.placeholder).toBe("No metrics selected");
  });
});

describe("MonitorStepViewModel metric helpers", () => {
  it("prefers the alias title and falls back to the bare metric name", () => {
    expect(
      MonitorStepViewModel.getMetricQueryTitles(METRIC_VIEW_CONFIG),
    ).toEqual([
      "CPU Usage (container.cpu.usage · Avg)",
      "container.memory.usage · Max",
    ]);
  });

  it("drops queries that name no metric at all", () => {
    expect(
      MonitorStepViewModel.getMetricQueryTitles({
        queryConfigs: [{ metricQueryData: { filterData: {} } }],
        formulaConfigs: [],
      }),
    ).toEqual([]);
  });

  it("survives a metric view config saved by an older build", () => {
    expect(
      MonitorStepViewModel.getMetricQueryTitles(
        undefined as unknown as MetricsViewConfig,
      ),
    ).toEqual([]);

    expect(
      MonitorStepViewModel.getMetricQueryTitles({
        queryConfigs: null,
        formulaConfigs: null,
      } as unknown as MetricsViewConfig),
    ).toEqual([]);
  });

  it("de-duplicates group-by keys across queries", () => {
    expect(
      MonitorStepViewModel.getMetricGroupByKeys({
        queryConfigs: [
          {
            metricQueryData: {
              filterData: { metricName: "a" },
              groupByAttributeKeys: ["host.name", "service.name"],
            },
          },
          {
            metricQueryData: {
              filterData: { metricName: "b" },
              groupByAttributeKeys: ["host.name"],
            },
          },
        ],
        formulaConfigs: [],
      }),
    ).toEqual(["host.name", "service.name"]);
  });

  it("reads the metric view config out of whichever telemetry shape the step uses", () => {
    expect(
      MonitorStepViewModel.getMetricsViewConfig(
        buildStepForMonitorType(MonitorType.Ceph),
      ).queryConfigs,
    ).toHaveLength(2);

    expect(
      MonitorStepViewModel.getMetricsViewConfig(
        buildStepForMonitorType(MonitorType.API),
      ),
    ).toEqual({ queryConfigs: [], formulaConfigs: [] });
  });

  it("reads the rolling time out of whichever telemetry shape the step uses", () => {
    expect(
      MonitorStepViewModel.getRollingTime(
        buildStepForMonitorType(MonitorType.IoTDevice),
      ),
    ).toBe(RollingTime.Past10Minutes);

    expect(
      MonitorStepViewModel.getRollingTime(
        buildStepForMonitorType(MonitorType.Proxmox),
      ),
    ).toBe(RollingTime.Past1Hour);

    expect(
      MonitorStepViewModel.getRollingTime(
        buildStepForMonitorType(MonitorType.OpenStack),
      ),
    ).toBe(RollingTime.Past15Minutes);

    expect(
      MonitorStepViewModel.getRollingTime(
        buildStepForMonitorType(MonitorType.VMware),
      ),
    ).toBe(RollingTime.Past30Minutes);

    expect(
      MonitorStepViewModel.getRollingTime(
        buildStepForMonitorType(MonitorType.XcpNg),
      ),
    ).toBe(RollingTime.Past2Hours);

    expect(
      MonitorStepViewModel.getRollingTime(
        buildStepForMonitorType(MonitorType.API),
      ),
    ).toBeUndefined();

    expect(MonitorStepViewModel.getRollingTime(undefined)).toBeUndefined();
  });

  it("offers a chart preview for every metric-backed monitor type and no others", () => {
    for (const monitorType of [
      MonitorType.Metrics,
      MonitorType.Kubernetes,
      MonitorType.Docker,
      MonitorType.Podman,
      MonitorType.Host,
      MonitorType.Proxmox,
      MonitorType.OpenStack,
      MonitorType.VMware,
      MonitorType.XcpNg,
      MonitorType.DockerSwarm,
      MonitorType.Ceph,
      MonitorType.IoTDevice,
    ]) {
      expect(MonitorStepViewModel.hasMetricPreview(monitorType)).toBe(true);
    }

    for (const monitorType of [
      MonitorType.API,
      MonitorType.Website,
      MonitorType.Logs,
      MonitorType.Traces,
      MonitorType.Exceptions,
      MonitorType.Manual,
    ]) {
      expect(MonitorStepViewModel.hasMetricPreview(monitorType)).toBe(false);
    }
  });
});

/*
 * The criteria page's chart preview charts what the monitor evaluates
 * (issue #5759). An infrastructure monitor's queries name only the metric:
 * the worker narrows each one to the resource the monitor watches, so the
 * queries charted as saved show that metric across every resource in the
 * project.
 */
describe("MonitorStepViewModel.getEvaluatedMetricsViewConfig", () => {
  const METRIC_BACKED_TYPES_BUILT_HERE: Array<MonitorType> = [
    MonitorType.Metrics,
    MonitorType.Kubernetes,
    MonitorType.Docker,
    MonitorType.Podman,
    MonitorType.Host,
    MonitorType.Proxmox,
    MonitorType.OpenStack,
    MonitorType.VMware,
    MonitorType.XcpNg,
    MonitorType.DockerSwarm,
    MonitorType.Ceph,
    MonitorType.IoTDevice,
  ];

  const attributesOf: (config: MetricsViewConfig) => Array<unknown> = (
    config: MetricsViewConfig,
  ): Array<unknown> => {
    return config.queryConfigs.map(
      (queryConfig: MetricQueryConfigData): unknown => {
        return queryConfig.metricQueryData.filterData.attributes;
      },
    );
  };

  const evaluated: (
    monitorType: MonitorType,
    monitorStep: MonitorStep | undefined,
  ) => MetricsViewConfig = (
    monitorType: MonitorType,
    monitorStep: MonitorStep | undefined,
  ): MetricsViewConfig => {
    return MonitorStepViewModel.getEvaluatedMetricsViewConfig({
      monitorType,
      monitorStep,
    });
  };

  // Issue #6266: the criteria page's Metric Preview of a service-limited monitor.
  it("reads a Metrics monitor limited to some services for those services only", () => {
    const services: Array<string> = [
      "44444444-4444-4444-8444-444444444444",
      "55555555-5555-4555-8555-555555555555",
    ];

    const config: MetricsViewConfig = evaluated(
      MonitorType.Metrics,
      buildStep({
        metricMonitor: {
          telemetryServiceIds: services as never,
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past15Minutes,
        },
      }),
    );

    expect(
      config.queryConfigs.map((queryConfig: MetricQueryConfigData) => {
        return queryConfig.metricQueryData.filterData.telemetryServiceIds;
      }),
    ).toEqual(
      METRIC_VIEW_CONFIG.queryConfigs.map(() => {
        return services;
      }),
    );

    // One read for every service carries no service filter, as before.
    const everyService: MetricsViewConfig = evaluated(
      MonitorType.Metrics,
      buildStep({
        metricMonitor: {
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past15Minutes,
        },
      }),
    );
    for (const queryConfig of everyService.queryConfigs) {
      expect(Object.keys(queryConfig.metricQueryData.filterData)).not.toContain(
        "telemetryServiceIds",
      );
    }
  });

  it("narrows a Host monitor's queries to its host, named as the worker resolves it", () => {
    const config: MetricsViewConfig = evaluated(
      MonitorType.Host,
      buildStep({
        hostMonitor: {
          hostIdentifier: "  Web-1 ",
          metricViewConfig: METRIC_VIEW_CONFIG,
          rollingTime: RollingTime.Past15Minutes,
        },
      }),
    );

    expect(attributesOf(config)).toEqual([
      { "resource.host.name": "web-1" },
      { "resource.host.name": "web-1" },
    ]);
    // The formula reads the narrowed queries, and is charted as written.
    expect(config.formulaConfigs).toEqual(METRIC_VIEW_CONFIG.formulaConfigs);
  });

  it("narrows a Kubernetes monitor's queries to its cluster and resource filters", () => {
    const config: MetricsViewConfig = evaluated(
      MonitorType.Kubernetes,
      buildStepForMonitorType(MonitorType.Kubernetes),
    );

    expect(config.queryConfigs).toHaveLength(2);
    for (const attributes of attributesOf(config)) {
      expect(attributes).toMatchObject({
        "resource.k8s.cluster.name": "prod-cluster",
        "resource.k8s.namespace.name": "payments",
      });
    }
  });

  it("narrows a Proxmox monitor's queries to its cluster and guest", () => {
    for (const attributes of attributesOf(
      evaluated(
        MonitorType.Proxmox,
        buildStepForMonitorType(MonitorType.Proxmox),
      ),
    )) {
      expect(attributes).toMatchObject({
        "resource.proxmox.cluster.name": "pve-cluster",
        id: "qemu/100",
      });
    }
  });

  it("narrows an XCP-ng monitor's queries to its pool, by UUID, and its filters", () => {
    for (const attributes of attributesOf(
      evaluated(MonitorType.XcpNg, buildStepForMonitorType(MonitorType.XcpNg)),
    )) {
      expect(attributes).toMatchObject({
        "resource.xcp_ng.pool.id": XCP_NG_POOL,
        "xcp_ng.scope": "sr",
        host_name: "xcp-host-01",
      });
    }
  });

  it("reads every metric-backed type as the overview's Metrics card does, and narrows every infrastructure one", () => {
    for (const monitorType of METRIC_BACKED_TYPES_BUILT_HERE) {
      const monitorStep: MonitorStep = buildStepForMonitorType(monitorType);
      const reads: MonitorStepMetricReads | null =
        MonitorStepMetricQueries.getReads({ monitorType, monitorStep });

      expect({ monitorType, read: reads !== null }).toEqual({
        monitorType,
        read: true,
      });

      const config: MetricsViewConfig = evaluated(monitorType, monitorStep);

      expect(config).toEqual({
        queryConfigs: reads!.queryConfigs,
        formulaConfigs: reads!.formulaConfigs,
      });

      if (monitorType !== MonitorType.Metrics) {
        expect({
          monitorType,
          narrowed:
            JSON.stringify(config) !==
            JSON.stringify(
              MonitorStepViewModel.getMetricsViewConfig(monitorStep),
            ),
        }).toEqual({ monitorType, narrowed: true });
      }
    }
  });

  it("keeps a Metrics monitor's queries as written, read for the services it is limited to", () => {
    const monitorStep: MonitorStep = buildStepForMonitorType(
      MonitorType.Metrics,
    );
    const written: MetricsViewConfig =
      MonitorStepViewModel.getMetricsViewConfig(monitorStep);
    const services: Array<string> = (
      monitorStep.data!.metricMonitor!.telemetryServiceIds || []
    ).map((serviceId: unknown): string => {
      return String(serviceId);
    });

    // The step this suite builds is limited to a service (issue #6266).
    expect(services.length).toBeGreaterThan(0);
    expect(evaluated(MonitorType.Metrics, monitorStep)).toEqual({
      ...written,
      queryConfigs: written.queryConfigs.map(
        (queryConfig: MetricQueryConfigData): MetricQueryConfigData => {
          return {
            ...queryConfig,
            metricQueryData: {
              ...queryConfig.metricQueryData,
              filterData: {
                ...queryConfig.metricQueryData.filterData,
                telemetryServiceIds: services,
              },
            },
          };
        },
      ),
    });
  });

  it("falls back to the step's own config for a type that is not metric-backed, and to nothing without a step", () => {
    expect(
      evaluated(MonitorType.API, buildStepForMonitorType(MonitorType.API)),
    ).toEqual({ queryConfigs: [], formulaConfigs: [] });

    expect(evaluated(MonitorType.Host, undefined)).toEqual({
      queryConfigs: [],
      formulaConfigs: [],
    });
  });

  it("leaves the saved step as it was", () => {
    for (const monitorType of METRIC_BACKED_TYPES_BUILT_HERE) {
      const monitorStep: MonitorStep = buildStepForMonitorType(monitorType);
      const before: string = JSON.stringify(monitorStep.data);

      evaluated(monitorType, monitorStep);

      expect(JSON.stringify(monitorStep.data)).toBe(before);
    }
  });
});

describe("MonitorStepViewModel.getRows — a grouped Logs monitor", () => {
  function groupedLogsRows(
    groupByAttributes: Array<string> | undefined,
  ): Array<MonitorStepViewRow> {
    const step: MonitorStep = buildStepForMonitorType(MonitorType.Logs);
    const data: MonitorStepType = step.data as MonitorStepType;

    data.logMonitor = {
      ...data.logMonitor!,
      groupByAttributes: groupByAttributes,
    };

    return MonitorStepViewModel.getRows({
      monitorStep: step,
      monitorType: MonitorType.Logs,
    });
  }

  it("lists the attributes the monitor raises one alert per group of", () => {
    const row: MonitorStepViewRow | undefined = groupedLogsRows([
      "con_name",
      "gw_name",
    ]).find((candidate: MonitorStepViewRow) => {
      return candidate.key === "logGroupByAttributes";
    });

    expect(row?.title).toBe("Group by Attributes");
    expect(row?.valueType).toBe(MonitorStepViewValueType.ArrayOfText);
    expect(row?.value).toEqual(["con_name", "gw_name"]);
  });

  it("shows no group-by row for a monitor that is not grouped", () => {
    for (const groupByAttributes of [undefined, [], ["  "]]) {
      expect(
        groupedLogsRows(groupByAttributes).find(
          (candidate: MonitorStepViewRow) => {
            return candidate.key === "logGroupByAttributes";
          },
        ),
      ).toBeUndefined();
    }
  });
});

describe("MonitorStepViewModel.getRows — an AI / LLM monitor", () => {
  function llmRows(
    llmMonitor: MonitorStepType["llmMonitor"] | undefined,
  ): Array<MonitorStepViewRow> {
    return MonitorStepViewModel.getRows({
      monitorStep: buildStep({ llmMonitor: llmMonitor }),
      monitorType: MonitorType.Llm,
    });
  }

  function row(
    rows: Array<MonitorStepViewRow>,
    key: string,
  ): MonitorStepViewRow | undefined {
    return rows.find((candidate: MonitorStepViewRow) => {
      return candidate.key === key;
    });
  }

  it("says what counts as a bad answer, in display order, how slow, which model, how far back and which apps", () => {
    const rows: Array<MonitorStepViewRow> = getRows(MonitorType.Llm);

    expect(
      rows.map((candidate: MonitorStepViewRow) => {
        return candidate.key;
      }),
    ).toEqual([
      "llmBadAnswerIssues",
      "llmSlowAnswerSeconds",
      "llmModel",
      "lastXSecondsOfCalls",
      "llmTelemetryServices",
    ]);
    expect(row(rows, "llmBadAnswerIssues")?.value).toEqual([
      "Failed",
      "Refused",
    ]);
    expect(row(rows, "llmBadAnswerIssues")?.valueType).toBe(
      MonitorStepViewValueType.ArrayOfText,
    );
    expect(row(rows, "llmSlowAnswerSeconds")?.value).toBe("30\u00A0seconds");
    expect(row(rows, "llmModel")?.value).toBe("gpt-4o");
    expect(row(rows, "lastXSecondsOfCalls")?.value).toBe("30\u00A0minutes");
    expect(row(rows, "llmTelemetryServices")?.valueType).toBe(
      MonitorStepViewValueType.TelemetryServices,
    );
    expect(row(rows, "llmTelemetryServices")?.value).toEqual([
      "55555555-5555-4555-8555-555555555555",
    ]);
  });

  it("a step saved without settings shows what the check really uses", () => {
    const rows: Array<MonitorStepViewRow> = llmRows(undefined);

    // Every problem counts, over the last 15 minutes, in every app.
    expect(row(rows, "llmBadAnswerIssues")?.value).toEqual([
      "Failed",
      "Refused",
      "Cut off",
      "Empty",
      "Flagged",
    ]);
    expect(row(rows, "lastXSecondsOfCalls")?.value).toBe("15\u00A0minutes");
    expect(row(rows, "llmSlowAnswerSeconds")).toBeUndefined();
    expect(row(rows, "llmModel")).toBeUndefined();
    expect(row(rows, "llmTelemetryServices")).toBeUndefined();
  });

  it("with no problem picked and a slow limit, says only slow answers count", () => {
    const rows: Array<MonitorStepViewRow> = llmRows({
      telemetryServiceIds: [],
      issues: [],
      slowAnswerSeconds: 45,
      model: "",
      lastXSecondsOfCalls: 900,
    });

    expect(row(rows, "llmBadAnswerIssues")?.value).toEqual([]);
    expect(row(rows, "llmBadAnswerIssues")?.placeholder).toBe(
      "Only slow answers count",
    );
    expect(row(rows, "llmSlowAnswerSeconds")?.value).toBe("45\u00A0seconds");
  });

  it("with no problem picked and no slow limit, every problem counts", () => {
    expect(
      row(
        llmRows({
          telemetryServiceIds: [],
          issues: [],
          slowAnswerSeconds: 0,
          model: "",
          lastXSecondsOfCalls: 900,
        }),
        "llmBadAnswerIssues",
      )?.value,
    ).toHaveLength(5);
  });

  it("the problems are words of the interface, shown in the reader's language", () => {
    const rows: Array<MonitorStepViewRow> = getRows(MonitorType.Llm);

    expect(row(rows, "llmBadAnswerIssues")?.translateValue).toBe(true);

    // Data the customer typed is not.
    for (const key of [
      "llmModel",
      "llmSlowAnswerSeconds",
      "lastXSecondsOfCalls",
    ]) {
      expect(row(rows, key)?.translateValue).toBeFalsy();
    }
  });
});

describe("MonitorStepViewModel.translateRowValue", () => {
  const GERMAN: Record<string, string> = {
    Failed: "Fehlgeschlagen",
    Refused: "Verweigert",
  };

  function translate(text: string): string | undefined {
    return GERMAN[text];
  }

  function rowOf(translateValue: boolean | undefined): MonitorStepViewRow {
    return {
      key: "k",
      title: "t",
      description: "d",
      valueType: MonitorStepViewValueType.ArrayOfText,
      value: [],
      placeholder: "p",
      translateValue: translateValue,
    };
  }

  it("translates each word of a translateValue row", () => {
    expect(
      MonitorStepViewModel.translateRowValue(
        rowOf(true),
        ["Failed", "Refused"],
        translate,
      ),
    ).toEqual(["Fehlgeschlagen", "Verweigert"]);
    expect(
      MonitorStepViewModel.translateRowValue(rowOf(true), "Failed", translate),
    ).toBe("Fehlgeschlagen");
  });

  it("keeps the English for a word without a translation", () => {
    expect(
      MonitorStepViewModel.translateRowValue(
        rowOf(true),
        ["Failed", "Flagged"],
        translate,
      ),
    ).toEqual(["Fehlgeschlagen", "Flagged"]);
  });

  it("leaves every other row as it is", () => {
    expect(
      MonitorStepViewModel.translateRowValue(
        rowOf(undefined),
        ["Failed"],
        translate,
      ),
    ).toEqual(["Failed"]);
    expect(
      MonitorStepViewModel.translateRowValue(rowOf(false), "Failed", translate),
    ).toBe("Failed");
  });

  it("a value that is not words is returned untouched", () => {
    expect(
      MonitorStepViewModel.translateRowValue(rowOf(true), 42, translate),
    ).toBe(42);
    expect(
      MonitorStepViewModel.translateRowValue(rowOf(true), undefined, translate),
    ).toBeUndefined();
  });
});

/*
 * A Security Events monitor's watchlist filters (#5391): read on its page as
 * the Events search writes them, the same in every language, as a rule's
 * YAML is; none, no row.
 */
describe("MonitorStepViewModel.getRows — a Security Events monitor's watchlist filters", () => {
  function watchlistRow(
    watchlistFilters: unknown,
  ): MonitorStepViewRow | undefined {
    const step: MonitorStep = buildStepForMonitorType(
      MonitorType.SecurityEvents,
    );
    const data: MonitorStepType = step.data as MonitorStepType;

    data.securityEventsMonitor = {
      ...data.securityEventsMonitor!,
      watchlistFilters: watchlistFilters as never,
    };

    return MonitorStepViewModel.getRows({
      monitorStep: step,
      monitorType: MonitorType.SecurityEvents,
    }).find((row: MonitorStepViewRow) => {
      return row.key === "securityEventWatchlistFilters";
    });
  }

  it("names each filter as the Events search writes it, a minus for one that keeps what is not on the list", () => {
    const row: MonitorStepViewRow | undefined = watchlistRow([
      { field: "principalUser", watchlist: "vip_users" },
      { field: "principalIp", watchlist: "admin_addresses", isNotOnList: true },
    ]);

    expect(row).toBeDefined();
    expect(row!.title).toBe("Filter by Watchlists");
    expect(row!.valueType).toBe(MonitorStepViewValueType.ArrayOfText);
    expect(row!.value).toEqual([
      "principalUser:%vip_users%",
      "-principalIp:%admin_addresses%",
    ]);
  });

  it("a row left unfinished is not named", () => {
    expect(
      watchlistRow([
        { field: "principalUser", watchlist: "" },
        { field: "principalHost", watchlist: "critical_hosts" },
      ])!.value,
    ).toEqual(["principalHost:%critical_hosts%"]);
  });

  it("a monitor that reads no watchlist shows no row for them", () => {
    expect(watchlistRow([])).toBeUndefined();
    expect(watchlistRow(undefined)).toBeUndefined();
  });
});
