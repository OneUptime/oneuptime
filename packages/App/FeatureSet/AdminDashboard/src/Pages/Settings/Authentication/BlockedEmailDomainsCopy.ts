import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * THE EMAIL DOMAINS THIS SERVER KEEPS FROM SIGNING UP, the words of Admin
 * Dashboard > Settings > Authentication's "Blocked Email Domains" card
 * (GlobalConfig.blockedEmailDomains, ou_security::email_domain_blocklist):
 * nobody signs up, or signs in with Google or Microsoft for the first time,
 * with an address at a listed domain or one of its subdomains, and no
 * account's address is changed to one. An account somebody uses signs in as
 * before; one that was made for somebody, by an invitation or a user sync,
 * is opened by single sign-on only.
 *
 * Kept free of React so the card and its tests read these exact strings.
 * Every string is a whole sentence or a whole name, wrapped in
 * translationKey() so AdminOwnPagesStringsLocales finds it, and worded in
 * each of the Admin Dashboard's locale files.
 */

export const BLOCKED_EMAIL_DOMAINS_CARD_TEST_ID: string =
  "blocked-email-domains";

export const BlockedEmailDomainsCopy: {
  title: string;
  description: string;
  editButton: string;
  fieldTitle: string;
  fieldDescription: string;
  noneBlocked: string;
} = {
  title: translationKey("Blocked Email Domains"),
  description: translationKey(
    "Nobody can sign up with an email address at these domains or their subdomains. Accounts in use can still sign in. Someone invited at one of these domains can come in through single sign-on only.",
  ),
  editButton: translationKey("Edit Blocked Domains"),
  fieldTitle: translationKey("Domains"),
  fieldDescription: translationKey(
    "One domain per line, such as example.com. A change applies to the next sign-up.",
  ),
  noneBlocked: translationKey("No domains are blocked."),
};
