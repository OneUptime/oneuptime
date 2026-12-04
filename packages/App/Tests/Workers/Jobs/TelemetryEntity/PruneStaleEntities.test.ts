import EntitySource from "Common/Types/Telemetry/EntitySource";
import EntityType from "Common/Types/Telemetry/EntityType";
import {
  INVENTORY_ENTITY_TYPES,
  isNonInventoryItemType,
  MANUAL_ENTITY_TYPES,
} from "Common/Types/Telemetry/EntityTypeGroups";

/*
 * InventoryItem:PruneStaleEntities hard-deletes registry rows whose
 * `lastSeenAt` has aged past their type's TTL. That is a sound staleness
 * test for exactly one kind of row — the ones ingest re-bumps every reconcile
 * window. Manually created CIs and inventory-mirrored rows have no such
 * heartbeat: their `lastSeenAt` is frozen at creation, so every one of them
 * crosses any TTL simply by existing long enough.
 *
 * Without the `source` predicate on the delete, this cron silently deletes
 * every CI a user ever registered, roughly a day after they registered it,
 * with no error anywhere. These tests drive a full tick and assert the
 * predicate is present on every delete the job issues.
 *
 * The job registers itself via RunCron at import time and exports nothing, so
 * the Cron util is mocked to capture the handler — the same recorder the
 * other App/Tests/Workers/Jobs suites use.
 */

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

interface CronOptions {
  schedule: string;
  runOnStartup: boolean;
  timeoutInMS?: number;
}

const mockCapturedJobs: Record<string, CronHandler> = {};
const mockCapturedOptions: Record<string, CronOptions> = {};

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
        mockCapturedOptions[jobName] = options as CronOptions;
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/InventoryItemService", () => {
  return {
    __esModule: true,
    default: {
      hardDeleteBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/InventoryItemRelationshipService", () => {
  return {
    __esModule: true,
    default: {
      hardDeleteBy: jest.fn(),
    },
  };
});

import InventoryItemService from "Common/Server/Services/InventoryItemService";
import InventoryItemRelationshipService from "Common/Server/Services/InventoryItemRelationshipService";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import JobDeadline, {
  JOB_DEADLINE_GRACE_MS,
} from "Common/Server/Utils/JobDeadline";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import { EVERY_THREE_HOURS } from "Common/Utils/CronTime";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import Query from "Common/Server/Types/Database/Query";
import {
  COARSE_LAST_SEEN_STEP_IN_MS,
  getStaleEntitiesQuery,
  getStaleRelationshipsQuery,
} from "Common/Server/Utils/Telemetry/InventoryLastSeen";
import { type FindOperator } from "Common/Server/Types/Database/QueryHelper";

// Imported for its side effect too: RunCron (mocked above) records the handler.
import { PRUNE_STALE_ENTITIES_TIME_LIMIT_MS } from "../../../../FeatureSet/Workers/Jobs/TelemetryEntity/PruneStaleEntities";

const JOB_NAME: string = "TelemetryEntity:PruneStaleEntities";

interface DeleteCall {
  query: {
    entityType?: EntityType;
    source?: EntitySource;
    coarseLastSeenAt?: unknown;
    lastSeenAt?: unknown;
  };
}

const entityMock: { hardDeleteBy: jest.Mock } =
  InventoryItemService as unknown as { hardDeleteBy: jest.Mock };
const relationshipMock: { hardDeleteBy: jest.Mock } =
  InventoryItemRelationshipService as unknown as { hardDeleteBy: jest.Mock };

function entityDeleteCalls(): Array<DeleteCall> {
  return entityMock.hardDeleteBy.mock.calls.map((call: Array<unknown>) => {
    return call[0] as DeleteCall;
  });
}

function relationshipDeleteCalls(): Array<DeleteCall> {
  return relationshipMock.hardDeleteBy.mock.calls.map(
    (call: Array<unknown>) => {
      return call[0] as DeleteCall;
    },
  );
}

async function runTick(): Promise<void> {
  const handler: CronHandler | undefined = mockCapturedJobs[JOB_NAME];
  if (!handler) {
    throw new Error(`Cron handler ${JOB_NAME} was not registered`);
  }
  await handler();
}

beforeEach(() => {
  jest.clearAllMocks();
  /*
   * Zero deleted rows ends each batching loop after one pass, so a tick
   * issues exactly one delete per swept type.
   */
  entityMock.hardDeleteBy.mockResolvedValue(0);
  relationshipMock.hardDeleteBy.mockResolvedValue(0);
});

describe("the cron registers itself", () => {
  test("under its documented name", () => {
    expect(mockCapturedJobs[JOB_NAME]).toBeDefined();
  });
});

