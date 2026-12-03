import ReadReplicaRouting from "../../../../Server/Infrastructure/Postgres/ReadReplicaRouting";
import CloudAppRevisionService from "../../../../Server/Services/CloudAppRevisionService";
import CloudAppService from "../../../../Server/Services/CloudAppService";
import CloudResourceInstanceService from "../../../../Server/Services/CloudResourceInstanceService";
import CloudResourceService from "../../../../Server/Services/CloudResourceService";
import AppPlatformsSummaryReader, {
  APP_PLATFORMS_ENVIRONMENT_GROUP_BY,
} from "../../../../Server/Utils/AppPlatforms/AppPlatformsSummary";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import GreaterThan from "../../../../Types/BaseDatabase/GreaterThan";
import Includes from "../../../../Types/BaseDatabase/Includes";
import IsNull from "../../../../Types/BaseDatabase/IsNull";
import NotEqualOrNull from "../../../../Types/BaseDatabase/NotEqualOrNull";
import NotNull from "../../../../Types/BaseDatabase/NotNull";
import QueryOperator from "../../../../Types/BaseDatabase/QueryOperator";
import { AppPlatformsSummary } from "../../../../Types/Cloud/AppPlatformsSummary";
import {
  CloudEnvironmentStatus,
  getCloudEnvironmentStatus,
} from "../../../../Types/Cloud/CloudEnvironmentStatus";
import {
  COUNT_BY_GROUP_MAX_GROUPS,
  CountByGroupResult,
  CountByGroupRow,
  CountByGroupValue,
} from "../../../../Types/Database/CountByGroup";
import ObjectID from "../../../../Types/ObjectID";
import OneUptimeDate from "../../../../Types/Date";
import PositiveNumber from "../../../../Types/PositiveNumber";
import UserType from "../../../../Types/UserType";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * APP PLATFORMS AT A GLANCE, COUNTED ON THE SERVER (#12437).
 *
 * The strip on App Platforms' Overview asked eleven requests a view, and
 * three of them posted the ids of every environment back as an IN list -
 * the first 10,000 it read - to count their apps, running apps and
 * deploys. The server now counts them all in six reads: the environments
 * by cloud and status in one grouped count, those never heard from, the
 * live instances, and the apps, running apps and deploys through the
 * environment each runs in.
 *
 * Each read is the table's own service's, with the caller's props. Here
 * they are answered from a project kept in memory - 12,437 environments,
 * past the 10,000 the strip could read - each query matched as Postgres
 * matches it (a relation filter by the related row; NotEqualOrNull as IS
 * DISTINCT FROM): the summary is what the project holds, where the old
 * reads counted the apps of the first 10,000 environments only.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12437000-0000-4000-8000-000000000001",
);
const NOW: Date = new Date("2026-12-03T12:00:00.000Z");
const MINUTE_MS: number = 60 * 1000;
const HOUR_MS: number = 60 * MINUTE_MS;

type Row = Record<string, unknown>;

interface Project {
  environments: Array<Row>;
  instances: Array<Row>;
  apps: Array<Row>;
  revisions: Array<Row>;
}

let project: Project = {
  environments: [],
  instances: [],
  apps: [],
  revisions: [],
};

// The rows by id, for a filter through a relation.
let environmentsById: Map<string, Row> = new Map<string, Row>();

// What each read was asked, in order.
interface Read {
  table: string;
  kind: "count" | "countByGroup";
  query: Row;
  groupBy?: Array<string> | undefined;
  props: DatabaseCommonInteractionProps;
  useReadReplica?: boolean | undefined;
}

let reads: Array<Read> = [];

function idOf(prefix: number, n: number): string {
  return `${String(prefix).padStart(8, "0")}-0000-4000-8000-${String(n).padStart(12, "0")}`;
}

/*
 * A project of `environments` rows in the table: App Platforms'
 * environments, archived ones, and Cloud's own resources (which share the
 * table), on every cloud and none, connected, quiet and never heard from;
 * each environment with some apps, the apps with revisions, and instances.
 */
