import { PROJECT_SENDER_STATUS_WORDS } from "./ProjectSenderStatusWords";
import {
  getTwilioErrorCodeAction,
  getTwilioErrorCodeMeaning,
} from "Common/Types/CallAndSMS/TwilioErrorCode";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ProjectSendingHealthUtil, {
  ProjectSenderStatus as SenderStatus,
  ProjectSendingHealth,
  ProjectTwilioFailing,
  SMTP_CONFIG_SENDING_PARTS,
  TWILIO_CONFIG_SENDING_PARTS,
} from "Common/Types/ProjectSending/ProjectSendingHealth";
import { ServerSendingState } from "Common/Types/ServerSending/ServerSendingStatus";
import OtherSystemDetails from "Common/UI/Components/ErrorMessage/OtherSystemDetails";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * A PROJECT'S OWN TWILIO CONFIG OR MAIL SERVER, HOW IT IS DOING (#12937):
 * its row's Status - failing since when and what that stops, with what
 * Twilio's code means and what to do about it, and Twilio's or the mail
 * server's own words folded under Details; working, with when a message
 * last went out; or untested. Words in ProjectSenderStatusWords.
 */

export enum ProjectSenderKind {
  Twilio = "twilio",
  Smtp = "smtp",
}

export const PROJECT_SENDER_STATUS_TEST_ID: string = "project-sender-status";

export interface ComponentProps {
  kind: ProjectSenderKind;
  // The config's sendingHealth column, as it was read.
  sendingHealth: JSONObject | null | undefined;
  // What a Twilio config is used for: what a refusal of its account stops.
  usedFor?: string | null | undefined;
}

// Where a config stands, from its sendingHealth column: for its row and its export.
export const getProjectSenderStatus: (data: {
  kind: ProjectSenderKind;
  sendingHealth: JSONObject | null | undefined;
}) => SenderStatus = (data: {
  kind: ProjectSenderKind;
  sendingHealth: JSONObject | null | undefined;
}): SenderStatus => {
  return ProjectSendingHealthUtil.getStatus(
    ProjectSendingHealthUtil.readHealth(data.sendingHealth),
    data.kind === ProjectSenderKind.Twilio
      ? TWILIO_CONFIG_SENDING_PARTS
      : SMTP_CONFIG_SENDING_PARTS,
  );
};

const ProjectSenderStatus: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isTwilio: boolean = props.kind === ProjectSenderKind.Twilio;

  const health: ProjectSendingHealth = ProjectSendingHealthUtil.readHealth(
    props.sendingHealth,
  );

  const status: SenderStatus = getProjectSenderStatus({
    kind: props.kind,
    sendingHealth: props.sendingHealth,
  });

  const say: (words: string, time?: string | null) => string = (
    words: string,
    time?: string | null,
  ): string => {
    return translator.translateTemplate(words, {
      time: time ? OneUptimeDate.getDateAsLocalShortDateTimeString(time) : "",
    });
  };

  if (status.state === ServerSendingState.Failing && status.failingSince) {
    const failing: ProjectTwilioFailing =
      ProjectSendingHealthUtil.getTwilioFailing(health, props.usedFor) ||
      ProjectTwilioFailing.SmsAndCalls;

    const sentence: string = isTwilio
      ? PROJECT_SENDER_STATUS_WORDS.twilioFailing[failing]
      : PROJECT_SENDER_STATUS_WORDS.smtpFailing;

    // What a Twilio code means and what to do, in OneUptime's words.
    const advice: Array<string> = isTwilio
      ? [
          getTwilioErrorCodeMeaning(status.errorCode),
          getTwilioErrorCodeAction(status.errorCode),
        ]
          .filter((words: string | null): words is string => {
            return Boolean(words);
          })
          .map((words: string): string => {
            return translator.translateText(words) || words;
          })
      : [];

    return (
      <div
        className="min-w-0 space-y-1"
        data-testid={PROJECT_SENDER_STATUS_TEST_ID}
        data-state={ServerSendingState.Failing}
      >
        <Pill
          text={PROJECT_SENDER_STATUS_WORDS.failing}
          tone={PillTone.Danger}
        />
        <div className="text-xs text-gray-700">
          {say(sentence, status.failingSince)}
        </div>
        {advice.length > 0 ? (
          <div
            className="text-xs text-gray-600"
            data-testid={`${PROJECT_SENDER_STATUS_TEST_ID}-advice`}
          >
            {advice.join(" ")}
          </div>
        ) : (
          <></>
        )}
        <OtherSystemDetails
          details={
            isTwilio
              ? ProjectSendingHealthUtil.getTwilioWords(status)
              : status.lastFailure
          }
          className="mt-1"
          dataTestId={`${PROJECT_SENDER_STATUS_TEST_ID}-details`}
        />
      </div>
    );
  }

  if (status.state === ServerSendingState.Working) {
    return (
      <div
        className="min-w-0 space-y-1"
        data-testid={PROJECT_SENDER_STATUS_TEST_ID}
        data-state={ServerSendingState.Working}
      >
        <Pill
          text={PROJECT_SENDER_STATUS_WORDS.working}
          tone={PillTone.Success}
        />
        <div className="text-xs text-gray-500">
          {say(PROJECT_SENDER_STATUS_WORDS.lastSent, status.lastSucceededAt)}
        </div>
      </div>
    );
  }

  return (
    <div
      className="min-w-0 space-y-1"
      data-testid={PROJECT_SENDER_STATUS_TEST_ID}
      data-state={ServerSendingState.Untested}
    >
      <Pill
        text={PROJECT_SENDER_STATUS_WORDS.untested}
        tone={PillTone.Neutral}
      />
      <div className="text-xs text-gray-500">
        {translator.translateText(
          PROJECT_SENDER_STATUS_WORDS.untestedDescription,
        ) || PROJECT_SENDER_STATUS_WORDS.untestedDescription}
      </div>
    </div>
  );
};

export default ProjectSenderStatus;
