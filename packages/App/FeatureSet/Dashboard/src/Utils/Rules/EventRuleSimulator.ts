import RuleCriteria, {
  RuleCriteriaFilter,
  RuleCriteriaOperator,
} from "Common/Types/Rules/RuleCriteria";
import { RuleCriteriaMatcher } from "Common/Utils/Rules/RuleCriteriaMatcher";
import RulePatternMatchUtil from "Common/Utils/Rules/RulePatternMatchUtil";
import { getGlobalTranslator } from "Common/UI/Utils/TranslateTemplate";
import { formatCompactDurationInMinutes } from "../CompactDuration";

export type SimulatedEventKind = "incident" | "alert";

export type SimulatedRuleStageKey =
  | "privacy"
  | "owner"
  | "label"
  | "onCall"
  | "runbook"
  | "sla"
  | "alertToIncident"
  | "reminder"
  | "grouping";

export type SimulatedStageMatchMode = "all-matches" | "first-match";

export interface SimulatedStageDefinition {
  key: SimulatedRuleStageKey;
  order: number;
  title: string;
  description: string;
  matchMode: SimulatedStageMatchMode;
  cascadesLabels?: boolean | undefined;
}

export interface SimulatedEventInput {
  title: string;
  description?: string | undefined;
  severityId?: string | undefined;
  severityName?: string | undefined;
  monitorId?: string | undefined;
  monitorName?: string | undefined;
  monitorDescription?: string | undefined;
  monitorType?: string | undefined;
  monitorLabelIds?: Array<string> | undefined;
  labelIds: Array<string>;
}

export interface SimulatedLabelItem {
  id: string;
  name: string;
}

export interface SimulatedRuleItem {
  id: string;
  name: string;
  description?: string | undefined;
  isEnabled: boolean;
  order?: number | undefined;
  criteria?: RuleCriteria | null | undefined;
  monitorIds?: Array<string> | undefined;
  severityIds?: Array<string> | undefined;
  labelIds?: Array<string> | undefined;
  monitorLabelIds?: Array<string> | undefined;
  titlePattern?: string | undefined;
  descriptionPattern?: string | undefined;
  monitorNamePattern?: string | undefined;
  monitorDescriptionPattern?: string | undefined;
  // Label, owner, privacy and alert grouping rules can be for one type of monitor.
  monitorType?: string | undefined;
  // Outcomes by stage:
  ownerTeamNames?: Array<string> | undefined;
  ownerUserNames?: Array<string> | undefined;
  labelsToAdd?: Array<SimulatedLabelItem> | undefined;
  onCallPolicyNames?: Array<string> | undefined;
  runbookNames?: Array<string> | undefined;
  responseTimeInMinutes?: number | undefined;
  resolutionTimeInMinutes?: number | undefined;
  incidentSeverityName?: string | undefined;
  declareAfterInMinutes?: number | undefined;
  reminderIntervalInMinutes?: number | undefined;
  episodeTitleTemplate?: string | undefined;
  timeWindowMinutes?: number | undefined;
}

export type SimulatedRuleStatus =
  | "matched"
  | "matched-skipped"
  | "not-matched"
  | "disabled";

export interface SimulatedRuleResult {
  rule: SimulatedRuleItem;
  status: SimulatedRuleStatus;
  effectSummary: string;
  usedCascadedLabels: boolean;
}

export interface SimulatedStageResult {
  stage: SimulatedStageDefinition;
  rules: Array<SimulatedRuleResult>;
  matchedCount: number;
  enabledCount: number;
  totalCount: number;
}

export interface SimulationSummary {
  isPrivate: boolean;
  ownerTeams: Array<string>;
  ownerUsers: Array<string>;
  addedLabels: Array<SimulatedLabelItem>;
  onCallPolicies: Array<string>;
  runbooks: Array<string>;
  slaRule?:
    | {
        ruleName: string;
        responseTimeInMinutes?: number | undefined;
        resolutionTimeInMinutes?: number | undefined;
      }
    | undefined;
  alertToIncidentRule?:
    | {
        ruleName: string;
        incidentSeverityName?: string | undefined;
        declareAfterInMinutes?: number | undefined;
      }
    | undefined;
  reminderRule?:
    | {
        ruleName: string;
        reminderIntervalInMinutes?: number | undefined;
      }
    | undefined;
  groupingRule?:
    | {
        ruleName: string;
        episodeTitleTemplate?: string | undefined;
      }
    | undefined;
  totalRulesEvaluated: number;
  totalRulesMatched: number;
}

