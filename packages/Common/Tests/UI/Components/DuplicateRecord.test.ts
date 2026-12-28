import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import ServedRecords, {
  ServedAction,
  ServedRecord,
} from "../../Helpers/ServedRecords";

/*
 * What Duplicate makes of a record: the engine that copies it by its plan
 * (DuplicateRecord), on records kept as the API keeps them (ServedRecords).
 */

let mockPermissions: Array<Permission> = [];

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<Permission> => {
        return mockPermissions;
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<Permission> } => {
        return { globalPermissions: mockPermissions };
      },
    },
  };
});

let mockServer: ServedRecords = new ServedRecords();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (request: never): unknown => {
        return mockServer.getItem(request);
      },
      getList: (request: never): unknown => {
        return mockServer.getList(request);
      },
      create: (request: never): unknown => {
        return mockServer.create(request);
      },
      updateById: (request: never): unknown => {
        return mockServer.updateById(request);
      },
      deleteItem: (request: never): unknown => {
        return mockServer.deleteItem(request);
      },
    },
  };
});

import BaseModel, {
  DatabaseBaseModelType,
} from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Label from "../../../Models/DatabaseModels/Label";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyEscalationRuleUser from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleUser";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageGroup from "../../../Models/DatabaseModels/StatusPageGroup";
import StatusPageMonitorRule from "../../../Models/DatabaseModels/StatusPageMonitorRule";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import NotNull from "../../../Types/BaseDatabase/NotNull";
import Dictionary from "../../../Types/Dictionary";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import {
  DuplicatePart,
  DuplicatePlan,
} from "../../../UI/Components/DuplicateModel/DuplicatePlan";
import {
  duplicateRecord,
  DuplicateStoppedError,
} from "../../../UI/Components/DuplicateModel/DuplicateRecord";
import PermissionGate from "../../../UI/Utils/PermissionGate";

const RULES: DuplicatePart = {
  modelType: OnCallDutyPolicyEscalationRule,
  recordColumn: "onCallDutyPolicyId",
};

const PEOPLE_OF_RULES: DuplicatePart = {
  modelType: OnCallDutyPolicyEscalationRuleUser,
  recordColumn: "onCallDutyPolicyId",
};

const POLICY_PLAN: DuplicatePlan<OnCallDutyPolicy> = {
  modelType: OnCallDutyPolicy,
  description: "The copy pages the same people.",
  fields: [],
  leftOut: ["repeatPolicyIfNoOneAcknowledges"],
  parts: [RULES, PEOPLE_OF_RULES],
};

const PAGE_PLAN: DuplicatePlan<StatusPage> = {
  modelType: StatusPage,
  description: "The copy shows the same resources.",
  fields: [],
  leftOut: [],
  parts: [
    { modelType: StatusPageGroup, recordColumn: "statusPageId" },
    { modelType: StatusPageMonitorRule, recordColumn: "statusPageId" },
    {
      modelType: StatusPageResource,
      recordColumn: "statusPageId",
      query: { statusPageMonitorRuleId: new NotNull() },
      addedByItself: { knownBy: ["statusPageMonitorRuleId", "monitorId"] },
    },
  ],
};

const PERSON_ONE: string = "a1a1a1a1-0000-4000-8000-000000000001";
const PERSON_TWO: string = "a1a1a1a1-0000-4000-8000-000000000002";
const WEBSITE: string = "b1b1b1b1-0000-4000-8000-000000000001";
const CHECKOUT: string = "b1b1b1b1-0000-4000-8000-000000000002";

// A policy of two rules: the first pages one person, the second another.
function addPolicy(): ObjectID {
  const policyId: ObjectID = mockServer.add(OnCallDutyPolicy, {
    name: "Shop",
    description: "Pages whoever keeps the shop open.",
    repeatPolicyIfNoOneAcknowledges: true,
  });

  for (const [index, [name, userId]] of [
    ["First line", PERSON_ONE],
    ["Second line", PERSON_TWO],
  ].entries()) {
    const ruleId: ObjectID = mockServer.add(OnCallDutyPolicyEscalationRule, {
      name,
      order: index + 1,
      escalateAfterInMinutes: 10 * (index + 1),
      onCallDutyPolicyId: policyId,
    });

    mockServer.add(OnCallDutyPolicyEscalationRuleUser, {
      userId,
      onCallDutyPolicyId: policyId,
      onCallDutyPolicyEscalationRuleId: ruleId,
    });
  }

  return policyId;
}

