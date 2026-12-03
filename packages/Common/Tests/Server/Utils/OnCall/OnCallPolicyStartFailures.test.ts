import logger from "../../../../Server/Utils/Logger";
import OnCallPolicyStartFailures, {
  ON_CALL_PAGE_ROLE_ATTRIBUTE,
  OnCallPolicyPageRole,
  OnCallPolicyStartRecord,
} from "../../../../Server/Utils/OnCall/OnCallPolicyStartFailures";
import AppMetrics from "../../../../Server/Utils/Telemetry/AppMetrics";
import {
  NotificationMetricAttribute,
  NotificationTriggerType,
} from "../../../../Server/Utils/Telemetry/NotificationDeliveryMetrics";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger");

/*
 * AN ON-CALL POLICY A NEW RECORD WAS TO PAGE, WHOSE RUN NEVER STARTED
 * (OnCallPolicyStartFailures).
 *
 * The record's on-call fan-out starts every policy side by side and waits
 * for them with Promise.allSettled. A start that is rejected wrote no
 * execution log - the one lasting record of a page - so it is logged here
 * with the record's and the policy's ids, and counted with bounded
 * attributes only: the kind of record and whether the policy paged as
 * responders or observers.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "7e000000-0000-4000-8000-000000000001",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "7e000000-0000-4000-8000-000000000002",
);
const ALERT_ID: ObjectID = new ObjectID("7e000000-0000-4000-8000-000000000003");
const INCIDENT_EPISODE_ID: ObjectID = new ObjectID(
  "7e000000-0000-4000-8000-000000000004",
);
const ALERT_EPISODE_ID: ObjectID = new ObjectID(
  "7e000000-0000-4000-8000-000000000005",
);
const POLICY_A: ObjectID = new ObjectID("7e000000-0000-4000-8000-00000000000a");
const POLICY_B: ObjectID = new ObjectID("7e000000-0000-4000-8000-00000000000b");
const POLICY_C: ObjectID = new ObjectID("7e000000-0000-4000-8000-00000000000c");

let add: jest.Mock;

const loggedErrors: () => Array<Array<unknown>> = (): Array<Array<unknown>> => {
  return (logger.error as unknown as jest.Mock).mock.calls as Array<
    Array<unknown>
  >;
};

// The line that names the failure: the first argument a string.
const failureLines: () => Array<{
  message: string;
  attributes: Record<string, unknown>;
}> = (): Array<{ message: string; attributes: Record<string, unknown> }> => {
  return loggedErrors()
    .filter((call: Array<unknown>): boolean => {
      return typeof call[0] === "string";
    })
    .map((call: Array<unknown>) => {
      return {
        message: call[0] as string,
        attributes: call[1] as Record<string, unknown>,
      };
    });
};

beforeEach(() => {
  add = jest.fn() as unknown as jest.Mock;
  jest
    .spyOn(AppMetrics, "getOnCallPolicyStartFailureCounter")
    .mockReturnValue({ add: add } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  (logger.error as unknown as jest.Mock).mockReset();
});

describe("reading what Promise.allSettled handed back", () => {
  test("each rejected start is reported for its own policy, in the order they were started; the fulfilled are not", () => {
    const failed: Array<string> = OnCallPolicyStartFailures.reportSettled({
      projectId: PROJECT_ID,
      record: { triggeredByIncidentId: INCIDENT_ID },
      policyIds: [POLICY_A, POLICY_B, POLICY_C],
      results: [
        { status: "rejected", reason: new Error("database timed out") },
        { status: "fulfilled", value: undefined },
        { status: "rejected", reason: new Error("policy deleted") },
      ],
    });

    expect(failed).toEqual([POLICY_A.toString(), POLICY_C.toString()]);

    expect(
      failureLines().map((line: { message: string }): string => {
        return line.message;
      }),
    ).toEqual([
      expect.stringContaining(POLICY_A.toString()),
      expect.stringContaining(POLICY_C.toString()),
    ]);
    expect(failureLines()[0]!.message).toContain("database timed out");
    expect(failureLines()[1]!.message).toContain("policy deleted");

    expect(add).toHaveBeenCalledTimes(2);
  });

  test("starts that all went through report nothing", () => {
    const failed: Array<string> = OnCallPolicyStartFailures.reportSettled({
      projectId: PROJECT_ID,
      record: { triggeredByAlertId: ALERT_ID },
      policyIds: [POLICY_A, POLICY_B],
      results: [
        { status: "fulfilled", value: undefined },
        { status: "fulfilled", value: undefined },
      ],
    });

    expect(failed).toEqual([]);
    expect(logger.error).not.toHaveBeenCalled();
    expect(add).not.toHaveBeenCalled();
  });
});

describe("one start that failed", () => {
  test.each([
    {
      name: "incident",
      record: { triggeredByIncidentId: INCIDENT_ID },
      recordId: INCIDENT_ID,
      logAttribute: "incidentId",
      triggerType: NotificationTriggerType.Incident,
    },
    {
      name: "alert",
      record: { triggeredByAlertId: ALERT_ID },
      recordId: ALERT_ID,
      logAttribute: "alertId",
      triggerType: NotificationTriggerType.Alert,
    },
    {
      name: "incident episode",
      record: { triggeredByIncidentEpisodeId: INCIDENT_EPISODE_ID },
      recordId: INCIDENT_EPISODE_ID,
      logAttribute: "incidentEpisodeId",
      triggerType: NotificationTriggerType.IncidentEpisode,
    },
    {
      name: "alert episode",
      record: { triggeredByAlertEpisodeId: ALERT_EPISODE_ID },
      recordId: ALERT_EPISODE_ID,
      logAttribute: "alertEpisodeId",
      triggerType: NotificationTriggerType.AlertEpisode,
    },
  ])(
    "of a new $name is logged with the record's and the policy's ids, and counted by the record's kind alone",
    (kind: {
      name: string;
      record: OnCallPolicyStartRecord;
      recordId: ObjectID;
      logAttribute: string;
      triggerType: NotificationTriggerType;
    }) => {
      OnCallPolicyStartFailures.report({
        projectId: PROJECT_ID,
        record: kind.record,
        policyId: POLICY_A,
        error: new Error("connection terminated"),
      });

      const line: { message: string; attributes: Record<string, unknown> } =
        failureLines()[0]!;

      expect(line.message).toContain(`On-call policy ${POLICY_A.toString()}`);
      expect(line.message).toContain(
        `${kind.name} ${kind.recordId.toString()}`,
      );
      expect(line.message).toContain("paged nobody");
      expect(line.message).toContain("connection terminated");
      expect(line.attributes).toEqual({
        projectId: PROJECT_ID.toString(),
        onCallDutyPolicyId: POLICY_A.toString(),
        [kind.logAttribute]: kind.recordId.toString(),
      });

      // Bounded attributes only: never a project, a record or a policy.
      expect(add).toHaveBeenCalledTimes(1);
      expect(add).toHaveBeenCalledWith(1, {
        [NotificationMetricAttribute.TriggerType]: kind.triggerType,
        [ON_CALL_PAGE_ROLE_ATTRIBUTE]: OnCallPolicyPageRole.Responder,
      });
    },
  );

  test("a policy paged as observers says so, and is counted as an observer's", () => {
    OnCallPolicyStartFailures.report({
      projectId: PROJECT_ID,
      record: { triggeredByIncidentId: INCIDENT_ID },
      policyId: POLICY_B,
      error: new Error("archived"),
      role: OnCallPolicyPageRole.Observer,
    });

    expect(failureLines()[0]!.message).toContain("as observers");
    expect(add).toHaveBeenCalledWith(1, {
      [NotificationMetricAttribute.TriggerType]:
        NotificationTriggerType.Incident,
      [ON_CALL_PAGE_ROLE_ATTRIBUTE]: OnCallPolicyPageRole.Observer,
    });
  });

  test("a reason that is not an Error is still named", () => {
    OnCallPolicyStartFailures.report({
      projectId: PROJECT_ID,
      record: { triggeredByAlertId: ALERT_ID },
      policyId: POLICY_C,
      error: "socket hang up",
    });

    expect(failureLines()[0]!.message).toContain("socket hang up");
    expect(add).toHaveBeenCalledTimes(1);
  });

  test("never throws: a metric that cannot be recorded, or a log that cannot be written, costs nothing", () => {
    jest
      .spyOn(AppMetrics, "getOnCallPolicyStartFailureCounter")
      .mockImplementation(() => {
        throw new Error("no meter");
      });
    (logger.error as unknown as jest.Mock).mockImplementation(() => {
      throw new Error("no logger");
    });

    expect(() => {
      OnCallPolicyStartFailures.reportSettled({
        projectId: PROJECT_ID,
        record: { triggeredByIncidentId: INCIDENT_ID },
        policyIds: [POLICY_A],
        results: [{ status: "rejected", reason: new Error("down") }],
      });
    }).not.toThrow();
  });
});
