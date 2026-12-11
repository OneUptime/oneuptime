import OnCallDutyExecutionLogTimelineStatus from "../../../Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import OnCallDutyPolicyStatus from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import {
  ON_CALL_PAGE_MERGE_UNKNOWN_PAGE,
  ON_CALL_PAGE_MERGE_UNNAMED_POLICY,
  OnCallPageCoverKind,
  OnCallPageCoverName,
  readOnCallPageMergedLine,
} from "../../../Types/OnCallDutyPolicy/OnCallPageMerge";
import { readAwayUntil } from "../../../Types/OnCallDutyPolicy/AwayTimelineMessage";
import {
  ON_CALL_POLICY_RUN_NOBODY_NOTIFIED_FIX,
  ON_CALL_POLICY_RUN_RECORD_HANDLED_MESSAGE_START,
  ON_CALL_POLICY_RUN_WENT_THROUGH_EVERY_RULE_MESSAGE,
  isOnCallPolicyRunEverybodyPassedOnMessage,
  isOnCallPolicyRunNobodyNotifiedMessage,
} from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyRunEnding";
import {
  OnCallEmptyLevelLine,
  readOnCallEmptyLevelLine,
} from "../../../Types/OnCallDutyPolicy/OnCallEmptyLevel";
import { isOnCallLevelNotDeliveredMessage } from "../../../Types/OnCallDutyPolicy/OnCallUndeliveredLevel";
import {
  getOnCallPassOnLevelCount,
  getOnCallPassOnLevelName,
  isOnCallLevelSkippedByEscalationMessage,
  isOnCallPagePassedOnStatusMessage,
} from "../../../Types/OnCallDutyPolicy/OnCallPagePassOn";
import {
  ON_CALL_POLICY_RUN_ENDED_WHILE_WAITING_MESSAGE_START,
  isOnCallPolicyRunEndedWhileWaiting,
} from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyRunWait";
import {
  describeOnCallAcknowledgementTimeout,
  getOnCallPageAgainPlaceWithLast,
} from "../../../Types/OnCallDutyPolicy/OnCallAcknowledgementTimeout";
import {
  ON_CALL_PAGE_SENT_STATUS_MESSAGE,
  OnCallPageChannel,
  OnCallPageNotificationEvent,
  OnCallPageNotificationNews,
  getOnCallPageChannelName,
  sortOnCallPageChannels,
} from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import { getCallMachineAnsweredFeedSentence } from "../../../Types/OnCallDutyPolicy/OnCallSentLine";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../Utils/Markdown/FeedMarkdown";
import ProductBrandingText from "../ProductBrandingText";

/*
 * What follows "did not answer the phone call ..." of a call a machine
 * answered (#6594): " It went to voicemail, and a message was left.", so a
 * responder knows the person may hear it. Empty for a call that rang out or
 * found the line busy.
 */
function getMachineAnsweredClause(
  notification: OnCallPageNotificationNews,
): MarkdownText {
  const sentence: string | null = getCallMachineAnsweredFeedSentence(
    notification.callOutcome,
  );

  return sentence ? mdText` ${sentence}` : FeedMarkdown.empty();
}

/*
 * THE FEED ENTRIES OF AN ON-CALL RUN.
 *
 * Every on-call run for an incident, an alert or an episode writes to that
 * record's feed: the run starting, each page it sends - or does not send -
 * and the run ending. These entries used to read like a log ("[Incident
 * INC-8](...) On-Call Alert Notification Sent to Nitin. The on-call policy
 * PolicyX has been triggered. The escalation rule first were applied. Nitin
 * was alerted. The status of this alert is Notification Sent with the
 * message: ..."), once per person per rule. Now each is one sentence in the
 * words the run's Slack and Microsoft Teams message uses
 * (OnCallPolicyRunMessageView) - paged, paged nobody, acknowledged, stopped
 * paging - and the feed folds the entries of one run together
 * (FeedBurstKind.OnCall):
 *
 *   On-call policy PolicyX started paging.
 *   On-call policy PolicyX is paging Nitin Kumar via push notification and
 *     email at First line (Level 1 of 3, schedule Primary).
 *   On-call policy PolicyX paged nobody at Night shift (Level 3 of 3): this
 *     escalation rule has no responders.
 *   On-call policy PolicyX stopped paging because the incident is
 *     acknowledged or resolved.
 *
 * HOW EACH PAGE REACHED ITS PERSON, AND HOW THEY ANSWERED (OnCallPageChannel).
 * A page sent names the channels its notifications are going out by; a
 * notification the person's own On-Call Rules send later - a call after
 * ten minutes, a push repeated until they answer - is an entry of its own,
 * and so is one that could not be sent, and a call that rang and was not
 * picked up; an answer names the channel it came from. A review after the
 * incident reads who was reached, how, when, and what they did:
 *
 *   On-call policy PolicyX is paging Nitin Kumar via push notification and
 *     email at Level 1 of 3.
 *   On-call policy PolicyX could not page Nitin Kumar via email at Level 1
 *     of 3.
 *   On-call policy PolicyX is paging Nitin Kumar again via phone call at
 *     Level 1 of 3.
 *   Nitin Kumar did not answer the phone call from on-call policy PolicyX
 *     at Level 1 of 3.
 *   Nitin Kumar acknowledged the page from on-call policy PolicyX at Level
 *     1 of 3 via phone call.
 *
 * A page's entry, and one sent later, are written as their notifications
 * are handed to their senders, before any provider has said whether it
 * took them: so they say the page is under way - "is paging" - and never
 * that it reached the person (#13776). "Paged Nitin Kumar via push
 * notification and email", then "could not page Nitin Kumar via email" in
 * the same minute, read as the feed taking back what it had just said.
 * What became of each notification is the entry after it: one that could
 * not be sent, a call not answered, the answer.
 *
 * A notification that could not be sent never says why in the feed: the
 * reasons a provider gives can hold the person's phone number or email
 * address. The person's own On-Call Logs, and the record's Notification
 * Logs, say why.
 *
 * A level that pages nobody holds no wait (OnCallEmptyLevel): its own line
 * says the next level was paged at once, after a line for each schedule or
 * team it found nobody in, and the next level's entries follow in the same
 * minute:
 *
 *   On-call policy PolicyX paged nobody at Level 1 of 2: this escalation
 *     rule has no responders, so the next level was paged at once.
 *   On-call policy PolicyX is paging Nitin Kumar at Level 2 of 2.
 *
 *   On-call policy PolicyX paged nobody at Level 1 of 3: nobody was on call
 *     in schedule Primary.
 *   On-call policy PolicyX paged nobody at Level 1 of 3, so the next level
 *     was paged at once.
 *
 * "The next level was paged at once", as the run's Slack and Microsoft
 * Teams message says it ("Level 1 of 2: nobody to page, so Level 2 of 2 was
 * paged at once") and the docs' troubleshooting does: not "it moved on",
 * where "it" could be the escalation rule just named.
 *
 * A level's own line, and a team's with nobody in it, say why in their own
 * words: the step's status message ("Nobody at this level could be paged,
 * so the policy moved on at once.") stays on the run's Execution Timeline.
 *
 * A level is named as the Escalate dialog and the run's Slack and Teams
 * message name it (OnCallPagePassOn): its name, then its place - or its
 * place alone, "Level 2 of 3", when it has no name of its own. The
 * schedule the person was paged from shares the place's brackets, so a
 * line never reads "(Level 1 of 3) (schedule Primary)". A step whose
 * level's place is not known is named as before: "escalation rule first
 * (schedule Primary)".
 *
 * A rule that pages the next person in a schedule's rotation - the backup
 * after whoever is on call - says that is why:
 *
 *   On-call policy PolicyX is paging Sam Lee at Level 2 of 3 (next in the
 *     Primary rotation).
 *   On-call policy PolicyX paged nobody at Level 2 of 3: nobody was next in
 *     the Primary rotation.
 *
 * The record the run is for is not named: the entries are only ever written
 * to that record's own feed, where a link to it is a link to the page it is
 * on.
 *
 * Feed only, never chat: Slack and Teams hear of the run through its one
 * message, edited as it goes.
 *
 * A DIRECT PAGE - people, a team or a schedule paged with no policy behind
 * the page (Types/OnCallDutyPolicy/OnCallDirectPage) - reads the same way,
 * with whoever started it where the policy is, and no escalation rule:
 *
 *   Workflow Page the on-call engineer is paging Nitin Kumar via SMS, on
 *     call in schedule Primary.
 *   Workflow Page the on-call engineer paged nobody: nobody was on call in
 *     schedule Secondary.
 *   Workflow Page the on-call engineer stopped paging because the incident
 *     is acknowledged or resolved.
 *
 * A page a PERSON started - from Slack or Microsoft Teams - ends as their
 * page ending, not as the person doing something, as its chat message says
 * "so paging stopped": "The page from Simon Lee stopped because the alert
 * is acknowledged or resolved." ("Simon Lee stopped paging" read as if he
 * had called it off.)
 *
 * Somebody who cannot take a page can escalate it (OnCallPagePassOn). That
 * is one entry, in their name, and the entries after it say what the run
 * did next - paged the next level, or stopped:
 *
 *   Ana Lopez escalated the page from on-call policy PolicyX at Level 1
 *     of 3.
 *   On-call policy PolicyX is paging Sam Lee at Level 2 of 3.
 *   On-call policy PolicyX stopped paging: everybody it paged escalated it,
 *     and nobody was left to page.
 *
 * Runs whose people escalated before the action was renamed from "Pass it
 * on" wrote their messages in those words; they are read back the same.
 *
 * Somebody escalating may pick a later level than the next (OnCallPagePassOn's
 * level choice). Each level between gets an entry of its own, saying it was
 * skipped and why, before the entries of the level picked:
 *
 *   Ana Lopez escalated the page from on-call policy PolicyX at Level 1
 *     of 3.
 *   On-call policy PolicyX skipped Platform leads (Level 2 of 3): the page
 *     was escalated past it.
 *   On-call policy PolicyX is paging Sam Lee at DBA leads (Level 3 of 3).
 */
