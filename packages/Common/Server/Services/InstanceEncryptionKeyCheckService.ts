import DatabaseService from "./DatabaseService";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Model from "../../Models/DatabaseModels/InstanceEncryptionKeyCheck";
import { AllowEncryptionSecretMismatch } from "../EnvironmentConfig";
import PostgresAppInstance from "../Infrastructure/PostgresDatabase";
import Encryption from "../Utils/Encryption";
import EncryptionKeyCheck, {
  EncryptionKeyCheckBootAction,
  EncryptionKeyCheckResult,
  EncryptionKeyCheckVerdict,
  ENCRYPTION_SECRET_MISMATCH_PROBLEM,
} from "../Utils/EncryptionKeyCheck";
import RotationEnd from "../Utils/EncryptionSecretRotation/RotationEnd";
import logger from "../Utils/Logger";
import { getServerInstallKind } from "../Utils/ServerSetup/ServerInstallKind";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import { ENCRYPTED_VALUE_PREFIX } from "../../Types/Database/EncryptedValue";
import { getTableColumnNames } from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ObjectID from "../../Types/ObjectID";
import { DataSource, EntityMetadata, QueryRunner } from "typeorm";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";

/*
 * The one row of InstanceEncryptionKeyCheck. A fixed id, so "store a check
 * unless one is stored" is a primary-key conflict Postgres settles by itself,
 * however many processes start at once.
 */
export const INSTANCE_ENCRYPTION_KEY_CHECK_ROW_ID: string =
  ObjectID.getZeroObjectID().toString();

/*
 * The sample an installation older than the check is read by (#12874): a
 * few values of each encrypted text column, from table to table, until there
 * are enough - each query bounded, and the whole sample too, so a table of
 * millions of rows with few values costs a boot a couple of seconds at most.
 * It is read once: as soon as it matches, the check is written.
 */
export const KEY_CHECK_SAMPLE_SIZE: number = 12;
export const KEY_CHECK_SAMPLE_PER_COLUMN: number = 3;
export const KEY_CHECK_SAMPLE_STATEMENT_TIMEOUT_MS: number = 2000;
export const KEY_CHECK_SAMPLE_TIME_BUDGET_MS: number = 10000;

/*
 * The tables read first: small, and holding the credentials an installation
 * has most often - the server's own settings, SMTP and SMS, probes, ingestion
 * keys, sign-in providers, workflow variables, monitor secrets.
 */
export const KEY_CHECK_SAMPLE_FIRST_TABLES: ReadonlyArray<string> = [
  "GlobalConfig",
  "ProjectSMTPConfig",
  "ProjectCallSMSConfig",
  "Probe",
  "TelemetryIngestionKey",
  "ProjectOIDC",
  "GlobalOIDC",
  "WorkflowVariable",
  "MonitorSecret",
  "LlmProvider",
  "WorkspaceProjectAuthToken",
  "CodeRepository",
];

/*
 * How long the Health page keeps what a sample said: reading it is a few
 * queries, and only an installation with no check stored reads one.
 */
const HEALTH_SAMPLE_KEPT_FOR_MS: number = 60 * 1000;

// One encrypted column whose whole value is a ciphertext: what a sample reads.
export interface KeyCheckSampleColumn {
  table: string;
  column: string;
}

/*
 * The boot stopped: ENCRYPTION_SECRET is not the key the check was written
 * with. One line in the log, as the line before it says it: where it was
 * thrown from says nothing more, and npm run doctor reads only a container's
 * last lines.
 */
export class EncryptionSecretMismatchError extends Error {
  public constructor() {
    super(`${ENCRYPTION_SECRET_MISMATCH_PROBLEM} OneUptime did not start.`);
    this.stack = `${this.name}: ${this.message}`;
  }
}

function quoteIdentifier(name: string): string {
  return `"${name.replace(/"/g, '""')}"`;
}

// An error's message, for a log line that must never carry a stored value.
function reasonOf(error: unknown): string {
  const message: string =
    error instanceof Error ? error.message : String(error || "");

  return message.replace(/U2FsdGVkX1[A-Za-z0-9+/=]*/g, "[ciphertext]");
}

export class Service extends DatabaseService<Model> {
  // What the Health page's last sample said, and when.
  private healthSample: {
    at: number;
    result: EncryptionKeyCheckResult;
  } | null = null;

