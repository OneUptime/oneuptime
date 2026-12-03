import MonitorService from "../../../../Server/Services/MonitorService";
import HostServiceMonitorsQuery, {
  HOST_SERVICE_CANDIDATES_PAGE_SIZE,
} from "../../../../Server/Utils/Monitor/HostServiceMonitorsQuery";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import MetricsAggregationType from "../../../../Types/Metrics/MetricsAggregationType";
import { buildHostMonitorConfig } from "../../../../Types/Monitor/HostAlertTemplates";
import {
  HOST_SERVICE_MONITOR_TYPES,
  HostServiceKind,
  HostServiceMonitorSubject,
  getHostServiceMonitorSearchTexts,
} from "../../../../Types/Monitor/HostServiceMonitors";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import { MetricMonitorQueryLanguage } from "../../../../Types/Monitor/MonitorStepMetricMonitor";
import MonitorSteps from "../../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import RollingTime from "../../../../Types/RollingTime/RollingTime";
import {
  HOST_SERVICE_MONITOR_SELECT,
  HostServiceMonitorMatch,
  findMonitorsWatchingHostService,
} from "../../../../Utils/Monitor/HostServiceMonitorMatch";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * THE MONITORS THAT WATCH A SERVICE ON A HOST, DECIDED WITH A QUERY
 * (#12433).
 *
 * A fake MonitorService answers the reads as Postgres would: by project,
 * by the monitor types asked for, not archived, held to the monitors whose
 * stored steps hold a text the query narrows by (textContainsAnyOf), by name
 * then id, a page at a time. A service's page used to read every Host and
 * Metrics monitor of the project, with its steps, and match them in the
 * browser: the answer must be what that match was, over every monitor.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12433000-0000-4000-8000-000000000000",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12433000-0000-4000-8000-0000000000ff",
);
const HOST_ID: string = "12433000-0000-4000-8000-0000000000a1";
const OTHER_HOST_ID: string = "12433000-0000-4000-8000-0000000000a2";
const PROPS: DatabaseCommonInteractionProps = {
  userId: new ObjectID("12433000-0000-4000-8000-0000000000aa"),
  tenantId: PROJECT_ID,
};

const SPOOLER: HostServiceMonitorSubject = {
  kind: HostServiceKind.WindowsService,
  serviceName: "Spooler",
  hostId: HOST_ID,
  hostIdentifier: "web-01",
};

const NGINX: HostServiceMonitorSubject = {
  kind: HostServiceKind.SystemdUnit,
  serviceName: "nginx.service",
  hostId: HOST_ID,
  hostIdentifier: "web-01",
};

function stepWith(configure: (step: MonitorStep) => void): MonitorStep {
  const steps: MonitorSteps = new MonitorSteps();
  const step: MonitorStep = steps.data!.monitorStepsInstanceArray[0]!;
  configure(step);
  return step;
}

// A Host monitor's step: one query of a metric, filtered and grouped as given.
function hostStep(data: {
  metricName: string;
  attributes?: Record<string, string> | undefined;
  groupByAttributeKeys?: Array<string> | undefined;
  resourceId?: string | undefined;
  hostIdentifier?: string | undefined;
}): MonitorStep {
  return stepWith((step: MonitorStep) => {
    step.setHostMonitor({
      ...buildHostMonitorConfig({
        hostIdentifier: data.hostIdentifier ?? "web-01",
        metricName: data.metricName,
        metricAlias: "a",
        rollingTime: RollingTime.Past5Minutes,
        aggregationType: MetricsAggregationType.Max,
        ...(data.attributes ? { attributes: data.attributes } : {}),
        ...(data.groupByAttributeKeys
          ? { groupByAttributeKeys: data.groupByAttributeKeys }
          : {}),
      }),
      resourceId: data.resourceId ?? HOST_ID,
    });
  });
}

// A Metrics monitor's step written in PromQL.
function promQLStep(promQLQuery: string): MonitorStep {
  return stepWith((step: MonitorStep) => {
    step.setMetricMonitor({
      queryLanguage: MetricMonitorQueryLanguage.PromQL,
      promQLQuery: promQLQuery,
      metricViewConfig: { queryConfigs: [], formulaConfigs: [] },
      rollingTime: RollingTime.Past5Minutes,
    });
  });
}

