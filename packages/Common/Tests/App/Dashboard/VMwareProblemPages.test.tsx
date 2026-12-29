/**
 * @timezone UTC
 */
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import * as React from "react";
import { serveCoverageFrom } from "./MonitorCoverageServer";

/*
 * What vCenter itself reports as wrong, where Needs attention leads: the
 * lists of a vCenter's ESXi hosts, VMs, clusters and datastores, and the
 * page of each, rendered for real against a stubbed data layer (#21623).
 * One vCenter in each of the ways it can be known:
 *
 *   - a probe names each problem on its part's row;
 *   - the VMware agent counts a host's and a datastore's alarms, and says
 *     nothing about a VM or a cluster;
 *   - an agent or a probe of an earlier version only counts the hosts, VMs
 *     and clusters of a datacenter: the lists say so, and how to find out
 *     which.
 */

const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const VCENTER_ID: string = "31000000-0000-4000-8000-000000000001";
const BASE: string = `/dashboard/${PROJECT_ID}/vmware/${VCENTER_ID}`;
const GIB: number = 1024 * 1024 * 1024;

type RowFields = Record<string, unknown>;

let mockRowsByKind: Record<string, Array<RowFields>> = {};
let mockCollectionMethod: string = "Agent";

function minutesAgo(minutes: number): Date {
  return new Date(Date.now() - minutes * 60 * 1000);
}

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (request: {
        modelType: new () => { tableName?: string };
      }): Promise<unknown> => {
        return Promise.resolve(
          Object.assign(new request.modelType(), {
            _id: VCENTER_ID,
            name: "vcenter-prod",
            collectionMethod: mockCollectionMethod,
          }),
        );
      },
      getList: (request: {
        modelType: new () => { tableName?: string };
        query: Record<string, unknown>;
      }): Promise<unknown> => {
        const Model: new () => { tableName?: string } = request.modelType;
        let records: Array<RowFields> = [];
        if (new Model().tableName === "VMwareResource") {
          // The rows of the kind asked for, narrowed as the read narrows them.
          records = (
            mockRowsByKind[String(request.query["kind"])] || []
          ).filter((row: RowFields): boolean => {
            for (const key of [
              "externalId",
              "hostName",
              "clusterName",
              "datacenterName",
            ]) {
              const wanted: unknown = request.query[key];
              if (typeof wanted === "string" && row[key] !== wanted) {
                return false;
              }
            }
            return true;
          });
        }
        const data: Array<{ tableName?: string }> = records.map(
          (record: RowFields): { tableName?: string } => {
            return Object.assign(new Model(), {
              vmwareVCenter: { collectionMethod: mockCollectionMethod },
              ...record,
            });
          },
        );
        return Promise.resolve({ data, count: data.length });
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      aggregate: (): Promise<unknown> => {
        return Promise.resolve({ data: [] });
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/IncidentState",
  () => {
    return {
      __esModule: true,
      default: {
        getUnresolvedIncidentStates: (): Promise<Array<unknown>> => {
          return Promise.resolve([]);
        },
      },
    };
  },
);

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/AlertState", () => {
  return {
    __esModule: true,
    default: {
      getUnresolvedAlertStates: (): Promise<Array<unknown>> => {
        return Promise.resolve([]);
      },
    },
  };
});

// The Metrics tab is not the subject here, and it is not the open tab.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Infrastructure/ResourceMetricsTab",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="metrics-tab" />;
      },
    };
  },
);

// Nor is whether an AI agent may work on the host, which a card asks for.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ResourceAiAgent/ResourceAiAgentStatusSummaryCard",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <></>;
      },
    };
  },
);

import HostsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/View/Hosts";
import VirtualMachinesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/View/VirtualMachines";
import ClustersPage from "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/View/Clusters";
import DatastoresPage from "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/View/Datastores";
import HostDetail from "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/View/HostDetail";
import VirtualMachineDetail from "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/View/VirtualMachineDetail";
import ClusterDetail from "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/View/ClusterDetail";
import DatastoreDetail from "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/View/DatastoreDetail";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import ProjectUtil from "../../../UI/Utils/Project";

const PAGE_PROPS: PageComponentProps = {
  pageRoute: new Route(BASE),
  currentProject: null,
  hasPaymentMethod: false,
};

const NOTE: string = "vmware-unnamed-parts-note";
const CARD: string = "vmware-problems";

