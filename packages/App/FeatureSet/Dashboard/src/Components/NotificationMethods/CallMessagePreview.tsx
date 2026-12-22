import {
  CALL_MESSAGE_COPY,
  CALL_MESSAGE_PREVIEW_TEST_ID,
  CALL_MESSAGE_SAMPLE_RECORD,
  CallMessagePreview as CallMessagePreviewWords,
  getCallMessagePreview,
} from "./CallMessageWords";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { CALL_MESSAGE_MAX_LENGTH } from "Common/Utils/Call/OnCallPageCallMessage";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * UNDER THE CALL MESSAGE (#12547): WHAT A PAGE'S CALL SAYS WITH IT.
 *
 * The first time through a page's call about an example incident, as the
 * call's own builder writes it: who calls, the headline, the keys, then -
 * marked - the project's message filled in from the incident, or its title
 * while there is no message or nothing left of it to say. It follows the
 * field as the person types. Under it, when it matters: that a sentence
 * naming something a record does not have is skipped, and that a long
 * message is cut where a call stops saying it.
 *
 * In English, as the sample call voice is: the keys and the headline are
 * said in each person's language, and the message as it is written.
 */

export interface CallMessagePreviewProps {
  // The message as the field holds it now.
  template: unknown;
  // Who the sample call is from: the project's name, when the page knows it.
  projectName?: string | undefined;
}

// The sample record's number - "INC-42" - kept on one line, as a call says it whole.
const NumberKeptWhole: FunctionComponent<{ text: string }> = (props: {
  text: string;
}): ReactElement => {
  const number: string = CALL_MESSAGE_SAMPLE_RECORD.number || "";
  const pieces: Array<string> = number
    ? props.text.split(number)
    : [props.text];

  return (
    <>
      {pieces.map((piece: string, index: number): ReactElement => {
        return (
          <React.Fragment key={index}>
            {index > 0 ? (
              <span className="whitespace-nowrap">{number}</span>
            ) : (
              <></>
            )}
            {piece}
          </React.Fragment>
        );
      })}
    </>
  );
};

const CallMessagePreview: FunctionComponent<CallMessagePreviewProps> = (
  props: CallMessagePreviewProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const preview: CallMessagePreviewWords = getCallMessagePreview(
    props.template,
    props.projectName,
  );

  return (
    <div
      data-testid={CALL_MESSAGE_PREVIEW_TEST_ID}
      className="mt-3 flex items-start gap-3 rounded-lg border border-gray-200 bg-gray-50 px-4 py-3"
    >
      <Icon
        icon={IconProp.SpeakerWave}
        className="mt-0.5 h-5 w-5 flex-none text-gray-500"
      />
      <div className="min-w-0 flex-1 space-y-2">
        <div>
          <p className="text-xs font-medium text-gray-600">
            {translator.translateText(CALL_MESSAGE_COPY.previewLabel)}
          </p>
          <p
            data-testid={`${CALL_MESSAGE_PREVIEW_TEST_ID}-call`}
            dir="ltr"
            className="mt-1 break-words text-sm italic text-gray-700"
          >
            <span lang="en">
              &ldquo;
              <NumberKeptWhole text={preview.lead} />{" "}
            </span>
            {/*
             * The project's words, in whatever language and direction it
             * wrote them: set apart from the English around them.
             */}
            <mark
              data-testid={`${CALL_MESSAGE_PREVIEW_TEST_ID}-said`}
              data-is-message={preview.isMessage ? "true" : "false"}
              dir="auto"
              className="rounded bg-indigo-50 px-1 py-0.5 font-medium not-italic text-indigo-900 [box-decoration-break:clone] [-webkit-box-decoration-break:clone]"
            >
              <NumberKeptWhole text={preview.said} />
            </mark>
            <span lang="en">&rdquo;</span>
          </p>
        </div>
        {preview.isSkippingSaid ? (
          <p
            data-testid={`${CALL_MESSAGE_PREVIEW_TEST_ID}-skipped`}
            className="text-xs text-gray-600"
          >
            {translator.translateText(CALL_MESSAGE_COPY.skippedSentences)}
          </p>
        ) : (
          <></>
        )}
        {preview.isCut ? (
          <p
            data-testid={`${CALL_MESSAGE_PREVIEW_TEST_ID}-cut`}
            className="text-xs text-gray-600"
          >
            {translator.translateTemplate(CALL_MESSAGE_COPY.cut, {
              count: translator.formatNumber(CALL_MESSAGE_MAX_LENGTH),
            })}
          </p>
        ) : (
          <></>
        )}
      </div>
    </div>
  );
};

export default CallMessagePreview;
