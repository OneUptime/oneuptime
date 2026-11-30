import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import StatusPageMonitorRule from "../../../Models/DatabaseModels/StatusPageMonitorRule";
import DatabaseConfig from "../../../Server/DatabaseConfig";
import LabelService from "../../../Server/Services/LabelService";
import MonitorFeedService from "../../../Server/Services/MonitorFeedService";
import MonitorService from "../../../Server/Services/MonitorService";
import ServiceLevelObjectiveMonitorRuleEngineService from "../../../Server/Services/ServiceLevelObjectiveMonitorRuleEngineService";
import ServiceLevelObjectiveMonitorRuleService from "../../../Server/Services/ServiceLevelObjectiveMonitorRuleService";
import StatusPageMonitorRuleEngineService, {
  StatusPageMonitorRuleSyncResult,
} from "../../../Server/Services/StatusPageMonitorRuleEngineService";
import StatusPageMonitorRuleService from "../../../Server/Services/StatusPageMonitorRuleService";
import StatusPageGroupService from "../../../Server/Services/StatusPageGroupService";
import StatusPageResourceService from "../../../Server/Services/StatusPageResourceService";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import ProjectScopedReferenceValidator from "../../../Server/Utils/Database/ProjectScopedReferenceValidator";
import StatusPageGroup from "../../../Models/DatabaseModels/StatusPageGroup";
import PermissionRowsOfDeletedLabels from "../../../Server/Utils/Permission/PermissionRowsOfDeletedLabels";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import {
  OnCreate,
  OnDelete,
  OnUpdate,
} from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import URL from "../../../Types/API/URL";
import BadDataException from "../../../Types/Exception/BadDataException";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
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
  readsOfRowsCallerMayWrite,
} from "../TestingUtils/RowsCallerMayWrite";

/*
 * The read of the rows a caller's update may write, or a delete may remove,
 * which the write path makes before the hooks: what the suite's read of them
 * answers (stubRowsCallerMayWriteLikeFindBy, stubRowsCallerMayDeleteLikeFindBy).
 */
beforeEach(() => {
  stubRowsCallerMayWriteLikeFindBy(
    StatusPageMonitorRuleService,
    jest.spyOn(StatusPageMonitorRuleService, "findBy"),
  );
  stubRowsCallerMayDeleteLikeFindBy(
    StatusPageMonitorRuleService,
    jest.spyOn(StatusPageMonitorRuleService, "findBy"),
  );
});