describe("entity pruning is scoped to discovered rows", () => {
  test("every delete carries source = discovered", async () => {
    await runTick();

    const calls: Array<DeleteCall> = entityDeleteCalls();
    expect(calls.length).toBeGreaterThan(0);

    for (const call of calls) {
      expect(call.query.source).toBe(EntitySource.Discovered);
    }
  });

  test("no delete is issued without a source predicate", async () => {
    await runTick();

    for (const call of entityDeleteCalls()) {
      expect(call.query.source).toBeDefined();
    }
  });

  test("every delete is also bounded by a lastSeenAt cutoff", async () => {
    await runTick();

    for (const call of entityDeleteCalls()) {
      expect(call.query.lastSeenAt).toBeDefined();
    }
  });

  test("no manually creatable type is ever swept", async () => {
    await runTick();

    const swept: Array<EntityType | undefined> = entityDeleteCalls().map(
      (call: DeleteCall) => {
        return call.query.entityType;
      },
    );

    for (const entityType of MANUAL_ENTITY_TYPES) {
      expect(swept).not.toContain(entityType);
    }
  });

  test("no inventory-mirrored type is ever swept", async () => {
    await runTick();

    const swept: Array<EntityType | undefined> = entityDeleteCalls().map(
      (call: DeleteCall) => {
        return call.query.entityType;
      },
    );

    for (const entityType of INVENTORY_ENTITY_TYPES) {
      expect(swept).not.toContain(entityType);
    }
  });

  test("database.server is never swept: it is membership-only", async () => {
    /*
     * Its keys only ride along on signals so the Databases product can scope
     * telemetry; no registry row of the type is ever written, so a TTL would
     * only be a sweep over nothing.
     */
    await runTick();

    const swept: Array<EntityType | undefined> = entityDeleteCalls().map(
      (call: DeleteCall) => {
        return call.query.entityType;
      },
    );

    expect(swept).not.toContain(EntityType.DatabaseServer);
  });

  test("message.queue is never swept: it is membership-only", async () => {
    /*
     * Like database.server, its keys only ride along on signals, for the
     * Queues product; the MessageQueue table, not the registry, holds the
     * row, so there is nothing of the type to reap.
     */
    await runTick();

    const swept: Array<EntityType | undefined> = entityDeleteCalls().map(
      (call: DeleteCall) => {
        return call.query.entityType;
      },
    );

    expect(swept).not.toContain(EntityType.MessageQueue);
  });

  test("every swept type is one with a telemetry heartbeat", async () => {
    /*
     * The belt to the source predicate's braces: even if the predicate were
     * dropped, a type nothing re-bumps must not appear in the TTL map.
     */
    await runTick();

    for (const call of entityDeleteCalls()) {
      expect(isNonInventoryItemType(call.query.entityType!)).toBe(false);
    }
  });

  test("still sweeps the high-churn telemetry types it exists for", async () => {
    await runTick();

    const swept: Array<EntityType | undefined> = entityDeleteCalls().map(
      (call: DeleteCall) => {
        return call.query.entityType;
      },
    );

    expect(swept).toContain(EntityType.KubernetesPod);
    expect(swept).toContain(EntityType.Service);
    expect(swept).toContain(EntityType.Host);
  });

  test("every telemetry-discovered type the resolvers can emit is swept", async () => {
    /*
     * A type that ingest promotes but this map omits is unreachable by the
     * sweep, so a row of that type lives forever — including one left behind
     * by an identity change, which is exactly the shape of a duplicate that
     * never goes away. `docker.swarm.cluster` was missed this way when the
     * Docker Swarm types were added after the map.
     *
     * The list is the promoted types a heuristic resolver can actually derive
     * from resource attributes. The other three Docker Swarm types are
     * declared but never resolved from a resource (their inventory arrives as
     * JSON-line logs), so they mint no discovered rows and need no TTL.
     */
    await runTick();

    const swept: Array<EntityType | undefined> = entityDeleteCalls().map(
      (call: DeleteCall) => {
        return call.query.entityType;
      },
    );

    for (const entityType of [
      EntityType.Service,
      EntityType.ServiceInstance,
      EntityType.Host,
      EntityType.Container,
      EntityType.Process,
      EntityType.KubernetesCluster,
      EntityType.KubernetesNamespace,
      EntityType.KubernetesNode,
      EntityType.KubernetesPod,
      EntityType.KubernetesDeployment,
      EntityType.ProxmoxCluster,
      EntityType.ProxmoxNode,
      EntityType.ProxmoxGuest,
      EntityType.CephCluster,
      EntityType.StorageArray,
      EntityType.DockerSwarmCluster,
      EntityType.TelemetrySdk,
      EntityType.VMwareVCenter,
      EntityType.VMwareCluster,
      EntityType.VMwareHost,
      EntityType.VMwareVirtualMachine,
      EntityType.VMwareDatastore,
      EntityType.XcpNgPool,
    ]) {
      expect(swept).toContain(entityType);
    }
  });
});

