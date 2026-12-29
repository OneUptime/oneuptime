import DashboardProductAnalyticsFunnelComponent from "../../../Types/Dashboard/DashboardComponents/DashboardProductAnalyticsFunnelComponent";
import {
  ComponentArgument,
  ComponentArgumentSection,
  ComponentInputType,
  EntityFilterModelType,
} from "../../../Types/Dashboard/DashboardComponents/ComponentArgument";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import { getWidgetMinimumSize } from "../../../Types/Dashboard/DashboardWidgetMinimumSize";
import { ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import DashboardBaseComponentUtil from "./DashboardBaseComponent";

const DataSourceSection: ComponentArgumentSection = {
  name: "Data Source",
  description: "Pick a funnel saved on a RUM application's Funnels page",
  order: 1,
};

const DisplaySection: ComponentArgumentSection = {
  name: "Display Options",
  description: "Configure the widget heading",
  order: 2,
};

/*
 * The Funnel widget (issue #6630): a saved funnel, read with the
 * dashboard's time range.
 */
export default class DashboardProductAnalyticsFunnelComponentUtil extends DashboardBaseComponentUtil {
  public static override getDefaultComponent(): DashboardProductAnalyticsFunnelComponent {
    return {
      _type: ObjectType.DashboardComponent,
      componentType: DashboardComponentType.ProductAnalyticsFunnel,
      /*
       * A bar a step, up to six, each with its name, its people and its
       * drop-off beside it: half a board wide and five rows tall.
       */
      widthInDashboardUnits: 6,
      heightInDashboardUnits: 5,
      topInDashboardUnits: 0,
      leftInDashboardUnits: 0,
      componentId: ObjectID.generate(),
      ...getWidgetMinimumSize(DashboardComponentType.ProductAnalyticsFunnel),
      arguments: {},
    };
  }

  public static override getComponentConfigArguments(): Array<
    ComponentArgument<DashboardProductAnalyticsFunnelComponent>
  > {
    return [
      {
        name: "Saved Funnel",
        /*
         * A public dashboard draws only the widget's title (issue #6717):
         * a funnel's numbers count the application's end users, which a
         * page anyone with the link can open never shows.
         */
        description:
          "The funnel this widget shows. Save one on a RUM application's Funnels page. Public dashboards show only its title.",
        required: true,
        type: ComponentInputType.EntityDropdown,
        id: "savedViewId",
        placeholder: "Select a saved funnel",
        section: DataSourceSection,
        entityFilterModelType:
          EntityFilterModelType.ProductAnalyticsSavedFunnel,
      },
      {
        name: "Title",
        description:
          "Header shown above the funnel. Defaults to the saved funnel's name.",
        required: false,
        type: ComponentInputType.Text,
        id: "title",
        section: DisplaySection,
      },
    ];
  }
}
