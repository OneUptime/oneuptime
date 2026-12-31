import Select from "Common/Types/BaseDatabase/Select";
import { Blue, Green, Red, Yellow } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import {
  ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN,
  isOnCallPageAgainRun,
} from "Common/Types/OnCallDutyPolicy/OnCallAcknowledgementTimeout";
import { isOnCallDirectPage } from "Common/Types/OnCallDutyPolicy/OnCallDirectPage";
import OnCallDutyPolicyStatus from "Common/Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { isOnCallObserverPage } from "Common/Types/OnCallDutyPolicy/OnCallObserverPage";
import { OnCallPolicyAiHoldOutcome } from "Common/Types/OnCallDutyPolicy/OnCallPolicyAiHold";
import {
  OnCallPolicyRunLineCode,
  readOnCallPolicyRunLine,
} from "Common/Types/OnCallDutyPolicy/OnCallPolicyRunLine";
import { isOnCallTestPage } from "Common/Types/OnCallDutyPolicy/OnCallTestPage";
import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import Pill from "Common/UI/Components/Pill/Pill";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import ResultLine from "../../OnCallTestPage/ResultLine";
import { getOnCallRunWords } from "./OnCallLogLineWords";
import { ON_CALL_POLICY_RUN_STATUS_LABELS } from "./OnCallLogStatusLabels";
import WaitingRunLine from "./WaitingRunLine";
import { formatReaderNumber } from "Common/Types/DateLanguage";

/*
 * HOW AN ON-CALL RUN STANDS, said the same way in its row and at the top of
 * its own page (#16336): its status, as a pill, and under it what sets the
 * run apart from the others about the same record - what a waiting run waits
 * for, that its people were paged as observers, how a hold OneUptime AI kept
 * ended, that it paged again, that it was a test.
 *
 * Its own page has the room to say how it ended as well, which its row
 * keeps behind View Status Message.
 */

/*
 * A line under a run's pill, in its row. It wraps at about a pill's width
 * rather than widening the Status column, and pushing it under the row's
 * actions, on one long line.
 */
export const ON_CALL_LOGS_WAITING_MESSAGE_CLASS_NAME: string =
  "mt-1 max-w-[14rem] whitespace-normal text-xs text-gray-500";

// The same line on the run's own page: as wide as its field, up to a line's length.
export const RUN_PAGE_STATUS_LINE_CLASS_NAME: string =
  "mt-1 max-w-prose text-sm text-gray-500";

type StatusColumn =
  | "aiHoldOutcome"
  | "isObserverPage"
  | "onCallDutyPolicyId"
  | "pageAgainNumber"
  | "pagingStartsAt"
  | "status"
  | "statusMessage"
  | "userNotificationEventType";

// What a read of a run asks for, for RunStatus to say how it stands.
export const RUN_STATUS_SELECT: Required<
  Pick<Select<OnCallDutyPolicyExecutionLog>, StatusColumn>
> = {
  status: true,
  statusMessage: true,
  // When a waiting run pages, in the reader's date and time (#7552).
  pagingStartsAt: true,
  // How a hold OneUptime AI kept ended, under the status.
  aiHoldOutcome: true,
  // A page again says so under its status.
  pageAgainNumber: true,
  // So does an observer's page (OnCallObserverPage).
  isObserverPage: true,
  // And a test page (OnCallTestPage), with no record behind it.
  userNotificationEventType: true,
  // A direct page that paged nobody has no escalation rules to blame.
  onCallDutyPolicyId: true,
};

/*
 * How a hold OneUptime AI kept while it worked ended (OnCallPolicyAiHold),
 * under the run's status. A run still held says so in its waiting message.
 */
export const ON_CALL_LOGS_AI_HOLD_OUTCOMES: Record<
  Exclude<OnCallPolicyAiHoldOutcome, OnCallPolicyAiHoldOutcome.Holding>,
  string
> = {
  [OnCallPolicyAiHoldOutcome.ResolvedByAI]: translationKey(
    "Resolved by OneUptime AI. Nobody was paged.",
  ),
  [OnCallPolicyAiHoldOutcome.RecoveredOnItsOwn]: translationKey(
    "Recovered on its own while OneUptime AI held the page.",
  ),
  [OnCallPolicyAiHoldOutcome.HandledByPerson]: translationKey(
    "Handled by a person while OneUptime AI held the page.",
  ),
  [OnCallPolicyAiHoldOutcome.HandedOff]: translationKey(
    "OneUptime AI handed it off.",
  ),
  [OnCallPolicyAiHoldOutcome.HoldTimeRanOut]: translationKey(
    "OneUptime AI's hold time ran out.",
  ),
  [OnCallPolicyAiHoldOutcome.PageNowPressed]: translationKey(
    "Page now was pressed while OneUptime AI held the page.",
  ),
};

/*
 * Under a page again's pill (OnCallAcknowledgementTimeout): that its policy
 * paged again because the record stayed acknowledged without being
 * resolved, and which time - "Paged again (1 of 5)". What sets the row apart
 * from the run before it, which paged about the same record.
 */
