import Alert from "../../../Models/DatabaseModels/Alert";
import Incident from "../../../Models/DatabaseModels/Incident";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import AlertService from "../../../Server/Services/AlertService";
import IncidentService from "../../../Server/Services/IncidentService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import OnCallNotRunOnCreate from "../../../Server/Utils/OnCall/OnCallNotRunOnCreate";
import OnCallObserverPaging from "../../../Server/Utils/OnCall/OnCallObserverPaging";
import { OnCallRulesPaging } from "../../../Server/Utils/OnCall/OnCallRulePageAs";
import { OnCallRulePagingHold } from "../../../Server/Utils/OnCall/OnCallRulePagingHold";
import ObjectID from "../../../Types/ObjectID";
import { StartingStage } from "../../../Utils/StartingStage";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * A NEW INCIDENT'S OR ALERT'S ON-CALL POLICIES RUN ONCE, HOWEVER OFTEN ITS
 * CREATE'S STEPS RUN (#12323).
 *
 * Its create's steps can run twice: the follow-up job (RecordCreatedFollowUp)
 * takes them over when the server that made it stopped part-way, and runs
 * them again when its own run fails. Before anything is paged the fan-out
 * marks the start (onCallPoliciesStartedAt, written only while empty). The
 * run that marks it pages everything; a run that finds it marked pages only
 * the policies no execution log names, so nobody is paged twice and a
 * policy the first run never reached still pages.
 *
 * Before #12323 there was no mark: these runs paged every policy again.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0ab00000-0000-4000-8000-000000000101",
);
const RECORD_ID: ObjectID = new ObjectID(
  "0ab00000-0000-4000-8000-000000000102",
);
const POLICY_A: string = "0ab00000-0000-4000-8000-00000000010a";
const POLICY_B: string = "0ab00000-0000-4000-8000-00000000010b";
const OBSERVER_A: string = "0ab00000-0000-4000-8000-00000000010c";
const OBSERVER_B: string = "0ab00000-0000-4000-8000-00000000010d";

type FanOut = (
  record: unknown,
  stage: StartingStage,
  paging: OnCallRulesPaging,
) => Promise<void>;

interface RecordKind {
  name: string;
  service: typeof IncidentService | typeof AlertService;
  record: () => Incident | Alert;
  fanOut: string;
  // The execution logs' column that names the record.
  logColumn: string;
}

function policies(policyIds: Array<string>): Array<OnCallDutyPolicy> {
  return policyIds.map((policyId: string): OnCallDutyPolicy => {
    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    policy._id = policyId;
    return policy;
  });
}

const KINDS: Array<RecordKind> = [
  {
    name: "incident",
    service: IncidentService,
    record: (): Incident => {
      const incident: Incident = new Incident();
      incident.id = RECORD_ID;
      incident.projectId = PROJECT_ID;
      incident.onCallDutyPolicies = policies([POLICY_A, POLICY_B]);
      return incident;
    },
    fanOut: "executeOnCallDutyPoliciesAsync",
    logColumn: "triggeredByIncidentId",
  },
  {
    name: "alert",
    service: AlertService,
    record: (): Alert => {
      const alert: Alert = new Alert();
      alert.id = RECORD_ID;
      alert.projectId = PROJECT_ID;
      alert.onCallDutyPolicies = policies([POLICY_A, POLICY_B]);
      return alert;
    },
    fanOut: "executeAlertOnCallDutyPoliciesAsync",
    logColumn: "triggeredByAlertId",
  },
];

let executePolicy: SpyInstance<typeof OnCallDutyPolicyService.executePolicy>;
let pageObservers: SpyInstance<typeof OnCallObserverPaging.pagePolicies>;
let notRun: SpyInstance<typeof OnCallNotRunOnCreate.createFeedItem>;
let readLogs: ReturnType<typeof jest.fn>;

// The execution logs a run's pages leave behind, as the database holds them.
let logs: Array<OnCallDutyPolicyExecutionLog>;
// Whether the start is marked, as the record's row holds it.
let marked: boolean;

function log(policyId: string): OnCallDutyPolicyExecutionLog {
  const row: OnCallDutyPolicyExecutionLog = new OnCallDutyPolicyExecutionLog();
  row.onCallDutyPolicyId = new ObjectID(policyId);
  return row;
}

