import crypto from "crypto";
import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import EnterpriseLicenseAccessLink from "Common/Models/DatabaseModels/EnterpriseLicenseAccessLink";
import DatabaseConfig from "Common/Server/DatabaseConfig";
import EnterpriseLicenseAccessLinkService from "Common/Server/Services/EnterpriseLicenseAccessLinkService";
import EnterpriseLicenseService from "Common/Server/Services/EnterpriseLicenseService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import { AccountsRoute } from "Common/ServiceRoute";
import Hostname from "Common/Types/API/Hostname";
import Protocol from "Common/Types/API/Protocol";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import Email from "Common/Types/Email";
import {
  ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS,
  ENTERPRISE_LICENSE_PAGE_ROUTE_SEGMENT,
  ENTERPRISE_LICENSE_PAGE_TOKEN_PATTERN,
} from "Common/Types/EnterpriseLicense/EnterpriseLicensePage";
import ObjectID from "Common/Types/ObjectID";
import EnterpriseLicenseContacts from "Common/Utils/EnterpriseLicense/EnterpriseLicenseContacts";

/*
 * LINKS TO AN ENTERPRISE LICENSE'S PAGE (#13779).
 *
 * Each email that lets a person at the customer open their license page -
 * the license email, its renewal, an expiry reminder, a link they asked
 * for - carries a link of its own, made for that one address:
 * /accounts/enterprise-license/<token>. The token is 32 bytes from the
 * CSPRNG; only its SHA-256 hash is kept (EnterpriseLicenseAccessLink), so
 * a database backup or a leaked row opens nothing. A link opens the page
 * while all of these hold:
 *
 *   - it has not expired (ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS);
 *   - OneUptime has not revoked it (the Admin Dashboard's license page);
 *   - its address is still one of the license's contacts: a person taken
 *     off the license loses the page with their next request;
 *   - the license still exists.
 *
 * Anything else - a token of another shape, one nobody made, one that no
 * longer works - is the same "this link does not work" to the caller, so
 * a guess learns nothing.
 */

export interface LicensePageLink {
  token: string;
  url: string;
  expiresAt: Date;
}

export interface OpenedLicensePage {
  link: EnterpriseLicenseAccessLink;
  license: EnterpriseLicense;
  // The contact the link was made for.
  email: string;
}

const TOKEN_BYTES: number = 32;

// What the page reads of a license, besides what decides who may read it.
export const LICENSE_PAGE_LICENSE_SELECT: {
  _id: true;
  companyName: true;
  email: true;
  otherContactEmails: true;
  licenseKey: true;
  expiresAt: true;
  isEvaluationLicense: true;
  canBeWhiteLabelled: true;
  userLimit: true;
  currentUserCount: true;
  userCountUpdatedAt: true;
  userCountSource: true;
  legacyUserCount: true;
  legacyUserCountUpdatedAt: true;
} = {
  _id: true,
  companyName: true,
  email: true,
  otherContactEmails: true,
  licenseKey: true,
  expiresAt: true,
  isEvaluationLicense: true,
  canBeWhiteLabelled: true,
  userLimit: true,
  currentUserCount: true,
  userCountUpdatedAt: true,
  userCountSource: true,
  legacyUserCount: true,
  legacyUserCountUpdatedAt: true,
};

export default class LicensePageLinks {
  public static hashToken(token: string): string {
    return crypto.createHash("sha256").update(token, "utf8").digest("hex");
  }

  // Whether a value has the shape of a link's token: anything else is not looked up.
  public static isToken(value: unknown): value is string {
    return (
      typeof value === "string" &&
      ENTERPRISE_LICENSE_PAGE_TOKEN_PATTERN.test(value)
    );
  }

  public static generateToken(): string {
    return crypto.randomBytes(TOKEN_BYTES).toString("hex");
  }

