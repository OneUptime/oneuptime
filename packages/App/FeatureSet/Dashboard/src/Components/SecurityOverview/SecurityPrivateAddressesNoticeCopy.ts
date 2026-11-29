import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * THE WORDS OF THE NOTICE THAT A PROJECT STILL TRUSTS EVERY PRIVATE ADDRESS
 * AS A PROXY (#11499), on Security Events' Overview. Each is an en.json
 * key, looked up where it is drawn.
 */

export const PRIVATE_ADDRESSES_NOTICE_TITLE: string = translationKey(
  "Your project trusts every private address as a proxy",
);

/*
 * What it risks, and what to do: the switch's own warning, said where the
 * reader is not looking at the switch.
 */
export const PRIVATE_ADDRESSES_NOTICE_TEXT: string = translationKey(
  "Behind a TCP proxy at a private address, such as HAProxy in mode tcp, a client could choose who an attack is blamed on, and get someone else's address blocked. List your HTTP proxies under Trusted Proxies, then turn Private Addresses off.",
);

// The one click to the setting: Trusted Automatically, under More settings on Connections.
export const PRIVATE_ADDRESSES_NOTICE_REVIEW: string = translationKey(
  "Review Private Addresses",
);

export const PRIVATE_ADDRESSES_NOTICE_DISMISS: string =
  translationKey("Dismiss");

// A dismissal the server did not keep.
export const PRIVATE_ADDRESSES_NOTICE_NOT_DISMISSED: string = translationKey(
  "The notice was not dismissed. {{error}}",
);

export const PRIVATE_ADDRESSES_NOTICE_TEST_IDS: Readonly<{
  notice: string;
  review: string;
  dismiss: string;
  error: string;
}> = {
  notice: "security-private-addresses-notice",
  review: "security-private-addresses-notice-review",
  dismiss: "security-private-addresses-notice-dismiss",
  error: "security-private-addresses-notice-error",
};
