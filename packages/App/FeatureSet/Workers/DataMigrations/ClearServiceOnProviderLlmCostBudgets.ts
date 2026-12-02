import DataMigrationBase from "./DataMigrationBase";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseService from "Common/Server/Services/DatabaseService";
import LlmCostBudgetService from "Common/Server/Services/LlmCostBudgetService";
import logger from "Common/Server/Utils/Logger";
import LlmBudgetSpendSource from "Common/Types/LlmObservability/LlmBudgetSpendSource";

/*
 * An LLM cost budget that counts spend from Provider accounts counts provider
 * bills, which name no telemetry service (#6557). Before LlmCostBudgetService
 * cleared serviceId when spendSource became Providers, editing a
 * service-scoped AI-calls budget and switching it to Provider accounts hid the
 * Service field and left the previously stored serviceId on the row.
 *
 * This clears serviceId on every Providers budget that still carries one, in
 * one statement.
 *
 * Postgres only. Idempotent: a second run finds no Providers budget with a
 * serviceId, and LlmCostBudgetService clears it on every new create or update.
 */

// Taken from Common's service so App does not resolve its own typeorm copy.
type ModelRepository = ReturnType<DatabaseService<BaseModel>["getRepository"]>;

interface ClearedCountRow {
  count: string | number;
}

export default class ClearServiceOnProviderLlmCostBudgets extends DataMigrationBase {
  public constructor() {
    super("ClearServiceOnProviderLlmCostBudgets");
  }

  public override async migrate(): Promise<void> {
    const repository: ModelRepository = (
      LlmCostBudgetService as unknown as DatabaseService<BaseModel>
    ).getRepository();
    const tableName: string = repository.metadata.tableName;

    /*
     * The UPDATE inside a SELECT, so the result is the one row of the count
     * whatever the driver hands back for an UPDATE of its own.
     */
    const rows: Array<ClearedCountRow> = (await repository.manager.query(
      `WITH "cleared" AS (UPDATE "${tableName}" SET "serviceId" = NULL WHERE "spendSource" = $1 AND "serviceId" IS NOT NULL RETURNING "_id") SELECT COUNT(*) AS "count" FROM "cleared"`,
      [LlmBudgetSpendSource.Providers],
    )) as Array<ClearedCountRow>;

    const cleared: number = Number(rows[0]?.count || 0);

    logger.info(
      `ClearServiceOnProviderLlmCostBudgets: cleared serviceId on ${cleared} provider-account LLM cost budget(s).`,
    );
  }

  public override async rollback(): Promise<void> {
    /*
     * Nothing to undo: provider-account budgets never counted a telemetry
     * service, so the cleared serviceId was stale.
     */
    return;
  }
}
