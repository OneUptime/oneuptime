import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import StorageSystemUtil from "Common/Types/StorageArray/StorageSystemUtil";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { translateTemplate } from "Common/UI/Utils/TranslateTemplate";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type StorageArray for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

/*
 * A storage array's recommendations depend on its platform: each
 * platform exports metric families of its own (a FlashArray's are not a
 * FlashBlade's), and a template over another platform's series would
 * never fire (getStorageArrayAlertTemplatesForSystem). Ingest writes
 * `storageSystem` from the array's first batch; until then — or for a
 * platform OneUptime has no templates for — nothing is offered, as for a
 * database with no engine recorded.
 */
const storageArrayRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.StorageArray,
    modelType: StorageArray,
    identifierFieldName: "name",
    displayNameFieldName: "name",
    contextFieldNames: ["storageSystem"],
    readContext: (model: BaseModel): MonitorRecommendationContext => {
      const storageSystem: unknown = (
        model as unknown as Record<string, unknown>
      )["storageSystem"];

      return {
        storageSystem:
          typeof storageSystem === "string" && storageSystem.trim()
            ? storageSystem.trim()
            : null,
      };
    },
    describeContext: (
      context: MonitorRecommendationContext,
    ): string | undefined => {
      if (!context.storageSystem) {
        return translateTemplate(
          "This storage array has not reported its platform yet, and every recommended storage array monitor reads one platform's own metrics, so none are offered until its agent sends data.",
        );
      }

      if (!StorageSystemUtil.isKnownSystem(context.storageSystem)) {
        return translateTemplate(
          "OneUptime has no recommended monitors for this storage array's platform ({{platform}}): each one reads a supported platform's own metrics.",
          { platform: context.storageSystem },
        );
      }

      return translateTemplate(
        "This storage array is a {{platform}}, so the recommendations below are the ones its metrics support.",
        { platform: StorageSystemUtil.getDisplayName(context.storageSystem) },
      );
    },
  });

export default storageArrayRecommendationResource;
