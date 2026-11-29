import { describe, expect, test } from "@jest/globals";
import { SecurityBlockIndicatorType } from "../../../Types/SecurityBlocklist/SecurityBlock";
import { SecurityBlockDestinationProvider } from "../../../Types/SecurityBlocklist/SecurityBlockEnforcement";
import { SecurityBlockHolder } from "../../../Types/SecurityBlocklist/SecurityBlockHolders";
import {
  SecurityCaseMatchBasis,
  SecurityCaseMatchedDetectionJson,
  SecurityCaseMatchesJson,
} from "../../../Types/SecurityCase/SecurityCaseMatches";
import SecurityCaseStage from "../../../Types/SecurityCase/SecurityCaseStage";
import { SecurityEntityType } from "../../../Types/SecurityCase/SecurityEntity";
import {
  CROWDSEC_OWN_ADDRESS_RULE_NAME,
  getCrowdSecAllowlistAddCommand,
  getCrowdSecAllowlistCreateCommand,
  getCrowdSecLiftCommand,
} from "../../../Types/SecurityEvent/CrowdSec/CrowdSecOwnAddress";
import {
  ResponsePlanInput,
  buildResponsePlan,
  getCrowdSecOwnAddressBans,
} from "../../../Utils/SecurityCase/ResponsePlan/ResponsePlanBuilder";
import {
  ResponseActionKind,
  ResponsePhase,
  ResponsePlan,
  ResponseStep,
  ResponseStepCompletion,
} from "../../../Utils/SecurityCase/ResponsePlan/ResponsePlanTypes";
import {
  ACTION_LIFT_CROWDSEC_BAN,
  STEP_ALLOWLIST_IN_CROWDSEC,
  STEP_ALLOWLIST_IN_CROWDSEC_DETAIL,
  STEP_LIFT_CROWDSEC_BAN,
  STEP_LIFT_CROWDSEC_BAN_BY_HAND,
} from "../../../Utils/SecurityCase/ResponsePlan/ResponsePlanWords";

/*
 * THE RESPONSE PLAN OF A CASE ABOUT CROWDSEC BANNING THE PROJECT'S OWN
 * ADDRESS (#11519): lift the ban first - one click through the CrowdSec
 * connection that sent the alert, where that connection may change CrowdSec,
 * by hand on the CrowdSec host otherwise - then allowlist the address there.
 * Never a step to block it: it is the project's own.
 */

const PROXY: string = "203.0.113.10";
const CONNECTION_ID: string = "cccccccc-cccc-4ccc-8ccc-000000000001";
const LIFT_KEY: string = `contain:lift-crowdsec-ban:${PROXY}`;
const ALLOWLIST_KEY: string = `fix:crowdsec-allowlist:${PROXY}`;

function ownAddressDetection(
  value: string,
  overrides: Partial<SecurityCaseMatchedDetectionJson> = {},
): SecurityCaseMatchedDetectionJson {
  return {
    id: "66666666-6666-4666-8666-666666666666",
    source: "Connected Product",
    title: `CrowdSec banned your own address ${value}`,
    severity: "High",
    groupValue: value,
    ruleName: CROWDSEC_OWN_ADDRESS_RULE_NAME,
    eventCount: 1,
    fireCount: 1,
    firstSeenAt: "2026-11-28T10:00:00.000Z",
    lastSeenAt: "2026-11-28T10:00:00.000Z",
    sampleMessage: "",
    isOpening: true,
    rule: null,
    threatIntelFeedId: "",
    securityEventConnectionId: CONNECTION_ID,
    basis: SecurityCaseMatchBasis.RecordedEvent,
    windowStart: null,
    windowEnd: null,
    events: [],
    isKept: true,
    keptPastRetentionCount: 0,
    hiddenEventCount: 0,
    matchedEventCount: 1,
    outcomes: {},
    ...overrides,
  };
}

function matchesOf(
  ...detections: Array<SecurityCaseMatchedDetectionJson>
): SecurityCaseMatchesJson {
  return {
    detections,
    detectionCount: detections.length,
    unreadableSources: [],
    failedSources: [],
  };
}

function crowdSecHolder(connectionId: string): SecurityBlockHolder {
  return {
    name: "CrowdSec",
    provider: SecurityBlockDestinationProvider.CrowdSec,
    enforcesOnEveryMachine: false,
    blocks: [
      SecurityBlockIndicatorType.IpAddress,
      SecurityBlockIndicatorType.IpRange,
      SecurityBlockIndicatorType.Asn,
    ],
    quarantinesFiles: false,
    connectionId,
  };
}

function planFor(overrides: Partial<ResponsePlanInput> = {}): ResponsePlan {
  return buildResponsePlan({
    entities: [{ type: SecurityEntityType.IpAddress, value: PROXY }],
    mitreTactics: [],
    mitreTechniques: [],
    isAssigned: true,
    hasIncident: false,
    stage: SecurityCaseStage.Acknowledged,
    hasContainedStatus: true,
    matches: matchesOf(ownAddressDetection(PROXY)),
    playbooks: [],
    ranPlaybookIds: [],
    tasks: [],
    ai: null,
    ...overrides,
  });
}

function stepOf(plan: ResponsePlan, key: string): ResponseStep | undefined {
  return plan.steps.find((step: ResponseStep): boolean => {
    return step.key === key;
  });
}

