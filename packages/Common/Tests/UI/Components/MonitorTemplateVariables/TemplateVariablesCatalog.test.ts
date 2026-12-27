import TemplateVariablesCatalog, {
  TemplateVariable,
  TemplateVariableGroup,
} from "../../../../UI/Components/MonitorTemplateVariables/TemplateVariablesCatalog";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import {
  TemplateVariable as EditorTemplateVariable,
  TemplateVariableGroup as EditorTemplateVariableGroup,
  TemplateVariableGroups,
} from "../../../../Types/Template/TemplateVariable";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

const RUST_NAMED_EXCEPTIONS: string = fs.readFileSync(
  path.resolve(
    __dirname,
    "../../../../../../rust/crates/ou-monitor/src/records/named_exceptions.rs",
  ),
  "utf8",
);

function rustConstUsize(name: string): number {
  const match: RegExpMatchArray | null = RUST_NAMED_EXCEPTIONS.match(
    new RegExp(`const ${name}:\\s*usize\\s*=\\s*([\\d_]+);`),
  );

  if (!match) {
    throw new Error(`Missing Rust constant ${name}`);
  }

  return Number((match[1] as string).replace(/_/g, ""));
}

const MAX_TEMPLATE_EXCEPTIONS: number = rustConstUsize("MAX_LISTED");
const MAX_TEMPLATE_EXCEPTION_MESSAGE_LENGTH: number =
  rustConstUsize("MAX_MESSAGE_LENGTH");

/*
 * Title of the monitor-identity group that getVariables always emits first,
 * and the title of the per-series labels group that only infrastructure
 * monitor types emit last. Declared once so the expectations below stay in
 * lockstep with the source strings.
 */
const MONITOR_GROUP_TITLE: string = "Monitor";
const SERIES_GROUP_TITLE: string = "Series Labels (per-host / per-container)";
const METRIC_GROUP_TITLE: string = "Metric";

/*
 * The ready-made renderings of the breaching series' identity
 * (seriesResourceSuffix and friends). Emitted for EVERY monitor type, right
 * after the identity group: MonitorTemplateUtil defines these
 * unconditionally, and they resolve to an empty string on an ungrouped
 * monitor rather than leaving a raw {{...}} in the rendered title.
 */
const RESOURCE_GROUP_TITLE: string = "Affected Resource";

/* Every getVariables() answer opens with these two, in this order. */
const ALWAYS_GROUP_TITLES: Array<string> = [
  MONITOR_GROUP_TITLE,
  RESOURCE_GROUP_TITLE,
];

/*
 * The eleven monitor types evaluated as metric series, which (a) get the
 * single "Metric" per-type group AND (b) additionally get the "Series Labels"
 * group. Written out rather than read from
 * MonitorTypeHelper.getMetricBackedMonitorTypes(), so this file disagrees
 * loudly if that list changes. IoT Device is one of them: the worker
 * evaluates it as metric series, so its templates get {{metricName}} and its
 * device labels like every other metric monitor's.
 */
const INFRA_TYPES: Array<MonitorType> = [
  MonitorType.Metrics,
  MonitorType.Kubernetes,
  MonitorType.Docker,
  MonitorType.Host,
  MonitorType.Podman,
  MonitorType.DockerSwarm,
  MonitorType.Proxmox,
  MonitorType.OpenStack,
  MonitorType.VMware,
  MonitorType.Ceph,
  MonitorType.StorageArray,
  MonitorType.IoTDevice,
];

/*
 * Monitor types that hit the `default` arm of perTypeGroup (returns null) and
 * are NOT in the metric list, so getVariables returns the identity group and
 * nothing else.
 */
const IDENTITY_ONLY_TYPES: Array<MonitorType> = [
  MonitorType.Manual,
  MonitorType.SQLQuery,
  MonitorType.Logs,
  MonitorType.Traces,
  MonitorType.Profiles,
];

interface PerTypeExpectation {
  monitorType: MonitorType;
  title: string;
  keys: Array<string>;
}

/*
 * Every monitor type that produces a per-type group, with the exact ordered
 * key list the source declares. Verifying the whole list (not just a sample)
 * guards against silent additions/removals and reordering.
 */
