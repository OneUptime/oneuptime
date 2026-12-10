import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import Semaphore, {
  SemaphoreMutex,
} from "../../../../Server/Infrastructure/Semaphore";
import logger from "../../../../Server/Utils/Logger";
import SecurityEventDedupe, {
  SECURITY_EVENT_DEDUPE_TIME_SLACK_MS,
} from "../../../../Server/Utils/SecurityEvent/SecurityEventDedupe";
import SecurityEventStoreOnce, {
  KeepProductLock,
  PRODUCT_LOCK_KEEP_AFTER_MS,
  PRODUCT_LOCK_TIMEOUT_MS,
  SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE,
  SHARED_RECORD_PRODUCT_NAMES,
  STAMPED_WHEN_STORED_PRODUCT_NAMES,
  SharedRecordGroup,
  getStoredUidsOf,
  isStoredAlready,
} from "../../../../Server/Utils/SecurityEvent/SecurityEventStoreOnce";
import ObjectID from "../../../../Types/ObjectID";
import NormalizedSecurityEvent from "../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import OcsfSeverity from "../../../../Types/SecurityEvent/OcsfSeverity";
import StartAndEndTime from "../../../../Types/Time/StartAndEndTime";
import { getJestSpyOn } from "../../../Spy";

/*
 * Records more than one way brings in are stored once: a Microsoft Entra ID
 * record its connection reads from Graph and Your logs reads from Azure's
 * export, and an AWS CloudTrail, Google Cloud or Azure Activity Log audit
 * record Your logs reads from the logs and Cloud audit logs reads from the
 * cloud account. Whichever way stores a record second looks its id up
 * first and skips it, under the product's lock every way takes around its
 * look-up and its insert. Valkey and ClickHouse are stood in for: a lock
 * that really excludes, and a table the look-up reads.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "5e0a1e55-0000-4000-8000-0000000000a1",
);

afterEach(() => {
  jest.restoreAllMocks();
});

function event(
  overrides: Partial<NormalizedSecurityEvent> = {},
): NormalizedSecurityEvent {
  return {
    time: new Date("2026-10-30T10:00:00.000Z"),
    eventUid: "entra:signin:66ea54eb",
    categoryUid: 3,
    categoryName: "Identity & Access Management",
    classUid: 3002,
    className: "Authentication",
    activityName: "Logon",
    severityId: 2,
    severityName: OcsfSeverity.Low,
    statusName: "Failure",
    message: "Failed sign-in",
    vendorName: "Microsoft",
    productName: "Microsoft Entra ID",
    ruleId: "",
    ruleName: "",
    mitreTactics: [],
    mitreTechniques: [],
    principalUser: "alice@contoso.example",
    principalHost: "",
    principalIp: "203.0.113.7",
    principalProcess: "",
    processName: "",
    processPath: "",
    processCommandLine: "",
    parentProcessName: "",
    parentProcessPath: "",
    parentProcessCommandLine: "",
    targetUser: "",
    targetHost: "",
    targetIp: "",
    targetPort: 0,
    targetResource: "",
    observables: [],
    attributes: {},
    ...overrides,
  };
}

/*
 * Valkey's lock, as the store sees it: one holder per key at a time, the
 * rest waiting their turn.
 */
function installLock(): {
  taken: Array<{ namespace: string; key: string }>;
  released: number;
} {
  const tails: Map<string, Promise<void>> = new Map();
  const state: {
    taken: Array<{ namespace: string; key: string }>;
    released: number;
  } = { taken: [], released: 0 };
  const releases: WeakMap<Record<string, unknown>, () => void> = new WeakMap();

  getJestSpyOn(Semaphore, "lock").mockImplementation((async (data: {
    namespace: string;
    key: string;
  }) => {
    const id: string = `${data.namespace}|${data.key}`;
    const previous: Promise<void> = tails.get(id) || Promise.resolve();
    let release: () => void = (): void => {};
    const held: Promise<void> = new Promise<void>((resolve: () => void) => {
      release = resolve;
    });

    tails.set(
      id,
      previous.then(() => {
        return held;
      }),
    );
    await previous;
    state.taken.push({ namespace: data.namespace, key: data.key });

    const mutex: Record<string, unknown> = {};
    releases.set(mutex, release);
    return mutex;
  }) as never);
  getJestSpyOn(Semaphore, "release").mockImplementation((async (
    mutex: SemaphoreMutex,
  ) => {
    state.released++;
    releases.get(mutex as unknown as Record<string, unknown>)?.();
  }) as never);

  return state;
}

