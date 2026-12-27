import fs from "fs";
import path from "path";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import Project from "../../../../Models/DatabaseModels/Project";
import TelemetryIngestionKey from "../../../../Models/DatabaseModels/TelemetryIngestionKey";
import TelemetryIngestionTeamLabelBudget from "../../../../Models/DatabaseModels/TelemetryIngestionTeamLabelBudget";
import {
  getTableColumn,
  getTableColumnNames,
} from "../../../../Types/Database/TableColumn";
import TelemetryIngestionBudgetMetricType from "../../../../Types/Telemetry/TelemetryIngestionBudgetMetricType";
import { BUDGETS_CARD_DESCRIPTION } from "../../../../UI/Components/TelemetryIngestionBudget/TelemetryIngestionBudgetStatusCard";
import TelemetryIngestionBudgetMetricTypeUtil from "../../../../Utils/Telemetry/TelemetryIngestionBudgetMetricType";
import { describe, expect, test } from "@jest/globals";

const RUST_USAGE_METRICS_FILE: string = path.resolve(
  __dirname,
  "../../../../../../rust/crates/ou-telemetry-jobs/src/telemetry_usage/usage_metrics.rs",
);
const METRIC_DESCRIPTION_PATTERN: RegExp =
  /pub fn metric_description\(\) -> String \{\s*format!\("([^"]+)"\)/;

function readRustUsageMetricDescription(): string {
  const source: string = fs.readFileSync(RUST_USAGE_METRICS_FILE, "utf8");
  const match: RegExpMatchArray | null = source.match(
    METRIC_DESCRIPTION_PATTERN,
  );

  if (!match || !match[1]) {
    throw new Error(
      `Could not find metric_description() in ${RUST_USAGE_METRICS_FILE}`,
    );
  }

  return match[1];
}

/*
 * What an ingestion budget counts (#18806): the bytes telemetry is stored
 * in, as its usage does. Up to 18.7 it was what arrived, and the server had
 * changed while the cards, the API and the metrics still said the old thing.
 */
const COUNTS_AS_STORED: RegExp = /at the size (?:it is|they are) stored in/;
const COUNTS_AS_IT_ARRIVES: RegExp = /arrive|decompress/i;

// A daily budget's column; the shares of a project's own admins say whose budget they divide.
const DAILY_BUDGET: RegExp =
  /^(?:total|logs|traces|metrics|profiles|securityEvents)DailyIngestionBudgetInGB$/;

describe("what an ingestion budget counts", () => {
  test.each<[string, BaseModel, number]>([
    ["the instance's", new GlobalConfig(), 6],
    ["a project's", new Project(), 6],
    ["an ingestion key's", new TelemetryIngestionKey(), 5],
    ["a team's or a label's", new TelemetryIngestionTeamLabelBudget(), 4],
  ])(
    "%s daily budgets say so in the API",
    (_whose: string, model: BaseModel, budgets: number) => {
      const descriptions: Array<string> = getTableColumnNames(model)
        .all.filter((column: string): boolean => {
          return DAILY_BUDGET.test(column);
        })
        .map((column: string): string => {
          return getTableColumn(model, column).description || "";
        });

      expect(descriptions).toHaveLength(budgets);

      for (const description of descriptions) {
        expect(description).toMatch(COUNTS_AS_STORED);
        expect(description).not.toMatch(COUNTS_AS_IT_ARRIVES);
      }
    },
  );

  test("today's budgets and the metrics of budgets and usage say so", () => {
    for (const text of [
      BUDGETS_CARD_DESCRIPTION,
      TelemetryIngestionBudgetMetricTypeUtil.getDescription(
        TelemetryIngestionBudgetMetricType.UsedBytes,
      ),
      readRustUsageMetricDescription(),
    ]) {
      expect(text).toMatch(COUNTS_AS_STORED);
      expect(text).not.toMatch(COUNTS_AS_IT_ARRIVES);
    }
  });
});
