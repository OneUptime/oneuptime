import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import MigrationStepsHealthUtil, {
  INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX,
  INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS,
  InstallationHealthClickhouseSchema,
} from "../../../Types/InstallationHealth/MigrationStepsHealth";
import {
  ClickhouseSchemaIssue,
  ClickhouseSchemaIssueKind,
  ClickhouseSchemaSyncSnapshot,
  ClickhouseSchemaSyncStatus,
} from "../../../Types/Database/ClickhouseSchemaSync";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT THE CLICKHOUSE SCHEMA SYNC AND THE STARTUP MIGRATIONS COULD NOT DO,
 * AS ONEUPTIME HEALTH SAYS IT (#12891).
 *
 * Both reported to the log alone. The latest ClickHouse schema sync's row
 * is a finding to look at, naming the first thing it could not do - a view
 * left out first, its telemetry stopped - and whether a data migration of
 * the release is left that may change it. A startup migration that failed,
 * and has not run since, is a finding to fix.
 */

const SYNCED_AT: string = "2026-12-04T11:58:00.000Z";

function issue(
  overrides: Partial<ClickhouseSchemaIssue> = {},
): ClickhouseSchemaIssue {
  return {
    kind: ClickhouseSchemaIssueKind.ColumnType,
    table: "Log",
    column: "severityNumber",
    view: null,
    telemetry: null,
    expectedType: "Int32",
    actualType: "Int8",
    isAggregate: false,
    reason: null,
    ...overrides,
  };
}

const VIEW_LEFT_OUT: ClickhouseSchemaIssue = issue({
  kind: ClickhouseSchemaIssueKind.ViewLeftOut,
  table: "MetricItemAggMV1m",
  column: null,
  view: "MetricItemAggMV1mMV",
  telemetry: "Metric 1-Minute Aggregates",
  expectedType: null,
  actualType: null,
  isAggregate: true,
});

function schema(
  overrides: Partial<ClickhouseSchemaSyncSnapshot> = {},
  pendingDataMigrations: number = 0,
): InstallationHealthClickhouseSchema {
  return {
    sync: {
      appVersion: "18.4.0",
      hostName: "oneuptime-migrate-7-x2k9q",
      status: ClickhouseSchemaSyncStatus.Done,
      errorMessage: null,
      issues: [issue()],
      syncedAt: SYNCED_AT,
      ...overrides,
    },
    pendingDataMigrations: pendingDataMigrations,
  };
}

function facts(
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [{ name: "WorkerCritical", waiting: 0, workers: 2, overdue: 0 }],
    version: {
      current: "18.4.0",
      latest: "18.4.0",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...overrides,
  };
}

function findingsOf(
  overrides: Partial<InstallationHealthFacts>,
): Array<InstallationHealthFinding> {
  return InstallationHealthUtil.evaluate(facts(overrides));
}

describe("what the latest ClickHouse schema sync could not do", () => {
  test("a column whose type differs: a finding to look at, with the table, the column and both types", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf({
      clickhouseSchema: schema(),
    });

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.ClickhouseSchemaDrift,
      level: InstallationHealthLevel.Warn,
      words:
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ClickhouseSchemaDrift
        ].words,
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
    });
    expect(findings[0]!.sentence).toBe(
      "ClickHouse's Log.severityNumber is Int8, where the model of 18.4.0 has Int32. The ClickHouse schema sync adds what is missing but never changes a column's type, so it stays so until a data migration changes it.",
    );
    // No data migration is left: the catalogue's fix says so.
    expect(findings[0]!.fixSentence).toBe(
      // Where on the Migrations page to read (FixPagesShowWhatTheyName, #12791).
      "No data migration of 18.4.0 is left to change it. Open an issue on OneUptime's GitHub with what the Migrations page lists under Database migrations: changing a ClickHouse column, or rebuilding a view, is a data migration's job.",
    );
  });

  test("while data migrations of the release are left to run, the fix says one of them may change it", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf({
      clickhouseSchema: schema({}, 3),
      migrations: { pending: 3, failure: null },
    });
    const drift: InstallationHealthFinding | undefined = findings.find(
      (finding: InstallationHealthFinding): boolean => {
        return finding.id === InstallationHealthFindingId.ClickhouseSchemaDrift;
      },
    );

    expect(drift?.fix).toBe(
      INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX.dataMigrationsLeft,
    );
    expect(drift?.fixSentence).toContain("Data migrations of 18.4.0");
  });

  test("a view it left out comes first, and names the telemetry that stops filling", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf({
      clickhouseSchema: schema({ issues: [issue(), VIEW_LEFT_OUT] }),
    });

    expect(findings).toHaveLength(1);
    expect(findings[0]!.words).toBe(
      INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS.viewLeftOut,
    );
    expect(findings[0]!.sentence).toBe(
      "The materialized view MetricItemAggMV1mMV is missing, so Metric 1-Minute Aggregates stop filling: its table MetricItemAggMV1m has aggregate columns of an older type, and the ClickHouse schema sync of 18.4.0 does not create a view it cannot fill.",
    );
  });

  test("what an error kept it from doing names the error, and the fix is to fix it and sync again", () => {
    const failed: ClickhouseSchemaIssue = issue({
      kind: ClickhouseSchemaIssueKind.ViewFailed,
      table: "SpanCountBaseline",
      column: null,
      view: "SpanCountBaselineMV",
      telemetry: "Span Count Baselines",
      reason: "Code: 241. DB::Exception: Memory limit exceeded",
      expectedType: null,
      actualType: null,
    });
    const findings: Array<InstallationHealthFinding> = findingsOf({
      clickhouseSchema: schema({ issues: [issue(), failed] }),
    });

    expect(findings[0]).toMatchObject({
      words: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS.viewFailed,
      fix: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX.error,
    });
    expect(findings[0]!.sentence).toContain(
      "could not create the materialized view SpanCountBaselineMV, so Span Count Baselines may stop filling. The error: Code: 241. DB::Exception: Memory limit exceeded",
    );
  });

  test("a sync an error stopped says so first, with when and why", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf({
      clickhouseSchema: schema({
        status: ClickhouseSchemaSyncStatus.Failed,
        errorMessage: "Timeout exceeded while reading from socket",
      }),
    });

    expect(findings[0]).toMatchObject({
      words: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS.syncFailed,
      fix: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX.error,
      times: { time: SYNCED_AT },
    });
    expect(findings[0]!.sentence).toBe(
      "The ClickHouse schema sync of 18.4.0 stopped on 2026-12-04 11:58 UTC, so some of what 18.4.0 adds to ClickHouse may be missing. The error: Timeout exceeded while reading from socket",
    );
  });

  test("a sync that got through and found nothing, or none at all, says nothing", () => {
    expect(findingsOf({ clickhouseSchema: schema({ issues: [] }) })).toEqual(
      [],
    );
    expect(findingsOf({ clickhouseSchema: null })).toEqual([]);
    expect(findingsOf({})).toEqual([]);
  });

  test("of several columns, one of an aggregate type is named first: its drift keeps views from being created", () => {
    const aggregate: ClickhouseSchemaIssue = issue({
      table: "MetricItemAggMV1m",
      column: "p99",
      isAggregate: true,
    });

    expect(
      MigrationStepsHealthUtil.getMainIssue([issue(), aggregate, issue()]),
    ).toBe(aggregate);
    expect(MigrationStepsHealthUtil.getMainIssue([])).toBe(null);
  });

  test("every word fills every placeholder it has", () => {
    for (const kind of Object.values(ClickhouseSchemaIssueKind)) {
      const sentence: ReturnType<
        typeof MigrationStepsHealthUtil.describeClickhouseSchema
      > = MigrationStepsHealthUtil.describeClickhouseSchema(
        schema({ issues: [issue({ kind: kind, view: "SomeMV" })] }, 1),
      );
      const words: string =
        sentence?.words ||
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ClickhouseSchemaDrift
        ].words;

      for (const placeholder of [
        ...getTemplatePlaceholders(words),
        ...getTemplatePlaceholders(sentence?.fix || ""),
      ]) {
        expect({
          kind,
          placeholder,
          filled: placeholder in sentence!.values,
        }).toEqual({ kind, placeholder, filled: true });
      }
    }
  });
});

