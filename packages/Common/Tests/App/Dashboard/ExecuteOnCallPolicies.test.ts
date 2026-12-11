import { describe, expect, test } from "@jest/globals";
import {
  NO_ON_CALL_POLICY_PICKED_MESSAGE,
  OnCallPoliciesExecution,
  OnCallPolicyToExecute,
  buildOnCallPolicyRun,
  executeOnCallPolicies,
  getOnCallPoliciesToTryAgain,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutePolicy/ExecuteOnCallPolicies";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import { OnCallPageRecordType } from "../../../Types/OnCallDutyPolicy/OnCallPagePassOn";
import UserNotificationEventType from "../../../Types/UserNotification/UserNotificationEventType";

/*
 * EXECUTE SEVERAL ON-CALL POLICIES AT ONCE (#13651): THE RULES.
 *
 * The Execute On-Call Policy dialog of an incident, an alert and an episode
 * picks several policies, and starts each as it started its one policy
 * before: one run (OnCallDutyPolicyExecutionLog) per policy, sent with the
 * same request, one after the other. A refusal does not stop the next; what
 * stays picked afterwards is only what was refused, so trying again starts
 * only those. Here the rules on their own, with the request stubbed: which
 * started, which were refused and why, what stays picked, and what each run
 * says for each kind of record.
 */

const RECORD_ID: ObjectID = new ObjectID(
  "13651000-0000-4000-8000-000000000001",
);

const CHECKOUT: OnCallPolicyToExecute = {
  id: "13651000-0000-4000-8000-0000000000a1",
  name: "Checkout primary on-call",
};

const PAYMENTS: OnCallPolicyToExecute = {
  id: "13651000-0000-4000-8000-0000000000a2",
  name: "Payments on-call",
};

const DATABASE: OnCallPolicyToExecute = {
  id: "13651000-0000-4000-8000-0000000000a3",
  name: "Database on-call",
};

const PERMISSION_REFUSAL: string =
  "You do not have permission to create this On-Call Policy Execution Log.";

// The request, stubbed: the runs it was handed, and a refusal for some.
interface RunRequest {
  runs: Array<OnCallDutyPolicyExecutionLog>;
  createRun: (run: OnCallDutyPolicyExecutionLog) => Promise<unknown>;
}

function runRequest(refusals: Record<string, string> = {}): RunRequest {
  const runs: Array<OnCallDutyPolicyExecutionLog> = [];

  return {
    runs: runs,
    createRun: async (run: OnCallDutyPolicyExecutionLog): Promise<unknown> => {
      runs.push(run);

      const refusal: string | undefined =
        refusals[run.onCallDutyPolicyId!.toString()];

      if (refusal) {
        throw new Error(refusal);
      }

      return run;
    },
  };
}

// How the dialog words an error: here, as the error says it.
function errorMessage(error: unknown): string {
  return (error as Error).message;
}

function policyIdsOf(runs: Array<OnCallDutyPolicyExecutionLog>): Array<string> {
  return runs.map((run: OnCallDutyPolicyExecutionLog): string => {
    return run.onCallDutyPolicyId!.toString();
  });
}

async function executeThree(
  request: RunRequest,
): Promise<OnCallPoliciesExecution> {
  return await executeOnCallPolicies({
    recordType: OnCallPageRecordType.Incident,
    recordId: RECORD_ID,
    policies: [CHECKOUT, PAYMENTS, DATABASE],
    isObserverPage: false,
    createRun: request.createRun,
    getErrorMessage: errorMessage,
  });
}

describe("executeOnCallPolicies", () => {
  test("every policy started: one run each, in the order picked, and none left to try again", async () => {
    const request: RunRequest = runRequest();

    const execution: OnCallPoliciesExecution = await executeThree(request);

    expect(policyIdsOf(request.runs)).toEqual([
      CHECKOUT.id,
      PAYMENTS.id,
      DATABASE.id,
    ]);
    expect(execution).toEqual({
      executed: [CHECKOUT, PAYMENTS, DATABASE],
      failed: [],
    });
    expect(getOnCallPoliciesToTryAgain(execution)).toEqual([]);
  });

  test("one of three refused: the others still start, the refused one is named with the server's words, and only it stays picked", async () => {
    const request: RunRequest = runRequest({
      [PAYMENTS.id]: PERMISSION_REFUSAL,
    });

    const execution: OnCallPoliciesExecution = await executeThree(request);

    // The refusal did not stop the next policy.
    expect(policyIdsOf(request.runs)).toEqual([
      CHECKOUT.id,
      PAYMENTS.id,
      DATABASE.id,
    ]);
    expect(execution.executed).toEqual([CHECKOUT, DATABASE]);
    expect(execution.failed).toEqual([
      { policy: PAYMENTS, message: PERMISSION_REFUSAL },
    ]);
    expect(getOnCallPoliciesToTryAgain(execution)).toEqual([PAYMENTS.id]);
  });

  test("every policy refused: each named with its own reason, and all stay picked, in the order picked", async () => {
    const request: RunRequest = runRequest({
      [CHECKOUT.id]: PERMISSION_REFUSAL,
      [PAYMENTS.id]:
        "This incident is resolved, so no on-call policy was started.",
      [DATABASE.id]: "On-Call Policy not found.",
    });

    const execution: OnCallPoliciesExecution = await executeThree(request);

    expect(request.runs).toHaveLength(3);
    expect(execution.executed).toEqual([]);
    expect(execution.failed).toEqual([
      { policy: CHECKOUT, message: PERMISSION_REFUSAL },
      {
        policy: PAYMENTS,
        message: "This incident is resolved, so no on-call policy was started.",
      },
      { policy: DATABASE, message: "On-Call Policy not found." },
    ]);
    expect(getOnCallPoliciesToTryAgain(execution)).toEqual([
      CHECKOUT.id,
      PAYMENTS.id,
      DATABASE.id,
    ]);
  });

  test("trying again with what stayed picked starts only those", async () => {
    let isDatabaseRefused: boolean = true;
    const runs: Array<OnCallDutyPolicyExecutionLog> = [];
    const createRun: (
      run: OnCallDutyPolicyExecutionLog,
    ) => Promise<unknown> = async (
      run: OnCallDutyPolicyExecutionLog,
    ): Promise<unknown> => {
      runs.push(run);

      if (
        run.onCallDutyPolicyId!.toString() === DATABASE.id &&
        isDatabaseRefused
      ) {
        isDatabaseRefused = false;
        throw new Error(PERMISSION_REFUSAL);
      }

      return run;
    };

    const first: OnCallPoliciesExecution = await executeOnCallPolicies({
      recordType: OnCallPageRecordType.Alert,
      recordId: RECORD_ID,
      policies: [CHECKOUT, PAYMENTS, DATABASE],
      isObserverPage: false,
      createRun: createRun,
      getErrorMessage: errorMessage,
    });

    const stillPicked: Array<string> = getOnCallPoliciesToTryAgain(first);
    const policies: Array<OnCallPolicyToExecute> = [
      CHECKOUT,
      PAYMENTS,
      DATABASE,
    ];

    const second: OnCallPoliciesExecution = await executeOnCallPolicies({
      recordType: OnCallPageRecordType.Alert,
      recordId: RECORD_ID,
      policies: policies.filter((policy: OnCallPolicyToExecute): boolean => {
        return stillPicked.includes(policy.id);
      }),
      isObserverPage: false,
      createRun: createRun,
      getErrorMessage: errorMessage,
    });

    expect(second).toEqual({ executed: [DATABASE], failed: [] });
    // Checkout and payments were started once each, never again.
    expect(policyIdsOf(runs)).toEqual([
      CHECKOUT.id,
      PAYMENTS.id,
      DATABASE.id,
      DATABASE.id,
    ]);
  });

  test("one after the other: the next run is sent only once the one before has its answer", async () => {
    const sent: Array<string> = [];
    const answers: Array<() => void> = [];

    const executing: Promise<OnCallPoliciesExecution> = executeOnCallPolicies({
      recordType: OnCallPageRecordType.Incident,
      recordId: RECORD_ID,
      policies: [CHECKOUT, PAYMENTS],
      isObserverPage: false,
      createRun: (run: OnCallDutyPolicyExecutionLog): Promise<unknown> => {
        sent.push(run.onCallDutyPolicyId!.toString());

        return new Promise<void>((resolve: () => void) => {
          answers.push(resolve);
        });
      },
      getErrorMessage: errorMessage,
    });

    await Promise.resolve();
    expect(sent).toEqual([CHECKOUT.id]);

    answers[0]!();
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
    expect(sent).toEqual([CHECKOUT.id, PAYMENTS.id]);

    answers[1]!();
    expect(await executing).toEqual({
      executed: [CHECKOUT, PAYMENTS],
      failed: [],
    });
  });

  test("the error is worded by the dialog's own wording, whatever was thrown", async () => {
    const execution: OnCallPoliciesExecution = await executeOnCallPolicies({
      recordType: OnCallPageRecordType.Incident,
      recordId: RECORD_ID,
      policies: [CHECKOUT],
      isObserverPage: false,
      createRun: async (): Promise<unknown> => {
        throw { status: 403 };
      },
      getErrorMessage: (error: unknown): string => {
        return `Refused with ${(error as { status: number }).status}.`;
      },
    });

    expect(execution.failed).toEqual([
      { policy: CHECKOUT, message: "Refused with 403." },
    ]);
  });

  test("a policy picked twice is started once", async () => {
    const request: RunRequest = runRequest();

    const execution: OnCallPoliciesExecution = await executeOnCallPolicies({
      recordType: OnCallPageRecordType.Incident,
      recordId: RECORD_ID,
      policies: [CHECKOUT, PAYMENTS, { ...CHECKOUT }],
      isObserverPage: false,
      createRun: request.createRun,
      getErrorMessage: errorMessage,
    });

    expect(policyIdsOf(request.runs)).toEqual([CHECKOUT.id, PAYMENTS.id]);
    expect(execution.executed).toEqual([CHECKOUT, PAYMENTS]);
  });

  test("nothing picked: refused, and nothing is sent", async () => {
    const request: RunRequest = runRequest();

    const executing: Promise<OnCallPoliciesExecution> = executeOnCallPolicies({
      recordType: OnCallPageRecordType.Incident,
      recordId: RECORD_ID,
      policies: [],
      isObserverPage: false,
      createRun: request.createRun,
      getErrorMessage: errorMessage,
    });

    await expect(executing).rejects.toBeInstanceOf(BadDataException);
    await expect(executing).rejects.toThrow(NO_ON_CALL_POLICY_PICKED_MESSAGE);
    expect(NO_ON_CALL_POLICY_PICKED_MESSAGE).toBe(
      "Pick at least one on-call policy.",
    );
    expect(request.runs).toEqual([]);
  });
});

/*
 * What each run says, for each kind of record: as each feed's form set it,
 * and as Slack's and Microsoft Teams' Execute On-Call Policy set it.
 */
describe("buildOnCallPolicyRun, for each kind of record", () => {
  interface RecordCase {
    recordType: OnCallPageRecordType;
    triggeredBy: keyof OnCallDutyPolicyExecutionLog;
    eventType: UserNotificationEventType;
  }

  const TRIGGERED_BY_FIELDS: Array<keyof OnCallDutyPolicyExecutionLog> = [
    "triggeredByIncidentId",
    "triggeredByAlertId",
    "triggeredByIncidentEpisodeId",
    "triggeredByAlertEpisodeId",
  ];

  const RECORDS: Array<RecordCase> = [
    {
      recordType: OnCallPageRecordType.Incident,
      triggeredBy: "triggeredByIncidentId",
      eventType: UserNotificationEventType.IncidentCreated,
    },
    {
      recordType: OnCallPageRecordType.Alert,
      triggeredBy: "triggeredByAlertId",
      eventType: UserNotificationEventType.AlertCreated,
    },
    {
      recordType: OnCallPageRecordType.IncidentEpisode,
      triggeredBy: "triggeredByIncidentEpisodeId",
      eventType: UserNotificationEventType.IncidentEpisodeCreated,
    },
    {
      recordType: OnCallPageRecordType.AlertEpisode,
      triggeredBy: "triggeredByAlertEpisodeId",
      eventType: UserNotificationEventType.AlertEpisodeCreated,
    },
  ];

  test("covers every kind of record", () => {
    expect(
      RECORDS.map((record: RecordCase): OnCallPageRecordType => {
        return record.recordType;
      }).sort(),
    ).toEqual((Object.values(OnCallPageRecordType) as Array<string>).sort());
  });

  test.each(RECORDS)(
    "$recordType: the record that triggered it, what its notifications are about, the policy, and whether it pages as observers",
    async (record: RecordCase) => {
      const request: RunRequest = runRequest();

      await executeOnCallPolicies({
        recordType: record.recordType,
        recordId: RECORD_ID,
        policies: [CHECKOUT, DATABASE],
        isObserverPage: true,
        createRun: request.createRun,
        getErrorMessage: errorMessage,
      });

      expect(request.runs).toHaveLength(2);

      for (const [index, run] of request.runs.entries()) {
        expect(run).toBeInstanceOf(OnCallDutyPolicyExecutionLog);

        // As the request sends it (ModelAPI.create).
        const sent: JSONObject = JSONFunctions.serialize(
          BaseModel.toJSON(run, OnCallDutyPolicyExecutionLog),
        );

        expect(sent).toEqual({
          onCallDutyPolicyId: {
            _type: "ObjectID",
            value: [CHECKOUT.id, DATABASE.id][index],
          },
          [record.triggeredBy]: {
            _type: "ObjectID",
            value: RECORD_ID.toString(),
          },
          userNotificationEventType: record.eventType,
          isObserverPage: true,
        });

        // No other record is said to have triggered it.
        for (const field of TRIGGERED_BY_FIELDS) {
          if (field !== record.triggeredBy) {
            expect({ field, value: run[field] }).toEqual({
              field,
              value: undefined,
            });
          }
        }
      }
    },
  );

  test("pages to respond unless asked to page as observers", () => {
    const run: OnCallDutyPolicyExecutionLog = buildOnCallPolicyRun({
      recordType: OnCallPageRecordType.Incident,
      recordId: RECORD_ID,
      policyId: PAYMENTS.id,
      isObserverPage: false,
    });

    expect(run.isObserverPage).toBe(false);
    expect(run.onCallDutyPolicyId?.toString()).toBe(PAYMENTS.id);
    expect(run.triggeredByIncidentId?.toString()).toBe(RECORD_ID.toString());
    // Only the id is sent: the server reads the policy from it.
    expect(run.onCallDutyPolicy).toBeUndefined();
  });
});