// ClickHouse's SecurityEvent table, as the dedupe reads it.
function installTable(): Array<NormalizedSecurityEvent> {
  const table: Array<NormalizedSecurityEvent> = [];

  getJestSpyOn(SecurityEventDedupe, "findExistingEventUids").mockImplementation(
    (async (data: {
      vendorName: string;
      productName: string;
      ids: Array<string>;
    }) => {
      // A read takes a moment, so two ways reading at once both see the table as it was.
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 5);
      });

      return new Set(
        table
          .filter((stored: NormalizedSecurityEvent): boolean => {
            return (
              stored.vendorName === data.vendorName &&
              stored.productName === data.productName &&
              data.ids.includes(stored.eventUid)
            );
          })
          .map((stored: NormalizedSecurityEvent): string => {
            return stored.eventUid;
          }),
      );
    }) as never,
  );

  return table;
}

function group(events: Array<NormalizedSecurityEvent>): SharedRecordGroup {
  return {
    vendorName: events[0]!.vendorName,
    productName: events[0]!.productName,
    events,
  };
}

describe("SecurityEventStoreOnce - which records more than one way brings in", () => {
  test("Microsoft Entra ID's and the three clouds' audit records, and an Azure resource's own audit log", () => {
    expect([...SHARED_RECORD_PRODUCT_NAMES].sort()).toEqual(
      [
        "Microsoft Entra ID",
        "AWS CloudTrail",
        "Google Cloud Audit Logs",
        "Azure Activity Log",
        // A key vault's, a storage account's and Azure SQL's (#10110).
        "Azure Key Vault",
        "Azure Storage",
        "Azure SQL",
      ].sort(),
    );
  });

  test("only a record that carries its own id at the source: an id made up from a log line is no record's", () => {
    expect(SecurityEventStoreOnce.isSharedRecord(event())).toBe(true);
    expect(
      SecurityEventStoreOnce.isSharedRecord(
        event({ eventUid: "log:0192f1a0-0000-7000-8000-000000000001" }),
      ),
    ).toBe(false);
    expect(SecurityEventStoreOnce.isSharedRecord(event({ eventUid: "" }))).toBe(
      false,
    );
    expect(
      SecurityEventStoreOnce.isSharedRecord(
        event({ productName: "PAN-OS", vendorName: "Palo Alto Networks" }),
      ),
    ).toBe(false);
    expect(
      SecurityEventStoreOnce.isSharedRecord(
        event({
          vendorName: "Amazon Web Services",
          productName: "AWS CloudTrail",
          eventUid: "cloudtrail:0f5a2c1e",
        }),
      ),
    ).toBe(true);
  });

  test("a batch is split by product - the dedupe's scope - the rest kept in order", () => {
    const signIn: NormalizedSecurityEvent = event({
      eventUid: "entra:signin:1",
    });
    const trail: NormalizedSecurityEvent = event({
      vendorName: "Amazon Web Services",
      productName: "AWS CloudTrail",
      eventUid: "cloudtrail:1",
    });
    const ssh: NormalizedSecurityEvent = event({
      vendorName: "",
      productName: "SSH",
      eventUid: "log:1",
    });
    const secondSignIn: NormalizedSecurityEvent = event({
      eventUid: "entra:signin:2",
    });
    const sudo: NormalizedSecurityEvent = event({
      vendorName: "",
      productName: "sudo",
      eventUid: "log:2",
    });

    const split: {
      shared: Array<SharedRecordGroup>;
      rest: Array<NormalizedSecurityEvent>;
    } = SecurityEventStoreOnce.split([signIn, trail, ssh, secondSignIn, sudo]);

    expect(split.rest).toEqual([ssh, sudo]);
    expect(
      split.shared.map((shared: SharedRecordGroup) => {
        return [
          shared.productName,
          shared.events.map((one: NormalizedSecurityEvent): string => {
            return one.eventUid;
          }),
        ];
      }),
    ).toEqual([
      ["Microsoft Entra ID", ["entra:signin:1", "entra:signin:2"]],
      ["AWS CloudTrail", ["cloudtrail:1"]],
    ]);
  });

  /*
   * Cloud audit logs stores a cloud's audit record stamped with when it
   * stored it (CloudAuditSecurityEvents), so a copy of one can have any
   * time from the record's own to now (#12238).
   */
  test("the three clouds' audit records are the ones a copy of can have any time up to now", () => {
    expect([...STAMPED_WHEN_STORED_PRODUCT_NAMES].sort()).toEqual(
      [
        "AWS CloudTrail",
        "Azure Activity Log",
        "Google Cloud Audit Logs",
      ].sort(),
    );
    expect(SecurityEventStoreOnce.isStampedWhenStored("AWS CloudTrail")).toBe(
      true,
    );
    expect(
      SecurityEventStoreOnce.isStampedWhenStored("Microsoft Entra ID"),
    ).toBe(false);
    expect(SecurityEventStoreOnce.isStampedWhenStored("Azure Key Vault")).toBe(
      false,
    );
  });

  test("the lock is the product's, the same whichever way takes it: a connection's provider, or the product", () => {
    expect(
      SecurityEventStoreOnce.lockKey(PROJECT_ID, "Microsoft Entra ID"),
    ).toBe(`${PROJECT_ID.toString()}:microsoft-entra-id`);
    expect(SecurityEventStoreOnce.lockKey(PROJECT_ID, "AWS CloudTrail")).toBe(
      `${PROJECT_ID.toString()}:product:AWS CloudTrail`,
    );
  });
});

