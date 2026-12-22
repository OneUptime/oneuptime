import {
  LOG_CALL_ANSWERED_AND_LASTED,
  LOG_CALL_OUTCOME_SENTENCES,
  LOG_PAGE_LINE_SENTENCES,
  LOG_PROVIDER_STATUS_SENTENCES,
} from "../OnCallPolicy/ExecutionLogs/OnCallLogLineWords";
import { TWILIO_ERROR_CODE_LINK_TITLE } from "./SmsErrorCodeWords";
import URL from "Common/Types/API/URL";
import {
  getTwilioErrorCodeAction,
  getTwilioErrorCodeMeaning,
  getTwilioErrorCodeUrl,
} from "Common/Types/CallAndSMS/TwilioErrorCode";
import IconProp from "Common/Types/Icon/IconProp";
import {
  CallOutcomeLine,
  ProviderDeliveryStatus,
  readCallOutcomeMessage,
  readProviderDeliveryStatusMessage,
} from "Common/Types/OnCallDutyPolicy/OnCallSentLine";
import Icon from "Common/UI/Components/Icon/Icon";
import IsolatedLine from "Common/UI/Components/IsolatedText/IsolatedLine";
import Link from "Common/UI/Components/Link/Link";
import { errorInSentence } from "Common/UI/Utils/ErrorInSentence";
import { joinSentences } from "Common/UI/Utils/SentenceSeparator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * WHY A MESSAGE FAILED, OR HOW A CALL ENDED, IN THE READER'S WORDS (#11524).
 *
 * Who Was Told and a test page's result draw each message's status as its
 * log does (#11416), and under one that failed or was not answered they
 * said why in the log's own English, as the provider or OneUptime wrote it:
 * "Delivery status: Undelivered. Message ID: SM1342…. Provider error code:
 * 30003." under an SMS the carrier could not deliver, "Call ID: CA1342….
 * The call was not answered: it rang out." under a call nobody picked up.
 *
 * Such a line is read back here (OnCallSentLine) and said in the reader's
 * words, as the on-call logs word it (OnCallLogLineWords):
 *
 *   - an SMS whose Twilio code OneUptime explains (TwilioErrorCode): what
 *     the code means, and what to do about it - "The phone is off or out of
 *     reach. Reach them another way, or try again once the phone is back
 *     on." - with the code a link to Twilio's page for it, which lists every
 *     cause, as the SMS log links it. Its log's Error Code is read too, so an
 *     SMS Twilio refused outright - a number that is no phone number, a
 *     trial account's - says why as well, where the line holds only
 *     Twilio's English;
 *   - any other delivery report: what the provider said, the provider's own
 *     words set into a sentence, and a Twilio code with no line of its own
 *     linked all the same;
 *   - a call: how it ended.
 *
 * The message's or the call's id is left out: it only names the message,
 * and is no reason. A line read none of these ways is the caller's to word
 * - or to draw as written, set apart on a page read from the right.
 */

// The link to Twilio's page for a code, as it reads.
export const TWILIO_ERROR_CODE_LINK_TEXT: string = translationKey(
  "Twilio error {{code}}",
);

export const DELIVERY_REASON_LINK_TEST_ID: string = "delivery-reason-code-link";

export interface DeliveryReason {
  // Whole sentences in the reader's words, in order.
  sentences: Array<string>;
  /*
   * What the provider or the server wrote, when OneUptime has no words for
   * it: drawn as written.
   */
  asWritten: string | null;
  // Twilio's code, which links to Twilio's page for it.
  twilioErrorCode: string | null;
}

// A code as a log keeps it, without the spaces a write may leave.
function readCode(code: string | null | undefined): string {
  return (code || "").trim();
}

/*
 * What a Twilio code means and what to do about it, a sentence each, in the
 * reader's words: none for a code OneUptime does not explain.
 */
export function getTwilioErrorCodeSentences(
  translator: Translator,
  code: string | null | undefined,
): Array<string> {
  const meaning: string | null = getTwilioErrorCodeMeaning(code);

  if (!meaning) {
    return [];
  }

  const action: string | null = getTwilioErrorCodeAction(code);

  return [
    translator.translateTemplate(meaning),
    ...(action ? [translator.translateTemplate(action)] : []),
  ];
}

// A provider's delivery report, its message's id left out.
function getReportReason(
  translator: Translator,
  report: ProviderDeliveryStatus,
  logErrorCode: string | null | undefined,
): DeliveryReason {
  const code: string = readCode(report.errorCode) || readCode(logErrorCode);
  const twilioErrorCode: string | null = getTwilioErrorCodeUrl(code)
    ? code
    : null;
  const explained: Array<string> = getTwilioErrorCodeSentences(
    translator,
    twilioErrorCode,
  );

  if (explained.length > 0) {
    return {
      sentences: explained,
      asWritten: null,
      twilioErrorCode: twilioErrorCode,
    };
  }

  const statusSentence: string | undefined =
    LOG_PROVIDER_STATUS_SENTENCES[report.status];

  return {
    sentences: [
      statusSentence
        ? translator.translateTemplate(statusSentence)
        : translator.translateTemplate(
            LOG_PAGE_LINE_SENTENCES.providerReported,
            {
              status: translator.translateText(report.status) || report.status,
            },
            { setsValuesApart: true },
          ),
      // A code that is not Twilio's - a gateway's HTTP status - as written.
      code && !twilioErrorCode
        ? translator.translateTemplate(
            LOG_PAGE_LINE_SENTENCES.providerErrorCode,
            { code: code },
            { setsValuesApart: true },
          )
        : "",
      report.providerError
        ? translator.translateTemplate(
            LOG_PAGE_LINE_SENTENCES.providerError,
            { error: errorInSentence(report.providerError) },
            { setsValuesApart: true },
          )
        : "",
    ].filter(Boolean),
    asWritten: null,
    twilioErrorCode: twilioErrorCode,
  };
}

/*
 * Why a message did not go out, or how a call ended, from its line and the
 * code its log keeps (an SMS's Error Code): null for a line it does not
 * read, which the caller words or draws as written.
 */
export function getDeliveryReason(
  translator: Translator,
  data: {
    statusMessage: string | null | undefined;
    errorCode?: string | null | undefined;
  },
): DeliveryReason | null {
  const message: string = (data.statusMessage || "").trim();

  const report: ProviderDeliveryStatus | null =
    readProviderDeliveryStatusMessage(message);

  if (report) {
    return getReportReason(translator, report, data.errorCode);
  }

  const call: {
    outcome: CallOutcomeLine;
    seconds?: number | undefined;
  } | null = readCallOutcomeMessage(message);

  if (call) {
    return {
      sentences: [
        call.outcome === CallOutcomeLine.Answered && call.seconds !== undefined
          ? translator.translatePlural(
              LOG_CALL_ANSWERED_AND_LASTED,
              call.seconds,
            )
          : translator.translateTemplate(
              LOG_CALL_OUTCOME_SENTENCES[call.outcome],
            ),
      ],
      asWritten: null,
      twilioErrorCode: null,
    };
  }

  /*
   * An SMS Twilio refused as it was sent: its line is Twilio's English, and
   * its log keeps Twilio's code - said in the reader's words where OneUptime
   * explains it, else Twilio's English, the code linked.
   */
  const code: string = readCode(data.errorCode);

  if (code && getTwilioErrorCodeUrl(code)) {
    const explained: Array<string> = getTwilioErrorCodeSentences(
      translator,
      code,
    );

    return {
      sentences: explained,
      asWritten: explained.length > 0 ? null : message || null,
      twilioErrorCode: code,
    };
  }

  return null;
}

// Twilio's page for a code, in a new tab: "Twilio error 30003".
const TwilioErrorCodeLink: FunctionComponent<{ code: string }> = (props: {
  code: string;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const url: string = getTwilioErrorCodeUrl(props.code)!;

  return (
    <Link
      to={URL.fromString(url)}
      openInNewTab={true}
      title={translator.translateTemplate(TWILIO_ERROR_CODE_LINK_TITLE, {
        code: props.code,
      })}
      isTitleTranslated={true}
      className="inline-flex items-center gap-0.5 font-medium text-indigo-700 hover:text-indigo-800 hover:underline focus:outline-none focus-visible:underline"
      dataTestId={DELIVERY_REASON_LINK_TEST_ID}
    >
      <span>
        {translator.translateTemplate(
          TWILIO_ERROR_CODE_LINK_TEXT,
          { code: props.code },
          { setsValuesApart: true },
        )}
      </span>
      <Icon icon={IconProp.ExternalLink} className="h-3 w-3 flex-shrink-0" />
    </Link>
  );
};

export interface DeliveryReasonLineProps {
  reason: DeliveryReason;
  className?: string | undefined;
  dataTestId?: string | undefined;
}

/*
 * The reason, on a line of its own: the reader's words, then the code's
 * link - or, for words OneUptime has none for, those words as written, set
 * apart on a page read the other way (IsolatedLine), the link after them.
 */
const DeliveryReasonLine: FunctionComponent<DeliveryReasonLineProps> = (
  props: DeliveryReasonLineProps,
): ReactElement => {
  const reason: DeliveryReason = props.reason;
  const link: ReactElement | null = reason.twilioErrorCode ? (
    <TwilioErrorCodeLink code={reason.twilioErrorCode} />
  ) : null;

  if (reason.sentences.length === 0 && reason.asWritten) {
    return (
      <IsolatedLine
        as="p"
        text={reason.asWritten}
        className={props.className}
        dataTestId={props.dataTestId}
      >
        {reason.asWritten}
        {link ? <> {link}</> : <></>}
      </IsolatedLine>
    );
  }

  const words: string = joinSentences(reason.sentences);

  return (
    <p className={props.className} data-testid={props.dataTestId}>
      {words}
      {link ? (
        <>
          {words ? " " : ""}
          {link}
        </>
      ) : (
        <></>
      )}
    </p>
  );
};

export default DeliveryReasonLine;
