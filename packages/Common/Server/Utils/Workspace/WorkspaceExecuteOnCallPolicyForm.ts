import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import PaymentRequiredException from "../../../Types/Exception/PaymentRequiredException";
import ObjectID from "../../../Types/ObjectID";
import { OnCallPageRecordType } from "../../../Types/OnCallDutyPolicy/OnCallPagePassOn";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../Utils/Markdown/FeedMarkdown";
import { WorkspaceAnswer } from "./WorkspaceActionAnswers";
import WorkspaceProductRefusal from "./WorkspaceProductRefusal";
import logger from "../Logger";

/*
 * WHAT THE CHATS' EXECUTE ON-CALL POLICY FORM SAYS UNDER ITS POLICY (issue
 * #9006).
 *
 * A policy started by hand (OnCallPolicyStartedByHand) pages its people,
 * level by level, until one of them answers or the record is resolved:
 * somebody else acknowledging the record does not stop it. The Dashboard's
 * form says so (ExecuteOnCallPolicyWords, issue #7839). Slack's modal,
 * Microsoft Teams' card and Mattermost's dialog said nothing under their
 * policy dropdown, so whoever started a policy from a chat could not tell
 * how long it would page.
 *
 * Now each says it under the dropdown - Slack's hint, a note on the card,
 * the dialog's help text - in the Dashboard's words: the sentence its form
 * shows on a record nobody acknowledged yet. It holds whatever the record's
 * state, so a chat need not read it to open the form: on an acknowledged
 * record the people are still paged until one of them answers, and a
 * resolved one is refused in its own words when the form is sent
 * (WorkspaceLatePress.ExecuteOnCallPolicy).
 *
 * One table, so the three chats say it the same way. Each sentence fits
 * every chat: Mattermost shows at most 150 characters of a field's help
 * text (MattermostUtil.DIALOG_HELP_TEXT_MAX_LENGTH), Slack 2000 of a hint,
 * and a card's note has no limit of its own.
 *
 * Slack's and Microsoft Teams' forms pick one policy or several, as the
 * Dashboard's dialog does (#13651), and say its sentence word for word.
 * Mattermost's dialog picks one (its menus pick one option), so it says
 * the same sentence of that one policy
 * (WORKSPACE_EXECUTE_ONE_ON_CALL_POLICY_DESCRIPTIONS).
 */
export const WORKSPACE_EXECUTE_ON_CALL_POLICY_DESCRIPTIONS: Readonly<
  Record<OnCallPageRecordType, string>
> = {
  [OnCallPageRecordType.Incident]:
    "Each policy you pick pages its people about this incident, level by level, until one of them answers or the incident is resolved.",
  [OnCallPageRecordType.Alert]:
    "Each policy you pick pages its people about this alert, level by level, until one of them answers or the alert is resolved.",
  [OnCallPageRecordType.IncidentEpisode]:
    "Each policy you pick pages its people about this incident episode, level by level, until one of them answers or the episode is resolved.",
  [OnCallPageRecordType.AlertEpisode]:
    "Each policy you pick pages its people about this alert episode, level by level, until one of them answers or the episode is resolved.",
};

// What the form says under its policy dropdown, for a kind of record.
export function getExecuteOnCallPolicyFormDescription(
  recordType: OnCallPageRecordType,
): string {
  return WORKSPACE_EXECUTE_ON_CALL_POLICY_DESCRIPTIONS[recordType];
}

// The same sentences, for a form that picks one policy: Mattermost's.
export const WORKSPACE_EXECUTE_ONE_ON_CALL_POLICY_DESCRIPTIONS: Readonly<
  Record<OnCallPageRecordType, string>
> = {
  [OnCallPageRecordType.Incident]:
    "The policy you pick pages its people about this incident, level by level, until one of them answers or the incident is resolved.",
  [OnCallPageRecordType.Alert]:
    "The policy you pick pages its people about this alert, level by level, until one of them answers or the alert is resolved.",
  [OnCallPageRecordType.IncidentEpisode]:
    "The policy you pick pages its people about this incident episode, level by level, until one of them answers or the episode is resolved.",
  [OnCallPageRecordType.AlertEpisode]:
    "The policy you pick pages its people about this alert episode, level by level, until one of them answers or the episode is resolved.",
};

