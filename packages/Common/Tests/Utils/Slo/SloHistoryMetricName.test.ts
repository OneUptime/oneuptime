import { SloWidgetMetric } from "../../../Types/Dashboard/DashboardComponents/DashboardSloComponent";
import SloHistoryMetricName from "../../../Types/ServiceLevelObjective/SloHistoryMetricName";
import { getSloHistoryMetricName } from "../../../Utils/Slo/SloWidgetFormat";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "../../Helpers/RustSource";

/*
 * SloHistory.metricName values are persisted: 400 days of ClickHouse rows
 * already carry them. These tests pin the names in one place and check that
 * the writer (the evaluation worker) and the readers (the dashboard widget
 * and the SLO overview) all agree with it — so a rename, or a new copy of a
 * string that drifts, fails here instead of silently emptying every chart.
 */

const REPO_ROOT: string = path.join(__dirname, "../../../../..");
const PACKAGES_ROOT: string = path.join(REPO_ROOT, "packages");

const WORKER_SOURCE: string = readRustModuleSource(
  path.join(REPO_ROOT, "rust/crates/ou-domain-platform/src/slo_evaluator"),
);

// The worker's own constant of each name (slo_evaluator.rs).
const WORKER_CONSTANTS: Record<keyof typeof SloHistoryMetricName, string> = {
  SliPercent: "SLO_HISTORY_SLI_PERCENT",
  ErrorBudgetRemainingPercent: "SLO_HISTORY_ERROR_BUDGET_REMAINING_PERCENT",
  BurnRate: "SLO_HISTORY_BURN_RATE",
};

describe("SloHistoryMetricName", () => {
  test("the persisted values never change", () => {
    expect({ ...SloHistoryMetricName }).toEqual({
      SliPercent: "sli.percent",
      ErrorBudgetRemainingPercent: "error.budget.remaining.percent",
      BurnRate: "burn.rate",
    });
  });

  test.each(Object.entries(SloHistoryMetricName))(
    "the evaluation worker writes %s",
    (member: string, value: string) => {
      const constant: string =
        WORKER_CONSTANTS[member as keyof typeof SloHistoryMetricName];
      const writer: string | undefined = WORKER_SOURCE.split(
        "async fn write_slo_history_snapshot(",
      )[1]?.split("\n}\n")[0];

      expect(WORKER_SOURCE).toContain(
        `pub const ${constant}: &str = "${value}";`,
      );
      expect(writer).toContain(constant);
    },
  );

  test("the dashboard SLO widget reads the same names", () => {
    expect(getSloHistoryMetricName(SloWidgetMetric.Sli)).toBe(
      SloHistoryMetricName.SliPercent,
    );
    expect(getSloHistoryMetricName(SloWidgetMetric.ErrorBudgetRemaining)).toBe(
      SloHistoryMetricName.ErrorBudgetRemainingPercent,
    );
    expect(getSloHistoryMetricName(SloWidgetMetric.BurnRate)).toBe(
      SloHistoryMetricName.BurnRate,
    );
  });

  test("the SLO overview components use the enum, never a raw copy of a name", () => {
    const sloComponentsDirectory: string = path.join(
      PACKAGES_ROOT,
      "App/FeatureSet/Dashboard/src/Components/Slo",
    );

    const overviewFiles: Array<string> = fs
      .readdirSync(sloComponentsDirectory)
      .filter((fileName: string) => {
        return (
          fileName.startsWith("SloOverview") ||
          fileName.startsWith("SloBudget") ||
          fileName === "useSloHistorySeries.ts"
        );
      });

    // The burn-down card and the history hook must both be in scope.
    expect(overviewFiles).toEqual(
      expect.arrayContaining([
        "SloBudgetBurnDownCard.tsx",
        "useSloHistorySeries.ts",
      ]),
    );

    for (const fileName of overviewFiles) {
      const source: string = fs.readFileSync(
        path.join(sloComponentsDirectory, fileName),
        "utf8",
      );

      for (const value of Object.values(SloHistoryMetricName)) {
        expect({ fileName, hasRawName: source.includes(`"${value}"`) }).toEqual(
          { fileName, hasRawName: false },
        );
      }
    }
  });
});
