/*
 * Avoid pulling native isolated-vm through MonitorTemplateUtil -> VMAPI.
 */
jest.mock("isolated-vm", () => {
  return {};
});

import Alert from "../../../Models/DatabaseModels/Alert";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorGroup from "../../../Models/DatabaseModels/MonitorGroup";
import MonitorGroupResource from "../../../Models/DatabaseModels/MonitorGroupResource";
import AlertGroupingEngineService from "../../../Server/Services/AlertGroupingEngineService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import MonitorGroupResourceService from "../../../Server/Services/MonitorGroupResourceService";
import MonitorGroupService from "../../../Server/Services/MonitorGroupService";
import MonitorService from "../../../Server/Services/MonitorService";
import WhoIsToldService from "../../../Server/Services/WhoIsToldService";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import {
  WhoIsToldBreak,
  WhoIsToldBreakKind,
  WhoIsToldChannels,
  WhoIsToldFix,
  WhoIsToldMonitorGroupResult,
  WhoIsToldOwnersSource,
  WhoIsToldPolicy,
  WhoIsToldResult,
  WhoIsToldWorkflowTrigger,
  WhoIsToldWorkspaceEventKind,
  getWhoIsToldBreaks,
  redactWhoIsTold,
} from "../../../Types/Monitor/WhoIsTold";
import ObjectID from "../../../Types/ObjectID";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import { OnCallTestPageRecordKind } from "../../../Types/OnCallDutyPolicy/OnCallTestPage";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { getJestSpyOn } from "../../Spy";

const ALL_CHANNELS_ON: WhoIsToldChannels = {
  isBillingEnabled: false,
  isSmsOn: true,
  isCallOn: true,
  isWhatsAppOn: true,
  isTelegramOn: true,
  hasOwnTwilioForSms: false,
  hasOwnTwilioForCalls: false,
  serverCanSendEmail: true,
  serverCanSendSms: true,
  serverCanCall: true,
};

const PROJECT_ID: ObjectID = new ObjectID(
  "aaaa0000-0000-4000-8000-000000000001",
);
const GROUP_ID: ObjectID = new ObjectID("aaaa0000-0000-4000-8000-000000000002");
const MONITOR_A: ObjectID = new ObjectID(
  "aaaa0000-0000-4000-8000-000000000011",
);
const MONITOR_B: ObjectID = new ObjectID(
  "aaaa0000-0000-4000-8000-000000000012",
);
const POLICY_ID: string = "bbbb0000-0000-4000-8000-000000000001";
const USER_A: string = "cccc0000-0000-4000-8000-000000000001";
const RULE_ID: string = "dddd0000-0000-4000-8000-000000000001";
const INCIDENT_RULE_ID: string = "dddd0000-0000-4000-8000-000000000002";
const WORKFLOW_ID: string = "eeee0000-0000-4000-8000-000000000001";
const PARENT_MONITOR_ID: string = "ffff0000-0000-4000-8000-000000000001";
const MAINT_ID: string = "99990000-0000-4000-8000-000000000001";
const GROUPING_RULE_ID: string = "88880000-0000-4000-8000-000000000001";

