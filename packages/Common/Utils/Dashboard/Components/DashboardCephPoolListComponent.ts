import DashboardCephPoolListComponent from "../../../Types/Dashboard/DashboardComponents/DashboardCephPoolListComponent";
import { ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import DashboardBaseComponentUtil from "./DashboardBaseComponent";
import { ComponentArgument } from "../../../Types/Dashboard/DashboardComponents/ComponentArgument";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import { getWidgetMinimumSize } from "../../../Types/Dashboard/DashboardWidgetMinimumSize";
import { getCephCommonArguments } from "./DashboardCephResourceListShared";

export default class DashboardCephPoolListComponentUtil extends DashboardBaseComponentUtil {
  public static override getDefaultComponent(): DashboardCephPoolListComponent {
    return {
      _type: ObjectType.DashboardComponent,
      componentType: DashboardComponentType.CephPoolList,
      widthInDashboardUnits: 6,
      heightInDashboardUnits: 4,
      topInDashboardUnits: 0,
      leftInDashboardUnits: 0,
      componentId: ObjectID.generate(),
      ...getWidgetMinimumSize(DashboardComponentType.CephPoolList),
      arguments: {
        maxRows: 25,
      },
    };
  }

  public static override getComponentConfigArguments(): Array<
    ComponentArgument<DashboardCephPoolListComponent>
  > {
    return getCephCommonArguments<DashboardCephPoolListComponent>();
  }
}
