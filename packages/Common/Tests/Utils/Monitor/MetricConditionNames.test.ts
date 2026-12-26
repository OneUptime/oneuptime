import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";
import MetricsViewConfig from "../../../Types/Metrics/MetricsViewConfig";
import {
  CheckOn,
  CriteriaFilter,
  FilterType,
} from "../../../Types/Monitor/CriteriaFilter";
import MonitorCriteria from "../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import {
  MetricMonitorQueryLanguage,
  MonitorStepMetricMonitorUtil,
} from "../../../Types/Monitor/MonitorStepMetricMonitor";
import { MonitorStepHostMonitorUtil } from "../../../Types/Monitor/MonitorStepHostMonitor";
import MonitorType from "../../../Types/Monitor/MonitorType";
import MetricConditionNames, {
  ConditionWithoutQuery,
} from "../../../Utils/Monitor/MetricConditionNames";
import { describe, expect, test } from "@jest/globals";

/*
 * The first query judged a condition that named a deleted one, and nothing
 * said so (#20119). Which names the server refuses is held to this code by
 * RustMonitorStepsGuard.test.ts.
 */

function queries(...names: Array<string>): MetricsViewConfig {
  return {
    queryConfigs: names.map((name: string): MetricQueryConfigData => {
      return {
        metricAliasData: {
          metricVariable: name,
          title: undefined,
          description: undefined,
          legend: undefined,
          legendUnit: undefined,
        },
        metricQueryData: { filterData: {} },
      };
    }),
    formulaConfigs: [],
  };
}

function above(
  value: number | undefined,
  metricAlias: string | undefined,
): CriteriaFilter {
  return {
    checkOn: CheckOn.MetricValue,
    filterType: FilterType.GreaterThan,
    value: value,
    metricMonitorOptions: { metricAlias: metricAlias },
  };
}

function criteria(
  name: string,
  filters: Array<CriteriaFilter>,
  changes: {
    isEnabled?: boolean;
    recoveryFilters?: Array<CriteriaFilter>;
  } = {},
): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data = {
    ...instance.data!,
    name: name,
    filters: filters,
    ...changes,
  };
  return instance;
}

// A step of a Metrics monitor with these queries and criteria.
function metricsStep(
  view: MetricsViewConfig,
  instances: Array<MonitorCriteriaInstance>,
): MonitorStep {
  const step: MonitorStep = new MonitorStep();
  step.setMetricMonitor({
    ...MonitorStepMetricMonitorUtil.getDefault(),
    metricViewConfig: view,
  });
  const monitorCriteria: MonitorCriteria = new MonitorCriteria();
  monitorCriteria.data = { monitorCriteriaInstanceArray: instances };
  step.setMonitorCriteria(monitorCriteria);
  return step;
}

// What the conditions of a step name, criteria by criteria.
function namedIn(step: MonitorStep): Array<Array<string | undefined>> {
  return step.data!.monitorCriteria.data!.monitorCriteriaInstanceArray.map(
    (instance: MonitorCriteriaInstance): Array<string | undefined> => {
      return [
        ...instance.data!.filters,
        ...(instance.data!.recoveryFilters || []),
      ].map((filter: CriteriaFilter): string | undefined => {
        return filter.metricMonitorOptions?.metricAlias;
      });
    },
  );
}

