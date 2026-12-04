import DataMigrationBase from "./DataMigrationBase";
import ClickHouseMigrationUtil, {
  ClickHouseJsonResult,
} from "./ClickHouseMigrationUtil";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AuditLog from "Common/Models/AnalyticsModels/AuditLog";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import AnalyticsModels from "Common/Models/AnalyticsModels/Index";
import KubernetesCostAllocation from "Common/Models/AnalyticsModels/KubernetesCostAllocation";
import MutableMetric from "Common/Models/AnalyticsModels/MutableMetric";
import NetworkFlow from "Common/Models/AnalyticsModels/NetworkFlow";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import {
  getStorageTableName,
  onClusterClause,
  toStringLiteral,
} from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import logger from "Common/Server/Utils/Logger";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";

type ModelType = { new (): AnalyticsBaseModel };

/*
 * The columns #12232 gave a codec, by model, beside createdAt on every
 * model: those that were codec-less and measured smaller under the codec
 * their model now declares.
 */
export const COLUMNS_GIVEN_A_CODEC: ReadonlyArray<{
  modelType: ModelType;
  columns: ReadonlyArray<string>;
}> = [
  {
    modelType: ExceptionInstance,
    columns: [
      "primaryEntityType",
      "exceptionType",
      "spanStatusCode",
      "escaped",
      "fingerprint",
      "spanName",
      "release",
    ],
  },
  {
    modelType: AuditLog,
    columns: [
      "resourceType",
      "resourceId",
      "resourceName",
      "rootResourceType",
      "rootResourceId",
      "action",
      "userId",
      "userName",
      "userEmail",
      "apiKeyId",
      "apiKeyName",
      "mcpOAuthGrantId",
      "mcpClientName",
      "workflowId",
      "workflowName",
      "workflowRunAs",
      "workflowRunAsCustomRoleName",
      "workflowRunAsGiverUserId",
      "workflowRunAsGiverApiKeyId",
      "workflowRunAsGiverName",
      "retentionDate",
    ],
  },
  {
    modelType: NetworkFlow,
    columns: [
      "exporterIp",
      "srcPort",
      "dstPort",
      "protocol",
      "inputInterfaceIndex",
      "outputInterfaceIndex",
      "octets",
      "packets",
      "flowEndAt",
      "flowFormat",
      "samplingRate",
      "flowCount",
    ],
  },
  {
    modelType: KubernetesCostAllocation,
    columns: ["podName", "nodeName", "providerId"],
  },
];

// One column to give its model's codec: on the model's local table.
export interface CodecChange {
  tableName: string;
  column: string;
  codec: string;
}

// The codec a model declares for a column, as CODEC(...) takes it.
function declaredCodec(model: AnalyticsBaseModel, key: string): string {
  const column: AnalyticsTableColumn | null = model.getTableColumn(key);

  if (!column || !column.codec) {
    throw new Error(
      `SetMeasuredCodecsOnTelemetryColumns: ${model.tableName}.${key} declares no codec`,
    );
  }

  return StatementGenerator.buildCodecString(column.codec);
}

/*
 * The models of every table boot creates: the AnalyticsModels registry,
 * and MutableMetric, whose table boot creates (AnalyticsServices) though
 * the registry leaves it out. The other models it leaves out, the vaults
 * and the scrub rule counts, have no createdAt.
 */
export function getModelsOfEveryTable(): Array<ModelType> {
  return [...AnalyticsModels, MutableMetric];
}

/*
 * Every change, in order: createdAt on each model that has it, then the
 * columns of COLUMNS_GIVEN_A_CODEC. The codecs are the models' own, so a
 * table this converges matches a table a fresh install creates.
 */
export function getCodecChanges(): Array<CodecChange> {
  const changes: Array<CodecChange> = [];

  for (const modelType of getModelsOfEveryTable()) {
    const model: AnalyticsBaseModel = new modelType();

    if (model.getTableColumn("createdAt")) {
      changes.push({
        tableName: model.tableName,
        column: "createdAt",
        codec: declaredCodec(model, "createdAt"),
      });
    }
  }

  for (const entry of COLUMNS_GIVEN_A_CODEC) {
    const model: AnalyticsBaseModel = new entry.modelType();

    for (const column of entry.columns) {
      changes.push({
        tableName: model.tableName,
        column: column,
        codec: declaredCodec(model, column),
      });
    }
  }

  return changes;
}

// A codec as system.columns or a model writes it, to compare: lower case, no spaces, no CODEC(...).
export function normalizeCodec(codec: string): string {
  const compact: string = codec.toLowerCase().replace(/\s+/g, "");
  const wrapped: RegExpMatchArray | null = compact.match(/^codec\((.*)\)$/);

  return wrapped && wrapped[1] !== undefined ? wrapped[1] : compact;
}

