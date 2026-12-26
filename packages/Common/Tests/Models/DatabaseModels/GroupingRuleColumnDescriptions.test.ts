import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import { describe, expect, test } from "@jest/globals";

/*
 * THE API REFERENCE NAMES THE SETTINGS A GROUPING RULE GOES BY.
 *
 * The API takes two JSON objects that no rule goes by, matchCriteria and
 * groupByFields. Their descriptions say so and name what does the job: criteria
 * and the single settings, and the Group By settings (#20545).
 *
 * The API reference and the Terraform documentation are made from the schema
 * IR, which grouping_rules_asked_pg.rs (ou-domain-incidents) holds to the same.
 */

const RULES: Array<[string, BaseModel, string]> = [
  ["an alert's", new AlertGroupingRule(), "alertTitlePattern"],
  ["an incident's", new IncidentGroupingRule(), "incidentTitlePattern"],
];

describe("the JSON settings no grouping rule goes by", () => {
  test.each(RULES)(
    "%s matchCriteria and groupByFields say so, and what to use instead",
    (_whose: string, rule: BaseModel, titlePattern: string) => {
      const settings: Array<[string, Array<string>]> = [
        ["matchCriteria", ["criteria", "monitors", titlePattern]],
        ["groupByFields", ["groupByMonitor", "groupBySeverity"]],
      ];

      for (const [column, instead] of settings) {
        const metadata: TableColumnMetadata =
          rule.getTableColumnMetadata(column);
        const description: string = metadata.description || "";

        expect(description).toMatch(
          /^Kept for API compatibility: OneUptime does not read it/,
        );

        for (const setting of instead) {
          expect(rule.getTableColumnMetadata(setting)).toBeDefined();
          expect(description).toContain(setting);
        }
      }
    },
  );
});
