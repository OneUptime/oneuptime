import "@testing-library/jest-dom";
import { cleanup, render, screen, within } from "@testing-library/react";
import React from "react";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";
import OnCallPolicySummary from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallPolicySummary";
import {
  OrderedSummaryResponder,
  orderSummaryResponders,
  sortEscalationRulesInOrder,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallPolicySummaryOrder";
import OnCallDutyPolicyEscalationRule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyEscalationRuleSchedule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyEscalationRuleTeam from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleTeam";
import OnCallDutyPolicyEscalationRuleUser from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleUser";
import OnCallDutyPolicySchedule from "../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import Team from "../../../Models/DatabaseModels/Team";
import User from "../../../Models/DatabaseModels/User";
import Email from "../../../Types/Email";
import { JSONObject } from "../../../Types/JSON";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";

/*
 * "WHO GETS PAGED" IN POLICY AT A GLANCE SORTS RESPONDERS BY ESCALATION ORDER
 * (issue #11839).
 *
 * OnCallPolicySummary reads the escalation rule join tables (schedules, teams,
 * users) with an empty sort, which DatabaseService defaults to
 * `createdAt: DESC`. Because Level 1 is usually created before Level 2 (and
 * levels can later be reordered), the chips under "Who gets paged" rendered
 * backwards (e.g., Level-2 before Level-1).
 *
 * Each responder category now deduplicates by responder ID and orders chips by
 * the earliest escalation level on which that responder is paged, breaking
 * ties within the same level naturally by display name and then by ID.
 */

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
      getItem: (...args: Array<any>) => {
        return getItemMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "0c200000-0000-4000-8000-000000000001";
          },
        };
      },
      getCurrentProject: (): null => {
        return null;
      },
      getCurrentPlan: (): null => {
        return null;
      },
    },
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "0c200000-0000-4000-8000-000000000001",
);
const POLICY_ID: ObjectID = new ObjectID(
  "0c200000-0000-4000-8000-000000000002",
);
const OTHER_POLICY_ID: ObjectID = new ObjectID(
  "0c200000-0000-4000-8000-000000000009",
);

function list(data: Array<unknown>): JSONObject {
  return { data, count: data.length, skip: 0, limit: 50 } as JSONObject;
}

function makeRule(params: {
  id: string;
  order: number;
  wait?: number;
}): OnCallDutyPolicyEscalationRule {
  const rule: OnCallDutyPolicyEscalationRule =
    new OnCallDutyPolicyEscalationRule();
  rule._id = params.id;
  rule.order = params.order;
  rule.escalateAfterInMinutes = params.wait ?? 5;
  return rule;
}

function makeScheduleJoin(params: {
  ruleId: string;
  scheduleId: string;
  name?: string;
  covered?: boolean;
  pageNextInRotation?: boolean;
}): OnCallDutyPolicyEscalationRuleSchedule {
  const schedule: OnCallDutyPolicySchedule = new OnCallDutyPolicySchedule();
  schedule._id = params.scheduleId;
  if (params.name !== undefined) {
    schedule.name = params.name;
  }
  if (params.covered !== false) {
    schedule.currentUserIdOnRoster = new ObjectID(
      "0c200000-0000-4000-8000-0000000000ff",
    );
  }

  const join: OnCallDutyPolicyEscalationRuleSchedule =
    new OnCallDutyPolicyEscalationRuleSchedule();
  join._id = ObjectID.generate().toString();
  join.onCallDutyPolicyEscalationRuleId = new ObjectID(params.ruleId);
  join.onCallDutyPolicySchedule = schedule;
  if (params.pageNextInRotation !== undefined) {
    join.pageNextInRotation = params.pageNextInRotation;
  }
  return join;
}

function makeTeamJoin(params: {
  ruleId: string;
  teamId: string;
  name?: string;
}): OnCallDutyPolicyEscalationRuleTeam {
  const team: Team = new Team();
  team._id = params.teamId;
  if (params.name !== undefined) {
    team.name = params.name;
  }

  const join: OnCallDutyPolicyEscalationRuleTeam =
    new OnCallDutyPolicyEscalationRuleTeam();
  join._id = ObjectID.generate().toString();
  join.onCallDutyPolicyEscalationRuleId = new ObjectID(params.ruleId);
  join.team = team;
  return join;
}

function makeUserJoin(params: {
  ruleId: string;
  userId: string;
  name?: string;
  email?: string;
}): OnCallDutyPolicyEscalationRuleUser {
  const user: User = new User();
  user._id = params.userId;
  if (params.name !== undefined) {
    user.name = new Name(params.name);
  }
  if (params.email !== undefined) {
    user.email = new Email(params.email);
  }

  const join: OnCallDutyPolicyEscalationRuleUser =
    new OnCallDutyPolicyEscalationRuleUser();
  join._id = ObjectID.generate().toString();
  join.onCallDutyPolicyEscalationRuleId = new ObjectID(params.ruleId);
  join.user = user;
  return join;
}

function responderTextsByTestId(testId: string): Array<string> {
  const chain: HTMLElement = screen.getByTestId(
    "policy-summary-escalation-chain",
  );
  return within(chain)
    .getAllByTestId(testId)
    .map((pill: HTMLElement): string => {
      return (pill.textContent || "").trim();
    });
}

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  getItemMock.mockReset();
  jest.restoreAllMocks();
});

