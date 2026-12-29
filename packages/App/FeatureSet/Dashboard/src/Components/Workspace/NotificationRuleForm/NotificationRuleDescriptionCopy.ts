import { NotificationRuleDescription } from "Common/Types/Workspace/NotificationRules/NotificationRuleDescription";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * HOW MUCH OF A DESCRIPTION A RULE'S MESSAGES SHOW, IN PLAIN WORDS
 * (issue #14506).
 *
 * The three answers under the rule form's More fields, and what the form's
 * "What this rule does" and the rule's card say of a rule that shows less
 * than all of it. One set of words for every kind of rule: none names the
 * record. React-free, so App's tests can read it.
 */

export const DESCRIPTION_TO_POST_TITLE: string = translationKey(
  "Description in Messages",
);

export interface DescriptionToPostCopy {
  title: string;
  description: string;
  // What the rule does with it; nothing for a rule that shows all of it.
  sentence?: string | undefined;
}

export const DESCRIPTION_TO_POST_COPY: Readonly<
  Record<NotificationRuleDescription, DescriptionToPostCopy>
> = {
  [NotificationRuleDescription.Full]: {
    title: translationKey("Full description"),
    description: translationKey("All of it, as it is written in OneUptime."),
  },
  [NotificationRuleDescription.FirstLines]: {
    title: translationKey("First lines"),
    description: translationKey(
      "The first 5 lines, up to 300 characters, with a link to the rest.",
    ),
    sentence: translationKey(
      "Shows only the first lines of descriptions, with a link to the rest.",
    ),
  },
  [NotificationRuleDescription.None]: {
    title: translationKey("No description"),
    description: translationKey("The rest of the message stays the same."),
    sentence: translationKey("Leaves descriptions out of its messages."),
  },
};
