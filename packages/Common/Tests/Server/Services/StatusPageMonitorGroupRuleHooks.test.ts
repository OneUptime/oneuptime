import Label from "../../../Models/DatabaseModels/Label";
import MonitorGroup from "../../../Models/DatabaseModels/MonitorGroup";
import StatusPageGroup from "../../../Models/DatabaseModels/StatusPageGroup";
import StatusPageMonitorGroupRule from "../../../Models/DatabaseModels/StatusPageMonitorGroupRule";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import LabelService from "../../../Server/Services/LabelService";
import MonitorGroupService from "../../../Server/Services/MonitorGroupService";
import ServiceLevelObjectiveMonitorRuleEngineService from "../../../Server/Services/ServiceLevelObjectiveMonitorRuleEngineService";
import ServiceLevelObjectiveMonitorRuleService from "../../../Server/Services/ServiceLevelObjectiveMonitorRuleService";
import StatusPageGroupService from "../../../Server/Services/StatusPageGroupService";
import StatusPageMonitorGroupRuleEngineService, {
  StatusPageMonitorGroupRuleSyncResult,
} from "../../../Server/Services/StatusPageMonitorGroupRuleEngineService";
import StatusPageMonitorGroupRuleService, {
  Service as StatusPageMonitorGroupRuleServiceClass,
} from "../../../Server/Services/StatusPageMonitorGroupRuleService";
import StatusPageMonitorRuleEngineService from "../../../Server/Services/StatusPageMonitorRuleEngineService";
import StatusPageMonitorRuleService from "../../../Server/Services/StatusPageMonitorRuleService";
import StatusPageResourceService from "../../../Server/Services/StatusPageResourceService";
import ProjectScopedReferenceValidator from "../../../Server/Utils/Database/ProjectScopedReferenceValidator";
import PermissionRowsOfDeletedLabels from "../../../Server/Utils/Permission/PermissionRowsOfDeletedLabels";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import {
  OnCreate,
  OnDelete,
  OnUpdate,
} from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import BadDataException from "../../../Types/Exception/BadDataException";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import ObjectID from "../../../Types/ObjectID";
import {
  RULE_CRITERIA_SCHEMA_VERSION,
  RuleCriteriaOperator,
} from "../../../Types/Rules/RuleCriteria";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import {
  stubRowsCallerMayDeleteLikeFindBy,
  stubRowsCallerMayWriteLikeFindBy,
} from "../TestingUtils/RowsCallerMayWrite";

/*
 * Contract under test - the places that have to notice a status page monitor
 * group rule (#13167) went stale, and the guardrails on writing one:
 *
 *   - MonitorGroupService, when a monitor group is created, and when its
 *     name or labels change: both can pull it onto a page or push it off one.
 *   - LabelService, when a label a rule names is deleted.
 *   - StatusPageMonitorGroupRuleService itself, on create, update and delete.
 *
 * Every sync is best-effort: it never fails the write that triggered it.
 */

beforeEach(() => {
  stubRowsCallerMayWriteLikeFindBy(
    StatusPageMonitorGroupRuleService,
    jest.spyOn(StatusPageMonitorGroupRuleService, "findBy"),
  );
  stubRowsCallerMayDeleteLikeFindBy(
    StatusPageMonitorGroupRuleService,
    jest.spyOn(StatusPageMonitorGroupRuleService, "findBy"),
  );
});

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const OTHER_STATUS_PAGE_ID: ObjectID = new ObjectID(
  "34343434-3434-4434-8434-343434343434",
);
const GROUP_ID: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");
const MONITOR_GROUP_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const OTHER_MONITOR_GROUP_ID: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
);
const LABEL_ID: ObjectID = new ObjectID("dddddddd-dddd-4ddd-8ddd-dddddddddddd");
const RULE_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const OTHER_RULE_ID: ObjectID = new ObjectID(
  "1a1a1a1a-1a1a-4a1a-8a1a-1a1a1a1a1a1a",
);

// Calls a protected hook without widening the service's public surface.
function callHook(
  service: unknown,
  name: string,
  ...args: Array<unknown>
): Promise<unknown> {
  const hooks: Record<
    string,
    (...hookArgs: Array<unknown>) => Promise<unknown>
  > = service as Record<
    string,
    (...hookArgs: Array<unknown>) => Promise<unknown>
  >;

  return hooks[name]!.apply(service, args);
}