export interface SimulationResult {
  eventKind: SimulatedEventKind;
  stages: Array<SimulatedStageResult>;
  summary: SimulationSummary;
}

/*
 * Exact server-side execution order verified against IncidentService.ts and
 * AlertService.ts: Privacy -> Owners -> Labels (cascades to downstream stages)
 * -> On-Call -> Runbooks -> SLA / Alert-to-Incident -> Reminders -> Grouping.
 */
export const INCIDENT_RULE_STAGES: ReadonlyArray<SimulatedStageDefinition> = [
  {
    key: "privacy",
    order: 1,
    title: "Privacy Rules",
    description:
      "Marks matching incidents private before notifications or status page updates run.",
    matchMode: "all-matches",
  },
  {
    key: "owner",
    order: 2,
    title: "Owner Rules",
    description: "Assigns owning teams and users to matching incidents.",
    matchMode: "all-matches",
  },
  {
    key: "label",
    order: 3,
    title: "Label Rules",
    description:
      "Applies labels automatically. Downstream rules (stages 4–8) see labels added here.",
    matchMode: "all-matches",
    cascadesLabels: true,
  },
  {
    key: "onCall",
    order: 4,
    title: "On-Call Rules",
    description: "Attaches and pages on-call policies for matching incidents.",
    matchMode: "all-matches",
  },
  {
    key: "runbook",
    order: 5,
    title: "Runbook Rules",
    description: "Starts automated runbooks for matching incidents.",
    matchMode: "all-matches",
  },
  {
    key: "sla",
    order: 6,
    title: "SLA Rules",
    description:
      "Assigns response and resolution SLA targets. First matching rule by order wins.",
    matchMode: "first-match",
  },
  {
    key: "reminder",
    order: 7,
    title: "Reminder Rules",
    description:
      "Schedules recurring reminders while an incident stays open. First matching rule wins.",
    matchMode: "first-match",
  },
  {
    key: "grouping",
    order: 8,
    title: "Grouping Rules",
    description:
      "Groups related incidents into episodes. First matching rule by priority wins.",
    matchMode: "first-match",
  },
];

export const ALERT_RULE_STAGES: ReadonlyArray<SimulatedStageDefinition> = [
  {
    key: "privacy",
    order: 1,
    title: "Privacy Rules",
    description:
      "Marks matching alerts private so only their owners, Project Admins and Project Owners can view them.",
    matchMode: "all-matches",
  },
  {
    key: "owner",
    order: 2,
    title: "Owner Rules",
    description: "Assigns owning teams and users to matching alerts.",
    matchMode: "all-matches",
  },
  {
    key: "label",
    order: 3,
    title: "Label Rules",
    description:
      "Applies labels automatically. Downstream rules (stages 4–8) see labels added here.",
    matchMode: "all-matches",
    cascadesLabels: true,
  },
  {
    key: "onCall",
    order: 4,
    title: "On-Call Rules",
    description: "Attaches and pages on-call policies for matching alerts.",
    matchMode: "all-matches",
  },
  {
    key: "runbook",
    order: 5,
    title: "Runbook Rules",
    description: "Starts automated runbooks for matching alerts.",
    matchMode: "all-matches",
  },
  {
    key: "alertToIncident",
    order: 6,
    title: "Incident Rules",
    description:
      "Automatically declares an incident from matching alerts. First matching rule wins.",
    matchMode: "first-match",
  },
  {
    key: "reminder",
    order: 7,
    title: "Reminder Rules",
    description:
      "Schedules recurring reminders while an alert stays open. First matching rule wins.",
    matchMode: "first-match",
  },
  {
    key: "grouping",
    order: 8,
    title: "Grouping Rules",
    description:
      "Groups noisy alerts into episodes to cut alert fatigue. First matching rule by priority wins.",
    matchMode: "first-match",
  },
];