  public constructor() {
    super(Model);
  }

  /*
   * Run once by every App process at boot, right after it connects to
   * Postgres and before it serves a request or starts a worker (App/Index.ts),
   * and by the migrate Job before its data migrations (App/Migrate.ts).
   *
   * Reads the check - one query and one decrypt - or, with none stored,
   * reads a sample and writes the check when it matches. Logs what it found
   * (EncryptionKeyCheck.getBootAction) and throws EncryptionSecretMismatchError
   * when the check is stored and ENCRYPTION_SECRET does not read it, unless
   * ALLOW_ENCRYPTION_SECRET_MISMATCH=true. Never throws for a check it could
   * not read: that is logged, and the boot goes on.
   *
   * Then, once the key reads the check, a rotation of ENCRYPTION_SECRET that
   * has finished ends in a process started without
   * ENCRYPTION_SECRET_PREVIOUS: its list of credentials still to hash again
   * goes with it (#13025, RotationEnd). One more query, without
   * ENCRYPTION_SECRET_PREVIOUS only.
   */
  @CaptureSpan()
  public async checkAtBoot(
    options: { allowMismatch?: boolean | undefined } = {},
  ): Promise<EncryptionKeyCheckResult> {
    const result: EncryptionKeyCheckResult = await this.check({
      writesCheckWhenSampleMatches: true,
    });

    const action: EncryptionKeyCheckBootAction =
      EncryptionKeyCheck.getBootAction({
        result,
        allowMismatch: options.allowMismatch ?? AllowEncryptionSecretMismatch,
        // Its fix in this install's words: the quickstart's own (#13059).
        installKind: getServerInstallKind(process.env),
      });

    if (action.log) {
      logger[action.log.level](action.log.message);
    }

    if (action.refusesToStart) {
      throw new EncryptionSecretMismatchError();
    }

    if (result.verdict === EncryptionKeyCheckVerdict.Matches) {
      const dataSource: DataSource | null = PostgresAppInstance.getDataSource();

      if (dataSource) {
        await RotationEnd.endIfOver({
          dataSource,
          keyCheckRowId: INSTANCE_ENCRYPTION_KEY_CHECK_ROW_ID,
        });
      }
    }

    return result;
  }

  /*
   * What the Health page says (/api/admin/health/doctor): the check read
   * again, live, so a database restored from another installation's backup
   * is found while OneUptime runs. Writes nothing. With no check stored, a
   * sample is read, at most once a minute. Never throws.
   */
  @CaptureSpan()
  public async readForHealth(): Promise<EncryptionKeyCheckResult> {
    const stored: string | null | EncryptionKeyCheckResult =
      await this.readStoredCheckOrUnknown();

    if (typeof stored === "string") {
      return EncryptionKeyCheck.readStoredCheck(stored);
    }

    if (stored) {
      return stored;
    }

    if (
      this.healthSample &&
      Date.now() - this.healthSample.at < HEALTH_SAMPLE_KEPT_FOR_MS
    ) {
      return this.healthSample.result;
    }

    const result: EncryptionKeyCheckResult = await this.sampleOrUnknown();

    this.healthSample = { at: Date.now(), result };

    return result;
  }

