import {
  ComponentArgument,
  ComponentInputType,
  EntityFilterModelType,
} from "../../../Types/Dashboard/DashboardComponents/ComponentArgument";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import { DashboardValueMappings } from "../../../Types/Dashboard/DashboardValueMapping";

/*
 * What a widget says in words and a color rather than in a number (issue
 * #16498), as its settings offer it: the same two sections, worded the same,
 * on every widget that has them. Each is folded: most widgets need neither.
 */

interface WidgetWithValueMappings extends DashboardBaseComponent {
  arguments: { valueMappings?: DashboardValueMappings | undefined };
}

interface WidgetFollowingAMonitor extends DashboardBaseComponent {
  arguments: { statusMonitorId?: string | undefined };
}

export const getValueMappingsArgument: (data: {
  // Where its section comes among the widget's own.
  sectionOrder: number;
}) => ComponentArgument<WidgetWithValueMappings> = (data: {
  sectionOrder: number;
}): ComponentArgument<WidgetWithValueMappings> => {
  return {
    name: "Value Mappings",
    description: "",
    required: false,
    type: ComponentInputType.ValueMappings,
    id: "valueMappings",
    isAdvanced: true,
    section: {
      name: "Value Mappings",
      description: "Show words and a color for a value, a range, or no data",
      order: data.sectionOrder,
      defaultCollapsed: true,
    },
  };
};

export const getStatusMonitorArgument: (data: {
  sectionOrder: number;
}) => ComponentArgument<WidgetFollowingAMonitor> = (data: {
  sectionOrder: number;
}): ComponentArgument<WidgetFollowingAMonitor> => {
  return {
    name: "Monitor",
    description: "The widget goes back by itself once the monitor recovers.",
    required: false,
    type: ComponentInputType.EntityDropdown,
    entityFilterModelType: EntityFilterModelType.Monitor,
    id: "statusMonitorId",
    placeholder: "Select a monitor",
    isAdvanced: true,
    section: {
      name: "Monitor Status",
      description: "Show a monitor's status while it isn't operational",
      order: data.sectionOrder,
      defaultCollapsed: true,
    },
  };
};