describe("sortEscalationRulesInOrder", () => {
  test("sorts by ascending integer order without mutating the input", () => {
    const input: Array<{ id: string; order: number }> = [
      { id: "r-3", order: 10 },
      { id: "r-1", order: 2 },
      { id: "r-2", order: 5 },
    ];

    const sorted: Array<{ id: string; order: number }> =
      sortEscalationRulesInOrder(input);

    expect(
      sorted.map((r: { id: string }): string => {
        return r.id;
      }),
    ).toEqual(["r-1", "r-2", "r-3"]);
    expect(
      input.map((r: { id: string }): string => {
        return r.id;
      }),
    ).toEqual(["r-3", "r-1", "r-2"]);
  });

  test("breaks equal-order ties by lowercased rule ID ascending", () => {
    const sorted: Array<{ id: string; order: number }> =
      sortEscalationRulesInOrder([
        { id: "BBBB", order: 1 },
        { id: "aaaa", order: 1 },
        { id: "cccc", order: 2 },
      ]);

    expect(
      sorted.map((r: { id: string }): string => {
        return r.id;
      }),
    ).toEqual(["aaaa", "BBBB", "cccc"]);
  });

  test("keeps rules without an integer order at the end in relative order", () => {
    const sorted: Array<{ id: string; order?: number | null | undefined }> =
      sortEscalationRulesInOrder([
        { id: "no-order-1", order: null },
        { id: "r-2", order: 2 },
        { id: "no-order-2", order: undefined },
        { id: "r-1", order: 1 },
      ]);

    expect(
      sorted.map((r: { id: string }): string => {
        return r.id;
      }),
    ).toEqual(["r-1", "r-2", "no-order-1", "no-order-2"]);
  });
});

describe("orderSummaryResponders", () => {
  const orderedRules: Array<{ id: string; order: number }> = [
    { id: "rule-1", order: 1 },
    { id: "rule-2", order: 2 },
    { id: "rule-3", order: 3 },
  ];

  test("orders responders by escalation level even when entries arrive in reverse order", () => {
    const ordered: Array<OrderedSummaryResponder> = orderSummaryResponders({
      orderedRules,
      entries: [
        { id: "s-3", name: "Alpha", ruleId: "rule-3" },
        { id: "s-2", name: "Middle", ruleId: "rule-2" },
        { id: "s-1", name: "Zebra", ruleId: "rule-1" },
      ],
    });

    expect(
      ordered.map((item: OrderedSummaryResponder): string => {
        return item.name;
      }),
    ).toEqual(["Zebra", "Middle", "Alpha"]);
  });

  test("deduplicates responders across levels and places them at their earliest escalation level", () => {
    const ordered: Array<OrderedSummaryResponder> = orderSummaryResponders({
      orderedRules,
      entries: [
        // Level 3 joins arrive first (createdAt DESC), including Primary again.
        { id: "s-primary", name: "Primary", ruleId: "rule-3" },
        { id: "s-exec", name: "Exec", ruleId: "rule-3" },
        { id: "s-backup", name: "Backup", ruleId: "rule-2" },
        { id: "s-primary", name: "Primary", ruleId: "rule-1" },
      ],
    });

    expect(ordered).toEqual([
      { id: "s-primary", name: "Primary", earliestRuleRank: 0 },
      { id: "s-backup", name: "Backup", earliestRuleRank: 1 },
      { id: "s-exec", name: "Exec", earliestRuleRank: 2 },
    ]);
  });

  test("sorts responders on the same level naturally by name, keeping earlier levels strictly first", () => {
    const ordered: Array<OrderedSummaryResponder> = orderSummaryResponders({
      orderedRules,
      entries: [
        { id: "s-l2", name: "Alpha", ruleId: "rule-2" },
        { id: "s-l1-10", name: "Tier 10", ruleId: "rule-1" },
        { id: "s-l1-z", name: "Zebra", ruleId: "rule-1" },
        { id: "s-l1-2", name: "Tier 2", ruleId: "rule-1" },
        { id: "s-l1-b", name: "beta", ruleId: "rule-1" },
      ],
    });

    expect(
      ordered.map((item: OrderedSummaryResponder): string => {
        return item.name;
      }),
    ).toEqual(["beta", "Tier 2", "Tier 10", "Zebra", "Alpha"]);
  });

  test("matches rule and responder IDs case-insensitively and keeps distinct responders with identical names", () => {
    const ordered: Array<OrderedSummaryResponder> = orderSummaryResponders({
      orderedRules: [
        { id: "RULE-1", order: 1 },
        { id: "RULE-2", order: 2 },
      ],
      entries: [
        { id: "USER-B", name: "Alex", ruleId: "rule-2" },
        { id: "USER-A", name: "Alex", ruleId: "rule-1" },
        { id: "user-a", name: "Alex", ruleId: "rule-2" },
        { id: "USER-C", name: "Alex", ruleId: "rule-1" },
      ],
    });

    expect(ordered).toEqual([
      { id: "user-a", name: "Alex", earliestRuleRank: 0 },
      { id: "user-c", name: "Alex", earliestRuleRank: 0 },
      { id: "user-b", name: "Alex", earliestRuleRank: 1 },
    ]);
  });

  test("places responders with unknown or empty rule IDs after known levels and skips blank responder IDs", () => {
    const ordered: Array<OrderedSummaryResponder> = orderSummaryResponders({
      orderedRules,
      entries: [
        { id: "", name: "Ignored", ruleId: "rule-1" },
        { id: "s-orphan", name: "Orphan", ruleId: "rule-deleted" },
        { id: "s-empty-rule", name: "Detached", ruleId: "" },
        { id: "s-1", name: "Level 1", ruleId: "rule-1" },
      ],
    });

    expect(
      ordered.map((item: OrderedSummaryResponder): string => {
        return item.name;
      }),
    ).toEqual(["Level 1", "Detached", "Orphan"]);
  });

  test("preserves a non-empty display name when another join for the same responder has an empty name", () => {
    const ordered: Array<OrderedSummaryResponder> = orderSummaryResponders({
      orderedRules,
      entries: [
        { id: "s-1", name: "Primary", ruleId: "rule-2" },
        { id: "s-1", name: "", ruleId: "rule-1" },
      ],
    });

    expect(ordered).toEqual([
      { id: "s-1", name: "Primary", earliestRuleRank: 0 },
    ]);
  });
});

