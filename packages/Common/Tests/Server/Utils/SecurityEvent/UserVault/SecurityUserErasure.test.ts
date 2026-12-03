import SecurityUserErasureRequest from "../../../../../Models/DatabaseModels/SecurityUserErasureRequest";
import { ClickhouseExecuteOptions } from "../../../../../Server/Services/AnalyticsDatabaseService";
import ProjectService from "../../../../../Server/Services/ProjectService";
import SecurityEventService from "../../../../../Server/Services/SecurityEventService";
import SecurityUserErasureRequestService, {
  SecurityUserErasureCounts,
  readErasureRequestProgress,
  toStoredErasureNames,
} from "../../../../../Server/Services/SecurityUserErasureRequestService";
import JobDeadline, {
  JOB_DEADLINE_GRACE_MS,
} from "../../../../../Server/Utils/JobDeadline";
import SecurityUserVaultService from "../../../../../Server/Services/SecurityUserVaultService";
import { getStorageTableName } from "../../../../../Server/Utils/AnalyticsDatabase/ClusterConfig";
import { SECURITY_PROJECT_WORK_JOB_TIMEOUT_IN_MS } from "../../../../../Server/Utils/SecurityEvent/SecurityProjectWork";
import SecurityUserErasure, {
  DETECTION_TURN_SETTLE_MS,
  ERASURE_CHECK_EVENTS_PER_READ,
  ERASURE_CHECK_EXECUTE_OPTIONS,
  ERASURE_CHECK_READ_TIME_LIMIT_IN_SECONDS,
  ERASURE_CHECK_ROOM_MS,
  ERASURE_RUN_TIME_LIMIT_MS,
  ErasureCheck,
  MAX_ERASURE_ATTEMPTS,
  RESUBMIT_AFTER_MS,
  RETRY_BACKOFF_MS,
  SUPPRESSION_SETTLE_MS,
} from "../../../../../Server/Utils/SecurityEvent/UserVault/SecurityUserErasure";
import SecurityUserErasureEvents, {
  SecurityEventsByHour,
  SecurityEventsHour,
  SecurityEventsStretch,
} from "../../../../../Server/Utils/SecurityEvent/UserVault/SecurityUserErasureEvents";
import SecurityUserErasureFindings, {
  FindingsCursor,
  FindingsScanProgress,
  FindingsScanStep,
} from "../../../../../Server/Utils/SecurityEvent/UserVault/SecurityUserErasureFindings";
import SecurityUserErasureMutations from "../../../../../Server/Utils/SecurityEvent/UserVault/SecurityUserErasureMutations";
import {
  SecurityUserErasureProgress,
  SecurityUserErasureTellStep,
  readErasureProgress,
  toStoredErasureProgress,
} from "../../../../../Server/Utils/SecurityEvent/UserVault/SecurityUserErasureProgress";
import SecurityUserErasureRecords from "../../../../../Server/Utils/SecurityEvent/UserVault/SecurityUserErasureRecords";
import SecurityUserErasureThreatStamps from "../../../../../Server/Utils/SecurityEvent/UserVault/SecurityUserErasureThreatStamps";
import ScrubHashToken from "../../../../../Server/Utils/Telemetry/ScrubHashToken";
import QueryTimeoutException from "../../../../../Types/Exception/QueryTimeoutException";
import ObjectID from "../../../../../Types/ObjectID";
import { SecurityUserErasureRequestStatus } from "../../../../../Types/SecurityEvent/SecurityUserErasure";
import { ErasedName } from "../../../../../Utils/SecurityEvent/SecurityUserErasureUnnaming";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../../Server/Utils/Logger", () => {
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

/*
 * THE ERASURE WORKER'S MOVES (#10908), with everything it reads and writes
 * stood in: when a request starts, when it is checked, told again, retried,
 * given up on - and who it hands Postgres to take out. The statements
 * themselves run on a real ClickHouse in SecurityUserErasureClickhouse, and
 * Postgres's half on a real Postgres in SecurityUserErasurePostgres.
 *
 * And #11044's: the names a run keeps on the request, and the Detection
 * Findings it reads and changes by them. And #11160's: a project with more
 * findings than one run reads is read over several runs, each on from where
 * the last one stopped, in passes from the first finding to the last - and
 * the request reads Erased only once a pass that started after nothing
 * else named the person, for as long as a detection could still be writing
 * about them, found nothing left to change.
 *
 * And #12246's: while ClickHouse applies what a request told it, a run reads
 * nothing about the request; once it has, the vault and the events are
 * read once, read again only when it is time to tell ClickHouse again, and
 * once more as the request completes - each read held to a time limit.
 *
 * And #12590's: a check reads the events a stretch at a time, by when they
 * happened, so a project with more events than one read gets through is
 * checked over as many reads, and runs, as it takes - each run going on
 * from where the last one stopped, never reading a stretch twice, and
 * never clean while one names the person.
 *
 * And #12609's: a tell reads the events the same way, for who the vault
 * named the person as and then for their stamps and how many events name
 * them, and ClickHouse is told to put the token back only once both have
 * read the last stretch.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "10908000-0000-4000-8000-0000000000d1",
);
const FILED_AT: Date = new Date("2026-11-24T10:00:00.000Z");

function tokenOf(value: string): string {
  return ScrubHashToken.ofValue({ projectId: PROJECT_ID, value });
}

const ALICE: string = "alice@example.com";

/*
 * A project's findings as the read sees them: each names the person or not,
 * read `findingsPerRun` a run. A change is applied when the next run starts
 * (`applyLag`), as ClickHouse applies a mutation a while after it holds it.
 */
interface FindingsWorld {
  naming: Array<boolean>;
  perRun: number;
  // Changes queued and not yet applied.
  queued: Set<number>;
  applyLag: boolean;
  reads: Array<FindingsCursor | null>;
  changedTotal: number;
}

interface World {
  vaultRows: number;
  namedEvents: number;
  // The person's threat intel stamps on events, until ClickHouse applies their rewrite (#11230).
  stamps: number;
  // The names each look for stamps was handed.
  stampNames: Array<Array<ErasedName>>;
  findings: FindingsWorld;
  claimed: boolean;
  calls: Array<string>;
  names: Array<Array<ErasedName>>;
  keptNames: Array<Array<ErasedName>>;
  findingNames: Array<Array<ErasedName>>;
  // The request as the worker keeps it: progress and counts, written as it goes.
  progress: SecurityUserErasureProgress | null;
  eventsUnnamed: number | null;
  rewrittenFingerprints: Array<Array<ErasedName>>;
  // The correlations' values Postgres holds that name the person.
  correlationValues: Array<ErasedName>;
  scanError: Error | null;
  emailed: number;
  // Whether ClickHouse is still applying a change a request queued (#12246).
  pending: boolean;
  pendingReads: Array<{
    tables: Array<string>;
    tokens: ReadonlyArray<string>;
    maxAgeInSeconds: number;
  }>;
  // How each read of the named events, and of the stamps, was sent.
  namedEventReads: Array<ClickhouseExecuteOptions | undefined>;
  stampReads: Array<ClickhouseExecuteOptions | undefined>;
  // How each read of who the vault named, and each rewrite of the stamps, a tell made was sent, and of what stretch (#12609).
  pairReads: Array<ClickhouseExecuteOptions | undefined>;
  pairStretches: Array<SecurityEventsStretch | undefined>;
  rewriteReads: Array<ClickhouseExecuteOptions | undefined>;
  rewriteStretches: Array<SecurityEventsStretch | undefined>;
  /*
   * The hours the project's events happened in, as a check reads them
   * (#12590): none, and a check reads one stretch of every event.
   */
  eventHours: Array<SecurityEventsHour>;
  // Where each read of how many events happened in each hour started.
  hourReads: Array<number | null>;
  // The stretch each read of the named events, and of the stamps, was of: none for every event.
  namedEventStretches: Array<SecurityEventsStretch | undefined>;
  stampStretches: Array<SecurityEventsStretch | undefined>;
  /*
   * When each event naming the person happened, for a check that reads the
   * events a stretch at a time; null: `namedEvents` in every read.
   */
  namedEventTimes: Array<number> | null;
}

// Whether a time is in a stretch of the events.
function isInStretch(
  time: number,
  stretch: SecurityEventsStretch | undefined,
): boolean {
  return (
    !stretch ||
    ((stretch.fromMs === null || time >= stretch.fromMs) &&
      (stretch.toMs === null || time < stretch.toMs))
  );
}

let world: World;

function describeNames(names: ReadonlyArray<ErasedName>): Array<string> {
  return names
    .map((name: ErasedName): string => {
      return `${name.named} -> ${name.hashed}`;
    })
    .sort();
}

function cursorOf(index: number): FindingsCursor {
  return { time: String(1764000000000000000 + index), id: `f${index}` };
}

function indexOf(cursor: FindingsCursor | null): number {
  return cursor ? Number(cursor.id.slice(1)) + 1 : 0;
}

function findingsWorld(count: number, namingEvery: number): FindingsWorld {
  return {
    naming: Array.from({ length: count }, (_v: unknown, index: number) => {
      return namingEvery > 0 && index % namingEvery === 0;
    }),
    perRun: 1000,
    queued: new Set<number>(),
    applyLag: false,
    reads: [],
    changedTotal: 0,
  };
}

function request(
  overrides: Partial<Record<string, unknown>> = {},
): SecurityUserErasureRequest {
  const model: SecurityUserErasureRequest = new SecurityUserErasureRequest();

  model.id = ObjectID.generate();
  model.projectId = PROJECT_ID;
  model.userToErase = ALICE;
  model.tokens = [tokenOf(ALICE)];
  model.status = SecurityUserErasureRequestStatus.Pending;
  model.requestedAt = FILED_AT;
  model.updatedAt = FILED_AT;
  model.attempts = 0;
  model.vaultEntriesDeleted = 0;
  model.eventsUnnamed = 0;
  model.casesUnnamed = 0;
  model.proposalsWithdrawn = 0;

  Object.assign(model, overrides);

  return model;
}

