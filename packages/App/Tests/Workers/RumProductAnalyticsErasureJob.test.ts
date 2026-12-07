import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import RumSessionErasureRequest, {
  RumSessionErasureRequestStatus,
  RumSessionErasureRequestType,
} from "Common/Models/DatabaseModels/RumSessionErasureRequest";
import RumSessionErasureRequestService from "Common/Server/Services/RumSessionErasureRequestService";
import RumSessionPinService from "Common/Server/Services/RumSessionPinService";
import ProjectService from "Common/Server/Services/ProjectService";
import LogService from "Common/Server/Services/LogService";
import SpanService from "Common/Server/Services/SpanService";
import ExceptionInstanceService from "Common/Server/Services/ExceptionInstanceService";
import RumSessionChunkService from "Common/Server/Services/RumSessionChunkService";
import RumSessionService from "Common/Server/Services/RumSessionService";
import RumProductAnalyticsSessionService from "Common/Server/Services/RumProductAnalyticsSessionService";
import RumProductAnalyticsUserService from "Common/Server/Services/RumProductAnalyticsUserService";
import RumProductAnalyticsEventService from "Common/Server/Services/RumProductAnalyticsEventService";
import {
  ClickhouseExecuteOptions,
  MigrationExecuteOptions,
} from "Common/Server/Services/AnalyticsDatabaseService";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import SessionReplayIdentity from "Common/Server/Utils/SessionReplay/SessionReplayIdentity";
import PreviousEncryptionSecret from "Common/Server/Utils/EncryptionSecretRotation/PreviousEncryptionSecret";
import crypto from "crypto";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Session replay erasure, as it reaches product analytics (issue #6444).
 *
 * Product analytics keeps a session's summary for 13 months, longer than
 * most recordings, so the job erases it twice over: by id with every batch
 * of recordings (the anonymous first row of a session somebody signed in
 * during included), and - once a request has erased every recording it
 * will - by subject, for what only product analytics still holds. The
 * events every session sent (part two), recorded or not, go wherever the
 * summaries go, and a user's events by key too. These tests drive the job
 * with every ClickHouse call answered in memory and pin which tables each
 * request type reaches, in what order, and when a request comes back for
 * another run.
 */

jest.mock("../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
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

/* In-memory Redis: the tombstone set and the finalizer's activity sets. */
const sets: Map<string, Set<string>> = new Map<string, Set<string>>();

jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: (): unknown => {
        return {
          sadd: (
            key: string,
            members: Array<string> | string,
          ): Promise<number> => {
            const set: Set<string> = sets.get(key) || new Set<string>();

            for (const member of Array.isArray(members) ? members : [members]) {
              set.add(member);
            }

            sets.set(key, set);
            return Promise.resolve(set.size);
          },
          smembers: (key: string): Promise<Array<string>> => {
            return Promise.resolve(Array.from(sets.get(key) || []));
          },
          sismember: (key: string, member: string): Promise<number> => {
            return Promise.resolve(sets.get(key)?.has(member) ? 1 : 0);
          },
          expire: (): Promise<number> => {
            return Promise.resolve(1);
          },
          del: (key: string): Promise<number> => {
            return Promise.resolve(sets.delete(key) ? 1 : 0);
          },
          zscan: (): Promise<[string, Array<string>]> => {
            return Promise.resolve(["0", []]);
          },
          zrem: (): Promise<number> => {
            return Promise.resolve(0);
          },
        };
      },
      isConnected: (): boolean => {
        return true;
      },
    },
  };
});

import {
  MAX_SESSION_IDS_PER_REQUEST_PER_RUN,
  ProductAnalyticsErasureResult,
  eraseProductAnalyticsSubject,
  getErasedSessionsKey,
  getErasureUserKeysKey,
  processErasureRequest,
} from "../../FeatureSet/Workers/Jobs/Rum/ProcessSessionErasureRequests";

const projectId: ObjectID = new ObjectID("6600000000000000000000a1");
const applicationId: ObjectID = new ObjectID("6600000000000000000000b1");
const requestId: ObjectID = new ObjectID("6600000000000000000000d4");
const databaseName: string = "oneuptime";
const userKey: string = "c".repeat(64);
const sessionA: string = "1f0c9a4b6d2e47f8a1b3c5d7e9f00112";
const sessionB: string = "2a1d0b5c7e3f48a9b2c4d6e8f0a11223";
const expiredSession: string = "3b2e1c6d8f4059b0c3d5e7f9a1b22334";
/* A session the replay sample left out: only its events name it. */
const unrecordedSession: string = "4c3f2d7e9a5160c1d4e6f8a0b2c33445";

type TableLabel =
  | "chunks"
  | "headers"
  | "logs"
  | "spans"
  | "exceptions"
  | "analyticsSessions"
  | "analyticsUsers"
  | "analyticsEvents";

interface Delete {
  label: TableLabel;
  /* The bound values of the statement, ids lists flattened. */
  values: Array<unknown>;
  statement: Statement;
  options: ClickhouseExecuteOptions | undefined;
}

type AnalyticsLabel =
  | "analyticsSessions"
  | "analyticsUsers"
  | "analyticsEvents";

interface Count {
  label: AnalyticsLabel;
  /* The bound values of the statement, ids lists flattened. */
  values: Array<unknown>;
  statement: Statement;
}

interface Harness {
  deletes: Array<Delete>;
  /*
   * Lookups that read product analytics, in the order they were asked:
   * its session table, then its events table.
   */
  analyticsLookups: Array<Statement>;
  /*
   * The counts taken before each product analytics delete (issue #6628),
   * in the order they were asked.
   */
  analyticsCounts: Array<Count>;
  /* Every ClickHouse call in order: "count:<label>" or "delete:<label>". */
  order: Array<string>;
}