// The records of a kind that belong to a record.
function of(
  modelType: DatabaseBaseModelType,
  recordColumn: string,
  recordId: ObjectID,
): Array<Dictionary<unknown>> {
  return mockServer
    .of(modelType)
    .filter((values: Dictionary<unknown>): boolean => {
      return String(values[recordColumn]) === recordId.toString();
    });
}

function refuseTo(
  action: ServedAction,
  modelType: DatabaseBaseModelType,
  message: string,
): void {
  const refusedBefore: ServedRecords["refuse"] = mockServer.refuse;

  mockServer.refuse = (
    asked: ServedAction,
    askedOf: DatabaseBaseModelType,
    values: Dictionary<unknown>,
  ): void => {
    refusedBefore(asked, askedOf, values);

    if (asked === action && askedOf === modelType) {
      throw new Error(message);
    }
  };
}

async function getThrown(promise: Promise<unknown>): Promise<unknown> {
  try {
    await promise;
  } catch (thrown) {
    return thrown;
  }

  throw new Error("Nothing was thrown.");
}

beforeEach(() => {
  mockServer = new ServedRecords();
  mockPermissions = [Permission.ProjectOwner];
  PermissionGate.clearPermissionPropsCache();
});

describe("the copy of a record", () => {
  test("has the original's settings but those left out, and what the dialog asked", async () => {
    const policyId: ObjectID = addPolicy();

    const copy: OnCallDutyPolicy = await duplicateRecord<OnCallDutyPolicy>({
      plan: POLICY_PLAN,
      recordId: policyId,
      answers: { name: "Shop 2" },
    });

    expect(copy.id?.toString()).not.toBe(policyId.toString());

    const made: Dictionary<unknown> = mockServer.byId(copy.id!)!;

    expect(made["name"]).toBe("Shop 2");
    expect(made["description"]).toBe("Pages whoever keeps the shop open.");
    expect(made["repeatPolicyIfNoOneAcknowledges"]).toBeUndefined();
  });

  test("leaves the original as it was", async () => {
    const policyId: ObjectID = addPolicy();
    const before: string = JSON.stringify(mockServer.records);

    await duplicateRecord<OnCallDutyPolicy>({
      plan: POLICY_PLAN,
      recordId: policyId,
      answers: { name: "Shop 2" },
    });

    expect(JSON.stringify(mockServer.records.slice(0, 5))).toBe(before);
  });

  test("has parts of its own, which name one another as the original's do", async () => {
    const policyId: ObjectID = addPolicy();

    const copy: OnCallDutyPolicy = await duplicateRecord<OnCallDutyPolicy>({
      plan: POLICY_PLAN,
      recordId: policyId,
      answers: { name: "Shop 2" },
    });

    const rules: Array<Dictionary<unknown>> = of(
      OnCallDutyPolicyEscalationRule,
      "onCallDutyPolicyId",
      copy.id!,
    );

    expect(
      rules.map((rule: Dictionary<unknown>): Array<unknown> => {
        return [rule["name"], rule["order"], rule["escalateAfterInMinutes"]];
      }),
    ).toEqual([
      ["First line", 1, 10],
      ["Second line", 2, 20],
    ]);

    const people: Array<Dictionary<unknown>> = of(
      OnCallDutyPolicyEscalationRuleUser,
      "onCallDutyPolicyId",
      copy.id!,
    );

    expect(
      people.map((person: Dictionary<unknown>): Array<string> => {
        return [
          String(person["userId"]),
          String(person["onCallDutyPolicyEscalationRuleId"]),
        ];
      }),
    ).toEqual([
      [PERSON_ONE, String(rules[0]!["_id"])],
      [PERSON_TWO, String(rules[1]!["_id"])],
    ]);
  });

  test("has every record of a part, past the first page of them", async () => {
    const policyId: ObjectID = mockServer.add(OnCallDutyPolicy, {
      name: "Shop",
    });
    const names: Array<string> = ["One", "Two", "Three", "Four", "Five"];

    for (const [index, name] of names.entries()) {
      mockServer.add(OnCallDutyPolicyEscalationRule, {
        name,
        order: index + 1,
        onCallDutyPolicyId: policyId,
      });
    }

    mockServer.pageSize = 2;

    const copy: OnCallDutyPolicy = await duplicateRecord<OnCallDutyPolicy>({
      plan: POLICY_PLAN,
      recordId: policyId,
      answers: { name: "Shop 2" },
    });

    expect(
      of(OnCallDutyPolicyEscalationRule, "onCallDutyPolicyId", copy.id!).map(
        (rule: Dictionary<unknown>): unknown => {
          return rule["name"];
        },
      ),
    ).toEqual(names);
  });

  test("goes without a label that was archived, and keeps the others", async () => {
    const policyId: ObjectID = mockServer.add(OnCallDutyPolicy, {
      name: "Shop",
      labels: [
        { _id: PERSON_ONE, isArchived: false },
        { _id: PERSON_TWO, isArchived: true },
      ],
    });

    const copy: OnCallDutyPolicy = await duplicateRecord<OnCallDutyPolicy>({
      plan: POLICY_PLAN,
      recordId: policyId,
      answers: { name: "Shop 2" },
    });

    expect(
      (mockServer.byId(copy.id!)!["labels"] as Array<Label>).map(
        (label: Label): string | undefined => {
          return label._id;
        },
      ),
    ).toEqual([PERSON_ONE]);
  });

  test("is changed by its plan before it is saved, which sees the original and the answers", async () => {
    const policyId: ObjectID = addPolicy();

    const copy: OnCallDutyPolicy = await duplicateRecord<OnCallDutyPolicy>({
      plan: {
        ...POLICY_PLAN,
        parts: [],
        alsoRead: ["repeatPolicyIfNoOneAcknowledges"],
        prepareCopy: (
          prepared: OnCallDutyPolicy,
          original: OnCallDutyPolicy,
        ): void => {
          prepared.description = [
            prepared.name,
            original.name,
            original.repeatPolicyIfNoOneAcknowledges,
          ].join(", ");
        },
      },
      recordId: policyId,
      answers: { name: "Shop 2" },
    });

    const made: Dictionary<unknown> = mockServer.byId(copy.id!)!;

    expect(made["description"]).toBe("Shop 2, Shop, true");
    // Read for the plan alone: it is still left out of the copy.
    expect(made["repeatPolicyIfNoOneAcknowledges"]).toBeUndefined();
  });

  test("is created with what its plan tells the server beside the settings", async () => {
    const policyId: ObjectID = addPolicy();

    await duplicateRecord<OnCallDutyPolicy>({
      plan: {
        ...POLICY_PLAN,
        parts: [RULES],
        getMiscDataProps: async (original: OnCallDutyPolicy) => {
          return { copyOf: original.id!.toString() };
        },
      },
      recordId: policyId,
      answers: { name: "Shop 2" },
    });

    // Said of the record alone, not of its parts.
    expect(mockServer.miscDataProps).toEqual([
      { copyOf: policyId.toString() },
      undefined,
      undefined,
    ]);
  });
});