beforeEach(() => {
  logs = [];
  marked = false;

  executePolicy = jest
    .spyOn(OnCallDutyPolicyService, "executePolicy")
    .mockImplementation((async (policyId: ObjectID): Promise<void> => {
      logs.push(log(policyId.toString()));
    }) as never) as unknown as typeof executePolicy;
  pageObservers = jest
    .spyOn(OnCallObserverPaging, "pagePolicies")
    .mockImplementation((async (data: {
      policyIds: Array<string>;
    }): Promise<Array<string>> => {
      for (const policyId of data.policyIds) {
        logs.push(log(policyId));
      }
      return [];
    }) as never) as unknown as typeof pageObservers;
  notRun = jest
    .spyOn(OnCallNotRunOnCreate, "createFeedItem")
    .mockResolvedValue(undefined) as unknown as typeof notRun;
  /*
   * The record's feed, as a run that finds the start claimed reads it: it
   * has the line once a run wrote it (hasFeedItem, #13554).
   */
  jest
    .spyOn(OnCallNotRunOnCreate, "hasFeedItem")
    .mockImplementation(async (): Promise<boolean> => {
      return notRun.mock.calls.length > 0;
    });

  readLogs = jest.fn(async (): Promise<Array<OnCallDutyPolicyExecutionLog>> => {
    return logs;
  });
  jest
    .spyOn(OnCallDutyPolicyExecutionLogService, "findBy")
    .mockImplementation(readLogs as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function paging(observerPolicyIds: Array<string>): OnCallRulesPaging {
  return {
    addedPolicyIds: [],
    observerPolicyIds: observerPolicyIds,
    holds: new Map<string, OnCallRulePagingHold>(),
  };
}

// The record's mark, written only while it is empty, as the database does.
function markOnce(kind: RecordKind): void {
  jest
    .spyOn(kind.service, "claimOnCallPoliciesStart")
    .mockImplementation(async (): Promise<boolean> => {
      if (marked) {
        return false;
      }
      marked = true;
      return true;
    });
}

function runFanOut(
  kind: RecordKind,
  stage: StartingStage = StartingStage.Open,
  observers: Array<string> = [OBSERVER_A, OBSERVER_B],
): Promise<void> {
  const target: Record<string, FanOut> = kind.service as unknown as Record<
    string,
    FanOut
  >;
  return target[kind.fanOut]!.bind(kind.service)(
    kind.record(),
    stage,
    paging(observers),
  );
}

function paged(): Array<string> {
  return executePolicy.mock.calls.map((call: Array<unknown>): string => {
    return String(call[0]);
  });
}

describe.each(KINDS)("a new $name's on-call policies", (kind: RecordKind) => {
  test("the first run marks the start, then pages every policy and observer", async () => {
    markOnce(kind);

    await runFanOut(kind);

    expect(marked).toBe(true);
    expect(paged().sort()).toEqual([POLICY_A, POLICY_B].sort());
    expect(pageObservers.mock.calls[0]![0].policyIds).toEqual([
      OBSERVER_A,
      OBSERVER_B,
    ]);
    // The first run reads no logs: nothing ran before it.
    expect(readLogs).not.toHaveBeenCalled();
  });

  test("its create's steps run again - the follow-up job taking over - and nobody is paged twice", async () => {
    markOnce(kind);

    await runFanOut(kind);
    await runFanOut(kind);

    expect(paged().sort()).toEqual([POLICY_A, POLICY_B].sort());
    expect(pageObservers).toHaveBeenCalledTimes(2);
    expect(pageObservers.mock.calls[1]![0].policyIds).toEqual([]);

    // The logs of this record are what is read.
    expect(
      (readLogs.mock.calls[0]![0] as { query: Record<string, unknown> }).query,
    ).toEqual({ [kind.logColumn]: RECORD_ID });
  });

  test("a run that stopped part-way: the next pages only the policies the first never reached", async () => {
    markOnce(kind);

    // The first run marked the start and paged A, then its server stopped.
    marked = true;
    logs.push(log(POLICY_A), log(OBSERVER_A));

    await runFanOut(kind);

    expect(paged()).toEqual([POLICY_B]);
    expect(pageObservers.mock.calls[0]![0].policyIds).toEqual([OBSERVER_B]);
  });

  test("a mark that cannot be written never skips a page", async () => {
    jest
      .spyOn(kind.service, "claimOnCallPoliciesStart")
      .mockRejectedValue(new Error("The database is gone"));

    await runFanOut(kind);

    expect(paged().sort()).toEqual([POLICY_A, POLICY_B].sort());
  });

  test("a later run that cannot read what ran pages nobody, and throws, so the job runs it again", async () => {
    markOnce(kind);
    marked = true;
    readLogs.mockRejectedValue(new Error("The database is gone"));

    await expect(runFanOut(kind)).rejects.toThrow("The database is gone");

    expect(executePolicy).not.toHaveBeenCalled();
    expect(pageObservers).not.toHaveBeenCalled();
  });

  test("created already acknowledged: its feed says once that nobody was paged, however often its steps run", async () => {
    markOnce(kind);

    await runFanOut(kind, StartingStage.Acknowledged);
    await runFanOut(kind, StartingStage.Acknowledged);

    expect(executePolicy).not.toHaveBeenCalled();
    expect(notRun).toHaveBeenCalledTimes(1);
  });

  test("no policies at all: nothing is marked, read or paged", async () => {
    const claim: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return true;
    });
    jest
      .spyOn(kind.service, "claimOnCallPoliciesStart")
      .mockImplementation(claim as never);

    const record: Incident | Alert = kind.record();
    record.onCallDutyPolicies = [];
    const target: Record<string, FanOut> = kind.service as unknown as Record<
      string,
      FanOut
    >;
    await target[kind.fanOut]!.bind(kind.service)(
      record,
      StartingStage.Open,
      paging([]),
    );

    expect(claim).not.toHaveBeenCalled();
    expect(executePolicy).not.toHaveBeenCalled();
  });
});