export const ON_CALL_LOGS_PAGED_AGAIN: string = translationKey(
  "Paged again ({{number}} of {{max}})",
);

/*
 * Under an observer's page's pill (OnCallObserverPage): its people were
 * kept informed, and their answer acknowledged nothing - what sets it apart
 * from the record's responders' runs beside it. Acknowledged By, for it,
 * is who has seen it.
 */
export const ON_CALL_LOGS_PAGED_AS_OBSERVERS: string = translationKey(
  "Paged as observers: their answer only says they've seen it",
);

// Under a test page's pill (OnCallTestPage): every message it sent said TEST.
export const ON_CALL_LOGS_TEST_PAGE_MARK: string = translationKey("Test page");

/*
 * What a run that paged nobody says on hover. A policy went through its
 * escalation rules, each passed at once as it had nobody to page
 * (OnCallEmptyLevel) - no responders, nobody on call, or only people who
 * were away; a direct page has no rules, and names what it found empty.
 */
export const POLICY_PAGED_NOBODY_TOOLTIP: string = translationKey(
  "This execution reached nobody. Usually its escalation rules had no responders, their schedules had nobody on call, or the people they named were away.",
);
export const DIRECT_PAGE_PAGED_NOBODY_TOOLTIP: string = translationKey(
  "This page reached nobody. Usually the on-call schedule had nobody on call, the team had no members, or the people it named were away.",
);

/*
 * A run's status, as a pill. Where its column is narrow, its words go on to a
 * second line and are never cut: "Execution Co..." could be a run that paged
 * its people or one that reached nobody (#22174).
 */
type GetPillFunction = (data: {
  status: OnCallDutyPolicyStatus;
  color: Color;
  tooltip?: string | undefined;
}) => ReactElement;

const getPill: GetPillFunction = (data: {
  status: OnCallDutyPolicyStatus;
  color: Color;
  tooltip?: string | undefined;
}): ReactElement => {
  return (
    <Pill
      color={data.color}
      text={ON_CALL_POLICY_RUN_STATUS_LABELS[data.status]}
      tooltip={data.tooltip}
      isWrapping={true}
      isKeepingWordsWhole={true}
    />
  );
};

/*
 * Green when it completed, amber while it pages or when it paged nobody, blue
 * while it waits, red when it failed.
 */
type GetStatusPillFunction = (
  item: OnCallDutyPolicyExecutionLog,
  lineClassName: string,
) => ReactElement;

const getStatusPill: GetStatusPillFunction = (
  item: OnCallDutyPolicyExecutionLog,
  lineClassName: string,
): ReactElement => {
  if (item["status"] === OnCallDutyPolicyStatus.Completed) {
    return getPill({ status: OnCallDutyPolicyStatus.Completed, color: Green });
  } else if (
    item["status"] === OnCallDutyPolicyStatus.CompletedWithNoNotifications
  ) {
    /*
     * A completed execution that paged nobody is not a success. Rendering
     * it in the same green as a successful page is how a policy that
     * silently notified no one goes unnoticed for weeks.
     */
    return getPill({
      status: OnCallDutyPolicyStatus.CompletedWithNoNotifications,
      color: Yellow,
      tooltip: isOnCallDirectPage(item)
        ? DIRECT_PAGE_PAGED_NOBODY_TOOLTIP
        : POLICY_PAGED_NOBODY_TOOLTIP,
    });
  } else if (item["status"] === OnCallDutyPolicyStatus.Waiting) {
    /*
     * Paging nobody yet, on purpose: an on-call rule held it until
     * working hours, or OneUptime AI while it works
     * (OnCallDutyPolicyRunWait). The row says what it waits for and when
     * paging starts, not only a click on View Status Message - in the
     * reader's words, from the run itself (WaitingRunLine, #7552).
     */
    return (
      <div>
        {getPill({ status: OnCallDutyPolicyStatus.Waiting, color: Blue })}
        {item.statusMessage ? (
          <WaitingRunLine
            run={item}
            className={lineClassName}
            dataTestId="execution-log-waiting-message"
          />
        ) : (
          <></>
        )}
      </div>
    );
  } else if (
    item["status"] === OnCallDutyPolicyStatus.Started ||
    item["status"] === OnCallDutyPolicyStatus.Scheduled ||
    item["status"] === OnCallDutyPolicyStatus.Executing
  ) {
    return getPill({ status: item["status"], color: Yellow });
  }

  return getPill({ status: OnCallDutyPolicyStatus.Error, color: Red });
};

interface RunNote {
  // In the reader's words.
  text: string | undefined;
  dataTestId: string;
}

type GetRunNotesFunction = (
  translator: Translator,
  run: OnCallDutyPolicyExecutionLog,
  isRunPage: boolean,
) => Array<RunNote>;

