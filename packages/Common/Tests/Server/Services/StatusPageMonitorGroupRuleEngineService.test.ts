import Label from "../../../Models/DatabaseModels/Label";
import MonitorGroup from "../../../Models/DatabaseModels/MonitorGroup";
import StatusPageMonitorGroupRule from "../../../Models/DatabaseModels/StatusPageMonitorGroupRule";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import MonitorGroupService from "../../../Server/Services/MonitorGroupService";
import StatusPageMonitorGroupRuleEngineService, {
  StatusPageMonitorGroupRuleSyncResult,
} from "../../../Server/Services/StatusPageMonitorGroupRuleEngineService";
import StatusPageMonitorGroupRuleService from "../../../Server/Services/StatusPageMonitorGroupRuleService";
import StatusPageResourceService from "../../../Server/Services/StatusPageResourceService";
import ObjectID from "../../../Types/ObjectID";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import RuleCriteria, {
  RULE_CRITERIA_SCHEMA_VERSION,
  RuleCriteriaOperator,
} from "../../../Types/Rules/RuleCriteria";
import UptimePrecision from "../../../Types/StatusPage/UptimePrecision";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { describe, expect, it, beforeEach, afterEach } from "@jest/globals";

/*
 * Contract under test - status page monitor group rules (#13167).
 *
 * The monitor rule's twin for monitor groups: "show every monitor group
 * labelled Team Payments in the Core Platform group". Both halves of the
 * monitor rule's promise hold here too:
 *
 *   - a monitor group that starts matching is added, as one row, to the
 *     group the rule names, and one that stops matching is removed again;
 *
 *   - a row a person added by hand is never touched, and a monitor group
 *     already on the page is never added a second time.
 *
 * StatusPageResource.statusPageMonitorGroupRuleId is what the second half
 * rests on, so much of what follows is about that boundary.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const GROUP_ID: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");
const OTHER_GROUP_ID: ObjectID = new ObjectID(
  "45454545-4545-4545-8545-454545454545",
);
const RULE_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const OTHER_RULE_ID: ObjectID = new ObjectID(
  "1a1a1a1a-1a1a-4a1a-8a1a-1a1a1a1a1a1a",
);
const MONITOR_RULE_ID: ObjectID = new ObjectID(
  "1b1b1b1b-1b1b-4b1b-8b1b-1b1b1b1b1b1b",
);
const GROUP_A_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const GROUP_B_ID: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);
const RESOURCE_A_ID: ObjectID = new ObjectID(
  "a1a1a1a1-a1a1-4a1a-8a1a-a1a1a1a1a1a1",
);
const RESOURCE_B_ID: ObjectID = new ObjectID(
  "b1b1b1b1-b1b1-4b1b-8b1b-b1b1b1b1b1b1",
);
const LABEL_PAYMENTS_ID: ObjectID = new ObjectID(
  "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
);
const LABEL_SEARCH_ID: ObjectID = new ObjectID(
  "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
);

function fakeLabel(id: ObjectID): Label {
  return { id: id, _id: id.toString() } as unknown as Label;
}

function fakeMonitorGroup(
  id: ObjectID,
  fields?: {
    name?: string | undefined;
    labels?: Array<ObjectID> | undefined;
    projectId?: ObjectID | null | undefined;
  },
): MonitorGroup {
  return {
    id: id,
    _id: id.toString(),
    projectId: fields?.projectId === undefined ? PROJECT_ID : fields.projectId,
    name: fields?.name === undefined ? "team-payments" : fields.name,
    labels: (fields?.labels || []).map(fakeLabel),
  } as unknown as MonitorGroup;
}

function fakeRule(fields?: {
  id?: ObjectID | undefined;
  statusPageGroupId?: ObjectID | undefined;
  isEnabled?: boolean | undefined;
  monitorGroupLabels?: Array<ObjectID> | undefined;
  monitorGroupNamePattern?: string | undefined;
  criteria?: RuleCriteria | undefined;
  showCurrentStatus?: boolean | undefined;
  showUptimePercent?: boolean | undefined;
  showStatusHistoryChart?: boolean | undefined;
  uptimePercentPrecision?: UptimePrecision | undefined;
}): StatusPageMonitorGroupRule {
  const id: ObjectID = fields?.id || RULE_ID;

  return {
    id: id,
    _id: id.toString(),
    projectId: PROJECT_ID,
    statusPageId: STATUS_PAGE_ID,
    statusPageGroupId: fields?.statusPageGroupId,
    isEnabled: fields?.isEnabled === undefined ? true : fields.isEnabled,
    monitorGroupLabels: (fields?.monitorGroupLabels || []).map(fakeLabel),
    monitorGroupNamePattern: fields?.monitorGroupNamePattern,
    criteria: fields?.criteria,
    showCurrentStatus: fields?.showCurrentStatus,
    showUptimePercent: fields?.showUptimePercent,
    showStatusHistoryChart: fields?.showStatusHistoryChart,
    uptimePercentPrecision: fields?.uptimePercentPrecision,
  } as unknown as StatusPageMonitorGroupRule;
}

function fakeResource(fields: {
  id: ObjectID;
  monitorGroupId?: ObjectID | undefined;
  monitorId?: ObjectID | undefined;
  statusPageMonitorGroupRuleId?: ObjectID | undefined;
  statusPageMonitorRuleId?: ObjectID | undefined;
  statusPageGroupId?: ObjectID | undefined;
  showCurrentStatus?: boolean | undefined;
  showUptimePercent?: boolean | undefined;
  showStatusHistoryChart?: boolean | undefined;
  uptimePercentPrecision?: UptimePrecision | undefined;
}): StatusPageResource {
  return {
    id: fields.id,
    _id: fields.id.toString(),
    monitorGroupId: fields.monitorGroupId,
    monitorId: fields.monitorId,
    statusPageMonitorGroupRuleId: fields.statusPageMonitorGroupRuleId,
    statusPageMonitorRuleId: fields.statusPageMonitorRuleId,
    statusPageGroupId: fields.statusPageGroupId,
    showCurrentStatus: fields.showCurrentStatus,
    showUptimePercent: fields.showUptimePercent,
    showStatusHistoryChart: fields.showStatusHistoryChart,
    uptimePercentPrecision: fields.uptimePercentPrecision,
  } as unknown as StatusPageResource;
}

function createdResource(
  createSpy: jest.SpyInstance,
  callIndex: number = 0,
): StatusPageResource {
  const call: { data: StatusPageResource } = createSpy.mock.calls[
    callIndex
  ]![0] as { data: StatusPageResource };

  return call.data;
}

function matches(data: {
  monitorGroup: MonitorGroup;
  rule: StatusPageMonitorGroupRule;
}): boolean {
  return StatusPageMonitorGroupRuleEngineService.doesMonitorGroupMatchRule(
    data,
  );
}

describe("StatusPageMonitorGroupRuleEngineService.doesMonitorGroupMatchRule", () => {
  it("matches nothing when the rule has no condition, so an empty form never publishes every monitor group", () => {
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID),
        rule: fakeRule(),
      }),
    ).toBe(false);
  });

  it("matches a monitor group carrying any one of the rule's labels", () => {
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, {
          labels: [LABEL_SEARCH_ID],
        }),
        rule: fakeRule({
          monitorGroupLabels: [LABEL_PAYMENTS_ID, LABEL_SEARCH_ID],
        }),
      }),
    ).toBe(true);
  });

  it("does not match a monitor group with none of the rule's labels", () => {
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, {
          labels: [LABEL_SEARCH_ID],
        }),
        rule: fakeRule({ monitorGroupLabels: [LABEL_PAYMENTS_ID] }),
      }),
    ).toBe(false);
  });

  it("does not match a monitor group with no labels against a label rule", () => {
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID),
        rule: fakeRule({ monitorGroupLabels: [LABEL_PAYMENTS_ID] }),
      }),
    ).toBe(false);
  });

  it("matches the name with a case-insensitive regex", () => {
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, { name: "Team-Payments" }),
        rule: fakeRule({ monitorGroupNamePattern: "^team-.*" }),
      }),
    ).toBe(true);
  });

  it("matches the name with a * wildcard", () => {
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, {
          name: "eu checkout services",
        }),
        rule: fakeRule({ monitorGroupNamePattern: "*checkout*" }),
      }),
    ).toBe(true);
  });

  it("does not match a name the pattern does not describe", () => {
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, { name: "search" }),
        rule: fakeRule({ monitorGroupNamePattern: "^team-.*" }),
      }),
    ).toBe(false);
  });

  it("lets .* match every monitor group", () => {
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, { name: "anything" }),
        rule: fakeRule({ monitorGroupNamePattern: ".*" }),
      }),
    ).toBe(true);
  });

  it("ANDs labels and name: both have to hold", () => {
    const rule: StatusPageMonitorGroupRule = fakeRule({
      monitorGroupLabels: [LABEL_PAYMENTS_ID],
      monitorGroupNamePattern: "^team-.*",
    });

    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, {
          name: "team-payments",
          labels: [LABEL_PAYMENTS_ID],
        }),
        rule: rule,
      }),
    ).toBe(true);
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, {
          name: "payments",
          labels: [LABEL_PAYMENTS_ID],
        }),
        rule: rule,
      }),
    ).toBe(false);
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, { name: "team-payments" }),
        rule: rule,
      }),
    ).toBe(false);
  });

  it("reads configured conditions: Match any across labels and name", () => {
    const rule: StatusPageMonitorGroupRule = fakeRule({
      criteria: {
        schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
        filterCondition: FilterCondition.Any,
        filters: [
          {
            field: "monitorGroupNamePattern",
            operator: RuleCriteriaOperator.StartsWith,
            value: "team-",
          },
          {
            field: "monitorGroupLabels",
            operator: RuleCriteriaOperator.HasAnyOf,
            value: [LABEL_PAYMENTS_ID.toString()],
          },
        ],
      },
    });

    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, {
          name: "search",
          labels: [LABEL_PAYMENTS_ID],
        }),
        rule: rule,
      }),
    ).toBe(true);
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, { name: "team-search" }),
        rule: rule,
      }),
    ).toBe(true);
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, { name: "search" }),
        rule: rule,
      }),
    ).toBe(false);
  });

  it("reads configured conditions: Match all, with a label the group must not carry", () => {
    const rule: StatusPageMonitorGroupRule = fakeRule({
      criteria: {
        schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
        filterCondition: FilterCondition.All,
        filters: [
          {
            field: "monitorGroupNamePattern",
            operator: RuleCriteriaOperator.Contains,
            value: "payments",
          },
          {
            field: "monitorGroupLabels",
            operator: RuleCriteriaOperator.HasNoneOf,
            value: [LABEL_SEARCH_ID.toString()],
          },
        ],
      },
    });

    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, { name: "team-payments" }),
        rule: rule,
      }),
    ).toBe(true);
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, {
          name: "team-payments",
          labels: [LABEL_SEARCH_ID],
        }),
        rule: rule,
      }),
    ).toBe(false);
  });

  it("ignores a configured condition on a field the rule does not have, rather than matching on it", () => {
    expect(
      matches({
        monitorGroup: fakeMonitorGroup(GROUP_A_ID, { name: "team-payments" }),
        rule: fakeRule({
          criteria: {
            schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
            filterCondition: FilterCondition.All,
            filters: [
              {
                field: "monitorDescriptionPattern",
                operator: RuleCriteriaOperator.Contains,
                value: "payments",
              },
            ],
          },
        }),
      }),
    ).toBe(false);
  });
});

describe("StatusPageMonitorGroupRuleEngineService.syncResourcesForRule", () => {
  let ruleFindOneByIdSpy: jest.SpyInstance;
  let monitorGroupFindBySpy: jest.SpyInstance;
  let monitorGroupFindOneByIdSpy: jest.SpyInstance;
  let ruleFindBySpy: jest.SpyInstance;
  let resourceFindBySpy: jest.SpyInstance;
  let resourceCreateSpy: jest.SpyInstance;
  let resourceDeleteSpy: jest.SpyInstance;
  let resourceUpdateSpy: jest.SpyInstance;

  beforeEach(() => {
    ruleFindOneByIdSpy = jest.spyOn(
      StatusPageMonitorGroupRuleService,
      "findOneById",
    );
    ruleFindBySpy = jest
      .spyOn(StatusPageMonitorGroupRuleService, "findBy")
      .mockResolvedValue([]);
    monitorGroupFindBySpy = jest.spyOn(MonitorGroupService, "findBy");
    monitorGroupFindOneByIdSpy = jest
      .spyOn(MonitorGroupService, "findOneById")
      .mockResolvedValue(null);
    resourceFindBySpy = jest
      .spyOn(StatusPageResourceService, "findBy")
      .mockResolvedValue([]);
    resourceCreateSpy = jest
      .spyOn(StatusPageResourceService, "create")
      .mockResolvedValue(new StatusPageResource());
    resourceDeleteSpy = jest
      .spyOn(StatusPageResourceService, "deleteOneById")
      .mockResolvedValue(1);
    resourceUpdateSpy = jest
      .spyOn(StatusPageResourceService, "updateOneById")
      .mockResolvedValue(1);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("adds every monitor group in the project that the rule matches, as one row each", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({ monitorGroupLabels: [LABEL_PAYMENTS_ID] }),
    );
    monitorGroupFindBySpy.mockResolvedValue([
      fakeMonitorGroup(GROUP_A_ID, { labels: [LABEL_PAYMENTS_ID] }),
      fakeMonitorGroup(GROUP_B_ID, { labels: [LABEL_PAYMENTS_ID] }),
    ]);

    const result: StatusPageMonitorGroupRuleSyncResult =
      await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
        statusPageMonitorGroupRuleId: RULE_ID,
      });

    expect(resourceCreateSpy).toHaveBeenCalledTimes(2);
    expect(result.monitorGroupIdsAdded.sort()).toEqual(
      [GROUP_A_ID.toString(), GROUP_B_ID.toString()].sort(),
    );
    expect(createdResource(resourceCreateSpy).monitorId).toBeUndefined();
  });

  it("narrows the read by the rule's labels when they are its only condition", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({ monitorGroupLabels: [LABEL_PAYMENTS_ID] }),
    );
    monitorGroupFindBySpy.mockResolvedValue([]);

    await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
      statusPageMonitorGroupRuleId: RULE_ID,
    });

    const query: { projectId: ObjectID; labels?: Array<ObjectID> } = (
      monitorGroupFindBySpy.mock.calls[0]![0] as {
        query: { projectId: ObjectID; labels?: Array<ObjectID> };
      }
    ).query;

    expect(query.projectId).toEqual(PROJECT_ID);
    expect(query.labels).toEqual([LABEL_PAYMENTS_ID]);
  });

  it("filters the project's monitor groups by the name pattern in memory", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({ monitorGroupNamePattern: "^team-" }),
    );
    monitorGroupFindBySpy.mockResolvedValue([
      fakeMonitorGroup(GROUP_A_ID, { name: "team-payments" }),
      fakeMonitorGroup(GROUP_B_ID, { name: "search" }),
    ]);

    const result: StatusPageMonitorGroupRuleSyncResult =
      await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
        statusPageMonitorGroupRuleId: RULE_ID,
      });

    expect(result.monitorGroupIdsAdded).toEqual([GROUP_A_ID.toString()]);
    expect(
      (
        monitorGroupFindBySpy.mock.calls[0]![0] as {
          query: { labels?: unknown };
        }
      ).query.labels,
    ).toBeUndefined();
  });

  it("stamps each row with the rule, the monitor group, its name and the rule's display options", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({
        monitorGroupNamePattern: ".*",
        statusPageGroupId: GROUP_ID,
        showCurrentStatus: false,
        showUptimePercent: true,
        showStatusHistoryChart: false,
        uptimePercentPrecision: UptimePrecision.TWO_DECIMAL,
      }),
    );
    monitorGroupFindBySpy.mockResolvedValue([
      fakeMonitorGroup(GROUP_A_ID, { name: "Payments" }),
    ]);

    await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
      statusPageMonitorGroupRuleId: RULE_ID,
    });

    const resource: StatusPageResource = createdResource(resourceCreateSpy);

    expect(resource.statusPageMonitorGroupRuleId).toEqual(RULE_ID);
    expect(resource.statusPageMonitorRuleId).toBeUndefined();
    expect(resource.monitorGroupId).toEqual(GROUP_A_ID);
    expect(resource.statusPageId).toEqual(STATUS_PAGE_ID);
    expect(resource.projectId).toEqual(PROJECT_ID);
    expect(resource.statusPageGroupId).toEqual(GROUP_ID);
    expect(resource.displayName).toBe("Payments");
    expect(resource.showCurrentStatus).toBe(false);
    expect(resource.showUptimePercent).toBe(true);
    expect(resource.showStatusHistoryChart).toBe(false);
    expect(resource.uptimePercentPrecision).toBe(UptimePrecision.TWO_DECIMAL);
  });

  it("defaults the display options on, as a monitor rule does", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({ monitorGroupNamePattern: ".*" }),
    );
    monitorGroupFindBySpy.mockResolvedValue([fakeMonitorGroup(GROUP_A_ID)]);

    await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
      statusPageMonitorGroupRuleId: RULE_ID,
    });

    const resource: StatusPageResource = createdResource(resourceCreateSpy);

    expect(resource.showCurrentStatus).toBe(true);
    expect(resource.showUptimePercent).toBe(true);
    expect(resource.showStatusHistoryChart).toBe(true);
    expect(resource.statusPageGroupId).toBeUndefined();
  });

  it("never adds a monitor group a person already added by hand, and never adopts its row", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({ monitorGroupNamePattern: ".*", statusPageGroupId: GROUP_ID }),
    );
    monitorGroupFindBySpy.mockResolvedValue([fakeMonitorGroup(GROUP_A_ID)]);
    resourceFindBySpy.mockResolvedValue([
      fakeResource({
        id: RESOURCE_A_ID,
        monitorGroupId: GROUP_A_ID,
        statusPageGroupId: OTHER_GROUP_ID,
      }),
    ]);

    const result: StatusPageMonitorGroupRuleSyncResult =
      await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
        statusPageMonitorGroupRuleId: RULE_ID,
      });

    expect(resourceCreateSpy).not.toHaveBeenCalled();
    expect(resourceUpdateSpy).not.toHaveBeenCalled();
    expect(resourceDeleteSpy).not.toHaveBeenCalled();
    expect(result.monitorGroupIdsAdded).toEqual([]);
  });

  it("never adds a monitor group another rule already put on the page", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({ monitorGroupNamePattern: ".*" }),
    );
    monitorGroupFindBySpy.mockResolvedValue([fakeMonitorGroup(GROUP_A_ID)]);
    resourceFindBySpy.mockResolvedValue([
      fakeResource({
        id: RESOURCE_A_ID,
        monitorGroupId: GROUP_A_ID,
        statusPageMonitorGroupRuleId: OTHER_RULE_ID,
      }),
    ]);

    await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
      statusPageMonitorGroupRuleId: RULE_ID,
    });

    expect(resourceCreateSpy).not.toHaveBeenCalled();
    expect(resourceDeleteSpy).not.toHaveBeenCalled();
  });

  it("removes the rows it owns whose monitor group stopped matching, and leaves everyone else's", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({ monitorGroupNamePattern: "^team-" }),
    );
    monitorGroupFindBySpy.mockResolvedValue([
      fakeMonitorGroup(GROUP_B_ID, { name: "search" }),
    ]);
    resourceFindBySpy.mockResolvedValue([
      // Owned, no longer matching: goes.
      fakeResource({
        id: RESOURCE_A_ID,
        monitorGroupId: GROUP_A_ID,
        statusPageMonitorGroupRuleId: RULE_ID,
      }),
      // Added by hand: stays, matching or not.
      fakeResource({ id: RESOURCE_B_ID, monitorGroupId: GROUP_B_ID }),
    ]);

    const result: StatusPageMonitorGroupRuleSyncResult =
      await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
        statusPageMonitorGroupRuleId: RULE_ID,
      });

    expect(resourceDeleteSpy).toHaveBeenCalledTimes(1);
    expect(
      (resourceDeleteSpy.mock.calls[0]![0] as { id: ObjectID }).id,
    ).toEqual(RESOURCE_A_ID);
    expect(result.statusPageResourceIdsRemoved).toEqual([
      RESOURCE_A_ID.toString(),
    ]);
    expect(result.monitorGroupIdsReleased).toEqual([GROUP_A_ID.toString()]);
  });

  it("never touches a monitor rule's rows, which show monitors", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({ monitorGroupNamePattern: ".*" }),
    );
    monitorGroupFindBySpy.mockResolvedValue([]);
    resourceFindBySpy.mockResolvedValue([
      fakeResource({
        id: RESOURCE_A_ID,
        monitorId: MONITOR_ID,
        statusPageMonitorRuleId: MONITOR_RULE_ID,
      }),
    ]);

    await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
      statusPageMonitorGroupRuleId: RULE_ID,
    });

    expect(resourceDeleteSpy).not.toHaveBeenCalled();
    expect(resourceUpdateSpy).not.toHaveBeenCalled();
  });

  it("a disabled rule takes off everything it added", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({ monitorGroupNamePattern: ".*", isEnabled: false }),
    );
    resourceFindBySpy.mockResolvedValue([
      fakeResource({
        id: RESOURCE_A_ID,
        monitorGroupId: GROUP_A_ID,
        statusPageMonitorGroupRuleId: RULE_ID,
      }),
      fakeResource({ id: RESOURCE_B_ID, monitorGroupId: GROUP_B_ID }),
    ]);

    await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
      statusPageMonitorGroupRuleId: RULE_ID,
    });

    expect(monitorGroupFindBySpy).not.toHaveBeenCalled();
    expect(resourceDeleteSpy).toHaveBeenCalledTimes(1);
    expect(
      (resourceDeleteSpy.mock.calls[0]![0] as { id: ObjectID }).id,
    ).toEqual(RESOURCE_A_ID);
  });

  it("moves and re-styles the rows it owns when the rule changes", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({
        monitorGroupNamePattern: ".*",
        statusPageGroupId: OTHER_GROUP_ID,
        showUptimePercent: false,
      }),
    );
    monitorGroupFindBySpy.mockResolvedValue([fakeMonitorGroup(GROUP_A_ID)]);
    resourceFindBySpy.mockResolvedValue([
      fakeResource({
        id: RESOURCE_A_ID,
        monitorGroupId: GROUP_A_ID,
        statusPageMonitorGroupRuleId: RULE_ID,
        statusPageGroupId: GROUP_ID,
        showUptimePercent: true,
      }),
    ]);

    const result: StatusPageMonitorGroupRuleSyncResult =
      await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
        statusPageMonitorGroupRuleId: RULE_ID,
      });

    expect(resourceUpdateSpy).toHaveBeenCalledTimes(1);

    const update: {
      id: ObjectID;
      data: { statusPageGroupId: ObjectID; showUptimePercent: boolean };
    } = resourceUpdateSpy.mock.calls[0]![0] as {
      id: ObjectID;
      data: { statusPageGroupId: ObjectID; showUptimePercent: boolean };
    };

    expect(update.id).toEqual(RESOURCE_A_ID);
    expect(update.data.statusPageGroupId).toEqual(OTHER_GROUP_ID);
    expect(update.data.showUptimePercent).toBe(false);
    expect(result.statusPageResourceIdsUpdated).toEqual([
      RESOURCE_A_ID.toString(),
    ]);
    expect(resourceCreateSpy).not.toHaveBeenCalled();
  });

  it("writes nothing when the rows it owns already agree with it", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({ monitorGroupNamePattern: ".*", statusPageGroupId: GROUP_ID }),
    );
    monitorGroupFindBySpy.mockResolvedValue([fakeMonitorGroup(GROUP_A_ID)]);
    resourceFindBySpy.mockResolvedValue([
      fakeResource({
        id: RESOURCE_A_ID,
        monitorGroupId: GROUP_A_ID,
        statusPageMonitorGroupRuleId: RULE_ID,
        statusPageGroupId: GROUP_ID,
      }),
    ]);

    await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
      statusPageMonitorGroupRuleId: RULE_ID,
    });

    expect(resourceCreateSpy).not.toHaveBeenCalled();
    expect(resourceUpdateSpy).not.toHaveBeenCalled();
    expect(resourceDeleteSpy).not.toHaveBeenCalled();
  });

  it("reads only the rule's own project's rows of the page", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({ monitorGroupNamePattern: ".*" }),
    );
    monitorGroupFindBySpy.mockResolvedValue([fakeMonitorGroup(GROUP_A_ID)]);

    await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
      statusPageMonitorGroupRuleId: RULE_ID,
    });

    expect(
      (resourceFindBySpy.mock.calls[0]![0] as { query: unknown }).query,
    ).toEqual({ statusPageId: STATUS_PAGE_ID, projectId: PROJECT_ID });
  });

  it("offers a monitor group it let go to the other rules on the page", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({ monitorGroupNamePattern: "^team-" }),
    );
    monitorGroupFindBySpy.mockResolvedValue([]);
    resourceFindBySpy.mockResolvedValue([
      fakeResource({
        id: RESOURCE_A_ID,
        monitorGroupId: GROUP_A_ID,
        statusPageMonitorGroupRuleId: RULE_ID,
      }),
    ]);
    monitorGroupFindOneByIdSpy.mockResolvedValue(
      fakeMonitorGroup(GROUP_A_ID, { name: "search" }),
    );

    await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
      statusPageMonitorGroupRuleId: RULE_ID,
    });

    expect(monitorGroupFindOneByIdSpy).toHaveBeenCalledTimes(1);
    expect(
      (monitorGroupFindOneByIdSpy.mock.calls[0]![0] as { id: ObjectID }).id,
    ).toEqual(GROUP_A_ID);
    expect(ruleFindBySpy).toHaveBeenCalledTimes(1);
  });

  it("does nothing for a rule that no longer exists", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(null);

    const result: StatusPageMonitorGroupRuleSyncResult =
      await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
        statusPageMonitorGroupRuleId: RULE_ID,
      });

    expect(result).toEqual({
      monitorGroupIdsAdded: [],
      statusPageResourceIdsRemoved: [],
      statusPageResourceIdsUpdated: [],
      monitorGroupIdsReleased: [],
    });
    expect(resourceFindBySpy).not.toHaveBeenCalled();
  });

  it("writes on behalf of whoever ran the rule", async () => {
    ruleFindOneByIdSpy.mockResolvedValue(
      fakeRule({ monitorGroupNamePattern: ".*" }),
    );
    monitorGroupFindBySpy.mockResolvedValue([fakeMonitorGroup(GROUP_A_ID)]);

    const props: DatabaseCommonInteractionProps = {
      userId: new ObjectID("99999999-9999-4999-8999-999999999999"),
      tenantId: PROJECT_ID,
    };

    await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
      statusPageMonitorGroupRuleId: RULE_ID,
      props: props,
    });

    const createProps: DatabaseCommonInteractionProps = (
      resourceCreateSpy.mock.calls[0]![0] as {
        props: DatabaseCommonInteractionProps;
      }
    ).props;

    expect(createProps.isRoot).toBe(true);
    expect(createProps.userId?.toString()).toBe(props.userId?.toString());
  });
});

describe("StatusPageMonitorGroupRuleEngineService.syncRulesForMonitorGroup", () => {
  let monitorGroupFindOneByIdSpy: jest.SpyInstance;
  let ruleFindBySpy: jest.SpyInstance;
  let resourceFindBySpy: jest.SpyInstance;
  let resourceCreateSpy: jest.SpyInstance;
  let resourceDeleteSpy: jest.SpyInstance;
  let resourceUpdateSpy: jest.SpyInstance;

  beforeEach(() => {
    monitorGroupFindOneByIdSpy = jest.spyOn(MonitorGroupService, "findOneById");
    ruleFindBySpy = jest.spyOn(StatusPageMonitorGroupRuleService, "findBy");
    resourceFindBySpy = jest
      .spyOn(StatusPageResourceService, "findBy")
      .mockResolvedValue([]);
    resourceCreateSpy = jest
      .spyOn(StatusPageResourceService, "create")
      .mockResolvedValue(new StatusPageResource());
    resourceDeleteSpy = jest
      .spyOn(StatusPageResourceService, "deleteOneById")
      .mockResolvedValue(1);
    resourceUpdateSpy = jest
      .spyOn(StatusPageResourceService, "updateOneById")
      .mockResolvedValue(1);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("adds a new monitor group to every page whose enabled rule matches it", async () => {
    monitorGroupFindOneByIdSpy.mockResolvedValue(
      fakeMonitorGroup(GROUP_A_ID, { labels: [LABEL_PAYMENTS_ID] }),
    );
    ruleFindBySpy.mockResolvedValue([
      fakeRule({ monitorGroupLabels: [LABEL_PAYMENTS_ID] }),
      fakeRule({ id: OTHER_RULE_ID, monitorGroupLabels: [LABEL_SEARCH_ID] }),
    ]);

    await StatusPageMonitorGroupRuleEngineService.syncRulesForMonitorGroup({
      monitorGroupId: GROUP_A_ID,
    });

    expect(resourceCreateSpy).toHaveBeenCalledTimes(1);
    expect(
      createdResource(resourceCreateSpy).statusPageMonitorGroupRuleId,
    ).toEqual(RULE_ID);
  });

  it("reads only the project's enabled rules", async () => {
    monitorGroupFindOneByIdSpy.mockResolvedValue(fakeMonitorGroup(GROUP_A_ID));
    ruleFindBySpy.mockResolvedValue([]);

    await StatusPageMonitorGroupRuleEngineService.syncRulesForMonitorGroup({
      monitorGroupId: GROUP_A_ID,
    });

    expect(
      (ruleFindBySpy.mock.calls[0]![0] as { query: unknown }).query,
    ).toEqual({ projectId: PROJECT_ID, isEnabled: true });
  });

  it("removes a monitor group whose name stopped matching the rule that added it", async () => {
    monitorGroupFindOneByIdSpy.mockResolvedValue(
      fakeMonitorGroup(GROUP_A_ID, { name: "renamed" }),
    );
    ruleFindBySpy.mockResolvedValue([
      fakeRule({ monitorGroupNamePattern: "^team-" }),
    ]);
    resourceFindBySpy.mockResolvedValue([
      fakeResource({
        id: RESOURCE_A_ID,
        monitorGroupId: GROUP_A_ID,
        statusPageMonitorGroupRuleId: RULE_ID,
      }),
    ]);

    await StatusPageMonitorGroupRuleEngineService.syncRulesForMonitorGroup({
      monitorGroupId: GROUP_A_ID,
    });

    expect(resourceDeleteSpy).toHaveBeenCalledTimes(1);
    expect(resourceCreateSpy).not.toHaveBeenCalled();
  });

  it("only looks at this monitor group's rows, never re-homing or removing others", async () => {
    monitorGroupFindOneByIdSpy.mockResolvedValue(
      fakeMonitorGroup(GROUP_A_ID, { name: "team-payments" }),
    );
    ruleFindBySpy.mockResolvedValue([
      fakeRule({
        monitorGroupNamePattern: "^team-",
        statusPageGroupId: OTHER_GROUP_ID,
      }),
    ]);
    resourceFindBySpy.mockResolvedValue([
      // This group's own row, in a drifted group: left for a rule edit.
      fakeResource({
        id: RESOURCE_A_ID,
        monitorGroupId: GROUP_A_ID,
        statusPageMonitorGroupRuleId: RULE_ID,
        statusPageGroupId: GROUP_ID,
      }),
      // Another monitor group the rule owns that no longer matches: not this sync's.
      fakeResource({
        id: RESOURCE_B_ID,
        monitorGroupId: GROUP_B_ID,
        statusPageMonitorGroupRuleId: RULE_ID,
      }),
    ]);

    await StatusPageMonitorGroupRuleEngineService.syncRulesForMonitorGroup({
      monitorGroupId: GROUP_A_ID,
    });

    expect(resourceUpdateSpy).not.toHaveBeenCalled();
    expect(resourceDeleteSpy).not.toHaveBeenCalled();
    expect(resourceCreateSpy).not.toHaveBeenCalled();
  });

  /*
   * Two rules on one page can match the same monitor group; only the first
   * adds it. When it stops matching the owning rule but still matches the
   * other, it must stay on the page whichever order the rules are read in.
   */
  it.each([
    ["owning rule first", false],
    ["claiming rule first", true],
  ])(
    "keeps a monitor group on the page when one rule lets it go and another still claims it (%s)",
    async (_order: string, reversed: boolean) => {
      monitorGroupFindOneByIdSpy.mockResolvedValue(
        fakeMonitorGroup(GROUP_A_ID, { labels: [LABEL_SEARCH_ID] }),
      );

      const rules: Array<StatusPageMonitorGroupRule> = [
        fakeRule({ monitorGroupLabels: [LABEL_PAYMENTS_ID] }),
        fakeRule({ id: OTHER_RULE_ID, monitorGroupLabels: [LABEL_SEARCH_ID] }),
      ];

      ruleFindBySpy.mockResolvedValue(reversed ? rules.reverse() : rules);

      let deleted: boolean = false;

      resourceFindBySpy.mockImplementation(async () => {
        return deleted
          ? []
          : [
              fakeResource({
                id: RESOURCE_A_ID,
                monitorGroupId: GROUP_A_ID,
                statusPageMonitorGroupRuleId: RULE_ID,
              }),
            ];
      });
      resourceDeleteSpy.mockImplementation(async () => {
        deleted = true;
        return 1;
      });

      await StatusPageMonitorGroupRuleEngineService.syncRulesForMonitorGroup({
        monitorGroupId: GROUP_A_ID,
      });

      expect(resourceDeleteSpy).toHaveBeenCalledTimes(1);
      expect(resourceCreateSpy).toHaveBeenCalledTimes(1);
      expect(
        createdResource(resourceCreateSpy).statusPageMonitorGroupRuleId,
      ).toEqual(OTHER_RULE_ID);
    },
  );

  it("keeps syncing the other rules when one fails", async () => {
    monitorGroupFindOneByIdSpy.mockResolvedValue(
      fakeMonitorGroup(GROUP_A_ID, { name: "team-payments" }),
    );
    ruleFindBySpy.mockResolvedValue([
      fakeRule({ monitorGroupNamePattern: ".*" }),
      fakeRule({ id: OTHER_RULE_ID, monitorGroupNamePattern: ".*" }),
    ]);

    let calls: number = 0;

    resourceFindBySpy.mockImplementation(async () => {
      calls++;

      if (calls === 3) {
        throw new Error("database went away");
      }

      return [];
    });

    await expect(
      StatusPageMonitorGroupRuleEngineService.syncRulesForMonitorGroup({
        monitorGroupId: GROUP_A_ID,
      }),
    ).resolves.toBeDefined();

    expect(resourceCreateSpy).toHaveBeenCalledTimes(1);
  });

  it("does nothing for a monitor group that no longer exists", async () => {
    monitorGroupFindOneByIdSpy.mockResolvedValue(null);

    const results: Array<StatusPageMonitorGroupRuleSyncResult> =
      await StatusPageMonitorGroupRuleEngineService.syncRulesForMonitorGroup({
        monitorGroupId: GROUP_A_ID,
      });

    expect(results).toEqual([]);
    expect(ruleFindBySpy).not.toHaveBeenCalled();
  });
});

describe("StatusPageMonitorGroupRuleEngineService.removeResourcesAddedByRule", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("deletes the rule's own rows, read by the ownership marker", async () => {
    const findBy: jest.SpyInstance = jest
      .spyOn(StatusPageResourceService, "findBy")
      .mockResolvedValue([
        fakeResource({ id: RESOURCE_A_ID, monitorGroupId: GROUP_A_ID }),
        fakeResource({ id: RESOURCE_B_ID, monitorGroupId: GROUP_B_ID }),
      ]);
    const deleteOne: jest.SpyInstance = jest
      .spyOn(StatusPageResourceService, "deleteOneById")
      .mockResolvedValue(1);

    const removed: Array<string> =
      await StatusPageMonitorGroupRuleEngineService.removeResourcesAddedByRule({
        statusPageMonitorGroupRuleId: RULE_ID,
      });

    expect((findBy.mock.calls[0]![0] as { query: unknown }).query).toEqual({
      statusPageMonitorGroupRuleId: RULE_ID,
    });
    expect(deleteOne).toHaveBeenCalledTimes(2);
    expect(removed).toEqual([
      RESOURCE_A_ID.toString(),
      RESOURCE_B_ID.toString(),
    ]);
  });
});