// The request as the worker left it: what the next run reads.
function kept(
  model: SecurityUserErasureRequest,
  overrides: Partial<Record<string, unknown>> = {},
): SecurityUserErasureRequest {
  return request({
    id: model.id,
    status: SecurityUserErasureRequestStatus.InProgress,
    userToErase: model.userToErase,
    tokens: model.tokens,
    namesToErase: world.keptNames.length
      ? toStoredErasureNames(world.keptNames[world.keptNames.length - 1]!)
      : undefined,
    progress: world.progress
      ? toStoredErasureProgress(world.progress)
      : undefined,
    eventsUnnamed: world.eventsUnnamed || 0,
    ...overrides,
  });
}

function at(milliseconds: number): Date {
  return new Date(FILED_AT.getTime() + milliseconds);
}

const STARTED_AT: number = SUPPRESSION_SETTLE_MS;
const MINUTE: number = 60 * 1000;

beforeEach(() => {
  world = {
    vaultRows: 1,
    namedEvents: 2,
    stamps: 0,
    stampNames: [],
    findings: findingsWorld(3, 3),
    claimed: true,
    calls: [],
    names: [],
    keptNames: [],
    findingNames: [],
    progress: null,
    eventsUnnamed: null,
    rewrittenFingerprints: [],
    correlationValues: [],
    scanError: null,
    emailed: 0,
    pending: false,
    pendingReads: [],
    namedEventReads: [],
    stampReads: [],
    pairReads: [],
    pairStretches: [],
    rewriteReads: [],
    rewriteStretches: [],
    eventHours: [],
    hourReads: [],
    namedEventStretches: [],
    stampStretches: [],
    namedEventTimes: null,
  };

  jest
    .spyOn(SecurityUserErasureMutations, "isAnyPending")
    .mockImplementation(
      async (data: {
        tables: Array<string>;
        tokens: ReadonlyArray<string>;
        maxAgeInSeconds: number;
      }): Promise<boolean> => {
        world.pendingReads.push(data);
        return world.pending;
      },
    );

  jest
    .spyOn(SecurityUserErasureFindings, "scanFindings")
    .mockImplementation(
      async (data: {
        names: ReadonlyArray<ErasedName>;
        after: FindingsCursor | null;
        onProgress: (progress: FindingsScanProgress) => Promise<void>;
      }): Promise<FindingsScanStep> => {
        const findings: FindingsWorld = world.findings;

        world.calls.push(`scan from ${indexOf(data.after)}`);
        world.findingNames.push([...data.names]);
        findings.reads.push(data.after);

        if (world.scanError) {
          throw world.scanError;
        }

        // What ClickHouse held since the last run is applied now.
        if (findings.applyLag) {
          for (const index of findings.queued) {
            findings.naming[index] = false;
          }

          findings.queued.clear();
        }

        let index: number = indexOf(data.after);
        let changed: number = 0;
        const end: number = Math.min(
          findings.naming.length,
          index + findings.perRun,
        );

        for (; index < end; index++) {
          if (findings.naming[index] && !findings.queued.has(index)) {
            changed++;

            if (findings.applyLag) {
              findings.queued.add(index);
            } else {
              findings.naming[index] = false;
            }
          } else if (findings.naming[index] && findings.applyLag) {
            // Still waiting on ClickHouse: queued again, which changes nothing more.
            changed++;
          }
        }

        findings.changedTotal += changed;

        const after: FindingsCursor | null =
          index > 0 ? cursorOf(index - 1) : data.after;

        await data.onProgress({
          after,
          changed,
          unnamed: changed,
          correlationValues:
            changed > 0
              ? [
                  {
                    named: `${ALICE} / 203.0.113.7`,
                    hashed: `${tokenOf(ALICE)} / 203.0.113.7`,
                  },
                ]
              : [],
        });

        return {
          after,
          isAtEnd: index >= findings.naming.length,
          changed,
          unnamed: changed,
          ...(index >= findings.naming.length ? {} : { stoppedBy: "time" }),
        } as FindingsScanStep;
      },
    );

  jest
    .spyOn(
      SecurityUserErasureRequestService,
      "compareAndSetColumnsByIdWithoutHooks",
    )
    .mockImplementation(async (): Promise<boolean> => {
      world.calls.push("claim");
      return world.claimed;
    });
  jest
    .spyOn(SecurityUserErasureRequestService, "markInProgress")
    .mockImplementation(
      async (data: {
        counts: SecurityUserErasureCounts;
        names?: ReadonlyArray<ErasedName> | undefined;
        progress?: SecurityUserErasureProgress | undefined;
      }): Promise<void> => {
        world.calls.push(`inProgress ${JSON.stringify(data.counts)}`);

        if (data.names) {
          world.keptNames.push([...data.names]);
        }

        if (data.progress) {
          world.progress = readErasureProgress(
            JSON.parse(JSON.stringify(data.progress)),
          );
        }

        world.eventsUnnamed = data.counts.eventsUnnamed;
      },
    );
  jest
    .spyOn(SecurityUserErasureRequestService, "markProgress")
    .mockImplementation(
      async (data: {
        progress: SecurityUserErasureProgress;
        eventsUnnamed?: number | undefined;
      }): Promise<void> => {
        world.progress = readErasureProgress(
          JSON.parse(JSON.stringify(data.progress)),
        );

        if (data.eventsUnnamed !== undefined) {
          world.eventsUnnamed = data.eventsUnnamed;
        }
      },
    );
  jest
    .spyOn(SecurityUserErasureRequestService, "markCompleted")
    .mockImplementation(
      async (data: { counts: SecurityUserErasureCounts }): Promise<void> => {
        world.calls.push(`completed ${JSON.stringify(data.counts)}`);
      },
    );
  jest
    .spyOn(SecurityUserErasureRequestService, "markAttemptFailed")
    .mockImplementation(
      async (data: {
        attempts: number;
        status: string;
        failureReason: string;
      }): Promise<void> => {
        world.calls.push(
          `attemptFailed ${data.attempts} ${data.status} ${data.failureReason}`,
        );
      },
    );
  jest
    .spyOn(SecurityUserErasureRequestService, "markFailed")
    .mockImplementation(async (data: { attempts: number }): Promise<void> => {
      world.calls.push(`failed ${data.attempts}`);
    });
  jest
    .spyOn(SecurityUserVaultService, "findEntriesOfTokens")
    .mockImplementation(async () => {
      return world.vaultRows > 0
        ? [{ token: tokenOf(ALICE), user: ALICE }]
        : [];
    });
  jest
    .spyOn(SecurityUserVaultService, "countRowsOfTokens")
    .mockImplementation(async (): Promise<number> => {
      return world.vaultRows;
    });
  jest
    .spyOn(SecurityUserVaultService, "eraseTokens")
    .mockImplementation(async (): Promise<void> => {
      world.calls.push("eraseVault");
    });
  jest
    .spyOn(SecurityUserErasureEvents, "findNamedPairs")
    .mockImplementation(
      async (data: {
        stretch?: SecurityEventsStretch | undefined;
        executeOptions?: ClickhouseExecuteOptions | undefined;
      }) => {
        world.pairReads.push(data.executeOptions);
        world.pairStretches.push(data.stretch);

        return world.namedEvents > 0
          ? [{ named: `auth0|${ALICE}`, hashed: `auth0|${tokenOf(ALICE)}` }]
          : [];
      },
    );
  jest
    .spyOn(SecurityUserErasureEvents, "countNamedEvents")
    .mockImplementation(
      async (data: {
        stretch?: SecurityEventsStretch | undefined;
        executeOptions?: ClickhouseExecuteOptions | undefined;
      }): Promise<number> => {
        world.namedEventReads.push(data.executeOptions);
        world.namedEventStretches.push(data.stretch);

        return world.namedEventTimes
          ? world.namedEventTimes.filter((time: number): boolean => {
              return isInStretch(time, data.stretch);
            }).length
          : world.namedEvents;
      },
    );
  jest
    .spyOn(SecurityUserErasureEvents, "countEventsByHour")
    .mockImplementation(
      async (data: {
        fromMs: number | null;
      }): Promise<SecurityEventsByHour> => {
        world.hourReads.push(data.fromMs);

        return {
          hours: world.eventHours.filter(
            (hour: SecurityEventsHour): boolean => {
              return data.fromMs === null || hour.startMs >= data.fromMs;
            },
          ),
          isComplete: true,
        };
      },
    );
  jest
    .spyOn(SecurityUserErasureEvents, "unnameEvents")
    .mockImplementation(async (): Promise<void> => {
      world.calls.push("unnameEvents");
    });
  jest
    .spyOn(SecurityUserErasureThreatStamps, "rewriteStamps")
    .mockImplementation(
      async (data: {
        names: ReadonlyArray<ErasedName>;
        stretch?: SecurityEventsStretch | undefined;
        executeOptions?: ClickhouseExecuteOptions | undefined;
      }): Promise<number> => {
        world.calls.push(`rewriteStamps ${world.stamps}`);
        world.stampNames.push([...data.names]);
        world.rewriteReads.push(data.executeOptions);
        world.rewriteStretches.push(data.stretch);
        return world.stamps;
      },
    );
  jest
    .spyOn(SecurityUserErasureThreatStamps, "hasStampsLeft")
    .mockImplementation(
      async (data: {
        names: ReadonlyArray<ErasedName>;
        stretch?: SecurityEventsStretch | undefined;
        executeOptions?: ClickhouseExecuteOptions | undefined;
      }): Promise<boolean> => {
        world.stampNames.push([...data.names]);
        world.stampReads.push(data.executeOptions);
        world.stampStretches.push(data.stretch);
        return world.stamps > 0;
      },
    );
  jest
    .spyOn(SecurityUserErasureRecords, "unnameRecords")
    .mockImplementation(async (data: { names: ReadonlyArray<ErasedName> }) => {
      world.names.push([...data.names]);
      world.calls.push("unnameRecords");
      return { cases: 2, proposals: 1 };
    });
  jest
    .spyOn(SecurityUserErasureRecords, "rewriteFingerprints")
    .mockImplementation(
      async (data: { groupValues: ReadonlyArray<ErasedName> }) => {
        world.rewrittenFingerprints.push([...data.groupValues]);
        return { detections: 0, alerts: 0, incidents: 0, entityRisks: 0 };
      },
    );
  jest
    .spyOn(SecurityUserErasureRecords, "findCorrelationValues")
    .mockImplementation(async (): Promise<Array<ErasedName>> => {
      world.calls.push("findCorrelationValues");
      return world.correlationValues;
    });
  jest
    .spyOn(SecurityUserErasureRequestService, "markNames")
    .mockImplementation(
      async (data: { names: ReadonlyArray<ErasedName> }): Promise<void> => {
        world.calls.push("keepNames");
        world.keptNames.push([...data.names]);
      },
    );
  jest
    .spyOn(ProjectService, "sendEmailToProjectOwners")
    .mockImplementation(async (): Promise<void> => {
      world.emailed++;
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

// One run of the worker on the request as it was last kept, at `now`.
async function runAt(
  model: SecurityUserErasureRequest,
  now: number,
  overrides: Partial<Record<string, unknown>> = {},
): Promise<void> {
  await SecurityUserErasure.processRequest({
    request: kept(model, overrides),
    now: at(now),
  });
}

// A check read to its end now, as a run with all the time it needs reads it.
async function checkWhole(
  model: SecurityUserErasureRequest,
): Promise<ErasureCheck> {
  return await SecurityUserErasure.checkNow({
    request: model,
    progress: readErasureRequestProgress(model),
    toldAt: FILED_AT.getTime(),
    now: at(STARTED_AT),
    deadline: JobDeadline.none(),
  });
}

describe("how long a final check waits", () => {
  test("as long as a detection turn that read the name may still be writing", () => {
    expect(DETECTION_TURN_SETTLE_MS).toBe(
      SECURITY_PROJECT_WORK_JOB_TIMEOUT_IN_MS + JOB_DEADLINE_GRACE_MS,
    );
    expect(DETECTION_TURN_SETTLE_MS).toBeLessThan(RESUBMIT_AFTER_MS);
  });
});

describe("how long a check may take (#12246)", () => {
  test("each read a couple of minutes, of a stretch of the events; a stretch's reads well inside a run (#12590)", () => {
    expect(ERASURE_CHECK_READ_TIME_LIMIT_IN_SECONDS).toBe(2 * 60);
    expect(ERASURE_CHECK_EVENTS_PER_READ).toBe(10 * 1000 * 1000);
    // When the events happened, then the named events and the stamps in the stretch.
    expect(ERASURE_CHECK_ROOM_MS).toBe(
      3 * ERASURE_CHECK_READ_TIME_LIMIT_IN_SECONDS * 1000,
    );
    expect(ERASURE_CHECK_ROOM_MS).toBeLessThan(ERASURE_RUN_TIME_LIMIT_MS);
  });

  test("its reads go on the migration pool, as the erasure's always have, stopped at their time limit", () => {
    expect(ERASURE_CHECK_EXECUTE_OPTIONS).toMatchObject({
      useMigrationConnection: true,
      clickhouseSettings: {
        send_progress_in_http_headers: 1,
        max_execution_time: ERASURE_CHECK_READ_TIME_LIMIT_IN_SECONDS,
        timeout_overflow_mode: "throw",
      },
    });
  });
});

describe("a Pending request", () => {
  test("waits until every process refuses its tokens", async () => {
    await SecurityUserErasure.processRequest({
      request: request(),
      now: at(SUPPRESSION_SETTLE_MS - 1),
    });

    expect(world.calls).toEqual([]);
  });

  test("is claimed, its names kept, then Postgres and ClickHouse after - the threat intel stamps, the events, the vault, then the findings' first pass - its counts kept at each step", async () => {
    await SecurityUserErasure.processRequest({
      request: request(),
      now: at(STARTED_AT),
    });

    expect(world.calls).toEqual([
      "claim",
      "findCorrelationValues",
      `inProgress ${JSON.stringify({
        vaultEntriesDeleted: 0,
        eventsUnnamed: 0,
        casesUnnamed: 0,
        proposalsWithdrawn: 0,
      })}`,
      "unnameRecords",
      `inProgress ${JSON.stringify({
        vaultEntriesDeleted: 0,
        eventsUnnamed: 0,
        casesUnnamed: 2,
        proposalsWithdrawn: 1,
      })}`,
      // While the events still name their users, so each stamp is matched to its own (#11230).
      "rewriteStamps 0",
      "unnameEvents",
      "eraseVault",
      `inProgress ${JSON.stringify({
        vaultEntriesDeleted: 1,
        eventsUnnamed: 2,
        casesUnnamed: 2,
        proposalsWithdrawn: 1,
      })}`,
      "scan from 0",
    ]);
    // Two events and one Detection Finding.
    expect(world.eventsUnnamed).toBe(3);
    expect(world.progress).toEqual({
      toldAt: at(STARTED_AT).toISOString(),
      // A tell reads nothing to check: ClickHouse has applied none of it yet.
      checkedAt: null,
      check: null,
      // Read to its end: nothing of it left for a later run (#12609).
      tell: null,
      namedEvents: 2,
      cleanSince: null,
      unnamedFindings: 1,
      findings: {
        number: 1,
        startedAt: at(STARTED_AT).toISOString(),
        after: cursorOf(2),
        changed: 1,
        unnamed: 1,
        isFinal: false,
        endedAt: expect.any(String),
      },
    });
  });

  test("keeps every name it found on the request before anything in ClickHouse changes, and reads the findings by them (#11044)", async () => {
    await SecurityUserErasure.processRequest({
      request: request({ userToErase: "Alice@Example.com" }),
      now: at(STARTED_AT),
    });

    const everyName: Array<string> = [
      `Alice@Example.com -> ${tokenOf("Alice@Example.com")}`,
      `${ALICE} -> ${tokenOf(ALICE)}`,
      `auth0|${ALICE} -> auth0|${tokenOf(ALICE)}`,
    ].sort();

    const firstKept: number = world.calls.findIndex((call: string): boolean => {
      return call.startsWith("inProgress");
    });

    expect(world.keptNames).toHaveLength(1);
    expect(describeNames(world.keptNames[0]!)).toEqual(everyName);
    expect(firstKept).toBeGreaterThan(-1);
    expect(firstKept).toBeLessThan(world.calls.indexOf("unnameRecords"));
    expect(firstKept).toBeLessThan(world.calls.indexOf("unnameEvents"));
    expect(firstKept).toBeLessThan(world.calls.indexOf("eraseVault"));
    expect(firstKept).toBeLessThan(world.calls.indexOf("scan from 0"));
    expect(describeNames(world.findingNames[0]!)).toEqual(everyName);
  });

  test("keeps each correlation's value that holds a name with the names, before Postgres un-names its detection (#11130)", async () => {
    world.correlationValues = [
      {
        named: `${ALICE} / 203.0.113.7`,
        hashed: `${tokenOf(ALICE)} / 203.0.113.7`,
      },
    ];

    await SecurityUserErasure.processRequest({
      request: request(),
      now: at(STARTED_AT),
    });

    expect(describeNames(world.keptNames[0]!)).toContain(
      `${ALICE} / 203.0.113.7 -> ${tokenOf(ALICE)} / 203.0.113.7`,
    );
    // Postgres is handed it with the names, so its fingerprints go too.
    expect(describeNames(world.names[0]!)).toContain(
      `${ALICE} / 203.0.113.7 -> ${tokenOf(ALICE)} / 203.0.113.7`,
    );
  });

  test("a correlation's value a read of the findings is about to change is kept with the names before ClickHouse is told", async () => {
    let keptBeforeQueued: boolean = false;

    jest
      .spyOn(SecurityUserErasureFindings, "scanFindings")
      .mockImplementation(
        async (data: {
          after: FindingsCursor | null;
          onChangesFound?:
            | ((values: Array<ErasedName>) => Promise<void>)
            | undefined;
          onProgress: (progress: FindingsScanProgress) => Promise<void>;
        }): Promise<FindingsScanStep> => {
          const value: ErasedName = {
            named: `${ALICE} / 198.51.100.4`,
            hashed: `${tokenOf(ALICE)} / 198.51.100.4`,
          };

          await data.onChangesFound!([value]);
          keptBeforeQueued = world.calls.includes("keepNames");
          world.calls.push("queue");
          await data.onProgress({
            after: cursorOf(0),
            changed: 1,
            unnamed: 1,
            correlationValues: [value],
          });

          return {
            after: cursorOf(0),
            isAtEnd: true,
            changed: 1,
            unnamed: 1,
          };
        },
      );

    await SecurityUserErasure.processRequest({
      request: request(),
      now: at(STARTED_AT),
    });

    expect(keptBeforeQueued).toBe(true);
    expect(world.calls.indexOf("keepNames")).toBeLessThan(
      world.calls.indexOf("queue"),
    );
    expect(
      describeNames(world.keptNames[world.keptNames.length - 1]!),
    ).toContain(`${ALICE} / 198.51.100.4 -> ${tokenOf(ALICE)} / 198.51.100.4`);
  });

  test("hands Postgres every name the vault knew them by, each once, with what the rule left", async () => {
    await SecurityUserErasure.processRequest({
      request: request({ userToErase: "  Alice@Example.com " }),
      now: at(STARTED_AT),
    });

    expect(describeNames(world.names[0]!)).toEqual(
      [
        `Alice@Example.com -> ${tokenOf("Alice@Example.com")}`,
        `${ALICE} -> ${tokenOf(ALICE)}`,
        `auth0|${ALICE} -> auth0|${tokenOf(ALICE)}`,
      ].sort(),
    );
  });

  test("a pasted token: nothing typed to name, the vault and the events name them", async () => {
    await SecurityUserErasure.processRequest({
      request: request({ userToErase: undefined }),
      now: at(STARTED_AT),
    });

    expect(
      world.names[0]!.map((name: ErasedName): string => {
        return name.named;
      }),
    ).toEqual([ALICE, `auth0|${ALICE}`]);
  });

  test("a pasted token nobody was named by: nothing to look for, no finding read, and done as soon as ClickHouse is", async () => {
    world.vaultRows = 0;
    world.namedEvents = 0;

    await SecurityUserErasure.processRequest({
      request: request({ userToErase: undefined }),
      now: at(STARTED_AT),
    });

    expect(
      world.calls.some((call: string): boolean => {
        return call.startsWith("scan");
      }),
    ).toBe(false);
    expect(world.calls[world.calls.length - 1]).toMatch(/^completed /);
  });

  test("claimed by another worker first: this one does nothing", async () => {
    world.claimed = false;

    await SecurityUserErasure.processRequest({
      request: request(),
      now: at(STARTED_AT),
    });

    expect(world.calls).toEqual(["claim"]);
  });
});

describe("a project with more findings than one run reads (#11160)", () => {
  test("is read over several runs, each on from where the last one stopped, never failing for its size", async () => {
    // 2,000 findings, every 7th about the person, 300 read a run.
    world.findings = findingsWorld(2000, 7);
    world.findings.perRun = 300;

    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    // The vault and the events are done a minute later.
    world.vaultRows = 0;
    world.namedEvents = 0;

    let now: number = STARTED_AT;

    for (let run: number = 0; run < 6; run++) {
      now += MINUTE;
      await runAt(model, now);
    }

    // Each run started where the last one stopped: 0, 300, 600 ... 1800.
    expect(world.findings.reads.map(indexOf)).toEqual([
      0, 300, 600, 900, 1200, 1500, 1800,
    ]);
    expect(world.progress?.findings?.endedAt).toBeTruthy();
    expect(world.progress?.findings?.number).toBe(1);
    expect(world.findings.naming.some(Boolean)).toBe(false);
    expect(
      world.calls.some((call: string): boolean => {
        return call.startsWith("attemptFailed") || call.startsWith("failed");
      }),
    ).toBe(false);
    // Never Erased off the first pass, which started before nothing named them.
    expect(
      world.calls.some((call: string): boolean => {
        return call.startsWith("completed");
      }),
    ).toBe(false);
  });

  test("is Erased once a final pass, started after the settle, reads every finding and changes none", async () => {
    world.findings = findingsWorld(900, 5);
    world.findings.perRun = 400;

    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    world.vaultRows = 0;
    world.namedEvents = 0;

    // The first pass ends; the vault and events have been clean since STARTED_AT + 1 minute.
    await runAt(model, STARTED_AT + MINUTE);
    await runAt(model, STARTED_AT + 2 * MINUTE);

    const cleanSince: number = STARTED_AT + MINUTE;

    expect(world.progress?.cleanSince).toBe(at(cleanSince).toISOString());
    expect(world.progress?.findings?.endedAt).toBeTruthy();

    // Too soon for a final check: nothing is read.
    const readsBefore: number = world.findings.reads.length;

    await runAt(model, cleanSince + DETECTION_TURN_SETTLE_MS - 1);
    expect(world.findings.reads).toHaveLength(readsBefore);

    // The final pass, over three runs.
    await runAt(model, cleanSince + DETECTION_TURN_SETTLE_MS);
    expect(world.progress?.findings).toEqual(
      expect.objectContaining({ number: 2, isFinal: true, endedAt: null }),
    );
    await runAt(model, cleanSince + DETECTION_TURN_SETTLE_MS + MINUTE);
    expect(world.calls[world.calls.length - 1]).not.toMatch(/^completed/);
    await runAt(model, cleanSince + DETECTION_TURN_SETTLE_MS + 2 * MINUTE);

    expect(world.calls[world.calls.length - 1]).toBe(
      `completed ${JSON.stringify({
        vaultEntriesDeleted: 0,
        // Two events, and the 180 findings the first pass un-named.
        eventsUnnamed: 2 + 180,
        casesUnnamed: 2,
        proposalsWithdrawn: 1,
      })}`,
    );
    expect(world.findings.reads.slice(-3).map(indexOf)).toEqual([0, 400, 800]);
  });

  test("a final pass that still finds something changes it, and another checks again: Erased only after one that finds nothing", async () => {
    world.findings = findingsWorld(10, 2);
    // ClickHouse applies a change a run after it holds it.
    world.findings.applyLag = true;

    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    world.vaultRows = 0;
    world.namedEvents = 0;
    // A finding a rule wrote from the events before they lost the name, after the first pass read past it.
    world.findings.naming.push(true);

    await runAt(model, STARTED_AT + MINUTE);

    const settled: number = STARTED_AT + MINUTE + DETECTION_TURN_SETTLE_MS;

    await runAt(model, settled);
    expect(world.progress?.findings).toEqual(
      expect.objectContaining({ number: 2, isFinal: true, changed: 1 }),
    );
    expect(world.calls[world.calls.length - 1]).not.toMatch(/^completed/);

    await runAt(model, settled + MINUTE);
    expect(world.progress?.findings).toEqual(
      expect.objectContaining({ number: 3, isFinal: true, changed: 0 }),
    );
    expect(world.calls[world.calls.length - 1]).toMatch(/^completed /);
  });

  test("keeps its counts across passes as the most one counted, never their sum", async () => {
    world.findings = findingsWorld(10, 2);
    world.findings.applyLag = true;

    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    world.vaultRows = 0;
    world.namedEvents = 0;

    const settled: number = STARTED_AT + MINUTE + DETECTION_TURN_SETTLE_MS;

    await runAt(model, STARTED_AT + MINUTE);
    await runAt(model, settled);
    await runAt(model, settled + MINUTE);

    // Two events, and five findings: the second pass queued none of them again.
    expect(world.eventsUnnamed).toBe(2 + 5);
  });

  test("a run that fails keeps where its read got to: the retry goes on from there", async () => {
    world.findings = findingsWorld(1000, 4);
    world.findings.perRun = 250;

    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });
    await runAt(model, STARTED_AT + MINUTE);

    world.scanError = new Error("ClickHouse is away");
    await runAt(model, STARTED_AT + 2 * MINUTE);
    expect(world.calls[world.calls.length - 1]).toBe(
      "attemptFailed 1 InProgress ClickHouse is away",
    );

    world.scanError = null;
    // Its backoff over, the request is told again and reads on from 500.
    await runAt(model, STARTED_AT + 2 * MINUTE + RETRY_BACKOFF_MS, {
      attempts: 1,
      failureReason: "ClickHouse is away",
      updatedAt: at(STARTED_AT + 2 * MINUTE),
    });

    expect(world.findings.reads.map(indexOf)).toEqual([0, 250, 500, 500]);
    expect(world.calls).toContain("unnameEvents");
  });

  test("a run that runs out of its time stops in the read, counts no attempt, and the next run goes on", async () => {
    world.findings = findingsWorld(600, 3);
    world.findings.perRun = 200;

    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    const deadline: JobDeadline = new JobDeadline();

    world.scanError = Object.assign(new Error("out of time"), {});
    deadline.end();

    await SecurityUserErasure.processRequest({
      request: kept(model),
      now: at(STARTED_AT + MINUTE),
      deadline,
    });

    expect(
      world.calls.some((call: string): boolean => {
        return call.startsWith("attemptFailed");
      }),
    ).toBe(false);

    world.scanError = null;
    await runAt(model, STARTED_AT + 2 * MINUTE);
    expect(world.findings.reads.map(indexOf)).toEqual([0, 200, 200]);
  });

  test("hands Postgres the correlations' values each batch changed, for what else carries their fingerprint", async () => {
    await SecurityUserErasure.processRequest({
      request: request(),
      now: at(STARTED_AT),
    });

    expect(world.rewrittenFingerprints).toEqual([
      [
        {
          named: `${ALICE} / 203.0.113.7`,
          hashed: `${tokenOf(ALICE)} / 203.0.113.7`,
        },
      ],
    ]);
  });
});

describe("an InProgress request", () => {
  test("is not Erased while the vault or the events still name the person, and starts no new pass", async () => {
    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    const reads: number = world.findings.reads.length;

    for (let minute: number = 1; minute < 20; minute++) {
      await runAt(model, STARTED_AT + minute * MINUTE);
    }

    expect(world.findings.reads).toHaveLength(reads);
    expect(
      world.calls.some((call: string): boolean => {
        return call.startsWith("completed");
      }),
    ).toBe(false);
  });

  test("still named a while after ClickHouse was told: told again, its counts never added twice", async () => {
    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    world.calls = [];
    await runAt(model, STARTED_AT + RESUBMIT_AFTER_MS - 1);
    expect(world.calls).not.toContain("unnameEvents");

    await runAt(model, STARTED_AT + RESUBMIT_AFTER_MS);
    expect(world.calls).toContain("unnameEvents");
    expect(world.calls).toContain("eraseVault");
    // The larger count of two tells, never their sum.
    expect(world.progress?.namedEvents).toBe(2);
    expect(world.progress?.toldAt).toBe(
      at(STARTED_AT + RESUBMIT_AFTER_MS).toISOString(),
    );
  });

  test("one started before #11160 kept no progress: it was told when it last ran, and its read starts from the first finding", async () => {
    world.vaultRows = 0;
    world.namedEvents = 0;

    await SecurityUserErasure.processRequest({
      request: request({
        status: SecurityUserErasureRequestStatus.InProgress,
        updatedAt: at(STARTED_AT),
        namesToErase: toStoredErasureNames([
          { named: ALICE, hashed: tokenOf(ALICE) },
        ]),
      }),
      now: at(STARTED_AT + MINUTE),
    });

    expect(world.calls).not.toContain("unnameEvents");
    expect(world.calls).toContain("scan from 0");
    expect(world.progress?.findings?.number).toBe(1);
  });

  test("its last pass over Postgres, as it completes, goes through the names it kept", async () => {
    world.findings = findingsWorld(3, 0);

    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    world.vaultRows = 0;
    world.namedEvents = 0;
    world.names = [];

    await runAt(model, STARTED_AT + MINUTE);
    await runAt(model, STARTED_AT + MINUTE + DETECTION_TURN_SETTLE_MS);

    expect(world.calls[world.calls.length - 1]).toMatch(/^completed /);
    expect(describeNames(world.names[world.names.length - 1]!)).toEqual(
      [
        `${ALICE} -> ${tokenOf(ALICE)}`,
        `auth0|${ALICE} -> auth0|${tokenOf(ALICE)}`,
      ].sort(),
    );
  });

  test("whose last run failed: run again once its backoff is over, never Completed before", async () => {
    world.vaultRows = 0;
    world.namedEvents = 0;

    const failed: Partial<Record<string, unknown>> = {
      status: SecurityUserErasureRequestStatus.InProgress,
      attempts: 2,
      failureReason: "ClickHouse is away",
      updatedAt: at(STARTED_AT),
    };

    await SecurityUserErasure.processRequest({
      request: request(failed),
      now: at(STARTED_AT + 2 * RETRY_BACKOFF_MS - 1),
    });
    expect(world.calls).toEqual([]);

    await SecurityUserErasure.processRequest({
      request: request(failed),
      now: at(STARTED_AT + 2 * RETRY_BACKOFF_MS),
    });
    expect(world.calls).toContain("unnameRecords");
    expect(world.calls).toContain("unnameEvents");
  });
});

describe("while ClickHouse applies what a request told it (#12246)", () => {
  test("a run reads nothing about the request: no check, no finding, no tell - however long", async () => {
    world.findings = findingsWorld(2000, 7);
    world.findings.perRun = 300;

    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    const checks: ReturnType<typeof jest.spyOn> = jest.spyOn(
      SecurityUserErasure,
      "isVaultClean",
    );
    const reads: number = world.findings.reads.length;

    world.calls = [];
    world.pending = true;

    // Past the time it would be told again, too.
    for (let minute: number = 1; minute <= 45; minute++) {
      await runAt(model, STARTED_AT + minute * MINUTE);
    }

    expect(checks).not.toHaveBeenCalled();
    expect(world.findings.reads).toHaveLength(reads);
    expect(world.calls).toEqual([]);
    expect(world.pendingReads).toHaveLength(45);
  });

  test("it is asked by the request's tokens, for the tables an erasure changes, queued no longer ago than a request waits to be told again", async () => {
    await runAt(request(), STARTED_AT + MINUTE, { tokens: [tokenOf(ALICE)] });

    expect(world.pendingReads).toEqual([
      {
        tables: [
          getStorageTableName(SecurityEventService.model.tableName),
          getStorageTableName(SecurityUserVaultService.model.tableName),
        ],
        tokens: [tokenOf(ALICE)],
        maxAgeInSeconds: RESUBMIT_AFTER_MS / 1000,
      },
    ]);
  });

  test("once applied, the vault and the events are read once; clean, they are read once more as the request completes, never in between", async () => {
    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    world.pending = true;
    await runAt(model, STARTED_AT + MINUTE);
    await runAt(model, STARTED_AT + 2 * MINUTE);

    // Applied.
    world.pending = false;
    world.vaultRows = 0;
    world.namedEvents = 0;

    const checks: ReturnType<typeof jest.spyOn> = jest.spyOn(
      SecurityUserErasure,
      "isVaultClean",
    );
    const appliedAt: number = STARTED_AT + 3 * MINUTE;

    await runAt(model, appliedAt);
    expect(checks).toHaveBeenCalledTimes(1);
    expect(world.progress?.cleanSince).toBe(at(appliedAt).toISOString());
    expect(world.progress?.checkedAt).toBe(at(appliedAt).toISOString());

    // The settle, run by run: nothing read.
    let minute: number = 1;

    for (
      ;
      appliedAt + minute * MINUTE < appliedAt + DETECTION_TURN_SETTLE_MS;
      minute++
    ) {
      await runAt(model, appliedAt + minute * MINUTE);
    }

    expect(checks).toHaveBeenCalledTimes(1);

    // The final pass reads every finding and changes none: read once more, then Erased.
    await runAt(model, appliedAt + minute * MINUTE);

    expect(checks).toHaveBeenCalledTimes(2);
    expect(world.calls[world.calls.length - 1]).toMatch(/^completed /);
  });

  test("still named once applied: read again only when it is time to tell ClickHouse again, and told again then", async () => {
    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    const checks: ReturnType<typeof jest.spyOn> = jest.spyOn(
      SecurityUserErasure,
      "isVaultClean",
    );

    world.calls = [];

    for (
      let minute: number = 1;
      minute * MINUTE < RESUBMIT_AFTER_MS;
      minute++
    ) {
      await runAt(model, STARTED_AT + minute * MINUTE);
    }

    expect(checks).toHaveBeenCalledTimes(1);
    expect(world.calls).not.toContain("unnameEvents");

    await runAt(model, STARTED_AT + RESUBMIT_AFTER_MS);

    expect(checks).toHaveBeenCalledTimes(2);
    expect(world.calls).toContain("unnameEvents");
    expect(world.progress?.toldAt).toBe(
      at(STARTED_AT + RESUBMIT_AFTER_MS).toISOString(),
    );

    // Told again: read once more as soon as that is applied.
    await runAt(model, STARTED_AT + RESUBMIT_AFTER_MS + MINUTE);
    expect(checks).toHaveBeenCalledTimes(3);
  });

  test("a scan that named the person before every process refused the tokens, writing since: the completing read finds it, and the request is not Erased", async () => {
    world.findings = findingsWorld(3, 0);

    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    world.vaultRows = 0;
    world.namedEvents = 0;

    await runAt(model, STARTED_AT + MINUTE);
    expect(world.progress?.cleanSince).toBe(
      at(STARTED_AT + MINUTE).toISOString(),
    );

    world.namedEvents = 1;
    await runAt(model, STARTED_AT + MINUTE + DETECTION_TURN_SETTLE_MS);

    expect(
      world.calls.some((call: string): boolean => {
        return call.startsWith("completed");
      }),
    ).toBe(false);
    expect(world.progress?.cleanSince).toBeNull();

    // Told again when its time comes.
    world.calls = [];
    await runAt(model, STARTED_AT + RESUBMIT_AFTER_MS);
    expect(world.calls).toContain("unnameEvents");
  });

  test("a tell's reads of the events and a check's each have their time limit (#12609)", async () => {
    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    // Who the vault named, the stamps and the count: none read without its time limit.
    expect(world.pairReads).toEqual([ERASURE_CHECK_EXECUTE_OPTIONS]);
    expect(world.rewriteReads).toEqual([ERASURE_CHECK_EXECUTE_OPTIONS]);
    expect(world.namedEventReads).toEqual([ERASURE_CHECK_EXECUTE_OPTIONS]);

    world.vaultRows = 0;
    world.namedEvents = 0;
    await runAt(model, STARTED_AT + MINUTE);

    expect(world.namedEventReads).toEqual([
      ERASURE_CHECK_EXECUTE_OPTIONS,
      ERASURE_CHECK_EXECUTE_OPTIONS,
    ]);
    expect(world.stampReads).toEqual([ERASURE_CHECK_EXECUTE_OPTIONS]);
  });

  test("a check that runs out of its time is the request's failure, counted even when the run's own time ran out with it", async () => {
    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    world.vaultRows = 0;

    for (const timeout of [
      new QueryTimeoutException("The read was stopped at its time limit."),
      // As ClickHouse says it, when the stop comes before anything is read.
      Object.assign(new Error("Timeout exceeded"), {
        code: "159",
        type: "TIMEOUT_EXCEEDED",
      }),
    ]) {
      const deadline: JobDeadline = new JobDeadline();

      world.calls = [];
      jest
        .spyOn(SecurityUserErasureEvents, "countNamedEvents")
        .mockImplementationOnce(async (): Promise<number> => {
          deadline.end();
          throw timeout;
        });

      await SecurityUserErasure.processRequest({
        request: kept(model),
        now: at(STARTED_AT + MINUTE),
        deadline,
      });

      expect(world.calls).toEqual([
        "attemptFailed 1 InProgress The check that nothing in Security Events still names the person ran out of its time limit before it read a stretch of the project's events.",
      ]);
    }
  });

  test("a run without the time a check takes leaves it to a later run, and reads on through the findings meanwhile", async () => {
    world.findings = findingsWorld(2000, 7);
    world.findings.perRun = 300;

    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    const checks: ReturnType<typeof jest.spyOn> = jest.spyOn(
      SecurityUserErasure,
      "isVaultClean",
    );

    await SecurityUserErasure.processRequest({
      request: kept(model),
      now: at(STARTED_AT + MINUTE),
      deadline: new JobDeadline({
        endsAt: new Date(Date.now() + ERASURE_CHECK_ROOM_MS - MINUTE),
      }),
    });

    expect(checks).not.toHaveBeenCalled();
    expect(world.findings.reads.map(indexOf)).toEqual([0, 300]);
    expect(world.progress?.checkedAt).toBeNull();
    expect(
      world.calls.some((call: string): boolean => {
        return call.startsWith("attemptFailed");
      }),
    ).toBe(false);

    // A run with the time reads it.
    await runAt(model, STARTED_AT + 2 * MINUTE);

    expect(checks).toHaveBeenCalledTimes(1);
    expect(world.progress?.checkedAt).toBe(
      at(STARTED_AT + 2 * MINUTE).toISOString(),
    );
  });
});

/*
 * #12590: a project whose events one read of a check cannot get through in
 * its time limit. The check reads them a stretch at a time, by the hours
 * they happened in - here five hours, each holding more than half of what
 * one read takes, so a stretch each - and keeps where it got to.
 */
describe("a project with more events than one read of a check gets through (#12590)", () => {
  const HOUR: number = 60 * 60 * 1000;
  const FIRST_HOUR: number = Date.parse("2026-11-20T00:00:00.000Z");

  function hourAt(index: number): number {
    return FIRST_HOUR + index * HOUR;
  }

  const STRETCHES: Array<SecurityEventsStretch> = [
    { fromMs: null, toMs: hourAt(1) },
    { fromMs: hourAt(1), toMs: hourAt(2) },
    { fromMs: hourAt(2), toMs: hourAt(3) },
    { fromMs: hourAt(3), toMs: hourAt(4) },
    { fromMs: hourAt(4), toMs: null },
  ];

  beforeEach(() => {
    world.eventHours = [0, 1, 2, 3, 4].map(
      (index: number): SecurityEventsHour => {
        return {
          startMs: hourAt(index),
          events: Math.ceil(ERASURE_CHECK_EVENTS_PER_READ * 0.6),
        };
      },
    );
  });

  // A request told, with all ClickHouse was told applied: what its checks read from here on.
  async function told(): Promise<SecurityUserErasureRequest> {
    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    world.vaultRows = 0;
    world.namedEventTimes = [];
    world.namedEventReads = [];
    world.namedEventStretches = [];
    world.stampStretches = [];
    world.hourReads = [];

    return model;
  }

  // Each run from here has the time for this many stretches of a check.
  function roomFor(stretches: number): void {
    let left: number = stretches;

    jest
      .spyOn(SecurityUserErasure, "hasRoomToCheck")
      .mockImplementation((): boolean => {
        left--;
        return left >= 0;
      });
  }

  function completed(): boolean {
    return world.calls.some((call: string): boolean => {
      return call.startsWith("completed");
    });
  }

  test("is checked a stretch at a time, each read of one stretch and held to its time limit - never the whole project in one read", async () => {
    const model: SecurityUserErasureRequest = await told();

    await runAt(model, STARTED_AT + MINUTE);

    expect(world.namedEventStretches).toEqual(STRETCHES);
    expect(world.stampStretches).toEqual(STRETCHES);
    expect(world.namedEventReads).toEqual(
      STRETCHES.map((): ClickhouseExecuteOptions => {
        return ERASURE_CHECK_EXECUTE_OPTIONS;
      }),
    );
    // How many events happened in each hour: read once in the run, held to the same limit.
    expect(world.hourReads).toEqual([null]);
    expect(SecurityUserErasureEvents.countEventsByHour).toHaveBeenCalledWith(
      expect.objectContaining({
        executeOptions: ERASURE_CHECK_EXECUTE_OPTIONS,
      }),
    );
    expect(world.progress?.check).toBeNull();
    expect(world.progress?.checkedAt).toBe(
      at(STARTED_AT + MINUTE).toISOString(),
    );
    expect(world.progress?.cleanSince).toBe(
      at(STARTED_AT + MINUTE).toISOString(),
    );
  });

  test("a run with the time for part of it keeps where it got to, and the next goes on from there: no stretch read twice, the vault read once", async () => {
    const model: SecurityUserErasureRequest = await told();
    const vaultReads: ReturnType<typeof jest.spyOn> = jest.spyOn(
      SecurityUserErasure,
      "isVaultClean",
    );

    roomFor(2);
    await runAt(model, STARTED_AT + MINUTE);

    expect(world.namedEventStretches).toEqual(STRETCHES.slice(0, 2));
    expect(world.progress?.check).toEqual({
      startedAt: at(STARTED_AT + MINUTE).toISOString(),
      readFrom: new Date(hourAt(2)).toISOString(),
    });
    // Not done: neither checked nor clean yet, and no failure.
    expect(world.progress?.checkedAt).toBeNull();
    expect(world.progress?.cleanSince).toBeNull();
    expect(
      world.calls.some((call: string): boolean => {
        return call.startsWith("attemptFailed");
      }),
    ).toBe(false);

    roomFor(2);
    await runAt(model, STARTED_AT + 2 * MINUTE);

    expect(world.namedEventStretches).toEqual(STRETCHES.slice(0, 4));
    expect(world.hourReads).toEqual([null, hourAt(2)]);

    roomFor(2);
    await runAt(model, STARTED_AT + 3 * MINUTE);

    expect(world.namedEventStretches).toEqual(STRETCHES);
    expect(world.stampStretches).toEqual(STRETCHES);
    expect(vaultReads).toHaveBeenCalledTimes(1);
    expect(world.progress?.check).toBeNull();
    expect(world.progress?.checkedAt).toBe(
      at(STARTED_AT + 3 * MINUTE).toISOString(),
    );
    expect(world.progress?.cleanSince).toBe(
      at(STARTED_AT + 3 * MINUTE).toISOString(),
    );
  });

  test("an event naming the person in any stretch stops the check there: not clean, told again when it is time, and the next check starts from the first event", async () => {
    const model: SecurityUserErasureRequest = await told();

    world.namedEventTimes = [hourAt(2) + 30 * MINUTE];
    await runAt(model, STARTED_AT + MINUTE);

    expect(world.namedEventStretches).toEqual(STRETCHES.slice(0, 3));
    expect(world.progress?.check).toBeNull();
    expect(world.progress?.cleanSince).toBeNull();
    expect(world.progress?.checkedAt).toBe(
      at(STARTED_AT + MINUTE).toISOString(),
    );

    // Not checked again before it is time to tell ClickHouse again.
    world.calls = [];
    world.namedEventStretches = [];
    await runAt(model, STARTED_AT + 2 * MINUTE);
    expect(world.namedEventStretches).toEqual([]);

    await runAt(model, STARTED_AT + RESUBMIT_AFTER_MS);

    // Checked from the first event, then told again - the tell counts every event, a stretch at a time (#12609).
    expect(world.namedEventStretches).toEqual([
      ...STRETCHES.slice(0, 3),
      ...STRETCHES,
    ]);
    expect(world.calls).toContain("unnameEvents");
    expect(completed()).toBe(false);
  });

  test("a tell while a check is part read drops it: the next check starts from the first event", async () => {
    const model: SecurityUserErasureRequest = await told();

    roomFor(2);
    await runAt(model, STARTED_AT + MINUTE);
    expect(world.progress?.check?.readFrom).toBe(
      new Date(hourAt(2)).toISOString(),
    );

    /*
     * Its last run failed: run again once its backoff is over, which tells
     * ClickHouse again - about an event, in a stretch the check had not
     * read yet, that still names the person.
     */
    world.calls = [];
    world.namedEventTimes = [hourAt(3) + MINUTE];
    await runAt(model, STARTED_AT + MINUTE + RETRY_BACKOFF_MS, {
      attempts: 1,
      failureReason: "ClickHouse is away",
      updatedAt: at(STARTED_AT + MINUTE),
    });

    expect(world.calls).toContain("unnameEvents");
    expect(world.progress?.check).toBeNull();
    expect(world.progress?.cleanSince).toBeNull();

    // Applied.
    world.namedEventTimes = [];
    world.namedEventStretches = [];
    roomFor(1);
    await runAt(model, STARTED_AT + 2 * MINUTE + RETRY_BACKOFF_MS);

    expect(world.namedEventStretches).toEqual([STRETCHES[0]]);
  });

  test("the check as the request completes goes on over as many runs as it takes, and the request completes only once it has read every stretch", async () => {
    world.findings = findingsWorld(3, 0);

    const model: SecurityUserErasureRequest = await told();

    await runAt(model, STARTED_AT + MINUTE);
    expect(world.progress?.cleanSince).toBe(
      at(STARTED_AT + MINUTE).toISOString(),
    );

    world.namedEventStretches = [];

    // The final pass reads every finding and changes none: then the completing check, two stretches a run.
    roomFor(2);
    await runAt(model, STARTED_AT + MINUTE + DETECTION_TURN_SETTLE_MS);

    expect(world.progress?.findings?.isFinal).toBe(true);
    expect(world.namedEventStretches).toEqual(STRETCHES.slice(0, 2));
    expect(world.progress?.check?.readFrom).toBe(
      new Date(hourAt(2)).toISOString(),
    );
    expect(completed()).toBe(false);

    roomFor(2);
    await runAt(model, STARTED_AT + 2 * MINUTE + DETECTION_TURN_SETTLE_MS);

    expect(world.namedEventStretches).toEqual(STRETCHES.slice(0, 4));
    expect(completed()).toBe(false);

    roomFor(2);
    await runAt(model, STARTED_AT + 3 * MINUTE + DETECTION_TURN_SETTLE_MS);

    expect(world.namedEventStretches).toEqual(STRETCHES);
    expect(world.calls[world.calls.length - 1]).toMatch(/^completed /);
  });

  test("the completing check finding an event written into a stretch the first check read keeps the request from completing", async () => {
    world.findings = findingsWorld(3, 0);

    const model: SecurityUserErasureRequest = await told();

    await runAt(model, STARTED_AT + MINUTE);
    expect(world.progress?.cleanSince).not.toBeNull();

    // A scan that named the person before every process refused the tokens wrote it since, in the first hour.
    world.namedEventTimes = [hourAt(0) + 5 * MINUTE];
    await runAt(model, STARTED_AT + MINUTE + DETECTION_TURN_SETTLE_MS);

    expect(completed()).toBe(false);
    expect(world.progress?.cleanSince).toBeNull();
    expect(world.progress?.check).toBeNull();
  });
});

/*
 * #12609: a tell reads the events the same way - a stretch at a time, first
 * for who the vault named the person as, then for their stamps and how many
 * events name them - each read held to its time limit, over as many runs as
 * it takes. Here five hours of events, a stretch each.
 */
describe("a project with more events than one read of a tell gets through (#12609)", () => {
  const HOUR: number = 60 * 60 * 1000;
  const FIRST_HOUR: number = Date.parse("2026-11-20T00:00:00.000Z");

  function hourAt(index: number): number {
    return FIRST_HOUR + index * HOUR;
  }

  const STRETCHES: Array<SecurityEventsStretch> = [
    { fromMs: null, toMs: hourAt(1) },
    { fromMs: hourAt(1), toMs: hourAt(2) },
    { fromMs: hourAt(2), toMs: hourAt(3) },
    { fromMs: hourAt(3), toMs: hourAt(4) },
    { fromMs: hourAt(4), toMs: null },
  ];

  const TIMED_OUT: string =
    "attemptFailed 1 InProgress Telling ClickHouse to take the person out of Security Events ran out of its time limit before it read a stretch of the project's events.";

  beforeEach(() => {
    world.eventHours = [0, 1, 2, 3, 4].map(
      (index: number): SecurityEventsHour => {
        return {
          startMs: hourAt(index),
          events: Math.ceil(ERASURE_CHECK_EVENTS_PER_READ * 0.6),
        };
      },
    );
    // Two events name the person: one in the first hour, one in the fourth.
    world.namedEventTimes = [hourAt(0) + 10 * MINUTE, hourAt(3) + 10 * MINUTE];
  });

  // Each run from here has the time for this many stretches of a tell.
  function roomFor(stretches: number): void {
    let left: number = stretches;

    jest
      .spyOn(SecurityUserErasure, "hasRoomToTell")
      .mockImplementation((): boolean => {
        left--;
        return left >= 0;
      });
  }

  function countOf(call: string): number {
    return world.calls.filter((made: string): boolean => {
      return made === call;
    }).length;
  }

  test("is told a stretch at a time - who the vault named, then the stamps and the count - each read of one stretch and held to its time limit, and ClickHouse told once both have read the last", async () => {
    await SecurityUserErasure.processRequest({
      request: request(),
      now: at(STARTED_AT),
    });

    expect(world.pairStretches).toEqual(STRETCHES);
    expect(world.rewriteStretches).toEqual(STRETCHES);
    expect(world.namedEventStretches).toEqual(STRETCHES);

    for (const reads of [
      world.pairReads,
      world.rewriteReads,
      world.namedEventReads,
    ]) {
      expect(reads).toEqual(
        STRETCHES.map((): ClickhouseExecuteOptions => {
          return ERASURE_CHECK_EXECUTE_OPTIONS;
        }),
      );
    }

    // How many events happened in each hour: read once for each step, held to the same limit.
    expect(world.hourReads).toEqual([null, null]);
    expect(SecurityUserErasureEvents.countEventsByHour).toHaveBeenCalledWith(
      expect.objectContaining({
        executeOptions: ERASURE_CHECK_EXECUTE_OPTIONS,
      }),
    );
    // Postgres once every name is found, and ClickHouse told once, after the last stretch's stamps.
    expect(world.calls.indexOf("unnameRecords")).toBeLessThan(
      world.calls.indexOf("rewriteStamps 0"),
    );
    expect(world.calls.indexOf("unnameEvents")).toBeGreaterThan(
      world.calls.lastIndexOf("rewriteStamps 0"),
    );
    expect(countOf("unnameEvents")).toBe(1);
    expect(world.progress).toEqual(
      expect.objectContaining({
        tell: null,
        toldAt: at(STARTED_AT).toISOString(),
        // Each event counted in its own stretch.
        namedEvents: 2,
      }),
    );
  });

  test("a run with the time for part of it keeps where it got to, with the names it found, and the next goes on from there: no stretch read twice, Postgres and ClickHouse told once", async () => {
    const model: SecurityUserErasureRequest = request();

    roomFor(2);
    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    expect(world.pairStretches).toEqual(STRETCHES.slice(0, 2));
    expect(world.progress?.tell).toEqual({
      startedAt: at(STARTED_AT).toISOString(),
      step: SecurityUserErasureTellStep.Names,
      readFrom: new Date(hourAt(2)).toISOString(),
      namedEvents: 0,
      stamps: 0,
    });
    // The names found so far kept with it, and nothing changed yet: not Postgres, not ClickHouse.
    expect(
      describeNames(world.keptNames[world.keptNames.length - 1]!),
    ).toContain(`auth0|${ALICE} -> auth0|${tokenOf(ALICE)}`);
    expect(countOf("unnameRecords")).toBe(0);
    expect(countOf("unnameEvents")).toBe(0);

    roomFor(2);
    await runAt(model, STARTED_AT + MINUTE);

    expect(world.pairStretches).toEqual(STRETCHES.slice(0, 4));
    expect(world.hourReads).toEqual([null, hourAt(2)]);

    // The last stretch of the names, Postgres, then two stretches of the stamps and the count.
    roomFor(3);
    await runAt(model, STARTED_AT + 2 * MINUTE);

    expect(world.pairStretches).toEqual(STRETCHES);
    expect(countOf("unnameRecords")).toBe(1);
    expect(describeNames(world.names[world.names.length - 1]!)).toContain(
      `auth0|${ALICE} -> auth0|${tokenOf(ALICE)}`,
    );
    expect(world.rewriteStretches).toEqual(STRETCHES.slice(0, 2));
    expect(world.namedEventStretches).toEqual(STRETCHES.slice(0, 2));
    expect(world.progress?.tell).toEqual({
      startedAt: at(STARTED_AT).toISOString(),
      step: SecurityUserErasureTellStep.Events,
      readFrom: new Date(hourAt(2)).toISOString(),
      namedEvents: 1,
      stamps: 0,
    });
    expect(countOf("unnameEvents")).toBe(0);

    roomFor(10);
    await runAt(model, STARTED_AT + 3 * MINUTE);

    expect(world.rewriteStretches).toEqual(STRETCHES);
    expect(world.namedEventStretches).toEqual(STRETCHES);
    expect(countOf("unnameRecords")).toBe(1);
    expect(countOf("unnameEvents")).toBe(1);
    expect(countOf("eraseVault")).toBe(1);
    expect(world.progress).toEqual(
      expect.objectContaining({
        tell: null,
        toldAt: at(STARTED_AT + 3 * MINUTE).toISOString(),
        namedEvents: 2,
      }),
    );
  });

  test("a read of a tell that runs out of its time is the request's failure, counted even when the run's own time ran out with it; after its backoff the next run goes on from where the tell got to", async () => {
    const model: SecurityUserErasureRequest = request();
    const deadline: JobDeadline = new JobDeadline();
    let reads: number = 0;

    jest
      .spyOn(SecurityUserErasureEvents, "findNamedPairs")
      .mockImplementation(
        async (data: {
          stretch?: SecurityEventsStretch | undefined;
        }): Promise<Array<{ named: string; hashed: string }>> => {
          reads++;

          if (reads === 3) {
            deadline.end();
            throw new QueryTimeoutException(
              "The read was stopped at its time limit.",
            );
          }

          world.pairStretches.push(data.stretch);
          return [];
        },
      );

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
      deadline,
    });

    expect(world.calls[world.calls.length - 1]).toBe(TIMED_OUT);
    expect(world.progress?.tell?.readFrom).toBe(
      new Date(hourAt(2)).toISOString(),
    );
    expect(countOf("unnameEvents")).toBe(0);

    await runAt(model, STARTED_AT + RETRY_BACKOFF_MS, {
      attempts: 1,
      failureReason: "Telling ClickHouse ran out of its time limit.",
      updatedAt: at(STARTED_AT),
    });

    // The stretch that ran out read again, and none before it.
    expect(world.pairStretches).toEqual(STRETCHES);
    expect(countOf("unnameEvents")).toBe(1);
    expect(world.progress?.tell).toBeNull();
  });
});

