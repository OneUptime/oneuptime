import GlobalCache, {
  CacheStringEntry,
} from "../../../Server/Infrastructure/GlobalCache";
import InMemoryTTLCache from "../../../Server/Infrastructure/InMemoryTTLCache";
import MetricTypeService from "../../../Server/Services/MetricTypeService";
import TelemetryUtil from "../../../Server/Utils/Telemetry/Telemetry";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import Service from "../../../Models/DatabaseModels/Service";
import Dictionary from "../../../Types/Dictionary";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Regression suite for the metric-catalog writer on the ingest hot path.
 *
 * `indexMetricNameServiceNameMap` reconciles one MetricType row per (project,
 * metric name). It runs once per distinct metric name per batch, and it was
 * the only per-batch Postgres writer in the pipeline with no fence, no cache
 * and no dedup of any kind. Two independent defects made it write on EVERY
 * batch, forever:
 *
 *  1. THE DIFF WAS STRUCTURALLY UNSATISFIABLE. Rows are created with
 *     `description || ""`, so the stored value is `""` when OTLP omits the
 *     field — but the incoming value for that same case is `undefined`,
 *     because protobuf omits unset scalars. `"" !== undefined` is true, so
 *     "has anything changed?" answered YES on every batch for every metric
 *     without a description or unit. The counter-semantics fields right below
 *     already had the correct `!== undefined` guard; description and unit were
 *     simply left behind.
 *
 *  2. THE WRITE SHIPPED THE WHOLE RELATION. `services` is an EntityArray, and
 *     its mere presence as a key routes DatabaseService to
 *     `getRepository().save()` — a real BEGIN/COMMIT that reloads the entity,
 *     bumps `version`, and DELETEs then re-INSERTs junction rows, holding the
 *     row's write lock across every round trip. It was the only multi-
 *     round-trip lock hold on the ingest path.
 *
 * Defect 2 was also silently LOSING DATA: save() deletes any association not
 * present in the array it is given, and each worker only knows the services in
 * its own batch. Two workers therefore deleted each other's associations and
 * re-inserted them next batch — permanent churn, with real service-to-metric
 * links missing from the UI in between.
 *
 * Everything external is mocked — no Postgres, no Redis.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const METRIC_TYPE_ID: ObjectID = ObjectID.generate();
const SERVICE_A: ObjectID = ObjectID.generate();
const SERVICE_B: ObjectID = ObjectID.generate();

type ScalarUpdate = { id: ObjectID; data: Record<string, unknown> };
type AttachCall = { metricTypeId: ObjectID; serviceIds: Array<ObjectID> };

let cache: Map<string, string>;
let scalarUpdates: Array<ScalarUpdate>;
let attachCalls: Array<AttachCall>;
let membershipReads: Array<Array<string>>;
let creates: Array<MetricType>;
let saveUpdates: Array<unknown>;
let existingRow: MetricType | null;

/** A stored row as findOneBy would return it. */
function storedRow(overrides?: Partial<MetricType>): MetricType {
  const row: MetricType = new MetricType();
  row.id = METRIC_TYPE_ID;
  row._id = METRIC_TYPE_ID.toString();
  row.name = "http.server.duration";
  // Created via `description || ""` — this is the value that is really stored.
  row.description = "";
  row.unit = "";
  row.services = [];
  return Object.assign(row, overrides || {});
}

/** The batch's view of a metric, as the ingest pipeline builds it. */
function incoming(overrides?: Partial<MetricType>): MetricType {
  const metric: MetricType = new MetricType();
  metric.services = [];
  return Object.assign(metric, overrides || {});
}

function serviceRef(id: ObjectID): Service {
  const service: Service = new Service();
  service.id = id;
  return service;
}

function batch(metric: MetricType): Dictionary<MetricType> {
  return { "http.server.duration": metric };
}

