import AlertState from "../../../../Models/DatabaseModels/AlertState";
import IncidentState from "../../../../Models/DatabaseModels/IncidentState";
import OnCallDutyPolicy from "../../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import AlertStateService from "../../../../Server/Services/AlertStateService";
import IncidentStateService from "../../../../Server/Services/IncidentStateService";
import OnCallDutyPolicyExecutionLogService from "../../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import logger from "../../../../Server/Utils/Logger";
import OnCallAcknowledgementTimeout, {
  OnCallTimeoutRecordKind,
} from "../../../../Server/Utils/OnCall/OnCallAcknowledgementTimeout";
import OnCallPersonPageAnswer from "../../../../Server/Utils/OnCall/OnCallPersonPageAnswer";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import { ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN } from "../../../../Types/OnCallDutyPolicy/OnCallAcknowledgementTimeout";
import UserNotificationEventType from "../../../../Types/UserNotification/UserNotificationEventType";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { FindOperator } from "typeorm";

jest.mock("../../../../Server/Utils/Logger");

/*
 * THE ACKNOWLEDGEMENT TIMEOUTS OF RECORDS ONEUPTIME MOVES TOGETHER
 * (OnCallAcknowledgementTimeout.onRecordsStateChanged, issue #12329): an
 * episode's alerts moved with it, an incident's linked alerts.
 *
 * What onRecordStateChanged does for one record, done for them all with
 * one read of their runs, and one write of each kind their clocks need:
 *
 *   - resolved: every running clock of each stops, each only if it still
 *     reads what was read - one statement for them all;
 *   - acknowledged: each record not acknowledged before starts the clock of
 *     every policy that paged about it and pages again after an
 *     acknowledgement, on that policy's latest run for it - the older runs'
 *     clocks stopped first, as for one record;
 *   - nobody changed them, so no page of theirs is answered
 *     (OnCallPersonPageAnswer);
 *   - never a throw: the state changes stand.
 *
 * The runs are answered as the database would answer the read, and the
 * Postgres regression test (EpisodeStateCascadePostgres) runs the writes.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "7b000000-0000-4000-8000-000000000001",
);
const POLICY_A: ObjectID = new ObjectID("7b000000-0000-4000-8000-0000000000a1");
const POLICY_B: ObjectID = new ObjectID("7b000000-0000-4000-8000-0000000000b1");
const POLICY_C: ObjectID = new ObjectID("7b000000-0000-4000-8000-0000000000c1");

const CREATED: string = "7b000000-0000-4000-8000-0000000000d1";
const ACKNOWLEDGED: string = "7b000000-0000-4000-8000-0000000000d2";
// Marked as an acknowledgement, after Acknowledged.
const INVESTIGATING: string = "7b000000-0000-4000-8000-0000000000d3";
const RESOLVED: string = "7b000000-0000-4000-8000-0000000000d4";

const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

function statesOf<T extends AlertState | IncidentState>(
  make: () => T,
): Array<T> {
  return (
    [
      [CREATED, 1, "isCreatedState"],
      [ACKNOWLEDGED, 2, "isAcknowledgedState"],
      [INVESTIGATING, 3, null],
      [RESOLVED, 4, "isResolvedState"],
    ] as Array<[string, number, string | null]>
  ).map(([id, order, flag]: [string, number, string | null]): T => {
    const row: T = make();
    row.id = new ObjectID(id);
    row.order = order;
    if (flag) {
      (row as unknown as Record<string, boolean>)[flag] = true;
    }
    return row;
  });
}

function recordIdOf(n: number): ObjectID {
  return new ObjectID(`7b000000-0000-4000-8000-${String(n).padStart(12, "0")}`);
}

function runIdOf(n: number): ObjectID {
  return new ObjectID(`7b000000-0000-4000-9000-${String(n).padStart(12, "0")}`);
}

function policyOf(
  minutes: number | null,
  isArchived: boolean,
): OnCallDutyPolicy {
  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy.isArchived = isArchived;
  (policy as unknown as Record<string, unknown>)[
    "acknowledgementTimeoutInMinutes"
  ] = minutes;
  return policy;
}

interface RunSpec {
  run: number;
  record: number;
  policyId: ObjectID;
  createdMinutesAgo: number;
  // The policy's timeout; null when it does not page again.
  minutes?: number | null;
  isArchived?: boolean;
  isObserverPage?: boolean;
  pageAgainNumber?: number;
  clockStartedAt?: Date;
}

let runs: Array<OnCallDutyPolicyExecutionLog>;
let runColumn: string;
let runsRead: jest.SpyInstance;
let clocksStopped: jest.SpyInstance;
let clocksStarted: jest.SpyInstance;
let clockStopped: jest.SpyInstance;
let clockStarted: jest.SpyInstance;
let pagesAnswered: jest.SpyInstance;
let alertStatesRead: jest.SpyInstance;
let incidentStatesRead: jest.SpyInstance;

function addRun(spec: RunSpec): OnCallDutyPolicyExecutionLog {
  const run: OnCallDutyPolicyExecutionLog = new OnCallDutyPolicyExecutionLog();
  run.id = runIdOf(spec.run);
  run.projectId = PROJECT_ID;
  run.onCallDutyPolicyId = spec.policyId;
  (run as unknown as Record<string, unknown>)[runColumn] = recordIdOf(
    spec.record,
  );
  run.createdAt = new Date(NOW.getTime() - spec.createdMinutesAgo * 60 * 1000);
  run.onCallDutyPolicy = policyOf(
    spec.minutes === undefined ? 30 : spec.minutes,
    Boolean(spec.isArchived),
  );
  run.userNotificationEventType = UserNotificationEventType.AlertCreated;

  if (spec.isObserverPage) {
    run.isObserverPage = true;
  }

  if (spec.pageAgainNumber) {
    run.pageAgainNumber = spec.pageAgainNumber;
  }

  if (spec.clockStartedAt) {
    run.acknowledgementTimeoutStartedAt = spec.clockStartedAt;
  }

  runs.push(run);
  return run;
}

function idsIn(value: unknown): Set<string> {
  const parameters: Array<unknown> = Object.values(
    (value as FindOperator<unknown>).objectLiteralParameters || {},
  );

  return new Set<string>(
    ((parameters[0] as Array<string>) || []).map((id: string): string => {
      return id.toLowerCase();
    }),
  );
}

function keyOf(id: ObjectID | string): string {
  return id.toString().toLowerCase();
}

// The runs a read asks for, as the database would answer it.
function answer(args: {
  query: Record<string, unknown>;
  sort?: { createdAt?: SortOrder };
}): Array<OnCallDutyPolicyExecutionLog> {
  const byRecord: unknown = args.query[runColumn];
  const byPolicy: unknown = args.query["onCallDutyPolicyId"];
  const onlyRunning: boolean = "acknowledgementTimeoutStartedAt" in args.query;

  const found: Array<OnCallDutyPolicyExecutionLog> = runs.filter(
    (run: OnCallDutyPolicyExecutionLog): boolean => {
      const recordId: string = keyOf(
        (run as unknown as Record<string, ObjectID>)[runColumn]!,
      );

      if (byRecord instanceof FindOperator) {
        if (!idsIn(byRecord).has(recordId)) {
          return false;
        }
      } else if (byRecord instanceof ObjectID) {
        if (keyOf(byRecord) !== recordId) {
          return false;
        }
      }

      if (
        byPolicy instanceof ObjectID &&
        keyOf(byPolicy) !== keyOf(run.onCallDutyPolicyId!)
      ) {
        return false;
      }

      return !onlyRunning || Boolean(run.acknowledgementTimeoutStartedAt);
    },
  );

  if (args.sort?.createdAt === SortOrder.Descending) {
    found.sort(
      (a: OnCallDutyPolicyExecutionLog, b: OnCallDutyPolicyExecutionLog) => {
        return b.createdAt!.getTime() - a.createdAt!.getTime();
      },
    );
  }

  return found;
}

async function changed(
  stateId: string,
  records: Array<{ record: number; from?: string | null }>,
  kind: OnCallTimeoutRecordKind = "alert",
): Promise<void> {
  await OnCallAcknowledgementTimeout.onRecordsStateChanged({
    kind: kind,
    projectId: PROJECT_ID,
    stateId: new ObjectID(stateId),
    records: records.map(
      (entry: {
        record: number;
        from?: string | null;
      }): { recordId: ObjectID; previousStateId: ObjectID | null } => {
        return {
          recordId: recordIdOf(entry.record),
          previousStateId: entry.from ? new ObjectID(entry.from) : null,
        };
      },
    ),
  });
}

function startedRuns(): Array<string> {
  return clocksStarted.mock.calls
    .flatMap(
      (call: Array<{ executionLogIds: Array<ObjectID> }>): Array<ObjectID> => {
        return call[0]!.executionLogIds;
      },
    )
    .map((id: ObjectID): string => {
      return keyOf(id);
    })
    .sort();
}

function stoppedClocks(): Array<[string, string]> {
  return clocksStopped.mock.calls
    .flatMap(
      (
        call: Array<
          Array<{ executionLogId: ObjectID; expectedStartedAt: Date }>
        >,
      ): Array<{ executionLogId: ObjectID; expectedStartedAt: Date }> => {
        return call[0]!;
      },
    )
    .map(
      (clock: {
        executionLogId: ObjectID;
        expectedStartedAt: Date;
      }): [string, string] => {
        return [
          keyOf(clock.executionLogId),
          clock.expectedStartedAt.toISOString(),
        ];
      },
    )
    .sort();
}

beforeEach(() => {
  jest.clearAllMocks();

  runs = [];
  runColumn = "triggeredByAlertId";

  alertStatesRead = jest
    .spyOn(AlertStateService, "getAllAlertStates")
    .mockImplementation((async () => {
      return statesOf<AlertState>(() => {
        return new AlertState();
      });
    }) as never);

  incidentStatesRead = jest
    .spyOn(IncidentStateService, "getAllIncidentStates")
    .mockImplementation((async () => {
      return statesOf<IncidentState>(() => {
        return new IncidentState();
      });
    }) as never);

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(new Date(NOW));

  runsRead = jest
    .spyOn(OnCallDutyPolicyExecutionLogService, "findBy")
    .mockImplementation((async (args: {
      query: Record<string, unknown>;
      sort?: { createdAt?: SortOrder };
    }) => {
      return answer(args);
    }) as never);

  clocksStopped = jest
    .spyOn(
      OnCallDutyPolicyExecutionLogService,
      "stopAcknowledgementTimeoutClocks",
    )
    .mockImplementation((async (
      clocks: Array<{ executionLogId: ObjectID }>,
    ): Promise<Set<string>> => {
      return new Set<string>(
        clocks.map((clock: { executionLogId: ObjectID }): string => {
          return keyOf(clock.executionLogId);
        }),
      );
    }) as never);

  clocksStarted = jest
    .spyOn(
      OnCallDutyPolicyExecutionLogService,
      "startAcknowledgementTimeoutClocks",
    )
    .mockResolvedValue(undefined as never);

  clockStopped = jest
    .spyOn(
      OnCallDutyPolicyExecutionLogService,
      "stopAcknowledgementTimeoutClock",
    )
    .mockResolvedValue(true as never);

  clockStarted = jest
    .spyOn(
      OnCallDutyPolicyExecutionLogService,
      "startAcknowledgementTimeoutClock",
    )
    .mockResolvedValue(undefined as never);

  pagesAnswered = jest
    .spyOn(OnCallPersonPageAnswer, "onRecordStateChanged")
    .mockResolvedValue(0 as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("records resolved together", () => {
  test("one read of their runs whose clocks run, and one write stopping them all, each as it was read", async () => {
    const first: OnCallDutyPolicyExecutionLog = addRun({
      run: 1,
      record: 1,
      policyId: POLICY_A,
      createdMinutesAgo: 30,
      clockStartedAt: new Date(NOW.getTime() - 60 * 1000),
    });
    const second: OnCallDutyPolicyExecutionLog = addRun({
      run: 2,
      record: 2,
      policyId: POLICY_B,
      createdMinutesAgo: 20,
      clockStartedAt: new Date(NOW.getTime() - 2 * 60 * 1000),
    });
    // No clock running: nothing to stop.
    addRun({ run: 3, record: 3, policyId: POLICY_A, createdMinutesAgo: 10 });

    await changed(RESOLVED, [
      { record: 1, from: ACKNOWLEDGED },
      { record: 2, from: INVESTIGATING },
      { record: 3, from: CREATED },
    ]);

    expect(runsRead).toHaveBeenCalledTimes(1);
    const read: { query: Record<string, unknown> } = runsRead.mock.calls[0][0];
    expect(Object.keys(read.query).sort()).toEqual(
      ["acknowledgementTimeoutStartedAt", "triggeredByAlertId"].sort(),
    );
    expect(Array.from(idsIn(read.query["triggeredByAlertId"]))).toEqual(
      [1, 2, 3].map((n: number): string => {
        return keyOf(recordIdOf(n));
      }),
    );

    expect(clocksStopped).toHaveBeenCalledTimes(1);
    expect(stoppedClocks()).toEqual(
      [
        [
          keyOf(first.id!),
          first.acknowledgementTimeoutStartedAt!.toISOString(),
        ],
        [
          keyOf(second.id!),
          second.acknowledgementTimeoutStartedAt!.toISOString(),
        ],
      ].sort(),
    );

    // None started, none stopped one at a time.
    expect(clocksStarted).not.toHaveBeenCalled();
    expect(clockStopped).not.toHaveBeenCalled();
    expect(clockStarted).not.toHaveBeenCalled();
  });

  test("an incident's runs are found by its own column", async () => {
    runColumn = "triggeredByIncidentId";
    addRun({
      run: 1,
      record: 1,
      policyId: POLICY_A,
      createdMinutesAgo: 30,
      clockStartedAt: new Date(NOW.getTime() - 60 * 1000),
    });

    await changed(RESOLVED, [{ record: 1, from: ACKNOWLEDGED }], "incident");

    expect(incidentStatesRead).toHaveBeenCalledTimes(1);
    expect(alertStatesRead).not.toHaveBeenCalled();
    expect(Object.keys(runsRead.mock.calls[0][0].query).sort()).toEqual(
      ["acknowledgementTimeoutStartedAt", "triggeredByIncidentId"].sort(),
    );
    expect(stoppedClocks()).toHaveLength(1);
  });
});

describe("records acknowledged together", () => {
  test("each starts the clock of every policy that pages again, on that policy's latest run for it, with one read and one write", async () => {
    // Record 1: policy A paged, then paged again; policy B once.
    const staleClock: Date = new Date(NOW.getTime() - 40 * 60 * 1000);
    addRun({
      run: 11,
      record: 1,
      policyId: POLICY_A,
      createdMinutesAgo: 50,
      clockStartedAt: staleClock,
    });
    addRun({
      run: 12,
      record: 1,
      policyId: POLICY_A,
      createdMinutesAgo: 10,
      pageAgainNumber: 1,
    });
    addRun({ run: 13, record: 1, policyId: POLICY_B, createdMinutesAgo: 50 });
    // Record 2: policy A once.
    addRun({ run: 21, record: 2, policyId: POLICY_A, createdMinutesAgo: 5 });

    await changed(ACKNOWLEDGED, [
      { record: 1, from: CREATED },
      { record: 2, from: null },
    ]);

    // Every run of a policy about them, the latest first, read once.
    expect(runsRead).toHaveBeenCalledTimes(1);
    const read: {
      query: Record<string, unknown>;
      sort: { createdAt: SortOrder };
    } = runsRead.mock.calls[0][0];
    expect(Object.keys(read.query).sort()).toEqual(
      ["onCallDutyPolicyId", "triggeredByAlertId"].sort(),
    );
    expect(read.sort).toEqual({ createdAt: SortOrder.Descending });

    // The older run's clock stops, before the latest runs' start.
    expect(stoppedClocks()).toEqual([
      [keyOf(runIdOf(11)), staleClock.toISOString()],
    ]);
    expect(clocksStarted).toHaveBeenCalledTimes(1);
    expect(clocksStarted.mock.calls[0][0].startedAt).toEqual(NOW);
    expect(startedRuns()).toEqual(
      [runIdOf(12), runIdOf(13), runIdOf(21)]
        .map((id: ObjectID): string => {
          return keyOf(id);
        })
        .sort(),
    );
    expect(clocksStopped.mock.invocationCallOrder[0]).toBeLessThan(
      clocksStarted.mock.invocationCallOrder[0]!,
    );

    // Not one record, or one run, at a time.
    expect(clockStarted).not.toHaveBeenCalled();
    expect(clockStopped).not.toHaveBeenCalled();
  });

  test("only records acknowledged now: one acknowledged before is not read, nor started again", async () => {
    addRun({ run: 1, record: 1, policyId: POLICY_A, createdMinutesAgo: 5 });
    addRun({ run: 2, record: 2, policyId: POLICY_A, createdMinutesAgo: 5 });

    // Record 2 moves on within the acknowledged states.
    await changed(INVESTIGATING, [
      { record: 1, from: CREATED },
      { record: 2, from: ACKNOWLEDGED },
    ]);

    expect(
      Array.from(idsIn(runsRead.mock.calls[0][0].query["triggeredByAlertId"])),
    ).toEqual([keyOf(recordIdOf(1))]);
    expect(startedRuns()).toEqual([keyOf(runIdOf(1))]);
  });

  test("every record acknowledged before: nothing is read", async () => {
    addRun({ run: 1, record: 1, policyId: POLICY_A, createdMinutesAgo: 5 });

    await changed(INVESTIGATING, [{ record: 1, from: ACKNOWLEDGED }]);

    expect(runsRead).not.toHaveBeenCalled();
    expect(clocksStarted).not.toHaveBeenCalled();
  });

  test("a policy that does not page again, an archived one, or an observer's page starts no clock", async () => {
    addRun({
      run: 1,
      record: 1,
      policyId: POLICY_A,
      createdMinutesAgo: 5,
      minutes: null,
    });
    addRun({
      run: 2,
      record: 1,
      policyId: POLICY_B,
      createdMinutesAgo: 5,
      isArchived: true,
    });
    addRun({
      run: 3,
      record: 1,
      policyId: POLICY_C,
      createdMinutesAgo: 5,
      isObserverPage: true,
    });

    await changed(ACKNOWLEDGED, [{ record: 1, from: CREATED }]);

    expect(startedRuns()).toEqual([]);
    expect(stoppedClocks()).toEqual([]);
  });

  test("an observer's page of a policy that also paged responders: the clock starts on the responders' latest run", async () => {
    addRun({ run: 1, record: 1, policyId: POLICY_A, createdMinutesAgo: 20 });
    addRun({
      run: 2,
      record: 1,
      policyId: POLICY_A,
      createdMinutesAgo: 5,
      isObserverPage: true,
    });

    await changed(ACKNOWLEDGED, [{ record: 1, from: CREATED }]);

    expect(startedRuns()).toEqual([keyOf(runIdOf(1))]);
  });

  test("a policy that paged again as often as it may starts none", async () => {
    addRun({ run: 1, record: 1, policyId: POLICY_A, createdMinutesAgo: 60 });
    addRun({
      run: 2,
      record: 1,
      policyId: POLICY_A,
      createdMinutesAgo: 5,
      pageAgainNumber: ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN,
    });
    // Another record of the same set still has pages again left.
    addRun({ run: 3, record: 2, policyId: POLICY_A, createdMinutesAgo: 5 });

    await changed(ACKNOWLEDGED, [
      { record: 1, from: CREATED },
      { record: 2, from: CREATED },
    ]);

    expect(startedRuns()).toEqual([keyOf(runIdOf(3))]);
  });

  test("a read that came back full may have left runs out: each record is read on its own, as one record's change reads it", async () => {
    addRun({ run: 1, record: 1, policyId: POLICY_A, createdMinutesAgo: 20 });
    addRun({ run: 2, record: 2, policyId: POLICY_B, createdMinutesAgo: 20 });

    runsRead.mockImplementation((async (args: {
      query: Record<string, unknown>;
      sort?: { createdAt?: SortOrder };
    }) => {
      if (args.query[runColumn] instanceof FindOperator) {
        // As many as one read holds: the oldest may be past it.
        return new Array<OnCallDutyPolicyExecutionLog>(LIMIT_PER_PROJECT).fill(
          runs[0]!,
        );
      }

      return answer(args);
    }) as never);

    await changed(ACKNOWLEDGED, [
      { record: 1, from: CREATED },
      { record: 2, from: CREATED },
    ]);

    expect(clocksStarted).not.toHaveBeenCalled();
    expect(
      clockStarted.mock.calls
        .map((call: Array<{ executionLogId: ObjectID }>): string => {
          return keyOf(call[0]!.executionLogId);
        })
        .sort(),
    ).toEqual([keyOf(runIdOf(1)), keyOf(runIdOf(2))].sort());
  });
});

describe("what else is asked", () => {
  test("no page of theirs is answered: nobody changed them", async () => {
    addRun({ run: 1, record: 1, policyId: POLICY_A, createdMinutesAgo: 5 });

    await changed(ACKNOWLEDGED, [{ record: 1, from: CREATED }]);
    await changed(RESOLVED, [{ record: 1, from: ACKNOWLEDGED }]);

    expect(pagesAnswered).not.toHaveBeenCalled();
  });

  test("a state neither acknowledged nor resolved reads no runs", async () => {
    addRun({ run: 1, record: 1, policyId: POLICY_A, createdMinutesAgo: 5 });

    await changed(CREATED, [{ record: 1, from: null }]);

    expect(runsRead).not.toHaveBeenCalled();
    expect(clocksStarted).not.toHaveBeenCalled();
    expect(clocksStopped).not.toHaveBeenCalled();
  });

  test("no records: nothing is read", async () => {
    await changed(RESOLVED, []);

    expect(alertStatesRead).not.toHaveBeenCalled();
    expect(runsRead).not.toHaveBeenCalled();
  });

  test("never throws: a read that fails is logged, and the state changes stand", async () => {
    runsRead.mockImplementation((async () => {
      throw new Error("connection reset");
    }) as never);

    await expect(
      changed(RESOLVED, [{ record: 1, from: ACKNOWLEDGED }]),
    ).resolves.toBeUndefined();
    expect(logger.error).toHaveBeenCalled();
  });

  test("never throws: a write that fails is logged, and the state changes stand", async () => {
    addRun({ run: 1, record: 1, policyId: POLICY_A, createdMinutesAgo: 5 });
    clocksStarted.mockImplementation((async () => {
      throw new Error("connection reset");
    }) as never);

    await expect(
      changed(ACKNOWLEDGED, [{ record: 1, from: CREATED }]),
    ).resolves.toBeUndefined();
    expect(logger.error).toHaveBeenCalled();
  });
});

/*
 * The two writes, each one statement for every run: the same plain write of
 * the one column, with no hooks, as startAcknowledgementTimeoutClock and
 * stopAcknowledgementTimeoutClock make for one run.
 */