export function getRuleStages(
  eventKind: SimulatedEventKind,
): ReadonlyArray<SimulatedStageDefinition> {
  return eventKind === "incident" ? INCIDENT_RULE_STAGES : ALERT_RULE_STAGES;
}

function normalizeIds(ids: Array<string> | undefined): Array<string> {
  if (!ids) {
    return [];
  }

  return ids
    .map((id: string): string => {
      return id.trim();
    })
    .filter((id: string): boolean => {
      return id.length > 0;
    });
}

function matchesRelationOperator(data: {
  operator: RuleCriteriaOperator;
  actualIds: Array<string>;
  expectedIds: Array<string>;
}): boolean {
  const actualSet: Set<string> = new Set(data.actualIds);

  if (data.operator === RuleCriteriaOperator.HasAnyOf) {
    return data.expectedIds.some((id: string): boolean => {
      return actualSet.has(id);
    });
  }

  if (data.operator === RuleCriteriaOperator.HasAllOf) {
    return data.expectedIds.every((id: string): boolean => {
      return actualSet.has(id);
    });
  }

  if (data.operator === RuleCriteriaOperator.HasNoneOf) {
    return !data.expectedIds.some((id: string): boolean => {
      return actualSet.has(id);
    });
  }

  return false;
}

function matchesTextOperator(data: {
  operator: RuleCriteriaOperator;
  actual: string;
  expected: string;
}): boolean {
  const actualLower: string = data.actual.toLowerCase();
  const expectedLower: string = data.expected.toLowerCase();

  switch (data.operator) {
    case RuleCriteriaOperator.Equals:
      return actualLower === expectedLower;
    case RuleCriteriaOperator.NotEquals:
      return actualLower !== expectedLower;
    case RuleCriteriaOperator.Contains:
      return actualLower.includes(expectedLower);
    case RuleCriteriaOperator.DoesNotContain:
      return !actualLower.includes(expectedLower);
    case RuleCriteriaOperator.MatchesPattern:
      return RulePatternMatchUtil.matches(data.actual, data.expected);
    case RuleCriteriaOperator.DoesNotMatchPattern:
      return !RulePatternMatchUtil.matches(data.actual, data.expected);
    default:
      return false;
  }
}

function matchesStructuredFilter(
  filter: RuleCriteriaFilter,
  input: SimulatedEventInput,
  effectiveLabelIds: Array<string>,
): boolean {
  const field: string = filter.field;
  const operator: RuleCriteriaOperator = filter.operator;
  const value: unknown = filter.value;

  if (Array.isArray(value)) {
    const expectedIds: Array<string> = normalizeIds(value as Array<string>);

    if (field === "monitors") {
      return matchesRelationOperator({
        operator,
        actualIds: input.monitorId ? [input.monitorId] : [],
        expectedIds,
      });
    }

    if (field === "incidentSeverities" || field === "alertSeverities") {
      return matchesRelationOperator({
        operator,
        actualIds: input.severityId ? [input.severityId] : [],
        expectedIds,
      });
    }

    if (
      field === "incidentLabels" ||
      field === "alertLabels" ||
      field === "labels"
    ) {
      return matchesRelationOperator({
        operator,
        actualIds: effectiveLabelIds,
        expectedIds,
      });
    }

    if (field === "monitorLabels") {
      return matchesRelationOperator({
        operator,
        actualIds: normalizeIds(input.monitorLabelIds),
        expectedIds,
      });
    }

    return false;
  }

  if (typeof value === "string") {
    if (
      field === "incidentTitlePattern" ||
      field === "alertTitlePattern" ||
      field === "titlePattern"
    ) {
      return matchesTextOperator({
        operator,
        actual: input.title || "",
        expected: value,
      });
    }

    if (
      field === "incidentDescriptionPattern" ||
      field === "alertDescriptionPattern" ||
      field === "descriptionPattern"
    ) {
      return matchesTextOperator({
        operator,
        actual: input.description || "",
        expected: value,
      });
    }

    if (field === "monitorNamePattern") {
      return matchesTextOperator({
        operator,
        actual: input.monitorName || "",
        expected: value,
      });
    }

    if (field === "monitorDescriptionPattern") {
      return matchesTextOperator({
        operator,
        actual: input.monitorDescription || "",
        expected: value,
      });
    }

    if (field === "monitorType") {
      return matchesTextOperator({
        operator,
        actual: input.monitorType || "",
        expected: value,
      });
    }
  }

  return false;
}