beforeEach(() => {
  TelemetryUtil.clearMetricTypeFenceL1CacheForTests();
  cache = new Map<string, string>();
  scalarUpdates = [];
  attachCalls = [];
  membershipReads = [];
  creates = [];
  saveUpdates = [];
  existingRow = storedRow();

  jest
    .spyOn(GlobalCache, "setStringIfChanged")
    .mockImplementation(
      async (namespace: string, key: string, value: string) => {
        const full: string = `${namespace}:${key}`;
        if (cache.get(full) === value) {
          return false;
        }
        cache.set(full, value);
        return true;
      },
    );

  jest
    .spyOn(GlobalCache, "setStringsIfChanged")
    .mockImplementation(
      async (
        namespace: string,
        entries: Array<{ key: string; value: string }>,
        options: { expiresInSeconds: number },
      ) => {
        if (entries.length === 1) {
          const only: { key: string; value: string } = entries[0]!;
          return [
            await GlobalCache.setStringIfChanged(
              namespace,
              only.key,
              only.value,
              options,
            ),
          ];
        }

        const results: Array<boolean> = [];
        for (const entry of entries) {
          const full: string = `${namespace}:${entry.key}`;
          if (cache.get(full) === entry.value) {
            results.push(false);
          } else {
            cache.set(full, entry.value);
            results.push(true);
          }
        }
        return results;
      },
    );

  jest
    .spyOn(GlobalCache, "deleteKey")
    .mockImplementation(async (namespace: string, key: string) => {
      cache.delete(`${namespace}:${key}`);
    });

  jest
    .spyOn(GlobalCache, "deleteKeys")
    .mockImplementation(async (namespace: string, keys: Array<string>) => {
      for (const key of keys) {
        cache.delete(`${namespace}:${key}`);
      }
    });

  jest.spyOn(MetricTypeService, "findOneBy").mockImplementation(async () => {
    return existingRow;
  });

  jest
    .spyOn(MetricTypeService, "updateColumnsByIdWithoutHooks")
    .mockImplementation(async (input: { id: ObjectID; data: unknown }) => {
      scalarUpdates.push({
        id: input.id,
        data: { ...(input.data as Record<string, unknown>) },
      });
    });

  jest
    .spyOn(MetricTypeService, "attachServices")
    .mockImplementation(
      async (input: {
        metricTypeId: ObjectID;
        serviceIds: Array<ObjectID>;
      }) => {
        attachCalls.push({
          metricTypeId: input.metricTypeId,
          serviceIds: [...input.serviceIds],
        });
      },
    );

  /*
   * The junction as the targeted read sees it: `existingRow.services` stands
   * in for the stored associations, and only the asked-about ids come back.
   */
  jest
    .spyOn(MetricTypeService, "findAttachedServiceIds")
    .mockImplementation(
      async (input: {
        metricTypeId: ObjectID;
        serviceIds: Array<ObjectID>;
      }) => {
        const asked: Array<string> = input.serviceIds.map((id: ObjectID) => {
          return id.toString();
        });
        membershipReads.push(asked);

        const stored: Set<string> = new Set<string>(
          (existingRow?.services || []).map((service: Service) => {
            return service.id!.toString();
          }),
        );

        return new Set<string>(
          asked.filter((id: string) => {
            return stored.has(id);
          }),
        );
      },
    );

  jest
    .spyOn(MetricTypeService, "create")
    .mockImplementation(async (input: { data: MetricType }) => {
      creates.push(input.data);
      return input.data;
    });

  /*
   * The transactional relation-writing path. Nothing on the ingest path may
   * reach it — if this records a call, the multi-round-trip lock hold is back.
   */
  jest
    .spyOn(MetricTypeService, "updateOneById")
    .mockImplementation(async (input: unknown) => {
      saveUpdates.push(input);
      return 1;
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the diff converges instead of re-firing every batch", () => {
  /*
   * The headline regression. A metric with no description and no unit — the
   * overwhelmingly common case — used to report a change on every single
   * batch, forever.
   */
  test("a metric with no description or unit writes nothing", async () => {
    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming()),
    });

    expect(scalarUpdates).toHaveLength(0);
    expect(attachCalls).toHaveLength(0);
    expect(saveUpdates).toHaveLength(0);
  });

  /*
   * The specific comparison that was wrong: stored `""` against incoming
   * `undefined`. Checked with the fence disabled so it is the DIFF being
   * tested, not the throttle in front of it.
   */
  test("stored empty-string against incoming undefined is not a change", async () => {
    jest.spyOn(GlobalCache, "setStringIfChanged").mockResolvedValue(true);

    for (let i: number = 0; i < 5; i++) {
      await TelemetryUtil.indexMetricNameServiceNameMap({
        projectId: PROJECT_ID,
        metricNameServiceNameMap: batch(incoming()),
      });
    }

    expect(scalarUpdates).toHaveLength(0);
  });

  test("an unchanged description is not a change", async () => {
    jest.spyOn(GlobalCache, "setStringIfChanged").mockResolvedValue(true);
    existingRow = storedRow({ description: "Duration", unit: "ms" });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(
        incoming({ description: "Duration", unit: "ms" }),
      ),
    });

    expect(scalarUpdates).toHaveLength(0);
  });

  test("a genuinely new description is written", async () => {
    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming({ description: "Duration" })),
    });

    expect(scalarUpdates).toHaveLength(1);
    expect(scalarUpdates[0]!.data["description"]).toBe("Duration");
  });

  /*
   * Absent means "this producer didn't say", not "clear it" — the same rule
   * the counter-semantics fields have always used. A producer that omits the
   * description must not wipe one another producer supplied, or the two flip-
   * flop the row forever.
   */
  test("an omitted description never clears a stored one", async () => {
    jest.spyOn(GlobalCache, "setStringIfChanged").mockResolvedValue(true);
    existingRow = storedRow({ description: "Duration", unit: "ms" });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming()),
    });

    expect(scalarUpdates).toHaveLength(0);
  });

  test("counter semantics still converge", async () => {
    jest.spyOn(GlobalCache, "setStringIfChanged").mockResolvedValue(true);
    existingRow = storedRow({ isMonotonic: true });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming({ isMonotonic: true })),
    });

    expect(scalarUpdates).toHaveLength(0);
  });

  test("a changed isMonotonic is written", async () => {
    existingRow = storedRow({ isMonotonic: false });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming({ isMonotonic: true })),
    });

    expect(scalarUpdates[0]!.data["isMonotonic"]).toBe(true);
  });
});

