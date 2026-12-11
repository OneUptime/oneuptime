/*
 * THE ENTERPRISE LICENSE PAGE (#13779).
 *
 * Where the people at a customer see their OneUptime Enterprise license:
 * its key, how to apply it, its installations, and its offline tokens for
 * installations with no internet. It is the Accounts app's
 * /accounts/enterprise-license, on OneUptime Cloud, and it opens with a
 * link emailed to one of the license's contacts:
 * /accounts/enterprise-license/<token>. The token is moved out of the
 * address bar before anything else on the page runs
 * (Common/Server/Views/Partials/SensitiveUrlToken.ejs), and the page talks
 * to the license server (ee/Server/LicenseServer/CustomerAccess) with it.
 * Without a token, the page asks for an email address and sends a link to
 * it, when it is one of a license's contacts.
 *
 * What both halves share is here: the routes, the shape of the token, and
 * what the license server answers.
 */

// The page's route in the Accounts app, and the segment before its token.
export const ENTERPRISE_LICENSE_PAGE_ROUTE_SEGMENT: string =
  "enterprise-license";

export const ENTERPRISE_LICENSE_PAGE_PATH: string = `/accounts/${ENTERPRISE_LICENSE_PAGE_ROUTE_SEGMENT}`;

// How long a link to the page works, from when it is emailed.
export const ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS: number = 14;

/*
 * A link's token: 32 random bytes, as hex. Anything else is not one, and
 * is never looked up.
 */
export const ENTERPRISE_LICENSE_PAGE_TOKEN_PATTERN: RegExp = /^[0-9a-f]{64}$/;

/*
 * How many installations a license's contacts may issue offline license
 * tokens for themselves, on the page. A token for an installation that has
 * had one before can always be issued again (a renewal needs a new one).
 * OneUptime's master admins issue more from the Admin Dashboard.
 */
export const MAX_SELF_SERVED_OFFLINE_INSTALLATIONS: number = 10;

// The license server's routes for the page, under the API's /api.
export const EnterpriseLicensePageApiRoutes: {
  details: string;
  licenseKey: string;
  offlineToken: string;
  requestLink: string;
} = {
  details: "/enterprise-license-page/details",
  licenseKey: "/enterprise-license-page/license-key",
  offlineToken: "/enterprise-license-page/offline-token",
  requestLink: "/enterprise-license-page/request-link",
};

// Why the license key was asked for: shown, copied or downloaded.
export enum EnterpriseLicenseKeyAction {
  Show = "show",
  Copy = "copy",
  Download = "download",
}

// One installation that reports to OneUptime with the license key.
export interface EnterpriseLicensePageInstallation {
  host: string | null;
  version: string | null;
  userCount: number | null;
  lastReportedAt: string | null;
}

// An installation offline license tokens were issued for.
export interface EnterpriseLicensePageOfflineInstallation {
  instanceId: string;
  lastIssuedAt: string;
}

export interface EnterpriseLicensePageDetails {
  companyName: string;
  // The key as the license screens show it: its first and last characters.
  maskedLicenseKey: string;
  expiresAt: string;
  // When the grace period after the expiry ends.
  graceEndsAt: string;
  isEvaluation: boolean;
  canBeWhiteLabelled: boolean;
  userLimit: number | null;
  userCount: number | null;
  installations: Array<EnterpriseLicensePageInstallation>;
  // Whether OneUptime can issue offline license tokens right now.
  canIssueOfflineTokens: boolean;
  offlineInstallations: Array<EnterpriseLicensePageOfflineInstallation>;
  // How many more installations the contacts can issue tokens for.
  offlineInstallationsLeft: number;
  // The contact the link was emailed to, and when it stops working.
  viewerEmail: string;
  linkExpiresAt: string;
}

export interface EnterpriseLicensePageOfflineToken {
  token: string;
  instanceId: string;
  expiresAt: string;
  environment?: string | undefined;
}