describe("lifting CrowdSec's ban", () => {
  test("is one click through the connection that sent the alert, where that connection may change CrowdSec", () => {
    const plan: ResponsePlan = planFor({
      blocklist: { holders: [crowdSecHolder(CONNECTION_ID)], blocks: [] },
    });
    const step: ResponseStep | undefined = stepOf(plan, LIFT_KEY);

    expect(step).toEqual(
      expect.objectContaining({
        phase: ResponsePhase.Contain,
        text: { template: STEP_LIFT_CROWDSEC_BAN, values: { value: PROXY } },
        isOutsideOneUptime: false,
        copyValue: getCrowdSecLiftCommand(PROXY),
        completion: ResponseStepCompletion.ByTask,
        isDone: false,
      }),
    );
    expect(step?.action).toEqual({
      kind: ResponseActionKind.LiftCrowdSecBan,
      title: ACTION_LIFT_CROWDSEC_BAN,
      crowdSecBan: { connectionId: CONNECTION_ID, value: PROXY },
    });
  });

  test("is by hand on the CrowdSec host where no connection may: another connection's, or none", () => {
    for (const holders of [
      [],
      [crowdSecHolder("cccccccc-cccc-4ccc-8ccc-000000000002")],
    ]) {
      const step: ResponseStep | undefined = stepOf(
        planFor({ blocklist: { holders, blocks: [] } }),
        LIFT_KEY,
      );

      expect(step?.text).toEqual({
        template: STEP_LIFT_CROWDSEC_BAN_BY_HAND,
        values: { value: PROXY },
      });
      expect(step?.action).toBeUndefined();
      expect(step?.isOutsideOneUptime).toBe(true);
      expect(step?.copyValue).toBe(`sudo cscli decisions delete --ip ${PROXY}`);
    }
  });

  test("is done once ticked off, as the card ticks it after the lift", () => {
    const step: ResponseStep | undefined = stepOf(
      planFor({
        blocklist: { holders: [crowdSecHolder(CONNECTION_ID)], blocks: [] },
        tasks: [
          {
            id: "77777777-7777-4777-8777-777777777777",
            isDone: true,
            responseStepKey: LIFT_KEY,
          },
        ],
      }),
      LIFT_KEY,
    );

    expect(step?.isDone).toBe(true);
  });

  test("of a range is by its range", () => {
    const step: ResponseStep | undefined = stepOf(
      planFor({
        entities: [],
        matches: matchesOf(ownAddressDetection("203.0.113.0/24")),
      }),
      "contain:lift-crowdsec-ban:203.0.113.0/24",
    );

    expect(step?.copyValue).toBe(
      "sudo cscli decisions delete --range 203.0.113.0/24",
    );
  });
});

describe("allowlisting the address in CrowdSec", () => {
  test("is the fix, outside OneUptime, the command to copy and the allowlist to make once", () => {
    const step: ResponseStep | undefined = stepOf(planFor(), ALLOWLIST_KEY);

    expect(step).toEqual(
      expect.objectContaining({
        phase: ResponsePhase.Fix,
        text: {
          template: STEP_ALLOWLIST_IN_CROWDSEC,
          values: { value: PROXY },
        },
        detail: {
          template: STEP_ALLOWLIST_IN_CROWDSEC_DETAIL,
          values: { command: getCrowdSecAllowlistCreateCommand() },
        },
        isOutsideOneUptime: true,
        copyValue: getCrowdSecAllowlistAddCommand(PROXY),
      }),
    );
    // It is the case's fix: no general one beside it.
    expect(stepOf(planFor(), "fix:general")).toBeUndefined();
  });
});

describe("the project's own address", () => {
  test("is never a step to block, though it is the case's address", () => {
    const plan: ResponsePlan = planFor({
      blocklist: { holders: [crowdSecHolder(CONNECTION_ID)], blocks: [] },
    });

    expect(stepOf(plan, `contain:block-ip:${PROXY}`)).toBeUndefined();
    expect(
      plan.steps.some((step: ResponseStep): boolean => {
        return step.action?.kind === ResponseActionKind.BlockAddress;
      }),
    ).toBe(false);
  });

  test("leaves another address of the same case blockable", () => {
    const plan: ResponsePlan = planFor({
      entities: [
        { type: SecurityEntityType.IpAddress, value: PROXY },
        { type: SecurityEntityType.IpAddress, value: "35.196.249.14" },
      ],
    });

    expect(stepOf(plan, "contain:block-ip:35.196.249.14")).toBeDefined();
    expect(stepOf(plan, `contain:block-ip:${PROXY}`)).toBeUndefined();
  });

  test("an ordinary case of the same address still offers its block", () => {
    const plan: ResponsePlan = planFor({
      matches: matchesOf(
        ownAddressDetection(PROXY, {
          source: "Detection Rule",
          ruleName: "Path traversal attempts",
        }),
      ),
    });

    expect(stepOf(plan, `contain:block-ip:${PROXY}`)).toBeDefined();
    expect(stepOf(plan, LIFT_KEY)).toBeUndefined();
  });
});

describe("which of a case's detections are CrowdSec's bans of its own addresses", () => {
  test("each address once, the opening detection's first, with the connection it came through", () => {
    expect(
      getCrowdSecOwnAddressBans(
        matchesOf(
          ownAddressDetection("198.51.100.20", { isOpening: false }),
          ownAddressDetection(PROXY, { isOpening: true }),
          ownAddressDetection(PROXY, { isOpening: false }),
          ownAddressDetection("192.0.2.1", {
            source: "Detection Rule",
            ruleName: "Path traversal attempts",
            isOpening: false,
          }),
        ),
      ),
    ).toEqual([
      { value: PROXY, connectionId: CONNECTION_ID },
      { value: "198.51.100.20", connectionId: CONNECTION_ID },
    ]);
    expect(getCrowdSecOwnAddressBans(null)).toEqual([]);
  });
});
