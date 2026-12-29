import DashboardIncidentListComponent from "../../../Types/Dashboard/DashboardComponents/DashboardIncidentListComponent";
import { ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import DashboardBaseComponentUtil from "./DashboardBaseComponent";
import {
  ComponentArgument,
  ComponentArgumentSection,
  ComponentInputType,
  EntityFilterModelType,
} from "../../../Types/Dashboard/DashboardComponents/ComponentArgument";
import { translationKey } from "../../../Types/Translator";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import { getWidgetMinimumSize } from "../../../Types/Dashboard/DashboardWidgetMinimumSize";
import { getViewModeArgument } from "./DashboardListSharedArgs";

/*
 * Every word of these settings is a key the widget settings form looks up
 * as it draws it (#8164): a setting's or a section's name is marked as one,
 * and the extraction reads its description, placeholder and options.
 */
const DisplaySection: ComponentArgumentSection = {
  name: translationKey("Display Options"),
  description: "Configure the widget title and row limit",
  order: 1,
};

const FiltersSection: ComponentArgumentSection = {
  name: translationKey("Filters"),
  description: "Narrow down which incidents are shown",
  order: 2,
  defaultCollapsed: true,
};

export default class DashboardIncidentListComponentUtil extends DashboardBaseComponentUtil {
  public static override getDefaultComponent(): DashboardIncidentListComponent {
    return {
      _type: ObjectType.DashboardComponent,
      componentType: DashboardComponentType.IncidentList,
      widthInDashboardUnits: 6,
      heightInDashboardUnits: 4,
      topInDashboardUnits: 0,
      leftInDashboardUnits: 0,
      componentId: ObjectID.generate(),
      ...getWidgetMinimumSize(DashboardComponentType.IncidentList),
      arguments: {
        maxRows: 25,
      },
    };
  }

  public static override getComponentConfigArguments(): Array<
    ComponentArgument<DashboardIncidentListComponent>
  > {
    const componentArguments: Array<
      ComponentArgument<DashboardIncidentListComponent>
    > = [];

    componentArguments.push({
      name: translationKey("Title"),
      description: "Header shown above the incident list",
      required: false,
      type: ComponentInputType.Text,
      id: "title",
      section: DisplaySection,
    });

    componentArguments.push({
      name: translationKey("Max Rows"),
      description: "Maximum number of incidents to show",
      required: false,
      type: ComponentInputType.Number,
      id: "maxRows",
      placeholder: "25",
      section: DisplaySection,
    });

    componentArguments.push(
      getViewModeArgument<DashboardIncidentListComponent>(DisplaySection),
    );

    componentArguments.push({
      name: translationKey("Lifecycle State"),
      description: "Quick filter by lifecycle state",
      required: false,
      type: ComponentInputType.Dropdown,
      id: "stateFilter",
      section: FiltersSection,
      dropdownOptions: [
        { label: "All", value: "" },
        { label: "Unresolved (open)", value: "unresolved" },
        { label: "Acknowledged", value: "acknowledged" },
        { label: "Resolved", value: "resolved" },
      ],
    });

    componentArguments.push({
      name: translationKey("Severity"),
      description: "Show only incidents matching the selected severities",
      required: false,
      type: ComponentInputType.EntityMultiSelectDropdown,
      id: "severityIds",
      placeholder: "All severities",
      section: FiltersSection,
      entityFilterModelType: EntityFilterModelType.IncidentSeverity,
    });

    componentArguments.push({
      name: translationKey("State"),
      description: "Show only incidents in the selected states",
      required: false,
      type: ComponentInputType.EntityMultiSelectDropdown,
      id: "stateIds",
      placeholder: "All states",
      section: FiltersSection,
      entityFilterModelType: EntityFilterModelType.IncidentState,
    });

    componentArguments.push({
      name: translationKey("Monitors"),
      description: "Show only incidents linked to the selected monitors",
      required: false,
      type: ComponentInputType.EntityMultiSelectDropdown,
      id: "monitorIds",
      placeholder: "All monitors",
      section: FiltersSection,
      entityFilterModelType: EntityFilterModelType.Monitor,
    });

    componentArguments.push({
      name: translationKey("Labels"),
      description: "Show only incidents tagged with the selected labels",
      required: false,
      type: ComponentInputType.EntityMultiSelectDropdown,
      id: "labelIds",
      placeholder: "All labels",
      section: FiltersSection,
      entityFilterModelType: EntityFilterModelType.Label,
    });

    return componentArguments;
  }
}
