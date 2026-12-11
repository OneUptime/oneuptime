/*
 * The sentences the license server can refuse the Enterprise license page
 * with (ee/Server/LicenseServer/CustomerAccess, PublicMessageRateLimit's
 * EnterpriseLicensePageLink, LicenseServerRateLimit's LicensePage), in
 * English, byte for byte: when the server says one of these, the page
 * shows it in the reader's language - each is also a flat key in the
 * Accounts locale files. Any other sentence the server says is shown as it
 * came.
 *
 * Kept on its own, with no imports, as FormFollowUpMessage is, so the
 * locale tests can read it without loading the browser client.
 */
enum EnterpriseLicensePageMessage {
  // 429: links asked for from one network.
  TooManyLinksFromNetwork = "Too many license page links asked for from your network. Please wait a few minutes and try again.",
  // 429: links asked for one address.
  TooManyLinksForAddress = "Too many license page links asked for this email address in the last hour. Please use the link in the latest email, or try again later.",
  // 429: the page's own calls, per link and per network.
  TooManyLicenseRequests = "Too many license requests from this address. Please try again later.",
}

export default EnterpriseLicensePageMessage;

const KNOWN_MESSAGES: ReadonlyArray<string> = Object.values(
  EnterpriseLicensePageMessage,
) as Array<string>;

export type IsKnownEnterpriseLicensePageMessageFunction = (
  message: string,
) => boolean;

// Whether a sentence is one of EnterpriseLicensePageMessage, so a locale file has it.
export const isKnownEnterpriseLicensePageMessage: IsKnownEnterpriseLicensePageMessageFunction =
  (message: string): boolean => {
    return KNOWN_MESSAGES.includes(message);
  };