describe("relationship pruning is scoped to discovered edges", () => {
  test("the edge delete carries source = discovered", async () => {
    await runTick();

    const calls: Array<DeleteCall> = relationshipDeleteCalls();
    expect(calls.length).toBeGreaterThan(0);

    for (const call of calls) {
      expect(call.query.source).toBe(EntitySource.Discovered);
    }
  });

  test("a hand-drawn edge therefore survives the sweep", async () => {
    /*
     * Manual edges are the only way to connect a manual CI to anything, and
     * nothing re-bumps them either.
     */
    await runTick();

    for (const call of relationshipDeleteCalls()) {
      expect(call.query.source).not.toBe(EntitySource.Manual);
    }
  });
});

/*
 * Each delete finds its rows by the index of coarseLastSeenAt - lastSeenAt a
 * day at a time - of discovered rows, and decides by lastSeenAt (#12217).
 * The query is InventoryLastSeen's; InventoryLastSeenWritesPostgres runs it.
 */
describe("each delete narrows by the coarse copy, and decides by lastSeenAt", () => {
  // The value a QueryHelper.lessThan compares with.
  function cutoffOf(operator: unknown): Date {
    const parameters: Record<string, unknown> =
      (operator as FindOperator<unknown>).objectLiteralParameters || {};
    const values: Array<unknown> = Object.values(parameters);
    expect(values).toHaveLength(1);
    return values[0] as Date;
  }

  function sqlOf(operator: unknown): string {
    return (operator as FindOperator<unknown>).getSql!("column");
  }

  test("every delete, of items and of edges, is bounded by coarseLastSeenAt and lastSeenAt before one cutoff", async () => {
    await runTick();

    const calls: Array<DeleteCall> = [
      ...entityDeleteCalls(),
      ...relationshipDeleteCalls(),
    ];
    expect(calls.length).toBeGreaterThan(1);

    for (const call of calls) {
      expect(sqlOf(call.query.coarseLastSeenAt)).toMatch(/^\(column < :\w+\)$/);
      expect(sqlOf(call.query.lastSeenAt)).toMatch(/^\(column < :\w+\)$/);
      expect(cutoffOf(call.query.coarseLastSeenAt)).toEqual(
        cutoffOf(call.query.lastSeenAt),
      );
    }
  });

  test("is InventoryLastSeen's query for its type, or for the edges", async () => {
    await runTick();

    for (const call of entityDeleteCalls()) {
      const expected: Query<InventoryItem> = getStaleEntitiesQuery({
        entityType: call.query.entityType!,
        seenBefore: cutoffOf(call.query.lastSeenAt),
      });
      expect(Object.keys(call.query).sort()).toEqual(
        Object.keys(expected).sort(),
      );
      expect(call.query.source).toBe(expected.source);
    }
    for (const call of relationshipDeleteCalls()) {
      expect(Object.keys(call.query).sort()).toEqual(
        Object.keys(
          getStaleRelationshipsQuery({ seenBefore: new Date() }),
        ).sort(),
      );
    }
  });

  test("every time to live is a day or more, so the coarse copy narrows a sweep to its due rows and the few a day's step leaves behind", async () => {
    const tickAt: number = Date.now();
    await runTick();

    for (const call of [...entityDeleteCalls(), ...relationshipDeleteCalls()]) {
      expect(
        tickAt - cutoffOf(call.query.lastSeenAt).getTime(),
      ).toBeGreaterThanOrEqual(COARSE_LAST_SEEN_STEP_IN_MS - 60 * 1000);
    }
    // The edges' is the longest entity time to live: 30 days.
    for (const call of relationshipDeleteCalls()) {
      expect(
        Math.round(
          (tickAt - cutoffOf(call.query.lastSeenAt).getTime()) /
            COARSE_LAST_SEEN_STEP_IN_MS,
        ),
      ).toBe(30);
    }
  });
});

describe("resilience", () => {
  test("a failure pruning one type does not stop the others", async () => {
    entityMock.hardDeleteBy.mockRejectedValueOnce(new Error("db down"));

    await expect(runTick()).resolves.toBeUndefined();

    // The first type threw; the remaining types were still attempted.
    expect(entityMock.hardDeleteBy.mock.calls.length).toBeGreaterThan(1);
  });

  test("a failure pruning entities does not stop edge pruning", async () => {
    entityMock.hardDeleteBy.mockRejectedValue(new Error("db down"));

    await runTick();

    expect(relationshipMock.hardDeleteBy).toHaveBeenCalled();
  });

  test("the tick keeps deleting while rows are still being returned", async () => {
    /*
     * The batching loop must continue past a full batch, or a large stale
     * backlog would only ever shrink by one batch per three hours.
     */
    entityMock.hardDeleteBy.mockResolvedValueOnce(500);
    entityMock.hardDeleteBy.mockResolvedValue(0);

    await runTick();

    // The type swept first had the full batch, and was deleted from again.
    const firstType: EntityType | undefined =
      entityDeleteCalls()[0]!.query.entityType;
    const firstTypeCalls: Array<DeleteCall> = entityDeleteCalls().filter(
      (call: DeleteCall) => {
        return call.query.entityType === firstType;
      },
    );

    expect(firstTypeCalls.length).toBeGreaterThanOrEqual(2);
  });
});