/*
 * Contract under test - the places that have to notice a status page monitor
 * rule became stale, plus the guardrails on writing one. The engine itself is
 * covered separately; what matters here is that something actually calls it,
 * and that a half-filled form is refused rather than silently interpreted.
 *
 *   - MonitorService, when a monitor is created, and when its labels, name or
 *     description change. All three are match criteria, so all three can pull
 *     a monitor onto a status page or push it off one.
 *
 *   - LabelService, when a label is deleted. Postgres cascades the rule's join
 *     rows away without any service hook firing, so a rule that used that
 *     label would otherwise keep monitors nothing explains.
 *
 *   - StatusPageMonitorRuleService itself, on create, update and delete.
 *
 * Every sync is best-effort: it must never fail the write that triggered it.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const OTHER_MONITOR_ID: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
);
const LABEL_ID: ObjectID = new ObjectID("dddddddd-dddd-4ddd-8ddd-dddddddddddd");
const RULE_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const OTHER_RULE_ID: ObjectID = new ObjectID(
  "1a1a1a1a-1a1a-4a1a-8a1a-1a1a1a1a1a1a",
);
const CRITERIA_RULE_ID: ObjectID = new ObjectID(
  "1b1b1b1b-1b1b-4b1b-8b1b-1b1b1b1b1b1b",
);
const OTHER_STATUS_PAGE_ID: ObjectID = new ObjectID(
  "34343434-3434-4434-8434-343434343434",
);
const GROUP_ID: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");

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

function monitorUpdate(data: Record<string, unknown>): OnUpdate<Monitor> {
  return {
    updateBy: {
      query: { _id: MONITOR_ID.toString() },
      data: data,
      props: { isRoot: true, tenantId: PROJECT_ID },
      limit: 1,
      skip: 0,
    } as unknown as UpdateBy<Monitor>,
    carryForward: null,
  };
}

function ruleCreate(
  data: Record<string, unknown>,
): CreateBy<StatusPageMonitorRule> {
  return {
    data: data,
    props: { isRoot: true, tenantId: PROJECT_ID },
  } as unknown as CreateBy<StatusPageMonitorRule>;
}

function ruleUpdate(
  data: Record<string, unknown>,
): OnUpdate<StatusPageMonitorRule> {
  return {
    updateBy: {
      query: { _id: RULE_ID.toString() },
      data: data,
      props: { isRoot: true, tenantId: PROJECT_ID },
      limit: 1,
      skip: 0,
    } as unknown as UpdateBy<StatusPageMonitorRule>,
    carryForward: null,
  };
}

function fakeMonitorRow(): Monitor {
  return {
    id: MONITOR_ID,
    _id: MONITOR_ID.toString(),
    projectId: PROJECT_ID,
    name: "API",
  } as unknown as Monitor;
}

function fakeLabelRow(id: ObjectID): Label {
  return { id: id, _id: id.toString(), name: "Production" } as unknown as Label;
}

function emptySyncResult(): StatusPageMonitorRuleSyncResult {
  return {
    monitorIdsAdded: [],
    statusPageResourceIdsRemoved: [],
    statusPageResourceIdsUpdated: [],
    monitorIdsReleased: [],
  };
}

function fakeRuleRow(id: ObjectID): StatusPageMonitorRule {
  return {
    id: id,
    _id: id.toString(),
    projectId: PROJECT_ID,
    statusPageId: STATUS_PAGE_ID,
  } as unknown as StatusPageMonitorRule;
}

interface RawOperator {
  objectLiteralParameters: Record<string, unknown>;
  getSql: (aliasPath: string) => string;
}

describe("MonitorService.onUpdateSuccess - keeping status page monitor rules honest", () => {
  let syncRulesForMonitorSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    syncRulesForMonitorSpy = jest
      .spyOn(StatusPageMonitorRuleEngineService, "syncRulesForMonitor")
      .mockResolvedValue([]);

    jest
      .spyOn(
        ServiceLevelObjectiveMonitorRuleEngineService,
        "syncSlosForMonitor",
      )
      .mockResolvedValue([]);
    jest
      .spyOn(MonitorService, "findOneById")
      .mockResolvedValue(fakeMonitorRow());
    jest.spyOn(MonitorService, "findBy").mockImplementation((async (findBy: {
      query?: {
        _id?: {
          objectLiteralParameters?: Record<string, Array<string>>;
          values?: Array<ObjectID>;
        };
      };
    }) => {
      const idFilter:
        | {
            objectLiteralParameters?: Record<string, Array<string>>;
            values?: Array<ObjectID>;
          }
        | undefined = findBy.query?._id;
      const paramValues: Array<unknown> = Object.values(
        idFilter?.objectLiteralParameters || {},
      );
      const rawIds: Array<string | ObjectID> = Array.isArray(paramValues[0])
        ? (paramValues[0] as Array<string>)
        : Array.isArray(idFilter?.values)
          ? idFilter.values
          : [MONITOR_ID];

      return rawIds.map((rawId: string | ObjectID) => {
        const id: ObjectID =
          rawId instanceof ObjectID ? rawId : new ObjectID(rawId);

        return {
          ...fakeMonitorRow(),
          id: id,
          _id: id.toString(),
        } as unknown as Monitor;
      });
    }) as never);
    jest
      .spyOn(DatabaseConfig, "getDashboardUrl")
      .mockResolvedValue(URL.fromString("https://oneuptime.test/dashboard"));
    jest.spyOn(LabelService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(MonitorFeedService, "createMonitorFeedItem")
      .mockResolvedValue(undefined as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("re-runs the rules when a monitor gains a label", async () => {
    await callHook(
      MonitorService,
      "onUpdateSuccess",
      monitorUpdate({ labels: [{ _id: LABEL_ID.toString() }] }),
      [MONITOR_ID],
    );

    expect(syncRulesForMonitorSpy).toHaveBeenCalledTimes(1);
    expect(syncRulesForMonitorSpy).toHaveBeenCalledWith({
      monitorId: MONITOR_ID,
      projectId: PROJECT_ID,
    });
  });

  it("re-runs them when the last label is removed - `[]` is an edit, not an absence", async () => {
    await callHook(
      MonitorService,
      "onUpdateSuccess",
      monitorUpdate({ labels: [] }),
      [MONITOR_ID],
    );

    expect(syncRulesForMonitorSpy).toHaveBeenCalledTimes(1);
  });

  /*
   * Name and description are match criteria for these rules even though they
   * are not for SLO rules, so a rename genuinely can move a monitor between
   * status pages.
   */
  it("re-runs them when a monitor is renamed", async () => {
    await callHook(
      MonitorService,
      "onUpdateSuccess",
      monitorUpdate({ name: "api-checkout" }),
      [MONITOR_ID],
    );

    expect(syncRulesForMonitorSpy).toHaveBeenCalledTimes(1);
  });

  it("re-runs them when a monitor's description changes", async () => {
    await callHook(
      MonitorService,
      "onUpdateSuccess",
      monitorUpdate({ description: "now tier-1" }),
      [MONITOR_ID],
    );

    expect(syncRulesForMonitorSpy).toHaveBeenCalledTimes(1);
  });

  it("re-runs them for every monitor a bulk edit touched", async () => {
    await callHook(
      MonitorService,
      "onUpdateSuccess",
      monitorUpdate({ labels: [{ _id: LABEL_ID.toString() }] }),
      [MONITOR_ID, OTHER_MONITOR_ID],
    );

    expect(syncRulesForMonitorSpy).toHaveBeenCalledTimes(2);
    expect(syncRulesForMonitorSpy).toHaveBeenNthCalledWith(2, {
      monitorId: OTHER_MONITOR_ID,
      projectId: PROJECT_ID,
    });
  });

  it("does not run them for an edit that cannot change what a rule matches", async () => {
    await callHook(
      MonitorService,
      "onUpdateSuccess",
      monitorUpdate({ disableActiveMonitoring: true }),
      [MONITOR_ID],
    );

    expect(syncRulesForMonitorSpy).not.toHaveBeenCalled();
  });

  it("does not fail the monitor update when the sync throws", async () => {
    syncRulesForMonitorSpy.mockRejectedValue(new Error("db down"));

    await expect(
      callHook(
        MonitorService,
        "onUpdateSuccess",
        monitorUpdate({ labels: [] }),
        [MONITOR_ID],
      ),
    ).resolves.toBeDefined();
  });

  it("keeps syncing the remaining monitors after one of them fails", async () => {
    syncRulesForMonitorSpy
      .mockRejectedValueOnce(new Error("db down"))
      .mockResolvedValueOnce([]);

    await callHook(
      MonitorService,
      "onUpdateSuccess",
      monitorUpdate({ labels: [] }),
      [MONITOR_ID, OTHER_MONITOR_ID],
    );

    expect(syncRulesForMonitorSpy).toHaveBeenCalledTimes(2);
  });
});