export interface OnCallStepFeedTextInput {
  status: OnCallDutyExecutionLogTimelineStatus;
  // The policy, as a link to it in the Dashboard: [PolicyX](...).
  policyLink: MarkdownText;
  // The escalation rule that ran, as typed. "Unnamed Rule" when it has none.
  ruleName?: string | undefined;
  /*
   * Its place in the policy, and how many levels the policy has: "Level 2
   * of 3". Unknown, the rule is named by its name alone.
   */
  ruleOrder?: number | undefined;
  ruleCount?: number | undefined;
  // The schedule the person was on call in, as typed.
  scheduleName?: string | undefined;
  /*
   * The person was paged as the next in that schedule's rotation - the
   * backup after whoever is on call - not as its on-call person; with nobody
   * paged, nobody was next.
   */
  isNextInRotation?: boolean | undefined;
  // The team the person was paged as a member of, as typed.
  teamName?: string | undefined;
  // Who was paged, as a link to them; empty or unset when nobody was.
  recipient?: MarkdownText | undefined;
  // Who the page was meant for, when a user override sent it to someone else.
  overriddenUser?: MarkdownText | undefined;
  // What the step itself says: why it was skipped, why it failed.
  statusMessage?: string | undefined;
  /*
   * An observer's page (OnCallObserverPage): answered, the person has seen
   * it - the record is not acknowledged by that.
   */
  isObserverPage?: boolean | undefined;
  /*
   * How the page reached the person, or how they answered it
   * (OnCallPageChannel): for a page sent, the channels its notifications
   * went out by; for one acknowledged or escalated, the channel they
   * answered from. Empty or unset when no notification says.
   */
  channels?: Array<OnCallPageChannel> | undefined;
}

export interface OnCallRunStatusFeedTextInput {
  status: OnCallDutyPolicyStatus;
  // The policy, as a link to it in the Dashboard: [PolicyX](...).
  policyLink: MarkdownText;
  // What the run says about where it stands: why it ended, the error.
  statusMessage?: string | undefined;
}

/*
 * Who started a direct page, as its feed entries name them: the workflow
 * whose step started it, by the name it had then, or the person who did,
 * as a link to them. With neither, the product itself is named.
 */
export interface OnCallDirectPagePager {
  workflowName?: string | undefined;
  startedByUser?: MarkdownText | undefined;
}

export interface OnCallDirectPageStepFeedTextInput {
  status: OnCallDutyExecutionLogTimelineStatus;
  pager: OnCallDirectPagePager;
  // The schedule the person was on call in, as typed.
  scheduleName?: string | undefined;
  // The team the person was paged as a member of, as typed.
  teamName?: string | undefined;
  // Who was paged, as a link to them; empty or unset when nobody was.
  recipient?: MarkdownText | undefined;
  // Who the page was meant for, when a user override sent it to someone else.
  overriddenUser?: MarkdownText | undefined;
  // What the step itself says: why it was skipped, why it failed.
  statusMessage?: string | undefined;
  // An observer's page (OnCallObserverPage): answered, the person has seen it.
  isObserverPage?: boolean | undefined;
  /*
   * How the page reached the person, or how they answered it
   * (OnCallStepFeedTextInput.channels).
   */
  channels?: Array<OnCallPageChannel> | undefined;
}

