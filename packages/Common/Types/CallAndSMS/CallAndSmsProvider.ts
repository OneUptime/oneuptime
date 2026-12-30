/*
 * WHAT CARRIES THE ONEUPTIME SERVER'S SMS AND CALLS: TWILIO, OR A GATEWAY.
 *
 * The server's own Twilio account (Admin Dashboard > Settings > Call and
 * SMS) is what every installation sent through before the choice, and what
 * the column starts with (GlobalConfig.callAndSmsProvider). An installation
 * that may not use Twilio - its rules send every message through its own
 * provider, or through a proxy that scrubs it first - sends through its own
 * gateway instead: a URL OneUptime posts each SMS and call to, signed with a
 * secret, as it posts to a custom channel. The gateway delivers them however
 * the installation does.
 *
 * Only what would go through the server's own account: a project with a
 * Twilio config of its own (Dashboard > Project Settings > Call & SMS) still
 * sends through that config, as it did. Whatever carries a message, the
 * project's switches and balance are checked the same way first.
 */
export enum CallAndSmsProvider {
  Twilio = "Twilio",
  Gateway = "Gateway",
}

/*
 * What a server that says nothing sends through: Twilio, as every
 * installation did before the choice - and what the column starts with.
 */
export const DEFAULT_CALL_AND_SMS_PROVIDER: CallAndSmsProvider =
  CallAndSmsProvider.Twilio;

// The titles of the columns, as the form and the API reference name them.
export const CALL_AND_SMS_PROVIDER_TITLE: string = "Send SMS and Calls Through";
export const CALL_AND_SMS_GATEWAY_URL_TITLE: string = "Gateway URL";
