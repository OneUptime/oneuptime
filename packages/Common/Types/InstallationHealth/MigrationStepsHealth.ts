import { translationKey } from "../Translator";
import ClickhouseSchemaSyncUtil, {
  ClickhouseSchemaIssue,
  ClickhouseSchemaIssueKind,
  ClickhouseSchemaSyncSnapshot,
  ClickhouseSchemaSyncStatus,
} from "../Database/ClickhouseSchemaSync";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { InstallKindWords, getInstallKindWords } from "./InstallKindWords";

/*
 * WHAT THE CLICKHOUSE SCHEMA SYNC AND THE STARTUP MIGRATIONS COULD NOT DO,
 * AS ONEUPTIME HEALTH SAYS IT (#12891).
 *
 * Two steps of every upgrade, and of every start where no migrate Job owns
 * them, used to report to the log alone:
 *
 *   - The ClickHouse schema sync only adds. A column whose type differs
 *     from the model stays so, a materialized view whose table has
 *     aggregate columns of an older type is left out - and the telemetry it
 *     fills stops filling - and a view it cannot create is skipped. What the
 *     latest sync found is kept in ClickhouseSchemaSync
 *     (Types/Database/ClickhouseSchemaSync): a finding to look at, which
 *     names the first of them, and whether a data migration of the release
 *     is left that may change it.
 *   - A startup migration applies settings from the environment, such as
 *     the GLOBAL_LLM_PROVIDER_* provider, on every start, and one that
 *     throws is skipped so the start goes on. Its failure is kept in
 *     MigrationFailure until a later start runs it: a finding to fix, since
 *     what it applies did not apply.
 *
 * Pure, with no Node or browser APIs.
 */

// What the latest ClickHouse schema sync found, as OneUptime Health reads it.
export interface InstallationHealthClickhouseSchema {
  sync: ClickhouseSchemaSyncSnapshot;
  /*
   * How many data migrations of the running release are left to run: one
   * of them may change what the sync cannot.
   */
  pendingDataMigrations: number;
}

// A startup migration that failed, and has not run since.
export interface InstallationHealthStartupMigrationFailure {
  migrationName: string;
  errorMessage: string;
  // When it failed (ISO); null when not known.
  attemptedAt: string | null;
}

/*
 * What the finding says of what the sync could not do, besides the
 * catalogue's ClickhouseSchemaDrift words (a column whose type differs).
 */
export const INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS: Readonly<{
  syncFailed: string;
  viewLeftOut: string;
  viewFailed: string;
  columnNotAdded: string;
  viewLeftAsItIs: string;
}> = {
  syncFailed: translationKey(
    "The ClickHouse schema sync of {{version}} stopped on {{time}}, so some of what {{version}} adds to ClickHouse may be missing. The error: {{reason}}",
  ),
  viewLeftOut: translationKey(
    "The materialized view {{view}} is missing, so {{telemetry}} stop filling: its table {{table}} has aggregate columns of an older type, and the ClickHouse schema sync of {{version}} does not create a view it cannot fill.",
  ),
  viewFailed: translationKey(
    "The ClickHouse schema sync of {{version}} could not create the materialized view {{view}}, so {{telemetry}} may stop filling. The error: {{reason}}",
  ),
  columnNotAdded: translationKey(
    "The ClickHouse schema sync of {{version}} could not add the column {{column}} to {{table}}, so what writes it fails. The error: {{reason}}",
  ),
  viewLeftAsItIs: translationKey(
    "The materialized view {{view}} differs from the model of {{version}}, and the ClickHouse schema sync left it as it is: recreating it could not be shown to be safe.",
  ),
};

/*
 * The fix, besides the catalogue's (no data migration is left that would
 * change it): while data migrations of the release are left to run, and
 * for what an error stopped.
 */
export const INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX: Readonly<{
  dataMigrationsLeft: string;
  error: string;
}> = {
  dataMigrationsLeft: translationKey(
    "Data migrations of {{version}} are left to run, and one of them may change it: wait for them, and see the Migrations page, which lists everything the sync found under Database migrations.",
  ),
  error: translationKey(
    "Fix what the error names, such as a ClickHouse host that is down or out of disk, then run the sync again: on Kubernetes, run helm upgrade, whose migrate Job syncs the schema; on Docker Compose, restart OneUptime.",
  ),
};

/*
 * The error's fix on the standalone quickstart (#13059), whose app syncs
 * the schema as it starts: restarting it runs the sync again. Docker
 * Compose, Kubernetes and a server that cannot tell read the words for
 * both.
 */
export const INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_ERROR_FIX_ON: InstallKindWords =
  {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Fix what the error names, such as a ClickHouse host that is down or out of disk, then run the sync again: restart OneUptime with docker compose -f compose.quickstart.yml restart app.",
    ),
  };

// What a finding of the ClickHouse schema says: null when the catalogue's.
export interface ClickhouseSchemaSentence {
  words: string | null;
  fix: string | null;
  values: Record<string, string>;
  // Times the reader reads in their zone (ISO), by placeholder.
  times: Record<string, string>;
}

// What the finding says when the sync recorded no error.
const NO_ERROR_RECORDED: string = "no error was recorded";