describe("records that are in one another", () => {
  test("are added after the one they are in, and are in the copy's", async () => {
    const pageId: ObjectID = mockServer.add(StatusPage, { name: "Shop" });
    // The group inside is older than the one it was put in later.
    const insideId: ObjectID = mockServer.add(StatusPageGroup, {
      name: "Tills",
      statusPageId: pageId,
    });
    const outsideId: ObjectID = mockServer.add(StatusPageGroup, {
      name: "Berlin",
      statusPageId: pageId,
    });
    mockServer.byId(insideId)!["parentStatusPageGroupId"] = outsideId;

    const copy: StatusPage = await duplicateRecord<StatusPage>({
      plan: PAGE_PLAN,
      recordId: pageId,
      answers: { name: "Shop 2" },
    });

    const groups: Array<Dictionary<unknown>> = of(
      StatusPageGroup,
      "statusPageId",
      copy.id!,
    );

    expect(
      groups.map((group: Dictionary<unknown>): unknown => {
        return group["name"];
      }),
    ).toEqual(["Berlin", "Tills"]);
    expect(String(groups[1]!["parentStatusPageGroupId"])).toBe(
      groups[0]!["_id"],
    );
  });

  test("that name each other in a ring are still added once each", async () => {
    const pageId: ObjectID = mockServer.add(StatusPage, { name: "Shop" });
    const firstId: ObjectID = mockServer.add(StatusPageGroup, {
      name: "Berlin",
      statusPageId: pageId,
    });
    const secondId: ObjectID = mockServer.add(StatusPageGroup, {
      name: "Tills",
      statusPageId: pageId,
      parentStatusPageGroupId: firstId,
    });
    mockServer.byId(firstId)!["parentStatusPageGroupId"] = secondId;

    const copy: StatusPage = await duplicateRecord<StatusPage>({
      plan: PAGE_PLAN,
      recordId: pageId,
      answers: { name: "Shop 2" },
    });

    expect(of(StatusPageGroup, "statusPageId", copy.id!)).toHaveLength(2);
  });
});