describe("SecurityEventStoreOnce.storeNew", () => {
  /*
   * #10032: an Azure Activity Log record is known by an id made of what
   * both of its shapes say, and Cloud audit logs stored the REST API's by
   * its eventDataId before. Each is looked up by both, and one found under
   * either is stored already.
   */
  test("a record is looked up by its id and the ids it was stored by before, and one stored under either is not stored again", async () => {
    installLock();

    const table: Array<NormalizedSecurityEvent> = installTable();
    const activity: Partial<NormalizedSecurityEvent> = {
      vendorName: "Microsoft",
      productName: "Azure Activity Log",
    };
    const lookups: Array<Array<string>> = [];

    jest
      .spyOn(SecurityEventDedupe, "findExistingEventUids")
      .mockImplementation(async (data: { ids: Array<string> }) => {
        lookups.push(data.ids);

        return new Set(
          table
            .map((stored: NormalizedSecurityEvent): string => {
              return stored.eventUid;
            })
            .filter((uid: string): boolean => {
              return data.ids.includes(uid);
            }),
        );
      });

    table.push(event({ ...activity, eventUid: "azure-activity:a0b1-old" }));

    const stored: Array<NormalizedSecurityEvent> =
      await SecurityEventStoreOnce.storeNew({
        projectId: PROJECT_ID,
        group: group([
          // Read again from the REST API: its made id, and its eventDataId stored before.
          event({
            ...activity,
            eventUid: "azure-activity:3f9a",
            eventUidAliases: ["azure-activity:a0b1-old"],
          }),
          event({
            ...activity,
            eventUid: "azure-activity:7c1d",
            eventUidAliases: ["azure-activity:e5f6-never-stored", ""],
          }),
        ]),
        insert: async (events: Array<NormalizedSecurityEvent>) => {
          table.push(...events);
        },
      });

    expect(
      stored.map((one: NormalizedSecurityEvent): string => {
        return one.eventUid;
      }),
    ).toEqual(["azure-activity:7c1d"]);
    // One look-up, every id each record may be stored under, each once; never an empty one.
    expect(lookups).toEqual([
      [
        "azure-activity:3f9a",
        "azure-activity:a0b1-old",
        "azure-activity:7c1d",
        "azure-activity:e5f6-never-stored",
      ],
    ]);
    expect(getStoredUidsOf(stored[0]!)).toEqual([
      "azure-activity:7c1d",
      "azure-activity:e5f6-never-stored",
    ]);
  });

  /*
   * #12484: every change of a Microsoft Entra ID risky user's risk was
   * stored under the user's id alone, so a later change was taken for a
   * copy of the first and dropped. Each change is now an event of its own,
   * its id saying when the risk changed, the user's id looked up beside it:
   * a copy under the user's id is a change's only at that change's time.
   */
  test("a risky user's later change of risk is stored; the same change, stored under the user's id before, is not", async () => {
    installLock();

    const stored: Array<NormalizedSecurityEvent> = [];
    const asked: Array<boolean> = [];

    // The table, as the look-up reads it: the ids found, and when each was stored.
    getJestSpyOn(
      SecurityEventDedupe,
      "findExistingEventUids",
    ).mockImplementation((async (data: {
      ids: Array<string>;
      storedAt?: Map<string, Array<Date>> | undefined;
    }) => {
      asked.push(Boolean(data.storedAt));

      const found: Set<string> = new Set();

      for (const copy of stored) {
        if (data.ids.includes(copy.eventUid)) {
          found.add(copy.eventUid);
          data.storedAt?.set(copy.eventUid, [
            ...(data.storedAt.get(copy.eventUid) || []),
            copy.time,
          ]);
        }
      }

      return found;
    }) as never);

    const firstAt: Date = new Date(Date.now() - 3 * 60 * 60 * 1000);
    const laterAt: Date = new Date(Date.now() - 60 * 60 * 1000);
    const change: (at: Date) => NormalizedSecurityEvent = (
      at: Date,
    ): NormalizedSecurityEvent => {
      return event({
        eventUid: `entra:risk:u1:${at.toISOString()}`,
        eventUidAliases: ["entra:risk:u1"],
        time: at,
        classUid: 2004,
      });
    };
    const storeOnce: (
      events: Array<NormalizedSecurityEvent>,
    ) => Promise<Array<string>> = async (
      events: Array<NormalizedSecurityEvent>,
    ): Promise<Array<string>> => {
      const fresh: Array<NormalizedSecurityEvent> =
        await SecurityEventStoreOnce.storeNew({
          projectId: PROJECT_ID,
          group: group(events),
          insert: async (
            inserted: Array<NormalizedSecurityEvent>,
          ): Promise<void> => {
            stored.push(...inserted);
          },
        });

      return fresh.map((one: NormalizedSecurityEvent): string => {
        return one.eventUid;
      });
    };

    // The first change, stored before #12484 under the user's id.
    stored.push(
      event({ eventUid: "entra:risk:u1", time: firstAt, classUid: 2004 }),
    );

    // The first change exported again, and the later one, in one batch.
    expect(await storeOnce([change(firstAt), change(laterAt)])).toEqual([
      `entra:risk:u1:${laterAt.toISOString()}`,
    ]);
    // Both again: each is stored.
    expect(await storeOnce([change(firstAt), change(laterAt)])).toEqual([]);
    expect(asked).toEqual([true, true]);
    expect(stored).toHaveLength(2);
  });

  test("an older id is a record's copy where a copy of the record can be; one found at times the look-up did not say is stored, as before", () => {
    const now: Date = new Date("2026-10-30T12:00:00.000Z");
    const risky: NormalizedSecurityEvent = event({
      eventUid: "entra:risk:u1:2026-10-30T10:00:00.000Z",
      eventUidAliases: ["entra:risk:u1"],
      time: new Date("2026-10-30T10:00:00.000Z"),
    });
    const storedAt: (time: string) => Map<string, Array<Date>> = (
      time: string,
    ): Map<string, Array<Date>> => {
      return new Map([["entra:risk:u1", [new Date(time)]]]);
    };
    const stored: (
      record: NormalizedSecurityEvent,
      at: Map<string, Array<Date>>,
      options?: { existing?: Array<string>; storedUntilNow?: boolean },
    ) => boolean = (
      record: NormalizedSecurityEvent,
      at: Map<string, Array<Date>>,
      options?: { existing?: Array<string>; storedUntilNow?: boolean },
    ): boolean => {
      return isStoredAlready({
        event: record,
        existing: new Set(options?.existing || ["entra:risk:u1"]),
        storedAt: at,
        now,
        storedUntilNow: options?.storedUntilNow || false,
      });
    };

    // At this record's time, give or take the slack: its copy.
    expect(stored(risky, storedAt("2026-10-30T10:00:30.000Z"))).toBe(true);
    // At another change's: not this one's.
    expect(stored(risky, storedAt("2026-10-30T09:00:00.000Z"))).toBe(false);
    expect(
      stored(
        risky,
        new Map([
          [
            "entra:risk:u1",
            [
              new Date("2026-10-30T08:00:00.000Z"),
              new Date("2026-10-30T09:59:45.000Z"),
            ],
          ],
        ]),
      ),
    ).toBe(true);
    // Found, at times the look-up did not say: as before.
    expect(stored(risky, new Map())).toBe(true);
    // Its own id found anywhere: stored.
    expect(
      stored(risky, storedAt("2026-10-30T09:00:00.000Z"), {
        existing: ["entra:risk:u1:2026-10-30T10:00:00.000Z"],
      }),
    ).toBe(true);
    // Not found at all: not stored.
    expect(stored(risky, new Map(), { existing: [] })).toBe(false);

    // A record whose copy can be anywhere (no time of its own): any copy is its.
    expect(
      stored(
        { ...risky, storedTimeRange: null },
        storedAt("2026-10-29T10:00:00.000Z"),
      ),
    ).toBe(true);

    /*
     * #10032: an Azure Activity Log record Cloud audit logs stored by its
     * eventDataId, stamped with when it stored it: from the record's time
     * on to now.
     */
    const activity: NormalizedSecurityEvent = event({
      vendorName: "Microsoft",
      productName: "Azure Activity Log",
      eventUid: "azure-activity:3f9a",
      eventUidAliases: ["azure-activity:a0b1-old"],
      time: new Date("2026-10-30T10:00:00.000Z"),
    });
    const stamped: Map<string, Array<Date>> = new Map([
      ["azure-activity:a0b1-old", [new Date("2026-10-30T11:30:00.000Z")]],
    ]);

    expect(
      stored(activity, stamped, {
        existing: ["azure-activity:a0b1-old"],
        storedUntilNow: true,
      }),
    ).toBe(true);
    expect(
      stored(activity, stamped, {
        existing: ["azure-activity:a0b1-old"],
        storedUntilNow: false,
      }),
    ).toBe(false);
  });

  test("looks the group's ids up and inserts only the new ones, under the product's lock", async () => {
    const lock: {
      taken: Array<{ namespace: string; key: string }>;
      released: number;
    } = installLock();
    const table: Array<NormalizedSecurityEvent> = installTable();
    const order: Array<string> = [];

    table.push(event({ eventUid: "entra:signin:old" }));

    const stored: Array<NormalizedSecurityEvent> =
      await SecurityEventStoreOnce.storeNew({
        projectId: PROJECT_ID,
        group: group([
          event({ eventUid: "entra:signin:old" }),
          event({ eventUid: "entra:signin:new" }),
          // The same record twice in one read is one record.
          event({ eventUid: "entra:signin:new" }),
        ]),
        insert: async (events: Array<NormalizedSecurityEvent>) => {
          order.push(`insert:${events.length}`);
          table.push(...events);
        },
      });

    expect(
      stored.map((one: NormalizedSecurityEvent): string => {
        return one.eventUid;
      }),
    ).toEqual(["entra:signin:new"]);
    expect(order).toEqual(["insert:1"]);
    expect(lock.taken).toEqual([
      {
        namespace: SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE,
        key: `${PROJECT_ID.toString()}:microsoft-entra-id`,
      },
    ]);
    expect(lock.released).toBe(1);
  });

  test("nothing new is nothing inserted; an empty group takes no lock", async () => {
    const lock: {
      taken: Array<{ namespace: string; key: string }>;
      released: number;
    } = installLock();
    const table: Array<NormalizedSecurityEvent> = installTable();
    // A jest-mock Mock, as @jest/globals' jest.fn makes it.
    const insert: Mock<
      (events: Array<NormalizedSecurityEvent>) => Promise<void>
    > = jest.fn(
      async (_events: Array<NormalizedSecurityEvent>): Promise<void> => {},
    );

    table.push(event());

    await expect(
      SecurityEventStoreOnce.storeNew({
        projectId: PROJECT_ID,
        group: group([event()]),
        insert,
      }),
    ).resolves.toEqual([]);
    expect(insert).not.toHaveBeenCalled();

    await expect(
      SecurityEventStoreOnce.storeNew({
        projectId: PROJECT_ID,
        group: {
          vendorName: "Microsoft",
          productName: "Microsoft Entra ID",
          events: [],
        },
        insert,
      }),
    ).resolves.toEqual([]);
    expect(lock.taken).toHaveLength(1);
  });

  /*
   * #12238: the look-up reads each record where its copy can be, not every
   * event the project keeps - around its own time, and on to now for a
   * cloud's audit record Cloud audit logs may have stored stamped with when
   * it did - and keeps the product's lock before it inserts.
   */
  test("each record is looked for where its copy can be, and the lock is kept before the insert", async () => {
    installLock();

    const realNow: () => number = Date.now.bind(Date);
    let aheadMs: number = 0;

    jest.spyOn(Date, "now").mockImplementation((): number => {
      return realNow() + aheadMs;
    });

    const order: Array<string> = [];
    const lookups: Array<{
      ids: Array<string>;
      storedBetween?: Map<string, StartAndEndTime> | undefined;
      keepLock?: KeepProductLock | undefined;
    }> = [];

    getJestSpyOn(Semaphore, "keepLock").mockImplementation((async () => {
      order.push("keep");
      return true;
    }) as never);
    getJestSpyOn(
      SecurityEventDedupe,
      "findExistingEventUids",
    ).mockImplementation((async (data: {
      ids: Array<string>;
      storedBetween?: Map<string, StartAndEndTime> | undefined;
      keepLock?: KeepProductLock | undefined;
    }) => {
      order.push("look up");
      lookups.push(data);
      // A look-up that took a while: the lock is kept before the insert.
      aheadMs += PRODUCT_LOCK_KEEP_AFTER_MS;

      return new Set<string>();
    }) as never);

    const happened: Date = new Date(realNow() - 3 * 60 * 60 * 1000);
    const insert: (
      events: Array<NormalizedSecurityEvent>,
    ) => Promise<void> = async (): Promise<void> => {
      order.push("insert");
    };
    const startedAt: number = realNow();

    await SecurityEventStoreOnce.storeNew({
      projectId: PROJECT_ID,
      group: group([
        event({
          vendorName: "Amazon Web Services",
          productName: "AWS CloudTrail",
          eventUid: "cloudtrail:0f5a2c1e",
          time: happened,
        }),
      ]),
      insert,
    });
    await SecurityEventStoreOnce.storeNew({
      projectId: PROJECT_ID,
      group: group([event({ eventUid: "entra:signin:1", time: happened })]),
      insert,
    });

    expect(order).toEqual([
      "look up",
      "keep",
      "insert",
      "look up",
      "keep",
      "insert",
    ]);
    expect(
      lookups.map((lookup: { ids: Array<string> }): Array<string> => {
        return lookup.ids;
      }),
    ).toEqual([["cloudtrail:0f5a2c1e"], ["entra:signin:1"]]);
    expect(typeof lookups[0]!.keepLock).toBe("function");

    // A CloudTrail record: from its own time on to now.
    const trail: StartAndEndTime = lookups[0]!.storedBetween!.get(
      "cloudtrail:0f5a2c1e",
    )!;

    expect(trail.startTime.getTime()).toBe(
      happened.getTime() - SECURITY_EVENT_DEDUPE_TIME_SLACK_MS,
    );
    expect(trail.endTime.getTime()).toBeGreaterThanOrEqual(startedAt);

    // A sign-in: around its own time.
    expect(lookups[1]!.storedBetween!.get("entra:signin:1")).toEqual({
      startTime: new Date(
        happened.getTime() - SECURITY_EVENT_DEDUPE_TIME_SLACK_MS,
      ),
      endTime: new Date(
        happened.getTime() + SECURITY_EVENT_DEDUPE_TIME_SLACK_MS,
      ),
    });
  });

  test("two ways storing the same records at the same moment store each once", async () => {
    installLock();
    const table: Array<NormalizedSecurityEvent> = installTable();
    const inserted: Array<string> = [];
    const records: Array<NormalizedSecurityEvent> = [1, 2, 3].map(
      (index: number): NormalizedSecurityEvent => {
        return event({ eventUid: `entra:signin:${index}` });
      },
    );
    const insert: (
      events: Array<NormalizedSecurityEvent>,
    ) => Promise<void> = async (
      events: Array<NormalizedSecurityEvent>,
    ): Promise<void> => {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 5);
      });
      table.push(...events);
      inserted.push(
        ...events.map((one: NormalizedSecurityEvent): string => {
          return one.eventUid;
        }),
      );
    };

    // Your logs reading Azure's export, and the connection reading Graph.
    const [fromLogs, fromConnection] = await Promise.all([
      SecurityEventStoreOnce.storeNew({
        projectId: PROJECT_ID,
        group: group(records),
        insert,
      }),
      SecurityEventStoreOnce.withProductLock({
        projectId: PROJECT_ID,
        productName: "Microsoft Entra ID",
        work: async (): Promise<Array<string>> => {
          const existing: Set<string> =
            await SecurityEventDedupe.findExistingEventUids({
              projectId: PROJECT_ID,
              vendorName: "Microsoft",
              productName: "Microsoft Entra ID",
              ids: records.map((one: NormalizedSecurityEvent): string => {
                return one.eventUid;
              }),
            });
          const fresh: Array<NormalizedSecurityEvent> = records.filter(
            (one: NormalizedSecurityEvent): boolean => {
              return !existing.has(one.eventUid);
            },
          );

          await insert(fresh);

          return fresh.map((one: NormalizedSecurityEvent): string => {
            return one.eventUid;
          });
        },
      }),
    ]);

    expect(inserted.sort()).toEqual([
      "entra:signin:1",
      "entra:signin:2",
      "entra:signin:3",
    ]);
    expect(fromLogs.length + fromConnection.length).toBe(3);
  });
});