function resultSetOf(rows: Array<JSONObject>): unknown {
  return {
    json: (): Promise<{ data: Array<JSONObject> }> => {
      return Promise.resolve({ data: rows });
    },
  };
}

function boundValues(statement: Statement): Array<unknown> {
  return Object.values(statement.query_params).flatMap((value: unknown) => {
    return Array.isArray(value) ? value : [value];
  });
}

function isCount(statement: Statement): boolean {
  return statement.query.includes(" AS paRows FROM ");
}

const SESSION_ID_PATTERN: RegExp = /^[0-9a-f]{32}$/;

/* The session ids a statement binds: every 32-hex value. */
function boundSessionIds(statement: Statement): Array<string> {
  return boundValues(statement).filter((value: unknown): value is string => {
    return typeof value === "string" && SESSION_ID_PATTERN.test(value);
  });
}

/* One row per session id a count binds; 4 for a count by key or range. */
function defaultCountRows(statement: Statement): number {
  const ids: Array<string> = boundSessionIds(statement);

  return ids.length > 0 ? ids.length : 4;
}

function hexIds(count: number, seed: string): Array<string> {
  return Array.from({ length: count }, (_unused: unknown, index: number) => {
    return `${seed}${index.toString(16).padStart(32 - seed.length, "0")}`;
  });
}

/*
 * Every ClickHouse call the job makes, answered in memory: the header
 * lookup finds `headerSessions`, product analytics' own lookup finds
 * `analyticsSessions` in its session table and `eventSessions` (none,
 * unless given) in its events table, and every delete is recorded instead
 * of run.
 */
function installHarness(data: {
  headerSessions: Array<string>;
  analyticsSessions: Array<string>;
  eventSessions?: Array<string> | undefined;
  failAnalyticsDelete?: boolean | undefined;
  /*
   * What each count answers, per table, from the statement it was asked
   * (by default: one row per session id it binds, else 4).
   */
  countRows?:
    | ((label: AnalyticsLabel, statement: Statement) => number)
    | undefined;
}): Harness {
  const harness: Harness = {
    deletes: [],
    analyticsLookups: [],
    analyticsCounts: [],
    order: [],
  };

  /*
   * A count (SELECT ... AS paRows) is answered and recorded apart from the
   * lookups, which return session ids.
   */
  const answerCount: (
    label: AnalyticsLabel,
    statement: Statement,
  ) => Promise<unknown> = (
    label: AnalyticsLabel,
    statement: Statement,
  ): Promise<unknown> => {
    harness.analyticsCounts.push({
      label: label,
      values: boundValues(statement),
      statement: statement,
    });
    harness.order.push(`count:${label}`);

    const rows: number = data.countRows
      ? data.countRows(label, statement)
      : defaultCountRows(statement);

    return Promise.resolve(resultSetOf([{ paRows: rows }]));
  };

  jest
    .spyOn(RumSessionService, "executeQuery")
    .mockImplementation(((): Promise<unknown> => {
      return Promise.resolve(
        resultSetOf(
          data.headerSessions.map((sessionId: string): JSONObject => {
            return { sessionId: sessionId };
          }),
        ),
      );
    }) as never);

  jest
    .spyOn(RumSessionChunkService, "executeQuery")
    .mockResolvedValue(resultSetOf([{ chunkCount: 2 }]) as never);

  /* No stamped spans: the trace-id path has its own file. */
  jest
    .spyOn(SpanService, "executeQuery")
    .mockResolvedValue(resultSetOf([]) as never);

  jest
    .spyOn(RumProductAnalyticsSessionService, "executeQuery")
    .mockImplementation(((statement: Statement): Promise<unknown> => {
      if (isCount(statement)) {
        return answerCount("analyticsSessions", statement);
      }

      harness.analyticsLookups.push(statement);

      return Promise.resolve(
        resultSetOf(
          data.analyticsSessions.map((sessionId: string): JSONObject => {
            return { paSessionId: sessionId };
          }),
        ),
      );
    }) as never);

  jest
    .spyOn(RumProductAnalyticsUserService, "executeQuery")
    .mockImplementation(((statement: Statement): Promise<unknown> => {
      return answerCount("analyticsUsers", statement);
    }) as never);

  jest
    .spyOn(RumProductAnalyticsEventService, "executeQuery")
    .mockImplementation(((statement: Statement): Promise<unknown> => {
      if (isCount(statement)) {
        return answerCount("analyticsEvents", statement);
      }

      harness.analyticsLookups.push(statement);

      return Promise.resolve(
        resultSetOf(
          (data.eventSessions || []).map((sessionId: string): JSONObject => {
            return { paSessionId: sessionId };
          }),
        ),
      );
    }) as never);

  const services: Array<{ label: TableLabel; service: unknown }> = [
    { label: "chunks", service: RumSessionChunkService },
    { label: "headers", service: RumSessionService },
    { label: "logs", service: LogService },
    { label: "spans", service: SpanService },
    { label: "exceptions", service: ExceptionInstanceService },
    { label: "analyticsSessions", service: RumProductAnalyticsSessionService },
    { label: "analyticsUsers", service: RumProductAnalyticsUserService },
    { label: "analyticsEvents", service: RumProductAnalyticsEventService },
  ];

  for (const entry of services) {
    jest
      .spyOn(
        entry.service as {
          execute: (
            statement: Statement,
            options?: ClickhouseExecuteOptions,
          ) => Promise<unknown>;
        },
        "execute",
      )
      .mockImplementation(((
        statement: Statement,
        options?: ClickhouseExecuteOptions,
      ): Promise<unknown> => {
        if (
          data.failAnalyticsDelete &&
          entry.label.startsWith("analytics") &&
          !statement.query.includes("sessionId IN")
        ) {
          return Promise.reject(new Error("Too many mutations"));
        }

        harness.deletes.push({
          label: entry.label,
          values: boundValues(statement),
          statement: statement,
          options: options,
        });

        if (entry.label.startsWith("analytics")) {
          harness.order.push(`delete:${entry.label}`);
        }

        return Promise.resolve({});
      }) as never);
  }

  jest.spyOn(RumSessionPinService, "deleteBy").mockResolvedValue(0 as never);

  return harness;
}