export interface OnCallDirectPageStatusFeedTextInput {
  status: OnCallDutyPolicyStatus;
  pager: OnCallDirectPagePager;
  // What the run says about where it stands: why it ended, the error.
  statusMessage?: string | undefined;
}

// A message that already ends its own sentence.
const SENTENCE_END_PATTERN: RegExp = /[.!?]$/;

const UNNAMED_RULE: string = "Unnamed Rule";

type HasMarkdownFunction = (value: MarkdownText | undefined) => boolean;

const hasMarkdown: HasMarkdownFunction = (
  value: MarkdownText | undefined,
): boolean => {
  return Boolean(value && value.toString().trim().length > 0);
};

// "On-call policy **PolicyX**", or "on-call policy ..." inside a sentence.
const getPolicy: (
  policyLink: MarkdownText,
  options?: { isInSentence?: boolean | undefined } | undefined,
) => MarkdownText = (
  policyLink: MarkdownText,
  options?: { isInSentence?: boolean | undefined } | undefined,
): MarkdownText => {
  return options?.isInSentence
    ? mdText`on-call policy **${policyLink}**`
    : mdText`On-call policy **${policyLink}**`;
};

const getRuleName: (ruleName: string | undefined) => string = (
  ruleName: string | undefined,
): string => {
  return (ruleName || "").trim() || UNNAMED_RULE;
};

/*
 * Channels as a sentence lists them, each once and in the list's order
 * (OnCallPageChannel): "SMS", "SMS and email", "phone call, SMS and email".
 */
const getChannelList: (channels: Array<OnCallPageChannel>) => MarkdownText = (
  channels: Array<OnCallPageChannel>,
): MarkdownText => {
  const names: Array<MarkdownText> = sortOnCallPageChannels(channels).map(
    (channel: OnCallPageChannel): MarkdownText => {
      return mdText`${getOnCallPageChannelName(channel)}`;
    },
  );

  if (names.length <= 1) {
    return names[0] || FeedMarkdown.empty();
  }

  return mdText`${FeedMarkdown.join(names.slice(0, -1), ", ")} and ${names[names.length - 1]!}`;
};

/*
 * How a page reached its person, or how they answered it, as it follows the
 * words it is about: " via SMS and email". Nothing when no channel is known.
 */
const getVia: (
  channels: Array<OnCallPageChannel> | undefined,
) => MarkdownText = (
  channels: Array<OnCallPageChannel> | undefined,
): MarkdownText => {
  if (!channels || sortOnCallPageChannels(channels).length === 0) {
    return FeedMarkdown.empty();
  }

  return mdText` via ${getChannelList(channels)}`;
};

/*
 * Whether a step's rule clause ends with the team the person was paged as a
 * member of (getRuleClause): a channel said after it is set apart by a
 * comma - "as a member of **Payments**, via phone call" - so it is not read
 * as part of the team.
 */
const hasTeamClause: (input: {
  teamName?: string | undefined;
}) => boolean = (input: { teamName?: string | undefined }): boolean => {
  return Boolean((input.teamName || "").trim());
};

/*
 * A level, as the Escalate dialog names it, in two parts: what is said in
 * bold - its name, "**First line**", or its place when it has no name of
 * its own, "**Level 1 of 3**" - and the place to say in brackets after a
 * name ("Level 1 of 3"). The place reads "Level 1" when the policy's
 * levels could not be counted. A step whose level's place is not known is
 * named as it always was: "escalation rule **first**", with no place.
 */
interface LevelParts {
  lead: MarkdownText;
  place?: string | undefined;
}

const getLevelParts: (input: OnCallStepFeedTextInput) => LevelParts = (
  input: OnCallStepFeedTextInput,
): LevelParts => {
  const order: number = Number(input.ruleOrder);

  if (!Number.isInteger(order) || order < 1) {
    return {
      lead: mdText`escalation rule **${getRuleName(input.ruleName)}**`,
    };
  }

  const rule: { order: number; name?: string | undefined } = {
    order: order,
    name: input.ruleName,
  };
  const count: number = Number(input.ruleCount);
  const place: string =
    Number.isInteger(count) && count > 0
      ? `Level ${order} of ${getOnCallPassOnLevelCount(rule, count)}`
      : `Level ${order}`;
  const name: string | undefined = getOnCallPassOnLevelName(rule);

  return name
    ? { lead: mdText`**${name}**`, place: place }
    : { lead: mdText`**${place}**` };
};

/*
 * The level on its own: "**First line** (Level 1 of 3)", or "**Level 1 of
 * 3**" when it has no name of its own.
 */
const getLevel: (input: OnCallStepFeedTextInput) => MarkdownText = (
  input: OnCallStepFeedTextInput,
): MarkdownText => {
  const level: LevelParts = getLevelParts(input);

  return level.place ? mdText`${level.lead} (${level.place})` : level.lead;
};

/*
 * Where the rule sits, with the schedule the person was paged from in the
 * same brackets as the level's place - "**First line** (Level 1 of 3,
 * schedule **Primary**)", "**Level 2 of 3** (next in the **Primary**
 * rotation)" for the backup after whoever is on call - then the team the
 * person was paged as a member of.
 */
const getRuleClause: (input: OnCallStepFeedTextInput) => MarkdownText = (
  input: OnCallStepFeedTextInput,
): MarkdownText => {
  const scheduleName: string = (input.scheduleName || "").trim();
  const teamName: string = (input.teamName || "").trim();
  const level: LevelParts = getLevelParts(input);

  const inBrackets: Array<MarkdownText> = [];

  if (level.place) {
    inBrackets.push(mdText`${level.place}`);
  }

  if (scheduleName) {
    inBrackets.push(
      input.isNextInRotation
        ? mdText`next in the **${scheduleName}** rotation`
        : mdText`schedule **${scheduleName}**`,
    );
  }

  const brackets: MarkdownText =
    inBrackets.length > 0
      ? mdText` (${FeedMarkdown.join(inBrackets, ", ")})`
      : FeedMarkdown.empty();

  return mdText`${level.lead}${brackets}${teamName ? mdText`, as a member of **${teamName}**` : FeedMarkdown.empty()}`;
};

// A message as a sentence of its own, ending once.
const asSentence: (message: string) => MarkdownText = (
  message: string,
): MarkdownText => {
  return SENTENCE_END_PATTERN.test(message)
    ? mdText`${message}`
    : mdText`${message}.`;
};

/*
 * What a step said about itself, as its own sentence, or nothing. A person
 * away with nobody to cover gets their return time as a moment the
 * Dashboard shows in each reader's own zone, rather than the UTC the run
 * writes it in. A page escalated says so in its headline already, and so
 * does a page sent: "Alert Sent" said only that it was, under a sentence
 * that says who it reached and via what.
 */