describe("the clocks' writes for many runs", () => {
  let statements: Array<{ sql: string; parameters: Array<unknown> }>;
  let rowsBack: Array<unknown>;

  beforeEach(() => {
    statements = [];
    rowsBack = [];
    clocksStopped.mockRestore();
    clocksStarted.mockRestore();

    jest
      .spyOn(OnCallDutyPolicyExecutionLogService, "getRepository")
      .mockReturnValue({
        manager: {
          query: async (
            sql: string,
            parameters: Array<unknown>,
          ): Promise<Array<unknown>> => {
            statements.push({ sql: sql, parameters: parameters });
            return rowsBack;
          },
        },
      } as never);
  });

  test("start: one UPDATE of the one column for them all, at one time", async () => {
    await OnCallDutyPolicyExecutionLogService.startAcknowledgementTimeoutClocks(
      {
        executionLogIds: [runIdOf(1), runIdOf(2)],
        startedAt: NOW,
      },
    );

    expect(statements).toHaveLength(1);
    expect(statements[0]!.sql.replace(/\s+/g, " ").trim()).toBe(
      'UPDATE "OnCallDutyPolicyExecutionLog" SET "acknowledgementTimeoutStartedAt" = $1 WHERE "_id" = ANY($2::uuid[])',
    );
    expect(statements[0]!.parameters).toEqual([
      NOW,
      [runIdOf(1).toString(), runIdOf(2).toString()],
    ]);
  });

  test("stop: one statement, each clock only if it still reads what was read, saying which it stopped", async () => {
    const read: Date = new Date(NOW.getTime() - 60 * 1000);
    rowsBack = [{ _id: runIdOf(2).toString().toUpperCase() }];

    const stopped: Set<string> =
      await OnCallDutyPolicyExecutionLogService.stopAcknowledgementTimeoutClocks(
        [
          { executionLogId: runIdOf(1), expectedStartedAt: read },
          { executionLogId: runIdOf(2), expectedStartedAt: read },
        ],
      );

    expect(statements).toHaveLength(1);
    const sql: string = statements[0]!.sql.replace(/\s+/g, " ");
    expect(sql).toContain(
      'SET "acknowledgementTimeoutStartedAt" = NULL FROM unnest($1::uuid[], $2::timestamptz[])',
    );
    expect(sql).toContain(
      'AND "run"."acknowledgementTimeoutStartedAt" = "clock"."startedAt"',
    );
    expect(sql).not.toContain('"updatedAt"');
    expect(sql).not.toContain('"version"');
    expect(statements[0]!.parameters).toEqual([
      [runIdOf(1).toString(), runIdOf(2).toString()],
      [read, read],
    ]);
    expect(Array.from(stopped)).toEqual([keyOf(runIdOf(2))]);
  });

  test("none to start or stop: no statement", async () => {
    await OnCallDutyPolicyExecutionLogService.startAcknowledgementTimeoutClocks(
      { executionLogIds: [], startedAt: NOW },
    );

    expect(
      await OnCallDutyPolicyExecutionLogService.stopAcknowledgementTimeoutClocks(
        [],
      ),
    ).toEqual(new Set<string>());
    expect(statements).toEqual([]);
  });
});