// The kinds of issue, the one that matters most first.
const ISSUE_ORDER: ReadonlyArray<ClickhouseSchemaIssueKind> = [
  ClickhouseSchemaIssueKind.ViewLeftOut,
  ClickhouseSchemaIssueKind.ViewFailed,
  ClickhouseSchemaIssueKind.ColumnNotAdded,
  ClickhouseSchemaIssueKind.ColumnType,
  ClickhouseSchemaIssueKind.ViewLeftAsItIs,
];

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const timeOf: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  const ms: number = typeof value === "string" ? Date.parse(value) : Number.NaN;

  return Number.isNaN(ms) ? null : new Date(ms).toISOString();
};

export default class MigrationStepsHealthUtil {
  /*
   * The issue a finding names: a view left out first - its telemetry
   * stops - then what an error kept from being done, then a column of an
   * aggregate type, whose drift keeps views from being created.
   */
  public static getMainIssue(
    issues: Array<ClickhouseSchemaIssue>,
  ): ClickhouseSchemaIssue | null {
    for (const kind of ISSUE_ORDER) {
      const ofKind: Array<ClickhouseSchemaIssue> = issues.filter(
        (issue: ClickhouseSchemaIssue): boolean => {
          return issue.kind === kind;
        },
      );
      const main: ClickhouseSchemaIssue | undefined =
        ofKind.find((issue: ClickhouseSchemaIssue): boolean => {
          return issue.isAggregate;
        }) || ofKind[0];

      if (main) {
        return main;
      }
    }

    return null;
  }

  /*
   * What a finding of the latest sync says, or null when it found nothing
   * and got through: a sync that stopped first, then its main issue. The
   * fix of an error is the install's own (installKind); left out, the
   * words for both.
   */
  public static describeClickhouseSchema(
    schema: InstallationHealthClickhouseSchema,
    installKind?: ServerInstallKind | null | undefined,
  ): ClickhouseSchemaSentence | null {
    const sync: ClickhouseSchemaSyncSnapshot = schema.sync;
    const fixOfIssue: string | null =
      schema.pendingDataMigrations > 0
        ? INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX.dataMigrationsLeft
        : null;
    const fixOfError: string = getInstallKindWords({
      installKind: installKind,
      both: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX.error,
      byInstallKind: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_ERROR_FIX_ON,
    });

    if (sync.status === ClickhouseSchemaSyncStatus.Failed) {
      return {
        words: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS.syncFailed,
        fix: fixOfError,
        values: {
          version: sync.appVersion,
          reason: sync.errorMessage || NO_ERROR_RECORDED,
        },
        times: { time: sync.syncedAt },
      };
    }

    const issue: ClickhouseSchemaIssue | null =
      MigrationStepsHealthUtil.getMainIssue(sync.issues);

    if (!issue) {
      return null;
    }

    const values: Record<string, string> = {
      version: sync.appVersion,
      table: issue.table,
      column: issue.column || "",
      view: issue.view || "",
      telemetry: issue.telemetry || issue.table,
      expected: issue.expectedType || "",
      actual: issue.actualType || "",
      reason: issue.reason || NO_ERROR_RECORDED,
    };

    switch (issue.kind) {
      case ClickhouseSchemaIssueKind.ViewLeftOut:
        return {
          words: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS.viewLeftOut,
          fix: fixOfIssue,
          values: values,
          times: {},
        };
      case ClickhouseSchemaIssueKind.ViewFailed:
        return {
          words: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS.viewFailed,
          fix: fixOfError,
          values: values,
          times: {},
        };
      case ClickhouseSchemaIssueKind.ColumnNotAdded:
        return {
          words: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS.columnNotAdded,
          fix: fixOfError,
          values: values,
          times: {},
        };
      case ClickhouseSchemaIssueKind.ViewLeftAsItIs:
        return {
          words: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS.viewLeftAsItIs,
          fix: fixOfIssue,
          values: values,
          times: {},
        };
      default:
        // A column whose type differs: the catalogue's words.
        return { words: null, fix: fixOfIssue, values: values, times: {} };
    }
  }

  /*
   * The latest sync as the Migrations page's answer has it, with how many
   * data migrations are left; null when there is none, or it does not read.
   */
  public static readClickhouseSchema(
    value: unknown,
    pendingDataMigrations: number,
  ): InstallationHealthClickhouseSchema | null {
    const sync: ClickhouseSchemaSyncSnapshot | null =
      ClickhouseSchemaSyncUtil.read(value);

    return sync
      ? {
          sync: sync,
          pendingDataMigrations: Math.max(0, pendingDataMigrations || 0),
        }
      : null;
  }

  /*
   * The startup migrations' failed attempts, as the Migrations page's
   * answer lists them (newest first): the latest of each migration.
   */
  public static readStartupMigrationFailures(
    value: unknown,
  ): Array<InstallationHealthStartupMigrationFailure> {
    const failures: Array<InstallationHealthStartupMigrationFailure> = [];
    const seen: Set<string> = new Set();

    for (const row of Array.isArray(value) ? value : []) {
      if (!isObject(row)) {
        continue;
      }

      const name: string =
        typeof row["migrationName"] === "string"
          ? row["migrationName"].trim()
          : "";

      if (!name || seen.has(name)) {
        continue;
      }

      seen.add(name);
      failures.push({
        migrationName: name,
        errorMessage:
          typeof row["errorMessage"] === "string" && row["errorMessage"].trim()
            ? row["errorMessage"].trim()
            : NO_ERROR_RECORDED,
        attemptedAt: timeOf(row["attemptedAt"]),
      });
    }

    return failures;
  }
}
