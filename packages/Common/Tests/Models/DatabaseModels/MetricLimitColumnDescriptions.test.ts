import Project from "../../../Models/DatabaseModels/Project";
import Service from "../../../Models/DatabaseModels/Service";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import { describe, expect, test } from "@jest/globals";

/*
 * THE API REFERENCE PROMISES NO LIMIT THAT NOBODY KEEPS.
 *
 * A service and a project can each save a budget of metric series and a
 * retention for each resolution of a metric. Nothing enforces them, so the
 * descriptions the API reference and the Terraform docs are made from say so
 * and name the settings that do the job (#19398).
 *
 * Whoever makes one of them work changes its description and this test.
 */

function columnOf(model: BaseModel, column: string): TableColumnMetadata {
  const metadata: TableColumnMetadata = model.getTableColumnMetadata(column);

  expect(metadata).toBeDefined();

  return metadata;
}

describe("the metric limits nothing enforces", () => {
  test.each([
    ["a service's", new Service(), "metricCardinalityBudget"],
    ["a project's", new Project(), "defaultMetricCardinalityBudget"],
  ] as Array<[string, BaseModel, string]>)(
    "%s budget of metric series says so, and names metric pipeline rules",
    (_whose: string, model: BaseModel, column: string) => {
      const description: string = columnOf(model, column).description || "";

      expect(description).toMatch(/^Not enforced: /);
      expect(description).toContain("Use metric pipeline rules");
    },
  );

  test.each([
    [
      "a service's",
      new Service(),
      "metricDownsamplingRetentionDays",
      ["telemetryRetentionConfig", "retainTelemetryDataForDays"],
    ],
    [
      "a project's",
      new Project(),
      "defaultMetricDownsamplingRetentionDays",
      ["telemetryRetentionConfig", "defaultTelemetryRetentionInDays"],
    ],
  ] as Array<[string, BaseModel, string, Array<string>]>)(
    "%s retention for each resolution says so, and names what sets how long metrics are kept",
    (
      _whose: string,
      model: BaseModel,
      column: string,
      settings: Array<string>,
    ) => {
      const description: string = columnOf(model, column).description || "";

      expect(description).toMatch(/^Not enforced: /);

      for (const setting of settings) {
        expect(description).toContain(columnOf(model, setting).title);
      }
    },
  );
});