const PER_TYPE_EXPECTATIONS: Array<PerTypeExpectation> = [
  {
    monitorType: MonitorType.API,
    title: "Response",
    keys: [
      "isOnline",
      "responseStatusCode",
      "responseTimeInMs",
      "responseBody",
      "responseHeaders",
    ],
  },
  {
    monitorType: MonitorType.Website,
    title: "Response",
    keys: [
      "isOnline",
      "responseStatusCode",
      "responseTimeInMs",
      "responseBody",
      "responseHeaders",
    ],
  },
  {
    monitorType: MonitorType.IncomingRequest,
    title: "Incoming Request",
    keys: [
      "requestMethod",
      "requestBody",
      "requestHeaders",
      "incomingRequestReceivedAt",
    ],
  },
  {
    monitorType: MonitorType.IncomingEmail,
    title: "Incoming Email",
    keys: [
      "emailSubject",
      "emailFrom",
      "emailTo",
      "emailBody",
      "emailReceivedAt",
    ],
  },
  {
    monitorType: MonitorType.Ping,
    title: "Connectivity",
    keys: ["isOnline", "responseTimeInMs", "isTimeout", "failureCause"],
  },
  {
    monitorType: MonitorType.IP,
    title: "Connectivity",
    keys: ["isOnline", "responseTimeInMs", "isTimeout", "failureCause"],
  },
  {
    monitorType: MonitorType.Port,
    title: "Connectivity",
    keys: ["isOnline", "responseTimeInMs", "isTimeout", "failureCause"],
  },
  {
    monitorType: MonitorType.SSLCertificate,
    title: "SSL Certificate",
    keys: [
      "commonName",
      "organization",
      "organizationalUnit",
      "locality",
      "state",
      "country",
      "expiresAt",
      "createdAt",
      "isSelfSigned",
      "serialNumber",
      "fingerprint",
      "fingerprint256",
      "isOnline",
      "failureCause",
    ],
  },
  {
    monitorType: MonitorType.Server,
    title: "Server Metrics",
    keys: [
      "hostname",
      "cpuUsagePercent",
      "cpuCores",
      "memoryUsagePercent",
      "memoryFreePercent",
      "memoryTotalBytes",
      "diskMetrics",
      "processes",
      "requestReceivedAt",
      "failureCause",
    ],
  },
  {
    monitorType: MonitorType.CustomJavaScriptCode,
    title: "Custom Code",
    keys: [
      "result",
      "executionTimeInMs",
      "scriptError",
      "logMessages",
      "failureCause",
    ],
  },
  {
    monitorType: MonitorType.SyntheticMonitor,
    title: "Synthetic Monitor",
    keys: ["syntheticResponses", "failureCause"],
  },
  {
    monitorType: MonitorType.NetworkDevice,
    title: "Network Device (SNMP)",
    keys: [
      "isOnline",
      "responseTimeInMs",
      "isTimeout",
      "failureCause",
      "oidResponses",
      "sysName",
      "sysDescr",
      "sysObjectId",
      "sysLocation",
      "downInterfaces",
      "interfacesTotal",
      "interfacesUp",
      "interfacesDown",
      "interfaceWalkFailure",
      "trapOid",
      "trapSourceIp",
      "trapVarbinds",
      // The interface a trap names, and an RMON alarm's (an MDS port monitor's).
      "trapInterface",
      "trapAlarmCounter",
      "trapAlarmValue",
      "trapAlarmThreshold",
      "trapAlarmDirection",
      "tables.<key>.rowCount",
      "tables.<key>.unhealthyRows",
      "tables.<key>.rows",
      "snmpTable",
      "snmpTableRow",
    ],
  },
  {
    monitorType: MonitorType.DNS,
    title: "DNS",
    keys: [
      "isOnline",
      "responseTimeInMs",
      "isTimeout",
      "isDnssecValid",
      "failureCause",
      "records",
      "recordValues",
    ],
  },
  {
    monitorType: MonitorType.Domain,
    title: "Domain",
    keys: [
      "isOnline",
      "domainName",
      "lookupMethod",
      "registrar",
      "createdDate",
      "updatedDate",
      "expiresDate",
      "nameServers",
      "domainStatus",
      "dnssec",
      "responseTimeInMs",
      "failureCause",
    ],
  },
  {
    monitorType: MonitorType.DNSSEC,
    title: "DNSSEC",
    keys: [
      "isOnline",
      "domainName",
      "isZoneSigned",
      "isParentDsPresent",
      "isChainValid",
      "resolverConsensusAd",
      "isNameserverConsistent",
      "earliestSignatureExpiration",
      "daysUntilSignatureExpiry",
      "dnskeyCount",
      "dsRecordCount",
      "rrsigCount",
      "responseTimeInMs",
      "failureCause",
    ],
  },
  {
    monitorType: MonitorType.Database,
    title: "Database Health",
    keys: [
      "isOnline",
      "responseTimeInMs",
      "failureCause",
      "connectionError",
      "engineVersion",
      "collectedGroups",
      "unavailableGroups",
      "collectionIssueSummary",
      "metrics",
    ],
  },
  {
    monitorType: MonitorType.ExternalStatusPage,
    title: "External Status Page",
    keys: [
      "overallStatus",
      "activeIncidentCount",
      "componentStatuses",
      "provider",
      "componentGroup",
      "componentName",
      "componentNames",
      "isOnline",
      "responseTimeInMs",
      "failureCause",
    ],
  },
  {
    monitorType: MonitorType.NTP,
    title: "NTP",
    keys: [
      "isOnline",
      "isSynchronized",
      "stratum",
      "clockOffsetInMs",
      "referenceId",
      "leapIndicator",
      "kissCode",
      "responseTimeInMs",
      "roundTripDelayInMs",
      "rootDelayInMs",
      "rootDispersionInMs",
      "serverTime",
      "referenceTime",
      "serverAddress",
      "port",
      "isTimeout",
      "failureCause",
    ],
  },
  {
    monitorType: MonitorType.Exceptions,
    title: "Exceptions",
    keys: [
      "exceptionCount",
      "exceptions",
      "exceptions[0].type",
      "exceptions[0].message",
      "exceptions[0].serviceName",
      "exceptions[0].environment",
      "exceptions[0].occurrenceCount",
      "exceptions[0].url",
      "exceptions[0].stackTrace",
    ],
  },
];