describe("a run that fails", () => {
  test("is retried while attempts remain, why it failed kept on the request", async () => {
    world.scanError = new Error("ClickHouse is away");

    await SecurityUserErasure.processRequest({
      request: request(),
      now: at(STARTED_AT),
    });

    expect(world.calls[world.calls.length - 1]).toBe(
      "attemptFailed 1 InProgress ClickHouse is away",
    );
    expect(world.emailed).toBe(0);
  });

  test("on its last attempt, the request fails and the project's owners are told", async () => {
    world.scanError = new Error("ClickHouse is away");

    await SecurityUserErasure.processRequest({
      request: request({
        status: SecurityUserErasureRequestStatus.InProgress,
        attempts: MAX_ERASURE_ATTEMPTS - 1,
        failureReason: "ClickHouse is away",
        updatedAt: at(0),
      }),
      now: at(STARTED_AT + MAX_ERASURE_ATTEMPTS * RETRY_BACKOFF_MS),
    });

    expect(world.calls[world.calls.length - 1]).toBe(
      `failed ${MAX_ERASURE_ATTEMPTS}`,
    );
    expect(world.emailed).toBe(1);
  });

  test("an email that cannot be sent, or a failure that cannot be kept, never throws", async () => {
    world.scanError = new Error("ClickHouse is away");
    jest
      .spyOn(ProjectService, "sendEmailToProjectOwners")
      .mockRejectedValue(new Error("no mail"));

    await expect(
      SecurityUserErasure.processRequest({
        request: request({
          status: SecurityUserErasureRequestStatus.InProgress,
          attempts: MAX_ERASURE_ATTEMPTS - 1,
          failureReason: "x",
          updatedAt: at(0),
        }),
        now: at(STARTED_AT + MAX_ERASURE_ATTEMPTS * RETRY_BACKOFF_MS),
      }),
    ).resolves.toBeUndefined();

    jest
      .spyOn(SecurityUserErasureRequestService, "markAttemptFailed")
      .mockRejectedValue(new Error("no database"));

    await expect(
      SecurityUserErasure.processRequest({
        request: request(),
        now: at(STARTED_AT),
      }),
    ).resolves.toBeUndefined();
  });
});

