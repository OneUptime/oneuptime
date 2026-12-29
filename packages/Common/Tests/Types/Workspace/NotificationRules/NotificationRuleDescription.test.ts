import WorkspaceNotificationRule from "../../../../Models/DatabaseModels/WorkspaceNotificationRule";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import {
  canChooseDescription,
  getDescriptionToPost,
  NotificationRuleDescription,
} from "../../../../Types/Workspace/NotificationRules/NotificationRuleDescription";
import { describe, expect, test } from "@jest/globals";

/*
 * HOW MUCH OF A RECORD'S DESCRIPTION A RULE'S MESSAGES SHOW (#14506).
 *
 * The server reads the same three words from the rule (DescriptionToPost in
 * ou-db-pg), refuses any other when a rule is saved, and refuses the choice
 * for the kinds of rule whose messages carry no description; a Rust test
 * reads this enum and these kinds from the file itself.
 */

describe("a rule's choice", () => {
  test("is stored in the words the API takes", () => {
    expect(Object.values(NotificationRuleDescription)).toEqual([
      "Full",
      "FirstLines",
      "None",
    ]);
  });

  test("is in the API's text about a rule, with what each word means", () => {
    const apiText: string =
      new WorkspaceNotificationRule().getTableColumnMetadata("notificationRule")
        .description || "";
    const [, said = ""] = apiText.split(" descriptionToPost is ");

    for (const choice of Object.values(NotificationRuleDescription)) {
      expect(said.split(".")[0]).toMatch(new RegExp(`\\b${choice}\\b`));
    }
  });

  test("is what the rule holds, and all of the description without one", () => {
    for (const choice of Object.values(NotificationRuleDescription)) {
      expect(getDescriptionToPost({ descriptionToPost: choice })).toBe(choice);
    }

    // Every rule saved before the choice, and whatever is not one of the three.
    for (const rule of [
      undefined,
      null,
      {},
      { descriptionToPost: undefined },
      { descriptionToPost: null },
      { descriptionToPost: "firstlines" },
      { descriptionToPost: 1 },
    ]) {
      expect({ rule, shows: getDescriptionToPost(rule) }).toEqual({
        rule,
        shows: NotificationRuleDescription.Full,
      });
    }
  });

  test("is offered to every kind of rule whose messages carry a description", () => {
    expect(
      Object.values(NotificationRuleEventType).filter(canChooseDescription),
    ).toEqual(
      Object.values(NotificationRuleEventType).filter(
        (eventType: NotificationRuleEventType): boolean => {
          return ![
            NotificationRuleEventType.SecurityCase,
            NotificationRuleEventType.SecurityHunt,
            NotificationRuleEventType.ServiceLevelObjective,
          ].includes(eventType);
        },
      ),
    );
    expect(canChooseDescription(NotificationRuleEventType.Incident)).toBe(true);
    expect(canChooseDescription(NotificationRuleEventType.Monitor)).toBe(true);
  });
});