describe("a startup migration that failed", () => {
  test("is a finding to fix that names it, when, and its error, until a later start runs it", () => {
    const failures: ReturnType<
      typeof MigrationStepsHealthUtil.readStartupMigrationFailures
    > = MigrationStepsHealthUtil.readStartupMigrationFailures([
      {
        migrationName: "SeedGlobalLlmProviderFromEnvironment",
        errorMessage:
          "GLOBAL_LLM_PROVIDER_TYPE is not a provider OneUptime knows",
        attemptedAt: "2026-12-04T11:30:00.000Z",
        hostName: "oneuptime-app-6d9f-2xk",
        appVersion: "18.4.0",
      },
      // An older attempt of the same migration: the latest is named.
      {
        migrationName: "SeedGlobalLlmProviderFromEnvironment",
        errorMessage: "older",
        attemptedAt: "2026-12-04T10:30:00.000Z",
      },
      { migrationName: "", errorMessage: "no name" },
    ]);

    expect(failures).toEqual([
      {
        migrationName: "SeedGlobalLlmProviderFromEnvironment",
        errorMessage:
          "GLOBAL_LLM_PROVIDER_TYPE is not a provider OneUptime knows",
        attemptedAt: "2026-12-04T11:30:00.000Z",
      },
    ]);

    const findings: Array<InstallationHealthFinding> = findingsOf({
      startupMigrationFailures: failures,
    });

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.StartupMigrationFailed,
      level: InstallationHealthLevel.Fix,
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
      times: { time: "2026-12-04T11:30:00.000Z" },
    });
    expect(findings[0]!.sentence).toBe(
      "The startup migration SeedGlobalLlmProviderFromEnvironment failed on 2026-12-04 11:30 UTC, so what it applies from the environment did not apply. The error: GLOBAL_LLM_PROVIDER_TYPE is not a provider OneUptime knows",
    );
  });

  test("none, or a list that does not read, is no finding", () => {
    expect(MigrationStepsHealthUtil.readStartupMigrationFailures(null)).toEqual(
      [],
    );
    expect(findingsOf({ startupMigrationFailures: [] })).toEqual([]);
  });
});
