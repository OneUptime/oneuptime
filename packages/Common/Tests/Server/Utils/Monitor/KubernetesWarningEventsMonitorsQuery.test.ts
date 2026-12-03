import MonitorService from "../../../../Server/Services/MonitorService";
import KubernetesWarningEventsMonitorsQuery, {
  KubernetesWarningEventsMonitor,
  WARNING_EVENTS_CANDIDATES_PAGE_SIZE,
} from "../../../../Server/Utils/Monitor/KubernetesWarningEventsMonitorsQuery";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { getKubernetesWarningEventsTemplate } from "../../../../Types/Monitor/KubernetesEventAlertTemplates";
import { getKubernetesWarningEventsSearchText } from "../../../../Types/Monitor/KubernetesWarningEventsMonitors";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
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
 * THE MONITORS THAT RAISE ALERTS ON A CLUSTER'S WARNING EVENTS, DECIDED
 * WITH A QUERY (#12433).
 *
 * A fake MonitorService answers the reads as Postgres would: by project and
 * type, held to the monitors whose stored steps hold the text the query
 * narrows by (textContainsAnyOf), by name then id, a page at a time. The
 * Events page used to read every Logs monitor of the project, with its
 * steps, and match them in the browser.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12433000-0000-4000-8000-000000000000",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12433000-0000-4000-8000-0000000000ff",
);
const PROPS: DatabaseCommonInteractionProps = {
  userId: new ObjectID("12433000-0000-4000-8000-0000000000aa"),
  tenantId: PROJECT_ID,
};

const CLUSTER: string = "aks-prod-westeurope";

/*
 * The Warning Events recommendation's step for a cluster, as it is saved;
 * its log filter's attributes changed by `change`, if given.
 */
