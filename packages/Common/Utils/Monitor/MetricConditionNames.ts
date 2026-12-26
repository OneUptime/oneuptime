import MetricFormulaConfigData from "../../Types/Metrics/MetricFormulaConfigData";
import MetricQueryConfigData from "../../Types/Metrics/MetricQueryConfigData";
import MetricsViewConfig from "../../Types/Metrics/MetricsViewConfig";
import { CheckOn, CriteriaFilter } from "../../Types/Monitor/CriteriaFilter";
import MonitorCriteriaInstance from "../../Types/Monitor/MonitorCriteriaInstance";
import { MonitorStepType } from "../../Types/Monitor/MonitorStep";
import { MonitorStepMetricMonitorUtil } from "../../Types/Monitor/MonitorStepMetricMonitor";
import MonitorStepMetricViewConfigUtil from "../../Types/Monitor/MonitorStepMetricViewConfigUtil";
import MonitorType from "../../Types/Monitor/MonitorType";
import { translationKey } from "../../Types/Translator";

/*
 * The query or formula that each condition on a metric compares, by the name
 * it gives (#20119).
 *
 * A query could be deleted while a condition still named it. Every check
 * compared the first query then, and the form showed that one too, but
 * nothing said so. The form asks for another one before it saves; a monitor
 * that was stored that way is judged as before, and says so.
 *
 * The server has the same rule
 * (rust/crates/ou-model-hooks/src/monitor_steps/metric_names.rs).
 */

// What a check, a monitor's page and its form say of such a condition.
export const CONDITION_WITHOUT_QUERY_TITLE: string = translationKey(
  "A condition names a query that is gone",
);
export const CONDITION_WITHOUT_QUERY_TEXT: string = translationKey(
  'Criteria "{{criteria}}" compares "{{name}}", but the monitor has no query or formula of that name. It is judged by "{{judgedBy}}" instead. Edit the criteria and choose what it compares.',
);

// A name that a condition gives and that no query or formula has.
export interface UnknownQuery {
  // The name, without the "$" it may be written with.
  name: string;
  // The one it is judged by instead: the first.
  judgedBy: string;
  // The names there are, that one first.
  known: Array<string>;
}

export interface ConditionWithoutQuery extends UnknownQuery {
  criteriaName: string;
  // Whether that criteria is on.
  isOn: boolean;
}

// As much of a written name as a refusal repeats.
const MAX_QUOTED_LENGTH: number = 64;

// A name without the "$" that a formula may write it with.
const plain: (name: unknown) => string = (name: unknown): string => {
  return typeof name === "string" ? name.trim().replace(/^\$+/, "") : "";
};

const quoted: (text: string) => string = (text: string): string => {
  return JSON.stringify(
    text.length > MAX_QUOTED_LENGTH
      ? `${text.slice(0, MAX_QUOTED_LENGTH)}…`
      : text,
  );
};

export default class MetricConditionNames {
  // Whether two names are of the same query, however a condition writes it.
  public static isSameName(name: unknown, other: unknown): boolean {
    return plain(name).toLowerCase() === plain(other).toLowerCase();
  }

  // The names of a step's queries, then of its formulas, as they stand.
  private static getNames(
    viewConfig: MetricsViewConfig | undefined,
  ): Array<string> {
    return [
      ...(viewConfig?.queryConfigs || []),
      ...(viewConfig?.formulaConfigs || []),
    ].map((config: MetricQueryConfigData | MetricFormulaConfigData): string => {
      return plain(config.metricAliasData?.metricVariable);
    });
  }

  /*
   * The queries and formulas the conditions of a step name: those a check of
   * its monitor reads. None for a step written in PromQL: each of its
   * conditions compares its one expression.
   */
  private static getViewConfig(
    step: MonitorStepType | undefined,
    monitorType: MonitorType,
  ): MetricsViewConfig | undefined {
    const key: keyof MonitorStepType | undefined =
      MonitorStepMetricViewConfigUtil.getMetricSubConfigKey(monitorType);

    if (
      !key ||
      !step?.[key] ||
      (monitorType === MonitorType.Metrics &&
        MonitorStepMetricMonitorUtil.isPromQL(step.metricMonitor))
    ) {
      return undefined;
    }

    return MonitorStepMetricViewConfigUtil.getMetricSubConfig(step, monitorType)
      ?.metricViewConfig;
  }