describe("the write never reopens the transactional relation path", () => {
  /*
   * `services` present as a key — even as an empty array — routes
   * DatabaseService to save(). The scalar write must therefore carry only
   * scalar columns.
   */
  test("a scalar-only change takes the single-statement path", async () => {
    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming({ description: "Duration" })),
    });

    expect(saveUpdates).toHaveLength(0);
    expect(scalarUpdates).toHaveLength(1);
  });

  test("the scalar write carries no `services` key at all", async () => {
    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming({ description: "Duration" })),
    });

    expect(Object.keys(scalarUpdates[0]!.data)).not.toContain("services");
  });

  test("the scalar write carries only the columns that changed", async () => {
    existingRow = storedRow({ description: "Duration" });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(
        incoming({ description: "Duration", unit: "ms" }),
      ),
    });

    expect(Object.keys(scalarUpdates[0]!.data)).toEqual(["unit"]);
  });

  /*
   * The data-loss fix. Associations are added, never replaced — a worker that
   * only knows its own batch's services must not be able to express "and
   * delete every other one".
   */
  test("a new association is added additively", async () => {
    existingRow = storedRow({ services: [serviceRef(SERVICE_A)] });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(
        incoming({ services: [serviceRef(SERVICE_B)] }),
      ),
    });

    expect(saveUpdates).toHaveLength(0);
    expect(attachCalls).toHaveLength(1);
    expect(
      attachCalls[0]!.serviceIds.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([SERVICE_B.toString()]);
  });

  test("only the missing associations are sent", async () => {
    existingRow = storedRow({ services: [serviceRef(SERVICE_A)] });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(
        incoming({ services: [serviceRef(SERVICE_A), serviceRef(SERVICE_B)] }),
      ),
    });

    expect(
      attachCalls[0]!.serviceIds.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([SERVICE_B.toString()]);
  });

  test("an already-associated service writes nothing", async () => {
    jest.spyOn(GlobalCache, "setStringIfChanged").mockResolvedValue(true);
    existingRow = storedRow({ services: [serviceRef(SERVICE_A)] });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(
        incoming({ services: [serviceRef(SERVICE_A)] }),
      ),
    });

    expect(attachCalls).toHaveLength(0);
    expect(scalarUpdates).toHaveLength(0);
  });
});

