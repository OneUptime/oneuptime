import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DeviceManagementConnection from "Common/Models/DatabaseModels/DeviceManagementConnection";
import { readDeviceManagementConfig } from "Common/Types/DeviceManagement/DeviceManagementConnectionSettings";
import { JSONObject } from "Common/Types/JSON";
import { getManagedDeviceAlertTemplatesFor } from "Common/Types/Monitor/ManagedDeviceAlertTemplates";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { translateTemplate } from "Common/UI/Utils/TranslateTemplate";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type DeviceManagementConnection for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

/*
 * What a device management connection's row says that decides its
 * recommendations: its service, which picks the templates (#9837), and how
 * often it is read, which Connection Stopped Reading waits three of
 * (#10006). A row with no settings says no interval: the default one's.
 */
export function readDeviceManagementRecommendationContext(
  record: Record<string, unknown>,
): MonitorRecommendationContext {
  const provider: unknown = record["provider"];
  const config: unknown = record["config"];

  return {
    deviceManagementProvider:
      typeof provider === "string" && provider ? provider : null,
    deviceManagementReadIntervalInMinutes:
      config && typeof config === "object" && !Array.isArray(config)
        ? readDeviceManagementConfig(config as JSONObject).readIntervalInMinutes
        : null,
  };
}

export function describeDeviceManagementRecommendationContext(
  context: MonitorRecommendationContext,
): string | undefined {
  if (
    getManagedDeviceAlertTemplatesFor(context.deviceManagementProvider).length >
    0
  ) {
    return undefined;
  }

  return translateTemplate(
    "OneUptime has no recommended monitor for this connection's devices yet.",
  );
}

/*
 * A device management connection (an Esper tenant, #9835): its monitors
 * read what each read of it writes - of its devices, and of itself
 * (#10006) - filtered on the connection's id, so `_id` is the
 * identifier. Its service picks the templates (#9837), and how often it
 * is read is what Connection Stopped Reading waits three of. Read by
 * everyone who may read the project's Inventory; its page is opened from
 * its row on Inventory > Managed Devices (Set up alerts).
 */
const deviceManagementConnectionRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.DeviceManagementConnection,
    modelType: DeviceManagementConnection,
    identifierFieldName: "_id",
    displayNameFieldName: "name",
    contextFieldNames: ["provider", "config"],
    readContext: (model: BaseModel): MonitorRecommendationContext => {
      return readDeviceManagementRecommendationContext(
        model as unknown as Record<string, unknown>,
      );
    },
    describeContext: describeDeviceManagementRecommendationContext,
    getCardDescription: (): string | undefined => {
      return translateTemplate(
        "Monitors OneUptime recommends for this connection and the devices it imports: when it stops reading them, and when one of them stops checking in or needs attention. Pick the ones you want and create them in one step.",
      );
    },
  });

export default deviceManagementConnectionRecommendationResource;