  /*
   * The check, read: what it says of ENCRYPTION_SECRET. With no check stored,
   * a sample; and when the sample matches and `writesCheckWhenSampleMatches`,
   * the check is written - unless another process wrote one first, which is
   * then read instead, so two processes started with two keys at once cannot
   * both be taken for right. Never while ENCRYPTION_SECRET is rotated
   * (ENCRYPTION_SECRET_PREVIOUS set, #12875): the rotation writes it, with
   * the key it began from, and then with the new one once every value is.
   */
  public async check(options: {
    writesCheckWhenSampleMatches: boolean;
  }): Promise<EncryptionKeyCheckResult> {
    const stored: string | null | EncryptionKeyCheckResult =
      await this.readStoredCheckOrUnknown();

    if (typeof stored === "string") {
      return EncryptionKeyCheck.readStoredCheck(stored);
    }

    if (stored) {
      return stored;
    }

    const sampled: EncryptionKeyCheckResult = await this.sampleOrUnknown();

    if (
      sampled.verdict !== EncryptionKeyCheckVerdict.SampleMatches ||
      !options.writesCheckWhenSampleMatches ||
      Encryption.getPreviousSecret() !== null
    ) {
      return sampled;
    }

    try {
      const written: string | null = await this.writeCheckUnlessStored(
        await EncryptionKeyCheck.makeCheckValue(),
      );

      if (!written) {
        return {
          verdict: EncryptionKeyCheckVerdict.Unknown,
          reason: "the check could not be read back after it was written",
        };
      }

      const result: EncryptionKeyCheckResult =
        EncryptionKeyCheck.readStoredCheck(written);

      if (result.verdict === EncryptionKeyCheckVerdict.Matches) {
        logger.info(
          `ENCRYPTION_SECRET reads the ${sampled.sample?.read || 0} stored values sampled, so it is written down as the key this database is encrypted with (the InstanceEncryptionKeyCheck table). OneUptime checks it at every start from now on.`,
        );
      }

      return result;
    } catch (error) {
      return {
        verdict: EncryptionKeyCheckVerdict.Unknown,
        reason: `the check could not be written: ${reasonOf(error)}`,
      };
    }
  }

  // The stored check value, null when there is none, or Unknown.
  private async readStoredCheckOrUnknown(): Promise<
    string | null | EncryptionKeyCheckResult
  > {
    const dataSource: DataSource | null = PostgresAppInstance.getDataSource();

    if (!dataSource || !dataSource.isInitialized) {
      return {
        verdict: EncryptionKeyCheckVerdict.Unknown,
        reason: "PostgreSQL is not connected",
      };
    }

    try {
      return await this.readStoredCheck(dataSource);
    } catch (error) {
      return {
        verdict: EncryptionKeyCheckVerdict.Unknown,
        reason: `the InstanceEncryptionKeyCheck table could not be read: ${reasonOf(error)}`,
      };
    }
  }

  public async readStoredCheck(dataSource: DataSource): Promise<string | null> {
    const rows: Array<{ keyCheck?: unknown }> = await dataSource.query(
      `SELECT "keyCheck" FROM "InstanceEncryptionKeyCheck" WHERE "_id" = $1`,
      [INSTANCE_ENCRYPTION_KEY_CHECK_ROW_ID],
    );

    const value: unknown = rows?.[0]?.keyCheck;

    return typeof value === "string" && value ? value : null;
  }

  /*
   * Stores `checkValue` unless a check is stored, and hands back the one
   * stored: two statements, each its own transaction, so the read sees a
   * row another process committed while the insert waited on it
   * (InstanceTokenSigningKeyService.getOrCreateKey does the same).
   */
  public async writeCheckUnlessStored(
    checkValue: string,
  ): Promise<string | null> {
    const dataSource: DataSource | null = PostgresAppInstance.getDataSource();

    if (!dataSource) {
      return null;
    }

    await dataSource.query(
      `INSERT INTO "InstanceEncryptionKeyCheck" ("_id", "keyCheck", "version")
        VALUES ($1, $2, 1)
        ON CONFLICT ("_id") DO NOTHING`,
      [INSTANCE_ENCRYPTION_KEY_CHECK_ROW_ID, checkValue],
    );

    return await this.readStoredCheck(dataSource);
  }

  private async sampleOrUnknown(): Promise<EncryptionKeyCheckResult> {
    const dataSource: DataSource | null = PostgresAppInstance.getDataSource();

    if (!dataSource || !dataSource.isInitialized) {
      return {
        verdict: EncryptionKeyCheckVerdict.Unknown,
        reason: "PostgreSQL is not connected",
      };
    }

    try {
      const sample: { values: Array<string>; isComplete: boolean } =
        await this.readSample(dataSource);

      /*
       * Nothing read, and not every column read either: the sample could not
       * say, and nothing is taken for a match.
       */
      if (sample.values.length === 0 && !sample.isComplete) {
        return {
          verdict: EncryptionKeyCheckVerdict.Unknown,
          reason: "no stored value could be read to sample",
        };
      }

      return EncryptionKeyCheck.judgeSample(sample.values);
    } catch (error) {
      return {
        verdict: EncryptionKeyCheckVerdict.Unknown,
        reason: `stored values could not be sampled: ${reasonOf(error)}`,
      };
    }
  }