/*
 * The READ loaded the whole relation too. `findOneBy` selected `services`, so
 * every pass through the fence materialised one entity per service that had
 * ever emitted the metric. Hosts that give each cron run a uniquely named
 * container add thousands of services a day to the container metrics, and
 * that read alone saturated the ingest workers. The reconcile only needs to
 * know about its own batch's services.
 */
describe("the reconcile reads only the batch's associations", () => {
  function selectsSeen(): Array<Record<string, unknown>> {
    return (MetricTypeService.findOneBy as jest.Mock).mock.calls.map(
      (call: Array<unknown>) => {
        return (call[0] as { select: Record<string, unknown> }).select;
      },
    );
  }

  test("the row read never selects the services relation", async () => {
    existingRow = storedRow({
      services: [serviceRef(SERVICE_A), serviceRef(SERVICE_B)],
    });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(
        incoming({ services: [serviceRef(SERVICE_A)] }),
      ),
    });

    expect(selectsSeen()).toHaveLength(1);
    expect(Object.keys(selectsSeen()[0]!)).not.toContain("services");
  });

  test("membership is asked about the batch's services and nothing else", async () => {
    existingRow = storedRow({
      services: [serviceRef(SERVICE_A), serviceRef(SERVICE_B)],
    });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(
        incoming({ services: [serviceRef(SERVICE_B)] }),
      ),
    });

    expect(membershipReads).toEqual([[SERVICE_B.toString()]]);
    expect(attachCalls).toHaveLength(0);
  });

  test("the create-race re-read does not select the relation either", async () => {
    existingRow = null;

    jest
      .spyOn(MetricTypeService, "create")
      .mockRejectedValue(
        new Error("Metric Type with this name already exists"),
      );

    jest
      .spyOn(MetricTypeService, "findOneBy")
      .mockImplementationOnce(async () => {
        return null;
      })
      .mockImplementation(async () => {
        return storedRow({ services: [] });
      });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(
        incoming({ services: [serviceRef(SERVICE_A)] }),
      ),
    });

    expect(selectsSeen()).toHaveLength(2);
    for (const select of selectsSeen()) {
      expect(Object.keys(select)).not.toContain("services");
    }
  });
});

describe("the fence keeps the steady state off the database entirely", () => {
  /*
   * Fenced BEFORE the lookup, so a repeat batch costs no SELECT either — the
   * read fan-out was as much of the pool pressure as the write.
   */
  test("a repeated batch does not even read", async () => {
    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming({ description: "Duration" })),
    });

    const readsAfterFirst: number = (MetricTypeService.findOneBy as jest.Mock)
      .mock.calls.length;

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming({ description: "Duration" })),
    });

    expect((MetricTypeService.findOneBy as jest.Mock).mock.calls.length).toBe(
      readsAfterFirst,
    );
  });

  /*
   * The batch's service set must be part of the fence KEY. `servicesInMap`
   * holds only the services in THIS batch, so keying on the metric name alone
   * would let a batch from service A satisfy the fence and suppress the
   * association a concurrent batch from service B still needs.
   */
  test("a different service set is not suppressed by the fence", async () => {
    existingRow = storedRow({ services: [] });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(
        incoming({ services: [serviceRef(SERVICE_A)] }),
      ),
    });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(
        incoming({ services: [serviceRef(SERVICE_B)] }),
      ),
    });

    expect(attachCalls).toHaveLength(2);
  });

  test("a changed scalar re-opens the fence within the window", async () => {
    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming({ description: "Duration" })),
    });

    existingRow = storedRow({ description: "Duration" });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming({ description: "Latency" })),
    });

    expect(scalarUpdates).toHaveLength(2);
    expect(scalarUpdates[1]!.data["description"]).toBe("Latency");
  });

  test("a cache outage fails open so the catalog still converges", async () => {
    jest
      .spyOn(GlobalCache, "setStringIfChanged")
      .mockRejectedValue(new Error("redis down"));

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming({ description: "Duration" })),
    });

    expect(scalarUpdates).toHaveLength(1);
  });
});