function makeProject(data: { environments: number; seed: number }): Project {
  // The same project for the same seed, on every run.
  const random: SeededRandom = seededRandom(data.seed);
  const pick: <T>(values: Array<T>) => T = <T>(values: Array<T>): T => {
    return values[Math.floor(random() * values.length)] as T;
  };
  const made: Project = {
    environments: [],
    instances: [],
    apps: [],
    revisions: [],
  };

  for (let n: number = 0; n < data.environments; n++) {
    const kindRoll: number = random();
    const statusRoll: number = random();
    const environment: Row = {
      _id: idOf(1, n),
      projectId: PROJECT_ID.toString(),
      cloudResourceKind: kindRoll < 0.9 ? "environment" : "resource",
      isArchived: random() < 0.05,
      cloudProvider: pick<string | null>([
        "aws",
        "aws",
        "gcp",
        "azure",
        "oci",
        null,
      ]),
      otelCollectorStatus:
        statusRoll < 0.7
          ? "connected"
          : statusRoll < 0.85
            ? "disconnected"
            : null,
      lastSeenAt:
        random() < 0.1
          ? null
          : new Date(NOW.getTime() - Math.floor(random() * 48) * HOUR_MS),
    };

    made.environments.push(environment);

    const appCount: number = Math.floor(random() * 4);

    for (let a: number = 0; a < appCount; a++) {
      const appId: string = idOf(2, n * 10 + a);

      made.apps.push({
        _id: appId,
        cloudResourceId: environment["_id"],
        lastSeenAt:
          random() < 0.2
            ? null
            : new Date(
                NOW.getTime() - Math.floor(random() * 60) * MINUTE_MS - 1000,
              ),
      });

      const revisionCount: number = Math.floor(random() * 3);

      for (let r: number = 0; r < revisionCount; r++) {
        made.revisions.push({
          _id: idOf(3, (n * 10 + a) * 10 + r),
          cloudResourceId: environment["_id"],
          cloudAppId: appId,
          previousRevision: r === 0 ? null : `rev-${r - 1}`,
          firstSeenAt: new Date(
            NOW.getTime() - Math.floor(random() * 72) * HOUR_MS - 1000,
          ),
        });
      }

      if (random() < 0.5) {
        made.instances.push({
          _id: idOf(4, n * 10 + a),
          cloudResourceId: environment["_id"],
          lastSeenAt: new Date(
            NOW.getTime() - Math.floor(random() * 40) * MINUTE_MS - 1000,
          ),
        });
      }
    }
  }

  return made;
}

function useProject(made: Project): void {
  project = made;
  environmentsById = new Map<string, Row>(
    made.environments.map((environment: Row): [string, Row] => {
      return [environment["_id"] as string, environment];
    }),
  );
}

// An IN list's values, as a set: 10,000 ids are matched against each row.
const includedValues: WeakMap<Includes, Set<string>> = new WeakMap<
  Includes,
  Set<string>
>();

function valuesOf(includes: Includes): Set<string> {
  let values: Set<string> | undefined = includedValues.get(includes);

  if (!values) {
    values = new Set<string>(
      includes.values.map((each: unknown): string => {
        return String(each);
      }),
    );
    includedValues.set(includes, values);
  }

  return values;
}

/*
 * A query matched as Postgres matches it, for the operators the summary's
 * reads use - and Includes, for the reads it used to make. Anything else
 * is a read this test does not know, and fails it.
 */
