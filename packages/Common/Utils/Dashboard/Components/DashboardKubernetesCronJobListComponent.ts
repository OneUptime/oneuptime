import DashboardKubernetesCronJobListComponent from "../../../Types/Dashboard/DashboardComponents/DashboardKubernetesCronJobListComponent";
import { ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import DashboardBaseComponentUtil from "./DashboardBaseComponent";
import { ComponentArgument } from "../../../Types/Dashboard/DashboardComponents/ComponentArgument";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import { getWidgetMinimumSize } from "../../../Types/Dashboard/DashboardWidgetMinimumSize";
import { getKubernetesCommonArguments } from "./DashboardKubernetesResourceListShared";

export default class DashboardKubernetesCronJobListComponentUtil extends DashboardBaseComponentUtil {
  public static override getDefaultComponent(): DashboardKubernetesCronJobListComponent {
    return {
      _type: ObjectType.DashboardComponent,
      componentType: DashboardComponentType.KubernetesCronJobList,
      widthInDashboardUnits: 6,
      heightInDashboardUnits: 4,
      topInDashboardUnits: 0,
      leftInDashboardUnits: 0,
      componentId: ObjectID.generate(),
      ...getWidgetMinimumSize(DashboardComponentType.KubernetesCronJobList),
      arguments: {
        maxRows: 25,
      },
    };
  }

  public static override getComponentConfigArguments(): Array<
    ComponentArgument<DashboardKubernetesCronJobListComponent>
  > {
    return getKubernetesCommonArguments<DashboardKubernetesCronJobListComponent>(
      {
        includeNamespaceFilter: true,
      },
    );
  }
}
