import IconProp from "Common/Types/Icon/IconProp";
import {
  OnCallPageChannel,
  readOnCallPageChannels,
} from "Common/Types/OnCallDutyPolicy/OnCallPageChannel";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import React, { FunctionComponent, ReactElement } from "react";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

/*
 * "NOTIFIED VIA" ON AN ON-CALL RUN'S EXECUTION TIMELINE: the channels each
 * step's page went out to its person by, as the step keeps them
 * (notificationChannels) - each once its provider took the notification,
 * so never one still being sent, or one that could not be sent (#13776).
 * The person's own notifications say the same, but only that person can
 * read them; whoever reviews the run can read this. How the person
 * answered stays in the record's feed, which says it.
 */
export const NOTIFIED_VIA_TITLE: string = translationKey("Notified Via");

/*
 * Each channel by the name the feed's sentence gives it ("is paging Nitin
 * via phone call"). Not the run's chat message's shorter "call" and "push":
 * alone on a label, those read as something else in several languages.
 */
export const NOTIFIED_VIA_CHANNEL_LABELS: Record<OnCallPageChannel, string> = {
  [OnCallPageChannel.Call]: translationKey("Phone call"),
  [OnCallPageChannel.SMS]: translationKey("SMS"),
  [OnCallPageChannel.WhatsApp]: translationKey("WhatsApp"),
  [OnCallPageChannel.Telegram]: translationKey("Telegram"),
  [OnCallPageChannel.Push]: translationKey("Push notification"),
  [OnCallPageChannel.Email]: translationKey("Email"),
  [OnCallPageChannel.Slack]: translationKey("Slack"),
  [OnCallPageChannel.MicrosoftTeams]: translationKey("Microsoft Teams"),
  [OnCallPageChannel.Mattermost]: translationKey("Mattermost"),
  [OnCallPageChannel.Webhook]: translationKey("Webhook"),
  [OnCallPageChannel.CustomChannel]: translationKey("Custom Channel"),
};

/*
 * Each channel's icon, as the person's notification settings and the
 * On-Call Readiness page draw it.
 */
export const NOTIFIED_VIA_CHANNEL_ICONS: Record<OnCallPageChannel, IconProp> = {
  [OnCallPageChannel.Call]: IconProp.Call,
  [OnCallPageChannel.SMS]: IconProp.SMS,
  [OnCallPageChannel.WhatsApp]: IconProp.WhatsApp,
  [OnCallPageChannel.Telegram]: IconProp.Telegram,
  [OnCallPageChannel.Push]: IconProp.Bell,
  [OnCallPageChannel.Email]: IconProp.Email,
  [OnCallPageChannel.Slack]: IconProp.Slack,
  [OnCallPageChannel.MicrosoftTeams]: IconProp.MicrosoftTeams,
  [OnCallPageChannel.Mattermost]: IconProp.Mattermost,
  [OnCallPageChannel.Webhook]: IconProp.Webhook,
  [OnCallPageChannel.CustomChannel]: IconProp.Notification,
};

/*
 * The channels a step kept, in the order the run's message lists them:
 * none for a step that reached nobody, or none of whose notifications has
 * gone out yet, and for one written before steps kept their channels -
 * that it reached nobody is not known.
 */
export const getNotifiedViaChannels: (
  value: unknown,
) => Array<OnCallPageChannel> = (value: unknown): Array<OnCallPageChannel> => {
  return readOnCallPageChannels(value) || [];
};

export interface ComponentProps {
  // The step's notificationChannels, as the API hands it over.
  channels: unknown;
}

/*
 * One step's channels, as small grey chips - the On-Call Readiness page's
 * "Reached via" ones - in the order the run's message lists them, and a
 * dash for none.
 *
 * Two or three to a line, not one long row: at most 16rem wide, which
 * keeps "Phone call", "SMS", "Push notification" and "Email" to two lines
 * in English and in German, and leaves the timeline's other columns their
 * room - beside the side menu the table already scrolls at 1280 pixels.
 * A chip never breaks its name over two lines: alone in a narrow column
 * it is one chip a line, each whole.
 */
const NotifiedVia: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const channels: Array<OnCallPageChannel> = getNotifiedViaChannels(
    props.channels,
  );

  if (channels.length === 0) {
    return <TableEmptyValue />;
  }

  return (
    <div
      data-testid="on-call-timeline-notified-via"
      className="flex min-w-0 max-w-[16rem] flex-wrap gap-1"
    >
      {channels.map((channel: OnCallPageChannel): ReactElement => {
        return (
          <Pill
            key={channel}
            text={NOTIFIED_VIA_CHANNEL_LABELS[channel]}
            tone={PillTone.Neutral}
            icon={NOTIFIED_VIA_CHANNEL_ICONS[channel]}
            dataTestId="on-call-timeline-notified-via-channel"
          />
        );
      })}
    </div>
  );
};

export default NotifiedVia;