// What a form that picks one policy says under it, for a kind of record.
export function getExecuteOneOnCallPolicyFormDescription(
  recordType: OnCallPageRecordType,
): string {
  return WORKSPACE_EXECUTE_ONE_ON_CALL_POLICY_DESCRIPTIONS[recordType];
}

/*
 * SEVERAL POLICIES AT ONCE (#13651).
 *
 * In a major incident a NOC pages several teams at once, and the
 * Dashboard's Execute On-Call Policy dialog picks several policies and
 * starts each of them (ExecuteOnCallPoliciesModal). Slack's modal and
 * Microsoft Teams' card do the same: their policy dropdown is a
 * multi-select, as their New Incident form's on-call policies already are,
 * and each policy picked gets its own run (WorkspaceMemberActions
 * .executeOnCallPolicies). So the sentence above says "each policy you
 * pick", in the Dashboard's words. Mattermost's dialog picks one: its
 * menu picks a single option (MattermostUtil.getDropdownBlock), so it
 * says the same sentence of that one policy
 * (WORKSPACE_EXECUTE_ONE_ON_CALL_POLICY_DESCRIPTIONS).
 *
 * What a chat then says, and where (Slack only to the person, Microsoft
 * Teams in the conversation):
 *
 *   - The record resolved already: who resolved it, so no on-call policy
 *     was started (WorkspaceLatePress.ExecuteOnCallPolicy), once for all
 *     the policies picked.
 *   - Every policy started: Slack nothing more, as for any form it
 *     closes; Microsoft Teams "On-call policy started." or "3 on-call
 *     policies started.", as the Dashboard's dialog says it.
 *   - One policy picked and refused: the refusal, as the chat always said
 *     it.
 *   - Several picked and some refused: which were not started, each by
 *     its name with why, and how many others were, as the Dashboard's
 *     dialog says it (getOnCallPoliciesNotStartedAnswer). Once one of
 *     them started, the form is not left to be sent again - Slack closes
 *     its modal as it is sent, Microsoft Teams takes its card away - so
 *     no policy is started twice: the others are picked in a new form.
 */

// The field the form's policies are submitted under, in every chat.
export const WORKSPACE_EXECUTE_ON_CALL_POLICY_FIELD: string = "onCallPolicy";

// A picked policy that was not started.
export interface WorkspaceOnCallPolicyNotStarted {
  policyId: ObjectID;
  // Its name as the person reads it; null when it could not be read.
  name: string | null;
  // What refused it: a refusal says why in its own words (isRefusal).
  error: unknown;
}

// What starting the picked policies came to, each in the order picked.
export interface WorkspaceOnCallPoliciesExecution {
  started: Array<ObjectID>;
  notStarted: Array<WorkspaceOnCallPolicyNotStarted>;
}

/*
 * Said of a policy that did not start for a reason OneUptime does not tell
 * the person: one that is not a refusal, which is logged for an operator.
 */
export const ON_CALL_POLICY_NOT_STARTED_FAULT: string =
  "OneUptime could not start it. Try again in a few minutes.";

/*
 * The policies picked in the form, as ids, each once and in the order
 * picked: Slack hands a multi-select's picks as a list, Microsoft Teams as
 * one string with commas between them, and a form that picks one -
 * Mattermost's, or one opened before the forms picked several - hands its
 * one id. Anything that is not an id is left out.
 */
export function readPickedOnCallPolicyIds(value: unknown): Array<ObjectID> {
  const picked: Array<unknown> = Array.isArray(value)
    ? value
    : typeof value === "string"
      ? value.split(",")
      : [];

  const ids: Array<ObjectID> = [];
  const seen: Set<string> = new Set<string>();

  for (const item of picked) {
    if (typeof item !== "string") {
      continue;
    }

    const id: string = item.trim();

    if (!ObjectID.isValidUUID(id) || seen.has(id)) {
      continue;
    }

    seen.add(id);
    ids.push(new ObjectID(id));
  }

  return ids;
}