describe("LabelService delete hooks - a deleted label must not strand resources", () => {
  let syncResourcesForRuleSpy: ReturnType<typeof jest.spyOn>;
  let ruleFindBySpy: ReturnType<typeof jest.spyOn>;
  let permissionCleanupSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    syncResourcesForRuleSpy = jest
      .spyOn(StatusPageMonitorRuleEngineService, "syncResourcesForRule")
      .mockResolvedValue(emptySyncResult());

    /*
     * Before the rules, the hook removes the permissions limited to the
     * deleted labels alone (PermissionRowsOfDeletedLabels, pinned in its own
     * suite). None are limited to this one: the rules are what is asked here.
     */
    permissionCleanupSpy = jest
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
    jest
      .spyOn(LabelService, "findBy")
      .mockResolvedValue([fakeLabelRow(LABEL_ID)]);
    ruleFindBySpy = jest
      .spyOn(StatusPageMonitorRuleService, "findBy")
      .mockResolvedValue([fakeRuleRow(RULE_ID), fakeRuleRow(OTHER_RULE_ID)]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * The return is mocked, so the QUERY is what decides production behaviour:
   * ask for the wrong thing and the hook re-runs the wrong rules (or none).
   */
  it("looks the rules up by the labels the delete actually matched", async () => {
    await callHook(LabelService, "onBeforeDelete", {
      query: { _id: LABEL_ID.toString() },
      props: { isRoot: true },
    });

    const call: { query: { monitorLabels: Array<ObjectID> } } = ruleFindBySpy
      .mock.calls[0]![0] as { query: { monitorLabels: Array<ObjectID> } };

    expect(
      call.query.monitorLabels.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([LABEL_ID.toString()]);
    expect(ruleFindBySpy).toHaveBeenCalledTimes(2);

    // The permissions were asked about the same labels.
    expect(permissionCleanupSpy).toHaveBeenCalledWith({
      labelIds: [LABEL_ID],
    });
  });

  it("also looks inside criteria filters that reference the deleted monitor label", async () => {
    await callHook(LabelService, "onBeforeDelete", {
      query: { _id: LABEL_ID.toString() },
      props: { isRoot: true },
    });

    const call: {
      query: { criteria: RawOperator };
      limit: number;
      skip: number;
    } = ruleFindBySpy.mock.calls[1]![0] as {
      query: { criteria: RawOperator };
      limit: number;
      skip: number;
    };
    const sql: string = call.query.criteria.getSql(
      '"StatusPageMonitorRule"."criteria"',
    );
    const parameters: Array<unknown> = Object.values(
      call.query.criteria.objectLiteralParameters,
    );

    expect(parameters).toContain("filters");
    expect(parameters).toContain("field");
    expect(parameters).toContain("monitorLabels");
    expect(parameters).toContain("value");
    expect(parameters).toContainEqual([LABEL_ID.toString()]);
    expect(sql).not.toContain(LABEL_ID.toString());
    expect(sql).not.toContain("monitorLabels");
    expect(call.limit).toBe(LIMIT_MAX);
    expect(call.skip).toBe(0);
  });

  it("does not go looking for rules when the delete matched no labels", async () => {
    jest.spyOn(LabelService, "findBy").mockResolvedValue([]);

    await callHook(LabelService, "onBeforeDelete", {
      query: { _id: LABEL_ID.toString() },
      props: { isRoot: true },
    });

    expect(ruleFindBySpy).not.toHaveBeenCalled();
    expect(permissionCleanupSpy).not.toHaveBeenCalled();
  });

  it("tolerates a label delete that carried nothing forward", async () => {
    await expect(
      callHook(LabelService, "onDeleteSuccess", {
        deleteBy: {} as unknown as DeleteBy<Label>,
        carryForward: null,
      } as OnDelete<Label>),
    ).resolves.toBeDefined();

    expect(syncResourcesForRuleSpy).not.toHaveBeenCalled();
  });

  it("notes down the rules that used the label while it still exists", async () => {
    const onDelete: OnDelete<Label> = (await callHook(
      LabelService,
      "onBeforeDelete",
      { query: { _id: LABEL_ID.toString() }, props: { isRoot: true } },
    )) as OnDelete<Label>;

    expect(ruleFindBySpy).toHaveBeenCalledTimes(2);
    expect(
      (
        onDelete.carryForward as {
          statusPageMonitorRuleIds: Array<ObjectID>;
        }
      ).statusPageMonitorRuleIds,
    ).toEqual([RULE_ID, OTHER_RULE_ID]);
  });

  it("unions criteria-backed rules with legacy matches and deduplicates overlaps", async () => {
    ruleFindBySpy
      .mockReset()
      .mockResolvedValueOnce([fakeRuleRow(RULE_ID), fakeRuleRow(OTHER_RULE_ID)])
      .mockResolvedValueOnce([
        fakeRuleRow(OTHER_RULE_ID),
        fakeRuleRow(CRITERIA_RULE_ID),
      ]);

    const onDelete: OnDelete<Label> = (await callHook(
      LabelService,
      "onBeforeDelete",
      { query: { _id: LABEL_ID.toString() }, props: { isRoot: true } },
    )) as OnDelete<Label>;

    expect(
      (
        onDelete.carryForward as {
          statusPageMonitorRuleIds: Array<ObjectID>;
        }
      ).statusPageMonitorRuleIds,
    ).toEqual([RULE_ID, OTHER_RULE_ID, CRITERIA_RULE_ID]);
  });

  it("re-runs each of those rules once the label is gone", async () => {
    await callHook(LabelService, "onDeleteSuccess", {
      deleteBy: {} as unknown as DeleteBy<Label>,
      carryForward: {
        serviceLevelObjectiveIds: [],
        statusPageMonitorRuleIds: [RULE_ID, OTHER_RULE_ID],
      },
    } as OnDelete<Label>);

    expect(syncResourcesForRuleSpy).toHaveBeenCalledTimes(2);
    expect(syncResourcesForRuleSpy).toHaveBeenNthCalledWith(1, {
      statusPageMonitorRuleId: RULE_ID,
    });
  });

  it("does not fail the label delete when a rule sync throws", async () => {
    syncResourcesForRuleSpy.mockRejectedValue(new Error("db down"));

    await expect(
      callHook(LabelService, "onDeleteSuccess", {
        deleteBy: {} as unknown as DeleteBy<Label>,
        carryForward: { statusPageMonitorRuleIds: [RULE_ID] },
      } as OnDelete<Label>),
    ).resolves.toBeDefined();
  });

  it("still deletes the label when collecting the affected rules throws", async () => {
    ruleFindBySpy.mockRejectedValue(new Error("db down"));

    const onDelete: OnDelete<Label> = (await callHook(
      LabelService,
      "onBeforeDelete",
      { query: { _id: LABEL_ID.toString() }, props: { isRoot: true } },
    )) as OnDelete<Label>;

    expect(
      (
        onDelete.carryForward as {
          statusPageMonitorRuleIds: Array<ObjectID>;
        }
      ).statusPageMonitorRuleIds,
    ).toEqual([]);
  });
});

describe("StatusPageMonitorRuleService.onBeforeCreate - refusing an ambiguous rule", () => {
  beforeEach(() => {
    // Reference scoping is exercised in its own describe below.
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

  it("refuses a rule with no match criteria rather than claiming every monitor", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({ statusPageId: STATUS_PAGE_ID, name: "Everything" }),
      ),
    ).rejects.toThrow(BadDataException);
  });

  it("names the escape hatch in the error, so the refusal is actionable", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({ statusPageId: STATUS_PAGE_ID, name: "Everything" }),
      ),
    ).rejects.toThrow(/\.\*/);
  });

  it("accepts a rule that only names labels", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "Production",
          monitorLabels: [fakeLabelRow(LABEL_ID)],
        }),
      ),
    ).resolves.toBeDefined();
  });

  it("accepts a rule that only names a name pattern", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "APIs",
          monitorNamePattern: "^api",
        }),
      ),
    ).resolves.toBeDefined();
  });

  it("accepts a rule that only names a description pattern", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "Tier 1",
          monitorDescriptionPattern: "tier-1",
        }),
      ),
    ).resolves.toBeDefined();
  });

  it("accepts a rule configured only with the condition builder", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "Production APIs",
          criteria: {
            schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
            filterCondition: FilterCondition.Any,
            filters: [
              {
                field: "monitorNamePattern",
                operator: RuleCriteriaOperator.Contains,
                value: "api",
              },
              {
                field: "monitorLabels",
                operator: RuleCriteriaOperator.HasAnyOf,
                value: [LABEL_ID.toString()],
              },
            ],
          },
        }),
      ),
    ).resolves.toBeDefined();
  });

  it("rejects an empty configured condition set even when stale legacy values remain", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "Empty conditions",
          monitorNamePattern: ".*",
          criteria: {
            schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
            filterCondition: FilterCondition.All,
            filters: [],
          },
        }),
      ),
    ).rejects.toThrow(/at least one match condition/i);
  });

  it("rejects malformed configured conditions at write time", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "Malformed conditions",
          criteria: {
            schemaVersion: 99,
            filterCondition: FilterCondition.All,
            filters: [],
          },
        }),
      ),
    ).rejects.toThrow(/schemaVersion/);
  });

  it("requires a status page - a rule with nowhere to add monitors is meaningless", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({ name: "Orphan", monitorNamePattern: ".*" }),
      ),
    ).rejects.toThrow(BadDataException);
  });

  /*
   * An invalid regex would otherwise be accepted and then silently match
   * nothing forever, which reads as "the rule is broken" with no clue why.
   */
  it("rejects a name pattern that is not a valid regex", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "Broken",
          monitorNamePattern: "([unclosed",
        }),
      ),
    ).rejects.toThrow(BadDataException);
  });

  it("rejects a description pattern that is neither a regex nor a glob", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "Broken",
          monitorDescriptionPattern: "tier-(1",
        }),
      ),
    ).rejects.toThrow(BadDataException);
  });

  /*
   * #2940: `*api*` is not a valid regex ("Nothing to repeat"), but it is the
   * syntax the sibling network device rules take and the one people reach for.
   * Rejecting it - or accepting it and matching nothing - is the bug.
   */
  it("accepts a `*` wildcard glob, the other syntax rules take", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "Checkout",
          monitorNamePattern: "*checkout*",
        }),
      ),
    ).resolves.toBeDefined();
  });

  it("points at both accepted syntaxes when it rejects a pattern", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "Broken",
          monitorNamePattern: "api-(01",
        }),
      ),
    ).rejects.toThrow(/wildcard/);
  });
});

