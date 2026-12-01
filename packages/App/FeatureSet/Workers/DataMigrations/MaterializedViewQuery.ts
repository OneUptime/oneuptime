import ClickHouseMigrationUtil from "./ClickHouseMigrationUtil";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import {
  applyClusterToMaterializedViewQuery,
  onClusterClause,
} from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import MaterializedView from "Common/Types/AnalyticsDatabase/MaterializedView";
import logger from "Common/Server/Utils/Logger";

/*
 * Puts a model's query on a materialized view an install already has, for a
 * data migration that changed an expression or a condition inside it.
 *
 * Boot's schema-sync creates a view that is missing, and recreates one whose
 * source, target or aggregate functions changed - a change inside one it
 * does not see. So the view's query is replaced in place with ALTER TABLE ...
 * MODIFY QUERY, ON CLUSTER, the model's own SELECT as boot would create it
 * (the local source table). It is one atomic change: no insert into the
 * source goes by with no view to roll it up, as it would between a DROP and
 * a CREATE, and a process that runs it at the same time as another writes
 * the same query. Safe to run twice for the same reason.
 */

/*
 * The model's SELECT as boot creates the view (cluster form: the local
 * source table), set as the view's query.
 */
export function getMaterializedViewModifyQueryStatement(
  view: MaterializedView,
): string {
  const create: string = applyClusterToMaterializedViewQuery(view.query);
  const select: number = create.search(/\bAS\s+SELECT\b/);

  if (select === -1) {
    throw new Error(`${view.name} has no AS SELECT`);
  }

  return `ALTER TABLE ${view.name}${onClusterClause()} MODIFY QUERY ${create
    .slice(select)
    .replace(/^AS\s+/, "")}`;
}

/*
 * Replaces the view's query, for the migration named. A view that is not
 * there is left alone: boot and the migrate Job create the views before data
 * migrations run, so the next boot creates it from the model, with the query
 * already. A statement that fails throws, so the migration is tried again.
 */
export async function replaceMaterializedViewQuery(data: {
  view: MaterializedView;
  migrationName: string;
  outcome: string;
}): Promise<void> {
  if (!(await ClickHouseMigrationUtil.tableExists(data.view.name))) {
    logger.info(
      `${data.migrationName}: ${data.view.name} does not exist; boot creates it from the model.`,
    );
    return;
  }

  await MetricService.execute(
    getMaterializedViewModifyQueryStatement(data.view),
    MigrationExecuteOptions,
  );

  logger.info(`${data.migrationName}: ${data.view.name} ${data.outcome}`);
}