interface RequestHarness {
  markCompleted: ReturnType<typeof jest.fn>;
  updateOneById: ReturnType<typeof jest.fn>;
  markFailed: ReturnType<typeof jest.fn>;
}

function installRequestHarness(): RequestHarness {
  jest
    .spyOn(RumSessionErasureRequestService, "markInProgress")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(ProjectService, "sendEmailToProjectOwners")
    .mockResolvedValue(undefined as never);

  return {
    markCompleted: jest
      .spyOn(RumSessionErasureRequestService, "markCompleted")
      .mockResolvedValue(undefined as never) as unknown as ReturnType<
      typeof jest.fn
    >,
    updateOneById: jest
      .spyOn(RumSessionErasureRequestService, "updateOneById")
      .mockResolvedValue(undefined as never) as unknown as ReturnType<
      typeof jest.fn
    >,
    markFailed: jest
      .spyOn(RumSessionErasureRequestService, "markFailed")
      .mockResolvedValue(undefined as never) as unknown as ReturnType<
      typeof jest.fn
    >,
  };
}

function requestOf(data: {
  requestType?: RumSessionErasureRequestType | undefined;
  targetValue?: string | undefined;
  rumApplicationId?: ObjectID | undefined;
  startDate?: Date | undefined;
  endDate?: Date | undefined;
  attempts?: number | undefined;
  withoutProject?: boolean | undefined;
  productAnalyticsRowsDeleted?: number | undefined;
}): RumSessionErasureRequest {
  const request: RumSessionErasureRequest = new RumSessionErasureRequest();

  request.id = requestId;
  request.attempts = data.attempts || 0;

  if (data.productAnalyticsRowsDeleted !== undefined) {
    request.productAnalyticsRowsDeleted = data.productAnalyticsRowsDeleted;
  }

  if (!data.withoutProject) {
    request.projectId = projectId;
  }

  if (data.requestType) {
    request.requestType = data.requestType;
  }

  if (data.targetValue !== undefined) {
    request.targetValue = data.targetValue;
  }

  if (data.rumApplicationId) {
    request.rumApplicationId = data.rumApplicationId;
  }

  if (data.startDate) {
    request.startDate = data.startDate;
  }

  if (data.endDate) {
    request.endDate = data.endDate;
  }

  return request;
}

function labels(deletes: Array<Delete>): Array<TableLabel> {
  return deletes.map((entry: Delete): TableLabel => {
    return entry.label;
  });
}

function analyticsDeletes(deletes: Array<Delete>): Array<Delete> {
  return deletes.filter((entry: Delete): boolean => {
    return entry.label.startsWith("analytics");
  });
}

beforeEach(() => {
  sets.clear();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("each batch takes product analytics' summaries and events of its sessions", () => {
  test("by id, before the header, in the batch's own mutation shape", async () => {
    const harness: Harness = installHarness({
      headerSessions: [],
      analyticsSessions: [],
    });
    installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.BySessionId,
        targetValue: `${sessionA},${sessionB}`,
      }),
    });

    expect(labels(harness.deletes)).toEqual([
      "chunks",
      "logs",
      "spans",
      "exceptions",
      "analyticsSessions",
      "analyticsEvents",
      "headers",
    ]);

    /* The summaries, then the events those sessions sent. */
    const byId: Array<[Delete, AnalyticsTableName]> = [
      [harness.deletes[4]!, AnalyticsTableName.RumProductAnalyticsSession],
      [harness.deletes[5]!, AnalyticsTableName.RumProductAnalyticsEvent],
    ];

    for (const [entry, tableName] of byId) {
      expect(entry.statement.query).toContain("ALTER TABLE");
      expect(entry.statement.query).toContain("ON CLUSTER");
      expect(entry.statement.query).toContain("sessionId IN");
      expect(entry.values).toContain(`${tableName}Local`);
      expect(entry.values).toEqual(
        expect.arrayContaining([projectId.toString(), sessionA, sessionB]),
      );
      expect(entry.options).toBe(MigrationExecuteOptions);
    }
  });

  test("an id list needs nothing more: no lookup, no subject delete", async () => {
    const harness: Harness = installHarness({
      headerSessions: [],
      analyticsSessions: [sessionA],
      eventSessions: [sessionA],
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.BySessionId,
        targetValue: sessionA,
      }),
    });

    expect(harness.analyticsLookups).toEqual([]);
    /* The batch's own two, by id. */
    expect(labels(analyticsDeletes(harness.deletes))).toEqual([
      "analyticsSessions",
      "analyticsEvents",
    ]);
    expect(requests.markCompleted).toHaveBeenCalledTimes(1);
  });
});