// How the ways to find out read, after the count.
const VSPHERE_CLIENT: string =
  "look under Monitor > Issues and Alarms in the vSphere Client.";

let rowNumber: number = 0;

function inventoryRow(fields: RowFields): RowFields {
  rowNumber++;
  return {
    _id: `44000000-0000-4000-8000-${String(rowNumber).padStart(12, "0")}`,
    datacenterName: "dc-east",
    metricsUpdatedAt: minutesAgo(2),
    ...fields,
  };
}

// vCenter's own counts for a datacenter: what every collector reports.
function datacenter(fields: RowFields = {}): RowFields {
  return inventoryRow({
    kind: "Datacenter",
    externalId: "datacenter/dc-east",
    name: "dc-east",
    hostCount: 4,
    poweredOnHostCount: 4,
    notRespondingHostCount: 0,
    standbyHostCount: 0,
    criticalHostCount: 0,
    warningHostCount: 0,
    criticalVmCount: 0,
    criticalClusterCount: 0,
    ...fields,
  });
}

function host(name: string, fields: RowFields = {}): RowFields {
  return inventoryRow({
    kind: "Host",
    externalId: `host/dc-east/${name}`,
    name: name,
    hostName: name,
    clusterName: "prod-cluster",
    cpuCapacityMhz: 76800,
    maxMemoryBytes: 512 * GIB,
    latestCpuMhz: 30000,
    latestCpuPercent: 40,
    latestMemoryBytes: 256 * GIB,
    latestMemoryPercent: 50,
    ...fields,
  });
}

function vm(name: string, fields: RowFields = {}): RowFields {
  return inventoryRow({
    kind: "VirtualMachine",
    externalId: `vm/${name}-uuid`,
    vmInstanceUuid: `${name}-uuid`,
    name: name,
    hostName: "esx01",
    clusterName: "prod-cluster",
    isTemplate: false,
    isPoweredOn: true,
    latestCpuMhz: 1200,
    latestCpuPercent: 20,
    cpuReadinessPercent: 1,
    latestMemoryBytes: 8 * GIB,
    latestMemoryPercent: 25,
    maxMemoryBytes: 32 * GIB,
    ...fields,
  });
}

function cluster(fields: RowFields = {}): RowFields {
  return inventoryRow({
    kind: "Cluster",
    externalId: "cluster/dc-east/prod-cluster",
    name: "prod-cluster",
    clusterName: "prod-cluster",
    hostCount: 2,
    effectiveHostCount: 2,
    vmCount: 10,
    poweredOnVmCount: 9,
    vmTemplateCount: 1,
    cpuCapacityMhz: 153600,
    cpuEffectiveMhz: 150000,
    maxMemoryBytes: 1024 * GIB,
    memoryEffectiveBytes: 1000 * GIB,
    ...fields,
  });
}

function datastore(name: string, fields: RowFields = {}): RowFields {
  return inventoryRow({
    kind: "Datastore",
    externalId: `datastore/dc-east/${name}`,
    name: name,
    latestDiskBytes: 400 * GIB,
    maxDiskBytes: 1000 * GIB,
    latestDiskPercent: 40,
    ...fields,
  });
}

interface Problem {
  name: string;
  type?: string;
  severity?: string;
  startedAt?: string | null;
  isAcknowledged?: boolean;
}

// The columns of a row a probe names problems on; none is told as none.
function named(problems: Array<Problem>, counts: RowFields = {}): RowFields {
  const list: Array<RowFields> = problems.map((problem: Problem): RowFields => {
    return {
      type: "alarm",
      severity: "critical",
      startedAt: minutesAgo(125).toISOString(),
      isAcknowledged: false,
      systemName: null,
      ...problem,
    };
  });
  const countOf: (severity: string) => number = (severity: string): number => {
    return list.filter((problem: RowFields): boolean => {
      return problem["severity"] === severity;
    }).length;
  };
  return {
    criticalProblemCount: countOf("critical"),
    warningProblemCount: countOf("warning"),
    problems: list,
    ...counts,
  };
}

// The columns of a host or a datastore the VMware agent counts alarms on.
function counted(critical: number, warning: number): RowFields {
  return { criticalProblemCount: critical, warningProblemCount: warning };
}

const HARDWARE: Problem = { name: "Host hardware sensor state" };
const NO_REDUNDANCY: Problem = {
  type: "configuration-issue",
  severity: "warning",
  name: "Host esx02 currently has no management network redundancy.",
};

