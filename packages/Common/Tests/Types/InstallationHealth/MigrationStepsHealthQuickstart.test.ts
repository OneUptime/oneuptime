import { describe, expect, test } from "@jest/globals";
import MigrationStepsHealthUtil, {
  ClickhouseSchemaSentence,
  INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_ERROR_FIX_ON,
  INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX,
  InstallationHealthClickhouseSchema,
} from "../../../Types/InstallationHealth/MigrationStepsHealth";
import {
  ClickhouseSchemaIssue,
  ClickhouseSchemaIssueKind,
  ClickhouseSchemaSyncSnapshot,
  ClickhouseSchemaSyncStatus,
} from "../../../Types/Database/ClickhouseSchemaSync";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  fillTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";

/*
 * WHAT THE CLICKHOUSE SCHEMA SYNC COULD NOT DO, IN THE STANDALONE
 * QUICKSTART'S OWN WORDS (#13059).
 *
 * The quickstart (compose.quickstart.yml) has no migrate Job and no Helm
 * chart: its app syncs the ClickHouse schema as it starts, so restarting it
 * with docker compose -f compose.quickstart.yml restart app runs the sync
 * again. Docker Compose, Kubernetes and a server that cannot tell read what
 * they read before.
 */

const QUICKSTART: ServerInstallKind = ServerInstallKind.DockerComposeQuickstart;

/*
 * What the quickstart has none of: config.env, npm, the full install's
 * compose files, profiles and diagnose.sh, Helm and kubectl, a bare docker
 * compose that does not name its file, and a Helm value's camelCase or
 * dotted path.
 */
const NOT_THE_QUICKSTARTS: RegExp =
  /config\.env|\bnpm\b|docker-compose\.|diagnose\.sh|COMPOSE_PROFILES|COMPOSE_FILE|--profile|\bHelm\b|\bhelm\b|kubectl|values\.yaml|docker compose (?!-f compose\.quickstart\.yml)|\b[a-z]+[A-Z][A-Za-z]*\b|\b[a-z]+\.(?!env\b|yml\b|json\b|tar\b|dump\b|quickstart\b|seccomp\b)[a-z][A-Za-z]*/;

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

function schema(
  overrides: Partial<ClickhouseSchemaSyncSnapshot> = {},
  pendingDataMigrations: number = 0,
): InstallationHealthClickhouseSchema {
  return {
    sync: {
      appVersion: "18.4.0",
      hostName: "3f2a9c1d0b7e",
      status: ClickhouseSchemaSyncStatus.Done,
      errorMessage: null,
      issues: [issue()],
      syncedAt: "2026-12-08T11:58:00.000Z",
      ...overrides,
    },
    pendingDataMigrations: pendingDataMigrations,
  };
}

// Each sync whose fix is to fix what the error names and sync again.
const ERRORS: ReadonlyArray<InstallationHealthClickhouseSchema> = [
  schema({
    status: ClickhouseSchemaSyncStatus.Failed,
    errorMessage: "Code: 210. DB::NetException: Connection refused",
    issues: [],
  }),
  schema({
    issues: [
      issue({
        kind: ClickhouseSchemaIssueKind.ViewFailed,
        table: "MetricItemAggMV1m",
        column: null,
        view: "MetricItemAggMV1mMV",
        telemetry: "Metric 1-Minute Aggregates",
        reason: "Code: 243. DB::Exception: Cannot reserve 1.00 MiB",
      }),
    ],
  }),
  schema({
    issues: [
      issue({
        kind: ClickhouseSchemaIssueKind.ColumnNotAdded,
        reason: "Code: 243. DB::Exception: Cannot reserve 1.00 MiB",
      }),
    ],
  }),
];

const QUICKSTART_ERROR_FIX: string =
  "Fix what the error names, such as a ClickHouse host that is down or out of disk, then run the sync again: restart OneUptime with docker compose -f compose.quickstart.yml restart app.";

const filledFix: (sentence: ClickhouseSchemaSentence | null) => string = (
  sentence: ClickhouseSchemaSentence | null,
): string => {
  return fillTemplate(sentence?.fix || "", sentence?.values || {});
};

describe("what the ClickHouse schema sync could not do, on the standalone quickstart (#13059)", () => {
  test("an error's fix restarts the quickstart's app, which syncs the schema again, and names neither Helm nor the migrate Job", () => {
    for (const failed of ERRORS) {
      const sentence: ClickhouseSchemaSentence | null =
        MigrationStepsHealthUtil.describeClickhouseSchema(failed, QUICKSTART);
      const fix: string = filledFix(sentence);

      expect(sentence?.fix).toBe(QUICKSTART_ERROR_FIX);
      expect(NOT_THE_QUICKSTARTS.exec(fix)?.[0]).toBeUndefined();
      expect(fix).not.toContain("{{");
      expect(fix).not.toContain("Job");
      expect(fix).toContain(
        "docker compose -f compose.quickstart.yml restart app",
      );
    }
  });

  test("the words for data migrations that are left read alike on every install, and name no install's steps", () => {
    const left: InstallationHealthClickhouseSchema = schema({}, 2);
    const sentence: ClickhouseSchemaSentence | null =
      MigrationStepsHealthUtil.describeClickhouseSchema(left, QUICKSTART);

    expect(sentence?.fix).toBe(
      INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX.dataMigrationsLeft,
    );
    expect(NOT_THE_QUICKSTARTS.exec(filledFix(sentence))?.[0]).toBeUndefined();
  });

  test("the quickstart's sentence has the placeholders of the sentence for both", () => {
    const quickstart: string | undefined = (
      INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_ERROR_FIX_ON as Readonly<
        Partial<Record<ServerInstallKind, string>>
      >
    )[QUICKSTART];

    expect(quickstart).toBe(QUICKSTART_ERROR_FIX);
    expect(getTemplatePlaceholders(quickstart || "").sort()).toEqual(
      getTemplatePlaceholders(
        INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX.error,
      ).sort(),
    );
  });
});

describe("the other installs read what they read before", () => {
  test("Docker Compose, Kubernetes, a server that cannot tell, and a caller that does not say, read the words for both", () => {
    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
      null,
      undefined,
    ]) {
      for (const failed of ERRORS) {
        expect(
          MigrationStepsHealthUtil.describeClickhouseSchema(failed, installKind)
            ?.fix,
        ).toBe(INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX.error);
      }
    }

    expect(
      MigrationStepsHealthUtil.describeClickhouseSchema(ERRORS[0]!)?.fix,
    ).toBe(INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX.error);
  });
});