describe("a user's erasure reaches what only product analytics still holds", () => {
  test("their sessions are looked up in product analytics and deleted by id, then their monthly rows", async () => {
    const harness: Harness = installHarness({
      headerSessions: [sessionA],
      /* sessionA was just queued for deletion; expiredSession's recording is long gone. */
      analyticsSessions: [sessionA, expiredSession],
      /* The events name the sessions the replay sample left out too. */
      eventSessions: [sessionA, unrecordedSession],
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
      }),
    });

    /* Asked of the session summaries and of the events, each capped like a run. */
    expect(harness.analyticsLookups).toHaveLength(2);

    const lookedUpIn: Array<AnalyticsTableName> = [
      AnalyticsTableName.RumProductAnalyticsSession,
      AnalyticsTableName.RumProductAnalyticsEvent,
    ];

    harness.analyticsLookups.forEach((lookup: Statement, index: number) => {
      expect(lookup.query).toContain("identifiedUserKey = ");
      expect(Object.values(lookup.query_params)).toContain(lookedUpIn[index]);
      expect(Object.values(lookup.query_params)).toContain(userKey);
      expect(Object.values(lookup.query_params)).toContain(
        MAX_SESSION_IDS_PER_REQUEST_PER_RUN,
      );
    });

    /*
     * The batch's own deletes, then the subject's: summaries and events by
     * id, months by key, and the events that named the user by key.
     */
    expect(labels(analyticsDeletes(harness.deletes))).toEqual([
      "analyticsSessions",
      "analyticsEvents",
      "analyticsSessions",
      "analyticsEvents",
      "analyticsUsers",
      "analyticsEvents",
    ]);

    const subjectSessions: Delete = analyticsDeletes(harness.deletes)[2]!;
    const subjectEvents: Delete = analyticsDeletes(harness.deletes)[3]!;

    for (const entry of [subjectSessions, subjectEvents]) {
      /* Every session either lookup found, each once. */
      expect(entry.values).toEqual(
        expect.arrayContaining([sessionA, expiredSession, unrecordedSession]),
      );
      expect(
        entry.values.filter((value: unknown): boolean => {
          return value === sessionA;
        }),
      ).toHaveLength(1);
      expect(entry.options).toBe(MigrationExecuteOptions);
    }

    expect(subjectEvents.values).toContain(
      `${AnalyticsTableName.RumProductAnalyticsEvent}Local`,
    );

    const months: Delete = analyticsDeletes(harness.deletes)[4]!;

    expect(months.statement.query).toContain("personKey = ");
    expect(months.values).toContain(`u:${userKey}`);
    expect(months.values).toContain(
      `${AnalyticsTableName.RumProductAnalyticsUser}Local`,
    );
    expect(months.options).toBe(MigrationExecuteOptions);

    const userEvents: Delete = analyticsDeletes(harness.deletes)[5]!;

    expect(userEvents.statement.query).toContain("identifiedUserKey = ");
    expect(userEvents.statement.query).not.toContain("sessionId");
    expect(userEvents.values).toContain(userKey);
    expect(userEvents.values).toContain(
      `${AnalyticsTableName.RumProductAnalyticsEvent}Local`,
    );
    expect(userEvents.options).toBe(MigrationExecuteOptions);

    /* The subject's deletes come after every recording's. */
    expect(labels(harness.deletes).indexOf("headers")).toBeLessThan(
      harness.deletes.indexOf(subjectSessions),
    );

    expect(requests.markCompleted).toHaveBeenCalledTimes(1);
    expect(requests.updateOneById).not.toHaveBeenCalled();
  });

  test("a user with no recordings left is still erased from product analytics", async () => {
    const harness: Harness = installHarness({
      headerSessions: [],
      analyticsSessions: [expiredSession],
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
      }),
    });

    expect(labels(harness.deletes)).toEqual([
      "analyticsSessions",
      "analyticsEvents",
      "analyticsUsers",
      "analyticsEvents",
    ]);
    expect(harness.deletes[0]!.values).toContain(expiredSession);
    expect(harness.deletes[1]!.values).toContain(expiredSession);
    expect(requests.markCompleted).toHaveBeenCalledTimes(1);
  });

  /*
   * An ENCRYPTION_SECRET rotation leaves the keys ClickHouse holds as they
   * are (#13027): the person's rows from before it carry the key the
   * previous secret made, and from before an earlier rotation another. The
   * request names one key; the job finds the person's reference beside it,
   * and erases their sessions and product analytics rows under every key.
   */
  test("after a rotation, the person's rows under every key of theirs go, whichever key the request names", async () => {
    const previousSecret: string = "the-old-key-9d8c7b6a5f4e3d2c1b0a";

    jest
      .spyOn(PreviousEncryptionSecret, "get")
      .mockReturnValue(new ObjectID(previousSecret));

    const keyNow: string = SessionReplayIdentity.buildUserKey({
      projectId: projectId,
      userRef: "jane@example.com",
    });
    const keyBefore: string = crypto
      .createHmac("sha256", `${previousSecret}:${projectId.toString()}`)
      .update("jane@example.com")
      .digest("hex");
    // A session from before an earlier rotation, whose secret is long gone.
    const keyLongBefore: string = "e".repeat(64);

    for (const requestKey of [keyNow, keyBefore]) {
      sets.clear();

      const harness: Harness = installHarness({
        headerSessions: [],
        analyticsSessions: [expiredSession],
      });
      const requests: RequestHarness = installRequestHarness();
      const headerReads: Array<Statement> = [];

      jest.spyOn(RumSessionService, "executeQuery").mockImplementation(((
        statement: Statement,
      ): Promise<unknown> => {
        headerReads.push(statement);

        if (statement.query.includes("AS subjectLabel")) {
          return Promise.resolve(
            resultSetOf([{ subjectLabel: "jane@example.com" }]),
          );
        }

        if (statement.query.includes("AS subjectKey")) {
          return Promise.resolve(
            resultSetOf([
              { subjectKey: keyLongBefore },
              { subjectKey: keyNow },
            ]),
          );
        }

        return Promise.resolve(
          resultSetOf([{ sessionId: sessionA }, { sessionId: sessionB }]),
        );
      }) as never);

      await processErasureRequest({
        databaseName: databaseName,
        request: requestOf({
          requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
          targetValue: requestKey,
        }),
      });

      const everyKey: Array<string> = [keyNow, keyBefore, keyLongBefore];

      // The person's sessions, under any of their keys.
      const sessionLookup: Statement = headerReads.find(
        (statement: Statement): boolean => {
          return statement.query.includes("AS sessionId");
        },
      )!;

      expect(sessionLookup.query).toMatch(
        /identifiedUserKey IN \(\{p\d+:Array\(String\)\}\)/,
      );
      expect(boundValues(sessionLookup)).toEqual(
        expect.arrayContaining(everyKey),
      );

      // The reference was read, and never sent back as it is.
      for (const statement of headerReads) {
        expect(JSON.stringify(statement.query_params)).not.toContain(
          "jane@example.com",
        );
      }

      // Their sessions in product analytics, and their monthly rows and events by key.
      for (const lookup of harness.analyticsLookups) {
        expect(boundValues(lookup)).toEqual(expect.arrayContaining(everyKey));
      }

      const months: Delete = analyticsDeletes(harness.deletes).find(
        (entry: Delete): boolean => {
          return entry.label === "analyticsUsers";
        },
      )!;

      expect(months.statement.query).toMatch(
        /personKey IN \(\{p\d+:Array\(String\)\}\)/,
      );
      expect(months.values).toEqual(
        expect.arrayContaining(
          everyKey.map((key: string): string => {
            return `u:${key}`;
          }),
        ),
      );

      const userEvents: Delete = analyticsDeletes(harness.deletes).find(
        (entry: Delete): boolean => {
          return (
            entry.label === "analyticsEvents" &&
            !entry.statement.query.includes("sessionId")
          );
        },
      )!;

      expect(userEvents.values).toEqual(expect.arrayContaining(everyKey));
      expect(requests.markCompleted).toHaveBeenCalledTimes(1);
      // What the job remembered for the request goes with it.
      expect(sets.has(getErasureUserKeysKey(requestId.toString()))).toBe(false);

      jest.restoreAllMocks();
      jest
        .spyOn(PreviousEncryptionSecret, "get")
        .mockReturnValue(new ObjectID(previousSecret));
    }
  });

  test("a request scoped to an application looks up and deletes in it only", async () => {
    const harness: Harness = installHarness({
      headerSessions: [],
      analyticsSessions: [expiredSession],
    });
    installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
        rumApplicationId: applicationId,
      }),
    });

    /* Both lookups: the session summaries and the events. */
    expect(harness.analyticsLookups).toHaveLength(2);

    for (const lookup of harness.analyticsLookups) {
      expect(lookup.query).toContain("AND rumApplicationId = ");
      expect(Object.values(lookup.query_params)).toContain(
        applicationId.toString(),
      );
    }

    /* Summaries and events by id, months, and the user's events by key. */
    expect(analyticsDeletes(harness.deletes)).toHaveLength(4);

    for (const entry of analyticsDeletes(harness.deletes)) {
      expect(entry.statement.query).toContain("AND rumApplicationId = ");
      expect(entry.values).toContain(applicationId.toString());
    }
  });

  test("a full page of the user's sessions brings the request back next run, uncharged", async () => {
    const ids: Array<string> = hexIds(MAX_SESSION_IDS_PER_REQUEST_PER_RUN, "e");
    const harness: Harness = installHarness({
      headerSessions: [],
      analyticsSessions: ids,
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
      }),
    });

    /*
     * Ten mutations of a thousand ids on the summaries and ten on the
     * events, and nothing by key: the monthly rows and the user's events
     * by key wait for the pass that finds the last of their sessions, so
     * the sessions the next pass looks up still have the rows it finds
     * them by.
     */
    expect(analyticsDeletes(harness.deletes)).toHaveLength(20);

    for (const entry of analyticsDeletes(harness.deletes)) {
      expect(entry.label).not.toBe("analyticsUsers");
      expect(entry.statement.query).toContain("sessionId IN");
    }

    expect(requests.markCompleted).not.toHaveBeenCalled();
    expect(requests.updateOneById).toHaveBeenCalledTimes(1);

    const update: { data: Record<string, unknown> } = requests.updateOneById
      .mock.calls[0]![0] as never;

    expect(update.data["status"]).toBe(RumSessionErasureRequestStatus.Pending);
    expect(update.data["attempts"]).toBeUndefined();
    /* Counted by id: a summary and an event row per session (the harness's answer). */
    expect(update.data["productAnalyticsRowsDeleted"]).toBe(
      2 * MAX_SESSION_IDS_PER_REQUEST_PER_RUN,
    );
  });

  test("a full page of the user's sessions in the events alone brings the request back too", async () => {
    const ids: Array<string> = hexIds(MAX_SESSION_IDS_PER_REQUEST_PER_RUN, "d");
    const harness: Harness = installHarness({
      headerSessions: [],
      analyticsSessions: [],
      eventSessions: ids,
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
      }),
    });

    expect(analyticsDeletes(harness.deletes)).toHaveLength(20);

    expect(requests.markCompleted).not.toHaveBeenCalled();
    expect(requests.updateOneById).toHaveBeenCalledTimes(1);

    const update: { data: Record<string, unknown> } = requests.updateOneById
      .mock.calls[0]![0] as never;

    expect(update.data["status"]).toBe(RumSessionErasureRequestStatus.Pending);
    expect(update.data["attempts"]).toBeUndefined();
  });

  test("a run the header lookup cut off leaves product analytics for the run that finishes", async () => {
    const ids: Array<string> = hexIds(MAX_SESSION_IDS_PER_REQUEST_PER_RUN, "f");

    /* Every one already tombstoned: their mutations are in flight. */
    sets.set(getErasedSessionsKey(projectId.toString()), new Set(ids));

    const harness: Harness = installHarness({
      headerSessions: ids,
      analyticsSessions: [expiredSession],
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
      }),
    });

    expect(harness.analyticsLookups).toEqual([]);
    expect(analyticsDeletes(harness.deletes)).toEqual([]);
    expect(requests.markCompleted).not.toHaveBeenCalled();
    expect(requests.updateOneById).toHaveBeenCalledTimes(1);
  });

  test("a failed product analytics delete is retried, not reported complete", async () => {
    installHarness({
      headerSessions: [],
      analyticsSessions: [],
      failAnalyticsDelete: true,
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
      }),
    });

    expect(requests.markCompleted).not.toHaveBeenCalled();
    expect(requests.markFailed).not.toHaveBeenCalled();

    const update: { data: Record<string, unknown> } = requests.updateOneById
      .mock.calls[0]![0] as never;

    expect(update.data["status"]).toBe(RumSessionErasureRequestStatus.Pending);
    expect(update.data["attempts"]).toBe(1);
    expect(String(update.data["failureReason"])).toContain(
      "Too many mutations",
    );
  });
});