  /*
   * Every encrypted column whose whole value is a ciphertext - text, a URL,
   * a key in an id column; not JSON, whose fields are encrypted one by one -
   * by table and column as Postgres names them, the first tables first.
   */
  public static getSampleColumns(
    dataSource: DataSource,
  ): Array<KeyCheckSampleColumn> {
    const columns: Array<KeyCheckSampleColumn> = [];

    for (const entity of dataSource.entityMetadatas as Array<EntityMetadata>) {
      const target: unknown = entity.target;

      if (
        typeof target !== "function" ||
        !(target.prototype instanceof BaseModel)
      ) {
        continue;
      }

      const model: BaseModel = new (target as { new (): BaseModel })();

      for (const name of getTableColumnNames(model).encrypted) {
        if (model.getTableColumnMetadata(name)?.type === TableColumnType.JSON) {
          continue;
        }

        const column: ColumnMetadata | undefined =
          entity.findColumnWithPropertyName(name);

        if (column) {
          columns.push({
            table: entity.tableName,
            column: column.databaseName,
          });
        }
      }
    }

    const rank: (table: string) => number = (table: string): number => {
      const index: number = KEY_CHECK_SAMPLE_FIRST_TABLES.indexOf(table);
      return index === -1 ? KEY_CHECK_SAMPLE_FIRST_TABLES.length : index;
    };

    // Stable: the first tables in their order, then every other as it was.
    return columns
      .map((column: KeyCheckSampleColumn, index: number) => {
        return { column, index };
      })
      .sort(
        (
          a: { column: KeyCheckSampleColumn; index: number },
          b: { column: KeyCheckSampleColumn; index: number },
        ): number => {
          return (
            rank(a.column.table) - rank(b.column.table) || a.index - b.index
          );
        },
      )
      .map((entry: { column: KeyCheckSampleColumn }): KeyCheckSampleColumn => {
        return entry.column;
      });
  }

  /*
   * The ciphertexts the sample read, and whether it read every column:
   * KEY_CHECK_SAMPLE_PER_COLUMN of each, soft-deleted rows' too, until there
   * are KEY_CHECK_SAMPLE_SIZE. A value that is not a ciphertext - written
   * before its column was encrypted - is not read. One query that fails or
   * runs out of time costs the sample that column, not the boot.
   */
  private async readSample(
    dataSource: DataSource,
  ): Promise<{ values: Array<string>; isComplete: boolean }> {
    const values: Array<string> = [];
    const deadline: number = Date.now() + KEY_CHECK_SAMPLE_TIME_BUDGET_MS;
    const columns: Array<KeyCheckSampleColumn> =
      Service.getSampleColumns(dataSource);
    let isComplete: boolean = true;

    const runner: QueryRunner = dataSource.createQueryRunner();

    try {
      await runner.connect();

      for (const entry of columns) {
        if (values.length >= KEY_CHECK_SAMPLE_SIZE) {
          break;
        }

        if (Date.now() > deadline) {
          isComplete = false;
          break;
        }

        const column: string = quoteIdentifier(entry.column);

        try {
          await runner.startTransaction();
          await runner.query(
            `SET LOCAL statement_timeout = ${KEY_CHECK_SAMPLE_STATEMENT_TIMEOUT_MS}`,
          );

          const rows: Array<{ value?: unknown }> = await runner.query(
            `SELECT ${column}::text AS "value" FROM ${quoteIdentifier(entry.table)} WHERE ${column}::text LIKE '${ENCRYPTED_VALUE_PREFIX}%' LIMIT ${KEY_CHECK_SAMPLE_PER_COLUMN}`,
          );

          await runner.commitTransaction();

          for (const row of rows || []) {
            if (typeof row.value === "string") {
              values.push(row.value);
            }
          }
        } catch (error) {
          isComplete = false;

          if (runner.isTransactionActive) {
            await runner.rollbackTransaction().catch(() => {
              // The connection is released below either way.
            });
          }

          logger.debug(
            `EncryptionKeyCheck: could not sample ${entry.table}.${entry.column}: ${reasonOf(error)}`,
          );
        }
      }
    } finally {
      await runner.release();
    }

    return { values: values.slice(0, KEY_CHECK_SAMPLE_SIZE), isComplete };
  }
}

export default new Service();