describe("SecurityEventStoreOnce.withProductLock", () => {
  test("without Valkey the work still runs, looked up before it inserts, and says so", async () => {
    const warnings: Array<string> = [];

    getJestSpyOn(Semaphore, "lock").mockRejectedValue(
      new Error("Valkey is not reachable") as never,
    );
    getJestSpyOn(logger, "warn").mockImplementation(((message: string) => {
      warnings.push(message);
    }) as never);

    await expect(
      SecurityEventStoreOnce.withProductLock({
        projectId: PROJECT_ID,
        productName: "Microsoft Entra ID",
        work: async (): Promise<string> => {
          return "stored";
        },
      }),
    ).resolves.toBe("stored");
    expect(warnings[0]).toContain("without the product lock");
    expect(warnings[0]).toContain("Valkey is not reachable");
  });

  test("the lock is released when the work fails, and a release that fails is logged, never thrown", async () => {
    const lock: {
      taken: Array<{ namespace: string; key: string }>;
      released: number;
    } = installLock();

    await expect(
      SecurityEventStoreOnce.withProductLock({
        projectId: PROJECT_ID,
        productName: "AWS CloudTrail",
        work: async (): Promise<void> => {
          throw new Error("insert refused");
        },
      }),
    ).rejects.toThrow("insert refused");
    expect(lock.released).toBe(1);

    const errors: Array<string> = [];

    getJestSpyOn(Semaphore, "release").mockRejectedValue(
      new Error("lock expired") as never,
    );
    getJestSpyOn(logger, "error").mockImplementation(((message: string) => {
      errors.push(message);
    }) as never);

    await expect(
      SecurityEventStoreOnce.withProductLock({
        projectId: PROJECT_ID,
        productName: "AWS CloudTrail",
        work: async (): Promise<number> => {
          return 3;
        },
      }),
    ).resolves.toBe(3);
    expect(errors[0]).toContain("could not release the product lock");
  });
});

