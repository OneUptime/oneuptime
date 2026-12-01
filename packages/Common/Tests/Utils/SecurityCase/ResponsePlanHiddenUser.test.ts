import {
  ResponderIntent,
  ResponderPlan,
  planSecurityCaseResponse,
} from "../../../Server/Utils/AI/Security/Response/SecurityCaseResponsePlanner";
import { JSONObject } from "../../../Types/JSON";
import {
  SECURITY_CASE_AI_DEFAULT_MODES,
  SecurityCaseAiActionKind,
  SecurityCaseAiActionReason,
  SecurityCaseAiArea,
  SecurityCaseAiDecisionKind,
} from "../../../Types/SecurityCase/SecurityCaseAi";
import SecurityCaseAiVerdict from "../../../Types/SecurityCase/SecurityCaseAiVerdict";
import {
  SecurityCaseMatchBasis,
  SecurityCaseMatchedDetectionJson,
  SecurityCaseMatchedEventJson,
  SecurityCaseMatchesJson,
} from "../../../Types/SecurityCase/SecurityCaseMatches";
import { ResponseLinkKind } from "../../../Types/SecurityCase/SecurityCaseResponseLink";
import SecurityCaseStage from "../../../Types/SecurityCase/SecurityCaseStage";
import {
  SecurityEntity,
  SecurityEntityType,
  mergeSecurityEntities,
} from "../../../Types/SecurityCase/SecurityEntity";
import { ScrubPlaceholderKind } from "../../../Types/Telemetry/ScrubRule";
import {
  ResponsePlanInput,
  buildResponsePlan,
} from "../../../Utils/SecurityCase/ResponsePlan/ResponsePlanBuilder";
import { RESPONSE_STEP_KINDS } from "../../../Utils/SecurityCase/ResponsePlan/ResponsePlanKeys";
import {
  ResponseActionKind,
  ResponsePhase,
  ResponsePlan,
  ResponseStep,
  ResponseStepCompletion,
  ResponseText,
} from "../../../Utils/SecurityCase/ResponsePlan/ResponsePlanTypes";
import {
  ACTION_OPEN_SCRUB_RULES,
  STEP_CONTAIN_USER,
  STEP_FIND_HIDDEN_USER,
  USER_HIDDEN_FROM_CASE,
} from "../../../Utils/SecurityCase/ResponsePlan/ResponsePlanWords";
import {
  ScrubbedUserRole,
  ScrubbedUserSignal,
  getCaseHiddenUser,
  markEventUserScrubbed,
  nameHashedEventUser,
} from "../../../Utils/SecurityEvent/ScrubbedUser";
import { describe, expect, test } from "@jest/globals";

/*
 * A CASE WHOSE EVERY EVENT HAD ITS USER HIDDEN BY A SCRUB RULE SAYS SO ON
 * ITS RESPONSE PLAN.
 *
 * Since #10435 a user a scrub rule hid is never a case's account to act
 * on: Redact and Mask leave no user, and a Hash rule's token the user vault
 * could not name is held as Other, which no response acts on. So the plan
 * has no step to suspend the account - and, until now, nothing said why. A
 * case whose every event lost its address has said so since #10397; one
 * whose every event lost its user says so the same way now: a step to find
 * the account where its sign-ins are still written, a line saying a scrub
 * rule hid it, and Open Scrub Rules on the logs' or the traces' rules.
 *
 * Held here: when a case's user is one a rule hid (getCaseHiddenUser), the
 * step that says so (buildResponsePlan), and what OneUptime AI makes of it
 * (planSecurityCaseResponse): a step for people, as the address's is.
 */

const TOKEN: string = "[HASHED:3f9a0c1d2e4b5a69]";
const MASK: string = "j***@***.com";
const ACCOUNT: string = "jane@example.com";
const STEP_KEY: string = RESPONSE_STEP_KINDS.hiddenUser;