/*
 * Small helpers so each `it` stays about a single behaviour. These are plain
 * function declarations (not arrow consts) to keep the typedef rule happy
 * without annotating the variable itself.
 */
function keysOf(group: TemplateVariableGroup): Array<string> {
  return group.variables.map((variable: TemplateVariable): string => {
    return variable.key;
  });
}

function titlesOf(groups: Array<TemplateVariableGroup>): Array<string> {
  return groups.map((group: TemplateVariableGroup): string => {
    return group.title;
  });
}

function findGroup(
  groups: Array<TemplateVariableGroup>,
  title: string,
): TemplateVariableGroup | undefined {
  return groups.find((group: TemplateVariableGroup): boolean => {
    return group.title === title;
  });
}

describe("TemplateVariablesCatalog.getVariables - monitor identity group", () => {
  it("always emits the identity group first, for every monitor type in the enum", () => {
    const allTypes: Array<MonitorType> = Object.values(
      MonitorType,
    ) as Array<MonitorType>;

    for (const monitorType of allTypes) {
      const groups: Array<TemplateVariableGroup> =
        TemplateVariablesCatalog.getVariables({ monitorType });

      expect(groups.length).toBeGreaterThanOrEqual(1);
      expect(groups[0]?.title).toBe(MONITOR_GROUP_TITLE);
    }
  });

  it("exposes exactly monitorName and monitorId with their example values", () => {
    const groups: Array<TemplateVariableGroup> =
      TemplateVariablesCatalog.getVariables({ monitorType: MonitorType.API });

    const identity: TemplateVariableGroup | undefined = findGroup(
      groups,
      MONITOR_GROUP_TITLE,
    );

    expect(identity).toBeDefined();
    expect(keysOf(identity as TemplateVariableGroup)).toEqual([
      "monitorName",
      "monitorId",
    ]);
    expect(identity?.variables[0]?.example).toBe("Production API");
    expect(identity?.variables[1]?.example).toBe(
      "a0f78958-da0a-4775-9fd9-c9fc63d3456f",
    );
    expect(identity?.description).toContain("Identity of the monitor");
  });
});

