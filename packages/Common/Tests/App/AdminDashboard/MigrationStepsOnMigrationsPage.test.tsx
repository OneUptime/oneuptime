import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE CLICKHOUSE SCHEMA SYNC AND THE STARTUP MIGRATIONS, ON THE MIGRATIONS
 * PAGE (#12891).
 *
 * The page's ClickHouse card listed the data migrations alone. What the
 * latest ClickHouse schema sync could not do - a column whose type differs,
 * with the table, the column and both types; a view it left out, with the
 * telemetry that stops filling; one it could not create, with the error -
 * and the startup migrations that failed and have not run since, each with
 * its error, now have blocks of their own.
 */

const mockApiGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockApiGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return err instanceof Error ? err.message : String(err);
      },
    },
  };
});

import ClickhouseSchemaSyncBlock from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ClickhouseSchemaSyncBlock";
import MigrationStatus from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/MigrationStatus";
import StartupMigrationsBlock from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/StartupMigrationsBlock";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import {
  ClickhouseSchemaIssueKind,
  ClickhouseSchemaSyncSnapshot,
  ClickhouseSchemaSyncStatus,
} from "../../../Types/Database/ClickhouseSchemaSync";
import { JSONObject } from "../../../Types/JSON";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

function readLocale(locale: string): Record<string, unknown> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, unknown>;
}

async function instanceFor(locale: string): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: locale,
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      [locale]: { translation: readLocale(locale) },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