// An event of the case: a failed sign-in, its user as the scan read it.
function event(
  data: {
    principalUser?: string;
    attributes?: { [key: string]: string };
    eventUid?: string;
  } = {},
): SecurityCaseMatchedEventJson {
  return {
    time: "2026-11-30T10:00:05.000Z",
    eventUid: data.eventUid || "log:abc:0",
    sourceId: "",
    severityName: "Medium",
    className: "Authentication",
    categoryName: "Identity & Access Management",
    activityName: "Logon",
    statusName: "Failure",
    message: "Sign-in failed",
    vendorName: "",
    productName: "",
    ruleName: "",
    principalUser: data.principalUser ?? "",
    principalHost: "",
    principalIp: "",
    targetUser: "",
    targetHost: "",
    targetIp: "",
    targetPort: null,
    processName: "",
    processCommandLine: "",
    observables: [],
    mitreTactics: [],
    mitreTechniques: [],
    attributes: data.attributes || {},
    traceId: "",
    spanId: "",
    sessionId: "",
    requestOutcome: "",
    hunt: null,
  };
}

// What a scan leaves on an event whose user a rule hid, of a role.
function hiddenUserMarker(data: {
  kind: ScrubPlaceholderKind;
  value: string;
  signal?: ScrubbedUserSignal | undefined;
  role?: ScrubbedUserRole | undefined;
}): { [key: string]: string } {
  const attributes: JSONObject = {};

  markEventUserScrubbed(attributes, {
    role: data.role || ScrubbedUserRole.Principal,
    scrubbed: { kind: data.kind, value: data.value },
    signal: data.signal,
  });

  return attributes as { [key: string]: string };
}

// A user Redact hid: the event names nobody.
function redacted(signal?: ScrubbedUserSignal): SecurityCaseMatchedEventJson {
  return event({
    attributes: hiddenUserMarker({
      kind: ScrubPlaceholderKind.Redacted,
      value: "[REDACTED]",
      signal,
    }),
  });
}

// A user a Hash rule hid, whose token the user vault could not name.
function unnamedToken(
  signal?: ScrubbedUserSignal,
): SecurityCaseMatchedEventJson {
  return event({
    principalUser: TOKEN,
    attributes: hiddenUserMarker({
      kind: ScrubPlaceholderKind.Hashed,
      value: TOKEN,
      signal,
    }),
  });
}

// The same token, once the vault named the user behind it (#10632).
function vaultNamed(): SecurityCaseMatchedEventJson {
  const named: SecurityCaseMatchedEventJson = unnamedToken("trace");
  const attributes: JSONObject = { ...named.attributes };
  const user: {
    principalUser: string;
    targetUser: string;
    observables: Array<string>;
    attributes: JSONObject;
  } = {
    principalUser: named.principalUser,
    targetUser: named.targetUser,
    observables: [TOKEN],
    attributes,
  };

  nameHashedEventUser(user, {
    role: ScrubbedUserRole.Principal,
    hashed: TOKEN,
    named: ACCOUNT,
  });

  return {
    ...named,
    principalUser: user.principalUser,
    observables: user.observables,
    attributes: user.attributes as { [key: string]: string },
  };
}

function detection(
  events: Array<SecurityCaseMatchedEventJson>,
  index: number = 0,
): SecurityCaseMatchedDetectionJson {
  return {
    id: `66666666-6666-4666-8666-${String(index).padStart(12, "0")}`,
    source: "Detection Rule",
    title: "Sign-ins from an unusual country",
    severity: "Medium",
    groupValue: "",
    ruleName: "Sign-ins from an unusual country",
    eventCount: events.length,
    fireCount: 1,
    firstSeenAt: "2026-11-30T10:01:00.000Z",
    lastSeenAt: "2026-11-30T10:01:00.000Z",
    sampleMessage: "",
    isOpening: index === 0,
    rule: null,
    threatIntelFeedId: "",
    securityEventConnectionId: "",
    basis: SecurityCaseMatchBasis.RuleCondition,
    windowStart: "2026-11-30T10:00:00.000Z",
    windowEnd: "2026-11-30T10:02:00.000Z",
    events,
    isKept: true,
    keptPastRetentionCount: 0,
    hiddenEventCount: 0,
    matchedEventCount: events.length,
    outcomes: {},
  };
}