function matchesLegacyFields(
  rule: SimulatedRuleItem,
  input: SimulatedEventInput,
  effectiveLabelIds: Array<string>,
): boolean {
  const monitorIds: Array<string> = normalizeIds(rule.monitorIds);

  if (monitorIds.length > 0) {
    if (!input.monitorId || !monitorIds.includes(input.monitorId)) {
      return false;
    }
  }

  const severityIds: Array<string> = normalizeIds(rule.severityIds);

  if (severityIds.length > 0) {
    if (!input.severityId || !severityIds.includes(input.severityId)) {
      return false;
    }
  }

  const requiredLabelIds: Array<string> = normalizeIds(rule.labelIds);

  if (requiredLabelIds.length > 0) {
    const labelSet: Set<string> = new Set(effectiveLabelIds);
    const hasMatch: boolean = requiredLabelIds.some((id: string): boolean => {
      return labelSet.has(id);
    });

    if (!hasMatch) {
      return false;
    }
  }

  const requiredMonitorLabelIds: Array<string> = normalizeIds(
    rule.monitorLabelIds,
  );

  if (requiredMonitorLabelIds.length > 0) {
    const monitorLabelSet: Set<string> = new Set(
      normalizeIds(input.monitorLabelIds),
    );
    const hasMatch: boolean = requiredMonitorLabelIds.some(
      (id: string): boolean => {
        return monitorLabelSet.has(id);
      },
    );

    if (!hasMatch) {
      return false;
    }
  }

  if (
    rule.titlePattern &&
    rule.titlePattern.trim().length > 0 &&
    !RulePatternMatchUtil.matches(input.title, rule.titlePattern)
  ) {
    return false;
  }

  if (
    rule.descriptionPattern &&
    rule.descriptionPattern.trim().length > 0 &&
    !RulePatternMatchUtil.matches(
      input.description || "",
      rule.descriptionPattern,
    )
  ) {
    return false;
  }

  if (
    rule.monitorNamePattern &&
    rule.monitorNamePattern.trim().length > 0 &&
    !RulePatternMatchUtil.matches(
      input.monitorName || "",
      rule.monitorNamePattern,
    )
  ) {
    return false;
  }

  if (
    rule.monitorDescriptionPattern &&
    rule.monitorDescriptionPattern.trim().length > 0 &&
    !RulePatternMatchUtil.matches(
      input.monitorDescription || "",
      rule.monitorDescriptionPattern,
    )
  ) {
    return false;
  }

  const wantedMonitorType: string = (rule.monitorType || "").trim();

  if (
    wantedMonitorType.length > 0 &&
    wantedMonitorType.toLowerCase() !== (input.monitorType || "").toLowerCase()
  ) {
    return false;
  }

  return true;
}

export function doesRuleMatchSample(
  rule: SimulatedRuleItem,
  input: SimulatedEventInput,
  effectiveLabelIds: Array<string>,
): boolean {
  if (rule.criteria !== undefined && rule.criteria !== null) {
    return RuleCriteriaMatcher.matchesSync({
      criteria: rule.criteria,
      emptyResult: true,
      matchesFilter: (filter: RuleCriteriaFilter): boolean => {
        return matchesStructuredFilter(filter, input, effectiveLabelIds);
      },
    });
  }

  return matchesLegacyFields(rule, input, effectiveLabelIds);
}

