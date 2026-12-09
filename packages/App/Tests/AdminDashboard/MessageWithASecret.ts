/*
 * A MESSAGE A PERSON READS, HOLDING A SECRET (#13393).
 *
 * What OneUptime Health shows of a message - a failure reason, an error, a
 * Let's Encrypt order's error, what an action records to the Health log -
 * keeps its words, the word after "token" too, and hides the secret. The
 * tests of each place that shows a message hand it this one and expect it
 * scrubbed so: scrubbed as text, it read "the token '***REDACTED***'
 * invalid".
 */
export const MESSAGE_WITH_A_SECRET: string =
  "The order failed: the token is invalid or expired, password=hunter2";

export const MESSAGE_WITH_A_SECRET_SCRUBBED: string =
  "The order failed: the token is invalid or expired, password = '***REDACTED***'";