  /*
   * What a condition names, when the step has no query or formula of that
   * name. Null for one that names nothing, which is about the first query,
   * and where that one has no name itself.
   */
  public static getUnknownQuery(data: {
    step: MonitorStepType | undefined;
    monitorType: MonitorType;
    condition: CriteriaFilter | undefined;
  }): UnknownQuery | null {
    const name: string = plain(
      data.condition?.metricMonitorOptions?.metricAlias,
    );

    if (!name || data.condition?.checkOn !== CheckOn.MetricValue) {
      return null;
    }

    const names: Array<string> = MetricConditionNames.getNames(
      MetricConditionNames.getViewConfig(data.step, data.monitorType),
    );
    const judgedBy: string | undefined = names[0];
    const isKnown: boolean = names.some((known: string): boolean => {
      return MetricConditionNames.isSameName(known, name);
    });

    if (!judgedBy || isKnown) {
      return null;
    }

    return {
      name: name,
      judgedBy: judgedBy,
      known: Array.from(new Set(names.filter(Boolean))),
    };
  }

  /*
   * The conditions of a step, and those it recovers by, that name no query:
   * of `criteria`, or of all it has.
   */
  public static getConditionsWithoutQuery(data: {
    step: MonitorStepType | undefined;
    monitorType: MonitorType;
    criteria?: Array<MonitorCriteriaInstance> | undefined;
  }): Array<ConditionWithoutQuery> {
    const found: Array<ConditionWithoutQuery> = [];
    const instances: Array<MonitorCriteriaInstance> =
      data.criteria ||
      data.step?.monitorCriteria?.data?.monitorCriteriaInstanceArray ||
      [];

    for (const instance of instances) {
      for (const condition of [
        ...(instance.data?.filters || []),
        ...(instance.data?.recoveryFilters || []),
      ]) {
        const unknown: UnknownQuery | null =
          MetricConditionNames.getUnknownQuery({ ...data, condition });

        if (unknown) {
          found.push({
            ...unknown,
            criteriaName: (instance.data?.name || "").trim(),
            isOn: instance.data?.isEnabled !== false,
          });
        }
      }
    }

    return found;
  }

  // Why a step is not saved: the first condition that names no query of it.
  public static getValidationError(data: {
    step: MonitorStepType | undefined;
    monitorType: MonitorType;
  }): string | null {
    const first: ConditionWithoutQuery | undefined =
      MetricConditionNames.getConditionsWithoutQuery(data)[0];

    if (!first) {
      return null;
    }

    const known: Array<string> = first.known.map((name: string): string => {
      return `"${name}"`;
    });
    const last: string = known.pop() || "";
    const choices: string = known.length
      ? `${known.join(", ")} or ${last}`
      : last;

    return `Criteria ${quoted(first.criteriaName)} compares ${quoted(first.name)}, but its step has no query or formula of that name. Choose ${choices}.`;
  }

  /*
   * Changes the queries of a step, and keeps what its conditions compare. A
   * condition that names no query compares the first one: when the change
   * takes that one away, a condition with a number to compare gets its name,
   * so that the form asks for another instead of comparing the next query
   * with that number.
   */
  public static changeQueries(data: {
    step: MonitorStepType | undefined;
    monitorType: MonitorType;
    change: () => void;
  }): void {
    const getFirst: () => string | undefined = (): string | undefined => {
      return MetricConditionNames.getNames(
        MetricConditionNames.getViewConfig(data.step, data.monitorType),
      )[0];
    };
    const before: string | undefined = getFirst();

    data.change();

    if (!before || before === getFirst()) {
      return;
    }

    const names: Array<string> = MetricConditionNames.getNames(
      MetricConditionNames.getViewConfig(data.step, data.monitorType),
    );
    const isGone: boolean = names.length > 0 && !names.includes(before);

    for (const instance of (isGone &&
      data.step?.monitorCriteria?.data?.monitorCriteriaInstanceArray) ||
      []) {
      for (const condition of [
        ...(instance.data?.filters || []),
        ...(instance.data?.recoveryFilters || []),
      ]) {
        const hasNumber: boolean =
          condition.value !== undefined &&
          condition.value !== null &&
          condition.value !== "";

        if (
          condition.checkOn === CheckOn.MetricValue &&
          hasNumber &&
          !plain(condition.metricMonitorOptions?.metricAlias)
        ) {
          condition.metricMonitorOptions = {
            ...condition.metricMonitorOptions,
            metricAlias: before,
          };
        }
      }
    }
  }
}