function matches(row: Row, query: Row): boolean {
  for (const [field, wanted] of Object.entries(query)) {
    const value: unknown = row[field];

    if (field === "cloudResource") {
      const related: Row | undefined = environmentsById.get(
        row["cloudResourceId"] as string,
      );

      if (!related || !matches(related, wanted as Row)) {
        return false;
      }

      continue;
    }

    if (wanted instanceof Includes) {
      if (value === null || !valuesOf(wanted).has(String(value))) {
        return false;
      }

      continue;
    }

    if (wanted instanceof NotEqualOrNull) {
      if (value === wanted.value) {
        return false;
      }

      continue;
    }

    if (wanted instanceof IsNull) {
      if (value !== null && value !== undefined) {
        return false;
      }

      continue;
    }

    if (wanted instanceof NotNull) {
      if (value === null || value === undefined) {
        return false;
      }

      continue;
    }

    if (wanted instanceof GreaterThan) {
      if (
        !(value instanceof Date) ||
        value.getTime() <= (wanted.value as Date).getTime()
      ) {
        return false;
      }

      continue;
    }

    if (
      typeof wanted === "string" ||
      typeof wanted === "boolean" ||
      typeof wanted === "number"
    ) {
      if (value !== wanted) {
        return false;
      }

      continue;
    }

    throw new Error(`This test does not know the filter on ${field}.`);
  }

  return true;
}

function rowsOf(table: string): Array<Row> {
  switch (table) {
    case "CloudResource":
      return project.environments;
    case "CloudResourceInstance":
      return project.instances;
    case "CloudApp":
      return project.apps;
    default:
      return project.revisions;
  }
}

function count(table: string, query: Row): number {
  return rowsOf(table).filter((row: Row): boolean => {
    return matches(row, query);
  }).length;
}

// GROUP BY as Postgres groups: by each value, NULL its own group, largest first.
function countByGroup(query: Row, groupBy: Array<string>): CountByGroupResult {
  const groups: Map<string, CountByGroupRow> = new Map<
    string,
    CountByGroupRow
  >();

  for (const row of project.environments) {
    if (!matches(row, query)) {
      continue;
    }

    const values: Record<string, CountByGroupValue> = {};

    for (const column of groupBy) {
      values[column] = (row[column] as CountByGroupValue) ?? null;
    }

    const key: string = JSON.stringify(values);
    const group: CountByGroupRow = groups.get(key) || { values, count: 0 };

    group.count += 1;
    groups.set(key, group);
  }

  const sorted: Array<CountByGroupRow> = Array.from(groups.values()).sort(
    (a: CountByGroupRow, b: CountByGroupRow): number => {
      return b.count - a.count;
    },
  );

  return {
    groups: sorted.slice(0, COUNT_BY_GROUP_MAX_GROUPS),
    hasMore: sorted.length > COUNT_BY_GROUP_MAX_GROUPS,
  };
}

// Every service the summary reads, answered from the project.
function standInForTheServices(): void {
  const counter: (
    table: string,
  ) => (data: {
    query: Row;
    props: DatabaseCommonInteractionProps;
    useReadReplica?: boolean | undefined;
  }) => Promise<PositiveNumber> = (table: string) => {
    return async (data: {
      query: Row;
      props: DatabaseCommonInteractionProps;
      useReadReplica?: boolean | undefined;
    }): Promise<PositiveNumber> => {
      reads.push({
        table,
        kind: "count",
        query: data.query,
        props: data.props,
        useReadReplica: data.useReadReplica,
      });

      return new PositiveNumber(count(table, data.query));
    };
  };

  jest
    .spyOn(CloudResourceService, "countByGroup")
    .mockImplementation((async (data: {
      query: Row;
      groupBy: Array<string>;
      props: DatabaseCommonInteractionProps;
      useReadReplica?: boolean | undefined;
    }): Promise<CountByGroupResult> => {
      reads.push({
        table: "CloudResource",
        kind: "countByGroup",
        query: data.query,
        groupBy: data.groupBy,
        props: data.props,
        useReadReplica: data.useReadReplica,
      });

      return countByGroup(data.query, data.groupBy);
    }) as never);
  jest
    .spyOn(CloudResourceService, "countBy")
    .mockImplementation(counter("CloudResource") as never);
  jest
    .spyOn(CloudResourceInstanceService, "countBy")
    .mockImplementation(counter("CloudResourceInstance") as never);
  jest
    .spyOn(CloudAppService, "countBy")
    .mockImplementation(counter("CloudApp") as never);
  jest
    .spyOn(CloudAppRevisionService, "countBy")
    .mockImplementation(counter("CloudAppRevision") as never);
}

