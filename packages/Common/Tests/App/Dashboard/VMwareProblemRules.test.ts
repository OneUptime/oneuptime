import { describe, expect, test } from "@jest/globals";
import VMwareResource from "../../../Models/DatabaseModels/VMwareResource";
import Route from "../../../Types/API/Route";
import { VMwareResourceKind } from "../../../Types/Monitor/MonitorStepVMwareMonitor";
import { VMwareDefaultAlarm } from "../../../Types/VMware/VMwareProblems";
import {
  VMWARE_PROBLEM_PARTS_NAMED,
  VMwareAssessment,
  VMwareHostState,
  assessVMwareCluster,
  assessVMwareClusterWithHosts,
  assessVMwareDatastore,
  assessVMwareDatastoreProblems,
  assessVMwareHost,
  assessVMwareHostProblems,
  assessVMwareVirtualMachine,
  countVMwareMarkedParts,
  getVMwareAttentionItems,
  getVMwareClusterStatus,
  getVMwareDatastoreStatus,
  getVMwareHealth,
  getVMwareHostState,
  getVMwareHostStatus,
  getVMwareVirtualMachineStatus,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/Utils/VMwareHealth";
import {
  ResourceAttentionItem,
  ResourceAttentionSeverity,
  ResourceAttentionText,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourcePart/ResourceAttention";
import {
  VMwareListContext,
  toVMwareListResource,
  toVMwareListResources,
} from "../../../../App/FeatureSet/Dashboard/src/Components/VMware/VMwareResourceColumns";
import { InfrastructureResource } from "../../../../App/FeatureSet/Dashboard/src/Components/Infrastructure/ResourceTable";

/*
 * What vCenter itself reports as wrong, by the rules every VMware page reads
 * (#21623). Needs attention said "4 hosts with a critical alarm" and led to
 * a list of eighty hosts that all seemed well. So:
 *
 *   - a part is named with its alarm or configuration issue as far as its
 *     row says (a probe names each, the VMware agent counts a host's and a
 *     datastore's alarms, an earlier one of either says nothing per part);
 *   - only what no row names is left to the datacenter's count;
 *   - what a rule of ours or the part's status already says is not said a
 *     second time in vCenter's words.
 */

const NOW: Date = new Date("2026-11-02T12:00:00.000Z");
const MINUTE: number = 60 * 1000;
const GIB: number = 1024 * 1024 * 1024;
const FRESH: Date = new Date(NOW.getTime() - 2 * MINUTE);
const STALE: Date = new Date(NOW.getTime() - 16 * MINUTE);

const { Critical, Warning } = ResourceAttentionSeverity;

type RowFields = Record<string, unknown>;

function row(fields: RowFields): VMwareResource {
  return Object.assign(new VMwareResource(), fields);
}

function datacenter(name: string, fields: RowFields = {}): VMwareResource {
  return row({
    kind: VMwareResourceKind.Datacenter,
    externalId: `datacenter/${name}`,
    name: name,
    datacenterName: name,
    metricsUpdatedAt: FRESH,
    hostCount: 80,
    poweredOnHostCount: 80,
    notRespondingHostCount: 0,
    standbyHostCount: 0,
    criticalHostCount: 0,
    warningHostCount: 0,
    criticalVmCount: 0,
    criticalClusterCount: 0,
    ...fields,
  });
}

function host(name: string, fields: RowFields = {}): VMwareResource {
  return row({
    kind: VMwareResourceKind.Host,
    externalId: `host/dc-east/${name}`,
    name: name,
    hostName: name,
    clusterName: "prod-cluster",
    datacenterName: "dc-east",
    metricsUpdatedAt: FRESH,
    latestCpuMhz: 20000,
    latestCpuPercent: 40,
    latestMemoryBytes: 200 * GIB,
    latestMemoryPercent: 50,
    maxMemoryBytes: 512 * GIB,
    ...fields,
  });
}

// A host vCenter reports no usage for: not connected, or not running.
const SILENT: RowFields = {
  latestCpuMhz: 0,
  latestCpuPercent: 0,
  latestMemoryBytes: 0,
  latestMemoryPercent: 0,
};

function vm(name: string, fields: RowFields = {}): VMwareResource {
  return row({
    kind: VMwareResourceKind.VirtualMachine,
    externalId: `vm/${name}-uuid`,
    name: name,
    vmInstanceUuid: `${name}-uuid`,
    hostName: "esx01",
    datacenterName: "dc-east",
    metricsUpdatedAt: FRESH,
    isPoweredOn: true,
    isTemplate: false,
    memorySwappedBytes: 0,
    memoryBalloonedBytes: 0,
    cpuReadinessPercent: 1,
    ...fields,
  });
}

function datastore(name: string, fields: RowFields = {}): VMwareResource {
  return row({
    kind: VMwareResourceKind.Datastore,
    externalId: `datastore/dc-east/${name}`,
    name: name,
    datacenterName: "dc-east",
    metricsUpdatedAt: FRESH,
    latestDiskPercent: 50,
    ...fields,
  });
}

function cluster(name: string, fields: RowFields = {}): VMwareResource {
  return row({
    kind: VMwareResourceKind.Cluster,
    externalId: `cluster/dc-east/${name}`,
    name: name,
    clusterName: name,
    datacenterName: "dc-east",
    metricsUpdatedAt: FRESH,
    hostCount: 2,
    effectiveHostCount: 2,
    ...fields,
  });
}

function problem(
  name: string,
  severity: "critical" | "warning",
  fields: RowFields = {},
): RowFields {
  return {
    type: "alarm",
    severity: severity,
    name: name,
    startedAt: "2026-11-02T09:15:00.000Z",
    isAcknowledged: false,
    systemName: null,
    ...fields,
  };
}

const POWER: RowFields = problem("Host hardware power status", "critical");
const SSH: RowFields = problem("SSH for the host has been enabled", "warning", {
  type: "configuration-issue",
});

// A row as a probe's report leaves it: every problem by name, and the counts.
function named(...problems: Array<RowFields>): RowFields {
  return {
    criticalProblemCount: problems.filter((entry: RowFields): boolean => {
      return entry["severity"] === "critical";
    }).length,
    warningProblemCount: problems.filter((entry: RowFields): boolean => {
      return entry["severity"] === "warning";
    }).length,
    problems: problems,
  };
}

// A row as the VMware agent's report leaves it: how many alarms, no names.
function counted(critical: number, warning: number): RowFields {
  return {
    criticalProblemCount: critical,
    warningProblemCount: warning,
    problems: null,
  };
}

// A reason as English says it.
function say(reason: ResourceAttentionText): string {
  const template: string =
    reason.plural && reason.plural.count === 1
      ? reason.plural.one
      : reason.text;
  return template.replace(
    /\{\{(\w+)\}\}/g,
    (_: string, key: string): string => {
      return reason.values?.[key] ?? "";
    },
  );
}

function sayAll(assessment: VMwareAssessment): Array<string> {
  return assessment.reasons.map(say);
}

const DC: VMwareResource = datacenter("dc-east");

function assessHost(
  fields: RowFields,
  dc: VMwareResource = DC,
): VMwareAssessment {
  return assessVMwareHost({
    host: host("esx01", fields),
    datacenter: dc,
    now: NOW,
  });
}

function items(rows: Array<VMwareResource>): Array<ResourceAttentionItem> {
  return getVMwareAttentionItems({
    rows: rows,
    now: NOW,
    routeFor: (kind: VMwareResourceKind, externalId: string): Route => {
      return new Route(`/part/${kind}/${externalId}`);
    },
    listRouteFor: (kind: VMwareResourceKind): Route => {
      return new Route(`/list/${kind}`);
    },
  });
}

// "critical esx01: Alarm: Host hardware power status"
function lines(rows: Array<VMwareResource>): Array<string> {
  return items(rows).map((item: ResourceAttentionItem): string => {
    return `${item.severity} ${item.name}: ${item.reasons.map(say).join(", ")}`;
  });
}

describe("a host, as far as its row says", () => {
  test("from a probe: its alarm by name, and a configuration issue never called one", () => {
    const assessment: VMwareAssessment = assessHost(named(SSH, POWER));
    expect(assessment.severity).toBe(Critical);
    expect(sayAll(assessment)).toEqual([
      "Alarm: Host hardware power status",
      "SSH for the host has been enabled",
    ]);
    // The name is a value, so it is drawn as vCenter wrote it in every language.
    expect(assessment.reasons[0]).toEqual({
      text: "Alarm: {{name}}",
      values: { name: "Host hardware power status" },
    });
    expect(assessment.reasons[1]).toEqual({
      text: "{{issue}}",
      values: { issue: "SSH for the host has been enabled" },
    });
  });

  test("a warning alone needs a look, and the pill turns amber", () => {
    expect(assessHost(named(SSH)).severity).toBe(Warning);
    const status: (fields: RowFields) => string = (
      fields: RowFields,
    ): string => {
      const drawn: ReturnType<typeof getVMwareHostStatus> = getVMwareHostStatus(
        { host: host("esx01", fields), datacenter: DC, now: NOW },
      );
      return `${drawn.label} ${drawn.tone}`;
    };
    expect(status(named(SSH))).toBe("Connected warning");
    expect(status(named(POWER))).toBe("Connected danger");
    expect(status(named())).toBe("Connected positive");
  });

  test("from the VMware agent: how many alarms, the critical ones first", () => {
    expect(sayAll(assessHost(counted(1, 3)))).toEqual(["1 critical alarm"]);
    expect(assessHost(counted(2, 0)).severity).toBe(Critical);
    expect(sayAll(assessHost(counted(2, 0)))).toEqual(["2 critical alarms"]);
    expect(assessHost(counted(0, 1)).severity).toBe(Warning);
    expect(sayAll(assessHost(counted(0, 1)))).toEqual(["1 warning alarm"]);
    expect(assessHost(counted(0, 0)).severity).toBeNull();
  });

  test("from an earlier agent or probe: nothing is guessed", () => {
    expect(assessHost({})).toEqual({
      severity: null,
      reasons: [],
      since: undefined,
    });
  });

  test("a report older than 15 minutes says nothing", () => {
    expect(
      assessHost({ ...named(POWER), metricsUpdatedAt: STALE }).severity,
    ).toBeNull();
  });
});

describe("nothing is told twice", () => {
  const cpuAlarm: RowFields = problem("Host CPU usage", "critical", {
    systemName: VMwareDefaultAlarm.HostCpuUsage,
  });
  const memoryAlarm: RowFields = problem("Host memory usage", "warning", {
    systemName: VMwareDefaultAlarm.HostMemoryUsage,
  });

  test("a busy host: our reading, not vCenter's alarm for the same", () => {
    expect(
      sayAll(
        assessHost({
          latestCpuPercent: 94,
          latestMemoryPercent: 93,
          ...named(cpuAlarm, memoryAlarm),
        }),
      ),
    ).toEqual(["CPU at 94%", "Memory at 93%"]);
  });

  test("an alarm no rule of ours says is said, whatever it is about", () => {
    // Below OneUptime's 90%, past vCenter's 75%.
    expect(
      sayAll(assessHost({ latestCpuPercent: 80, ...named(cpuAlarm) })),
    ).toEqual(["Alarm: Host CPU usage"]);
  });

  test("our reading is as urgent as vCenter's alarm for the same", () => {
    expect(
      assessHost({ latestCpuPercent: 94, ...named(cpuAlarm) }).severity,
    ).toBe(Critical);
    // vCenter's is a warning, and so is OneUptime's.
    expect(
      assessHost({ latestMemoryPercent: 93, ...named(memoryAlarm) }).severity,
    ).toBe(Warning);
    // No alarm of vCenter's: OneUptime's own word for a busy host.
    expect(assessHost({ latestCpuPercent: 94, ...named() }).severity).toBe(
      Warning,
    );
    // Something broken first, though both are critical.
    expect(
      sayAll(assessHost({ latestCpuPercent: 94, ...named(cpuAlarm, POWER) })),
    ).toEqual(["Alarm: Host hardware power status", "CPU at 94%"]);
  });

  test("where only a number is known, an alarm our reading explains is not a second reason", () => {
    const busy: VMwareAssessment = assessHost({
      latestCpuPercent: 94,
      ...counted(1, 0),
    });
    expect(sayAll(busy)).toEqual(["CPU at 94%"]);
    // vCenter has a critical alarm: whichever it is, the host is not less.
    expect(busy.severity).toBe(Critical);

    // 92% memory is a warning in vCenter: it explains no critical alarm.
    expect(
      sayAll(assessHost({ latestMemoryPercent: 92, ...counted(1, 1) })),
    ).toEqual(["1 critical alarm", "Memory at 92%"]);
  });

  test("a number is always vCenter's own, as the host's page says it", () => {
    expect(
      sayAll(assessHost({ latestCpuPercent: 94, ...counted(2, 0) })),
    ).toEqual(["2 critical alarms", "CPU at 94%"]);
    expect(
      sayAll(assessHost({ latestCpuPercent: 80, ...counted(0, 3) })),
    ).toEqual(["3 warning alarms"]);
  });

  describe("a host vCenter cannot reach", () => {
    const lost: VMwareResource = datacenter("dc-east", {
      poweredOnHostCount: 79,
      notRespondingHostCount: 1,
      criticalHostCount: 1,
    });
    const connection: Array<RowFields> = [
      problem("Host connection and power state", "critical", {
        systemName: VMwareDefaultAlarm.HostConnectionAndPowerState,
      }),
      problem("Host connection failure", "critical", {
        systemName: VMwareDefaultAlarm.HostConnectionFailure,
      }),
      problem("vSphere HA host status", "critical", {
        systemName: VMwareDefaultAlarm.VSphereHaHostStatus,
      }),
    ];

    test("its connection alarms say what its status says; another alarm is news", () => {
      expect(
        sayAll(assessHost({ ...SILENT, ...named(...connection) }, lost)),
      ).toEqual(["Not responding"]);
      expect(
        sayAll(assessHost({ ...SILENT, ...named(...connection, POWER) }, lost)),
      ).toEqual(["Not responding", "Alarm: Host hardware power status"]);
    });

    test("how many alarms it has says nothing: its connection alarms are among them", () => {
      expect(sayAll(assessHost({ ...SILENT, ...counted(2, 0) }, lost))).toEqual(
        ["Not responding"],
      );
    });

    test("in a list, under its status, only what the status does not say", () => {
      const context: VMwareListContext = {
        datacenters: [lost],
        hosts: [],
        now: NOW,
      };
      const drawn: InfrastructureResource = toVMwareListResource(
        host("esx03", { ...SILENT, ...named(...connection, POWER) }),
        context,
      );
      expect(drawn.status).toBe("Not responding");
      expect(drawn.statusReasons!.map(say)).toEqual([
        "Alarm: Host hardware power status",
      ]);
      expect(
        toVMwareListResource(
          host("esx03", { ...SILENT, ...named(...connection) }),
          context,
        ).statusReasons,
      ).toEqual([]);
    });
  });

  test("a full datastore: how full it is, not vCenter's alarm for the same", () => {
    const usage: RowFields = problem("Datastore usage on disk", "critical", {
      systemName: VMwareDefaultAlarm.DatastoreUsageOnDisk,
    });
    const other: RowFields = problem("Datastore is not accessible", "critical");
    const full: VMwareResource = datastore("ds", {
      latestDiskPercent: 95,
      ...named(usage),
    });
    expect(
      sayAll(assessVMwareDatastore({ datastore: full, now: NOW })),
    ).toEqual(["95% full"]);
    // Its page draws the bar, so beside it is only what else there is.
    expect(
      assessVMwareDatastoreProblems({ datastore: full, now: NOW }).severity,
    ).toBeNull();

    // vCenter's yellow at 75% is not one: OneUptime's line is the project's.
    expect(
      assessVMwareDatastore({
        datastore: datastore("ds", {
          latestDiskPercent: 78,
          ...named({ ...usage, severity: "warning" }),
        }),
        now: NOW,
      }).severity,
    ).toBeNull();
    expect(
      assessVMwareDatastore({
        datastore: datastore("ds", { latestDiskPercent: 78, ...counted(0, 1) }),
        now: NOW,
      }).severity,
    ).toBeNull();

    const both: VMwareAssessment = assessVMwareDatastore({
      datastore: datastore("ds", {
        latestDiskPercent: 95,
        ...named(usage, other),
      }),
      now: NOW,
    });
    expect(sayAll(both)).toEqual([
      "95% full",
      "Alarm: Datastore is not accessible",
    ]);
  });
});

describe("a host whose state vCenter's counts cannot tell", () => {
  // Off or not responding: the datacenter has one of each.
  const unsure: VMwareResource = datacenter("dc-east", {
    poweredOnHostCount: 78,
    notRespondingHostCount: 1,
    standbyHostCount: 0,
    criticalHostCount: 1,
  });

  function stateOf(fields: RowFields): VMwareHostState {
    return getVMwareHostState({
      host: host("esx03", { ...SILENT, ...fields }),
      datacenter: unsure,
      now: NOW,
    });
  }

  test("vCenter's own alarm for a lost host says it is one", () => {
    expect(stateOf({})).toBe(VMwareHostState.NoUsage);
    expect(stateOf(named(POWER))).toBe(VMwareHostState.NoUsage);
    expect(
      stateOf(
        named(
          problem("Host connection and power state", "critical", {
            systemName: VMwareDefaultAlarm.HostConnectionAndPowerState,
          }),
        ),
      ),
    ).toBe(VMwareHostState.NotResponding);
  });
});

describe("a host that is off, or in standby", () => {
  const off: VMwareResource = datacenter("dc-east", { poweredOnHostCount: 79 });

  test("stays gray, unless vCenter reports a problem on it", () => {
    const drawn: (fields: RowFields) => string = (
      fields: RowFields,
    ): string => {
      const status: ReturnType<typeof getVMwareHostStatus> =
        getVMwareHostStatus({
          host: host("esx03", { ...SILENT, ...fields }),
          datacenter: off,
          now: NOW,
        });
      return `${status.label} ${status.tone}`;
    };
    expect(drawn({})).toBe("Powered off neutral");
    expect(drawn(named(POWER))).toBe("Powered off danger");
    expect(
      sayAll(
        assessVMwareHostProblems({
          host: host("esx03", { ...SILENT, ...named(POWER) }),
          datacenter: off,
          now: NOW,
        }),
      ),
    ).toEqual(["Alarm: Host hardware power status"]);
  });
});

describe("a virtual machine", () => {
  const failover: RowFields = problem(
    "vSphere HA virtual machine failover failed",
    "critical",
  );

  function assess(fields: RowFields): VMwareAssessment {
    return assessVMwareVirtualMachine({ vm: vm("web-01", fields), now: NOW });
  }

  test("a critical problem on one VM needs a look; its warnings are left to its page", () => {
    const assessment: VMwareAssessment = assess(named(failover, SSH));
    expect(assessment.severity).toBe(Warning);
    expect(sayAll(assessment)).toEqual([
      "Alarm: vSphere HA virtual machine failover failed",
    ]);
    expect(assess(named(SSH)).severity).toBeNull();
  });

  test("said of a VM that is off too: that may be why it is", () => {
    expect(sayAll(assess({ isPoweredOn: false, ...named(failover) }))).toEqual([
      "Alarm: vSphere HA virtual machine failover failed",
    ]);
    const status: ReturnType<typeof getVMwareVirtualMachineStatus> =
      getVMwareVirtualMachineStatus({
        vm: vm("web-01", { isPoweredOn: false, ...named(failover) }),
        now: NOW,
      });
    expect([status.label, status.tone]).toEqual(["Powered off", "warning"]);
  });

  test("a VM the host swaps out now still comes first", () => {
    const assessment: VMwareAssessment = assess({
      memorySwappedBytes: GIB,
      memorySwapOutBytesPerSecond: 2 * 1024 * 1024,
      ...named(failover),
    });
    expect(assessment.severity).toBe(Critical);
    expect(sayAll(assessment)).toEqual([
      "Host swapping memory out at 2.0\u00A0MiB/s",
      "Alarm: vSphere HA virtual machine failover failed",
    ]);
  });
});

describe("a cluster", () => {
  const failover: RowFields = problem(
    "vSphere HA failover in progress",
    "warning",
  );

  test("its own problems are its findings, and its status", () => {
    const row_: VMwareResource = cluster(
      "prod-cluster",
      named(
        problem("Insufficient vSphere HA failover resources", "critical", {
          type: "configuration-issue",
        }),
        failover,
      ),
    );
    const data: Parameters<typeof assessVMwareClusterWithHosts>[0] = {
      cluster: row_,
      hosts: [],
      datacenters: [DC],
      now: NOW,
    };
    expect(sayAll(assessVMwareCluster(data))).toEqual([
      "Insufficient vSphere HA failover resources",
      "Alarm: vSphere HA failover in progress",
    ]);
    expect(assessVMwareClusterWithHosts(data).severity).toBe(Critical);
    expect(getVMwareClusterStatus(data).label).toBe("Unhealthy");
    expect(
      getVMwareClusterStatus({
        ...data,
        cluster: cluster("prod-cluster", named(failover)),
      }).label,
    ).toBe("Degraded");
  });
});

describe("a long name", () => {
  function reasonFor(name: string): string {
    return assessHost(named(problem(name, "critical"))).reasons[0]!.values![
      "name"
    ]!;
  }

  test("is cut at the end of a word, and ends with …", () => {
    const name: string =
      "ACME-PROD-EU-WEST-1 | Storage path redundancy to LUN naa.600508b1001c lost or degraded on one of the two fabrics";
    const shown: string = reasonFor(name);
    expect(Array.from(shown).length).toBeLessThanOrEqual(81);
    expect(shown.endsWith("…")).toBe(true);
    expect(name.startsWith(shown.slice(0, -1))).toBe(true);
    expect(name[shown.length - 1]).toBe(" ");
  });

  test("60 characters are shown whole", () => {
    const name: string = "a".repeat(60);
    expect(reasonFor(name)).toBe(name);
  });

  test("a language without spaces, and characters of two units, are cut between characters", () => {
    expect(reasonFor("ホ".repeat(90))).toBe(`${"ホ".repeat(60)}…`);
    expect(reasonFor("🔥".repeat(90))).toBe(`${"🔥".repeat(60)}…`);
  });
});

describe("Needs attention", () => {
  test("a probe's vCenter: each part by name, and no anonymous count", () => {
    const rows: Array<VMwareResource> = [
      datacenter("dc-east", {
        criticalHostCount: 1,
        warningHostCount: 1,
        criticalVmCount: 1,
        criticalClusterCount: 1,
      }),
      host("esx01", named(POWER)),
      host("esx02", named(SSH)),
      host("esx03", named()),
      vm("web-01", named(problem("VM fault tolerance", "critical"))),
      cluster("prod-cluster", named(problem("vSphere HA failed", "critical"))),
      datastore(
        "ds-01",
        named(problem("Datastore not accessible", "critical")),
      ),
    ];
    expect(lines(rows)).toEqual([
      "critical prod-cluster: Alarm: vSphere HA failed",
      "critical esx01: Alarm: Host hardware power status",
      "critical ds-01: Alarm: Datastore not accessible",
      "warning esx02: SSH for the host has been enabled",
      "warning web-01: Alarm: VM fault tolerance",
    ]);
    expect(
      items(rows)
        .find((item: ResourceAttentionItem): boolean => {
          return item.name === "esx01";
        })!
        .route!.toString(),
    ).toBe("/part/Host/host/dc-east/esx01");
    expect(getVMwareHealth(items(rows))).toBe("Unhealthy");
  });

  test("an earlier agent's or probe's: how many, in words that hold for an alarm and an issue", () => {
    const rows: Array<VMwareResource> = [
      datacenter("dc-east", {
        criticalHostCount: 4,
        warningHostCount: 1,
        criticalVmCount: 2,
        criticalClusterCount: 1,
      }),
      host("esx01"),
      host("esx02"),
      vm("web-01"),
      cluster("prod-cluster"),
    ];
    expect(lines(rows).sort()).toEqual([
      "critical dc-east: 1 cluster with a critical problem",
      "critical dc-east: 4 hosts with a critical problem, 1 host with a warning",
      "warning dc-east: 2 VMs with a critical problem",
    ]);
    expect(lines(rows).join(" ")).not.toMatch(/alarm/i);
  });

  test("the VMware agent's: the hosts with alarms by name, and only the rest counted", () => {
    expect(
      lines([
        datacenter("dc-east", {
          // esx01's alarms; a configuration issue on a host the agent does not name.
          criticalHostCount: 1,
          warningHostCount: 3,
          criticalVmCount: 1,
        }),
        host("esx01", counted(2, 1)),
        host("esx02", counted(0, 1)),
        host("esx03", counted(0, 0)),
        host("esx04", counted(0, 0)),
        vm("web-01"),
      ]),
    ).toEqual([
      "critical esx01: 2 critical alarms",
      "warning dc-east: 1 VM with a critical problem",
      "warning esx02: 1 warning alarm",
      "warning dc-east: 2 more hosts with a warning",
    ]);
  });

  test("one row says the worst of what vCenter reports, and how many more", () => {
    expect(
      lines([
        DC,
        host("esx01", {
          latestCpuPercent: 94,
          ...named(POWER, problem("Host storage status", "critical"), SSH),
        }),
      ]),
    ).toEqual([
      "critical esx01: Alarm: Host hardware power status, CPU at 94%, +2 more",
    ]);
  });

  test("many alike: three are named, and the datacenter's row counts the rest right after them", () => {
    const rows: Array<VMwareResource> = [
      datacenter("dc-east", { warningHostCount: 12 }),
      ...Array.from({ length: 12 }, (_: unknown, index: number) => {
        return host(`esx${String(index + 1).padStart(2, "0")}`, named(SSH));
      }),
      datastore("ds-prod", { latestDiskPercent: 85 }),
    ];
    expect(VMWARE_PROBLEM_PARTS_NAMED).toBe(3);
    expect(lines(rows)).toEqual([
      "warning esx01: SSH for the host has been enabled",
      "warning esx02: SSH for the host has been enabled",
      "warning esx03: SSH for the host has been enabled",
      "warning dc-east: 9 more hosts with a warning",
      "warning ds-prod: 85% full",
    ]);
    // The count opens the list where those hosts come first.
    expect(
      items(rows)
        .find((item: ResourceAttentionItem): boolean => {
          return item.name === "dc-east";
        })!
        .route!.toString(),
    ).toBe("/list/Host");
  });

  test("never one alone: it takes no more room named", () => {
    const rows: Array<VMwareResource> = [
      datacenter("dc-east", { warningHostCount: 4 }),
      ...["esx01", "esx02", "esx03", "esx04"].map((name: string) => {
        return host(name, named(SSH));
      }),
    ];
    expect(lines(rows)).toHaveLength(4);
    expect(lines(rows).join()).not.toContain("more");
  });

  test("a host that is busy besides is always named", () => {
    const rows: Array<VMwareResource> = [
      datacenter("dc-east", { warningHostCount: 7 }),
      ...["esx01", "esx02", "esx03", "esx04", "esx05", "esx06"].map(
        (name: string) => {
          return host(name, named(SSH));
        },
      ),
      host("esx99", { latestCpuPercent: 97, ...named(SSH) }),
    ];
    expect(lines(rows)).toContain(
      "warning esx99: CPU at 97%, SSH for the host has been enabled",
    );
    expect(lines(rows)).toContain(
      "warning dc-east: 3 more hosts with a warning",
    );
  });

  test("a page without the lists names them all: there is nothing to open for a count", () => {
    const rows: Array<VMwareResource> = Array.from(
      { length: 6 },
      (_: unknown, index: number) => {
        return host(`esx0${index + 1}`, named(SSH));
      },
    );
    expect(
      getVMwareAttentionItems({
        rows: rows,
        contextRows: [datacenter("dc-east", { warningHostCount: 6 })],
        now: NOW,
        routeFor: (): Route => {
          return new Route("/part");
        },
      }),
    ).toHaveLength(6);
  });
});

describe("how many of a list's parts no row names", () => {
  const dc: VMwareResource = datacenter("dc-east", {
    criticalHostCount: 2,
    warningHostCount: 1,
    criticalVmCount: 3,
    criticalClusterCount: 1,
  });

  test("all of them, from an earlier agent or probe", () => {
    const rows: Array<VMwareResource> = [host("esx01"), host("esx02")];
    const count: (
      kind: Parameters<typeof countVMwareMarkedParts>[0]["kind"],
    ) => { unnamed: number; named: number } = (
      kind: Parameters<typeof countVMwareMarkedParts>[0]["kind"],
    ): { unnamed: number; named: number } => {
      return countVMwareMarkedParts({
        kind: kind,
        rows: rows,
        datacenters: [dc],
        now: NOW,
      });
    };
    expect(count(VMwareResourceKind.Host)).toEqual({ unnamed: 3, named: 0 });
    expect(count(VMwareResourceKind.VirtualMachine)).toEqual({
      unnamed: 3,
      named: 0,
    });
    expect(count(VMwareResourceKind.Cluster)).toEqual({ unnamed: 1, named: 0 });
  });

  test("none, from a probe; the ones without an alarm, from the agent", () => {
    expect(
      countVMwareMarkedParts({
        kind: VMwareResourceKind.Host,
        rows: [
          host("esx01", named(POWER)),
          host("esx02", named(POWER, SSH)),
          host("esx03", named(SSH)),
          host("esx04", named()),
        ],
        datacenters: [dc],
        now: NOW,
      }),
    ).toEqual({ unnamed: 0, named: 3 });
    expect(
      countVMwareMarkedParts({
        kind: VMwareResourceKind.Host,
        rows: [
          host("esx01", counted(1, 0)),
          host("esx02", counted(3, 1)),
          host("esx03", counted(0, 0)),
        ],
        datacenters: [dc],
        now: NOW,
      }),
    ).toEqual({ unnamed: 1, named: 2 });
  });

  test("a host vCenter cannot reach is named by its status", () => {
    expect(
      countVMwareMarkedParts({
        kind: VMwareResourceKind.Host,
        rows: [host("esx03", SILENT)],
        datacenters: [
          datacenter("dc-east", {
            poweredOnHostCount: 79,
            notRespondingHostCount: 1,
            criticalHostCount: 1,
          }),
        ],
        now: NOW,
      }).unnamed,
    ).toBe(0);
  });

  test("each datacenter's on its own, and none from an old report", () => {
    expect(
      countVMwareMarkedParts({
        kind: VMwareResourceKind.Host,
        rows: [host("esx01", counted(1, 0))],
        datacenters: [
          datacenter("dc-east", { criticalHostCount: 1 }),
          datacenter("dc-west", { criticalHostCount: 2 }),
          datacenter("dc-old", {
            criticalHostCount: 5,
            metricsUpdatedAt: STALE,
          }),
        ],
        now: NOW,
      }).unnamed,
    ).toBe(2);
  });
});

describe("a list opened from Needs attention", () => {
  const context: VMwareListContext = {
    datacenters: [datacenter("dc-east", { criticalHostCount: 1 })],
    hosts: [],
    now: NOW,
  };

  test("the affected hosts come first, the worst of them at the top, the rest as they were read", () => {
    const rows: Array<VMwareResource> = [
      host("esx01"),
      host("esx02", { latestCpuPercent: 95 }),
      host("esx03"),
      host("esx79", named(SSH)),
      host("esx80", named(POWER)),
    ];
    expect(
      toVMwareListResources(rows, context).map(
        (resource: InfrastructureResource): string => {
          return resource.name;
        },
      ),
    ).toEqual(["esx80", "esx02", "esx79", "esx01", "esx03"]);
  });

  test("a datastore's list says what else vCenter reports beside how full it is", () => {
    const drawn: InfrastructureResource = toVMwareListResource(
      datastore("ds-01", {
        latestDiskPercent: 40,
        ...named(problem("Datastore not accessible", "critical")),
      }),
      context,
    );
    expect(drawn.status).toBe("Unhealthy");
    expect(drawn.statusReasons!.map(say)).toEqual([
      "Alarm: Datastore not accessible",
    ]);
    const full: InfrastructureResource = toVMwareListResource(
      datastore("ds-02", { latestDiskPercent: 95 }),
      context,
    );
    expect(full.status).toBe("Unhealthy");
    expect(full.statusReasons).toEqual([]);
    const status: ReturnType<typeof getVMwareDatastoreStatus> =
      getVMwareDatastoreStatus({
        datastore: datastore("ds-01", {
          latestDiskPercent: 40,
          ...named(problem("Datastore not accessible", "critical")),
        }),
        now: NOW,
      });
    expect([status.values, status.tone]).toEqual([
      { percent: "40%" },
      "danger",
    ]);
  });
});