describe("a run that runs out of its time", () => {
  test("stops between requests: the rest wait for the next run", async () => {
    const deadline: JobDeadline = new JobDeadline();
    const first: SecurityUserErasureRequest = request();
    const second: SecurityUserErasureRequest = request();
    const order: Array<string> = [];

    jest
      .spyOn(SecurityUserErasureRequestService, "getOpenRequests")
      .mockResolvedValue([first, second]);
    jest
      .spyOn(SecurityUserErasure, "processRequest")
      .mockImplementation(
        async (data: {
          request: SecurityUserErasureRequest;
        }): Promise<void> => {
          order.push(data.request.id!.toString());
          deadline.end();
        },
      );

    await SecurityUserErasure.processOpenRequests(at(STARTED_AT), deadline);

    expect(order).toEqual([first.id!.toString()]);
  });
});

describe("whether a final check may start", () => {
  const progress: SecurityUserErasureProgress = readErasureProgress({
    cleanSince: at(STARTED_AT).toISOString(),
  });

  test("only once nothing has named the person for the settle", () => {
    expect(
      SecurityUserErasure.canStartFinalPass({
        progress,
        isClean: true,
        now: at(STARTED_AT + DETECTION_TURN_SETTLE_MS),
      }),
    ).toBe(true);
    expect(
      SecurityUserErasure.canStartFinalPass({
        progress,
        isClean: true,
        now: at(STARTED_AT + DETECTION_TURN_SETTLE_MS - 1),
      }),
    ).toBe(false);
    expect(
      SecurityUserErasure.canStartFinalPass({
        progress,
        isClean: false,
        now: at(STARTED_AT + DETECTION_TURN_SETTLE_MS),
      }),
    ).toBe(false);
    expect(
      SecurityUserErasure.canStartFinalPass({
        progress: readErasureProgress(null),
        isClean: true,
        now: at(STARTED_AT + DETECTION_TURN_SETTLE_MS),
      }),
    ).toBe(false);
  });
});