/*
 * The run stops at its deadline (#12154). It used to have the 5-minute
 * default limit and no deadline: past it, the run was failed while its
 * deletes went on, as long as the backlog lasted. Now no batch is started
 * once the deadline has passed, and the next run starts with the sweep
 * after the one this run started last. Where the last run was is kept in
 * Valkey: here, in a map.
 */
describe("the run stops at its deadline", () => {
  const THREE_HOURS_IN_MS: number = 3 * 60 * 60 * 1000;

  let cursors: Map<string, string>;
  let spies: Array<{ mockRestore: () => void }>;
  // Each delete, in the order issued: its entity type, or "edges".
  let deletes: Array<string>;

  beforeEach(() => {
    cursors = new Map<string, string>();
    deletes = [];
    spies = [
      jest
        .spyOn(GlobalCache, "getString")
        .mockImplementation(
          async (_namespace: string, key: string): Promise<string | null> => {
            return cursors.get(key) || null;
          },
        ),
      jest
        .spyOn(GlobalCache, "setString")
        .mockImplementation(
          async (_namespace: string, key: string, value: string) => {
            cursors.set(key, value);
          },
        ),
    ];
    entityMock.hardDeleteBy.mockImplementation(async (args: DeleteCall) => {
      deletes.push(String(args.query.entityType));
      return 0;
    });
    relationshipMock.hardDeleteBy.mockImplementation(async () => {
      deletes.push("edges");
      return 0;
    });
  });

  afterEach(() => {
    for (const spy of spies) {
      spy.mockRestore();
    }
  });

  test("has a time limit well inside the three hours between runs", () => {
    expect(mockCapturedOptions[JOB_NAME]).toEqual({
      schedule: EVERY_THREE_HOURS,
      runOnStartup: false,
      timeoutInMS: PRUNE_STALE_ENTITIES_TIME_LIMIT_MS,
    });
    expect(
      PRUNE_STALE_ENTITIES_TIME_LIMIT_MS + JOB_DEADLINE_GRACE_MS,
    ).toBeLessThan(THREE_HOURS_IN_MS);
  });

  test("starts no delete once its deadline has passed", async () => {
    const deadline: JobDeadline = new JobDeadline();
    deadline.end();

    await mockCapturedJobs[JOB_NAME]!(deadline);

    expect(deletes).toEqual([]);
  });

  test("stops in the middle of a backlog at the deadline, and the next run starts with the next sweep", async () => {
    const deadline: JobDeadline = new JobDeadline();
    let batches: number = 0;

    // Every sweep has a backlog that never ends; the third batch is the last.
    entityMock.hardDeleteBy.mockImplementation(async (args: DeleteCall) => {
      deletes.push(String(args.query.entityType));
      batches++;

      if (batches === 3) {
        deadline.end();
      }

      return LIMIT_MAX;
    });
    relationshipMock.hardDeleteBy.mockImplementation(async () => {
      deletes.push("edges");
      batches++;

      if (batches === 3) {
        deadline.end();
      }

      return LIMIT_MAX;
    });

    await mockCapturedJobs[JOB_NAME]!(deadline);

    // Three batches of the first sweep, and nothing after the deadline.
    expect(deletes.length).toBe(3);
    expect(new Set(deletes).size).toBe(1);

    const stoppedIn: string = deletes[0]!;

    deletes = [];
    entityMock.hardDeleteBy.mockImplementation(async (args: DeleteCall) => {
      deletes.push(String(args.query.entityType));
      return 0;
    });
    relationshipMock.hardDeleteBy.mockImplementation(async () => {
      deletes.push("edges");
      return 0;
    });

    await mockCapturedJobs[JOB_NAME]!(JobDeadline.none());

    // Every sweep once, the one the last run stopped in last.
    expect(deletes[deletes.length - 1]).toBe(stoppedIn);
    expect(new Set(deletes).size).toBe(deletes.length);
    expect(deletes).toContain("edges");
    expect(deletes).toContain(EntityType.KubernetesPod);
  });

  test("a run with no deadline sweeps every type and the edges", async () => {
    await mockCapturedJobs[JOB_NAME]!();

    expect(deletes).toContain("edges");
    expect(deletes).toContain(EntityType.KubernetesPod);
    expect(deletes).toContain(EntityType.Service);
  });
});
