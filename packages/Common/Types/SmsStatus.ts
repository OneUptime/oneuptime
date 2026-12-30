enum SmsStatus {
  /*
   * Legacy / synchronous statuses.
   * "Success" was historically set the moment Twilio accepted the message (before
   * delivery tracking existed). It is kept for backward compatibility with rows
   * written before delivery receipts were introduced.
   */
  Success = "Success",
  Error = "Error",
  LowBalance = "Low Balance",

  /*
   * Delivery lifecycle statuses, driven by Twilio status callbacks.
   * Sending -> Sent -> Delivered (terminal) | Undelivered (terminal) | Failed (terminal)
   */
  Sending = "Sending", // queued / accepted / sending — handed to Twilio, not yet at carrier
  Sent = "Sent", // accepted by the carrier, awaiting a delivery receipt
  Delivered = "Delivered", // carrier confirmed delivery to the handset
  Undelivered = "Undelivered", // carrier could not deliver (e.g. filtered, unreachable)
  Failed = "Failed", // Twilio could not send the message

  /*
   * An on-call page's SMS that did not go out when it was due: its person
   * had had as many as the project lets its pages send somebody within a
   * few minutes (OnCallHeldLine).
   */
  Held = "Held", // waiting for the one summary of all that are held
  SentInSummary = "Sent in Summary", // the summary told of it, and has a log of its own
  Skipped = "Skipped", // no summary had to tell of it: its message says why
}

export default SmsStatus;