const getRunNotes: GetRunNotesFunction = (
  translator: Translator,
  run: OnCallDutyPolicyExecutionLog,
  isRunPage: boolean,
): Array<RunNote> => {
  /*
   * A test page says so, and nothing else of itself. On its own page what
   * triggered it, just above, has said it already.
   */
  if (isOnCallTestPage(run)) {
    return isRunPage
      ? []
      : [
          {
            text: translator.translateText(ON_CALL_LOGS_TEST_PAGE_MARK),
            dataTestId: "execution-log-test-page",
          },
        ];
  }

  const notes: Array<RunNote> = [];

  // An observer's page says so before anything else.
  if (isOnCallObserverPage(run)) {
    notes.push({
      text: translator.translateText(ON_CALL_LOGS_PAGED_AS_OBSERVERS),
      dataTestId: "execution-log-paged-as-observers",
    });
  }

  const aiHoldOutcome: string | undefined =
    run.aiHoldOutcome && run.aiHoldOutcome !== OnCallPolicyAiHoldOutcome.Holding
      ? ON_CALL_LOGS_AI_HOLD_OUTCOMES[
          run.aiHoldOutcome as Exclude<
            OnCallPolicyAiHoldOutcome,
            OnCallPolicyAiHoldOutcome.Holding
          >
        ]
      : undefined;

  if (aiHoldOutcome) {
    notes.push({
      text: translator.translateText(aiHoldOutcome),
      dataTestId: "execution-log-ai-hold-outcome",
    });
  } else if (isOnCallPageAgainRun(run)) {
    notes.push({
      text: translator.translateTemplate(ON_CALL_LOGS_PAGED_AGAIN, {
        number: formatReaderNumber(Number(run.pageAgainNumber)),
        max: formatReaderNumber(
          ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN,
        ),
      }),
      dataTestId: "execution-log-paged-again",
    });
  }

  return notes;
};

const ENDED_STATUSES: ReadonlyArray<OnCallDutyPolicyStatus> = [
  OnCallDutyPolicyStatus.Completed,
  OnCallDutyPolicyStatus.CompletedWithNoNotifications,
  OnCallDutyPolicyStatus.Error,
];

/*
 * The ways a hold OneUptime AI kept ended the run with it: the line of its
 * outcome says how, and nothing is left for the run's own line to add.
 */
const AI_HOLD_OUTCOMES_THAT_END_THE_RUN: ReadonlyArray<OnCallPolicyAiHoldOutcome> =
  [
    OnCallPolicyAiHoldOutcome.ResolvedByAI,
    OnCallPolicyAiHoldOutcome.RecoveredOnItsOwn,
    OnCallPolicyAiHoldOutcome.HandledByPerson,
  ];

/*
 * Whether a run has something to say of how it ended. One still going does
 * not, and one that went through every escalation rule says "Execution
 * completed." - what its pill says already.
 */
export function saysHowItEnded(
  run: Partial<
    Pick<
      OnCallDutyPolicyExecutionLog,
      "aiHoldOutcome" | "status" | "statusMessage"
    >
  >,
): boolean {
  if (!run.status || !ENDED_STATUSES.includes(run.status)) {
    return false;
  }

  if (
    run.aiHoldOutcome &&
    AI_HOLD_OUTCOMES_THAT_END_THE_RUN.includes(run.aiHoldOutcome)
  ) {
    return false;
  }

  return (
    Boolean(run.statusMessage?.trim()) &&
    readOnCallPolicyRunLine(run.statusMessage)?.code !==
      OnCallPolicyRunLineCode.WentThroughEveryRule
  );
}

export interface ComponentProps {
  run: OnCallDutyPolicyExecutionLog;
  // The run's own page: its lines have more room, and it says how it ended.
  isRunPage?: boolean | undefined;
}

const RunStatus: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isRunPage: boolean = Boolean(props.isRunPage);
  const lineClassName: string = isRunPage
    ? RUN_PAGE_STATUS_LINE_CLASS_NAME
    : ON_CALL_LOGS_WAITING_MESSAGE_CLASS_NAME;

  const pill: ReactElement = getStatusPill(props.run, lineClassName);
  const notes: Array<RunNote> = getRunNotes(translator, props.run, isRunPage);
  const showsHowItEnded: boolean = isRunPage && saysHowItEnded(props.run);

  // Nothing to say under it: the pill alone.
  if (notes.length === 0 && !showsHowItEnded) {
    return pill;
  }

  return (
    <div>
      {pill}
      {notes.map((note: RunNote): ReactElement => {
        return (
          <p
            key={note.dataTestId}
            className={lineClassName}
            data-testid={note.dataTestId}
          >
            {note.text}
          </p>
        );
      })}
      {showsHowItEnded ? (
        <ResultLine
          statusMessage={props.run.statusMessage || ""}
          words={getOnCallRunWords(translator, props.run)}
          className={lineClassName}
          dataTestId="on-call-run-how-it-ended"
        />
      ) : null}
    </div>
  );
};

export default RunStatus;