describe("an application's and a date range's erasure", () => {
  test("an application loses every row of it in every table, without a lookup", async () => {
    const harness: Harness = installHarness({
      headerSessions: [sessionA],
      analyticsSessions: [],
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByRumApplication,
        targetValue: applicationId.toString(),
      }),
    });

    expect(harness.analyticsLookups).toEqual([]);

    /*
     * The batch takes nothing from product analytics: the application's
     * rows go with its application-wide deletes, last, which the batch's
     * by id would only match again - and count twice (issue #6628).
     */
    const subject: Array<Delete> = analyticsDeletes(harness.deletes);

    expect(labels(subject)).toEqual([
      "analyticsSessions",
      "analyticsUsers",
      "analyticsEvents",
    ]);
    expect(labels(harness.deletes).indexOf("headers")).toBeLessThan(
      harness.deletes.indexOf(subject[0]!),
    );

    for (const entry of subject) {
      expect(entry.statement.query).toContain("AND rumApplicationId = ");
      expect(entry.statement.query).not.toContain("sessionId IN");
      expect(entry.values).toContain(applicationId.toString());
      expect(entry.values).toContain(projectId.toString());
    }

    expect(requests.markCompleted).toHaveBeenCalledTimes(1);
  });

  test("a date range loses the summaries of sessions that started in it and the events that happened in it, and keeps the monthly rows", async () => {
    const startDate: Date = new Date("2026-01-01T00:00:00.000Z");
    const endDate: Date = new Date("2026-02-01T00:00:00.000Z");
    const harness: Harness = installHarness({
      headerSessions: [],
      analyticsSessions: [],
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByDateRange,
        startDate: startDate,
        endDate: endDate,
      }),
    });

    expect(labels(harness.deletes)).toEqual([
      "analyticsSessions",
      "analyticsEvents",
    ]);
    expect(harness.deletes[0]!.statement.query).toContain("startTime >= ");
    expect(harness.deletes[0]!.statement.query).toContain("startTime <= ");
    expect(harness.deletes[1]!.statement.query).toContain(" AND time >= ");
    expect(harness.deletes[1]!.statement.query).toContain(" AND time <= ");
    expect(harness.deletes[1]!.statement.query).not.toContain("startTime");
    expect(requests.markCompleted).toHaveBeenCalledTimes(1);
  });
});

