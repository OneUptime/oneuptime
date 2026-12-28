import WorkspaceNotificationRule from "../../../Models/DatabaseModels/WorkspaceNotificationRule";
import WorkspaceNotificationSummary from "../../../Models/DatabaseModels/WorkspaceNotificationSummary";
import SloErrorBudgetPolicyChange from "../../../Types/ServiceLevelObjective/SloErrorBudgetPolicyChange";
import SloStatusChange from "../../../Types/ServiceLevelObjective/SloStatusChange";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import {
  ConditionType,
  NotificationRuleConditionCheckOn,
  NotificationRuleConditionUtil,
} from "../../../Types/Workspace/NotificationRules/NotificationRuleCondition";
import WorkspaceNotificationSummaryType from "../../../Types/Workspace/NotificationSummary/WorkspaceNotificationSummaryType";
import { describe, expect, test } from "@jest/globals";

/*
 * THE API REFERENCE SAYS WHAT A CONDITION NEEDS.
 *
 * Whoever writes a rule or a summary through the API or Terraform has no form
 * to pick from: a condition with a field or a comparison that is none is
 * refused (#20598), so the two columns name every one the forms offer.
 *
 * The API reference and the Terraform documentation are made from the schema
 * IR (ModelsAndTheSchemaFile.test.ts), which workspace_conditions.rs holds to
 * the fields the server takes.
 */

const TEXT: Array<ConditionType> = [
  ConditionType.EqualTo,
  ConditionType.NotEqualTo,
  ConditionType.Contains,
  ConditionType.NotContains,
  ConditionType.StartsWith,
  ConditionType.EndsWith,
];
const PICKED: Array<ConditionType> = [
  ConditionType.ContainsAny,
  ConditionType.NotContains,
];

const COLUMNS: Array<[string, string, Array<NotificationRuleEventType>]> = [
  [
    "a rule's notificationRule",
    new WorkspaceNotificationRule().getTableColumnMetadata("notificationRule")
      .description || "",
    Object.values(NotificationRuleEventType),
  ],
  [
    "a summary's filters",
    new WorkspaceNotificationSummary().getTableColumnMetadata("filters")
      .description || "",
    Object.values(NotificationRuleEventType).filter(
      (eventType: NotificationRuleEventType): boolean => {
        return Object.values<string>(WorkspaceNotificationSummaryType).includes(
          eventType,
        );
      },
    ),
  ],
];

describe("what the API reference says of conditions", () => {
  test.each(COLUMNS)(
    "%s names the fields of every kind of record, as the form offers them",
    (
      _column: string,
      description: string,
      eventTypes: Array<NotificationRuleEventType>,
    ) => {
      expect(eventTypes.length).toBeGreaterThan(3);

      for (const eventType of eventTypes) {
        const fields: Array<NotificationRuleConditionCheckOn> =
          NotificationRuleConditionUtil.getCheckOnByEventType(eventType);

        expect(description).toContain(`${eventType} (${fields.join(", ")})`);
      }

      // By what kind of field it is said how one compares.
      expect(description).toContain(
        `by ${TEXT.slice(0, -1).join(", ")} or ${TEXT.slice(-1).join()}.`,
      );
      expect(description).toContain(
        `by ${PICKED.join(" or ")}, and labels and monitors also by ${ConditionType.ContainsAll}.`,
      );
    },
  );

  test.each(Object.values(NotificationRuleEventType))(
    "the fields of %s compare as the kind of field is said to",
    (eventType: NotificationRuleEventType) => {
      for (const field of NotificationRuleConditionUtil.getCheckOnByEventType(
        eventType,
      )) {
        const textFieldPattern: RegExp = / (Title|Description|Name)$/;
        const multiFieldPattern: RegExp = / Labels$|^Monitors$/;
        const isText: boolean = textFieldPattern.test(field);
        const isOfMany: boolean = multiFieldPattern.test(field);
        const picked: Array<ConditionType> = isOfMany
          ? [...PICKED, ConditionType.ContainsAll]
          : PICKED;

        expect([
          field,
          NotificationRuleConditionUtil.getConditionTypeByCheckOn(field),
        ]).toEqual([field, isText ? TEXT : picked]);
      }
    },
  );

  test("a rule's notificationRule names what can change of an SLO", () => {
    for (const change of [
      ...Object.values(SloErrorBudgetPolicyChange),
      ...Object.values(SloStatusChange),
    ]) {
      expect(COLUMNS[0]![1]).toContain(change);
    }
  });
});
