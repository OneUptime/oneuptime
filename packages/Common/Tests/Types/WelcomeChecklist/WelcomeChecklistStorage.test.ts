import { PlanType } from "../../../Types/Billing/SubscriptionPlan";
import ProjectGoal, {
  GOALS_EVENT_VALUE_MAX_LENGTH,
  PROJECT_GOALS,
  isProjectGoal,
  parseProjectGoals,
  toGoalsEventValue,
} from "../../../Types/WelcomeChecklist/ProjectGoal";
import {
  WELCOME_GAP_INVITATION_NOT_ACCEPTED,
  WelcomeAudience,
  WelcomeStep,
} from "../../../Types/WelcomeChecklist/WelcomeChecklist";
import {
  SETUP_HEALTH_WORDS,
  SetupHealthCheck,
  SetupHealthFinding,
  SetupHealthFix,
  SetupHealthLevel,
  SetupHealthRecordKind,
  makeSetupHealthFinding,
} from "../../../Types/SetupHealth/SetupHealth";
import {
  WELCOME_CHECKLIST_BROWSER_STATE_ROUTE,
  WELCOME_CHECKLIST_GOALS_ROUTE,
  WELCOME_CHECKLIST_HIDE_ROUTE,
  WELCOME_CHECKLIST_ROUTE,
  WELCOME_CHECKLIST_SHOW_ROUTE,
  WelcomeChecklistAnswer,
  getEmptyWelcomeChecklistAnswer,
  parseWelcomeChecklistAnswer,
  parseWelcomeStepGap,
  toWelcomeChecklistAnswerJSON,
} from "../../../Types/WelcomeChecklist/WelcomeChecklistAnswer";
import {
  PRODUCT_EVENT_TOKEN_MAX_LENGTH,
  ProductEventName,
  toProductEventProperties,
} from "../../../Types/Analytics/ProductEvent";
import { describe, expect, test } from "@jest/globals";

/*
 * What is kept and sent for the Welcome checklist (issue #6803): the goals
 * on Project.goals and the answer Home reads - each read defensively, so a
 * value written by hand, by an older version or by a newer one reads as what
 * it safely can.
 */

describe("the goals a project chose", () => {
  test("are seven, each a value the question offers", () => {
    expect(PROJECT_GOALS).toEqual([
      "uptime",
      "on_call",
      "status_page",
      "telemetry",
      "infrastructure",
      "import",
      "explore",
    ]);

    for (const goal of PROJECT_GOALS) {
      expect(isProjectGoal(goal)).toBe(true);
    }

    expect(isProjectGoal("website")).toBe(false);
    expect(isProjectGoal(1)).toBe(false);
  });

  test("never answered is null; skipped is an empty list", () => {
    expect(parseProjectGoals(null)).toBeNull();
    expect(parseProjectGoals(undefined)).toBeNull();
    expect(parseProjectGoals("uptime")).toBeNull();
    expect(parseProjectGoals({ goals: ["uptime"] })).toBeNull();
    expect(parseProjectGoals([])).toEqual([]);
  });

  test("are read each once, in the question's order, leaving out what is not a goal", () => {
    expect(
      parseProjectGoals([
        "explore",
        "uptime",
        "nonsense",
        "uptime",
        42,
        "status_page",
      ]),
    ).toEqual([
      ProjectGoal.Uptime,
      ProjectGoal.StatusPage,
      ProjectGoal.Explore,
    ]);
  });

  test("travel to analytics joined by a dot, in order, all seven whole", () => {
    expect(
      toGoalsEventValue([ProjectGoal.StatusPage, ProjectGoal.Uptime]),
    ).toBe("uptime.status_page");
    expect(toGoalsEventValue([])).toBe("");
    expect(toGoalsEventValue(null)).toBe("");

    const all: string = toGoalsEventValue([...PROJECT_GOALS]);

    expect(all.length).toBe(GOALS_EVENT_VALUE_MAX_LENGTH);
    expect(all.length).toBeGreaterThan(PRODUCT_EVENT_TOKEN_MAX_LENGTH);

    // And survive the catalog's token rule whole, past the usual cut.
    expect(
      toProductEventProperties({
        name: ProductEventName.GoalsChosen,
        properties: { goals: all, goal_count: 7, is_change: false },
        isCloud: false,
      }),
    ).toEqual({ goals: all, goal_count: 7, is_change: false });
  });

  test("every checklist event carries the goals, and nothing it does not list", () => {
    for (const name of [
      ProductEventName.ChecklistStepStarted,
      ProductEventName.ChecklistStepCompleted,
      ProductEventName.ChecklistFinished,
      ProductEventName.ChecklistDismissed,
    ]) {
      expect(
        toProductEventProperties({
          name: name,
          properties: { goals: "uptime", project_name: "Acme" },
          isCloud: true,
        }),
      ).toEqual({ goals: "uptime" });
    }
  });
});