describe("the names a request goes on looking for (#11044)", () => {
  test("each spelling typed, with its own token, and every name a run kept - each once", () => {
    const keptNames: Array<ErasedName> = [
      { named: ALICE, hashed: tokenOf(ALICE) },
      { named: `auth0|${ALICE}`, hashed: `auth0|${tokenOf(ALICE)}` },
    ];

    expect(
      describeNames(
        SecurityUserErasure.getKeptNames(
          request({
            userToErase: "Alice@Example.com",
            namesToErase: toStoredErasureNames(keptNames),
          }),
        ),
      ),
    ).toEqual(
      [
        `Alice@Example.com -> ${tokenOf("Alice@Example.com")}`,
        `${ALICE} -> ${tokenOf(ALICE)}`,
        `auth0|${ALICE} -> auth0|${tokenOf(ALICE)}`,
      ].sort(),
    );
  });

  test("nothing typed and nothing kept: none", () => {
    expect(
      SecurityUserErasure.getKeptNames(request({ userToErase: undefined })),
    ).toEqual([]);
  });

  test("what the column holds that is no name is never looked for", () => {
    for (const stored of [
      "not json",
      "{}",
      JSON.stringify([{ named: ALICE }]),
      JSON.stringify([{ named: ALICE, hashed: ALICE }]),
      JSON.stringify([{ named: 1, hashed: tokenOf(ALICE) }]),
      JSON.stringify([null]),
    ]) {
      expect(
        SecurityUserErasure.getKeptNames(
          request({ userToErase: undefined, namesToErase: stored }),
        ),
      ).toEqual([]);
    }
  });
});