describe("records OneUptime adds to the copy by itself", () => {
  // A rule puts the monitors it matches on its page, under their own names.
  function addPageWithRule(): ObjectID {
    mockServer.onCreated = (record: ServedRecord): void => {
      if (record.modelType === StatusPageMonitorRule) {
        mockServer.add(StatusPageResource, {
          displayName: "website",
          monitorId: WEBSITE,
          statusPageId: record.values["statusPageId"],
          statusPageMonitorRuleId: record.values["_id"],
        });
      }
    };

    const pageId: ObjectID = mockServer.add(StatusPage, { name: "Shop" });
    const groupId: ObjectID = mockServer.add(StatusPageGroup, {
      name: "Berlin",
      statusPageId: pageId,
    });
    const ruleId: ObjectID = mockServer.add(StatusPageMonitorRule, {
      name: "Shop monitors",
      statusPageId: pageId,
    });

    mockServer.add(StatusPageResource, {
      displayName: "Our Website",
      monitorId: WEBSITE,
      order: 4,
      statusPageId: pageId,
      statusPageGroupId: groupId,
      statusPageMonitorRuleId: ruleId,
    });

    return pageId;
  }

  test("are given the original's settings, and are not added a second time", async () => {
    const pageId: ObjectID = addPageWithRule();

    const copy: StatusPage = await duplicateRecord<StatusPage>({
      plan: PAGE_PLAN,
      recordId: pageId,
      answers: { name: "Shop 2" },
    });

    const resources: Array<Dictionary<unknown>> = of(
      StatusPageResource,
      "statusPageId",
      copy.id!,
    );

    expect(resources).toHaveLength(1);
    expect(resources[0]!["displayName"]).toBe("Our Website");
    expect(resources[0]!["order"]).toBe(4);
    expect(String(resources[0]!["statusPageGroupId"])).toBe(
      of(StatusPageGroup, "statusPageId", copy.id!)[0]!["_id"],
    );
    // Still the copy's rule's: the rule takes it off again.
    expect(String(resources[0]!["statusPageMonitorRuleId"])).toBe(
      of(StatusPageMonitorRule, "statusPageId", copy.id!)[0]!["_id"],
    );
  });

  test("are added when it has not added them", async () => {
    const pageId: ObjectID = addPageWithRule();

    mockServer.add(StatusPageResource, {
      displayName: "Checkout",
      monitorId: CHECKOUT,
      statusPageId: pageId,
      statusPageMonitorRuleId: String(
        mockServer.of(StatusPageMonitorRule)[0]!["_id"],
      ),
    });

    const copy: StatusPage = await duplicateRecord<StatusPage>({
      plan: PAGE_PLAN,
      recordId: pageId,
      answers: { name: "Shop 2" },
    });

    expect(
      of(StatusPageResource, "statusPageId", copy.id!).map(
        (resource: Dictionary<unknown>): unknown => {
          return resource["displayName"];
        },
      ),
    ).toEqual(["Our Website", "Checkout"]);
  });
});