describe("TemplateVariablesCatalog.getVariables - per-type groups", () => {
  for (const expectation of PER_TYPE_EXPECTATIONS) {
    it(`emits the "${expectation.title}" group with the expected keys for ${expectation.monitorType}`, () => {
      const groups: Array<TemplateVariableGroup> =
        TemplateVariablesCatalog.getVariables({
          monitorType: expectation.monitorType,
        });

      const perType: TemplateVariableGroup | undefined = findGroup(
        groups,
        expectation.title,
      );

      expect(perType).toBeDefined();
      expect(keysOf(perType as TemplateVariableGroup)).toEqual(
        expectation.keys,
      );
    });
  }

  it("orders the identity and resource groups before the per-type group", () => {
    const groups: Array<TemplateVariableGroup> =
      TemplateVariablesCatalog.getVariables({ monitorType: MonitorType.DNS });

    expect(titlesOf(groups)).toEqual([...ALWAYS_GROUP_TITLES, "DNS"]);
  });

  it("treats API and Website as the same case (identical Response group)", () => {
    const apiGroups: Array<TemplateVariableGroup> =
      TemplateVariablesCatalog.getVariables({ monitorType: MonitorType.API });
    const websiteGroups: Array<TemplateVariableGroup> =
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.Website,
      });

    expect(findGroup(apiGroups, "Response")).toEqual(
      findGroup(websiteGroups, "Response"),
    );
  });

  it("treats Ping, IP and Port as the same Connectivity case", () => {
    const pingResponse: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({ monitorType: MonitorType.Ping }),
      "Connectivity",
    );
    const ipResponse: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({ monitorType: MonitorType.IP }),
      "Connectivity",
    );
    const portResponse: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({ monitorType: MonitorType.Port }),
      "Connectivity",
    );

    expect(pingResponse).toEqual(ipResponse);
    expect(ipResponse).toEqual(portResponse);
  });

  it("gives the Response group a description while the Incoming Request group has none", () => {
    const responseGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({ monitorType: MonitorType.API }),
      "Response",
    );
    const incomingGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.IncomingRequest,
      }),
      "Incoming Request",
    );

    expect(responseGroup?.description).toBeDefined();
    expect(responseGroup?.description?.length).toBeGreaterThan(0);
    expect(incomingGroup?.description).toBeUndefined();
  });

  it("leaves responseHeaders without an example while responseBody has one", () => {
    const responseGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({ monitorType: MonitorType.API }),
      "Response",
    );

    const responseHeaders: TemplateVariable | undefined =
      responseGroup?.variables.find((variable: TemplateVariable): boolean => {
        return variable.key === "responseHeaders";
      });
    const responseBody: TemplateVariable | undefined =
      responseGroup?.variables.find((variable: TemplateVariable): boolean => {
        return variable.key === "responseBody";
      });

    expect(responseHeaders?.example).toBeUndefined();
    expect(responseBody?.example).toBe('{"status":"degraded"}');
  });

  it("includes SNMP trap and interface variables for a Network Device monitor", () => {
    const snmpGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.NetworkDevice,
      }),
      "Network Device (SNMP)",
    );

    const keys: Array<string> = keysOf(snmpGroup as TemplateVariableGroup);

    expect(keys).toEqual(expect.arrayContaining(["trapOid", "trapVarbinds"]));
    expect(keys).toEqual(
      expect.arrayContaining(["interfacesUp", "interfacesDown"]),
    );
  });
});

describe("TemplateVariablesCatalog.getVariables - identity-only monitor types", () => {
  for (const monitorType of IDENTITY_ONLY_TYPES) {
    it(`returns only the always-on groups for ${monitorType} (default branch, no series labels)`, () => {
      const groups: Array<TemplateVariableGroup> =
        TemplateVariablesCatalog.getVariables({ monitorType });

      expect(titlesOf(groups)).toEqual(ALWAYS_GROUP_TITLES);
    });
  }
});

/*
 * IoT Device monitors. The worker evaluates them as metric series and the
 * server gives their templates {{metricName}} and, grouped by device, the
 * device's labels (MonitorTemplateUtilIoTDevice.test.ts). The list under the
 * editor used to leave both out, so it never offered {{device.id}} on a
 * monitor grouped by it.
 */