/*
 * Whether an error that kept a policy from starting is a refusal written
 * for the person who asked - a permission, a plan, a value, a product
 * switched off - whose own words say why. Anything else is OneUptime's.
 */
export function isOnCallPolicyRefusal(error: unknown): error is Error {
  return (
    error instanceof NotAuthorizedException ||
    error instanceof BadDataException ||
    error instanceof PaymentRequiredException ||
    WorkspaceProductRefusal.isRefusal(error)
  );
}

/*
 * Logs what kept a picked policy from starting that was not a refusal:
 * OneUptime's own fault, for an operator, while the person is told to try
 * again (ON_CALL_POLICY_NOT_STARTED_FAULT). A refusal is theirs to read.
 * For several picked: one picked and refused is thrown, and logged where
 * the chat logs any press that failed.
 */
export function logOnCallPolicyFaults(data: {
  execution: WorkspaceOnCallPoliciesExecution;
  // Where the policies were picked: "Slack", "Microsoft Teams".
  chat: string;
}): void {
  for (const notStarted of data.execution.notStarted) {
    if (isOnCallPolicyRefusal(notStarted.error)) {
      continue;
    }

    logger.error(
      `Could not start on-call policy ${notStarted.policyId.toString()} picked in ${data.chat}`,
    );
    logger.error(notStarted.error);
  }
}

// Why a policy was not started, as the person is told it.
export function getOnCallPolicyNotStartedReason(error: unknown): string {
  if (isOnCallPolicyRefusal(error) && error.message) {
    return error.message;
  }

  return ON_CALL_POLICY_NOT_STARTED_FAULT;
}

/*
 * Once every policy picked started, as the Dashboard's dialog says it:
 * "On-call policy started.", "3 on-call policies started.".
 */
export function getOnCallPoliciesStartedMarkdown(count: number): MarkdownText {
  return count === 1
    ? mdText`On-call policy started.`
    : mdText`${count} on-call policies started.`;
}

// Over the policies that were not started.
function getNotStartedTitle(count: number): string {
  return count === 1
    ? "1 on-call policy was not started:"
    : `${count} on-call policies were not started:`;
}

// Under them, when the others started.
function getOthersStartedLine(count: number): string {
  return count === 1
    ? "The other on-call policy was started."
    : `The other ${count} on-call policies were started.`;
}

/*
 * The answer when some of the policies picked were not started: each by
 * its name, with why, then how many others were started. Every name and
 * reason is placed as text.
 */
export function getOnCallPoliciesNotStartedAnswer(
  execution: WorkspaceOnCallPoliciesExecution,
): WorkspaceAnswer {
  const title: string = getNotStartedTitle(execution.notStarted.length);
  const othersStarted: string | null =
    execution.started.length > 0
      ? getOthersStartedLine(execution.started.length)
      : null;

  const items: Array<MarkdownText> = execution.notStarted.map(
    (notStarted: WorkspaceOnCallPolicyNotStarted): MarkdownText => {
      const reason: string = getOnCallPolicyNotStartedReason(notStarted.error);

      return notStarted.name
        ? mdText`**${notStarted.name}**: ${reason}`
        : mdText`${reason}`;
    },
  );

  const markdown: MarkdownText = FeedMarkdown.join(
    [
      mdText`${title}`,
      FeedMarkdown.bulletList(items),
      ...(othersStarted ? [mdText`${othersStarted}`] : []),
    ],
    "\n\n",
  );

  const names: Array<string> = execution.notStarted
    .map((notStarted: WorkspaceOnCallPolicyNotStarted): string => {
      return notStarted.name || "";
    })
    .filter((name: string): boolean => {
      return Boolean(name);
    });

  const text: string = [
    names.length > 0
      ? `${title} ${names.join(", ")}.`
      : `${title.slice(0, -1)}.`,
    othersStarted,
  ]
    .filter((line: string | null): line is string => {
      return Boolean(line);
    })
    .join(" ");

  return { markdown: markdown.toString(), text: text };
}