function ruleCreate(
  data: Record<string, unknown>,
): CreateBy<StatusPageMonitorGroupRule> {
  return {
    data: data,
    props: { isRoot: true, tenantId: PROJECT_ID },
  } as unknown as CreateBy<StatusPageMonitorGroupRule>;
}

function ruleUpdate(
  data: Record<string, unknown>,
): UpdateBy<StatusPageMonitorGroupRule> {
  return {
    query: { _id: RULE_ID.toString() },
    data: data,
    props: { isRoot: true, tenantId: PROJECT_ID },
    limit: 1,
    skip: 0,
  } as unknown as UpdateBy<StatusPageMonitorGroupRule>;
}

function monitorGroupUpdate(
  data: Record<string, unknown>,
): OnUpdate<MonitorGroup> {
  return {
    updateBy: {
      query: { _id: MONITOR_GROUP_ID.toString() },
      data: data,
      props: { isRoot: true, tenantId: PROJECT_ID },
      limit: 1,
      skip: 0,
    } as unknown as UpdateBy<MonitorGroup>,
    carryForward: null,
  };
}

function fakeLabelRow(id: ObjectID): Label {
  return { id: id, _id: id.toString(), name: "Team" } as unknown as Label;
}

function fakeRuleRow(
  id: ObjectID,
  fields?: Record<string, unknown>,
): StatusPageMonitorGroupRule {
  return {
    id: id,
    _id: id.toString(),
    projectId: PROJECT_ID,
    statusPageId: STATUS_PAGE_ID,
    ...(fields || {}),
  } as unknown as StatusPageMonitorGroupRule;
}

function emptySyncResult(): StatusPageMonitorGroupRuleSyncResult {
  return {
    monitorGroupIdsAdded: [],
    statusPageResourceIdsRemoved: [],
    statusPageResourceIdsUpdated: [],
    monitorGroupIdsReleased: [],
  };
}

describe("StatusPageMonitorGroupRuleService.assertHasMatchCriteria", () => {
  it("refuses a rule with no condition, and names .* as the way to match everything", () => {
    expect(() => {
      StatusPageMonitorGroupRuleServiceClass.assertHasMatchCriteria({
        monitorGroupLabelCount: 0,
      });
    }).toThrow(/\.\*/);
  });

  it("accepts labels alone, or a name pattern alone", () => {
    expect(() => {
      StatusPageMonitorGroupRuleServiceClass.assertHasMatchCriteria({
        monitorGroupLabelCount: 1,
      });
    }).not.toThrow();
    expect(() => {
      StatusPageMonitorGroupRuleServiceClass.assertHasMatchCriteria({
        monitorGroupLabelCount: 0,
        monitorGroupNamePattern: "^team-",
      });
    }).not.toThrow();
  });

  it("accepts configured conditions, and refuses an empty set of them", () => {
    expect(() => {
      StatusPageMonitorGroupRuleServiceClass.assertHasMatchCriteria({
        monitorGroupLabelCount: 0,
        criteria: {
          schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
          filterCondition: FilterCondition.All,
          filters: [
            {
              field: "monitorGroupNamePattern",
              operator: RuleCriteriaOperator.Contains,
              value: "team",
            },
          ],
        },
      });
    }).not.toThrow();
    expect(() => {
      StatusPageMonitorGroupRuleServiceClass.assertHasMatchCriteria({
        monitorGroupLabelCount: 1,
        criteria: {
          schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
          filterCondition: FilterCondition.All,
          filters: [],
        },
      });
    }).toThrow(BadDataException);
  });
});