describe("eraseProductAnalyticsSubject", () => {
  test("says how much it did", async () => {
    installHarness({
      headerSessions: [],
      analyticsSessions: [sessionA, sessionB],
      eventSessions: [sessionB, unrecordedSession],
    });

    const result: ProductAnalyticsErasureResult =
      await eraseProductAnalyticsSubject({
        databaseName: databaseName,
        request: requestOf({
          requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
          targetValue: userKey,
        }),
      });

    /*
     * Summaries and events by id, months and events by key; the sessions
     * either lookup found, each counted once: a summary and an event row
     * for each of the three (the harness's answer), and the four monthly
     * rows. The events by key are not counted again.
     */
    expect(result).toEqual({
      deletesSubmitted: 4,
      userSessionsFound: 3,
      moreMayRemain: false,
      rowsDeleted: 3 + 3 + 4,
    });
  });

  test("refuses a request with no project or no type before reading anything", async () => {
    const harness: Harness = installHarness({
      headerSessions: [],
      analyticsSessions: [],
    });

    await expect(
      eraseProductAnalyticsSubject({
        databaseName: databaseName,
        request: requestOf({
          requestType: RumSessionErasureRequestType.ByRumApplication,
          targetValue: applicationId.toString(),
          withoutProject: true,
        }),
      }),
    ).rejects.toThrow("no projectId");

    await expect(
      eraseProductAnalyticsSubject({
        databaseName: databaseName,
        request: requestOf({ targetValue: applicationId.toString() }),
      }),
    ).rejects.toThrow("no request type");

    expect(harness.deletes).toEqual([]);
  });

  test("a user request with an empty key reads and deletes nothing", async () => {
    const harness: Harness = installHarness({
      headerSessions: [],
      analyticsSessions: [sessionA],
    });

    await expect(
      eraseProductAnalyticsSubject({
        databaseName: databaseName,
        request: requestOf({
          requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
          targetValue: "  ",
        }),
      }),
    ).rejects.toThrow("no user key");

    expect(harness.analyticsLookups).toEqual([]);
    expect(harness.deletes).toEqual([]);
  });
});