const buildBaseResult: () => WhoIsToldResult = (): WhoIsToldResult => {
  return {
    monitorId: MONITOR_A.toString(),
    monitorName: "Checkout API",
    checkedAt: "2026-11-29T12:00:00.000Z",
    criteria: [
      {
        id: "crit-1",
        name: "Down",
        statusName: "Offline",
        statusColor: "#ef4444",
        statusWorkspaceRules: [
          {
            id: RULE_ID,
            name: "Ops Slack status",
            workspaceType: WorkspaceType.Slack,
            channelNames: ["#ops-alerts"],
            createsNewChannel: false,
            eventKind: WhoIsToldWorkspaceEventKind.MonitorStatus,
          },
        ],
        events: [
          {
            kind: OnCallTestPageRecordKind.Incident,
            title: "Checkout API is down",
            severityName: "Critical",
            owners: {
              source: WhoIsToldOwnersSource.Named,
              userNames: ["Alice"],
              teamNames: [],
            },
            ownerRules: [],
            rules: [],
            policies: [
              {
                id: POLICY_ID,
                name: "Primary On-Call",
                isHidden: false,
                isNamedByCriteria: true,
                ruleIds: [],
                levelCount: 2,
                people: [
                  {
                    userId: USER_A,
                    name: "Alice",
                    channels: [OnCallPageChannel.Email],
                    isFallback: false,
                    isReachable: true,
                  },
                ],
                notPaged: [],
                laterLevels: [
                  {
                    order: 2,
                    escalateAfterInMinutes: 15,
                    people: [],
                    notPaged: ["Backup Schedule has nobody on call right now"],
                  },
                ],
                repeatPolicy: {
                  isEnabled: true,
                  repeatTimes: 0,
                  isBroken: true,
                },
              },
            ],
            statusPages: [],
            workspaceRules: [
              {
                id: INCIDENT_RULE_ID,
                name: "Incident Slack",
                workspaceType: WorkspaceType.Slack,
                channelNames: ["#incidents"],
                createsNewChannel: true,
                eventKind: WhoIsToldWorkspaceEventKind.Incident,
              },
            ],
            groupingRule: {
              id: GROUPING_RULE_ID,
              name: "Checkout Episode Grouping",
              kind: OnCallTestPageRecordKind.Incident,
              episodePolicies: [{ id: POLICY_ID, name: "Primary On-Call" }],
            },
          },
        ],
      },
    ],
    channels: ALL_CHANNELS_ON,
    breaks: [],
    workflows: [
      {
        id: WORKFLOW_ID,
        name: "Create Jira ticket",
        trigger: WhoIsToldWorkflowTrigger.IncidentCreated,
      },
    ],
    dependencies: [
      {
        monitorId: PARENT_MONITOR_ID,
        monitorName: "Core Database",
        currentStatusName: "Offline",
        isCurrentlySuppressing: true,
      },
    ],
    maintenanceWindows: [
      {
        id: MAINT_ID,
        title: "Database upgrade",
        isOngoing: true,
        suppressesAlerts: true,
      },
    ],
  };
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("WhoIsTold blind spots: Level 2+ escalation & broken repeat loops", () => {
  test("flags PolicyLaterLevelReachesNobody and PolicyBrokenRepeatLoop as explicit chain breaks", () => {
    const base: WhoIsToldResult = buildBaseResult();

    const breaks: Array<WhoIsToldBreak> = getWhoIsToldBreaks({
      criteria: base.criteria,
      channels: ALL_CHANNELS_ON,
      projectHasIncidentOnCallRules: true,
      projectHasAlertOnCallRules: true,
      projectHasOnCallPolicies: true,
    });

    const laterLevelBreak: WhoIsToldBreak | undefined = breaks.find(
      (b: WhoIsToldBreak): boolean => {
        return b.kind === WhoIsToldBreakKind.PolicyLaterLevelReachesNobody;
      },
    );
    const repeatBreak: WhoIsToldBreak | undefined = breaks.find(
      (b: WhoIsToldBreak): boolean => {
        return b.kind === WhoIsToldBreakKind.PolicyBrokenRepeatLoop;
      },
    );

    expect(laterLevelBreak).toBeDefined();
    expect(laterLevelBreak?.levelOrder).toBe(2);
    expect(laterLevelBreak?.policyId).toBe(POLICY_ID);
    expect(laterLevelBreak?.fix).toBe(WhoIsToldFix.OnCallPolicy);

    expect(repeatBreak).toBeDefined();
    expect(repeatBreak?.policyId).toBe(POLICY_ID);
    expect(repeatBreak?.fix).toBe(WhoIsToldFix.OnCallPolicy);
  });

  test("does not flag PolicyLaterLevelReachesNobody when Level 2 reaches at least one person", () => {
    const base: WhoIsToldResult = buildBaseResult();
    base.criteria[0]!.events[0]!.policies[0]!.laterLevels = [
      {
        order: 2,
        escalateAfterInMinutes: 15,
        people: [
          {
            userId: "cccc0000-0000-4000-8000-000000000002",
            name: "Bob",
            channels: [OnCallPageChannel.Email],
            isFallback: false,
            isReachable: true,
          },
        ],
        notPaged: [],
      },
    ];
    base.criteria[0]!.events[0]!.policies[0]!.repeatPolicy = {
      isEnabled: true,
      repeatTimes: 3,
      isBroken: false,
    };

    const breaks: Array<WhoIsToldBreak> = getWhoIsToldBreaks({
      criteria: base.criteria,
      channels: ALL_CHANNELS_ON,
      projectHasIncidentOnCallRules: true,
      projectHasAlertOnCallRules: true,
      projectHasOnCallPolicies: true,
    });

    expect(
      breaks.some((b: WhoIsToldBreak): boolean => {
        return (
          b.kind === WhoIsToldBreakKind.PolicyLaterLevelReachesNobody ||
          b.kind === WhoIsToldBreakKind.PolicyBrokenRepeatLoop
        );
      }),
    ).toBe(false);
  });
});

describe("WhoIsTold blind spots: caller redaction for all 5 new fields", () => {
  test("hides unreadable workspace rules, workflows, dependencies, maintenance windows, and grouping rules", () => {
    const base: WhoIsToldResult = buildBaseResult();

    const redacted: WhoIsToldResult = redactWhoIsTold({
      result: base,
      readablePolicyIds: new Set<string>(),
      readableStatusPageIds: new Set<string>(),
      readableRuleIds: new Set<string>(),
      readableOwnerRuleIds: new Set<string>(),
      readableWorkspaceRuleIds: new Set<string>(),
      readableWorkflowIds: new Set<string>(),
      readableMonitorIds: new Set<string>(),
      readableMaintenanceIds: new Set<string>(),
      readableGroupingRuleIds: new Set<string>(),
    });

    // Hidden policy strips laterLevels and repeatPolicy
    const policy: WhoIsToldPolicy =
      redacted.criteria[0]!.events[0]!.policies[0]!;
    expect(policy.isHidden).toBe(true);
    expect(policy.laterLevels).toBeUndefined();
    expect(policy.repeatPolicy).toBeUndefined();

    // Workspace notification rules lose name and channel names
    expect(redacted.criteria[0]!.statusWorkspaceRules?.[0]?.name).toBe("");
    expect(
      redacted.criteria[0]!.statusWorkspaceRules?.[0]?.channelNames,
    ).toEqual([]);
    expect(redacted.criteria[0]!.events[0]!.workspaceRules?.[0]?.name).toBe("");
    expect(
      redacted.criteria[0]!.events[0]!.workspaceRules?.[0]?.channelNames,
    ).toEqual([]);

    // Grouping rule loses name and hidden episode policy names
    expect(redacted.criteria[0]!.events[0]!.groupingRule?.name).toBe("");
    expect(
      redacted.criteria[0]!.events[0]!.groupingRule?.episodePolicies[0]?.name,
    ).toBe("");

    // Workflows, upstream dependencies, and maintenance windows hide titles/names
    expect(redacted.workflows?.[0]?.name).toBe("");
    expect(redacted.dependencies?.[0]?.monitorName).toBe("");
    expect(redacted.dependencies?.[0]?.currentStatusName).toBeUndefined();
    expect(redacted.dependencies?.[0]?.isCurrentlySuppressing).toBe(true);
    expect(redacted.maintenanceWindows?.[0]?.title).toBe("");
    expect(redacted.maintenanceWindows?.[0]?.isOngoing).toBe(true);
  });
});

describe("Grouping engine read-only matching helpers", () => {
  test("AlertGroupingEngineService.findMatchingRule picks the first matching enabled rule", async () => {
    const alert: Alert = new Alert();
    alert.monitorId = MONITOR_A;
    alert.title = "High latency";

    const nonMatchingRule: AlertGroupingRule = new AlertGroupingRule(
      ObjectID.generate(),
    );
    nonMatchingRule.name = "Other monitor only";
    nonMatchingRule.monitors = [new Monitor(MONITOR_B)];

    const matchingRule: AlertGroupingRule = new AlertGroupingRule(
      new ObjectID(GROUPING_RULE_ID),
    );
    matchingRule.name = "Checkout monitor rule";
    matchingRule.monitors = [new Monitor(MONITOR_A)];

    const found: AlertGroupingRule | null =
      await AlertGroupingEngineService.findMatchingRule({
        alert,
        rules: [nonMatchingRule, matchingRule],
      });

    expect(found?.id?.toString()).toBe(GROUPING_RULE_ID);
  });

  test("IncidentGroupingEngineService.findMatchingRule picks the first matching enabled rule", async () => {
    const incident: Incident = new Incident();
    incident.monitors = [new Monitor(MONITOR_A)];
    incident.title = "Checkout down";

    const matchingRule: IncidentGroupingRule = new IncidentGroupingRule(
      new ObjectID(GROUPING_RULE_ID),
    );
    matchingRule.name = "All checkout incidents";
    matchingRule.monitors = [new Monitor(MONITOR_A)];

    const found: IncidentGroupingRule | null =
      await IncidentGroupingEngineService.findMatchingRule({
        incident,
        rules: [matchingRule],
      });

    expect(found?.id?.toString()).toBe(GROUPING_RULE_ID);
  });
});

describe("WhoIsToldService.getForMonitorGroup", () => {
  test("aggregates member monitors, counts gaps and suppressions, and hides unreadable members", async () => {
    const props: DatabaseCommonInteractionProps = {
      tenantId: PROJECT_ID,
      userId: new ObjectID(USER_A),
    };

    const group: MonitorGroup = new MonitorGroup(GROUP_ID);
    group.name = "Core Checkout";
    getJestSpyOn(MonitorGroupService, "findOneBy").mockResolvedValue(group);

    const resA: MonitorGroupResource = new MonitorGroupResource(
      ObjectID.generate(),
    );
    resA.monitorId = MONITOR_A;
    const resB: MonitorGroupResource = new MonitorGroupResource(
      ObjectID.generate(),
    );
    resB.monitorId = MONITOR_B;

    getJestSpyOn(MonitorGroupResourceService, "findBy").mockResolvedValue([
      resA,
      resB,
    ]);

    // Caller can read MONITOR_A only (not MONITOR_B)
    const monitorARecord: Monitor = new Monitor(MONITOR_A);
    monitorARecord.name = "Checkout API";
    getJestSpyOn(MonitorService, "findBy").mockResolvedValue([monitorARecord]);

    const resultA: WhoIsToldResult = buildBaseResult();
    resultA.breaks = getWhoIsToldBreaks({
      criteria: resultA.criteria,
      channels: ALL_CHANNELS_ON,
      projectHasIncidentOnCallRules: true,
      projectHasAlertOnCallRules: true,
      projectHasOnCallPolicies: true,
    });

    getJestSpyOn(WhoIsToldService, "getForMonitor").mockResolvedValue(resultA);

    const summary: WhoIsToldMonitorGroupResult =
      await WhoIsToldService.getForMonitorGroup({
        projectId: PROJECT_ID,
        monitorGroupId: GROUP_ID,
        props,
      });

    expect(summary.monitorGroupName).toBe("Core Checkout");
    expect(summary.monitorCount).toBe(2);
    expect(summary.readableMonitorCount).toBe(1);
    expect(summary.monitorsWithBreaksCount).toBe(1);
    expect(summary.monitors).toHaveLength(1);
    expect(summary.monitors[0]?.monitorName).toBe("Checkout API");
    expect(summary.monitors[0]?.isSuppressedByDependency).toBe(true);
    expect(summary.monitors[0]?.hasOngoingMaintenance).toBe(true);
    expect(summary.monitors[0]?.workflowCount).toBe(1);
    expect(summary.monitors[0]?.workspaceRuleCount).toBe(2);
  });

  /*
   * #12124: a member whose incidents page nobody themselves, but are paged
   * through the episode their grouping rule opens, pages that episode's
   * policies and people - the group's row says so, never "nobody".
   */
  test("a member paged only through the episode its grouping rule opens counts the episode's policies and people", async () => {
    const props: DatabaseCommonInteractionProps = {
      tenantId: PROJECT_ID,
      userId: new ObjectID(USER_A),
    };

    const group: MonitorGroup = new MonitorGroup(GROUP_ID);
    group.name = "Core Checkout";
    getJestSpyOn(MonitorGroupService, "findOneBy").mockResolvedValue(group);

    const resource: MonitorGroupResource = new MonitorGroupResource(
      ObjectID.generate(),
    );
    resource.monitorId = MONITOR_A;
    getJestSpyOn(MonitorGroupResourceService, "findBy").mockResolvedValue([
      resource,
    ]);

    const monitorRecord: Monitor = new Monitor(MONITOR_A);
    monitorRecord.name = "Checkout API";
    getJestSpyOn(MonitorService, "findBy").mockResolvedValue([monitorRecord]);

    const result: WhoIsToldResult = buildBaseResult();
    const event: WhoIsToldResult["criteria"][number]["events"][number] =
      result.criteria[0]!.events[0]!;
    const episodePolicy: WhoIsToldPolicy = {
      ...event.policies[0]!,
      name: "Checkout Episode On-Call",
      isNamedByCriteria: false,
      laterLevels: [],
      repeatPolicy: undefined,
    };
    const hiddenPolicy: WhoIsToldPolicy = {
      ...episodePolicy,
      id: "bbbb0000-0000-4000-8000-000000000002",
      name: "",
      isHidden: true,
      people: [],
    };

    event.policies = [];
    event.groupingRule = {
      ...event.groupingRule!,
      episodePolicies: [],
      episode: {
        rules: [{ id: RULE_ID, name: "Page for checkout episodes" }],
        policies: [episodePolicy, hiddenPolicy],
      },
    };
    result.breaks = getWhoIsToldBreaks({
      criteria: result.criteria,
      channels: ALL_CHANNELS_ON,
      projectHasIncidentOnCallRules: true,
      projectHasAlertOnCallRules: true,
      projectHasOnCallPolicies: true,
    });

    getJestSpyOn(WhoIsToldService, "getForMonitor").mockResolvedValue(result);

    const summary: WhoIsToldMonitorGroupResult =
      await WhoIsToldService.getForMonitorGroup({
        projectId: PROJECT_ID,
        monitorGroupId: GROUP_ID,
        props,
      });

    expect(summary.monitors[0]?.breakCount).toBe(0);
    expect(summary.monitorsWithBreaksCount).toBe(0);
    expect(summary.monitors[0]?.policyNames).toEqual([
      "Checkout Episode On-Call",
    ]);
    expect(summary.monitors[0]?.hasHiddenPolicy).toBe(true);
    expect(summary.monitors[0]?.reachablePeopleCount).toBe(1);
  });
});