const getStepMessageSentence: (
  statusMessage: string | undefined,
) => MarkdownText = (statusMessage: string | undefined): MarkdownText => {
  const message: string = (statusMessage || "").trim();

  if (
    !message ||
    isOnCallPagePassedOnStatusMessage(message) ||
    message.toLowerCase() === ON_CALL_PAGE_SENT_STATUS_MESSAGE.toLowerCase()
  ) {
    return FeedMarkdown.empty();
  }

  const awayUntil: Date | null = readAwayUntil(message);

  if (awayUntil) {
    return mdText`Away until ${FeedMarkdown.code(awayUntil.toISOString())}, and nobody is named to cover for them.`;
  }

  return asSentence(message);
};

/*
 * Whether a step's headline is all there is to say of its answer: a page
 * acknowledged - or, for an observer, seen. Its message only said it again,
 * with the person's email address in it ("Incident acknowledged by Nitin
 * Kumar (nitin@example.com)"), under a headline that names them and how
 * they answered.
 */
const isAnswerSaidInHeadline: (
  status: OnCallDutyExecutionLogTimelineStatus,
) => boolean = (status: OnCallDutyExecutionLogTimelineStatus): boolean => {
  return (
    status === OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged ||
    // A merged page: the headline names the policy paging them already.
    status === OnCallDutyExecutionLogTimelineStatus.AlreadyPaged
  );
};

/*
 * Where a level that paged nobody moved the run on to, at once: ", so the
 * next level was paged at once" - or nothing after the last level, where
 * the run starts again from Level 1 or ends, and its next entry says which.
 * With the levels not counted, ", so the policy moved on at once".
 */
const getMovedOnClause: (input: OnCallStepFeedTextInput) => MarkdownText = (
  input: OnCallStepFeedTextInput,
): MarkdownText => {
  const order: number = Number(input.ruleOrder);
  const count: number = Number(input.ruleCount);

  if (
    !Number.isInteger(order) ||
    order < 1 ||
    !Number.isInteger(count) ||
    count < 1
  ) {
    return mdText`, so the policy moved on at once`;
  }

  return order < count
    ? mdText`, so the next level was paged at once`
    : FeedMarkdown.empty();
};

/*
 * Whether a step about nobody says all there is in its headline: a level's
 * own line (OnCallEmptyLevel), or a team of a level with nobody in it. A
 * schedule's line keeps its message after it, as it always has.
 */
const isSaidInItsOwnWords: (input: OnCallStepFeedTextInput) => boolean = (
  input: OnCallStepFeedTextInput,
): boolean => {
  if (hasMarkdown(input.recipient)) {
    return false;
  }

  if (
    readOnCallEmptyLevelLine(input.statusMessage) ||
    isOnCallLevelSkippedByEscalationMessage(input.statusMessage) ||
    isOnCallLevelNotDeliveredMessage(input.statusMessage)
  ) {
    return true;
  }

  return (
    Boolean((input.teamName || "").trim()) && !(input.scheduleName || "").trim()
  );
};

/*
 * What a merged page's line says is paging them already (OnCallPageMerge):
 * "on-call policy **Payments**", or - merged into a direct page (#8859) -
 * "**Jane Doe**", who paged them from a chat, or "workflow **Nightly
 * Checks**". A line that names no policy says "another on-call policy",
 * unbolded: it is no name. One that cannot be read says "another page": the
 * page it stands on may be a policy's or one sent directly.
 */
const getAlreadyPagedBy: (statusMessage: string | undefined) => MarkdownText = (
  statusMessage: string | undefined,
): MarkdownText => {
  const by: OnCallPageCoverName | null =
    readOnCallPageMergedLine(statusMessage);

  if (!by) {
    return mdText`${ON_CALL_PAGE_MERGE_UNKNOWN_PAGE}`;
  }

  if (by?.name && by.kind === OnCallPageCoverKind.PersonPage) {
    return mdText`**${by.name}**`;
  }

  if (by?.name && by.kind === OnCallPageCoverKind.WorkflowPage) {
    return mdText`workflow **${by.name}**`;
  }

  if (by?.name) {
    return mdText`on-call policy **${by.name}**`;
  }

  return mdText`${ON_CALL_PAGE_MERGE_UNNAMED_POLICY}`;
};

