import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertService from "../../../Server/Services/AlertService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentService from "../../../Server/Services/IncidentService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import logger from "../../../Server/Utils/Logger";
import OnCallObserverPaging from "../../../Server/Utils/OnCall/OnCallObserverPaging";
import { ON_CALL_PAGE_ROLE_ATTRIBUTE } from "../../../Server/Utils/OnCall/OnCallPolicyStartFailures";
import { OnCallRulesPaging } from "../../../Server/Utils/OnCall/OnCallRulePageAs";
import { OnCallRulePagingHold } from "../../../Server/Utils/OnCall/OnCallRulePagingHold";
import AppMetrics from "../../../Server/Utils/Telemetry/AppMetrics";
import {
  NotificationMetricAttribute,
  NotificationTriggerType,
} from "../../../Server/Utils/Telemetry/NotificationDeliveryMetrics";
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
 * A NEW RECORD'S ON-CALL POLICY THAT COULD NOT BE STARTED IS LOGGED AND
 * COUNTED, NOT LOST WITHOUT A TRACE.
 *
 * Each of the four records' on-call fan-out starts its policies side by
 * side (OnCallDutyPolicyService.executePolicy) and waits for them with
 * Promise.allSettled. It read none of the results: a start that failed - the
 * database timing out before the run's execution log was written - left no
 * log line and no run, so nothing showed that the policy paged nobody.
 *
 * Now every rejected start is logged with the record's id and the policy's,
 * and counted (oneuptime.on_call.policy_start.failure.count) by the kind of
 * record. The other policies still start, the observers still page after
 * them, and the fan-out still never throws for one policy.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0ac00000-0000-4000-8000-000000000001",
);
const RECORD_ID: ObjectID = new ObjectID(
  "0ac00000-0000-4000-8000-000000000002",
);
const FAILING: string = "0ac00000-0000-4000-8000-00000000000a";
const STARTING: string = "0ac00000-0000-4000-8000-00000000000b";
const OBSERVERS: string = "0ac00000-0000-4000-8000-00000000000c";

type FanOut = (
  record: unknown,
  stage: StartingStage,
  paging: OnCallRulesPaging,
) => Promise<void>;

interface RecordKind {
  name: string;
  record: (policyIds: Array<string>) => unknown;
  fanOut: () => FanOut;
  // An episode's fan-out reads its policies again: they may not be loaded.
  readsItsPolicies?: (policyIds: Array<string>) => void;
  // The log attribute that carries the record's id.
  logAttribute: string;
  triggerType: NotificationTriggerType;
}

function policies(policyIds: Array<string>): Array<OnCallDutyPolicy> {
  return policyIds.map((policyId: string): OnCallDutyPolicy => {
    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    policy._id = policyId;
    policy.name = `Policy ${policyId.slice(-1)}`;
    return policy;
  });
}

function withIds<T extends Incident | Alert | AlertEpisode | IncidentEpisode>(
  item: T,
): T {
  item.id = RECORD_ID;
  item.projectId = PROJECT_ID;
  return item;
}

function fanOutOf(service: unknown, method: string): FanOut {
  const target: Record<string, FanOut> = service as unknown as Record<
    string,
    FanOut
  >;
  return target[method]!.bind(service);
}

const KINDS: Array<RecordKind> = [
  {
    name: "incident",
    record: (policyIds: Array<string>): unknown => {
      const incident: Incident = withIds(new Incident());
      incident.onCallDutyPolicies = policies(policyIds);
      return incident;
    },
    fanOut: (): FanOut => {
      return fanOutOf(IncidentService, "executeOnCallDutyPoliciesAsync");
    },
    logAttribute: "incidentId",
    triggerType: NotificationTriggerType.Incident,
  },
  {
    name: "alert",
    record: (policyIds: Array<string>): unknown => {
      const alert: Alert = withIds(new Alert());
      alert.onCallDutyPolicies = policies(policyIds);
      return alert;
    },
    fanOut: (): FanOut => {
      return fanOutOf(AlertService, "executeAlertOnCallDutyPoliciesAsync");
    },
    logAttribute: "alertId",
    triggerType: NotificationTriggerType.Alert,
  },
  {
    name: "alert episode",
    record: (): unknown => {
      return withIds(new AlertEpisode());
    },
    fanOut: (): FanOut => {
      return fanOutOf(
        AlertEpisodeService,
        "executeEpisodeOnCallDutyPoliciesAsync",
      );
    },
    readsItsPolicies: (policyIds: Array<string>): void => {
      const episode: AlertEpisode = withIds(new AlertEpisode());
      episode.onCallDutyPolicies = policies(policyIds);
      jest.spyOn(AlertEpisodeService, "findOneById").mockResolvedValue(episode);
      jest
        .spyOn(AlertEpisodeService, "updateOneById")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(AlertEpisodeFeedService, "createAlertEpisodeFeedItem")
        .mockResolvedValue(undefined as never);
    },
    logAttribute: "alertEpisodeId",
    triggerType: NotificationTriggerType.AlertEpisode,
  },
  {
    name: "incident episode",
    record: (): unknown => {
      return withIds(new IncidentEpisode());
    },
    fanOut: (): FanOut => {
      return fanOutOf(
        IncidentEpisodeService,
        "executeEpisodeOnCallDutyPoliciesAsync",
      );
    },
    readsItsPolicies: (policyIds: Array<string>): void => {
      const episode: IncidentEpisode = withIds(new IncidentEpisode());
      episode.onCallDutyPolicies = policies(policyIds);
      jest
        .spyOn(IncidentEpisodeService, "findOneById")
        .mockResolvedValue(episode);
      jest
        .spyOn(IncidentEpisodeService, "updateOneById")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(IncidentEpisodeFeedService, "createIncidentEpisodeFeedItem")
        .mockResolvedValue(undefined as never);
    },
    logAttribute: "incidentEpisodeId",
    triggerType: NotificationTriggerType.IncidentEpisode,
  },
];

