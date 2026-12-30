import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Host from "Common/Models/DatabaseModels/Host";
import HostCollectionProtocol from "Common/Types/HostCollection/HostCollectionProtocol";
import HostOperatingSystem from "Common/Utils/Host/HostOperatingSystem";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { translateTemplate } from "Common/UI/Utils/TranslateTemplate";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type Host for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

const hostRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.Host,
    modelType: Host,
    identifierFieldName: "hostIdentifier",
    displayNameFieldName: "name",
    /*
     * An Android device is offered what only a device has - unplugged, low
     * battery, overheating, restart loop, storage nearly full - and not the
     * server templates over what it never sends; its CPU template once it
     * reports CPU use (#9802).
     */
    contextFieldNames: ["osType", "latestCpuPercent", "collectionProtocol"],
    readContext: (model: BaseModel): MonitorRecommendationContext => {
      const row: Record<string, unknown> = model as unknown as Record<
        string,
        unknown
      >;
      const osType: unknown = row["osType"];
      const cpu: unknown = row["latestCpuPercent"];
      const collectionProtocol: unknown = row["collectionProtocol"];

      return {
        hostOsType: typeof osType === "string" ? osType : null,
        hostReportsCpu: typeof cpu === "number" && Number.isFinite(cpu),
        hostIsBareMetalBmc:
          collectionProtocol === HostCollectionProtocol.Redfish,
      };
    },
    describeContext: (
      context: MonitorRecommendationContext,
    ): string | undefined => {
      if (context.hostIsBareMetalBmc) {
        return translateTemplate(
          "This host is monitored out-of-band via a Redfish BMC, so the recommendations below cover bare-metal hardware health: power supplies, drives, thermal sensors, and power state.",
        );
      }

      if (!HostOperatingSystem.isAndroid(context.hostOsType)) {
        return undefined;
      }

      return translateTemplate(
        "This host is an Android device, so the recommendations below are the ones a device answers: its power, battery, temperature, restarts and storage.",
      );
    },
  });

export default hostRecommendationResource;