// Who was (or was not) paged, by which policy, at which rule.
const getStepHeadline: (input: OnCallStepFeedTextInput) => MarkdownText = (
  input: OnCallStepFeedTextInput,
): MarkdownText => {
  const policy: MarkdownText = getPolicy(input.policyLink);

  if (!hasMarkdown(input.recipient)) {
    /*
     * A level the person escalating skipped for a later one: no fault of
     * the level's, and nobody to name - the entry before says who.
     */
    if (isOnCallLevelSkippedByEscalationMessage(input.statusMessage)) {
      return mdText`${policy} skipped ${getLevel(input)}: the page was escalated past it.`;
    }

    /*
     * A level none of whose pages was delivered (OnCallUndeliveredLevel,
     * #12945): the run moved on from it at once, rather than wait for
     * people none of whose pages arrived. How each page failed is the line
     * of its own before it.
     */
    if (isOnCallLevelNotDeliveredMessage(input.statusMessage)) {
      return mdText`${policy} reached nobody at ${getLevel(input)}: no page was delivered${getMovedOnClause(input)}.`;
    }

    const emptyLevelLine: OnCallEmptyLevelLine | null =
      readOnCallEmptyLevelLine(input.statusMessage);

    /*
     * The level's own line: it paged nobody, and the run moved on from it
     * at once. Why is the line before it (a schedule, a team, a person) -
     * or, for a level that names nobody, said here.
     */
    if (
      emptyLevelLine === OnCallEmptyLevelLine.NoResponders ||
      emptyLevelLine === OnCallEmptyLevelLine.PagedNobody
    ) {
      const why: MarkdownText =
        emptyLevelLine === OnCallEmptyLevelLine.NoResponders
          ? mdText`: this escalation rule has no responders`
          : FeedMarkdown.empty();

      return mdText`${policy} paged nobody at ${getLevel(input)}${why}${getMovedOnClause(input)}.`;
    }

    const scheduleName: string = (input.scheduleName || "").trim();
    const teamName: string = (input.teamName || "").trim();
    const reason: MarkdownText = scheduleName
      ? input.isNextInRotation
        ? mdText`nobody was next in the **${scheduleName}** rotation`
        : mdText`nobody was on call in schedule **${scheduleName}**`
      : teamName
        ? mdText`team **${teamName}** has no members`
        : mdText`this escalation rule has no responders`;

    return mdText`${policy} paged nobody at ${getLevel(input)}: ${reason}.`;
  }

  const recipient: MarkdownText = mdText`**${input.recipient!}**`;
  const rule: MarkdownText = getRuleClause(input);

  /*
   * How the page is reaching them, right after their name: "is paging
   * **Nitin** via SMS and email at ...". How they answered, at the end,
   * after the rule: "... at **Level 1 of 3** via phone call".
   */
  const via: MarkdownText = getVia(input.channels);
  const answeredVia: MarkdownText =
    hasMarkdown(via) && hasTeamClause(input) ? mdText`,${via}` : via;

  switch (input.status) {
    case OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged:
      // An observer saw it: they did not take the record on.
      if (input.isObserverPage) {
        return mdText`${recipient} has seen the page from ${getPolicy(
          input.policyLink,
          { isInSentence: true },
        )} at ${rule}${answeredVia}, as an observer.`;
      }

      return mdText`${recipient} acknowledged the page from ${getPolicy(
        input.policyLink,
        { isInSentence: true },
      )} at ${rule}${answeredVia}.`;
    // They could not take it, and escalated it (OnCallPagePassOn).
    case OnCallDutyExecutionLogTimelineStatus.PassedOn:
      return mdText`${recipient} escalated the page from ${getPolicy(
        input.policyLink,
        { isInSentence: true },
      )} at ${rule}${answeredVia}.`;
    case OnCallDutyExecutionLogTimelineStatus.Error:
      return mdText`${policy} could not page ${recipient} at ${rule}.`;
    case OnCallDutyExecutionLogTimelineStatus.Skipped:
      return mdText`${policy} did not page ${recipient} at ${rule}.`;
    /*
     * Their page's notifications were just handed to their senders: under
     * way, not yet known to have reached them (#13776). One that fails
     * says so in an entry of its own.
     */
    case OnCallDutyExecutionLogTimelineStatus.NotificationSent:
      return mdText`${policy} is paging ${recipient}${via} at ${rule}.`;
    /*
     * Their page was merged into their open page from another run
     * (OnCallPageMerge): that page reaches them for this one too.
     */
    case OnCallDutyExecutionLogTimelineStatus.AlreadyPaged:
      return mdText`${policy} did not page ${recipient} again at ${rule}: ${getAlreadyPagedBy(input.statusMessage)} is paging them about this already.`;
    default:
      return mdText`${policy} is paging ${recipient} at ${rule}.`;
  }
};

/*
 * How a run that ended says so. A run's ending is written by the worker in
 * fixed words (OnCallDutyPolicyRunEnding), read back here into a sentence;
 * any other message is kept as it is, after it.
 */
const getRunStatusSentences: (
  input: OnCallRunStatusFeedTextInput,
) => Array<MarkdownText> = (
  input: OnCallRunStatusFeedTextInput,
): Array<MarkdownText> => {
  const policy: MarkdownText = getPolicy(input.policyLink);
  const message: string = (input.statusMessage || "").trim();
  const messageSentences: Array<MarkdownText> = message
    ? [asSentence(message)]
    : [];

  switch (input.status) {
    // It pages nobody yet; its message says why and until when.
    case OnCallDutyPolicyStatus.Waiting:
      return [mdText`${policy} is not paging yet.`, ...messageSentences];
    case OnCallDutyPolicyStatus.Scheduled:
      return [mdText`${policy} is scheduled to start paging.`];
    case OnCallDutyPolicyStatus.Started:
      return [mdText`${policy} started paging.`];
    case OnCallDutyPolicyStatus.Executing:
      return [mdText`${policy} is paging.`, ...messageSentences];
    case OnCallDutyPolicyStatus.Completed: {
      if (message === ON_CALL_POLICY_RUN_WENT_THROUGH_EVERY_RULE_MESSAGE) {
        return [
          mdText`${policy} went through every escalation rule and stopped paging.`,
        ];
      }

      /*
       * It waited to page, and its record was handled first: it never
       * paged, so it did not "stop" (OnCallDutyPolicyRunWait).
       */
      if (isOnCallPolicyRunEndedWhileWaiting(message)) {
        const why: string = message
          .slice(ON_CALL_POLICY_RUN_ENDED_WHILE_WAITING_MESSAGE_START.length)
          .trim();

        return [
          mdText`${policy} did not page anyone because the ${asSentence(why)}`,
        ];
      }

      // Nobody was left: everybody it paged escalated it.
      if (isOnCallPolicyRunEverybodyPassedOnMessage(message)) {
        return [
          mdText`${policy} stopped paging: everybody it paged escalated it, and nobody was left to page.`,
        ];
      }

      if (
        message.indexOf(ON_CALL_POLICY_RUN_RECORD_HANDLED_MESSAGE_START) === 0
      ) {
        const why: string = message
          .slice(ON_CALL_POLICY_RUN_RECORD_HANDLED_MESSAGE_START.length)
          .trim();

        return [
          mdText`${policy} stopped paging because the ${asSentence(why)}`,
        ];
      }

      return [mdText`${policy} stopped paging.`, ...messageSentences];
    }
    /*
     * No level had anybody to page: who can put that right, rather than
     * the run's message saying "no one was notified" a second time.
     */
    case OnCallDutyPolicyStatus.CompletedWithNoNotifications:
      return [
        mdText`${policy} went through every escalation rule and paged nobody.`,
        ...(isOnCallPolicyRunNobodyNotifiedMessage(message)
          ? [asSentence(ON_CALL_POLICY_RUN_NOBODY_NOTIFIED_FIX)]
          : messageSentences),
      ];
    case OnCallDutyPolicyStatus.Error:
      return [mdText`${policy} stopped with an error.`, ...messageSentences];
    default:
      return [
        mdText`${policy} is now **${input.status}**.`,
        ...messageSentences,
      ];
  }
};

/*
 * Who started a direct page, where a policy's run names the policy:
 * "Workflow **Page SRE**", the person, or the product.
 */
const getDirectPagePager: (
  pager: OnCallDirectPagePager,
  options?: { isInSentence?: boolean | undefined } | undefined,
) => MarkdownText = (
  pager: OnCallDirectPagePager,
  options?: { isInSentence?: boolean | undefined } | undefined,
): MarkdownText => {
  const workflowName: string = (pager.workflowName || "").trim();

  if (workflowName) {
    return options?.isInSentence
      ? mdText`workflow **${workflowName}**`
      : mdText`Workflow **${workflowName}**`;
  }

  if (hasMarkdown(pager.startedByUser)) {
    return mdText`**${pager.startedByUser!}**`;
  }

  return mdText`${ProductBrandingText.getProductName()}`;
};

