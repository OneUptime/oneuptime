import { CriteriaAlert } from "Common/Types/Monitor/CriteriaAlert";
import { CriteriaIncident } from "Common/Types/Monitor/CriteriaIncident";
import { CheckOn, FilterType } from "Common/Types/Monitor/CriteriaFilter";
import MonitorCriteria from "Common/Types/Monitor/MonitorCriteria";
import MonitorType from "Common/Types/Monitor/MonitorType";
import TelemetryAlertRuleUtil, {
  TelemetryAlertRule,
  TelemetryAlertRuleAction,
} from "Common/Types/Monitor/TelemetryAlertRule";
import ObjectID from "Common/Types/ObjectID";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  buildAlert,
  buildIncident,
  getRecipes,
  getRuleNameFromFilter,
  getStatusForAction,
  TelemetryRuleRecipe,
  TelemetryRuleSeeds,
} from "./TelemetryRuleRecipes";

/*
 * How a rule's other words follow an edit of the rule.
 *
 * A rule's criteria name and the title of what it opens were written for
 * the rule they came with: "Log Count is above 10", "Checkout: too many
 * errors", or - on a monitor made before the rule editor - "Check if
 * Checkout is offline" and "Checkout is offline". Change the rule, and a
 * name or title OneUptime wrote follows it, so a monitor never opens an
 * incident called "is offline" for too many errors. A recipe's title says
 * what kind of rule it is ("too many errors"), so it stays while the rule
 * stays that kind - a new number or window - and follows when it becomes
 * another. Words a person typed are theirs, and stay.
 */

export const opensIncident: (action: TelemetryAlertRuleAction) => boolean = (
  action: TelemetryAlertRuleAction,
): boolean => {
  return (
    action === TelemetryAlertRuleAction.Incident ||
    action === TelemetryAlertRuleAction.AlertAndIncident
  );
};

export const opensAlert: (action: TelemetryAlertRuleAction) => boolean = (
  action: TelemetryAlertRuleAction,
): boolean => {
  return (
    action === TelemetryAlertRuleAction.Alert ||
    action === TelemetryAlertRuleAction.AlertAndIncident
  );
};

interface DefaultCriteriaWords {
  // The names of the rule and of its opposite.
  names: Array<string>;
  // The titles of what the rule opens.
  titles: Array<string>;
}

/*
 * The words the out-of-the-box criteria (MonitorCriteriaInstance's
 * defaults) give a telemetry monitor's rule and its opposite, for this
 * monitor, read off the defaults themselves: in English, the words of
 * every monitor made before the rule editor and of every monitor the
 * server or the API makes, and - given the reader's translator - in the
 * reader's language too, the words the Dashboard now writes a new
 * monitor's defaults in (#6542).
 */
const getDefaultCriteriaWords: (data: {
  monitorName: string;
  translator?: Translator | undefined;
}) => DefaultCriteriaWords = (data: {
  monitorName: string;
  translator?: Translator | undefined;
}): DefaultCriteriaWords => {
  const words: DefaultCriteriaWords = { names: [], titles: [] };

  const add: (list: Array<string>, text: string | undefined) => void = (
    list: Array<string>,
    text: string | undefined,
  ): void => {
    if (text && !list.includes(text)) {
      list.push(text);
    }
  };

  // The ids say nothing about the words.
  const seedId: ObjectID = ObjectID.generate();

  const translators: Array<Translator | undefined> = data.translator
    ? [undefined, data.translator]
    : [undefined];

  for (const translator of translators) {
    for (const monitorType of TelemetryAlertRuleUtil.RULE_MONITOR_TYPES) {
      const criteria: MonitorCriteria =
        MonitorCriteria.getDefaultMonitorCriteria({
          monitorType: monitorType,
          monitorName: data.monitorName,
          onlineMonitorStatusId: seedId,
          offlineMonitorStatusId: seedId,
          defaultIncidentSeverityId: seedId,
          defaultAlertSeverityId: seedId,
          translator: translator,
        });

      for (const instance of criteria.data?.monitorCriteriaInstanceArray ||
        []) {
        add(words.names, instance.data?.name);

        for (const incident of instance.data?.incidents || []) {
          add(words.titles, incident.title);
        }

        for (const alert of instance.data?.alerts || []) {
          add(words.titles, alert.title);
        }
      }
    }
  }

  return words;
};

/*
 * The names the out-of-the-box criteria gave a telemetry monitor's rule and
 * its opposite, for this monitor: "Check if Checkout is offline", "... is
 * online", "... has exceptions", "... has no exceptions" - and, given the
 * reader's translator, the same in their language.
 */