describe("TemplateVariablesCatalog.getVariables - IoT Device", () => {
  it("offers the Metric group's {{metricName}}", () => {
    const metricGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.IoTDevice,
      }),
      METRIC_GROUP_TITLE,
    );

    expect(metricGroup).toBeDefined();
    expect(keysOf(metricGroup as TemplateVariableGroup)).toEqual([
      "metricName",
    ]);
  });

  it("offers a device-grouped monitor's device.id as a series label", () => {
    const groups: Array<TemplateVariableGroup> =
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.IoTDevice,
        seriesAttributeKeys: ["device.id"],
      });

    expect(titlesOf(groups)).toEqual([
      ...ALWAYS_GROUP_TITLES,
      METRIC_GROUP_TITLE,
      SERIES_GROUP_TITLE,
    ]);
    expect(
      keysOf(findGroup(groups, SERIES_GROUP_TITLE) as TemplateVariableGroup),
    ).toEqual(["device.id"]);
  });

  it("shows the Group By guidance on an ungrouped IoT monitor", () => {
    const seriesGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.IoTDevice,
      }),
      SERIES_GROUP_TITLE,
    );

    expect(seriesGroup).toBeDefined();
    expect(seriesGroup?.variables).toEqual([]);
    expect(seriesGroup?.description).toContain("Group By");
  });

  it("offers the editor the same groups and variables as a Metrics monitor with the same Group By", () => {
    const namesOf: (
      monitorType: MonitorType,
    ) => Array<[string | undefined, Array<string>]> = (
      monitorType: MonitorType,
    ): Array<[string | undefined, Array<string>]> => {
      return TemplateVariablesCatalog.getTemplateVariableGroups({
        monitorType,
        seriesAttributeKeys: ["device.id"],
      }).map(
        (
          group: EditorTemplateVariableGroup,
        ): [string | undefined, Array<string>] => {
          return [
            group.title,
            group.variables.map((variable: EditorTemplateVariable): string => {
              return variable.name;
            }),
          ];
        },
      );
    };

    expect(namesOf(MonitorType.IoTDevice)).toEqual(
      namesOf(MonitorType.Metrics),
    );
  });

  it("gives {{metricName}} an IoT metric as its example, not a container's", () => {
    const metricGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.IoTDevice,
      }),
      METRIC_GROUP_TITLE,
    );

    expect(metricGroup?.variables[0]?.example).toBe("iot_device_up");
    expect(metricGroup?.variables[0]?.description).toBe(
      "The name of the metric the monitor's first query reads.",
    );
  });
});

describe("TemplateVariablesCatalog.getVariables - infrastructure series labels", () => {
  for (const monitorType of INFRA_TYPES) {
    it(`emits identity, resource, Metric and series-labels groups in order for ${monitorType}`, () => {
      const groups: Array<TemplateVariableGroup> =
        TemplateVariablesCatalog.getVariables({
          monitorType,
          seriesAttributeKeys: ["region"],
        });

      expect(titlesOf(groups)).toEqual([
        ...ALWAYS_GROUP_TITLES,
        METRIC_GROUP_TITLE,
        SERIES_GROUP_TITLE,
      ]);
    });
  }

  it("exposes the single metricName variable in the Metric group", () => {
    const metricGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.Metrics,
      }),
      METRIC_GROUP_TITLE,
    );

    expect(keysOf(metricGroup as TemplateVariableGroup)).toEqual([
      "metricName",
    ]);
    expect(metricGroup?.variables[0]?.example).toBe("container.cpu.time");
  });

  it("returns an empty series group with the 'Group By' guidance when no attribute keys are given", () => {
    const groups: Array<TemplateVariableGroup> =
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.Kubernetes,
      });

    const seriesGroup: TemplateVariableGroup | undefined = findGroup(
      groups,
      SERIES_GROUP_TITLE,
    );

    expect(seriesGroup).toBeDefined();
    expect(seriesGroup?.variables).toEqual([]);
    expect(seriesGroup?.description).toContain("Group By");
  });

  it("treats an explicit empty array the same as omitting the keys", () => {
    const omitted: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({ monitorType: MonitorType.Host }),
      SERIES_GROUP_TITLE,
    );
    const emptyArray: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.Host,
        seriesAttributeKeys: [],
      }),
      SERIES_GROUP_TITLE,
    );

    expect(emptyArray).toEqual(omitted);
    expect(emptyArray?.variables).toEqual([]);
  });

  it("maps each attribute key to a variable, preserving order and count", () => {
    const seriesGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.Docker,
        seriesAttributeKeys: ["region", "host.name", "az"],
      }),
      SERIES_GROUP_TITLE,
    );

    expect(keysOf(seriesGroup as TemplateVariableGroup)).toEqual([
      "region",
      "host.name",
      "az",
    ]);
  });

  it("preserves duplicate attribute keys as separate variables (no dedupe)", () => {
    const seriesGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.Ceph,
        seriesAttributeKeys: ["host.name", "host.name"],
      }),
      SERIES_GROUP_TITLE,
    );

    expect(seriesGroup?.variables.length).toBe(2);
  });

  it("offers a storage array monitor's object labels as series variables", () => {
    const seriesGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.StorageArray,
        seriesAttributeKeys: ["name", "component_name"],
      }),
      SERIES_GROUP_TITLE,
    );

    expect(keysOf(seriesGroup as TemplateVariableGroup)).toEqual([
      "name",
      "component_name",
    ]);
  });

  it("wraps each attribute key in backticks inside its description", () => {
    const seriesGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.Proxmox,
        seriesAttributeKeys: ["region"],
      }),
      SERIES_GROUP_TITLE,
    );

    expect(seriesGroup?.variables[0]?.description).toBe(
      "Value of `region` for the series that breached the threshold.",
    );
  });

  it("uses the curated example for host.name, container name, and undefined otherwise", () => {
    const seriesGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.Metrics,
        seriesAttributeKeys: [
          "host.name",
          "resource.k8s.container.name",
          "region",
        ],
      }),
      SERIES_GROUP_TITLE,
    );

    expect(seriesGroup?.variables[0]?.example).toBe("prod-db-01");
    expect(seriesGroup?.variables[1]?.example).toBe("mariadb");
    expect(seriesGroup?.variables[2]?.example).toBeUndefined();
  });

  it("swaps the description to the per-series wording once keys exist", () => {
    const seriesGroup: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.DockerSwarm,
        seriesAttributeKeys: ["host.name"],
      }),
      SERIES_GROUP_TITLE,
    );

    expect(seriesGroup?.description).toContain(
      "One incident fires per unique combination",
    );
    expect(seriesGroup?.description).not.toContain("Group By");
  });
});