/*
 * Whether a person started a direct page - from a chat - rather than a
 * workflow, or the product with nobody named (getDirectPagePager's order).
 */
const isDirectPageStartedByPerson: (pager: OnCallDirectPagePager) => boolean = (
  pager: OnCallDirectPagePager,
): boolean => {
  return !(pager.workflowName || "").trim() && hasMarkdown(pager.startedByUser);
};

/*
 * Why the person was among those paged: ", on call in schedule **Primary**"
 * or ", as a member of **Platform**". Nothing for a person named themselves.
 */
const getDirectPageVia: (
  input: OnCallDirectPageStepFeedTextInput,
) => MarkdownText = (
  input: OnCallDirectPageStepFeedTextInput,
): MarkdownText => {
  const scheduleName: string = (input.scheduleName || "").trim();
  const teamName: string = (input.teamName || "").trim();

  if (scheduleName) {
    return mdText`, on call in schedule **${scheduleName}**`;
  }

  if (teamName) {
    return mdText`, as a member of **${teamName}**`;
  }

  return FeedMarkdown.empty();
};

// Who a direct page paged, or did not, and through what.
const getDirectPageStepHeadline: (
  input: OnCallDirectPageStepFeedTextInput,
) => MarkdownText = (
  input: OnCallDirectPageStepFeedTextInput,
): MarkdownText => {
  const pager: MarkdownText = getDirectPagePager(input.pager);

  if (!hasMarkdown(input.recipient)) {
    const scheduleName: string = (input.scheduleName || "").trim();
    const teamName: string = (input.teamName || "").trim();

    if (scheduleName) {
      return mdText`${pager} paged nobody: nobody was on call in schedule **${scheduleName}**.`;
    }

    if (teamName) {
      return mdText`${pager} paged nobody: team **${teamName}** has no members.`;
    }

    return mdText`${pager} paged nobody.`;
  }

  const recipient: MarkdownText = mdText`**${input.recipient!}**`;
  const via: MarkdownText = getDirectPageVia(input);
  // How the page is reaching them, or how they answered it (getStepHeadline).
  const channels: MarkdownText = getVia(input.channels);

  switch (input.status) {
    case OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged:
      // An observer saw it: they did not take the record on.
      if (input.isObserverPage) {
        return mdText`${recipient} has seen the page from ${getDirectPagePager(
          input.pager,
          { isInSentence: true },
        )}${channels}, as an observer.`;
      }

      return mdText`${recipient} acknowledged the page from ${getDirectPagePager(
        input.pager,
        { isInSentence: true },
      )}${channels}.`;
    // They could not take it, and escalated it (OnCallPagePassOn).
    case OnCallDutyExecutionLogTimelineStatus.PassedOn:
      return mdText`${recipient} escalated the page from ${getDirectPagePager(
        input.pager,
        { isInSentence: true },
      )}${channels}.`;
    case OnCallDutyExecutionLogTimelineStatus.Error:
      return mdText`${pager} could not page ${recipient}${via}.`;
    case OnCallDutyExecutionLogTimelineStatus.Skipped:
      return mdText`${pager} did not page ${recipient}${via}.`;
    // Under way, as a policy's page is (getStepHeadline).
    case OnCallDutyExecutionLogTimelineStatus.NotificationSent:
      return mdText`${pager} is paging ${recipient}${channels}${via}.`;
    /*
     * A workflow's page of them was merged into their open page from
     * another run (OnCallPageMerge, #8859): that page reaches them for it.
     */
    case OnCallDutyExecutionLogTimelineStatus.AlreadyPaged:
      return mdText`${pager} did not page ${recipient} again${via}: ${getAlreadyPagedBy(input.statusMessage)} is paging them about this already.`;
    default:
      return mdText`${pager} is paging ${recipient}${via}.`;
  }
};

/*
 * How a direct page that ended says so, read back from the fixed words its
 * run was given as it ended (OnCallDutyPolicyRunEnding, OnCallDirectPage).
 */
const getDirectPageStatusSentences: (
  input: OnCallDirectPageStatusFeedTextInput,
) => Array<MarkdownText> = (
  input: OnCallDirectPageStatusFeedTextInput,
): Array<MarkdownText> => {
  const pager: MarkdownText = getDirectPagePager(input.pager);
  const message: string = (input.statusMessage || "").trim();
  const messageSentences: Array<MarkdownText> = message
    ? [asSentence(message)]
    : [];

  /*
   * What stopped: "Workflow **Page SRE** stopped paging" - or, for a page a
   * person started, "The page from **Simon Lee** stopped" (see the header).
   */
  const isStartedByPerson: boolean = isDirectPageStartedByPerson(input.pager);
  const stopped: MarkdownText = isStartedByPerson
    ? mdText`The page from ${pager} stopped`
    : mdText`${pager} stopped paging`;

  switch (input.status) {
    case OnCallDutyPolicyStatus.Scheduled:
      return [mdText`${pager} is about to page.`];
    case OnCallDutyPolicyStatus.Started:
      return [mdText`${pager} started paging.`];
    case OnCallDutyPolicyStatus.Executing:
      return [mdText`${pager} is paging.`, ...messageSentences];
    case OnCallDutyPolicyStatus.Completed: {
      // Everybody's notifications went out, and nobody acknowledged.
      if (message === ON_CALL_POLICY_RUN_WENT_THROUGH_EVERY_RULE_MESSAGE) {
        return [mdText`${stopped}: nobody acknowledged.`];
      }

      // Nobody was left: everybody it paged escalated it.
      if (isOnCallPolicyRunEverybodyPassedOnMessage(message)) {
        return [
          mdText`${stopped}: everybody it paged escalated it, and nobody was left to page.`,
        ];
      }

      if (
        message.indexOf(ON_CALL_POLICY_RUN_RECORD_HANDLED_MESSAGE_START) === 0
      ) {
        const why: string = message
          .slice(ON_CALL_POLICY_RUN_RECORD_HANDLED_MESSAGE_START.length)
          .trim();

        return [mdText`${stopped} because the ${asSentence(why)}`];
      }

      return [mdText`${stopped}.`, ...messageSentences];
    }
    // Each target's own entry says why it was not paged.
    case OnCallDutyPolicyStatus.CompletedWithNoNotifications:
      return [mdText`${pager} paged nobody.`];
    case OnCallDutyPolicyStatus.Error:
      return [
        isStartedByPerson
          ? mdText`The page from ${pager} stopped with an error.`
          : mdText`${pager} stopped with an error.`,
        ...messageSentences,
      ];
    default:
      return [
        mdText`${pager} is now **${input.status}**.`,
        ...messageSentences,
      ];
  }
};

