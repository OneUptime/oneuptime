import DashboardChartComponent from "../../../Types/Dashboard/DashboardComponents/DashboardChartComponent";
import { ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import DashboardBaseComponentUtil from "./DashboardBaseComponent";
import { getStatusMonitorArgument } from "./DashboardWidgetStateArguments";
import {
  ComponentArgument,
  ComponentArgumentSection,
  ComponentInputType,
} from "../../../Types/Dashboard/DashboardComponents/ComponentArgument";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import { getWidgetMinimumSize } from "../../../Types/Dashboard/DashboardWidgetMinimumSize";
import DashboardChartType from "../../../Types/Dashboard/Chart/ChartType";

const DataSourceSection: ComponentArgumentSection = {
  name: "Data Source",
  description: "Configure what data to display on the chart",
  order: 1,
};

const DisplaySection: ComponentArgumentSection = {
  name: "Display Options",
  description: "Customize the chart appearance",
  order: 2,
  defaultCollapsed: true,
};

export default class DashboardChartComponentUtil extends DashboardBaseComponentUtil {
  public static override getDefaultComponent(): DashboardChartComponent {
    return {
      _type: ObjectType.DashboardComponent,
      componentType: DashboardComponentType.Chart,
      widthInDashboardUnits: 6,
      heightInDashboardUnits: 3,
      topInDashboardUnits: 0,
      leftInDashboardUnits: 0,
      componentId: ObjectID.generate(),
      ...getWidgetMinimumSize(DashboardComponentType.Chart),
      arguments: {
        metricQueryConfig: {
          metricAliasData: {
            metricVariable: "a",
            title: undefined,
            description: undefined,
            legend: undefined,
            legendUnit: undefined,
          },
          metricQueryData: {
            filterData: {},
            groupBy: undefined,
          },
        },
        chartType: DashboardChartType.Line,
      },
    };
  }

  public static override getComponentConfigArguments(): Array<
    ComponentArgument<DashboardChartComponent>
  > {
    const componentArguments: Array<
      ComponentArgument<DashboardChartComponent>
    > = [];

    componentArguments.push({
      name: "Chart Type",
      description: "How the data will be visualized",
      required: true,
      type: ComponentInputType.Dropdown,
      id: "chartType",
      section: DataSourceSection,
      dropdownOptions: [
        {
          label: "Line Chart",
          value: DashboardChartType.Line,
        },
        {
          label: "Bar Chart",
          value: DashboardChartType.Bar,
        },
        {
          label: "Area Chart",
          value: DashboardChartType.Area,
        },
        {
          label: "Stacked Area Chart",
          value: DashboardChartType.StackedArea,
        },
        {
          label: "Pie Chart",
          value: DashboardChartType.Pie,
        },
      ],
    });

    componentArguments.push({
      name: "Metric Query",
      description: "Select the metric and filters for this chart",
      required: true,
      type: ComponentInputType.MetricsQueryConfig,
      id: "metricQueryConfig",
      section: DataSourceSection,
    });

    /*
     * The added queries (Query 2, Query 3, ...), drawn by the settings form
     * as cards of their own with an Add Query button, never by this name.
     * Each draws a chart of its own unless its "Overlay with previous query"
     * switch is on (MetricQueryOverlay), which is what this says (#10044).
     */
    componentArguments.push({
      name: "Additional Queries",
      description:
        "More metric queries, each drawn on a chart of its own unless overlaid on the previous query's chart",
      required: false,
      type: ComponentInputType.MetricsQueryConfigs,
      id: "metricQueryConfigs",
      isAdvanced: true,
      section: DataSourceSection,
    });

    componentArguments.push({
      name: "Formulas",
      description:
        "Combine metric variables with +, -, *, /, %, ^ and parentheses (e.g. (1 - a) * 100)",
      required: false,
      type: ComponentInputType.MetricsFormulaConfigs,
      id: "metricFormulaConfigs",
      isAdvanced: true,
      section: DataSourceSection,
    });

    componentArguments.push({
      name: "Title",
      description: "Displayed above the chart",
      required: false,
      type: ComponentInputType.Text,
      id: "chartTitle",
      section: DisplaySection,
    });

    componentArguments.push({
      name: "Description",
      description: "Subtitle shown below the title",
      required: false,
      type: ComponentInputType.LongText,
      id: "chartDescription",
      section: DisplaySection,
    });

    componentArguments.push(getStatusMonitorArgument({ sectionOrder: 3 }));

    return componentArguments;
  }
}