// A Metrics monitor's step built in the form: its query names the host, if given.
function builderStep(data: {
  metricName: string;
  attributes?: Record<string, string> | undefined;
}): MonitorStep {
  return stepWith((step: MonitorStep) => {
    step.setMetricMonitor({
      metricViewConfig: buildHostMonitorConfig({
        hostIdentifier: "",
        metricName: data.metricName,
        metricAlias: "a",
        rollingTime: RollingTime.Past5Minutes,
        aggregationType: MetricsAggregationType.Max,
        ...(data.attributes ? { attributes: data.attributes } : {}),
      }).metricViewConfig,
      rollingTime: RollingTime.Past5Minutes,
    });
  });
}

function monitorOf(data: {
  n: number;
  name: string;
  steps: Array<MonitorStep>;
  monitorType?: MonitorType | undefined;
  projectId?: ObjectID | undefined;
  isDisabled?: boolean | undefined;
  isArchived?: boolean | undefined;
}): Monitor {
  const monitor: Monitor = new Monitor();
  monitor.id = new ObjectID(
    `12433000-0000-4000-8000-${String(data.n).padStart(12, "0")}`,
  );
  monitor.name = data.name;
  monitor.projectId = data.projectId || PROJECT_ID;
  monitor.monitorType = data.monitorType || MonitorType.Host;
  monitor.disableActiveMonitoring = data.isDisabled ?? false;
  monitor.isArchived = data.isArchived ?? false;
  monitor.monitorSteps = new MonitorSteps();
  monitor.monitorSteps.data = {
    monitorStepsInstanceArray: data.steps,
    defaultMonitorStatusId: ObjectID.getZeroObjectID(),
  };
  return monitor;
}

// The steps as Postgres writes the jsonb out, folded as ILIKE compares them.
function storedText(monitor: Monitor): string {
  return JSON.stringify(
    MonitorSteps.toDatabaseJSON(monitor.monitorSteps!.toJSON()),
  ).toLowerCase();
}

// The values a condition binds: an IN's list, or textContainsAnyOf's `%text%` patterns.
function boundValuesOf(operator: unknown): Array<string> {
  const parameters: Record<string, unknown> =
    (operator as FindOperator<unknown>).objectLiteralParameters || {};

  return (Object.values(parameters)[0] as Array<string>) || [];
}

function textsOf(operator: unknown): Array<string> {
  return boundValuesOf(operator).map((pattern: string): string => {
    return pattern.slice(1, -1).replace(/\\([\\%_])/g, "$1");
  });
}

interface Read {
  query: Record<string, unknown>;
  texts: Array<string>;
  types: Array<string>;
  select: unknown;
  skip: number;
  limit: number;
  sort: unknown;
  props: unknown;
}

let monitors: Array<Monitor> = [];
let reads: Array<Read> = [];

// What a read answers: the candidates, as Postgres would order and page them.
function candidatesOf(read: Read): Array<Monitor> {
  return monitors
    .filter((monitor: Monitor): boolean => {
      return (
        monitor.projectId!.toString() ===
          (read.query["projectId"] as ObjectID).toString() &&
        read.types.includes(monitor.monitorType!) &&
        monitor.isArchived === read.query["isArchived"] &&
        read.texts.some((text: string): boolean => {
          return storedText(monitor).includes(text.toLowerCase());
        })
      );
    })
    .sort((left: Monitor, right: Monitor): number => {
      return (
        left.name!.localeCompare(right.name!) ||
        left.id!.toString().localeCompare(right.id!.toString())
      );
    });
}