describe("Policy at a glance - Who gets paged escalation order", () => {
  test("lists Level-1 before Level-2 when schedule joins come back in newest-first DB order (issue #11839)", async () => {
    const rule1Id: string = "0c200000-0000-4000-8000-000000000011";
    const rule2Id: string = "0c200000-0000-4000-8000-000000000012";

    getListMock.mockImplementation(async (params: any): Promise<any> => {
      if (params.modelType === OnCallDutyPolicyEscalationRule) {
        return list([
          makeRule({ id: rule1Id, order: 1, wait: 1 }),
          makeRule({ id: rule2Id, order: 2, wait: 5 }),
        ]);
      }

      if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
        // Default DB sort (createdAt DESC): Level-2 was added after Level-1.
        return list([
          makeScheduleJoin({
            ruleId: rule2Id,
            scheduleId: "0c200000-0000-4000-8000-000000000022",
            name: "Level-2",
          }),
          makeScheduleJoin({
            ruleId: rule1Id,
            scheduleId: "0c200000-0000-4000-8000-000000000021",
            name: "Level-1",
          }),
        ]);
      }

      return list([]);
    });

    getItemMock.mockResolvedValue({
      repeatPolicyIfNoOneAcknowledges: false,
      repeatPolicyIfNoOneAcknowledgesNoOfTimes: 0,
    } as never);

    render(
      <OnCallPolicySummary
        onCallDutyPolicyId={POLICY_ID}
        projectId={PROJECT_ID}
      />,
    );

    await screen.findByText("Who gets paged");

    expect(responderTextsByTestId("policy-summary-schedule-pill")).toEqual([
      "Level-1",
      "Level-2",
    ]);
  });

  test("sorts schedules, teams, and users in escalation order across 3 levels", async () => {
    const rule1Id: string = "0c200000-0000-4000-8000-000000000101";
    const rule2Id: string = "0c200000-0000-4000-8000-000000000102";
    const rule3Id: string = "0c200000-0000-4000-8000-000000000103";

    getListMock.mockImplementation(async (params: any): Promise<any> => {
      if (params.modelType === OnCallDutyPolicyEscalationRule) {
        return list([
          makeRule({ id: rule1Id, order: 1, wait: 5 }),
          makeRule({ id: rule2Id, order: 2, wait: 10 }),
          makeRule({ id: rule3Id, order: 3, wait: 15 }),
        ]);
      }

      if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
        return list([
          makeScheduleJoin({
            ruleId: rule3Id,
            scheduleId: "0c200000-0000-4000-8000-000000000203",
            name: "Alpha Exec",
          }),
          makeScheduleJoin({
            ruleId: rule2Id,
            scheduleId: "0c200000-0000-4000-8000-000000000202",
            name: "Middle Backup",
          }),
          makeScheduleJoin({
            ruleId: rule1Id,
            scheduleId: "0c200000-0000-4000-8000-000000000201",
            name: "Zebra Primary",
          }),
        ]);
      }

      if (params.modelType === OnCallDutyPolicyEscalationRuleTeam) {
        return list([
          makeTeamJoin({
            ruleId: rule3Id,
            teamId: "0c200000-0000-4000-8000-000000000303",
            name: "Alpha Leadership",
          }),
          makeTeamJoin({
            ruleId: rule1Id,
            teamId: "0c200000-0000-4000-8000-000000000301",
            name: "Zebra On-Call Team",
          }),
          makeTeamJoin({
            ruleId: rule2Id,
            teamId: "0c200000-0000-4000-8000-000000000302",
            name: "Core Platform",
          }),
        ]);
      }

      if (params.modelType === OnCallDutyPolicyEscalationRuleUser) {
        return list([
          makeUserJoin({
            ruleId: rule3Id,
            userId: "0c200000-0000-4000-8000-000000000403",
            email: "alice@example.com",
          }),
          makeUserJoin({
            ruleId: rule2Id,
            userId: "0c200000-0000-4000-8000-000000000402",
            name: "Morgan Lee",
          }),
          makeUserJoin({
            ruleId: rule1Id,
            userId: "0c200000-0000-4000-8000-000000000401",
            name: "Zoe Patel",
          }),
        ]);
      }

      return list([]);
    });

    getItemMock.mockResolvedValue({
      repeatPolicyIfNoOneAcknowledges: false,
      repeatPolicyIfNoOneAcknowledgesNoOfTimes: 0,
    } as never);

    render(
      <OnCallPolicySummary
        onCallDutyPolicyId={POLICY_ID}
        projectId={PROJECT_ID}
      />,
    );

    await screen.findByText("Who gets paged");

    expect(responderTextsByTestId("policy-summary-schedule-pill")).toEqual([
      "Zebra Primary",
      "Middle Backup",
      "Alpha Exec",
    ]);
    expect(responderTextsByTestId("policy-summary-team-pill")).toEqual([
      "Zebra On-Call Team",
      "Core Platform",
      "Alpha Leadership",
    ]);
    expect(responderTextsByTestId("policy-summary-user-pill")).toEqual([
      "Zoe Patel",
      "Morgan Lee",
      "alice@example.com",
    ]);
    expect(screen.getByText("9 total")).toBeInTheDocument();
  });

  test("deduplicates a responder paged on multiple levels at its earliest level", async () => {
    const rule1Id: string = "0c200000-0000-4000-8000-000000000501";
    const rule2Id: string = "0c200000-0000-4000-8000-000000000502";
    const rule3Id: string = "0c200000-0000-4000-8000-000000000503";
    const primaryScheduleId: string = "0c200000-0000-4000-8000-000000000601";

    getListMock.mockImplementation(async (params: any): Promise<any> => {
      if (params.modelType === OnCallDutyPolicyEscalationRule) {
        return list([
          makeRule({ id: rule1Id, order: 1, wait: 5 }),
          makeRule({ id: rule2Id, order: 2, wait: 5 }),
          makeRule({ id: rule3Id, order: 3, wait: 5 }),
        ]);
      }

      if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
        // Level 3 join for Primary appears before Level 1 join for Primary.
        return list([
          makeScheduleJoin({
            ruleId: rule3Id,
            scheduleId: primaryScheduleId,
            name: "Primary",
          }),
          makeScheduleJoin({
            ruleId: rule3Id,
            scheduleId: "0c200000-0000-4000-8000-000000000603",
            name: "Escalation",
          }),
          makeScheduleJoin({
            ruleId: rule2Id,
            scheduleId: "0c200000-0000-4000-8000-000000000602",
            name: "Secondary",
          }),
          makeScheduleJoin({
            ruleId: rule1Id,
            scheduleId: primaryScheduleId,
            name: "Primary",
          }),
        ]);
      }

      return list([]);
    });

    getItemMock.mockResolvedValue({
      repeatPolicyIfNoOneAcknowledges: false,
      repeatPolicyIfNoOneAcknowledgesNoOfTimes: 0,
    } as never);

    render(
      <OnCallPolicySummary
        onCallDutyPolicyId={POLICY_ID}
        projectId={PROJECT_ID}
      />,
    );

    await screen.findByText("Who gets paged");

    expect(responderTextsByTestId("policy-summary-schedule-pill")).toEqual([
      "Primary",
      "Secondary",
      "Escalation",
      "Primary",
    ]);
    expect(screen.getByText("3 total")).toBeInTheDocument();
  });

  test("follows escalation order even when rules arrive unsorted and uses alphabetical order within a level", async () => {
    const firstRuleId: string = "0c200000-0000-4000-8000-000000000701";
    const secondRuleId: string = "0c200000-0000-4000-8000-000000000702";

    getListMock.mockImplementation(async (params: any): Promise<any> => {
      if (params.modelType === OnCallDutyPolicyEscalationRule) {
        // Rules out of order with non-contiguous order numbers (2 and 10).
        return list([
          makeRule({ id: secondRuleId, order: 10, wait: 30 }),
          makeRule({ id: firstRuleId, order: 2, wait: 7 }),
        ]);
      }

      if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
        return list([
          makeScheduleJoin({
            ruleId: secondRuleId,
            scheduleId: "0c200000-0000-4000-8000-000000000803",
            name: "Alpha Backup",
          }),
          makeScheduleJoin({
            ruleId: firstRuleId,
            scheduleId: "0c200000-0000-4000-8000-000000000802",
            name: "Tier 10",
          }),
          makeScheduleJoin({
            ruleId: firstRuleId,
            scheduleId: "0c200000-0000-4000-8000-000000000801",
            name: "Tier 2",
          }),
        ]);
      }

      return list([]);
    });

    getItemMock.mockResolvedValue({
      repeatPolicyIfNoOneAcknowledges: false,
      repeatPolicyIfNoOneAcknowledgesNoOfTimes: 0,
    } as never);

    render(
      <OnCallPolicySummary
        onCallDutyPolicyId={POLICY_ID}
        projectId={PROJECT_ID}
      />,
    );

    await screen.findByText("Who gets paged");

    expect(responderTextsByTestId("policy-summary-schedule-pill")).toEqual([
      "Tier 2",
      "Tier 10",
      "Alpha Backup",
    ]);
    // Time to final level uses the first level's wait (7 min), not the last's (30 min).
    expect(
      screen.getByText("To final level").parentElement?.nextElementSibling
        ?.textContent,
    ).toBe("7\u00A0min");
  });

  test("reloads responders in escalation order when onCallDutyPolicyId changes", async () => {
    const policyARule1: string = "0c200000-0000-4000-8000-000000000901";
    const policyBRule1: string = "0c200000-0000-4000-8000-000000000911";
    const policyBRule2: string = "0c200000-0000-4000-8000-000000000912";

    getListMock.mockImplementation(async (params: any): Promise<any> => {
      const requestedPolicyId: string =
        params.query?.onCallDutyPolicyId?.toString() || "";

      if (requestedPolicyId === POLICY_ID.toString()) {
        if (params.modelType === OnCallDutyPolicyEscalationRule) {
          return list([makeRule({ id: policyARule1, order: 1, wait: 5 })]);
        }
        if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
          return list([
            makeScheduleJoin({
              ruleId: policyARule1,
              scheduleId: "0c200000-0000-4000-8000-000000000921",
              name: "Policy A Primary",
            }),
          ]);
        }
        return list([]);
      }

      if (params.modelType === OnCallDutyPolicyEscalationRule) {
        return list([
          makeRule({ id: policyBRule1, order: 1, wait: 5 }),
          makeRule({ id: policyBRule2, order: 2, wait: 5 }),
        ]);
      }
      if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
        return list([
          makeScheduleJoin({
            ruleId: policyBRule2,
            scheduleId: "0c200000-0000-4000-8000-000000000932",
            name: "Policy B Level-2",
          }),
          makeScheduleJoin({
            ruleId: policyBRule1,
            scheduleId: "0c200000-0000-4000-8000-000000000931",
            name: "Policy B Level-1",
          }),
        ]);
      }

      return list([]);
    });

    getItemMock.mockResolvedValue({
      repeatPolicyIfNoOneAcknowledges: false,
      repeatPolicyIfNoOneAcknowledgesNoOfTimes: 0,
    } as never);

    const { rerender }: { rerender: (ui: React.ReactElement) => void } = render(
      <OnCallPolicySummary
        onCallDutyPolicyId={POLICY_ID}
        projectId={PROJECT_ID}
      />,
    );

    await screen.findByText("Policy A Primary");
    expect(responderTextsByTestId("policy-summary-schedule-pill")).toEqual([
      "Policy A Primary",
    ]);

    rerender(
      <OnCallPolicySummary
        onCallDutyPolicyId={OTHER_POLICY_ID}
        projectId={PROJECT_ID}
      />,
    );

    await screen.findByText("Policy B Level-1");
    expect(responderTextsByTestId("policy-summary-schedule-pill")).toEqual([
      "Policy B Level-1",
      "Policy B Level-2",
    ]);
  });

  test("renders visual Escalation Chain Flow with live currentUserOnRoster, clickable schedule & team links, wait connectors, and repeat badge (issue #11994)", async () => {
    const rule1Id: string = "0c200000-0000-4000-8000-000000001001";
    const rule2Id: string = "0c200000-0000-4000-8000-000000001002";
    const primaryScheduleId: string = "0c200000-0000-4000-8000-000000001101";
    const backupScheduleId: string = "0c200000-0000-4000-8000-000000001102";
    const platformTeamId: string = "0c200000-0000-4000-8000-000000001201";

    getListMock.mockImplementation(async (params: any): Promise<any> => {
      if (params.modelType === OnCallDutyPolicyEscalationRule) {
        return list([
          makeRule({ id: rule1Id, order: 1, wait: 15 }),
          makeRule({ id: rule2Id, order: 2, wait: 10 }),
        ]);
      }

      if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
        return list([
          makeScheduleJoin({
            ruleId: rule1Id,
            scheduleId: primaryScheduleId,
            name: "Primary",
            covered: true,
          }),
          makeScheduleJoin({
            ruleId: rule2Id,
            scheduleId: backupScheduleId,
            name: "Nights",
            covered: false,
          }),
        ]);
      }

      if (params.modelType === OnCallDutyPolicySchedule) {
        // Batched schedule roster query returns live currentUserOnRoster.
        const alice: User = new User();
        alice._id = "0c200000-0000-4000-8000-000000001301";
        alice.name = new Name("Alice Chen");
        alice.email = new Email("alice@example.com");

        const primarySchedule: OnCallDutyPolicySchedule =
          new OnCallDutyPolicySchedule();
        primarySchedule._id = primaryScheduleId;
        primarySchedule.currentUserIdOnRoster = new ObjectID(alice._id);
        primarySchedule.currentUserOnRoster = alice;

        const uncoveredSchedule: OnCallDutyPolicySchedule =
          new OnCallDutyPolicySchedule();
        uncoveredSchedule._id = backupScheduleId;

        return list([primarySchedule, uncoveredSchedule]);
      }

      if (params.modelType === OnCallDutyPolicyEscalationRuleTeam) {
        return list([
          makeTeamJoin({
            ruleId: rule2Id,
            teamId: platformTeamId,
            name: "Platform",
          }),
        ]);
      }

      return list([]);
    });

    getItemMock.mockResolvedValue({
      repeatPolicyIfNoOneAcknowledges: true,
      repeatPolicyIfNoOneAcknowledgesNoOfTimes: 2,
    } as never);

    render(
      <OnCallPolicySummary
        onCallDutyPolicyId={POLICY_ID}
        projectId={PROJECT_ID}
      />,
    );

    await screen.findByTestId("policy-summary-escalation-chain");

    const steps: Array<HTMLElement> = screen.getAllByTestId(
      "policy-summary-escalation-step",
    );
    expect(steps).toHaveLength(2);
    expect(
      within(steps[0]!).getByTestId("policy-summary-step-badge"),
    ).toHaveTextContent("Step 1");
    expect(
      within(steps[0]!).getByTestId("policy-summary-step-timing"),
    ).toHaveTextContent("Immediate");
    expect(
      within(steps[0]!).getByTestId("policy-summary-schedule-on-call"),
    ).toHaveTextContent("Alice Chen on call now");

    const scheduleLinks: Array<HTMLElement> = screen.getAllByTestId(
      "policy-summary-schedule-link",
    );
    expect(scheduleLinks[0]).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID.toString()}/on-call-duty/schedules/${primaryScheduleId}`,
    );

    const waitConnectors: Array<HTMLElement> = screen.getAllByTestId(
      "policy-summary-escalation-wait",
    );
    expect(waitConnectors).toHaveLength(1);
    expect(waitConnectors[0]).toHaveTextContent("Wait 15 min");

    expect(
      within(steps[1]!).getByTestId("policy-summary-step-badge"),
    ).toHaveTextContent("Step 2");
    expect(
      within(steps[1]!).getByTestId("policy-summary-step-timing"),
    ).toHaveTextContent("After 15 min");
    expect(
      within(steps[1]!).getByTestId("policy-summary-schedule-uncovered"),
    ).toHaveTextContent("No one on call");

    const teamLink: HTMLElement = within(steps[1]!).getByTestId(
      "policy-summary-team-link",
    );
    expect(teamLink).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID.toString()}/teams/${platformTeamId}`,
    );

    expect(screen.getByTestId("policy-summary-repeat-pill")).toHaveTextContent(
      "Repeat 2×",
    );
  });
});

