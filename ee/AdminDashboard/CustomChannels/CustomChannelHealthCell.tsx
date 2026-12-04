import { CUSTOM_CHANNEL_HEALTH_WORDS } from "./CustomChannelHealthWords";
import CustomChannelHealthUtil, {
  CustomChannelFailure,
  CustomChannelHealthEntry,
  CustomChannelHealthState,
} from "Common/Types/CustomNotificationChannel/CustomChannelHealth";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * A CUSTOM CHANNEL, HOW ITS PAGES GO (#12943): its row's Status - failing
 * since when, and why ("HTTP 503", "no answer in time"); working, with
 * when a page last got through; or untested. Words in
 * CustomChannelHealthWords. Only master admins read the column.
 */

export const CUSTOM_CHANNEL_HEALTH_TEST_ID: string = "custom-channel-health";

export interface ComponentProps {
  // The channel's deliveryHealth column, as it was read.
  deliveryHealth: JSONObject | null | undefined;
}

const CustomChannelHealthCell: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const entry: CustomChannelHealthEntry = CustomChannelHealthUtil.readEntry(
    props.deliveryHealth,
  );

  const state: CustomChannelHealthState =
    CustomChannelHealthUtil.getState(entry);

  const timeOf: (value: string | null) => string = (
    value: string | null,
  ): string => {
    return value ? OneUptimeDate.getDateAsLocalShortDateTimeString(value) : "";
  };

  if (state === CustomChannelHealthState.Failing) {
    const failure: CustomChannelFailure =
      entry.failure || CustomChannelFailure.NoAnswer;

    // A status is said as it is; how it did not answer, in the reader's words.
    const reason: string =
      failure === CustomChannelFailure.HttpStatus && entry.statusCode
        ? `HTTP ${entry.statusCode}`
        : translator.translateText(
            CUSTOM_CHANNEL_HEALTH_WORDS.reasons[failure],
          ) || CUSTOM_CHANNEL_HEALTH_WORDS.reasons[failure];

    return (
      <div
        className="min-w-0 space-y-1"
        data-testid={CUSTOM_CHANNEL_HEALTH_TEST_ID}
        data-state={CustomChannelHealthState.Failing}
      >
        <Pill
          text={CUSTOM_CHANNEL_HEALTH_WORDS.failing}
          tone={PillTone.Danger}
        />
        <div
          className="text-xs text-gray-700"
          data-testid={`${CUSTOM_CHANNEL_HEALTH_TEST_ID}-since`}
        >
          {translator.translateTemplate(
            CUSTOM_CHANNEL_HEALTH_WORDS.failingSince,
            {
              time: timeOf(entry.failingSince),
              reason: reason,
            },
          )}
        </div>
      </div>
    );
  }

  if (state === CustomChannelHealthState.Working) {
    return (
      <div
        className="min-w-0 space-y-1"
        data-testid={CUSTOM_CHANNEL_HEALTH_TEST_ID}
        data-state={CustomChannelHealthState.Working}
      >
        <Pill
          text={CUSTOM_CHANNEL_HEALTH_WORDS.working}
          tone={PillTone.Success}
        />
        <div className="text-xs text-gray-500">
          {translator.translateTemplate(
            CUSTOM_CHANNEL_HEALTH_WORDS.lastDelivered,
            {
              time: timeOf(entry.lastSucceededAt),
            },
          )}
        </div>
      </div>
    );
  }

  return (
    <div
      className="min-w-0 space-y-1"
      data-testid={CUSTOM_CHANNEL_HEALTH_TEST_ID}
      data-state={CustomChannelHealthState.Untested}
    >
      <Pill
        text={CUSTOM_CHANNEL_HEALTH_WORDS.untested}
        tone={PillTone.Neutral}
      />
      <div className="text-xs text-gray-500">
        {translator.translateText(
          CUSTOM_CHANNEL_HEALTH_WORDS.untestedDescription,
        ) || CUSTOM_CHANNEL_HEALTH_WORDS.untestedDescription}
      </div>
    </div>
  );
};

export default CustomChannelHealthCell;
