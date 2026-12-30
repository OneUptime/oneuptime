/*
 * Every piece of text the dashboard shows about sending a status page
 * subscriber notification again: the Resend and Retry buttons, and the
 * confirmation that says what either one will do and to whom, for an
 * incident's public notes and for the notification that an incident was
 * created.
 *
 * Kept in one React-free module so the components render these exact
 * strings, and App/Tests can check that every one of them has an entry in all
 * seventeen Dashboard locale files - the dashboard translates a string by
 * looking up its English text, so a string with no entry silently stays
 * English.
 *
 * Resend goes to everybody again, Retry only to those who were not sent it -
 * unless somebody asks for everybody, or it is not known any more who was
 * (see SubscriberNotificationResend in Common).
 */

export const SubscriberNotificationResendCopy: {
  // The buttons.
  resendButton: string;
  retryButton: string;
  resendToAllStatusPagesButton: string;
  resendNoteNotificationButton: string;
  retryNoteNotificationButton: string;
  cancelButton: string;

  // The confirmation.
  resendConfirmTitle: string;
  retryConfirmTitle: string;
  noteResendDescription: string;
  noteRetryDescription: string;
  incidentCreatedResendDescription: string;
  incidentCreatedRetryDescription: string;
  incidentCreatedRetryStartsOverDescription: string;
  incidentCreatedRetryToAllStatusPagesLabel: string;
  incidentCreatedResendToAllStatusPagesDescription: string;
  retryToAllSubscribersLabel: string;

  // Errors.
  queueError: string;
} = {
  resendButton: "Resend",
  retryButton: "Retry",
  resendToAllStatusPagesButton: "Resend to all pages",
  resendNoteNotificationButton: "Resend notification",
  retryNoteNotificationButton: "Retry notification",
  cancelButton: "Cancel",

  resendConfirmTitle: "Send this notification again?",
  retryConfirmTitle: "Retry this notification?",
  noteResendDescription:
    "This note is sent again to the subscribers of every status page this incident reaches now, including the pages that were sent it before. If the status pages this incident is limited to have changed since the note was posted, it goes to the pages it is limited to now.",
  noteRetryDescription:
    "Retry sends this note only to the subscribers who were not sent it yet. If the status pages this incident is limited to have changed since the note was posted, it goes to the pages it is limited to now.",
  incidentCreatedResendDescription:
    "The notification that this incident was created is sent again to the subscribers of every status page this incident reaches now, including the pages that were already sent it. If the status pages this incident is limited to have changed since it went out, it goes to the pages it is limited to now.",
  incidentCreatedRetryDescription:
    "Retry sends it only to the subscribers who were not sent it yet, including those of the status pages added to this incident since. Nobody who already got it is sent it twice.",
  incidentCreatedRetryStartsOverDescription:
    "Retry sends it again to the status pages that were not sent it in full, including the subscribers who already got it.",
  incidentCreatedRetryToAllStatusPagesLabel:
    "Send it to every status page again, including the pages already reached",
  incidentCreatedResendToAllStatusPagesDescription:
    "The notification that this incident was created is sent again to the subscribers of every status page this incident reaches now, including the pages the failed send already reached.",
  retryToAllSubscribersLabel:
    "Send it to every subscriber again, including those who already got it",

  queueError: "Could not queue the notification again.",
};

export default SubscriberNotificationResendCopy;