function warningStepOf(
  clusterIdentifier: string,
  change?: Record<string, string> | undefined,
): MonitorStep {
  const step: MonitorStep = getKubernetesWarningEventsTemplate().getMonitorStep(
    {
      clusterIdentifier,
      onlineMonitorStatusId: ObjectID.getZeroObjectID(),
      offlineMonitorStatusId: ObjectID.getZeroObjectID(),
      defaultIncidentSeverityId: ObjectID.getZeroObjectID(),
      defaultAlertSeverityId: ObjectID.getZeroObjectID(),
      monitorName: clusterIdentifier,
    },
  );

  if (change) {
    step.data!.logMonitor = {
      ...step.data!.logMonitor!,
      attributes: { ...step.data!.logMonitor!.attributes, ...change },
    };
  }

  return step;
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
  monitor.monitorType = data.monitorType || MonitorType.Logs;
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

// The texts a textContainsAnyOf condition looks for: its bound patterns, as `%text%`.
function textsOf(operator: unknown): Array<string> {
  const parameters: Record<string, unknown> =
    (operator as FindOperator<unknown>).objectLiteralParameters || {};

  return ((Object.values(parameters)[0] as Array<string>) || []).map(
    (pattern: string): string => {
      return pattern.slice(1, -1).replace(/\\([\\%_])/g, "$1");
    },
  );
}

interface Read {
  query: Record<string, unknown>;
  texts: Array<string> | null;
  select: unknown;
  skip: number;
  limit: number;
  sort: unknown;
  props: unknown;
}

let monitors: Array<Monitor> = [];
let reads: Array<Read> = [];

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
    const texts: Array<string> | null =
      args.query["monitorSteps"] instanceof FindOperator
        ? textsOf(args.query["monitorSteps"])
        : null;

    reads.push({
      query: args.query,
      texts,
      select: args.select,
      skip: args.skip,
      limit: args.limit,
      sort: args.sort,
      props: args.props,
    });

    return monitors
      .filter((monitor: Monitor): boolean => {
        return (
          monitor.projectId!.toString() ===
            (args.query["projectId"] as ObjectID).toString() &&
          monitor.monitorType === args.query["monitorType"] &&
          (!texts ||
            texts.some((text: string): boolean => {
              return storedText(monitor).includes(text.toLowerCase());
            }))
        );
      })
      .sort((left: Monitor, right: Monitor): number => {
        return (
          left.name!.localeCompare(right.name!) ||
          left.id!.toString().localeCompare(right.id!.toString())
        );
      })
      .slice(args.skip, args.skip + args.limit);
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function ask(
  clusterIdentifier: string = CLUSTER,
): Promise<Array<{ id: string; name: string }>> {
  const found: Array<KubernetesWarningEventsMonitor> =
    await KubernetesWarningEventsMonitorsQuery.findMonitors({
      projectId: PROJECT_ID,
      props: PROPS,
      clusterIdentifier,
    });

  return found.map(
    (monitor: KubernetesWarningEventsMonitor): { id: string; name: string } => {
      return { id: monitor.id.toString(), name: monitor.name };
    },
  );
}

describe("which monitors alert on a cluster's warnings", () => {
  test("a monitor past the project's first 10,000 Logs monitors is found - only the ones that mention the cluster are read", async () => {
    monitors = [
      // 10,050 Logs monitors of other clusters, named to sort first.
      ...Array.from({ length: 10050 }, (_: unknown, index: number) => {
        return monitorOf({
          n: index + 1,
          name: `a-${String(index).padStart(5, "0")}`,
          steps: [warningStepOf(`other-cluster-${index}`)],
        });
      }),
      monitorOf({
        n: 20000,
        name: "zz-aks-prod-westeurope - Warning Events",
        steps: [warningStepOf(CLUSTER)],
      }),
    ];

    expect(await ask()).toEqual([
      {
        id: monitors[monitors.length - 1]!.id!.toString(),
        name: "zz-aks-prod-westeurope - Warning Events",
      },
    ]);
    // One read: the cluster's own monitors only, never the 10,050 others.
    expect(reads).toHaveLength(1);
    expect(reads[0]!.texts).toEqual([CLUSTER]);
  });

  test("read under the reader's own permissions: the project's Logs monitors, archived ones too, by name then id, a page at a time", async () => {
    await ask();

    expect(reads[0]).toMatchObject({
      skip: 0,
      limit: WARNING_EVENTS_CANDIDATES_PAGE_SIZE,
      sort: { name: SortOrder.Ascending, _id: SortOrder.Ascending },
      props: PROPS,
    });
    expect(reads[0]!.query["projectId"]).toEqual(PROJECT_ID);
    expect(reads[0]!.query["monitorType"]).toBe(MonitorType.Logs);
    // The page had no filter on archived monitors, and neither has this.
    expect(Object.keys(reads[0]!.query).sort()).toEqual(
      ["monitorSteps", "monitorType", "projectId"].sort(),
    );
    // What the matcher reads, and the line shows.
    expect(reads[0]!.select).toEqual({
      _id: true,
      name: true,
      monitorType: true,
      monitorSteps: true,
      disableActiveMonitoring: true,
    });
  });

  test("many candidates are read page by page until the last, and answered by name", async () => {
    monitors = Array.from({ length: 1200 }, (_: unknown, index: number) => {
      return monitorOf({
        n: index + 1,
        name: `warnings-${String(1199 - index).padStart(5, "0")}`,
        steps: [warningStepOf(CLUSTER)],
      });
    });

    const found: Array<{ id: string; name: string }> = await ask();

    expect(
      reads.map((read: Read): number => {
        return read.skip;
      }),
    ).toEqual([
      0,
      WARNING_EVENTS_CANDIDATES_PAGE_SIZE,
      2 * WARNING_EVENTS_CANDIDATES_PAGE_SIZE,
    ]);
    expect(found).toHaveLength(1200);
    expect(found[0]!.name).toBe("warnings-00000");
    expect(found[1199]!.name).toBe("warnings-01199");
  });

  test("a candidate is matched as the page matched it: a mention is never a match", async () => {
    monitors = [
      // Another cluster whose name holds this one's: read, not answered.
      monitorOf({
        n: 1,
        name: "a - longer name",
        steps: [warningStepOf(`${CLUSTER}-2`)],
      }),
      // Turned off: it raises nothing.
      monitorOf({
        n: 2,
        name: "b - turned off",
        steps: [warningStepOf(CLUSTER)],
        isDisabled: true,
      }),
      // The cluster's Normal events, not its warnings.
      monitorOf({
        n: 3,
        name: "c - normal events",
        steps: [warningStepOf(CLUSTER, { "k8s.event.type": "Normal" })],
      }),
      // Only OOMKilling, of the cluster's warnings: it alerts on them.
      monitorOf({
        n: 4,
        name: "d - OOM kills",
        steps: [warningStepOf(CLUSTER, { "k8s.event.reason": "OOMKilling" })],
      }),
      // An archived one alerts as the page counted it.
      monitorOf({
        n: 5,
        name: "e - archived",
        steps: [warningStepOf(CLUSTER)],
        isArchived: true,
      }),
      // Another kind of monitor that names the cluster.
      monitorOf({
        n: 6,
        name: "f - metrics",
        steps: [warningStepOf(CLUSTER)],
        monitorType: MonitorType.Metrics,
      }),
      // Another project's.
      monitorOf({
        n: 7,
        name: "g - another project",
        steps: [warningStepOf(CLUSTER)],
        projectId: OTHER_PROJECT_ID,
      }),
    ];

    expect(
      (await ask()).map((found: { id: string; name: string }): string => {
        return found.name;
      }),
    ).toEqual(["d - OOM kills", "e - archived"]);
  });

  test("a cluster written with a quote and a backslash is looked for as the stored JSON writes it, and found", async () => {
    const quoted: string = 'pve "blue" \\ west';

    monitors = [
      monitorOf({
        n: 1,
        name: "Quoted warnings",
        steps: [warningStepOf(quoted)],
      }),
    ];

    expect(await ask(quoted)).toEqual([
      { id: monitors[0]!.id!.toString(), name: "Quoted warnings" },
    ]);
    expect(reads[0]!.texts).toEqual(['pve \\"blue\\" \\\\ west']);
  });

  test("a cluster named outside printable ASCII is matched among every Logs monitor, never missed by a fold", async () => {
    const named: string = "İstanbul-prod";

    monitors = [
      monitorOf({
        n: 1,
        name: "Istanbul warnings",
        steps: [warningStepOf(named)],
      }),
      monitorOf({
        n: 2,
        name: "Another cluster",
        steps: [warningStepOf(CLUSTER)],
      }),
    ];

    expect(await ask(named)).toEqual([
      { id: monitors[0]!.id!.toString(), name: "Istanbul warnings" },
    ]);
    expect(reads[0]!.texts).toBeNull();
    expect(reads[0]!.query["monitorSteps"]).toBeUndefined();
  });

  test("no monitor alerts: nothing is answered", async () => {
    expect(await ask("no-such-cluster")).toEqual([]);
    expect(reads).toHaveLength(1);
  });
});

describe("the text a candidate must hold", () => {
  test("is the identifier as JSON writes it, or none past printable ASCII", () => {
    expect(getKubernetesWarningEventsSearchText(CLUSTER)).toBe(CLUSTER);
    expect(getKubernetesWarningEventsSearchText('a"b\\c')).toBe('a\\"b\\\\c');
    expect(getKubernetesWarningEventsSearchText("café")).toBeNull();
    expect(getKubernetesWarningEventsSearchText("tab\there")).toBeNull();
    expect(getKubernetesWarningEventsSearchText("")).toBeNull();
  });
});