async function drawIn(language: string, element: ReactElement): Promise<void> {
  render(
    <I18nextProvider i18n={await instanceFor(language)}>
      {element}
    </I18nextProvider>,
  );

  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

function textOf(element: HTMLElement): string {
  return withoutIsolateMarks(element.textContent || "");
}

// The 18.4.0 migrate Job's sync: a column of an older type, a view left out, one it could not create.
function syncOf(
  overrides: Partial<ClickhouseSchemaSyncSnapshot> = {},
): ClickhouseSchemaSyncSnapshot {
  return {
    appVersion: "18.4.0",
    hostName: "oneuptime-migrate-7-x2k9q",
    status: ClickhouseSchemaSyncStatus.Done,
    errorMessage: null,
    issues: [
      {
        kind: ClickhouseSchemaIssueKind.ColumnType,
        table: "MetricItemAggMV1m",
        column: "p99",
        view: null,
        telemetry: null,
        expectedType: "AggregateFunction(quantileBFloat16(0.99), Float64)",
        actualType: "AggregateFunction(quantile(0.99), Float64)",
        isAggregate: true,
        reason: null,
      },
      {
        kind: ClickhouseSchemaIssueKind.ViewLeftOut,
        table: "MetricItemAggMV1m",
        column: null,
        view: "MetricItemAggMV1mMV",
        telemetry: "Metric 1-Minute Aggregates",
        expectedType: null,
        actualType: null,
        isAggregate: true,
        reason: null,
      },
      {
        kind: ClickhouseSchemaIssueKind.ViewFailed,
        table: "SpanCountBaseline",
        column: null,
        view: "SpanCountBaselineMV",
        telemetry: "Span Count Baselines",
        expectedType: null,
        actualType: null,
        isAggregate: false,
        reason: "Code: 241. Memory limit exceeded",
      },
    ],
    syncedAt: "2026-12-04T11:58:00.000Z",
    ...overrides,
  };
}

const STARTUP_FAILURES: JSONObject = {
  recentFailures: [
    {
      migrationName: "SeedGlobalLlmProviderFromEnvironment",
      errorMessage:
        "GLOBAL_LLM_PROVIDER_TYPE is not a provider OneUptime knows",
      errorStack: null,
      attemptedAt: "2026-12-04T11:30:00.000Z",
      hostName: "oneuptime-app-6d9f-2xk",
      appVersion: "18.4.0",
    },
    // An older attempt of the same migration: only the latest is listed.
    {
      migrationName: "SeedGlobalLlmProviderFromEnvironment",
      errorMessage: "older",
      attemptedAt: "2026-12-04T10:30:00.000Z",
    },
  ],
};

beforeEach(() => {
  mockApiGet.mockReset();
});

afterEach(() => {
  cleanup();
});

describe("the latest ClickHouse schema sync", () => {
  test("lists what it could not do: the table, the column and both types; the view and the telemetry that stops filling; the error", async () => {
    await drawIn("en", <ClickhouseSchemaSyncBlock sync={syncOf()} />);

    const block: HTMLElement = screen.getByTestId("clickhouse-schema-sync");

    expect(block).toHaveAttribute("data-status", "Done");
    expect(block).toHaveTextContent("Differs from the model");
    expect(
      textOf(screen.getByTestId("clickhouse-schema-sync-release")),
    ).toContain("18.4.0");
    expect(
      screen
        .getAllByTestId("clickhouse-schema-sync-issue")
        .map((issue: HTMLElement): string => {
          return textOf(issue);
        }),
    ).toEqual([
      "MetricItemAggMV1m.p99 is AggregateFunction(quantile(0.99), Float64), where the model has AggregateFunction(quantileBFloat16(0.99), Float64).",
      "MetricItemAggMV1mMV is missing, so Metric 1-Minute Aggregates stop filling: its table's aggregate columns are of an older type, so it was not created.",
      "SpanCountBaselineMV could not be created: Code: 241. Memory limit exceeded",
    ]);
  });

  test("one an error stopped shows the error; one that found nothing says so", async () => {
    await drawIn(
      "en",
      <ClickhouseSchemaSyncBlock
        sync={syncOf({
          status: ClickhouseSchemaSyncStatus.Failed,
          errorMessage: "Timeout exceeded while reading from socket",
          issues: [],
        })}
      />,
    );

    expect(screen.getByTestId("clickhouse-schema-sync")).toHaveAttribute(
      "data-status",
      "Failed",
    );
    expect(
      screen.getByTestId("clickhouse-schema-sync-error"),
    ).toHaveTextContent("Timeout exceeded while reading from socket");

    cleanup();

    await drawIn(
      "en",
      <ClickhouseSchemaSyncBlock sync={syncOf({ issues: [] })} />,
    );

    expect(screen.getByTestId("clickhouse-schema-sync")).toHaveTextContent(
      "In sync",
    );
    expect(
      screen.getByTestId("clickhouse-schema-sync-nothing"),
    ).toHaveTextContent("It found nothing it could not do.");
  });

  test("before a sync was written, or from a server before #12891, nothing is drawn", async () => {
    for (const sync of [undefined, null, {}]) {
      await drawIn("en", <ClickhouseSchemaSyncBlock sync={sync} />);

      expect(screen.queryByTestId("clickhouse-schema-sync")).toBe(null);

      cleanup();
    }
  });
});

describe("the startup migrations that failed", () => {
  test("lists the latest attempt of each, with when, where, the build and the error", async () => {
    await drawIn("en", <StartupMigrationsBlock status={STARTUP_FAILURES} />);

    const failures: Array<HTMLElement> = screen.getAllByTestId(
      "startup-migrations-failure",
    );

    expect(screen.getByTestId("startup-migrations")).toHaveAttribute(
      "data-status",
      "Failed",
    );
    expect(failures).toHaveLength(1);
    expect(textOf(failures[0]!)).toContain(
      "SeedGlobalLlmProviderFromEnvironment",
    );
    expect(
      textOf(
        within(failures[0]!).getByTestId("startup-migrations-failure-when"),
      ),
    ).toMatch(/^Failed on .+ on oneuptime-app-6d9f-2xk, build 18\.4\.0$/);
    expect(
      within(failures[0]!).getByTestId("startup-migrations-failure-error"),
    ).toHaveTextContent(
      "GLOBAL_LLM_PROVIDER_TYPE is not a provider OneUptime knows",
    );
  });

  test("none failed: it says so; from a server before #12891, nothing is drawn", async () => {
    await drawIn(
      "en",
      <StartupMigrationsBlock status={{ recentFailures: [] }} />,
    );

    expect(screen.getByTestId("startup-migrations")).toHaveTextContent(
      "No failures",
    );

    cleanup();

    await drawIn("en", <StartupMigrationsBlock status={undefined} />);

    expect(screen.queryByTestId("startup-migrations")).toBe(null);
  });
});

describe("the Migrations page", () => {
  test("draws both from its answer, after the migration blocks", async () => {
    mockApiGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        JSON.parse(
          JSON.stringify({
            postgres: { connected: true, isUpToDate: true },
            dataMigrations: { connected: true, isUpToDate: true },
            upgrade: null,
            run: null,
            clickhouseSchema: syncOf(),
            startupMigrations: STARTUP_FAILURES,
          }),
        ) as JSONObject,
        {},
      ),
    );

    await drawIn("en", <MigrationStatus />);

    expect(screen.getByTestId("clickhouse-schema-sync")).toBeVisible();
    expect(screen.getByTestId("startup-migrations")).toBeVisible();
  });
});