// What the strip means, worked out row by row: what the summary must say.
function expectedSummary(made: Project): AppPlatformsSummary {
  const liveSince: number = NOW.getTime() - 15 * MINUTE_MS;
  const deploysSince: number = NOW.getTime() - 24 * HOUR_MS;
  const environments: Array<Row> = made.environments.filter(
    (environment: Row): boolean => {
      return (
        environment["cloudResourceKind"] === "environment" &&
        environment["isArchived"] === false
      );
    },
  );
  const environmentIds: Set<string> = new Set<string>(
    environments.map((environment: Row): string => {
      return environment["_id"] as string;
    }),
  );
  const statusOf: (environment: Row) => CloudEnvironmentStatus = (
    environment: Row,
  ): CloudEnvironmentStatus => {
    return getCloudEnvironmentStatus({
      otelCollectorStatus: environment["otelCollectorStatus"] as string | null,
      lastSeenAt: environment["lastSeenAt"] as Date | null,
    });
  };
  const ofStatus: (status: CloudEnvironmentStatus) => number = (
    status: CloudEnvironmentStatus,
  ): number => {
    return environments.filter((environment: Row): boolean => {
      return statusOf(environment) === status;
    }).length;
  };
  const ofProvider: (provider: string) => number = (
    provider: string,
  ): number => {
    return environments.filter((environment: Row): boolean => {
      return environment["cloudProvider"] === provider;
    }).length;
  };
  const apps: Array<Row> = made.apps.filter((app: Row): boolean => {
    return environmentIds.has(app["cloudResourceId"] as string);
  });
  const isAfter: (value: unknown, since: number) => boolean = (
    value: unknown,
    since: number,
  ): boolean => {
    return value instanceof Date && value.getTime() > since;
  };

  return {
    liveWindowMinutes: 15,
    deploysWindowHours: 24,
    environments: environments.length,
    connectedEnvironments: ofStatus(CloudEnvironmentStatus.Connected),
    waitingEnvironments: ofStatus(CloudEnvironmentStatus.Waiting),
    disconnectedEnvironments: ofStatus(CloudEnvironmentStatus.Disconnected),
    environmentsByProvider: {
      aws: ofProvider("aws"),
      gcp: ofProvider("gcp"),
      azure: ofProvider("azure"),
    },
    liveInstances: made.instances.filter((instance: Row): boolean => {
      return isAfter(instance["lastSeenAt"], liveSince);
    }).length,
    apps: apps.length,
    runningApps: apps.filter((app: Row): boolean => {
      return isAfter(app["lastSeenAt"], liveSince);
    }).length,
    deploys: made.revisions.filter((revision: Row): boolean => {
      return (
        environmentIds.has(revision["cloudResourceId"] as string) &&
        revision["previousRevision"] !== null &&
        isAfter(revision["firstSeenAt"], deploysSince)
      );
    }).length,
  };
}

// Every query operator, however deep it sits.
function operatorsIn(value: unknown): Array<unknown> {
  if (value instanceof QueryOperator) {
    return [value];
  }

  if (!value || typeof value !== "object" || value instanceof Date) {
    return [];
  }

  return Object.values(value as Row).flatMap(operatorsIn);
}

let props: DatabaseCommonInteractionProps;

async function readSummary(): Promise<AppPlatformsSummary> {
  return await AppPlatformsSummaryReader.read({
    props,
    windows: { liveWindowMinutes: 15, deploysWindowHours: 24 },
    now: NOW,
  });
}

