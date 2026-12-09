import { translationKey } from "../Translator";

/*
 * WHAT A CHECK SAYS WHILE WHAT IT SENT IS NOT DELIVERED (#12936).
 *
 * "Failing: SMS or calls have not gone out since ..." is wrong of a server
 * whose every SMS Twilio takes and the carriers then refuse (30034): they
 * went out, and none arrived. While a channel fails only because the
 * messages its provider took were not delivered (ServerDeliveryHealth),
 * its check says so (ServerSetupChecklistUtil.getStatusWords), and why
 * beside it, as every failing check does. Each is a key of the Admin
 * Dashboard's locales.
 */
export const SERVER_SETUP_UNDELIVERED_WORDS: {
  smsAndCalls: string;
  push: string;
} = {
  smsAndCalls: translationKey(
    "Failing: SMS or calls sent since {{time}} were not delivered.",
  ),
  push: translationKey(
    "Failing: push notifications sent since {{time}} were not delivered.",
  ),
};
