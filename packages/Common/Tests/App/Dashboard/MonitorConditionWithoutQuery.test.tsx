import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import React, { FunctionComponent, ReactElement } from "react";
import CriteriaFilterElement from "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/CriteriaFilter";
import MonitorCriteriaElement from "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorCriteria";
import MonitorConditionWithoutQueryNotice, {
  CONDITION_WITHOUT_QUERY_BUTTON_TEST_ID,
  CONDITION_WITHOUT_QUERY_NOTICE_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorConditionWithoutQueryNotice";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";
import {
  CheckOn,
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
} from "../../../Types/Monitor/CriteriaFilter";
import MonitorCriteria from "../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import { MonitorStepMetricMonitorUtil } from "../../../Types/Monitor/MonitorStepMetricMonitor";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";
import { CONDITION_WITHOUT_QUERY_TITLE } from "../../../Utils/Monitor/MetricConditionNames";

/*
 * A criteria compares a query by its name, and the query can be deleted
 * (#20119). Every check compared the first one instead, and the form showed
 * that one as if it were picked. The form asks for another now, and the
 * monitor's pages say what it is judged by until then.
 */

const UNSET: string = "Select...";
const GONE: string =
  'The monitor has no query or formula named "b". Choose what this condition compares.';

function above(value: number, metricAlias: string): CriteriaFilter {
  return {
    checkOn: CheckOn.MetricValue,
    filterType: FilterType.GreaterThan,
    value: value,
    metricMonitorOptions: {
      metricAlias: metricAlias,
      metricAggregationType: EvaluateOverTimeType.Average,
    },
  };
}

function criteria(
  name: string,
  metricAlias: string,
  isEnabled: boolean = true,
): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data = {
    ...instance.data!,
    id: ObjectID.generate().toString(),
    name: name,
    filters: [above(5, metricAlias)],
    incidents: [],
    alerts: [],
    isEnabled: isEnabled,
  };
  return instance;
}

// A step of a Metrics monitor that reads the queries "a" and "c".
function stepWith(instances: Array<MonitorCriteriaInstance>): MonitorStep {
  const step: MonitorStep = new MonitorStep();
  step.setMetricMonitor({
    ...MonitorStepMetricMonitorUtil.getDefault(),
    metricViewConfig: {
      queryConfigs: ["a", "c"].map((name: string): MetricQueryConfigData => {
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
    },
  });
  const monitorCriteria: MonitorCriteria = new MonitorCriteria();
  monitorCriteria.data = { monitorCriteriaInstanceArray: instances };
  step.setMonitorCriteria(monitorCriteria);
  return step;
}

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the metric of a condition in the form", () => {
  const Condition: FunctionComponent<{ metricAlias: string }> = (props: {
    metricAlias: string;
  }): ReactElement => {
    const [value, setValue] = React.useState<CriteriaFilter>(
      above(5, props.metricAlias),
    );

    return (
      <CriteriaFilterElement
        monitorType={MonitorType.Metrics}
        monitorStep={stepWith([])}
        value={value}
        onChange={setValue}
      />
    );
  };

  test("is asked for again when its query is gone", async () => {
    render(<Condition metricAlias="b" />);

    expect(screen.getByText(GONE)).toBeInTheDocument();
    expect(screen.getByText(UNSET)).toBeInTheDocument();
    expect(screen.queryByText("a")).toBeNull();

    const user: ReturnType<typeof userEvent.setup> = userEvent.setup();
    await user.click(screen.getAllByRole("combobox")[0]!);
    await user.click(await screen.findByText("c"));

    expect(screen.queryByText(GONE)).toBeNull();
    expect(screen.queryByText(UNSET)).toBeNull();
    expect(screen.getByText("c")).toBeInTheDocument();
  });

  test.each([
    ["c", "c"],
    // As an API client may write it.
    ["$C", "c"],
    // One that names none is about the first query.
    ["", "a"],
  ])("named %j is shown as %s", (metricAlias: string, shown: string) => {
    render(<Condition metricAlias={metricAlias} />);

    expect(screen.getByText(shown)).toBeInTheDocument();
    expect(screen.queryByText(UNSET)).toBeNull();
    expect(screen.queryByText(/has no query or formula/)).toBeNull();
  });
});