describe("a copy that cannot be made whole", () => {
  test("is not begun when the original is gone", async () => {
    const thrown: unknown = await getThrown(
      duplicateRecord<OnCallDutyPolicy>({
        plan: POLICY_PLAN,
        recordId: ObjectID.generate(),
        answers: { name: "Shop 2" },
      }),
    );

    expect((thrown as Error).message).toBe(
      "On-Call Policy not found. It may have been deleted.",
    );
    expect(mockServer.writes).toEqual([]);
  });

  test("is not begun by a person who may not add one of its parts", async () => {
    const policyId: ObjectID = addPolicy();
    mockPermissions = [
      Permission.CreateProjectOnCallDutyPolicy,
      Permission.ReadProjectOnCallDutyPolicy,
    ];
    PermissionGate.clearPermissionPropsCache();

    const thrown: unknown = await getThrown(
      duplicateRecord<OnCallDutyPolicy>({
        plan: POLICY_PLAN,
        recordId: policyId,
        answers: { name: "Shop 2" },
      }),
    );

    expect((thrown as Error).message).toMatch(/escalation rule/i);
    expect(mockServer.writes).toEqual([]);
  });

  test("is made for that person when the original has none of them", async () => {
    const policyId: ObjectID = mockServer.add(OnCallDutyPolicy, {
      name: "Shop",
    });
    mockPermissions = [
      Permission.CreateProjectOnCallDutyPolicy,
      Permission.ReadProjectOnCallDutyPolicy,
    ];
    PermissionGate.clearPermissionPropsCache();

    await duplicateRecord<OnCallDutyPolicy>({
      plan: POLICY_PLAN,
      recordId: policyId,
      answers: { name: "Shop 2" },
    });

    expect(mockServer.of(OnCallDutyPolicy)).toHaveLength(2);
  });

  test("is not begun when what it needs cannot be read", async () => {
    const policyId: ObjectID = addPolicy();
    const getList: ServedRecords["getList"] =
      mockServer.getList.bind(mockServer);

    mockServer.getList = async (
      request: Parameters<ServedRecords["getList"]>[0],
    ): ReturnType<ServedRecords["getList"]> => {
      if (request.modelType === OnCallDutyPolicyEscalationRuleUser) {
        throw new Error("The network is down.");
      }

      return getList(request);
    };

    const thrown: unknown = await getThrown(
      duplicateRecord<OnCallDutyPolicy>({
        plan: POLICY_PLAN,
        recordId: policyId,
        answers: { name: "Shop 2" },
      }),
    );

    expect((thrown as Error).message).toBe("The network is down.");
    expect(mockServer.writes).toEqual([]);
  });

  test("is said to be refused when the server makes none", async () => {
    const policyId: ObjectID = addPolicy();
    mockServer.create = async (): Promise<{ data: BaseModel }> => {
      return { data: new OnCallDutyPolicy() };
    };

    const thrown: unknown = await getThrown(
      duplicateRecord<OnCallDutyPolicy>({
        plan: POLICY_PLAN,
        recordId: policyId,
        answers: { name: "Shop 2" },
      }),
    );

    expect((thrown as Error).message).toBe("Could not create On-Call Policy.");
  });

  test("is taken away again when a part is refused, and what was refused is said", async () => {
    const policyId: ObjectID = addPolicy();
    const before: string = JSON.stringify(mockServer.records);
    refuseTo("create", OnCallDutyPolicyEscalationRuleUser, "Not in a team.");

    const thrown: unknown = await getThrown(
      duplicateRecord<OnCallDutyPolicy>({
        plan: POLICY_PLAN,
        recordId: policyId,
        answers: { name: "Shop 2" },
      }),
    );

    expect(thrown).toBeInstanceOf(DuplicateStoppedError);

    const stopped: DuplicateStoppedError = thrown as DuplicateStoppedError;

    expect(stopped.partName).toBe(
      new OnCallDutyPolicyEscalationRuleUser().pluralName,
    );
    expect((stopped.reason as Error).message).toBe("Not in a team.");
    expect(stopped.unfinishedCopy).toBeNull();
    // The original is all there is, whole.
    expect(JSON.stringify(mockServer.records)).toBe(before);
  });

  test("is handed back when it cannot be taken away either", async () => {
    const policyId: ObjectID = addPolicy();
    refuseTo("create", OnCallDutyPolicyEscalationRuleUser, "Not in a team.");
    refuseTo("delete", OnCallDutyPolicy, "The network is down.");

    const thrown: unknown = await getThrown(
      duplicateRecord<OnCallDutyPolicy>({
        plan: POLICY_PLAN,
        recordId: policyId,
        answers: { name: "Shop 2" },
      }),
    );

    const stopped: DuplicateStoppedError = thrown as DuplicateStoppedError;

    // Why the copy is not whole, and not why it is still there.
    expect((stopped.reason as Error).message).toBe("Not in a team.");
    expect((stopped.unfinishedCopy as OnCallDutyPolicy).name).toBe("Shop 2");
  });

  test("is taken away when the settings of what was added by itself are refused", async () => {
    mockServer.onCreated = (record: ServedRecord): void => {
      if (record.modelType === StatusPageMonitorRule) {
        mockServer.add(StatusPageResource, {
          displayName: "website",
          monitorId: WEBSITE,
          statusPageId: record.values["statusPageId"],
          statusPageMonitorRuleId: record.values["_id"],
        });
      }
    };

    const pageId: ObjectID = mockServer.add(StatusPage, { name: "Shop" });
    const ruleId: ObjectID = mockServer.add(StatusPageMonitorRule, {
      name: "Shop monitors",
      statusPageId: pageId,
    });
    mockServer.add(StatusPageResource, {
      displayName: "Our Website",
      monitorId: WEBSITE,
      statusPageId: pageId,
      statusPageMonitorRuleId: ruleId,
    });
    refuseTo("update", StatusPageResource, "Not now.");

    const thrown: unknown = await getThrown(
      duplicateRecord<StatusPage>({
        plan: PAGE_PLAN,
        recordId: pageId,
        answers: { name: "Shop 2" },
      }),
    );

    expect(thrown).toBeInstanceOf(DuplicateStoppedError);
    expect(mockServer.of(StatusPage)).toHaveLength(1);
    expect(mockServer.of(StatusPageResource)).toHaveLength(1);
  });
});