describe("the conditions whose query is gone", () => {
  test("are those of every criteria, with what they are judged by", () => {
    const step: MonitorStep = metricsStep(queries("a", "c"), [
      criteria(" Slow ", [above(5, "a"), above(9, "$b")]),
      criteria("Off", [above(5, "d")], { isEnabled: false }),
      criteria("Fine", [above(5, " $C ")], {
        recoveryFilters: [above(2, "e")],
      }),
    ]);
    const found: Array<ConditionWithoutQuery> =
      MetricConditionNames.getConditionsWithoutQuery({
        step: step.data,
        monitorType: MonitorType.Metrics,
      });

    expect(found).toEqual([
      {
        criteriaName: "Slow",
        isOn: true,
        name: "b",
        judgedBy: "a",
        known: ["a", "c"],
      },
      {
        criteriaName: "Off",
        isOn: false,
        name: "d",
        judgedBy: "a",
        known: ["a", "c"],
      },
      {
        criteriaName: "Fine",
        isOn: true,
        name: "e",
        judgedBy: "a",
        known: ["a", "c"],
      },
    ]);
  });

  test("are read from what a check of the monitor's type reads", () => {
    const step: MonitorStep = metricsStep(queries("b"), [
      criteria("Busy", [above(5, "b")]),
    ]);
    step.setHostMonitor({
      ...MonitorStepHostMonitorUtil.getDefault(),
      metricViewConfig: queries("a"),
    });
    const count: (monitorType: MonitorType) => number = (
      monitorType: MonitorType,
    ): number => {
      return MetricConditionNames.getConditionsWithoutQuery({
        step: step.data,
        monitorType: monitorType,
      }).length;
    };

    expect(count(MonitorType.Host)).toBe(1);
    expect(count(MonitorType.Metrics)).toBe(0);
    expect(count(MonitorType.Docker)).toBe(0);
    expect(count(MonitorType.Website)).toBe(0);
  });

  test("a step is not saved with one, and the refusal says what to choose", () => {
    const step: MonitorStep = metricsStep(queries("a", "c"), [
      criteria("Slow", [above(5, "b")]),
    ]);
    const refusal: string =
      'Criteria "Slow" compares "b", but its step has no query or formula of that name. Choose "a" or "c".';

    expect(
      MetricConditionNames.getValidationError({
        step: step.data,
        monitorType: MonitorType.Metrics,
      }),
    ).toBe(refusal);
    expect(MonitorStep.getValidationError(step, MonitorType.Metrics)).toBe(
      refusal,
    );
  });
});

describe("a query deleted in the form", () => {
  // Deletes queries of a step as the form does, and says what is named then.
  const afterDeleting: (
    step: MonitorStep,
    left: MetricsViewConfig,
  ) => Array<Array<string | undefined>> = (
    step: MonitorStep,
    left: MetricsViewConfig,
  ): Array<Array<string | undefined>> => {
    MetricConditionNames.changeQueries({
      step: step.data,
      monitorType: MonitorType.Metrics,
      change: () => {
        step.setMetricMonitor({
          ...step.data!.metricMonitor!,
          metricViewConfig: left,
        });
      },
    });

    return namedIn(step);
  };

  /*
   * A condition that names none is about the first query. Its number would
   * be compared with the next one.
   */
  test("stays the one a condition is about that named none", () => {
    const step: MonitorStep = metricsStep(queries("a", "b"), [
      criteria("Slow", [above(5, undefined), above(7, "b")], {
        recoveryFilters: [above(2, "")],
      }),
      // Nothing to compare yet, as in a new monitor.
      criteria("New", [above(undefined, undefined)]),
    ]);

    expect(afterDeleting(step, queries("b"))).toEqual([
      ["a", "b", "a"],
      [undefined],
    ]);
    expect(
      MetricConditionNames.getConditionsWithoutQuery({
        step: step.data,
        monitorType: MonitorType.Metrics,
      }),
    ).toHaveLength(2);
  });

  test("changes no condition when the first one stays, or when none is left", () => {
    const step: () => MonitorStep = (): MonitorStep => {
      return metricsStep(queries("a", "b"), [
        criteria("Slow", [above(5, undefined)]),
      ]);
    };

    for (const left of [queries("a"), queries("c", "a"), queries()]) {
      expect(afterDeleting(step(), left)).toEqual([[undefined]]);
    }
  });

  test("changes nothing of a monitor that reads PromQL", () => {
    const step: MonitorStep = metricsStep(queries("a", "b"), [
      criteria("Slow", [above(5, undefined)]),
    ]);
    step.setMetricMonitor({
      ...step.data!.metricMonitor!,
      queryLanguage: MetricMonitorQueryLanguage.PromQL,
    });

    expect(afterDeleting(step, queries("b"))).toEqual([[undefined]]);
  });
});
