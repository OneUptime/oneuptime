import LogRecordingRule from "../../Models/DatabaseModels/LogRecordingRule";
import MetricRecordingRule from "../../Models/DatabaseModels/MetricRecordingRule";
import TraceRecordingRule from "../../Models/DatabaseModels/TraceRecordingRule";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { ColumnAccessControl } from "../../Types/BaseDatabase/AccessControl";
import TableColumnType from "../../Types/Database/TableColumnType";
import { describe, expect, test } from "@jest/globals";

/*
 * Every kind of recording rule keeps the same watermark (#12159):
 * computedUntil, the end of the last minute the rule has written. Its
 * worker moves it with a compare-and-set to claim the minutes it computes
 * (Utils/Telemetry/LogRecordingRuleWindow), so no user may write it - a
 * watermark set by hand would skip minutes or write some twice - while
 * whoever may read the rule sees it, as the rules list's Computed Until.
 */

describe.each([
  { kind: "log", rule: new LogRecordingRule() },
  { kind: "metric", rule: new MetricRecordingRule() },
  { kind: "trace", rule: new TraceRecordingRule() },
])("a $kind recording rule's watermark", ({ rule }: { rule: BaseModel }) => {
  test("is readable by whoever reads the rule, and written by the worker alone", () => {
    const access: ColumnAccessControl | null =
      rule.getColumnAccessControlFor("computedUntil");

    expect(access).not.toBeNull();
    expect(access!.create).toEqual([]);
    expect(access!.update).toEqual([]);
    expect(access!.read).toEqual(rule.readRecordPermissions);
  });

  test("is a time, empty until the rule first runs", () => {
    expect(rule.getTableColumnMetadata("computedUntil")).toEqual(
      expect.objectContaining({
        title: "Computed Until",
        type: TableColumnType.Date,
        required: false,
      }),
    );
  });
});
