import PostmortemActionItemPriority, {
  ALL_POSTMORTEM_ACTION_ITEM_PRIORITIES,
} from "../../../Types/Incident/PostmortemActionItemPriority";
import IncidentPostmortemActionItem from "../../../Models/DatabaseModels/IncidentPostmortemActionItem";
import { describe, expect, test } from "@jest/globals";

/*
 * How much a postmortem's action item matters (#16786): the three words the
 * column, the API and a note's Priority column have, the most pressing first.
 */

describe("the priorities of an action item", () => {
  test("are High, Medium and Low, in the order a picker offers them", () => {
    expect([...ALL_POSTMORTEM_ACTION_ITEM_PRIORITIES]).toEqual([
      PostmortemActionItemPriority.High,
      PostmortemActionItemPriority.Medium,
      PostmortemActionItemPriority.Low,
    ]);
    expect(Object.values(PostmortemActionItemPriority)).toEqual([
      "High",
      "Medium",
      "Low",
    ]);
  });

  test("are the ones the model's column takes, and it needs none", () => {
    const column: ReturnType<
      IncidentPostmortemActionItem["getTableColumnMetadata"]
    > = new IncidentPostmortemActionItem().getTableColumnMetadata("priority");

    expect(column.allowedValues).toEqual([
      ...ALL_POSTMORTEM_ACTION_ITEM_PRIORITIES,
    ]);
    expect(column.required).toBe(false);
    expect(column.defaultValue).toBeUndefined();
  });
});