describe("what the worker leaves alone", () => {
  test("a request over already, or one with no id or project", async () => {
    for (const status of [
      SecurityUserErasureRequestStatus.Completed,
      SecurityUserErasureRequestStatus.Failed,
    ]) {
      await SecurityUserErasure.processRequest({
        request: request({ status }),
        now: at(STARTED_AT + RESUBMIT_AFTER_MS),
      });
    }

    const noId: SecurityUserErasureRequest = new SecurityUserErasureRequest();

    noId.projectId = PROJECT_ID;
    noId.tokens = [tokenOf(ALICE)];
    noId.status = SecurityUserErasureRequestStatus.Pending;
    noId.requestedAt = FILED_AT;

    const noProject: SecurityUserErasureRequest = request();

    noProject.projectId = undefined as unknown as ObjectID;

    for (const unsaved of [noId, noProject]) {
      await SecurityUserErasure.processRequest({
        request: unsaved,
        now: at(STARTED_AT),
      });
    }

    expect(world.calls).toEqual([]);
  });

  test("a request with no token of today's form has nothing left in the vault or the events", async () => {
    expect(await checkWhole(request({ tokens: ["alice"] }))).toBe(
      ErasureCheck.Clean,
    );
    expect(world.namedEventReads).toEqual([]);
  });

  test("processes every open request a run reads, oldest first", async () => {
    const order: Array<string> = [];
    const first: SecurityUserErasureRequest = request();
    const second: SecurityUserErasureRequest = request();

    jest
      .spyOn(SecurityUserErasureRequestService, "getOpenRequests")
      .mockResolvedValue([first, second]);
    jest
      .spyOn(SecurityUserErasure, "processRequest")
      .mockImplementation(
        async (data: {
          request: SecurityUserErasureRequest;
        }): Promise<void> => {
          order.push(data.request.id!.toString());
        },
      );

    await SecurityUserErasure.processOpenRequests(at(STARTED_AT));

    expect(order).toEqual([first.id!.toString(), second.id!.toString()]);
  });
});

