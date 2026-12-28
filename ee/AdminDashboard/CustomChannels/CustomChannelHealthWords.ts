import { CustomChannelFailure } from "Common/Types/CustomNotificationChannel/CustomChannelHealth";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * HOW A CUSTOM CHANNEL'S PAGES GO, ON ITS ROW (#12943).
 *
 * Each channel keeps how its pages went (Types/CustomNotificationChannel/
 * CustomChannelHealth): the Custom Channels table says it in a Status
 * column - failing since when and why, in OneUptime's words; working, with
 * when a page last got through; or untested. Why a page failed reads as
 * the server says it in English (CustomChannelHealthUtil.getReason), here
 * in the reader's language; an HTTP status is said as it is, "HTTP 503".
 *
 * React-free, so the page and its tests read the same words.
 */

export const CUSTOM_CHANNEL_HEALTH_WORDS: Readonly<{
  failing: string;
  working: string;
  untested: string;
  failingSince: string;
  lastDelivered: string;
  untestedDescription: string;
  reasons: Readonly<Record<CustomChannelFailure, string>>;
}> = {
  failing: translationKey("Failing"),
  working: translationKey("Working"),
  untested: translationKey("Untested"),
  failingSince: translationKey("Failing since {{time}} ({{reason}})."),
  lastDelivered: translationKey("Last delivered {{time}}."),
  untestedDescription: translationKey(
    "Says how it is doing once a page or a test goes through it.",
  ),
  reasons: {
    [CustomChannelFailure.HttpStatus]: translationKey("an HTTP error"),
    [CustomChannelFailure.Timeout]: translationKey("no answer in time"),
    [CustomChannelFailure.ConnectionRefused]:
      translationKey("connection refused"),
    [CustomChannelFailure.HostNotFound]: translationKey("host name not found"),
    [CustomChannelFailure.Certificate]: translationKey(
      "TLS certificate refused",
    ),
    [CustomChannelFailure.NoAnswer]: translationKey("no answer"),
    [CustomChannelFailure.UrlRefused]: translationKey("URL not allowed"),
    [CustomChannelFailure.AuthenticationFailed]: translationKey(
      "authentication refused",
    ),
    [CustomChannelFailure.BrokerRefused]: translationKey(
      "broker refused delivery",
    ),
  },
};