describe("the answer Home reads", () => {
  // A status page that shows no monitor (#6938), as Setup health finds it.
  const EMPTY_PAGE: SetupHealthFinding = makeSetupHealthFinding({
    check: SetupHealthCheck.StatusPageShowsNoMonitor,
    level: SetupHealthLevel.WorthFixing,
    record: {
      kind: SetupHealthRecordKind.StatusPage,
      id: "33333333-3333-4333-8333-333333333333",
      name: "Acme status",
    },
    fix: SetupHealthFix.StatusPageResources,
    fixRecordId: "33333333-3333-4333-8333-333333333333",
    words: SETUP_HEALTH_WORDS.statusPageShowsNoMonitor,
    values: { statusPage: "Acme status" },
  });

  const ANSWER: WelcomeChecklistAnswer = {
    audience: WelcomeAudience.SetUp,
    goals: [ProjectGoal.Uptime, ProjectGoal.OnCall],
    shouldAskForGoals: false,
    canChooseGoals: true,
    isHiddenForMe: false,
    isFinished: false,
    canSendEmail: true,
    hasAcknowledgedTestPage: true,
    steps: [
      {
        step: WelcomeStep.Monitor,
        isDone: true,
        needsPlan: null,
        isNext: false,
        gap: null,
      },
      {
        step: WelcomeStep.OnCall,
        isDone: false,
        needsPlan: null,
        isNext: true,
        gap: null,
      },
      {
        step: WelcomeStep.StatusPage,
        isDone: false,
        needsPlan: null,
        isNext: false,
        gap: {
          check: SetupHealthCheck.StatusPageShowsNoMonitor,
          finding: EMPTY_PAGE,
        },
      },
      {
        step: WelcomeStep.Team,
        isDone: false,
        needsPlan: PlanType.Growth,
        isNext: false,
        gap: null,
      },
    ],
    doneCount: 1,
    totalCount: 3,
    moreSteps: [],
    canBePagedByPhoneOrApp: false,
  };

  test("goes over the wire and back unchanged", () => {
    expect(
      parseWelcomeChecklistAnswer(
        JSON.parse(JSON.stringify(toWelcomeChecklistAnswerJSON(ANSWER))),
      ),
    ).toEqual(ANSWER);
  });

  test("is not one without an audience it knows", () => {
    expect(parseWelcomeChecklistAnswer(null)).toBeNull();
    expect(parseWelcomeChecklistAnswer([])).toBeNull();
    expect(
      parseWelcomeChecklistAnswer({
        ...toWelcomeChecklistAnswerJSON(ANSWER),
        audience: "owner",
      }),
    ).toBeNull();
  });

  test("leaves out steps it does not know, and marks at most one next", () => {
    const parsed: WelcomeChecklistAnswer | null = parseWelcomeChecklistAnswer({
      ...toWelcomeChecklistAnswerJSON(ANSWER),
      steps: [
        { step: "teleport", isDone: false, needsPlan: null, isNext: true },
        { step: "monitor", isDone: false, needsPlan: "Platinum", isNext: true },
        { step: "on_call", isDone: false, needsPlan: null, isNext: true },
        "nonsense",
      ],
      doneCount: -3,
      totalCount: "two",
    });

    expect(parsed?.steps).toEqual([
      {
        step: WelcomeStep.Monitor,
        isDone: false,
        needsPlan: null,
        isNext: true,
        gap: null,
      },
      {
        step: WelcomeStep.OnCall,
        isDone: false,
        needsPlan: null,
        isNext: false,
        gap: null,
      },
    ]);
    expect(parsed?.doneCount).toBe(0);
    expect(parsed?.totalCount).toBe(0);
  });

  test("reads the goals as the project keeps them, and can send email unless told otherwise", () => {
    const parsed: WelcomeChecklistAnswer | null = parseWelcomeChecklistAnswer({
      audience: "set_up",
      goals: ["explore", "nonsense", "uptime"],
    });

    expect(parsed?.goals).toEqual([ProjectGoal.Uptime, ProjectGoal.Explore]);
    expect(parsed?.canSendEmail).toBe(true);
    expect(parsed?.steps).toEqual([]);
    expect(
      parseWelcomeChecklistAnswer({ audience: "set_up", canSendEmail: false })
        ?.canSendEmail,
    ).toBe(false);
    expect(
      parseWelcomeChecklistAnswer({ audience: "set_up" })?.goals,
    ).toBeNull();
  });

  test("a test page reached the person only when the answer says exactly so", () => {
    expect(
      parseWelcomeChecklistAnswer({ audience: "invited_member" })
        ?.hasAcknowledgedTestPage,
    ).toBe(false);
    expect(
      parseWelcomeChecklistAnswer({
        audience: "invited_member",
        hasAcknowledgedTestPage: "yes",
      })?.hasAcknowledgedTestPage,
    ).toBe(false);
    expect(
      parseWelcomeChecklistAnswer({
        audience: "invited_member",
        hasAcknowledgedTestPage: true,
      })?.hasAcknowledgedTestPage,
    ).toBe(true);
    expect(getEmptyWelcomeChecklistAnswer().hasAcknowledgedTestPage).toBe(
      false,
    );
  });

  test("an empty answer draws nothing", () => {
    const empty: WelcomeChecklistAnswer = getEmptyWelcomeChecklistAnswer();

    expect(empty.steps).toEqual([]);
    expect(empty.moreSteps).toEqual([]);
    expect(empty.canBePagedByPhoneOrApp).toBeNull();
    expect(empty.shouldAskForGoals).toBe(false);
    expect(empty.audience).toBe(WelcomeAudience.InvitedMember);
  });

  /*
   * What else to set up once the checklist is finished (#7986): offered,
   * so never next and never done, each step once.
   */
  test("what else to set up goes over the wire and back, offered and never next", () => {
    const finished: WelcomeChecklistAnswer = {
      ...ANSWER,
      isFinished: true,
      steps: [],
      doneCount: 0,
      totalCount: 0,
      moreSteps: [
        {
          step: WelcomeStep.StatusPage,
          isDone: false,
          needsPlan: null,
          isNext: false,
          gap: {
            check: SetupHealthCheck.StatusPageShowsNoMonitor,
            finding: EMPTY_PAGE,
          },
        },
        {
          step: WelcomeStep.Team,
          isDone: false,
          needsPlan: null,
          isNext: false,
          gap: { check: WELCOME_GAP_INVITATION_NOT_ACCEPTED, finding: null },
        },
      ],
      canBePagedByPhoneOrApp: false,
    };

    expect(
      parseWelcomeChecklistAnswer(
        JSON.parse(JSON.stringify(toWelcomeChecklistAnswerJSON(finished))),
      ),
    ).toEqual(finished);

    const parsed: WelcomeChecklistAnswer | null = parseWelcomeChecklistAnswer({
      audience: "set_up",
      isFinished: true,
      moreSteps: [
        { step: "status_page", isDone: false, isNext: true },
        { step: "status_page", isDone: false },
        { step: "team", isDone: true },
        { step: "teleport", isDone: false },
      ],
    });

    expect(parsed?.moreSteps).toEqual([
      {
        step: WelcomeStep.StatusPage,
        isDone: false,
        needsPlan: null,
        isNext: false,
        gap: null,
      },
    ]);
    expect(
      parseWelcomeChecklistAnswer({ audience: "set_up" })?.moreSteps,
    ).toEqual([]);
  });

  // Whether a phone or the app pages the person (#9442): said, or unknown.
  test("reads whether a phone or the app pages the person only when it says so", () => {
    for (const [value, expected] of [
      [true, true],
      [false, false],
      ["no", null],
      [undefined, null],
      [null, null],
    ] as Array<[unknown, boolean | null]>) {
      expect(
        parseWelcomeChecklistAnswer({
          audience: "set_up",
          canBePagedByPhoneOrApp: value,
        })?.canBePagedByPhoneOrApp,
      ).toBe(expected);
    }
  });

  /*
   * Why a step is not done although its record exists (#6938): a gap Home
   * can draw, or nothing - never half of one.
   */
  test("a step's gap is the checklist's own, or a Setup health finding Home knows", () => {
    expect(
      parseWelcomeStepGap({ check: WELCOME_GAP_INVITATION_NOT_ACCEPTED }),
    ).toEqual({ check: WELCOME_GAP_INVITATION_NOT_ACCEPTED, finding: null });

    expect(
      parseWelcomeStepGap(
        JSON.parse(
          JSON.stringify({
            check: SetupHealthCheck.StatusPageShowsNoMonitor,
            finding: EMPTY_PAGE,
          }),
        ),
      ),
    ).toEqual({
      check: SetupHealthCheck.StatusPageShowsNoMonitor,
      finding: EMPTY_PAGE,
    });
  });

  test.each([
    ["nothing", null],
    ["a list", []],
    ["a check with no finding", { check: "policy_not_run" }],
    [
      "a check a newer server knows",
      { check: "nonsense", finding: { check: "nonsense" } },
    ],
    [
      "a finding whose check is not the gap's",
      { check: "policy_not_run", finding: "EMPTY_PAGE" },
    ],
    [
      "a finding with a fix Home cannot open",
      { check: "status_page_shows_no_monitor", finding: "UNKNOWN_FIX" },
    ],
    [
      "a finding with no words",
      { check: "status_page_shows_no_monitor", finding: "NO_WORDS" },
    ],
  ])("is no gap: %s", (_name: string, value: unknown) => {
    const findings: Record<string, unknown> = {
      EMPTY_PAGE: EMPTY_PAGE,
      UNKNOWN_FIX: { ...EMPTY_PAGE, fix: "OpenTheMoon" },
      NO_WORDS: { ...EMPTY_PAGE, words: "" },
    };
    const gap: unknown =
      value && typeof value === "object" && !Array.isArray(value)
        ? {
            ...(value as Record<string, unknown>),
            finding:
              typeof (value as Record<string, unknown>)["finding"] === "string"
                ? findings[(value as Record<string, string>)["finding"]!]
                : (value as Record<string, unknown>)["finding"],
          }
        : value;

    expect(parseWelcomeStepGap(gap)).toBeNull();
  });

  test("a step that is done carries no gap, whatever the body says", () => {
    const parsed: WelcomeChecklistAnswer | null = parseWelcomeChecklistAnswer({
      audience: "set_up",
      steps: [
        {
          step: "status_page",
          isDone: true,
          gap: { check: WELCOME_GAP_INVITATION_NOT_ACCEPTED },
        },
      ],
    });

    expect(parsed?.steps[0]?.gap).toBeNull();
  });

  test("its routes are under /welcome-checklist", () => {
    expect([
      WELCOME_CHECKLIST_ROUTE,
      WELCOME_CHECKLIST_GOALS_ROUTE,
      WELCOME_CHECKLIST_HIDE_ROUTE,
      WELCOME_CHECKLIST_SHOW_ROUTE,
      WELCOME_CHECKLIST_BROWSER_STATE_ROUTE,
    ]).toEqual([
      "/welcome-checklist",
      "/welcome-checklist/goals",
      "/welcome-checklist/hide",
      "/welcome-checklist/show",
      "/welcome-checklist/browser-state",
    ]);
  });
});