/*
 * #11230: the enricher stamped the person's events with the address a feed
 * lists and the feed's indicator. The tell rewrites those stamps, and the
 * request is not done while one is left.
 */
describe("the threat intel stamps on the person's events (#11230)", () => {
  test("are rewritten by every name the run found, before the events lose them", async () => {
    world.stamps = 3;

    await SecurityUserErasure.processRequest({
      request: request({ userToErase: "Alice@Example.com" }),
      now: at(STARTED_AT),
    });

    expect(world.calls.indexOf("rewriteStamps 3")).toBeGreaterThan(
      world.calls.indexOf("unnameRecords"),
    );
    expect(world.calls.indexOf("rewriteStamps 3")).toBeLessThan(
      world.calls.indexOf("unnameEvents"),
    );
    expect(describeNames(world.stampNames[0]!)).toEqual(
      [
        `Alice@Example.com -> ${tokenOf("Alice@Example.com")}`,
        `${ALICE} -> ${tokenOf(ALICE)}`,
        `auth0|${ALICE} -> auth0|${tokenOf(ALICE)}`,
      ].sort(),
    );
  });

  test("a run that rewrote some is no proof nothing is left: its pass is not the final check", async () => {
    world.vaultRows = 0;
    world.namedEvents = 0;
    world.stamps = 1;

    await SecurityUserErasure.processRequest({
      request: request(),
      now: at(STARTED_AT),
    });

    expect(world.progress?.cleanSince).toBeNull();
    expect(world.progress?.findings?.isFinal).toBe(false);
  });

  test("the request stays Erasing while a stamp is left, however clean the vault and the events are", async () => {
    const model: SecurityUserErasureRequest = request();

    await SecurityUserErasure.processRequest({
      request: model,
      now: at(STARTED_AT),
    });

    world.vaultRows = 0;
    world.namedEvents = 0;
    // ClickHouse has not applied the stamps' rewrite yet.
    world.stamps = 1;

    for (let minute: number = 1; minute <= 40; minute++) {
      await runAt(model, STARTED_AT + minute * MINUTE);
    }

    expect(
      world.calls.some((call: string): boolean => {
        return call.startsWith("completed");
      }),
    ).toBe(false);
    expect(world.progress?.cleanSince).toBeNull();

    /*
     * Applied: found at the next check, when it is time to tell ClickHouse
     * again (#12246), and Erased after the final check.
     */
    world.stamps = 0;

    for (let minute: number = 41; minute <= 80; minute++) {
      await runAt(model, STARTED_AT + minute * MINUTE);
    }

    expect(world.calls[world.calls.length - 1]).toMatch(/^completed/);
  });

  test("the check reads the stamps by the names the request kept", async () => {
    world.vaultRows = 0;
    world.namedEvents = 0;
    world.stamps = 1;

    const names: Array<ErasedName> = [
      { named: "Alice@Example.com", hashed: tokenOf("Alice@Example.com") },
    ];

    expect(
      await checkWhole(
        request({
          status: SecurityUserErasureRequestStatus.InProgress,
          userToErase: undefined,
          namesToErase: toStoredErasureNames(names),
        }),
      ),
    ).toBe(ErasureCheck.NotClean);
    expect(describeNames(world.stampNames[0]!)).toEqual(describeNames(names));

    world.stamps = 0;

    expect(
      await checkWhole(
        request({ status: SecurityUserErasureRequestStatus.InProgress }),
      ),
    ).toBe(ErasureCheck.Clean);
  });

  test("the vault or the events still naming the person are found first, and no stamp is read for it", async () => {
    world.stamps = 1;
    world.stampNames = [];

    expect(await checkWhole(request())).toBe(ErasureCheck.NotClean);
    expect(world.stampNames).toHaveLength(0);
  });
});