async function settle(): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });
}

async function openList(
  Page: React.FunctionComponent<PageComponentProps>,
  segment: string,
): Promise<void> {
  window.history.pushState({}, "", `${BASE}/${segment}`);
  render(<Page {...PAGE_PROPS} />);
  await screen.findByRole("table");
  await settle();
}

async function openPart(
  Page: React.FunctionComponent<PageComponentProps>,
  segment: string,
  externalId: string,
  overviewTestId: string,
): Promise<void> {
  window.history.pushState(
    {},
    "",
    `${BASE}/${segment}/${encodeURIComponent(externalId)}`,
  );
  render(<Page {...PAGE_PROPS} />);
  await screen.findByTestId(overviewTestId);
  await settle();
}

// The list's rows, top to bottom: each one's name, and why it needs a look.
function rowsOfList(): Array<[string, string]> {
  // Past the row of headers.
  return screen
    .getAllByRole("row")
    .slice(1)
    .map((row: HTMLElement): [string, string] => {
      return [
        within(row).getAllByRole("link")[0]?.textContent || "",
        within(row).queryByTestId("resource-status-reason")?.textContent || "",
      ];
    });
}

function linksOf(element: HTMLElement): Array<[string, string]> {
  return within(element)
    .queryAllByRole("link")
    .map((link: HTMLElement): [string, string] => {
      return [link.textContent || "", link.getAttribute("href") || ""];
    });
}

// What an element says, its held spaces ("2 hours") as plain ones.
function textOf(element: HTMLElement | null | undefined): string {
  return (element?.textContent || "").replace(/\u00A0/g, " ");
}

// The card's rows: what each says is wrong, and the facts under it.
function problemsOfCard(): Array<{
  severity: string | null;
  name: string;
  facts: string;
}> {
  return within(screen.getByTestId(CARD))
    .getAllByTestId("vmware-problem")
    .map((item: HTMLElement) => {
      return {
        severity: item.getAttribute("data-severity"),
        name: textOf(within(item).getByTestId("vmware-problem-name")),
        facts: textOf(within(item).queryByTestId("vmware-problem-facts")),
      };
    });
}