describe("TemplateVariablesCatalog.getVariables - non-infra types ignore series keys", () => {
  it("does not add a series group for an API monitor even with attribute keys", () => {
    const groups: Array<TemplateVariableGroup> =
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.API,
        seriesAttributeKeys: ["host.name", "region"],
      });

    expect(findGroup(groups, SERIES_GROUP_TITLE)).toBeUndefined();
    expect(titlesOf(groups)).toEqual([...ALWAYS_GROUP_TITLES, "Response"]);
  });
});

describe("TemplateVariablesCatalog.getVariables - structural invariants", () => {
  const allTypes: Array<MonitorType> = Object.values(
    MonitorType,
  ) as Array<MonitorType>;

  it("returns between two and four groups for every monitor type, always opening with the two unconditional ones", () => {
    for (const monitorType of allTypes) {
      const groups: Array<TemplateVariableGroup> =
        TemplateVariablesCatalog.getVariables({
          monitorType,
          seriesAttributeKeys: ["host.name"],
        });

      /* Identity + Affected Resource, then at most a per-type and a series group. */
      expect(groups.length).toBeGreaterThanOrEqual(2);
      expect(groups.length).toBeLessThanOrEqual(4);
      expect(titlesOf(groups).slice(0, 2)).toEqual(ALWAYS_GROUP_TITLES);
    }
  });

  it("gives every variable a non-empty key and description, with example being a string or undefined", () => {
    for (const monitorType of allTypes) {
      const groups: Array<TemplateVariableGroup> =
        TemplateVariablesCatalog.getVariables({
          monitorType,
          seriesAttributeKeys: ["host.name", "region"],
        });

      for (const group of groups) {
        expect(group.title.length).toBeGreaterThan(0);

        for (const variable of group.variables) {
          expect(typeof variable.key).toBe("string");
          expect(variable.key.length).toBeGreaterThan(0);
          expect(typeof variable.description).toBe("string");
          expect(variable.description.length).toBeGreaterThan(0);

          if (variable.example !== undefined) {
            expect(typeof variable.example).toBe("string");
          }
        }
      }
    }
  });

  it("keeps variable keys unique within every non-series group", () => {
    for (const monitorType of allTypes) {
      const groups: Array<TemplateVariableGroup> =
        TemplateVariablesCatalog.getVariables({ monitorType });

      for (const group of groups) {
        if (group.title === SERIES_GROUP_TITLE) {
          continue;
        }

        const keys: Array<string> = keysOf(group);
        const uniqueKeys: Set<string> = new Set<string>(keys);
        expect(uniqueKeys.size).toBe(keys.length);
      }
    }
  });
});

describe("TemplateVariablesCatalog.getVariables - determinism and isolation", () => {
  it("returns deeply equal output across repeated calls with the same input", () => {
    const first: Array<TemplateVariableGroup> =
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.Kubernetes,
        seriesAttributeKeys: ["host.name", "region"],
      });
    const second: Array<TemplateVariableGroup> =
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.Kubernetes,
        seriesAttributeKeys: ["host.name", "region"],
      });

    expect(first).toEqual(second);
  });

  it("hands back a fresh array instance each call (no shared mutable state)", () => {
    const first: Array<TemplateVariableGroup> =
      TemplateVariablesCatalog.getVariables({ monitorType: MonitorType.DNS });
    const second: Array<TemplateVariableGroup> =
      TemplateVariablesCatalog.getVariables({ monitorType: MonitorType.DNS });

    expect(first).not.toBe(second);

    first.push({ title: "Injected", variables: [] });
    expect(titlesOf(second)).not.toContain("Injected");
  });
});

