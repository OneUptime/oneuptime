import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  DatabaseAlertTemplate,
  getAllDatabaseAlertTemplates,
  getDatabaseAlertTemplates,
} from "../../DatabaseAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type DatabaseServer
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

/*
 * The database adapter — two functions for the same reason as Service's.
 *
 * `getDatabaseRecommendations` answers "what should THIS database be
 * offered", which depends on its engine and on whether its engine metrics
 * have ever arrived; `getAllDatabaseRecommendations` answers "what can a
 * database ever be offered".
 */
function normalizeDatabaseTemplate(
  template: DatabaseAlertTemplate,
): MonitorRecommendation {
  return normalize({
    resourceType: MonitorRecommendationResourceType.DatabaseServer,
    monitorType: template.monitorType,
    template: template,
    getMonitorStep: (args: MonitorRecommendationArgs) => {
      return template.getMonitorStep({
        databaseServerId: args.resourceIdentifier,
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        defaultIncidentSeverityId: args.defaultIncidentSeverityId,
        defaultAlertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
      });
    },
  });
}

/*
 * No engine -> nothing, and engine metrics known NOT to have arrived ->
 * nothing. Both are the honest answer rather than a gap: every database
 * template reads one engine receiver's metrics, so without the engine there
 * is no template that applies, and without the metrics every template would
 * be a monitor over data nobody sends (and "Engine Metrics Stopped" would
 * fire the moment it was created). The page explains both states — see
 * RecommendationResourceRegistry's `describeContext` for databases.
 */
function getDatabaseRecommendations(
  context?: MonitorRecommendationContext | undefined,
): Array<MonitorRecommendation> {
  if (!context?.databaseEngine) {
    return [];
  }

  if (context.databaseEngineMetricsReported === false) {
    return [];
  }

  return getDatabaseAlertTemplates(context.databaseEngine).map(
    (template: DatabaseAlertTemplate) => {
      return normalizeDatabaseTemplate(template);
    },
  );
}

function getAllDatabaseRecommendations(): Array<MonitorRecommendation> {
  return getAllDatabaseAlertTemplates().map(
    (template: DatabaseAlertTemplate) => {
      return normalizeDatabaseTemplate(template);
    },
  );
}

const databaseServerRecommendations: MonitorRecommendationResourceTypeDefinition =
  {
    resourceType: MonitorRecommendationResourceType.DatabaseServer,
    monitorTypes: [MonitorType.Metrics],
    resourceLabel: "Database",
    identifierFieldName: "databaseServerId",
    icon: IconProp.Database,
    getRecommendations: getDatabaseRecommendations,
    getAllPossibleRecommendations: getAllDatabaseRecommendations,
  };

export default databaseServerRecommendations;
