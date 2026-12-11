import NotificationRuleEventType from "Common/Types/Workspace/NotificationRules/EventType";
import NotificationRuleUpdates, {
  NotificationRuleUpdateKind,
  NotificationRuleUpdatesChoice,
  StoredRuleUpdates,
} from "Common/Types/Workspace/NotificationRules/NotificationRuleUpdates";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * WHICH UPDATES A RULE POSTS, IN PLAIN WORDS (issue #7581).
 *
 * The words of a rule's Updates step and of the Updates row on its card:
 *
 *   Which updates to post
 *   The rule always posts when an incident is declared. Pick the updates
 *   it posts after that.
 *
 *   (o) Every update
 *       State changes, notes, owners, paging, edits and everything else.
 *   ( ) Key updates only
 *       Resolved and reopened, severity changes, public notes and the
 *       postmortem.
 *   ( ) Choose updates
 *       Pick the updates to post.
 *         [x] Resolved and reopened   [ ] Private notes ...
 *
 * and on the card of a rule that leaves some updates out:
 *
 *   Updates   Key updates only
 *             Resolved and reopened · Severity changes · Public notes ...
 *
 * Only the kinds of rule that choose their updates have them
 * (NotificationRuleUpdates.canChooseUpdates): incidents, alerts, their
 * episodes, scheduled maintenance, on-call policies - whose updates are
 * who is on call, not what happened to a record (issue #7549) - and
 * security cases, whose four notices are all a rule posts (issue #7936).
 * Each has all its words in one entry of UPDATES_COPY, so a kind of rule
 * that starts choosing its updates adds one entry here and its kinds in
 * NotificationRuleUpdates. Every sentence is whole in the locale files,
 * one per kind of record where the record is named, so it reads right in
 * every language.
 *
 * React-free, so App's tests can read it.
 */

export type UpdatesEventType =
  | NotificationRuleEventType.Incident
  | NotificationRuleEventType.Alert
  | NotificationRuleEventType.IncidentEpisode
  | NotificationRuleEventType.AlertEpisode
  | NotificationRuleEventType.ScheduledMaintenance
  | NotificationRuleEventType.OnCallDutyPolicy
  | NotificationRuleEventType.SecurityCase;

// One box of Choose updates: its name, and what it covers.
export interface UpdateKindCopy {
  title: string;
  description: string;
}

// Every word of one kind of rule's Updates step, in English.
export interface UpdatesCopy {
  // Under the step's question: what the rule posts whatever it picks.
  sectionDescription: string;
  // Under Every update, and under Key updates only: what each posts.
  everyUpdateDescription: string;
  keyUpdatesDescription: string;
  // Under the boxes when none is ticked: when the rule still posts, if ever.
  nothingChosenNote: string;
  /*
   * The card's Updates row of a rule with every box cleared, saying the
   * same: "Only when an incident is declared or a video call starts".
   */
  nothingChosenTitle: string;
  // Each update the rule can choose, by the update it stands for.
  kinds: Readonly<Partial<Record<NotificationRuleUpdateKind, UpdateKindCopy>>>;
}

// The step's question, its field's title and its section's heading.
export const UPDATES_SECTION_TITLE: string = translationKey(
  "Which updates to post",
);

/*
 * An on-call rule's switch under its answers (issue #7968), shown while it
 * posts who is on call now: its hand-off line then mentions - notifies -
 * the person who comes on call, by the chat account they connected. Off
 * unless turned on. And the line the rule's card says it with.
 */
export const MENTION_WHO_IS_ON_CALL_TITLE: string = translationKey(
  "Mention the person who comes on call",
);
export const MENTION_WHO_IS_ON_CALL_DESCRIPTION: string = translationKey(
  "They are notified in the channel at each hand-off, once they have connected their chat account to OneUptime.",
);
export const MENTION_WHO_IS_ON_CALL_SUMMARY: string = translationKey(
  "Mentions the person who comes on call",
);

/*
 * Existing-channel threading switches under the answers (issue #12997):
 * offered for lifecycle records when the rule posts to existing channels.
 */
export const POST_UPDATES_IN_THREAD_TITLE: string = translationKey(
  "Post follow-up updates in a thread",
);
export const POST_UPDATES_IN_THREAD_DESCRIPTION: string = translationKey(
  "Keep each record's updates as replies under its first message in existing channels, instead of posting them separately in the channel.",
);
export const BROADCAST_KEY_UPDATES_TITLE: string = translationKey(
  "Also show key updates in the channel",
);
export const BROADCAST_KEY_UPDATES_DESCRIPTION: string = translationKey(
  "Mirror key updates and on-call alarms to the channel feed too, while keeping them in the thread.",
);
export const POST_UPDATES_IN_THREAD_SUMMARY: string = translationKey(
  "Follow-up updates posted in a thread",
);
export const POST_UPDATES_IN_THREAD_WITH_BROADCAST_SUMMARY: string =
  translationKey(
    "Follow-up updates posted in a thread, with key updates shown in the channel",
  );

// The three answers.
export const EVERY_UPDATE_TITLE: string = translationKey("Every update");
export const KEY_UPDATES_TITLE: string = translationKey("Key updates only");
export const CHOOSE_UPDATES_TITLE: string = translationKey("Choose updates");
export const CHOOSE_UPDATES_DESCRIPTION: string = translationKey(
  "Pick the updates to post.",
);

// Words more than one kind of rule says the same way.
const RESOLVED_AND_REOPENED: string = translationKey("Resolved and reopened");
const OTHER_STATE_CHANGES: string = translationKey("Other state changes");
const SEVERITY_CHANGES: string = translationKey("Severity changes");
const PUBLIC_NOTES: string = translationKey("Public notes");
const PRIVATE_NOTES: string = translationKey("Private notes");
const OWNERS: string = translationKey("Owners");
const PAGING: string = translationKey("Paging");
const AI_ANALYSIS: string = translationKey("AI analysis and fixes");
const OTHER_EDITS: string = translationKey("Other edits");
const CUSTOM_FIELDS: string = translationKey("Custom field changes");
const REMINDERS: string = translationKey("Reminders");
const EVERYTHING_ELSE: string = translationKey("Everything else");

const NOTES_ON_STATUS_PAGES: string = translationKey(
  "Notes shown on status pages.",
);
const NOTES_OFF_STATUS_PAGES: string = translationKey(
  "Notes kept off status pages.",
);
const OWNERS_ADDED_AND_REMOVED: string = translationKey(
  "Owners added and removed.",
);
const TITLE_DESCRIPTION_LABELS_AND_MORE: string = translationKey(
  "Title, description, labels and more.",
);
const CUSTOM_FIELD_VALUES_CHANGED: string = translationKey(
  "Custom field values set, changed or cleared.",
);
const WHO_WAS_PAGED: string = translationKey(
  "Who an on-call policy paged, and who acknowledged.",
);
const EPISODE_RESOLVED: string = translationKey(
  "When the episode is resolved, and if it is reopened.",
);
const EPISODE_OTHER_STATES: string = translationKey(
  "Acknowledged, and any other state the episode moves to.",
);
const ANYTHING_ELSE_ABOUT_THE_EPISODE: string = translationKey(
  "Anything else posted about the episode.",
);

export const UPDATES_COPY: Readonly<Record<UpdatesEventType, UpdatesCopy>> = {
  [NotificationRuleEventType.Incident]: {
    sectionDescription: translationKey(
      "The rule always posts when an incident is declared. Pick the updates it posts after that.",
    ),
    everyUpdateDescription: translationKey(
      "State changes, notes, owners, paging, edits and everything else.",
    ),
    keyUpdatesDescription: translationKey(
      "Resolved and reopened, severity changes, public notes and the postmortem.",
    ),
    nothingChosenNote: translationKey(
      "With none ticked, the rule posts only when an incident is declared or a video call starts.",
    ),
    nothingChosenTitle: translationKey(
      "Only when an incident is declared or a video call starts",
    ),
    kinds: {
      [NotificationRuleUpdateKind.ResolvedAndReopened]: {
        title: RESOLVED_AND_REOPENED,
        description: translationKey(
          "When the incident is resolved, and if it is reopened.",
        ),
      },
      [NotificationRuleUpdateKind.StateChanges]: {
        title: OTHER_STATE_CHANGES,
        description: translationKey(
          "Acknowledged, and any other state the incident moves to.",
        ),
      },
      [NotificationRuleUpdateKind.SeverityChanges]: {
        title: SEVERITY_CHANGES,
        description: translationKey("When the incident's severity changes."),
      },
      [NotificationRuleUpdateKind.PublicNotes]: {
        title: PUBLIC_NOTES,
        description: NOTES_ON_STATUS_PAGES,
      },
      [NotificationRuleUpdateKind.PrivateNotes]: {
        title: PRIVATE_NOTES,
        description: NOTES_OFF_STATUS_PAGES,
      },
      [NotificationRuleUpdateKind.Owners]: {
        title: translationKey("Owners and roles"),
        description: translationKey(
          "Owners added and removed, and people given a role, such as Incident Commander.",
        ),
      },
      [NotificationRuleUpdateKind.Paging]: {
        title: PAGING,
        description: WHO_WAS_PAGED,
      },
      [NotificationRuleUpdateKind.Postmortem]: {
        title: translationKey("Postmortem"),
        description: translationKey("The postmortem's note and its status."),
      },
      [NotificationRuleUpdateKind.AI]: {
        title: AI_ANALYSIS,
        description: translationKey(
          "Root cause analysis, call summaries and automatic fixes.",
        ),
      },
      [NotificationRuleUpdateKind.Edits]: {
        title: OTHER_EDITS,
        description: TITLE_DESCRIPTION_LABELS_AND_MORE,
      },
      [NotificationRuleUpdateKind.CustomFields]: {
        title: CUSTOM_FIELDS,
        description: CUSTOM_FIELD_VALUES_CHANGED,
      },
      [NotificationRuleUpdateKind.Reminders]: {
        title: REMINDERS,
        description: translationKey(
          "Reminders that the incident is still open.",
        ),
      },
      [NotificationRuleUpdateKind.Other]: {
        title: EVERYTHING_ELSE,
        description: translationKey(
          "Linked alerts, and subscribers who could not be notified.",
        ),
      },
    },
  },
  [NotificationRuleEventType.Alert]: {
    sectionDescription: translationKey(
      "The rule always posts when an alert is created. Pick the updates it posts after that.",
    ),
    everyUpdateDescription: translationKey(
      "State changes, notes, owners, paging, edits and everything else.",
    ),
    keyUpdatesDescription: translationKey(
      "Resolved and reopened, and severity changes.",
    ),
    nothingChosenNote: translationKey(
      "With none ticked, the rule posts only when an alert is created or a video call starts.",
    ),
    nothingChosenTitle: translationKey(
      "Only when an alert is created or a video call starts",
    ),
    kinds: {
      [NotificationRuleUpdateKind.ResolvedAndReopened]: {
        title: RESOLVED_AND_REOPENED,
        description: translationKey(
          "When the alert is resolved, and if it is reopened.",
        ),
      },
      [NotificationRuleUpdateKind.StateChanges]: {
        title: OTHER_STATE_CHANGES,
        description: translationKey(
          "Acknowledged, and any other state the alert moves to.",
        ),
      },
      [NotificationRuleUpdateKind.SeverityChanges]: {
        title: SEVERITY_CHANGES,
        description: translationKey("When the alert's severity changes."),
      },
      [NotificationRuleUpdateKind.PrivateNotes]: {
        title: PRIVATE_NOTES,
        description: translationKey("Notes added to the alert."),
      },
      [NotificationRuleUpdateKind.Owners]: {
        title: OWNERS,
        description: OWNERS_ADDED_AND_REMOVED,
      },
      [NotificationRuleUpdateKind.Paging]: {
        title: PAGING,
        description: WHO_WAS_PAGED,
      },
      [NotificationRuleUpdateKind.AI]: {
        title: AI_ANALYSIS,
        description: translationKey("Root cause analysis and automatic fixes."),
      },
      [NotificationRuleUpdateKind.Edits]: {
        title: OTHER_EDITS,
        description: TITLE_DESCRIPTION_LABELS_AND_MORE,
      },
      [NotificationRuleUpdateKind.CustomFields]: {
        title: CUSTOM_FIELDS,
        description: CUSTOM_FIELD_VALUES_CHANGED,
      },
      [NotificationRuleUpdateKind.Reminders]: {
        title: REMINDERS,
        description: translationKey("Reminders that the alert is still open."),
      },
      [NotificationRuleUpdateKind.Other]: {
        title: EVERYTHING_ELSE,
        description: translationKey("Anything else posted about the alert."),
      },
    },
  },
  [NotificationRuleEventType.IncidentEpisode]: {
    sectionDescription: translationKey(
      "The rule always posts when an incident episode is created. Pick the updates it posts after that.",
    ),
    everyUpdateDescription: translationKey(
      "State changes, notes, owners, paging, incidents added or removed, and everything else.",
    ),
    keyUpdatesDescription: translationKey(
      "Resolved and reopened, and public notes.",
    ),
    nothingChosenNote: translationKey(
      "With none ticked, the rule posts only when an incident episode is created.",
    ),
    nothingChosenTitle: translationKey(
      "Only when an incident episode is created",
    ),
    kinds: {
      [NotificationRuleUpdateKind.ResolvedAndReopened]: {
        title: RESOLVED_AND_REOPENED,
        description: EPISODE_RESOLVED,
      },
      [NotificationRuleUpdateKind.StateChanges]: {
        title: OTHER_STATE_CHANGES,
        description: EPISODE_OTHER_STATES,
      },
      [NotificationRuleUpdateKind.EpisodeMembers]: {
        title: translationKey("Incidents added and removed"),
        description: translationKey(
          "Incidents grouped into the episode, or taken out of it.",
        ),
      },
      [NotificationRuleUpdateKind.PublicNotes]: {
        title: PUBLIC_NOTES,
        description: NOTES_ON_STATUS_PAGES,
      },
      [NotificationRuleUpdateKind.PrivateNotes]: {
        title: PRIVATE_NOTES,
        description: NOTES_OFF_STATUS_PAGES,
      },
      [NotificationRuleUpdateKind.Owners]: {
        title: OWNERS,
        description: OWNERS_ADDED_AND_REMOVED,
      },
      [NotificationRuleUpdateKind.Paging]: {
        title: PAGING,
        description: WHO_WAS_PAGED,
      },
      [NotificationRuleUpdateKind.Other]: {
        title: EVERYTHING_ELSE,
        description: ANYTHING_ELSE_ABOUT_THE_EPISODE,
      },
    },
  },
  [NotificationRuleEventType.AlertEpisode]: {
    sectionDescription: translationKey(
      "The rule always posts when an alert episode is created. Pick the updates it posts after that.",
    ),
    everyUpdateDescription: translationKey(
      "State changes, notes, owners, paging, alerts added or removed, and everything else.",
    ),
    keyUpdatesDescription: translationKey("Resolved and reopened."),
    nothingChosenNote: translationKey(
      "With none ticked, the rule posts only when an alert episode is created.",
    ),
    nothingChosenTitle: translationKey("Only when an alert episode is created"),
    kinds: {
      [NotificationRuleUpdateKind.ResolvedAndReopened]: {
        title: RESOLVED_AND_REOPENED,
        description: EPISODE_RESOLVED,
      },
      [NotificationRuleUpdateKind.StateChanges]: {
        title: OTHER_STATE_CHANGES,
        description: EPISODE_OTHER_STATES,
      },
      [NotificationRuleUpdateKind.EpisodeMembers]: {
        title: translationKey("Alerts added and removed"),
        description: translationKey(
          "Alerts grouped into the episode, or taken out of it.",
        ),
      },
      [NotificationRuleUpdateKind.PrivateNotes]: {
        title: PRIVATE_NOTES,
        description: translationKey("Notes added to the episode."),
      },
      [NotificationRuleUpdateKind.Owners]: {
        title: OWNERS,
        description: OWNERS_ADDED_AND_REMOVED,
      },
      [NotificationRuleUpdateKind.Paging]: {
        title: PAGING,
        description: WHO_WAS_PAGED,
      },
      [NotificationRuleUpdateKind.Other]: {
        title: EVERYTHING_ELSE,
        description: ANYTHING_ELSE_ABOUT_THE_EPISODE,
      },
    },
  },
  [NotificationRuleEventType.ScheduledMaintenance]: {
    sectionDescription: translationKey(
      "The rule always posts when a maintenance event is created. Pick the updates it posts after that.",
    ),
    everyUpdateDescription: translationKey(
      "State changes, notes, owners and everything else.",
    ),
    keyUpdatesDescription: translationKey("State changes and public notes."),
    nothingChosenNote: translationKey(
      "With none ticked, the rule posts only when a maintenance event is created.",
    ),
    nothingChosenTitle: translationKey(
      "Only when a maintenance event is created",
    ),
    kinds: {
      [NotificationRuleUpdateKind.StateChanges]: {
        title: translationKey("State changes"),
        description: translationKey(
          "When the event starts, ends or moves to another state.",
        ),
      },
      [NotificationRuleUpdateKind.PublicNotes]: {
        title: PUBLIC_NOTES,
        description: NOTES_ON_STATUS_PAGES,
      },
      [NotificationRuleUpdateKind.PrivateNotes]: {
        title: PRIVATE_NOTES,
        description: NOTES_OFF_STATUS_PAGES,
      },
      // Posted since #11223, as every other kind's owners are.
      [NotificationRuleUpdateKind.Owners]: {
        title: OWNERS,
        description: OWNERS_ADDED_AND_REMOVED,
      },
      [NotificationRuleUpdateKind.Reminders]: {
        title: REMINDERS,
        description: translationKey(
          "Reminders that the event is not over yet.",
        ),
      },
      [NotificationRuleUpdateKind.Other]: {
        title: EVERYTHING_ELSE,
        description: translationKey("Anything else posted about the event."),
      },
    },
  },
  /*
   * An on-call channel is for who is on call (issue #7549). A new rule
   * starts on Key updates only (NotificationRuleUpdates
   * .getNewRuleUpdatesToPost).
   */
  [NotificationRuleEventType.OnCallDutyPolicy]: {
    sectionDescription: translationKey(
      "The rule always posts when an on-call policy is created. Pick the updates it posts after that.",
    ),
    everyUpdateDescription: translationKey(
      "Who is on call now and next, nobody on call, overrides, and changes to the policy and its owners.",
    ),
    keyUpdatesDescription: translationKey(
      "Who is on call now, and when nobody is.",
    ),
    nothingChosenNote: translationKey(
      "With none ticked, the rule posts only when an on-call policy is created.",
    ),
    nothingChosenTitle: translationKey(
      "Only when an on-call policy is created",
    ),
    kinds: {
      [NotificationRuleUpdateKind.OnCallNow]: {
        title: translationKey("Who is on call now"),
        description: translationKey(
          "One line at each hand-off: who is on call, and until when.",
        ),
      },
      [NotificationRuleUpdateKind.OnCallNext]: {
        title: translationKey("Who is on call next"),
        description: translationKey(
          "Who takes over at the next hand-off, and when.",
        ),
      },
      [NotificationRuleUpdateKind.NobodyOnCall]: {
        title: translationKey("Nobody on call"),
        description: translationKey(
          "When a schedule is left with nobody on call, so alerts that reach it page no one.",
        ),
      },
      [NotificationRuleUpdateKind.Overrides]: {
        title: translationKey("User overrides"),
        description: translationKey(
          "Overrides added, changed and taken back: who is away, and who covers.",
        ),
      },
      [NotificationRuleUpdateKind.PolicyChanges]: {
        title: translationKey("Changes to the policy"),
        description: translationKey(
          "Schedules, people and teams added to its escalation rules or taken out.",
        ),
      },
      [NotificationRuleUpdateKind.Owners]: {
        title: OWNERS,
        description: OWNERS_ADDED_AND_REMOVED,
      },
    },
  },
  /*
   * A case has no first message: its five notices are all a rule posts, so
   * a rule may leave every one out (issue #7936).
   */
  [NotificationRuleEventType.SecurityCase]: {
    sectionDescription: translationKey(
      "Pick the notices the rule posts about the cases it is for.",
    ),
    everyUpdateDescription: translationKey(
      "New and raised cases, assignments, approvals needed, response targets and cases OneUptime AI hands to people.",
    ),
    keyUpdatesDescription: translationKey(
      "New and raised cases, approvals needed, response targets and cases OneUptime AI hands to people.",
    ),
    nothingChosenNote: translationKey(
      "With none ticked, the rule posts nothing.",
    ),
    nothingChosenTitle: translationKey("Posts nothing"),
    kinds: {
      [NotificationRuleUpdateKind.PriorityReached]: {
        title: translationKey("New and raised cases"),
        description: translationKey(
          "When a case opens, or rises to a higher priority.",
        ),
      },
      [NotificationRuleUpdateKind.Assigned]: {
        title: translationKey("Assignments"),
        description: translationKey(
          "When a case is assigned to a person or a team.",
        ),
      },
      [NotificationRuleUpdateKind.ApprovalRequested]: {
        title: translationKey("Approvals needed"),
        description: translationKey(
          "When a playbook step waits for someone to approve it.",
        ),
      },
      [NotificationRuleUpdateKind.ResponseTargets]: {
        title: translationKey("Response targets"),
        description: translationKey(
          "When a case is about to miss a response target, or misses it.",
        ),
      },
      // OneUptime AI working a case (#10352) stops and hands it to people.
      [NotificationRuleUpdateKind.AI]: {
        title: translationKey("Handed to people by OneUptime AI"),
        description: translationKey(
          "When OneUptime AI stops working a case and says why.",
        ),
      },
    },
  },
};

/*
 * The kinds of rule that choose their updates. Every other kind - monitors,
 * security hunts and SLO rules - posts every update and has no Updates
 * step.
 */
export function isUpdatesEventType(
  eventType: NotificationRuleEventType,
): eventType is UpdatesEventType {
  return (
    NotificationRuleUpdates.canChooseUpdates(eventType) &&
    Object.prototype.hasOwnProperty.call(UPDATES_COPY, eventType)
  );
}

// One box's words, for a kind of rule and an update it can choose.
export function getUpdateKindCopy(
  eventType: UpdatesEventType,
  kind: NotificationRuleUpdateKind,
): UpdateKindCopy | undefined {
  return UPDATES_COPY[eventType].kinds[kind];
}

// What a rule's card says about the updates it posts, translated.
export interface UpdatesSummary {
  /*
   * The answer it picked - "Every update", "Key updates only" - or, with
   * every box cleared, when it still posts: "Only when an incident is
   * declared or a video call starts". None for a rule that ticked its own
   * boxes: the updates it posts say it.
   */
  title: string | undefined;
  /*
   * The updates it posts, in the order of the step's boxes: "Resolved and
   * reopened", "Public notes". Empty for a rule that posts every update, or
   * none after its first message.
   */
  updates: Array<string>;
  /*
   * An on-call rule that mentions the person who comes on call (issue
   * #7968): "Mentions the person who comes on call". None for every other.
   */
  mention: string | undefined;
  /*
   * An existing-channel rule that posts follow-up updates as thread replies
   * under the record's first message (issue #12997). None for every other.
   */
  thread: string | undefined;
}

/*
 * What a rule's card says about its updates:
 *
 *   Key updates only                          its answer, and what it posts
 *   Resolved and reopened · Public notes
 *
 *   Private notes · Paging                    the boxes it ticked
 *
 *   Only when an incident is declared or a video call starts
 *                                             every box cleared
 *
 *   Key updates only                          an on-call rule that mentions
 *   Who is on call now · Nobody on call       the person who comes on call
 *   Mentions the person who comes on call     (issue #7968)
 */
export function getUpdatesSummary(data: {
  rule: StoredRuleUpdates & {
    shouldPostToExistingChannel?: boolean | undefined;
  };
  eventType: UpdatesEventType;
  workspaceType?: WorkspaceType | undefined;
  translator: Translator;
}): UpdatesSummary {
  // In the reader's language, or the English when it has no words for it.
  const tx: (english: string) => string = (english: string): string => {
    return data.translator.translateText(english) || english;
  };

  const choice: NotificationRuleUpdatesChoice =
    NotificationRuleUpdates.getChoice({
      rule: data.rule,
      eventType: data.eventType,
    });

  // Said only while the rule mentions anybody: it posts who is on call now.
  const mention: string | undefined =
    NotificationRuleUpdates.canMentionWhoIsOnCall(data.eventType) &&
    NotificationRuleUpdates.isMentioningWhoIsOnCall(data.rule)
      ? tx(MENTION_WHO_IS_ON_CALL_SUMMARY)
      : undefined;

  const isThreaded: boolean =
    NotificationRuleUpdates.canPostUpdatesInThread(data.eventType) &&
    NotificationRuleUpdates.isPostingUpdatesInThread(data.rule) &&
    data.rule?.shouldPostToExistingChannel === true;

  const isBroadcasting: boolean =
    isThreaded &&
    NotificationRuleUpdates.canBroadcastKeyUpdatesInChannel({
      eventType: data.eventType,
      workspaceType: data.workspaceType,
    }) &&
    NotificationRuleUpdates.isBroadcastingKeyUpdatesInChannel(data.rule);

  const thread: string | undefined = isThreaded
    ? tx(
        isBroadcasting
          ? POST_UPDATES_IN_THREAD_WITH_BROADCAST_SUMMARY
          : POST_UPDATES_IN_THREAD_SUMMARY,
      )
    : undefined;

  if (choice === NotificationRuleUpdatesChoice.EveryUpdate) {
    return {
      title: tx(EVERY_UPDATE_TITLE),
      updates: [],
      mention: mention,
      thread: thread,
    };
  }

  const posted: Array<NotificationRuleUpdateKind> =
    NotificationRuleUpdates.getPostedKinds({
      rule: data.rule,
      eventType: data.eventType,
    });

  if (posted.length === 0) {
    return {
      title: tx(UPDATES_COPY[data.eventType].nothingChosenTitle),
      updates: [],
      mention: undefined,
      thread: thread,
    };
  }

  const names: Array<string> = posted.map(
    (kind: NotificationRuleUpdateKind): string => {
      const copy: UpdateKindCopy | undefined = getUpdateKindCopy(
        data.eventType,
        kind,
      );

      return copy ? tx(copy.title) : kind;
    },
  );

  return {
    title:
      choice === NotificationRuleUpdatesChoice.KeyUpdates
        ? tx(KEY_UPDATES_TITLE)
        : undefined,
    updates: names,
    mention: mention,
    thread: thread,
  };
}