beforeEach(() => {
  reads = [];
  props = {
    tenantId: PROJECT_ID,
    userId: ObjectID.generate(),
    userType: UserType.User,
  };
  useProject({ environments: [], instances: [], apps: [], revisions: [] });
  jest.spyOn(ReadReplicaRouting, "hasReadReplica").mockReturnValue(false);
  standInForTheServices();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a project past the 10,000 environments the strip could read", () => {
  test("is summed whole: every environment, app, running app and deploy", async () => {
    const made: Project = makeProject({ environments: 12_437, seed: 12437 });
    useProject(made);

    const expected: AppPlatformsSummary = expectedSummary(made);

    // The project is past the cap, and every tile has something to count.
    expect(expected.environments).toBeGreaterThan(10_000);
    expect(expected.connectedEnvironments).toBeGreaterThan(0);
    expect(expected.waitingEnvironments).toBeGreaterThan(0);
    expect(expected.disconnectedEnvironments).toBeGreaterThan(0);
    expect(expected.runningApps).toBeGreaterThan(0);
    expect(expected.runningApps).toBeLessThan(expected.apps);
    expect(expected.deploys).toBeGreaterThan(0);

    expect(await readSummary()).toEqual(expected);

    // Six reads, side by side; never an id of an environment among them.
    expect(reads).toHaveLength(6);
    for (const read of reads) {
      expect(
        operatorsIn(read.query).filter((operator: unknown): boolean => {
          return operator instanceof Includes;
        }),
      ).toEqual([]);
    }
  });

  /*
   * What the strip counted before: the apps, running apps and deploys of
   * the environments whose ids it read - the first 10,000 - and nothing of
   * the rest, with nothing said.
   */
  test("where the old reads counted only the first 10,000 environments' apps", async () => {
    const made: Project = makeProject({ environments: 12_437, seed: 12437 });
    useProject(made);

    const firstIds: Includes = new Includes(
      made.environments
        .filter((environment: Row): boolean => {
          return (
            environment["cloudResourceKind"] === "environment" &&
            environment["isArchived"] === false
          );
        })
        .slice(0, 10_000)
        .map((environment: Row): string => {
          return environment["_id"] as string;
        }),
    );
    const before: number = count("CloudApp", { cloudResourceId: firstIds });
    const deploysBefore: number = count("CloudAppRevision", {
      cloudResourceId: firstIds,
      firstSeenAt: new GreaterThan<Date>(
        new Date(NOW.getTime() - 24 * HOUR_MS),
      ),
      previousRevision: new NotNull(),
    });

    const summary: AppPlatformsSummary = await readSummary();

    expect(before).toBeLessThan(summary.apps);
    expect(deploysBefore).toBeLessThan(summary.deploys);
    expect(summary).toEqual(expectedSummary(made));
  });

  test.each([1, 7, 42])(
    "is summed whole for another project too (seed %p)",
    async (seed: number) => {
      const made: Project = makeProject({ environments: 2_500, seed });
      useProject(made);

      expect(await readSummary()).toEqual(expectedSummary(made));
    },
  );

  test("a project with no environment is all none, each cloud named", async () => {
    expect(await readSummary()).toEqual({
      liveWindowMinutes: 15,
      deploysWindowHours: 24,
      environments: 0,
      connectedEnvironments: 0,
      waitingEnvironments: 0,
      disconnectedEnvironments: 0,
      environmentsByProvider: { aws: 0, gcp: 0, azure: 0 },
      liveInstances: 0,
      apps: 0,
      runningApps: 0,
      deploys: 0,
    });
  });
});