export const getLegacyRuleNames: (
  monitorName: string,
  translator?: Translator | undefined,
) => Array<string> = (
  monitorName: string,
  translator?: Translator | undefined,
): Array<string> => {
  return getDefaultCriteriaWords({ monitorName, translator }).names;
};

/*
 * The titles the out-of-the-box criteria gave what they open ("Checkout is
 * offline", "Checkout has exceptions"), and their reader's-language ones.
 */
export const getLegacyTitles: (
  monitorName: string,
  translator?: Translator | undefined,
) => Array<string> = (
  monitorName: string,
  translator?: Translator | undefined,
): Array<string> => {
  return getDefaultCriteriaWords({ monitorName, translator }).titles;
};

const getRuleName: (
  monitorType: MonitorType,
  rule: Pick<
    TelemetryAlertRule,
    "filterType" | "threshold" | "metricAlias" | "measure"
  >,
) => string = (
  monitorType: MonitorType,
  rule: Pick<
    TelemetryAlertRule,
    "filterType" | "threshold" | "metricAlias" | "measure"
  >,
): string => {
  return getRuleNameFromFilter({
    monitorType,
    filterType: rule.filterType,
    threshold: rule.threshold,
    metricAlias: rule.metricAlias,
    measure: rule.measure,
  });
};

/*
 * The title a rule's alert or incident gets: the title of the recipe the
 * rule is (same condition, value and window), or the monitor's name with
 * the rule's.
 */
export const getGeneratedTitle: (data: {
  monitorType: MonitorType;
  rule: Pick<
    TelemetryAlertRule,
    "filterType" | "threshold" | "windowInSeconds" | "metricAlias" | "measure"
  >;
  monitorName: string;
  translator: Translator;
}) => string = (data: {
  monitorType: MonitorType;
  rule: Pick<
    TelemetryAlertRule,
    "filterType" | "threshold" | "windowInSeconds" | "metricAlias" | "measure"
  >;
  monitorName: string;
  translator: Translator;
}): string => {
  const recipe: TelemetryRuleRecipe | undefined = getRecipes(
    data.monitorType,
  ).find((candidate: TelemetryRuleRecipe): boolean => {
    return (
      // The same measure: a new exception is not "too many exceptions".
      TelemetryAlertRuleUtil.getRuleMeasure({
        monitorType: data.monitorType,
        rule: candidate,
      }) ===
        TelemetryAlertRuleUtil.getRuleMeasure({
          monitorType: data.monitorType,
          rule: data.rule,
        }) &&
      candidate.filterType === data.rule.filterType &&
      candidate.threshold === data.rule.threshold &&
      candidate.windowInSeconds === data.rule.windowInSeconds
    );
  });

  if (recipe) {
    return data.translator.translateTemplate(recipe.openedTitle, {
      monitorName: data.monitorName,
    });
  }

  return data.translator.translateTemplate("{{monitorName}}: {{ruleName}}", {
    monitorName: data.monitorName,
    ruleName: getRuleName(data.monitorType, data.rule),
  });
};

/*
 * What a rule is about, whatever its number: a count that is above a
 * number, any at all, none at all, below a number; a value above or below
 * one; unusual. A recipe's title holds while this does.
 */
export const getRuleKind: (data: {
  monitorType: MonitorType;
  rule: Pick<TelemetryAlertRule, "filterType" | "threshold" | "measure">;
}) => string = (data: {
  monitorType: MonitorType;
  rule: Pick<TelemetryAlertRule, "filterType" | "threshold" | "measure">;
}): string => {
  /*
   * Another measure is another kind of rule: "a new exception" is not
   * "too many exceptions", so the titles written for one are not kept for
   * the other.
   */
  const measure: string | null = TelemetryAlertRuleUtil.getRuleMeasure({
    monitorType: data.monitorType,
    rule: data.rule,
  });
  const kind: string = getComparisonKind(data);

  return measure &&
    measure !== TelemetryAlertRuleUtil.getMeasureCheckOn(data.monitorType)
    ? `${measure}: ${kind}`
    : kind;
};