  // The page's address: with a token, the link that opens it; without, where a link is asked for.
  public static async getPageUrl(token?: string | undefined): Promise<string> {
    const host: Hostname = await DatabaseConfig.getHost();
    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

    return new URL(
      httpProtocol,
      host,
      new Route(AccountsRoute.toString()).addRoute(
        token
          ? `/${ENTERPRISE_LICENSE_PAGE_ROUTE_SEGMENT}/${token}`
          : `/${ENTERPRISE_LICENSE_PAGE_ROUTE_SEGMENT}`,
      ),
    ).toString();
  }

  /*
   * A new link to a license's page for one of its contacts. The token is
   * handed back once, to be mailed, and never kept.
   */
  public static async create(data: {
    licenseId: ObjectID;
    email: string;
    now?: Date | undefined;
  }): Promise<LicensePageLink> {
    const now: Date = data.now || OneUptimeDate.getCurrentDate();
    const token: string = LicensePageLinks.generateToken();
    // Fourteen days as a length of time, the same in every zone.
    const expiresAt: Date = OneUptimeDate.addRemoveDurationInDays(
      now,
      ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS,
    );

    const link: EnterpriseLicenseAccessLink = new EnterpriseLicenseAccessLink();
    link.enterpriseLicenseId = data.licenseId;
    link.email = new Email(data.email);
    link.tokenHash = LicensePageLinks.hashToken(token);
    link.expiresAt = expiresAt;

    await EnterpriseLicenseAccessLinkService.create({
      data: link,
      props: {
        isRoot: true,
      },
    });

    return {
      token,
      url: await LicensePageLinks.getPageUrl(token),
      expiresAt,
    };
  }

  /*
   * The license a token opens, and the contact it was made for - or null,
   * whatever the reason, for every token that does not open one.
   */
  public static async open(data: {
    token: unknown;
    now?: Date | undefined;
  }): Promise<OpenedLicensePage | null> {
    if (!LicensePageLinks.isToken(data.token)) {
      return null;
    }

    const now: Date = data.now || OneUptimeDate.getCurrentDate();

    const link: EnterpriseLicenseAccessLink | null =
      await EnterpriseLicenseAccessLinkService.findOneBy({
        query: {
          tokenHash: LicensePageLinks.hashToken(data.token),
        },
        select: {
          _id: true,
          enterpriseLicenseId: true,
          email: true,
          expiresAt: true,
          revokedAt: true,
          lastUsedAt: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (
      !link ||
      !link.enterpriseLicenseId ||
      !link.email ||
      link.revokedAt ||
      !link.expiresAt ||
      OneUptimeDate.isOnOrBefore(link.expiresAt, now)
    ) {
      return null;
    }

    const license: EnterpriseLicense | null =
      await EnterpriseLicenseService.findOneById({
        id: link.enterpriseLicenseId,
        select: LICENSE_PAGE_LICENSE_SELECT,
        props: {
          isRoot: true,
        },
      });

    const email: string = link.email.toString();

    if (!license || !EnterpriseLicenseContacts.isContact(license, email)) {
      return null;
    }

    return { link, license, email };
  }

  // When the page was last opened with a link, for the Admin Dashboard.
  public static async markOpened(data: {
    linkId: ObjectID;
    now?: Date | undefined;
  }): Promise<void> {
    await EnterpriseLicenseAccessLinkService.updateOneById({
      id: data.linkId,
      data: {
        lastUsedAt: data.now || OneUptimeDate.getCurrentDate(),
      },
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });
  }

  // Every link of a license that still works stops working. Answers how many.
  public static async revokeAll(data: {
    licenseId: ObjectID;
    now?: Date | undefined;
  }): Promise<number> {
    const now: Date = data.now || OneUptimeDate.getCurrentDate();

    return await EnterpriseLicenseAccessLinkService.updateBy({
      query: {
        enterpriseLicenseId: data.licenseId,
        revokedAt: QueryHelper.isNull(),
        expiresAt: QueryHelper.greaterThan(now),
      },
      data: {
        revokedAt: now,
      },
      limit: 1000,
      skip: 0,
      props: {
        isRoot: true,
      },
    });
  }
}
