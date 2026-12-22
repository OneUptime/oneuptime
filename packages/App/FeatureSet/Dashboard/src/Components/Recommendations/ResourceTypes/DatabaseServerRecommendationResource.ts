import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import { getDatabaseAlertTemplates } from "Common/Types/Monitor/DatabaseAlertTemplates";
import { getDatabaseSystemDisplayName } from "Common/Types/DatabaseServer/DatabaseSystem";
import {
  DATABASE_ENGINE_METRICS_LOOKBACK_DAYS,
  fetchDatabaseEngineMetricsArrived,
  getDatabaseRecommendationReceivers,
} from "../../../Pages/Database/Utils/DatabaseEngineMetricsProbe";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { translateTemplate } from "Common/UI/Utils/TranslateTemplate";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type DatabaseServer for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

/*
 * A database's recommendations depend on its engine (`dbSystem`, a required
 * column) and on whether the metrics its engine's monitors read have
 * arrived. That second question is what stops the page from offering a
 * database a set of monitors over metrics nobody sends — where "Engine
 * Metrics Stopped" fires ten minutes after it is created and never clears.
 *
 * The row answers only half of it. `collectorLastSeenAt` (rather than
 * `otelCollectorStatus`, which flips to "disconnected" the moment the
 * collector stops — exactly when "Engine Metrics Stopped" matters most)
 * says whether ANY batch was attributed to the database: never means
 * nothing arrived. But ingest stamps it for every batch — the database's
 * logs, an exporter, a MongoDB Atlas database's `mongodbatlas` receiver,
 * whose metrics are not the `mongodb.*` the MongoDB monitors read — so
 * `loadContext` then asks the telemetry whether any metric those monitors
 * read has arrived stamped with the database's id
 * (DatabaseEngineMetricsProbe). `projectId` is read for that question.
 */
const databaseServerRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.DatabaseServer,
    modelType: DatabaseServer,
    identifierFieldName: "_id",
    displayNameFieldName: "name",
    contextFieldNames: ["dbSystem", "collectorLastSeenAt", "projectId"],
    readContext: (model: BaseModel): MonitorRecommendationContext => {
      const record: Record<string, unknown> = model as unknown as Record<
        string,
        unknown
      >;

      const dbSystem: unknown = record["dbSystem"];
      const collectorLastSeenAt: unknown = record["collectorLastSeenAt"];

      return {
        databaseEngine:
          typeof dbSystem === "string" && dbSystem.trim()
            ? dbSystem.trim()
            : null,
        /*
         * The API hands a Date column back as a Date or as its JSON string,
         * depending on the path; either means "seen". Anything else — null,
         * undefined, an empty string — means never.
         */
        databaseEngineMetricsReported:
          collectorLastSeenAt instanceof Date ||
          (typeof collectorLastSeenAt === "string" &&
            collectorLastSeenAt.trim().length > 0),
      };
    },
    loadContext: async (data: {
      model: BaseModel;
      context: MonitorRecommendationContext;
    }): Promise<MonitorRecommendationContext> => {
      /*
       * Only a heartbeat can be contradicted: a database that never sent a
       * batch, or whose engine has no library, has nothing to ask.
       */
      if (
        !data.context.databaseEngine ||
        data.context.databaseEngineMetricsReported !== true
      ) {
        return data.context;
      }

      const record: Record<string, unknown> = data.model as unknown as Record<
        string,
        unknown
      >;

      const arrived: boolean | null = await fetchDatabaseEngineMetricsArrived({
        projectId: record["projectId"],
        databaseServerId: record["_id"],
        engine: data.context.databaseEngine,
      });

      // Unknown (the read failed) is never held against the database.
      return arrived === false
        ? { ...data.context, databaseEngineMetricsReported: false }
        : data.context;
    },
    describeContext: (
      context: MonitorRecommendationContext,
    ): string | undefined => {
      if (!context.databaseEngine) {
        return translateTemplate(
          "This database has no engine recorded, and every recommended database monitor reads one engine's own metrics, so none apply to it.",
        );
      }

      const engineName: string = getDatabaseSystemDisplayName(
        context.databaseEngine,
      );

      const templateCount: number = getDatabaseAlertTemplates(
        context.databaseEngine,
      ).length;

      if (templateCount === 0) {
        return translateTemplate(
          "OneUptime does not ship recommended monitors for {{engine}} yet. You can still alert on this database: create a Metrics monitor that filters on oneuptime.database.server.id (shown on the Documentation tab), and its alerts and incidents will appear on this database.",
          { engine: engineName },
        );
      }

      if (context.databaseEngineMetricsReported === false) {
        const receivers: string = getDatabaseRecommendationReceivers(
          context.databaseEngine,
        ).join(" / ");
        return translateTemplate(
          "None of the metrics the {{count}} recommended {{engine}} monitors read has arrived from this database in the last {{days}} days. They come from the collector's {{receivers}} receiver, which the Database Agent runs; other telemetry linked to this database (its logs, another receiver, an exporter) does not count. Connect the Database Agent or that receiver (see the Documentation tab), and the {{engine}} recommendations appear here.",
          {
            count: templateCount,
            engine: engineName,
            days: DATABASE_ENGINE_METRICS_LOOKBACK_DAYS,
            receivers: receivers,
          },
        );
      }

      return translateTemplate(
        "Recommended for {{engine}}, from the metrics its collector receiver reports. Each monitor is scoped to this database by oneuptime.database.server.id, so its alerts and incidents appear on this database's tabs.",
        { engine: engineName },
      );
    },
  });

export default databaseServerRecommendationResource;