const getComparisonKind: (data: {
  monitorType: MonitorType;
  rule: Pick<TelemetryAlertRule, "filterType" | "threshold">;
}) => string = (data: {
  monitorType: MonitorType;
  rule: Pick<TelemetryAlertRule, "filterType" | "threshold">;
}): string => {
  const isCount: boolean = TelemetryAlertRuleUtil.isCountMonitorType(
    data.monitorType,
  );
  const threshold: number | undefined = data.rule.threshold;

  switch (data.rule.filterType) {
    case FilterType.GreaterThan:
      return isCount && threshold === 0 ? "any" : "above";
    case FilterType.GreaterThanOrEqualTo:
      return isCount && threshold === 1 ? "any" : "above";
    case FilterType.LessThan:
      return isCount && threshold === 1 ? "none" : "below";
    case FilterType.LessThanOrEqualTo:
      return isCount && threshold === 0 ? "none" : "below";
    case FilterType.EqualTo:
      return isCount && threshold === 0 ? "none" : "exactly";
    default:
      return data.rule.filterType;
  }
};

/*
 * The titles OneUptime writes from a rule itself ("Checkout: Log Count is
 * above 10") and the ones the out-of-the-box criteria wrote: they follow
 * any change of the rule.
 */
const getRuleWrittenTitles: (data: {
  monitorType: MonitorType;
  previous: TelemetryAlertRule;
  monitorName: string;
  translator: Translator;
}) => Array<string> = (data: {
  monitorType: MonitorType;
  previous: TelemetryAlertRule;
  monitorName: string;
  translator: Translator;
}): Array<string> => {
  return [
    ...getLegacyTitles(data.monitorName, data.translator),
    data.translator.translateTemplate("{{monitorName}}: {{ruleName}}", {
      monitorName: data.monitorName,
      ruleName: getRuleName(data.monitorType, data.previous),
    }),
  ];
};

// The recipes' titles, for this monitor, in the reader's language.
const getRecipeTitles: (data: {
  monitorType: MonitorType;
  monitorName: string;
  translator: Translator;
}) => Array<string> = (data: {
  monitorType: MonitorType;
  monitorName: string;
  translator: Translator;
}): Array<string> => {
  return getRecipes(data.monitorType).map((recipe: TelemetryRuleRecipe) => {
    return data.translator.translateTemplate(recipe.openedTitle, {
      monitorName: data.monitorName,
    });
  });
};

/*
 * The number a measure starts at when a change of measure drops the
 * condition: a rise of 200% over the usual, 1% of sessions with an
 * exception (Android vitals calls more than 1.09% of users crashing bad
 * behaviour), and any for a count.
 */
const getMeasureStartThreshold: (measure: CheckOn | undefined) => number = (
  measure: CheckOn | undefined,
): number => {
  if (measure === CheckOn.ExceptionCountIncreasePercent) {
    return 200;
  }

  if (measure === CheckOn.SessionsWithExceptionsPercent) {
    return 1;
  }

  // Android vitals' own bar for the share of a day's users (#9924).
  if (measure === CheckOn.InstallsWithExceptionsPercent) {
    return 1.09;
  }

  if (measure === CheckOn.ProfileFunctionShare) {
    return 50;
  }

  if (measure === CheckOn.LlmBadAnswerPercent) {
    return 5;
  }

  if (measure === CheckOn.LlmBadAnswerCount) {
    return 3;
  }

  return 0;
};

/*
 * The fields of a multi-measure rule (Exceptions, Profiles, AI / LLM) that
 * change with what it alerts on. Only ExceptionCount has a baseline, so a
 * rule moved off an anomaly takes a threshold; moving between percentage and
 * count measures on Profiles or AI / LLM also seeds a sensible threshold if
 * none is set.
 */
export const getMeasureChange: (data: {
  monitorType?: MonitorType | undefined;
  rule: Pick<TelemetryAlertRule, "filterType" | "threshold">;
  measure: CheckOn;
}) => Partial<TelemetryAlertRule> = (data: {
  monitorType?: MonitorType | undefined;
  rule: Pick<TelemetryAlertRule, "filterType" | "threshold">;
  measure: CheckOn;
}): Partial<TelemetryAlertRule> => {
  const monitorType: MonitorType = data.monitorType || MonitorType.Exceptions;
  const defaultMeasure: CheckOn | null =
    TelemetryAlertRuleUtil.getMeasureCheckOn(monitorType);
  const measure: CheckOn | undefined =
    data.measure === defaultMeasure ? undefined : data.measure;

  if (
    TelemetryAlertRuleUtil.isAnomaly(data.rule.filterType) &&
    !TelemetryAlertRuleUtil.supportsAnomaly(monitorType, measure)
  ) {
    return {
      measure,
      filterType: FilterType.GreaterThan,
      threshold: getMeasureStartThreshold(measure),
    };
  }

  if (data.rule.threshold === undefined) {
    return {
      measure,
      threshold: getMeasureStartThreshold(data.measure),
    };
  }

  return { measure };
};

