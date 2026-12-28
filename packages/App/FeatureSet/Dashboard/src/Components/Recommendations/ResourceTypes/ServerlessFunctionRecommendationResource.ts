import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ServerlessFunction from "Common/Models/DatabaseModels/ServerlessFunction";
import {
  getServerlessFunctionTelemetryFilters,
  isServerlessFunctionTelemetryScoped,
} from "Common/Types/Monitor/ServerlessAlertTemplates";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { translateTemplate } from "Common/UI/Utils/TranslateTemplate";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type ServerlessFunction for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

/*
 * What a serverless function's row says that decides its recommendations:
 * its faas.name, the filter its own Traces tab reads its spans by.
 */
export function readServerlessFunctionRecommendationContext(
  record: Record<string, unknown>,
): MonitorRecommendationContext {
  return {
    serverlessFunctionTelemetryFilters: getServerlessFunctionTelemetryFilters(
      record["functionIdentifier"],
    ),
  };
}

// Why a function is offered nothing, or undefined when it is offered them all.
export function describeServerlessFunctionRecommendationContext(
  context: MonitorRecommendationContext,
): string | undefined {
  if (
    isServerlessFunctionTelemetryScoped(
      context.serverlessFunctionTelemetryFilters,
    )
  ) {
    return undefined;
  }

  return translateTemplate(
    "This function has not reported its faas.name yet, and every recommended monitor reads the function's spans by it, so none is offered until it does.",
  );
}

/*
 * A serverless function: its telemetry is selected by its faas.name (the
 * row's functionIdentifier), as its Traces tab selects it, so `_id` is
 * the identifier and the faas.name is context - a function renamed in
 * OneUptime keeps its monitors.
 */
const serverlessFunctionRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.ServerlessFunction,
    modelType: ServerlessFunction,
    identifierFieldName: "_id",
    displayNameFieldName: "name",
    contextFieldNames: ["functionIdentifier"],
    readContext: (model: BaseModel): MonitorRecommendationContext => {
      return readServerlessFunctionRecommendationContext(
        model as unknown as Record<string, unknown>,
      );
    },
    describeContext: describeServerlessFunctionRecommendationContext,
    getCardDescription: (): string | undefined => {
      return translateTemplate(
        "Monitors OneUptime recommends for this function, from the invocations its OpenTelemetry reports. Pick the ones you want and create them in one step.",
      );
    },
  });

export default serverlessFunctionRecommendationResource;