/*
 * #12238: the product lock is never kept on a timer, so a holder whose work
 * stalled cannot hold it for as long as its process lives. A look-up of
 * several reads keeps it between them, and before the insert after it.
 * Before, it lasted 30 seconds and was never kept, so a look-up that took
 * longer went on, and inserted, without it.
 */
describe("SecurityEventStoreOnce.withProductLock - keeping the lock", () => {
  function clock(): { advance: (ms: number) => void } {
    let nowMs: number = Date.parse("2026-10-30T12:00:00.000Z");

    jest.spyOn(Date, "now").mockImplementation((): number => {
      return nowMs;
    });

    return {
      advance: (ms: number): void => {
        nowMs += ms;
      },
    };
  }

  test("the lock outlasts a look-up read and an insert, and is kept no sooner than ten seconds after it was last kept", async () => {
    const mutex: SemaphoreMutex = {} as SemaphoreMutex;
    const lock: jest.Spied<typeof Semaphore.lock> = jest
      .spyOn(Semaphore, "lock")
      .mockResolvedValue(mutex as never);

    getJestSpyOn(Semaphore, "release").mockResolvedValue(undefined as never);

    const kept: Array<SemaphoreMutex> = [];

    getJestSpyOn(Semaphore, "keepLock").mockImplementation((async (
      held: SemaphoreMutex,
    ) => {
      kept.push(held);
      return true;
    }) as never);

    const time: { advance: (ms: number) => void } = clock();

    await SecurityEventStoreOnce.withProductLock({
      projectId: PROJECT_ID,
      productName: "Microsoft Entra ID",
      work: async (keepLock: KeepProductLock): Promise<void> => {
        // Just taken: nothing to keep.
        await keepLock();
        time.advance(PRODUCT_LOCK_KEEP_AFTER_MS - 1);
        await keepLock();
        time.advance(1);
        await keepLock();
        // Kept five seconds ago.
        time.advance(5000);
        await keepLock();
        time.advance(PRODUCT_LOCK_KEEP_AFTER_MS);
        await keepLock();
      },
    });

    expect(kept).toHaveLength(2);
    expect(kept[0]).toBe(mutex);
    expect(kept[1]).toBe(mutex);
    expect(lock.mock.calls[0]![0]).toMatchObject({
      lockTimeout: PRODUCT_LOCK_TIMEOUT_MS,
      refreshInterval: 0,
    });
    // One look-up read's time limit (30 s) and an insert fit in the lock.
    expect(PRODUCT_LOCK_TIMEOUT_MS).toBeGreaterThanOrEqual(60 * 1000);
    expect(PRODUCT_LOCK_KEEP_AFTER_MS).toBeLessThan(PRODUCT_LOCK_TIMEOUT_MS);
  });

  test("a lock that ran out is said so and not kept again; a keep that fails is logged, never thrown", async () => {
    getJestSpyOn(Semaphore, "lock").mockResolvedValue({} as never);

    const release: jest.Spied<typeof Semaphore.release> = jest
      .spyOn(Semaphore, "release")
      .mockResolvedValue(undefined as never);
    const keep: jest.Spied<typeof Semaphore.keepLock> = jest
      .spyOn(Semaphore, "keepLock")
      .mockRejectedValueOnce(new Error("Valkey went away") as never)
      .mockResolvedValueOnce(false as never);
    const warnings: Array<string> = [];

    getJestSpyOn(logger, "warn").mockImplementation(((message: string) => {
      warnings.push(message);
    }) as never);

    const time: { advance: (ms: number) => void } = clock();

    await expect(
      SecurityEventStoreOnce.withProductLock({
        projectId: PROJECT_ID,
        productName: "AWS CloudTrail",
        work: async (keepLock: KeepProductLock): Promise<string> => {
          time.advance(PRODUCT_LOCK_KEEP_AFTER_MS);
          await keepLock();
          time.advance(PRODUCT_LOCK_KEEP_AFTER_MS);
          await keepLock();
          time.advance(PRODUCT_LOCK_KEEP_AFTER_MS);
          await keepLock();

          return "stored";
        },
      }),
    ).resolves.toBe("stored");

    expect(keep).toHaveBeenCalledTimes(2);
    expect(warnings).toEqual([
      expect.stringContaining("could not keep the product lock"),
      expect.stringContaining("ran out before they were stored"),
    ]);
    expect(warnings[0]).toContain("Valkey went away");
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("without the lock there is nothing to keep", async () => {
    getJestSpyOn(Semaphore, "lock").mockRejectedValue(
      new Error("Valkey is not reachable") as never,
    );
    getJestSpyOn(logger, "warn").mockImplementation((() => {}) as never);

    const keep: jest.Spied<typeof Semaphore.keepLock> = jest.spyOn(
      Semaphore,
      "keepLock",
    );
    const time: { advance: (ms: number) => void } = clock();

    await SecurityEventStoreOnce.withProductLock({
      projectId: PROJECT_ID,
      productName: "Microsoft Entra ID",
      work: async (keepLock: KeepProductLock): Promise<void> => {
        time.advance(PRODUCT_LOCK_TIMEOUT_MS);
        await keepLock();
      },
    });

    expect(keep).not.toHaveBeenCalled();
  });
});
