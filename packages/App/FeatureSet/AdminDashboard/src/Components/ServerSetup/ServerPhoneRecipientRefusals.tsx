import { formatServerSetupTime } from "./ServerSetupChecklist";
import {
  ServerSendingChannel,
  ServerSendingRecipientRefusal,
} from "Common/Types/ServerSending/ServerSendingStatus";
import ServerSetupChecklistUtil, {
  ServerSetupCheckId,
  ServerSetupCheckResult,
  ServerSetupChecklistAnswer,
} from "Common/Types/ServerSetup/ServerSetupChecklist";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * NUMBERS THAT COULD NOT BE REACHED, WHILE SMS AND CALLS WORK (#12941, #12936).
 *
 * A subscriber who replied STOP (Twilio error 21610), a number that is not
 * a valid one, a phone that is off when its SMS arrives (30003): that one
 * number was not reached, and every other SMS and call went out. That is no
 * reason to say the server's SMS fails - it used to be, and one such
 * number put SMS in Failing for every admin and told every project the
 * server could not send SMS.
 *
 * So the server keeps the last few such numbers (ServerSendingStatus), the
 * checklist's SMS and calls check carries them, and Settings > Call and SMS
 * lists them here, under the test card's status, as Settings > Emails lists
 * the addresses the mail server refused: which number, which channel, when,
 * and what the provider's code means. An SMS or call to that number that goes
 * through takes it off.
 */

export const SERVER_PHONE_RECIPIENT_REFUSALS_COPY: {
  title: string;
  description: string;
  smsFailedOn: string;
  callFailedOn: string;
} = {
  title: translationKey("Numbers that could not be reached"),
  description: translationKey(
    "Other SMS and calls went out, so only these numbers are affected. A number is taken off once an SMS or call to it goes through.",
  ),
  smsFailedOn: translationKey("An SMS to it failed on {{time}}"),
  callFailedOn: translationKey("A call to it failed on {{time}}"),
};

// A number not reached, with the channel that did not reach it.
export interface ServerPhoneRecipientRefusal {
  channel: ServerSendingChannel.SMS | ServerSendingChannel.Call;
  refusal: ServerSendingRecipientRefusal;
}

// The numbers the checklist's SMS and calls check carries, newest first.
export const getPhoneRecipientRefusals: (
  answer: ServerSetupChecklistAnswer | null,
) => Array<ServerPhoneRecipientRefusal> = (
  answer: ServerSetupChecklistAnswer | null,
): Array<ServerPhoneRecipientRefusal> => {
  if (!answer) {
    return [];
  }

  const check: ServerSetupCheckResult | null =
    ServerSetupChecklistUtil.getCheck(answer, ServerSetupCheckId.SmsAndCalls);

  const refusals: Array<ServerPhoneRecipientRefusal> = [];

  for (const status of check?.channels || []) {
    if (
      status.channel !== ServerSendingChannel.SMS &&
      status.channel !== ServerSendingChannel.Call
    ) {
      continue;
    }

    for (const refusal of status.recipientRefusals || []) {
      refusals.push({ channel: status.channel, refusal: refusal });
    }
  }

  return refusals.sort(
    (
      a: ServerPhoneRecipientRefusal,
      b: ServerPhoneRecipientRefusal,
    ): number => {
      return (
        new Date(b.refusal.at).getTime() - new Date(a.refusal.at).getTime()
      );
    },
  );
};

export interface ComponentProps {
  refusals: Array<ServerPhoneRecipientRefusal>;
}

const ServerPhoneRecipientRefusals: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  if (props.refusals.length === 0) {
    return <></>;
  }

  return (
    <div
      className="border-t border-gray-200 pt-3"
      data-testid="server-phone-recipient-refusals"
    >
      <h3 className="text-sm font-medium text-gray-900">
        {translator.translateText(SERVER_PHONE_RECIPIENT_REFUSALS_COPY.title)}
      </h3>
      <p className="mt-1 text-sm text-gray-600 text-pretty">
        {translator.translateText(
          SERVER_PHONE_RECIPIENT_REFUSALS_COPY.description,
        )}
      </p>
      <ul className="mt-2 space-y-2">
        {props.refusals.map(
          (item: ServerPhoneRecipientRefusal): ReactElement => {
            return (
              <li
                key={`${item.channel}-${item.refusal.recipient}`}
                className="min-w-0"
                data-testid="server-phone-recipient-refusal"
              >
                <p className="flex flex-wrap items-baseline gap-x-2 text-sm">
                  <span className="break-all font-medium text-gray-900">
                    {item.refusal.recipient}
                  </span>
                  <span className="text-xs text-gray-500">
                    {translator.translateTemplate(
                      item.channel === ServerSendingChannel.Call
                        ? SERVER_PHONE_RECIPIENT_REFUSALS_COPY.callFailedOn
                        : SERVER_PHONE_RECIPIENT_REFUSALS_COPY.smsFailedOn,
                      { time: formatServerSetupTime(item.refusal.at) },
                    )}
                  </span>
                </p>
                <p className="mt-0.5 break-words text-xs text-gray-500">
                  {item.refusal.reason}
                </p>
              </li>
            );
          },
        )}
      </ul>
    </div>
  );
};

export default ServerPhoneRecipientRefusals;