describe("StatusPageMonitorRuleService write hooks - running the rule", () => {
  let syncResourcesForRuleSpy: ReturnType<typeof jest.spyOn>;
  let removeResourcesSpy: ReturnType<typeof jest.spyOn>;
  let ruleFindBySpy: ReturnType<typeof jest.spyOn>;
  let syncRulesForMonitorSpy: ReturnType<typeof jest.spyOn>;
  let resourceDeleteSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    syncResourcesForRuleSpy = jest
      .spyOn(StatusPageMonitorRuleEngineService, "syncResourcesForRule")
      .mockResolvedValue(emptySyncResult());
    removeResourcesSpy = jest
      .spyOn(StatusPageMonitorRuleEngineService, "removeResourcesAddedByRule")
      .mockResolvedValue([]);
    syncRulesForMonitorSpy = jest
      .spyOn(StatusPageMonitorRuleEngineService, "syncRulesForMonitor")
      .mockResolvedValue([]);
    resourceDeleteSpy = jest
      .spyOn(StatusPageResourceService, "deleteOneById")
      .mockResolvedValue(1);
    ruleFindBySpy = jest
      .spyOn(StatusPageMonitorRuleService, "findBy")
      .mockResolvedValue([fakeRuleRow(RULE_ID)]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * Backfill. A rule that only applied to monitors created after it would be
   * useless for the case the feature exists for - a project that already has
   * dozens of monitors.
   */
  it("runs a new rule against the monitors that already exist", async () => {
    await callHook(
      StatusPageMonitorRuleService,
      "onCreateSuccess",
      {
        createBy: ruleCreate({}),
        carryForward: null,
      } as OnCreate<StatusPageMonitorRule>,
      fakeRuleRow(RULE_ID),
    );

    expect(syncResourcesForRuleSpy).toHaveBeenCalledWith({
      statusPageMonitorRuleId: RULE_ID,
    });
  });

  it("does not fail the create when the backfill throws", async () => {
    syncResourcesForRuleSpy.mockRejectedValue(new Error("db down"));

    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onCreateSuccess",
        {
          createBy: ruleCreate({}),
          carryForward: null,
        } as OnCreate<StatusPageMonitorRule>,
        fakeRuleRow(RULE_ID),
      ),
    ).resolves.toBeDefined();
  });

  it("re-runs the rule after it is edited", async () => {
    await callHook(
      StatusPageMonitorRuleService,
      "onUpdateSuccess",
      ruleUpdate({ monitorNamePattern: "^api" }),
      [RULE_ID],
    );

    expect(syncResourcesForRuleSpy).toHaveBeenCalledWith({
      statusPageMonitorRuleId: RULE_ID,
    });
  });

  it("re-runs every rule a bulk edit touched", async () => {
    await callHook(
      StatusPageMonitorRuleService,
      "onUpdateSuccess",
      ruleUpdate({ isEnabled: false }),
      [RULE_ID, OTHER_RULE_ID],
    );

    expect(syncResourcesForRuleSpy).toHaveBeenCalledTimes(2);
  });

  it("does not fail the edit when the re-run throws", async () => {
    syncResourcesForRuleSpy.mockRejectedValue(new Error("db down"));

    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onUpdateSuccess",
        ruleUpdate({ isEnabled: false }),
        [RULE_ID],
      ),
    ).resolves.toBeDefined();
  });

  it("rejects an edit that would leave an invalid regex on the rule", async () => {
    await expect(
      callHook(StatusPageMonitorRuleService, "onBeforeUpdate", {
        query: { _id: RULE_ID.toString() },
        data: { monitorNamePattern: "([unclosed" },
        props: { isRoot: true },
      }),
    ).rejects.toThrow(BadDataException);
  });

  /*
   * An edit can empty a rule out as easily as a create can. The check has to
   * run against the merged rule, not just the fields the edit mentions.
   */
  it("rejects an edit that would strip the rule's last match criterion", async () => {
    ruleFindBySpy.mockResolvedValue([
      {
        ...fakeRuleRow(RULE_ID),
        monitorLabels: [fakeLabelRow(LABEL_ID)],
      } as unknown as StatusPageMonitorRule,
    ]);

    await expect(
      callHook(StatusPageMonitorRuleService, "onBeforeUpdate", {
        query: { _id: RULE_ID.toString() },
        data: { monitorLabels: [] },
        props: { isRoot: true },
      }),
    ).rejects.toThrow(BadDataException);
  });

  it("allows clearing the labels when a stored name pattern still matches monitors", async () => {
    ruleFindBySpy.mockResolvedValue([
      {
        ...fakeRuleRow(RULE_ID),
        monitorLabels: [fakeLabelRow(LABEL_ID)],
        monitorNamePattern: "^api",
      } as unknown as StatusPageMonitorRule,
    ]);

    await expect(
      callHook(StatusPageMonitorRuleService, "onBeforeUpdate", {
        query: { _id: RULE_ID.toString() },
        data: { monitorLabels: [] },
        props: { isRoot: true },
      }),
    ).resolves.toBeDefined();
  });

  it("allows swapping one criterion for another in a single edit", async () => {
    ruleFindBySpy.mockResolvedValue([
      {
        ...fakeRuleRow(RULE_ID),
        monitorLabels: [fakeLabelRow(LABEL_ID)],
      } as unknown as StatusPageMonitorRule,
    ]);

    await expect(
      callHook(StatusPageMonitorRuleService, "onBeforeUpdate", {
        query: { _id: RULE_ID.toString() },
        data: { monitorLabels: [], monitorNamePattern: "^api" },
        props: { isRoot: true },
      }),
    ).resolves.toBeDefined();
  });

  it("does not read the rule back for an edit that cannot touch the criteria", async () => {
    await callHook(StatusPageMonitorRuleService, "onBeforeUpdate", {
      query: { _id: RULE_ID.toString() },
      data: { isEnabled: false },
      props: { isRoot: true },
    });

    expect(ruleFindBySpy).not.toHaveBeenCalled();
  });

  // Deleting a rule has to undo it: the resources it added go with it.
  it("removes the resources a rule added when the rule is deleted", async () => {
    await callHook(
      StatusPageMonitorRuleService,
      "onDeleteSuccess",
      {
        deleteBy: {} as unknown as DeleteBy<StatusPageMonitorRule>,
        carryForward: null,
      },
      [RULE_ID],
    );

    expect(removeResourcesSpy).toHaveBeenCalledWith({
      statusPageMonitorRuleId: RULE_ID,
    });
  });

  it("undoes every rule a bulk delete covers", async () => {
    await callHook(
      StatusPageMonitorRuleService,
      "onDeleteSuccess",
      {
        deleteBy: {} as unknown as DeleteBy<StatusPageMonitorRule>,
        carryForward: null,
      },
      [RULE_ID, OTHER_RULE_ID],
    );

    expect(removeResourcesSpy).toHaveBeenCalledTimes(2);
  });

  it("still reports the delete as done when the cleanup throws", async () => {
    removeResourcesSpy.mockRejectedValue(new Error("db down"));

    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onDeleteSuccess",
        {
          deleteBy: {} as unknown as DeleteBy<StatusPageMonitorRule>,
          carryForward: null,
        },
        [RULE_ID],
      ),
    ).resolves.toBeDefined();
  });

  /*
   * The security property behind doing the destructive work in
   * onDeleteSuccess.
   *
   * DatabaseService runs onBeforeDelete BEFORE checkDeleteQueryPermission, so
   * a hook there sees the caller's raw, un-tenant-scoped query. A destructive
   * root-privileged pass over it would let anyone delete another project's
   * status page resources just by naming that project's rule id - the
   * permission check would then reject the rule delete, far too late.
   *
   * onBeforeDelete may therefore only READ: the rules the delete removes,
   * among the ones the caller may delete, with the delete held to them.
   * onDeleteSuccess is handed the ids that survived the permission check,
   * which is where anything destructive belongs.
   */
  it("destroys nothing from onBeforeDelete, which runs before the permission check", async () => {
    jest.spyOn(StatusPageResourceService, "findBy").mockResolvedValue([]);

    await callHook(StatusPageMonitorRuleService, "onBeforeDelete", {
      query: { _id: RULE_ID.toString() },
      props: { isRoot: false, tenantId: PROJECT_ID },
    } as unknown as DeleteBy<StatusPageMonitorRule>);

    expect(removeResourcesSpy).not.toHaveBeenCalled();
    expect(resourceDeleteSpy).not.toHaveBeenCalled();
  });

  it("reads the rules the caller may delete in the caller's project, and holds the delete to them", async () => {
    jest.spyOn(StatusPageResourceService, "findBy").mockResolvedValue([]);

    const deleteBy: DeleteBy<StatusPageMonitorRule> = {
      query: { _id: RULE_ID.toString() },
      props: { isRoot: false, tenantId: PROJECT_ID },
    } as unknown as DeleteBy<StatusPageMonitorRule>;

    await callHook(StatusPageMonitorRuleService, "onBeforeDelete", deleteBy);

    // The rules the caller may delete, read with the caller's permission.
    expect(
      readsOfRowsCallerMayWrite(StatusPageMonitorRuleService)[0]!.query[
        "projectId"
      ],
    ).toEqual(PROJECT_ID);

    // The delete's rules among them, read as OneUptime.
    const call: {
      query: Record<string, unknown>;
      props: { isRoot?: boolean };
    } = ruleFindBySpy.mock.calls[0]![0] as {
      query: Record<string, unknown>;
      props: { isRoot?: boolean };
    };

    expect(call.query).toEqual({ _id: RULE_ID.toString() });
    expect(call.props.isRoot).toBe(true);

    // The delete removes exactly the rule read.
    expect(deleteBy.query).toEqual({ _id: RULE_ID.toString() });
    expect(deleteBy.limit).toBe(1);
  });

  it("refuses the delete when the rules it removes cannot be read", async () => {
    ruleFindBySpy.mockRejectedValue(new Error("db down"));

    await expect(
      callHook(StatusPageMonitorRuleService, "onBeforeDelete", {
        query: { _id: RULE_ID.toString() },
        props: { isRoot: false, tenantId: PROJECT_ID },
      } as unknown as DeleteBy<StatusPageMonitorRule>),
    ).rejects.toThrow("db down");

    expect(removeResourcesSpy).not.toHaveBeenCalled();
    expect(resourceDeleteSpy).not.toHaveBeenCalled();
  });

  /*
   * Deleting a rule and disabling one are the same intent, so they must leave
   * the same page. Disabling routes through syncResourcesForRule, which offers
   * each released monitor to the other rules; deleting has to do the same, or
   * a monitor a sibling rule still claims silently drops off a public page.
   *
   * The monitor ids have to be captured BEFORE the delete: the foreign key is
   * ON DELETE CASCADE, so by onDeleteSuccess the resources naming them are
   * already gone.
   */
  it("notes down the monitors a doomed rule publishes, before the cascade takes them", async () => {
    jest.spyOn(StatusPageResourceService, "findBy").mockResolvedValue([
      {
        monitorId: MONITOR_ID,
      } as unknown as StatusPageResource,
    ]);

    const onDelete: OnDelete<StatusPageMonitorRule> = (await callHook(
      StatusPageMonitorRuleService,
      "onBeforeDelete",
      {
        query: { _id: RULE_ID.toString() },
        props: { isRoot: false, tenantId: PROJECT_ID },
      } as unknown as DeleteBy<StatusPageMonitorRule>,
    )) as OnDelete<StatusPageMonitorRule>;

    expect(
      (
        onDelete.carryForward as {
          monitorIdsByRuleId: Record<string, Array<string>>;
        }
      ).monitorIdsByRuleId[RULE_ID.toString()],
    ).toEqual([MONITOR_ID.toString()]);
  });

  it("offers those monitors to the surviving rules once the rule is gone", async () => {
    await callHook(
      StatusPageMonitorRuleService,
      "onDeleteSuccess",
      {
        deleteBy: {
          props: { tenantId: PROJECT_ID },
        } as unknown as DeleteBy<StatusPageMonitorRule>,
        carryForward: {
          monitorIdsByRuleId: {
            [RULE_ID.toString()]: [MONITOR_ID.toString()],
          },
        },
      },
      [RULE_ID],
    );

    expect(syncRulesForMonitorSpy).toHaveBeenCalledTimes(1);
    const call: { monitorId: ObjectID } = syncRulesForMonitorSpy.mock
      .calls[0]![0] as { monitorId: ObjectID };
    expect(call.monitorId.toString()).toBe(MONITOR_ID.toString());
  });

  it("only re-homes monitors belonging to rules the delete actually removed", async () => {
    await callHook(
      StatusPageMonitorRuleService,
      "onDeleteSuccess",
      {
        deleteBy: {
          props: { tenantId: PROJECT_ID },
        } as unknown as DeleteBy<StatusPageMonitorRule>,
        carryForward: {
          monitorIdsByRuleId: {
            [RULE_ID.toString()]: [MONITOR_ID.toString()],
            // A rule the permission check rejected; nothing was deleted for it.
            [OTHER_RULE_ID.toString()]: [OTHER_MONITOR_ID.toString()],
          },
        },
      },
      [RULE_ID],
    );

    expect(syncRulesForMonitorSpy).toHaveBeenCalledTimes(1);
  });

  it("still finishes the delete when the re-homing throws", async () => {
    syncRulesForMonitorSpy.mockRejectedValue(new Error("db down"));

    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onDeleteSuccess",
        {
          deleteBy: {
            props: { tenantId: PROJECT_ID },
          } as unknown as DeleteBy<StatusPageMonitorRule>,
          carryForward: {
            monitorIdsByRuleId: {
              [RULE_ID.toString()]: [MONITOR_ID.toString()],
            },
          },
        },
        [RULE_ID],
      ),
    ).resolves.toBeDefined();
  });

  it("tolerates a delete that carried nothing forward", async () => {
    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onDeleteSuccess",
        {
          deleteBy: {} as unknown as DeleteBy<StatusPageMonitorRule>,
          carryForward: null,
        },
        [RULE_ID],
      ),
    ).resolves.toBeDefined();

    expect(syncRulesForMonitorSpy).not.toHaveBeenCalled();
  });

  it("still deletes the rule when noting the monitors down fails", async () => {
    jest
      .spyOn(StatusPageResourceService, "findBy")
      .mockRejectedValue(new Error("db down"));

    const onDelete: OnDelete<StatusPageMonitorRule> = (await callHook(
      StatusPageMonitorRuleService,
      "onBeforeDelete",
      {
        query: { _id: RULE_ID.toString() },
        props: { isRoot: false, tenantId: PROJECT_ID },
      } as unknown as DeleteBy<StatusPageMonitorRule>,
    )) as OnDelete<StatusPageMonitorRule>;

    expect(
      (
        onDelete.carryForward as {
          monitorIdsByRuleId: Record<string, Array<string>>;
        }
      ).monitorIdsByRuleId,
    ).toEqual({});
  });
});

