import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DataStore from "Common/Models/DatabaseModels/DataStore";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import ObjectID from "Common/Types/ObjectID";
import { DataObservabilityStoreSummary } from "Common/Types/DataObservability/DataObservabilityApiTypes";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type DataStore for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

/*
 * A data store whose tables Data Observability watches. The same set for
 * every store: every template reads the oneuptime.data.table.* metrics
 * table health writes for any engine it collects. Read through
 * `loadResource`, as a DataStore row is readable by the Security tiers
 * only.
 */
const dataStoreRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.DataStore,
    modelType: DataStore,
    identifierFieldName: "_id",
    displayNameFieldName: "name",
    loadResource: async (resourceId: ObjectID): Promise<BaseModel | null> => {
      // Imported here: its client reads the browser's config as it loads.
      const api: typeof import("../../DataObservability/DataObservabilityApi") =
        await import("../../DataObservability/DataObservabilityApi");
      const summary: DataObservabilityStoreSummary | undefined = (
        await api.default.getStores()
      ).find((candidate: DataObservabilityStoreSummary) => {
        return candidate.dataStoreId === resourceId.toString();
      });

      if (!summary) {
        return null;
      }

      const store: DataStore = new DataStore();
      store._id = summary.dataStoreId;
      store.name = summary.name;

      return store;
    },
  });

export default dataStoreRecommendationResource;