describe("the reads it makes", () => {
  test("six reads, each with the caller's own props, in the windows asked", async () => {
    await AppPlatformsSummaryReader.read({
      props,
      windows: { liveWindowMinutes: 60, deploysWindowHours: 168 },
      now: NOW,
    });

    const environments: Row = {
      isArchived: false,
      cloudResourceKind: "environment",
    };
    const hourAgo: Date = new Date(NOW.getTime() - HOUR_MS);
    const weekAgo: Date = new Date(NOW.getTime() - 168 * HOUR_MS);

    // Strictly: to toEqual, an IsNull is a NotNull - neither holds a value.
    expect(
      reads.map((read: Read): Row => {
        return {
          table: read.table,
          kind: read.kind,
          query: read.query,
          ...(read.groupBy ? { groupBy: read.groupBy } : {}),
        };
      }),
    ).toStrictEqual([
      {
        table: "CloudResource",
        kind: "countByGroup",
        query: environments,
        groupBy: ["cloudProvider", "otelCollectorStatus"],
      },
      // Never heard from, by the rule All Environments' Status reads.
      {
        table: "CloudResource",
        kind: "count",
        query: {
          ...environments,
          otelCollectorStatus: new NotEqualOrNull("connected"),
          lastSeenAt: new IsNull(),
        },
      },
      {
        table: "CloudResourceInstance",
        kind: "count",
        query: { lastSeenAt: new GreaterThan<Date>(hourAgo) },
      },
      // The apps through the environment they run in, archived ones left out.
      {
        table: "CloudApp",
        kind: "count",
        query: { cloudResource: environments },
      },
      {
        table: "CloudApp",
        kind: "count",
        query: {
          cloudResource: environments,
          lastSeenAt: new GreaterThan<Date>(hourAgo),
        },
      },
      // A deploy names the revision it replaced.
      {
        table: "CloudAppRevision",
        kind: "count",
        query: {
          cloudResource: environments,
          firstSeenAt: new GreaterThan<Date>(weekAgo),
          previousRevision: new NotNull(),
        },
      },
    ]);

    for (const read of reads) {
      expect(read.props).toBe(props);
      expect(read.useReadReplica).toBeUndefined();
    }

    expect(APP_PLATFORMS_ENVIRONMENT_GROUP_BY).toEqual([
      "cloudProvider",
      "otelCollectorStatus",
    ]);
  });

  test("each read gets a query of its own, so one read's changes never reach another", async () => {
    await readSummary();

    // The environments' filter of each read but the instances', which has none.
    const environmentQueries: Array<unknown> = reads
      .filter((read: Read): boolean => {
        return read.table !== "CloudResourceInstance";
      })
      .map((read: Read): unknown => {
        return read.table === "CloudResource"
          ? read.query
          : read.query["cloudResource"];
      });

    expect(environmentQueries).toHaveLength(5);
    expect(new Set(environmentQueries).size).toBe(environmentQueries.length);
  });

  test("ends its windows now, unless it is told when", async () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);

    await AppPlatformsSummaryReader.read({
      props,
      windows: { liveWindowMinutes: 15, deploysWindowHours: 24 },
    });

    const instances: Read = reads.find((read: Read): boolean => {
      return read.table === "CloudResourceInstance";
    })!;

    expect(instances.query["lastSeenAt"]).toEqual(
      new GreaterThan<Date>(new Date(NOW.getTime() - 15 * MINUTE_MS)),
    );
  });

  test("reads a table from the read replica where it may serve the caller, and no other", async () => {
    jest.spyOn(ReadReplicaRouting, "hasReadReplica").mockReturnValue(true);
    const mayRead: SpyInstance<typeof ReadReplicaRouting.mayReadFromReplica> =
      jest
        .spyOn(ReadReplicaRouting, "mayReadFromReplica")
        .mockImplementation(
          async (data: {
            props: DatabaseCommonInteractionProps | undefined;
            tableName: string;
          }): Promise<boolean> => {
            // The caller just wrote an app: its apps are read from the primary.
            return data.tableName !== "CloudApp";
          },
        );

    await readSummary();

    expect(
      mayRead.mock.calls
        .map((call: Array<unknown>): string => {
          return (call[0] as { tableName: string }).tableName;
        })
        .sort(),
    ).toEqual([
      "CloudApp",
      "CloudAppRevision",
      "CloudResource",
      "CloudResourceInstance",
    ]);
    for (const call of mayRead.mock.calls) {
      expect((call[0] as { props: unknown }).props).toBe(props);
    }

    expect(
      reads.map((read: Read): [string, boolean] => {
        return [read.table, read.useReadReplica === true];
      }),
    ).toEqual([
      ["CloudResource", true],
      ["CloudResource", true],
      ["CloudResourceInstance", true],
      ["CloudApp", false],
      ["CloudApp", false],
      ["CloudAppRevision", true],
    ]);
  });

  test("a read that fails fails the summary: the strip draws nothing rather than a guess", async () => {
    jest
      .spyOn(CloudAppRevisionService, "countBy")
      .mockRejectedValue(
        new Error("You do not have permission to read revisions."),
      );

    await expect(readSummary()).rejects.toThrow(
      "You do not have permission to read revisions.",
    );
  });

  test("a running app is never counted past the apps, read a moment apart", async () => {
    jest.spyOn(CloudAppService, "countBy").mockImplementation((async (data: {
      query: Row;
    }): Promise<PositiveNumber> => {
      return new PositiveNumber(data.query["lastSeenAt"] ? 9 : 8);
    }) as never);

    const summary: AppPlatformsSummary = await readSummary();

    expect(summary.apps).toBe(8);
    expect(summary.runningApps).toBe(8);
  });
});

