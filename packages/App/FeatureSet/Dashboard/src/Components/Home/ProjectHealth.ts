import { HomeCounts } from "./HomeOverviewData";
import IconProp from "Common/Types/Icon/IconProp";
import {
  PluralTemplate,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * The one-line answer Home leads with: is anything wrong in this project,
 * and if so, how badly. The strip under it has the five numbers; this picks
 * the one that matters most and says it in words.
 *
 * Pure, so every combination of counts can be tested without a renderer.
 * The copy is English, looked up where it is drawn (ProjectHealthCard), so a
 * language switch re-renders it.
 *
 * Filtered by owner (#12701), the counts are what the Owner chip matches,
 * and the line says what is open among them as it says what is open in the
 * project. Only the verdict that nothing is open is worded apart: "All
 * systems operational" over one team's records would speak for every other
 * team's too, and "Nothing is being monitored yet" with a button to create
 * the first monitor would answer a filter with a setup. The words name the
 * filter, never "the owners you picked": the chip also matches what they do
 * not own, what has no owner and what has any.
 */

export enum ProjectHealthKind {
  // At least one incident is open: users are affected.
  Incidents = "incidents",
  // No incident, but alerts, monitors or SLOs need someone to look.
  NeedsAttention = "needs-attention",
  // Nothing is wrong, and maintenance is in progress.
  Maintenance = "maintenance",
  // Monitors exist, and nothing is open.
  Operational = "operational",
  // Nothing is monitored yet, and nothing is open.
  NotSetUp = "not-set-up",
  // Filtered by owner, and nothing the owner filter matches is open (#12701).
  OwnersClear = "owners-clear",
}

export enum ProjectHealthTone {
  Danger = "danger",
  Warning = "warning",
  Info = "info",
  Success = "success",
  Neutral = "neutral",
}

/*
 * Copy that is either fixed or depends on a count. A fixed sentence is never
 * written as a plural: a language whose "one" form also covers 21 (Russian)
 * would otherwise be handed an English "one" sentence that cannot be right.
 */
export type ProjectHealthText =
  | { text: string }
  | { plural: PluralTemplate; count: number };

export interface ProjectHealth {
  kind: ProjectHealthKind;
  tone: ProjectHealthTone;
  icon: IconProp;
  headline: ProjectHealthText;
  summary: ProjectHealthText;
}

export const INCIDENTS_HEADLINE: PluralTemplate = {
  one: "{{count}} active incident",
  other: "{{count}} active incidents",
};

export const INCIDENTS_SUMMARY: string = translationKey(
  "Your users are affected. Open an incident to see who is responding and to post updates.",
);

export const NEEDS_ATTENTION_HEADLINE: PluralTemplate = {
  one: "{{count}} issue needs attention",
  other: "{{count}} issues need attention",
};

export const NEEDS_ATTENTION_SUMMARY: string = translationKey(
  "No incident is open, but your team should take a look before users notice.",
);

export const MAINTENANCE_HEADLINE: PluralTemplate = {
  one: "{{count}} maintenance event in progress",
  other: "{{count}} maintenance events in progress",
};

export const MAINTENANCE_SUMMARY: string = translationKey(
  "Everything else is operational, and there are no open incidents or alerts.",
);

export const OPERATIONAL_HEADLINE: string = translationKey(
  "All systems operational",
);

export const OPERATIONAL_SUMMARY: PluralTemplate = {
  one: "{{count}} monitor is operational, and there are no open incidents or alerts.",
  other:
    "{{count}} monitors are operational, and there are no open incidents or alerts.",
};

export const ACTIVE_PRODUCTS_OPERATIONAL_SUMMARY: PluralTemplate = {
  one: "{{count}} active product is running, and there are no open incidents, alerts, or issues.",
  other:
    "{{count}} active products are running, and there are no open incidents, alerts, or issues.",
};

export const NOT_SET_UP_HEADLINE: string = translationKey(
  "Nothing is being monitored yet",
);

export const NOT_SET_UP_SUMMARY: string = translationKey(
  "Create a monitor and OneUptime will check your website, API or server around the clock, and tell you the moment something goes wrong.",
);

export const OWNERS_CLEAR_HEADLINE: string = translationKey(
  "Nothing open matches the owner filter",
);

export const OWNERS_CLEAR_SUMMARY: string = translationKey(
  "Clear the filter to see the whole project.",
);

// Under every other verdict while Home is filtered by owner.
export const OWNERS_SCOPE_NOTE: string = translationKey(
  "Counting only what matches the owner filter.",
);

// What Home is narrowed to, if anything.
export interface ProjectHealthOptions {
  /*
   * The counts are what the Owner chip matches, not the whole project's
   * (#12701).
   */
  isFilteredByOwner?: boolean | undefined;
}

/*
 * Alerts, monitors that are not operational, SLOs whose budget is burning,
 * and open work from active products (security cases, playbook approvals,
 * data issues, unresolved exceptions, AI insights): problems for the team,
 * not yet declared as user-facing incidents.
 */
export const getIssuesNeedingAttentionCount: (counts: HomeCounts) => number = (
  counts: HomeCounts,
): number => {
  return (
    Math.max(0, counts.activeAlerts) +
    Math.max(0, counts.notOperationalMonitors) +
    Math.max(0, counts.slosNeedingAttention) +
    Math.max(0, counts.openSecurityCases || 0) +
    Math.max(0, counts.pendingSecurityApprovals || 0) +
    Math.max(0, counts.openDataSecurityIssues || 0) +
    Math.max(0, counts.openDataObservabilityIssues || 0) +
    Math.max(0, counts.unresolvedExceptions || 0) +
    Math.max(0, counts.newAiInsights || 0)
  );
};

export const getProjectHealth: (
  counts: HomeCounts,
  options?: ProjectHealthOptions,
) => ProjectHealth = (
  counts: HomeCounts,
  options?: ProjectHealthOptions,
): ProjectHealth => {
  const activeIncidents: number = Math.max(0, counts.activeIncidents);

  if (activeIncidents > 0) {
    return {
      kind: ProjectHealthKind.Incidents,
      tone: ProjectHealthTone.Danger,
      icon: IconProp.Alert,
      headline: { plural: INCIDENTS_HEADLINE, count: activeIncidents },
      summary: { text: INCIDENTS_SUMMARY },
    };
  }

  const issues: number = getIssuesNeedingAttentionCount(counts);

  if (issues > 0) {
    return {
      kind: ProjectHealthKind.NeedsAttention,
      tone: ProjectHealthTone.Warning,
      icon: IconProp.ExclaimationCircle,
      headline: { plural: NEEDS_ATTENTION_HEADLINE, count: issues },
      summary: { text: NEEDS_ATTENTION_SUMMARY },
    };
  }

  const ongoingMaintenance: number = Math.max(0, counts.ongoingMaintenance);

  if (ongoingMaintenance > 0) {
    return {
      kind: ProjectHealthKind.Maintenance,
      tone: ProjectHealthTone.Info,
      icon: IconProp.Clock,
      headline: { plural: MAINTENANCE_HEADLINE, count: ongoingMaintenance },
      summary: { text: MAINTENANCE_SUMMARY },
    };
  }

  /*
   * Nothing the owner filter matches is open. Whether the project has
   * monitors, or uses other products, is the project's to say, unfiltered.
   */
  if (options?.isFilteredByOwner) {
    return {
      kind: ProjectHealthKind.OwnersClear,
      tone: ProjectHealthTone.Success,
      icon: IconProp.CheckCircle,
      headline: { text: OWNERS_CLEAR_HEADLINE },
      summary: { text: OWNERS_CLEAR_SUMMARY },
    };
  }

  const totalMonitors: number = Math.max(0, counts.totalMonitors);
  const activeProductsCount: number = Math.max(
    0,
    counts.activeProductsCount || 0,
  );

  /*
   * "All systems operational" over zero monitors AND zero active products
   * would read as though something were watching and had found nothing wrong
   * - the wrong impression for a brand-new project. When a project has no
   * synthetic monitors yet IS actively using other products (Kubernetes,
   * Logs, Hosts, Security Events, etc.), report it as operational instead of
   * falsely claiming nothing is being monitored (#11668).
   */
  if (totalMonitors === 0 && activeProductsCount === 0) {
    return {
      kind: ProjectHealthKind.NotSetUp,
      tone: ProjectHealthTone.Neutral,
      icon: IconProp.AltGlobe,
      headline: { text: NOT_SET_UP_HEADLINE },
      summary: { text: NOT_SET_UP_SUMMARY },
    };
  }

  if (totalMonitors === 0) {
    return {
      kind: ProjectHealthKind.Operational,
      tone: ProjectHealthTone.Success,
      icon: IconProp.CheckCircle,
      headline: { text: OPERATIONAL_HEADLINE },
      summary: {
        plural: ACTIVE_PRODUCTS_OPERATIONAL_SUMMARY,
        count: activeProductsCount,
      },
    };
  }

  return {
    kind: ProjectHealthKind.Operational,
    tone: ProjectHealthTone.Success,
    icon: IconProp.CheckCircle,
    headline: { text: OPERATIONAL_HEADLINE },
    summary: { plural: OPERATIONAL_SUMMARY, count: totalMonitors },
  };
};

// The copy in the reader's language.
export const translateProjectHealthText: (
  translator: Translator,
  value: ProjectHealthText,
) => string = (translator: Translator, value: ProjectHealthText): string => {
  if ("plural" in value) {
    return translator.translatePlural(value.plural, value.count);
  }

  return translator.translateText(value.text) || value.text;
};