describe("one bad metric cannot stop the rest of the batch", () => {
  /*
   * The loop used to let any failure escape, and the only caller just logs —
   * so a single unwritable row silently stopped every REMAINING metric name in
   * the batch from being indexed at all.
   */
  test("a failure on one metric still indexes the others", async () => {
    jest
      .spyOn(MetricTypeService, "updateColumnsByIdWithoutHooks")
      .mockImplementation(async (input: { id: ObjectID; data: unknown }) => {
        const data: Record<string, unknown> = input.data as Record<
          string,
          unknown
        >;
        if (data["description"] === "poison") {
          throw new Error("value too long for type character varying(100)");
        }
        scalarUpdates.push({ id: input.id, data: { ...data } });
      });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: {
        "metric.bad": incoming({ description: "poison" }),
        "metric.good": incoming({ description: "fine" }),
      },
    });

    expect(scalarUpdates).toHaveLength(1);
    expect(scalarUpdates[0]!.data["description"]).toBe("fine");
  });

  test("does not throw at the caller", async () => {
    jest
      .spyOn(MetricTypeService, "updateColumnsByIdWithoutHooks")
      .mockRejectedValue(new Error("connection terminated"));

    await expect(
      TelemetryUtil.indexMetricNameServiceNameMap({
        projectId: PROJECT_ID,
        metricNameServiceNameMap: batch(incoming({ description: "Duration" })),
      }),
    ).resolves.toBeUndefined();
  });

  test("re-opens the fence after a failure so the next batch retries", async () => {
    let fail: boolean = true;
    jest
      .spyOn(MetricTypeService, "updateColumnsByIdWithoutHooks")
      .mockImplementation(async (input: { id: ObjectID; data: unknown }) => {
        if (fail) {
          throw new Error("transient");
        }
        scalarUpdates.push({
          id: input.id,
          data: { ...(input.data as Record<string, unknown>) },
        });
      });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming({ description: "Duration" })),
    });

    fail = false;

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming({ description: "Duration" })),
    });

    expect(scalarUpdates).toHaveLength(1);
  });
});

describe("first contact and the create race", () => {
  test("creates the row when none exists", async () => {
    existingRow = null;

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(
        incoming({
          description: "Duration",
          services: [serviceRef(SERVICE_A)],
        }),
      ),
    });

    expect(creates).toHaveLength(1);
    expect(creates[0]!.name).toBe("http.server.duration");
    expect(creates[0]!.description).toBe("Duration");
    expect(creates[0]!.services).toHaveLength(1);
  });

  /*
   * Uniqueness on (projectId, name) is enforced in application code, not by a
   * database constraint, so two workers can both decide to create the same
   * metric. The loser must reconcile against the winner rather than surfacing
   * a spurious error and abandoning the rest of the batch.
   */
  test("a lost create race reconciles against the winning row", async () => {
    existingRow = null;

    jest
      .spyOn(MetricTypeService, "create")
      .mockRejectedValue(
        new Error("Metric Type with this name already exists"),
      );

    jest
      .spyOn(MetricTypeService, "findOneBy")
      .mockImplementationOnce(async () => {
        return null;
      })
      .mockImplementation(async () => {
        return storedRow({ services: [] });
      });

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(
        incoming({
          description: "Duration",
          services: [serviceRef(SERVICE_A)],
        }),
      ),
    });

    expect(scalarUpdates).toHaveLength(1);
    expect(attachCalls).toHaveLength(1);
  });

  test("a create failure with no winner is reported, not swallowed silently", async () => {
    existingRow = null;

    jest
      .spyOn(MetricTypeService, "create")
      .mockRejectedValue(new Error("null value in column violates not-null"));

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: batch(incoming({ description: "Duration" })),
    });

    // Reported via the per-metric catch; the fence is re-opened for a retry.
    expect(cache.size).toBe(0);
  });
});