beforeEach(() => {
  mockCollectionMethod = "Agent";
  mockRowsByKind = {
    Datacenter: [datacenter()],
    Host: [],
    Cluster: [],
    VirtualMachine: [],
    Datastore: [],
  };
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  serveCoverageFrom(() => {
    return [];
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.history.pushState({}, "", "/");
});

describe("the list of ESXi hosts", () => {
  test("a probe's: the affected hosts first, each with its alarm by name, and nothing left to say above them", async () => {
    mockCollectionMethod = "Probe";
    mockRowsByKind["Datacenter"] = [
      datacenter({ criticalHostCount: 1, warningHostCount: 1 }),
    ];
    mockRowsByKind["Host"] = [
      host("esx01", named([])),
      host("esx02", named([NO_REDUNDANCY])),
      host("esx03", named([])),
      host(
        "esx04",
        named([
          HARDWARE,
          { name: "Host storage status", severity: "warning" },
          NO_REDUNDANCY,
        ]),
      ),
    ];
    await openList(HostsPage, "hosts");

    expect(rowsOfList()).toEqual([
      // The worst first, and how many more there are.
      ["esx04", "Alarm: Host hardware sensor state +2 more"],
      // A configuration issue, which is never called an alarm.
      [
        "esx02",
        "Host esx02 currently has no management network redundancy.",
      ],
      ["esx01", ""],
      ["esx03", ""],
    ]);
    expect(screen.queryByTestId(NOTE)).toBeNull();
  });

  test("the VMware agent's: how many alarms each has, and that vCenter reports something on one more", async () => {
    mockRowsByKind["Datacenter"] = [
      datacenter({ criticalHostCount: 1, warningHostCount: 2 }),
    ];
    mockRowsByKind["Host"] = [
      host("esx01", counted(0, 0)),
      host("esx02", counted(0, 1)),
      host("esx03", counted(2, 1)),
      host("esx04", counted(0, 0)),
    ];
    await openList(HostsPage, "hosts");

    expect(rowsOfList()).toEqual([
      // The worst of them; its page has the warning too.
      ["esx03", "2 critical alarms"],
      ["esx02", "1 warning alarm"],
      ["esx01", ""],
      ["esx04", ""],
    ]);
    // A configuration issue, which the agent is not told of.
    const note: HTMLElement = screen.getByTestId(NOTE);
    expect(note).toHaveTextContent(
      `vCenter reports a problem on 1 more host. To see which, collect this vCenter with a probe, or ${VSPHERE_CLIENT}`,
    );
    expect(linksOf(note)).toEqual([
      ["collect this vCenter with a probe", `${BASE}/settings`],
    ]);
  });

  test("the VMware agent's with every host named: no word above the rows", async () => {
    mockRowsByKind["Datacenter"] = [datacenter({ criticalHostCount: 1 })];
    mockRowsByKind["Host"] = [
      host("esx01", counted(1, 0)),
      host("esx02", counted(0, 0)),
    ];
    await openList(HostsPage, "hosts");

    expect(rowsOfList()[0]).toEqual(["esx01", "1 critical alarm"]);
    expect(screen.queryByTestId(NOTE)).toBeNull();
  });

  test("an earlier VMware agent's: how many hosts, and the three ways to see which", async () => {
    mockRowsByKind["Datacenter"] = [
      datacenter({ criticalHostCount: 1, warningHostCount: 3 }),
    ];
    mockRowsByKind["Host"] = [host("esx01"), host("esx02")];
    await openList(HostsPage, "hosts");

    // No host is singled out: nobody knows which it is.
    expect(rowsOfList()).toEqual([
      ["esx01", ""],
      ["esx02", ""],
    ]);
    const note: HTMLElement = screen.getByTestId(NOTE);
    expect(note).toHaveTextContent(
      `vCenter reports a problem on 4 hosts. To see which, upgrade the VMware agent, collect this vCenter with a probe, or ${VSPHERE_CLIENT}`,
    );
    expect(linksOf(note)).toEqual([
      ["upgrade the VMware agent", `${BASE}/documentation`],
      ["collect this vCenter with a probe", `${BASE}/settings`],
    ]);
  });

  test("an earlier probe's: how many hosts, and that a newer probe tells which", async () => {
    mockCollectionMethod = "Probe";
    mockRowsByKind["Datacenter"] = [datacenter({ criticalHostCount: 1 })];
    mockRowsByKind["Host"] = [host("esx01"), host("esx02")];
    await openList(HostsPage, "hosts");

    const note: HTMLElement = screen.getByTestId(NOTE);
    expect(note).toHaveTextContent(
      `vCenter reports a problem on 1 host. To see which, upgrade the probe that collects this vCenter, or ${VSPHERE_CLIENT}`,
    );
    expect(linksOf(note)).toEqual([]);
  });

  test("where vCenter reports nothing, or the lost host its status names, the list says nothing more", async () => {
    mockRowsByKind["Datacenter"] = [
      datacenter({
        poweredOnHostCount: 1,
        hostCount: 2,
        notRespondingHostCount: 1,
        // vCenter marks a host it cannot reach red.
        criticalHostCount: 1,
      }),
    ];
    mockRowsByKind["Host"] = [
      host("esx01"),
      host("esx02", {
        latestCpuMhz: 0,
        latestCpuPercent: 0,
        latestMemoryBytes: 0,
        latestMemoryPercent: 0,
      }),
    ];
    await openList(HostsPage, "hosts");

    expect(screen.getByText("Not responding")).toBeInTheDocument();
    expect(screen.queryByTestId(NOTE)).toBeNull();
  });
});

describe("the lists of VMs, clusters and datastores", () => {
  test("a probe's: a VM's critical problem by name; its warnings are left to its page", async () => {
    mockCollectionMethod = "Probe";
    mockRowsByKind["Datacenter"] = [datacenter({ criticalVmCount: 1 })];
    mockRowsByKind["Host"] = [host("esx01", named([]))];
    mockRowsByKind["VirtualMachine"] = [
      vm("app-01", named([])),
      vm(
        "app-02",
        named([{ name: "VMware Tools is not running", severity: "warning" }]),
      ),
      vm(
        "app-03",
        named([{ name: "vSphere HA virtual machine failover failed" }]),
      ),
    ];
    await openList(VirtualMachinesPage, "virtual-machines");

    expect(rowsOfList()).toEqual([
      ["app-03", "Alarm: vSphere HA virtual machine failover failed"],
      ["app-01", ""],
      ["app-02", ""],
    ]);
    expect(screen.queryByTestId(NOTE)).toBeNull();
  });

  test("the VMware agent is told of no VM's alarms, whatever its version: no upgrade is suggested", async () => {
    mockRowsByKind["Datacenter"] = [datacenter({ criticalVmCount: 2 })];
    mockRowsByKind["Host"] = [host("esx01")];
    mockRowsByKind["VirtualMachine"] = [vm("app-01"), vm("app-02")];
    await openList(VirtualMachinesPage, "virtual-machines");

    const note: HTMLElement = screen.getByTestId(NOTE);
    expect(note).toHaveTextContent(
      `vCenter reports a critical problem on 2 VMs. To see which, collect this vCenter with a probe, or ${VSPHERE_CLIENT}`,
    );
    expect(linksOf(note)).toEqual([
      ["collect this vCenter with a probe", `${BASE}/settings`],
    ]);
  });

  test("a cluster: by name from a probe, counted above the rows from the agent", async () => {
    mockCollectionMethod = "Probe";
    mockRowsByKind["Datacenter"] = [datacenter({ criticalClusterCount: 1 })];
    mockRowsByKind["Host"] = [host("esx01", named([]))];
    mockRowsByKind["Cluster"] = [
      cluster(
        named([
          {
            type: "configuration-issue",
            name: "Insufficient resources to satisfy vSphere HA failover level on cluster prod-cluster",
          },
        ]),
      ),
    ];
    await openList(ClustersPage, "clusters");
    expect(rowsOfList()).toEqual([
      [
        "prod-cluster",
        "Insufficient resources to satisfy vSphere HA failover level…",
      ],
    ]);
    expect(screen.queryByTestId(NOTE)).toBeNull();
    cleanup();

    mockCollectionMethod = "Agent";
    mockRowsByKind["Host"] = [host("esx01", counted(0, 0))];
    mockRowsByKind["Cluster"] = [cluster()];
    await openList(ClustersPage, "clusters");
    expect(rowsOfList()).toEqual([["prod-cluster", ""]]);
    expect(screen.getByTestId(NOTE)).toHaveTextContent(
      `vCenter reports a critical problem on 1 cluster. To see which, collect this vCenter with a probe, or ${VSPHERE_CLIENT}`,
    );
  });

  test("a datastore: what vCenter reports beside how full it is, and never its alarm for being full", async () => {
    mockCollectionMethod = "Probe";
    mockRowsByKind["Datastore"] = [
      datastore("ds-01", named([])),
      datastore(
        "ds-02",
        named([{ name: "Datastore capability alarm", severity: "warning" }]),
      ),
      datastore("ds-03", {
        latestDiskBytes: 930 * GIB,
        latestDiskPercent: 93,
        ...named([
          { name: "Datastore usage on disk" },
        ]),
      }),
    ];
    // vCenter's own alarm for a full datastore, by its fixed name.
    (
      mockRowsByKind["Datastore"][2]!["problems"] as Array<RowFields>
    )[0]!["systemName"] = "alarm.DatastoreDiskUsageAlarm";
    await openList(DatastoresPage, "datastores");

    const rows: Array<[string, string]> = rowsOfList();
    expect(rows[0]![0]).toBe("ds-03");
    expect(rows[0]![1]).not.toContain("Alarm");
    expect(rows[1]).toEqual(["ds-02", "Alarm: Datastore capability alarm"]);
    expect(rows[2]).toEqual(["ds-01", ""]);
  });
});

describe("a part's own page", () => {
  const HOST: [string, string, string] = [
    "hosts",
    "host/dc-east/esx01",
    "vmware-host-tiles",
  ];

  test("a host's from a probe: every problem, the worst first, since when, and who has seen it", async () => {
    mockCollectionMethod = "Probe";
    mockRowsByKind["Datacenter"] = [datacenter({ criticalHostCount: 1 })];
    mockRowsByKind["Host"] = [
      host(
        "esx01",
        named([
          {
            ...NO_REDUNDANCY,
            startedAt: null,
          },
          { ...HARDWARE, isAcknowledged: true },
          { name: "Host storage status" },
        ]),
      ),
    ];
    await openPart(HostDetail, ...HOST);

    expect(problemsOfCard()).toEqual([
      // Nobody has seen this one, so it comes before the one somebody has.
      {
        severity: "critical",
        name: "Host storage status",
        facts: "Critical alarm · Began 2 hours ago",
      },
      {
        severity: "critical",
        name: "Host hardware sensor state",
        facts:
          "Critical alarm · Began 2 hours ago · Acknowledged in vCenter",
      },
      {
        severity: "warning",
        name: "Host esx02 currently has no management network redundancy.",
        facts: "Configuration issue",
      },
    ]);
    expect(
      screen.queryByTestId("vmware-problems-ways"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("vmware-problems-more"),
    ).not.toBeInTheDocument();
  });

  test("a host's with more problems than its row keeps: how many more there are", async () => {
    mockCollectionMethod = "Probe";
    mockRowsByKind["Host"] = [
      host("esx01", named([HARDWARE], { criticalProblemCount: 7 })),
    ];
    await openPart(HostDetail, ...HOST);

    expect(problemsOfCard()).toHaveLength(1);
    expect(screen.getByTestId("vmware-problems-more")).toHaveTextContent(
      "+6 more",
    );
  });

  test("a host's from the VMware agent: how many alarms, and how to see which", async () => {
    mockRowsByKind["Datacenter"] = [datacenter({ criticalHostCount: 1 })];
    mockRowsByKind["Host"] = [host("esx01", counted(2, 1))];
    await openPart(HostDetail, ...HOST);

    expect(problemsOfCard()).toEqual([
      { severity: "critical", name: "2 critical alarms", facts: "" },
      { severity: "warning", name: "1 warning alarm", facts: "" },
    ]);
    const ways: HTMLElement = screen.getByTestId("vmware-problems-ways");
    expect(ways).toHaveTextContent(
      `The VMware agent reports how many alarms are triggered, not which. To see which, collect this vCenter with a probe, or ${VSPHERE_CLIENT}`,
    );
    expect(linksOf(ways)).toEqual([
      ["collect this vCenter with a probe", `${BASE}/settings`],
    ]);
  });

  test("a host's where nothing is wrong, nothing is told, or the report is old: no card", async () => {
    for (const fields of [
      // None, by a probe.
      named([]),
      // None, by the VMware agent.
      counted(0, 0),
      // An earlier agent or probe says nothing per host.
      {},
      // What it said 16 minutes ago is not what is wrong now.
      { ...named([HARDWARE]), metricsUpdatedAt: minutesAgo(16) },
    ]) {
      mockRowsByKind["Datacenter"] = [datacenter({ criticalHostCount: 1 })];
      mockRowsByKind["Host"] = [host("esx01", fields)];
      await openPart(HostDetail, ...HOST);
      expect(screen.queryByTestId(CARD)).toBeNull();
      cleanup();
    }
  });

  test("a VM's warnings are on its page, and are no reason for Needs attention", async () => {
    mockCollectionMethod = "Probe";
    mockRowsByKind["Host"] = [host("esx01", named([]))];
    mockRowsByKind["VirtualMachine"] = [
      vm(
        "app-01",
        named([{ name: "VMware Tools is not running", severity: "warning" }]),
      ),
    ];
    await openPart(
      VirtualMachineDetail,
      "virtual-machines",
      "vm/app-01-uuid",
      "vmware-vm-overview",
    );

    expect(problemsOfCard()).toEqual([
      {
        severity: "warning",
        name: "VMware Tools is not running",
        facts: "Warning alarm · Began 2 hours ago",
      },
    ]);
    expect(screen.queryByTestId("vmware-vm-attention")).toBeNull();
  });

  test("a cluster's and a datastore's list theirs", async () => {
    mockCollectionMethod = "Probe";
    mockRowsByKind["Host"] = [
      host("esx01", named([])),
      host("esx02", named([])),
    ];
    mockRowsByKind["Cluster"] = [
      cluster(named([{ name: "vSphere HA failover in progress" }])),
    ];
    mockRowsByKind["Datastore"] = [
      datastore("ds-01", named([{ name: "Datastore capability alarm" }])),
    ];
    await openPart(
      ClusterDetail,
      "clusters",
      "cluster/dc-east/prod-cluster",
      "vmware-cluster-overview",
    );
    expect(problemsOfCard()).toHaveLength(1);
    expect(problemsOfCard()[0]!.name).toBe("vSphere HA failover in progress");
    cleanup();

    await openPart(
      DatastoreDetail,
      "datastores",
      "datastore/dc-east/ds-01",
      "vmware-datastore-overview",
    );
    expect(problemsOfCard()).toHaveLength(1);
    expect(problemsOfCard()[0]!.name).toBe("Datastore capability alarm");
  });
});