export default class OnCallFeedText {
  // One step of a run: a page sent, acknowledged, skipped or failed.
  public static getStepMarkdown(input: OnCallStepFeedTextInput): string {
    const sentences: Array<MarkdownText> = [getStepHeadline(input)];

    /*
     * A level's own line, and a team's that had nobody in it, say why in
     * their own words: the step's status message would only say it again
     * ("Skipped because no users in this rule.").
     */
    if (isSaidInItsOwnWords(input)) {
      return FeedMarkdown.join(sentences, "\n\n").toString();
    }

    if (hasMarkdown(input.recipient) && hasMarkdown(input.overriddenUser)) {
      sentences.push(
        mdText`They are covering for ${input.overriddenUser!} (a user override).`,
      );
    }

    const messageSentence: MarkdownText = isAnswerSaidInHeadline(input.status)
      ? FeedMarkdown.empty()
      : getStepMessageSentence(input.statusMessage);

    if (hasMarkdown(messageSentence)) {
      sentences.push(messageSentence);
    }

    return FeedMarkdown.join(sentences, "\n\n").toString();
  }

  /*
   * A notification of a person's page told of after the page's own entry:
   * one their On-Call Rules sent later, one that could not be sent, or a
   * call they did not pick up (getOnCallPageNotificationNews says which,
   * and by which channels). One sent later is told of as it is handed to
   * its sender, so as a page under way, as the page's own entry is.
   *
   *   On-call policy PolicyX is paging Nitin Kumar again via phone call at
   *     Level 1 of 3.
   *   On-call policy PolicyX could not page Nitin Kumar via SMS at Level 1
   *     of 3.
   *   Nitin Kumar did not answer the phone call from on-call policy
   *     PolicyX at Level 1 of 3.
   *   Nitin Kumar did not answer the phone call from on-call policy
   *     PolicyX at Level 1 of 3. It went to voicemail, and a message was
   *     left.
   *
   * Never why one could not be sent (see the header), nor whether a call
   * rang out or found the line busy - but a call a machine answered says
   * so (#6594): the person may hear the message. Empty without a person or
   * a channel: there is nothing to tell.
   */
  public static getStepNotificationMarkdown(
    input: OnCallStepFeedTextInput,
    notification: OnCallPageNotificationNews,
  ): string {
    if (!hasMarkdown(input.recipient)) {
      return "";
    }

    const via: MarkdownText = getVia(notification.channels);

    if (!hasMarkdown(via)) {
      return "";
    }

    const policy: MarkdownText = getPolicy(input.policyLink);
    const recipient: MarkdownText = mdText`**${input.recipient!}**`;
    const rule: MarkdownText = getRuleClause(input);

    if (notification.event === OnCallPageNotificationEvent.Failed) {
      return mdText`${policy} could not page ${recipient}${via} at ${rule}.`.toString();
    }

    // Said of the person, as their answer is: "Nitin did not answer ...".
    if (notification.event === OnCallPageNotificationEvent.NotAnswered) {
      return mdText`${recipient} did not answer the ${getChannelList(
        notification.channels,
      )} from ${getPolicy(input.policyLink, { isInSentence: true })} at ${rule}.${getMachineAnsweredClause(notification)}`.toString();
    }

    const again: MarkdownText = notification.isPagedBefore
      ? mdText` again`
      : FeedMarkdown.empty();

    return mdText`${policy} is paging ${recipient}${again}${via} at ${rule}.`.toString();
  }

  /*
   * The same for a direct page: "Workflow Page SRE is paging Nitin Kumar
   * again via phone call, on call in schedule Primary.", "Nitin Kumar did
   * not answer the phone call from workflow Page SRE."
   */
  public static getDirectPageStepNotificationMarkdown(
    input: OnCallDirectPageStepFeedTextInput,
    notification: OnCallPageNotificationNews,
  ): string {
    if (!hasMarkdown(input.recipient)) {
      return "";
    }

    const channels: MarkdownText = getVia(notification.channels);

    if (!hasMarkdown(channels)) {
      return "";
    }

    const pager: MarkdownText = getDirectPagePager(input.pager);
    const recipient: MarkdownText = mdText`**${input.recipient!}**`;
    const via: MarkdownText = getDirectPageVia(input);

    if (notification.event === OnCallPageNotificationEvent.Failed) {
      return mdText`${pager} could not page ${recipient}${channels}${via}.`.toString();
    }

    // As an answer to a direct page is said: of the person, from the pager.
    if (notification.event === OnCallPageNotificationEvent.NotAnswered) {
      return mdText`${recipient} did not answer the ${getChannelList(
        notification.channels,
      )} from ${getDirectPagePager(input.pager, { isInSentence: true })}.${getMachineAnsweredClause(notification)}`.toString();
    }

    const again: MarkdownText = notification.isPagedBefore
      ? mdText` again`
      : FeedMarkdown.empty();

    return mdText`${pager} is paging ${recipient}${again}${channels}${via}.`.toString();
  }

  /*
   * A run starting. With the person who started it by hand, the sentence
   * follows their name in the feed ("Nitin started on-call policy PolicyX").
   * Started by a workflow's step, it names the workflow ("Workflow Page SRE
   * started on-call policy PolicyX"). A run that waited for working hours
   * and started before they began says why (WaitingRunsOnRecordChange):
   * "On-call policy PolicyX started paging early. The alert now matches
   * on-call rule "P1 alerts", which pages right away."
   */
  public static getRunStartedMarkdown(data: {
    policyLink: MarkdownText;
    isStartedBySomeone: boolean;
    startedByWorkflowName?: string | undefined;
    startedEarlyReason?: string | undefined;
    /*
     * An observer's page (OnCallObserverPage): "On-call policy PolicyX
     * started paging as observers." - its people are kept informed.
     */
    isObserverPage?: boolean | undefined;
  }): string {
    const asObservers: MarkdownText = data.isObserverPage
      ? mdText` as observers`
      : FeedMarkdown.empty();

    if (data.isStartedBySomeone) {
      return mdText`started on-call policy **${data.policyLink}**${asObservers}.`.toString();
    }

    const workflowName: string = (data.startedByWorkflowName || "").trim();

    if (workflowName) {
      return mdText`Workflow **${workflowName}** started on-call policy **${data.policyLink}**${asObservers}.`.toString();
    }

    const startedEarlyReason: string = (data.startedEarlyReason || "").trim();

    if (startedEarlyReason) {
      return FeedMarkdown.join(
        [
          mdText`${getPolicy(data.policyLink)} started paging${asObservers} early.`,
          asSentence(startedEarlyReason),
        ],
        " ",
      ).toString();
    }

    return mdText`${getPolicy(data.policyLink)} started paging${asObservers}.`.toString();
  }

