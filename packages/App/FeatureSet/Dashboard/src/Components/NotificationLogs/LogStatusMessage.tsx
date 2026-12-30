import { OnCallPageChannel } from "Common/Types/OnCallDutyPolicy/OnCallPageChannel";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import {
  getOnCallLogNotificationLineWords,
  ON_CALL_LOG_DIALOG_LINE_CLASS_NAME,
} from "../OnCallPolicy/ExecutionLogs/OnCallLogLineWords";
import ResultLine from "../OnCallTestPage/ResultLine";

/*
 * WHAT BECAME OF A MESSAGE, AS ITS LOG'S READER READS IT (#22215): in their
 * own words, as the on-call logs and Who Was Told say the same line, or else
 * as it was written.
 */

export interface ComponentProps {
  // As the server, or the provider, wrote it; a row may have none.
  statusMessage: string | undefined;
  channel: OnCallPageChannel;
}

export const LOG_STATUS_MESSAGE_TEST_ID: string = "log-status-message";

const NO_STATUS_MESSAGE: string = translationKey("No data");

const LogStatusMessage: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { statusMessage, channel } = props;
  const translator: Translator = useTranslator();

  return (
    <ResultLine
      statusMessage={statusMessage || ""}
      words={
        statusMessage
          ? getOnCallLogNotificationLineWords(translator, {
              statusMessage,
              channel,
            })
          : translator.translateTemplate(NO_STATUS_MESSAGE)
      }
      className={ON_CALL_LOG_DIALOG_LINE_CLASS_NAME}
      dataTestId={LOG_STATUS_MESSAGE_TEST_ID}
    />
  );
};

export default LogStatusMessage;