let executePolicy: SpyInstance<typeof OnCallDutyPolicyService.executePolicy>;
let pageObservers: SpyInstance<typeof OnCallObserverPaging.pagePolicies>;
let countFailure: jest.Mock;

beforeEach(() => {
  executePolicy = jest
    .spyOn(OnCallDutyPolicyService, "executePolicy")
    .mockImplementation(async (policyId: ObjectID): Promise<void> => {
      if (policyId.toString() === FAILING) {
        throw new Error("Query read timeout");
      }
    }) as unknown as typeof executePolicy;
  pageObservers = jest
    .spyOn(OnCallObserverPaging, "pagePolicies")
    .mockResolvedValue([]) as unknown as typeof pageObservers;

  countFailure = jest.fn() as unknown as jest.Mock;
  jest
    .spyOn(AppMetrics, "getOnCallPolicyStartFailureCounter")
    .mockReturnValue({ add: countFailure } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  (logger.error as unknown as jest.Mock).mockReset();
});

function paging(observerPolicyIds: Array<string>): OnCallRulesPaging {
  return {
    addedPolicyIds: [],
    observerPolicyIds: observerPolicyIds,
    holds: new Map<string, OnCallRulePagingHold>(),
  };
}

async function create(
  kind: RecordKind,
  responders: Array<string>,
): Promise<void> {
  kind.readsItsPolicies?.(responders);
  await kind.fanOut()(
    kind.record(responders),
    StartingStage.Open,
    paging([OBSERVERS]),
  );
}

// The lines logged about a policy that could not be started.
function failureLines(): Array<{
  message: string;
  attributes: Record<string, unknown>;
}> {
  return (
    (logger.error as unknown as jest.Mock).mock.calls as Array<Array<unknown>>
  )
    .filter((call: Array<unknown>): boolean => {
      return (
        typeof call[0] === "string" &&
        (call[0] as string).includes("could not be started")
      );
    })
    .map((call: Array<unknown>) => {
      return {
        message: call[0] as string,
        attributes: (call[1] || {}) as Record<string, unknown>,
      };
    });
}

describe.each(KINDS)("a new $name", (kind: RecordKind) => {
  test("a policy whose start was rejected is logged with the record and the policy, and counted", async () => {
    await expect(create(kind, [FAILING, STARTING])).resolves.toBeUndefined();

    // Both were started, side by side.
    expect(
      executePolicy.mock.calls
        .map((call: Array<unknown>): string => {
          return String(call[0]);
        })
        .sort(),
    ).toEqual([FAILING, STARTING].sort());

    const lines: Array<{
      message: string;
      attributes: Record<string, unknown>;
    }> = failureLines();

    expect(lines).toHaveLength(1);
    expect(lines[0]!.message).toContain(FAILING);
    expect(lines[0]!.message).toContain(RECORD_ID.toString());
    expect(lines[0]!.message).toContain("Query read timeout");
    expect(lines[0]!.attributes).toEqual({
      projectId: PROJECT_ID.toString(),
      onCallDutyPolicyId: FAILING,
      [kind.logAttribute]: RECORD_ID.toString(),
    });

    // Counted once, by the kind of record - never by an id.
    expect(countFailure).toHaveBeenCalledTimes(1);
    expect(countFailure).toHaveBeenCalledWith(1, {
      [NotificationMetricAttribute.TriggerType]: kind.triggerType,
      [ON_CALL_PAGE_ROLE_ATTRIBUTE]: "responder",
    });

    // The observers still page, after the responders.
    expect(pageObservers).toHaveBeenCalledTimes(1);
    expect(pageObservers.mock.calls[0]![0].policyIds).toEqual([OBSERVERS]);
  });

  test("every start rejected: each policy is reported on its own", async () => {
    executePolicy.mockRejectedValue(new Error("connection terminated"));

    await create(kind, [FAILING, STARTING]);

    expect(
      failureLines()
        .map((line: { attributes: Record<string, unknown> }): string => {
          return String(line.attributes["onCallDutyPolicyId"]);
        })
        .sort(),
    ).toEqual([FAILING, STARTING].sort());
    expect(countFailure).toHaveBeenCalledTimes(2);
  });

  test("starts that all went through log and count nothing", async () => {
    await create(kind, [STARTING]);

    expect(executePolicy).toHaveBeenCalledTimes(1);
    expect(failureLines()).toEqual([]);
    expect(countFailure).not.toHaveBeenCalled();
  });
});
