import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import CloudApp from "Common/Models/DatabaseModels/CloudApp";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import { getCloudAppTelemetryFilters } from "../../../Pages/AppPlatforms/Utils/CloudApps";
import { isCloudAppTelemetryScoped } from "Common/Types/Monitor/CloudAppAlertTemplates";
import MonitorRecommendationCreateUtil from "../MonitorRecommendationCreateUtil";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { translateTemplate } from "Common/UI/Utils/TranslateTemplate";
import ObjectID from "Common/Types/ObjectID";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type CloudApp for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

/*
 * What an App Platforms app's row says that decides its recommendations:
 * its own attributes and the environment it runs in. Its environment's
 * cloud.* attributes complete its telemetry filter
 * (loadCloudAppRecommendationContext); read alone, an app is offered
 * nothing yet.
 */
export function readCloudAppRecommendationContext(
  record: Record<string, unknown>,
): MonitorRecommendationContext {
  const environmentId: unknown = record["cloudResourceId"];

  return {
    cloudAppEnvironmentId:
      environmentId && String(environmentId).trim()
        ? String(environmentId).trim()
        : null,
    // The app's own attributes; its environment's are added on load.
    cloudAppTelemetryFilters: getCloudAppTelemetryFilters({
      environment: null,
      app: {
        telemetryAttributes: record["telemetryAttributes"] as
          | Record<string, unknown>
          | undefined,
      },
    }),
  };
}

/*
 * The app's telemetry filter, completed with its environment's platform,
 * account and Region, as its Traces tab filters its spans. The environment
 * is read with the person's own rights; a read that fails keeps the row's
 * context (RecommendationResourceRegistry.loadContext), which has no
 * platform, so the app is offered nothing - never an unscoped monitor.
 */
export async function loadCloudAppRecommendationContext(data: {
  model: BaseModel;
  context: MonitorRecommendationContext;
}): Promise<MonitorRecommendationContext> {
  if (!data.context.cloudAppEnvironmentId) {
    return data.context;
  }

  // Imported here: its client reads the browser's config as it loads.
  const modelApi: typeof import("Common/UI/Utils/ModelAPI/ModelAPI") =
    await import("Common/UI/Utils/ModelAPI/ModelAPI");

  const environment: CloudResource | null = await modelApi.default.getItem({
    modelType: CloudResource,
    id: new ObjectID(data.context.cloudAppEnvironmentId),
    select: { cloudPlatform: true, cloudAccountId: true, cloudRegion: true },
  });

  if (!environment) {
    return data.context;
  }

  const record: Record<string, unknown> = data.model as unknown as Record<
    string,
    unknown
  >;

  return {
    ...data.context,
    cloudAppTelemetryFilters: getCloudAppTelemetryFilters({
      environment: {
        cloudPlatform: environment.cloudPlatform as string | undefined,
        cloudAccountId: environment.cloudAccountId as string | undefined,
        cloudRegion: environment.cloudRegion as string | undefined,
      },
      app: {
        telemetryAttributes: record["telemetryAttributes"] as
          | Record<string, unknown>
          | undefined,
      },
    }),
  };
}

// Why an app is offered nothing, or undefined when it is offered them all.
export function describeCloudAppRecommendationContext(
  context: MonitorRecommendationContext,
): string | undefined {
  if (isCloudAppTelemetryScoped(context.cloudAppTelemetryFilters)) {
    return undefined;
  }

  // The app's own attributes: every key but its environment's cloud.* ones.
  const hasOwnAttributes: boolean = Object.keys(
    context.cloudAppTelemetryFilters || {},
  ).some((key: string): boolean => {
    return !key.startsWith("resource.cloud.");
  });

  return hasOwnAttributes
    ? translateTemplate(
        "Its environment's platform is not known yet, and every recommended monitor reads the app's telemetry by it, so none is offered until it is.",
      )
    : translateTemplate(
        "This app's name is too long to filter its telemetry by, so no monitor can watch it alone. Its environment's telemetry is in the environment's tabs.",
      );
}

/*
 * An App Platforms app: every template reads its own spans and request
 * durations, filtered as its Traces tab filters them - its environment's
 * cloud.* attributes and its own - so `_id` names it, as a cloud
 * resource's does. Each monitor is linked to its environment, where an
 * app's incidents and alerts are listed (CloudApp keeps none of its own).
 */
const cloudAppRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.CloudApp,
    modelType: CloudApp,
    identifierFieldName: "_id",
    displayNameFieldName: "name",
    contextFieldNames: ["telemetryAttributes", "cloudResourceId"],
    readContext: (model: BaseModel): MonitorRecommendationContext => {
      return readCloudAppRecommendationContext(
        model as unknown as Record<string, unknown>,
      );
    },
    loadContext: loadCloudAppRecommendationContext,
    describeContext: describeCloudAppRecommendationContext,
    getCardDescription: (): string | undefined => {
      return translateTemplate(
        "Monitors OneUptime recommends for this app, from the requests its OpenTelemetry reports. Pick the ones you want and create them in one step.",
      );
    },
    linkCreatedMonitor: (data: {
      monitor: Monitor;
      resourceId: ObjectID;
      context: MonitorRecommendationContext;
    }): void => {
      if (!data.context.cloudAppEnvironmentId) {
        return;
      }

      MonitorRecommendationCreateUtil.linkToCloudResource({
        monitor: data.monitor,
        cloudResourceId: new ObjectID(data.context.cloudAppEnvironmentId),
      });
    },
  });

export default cloudAppRecommendationResource;
