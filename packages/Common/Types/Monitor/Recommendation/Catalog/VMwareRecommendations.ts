import MonitorStep from "../../MonitorStep";
import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  VMwareAlertTemplate,
  VMwareAlertTemplateArgs,
  getAllVMwareAlertTemplates,
} from "../../VMwareAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type VMware
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

function getVMwareRecommendations(): Array<MonitorRecommendation> {
  return getAllVMwareAlertTemplates().map((template: VMwareAlertTemplate) => {
    const toTemplateArgs: (
      args: MonitorRecommendationArgs,
    ) => VMwareAlertTemplateArgs = (
      args: MonitorRecommendationArgs,
    ): VMwareAlertTemplateArgs => {
      return {
        vcenterIdentifier: args.resourceIdentifier,
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        defaultIncidentSeverityId: args.defaultIncidentSeverityId,
        defaultAlertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
      };
    };

    const getEquivalentMonitorSteps:
      | ((args: VMwareAlertTemplateArgs) => Array<MonitorStep>)
      | undefined = template.getEquivalentMonitorSteps;

    return {
      ...normalize({
        resourceType: MonitorRecommendationResourceType.VMware,
        monitorType: MonitorType.VMware,
        template: template,
        getMonitorStep: (args: MonitorRecommendationArgs) => {
          return template.getMonitorStep(toTemplateArgs(args));
        },
      }),
      /*
       * A monitor made from the version before swapping was read as a rate
       * (#11468) is still this recommendation: its page offers the update.
       */
      ...(getEquivalentMonitorSteps
        ? {
            getEquivalentMonitorSteps: (
              args: MonitorRecommendationArgs,
            ): Array<MonitorStep> => {
              return getEquivalentMonitorSteps(toTemplateArgs(args));
            },
          }
        : {}),
    };
  });
}

const vmwareRecommendations: MonitorRecommendationResourceTypeDefinition = {
  resourceType: MonitorRecommendationResourceType.VMware,
  monitorTypes: [MonitorType.VMware],
  resourceLabel: "vCenter",
  identifierFieldName: "vcenterIdentifier",
  icon: IconProp.VMware,
  getRecommendations: getVMwareRecommendations,
};

export default vmwareRecommendations;