/*
 * A SCHEDULE IN ITS OFF HOURS, IN POLICY AT A GLANCE (#12654).
 *
 * A schedule that covers only its layers' active hours, outside them, has
 * nobody on call and nobody is meant to be: a page that reaches nobody
 * waits until the hours begin. Its step says "Off hours" in a plain pill,
 * and it is no level that "would still notify no one if reached now". A
 * schedule with nobody on call inside its hours - or around the clock - is
 * warned of exactly as before.
 */
describe("Policy at a glance - a schedule in its off hours", () => {
  const RULE_ONE: string = "0c200000-0000-4000-8000-000000002001";
  const RULE_TWO: string = "0c200000-0000-4000-8000-000000002002";
  const OFFICE: string = "0c200000-0000-4000-8000-000000002101";
  const NIGHTS: string = "0c200000-0000-4000-8000-000000002102";

  function hoursFromNow(hours: number): Date {
    return new Date(Date.now() + hours * 3600 * 1000);
  }

  function serve(data: {
    officeOffHoursUntil: Date | null;
    withUncoveredNights: boolean;
  }): void {
    getListMock.mockImplementation(async (params: any): Promise<any> => {
      if (params.modelType === OnCallDutyPolicyEscalationRule) {
        return list([
          makeRule({ id: RULE_ONE, order: 1, wait: 15 }),
          ...(data.withUncoveredNights
            ? [makeRule({ id: RULE_TWO, order: 2, wait: 10 })]
            : []),
        ]);
      }

      if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
        return list([
          makeScheduleJoin({
            ruleId: RULE_ONE,
            scheduleId: OFFICE,
            name: "Office hours",
            covered: false,
          }),
          ...(data.withUncoveredNights
            ? [
                makeScheduleJoin({
                  ruleId: RULE_TWO,
                  scheduleId: NIGHTS,
                  name: "Nights",
                  covered: false,
                }),
              ]
            : []),
        ]);
      }

      if (params.modelType === OnCallDutyPolicySchedule) {
        const office: OnCallDutyPolicySchedule = new OnCallDutyPolicySchedule();
        office._id = OFFICE;

        if (data.officeOffHoursUntil) {
          office.rosterOffHoursUntil = data.officeOffHoursUntil;
        }

        const nights: OnCallDutyPolicySchedule = new OnCallDutyPolicySchedule();
        nights._id = NIGHTS;

        return list(data.withUncoveredNights ? [office, nights] : [office]);
      }

      return list([]);
    });

    getItemMock.mockResolvedValue({
      repeatPolicyIfNoOneAcknowledges: false,
      repeatPolicyIfNoOneAcknowledgesNoOfTimes: 0,
    } as never);
  }

  async function renderSummary(): Promise<Array<HTMLElement>> {
    render(
      <OnCallPolicySummary
        onCallDutyPolicyId={POLICY_ID}
        projectId={PROJECT_ID}
      />,
    );

    await screen.findByTestId("policy-summary-escalation-chain");

    return screen.getAllByTestId("policy-summary-escalation-step");
  }

  test("REGRESSION (#12654): the step says Off hours, and no level is said to notify no one", async () => {
    serve({
      officeOffHoursUntil: hoursFromNow(10),
      withUncoveredNights: false,
    });

    const steps: Array<HTMLElement> = await renderSummary();

    expect(
      within(steps[0]!).getByTestId("policy-summary-schedule-off-hours"),
    ).toHaveTextContent("Off hours");
    expect(
      within(steps[0]!).queryByTestId("policy-summary-schedule-uncovered"),
    ).toBeNull();
    expect(document.body).not.toHaveTextContent("would still notify no one");
  });

  test("the schedule's own pill is plain, not the amber of a schedule nobody is on call in", async () => {
    serve({
      officeOffHoursUntil: hoursFromNow(10),
      withUncoveredNights: false,
    });

    const steps: Array<HTMLElement> = await renderSummary();
    const pill: HTMLElement = within(steps[0]!).getByTestId(
      "policy-summary-schedule-pill",
    );

    serve({ officeOffHoursUntil: null, withUncoveredNights: false });
    cleanup();

    const uncoveredSteps: Array<HTMLElement> = await renderSummary();
    const uncoveredPill: HTMLElement = within(uncoveredSteps[0]!).getByTestId(
      "policy-summary-schedule-pill",
    );

    expect(pill.getAttribute("style")).not.toBe(
      uncoveredPill.getAttribute("style"),
    );
  });

  test("a schedule nobody is on call in, beside one in its off hours, is still warned of: one level", async () => {
    serve({ officeOffHoursUntil: hoursFromNow(10), withUncoveredNights: true });

    const steps: Array<HTMLElement> = await renderSummary();

    expect(
      within(steps[0]!).getByTestId("policy-summary-schedule-off-hours"),
    ).toBeInTheDocument();
    expect(
      within(steps[1]!).getByTestId("policy-summary-schedule-uncovered"),
    ).toHaveTextContent("No one on call");
    expect(document.body).toHaveTextContent(
      "1 level has responders assigned, but every one of them is an on-call schedule with no one on call right now",
    );
  });

  test("once the moment its roster gives has passed, nobody on call is warned of again", async () => {
    serve({
      officeOffHoursUntil: hoursFromNow(-1),
      withUncoveredNights: false,
    });

    const steps: Array<HTMLElement> = await renderSummary();

    expect(
      within(steps[0]!).queryByTestId("policy-summary-schedule-off-hours"),
    ).toBeNull();
    expect(
      within(steps[0]!).getByTestId("policy-summary-schedule-uncovered"),
    ).toHaveTextContent("No one on call");
    expect(document.body).toHaveTextContent("would still notify no one");
  });
});