/*
 * The rule after its condition, value, window or query changed, with the
 * name and titles OneUptime wrote following it.
 */
export const applyConditionChange: (data: {
  monitorType: MonitorType;
  previous: TelemetryAlertRule;
  next: TelemetryAlertRule;
  monitorName: string;
  translator: Translator;
}) => TelemetryAlertRule = (data: {
  monitorType: MonitorType;
  previous: TelemetryAlertRule;
  next: TelemetryAlertRule;
  monitorName: string;
  translator: Translator;
}): TelemetryAlertRule => {
  const { previous, next } = data;
  const result: TelemetryAlertRule = { ...next };

  const previousName: string = (previous.name || "").trim();
  const isWrittenName: boolean =
    !previousName ||
    previousName === getRuleName(data.monitorType, previous) ||
    getLegacyRuleNames(data.monitorName, data.translator).includes(
      previousName,
    );

  if (isWrittenName) {
    result.name = getRuleName(data.monitorType, next);
  }

  const ruleWrittenTitles: Array<string> = getRuleWrittenTitles({
    monitorType: data.monitorType,
    previous,
    monitorName: data.monitorName,
    translator: data.translator,
  });

  const recipeTitles: Array<string> = getRecipeTitles({
    monitorType: data.monitorType,
    monitorName: data.monitorName,
    translator: data.translator,
  });

  const previousKind: string = getRuleKind({
    monitorType: data.monitorType,
    rule: previous,
  });
  const nextKind: string = getRuleKind({
    monitorType: data.monitorType,
    rule: next,
  });

  /*
   * A "too many" title still says what a rule is about when its number
   * goes down to none at all ("too many failed requests", more than 0);
   * "a matching log arrived" no longer does when it goes up to 10.
   */
  const isSameKind: boolean =
    previousKind === nextKind ||
    (previousKind === "above" && nextKind === "any");

  const newTitle: string = getGeneratedTitle({
    monitorType: data.monitorType,
    rule: next,
    monitorName: data.monitorName,
    translator: data.translator,
  });

  const follows: (title: string | undefined) => boolean = (
    title: string | undefined,
  ): boolean => {
    const trimmed: string = (title || "").trim();

    if (!trimmed || ruleWrittenTitles.includes(trimmed)) {
      return true;
    }

    return recipeTitles.includes(trimmed) && !isSameKind;
  };

  if (next.incident && follows(next.incident.title)) {
    result.incident = { ...next.incident, title: newTitle };
  }

  if (next.alert && follows(next.alert.title)) {
    result.alert = { ...next.alert, title: newTitle };
  }

  return result;
};

/*
 * The rule after what it opens changed: an alert or an incident to open is
 * made when the rule had none (titled like the one it already opens), and
 * the status follows the action while it was the one the action came with
 * - Degraded for an alert, Offline for an incident.
 */
export const applyActionChange: (data: {
  monitorType: MonitorType;
  rule: TelemetryAlertRule;
  action: TelemetryAlertRuleAction;
  seeds: TelemetryRuleSeeds;
  translator: Translator;
}) => TelemetryAlertRule = (data: {
  monitorType: MonitorType;
  rule: TelemetryAlertRule;
  action: TelemetryAlertRuleAction;
  seeds: TelemetryRuleSeeds;
  translator: Translator;
}): TelemetryAlertRule => {
  const { rule, action, seeds } = data;
  const result: TelemetryAlertRule = { ...rule, action };

  const title: string =
    rule.alert?.title ||
    rule.incident?.title ||
    getGeneratedTitle({
      monitorType: data.monitorType,
      rule,
      monitorName: seeds.monitorName,
      translator: data.translator,
    });

  if (opensIncident(action) && !rule.incident) {
    const incident: CriteriaIncident = buildIncident({ title, seeds });
    result.incident = incident;
  }

  if (opensAlert(action) && !rule.alert) {
    const alert: CriteriaAlert = buildAlert({ title, seeds });
    result.alert = alert;
  }

  const previousStatus: ObjectID | undefined = getStatusForAction({
    action: rule.action,
    seeds,
  });

  if (
    action !== TelemetryAlertRuleAction.StatusOnly &&
    (!rule.monitorStatusId ||
      rule.monitorStatusId.toString() === previousStatus?.toString())
  ) {
    result.monitorStatusId = getStatusForAction({ action, seeds });
  }

  return result;
};