beforeEach(() => {
  monitors = [];
  reads = [];

  jest.spyOn(MonitorService, "findBy").mockImplementation((async (args: {
    query: Record<string, unknown>;
    select: unknown;
    skip: number;
    limit: number;
    sort: unknown;
    props: unknown;
  }): Promise<Array<Monitor>> => {
    const read: Read = {
      query: args.query,
      texts: textsOf(args.query["monitorSteps"]),
      types: boundValuesOf(args.query["monitorType"]),
      select: args.select,
      skip: args.skip,
      limit: args.limit,
      sort: args.sort,
      props: args.props,
    };

    reads.push(read);

    return candidatesOf(read).slice(args.skip, args.skip + args.limit);
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

interface Found {
  name: string;
  isForThisService: boolean;
  uncertainLabels?: Array<string> | undefined;
}

function described(matches: Array<HostServiceMonitorMatch>): Array<Found> {
  return matches.map((match: HostServiceMonitorMatch): Found => {
    return {
      name: match.monitor.name || "",
      isForThisService: match.isForThisService,
      ...(match.doubt ? { uncertainLabels: match.doubt.uncertainLabels } : {}),
    };
  });
}

async function ask(
  subject: HostServiceMonitorSubject = SPOOLER,
): Promise<Array<Found>> {
  return described(
    await HostServiceMonitorsQuery.findMonitors({
      projectId: PROJECT_ID,
      props: PROPS,
      subject,
    }),
  );
}

/*
 * What the page answered: every Host and Metrics monitor of the project
 * that is not archived, by name, matched in the browser.
 */
function asThePageMatchedThem(
  subject: HostServiceMonitorSubject = SPOOLER,
): Array<Found> {
  return described(
    findMonitorsWatchingHostService({
      monitors: monitors
        .filter((monitor: Monitor): boolean => {
          return (
            monitor.projectId!.toString() === PROJECT_ID.toString() &&
            HOST_SERVICE_MONITOR_TYPES.includes(monitor.monitorType!) &&
            !monitor.isArchived
          );
        })
        .sort((left: Monitor, right: Monitor): number => {
          return (
            left.name!.localeCompare(right.name!) ||
            left.id!.toString().localeCompare(right.id!.toString())
          );
        }),
      subject,
    }),
  );
}

// A project's monitors: a few that watch Spooler or nginx, and many that do not.
function project(): Array<Monitor> {
  return [
    monitorOf({
      n: 1,
      name: "Spooler on web-01",
      steps: [
        hostStep({
          metricName: "windows.service.status",
          attributes: { name: "Spooler" },
        }),
      ],
    }),
    monitorOf({
      n: 2,
      name: "Every service on web-01",
      steps: [
        hostStep({
          metricName: "windows.service.status",
          groupByAttributeKeys: ["name"],
        }),
      ],
    }),
    monitorOf({
      n: 3,
      name: "W3SVC on web-01",
      steps: [
        hostStep({
          metricName: "windows.service.status",
          attributes: { name: "W3SVC" },
        }),
      ],
    }),
    monitorOf({
      n: 4,
      name: "Spooler on web-02",
      steps: [
        hostStep({
          metricName: "windows.service.status",
          attributes: { name: "Spooler" },
          resourceId: OTHER_HOST_ID,
          hostIdentifier: "web-02",
        }),
      ],
    }),
    monitorOf({
      n: 5,
      name: "Spooler, in PromQL",
      monitorType: MonitorType.Metrics,
      steps: [promQLStep('windows_service_status{name="Spooler"} != 4')],
    }),
    monitorOf({
      n: 6,
      name: "Spooler, by its quoted name",
      monitorType: MonitorType.Metrics,
      steps: [promQLStep('{"windows.service.status", name="Spooler"} != 4')],
    }),
    monitorOf({
      n: 7,
      name: "Spooler, started automatically",
      monitorType: MonitorType.Metrics,
      steps: [
        promQLStep(
          'windows_service_status{name="Spooler", startup_mode="auto_start"} != 4',
        ),
      ],
    }),
    monitorOf({
      n: 8,
      name: "CPU, in PromQL",
      monitorType: MonitorType.Metrics,
      steps: [promQLStep('system_cpu_utilization{name="Spooler"} > 0.9')],
    }),
    monitorOf({
      n: 9,
      name: "Spooler, every host, in the form",
      monitorType: MonitorType.Metrics,
      steps: [
        builderStep({
          metricName: "windows.service.status",
          attributes: { name: "Spooler" },
        }),
      ],
    }),
    monitorOf({
      n: 10,
      name: "Spooler, turned off",
      isDisabled: true,
      steps: [
        hostStep({
          metricName: "windows.service.status",
          attributes: { name: "Spooler" },
        }),
      ],
    }),
    monitorOf({
      n: 11,
      name: "Spooler, archived",
      isArchived: true,
      steps: [
        hostStep({
          metricName: "windows.service.status",
          attributes: { name: "Spooler" },
        }),
      ],
    }),
    monitorOf({
      n: 12,
      name: "Spooler, another project's",
      projectId: OTHER_PROJECT_ID,
      steps: [
        hostStep({
          metricName: "windows.service.status",
          attributes: { name: "Spooler" },
        }),
      ],
    }),
    monitorOf({
      n: 13,
      name: "nginx on web-01",
      steps: [
        hostStep({
          metricName: "systemd.unit.state",
          attributes: {
            "resource.systemd.unit.name": "nginx.service",
            "systemd.unit.active_state": "active",
          },
        }),
      ],
    }),
    monitorOf({
      n: 14,
      name: "Failed units on web-01",
      steps: [
        hostStep({
          metricName: "systemd.unit.state",
          attributes: { "systemd.unit.active_state": "failed" },
          groupByAttributeKeys: ["resource.systemd.unit.name"],
        }),
      ],
    }),
    // Many Host monitors that read another metric: never read at all.
    ...Array.from({ length: 300 }, (_: unknown, index: number) => {
      return monitorOf({
        n: 100 + index,
        name: `CPU ${String(index).padStart(3, "0")}`,
        steps: [
          hostStep({
            metricName: "system.cpu.utilization",
            attributes: { name: "Spooler" },
          }),
        ],
      });
    }),
  ];
}

describe("which monitors watch a service on a host", () => {
  test("a Windows service: the answer is what the page's match over every monitor was", async () => {
    monitors = project();

    const found: Array<Found> = await ask(SPOOLER);

    expect(found).toEqual(asThePageMatchedThem(SPOOLER));
    expect(found).toEqual([
      { name: "Every service on web-01", isForThisService: false },
      { name: "Spooler on web-01", isForThisService: true },
      { name: "Spooler, by its quoted name", isForThisService: true },
      { name: "Spooler, every host, in the form", isForThisService: true },
      { name: "Spooler, in PromQL", isForThisService: true },
      {
        name: "Spooler, started automatically",
        isForThisService: true,
        uncertainLabels: ["startup_mode"],
      },
      { name: "Spooler, turned off", isForThisService: true },
    ]);
  });

  test("a systemd unit: the answer is what the page's match over every monitor was", async () => {
    monitors = project();

    const found: Array<Found> = await ask(NGINX);

    expect(found).toEqual(asThePageMatchedThem(NGINX));
    expect(found).toEqual([
      { name: "Failed units on web-01", isForThisService: false },
      { name: "nginx on web-01", isForThisService: true },
    ]);
  });

  test("only candidates are read: a monitor of another metric, archived or another project's never is", async () => {
    monitors = project();

    await ask(SPOOLER);

    expect(reads).toHaveLength(1);

    const candidates: Array<string> = candidatesOf(reads[0]!).map(
      (monitor: Monitor): string => {
        return monitor.name!;
      },
    );

    // The service's state metric, or PromQL: 300 CPU monitors are left out.
    expect(candidates).toEqual([
      "CPU, in PromQL",
      "Every service on web-01",
      "Spooler on web-01",
      "Spooler on web-02",
      "Spooler, by its quoted name",
      "Spooler, every host, in the form",
      "Spooler, in PromQL",
      "Spooler, started automatically",
      "Spooler, turned off",
      "W3SVC on web-01",
    ]);
  });

  test("read under the reader's own permissions: the project's Host and Metrics monitors that are not archived, by name then id, a page at a time", async () => {
    await ask(SPOOLER);

    expect(reads[0]).toMatchObject({
      skip: 0,
      limit: HOST_SERVICE_CANDIDATES_PAGE_SIZE,
      sort: { name: SortOrder.Ascending, _id: SortOrder.Ascending },
      props: PROPS,
    });
    expect(reads[0]!.query["projectId"]).toEqual(PROJECT_ID);
    expect(reads[0]!.types).toEqual([MonitorType.Host, MonitorType.Metrics]);
    expect(reads[0]!.query["isArchived"]).toBe(false);
    expect(Object.keys(reads[0]!.query).sort()).toEqual(
      ["isArchived", "monitorSteps", "monitorType", "projectId"].sort(),
    );
    // What the matcher reads, and the card shows.
    expect(reads[0]!.select).toEqual(HOST_SERVICE_MONITOR_SELECT);
  });

  test("the texts a candidate must hold are the kind's state metric as JSON quotes it, and PromQL", async () => {
    await ask(SPOOLER);
    await ask(NGINX);

    expect(reads[0]!.texts).toEqual(['"windows.service.status"', '"promql"']);
    expect(reads[1]!.texts).toEqual(['"systemd.unit.state"', '"promql"']);
    expect(
      getHostServiceMonitorSearchTexts(HostServiceKind.SystemdUnit),
    ).toEqual(['"systemd.unit.state"', '"PromQL"']);
  });

  test("many candidates are read page by page until the last, and answered by name", async () => {
    monitors = Array.from({ length: 1203 }, (_: unknown, index: number) => {
      return monitorOf({
        n: index + 1,
        name: `spooler-${String(1202 - index).padStart(5, "0")}`,
        steps: [
          hostStep({
            metricName: "windows.service.status",
            attributes: { name: "Spooler" },
          }),
        ],
      });
    });

    const found: Array<Found> = await ask(SPOOLER);

    expect(
      reads.map((read: Read): number => {
        return read.skip;
      }),
    ).toEqual([
      0,
      HOST_SERVICE_CANDIDATES_PAGE_SIZE,
      2 * HOST_SERVICE_CANDIDATES_PAGE_SIZE,
    ]);
    expect(found).toHaveLength(1203);
    expect(found[0]!.name).toBe("spooler-00000");
    expect(found[1202]!.name).toBe("spooler-01202");
  });

  test("past the page's 10,000-monitor cap a monitor that watches the service is still found", async () => {
    monitors = [
      ...Array.from({ length: 10050 }, (_: unknown, index: number) => {
        return monitorOf({
          n: index + 1,
          name: `a-${String(index).padStart(5, "0")}`,
          steps: [hostStep({ metricName: "system.memory.utilization" })],
        });
      }),
      monitorOf({
        n: 20000,
        name: "zz-Spooler on web-01",
        steps: [
          hostStep({
            metricName: "windows.service.status",
            attributes: { name: "Spooler" },
          }),
        ],
      }),
    ];

    expect(await ask(SPOOLER)).toEqual([
      { name: "zz-Spooler on web-01", isForThisService: true },
    ]);
    expect(reads).toHaveLength(1);
  });

  test("no monitor watches the service: nothing is answered, after one read", async () => {
    expect(await ask(SPOOLER)).toEqual([]);
    expect(reads).toHaveLength(1);
  });

  test("a refusal of the read is the route's to answer", async () => {
    jest
      .spyOn(MonitorService, "findBy")
      .mockRejectedValue(new Error("You cannot read monitors.") as never);

    await expect(ask(SPOOLER)).rejects.toThrow("You cannot read monitors.");
  });
});

describe("what a monitor that watches a service holds in its stored steps", () => {
  test("every monitor the page's match lists holds one of the texts a candidate must", () => {
    monitors = project();

    for (const subject of [SPOOLER, NGINX]) {
      const texts: Array<string> = getHostServiceMonitorSearchTexts(
        subject.kind,
      ).map((text: string): string => {
        return text.toLowerCase();
      });
      const listed: Array<HostServiceMonitorMatch> =
        findMonitorsWatchingHostService({ monitors, subject });

      expect(listed.length).toBeGreaterThan(0);

      for (const match of listed) {
        expect(
          texts.some((text: string): boolean => {
            return storedText(match.monitor).includes(text);
          }),
        ).toBe(true);
      }
    }
  });
});
