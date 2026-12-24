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
import TelemetryUsageMetricType from "../../../../Types/Telemetry/TelemetryUsageMetricType";
import { BUDGETS_CARD_DESCRIPTION } from "../../../../UI/Components/TelemetryIngestionBudget/TelemetryIngestionBudgetStatusCard";
import TelemetryIngestionBudgetMetricTypeUtil from "../../../../Utils/Telemetry/TelemetryIngestionBudgetMetricType";
import TelemetryUsageMetricTypeUtil from "../../../../Utils/Telemetry/TelemetryUsageMetricType";
import {
  ADMIN_DASHBOARD_CODES,
  readAdminDashboardLocale,
} from "../../../Helpers/AdminDashboardLocales";
import { describe, expect, test } from "@jest/globals";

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
      TelemetryUsageMetricTypeUtil.getDescription(
        TelemetryUsageMetricType.UsageBytes,
      ),
    ]) {
      expect(text).toMatch(COUNTS_AS_STORED);
      expect(text).not.toMatch(COUNTS_AS_IT_ARRIVES);
    }
  });

  test.each([...ADMIN_DASHBOARD_CODES])(
    "%s: where an instance admin sets them, a budget from 18.7 or before may have to be larger",
    (language: string) => {
      const pages: Record<
        string,
        { ingestionBudgets: Record<string, string> }
      > = readAdminDashboardLocale(language)["pages"] as unknown as Record<
        string,
        { ingestionBudgets: Record<string, string> }
      >;

      for (const page of ["settings", "projectView"]) {
        const text: string =
          pages[page]!.ingestionBudgets["dailyCardDescription"]!;

        expect(text).toContain("18.7");

        if (language === "en") {
          expect(text).toMatch(COUNTS_AS_STORED);
        }
      }
    },
  );
});