/*
 * The same catalog as a template editor offers it: a monitor criteria's
 * incident and alert descriptions and remediation notes list these under the
 * Markdown editor and behind its Insert variable button.
 */
describe("TemplateVariablesCatalog.getTemplateVariableGroups", () => {
  it.each([
    [MonitorType.API, undefined],
    [MonitorType.SSLCertificate, undefined],
    [MonitorType.IncomingEmail, undefined],
    [MonitorType.Kubernetes, ["host.name", "region"]],
    [MonitorType.Metrics, undefined],
  ])(
    "for %s, the same groups, in the same order, with the same variables and examples",
    (
      monitorType: MonitorType,
      seriesAttributeKeys: Array<string> | undefined,
    ) => {
      const catalog: Array<TemplateVariableGroup> =
        TemplateVariablesCatalog.getVariables({
          monitorType,
          seriesAttributeKeys,
        });

      const groups: TemplateVariableGroups =
        TemplateVariablesCatalog.getTemplateVariableGroups({
          monitorType,
          seriesAttributeKeys,
        });

      expect(groups).toEqual(
        catalog.map((group: TemplateVariableGroup) => {
          return {
            title: group.title,
            description: group.description,
            variables: group.variables.map((variable: TemplateVariable) => {
              return {
                name: variable.key,
                description: variable.description,
                example: variable.example,
              };
            }),
          };
        }),
      );
    },
  );

  it("offers a grouped monitor's series labels by their attribute key", () => {
    const names: Array<string> =
      TemplateVariablesCatalog.getTemplateVariableGroups({
        monitorType: MonitorType.Kubernetes,
        seriesAttributeKeys: ["host.name"],
      }).flatMap((group: EditorTemplateVariableGroup): Array<string> => {
        return group.variables.map(
          (variable: EditorTemplateVariable): string => {
            return variable.name;
          },
        );
      });

    expect(names).toContain("monitorName");
    expect(names).toContain("host.name");
  });
});

/*
 * Incoming Email monitors. The docs promised these variables long before the
 * picker listed them, so the group is pinned on its own: what it offers, and
 * what it tells the reader about titles, masking and scheduled checks. Its
 * keys are held to the server by MonitorTemplateUtilIncomingEmail.test.ts.
 */
describe("TemplateVariablesCatalog.getVariables - Incoming Email", () => {
  const INCOMING_EMAIL_GROUP_TITLE: string = "Incoming Email";

  function incomingEmailGroup(): TemplateVariableGroup {
    const group: TemplateVariableGroup | undefined = findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.IncomingEmail,
      }),
      INCOMING_EMAIL_GROUP_TITLE,
    );

    expect(group).toBeDefined();
    return group!;
  }

  function variable(key: string): TemplateVariable {
    const found: TemplateVariable | undefined =
      incomingEmailGroup().variables.find(
        (candidate: TemplateVariable): boolean => {
          return candidate.key === key;
        },
      );

    expect(found).toBeDefined();
    return found!;
  }

  it("follows the identity and resource groups, with no series labels even when attribute keys are passed", () => {
    const groups: Array<TemplateVariableGroup> =
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.IncomingEmail,
        seriesAttributeKeys: ["host.name"],
      });

    expect(titlesOf(groups)).toEqual([
      ...ALWAYS_GROUP_TITLES,
      INCOMING_EMAIL_GROUP_TITLE,
    ]);
  });

  it("is offered to Incoming Email monitors only", () => {
    for (const monitorType of Object.values(
      MonitorType,
    ) as Array<MonitorType>) {
      if (monitorType === MonitorType.IncomingEmail) {
        continue;
      }

      expect(
        titlesOf(TemplateVariablesCatalog.getVariables({ monitorType })),
      ).not.toContain(INCOMING_EMAIL_GROUP_TITLE);
    }
  });

  it("says a scheduled check uses the last email, and how much of a value a title gets", () => {
    const description: string = incomingEmailGroup().description || "";

    expect(description).toContain(
      "A scheduled check for missing email uses the last email received.",
    );
    expect(description).toContain(
      "In a title, each value is cut to one line of at most",
    );
  });

  it("shows the recipient's example masked, the way {{emailTo}} renders the monitor's address", () => {
    expect(variable("emailTo").example).toContain("[REDACTED]@");
    expect(variable("emailTo").description).toContain(
      "This monitor's own address is masked.",
    );
  });

  it("gives the received time's example in the ISO 8601 form it renders in, and says when it is empty", () => {
    expect(variable("emailReceivedAt").example).toMatch(
      /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/,
    );
    expect(variable("emailReceivedAt").description).toContain(
      "Empty until the first email arrives.",
    );
  });

  it("offers the editor every email variable", () => {
    const names: Array<string> =
      TemplateVariablesCatalog.getTemplateVariableGroups({
        monitorType: MonitorType.IncomingEmail,
      }).flatMap((group: EditorTemplateVariableGroup): Array<string> => {
        return group.variables.map(
          (editorVariable: EditorTemplateVariable): string => {
            return editorVariable.name;
          },
        );
      });

    expect(names).toEqual(
      expect.arrayContaining([
        "monitorName",
        "emailSubject",
        "emailFrom",
        "emailTo",
        "emailBody",
        "emailReceivedAt",
      ]),
    );
  });
});