test("a folded list opens the criteria whose query is gone", () => {
  const step: MonitorStep = stepWith([
    criteria("Busy", "a"),
    criteria("Slow", "b"),
  ]);

  render(
    <MonitorCriteriaElement
      monitorType={MonitorType.Metrics}
      monitorStep={step}
      monitorStatusDropdownOptions={[]}
      incidentSeverityDropdownOptions={[]}
      alertSeverityDropdownOptions={[]}
      userDropdownOptions={[]}
      value={step.data!.monitorCriteria}
      foldDefaultCriteria={true}
    />,
  );

  const isOpen: Array<boolean> = screen
    .getAllByTestId("monitor-criteria-header")
    .map((header: HTMLElement): boolean => {
      return within(header)
        .getAllByRole("button")
        .some((button: HTMLElement): boolean => {
          return button.getAttribute("aria-expanded") === "true";
        });
    });

  expect(isOpen).toEqual([false, true]);
});

describe("a monitor that compares a query that is gone", () => {
  const MONITOR_ID: ObjectID = new ObjectID(
    "40000000-0000-4000-8000-000000000001",
  );
  let navigateSpy: SpyInstance<typeof Navigation.navigate>;

  beforeEach(() => {
    navigateSpy = jest.spyOn(Navigation, "navigate").mockImplementation(() => {
      return undefined;
    }) as unknown as SpyInstance<typeof Navigation.navigate>;
  });

  const steps: (instances: Array<MonitorCriteriaInstance>) => MonitorSteps = (
    instances: Array<MonitorCriteriaInstance>,
  ): MonitorSteps => {
    const monitorSteps: MonitorSteps = new MonitorSteps();
    monitorSteps.data = {
      monitorStepsInstanceArray: [stepWith(instances)],
      defaultMonitorStatusId: undefined,
    };
    return monitorSteps;
  };

  test("says so, once for each criteria that is on, and leads to them", () => {
    render(
      <MonitorConditionWithoutQueryNotice
        monitorId={MONITOR_ID}
        monitorType={MonitorType.Metrics}
        monitorSteps={steps([
          criteria("Slow", "b"),
          criteria("Slow", "b"),
          criteria("Slow", "$B"),
          criteria("Off", "b", false),
          criteria("Busy", "a"),
          criteria("Full", "$d"),
        ])}
      />,
    );

    const notice: HTMLElement = screen.getByTestId(
      CONDITION_WITHOUT_QUERY_NOTICE_TEST_ID,
    );
    const words: (name: string, query: string) => string = (
      name: string,
      query: string,
    ): string => {
      return `Criteria "${name}" compares "${query}", but the monitor has no query or formula of that name. It is judged by "a" instead. Edit the criteria and choose what it compares.`;
    };

    expect(notice).toHaveTextContent(CONDITION_WITHOUT_QUERY_TITLE);
    expect(within(notice).getAllByText(/^Criteria /)).toHaveLength(2);
    expect(within(notice).getByText(words("Slow", "b"))).toBeInTheDocument();
    expect(within(notice).getByText(words("Full", "d"))).toBeInTheDocument();

    fireEvent.click(screen.getByTestId(CONDITION_WITHOUT_QUERY_BUTTON_TEST_ID));
    expect(navigateSpy).toHaveBeenCalledTimes(1);
    expect(String(navigateSpy.mock.calls[0]![0])).toContain(
      `${MONITOR_ID.toString()}/criteria`,
    );
  });

  test("has no button where its criteria are shown already", () => {
    render(
      <MonitorConditionWithoutQueryNotice
        monitorType={MonitorType.Metrics}
        monitorSteps={steps([criteria("Slow", "b")])}
      />,
    );

    expect(
      screen.getByTestId(CONDITION_WITHOUT_QUERY_NOTICE_TEST_ID),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId(CONDITION_WITHOUT_QUERY_BUTTON_TEST_ID),
    ).toBeNull();
  });

  test("nothing is said of any other monitor", () => {
    for (const monitorSteps of [
      undefined,
      steps([criteria("Busy", "a"), criteria("Off", "b", false)]),
    ]) {
      render(
        <MonitorConditionWithoutQueryNotice
          monitorId={MONITOR_ID}
          monitorType={MonitorType.Metrics}
          monitorSteps={monitorSteps}
        />,
      );
    }

    expect(
      screen.queryByTestId(CONDITION_WITHOUT_QUERY_NOTICE_TEST_ID),
    ).toBeNull();
  });
});