describe("StatusPageMonitorGroupRuleService.onBeforeCreate", () => {
  let validatorSpy: ReturnType<typeof jest.spyOn>;
  let groupFindOneByIdSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    validatorSpy = jest
      .spyOn(
        ProjectScopedReferenceValidator,
        "validateReferencesBelongToProject",
      )
      .mockResolvedValue(undefined);
    groupFindOneByIdSpy = jest
      .spyOn(StatusPageGroupService, "findOneById")
      .mockResolvedValue(null);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("refuses a rule with no match criteria rather than claiming every monitor group", async () => {
    await expect(
      callHook(
        StatusPageMonitorGroupRuleService,
        "onBeforeCreate",
        ruleCreate({ statusPageId: STATUS_PAGE_ID, name: "Everything" }),
      ),
    ).rejects.toThrow(BadDataException);
  });

  it("requires a status page", async () => {
    await expect(
      callHook(
        StatusPageMonitorGroupRuleService,
        "onBeforeCreate",
        ruleCreate({ name: "Nowhere", monitorGroupNamePattern: ".*" }),
      ),
    ).rejects.toThrow(/Status Page ID is required/);
  });

  it("accepts a rule that only names labels", async () => {
    await expect(
      callHook(
        StatusPageMonitorGroupRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "Team",
          monitorGroupLabels: [fakeLabelRow(LABEL_ID)],
        }),
      ),
    ).resolves.toBeDefined();
  });

  it("rejects a name pattern that is neither a regex nor a wildcard, naming the monitor group", async () => {
    await expect(
      callHook(
        StatusPageMonitorGroupRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "Broken",
          monitorGroupNamePattern: "team-(01",
        }),
      ),
    ).rejects.toThrow(/Monitor Group Name Pattern.*monitor group/);
  });

  it("accepts a * wildcard", async () => {
    await expect(
      callHook(
        StatusPageMonitorGroupRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "Wildcard",
          monitorGroupNamePattern: "*team(*",
        }),
      ),
    ).resolves.toBeDefined();
  });

  it("checks the status page and the group against the caller's project", async () => {
    await callHook(
      StatusPageMonitorGroupRuleService,
      "onBeforeCreate",
      ruleCreate({
        statusPageId: STATUS_PAGE_ID,
        statusPageGroupId: GROUP_ID,
        name: "Team",
        monitorGroupNamePattern: ".*",
      }),
    );

    const call: {
      projectId: ObjectID;
      references: Array<{ modelName: string }>;
    } = validatorSpy.mock.calls[0]![0] as {
      projectId: ObjectID;
      references: Array<{ modelName: string }>;
    };

    expect(call.projectId).toEqual(PROJECT_ID);
    expect(
      call.references.map((reference: { modelName: string }) => {
        return reference.modelName;
      }),
    ).toEqual(["Status Page", "Status Page Group"]);
  });

  it("refuses a group that belongs to a different status page", async () => {
    groupFindOneByIdSpy.mockResolvedValue({
      id: GROUP_ID,
      _id: GROUP_ID.toString(),
      statusPageId: OTHER_STATUS_PAGE_ID,
    } as unknown as StatusPageGroup);

    await expect(
      callHook(
        StatusPageMonitorGroupRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          statusPageGroupId: GROUP_ID,
          name: "Wrong page",
          monitorGroupNamePattern: ".*",
        }),
      ),
    ).rejects.toThrow(/different status page/);
  });

  it("accepts a group on the rule's own status page", async () => {
    groupFindOneByIdSpy.mockResolvedValue({
      id: GROUP_ID,
      _id: GROUP_ID.toString(),
      statusPageId: STATUS_PAGE_ID,
    } as unknown as StatusPageGroup);

    await expect(
      callHook(
        StatusPageMonitorGroupRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          statusPageGroupId: GROUP_ID,
          name: "Right page",
          monitorGroupNamePattern: ".*",
        }),
      ),
    ).resolves.toBeDefined();
  });
});