/*
 * NEXT IN ROTATION IN POLICY AT A GLANCE (#16078).
 *
 * When an escalation rule pages a schedule's "Next in rotation", the summary
 * must select `pageNextInRotation`, keep current-on-call and next-in-rotation
 * entries distinct on the same step, render the "Next in rotation" badge and
 * next user instead of "on call now", and flag coverage gaps when nobody is
 * next in rotation (e.g. a single-person schedule).
 */
describe("Policy at a glance - Next in rotation (#16078)", () => {
  const RULE_ONE: string = "0c200000-0000-4000-8000-000000003001";
  const PRIMARY_SCHEDULE: string = "0c200000-0000-4000-8000-000000003101";
  const LAYER_ID: string = "0c200000-0000-4000-8000-000000003201";
  const ALICE_ID: string = "0c200000-0000-4000-8000-000000003301";
  const BOB_ID: string = "0c200000-0000-4000-8000-000000003302";

  function makeUser(id: string, name: string, email: string): User {
    const user: User = new User();
    user._id = id;
    user.name = new Name(name);
    user.email = new Email(email);
    return user;
  }

  function makeLayerUser(
    scheduleId: string,
    layerId: string,
    userId: string,
  ): OnCallDutyPolicyScheduleLayerUser {
    const layerUser: OnCallDutyPolicyScheduleLayerUser =
      new OnCallDutyPolicyScheduleLayerUser();
    layerUser._id = ObjectID.generate().toString();
    layerUser.onCallDutyPolicyScheduleId = new ObjectID(scheduleId);
    layerUser.onCallDutyPolicyScheduleLayerId = new ObjectID(layerId);
    layerUser.userId = new ObjectID(userId);
    return layerUser;
  }

  test("renders the Next in rotation badge and next user (never 'on call now') when a backup exists", async () => {
    const alice: User = makeUser(ALICE_ID, "Alice Chen", "alice@example.com");
    const bob: User = makeUser(BOB_ID, "Bob Patel", "bob@example.com");
    let sawPageNextInRotationSelect: boolean = false;

    getListMock.mockImplementation(async (params: any): Promise<any> => {
      if (params.modelType === OnCallDutyPolicyEscalationRule) {
        return list([makeRule({ id: RULE_ONE, order: 1, wait: 10 })]);
      }

      if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
        sawPageNextInRotationSelect = Boolean(
          params.select?.pageNextInRotation,
        );
        return list([
          makeScheduleJoin({
            ruleId: RULE_ONE,
            scheduleId: PRIMARY_SCHEDULE,
            name: "Primary",
            pageNextInRotation: true,
          }),
        ]);
      }

      if (params.modelType === OnCallDutyPolicySchedule) {
        const schedule: OnCallDutyPolicySchedule =
          new OnCallDutyPolicySchedule();
        schedule._id = PRIMARY_SCHEDULE;
        schedule.currentUserIdOnRoster = new ObjectID(ALICE_ID);
        schedule.currentUserOnRoster = alice;
        schedule.nextUserIdOnRoster = new ObjectID(BOB_ID);
        schedule.nextUserOnRoster = bob;
        return list([schedule]);
      }

      if (params.modelType === OnCallDutyPolicyScheduleLayerUser) {
        return list([
          makeLayerUser(PRIMARY_SCHEDULE, LAYER_ID, ALICE_ID),
          makeLayerUser(PRIMARY_SCHEDULE, LAYER_ID, BOB_ID),
        ]);
      }

      return list([]);
    });

    getItemMock.mockResolvedValue({
      repeatPolicyIfNoOneAcknowledges: false,
      repeatPolicyIfNoOneAcknowledgesNoOfTimes: 0,
    } as never);

    render(
      <OnCallPolicySummary
        onCallDutyPolicyId={POLICY_ID}
        projectId={PROJECT_ID}
      />,
    );

    await screen.findByTestId("policy-summary-escalation-chain");
    expect(sawPageNextInRotationSelect).toBe(true);

    const step: HTMLElement = screen.getByTestId(
      "policy-summary-escalation-step",
    );
    expect(
      within(step).getByTestId("policy-summary-schedule-next-in-rotation"),
    ).toHaveTextContent("Next in rotation");
    expect(
      within(step).getByTestId("policy-summary-schedule-next-user"),
    ).toHaveTextContent("Bob Patel");
    expect(
      within(step).queryByTestId("policy-summary-schedule-on-call"),
    ).toBeNull();
    expect(
      within(step).queryByTestId("policy-summary-schedule-no-one-next"),
    ).toBeNull();
    expect(document.body).not.toHaveTextContent("would still notify no one");
  });

  test("warns 'No one next' and flags uncovered level when nobody is next in rotation", async () => {
    const alice: User = makeUser(ALICE_ID, "Alice Chen", "alice@example.com");

    getListMock.mockImplementation(async (params: any): Promise<any> => {
      if (params.modelType === OnCallDutyPolicyEscalationRule) {
        return list([makeRule({ id: RULE_ONE, order: 1, wait: 10 })]);
      }

      if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
        return list([
          makeScheduleJoin({
            ruleId: RULE_ONE,
            scheduleId: PRIMARY_SCHEDULE,
            name: "Solo rotation",
            pageNextInRotation: true,
          }),
        ]);
      }

      if (params.modelType === OnCallDutyPolicySchedule) {
        const schedule: OnCallDutyPolicySchedule =
          new OnCallDutyPolicySchedule();
        schedule._id = PRIMARY_SCHEDULE;
        schedule.currentUserIdOnRoster = new ObjectID(ALICE_ID);
        schedule.currentUserOnRoster = alice;
        schedule.nextUserIdOnRoster = new ObjectID(ALICE_ID);
        schedule.nextUserOnRoster = alice;
        return list([schedule]);
      }

      if (params.modelType === OnCallDutyPolicyScheduleLayerUser) {
        return list([makeLayerUser(PRIMARY_SCHEDULE, LAYER_ID, ALICE_ID)]);
      }

      return list([]);
    });

    getItemMock.mockResolvedValue({
      repeatPolicyIfNoOneAcknowledges: false,
      repeatPolicyIfNoOneAcknowledgesNoOfTimes: 0,
    } as never);

    render(
      <OnCallPolicySummary
        onCallDutyPolicyId={POLICY_ID}
        projectId={PROJECT_ID}
      />,
    );

    await screen.findByTestId("policy-summary-escalation-chain");

    const step: HTMLElement = screen.getByTestId(
      "policy-summary-escalation-step",
    );
    expect(
      within(step).getByTestId("policy-summary-schedule-next-in-rotation"),
    ).toHaveTextContent("Next in rotation");
    expect(
      within(step).getByTestId("policy-summary-schedule-no-one-next"),
    ).toHaveTextContent("No one next");
    expect(
      within(step).queryByTestId("policy-summary-schedule-next-user"),
    ).toBeNull();
    expect(
      within(step).queryByTestId("policy-summary-schedule-on-call"),
    ).toBeNull();
    expect(document.body).toHaveTextContent("would still notify no one");
  });

  test("keeps both current on-call and Next in rotation when one step references the same schedule twice", async () => {
    const alice: User = makeUser(ALICE_ID, "Alice Chen", "alice@example.com");
    const bob: User = makeUser(BOB_ID, "Bob Patel", "bob@example.com");

    getListMock.mockImplementation(async (params: any): Promise<any> => {
      if (params.modelType === OnCallDutyPolicyEscalationRule) {
        return list([makeRule({ id: RULE_ONE, order: 1, wait: 10 })]);
      }

      if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
        return list([
          makeScheduleJoin({
            ruleId: RULE_ONE,
            scheduleId: PRIMARY_SCHEDULE,
            name: "Primary",
            pageNextInRotation: false,
          }),
          makeScheduleJoin({
            ruleId: RULE_ONE,
            scheduleId: PRIMARY_SCHEDULE,
            name: "Primary",
            pageNextInRotation: true,
          }),
        ]);
      }

      if (params.modelType === OnCallDutyPolicySchedule) {
        const schedule: OnCallDutyPolicySchedule =
          new OnCallDutyPolicySchedule();
        schedule._id = PRIMARY_SCHEDULE;
        schedule.currentUserIdOnRoster = new ObjectID(ALICE_ID);
        schedule.currentUserOnRoster = alice;
        schedule.nextUserIdOnRoster = new ObjectID(BOB_ID);
        schedule.nextUserOnRoster = bob;
        return list([schedule]);
      }

      if (params.modelType === OnCallDutyPolicyScheduleLayerUser) {
        return list([
          makeLayerUser(PRIMARY_SCHEDULE, LAYER_ID, ALICE_ID),
          makeLayerUser(PRIMARY_SCHEDULE, LAYER_ID, BOB_ID),
        ]);
      }

      return list([]);
    });

    getItemMock.mockResolvedValue({
      repeatPolicyIfNoOneAcknowledges: false,
      repeatPolicyIfNoOneAcknowledgesNoOfTimes: 0,
    } as never);

    render(
      <OnCallPolicySummary
        onCallDutyPolicyId={POLICY_ID}
        projectId={PROJECT_ID}
      />,
    );

    await screen.findByTestId("policy-summary-escalation-chain");

    const step: HTMLElement = screen.getByTestId(
      "policy-summary-escalation-step",
    );
    const pills: Array<HTMLElement> = within(step).getAllByTestId(
      "policy-summary-schedule-pill",
    );
    expect(pills).toHaveLength(2);
    expect(
      within(step).getByTestId("policy-summary-schedule-on-call"),
    ).toHaveTextContent("Alice Chen on call now");
    expect(
      within(step).getByTestId("policy-summary-schedule-next-in-rotation"),
    ).toHaveTextContent("Next in rotation");
    expect(
      within(step).getByTestId("policy-summary-schedule-next-user"),
    ).toHaveTextContent("Bob Patel");
    expect(screen.getByTestId("policy-summary-narrative")).toHaveTextContent(
      "2 responders",
    );
  });
});