// The case's matches: one detection per list of events, the first opening it.
function matchesOf(
  ...detections: Array<Array<SecurityCaseMatchedEventJson>>
): SecurityCaseMatchesJson {
  return {
    detections: detections.map(
      (
        events: Array<SecurityCaseMatchedEventJson>,
        index: number,
      ): SecurityCaseMatchedDetectionJson => {
        return detection(events, index);
      },
    ),
    detectionCount: detections.length,
    unreadableSources: [],
    failedSources: [],
  };
}

function planInput(
  overrides: Partial<ResponsePlanInput> = {},
): ResponsePlanInput {
  return {
    entities: [],
    mitreTactics: ["TA0006"],
    mitreTechniques: ["T1078"],
    isAssigned: false,
    hasIncident: false,
    stage: SecurityCaseStage.New,
    hasContainedStatus: true,
    matches: matchesOf([
      redacted("log"),
      { ...redacted("log"), eventUid: "log:abc:1" },
    ]),
    playbooks: [],
    ranPlaybookIds: [],
    tasks: [],
    ai: null,
    ...overrides,
  };
}

function hiddenUserStep(plan: ResponsePlan): ResponseStep | undefined {
  return plan.steps.find((step: ResponseStep): boolean => {
    return step.key === STEP_KEY;
  });
}

function suspendSteps(plan: ResponsePlan): Array<ResponseStep> {
  return plan.steps.filter((step: ResponseStep): boolean => {
    return step.key.startsWith(`${RESPONSE_STEP_KINDS.user}:`);
  });
}

describe("the user a scrub rule hid from a case", () => {
  test("is read only when every event a detection matched had it hidden: the first that says where, else the first", () => {
    expect(getCaseHiddenUser(null)).toBeNull();
    expect(getCaseHiddenUser(matchesOf([]))).toBeNull();

    expect(
      getCaseHiddenUser(matchesOf([redacted(), redacted("trace")])),
    ).toEqual({
      kind: ScrubPlaceholderKind.Redacted,
      value: "[REDACTED]",
      signal: "trace",
    });
    expect(getCaseHiddenUser(matchesOf([redacted()]))).toEqual({
      kind: ScrubPlaceholderKind.Redacted,
      value: "[REDACTED]",
      signal: null,
    });

    const masked: SecurityCaseMatchedEventJson = event({
      attributes: hiddenUserMarker({
        kind: ScrubPlaceholderKind.Masked,
        value: MASK,
        signal: "log",
      }),
    });

    expect(getCaseHiddenUser(matchesOf([masked]))?.kind).toBe(
      ScrubPlaceholderKind.Masked,
    );

    // Every detection's events are read, the opening one's first.
    expect(
      getCaseHiddenUser(matchesOf([redacted("log")], [unnamedToken("trace")])),
    ).toEqual({
      kind: ScrubPlaceholderKind.Redacted,
      value: "[REDACTED]",
      signal: "log",
    });
  });

  test("is a token the user vault could not name too, and never one it named", () => {
    expect(getCaseHiddenUser(matchesOf([unnamedToken("trace")]))).toEqual({
      kind: ScrubPlaceholderKind.Hashed,
      value: TOKEN,
      signal: "trace",
    });

    // Named, the event's user is the account, and its marker is gone.
    const named: SecurityCaseMatchedEventJson = vaultNamed();

    expect(named.principalUser).toBe(ACCOUNT);
    expect(getCaseHiddenUser(matchesOf([named]))).toBeNull();
    expect(getCaseHiddenUser(matchesOf([redacted("log"), named]))).toBeNull();
  });

  test("is none when an event names its user, never had one, or only its target's was hidden", () => {
    expect(
      getCaseHiddenUser(
        matchesOf([redacted("log"), event({ principalUser: ACCOUNT })]),
      ),
    ).toBeNull();
    expect(getCaseHiddenUser(matchesOf([redacted("log"), event()]))).toBeNull();

    // A user the event names wins over a marker beside it.
    expect(
      getCaseHiddenUser(
        matchesOf([
          event({
            principalUser: ACCOUNT,
            attributes: redacted("log").attributes,
          }),
        ]),
      ),
    ).toBeNull();

    // The user who acted is the one a step would suspend.
    expect(
      getCaseHiddenUser(
        matchesOf([
          event({
            attributes: hiddenUserMarker({
              kind: ScrubPlaceholderKind.Redacted,
              value: "[REDACTED]",
              signal: "log",
              role: ScrubbedUserRole.Target,
            }),
          }),
        ]),
      ),
    ).toBeNull();
  });
});