  /*
   * A page again (OnCallAcknowledgementTimeout), as it starts: the record
   * stayed acknowledged without being resolved, so the policy pages again.
   *
   *   On-call policy PolicyX is paging again (1 of 5): the incident is still
   *     not resolved 30 minutes after Ana Lopez acknowledged it.
   *
   * Without anybody to name - acknowledged through the API, say - "after it
   * was acknowledged". The last page again says it is the last.
   */
  public static getRunPagedAgainMarkdown(data: {
    policyLink: MarkdownText;
    pageAgainNumber: number;
    minutes: number;
    // "incident", "alert", "incident episode" or "alert episode".
    recordKind: string;
    // Who acknowledged it last, as a link to them, when somebody did.
    acknowledgedBy?: MarkdownText | undefined;
  }): string {
    const place: string = getOnCallPageAgainPlaceWithLast(data.pageAgainNumber);
    const after: string = describeOnCallAcknowledgementTimeout(data.minutes);
    const recordKind: string = (data.recordKind || "").trim() || "record";

    const acknowledged: MarkdownText = hasMarkdown(data.acknowledgedBy)
      ? mdText`**${data.acknowledgedBy!}** acknowledged it`
      : mdText`it was acknowledged`;

    return mdText`${getPolicy(data.policyLink)} is paging again (${place}): the ${recordKind} is still not resolved ${after} after ${acknowledged}.`.toString();
  }

  /*
   * A run that waits to page (OnCallDutyPolicyRunWait), as it is created:
   * "On-call policy PolicyX is not paging yet. Waiting for working hours:
   * paging starts at 09:00 (Europe/London)." The second sentence is the
   * run's status message, the words its Execution Logs row shows too.
   * Started by a person or a workflow, it reads as a start does, then says
   * it waits.
   */
  public static getRunWaitingMarkdown(data: {
    policyLink: MarkdownText;
    isStartedBySomeone: boolean;
    startedByWorkflowName?: string | undefined;
    waitingMessage?: string | undefined;
    // An observer's page (OnCallObserverPage): it will page as observers.
    isObserverPage?: boolean | undefined;
  }): string {
    const message: string = (data.waitingMessage || "").trim();
    const sentences: Array<MarkdownText> = [];
    const workflowName: string = (data.startedByWorkflowName || "").trim();
    const asObservers: MarkdownText = data.isObserverPage
      ? mdText` as observers`
      : FeedMarkdown.empty();

    if (data.isStartedBySomeone) {
      sentences.push(
        mdText`started on-call policy **${data.policyLink}**${asObservers}. It is not paging yet.`,
      );
    } else if (workflowName) {
      sentences.push(
        mdText`Workflow **${workflowName}** started on-call policy **${data.policyLink}**${asObservers}. It is not paging yet.`,
      );
    } else {
      sentences.push(
        mdText`${getPolicy(data.policyLink)} is not paging${asObservers} yet.`,
      );
    }

    if (message) {
      sentences.push(asSentence(message));
    }

    return FeedMarkdown.join(sentences, " ").toString();
  }

  /*
   * A run that went through its levels and reached nobody, held until a
   * schedule of its policy begins its on-call hours (#12654): "On-call
   * policy PolicyX found nobody on call: schedule Office hours is in its
   * off hours. Waiting for on-call hours. Paging starts Mon 08:00
   * (Europe/Copenhagen)." The last sentences are the run's status message.
   */
  public static getRunHeldForOnCallHoursMarkdown(data: {
    policyLink: MarkdownText;
    scheduleName?: string | undefined;
    waitingMessage?: string | undefined;
  }): string {
    const scheduleName: string = (data.scheduleName || "").trim();
    const message: string = (data.waitingMessage || "").trim();
    const sentences: Array<MarkdownText> = [
      scheduleName
        ? mdText`${getPolicy(data.policyLink)} found nobody on call: schedule **${scheduleName}** is in its off hours.`
        : mdText`${getPolicy(data.policyLink)} found nobody on call: its schedules are in their off hours.`,
    ];

    if (message) {
      sentences.push(asSentence(message));
    }

    return FeedMarkdown.join(sentences, " ").toString();
  }

  /*
   * One step of a direct page: a person paged, acknowledged, skipped or
   * failed, or a team or a schedule it found nobody in.
   */
  public static getDirectPageStepMarkdown(
    input: OnCallDirectPageStepFeedTextInput,
  ): string {
    const sentences: Array<MarkdownText> = [getDirectPageStepHeadline(input)];

    // A line about nobody says why in its own words.
    if (!hasMarkdown(input.recipient)) {
      return FeedMarkdown.join(sentences, "\n\n").toString();
    }

    if (hasMarkdown(input.overriddenUser)) {
      sentences.push(
        mdText`They are covering for ${input.overriddenUser!} (a user override).`,
      );
    }

    const messageSentence: MarkdownText = isAnswerSaidInHeadline(input.status)
      ? FeedMarkdown.empty()
      : getStepMessageSentence(input.statusMessage);

    if (hasMarkdown(messageSentence)) {
      sentences.push(messageSentence);
    }

    return FeedMarkdown.join(sentences, "\n\n").toString();
  }

  // Where a direct page stands now: stopped and why, paged nobody, failed.
  public static getDirectPageStatusMarkdown(
    input: OnCallDirectPageStatusFeedTextInput,
  ): string {
    return FeedMarkdown.join(
      getDirectPageStatusSentences(input),
      "\n\n",
    ).toString();
  }

  /*
   * Whether a run's new status is news for the record's feed. A run says it
   * started when it is created (getRunStartedMarkdown), and every page it
   * sends is an entry of its own (getStepMarkdown), so the statuses it
   * passes through on the way - scheduled, started, executing - only said
   * "started paging" twice and "is paging" once more, on every run. How the
   * run ended is news: it stopped, paged nobody, or failed. A run that waits
   * to page says so as it is created (getRunWaitingMarkdown), and that it
   * started paging once it does (OnCallDutyPolicyExecutionLogService
   * .startWaitingRun).
   */
  public static isRunStatusFeedNews(
    status: OnCallDutyPolicyStatus | undefined,
  ): boolean {
    if (!status) {
      return false;
    }

    return (
      status !== OnCallDutyPolicyStatus.Waiting &&
      status !== OnCallDutyPolicyStatus.Scheduled &&
      status !== OnCallDutyPolicyStatus.Started &&
      status !== OnCallDutyPolicyStatus.Executing
    );
  }

  // Where a run stands now: started, paging, stopped and why, failed.
  public static getRunStatusMarkdown(
    input: OnCallRunStatusFeedTextInput,
  ): string {
    return FeedMarkdown.join(getRunStatusSentences(input), "\n\n").toString();
  }
}