/*
 * A rule decides what shows up on a PUBLIC page, so the two ids it carries -
 * the status page it is for and the group it drops monitors into - are the
 * ones worth checking. Neither is validated by the framework.
 */
describe("StatusPageMonitorRuleService - keeping a rule's references in scope", () => {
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

  it("checks the status page and the group against the caller's project", async () => {
    await callHook(
      StatusPageMonitorRuleService,
      "onBeforeCreate",
      ruleCreate({
        statusPageId: STATUS_PAGE_ID,
        statusPageGroupId: GROUP_ID,
        name: "Production",
        monitorNamePattern: ".*",
      }),
    );

    const call: {
      projectId: ObjectID;
      references: Array<{ modelName: string; id: unknown }>;
    } = validatorSpy.mock.calls[0]![0] as {
      projectId: ObjectID;
      references: Array<{ modelName: string; id: unknown }>;
    };

    expect(call.projectId).toEqual(PROJECT_ID);
    expect(
      call.references.map((r: { modelName: string }) => {
        return r.modelName;
      }),
    ).toEqual(["Status Page", "Status Page Group"]);
  });

  it("refuses a rule whose status page belongs to another project", async () => {
    validatorSpy.mockRejectedValue(
      new BadDataException("Status Page belongs to another project"),
    );

    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          name: "Cross tenant",
          monitorNamePattern: ".*",
        }),
      ),
    ).rejects.toThrow(BadDataException);
  });

  /*
   * A group on a different status page renders nowhere: the page only draws
   * its own groups. The rule would look configured and add nothing visible.
   */
  it("refuses a group that belongs to a different status page", async () => {
    groupFindOneByIdSpy.mockResolvedValue({
      id: GROUP_ID,
      _id: GROUP_ID.toString(),
      statusPageId: OTHER_STATUS_PAGE_ID,
    } as unknown as StatusPageGroup);

    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          statusPageGroupId: GROUP_ID,
          name: "Wrong page",
          monitorNamePattern: ".*",
        }),
      ),
    ).rejects.toThrow(BadDataException);
  });

  it("accepts a group that belongs to the rule's own status page", async () => {
    groupFindOneByIdSpy.mockResolvedValue({
      id: GROUP_ID,
      _id: GROUP_ID.toString(),
      statusPageId: STATUS_PAGE_ID,
    } as unknown as StatusPageGroup);

    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          statusPageGroupId: GROUP_ID,
          name: "Right page",
          monitorNamePattern: ".*",
        }),
      ),
    ).resolves.toBeDefined();
  });

  it("leaves a group id that matches no row to the foreign key to reject", async () => {
    groupFindOneByIdSpy.mockResolvedValue(null);

    await expect(
      callHook(
        StatusPageMonitorRuleService,
        "onBeforeCreate",
        ruleCreate({
          statusPageId: STATUS_PAGE_ID,
          statusPageGroupId: GROUP_ID,
          name: "Dangling",
          monitorNamePattern: ".*",
        }),
      ),
    ).resolves.toBeDefined();
  });

  it("does not look up a group when the rule names none", async () => {
    await callHook(
      StatusPageMonitorRuleService,
      "onBeforeCreate",
      ruleCreate({
        statusPageId: STATUS_PAGE_ID,
        name: "Ungrouped",
        monitorNamePattern: ".*",
      }),
    );

    expect(groupFindOneByIdSpy).not.toHaveBeenCalled();
  });

  /*
   * Re-pointing a saved rule at another group is an ordinary edit, so the same
   * checks apply on the way through.
   */
  it("checks a re-pointed group on update, not only on create", async () => {
    jest
      .spyOn(StatusPageMonitorRuleService, "findBy")
      .mockResolvedValue([fakeRuleRow(RULE_ID)]);
    groupFindOneByIdSpy.mockResolvedValue({
      id: GROUP_ID,
      _id: GROUP_ID.toString(),
      statusPageId: OTHER_STATUS_PAGE_ID,
    } as unknown as StatusPageGroup);

    await expect(
      callHook(StatusPageMonitorRuleService, "onBeforeUpdate", {
        query: { _id: RULE_ID.toString() },
        data: { statusPageGroupId: GROUP_ID },
        props: { isRoot: false, tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow(BadDataException);
  });

  it("does not re-check the group on an edit that leaves it alone", async () => {
    await callHook(StatusPageMonitorRuleService, "onBeforeUpdate", {
      query: { _id: RULE_ID.toString() },
      data: { isEnabled: false },
      props: { isRoot: false, tenantId: PROJECT_ID },
    });

    expect(groupFindOneByIdSpy).not.toHaveBeenCalled();
    expect(validatorSpy).not.toHaveBeenCalled();
  });

  /*
   * onBeforeUpdate runs before DatabaseService applies the update query's
   * permission check, so the query it sees is the caller's raw one. Pinning
   * the tenant onto the validation read is what stops it becoming an oracle
   * for another project's rules.
   */
  it("pins the caller's project onto the validation read", async () => {
    const findBySpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(StatusPageMonitorRuleService, "findBy")
      .mockResolvedValue([fakeRuleRow(RULE_ID)]);

    await callHook(StatusPageMonitorRuleService, "onBeforeUpdate", {
      query: { _id: RULE_ID.toString() },
      data: { monitorNamePattern: "^api" },
      props: { isRoot: false, tenantId: PROJECT_ID },
    });

    // The rules the caller may write are found in their project only.
    expect(
      readsOfRowsCallerMayWrite(StatusPageMonitorRuleService)[0]!.query[
        "projectId"
      ],
    ).toEqual(PROJECT_ID);
    expect(findBySpy).toHaveBeenCalled();
  });

  it("leaves the query alone for a genuinely root caller, which carries no tenant", async () => {
    const findBySpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(StatusPageMonitorRuleService, "findBy")
      .mockResolvedValue([fakeRuleRow(RULE_ID)]);

    await callHook(StatusPageMonitorRuleService, "onBeforeUpdate", {
      query: { _id: RULE_ID.toString() },
      data: { monitorNamePattern: "^api" },
      props: { isRoot: true },
    });

    const call: { query: { projectId?: ObjectID } } = findBySpy.mock
      .calls[0]![0] as { query: { projectId?: ObjectID } };

    expect(call.query.projectId).toBeUndefined();
  });
});