describe("a case whose every event had its user hidden, on its Response Plan", () => {
  test("says to find the account where its sign-ins are written, and that a scrub rule hid it, in place of suspending it", () => {
    const plan: ResponsePlan = buildResponsePlan(planInput());
    const step: ResponseStep | undefined = hiddenUserStep(plan);

    expect(step).toBeDefined();
    expect(step!.phase).toBe(ResponsePhase.Contain);
    expect(step!.text).toEqual({ template: STEP_FIND_HIDDEN_USER, values: {} });
    expect(step!.detail).toEqual({
      template: USER_HIDDEN_FROM_CASE,
      values: {},
    });
    expect(step!.isDetailWarning).toBe(true);
    expect(step!.isOutsideOneUptime).toBe(true);
    expect(step!.copyValue).toBeUndefined();
    expect(step!.action).toEqual({
      kind: ResponseActionKind.OpenRoute,
      title: ACTION_OPEN_SCRUB_RULES,
      link: { kind: ResponseLinkKind.OpenScrubRules, signal: "log" },
    });
    expect(step!.completion).toBe(ResponseStepCompletion.ByTask);
    expect(step!.isDone).toBe(false);

    // Where the suspend step would be: the first of the Contain steps, and no suspend step.
    expect(
      plan.steps.find((item: ResponseStep): boolean => {
        return item.phase === ResponsePhase.Contain;
      })?.key,
    ).toBe(STEP_KEY);
    expect(suspendSteps(plan)).toEqual([]);
  });

  test("hidden in a trace, it opens the traces' rules; an event that does not say where opens none, and still says why", () => {
    const traced: ResponseStep | undefined = hiddenUserStep(
      buildResponsePlan(planInput({ matches: matchesOf([redacted("trace")]) })),
    );

    expect(traced!.action?.link).toEqual({
      kind: ResponseLinkKind.OpenScrubRules,
      signal: "trace",
    });

    const unsaid: ResponseStep | undefined = hiddenUserStep(
      buildResponsePlan(planInput({ matches: matchesOf([redacted()]) })),
    );

    expect(unsaid).toBeDefined();
    expect(unsaid!.action).toBeUndefined();
    expect(unsaid!.detail).toEqual({
      template: USER_HIDDEN_FROM_CASE,
      values: {},
    });
  });

  test("a token the vault could not name is no account either: the case holds it as Other, and the plan says a rule hid it", () => {
    const entities: Array<SecurityEntity> = mergeSecurityEntities([
      { type: SecurityEntityType.User, value: TOKEN },
    ]);

    expect(entities).toEqual([
      { type: SecurityEntityType.Other, value: TOKEN },
    ]);

    const plan: ResponsePlan = buildResponsePlan(
      planInput({
        entities,
        matches: matchesOf([unnamedToken("trace")]),
      }),
    );

    expect(hiddenUserStep(plan)?.action?.link).toEqual({
      kind: ResponseLinkKind.OpenScrubRules,
      signal: "trace",
    });
    expect(suspendSteps(plan)).toEqual([]);
  });

  test("a case stored with [REDACTED] as its user still never offers to suspend it, and says why", () => {
    const plan: ResponsePlan = buildResponsePlan(
      planInput({
        entities: [{ type: SecurityEntityType.User, value: "[REDACTED]" }],
      }),
    );

    expect(suspendSteps(plan)).toEqual([]);
    expect(hiddenUserStep(plan)).toBeDefined();
  });

  test("a case that names a user to suspend says to suspend them, not this", () => {
    const named: ResponsePlan = buildResponsePlan(
      planInput({
        entities: [{ type: SecurityEntityType.User, value: ACCOUNT }],
        matches: matchesOf([event({ principalUser: ACCOUNT })]),
      }),
    );

    expect(hiddenUserStep(named)).toBeUndefined();
    expect(
      suspendSteps(named).map((step: ResponseStep): ResponseText => {
        return step.text;
      }),
    ).toEqual([{ template: STEP_CONTAIN_USER, values: { value: ACCOUNT } }]);

    // Once the vault names the user behind a token, the plan suspends the account.
    const vault: ResponsePlan = buildResponsePlan(
      planInput({
        entities: [{ type: SecurityEntityType.User, value: ACCOUNT }],
        matches: matchesOf([vaultNamed()]),
      }),
    );

    expect(hiddenUserStep(vault)).toBeUndefined();
    expect(suspendSteps(vault)).toHaveLength(1);

    // A user to suspend from elsewhere in the case: that step, not this one.
    expect(
      hiddenUserStep(
        buildResponsePlan(
          planInput({
            entities: [{ type: SecurityEntityType.User, value: ACCOUNT }],
          }),
        ),
      ),
    ).toBeUndefined();
  });

  test("a case about events that never had a user, or with nothing matched to read, says nothing of one", () => {
    expect(
      hiddenUserStep(
        buildResponsePlan(planInput({ matches: matchesOf([event()]) })),
      ),
    ).toBeUndefined();
    expect(
      hiddenUserStep(buildResponsePlan(planInput({ matches: null }))),
    ).toBeUndefined();
  });

  test("marking the case contained waits until the account is found, and a task ticks it off", () => {
    expect(buildResponsePlan(planInput()).isReadyToMarkContained).toBe(false);

    const ready: ResponsePlan = buildResponsePlan(
      planInput({
        tasks: [{ id: "a", responseStepKey: STEP_KEY, isDone: true }],
      }),
    );

    expect(hiddenUserStep(ready)!.isDone).toBe(true);
    expect(ready.isReadyToMarkContained).toBe(true);
  });

  test("its key is a kind of its own, never read as the step that suspends a user", () => {
    expect(STEP_KEY).toBe("contain:hidden-user");
    expect(STEP_KEY.startsWith(`${RESPONSE_STEP_KINDS.user}:`)).toBe(false);
    expect(Object.values(RESPONSE_STEP_KINDS)).toContain(STEP_KEY);
  });

  test("OneUptime AI leaves it to people, and suspends nobody, even where it could contain users", () => {
    const responder: ResponderPlan = planSecurityCaseResponse({
      now: new Date("2026-11-30T12:00:00.000Z"),
      limits: {
        isOn: true,
        modes: { ...SECURITY_CASE_AI_DEFAULT_MODES },
        stamps: {
          [SecurityCaseAiArea.Edge]: { at: "2026-11-29T10:00:00.000Z" },
        },
      },
      hasScannersPolicyFinishedTrial: false,
      aiGate: null,
      securityCase: {
        stage: SecurityCaseStage.New,
        aiVerdict: SecurityCaseAiVerdict.LikelyMalicious,
        hasSteeringText: false,
        isAtHighestPriority: false,
        priorityToRaiseTo: null,
        isRaisingToHighestPriority: false,
        lastDetectedAt: new Date("2026-11-30T10:01:00.000Z"),
        createdAt: new Date("2026-11-30T10:01:30.000Z"),
      },
      plan: buildResponsePlan(planInput()),
      log: [],
      hasBlockDestination: true,
      canContainUsers: true,
      canContainHosts: true,
      caseBlocks: [],
    });

    expect(
      responder.intents.find((intent: ResponderIntent): boolean => {
        return intent.stepKey === STEP_KEY;
      }),
    ).toEqual(
      expect.objectContaining({
        kind: SecurityCaseAiActionKind.StepForPeople,
        decision: SecurityCaseAiDecisionKind.Leave,
        reason: SecurityCaseAiActionReason.NoWayToDoIt,
      }),
    );
    expect(
      responder.intents.some((intent: ResponderIntent): boolean => {
        return intent.kind === SecurityCaseAiActionKind.ContainAccount;
      }),
    ).toBe(false);
  });
});