describe("pipelined batch fencing for multi-metric batches", () => {
  test("evaluates all L1 misses in a single setStringsIfChanged batch call", async () => {
    TelemetryUtil.clearMetricTypeFenceL1CacheForTests();
    const setStringsSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      GlobalCache,
      "setStringsIfChanged",
    );
    const setSingleSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      GlobalCache,
      "setStringIfChanged",
    );

    const metricsBatch: Dictionary<MetricType> = {};
    for (let i: number = 0; i < 10; i++) {
      metricsBatch[`batch.metric.${i}`] = incoming({
        description: `Metric ${i}`,
      });
    }

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: metricsBatch,
    });

    expect(setStringsSpy).toHaveBeenCalledTimes(1);
    expect(setSingleSpy).not.toHaveBeenCalled();
    expect(scalarUpdates).toHaveLength(10);

    // Repeating the same 10-metric batch hits L1 with zero Valkey calls.
    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: metricsBatch,
    });

    expect(setStringsSpy).toHaveBeenCalledTimes(1);
    expect(scalarUpdates).toHaveLength(10);
  });

  /*
   * Entries of one TTL expire in the order they are written, so the memo's
   * sweep stops at the first one still live instead of reading every one
   * of up to 50,000 each second (InMemoryTTLCache, #12179). The fences keep
   * their jitter: it stops every worker's from expiring together.
   */
  test("writes the memo in front of the fences with one TTL, though each fence's is jittered (#12179)", async () => {
    TelemetryUtil.clearMetricTypeFenceL1CacheForTests();
    let jitter: number = 0;
    jest
      .spyOn(GlobalCache, "withJitter")
      .mockImplementation((expiresInSeconds: number): number => {
        jitter++;
        return expiresInSeconds + jitter;
      });
    const setStringsSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      GlobalCache,
      "setStringsIfChanged",
    );
    const memoWrites: ReturnType<typeof jest.spyOn> = jest.spyOn(
      InMemoryTTLCache.prototype,
      "set",
    );

    const metricsBatch: Dictionary<MetricType> = {};
    for (let i: number = 0; i < 20; i++) {
      metricsBatch[`memo.metric.${i}`] = incoming({
        description: `Metric ${i}`,
      });
    }

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: metricsBatch,
    });

    const fences: Array<CacheStringEntry> = setStringsSpy.mock
      .calls[0]![1] as Array<CacheStringEntry>;
    const fenceKeys: Set<string> = new Set<string>(
      fences.map((fence: CacheStringEntry): string => {
        return fence.key;
      }),
    );
    const fenceTtlsInMs: Array<number> = fences.map(
      (fence: CacheStringEntry): number => {
        return fence.expiresInSeconds! * 1000;
      },
    );

    // Twenty fences, each with its own TTL.
    expect(fences).toHaveLength(20);
    expect(new Set<number>(fenceTtlsInMs).size).toBe(20);

    const memoTtlsInMs: Array<number> = memoWrites.mock.calls
      .filter((call: Array<unknown>): boolean => {
        return fenceKeys.has(call[0] as string);
      })
      .map((call: Array<unknown>): number => {
        return call[2] as number;
      });

    // The memo: one TTL for all twenty, no longer than any fence's.
    expect(memoTtlsInMs).toHaveLength(20);
    expect(new Set<number>(memoTtlsInMs).size).toBe(1);
    expect(memoTtlsInMs[0]).toBeLessThanOrEqual(Math.min(...fenceTtlsInMs));
  });

  test("releases failed fences in a single deleteKeys call", async () => {
    TelemetryUtil.clearMetricTypeFenceL1CacheForTests();
    const deleteKeysSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      GlobalCache,
      "deleteKeys",
    );
    jest
      .spyOn(MetricTypeService, "updateColumnsByIdWithoutHooks")
      .mockRejectedValue(new Error("transient failure"));

    await TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: PROJECT_ID,
      metricNameServiceNameMap: {
        "fail.metric.a": incoming({ description: "a" }),
        "fail.metric.b": incoming({ description: "b" }),
        "fail.metric.c": incoming({ description: "c" }),
      },
    });

    expect(deleteKeysSpy).toHaveBeenCalledTimes(1);
    expect((deleteKeysSpy.mock.calls[0]![1] as Array<string>).length).toBe(3);
    expect(cache.size).toBe(0);
  });
});