describe("StatusPageMonitorGroupRuleService.onBeforeUpdate", () => {
  beforeEach(() => {
    jest
      .spyOn(
        ProjectScopedReferenceValidator,
        "validateReferencesBelongToProject",
      )
      .mockResolvedValue(undefined);
    jest.spyOn(StatusPageGroupService, "findOneById").mockResolvedValue(null);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("refuses an edit that strips the rule's last condition", async () => {
    jest
      .spyOn(StatusPageMonitorGroupRuleService, "findBy")
      .mockResolvedValue([
        fakeRuleRow(RULE_ID, { monitorGroupNamePattern: "^team-" }),
      ]);

    await expect(
      callHook(
        StatusPageMonitorGroupRuleService,
        "onBeforeUpdate",
        ruleUpdate({ monitorGroupNamePattern: "" }),
      ),
    ).rejects.toThrow(BadDataException);
  });

  it("allows clearing the name pattern when the stored labels still match", async () => {
    jest.spyOn(StatusPageMonitorGroupRuleService, "findBy").mockResolvedValue([
      fakeRuleRow(RULE_ID, {
        monitorGroupNamePattern: "^team-",
        monitorGroupLabels: [fakeLabelRow(LABEL_ID)],
      }),
    ]);

    await expect(
      callHook(
        StatusPageMonitorGroupRuleService,
        "onBeforeUpdate",
        ruleUpdate({ monitorGroupNamePattern: "" }),
      ),
    ).resolves.toBeDefined();
  });

  it("rejects an edit to an invalid name pattern", async () => {
    await expect(
      callHook(
        StatusPageMonitorGroupRuleService,
        "onBeforeUpdate",
        ruleUpdate({ monitorGroupNamePattern: "[unclosed" }),
      ),
    ).rejects.toThrow(BadDataException);
  });
});

describe("StatusPageMonitorGroupRuleService write hooks - running the rule", () => {
  let syncResourcesForRuleSpy: ReturnType<typeof jest.spyOn>;
  let removeResourcesSpy: ReturnType<typeof jest.spyOn>;
  let syncRulesForMonitorGroupSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    syncResourcesForRuleSpy = jest
      .spyOn(StatusPageMonitorGroupRuleEngineService, "syncResourcesForRule")
      .mockResolvedValue(emptySyncResult());
    removeResourcesSpy = jest
      .spyOn(
        StatusPageMonitorGroupRuleEngineService,
        "removeResourcesAddedByRule",
      )
      .mockResolvedValue([]);
    syncRulesForMonitorGroupSpy = jest
      .spyOn(
        StatusPageMonitorGroupRuleEngineService,
        "syncRulesForMonitorGroup",
      )
      .mockResolvedValue([]);
    jest
      .spyOn(StatusPageMonitorGroupRuleService, "findBy")
      .mockResolvedValue([fakeRuleRow(RULE_ID)]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("runs a new rule against the monitor groups that already exist", async () => {
    await callHook(
      StatusPageMonitorGroupRuleService,
      "onCreateSuccess",
      {
        createBy: ruleCreate({}),
        carryForward: null,
      } as OnCreate<StatusPageMonitorGroupRule>,
      fakeRuleRow(RULE_ID),
    );

    expect(syncResourcesForRuleSpy).toHaveBeenCalledWith({
      statusPageMonitorGroupRuleId: RULE_ID,
    });
  });

  it("does not fail the create when the backfill throws", async () => {
    syncResourcesForRuleSpy.mockRejectedValue(new Error("db down"));

    await expect(
      callHook(
        StatusPageMonitorGroupRuleService,
        "onCreateSuccess",
        {
          createBy: ruleCreate({}),
          carryForward: null,
        } as OnCreate<StatusPageMonitorGroupRule>,
        fakeRuleRow(RULE_ID),
      ),
    ).resolves.toBeDefined();
  });

  it("re-runs every rule an edit touched", async () => {
    await callHook(
      StatusPageMonitorGroupRuleService,
      "onUpdateSuccess",
      { updateBy: ruleUpdate({ isEnabled: false }), carryForward: null },
      [RULE_ID, OTHER_RULE_ID],
    );

    expect(syncResourcesForRuleSpy).toHaveBeenCalledTimes(2);
  });

  it("removes the rows a rule added when the rule is deleted", async () => {
    await callHook(
      StatusPageMonitorGroupRuleService,
      "onDeleteSuccess",
      {
        deleteBy: {
          props: { tenantId: PROJECT_ID },
        } as unknown as DeleteBy<StatusPageMonitorGroupRule>,
        carryForward: null,
      },
      [RULE_ID],
    );

    expect(removeResourcesSpy).toHaveBeenCalledWith({
      statusPageMonitorGroupRuleId: RULE_ID,
    });
  });

  it("notes down the monitor groups a doomed rule shows, before the cascade takes them", async () => {
    jest.spyOn(StatusPageResourceService, "findBy").mockResolvedValue([
      {
        monitorGroupId: MONITOR_GROUP_ID,
      } as unknown as StatusPageResource,
    ]);

    const onDelete: OnDelete<StatusPageMonitorGroupRule> = (await callHook(
      StatusPageMonitorGroupRuleService,
      "onBeforeDelete",
      {
        query: { _id: RULE_ID.toString() },
        props: { isRoot: false, tenantId: PROJECT_ID },
      } as unknown as DeleteBy<StatusPageMonitorGroupRule>,
    )) as OnDelete<StatusPageMonitorGroupRule>;

    expect(
      (
        onDelete.carryForward as {
          monitorGroupIdsByRuleId: Record<string, Array<string>>;
        }
      ).monitorGroupIdsByRuleId[RULE_ID.toString()],
    ).toEqual([MONITOR_GROUP_ID.toString()]);
  });

  it("offers those monitor groups to the rules that stay, once the rule is gone", async () => {
    await callHook(
      StatusPageMonitorGroupRuleService,
      "onDeleteSuccess",
      {
        deleteBy: {
          props: { tenantId: PROJECT_ID },
        } as unknown as DeleteBy<StatusPageMonitorGroupRule>,
        carryForward: {
          monitorGroupIdsByRuleId: {
            [RULE_ID.toString()]: [MONITOR_GROUP_ID.toString()],
            [OTHER_RULE_ID.toString()]: [OTHER_MONITOR_GROUP_ID.toString()],
          },
        },
      },
      [RULE_ID],
    );

    expect(syncRulesForMonitorGroupSpy).toHaveBeenCalledTimes(1);
    expect(
      (
        syncRulesForMonitorGroupSpy.mock.calls[0]![0] as {
          monitorGroupId: ObjectID;
        }
      ).monitorGroupId.toString(),
    ).toBe(MONITOR_GROUP_ID.toString());
  });

  it("still finishes the delete when the clean-up throws", async () => {
    removeResourcesSpy.mockRejectedValue(new Error("db down"));
    syncRulesForMonitorGroupSpy.mockRejectedValue(new Error("db down"));

    await expect(
      callHook(
        StatusPageMonitorGroupRuleService,
        "onDeleteSuccess",
        {
          deleteBy: {
            props: { tenantId: PROJECT_ID },
          } as unknown as DeleteBy<StatusPageMonitorGroupRule>,
          carryForward: {
            monitorGroupIdsByRuleId: {
              [RULE_ID.toString()]: [MONITOR_GROUP_ID.toString()],
            },
          },
        },
        [RULE_ID],
      ),
    ).resolves.toBeDefined();
  });
});

describe("MonitorGroupService hooks - keeping status page monitor group rules honest", () => {
  let syncRulesForMonitorGroupSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    syncRulesForMonitorGroupSpy = jest
      .spyOn(
        StatusPageMonitorGroupRuleEngineService,
        "syncRulesForMonitorGroup",
      )
      .mockResolvedValue([]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("offers a new monitor group to the rules", async () => {
    await callHook(
      MonitorGroupService,
      "onCreateSuccess",
      { createBy: {}, carryForward: null },
      {
        id: MONITOR_GROUP_ID,
        projectId: PROJECT_ID,
      } as unknown as MonitorGroup,
    );

    expect(syncRulesForMonitorGroupSpy).toHaveBeenCalledWith({
      monitorGroupId: MONITOR_GROUP_ID,
      projectId: PROJECT_ID,
    });
  });

  it("re-runs the rules when a monitor group is renamed", async () => {
    await callHook(
      MonitorGroupService,
      "onUpdateSuccess",
      monitorGroupUpdate({ name: "team-payments" }),
      [MONITOR_GROUP_ID],
    );

    expect(syncRulesForMonitorGroupSpy).toHaveBeenCalledTimes(1);
  });

  it("re-runs them when the last label is removed - `[]` is an edit, not an absence", async () => {
    await callHook(
      MonitorGroupService,
      "onUpdateSuccess",
      monitorGroupUpdate({ labels: [] }),
      [MONITOR_GROUP_ID, OTHER_MONITOR_GROUP_ID],
    );

    expect(syncRulesForMonitorGroupSpy).toHaveBeenCalledTimes(2);
  });

  it("does not run them for an edit that cannot change what a rule matches", async () => {
    await callHook(
      MonitorGroupService,
      "onUpdateSuccess",
      monitorGroupUpdate({ description: "new words" }),
      [MONITOR_GROUP_ID],
    );

    expect(syncRulesForMonitorGroupSpy).not.toHaveBeenCalled();
  });

  it("does not fail the monitor group's write when the sync throws", async () => {
    syncRulesForMonitorGroupSpy.mockRejectedValue(new Error("db down"));

    await expect(
      callHook(
        MonitorGroupService,
        "onUpdateSuccess",
        monitorGroupUpdate({ name: "x" }),
        [MONITOR_GROUP_ID],
      ),
    ).resolves.toBeDefined();
  });
});

describe("LabelService delete hooks - monitor group rules", () => {
  let groupRuleSyncSpy: ReturnType<typeof jest.spyOn>;
  let groupRuleFindBySpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    jest
      .spyOn(PermissionRowsOfDeletedLabels, "removeRowsLimitedOnlyTo")
      .mockResolvedValue({
        teamPermissions: [],
        apiKeyPermissions: [],
        customRolePermissions: [],
      });
    jest
      .spyOn(
        ServiceLevelObjectiveMonitorRuleEngineService,
        "syncMonitorsForSlo",
      )
      .mockResolvedValue({ monitorIdsAdded: [], monitorIdsRemoved: [] });
    jest
      .spyOn(
        ServiceLevelObjectiveMonitorRuleService,
        "findServiceLevelObjectiveIdsForRulesUsingLabels",
      )
      .mockResolvedValue([]);
    jest.spyOn(StatusPageMonitorRuleService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(StatusPageMonitorRuleEngineService, "syncResourcesForRule")
      .mockResolvedValue({
        monitorIdsAdded: [],
        statusPageResourceIdsRemoved: [],
        statusPageResourceIdsUpdated: [],
        monitorIdsReleased: [],
      });
    jest
      .spyOn(LabelService, "findBy")
      .mockResolvedValue([fakeLabelRow(LABEL_ID)]);
    groupRuleFindBySpy = jest
      .spyOn(StatusPageMonitorGroupRuleService, "findBy")
      .mockResolvedValue([fakeRuleRow(RULE_ID), fakeRuleRow(OTHER_RULE_ID)]);
    groupRuleSyncSpy = jest
      .spyOn(StatusPageMonitorGroupRuleEngineService, "syncResourcesForRule")
      .mockResolvedValue(emptySyncResult());
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("notes down, once each, the rules naming the label, by their labels and by their conditions", async () => {
    const onDelete: OnDelete<Label> = (await callHook(
      LabelService,
      "onBeforeDelete",
      {
        query: { _id: LABEL_ID.toString() },
        props: { isRoot: true },
      },
    )) as OnDelete<Label>;

    expect(groupRuleFindBySpy).toHaveBeenCalledTimes(2);
    expect(
      (
        groupRuleFindBySpy.mock.calls[0]![0] as {
          query: { monitorGroupLabels: Array<ObjectID> };
        }
      ).query.monitorGroupLabels,
    ).toEqual([LABEL_ID]);

    const ruleIds: Array<ObjectID> = (
      onDelete.carryForward as {
        statusPageMonitorGroupRuleIds: Array<ObjectID>;
      }
    ).statusPageMonitorGroupRuleIds;

    expect(
      ruleIds.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([RULE_ID.toString(), OTHER_RULE_ID.toString()]);
  });

  it("re-runs each of them once the label is gone", async () => {
    await callHook(
      LabelService,
      "onDeleteSuccess",
      {
        deleteBy: {},
        carryForward: { statusPageMonitorGroupRuleIds: [RULE_ID] },
      },
      [LABEL_ID],
    );

    expect(groupRuleSyncSpy).toHaveBeenCalledWith({
      statusPageMonitorGroupRuleId: RULE_ID,
    });
  });

  it("does not fail the label delete when a rule sync throws", async () => {
    groupRuleSyncSpy.mockRejectedValue(new Error("db down"));

    await expect(
      callHook(
        LabelService,
        "onDeleteSuccess",
        {
          deleteBy: {},
          carryForward: { statusPageMonitorGroupRuleIds: [RULE_ID] },
        },
        [LABEL_ID],
      ),
    ).resolves.toBeDefined();
  });
});