/*
 * Exceptions monitors (#12517): what ExceptionMonitorTemplateExceptions
 * gives an incident's or alert's templates, offered where people look for
 * variables.
 */
describe("TemplateVariablesCatalog.getVariables - Exceptions", () => {
  // One exception as the templates get it: every field, so none is missed.
  const ITEM: Record<string, string | number> = {
    type: "TypeError",
    message: "Cannot read properties of undefined (reading 'id')",
    stackTrace: "TypeError: ...",
    serviceName: "checkout-api",
    environment: "production",
    occurrenceCount: 17,
    url: "https://oneuptime.example.com/dashboard/p/exceptions/e",
  };

  function exceptionsGroup(): TemplateVariableGroup {
    return findGroup(
      TemplateVariablesCatalog.getVariables({
        monitorType: MonitorType.Exceptions,
      }),
      "Exceptions",
    )!;
  }

  it("offers every field of an exception, by the first one's position, and names each in the list's own entry", () => {
    const keys: Array<string> = keysOf(exceptionsGroup());
    const fields: Array<string> = keys
      .filter((key: string): boolean => {
        return key.startsWith("exceptions[0].");
      })
      .map((key: string): string => {
        return key.slice("exceptions[0].".length);
      });

    expect([...fields].sort()).toEqual(Object.keys(ITEM).sort());

    const list: TemplateVariable = exceptionsGroup().variables.find(
      (variable: TemplateVariable): boolean => {
        return variable.key === "exceptions";
      },
    )!;

    for (const field of Object.keys(ITEM)) {
      expect(list.description).toContain(field);
    }
  });

  it("says how many it lists, and how to place one or every one", () => {
    const description: string = exceptionsGroup().description || "";

    expect(description).toContain(`at most ${MAX_TEMPLATE_EXCEPTIONS}`);
    expect(description).toContain("{{exceptions[0].message}}");
    expect(description).toContain("{{#each exceptions}}");
  });

  it("gives the message's bound as it is", () => {
    const message: TemplateVariable = exceptionsGroup().variables.find(
      (variable: TemplateVariable): boolean => {
        return variable.key === "exceptions[0].message";
      },
    )!;

    expect(message.description).toContain(
      MAX_TEMPLATE_EXCEPTION_MESSAGE_LENGTH.toLocaleString("en-US"),
    );
  });

  it("offers the editor every exception variable", () => {
    const names: Array<string> =
      TemplateVariablesCatalog.getTemplateVariableGroups({
        monitorType: MonitorType.Exceptions,
      }).flatMap((group: EditorTemplateVariableGroup): Array<string> => {
        return group.variables.map(
          (editorVariable: EditorTemplateVariable): string => {
            return editorVariable.name;
          },
        );
      });

    expect(names).toEqual(
      expect.arrayContaining([
        "monitorName",
        "exceptionCount",
        "exceptions",
        "exceptions[0].type",
        "exceptions[0].message",
        "exceptions[0].url",
      ]),
    );
  });

  it("is offered to no other monitor type", () => {
    for (const monitorType of Object.values(
      MonitorType,
    ) as Array<MonitorType>) {
      if (monitorType === MonitorType.Exceptions) {
        continue;
      }

      expect(
        TemplateVariablesCatalog.getVariables({ monitorType }).flatMap(
          (group: TemplateVariableGroup): Array<string> => {
            return keysOf(group);
          },
        ),
      ).not.toContain("exceptions");
    }
  });
});