function buildEffectSummary(
  stageKey: SimulatedRuleStageKey,
  rule: SimulatedRuleItem,
): string {
  switch (stageKey) {
    case "privacy":
      return "Marks private";
    case "owner": {
      const owners: Array<string> = [
        ...(rule.ownerTeamNames || []),
        ...(rule.ownerUserNames || []),
      ];
      return owners.length > 0 ? owners.join(", ") : "Assigns owners";
    }
    case "label": {
      const names: Array<string> = (rule.labelsToAdd || []).map(
        (label: SimulatedLabelItem): string => {
          return label.name;
        },
      );
      return names.length > 0 ? names.join(", ") : "Applies labels";
    }
    case "onCall": {
      const policies: Array<string> = rule.onCallPolicyNames || [];
      return policies.length > 0 ? policies.join(", ") : "Pages on-call policy";
    }
    case "runbook": {
      const runbooks: Array<string> = rule.runbookNames || [];
      return runbooks.length > 0 ? runbooks.join(", ") : "Runs runbook";
    }
    case "sla": {
      const language: string = getGlobalTranslator().language;
      const parts: Array<string> = [];
      if (rule.responseTimeInMinutes) {
        parts.push(
          `Response ${formatCompactDurationInMinutes(rule.responseTimeInMinutes, language)}`,
        );
      }
      if (rule.resolutionTimeInMinutes) {
        parts.push(
          `Resolution ${formatCompactDurationInMinutes(rule.resolutionTimeInMinutes, language)}`,
        );
      }
      return parts.length > 0 ? parts.join(" · ") : "Applies SLA target";
    }
    case "alertToIncident": {
      const language: string = getGlobalTranslator().language;
      const parts: Array<string> = [];
      if (rule.incidentSeverityName) {
        parts.push(rule.incidentSeverityName);
      }
      if (rule.declareAfterInMinutes && rule.declareAfterInMinutes > 0) {
        parts.push(
          `after ${formatCompactDurationInMinutes(rule.declareAfterInMinutes, language)}`,
        );
      } else {
        parts.push("immediately");
      }
      return `Declares incident (${parts.join(", ")})`;
    }
    case "reminder": {
      const language: string = getGlobalTranslator().language;
      return rule.reminderIntervalInMinutes
        ? `Reminds every ${formatCompactDurationInMinutes(rule.reminderIntervalInMinutes, language)}`
        : "Schedules reminders";
    }
    case "grouping":
      return rule.episodeTitleTemplate
        ? `Groups into "${rule.episodeTitleTemplate}"`
        : "Groups into episode";
  }
}

function dedupeStrings(values: Array<string>): Array<string> {
  return Array.from(
    new Set(
      values.filter((value: string): boolean => {
        return value.trim().length > 0;
      }),
    ),
  );
}

/*
 * Simulates the full ordered rule pipeline for a sample Incident or Alert.
 * Pure and side-effect free: evaluates structured RuleCriteria and legacy
 * criteria fields, tracks first-match-wins vs all-matches semantics, and
 * cascades labels added in Stage 3 to Stages 4–8 just like the server does.
 */