/**
 * Gives the columns #12232 measured a codec for the codec their model now
 * declares, on tables an earlier release created without it.
 *
 * createdAt, on every table that has it, is DoubleDelta then ZSTD(1): it
 * is the second a row was written, nearly in order, and LZ4 kept 1 byte a
 * row of it where DoubleDelta and ZSTD keep a fraction of one (measured on
 * 26.7: NetworkFlowV1 2.03 MB to 75 KB per 2M rows, ExceptionItemV3 426 KB
 * to 10 KB per 500k). The listed columns of ExceptionItemV3, AuditLogV2,
 * NetworkFlowV1 and KubernetesCostAllocationV1 were codec-less, so LZ4:
 * ZSTD(1) halves or better their ids, names and fingerprints, T64 and
 * ZSTD(1) their byte and packet counters, and ZSTD(1) alone keeps a flow's
 * end in 27% less than DoubleDelta did (rows sort by its start). The
 * columns left on LZ4 are those it measured smaller: long runs of the same
 * value, such as the project, the resource and the environment.
 *
 * Per column, on the local storage table, ON CLUSTER: ALTER TABLE ...
 * MODIFY COLUMN <column> CODEC(...), which changes the table's metadata
 * only - its type, default and indexes stay, and no part is rewritten
 * (checked on 24.8 and 26.7 clusters of two replicas: no mutation, the
 * same parts). Parts written from then on use the codec, and a merge
 * rewrites older parts with it. A column already on its codec, a table or
 * a column that does not exist, is left alone.
 *
 * Cluster-aware (`runsInClusterMode` left at true), so it reaches every
 * existing install. Idempotent.
 */
export default class SetMeasuredCodecsOnTelemetryColumns extends DataMigrationBase {
  public constructor() {
    super("SetMeasuredCodecsOnTelemetryColumns");
  }

  public static getStatement(change: CodecChange): string {
    return `ALTER TABLE ${getStorageTableName(change.tableName)}${onClusterClause()} MODIFY COLUMN ${change.column} CODEC(${change.codec})`;
  }

  // The codec of each column of a local table, as system.columns writes it ('' for none).
  public static async readCodecs(
    storageTable: string,
  ): Promise<Map<string, string>> {
    const result: { json: () => Promise<unknown> } =
      await MetricService.executeQuery(
        `SELECT name, compression_codec AS codec FROM system.columns WHERE database = currentDatabase() AND table = ${toStringLiteral(storageTable)}`,
        MigrationExecuteOptions,
      );
    const json: ClickHouseJsonResult =
      (await result.json()) as ClickHouseJsonResult;
    const codecs: Map<string, string> = new Map<string, string>();

    for (const row of json.data || []) {
      codecs.set(String(row["name"]), String(row["codec"] ?? ""));
    }

    return codecs;
  }

  public override async migrate(): Promise<void> {
    const failures: Array<string> = [];
    const byTable: Map<string, Array<CodecChange>> = new Map<
      string,
      Array<CodecChange>
    >();

    for (const change of getCodecChanges()) {
      const changes: Array<CodecChange> = byTable.get(change.tableName) || [];
      changes.push(change);
      byTable.set(change.tableName, changes);
    }

    for (const [tableName, changes] of byTable) {
      const storageTable: string = getStorageTableName(tableName);

      try {
        if (!(await ClickHouseMigrationUtil.tableExists(storageTable))) {
          logger.info(
            `SetMeasuredCodecsOnTelemetryColumns: ${storageTable} does not exist; nothing to change.`,
          );
          continue;
        }

        const codecs: Map<string, string> =
          await SetMeasuredCodecsOnTelemetryColumns.readCodecs(storageTable);

        for (const change of changes) {
          const current: string | undefined = codecs.get(change.column);

          if (current === undefined) {
            logger.info(
              `SetMeasuredCodecsOnTelemetryColumns: ${storageTable} has no ${change.column}; nothing to change.`,
            );
            continue;
          }

          if (normalizeCodec(current) === normalizeCodec(change.codec)) {
            continue;
          }

          await MetricService.execute(
            SetMeasuredCodecsOnTelemetryColumns.getStatement(change),
            MigrationExecuteOptions,
          );

          logger.info(
            `SetMeasuredCodecsOnTelemetryColumns: ${storageTable}.${change.column} is CODEC(${change.codec}) now, for the parts written and merged from here on.`,
          );
        }
      } catch (err) {
        logger.error(
          `SetMeasuredCodecsOnTelemetryColumns: failed on ${storageTable}:`,
        );
        logger.error(err as Error);

        failures.push(
          `${storageTable}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    /*
     * Every table is tried before failing. The runner halts the chain here
     * and the next run tries again; the columns already changed are left
     * as they are.
     */
    if (failures.length > 0) {
      throw new Error(
        `SetMeasuredCodecsOnTelemetryColumns: could not set the codecs of ${failures.join("; ")}`,
      );
    }
  }

  public override async rollback(): Promise<void> {
    /*
     * A no-op: the codecs only decide how parts written from here on are
     * compressed, and every codec reads every part.
     */
    return;
  }
}
