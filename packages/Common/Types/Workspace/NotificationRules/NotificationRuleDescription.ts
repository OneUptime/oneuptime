import NotificationRuleEventType from "./EventType";

/*
 * HOW MUCH OF A RECORD'S DESCRIPTION A RULE'S MESSAGES SHOW (issue #14506).
 *
 * The first message about an incident, and the one that says its description
 * was edited, carry the description. It can be long - a runbook, a stack
 * trace, the labels of a pod - and then it fills a channel people glance at.
 * So a rule says how much of it its messages show:
 *
 *   Description in Messages
 *   (o) Full description   All of it, as it is written in OneUptime.
 *   ( ) First lines        The first 5 lines, up to 300 characters, with a
 *                          link to the rest.
 *   ( ) No description     The rest of the message stays the same.
 *
 * It is stored on the rule (BaseNotificationRule.descriptionToPost). No
 * choice - every rule saved before there was one - shows all of it. Where
 * two rules post in one channel, the message is posted once and shows as
 * much as the one of them that asks for more. The server writes the message
 * (created_entries.rs, edit_entries.rs, first_lines.rs in ou-markdown) and
 * picks what each channel reads (destination.rs); an incident's feed always
 * has all of it.
 *
 * A security case's, a hunt's and an SLO's messages carry no description, so
 * their rules have no choice.
 */
export enum NotificationRuleDescription {
  Full = "Full",
  FirstLines = "FirstLines",
  None = "None",
}

// The kinds of rule whose messages carry no description.
const EVENT_TYPES_WITHOUT_DESCRIPTION: ReadonlyArray<NotificationRuleEventType> =
  [
    NotificationRuleEventType.SecurityCase,
    NotificationRuleEventType.SecurityHunt,
    NotificationRuleEventType.ServiceLevelObjective,
  ];

// Whether a rule for this kind of record has a description to show.
export function canChooseDescription(
  eventType: NotificationRuleEventType,
): boolean {
  return !EVENT_TYPES_WITHOUT_DESCRIPTION.includes(eventType);
}

// How much of a description a rule's messages show, as the server reads it.
export function getDescriptionToPost(
  rule: { descriptionToPost?: unknown } | null | undefined,
): NotificationRuleDescription {
  return (
    Object.values(NotificationRuleDescription).find(
      (choice: NotificationRuleDescription): boolean => {
        return choice === rule?.descriptionToPost;
      },
    ) || NotificationRuleDescription.Full
  );
}
