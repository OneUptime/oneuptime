import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Service from "Common/Models/DatabaseModels/Service";
import TechStack from "Common/Types/Service/TechStack";
import {
  SERVICE_LANGUAGE_DISPLAY_NAMES,
  detectServiceLanguage,
} from "Common/Types/Service/ServiceLanguage";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { translateTemplate } from "Common/UI/Utils/TranslateTemplate";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type Service for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

/*
 * A service's recommendations depend on the runtime it is written in, and
 * these three columns are the only evidence of that OneUptime has — in
 * descending order of trust, which is the order `detectServiceLanguage`
 * consults them in.
 *
 * `serviceLanguage` is deliberately NOT among them despite the name: it is
 * marked deprecated on the model, carries no `@ColumnAccessControl`
 * decorator at all — which makes it unreadable through the model API by
 * every role, silently — and there is a data migration moving projects off
 * it onto `techStack`.
 */
const serviceRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.Service,
    modelType: Service,
    identifierFieldName: "_id",
    displayNameFieldName: "name",
    contextFieldNames: ["telemetrySdkLanguage", "runtimeName", "techStack"],
    describeContext: (
      context: MonitorRecommendationContext,
    ): string | undefined => {
      if (!context.serviceLanguage) {
        return translateTemplate(
          "This service has not reported which runtime it uses, so only the recommendations that apply to every service are shown. Once its SDK reports telemetry.sdk.language — or you set the tech stack under Settings — the runtime-specific ones appear here too.",
        );
      }

      return translateTemplate(
        "Detected as {{runtime}}, so the runtime-specific recommendations below are the ones that apply to it.",
        { runtime: SERVICE_LANGUAGE_DISPLAY_NAMES[context.serviceLanguage] },
      );
    },
    readContext: (model: BaseModel): MonitorRecommendationContext => {
      const record: Record<string, unknown> = model as unknown as Record<
        string,
        unknown
      >;

      const telemetrySdkLanguage: unknown = record["telemetrySdkLanguage"];
      const runtimeName: unknown = record["runtimeName"];
      const techStack: unknown = record["techStack"];

      return {
        serviceLanguage: detectServiceLanguage({
          telemetrySdkLanguage:
            typeof telemetrySdkLanguage === "string"
              ? telemetrySdkLanguage
              : undefined,
          runtimeName:
            typeof runtimeName === "string" ? runtimeName : undefined,
          /*
           * `techStack` is a JSON column, so what comes back is whatever was
           * stored. Anything that is not an array is dropped rather than
           * passed through — `detectServiceLanguage` iterates it, and
           * iterating a string would test every character against the tech
           * stack map.
           */
          techStack: Array.isArray(techStack)
            ? (techStack as Array<TechStack>)
            : undefined,
        }),
      };
    },
  });

export default serviceRecommendationResource;