export function simulateEventRules(data: {
  eventKind: SimulatedEventKind;
  input: SimulatedEventInput;
  rulesByStage: Partial<
    Record<SimulatedRuleStageKey, Array<SimulatedRuleItem>>
  >;
}): SimulationResult {
  const stageDefinitions: ReadonlyArray<SimulatedStageDefinition> =
    getRuleStages(data.eventKind);
  const initialLabelIds: Array<string> = normalizeIds(data.input.labelIds);
  const effectiveLabelIds: Set<string> = new Set<string>(initialLabelIds);

  const summary: SimulationSummary = {
    isPrivate: false,
    ownerTeams: [],
    ownerUsers: [],
    addedLabels: [],
    onCallPolicies: [],
    runbooks: [],
    totalRulesEvaluated: 0,
    totalRulesMatched: 0,
  };

  const addedLabelsById: Map<string, SimulatedLabelItem> = new Map();
  const stageResults: Array<SimulatedStageResult> = [];

  for (const stage of stageDefinitions) {
    const rawRules: Array<SimulatedRuleItem> = [
      ...(data.rulesByStage[stage.key] || []),
    ];

    if (stage.matchMode === "first-match") {
      rawRules.sort((a: SimulatedRuleItem, b: SimulatedRuleItem): number => {
        return (
          (a.order ?? Number.MAX_SAFE_INTEGER) -
          (b.order ?? Number.MAX_SAFE_INTEGER)
        );
      });
    }

    const currentLabelIds: Array<string> = Array.from(effectiveLabelIds);
    const hasCascadedLabels: boolean =
      currentLabelIds.length > initialLabelIds.length;
    let firstMatchWon: boolean = false;
    let matchedCount: number = 0;
    let enabledCount: number = 0;
    const ruleResults: Array<SimulatedRuleResult> = [];

    for (const rule of rawRules) {
      summary.totalRulesEvaluated += 1;

      if (!rule.isEnabled) {
        ruleResults.push({
          rule,
          status: "disabled",
          effectSummary: buildEffectSummary(stage.key, rule),
          usedCascadedLabels: false,
        });
        continue;
      }

      enabledCount += 1;
      const matchedWithCurrent: boolean = doesRuleMatchSample(
        rule,
        data.input,
        currentLabelIds,
      );

      if (!matchedWithCurrent) {
        ruleResults.push({
          rule,
          status: "not-matched",
          effectSummary: buildEffectSummary(stage.key, rule),
          usedCascadedLabels: false,
        });
        continue;
      }

      const usedCascadedLabels: boolean =
        hasCascadedLabels &&
        !doesRuleMatchSample(rule, data.input, initialLabelIds);

      if (stage.matchMode === "first-match" && firstMatchWon) {
        ruleResults.push({
          rule,
          status: "matched-skipped",
          effectSummary: buildEffectSummary(stage.key, rule),
          usedCascadedLabels,
        });
        continue;
      }

      firstMatchWon = true;
      matchedCount += 1;
      summary.totalRulesMatched += 1;

      ruleResults.push({
        rule,
        status: "matched",
        effectSummary: buildEffectSummary(stage.key, rule),
        usedCascadedLabels,
      });

      switch (stage.key) {
        case "privacy":
          summary.isPrivate = true;
          break;
        case "owner":
          summary.ownerTeams = dedupeStrings([
            ...summary.ownerTeams,
            ...(rule.ownerTeamNames || []),
          ]);
          summary.ownerUsers = dedupeStrings([
            ...summary.ownerUsers,
            ...(rule.ownerUserNames || []),
          ]);
          break;
        case "label":
          for (const label of rule.labelsToAdd || []) {
            if (label.id) {
              effectiveLabelIds.add(label.id);
              addedLabelsById.set(label.id, label);
            }
          }
          break;
        case "onCall":
          summary.onCallPolicies = dedupeStrings([
            ...summary.onCallPolicies,
            ...(rule.onCallPolicyNames || []),
          ]);
          break;
        case "runbook":
          summary.runbooks = dedupeStrings([
            ...summary.runbooks,
            ...(rule.runbookNames || []),
          ]);
          break;
        case "sla":
          summary.slaRule = {
            ruleName: rule.name,
            responseTimeInMinutes: rule.responseTimeInMinutes,
            resolutionTimeInMinutes: rule.resolutionTimeInMinutes,
          };
          break;
        case "alertToIncident":
          summary.alertToIncidentRule = {
            ruleName: rule.name,
            incidentSeverityName: rule.incidentSeverityName,
            declareAfterInMinutes: rule.declareAfterInMinutes,
          };
          break;
        case "reminder":
          summary.reminderRule = {
            ruleName: rule.name,
            reminderIntervalInMinutes: rule.reminderIntervalInMinutes,
          };
          break;
        case "grouping":
          summary.groupingRule = {
            ruleName: rule.name,
            episodeTitleTemplate: rule.episodeTitleTemplate,
          };
          break;
      }
    }

    stageResults.push({
      stage,
      rules: ruleResults,
      matchedCount,
      enabledCount,
      totalCount: rawRules.length,
    });
  }

  summary.addedLabels = Array.from(addedLabelsById.values());

  return {
    eventKind: data.eventKind,
    stages: stageResults,
    summary,
  };
}