/*
 * How many product analytics rows a request removed (issue #6628). A
 * ClickHouse delete returns no count, so each delete's rows are counted
 * under its own filter just before it is queued, and a row must count once
 * however many of the request's deletes reach it before the first lands.
 */
describe("a request counts the product analytics rows it removes", () => {
  function completedWith(requests: RequestHarness): Record<string, unknown> {
    expect(requests.markCompleted).toHaveBeenCalledTimes(1);

    return requests.markCompleted.mock.calls[0]![0] as Record<string, unknown>;
  }

  function countsOf(harness: Harness, label: AnalyticsLabel): Array<Count> {
    return harness.analyticsCounts.filter((count: Count): boolean => {
      return count.label === label;
    });
  }

  test("an id list counts its sessions' summaries and events, before it deletes them", async () => {
    const harness: Harness = installHarness({
      headerSessions: [],
      analyticsSessions: [],
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.BySessionId,
        targetValue: `${sessionA},${sessionB}`,
      }),
    });

    /* Every count of the batch first, then its deletes. */
    expect(harness.order).toEqual([
      "count:analyticsSessions",
      "count:analyticsEvents",
      "delete:analyticsSessions",
      "delete:analyticsEvents",
    ]);

    for (const count of harness.analyticsCounts) {
      expect(count.statement.query).toMatch(/^SELECT toFloat64\(/);
      expect(count.statement.query).toContain(" AS paRows FROM ");
      expect(count.statement.query).toContain("sessionId IN");
      expect(count.values).toEqual(
        expect.arrayContaining([projectId.toString(), sessionA, sessionB]),
      );
    }

    /* A summary once, however many writes of it are unmerged; every event. */
    expect(
      countsOf(harness, "analyticsSessions")[0]!.statement.query,
    ).toContain("uniqExact(sessionId)");
    expect(countsOf(harness, "analyticsEvents")[0]!.statement.query).toContain(
      "count()",
    );

    /* Read across the cluster: the Distributed table, not a shard's own. */
    expect(countsOf(harness, "analyticsSessions")[0]!.values).toContain(
      AnalyticsTableName.RumProductAnalyticsSession,
    );

    expect(completedWith(requests)["productAnalyticsRowsDeleted"]).toBe(4);
  });

  test("a user's session a batch erased is deleted again by the subject, but counted once", async () => {
    const harness: Harness = installHarness({
      headerSessions: [sessionA],
      analyticsSessions: [sessionA, expiredSession],
      eventSessions: [sessionA, unrecordedSession],
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
      }),
    });

    /* The batch's counts name sessionA alone. */
    const batchSessions: Count = harness.analyticsCounts[0]!;
    const batchEvents: Count = harness.analyticsCounts[1]!;
    const subject: Array<Count> = harness.analyticsCounts.slice(2);

    expect(boundSessionIds(batchSessions.statement)).toEqual([sessionA]);
    expect(boundSessionIds(batchEvents.statement)).toEqual([sessionA]);

    /*
     * The subject counts the sessions no batch erased, then the user's
     * monthly rows; never the events by key.
     */
    expect(
      subject.map((count: Count): AnalyticsLabel => {
        return count.label;
      }),
    ).toEqual(["analyticsSessions", "analyticsEvents", "analyticsUsers"]);

    for (const count of subject.slice(0, 2)) {
      expect(boundSessionIds(count.statement).sort()).toEqual(
        [expiredSession, unrecordedSession].sort(),
      );
    }

    expect(subject[2]!.statement.query).toContain(
      "uniqExact(personKey, month)",
    );
    expect(subject[2]!.values).toContain(`u:${userKey}`);

    /* ...while its deletes still name every session it found. */
    const subjectDeletes: Array<Delete> = analyticsDeletes(
      harness.deletes,
    ).slice(2);

    expect(subjectDeletes[0]!.values).toEqual(
      expect.arrayContaining([sessionA, expiredSession, unrecordedSession]),
    );

    /* 1 + 1 for the batch; 2 + 2 by id and 4 months for the subject. */
    expect(completedWith(requests)["productAnalyticsRowsDeleted"]).toBe(10);
  });

  test("a session another request or an earlier pass tombstoned is not counted again", async () => {
    sets.set(
      getErasedSessionsKey(projectId.toString()),
      new Set([expiredSession]),
    );

    const harness: Harness = installHarness({
      headerSessions: [],
      analyticsSessions: [expiredSession, sessionB],
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
      }),
    });

    for (const label of ["analyticsSessions", "analyticsEvents"] as const) {
      expect(boundSessionIds(countsOf(harness, label)[0]!.statement)).toEqual([
        sessionB,
      ]);
    }

    expect(completedWith(requests)["productAnalyticsRowsDeleted"]).toBe(
      1 + 1 + 4,
    );
  });

  test("a retry does not trust the tombstones, and leaves out only the sessions its own batches counted", async () => {
    /* Tombstoned by the attempt that failed, whose counts were never kept. */
    sets.set(
      getErasedSessionsKey(projectId.toString()),
      new Set([expiredSession]),
    );

    const harness: Harness = installHarness({
      headerSessions: [sessionA],
      analyticsSessions: [sessionA, expiredSession],
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
        attempts: 1,
      }),
    });

    const subject: Array<Count> = harness.analyticsCounts.slice(2);

    for (const count of subject.slice(0, 2)) {
      expect(boundSessionIds(count.statement)).toEqual([expiredSession]);
    }

    /* 1 + 1 for the batch's sessionA, 1 + 1 and 4 months for the subject. */
    expect(completedWith(requests)["productAnalyticsRowsDeleted"]).toBe(8);
  });

  test("the user's sessions are tombstoned before product analytics deletes them", async () => {
    let tombstonedAtFirstDelete: Array<string> | null = null;

    installHarness({
      headerSessions: [],
      analyticsSessions: [expiredSession],
      eventSessions: [unrecordedSession],
      countRows: (): number => {
        if (tombstonedAtFirstDelete === null) {
          tombstonedAtFirstDelete = Array.from(
            sets.get(getErasedSessionsKey(projectId.toString())) || [],
          );
        }

        return 0;
      },
    });
    installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
      }),
    });

    /*
     * Read at the first count, which comes before every delete: by then
     * both sessions carry their tombstone.
     */
    expect(tombstonedAtFirstDelete).not.toBeNull();
    expect([...tombstonedAtFirstDelete!].sort()).toEqual(
      [expiredSession, unrecordedSession].sort(),
    );
  });

  test("a requeued request keeps what it counted so far, added to what earlier runs kept", async () => {
    const ids: Array<string> = hexIds(MAX_SESSION_IDS_PER_REQUEST_PER_RUN, "a");

    installHarness({
      headerSessions: [],
      analyticsSessions: ids,
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
        productAnalyticsRowsDeleted: 7,
      }),
    });

    const update: { data: Record<string, unknown> } = requests.updateOneById
      .mock.calls[0]![0] as never;

    expect(update.data["status"]).toBe(RumSessionErasureRequestStatus.Pending);
    expect(update.data["productAnalyticsRowsDeleted"]).toBe(
      7 + 2 * MAX_SESSION_IDS_PER_REQUEST_PER_RUN,
    );
  });

  test("the pass that finds the last of the user's sessions counts the monthly rows; one that leaves more does not", async () => {
    const final: Harness = installHarness({
      headerSessions: [],
      analyticsSessions: [expiredSession],
    });
    installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
      }),
    });

    expect(countsOf(final, "analyticsUsers")).toHaveLength(1);

    jest.restoreAllMocks();
    sets.clear();

    const capped: Harness = installHarness({
      headerSessions: [],
      analyticsSessions: hexIds(MAX_SESSION_IDS_PER_REQUEST_PER_RUN, "b"),
    });
    installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
      }),
    });

    expect(countsOf(capped, "analyticsUsers")).toEqual([]);
  });

  test("an application's rows are counted in every table, once, before its deletes", async () => {
    const harness: Harness = installHarness({
      headerSessions: [sessionA],
      analyticsSessions: [],
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByRumApplication,
        targetValue: applicationId.toString(),
      }),
    });

    expect(harness.order).toEqual([
      "count:analyticsSessions",
      "count:analyticsUsers",
      "count:analyticsEvents",
      "delete:analyticsSessions",
      "delete:analyticsUsers",
      "delete:analyticsEvents",
    ]);

    for (const count of harness.analyticsCounts) {
      expect(count.statement.query).toContain("AND rumApplicationId = ");
      expect(count.statement.query).not.toContain("sessionId IN");
      expect(count.values).toContain(applicationId.toString());
    }

    expect(completedWith(requests)["productAnalyticsRowsDeleted"]).toBe(12);
  });

  test("a date range's batch takes, and counts, its sessions' events outside the range; the range deletes count the rest", async () => {
    const startDate: Date = new Date("2026-01-01T00:00:00.000Z");
    const endDate: Date = new Date("2026-02-01T00:00:00.000Z");
    const harness: Harness = installHarness({
      headerSessions: [sessionA],
      analyticsSessions: [],
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.ByDateRange,
        startDate: startDate,
        endDate: endDate,
      }),
    });

    const deletes: Array<Delete> = analyticsDeletes(harness.deletes);

    /*
     * The batch: sessionA's events outside the range alone. Its summary
     * and its events inside the range are the range deletes'.
     */
    expect(labels(deletes)).toEqual([
      "analyticsEvents",
      "analyticsSessions",
      "analyticsEvents",
    ]);
    expect(deletes[0]!.statement.query).toContain("sessionId IN");
    expect(deletes[0]!.statement.query).toContain("AND (time < ");
    expect(deletes[0]!.statement.query).toContain(" OR time > ");
    expect(deletes[0]!.values).toContain(sessionA);

    /* The range's own, not by id. */
    for (const entry of deletes.slice(1)) {
      expect(entry.statement.query).not.toContain("sessionId IN");
    }

    /* 1 event row of sessionA outside the range; 4 + 4 inside it. */
    expect(completedWith(requests)["productAnalyticsRowsDeleted"]).toBe(9);
  });

  test("a count that fails fails the run, which is retried rather than completed with a number that is not true", async () => {
    installHarness({
      headerSessions: [],
      analyticsSessions: [],
      countRows: (label: AnalyticsLabel): number => {
        if (label === "analyticsSessions") {
          throw new Error("Memory limit exceeded");
        }

        return 1;
      },
    });
    const requests: RequestHarness = installRequestHarness();

    await processErasureRequest({
      databaseName: databaseName,
      request: requestOf({
        requestType: RumSessionErasureRequestType.BySessionId,
        targetValue: sessionA,
      }),
    });

    expect(requests.markCompleted).not.toHaveBeenCalled();

    const update: { data: Record<string, unknown> } = requests.updateOneById
      .mock.calls[0]![0] as never;

    expect(update.data["status"]).toBe(RumSessionErasureRequestStatus.Pending);
    expect(update.data["attempts"]).toBe(1);
    expect(update.data["productAnalyticsRowsDeleted"]).toBeUndefined();
  });
});