/*
 * More pairs of cloud and status than a grouped count answers: only a
 * store of strange clouds holds so many, and then each number is counted
 * on its own, as the strip counted them - never the largest groups alone.
 */
describe("past the groups one grouped count answers", () => {
  test("counts the environments, the connected ones and each cloud's on their own", async () => {
    // A cloud of its own for most: over 1,100 pairs of cloud and status.
    const strange: Array<Row> = Array.from(
      { length: 2 * COUNT_BY_GROUP_MAX_GROUPS },
      (_: unknown, n: number): Row => {
        return {
          _id: idOf(5, n),
          cloudResourceKind: "environment",
          isArchived: false,
          cloudProvider:
            n % 3 === 0 ? "aws" : n % 7 === 1 ? "gcp" : `cloud-${n}`,
          otelCollectorStatus: n % 2 === 0 ? "connected" : null,
          lastSeenAt: n % 4 === 1 ? null : NOW,
        };
      },
    );
    useProject({
      environments: strange,
      instances: [],
      apps: [],
      revisions: [],
    });

    const summary: AppPlatformsSummary = await readSummary();

    expect(summary).toMatchObject(
      (({
        environments,
        connectedEnvironments,
        waitingEnvironments,
        disconnectedEnvironments,
        environmentsByProvider,
      }: AppPlatformsSummary): Partial<AppPlatformsSummary> => {
        return {
          environments,
          connectedEnvironments,
          waitingEnvironments,
          disconnectedEnvironments,
          environmentsByProvider,
        };
      })(
        expectedSummary({
          environments: strange,
          instances: [],
          apps: [],
          revisions: [],
        }),
      ),
    );
    expect(countByGroup({}, APP_PLATFORMS_ENVIRONMENT_GROUP_BY).hasMore).toBe(
      true,
    );
    expect(summary.environments).toBe(2 * COUNT_BY_GROUP_MAX_GROUPS);
    expect(summary.environmentsByProvider["aws"]).toBeGreaterThan(0);
    expect(summary.environmentsByProvider["gcp"]).toBeGreaterThan(0);

    // The grouped count, the waiting, then the total, connected and a count a cloud.
    const environmentReads: Array<Read> = reads.filter(
      (read: Read): boolean => {
        return read.table === "CloudResource";
      },
    );

    expect(
      environmentReads.map((read: Read): string => {
        return read.kind;
      }),
    ).toEqual([
      "countByGroup",
      "count",
      "count",
      "count",
      "count",
      "count",
      "count",
    ]);
    expect(
      environmentReads.slice(2).map((read: Read): Row => {
        return read.query;
      }),
    ).toEqual([
      { isArchived: false, cloudResourceKind: "environment" },
      {
        isArchived: false,
        cloudResourceKind: "environment",
        otelCollectorStatus: "connected",
      },
      {
        isArchived: false,
        cloudResourceKind: "environment",
        cloudProvider: "aws",
      },
      {
        isArchived: false,
        cloudResourceKind: "environment",
        cloudProvider: "gcp",
      },
      {
        isArchived: false,
        cloudResourceKind: "environment",
        cloudProvider: "azure",
      },
    ]);
  });
});
