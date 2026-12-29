import { describe, expect, test } from "@jest/globals";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import MonitorType from "../../../Types/Monitor/MonitorType";
import {
  RULE_CRITERIA_SCHEMA_VERSION,
  RuleCriteriaOperator,
} from "../../../Types/Rules/RuleCriteria";
import {
  getRuleStages,
  SimulatedRuleItem,
  SimulatedRuleResult,
  SimulatedRuleStageKey,
  SimulatedStageDefinition,
  SimulatedStageResult,
  simulateEventRules,
  SimulationResult,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/Rules/EventRuleSimulator";

describe("EventRuleSimulator", () => {
  test("defines exact 8-stage execution order for incidents and alerts", () => {
    expect(
      getRuleStages("incident").map((s: SimulatedStageDefinition): string => {
        return s.key;
      }),
    ).toEqual([
      "privacy",
      "owner",
      "label",
      "onCall",
      "runbook",
      "sla",
      "reminder",
      "grouping",
    ]);

    expect(
      getRuleStages("alert").map((s: SimulatedStageDefinition): string => {
        return s.key;
      }),
    ).toEqual([
      "privacy",
      "owner",
      "label",
      "onCall",
      "runbook",
      "alertToIncident",
      "reminder",
      "grouping",
    ]);
  });

  test("evaluates structured RuleCriteria (All/Any) and legacy patterns, skipping disabled rules", () => {
    const rulesByStage: Partial<
      Record<SimulatedRuleStageKey, Array<SimulatedRuleItem>>
    > = {
      privacy: [
        {
          id: "priv-1",
          name: "Security Incidents Private",
          isEnabled: true,
          criteria: {
            schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
            filterCondition: FilterCondition.All,
            filters: [
              {
                field: "incidentTitlePattern",
                operator: RuleCriteriaOperator.Contains,
                value: "auth",
              },
              {
                field: "incidentSeverities",
                operator: RuleCriteriaOperator.HasAnyOf,
                value: ["sev-1"],
              },
            ],
          },
        },
        {
          id: "priv-disabled",
          name: "Disabled Privacy Rule",
          isEnabled: false,
          titlePattern: "*",
        },
      ],
      owner: [
        {
          id: "own-1",
          name: "Payments Team Owner",
          isEnabled: true,
          titlePattern: "auth-*",
          ownerTeamNames: ["Security"],
          ownerUserNames: ["Alice"],
        },
        {
          id: "own-2",
          name: "Database Team Owner",
          isEnabled: true,
          titlePattern: "postgres*",
          ownerTeamNames: ["Database"],
        },
      ],
    };

    const result: SimulationResult = simulateEventRules({
      eventKind: "incident",
      input: {
        title: "auth-service 5xx spike",
        description: "Login failures in us-east-1",
        severityId: "sev-1",
        severityName: "Critical",
        labelIds: [],
      },
      rulesByStage,
    });

    const privacyStage: SimulatedStageResult = result.stages.find(
      (s: SimulatedStageResult): boolean => {
        return s.stage.key === "privacy";
      },
    )!;
    expect(privacyStage.enabledCount).toBe(1);
    expect(privacyStage.totalCount).toBe(2);
    expect(privacyStage.matchedCount).toBe(1);
    expect(privacyStage.rules[0]!.status).toBe("matched");
    expect(privacyStage.rules[1]!.status).toBe("disabled");

    const ownerStage: SimulatedStageResult = result.stages.find(
      (s: SimulatedStageResult): boolean => {
        return s.stage.key === "owner";
      },
    )!;
    expect(ownerStage.rules[0]!.status).toBe("matched");
    expect(ownerStage.rules[1]!.status).toBe("not-matched");

    expect(result.summary.isPrivate).toBe(true);
    expect(result.summary.ownerTeams).toEqual(["Security"]);
    expect(result.summary.ownerUsers).toEqual(["Alice"]);
    expect(result.summary.totalRulesEvaluated).toBe(4);
    expect(result.summary.totalRulesMatched).toBe(2);
  });

  test("cascades labels added in Stage 3 to unlock downstream stages 4-8", () => {
    const rulesByStage: Partial<
      Record<SimulatedRuleStageKey, Array<SimulatedRuleItem>>
    > = {
      label: [
        {
          id: "lbl-1",
          name: "Tag Checkout as Tier-0",
          isEnabled: true,
          titlePattern: "*checkout*",
          labelsToAdd: [{ id: "label-tier0", name: "tier-0" }],
        },
      ],
      onCall: [
        {
          id: "oc-1",
          name: "Page Tier-0 On-Call",
          isEnabled: true,
          labelIds: ["label-tier0"],
          onCallPolicyNames: ["Primary SRE"],
        },
      ],
      runbook: [
        {
          id: "rb-1",
          name: "Tier-0 Diagnostics",
          isEnabled: true,
          labelIds: ["label-tier0"],
          runbookNames: ["Collect Thread Dumps"],
        },
      ],
      sla: [
        {
          id: "sla-1",
          name: "Tier-0 5m Response SLA",
          isEnabled: true,
          order: 1,
          labelIds: ["label-tier0"],
          responseTimeInMinutes: 5,
          resolutionTimeInMinutes: 60,
        },
      ],
    };

    const result: SimulationResult = simulateEventRules({
      eventKind: "incident",
      input: {
        title: "Checkout API 500 errors",
        labelIds: [],
      },
      rulesByStage,
    });

    expect(result.summary.addedLabels).toEqual([
      { id: "label-tier0", name: "tier-0" },
    ]);
    expect(result.summary.onCallPolicies).toEqual(["Primary SRE"]);
    expect(result.summary.runbooks).toEqual(["Collect Thread Dumps"]);
    expect(result.summary.slaRule).toEqual({
      ruleName: "Tier-0 5m Response SLA",
      responseTimeInMinutes: 5,
      resolutionTimeInMinutes: 60,
    });

    const onCallRuleResult: SimulatedRuleResult = result.stages.find(
      (s: SimulatedStageResult): boolean => {
        return s.stage.key === "onCall";
      },
    )!.rules[0]!;
    expect(onCallRuleResult.status).toBe("matched");
    expect(onCallRuleResult.usedCascadedLabels).toBe(true);
  });

  test("enforces first-match-wins by order for SLA, Alert-to-Incident, Reminder, and Grouping stages", () => {
    const rulesByStage: Partial<
      Record<SimulatedRuleStageKey, Array<SimulatedRuleItem>>
    > = {
      alertToIncident: [
        {
          id: "ai-2",
          name: "Catch-all Incident Escalation",
          isEnabled: true,
          order: 2,
          titlePattern: "*",
          incidentSeverityName: "Major",
          declareAfterInMinutes: 10,
        },
        {
          id: "ai-1",
          name: "Critical Immediate Escalation",
          isEnabled: true,
          order: 1,
          severityIds: ["sev-crit"],
          incidentSeverityName: "Critical",
          declareAfterInMinutes: 0,
        },
      ],
      grouping: [
        {
          id: "grp-1",
          name: "Group By Monitor",
          isEnabled: true,
          order: 1,
          monitorIds: ["mon-1"],
          episodeTitleTemplate: "{{monitor.name}} storm",
          timeWindowMinutes: 15,
        },
        {
          id: "grp-2",
          name: "Fallback Grouping",
          isEnabled: true,
          order: 2,
          titlePattern: "*",
          episodeTitleTemplate: "General Alerts",
        },
      ],
    };

    const result: SimulationResult = simulateEventRules({
      eventKind: "alert",
      input: {
        title: "High error rate",
        severityId: "sev-crit",
        monitorId: "mon-1",
        labelIds: [],
      },
      rulesByStage,
    });

    const incidentStage: SimulatedStageResult = result.stages.find(
      (s: SimulatedStageResult): boolean => {
        return s.stage.key === "alertToIncident";
      },
    )!;
    expect(incidentStage.rules[0]!.rule.id).toBe("ai-1");
    expect(incidentStage.rules[0]!.status).toBe("matched");
    expect(incidentStage.rules[1]!.rule.id).toBe("ai-2");
    expect(incidentStage.rules[1]!.status).toBe("matched-skipped");
    expect(result.summary.alertToIncidentRule).toEqual({
      ruleName: "Critical Immediate Escalation",
      incidentSeverityName: "Critical",
      declareAfterInMinutes: 0,
    });

    const groupingStage: SimulatedStageResult = result.stages.find(
      (s: SimulatedStageResult): boolean => {
        return s.stage.key === "grouping";
      },
    )!;
    expect(groupingStage.rules[0]!.status).toBe("matched");
    expect(groupingStage.rules[1]!.status).toBe("matched-skipped");
    expect(result.summary.groupingRule).toEqual({
      ruleName: "Group By Monitor",
      episodeTitleTemplate: "{{monitor.name}} storm",
    });
  });

  /*
   * A label rule can be for one type of monitor (#13775), as an alert
   * grouping rule could already: the simulator says what the server does,
   * whichever way the rule says it.
   */
  describe("a rule for one type of monitor", () => {
    const forCertificates: (
      operator: RuleCriteriaOperator,
    ) => SimulatedRuleItem = (
      operator: RuleCriteriaOperator,
    ): SimulatedRuleItem => {
      return {
        id: "label-type",
        name: "Certificates",
        isEnabled: true,
        criteria: {
          schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
          filterCondition: FilterCondition.All,
          filters: [
            {
              field: "monitorType",
              operator: operator,
              value: MonitorType.SSLCertificate,
            },
          ],
        },
        labelsToAdd: [{ id: "label-tls", name: "tls" }],
      };
    };

    const addedLabels: (
      rule: SimulatedRuleItem,
      monitorType: string | undefined,
    ) => Array<string> = (
      rule: SimulatedRuleItem,
      monitorType: string | undefined,
    ): Array<string> => {
      return simulateEventRules({
        eventKind: "alert",
        input: {
          title: "Certificate expires in 10 days",
          monitorType: monitorType,
          labelIds: [],
        },
        rulesByStage: { label: [rule] },
      }).summary.addedLabels.map((label: { name: string }): string => {
        return label.name;
      });
    };

    test("by a condition", () => {
      const is: SimulatedRuleItem = forCertificates(
        RuleCriteriaOperator.Equals,
      );
      const isNot: SimulatedRuleItem = forCertificates(
        RuleCriteriaOperator.NotEquals,
      );

      expect(addedLabels(is, MonitorType.SSLCertificate)).toEqual(["tls"]);
      expect(addedLabels(is, MonitorType.Ping)).toEqual([]);
      expect(addedLabels(is, undefined)).toEqual([]);
      expect(addedLabels(isNot, MonitorType.SSLCertificate)).toEqual([]);
      expect(addedLabels(isNot, MonitorType.Ping)).toEqual(["tls"]);
    });

    test("by its setting", () => {
      const rule: SimulatedRuleItem = {
        id: "label-type",
        name: "Certificates",
        isEnabled: true,
        monitorType: MonitorType.SSLCertificate,
        labelsToAdd: [{ id: "label-tls", name: "tls" }],
      };

      expect(addedLabels(rule, MonitorType.SSLCertificate)).toEqual(["tls"]);
      expect(addedLabels(rule, "ssl certificate")).toEqual(["tls"]);
      expect(addedLabels(rule, MonitorType.Ping)).toEqual([]);
      expect(addedLabels(rule, undefined)).toEqual([]);
      // Left empty, it is for every type.
      expect(addedLabels({ ...rule, monitorType: " " }, undefined)).toEqual([
        "tls",
      ]);
    });
  });
});
