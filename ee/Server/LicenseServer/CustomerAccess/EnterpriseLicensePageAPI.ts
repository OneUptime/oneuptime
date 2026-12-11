import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import EnterpriseLicenseActivity from "Common/Models/DatabaseModels/EnterpriseLicenseActivity";
import EnterpriseLicenseInstance from "Common/Models/DatabaseModels/EnterpriseLicenseInstance";
import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import EnterpriseLicenseActivityService from "Common/Server/Services/EnterpriseLicenseActivityService";
import EnterpriseLicenseInstanceService from "Common/Server/Services/EnterpriseLicenseInstanceService";
import EnterpriseLicenseService from "Common/Server/Services/EnterpriseLicenseService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import CaptchaUtil from "Common/Server/Utils/Captcha";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
  getClientIp,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import PublicMessageRateLimit, {
  PUBLIC_MESSAGE_ONE_EMAIL_ADDRESS_MESSAGE,
  PublicMessageKind,
} from "Common/Server/Utils/RateLimit/PublicMessageRateLimit";
import RequestOriginUtil from "Common/Server/Utils/RequestOrigin/RequestOriginUtil";
import Response from "Common/Server/Utils/Response";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import Email from "Common/Types/Email";
import EnterpriseLicenseActivityType from "Common/Types/EnterpriseLicense/EnterpriseLicenseActivityType";
import {
  EnterpriseLicenseKeyAction,
  EnterpriseLicensePageDetails,
  EnterpriseLicensePageInstallation,
  EnterpriseLicensePageOfflineInstallation,
  MAX_SELF_SERVED_OFFLINE_INSTALLATIONS,
} from "Common/Types/EnterpriseLicense/EnterpriseLicensePage";
import { ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS } from "Common/Types/EnterpriseLicense/EnterpriseLicensePeriods";
import BadDataException from "Common/Types/Exception/BadDataException";
import NotFoundException from "Common/Types/Exception/NotFoundException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import RequestOrigin from "Common/Types/RequestOrigin";
import EnterpriseLicenseContacts from "Common/Utils/EnterpriseLicense/EnterpriseLicenseContacts";
import EnterpriseLicenseUsageUtil from "Common/Utils/EnterpriseLicense/EnterpriseLicenseUsage";
import EnterpriseLicenseOfflineTokenAPI, {
  OfflineLicenseTokenResponse,
} from "../EnterpriseLicenseOfflineTokenAPI";
import LicenseServerRateLimit, {
  LicenseServerRateLimitBucket,
} from "../LicenseServerRateLimit";
import LicenseSigner from "../LicenseSigner";
import LicenseActivity from "./LicenseActivity";
import LicenseCustomerEmails, {
  LICENSE_EMAIL_SELECT,
} from "./LicenseCustomerEmails";
import LicensePageLinks, { OpenedLicensePage } from "./LicensePageLinks";

/*
 * THE ENTERPRISE LICENSE PAGE'S ROUTES (#13779), on OneUptime Cloud.
 *
 * Anybody can call them: the people at a customer have no OneUptime
 * account. What lets them in is a link's token (LicensePageLinks), sent in
 * the body of a POST - never in a URL, so no log or proxy keeps it - and
 * every answer is marked no-store, so no cache does.
 *
 *   POST /enterprise-license-page/details        the license, for the page
 *   POST /enterprise-license-page/license-key    the key, when the person
 *                                                shows, copies or downloads it
 *   POST /enterprise-license-page/offline-token  a signed offline license
 *                                                token for one installation
 *   POST /enterprise-license-page/request-link   a new link, to an address
 *                                                that is one of a license's
 *                                                contacts
 *
 * The three that take a token are limited per token and per address
 * (LicenseServerRateLimit's LicensePage bucket). A token that opens
 * nothing - never made, expired, revoked, or its address no longer a
 * contact - is the same 404 whatever the reason.
 *
 * Asking for a link answers the same for every address, whether it is a
 * contact of a license or not, and before it looks: the lookup and the
 * email happen after the answer. It is limited per address asked for and
 * per caller (PublicMessageRateLimit), and takes a captcha where the
 * server asks for one.
 *
 * A plain router: routes only, no router.use() layers (see EnterpriseArea).
 */

export const LINK_DOES_NOT_WORK_MESSAGE: string =
  "This link has expired or no longer works. Enter your email address to get a new one.";

const NO_STORE: string = "no-store";

export default class EnterpriseLicensePageAPI {
  public router: ExpressRouter;

  public constructor() {
    const router: ExpressRouter = Express.getRouter();
    this.router = router;

    router.post(
      "/enterprise-license-page/details",
      LicenseServerRateLimit.getMiddleware(
        LicenseServerRateLimitBucket.LicensePage,
      ),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          res.setHeader("Cache-Control", NO_STORE);

          const opened: OpenedLicensePage =
            await EnterpriseLicensePageAPI.openFromRequest(req);

          await LicensePageLinks.markOpened({ linkId: opened.link.id! });

          const details: EnterpriseLicensePageDetails =
            await EnterpriseLicensePageAPI.getDetails(opened);

          return Response.sendJsonObjectResponse(
            req,
            res,
            details as unknown as JSONObject,
          );
        } catch (err) {
          next(err);
        }
      },
    );

    router.post(
      "/enterprise-license-page/license-key",
      LicenseServerRateLimit.getMiddleware(
        LicenseServerRateLimitBucket.LicensePage,
      ),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          res.setHeader("Cache-Control", NO_STORE);

          const opened: OpenedLicensePage =
            await EnterpriseLicensePageAPI.openFromRequest(req);

          const action: EnterpriseLicenseKeyAction =
            EnterpriseLicensePageAPI.parseKeyAction(
              (req.body as JSONObject | undefined)?.["action"],
            );

          // Who saw the key, and when: for OneUptime's admins. Never the key.
          await LicenseActivity.record({
            licenseId: opened.license.id!,
            activityType: EnterpriseLicenseActivityType.LicenseKeyShown,
            actorEmail: opened.email,
            licenseExpiresAt: opened.license.expiresAt,
          });

          logger.info(
            `Enterprise license server: the license key of license ${opened.license.id!.toString()} was asked for on its license page (${action}).`,
          );

          return Response.sendJsonObjectResponse(req, res, {
            licenseKey: opened.license.licenseKey || "",
          });
        } catch (err) {
          next(err);
        }
      },
    );

    router.post(
      "/enterprise-license-page/offline-token",
      LicenseServerRateLimit.getMiddleware(
        LicenseServerRateLimitBucket.LicensePage,
      ),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          res.setHeader("Cache-Control", NO_STORE);

          const opened: OpenedLicensePage =
            await EnterpriseLicensePageAPI.openFromRequest(req);

          const body: JSONObject = (req.body as JSONObject | undefined) || {};

          const instanceId: string =
            EnterpriseLicenseOfflineTokenAPI.parseInstanceId(
              body["instanceId"],
            );

          await EnterpriseLicensePageAPI.assertMaySelfServeInstance({
            licenseId: opened.license.id!,
            instanceId,
          });

          const issued: OfflineLicenseTokenResponse =
            await EnterpriseLicenseOfflineTokenAPI.issueToken({
              licenseId: opened.license.id!.toString(),
              instanceId,
              environment: body["environment"],
            });

          await LicenseActivity.record({
            licenseId: opened.license.id!,
            activityType: EnterpriseLicenseActivityType.OfflineTokenIssued,
            actorEmail: opened.email,
            instanceId: issued.instanceId,
            licenseExpiresAt: opened.license.expiresAt,
          });

          return Response.sendJsonObjectResponse(req, res, {
            token: issued.token,
            instanceId: issued.instanceId,
            expiresAt: issued.expiresAt,
            ...(issued.environment ? { environment: issued.environment } : {}),
          });
        } catch (err) {
          next(err);
        }
      },
    );

    router.post(
      "/enterprise-license-page/request-link",
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          res.setHeader("Cache-Control", NO_STORE);

          if (!IsBillingEnabled) {
            throw new BadDataException(
              "Enterprise licenses are issued only by OneUptime Cloud.",
            );
          }

          const body: JSONObject = (req.body as JSONObject | undefined) || {};

          await CaptchaUtil.verifyCaptcha({
            token: body["captchaToken"] as string | undefined,
            remoteIp: getClientIp(req) || null,
          });

          const email: string = EnterpriseLicensePageAPI.parseEmail(
            body["email"],
          );

          await PublicMessageRateLimit.assertMaySend({
            req: req,
            kind: PublicMessageKind.EnterpriseLicensePageLink,
            contacts: [PublicMessageRateLimit.forEmail(new Email(email))],
          });

          /*
           * The same answer for every address, before anything is looked
           * up: whether the address is a contact of a license, and of
           * which, is not the caller's to learn, by the answer or by how
           * long it takes.
           */
          EnterpriseLicensePageAPI.sendRequestedLinksInBackground({
            email,
            origin: RequestOriginUtil.fromRequest(req),
          });

          return Response.sendEmptySuccessResponse(req, res);
        } catch (err) {
          PublicMessageRateLimit.setRetryAfterFor(res, err);
          next(err);
        }
      },
    );
  }

  public getRouter(): ExpressRouter {
    return this.router;
  }

  // The license a request's token opens, or the 404 every other token gets.
  public static async openFromRequest(
    req: ExpressRequest,
  ): Promise<OpenedLicensePage> {
    if (!IsBillingEnabled) {
      throw new NotFoundException(LINK_DOES_NOT_WORK_MESSAGE);
    }

    const opened: OpenedLicensePage | null = await LicensePageLinks.open({
      token: (req.body as JSONObject | undefined)?.["token"],
    });

    if (!opened) {
      throw new NotFoundException(LINK_DOES_NOT_WORK_MESSAGE);
    }

    return opened;
  }

  public static parseEmail(value: unknown): string {
    const email: string =
      typeof value === "string" ? value.trim().toLowerCase() : "";

    if (!email || !Email.isValid(email)) {
      throw new BadDataException(PUBLIC_MESSAGE_ONE_EMAIL_ADDRESS_MESSAGE);
    }

    return email;
  }

  public static parseKeyAction(value: unknown): EnterpriseLicenseKeyAction {
    if (
      typeof value === "string" &&
      (Object.values(EnterpriseLicenseKeyAction) as Array<string>).includes(
        value,
      )
    ) {
      return value as EnterpriseLicenseKeyAction;
    }

    return EnterpriseLicenseKeyAction.Show;
  }

  // What the page shows of the license it opened.
  public static async getDetails(
    opened: OpenedLicensePage,
    now: Date = OneUptimeDate.getCurrentDate(),
  ): Promise<EnterpriseLicensePageDetails> {
    const license: EnterpriseLicense = opened.license;

    const instances: Array<EnterpriseLicenseInstance> =
      await EnterpriseLicenseInstanceService.findBy({
        query: {
          enterpriseLicenseId: license.id!,
        },
        select: {
          _id: true,
          createdAt: true,
          host: true,
          oneuptimeVersion: true,
          userCount: true,
          userEmailHashes: true,
          lastReportedAt: true,
        },
        sort: {
          lastReportedAt: SortOrder.Descending,
        },
        skip: 0,
        limit: LIMIT_MAX,
        props: {
          isRoot: true,
        },
      });

    const userCount: number | null =
      EnterpriseLicenseUsageUtil.getEffectiveUserCount({
        instances,
        storedUserCount: license.currentUserCount,
        storedUserCountUpdatedAt: license.userCountUpdatedAt,
        storedUserCountSource: license.userCountSource,
        legacyUserCount: license.legacyUserCount,
        legacyUserCountUpdatedAt: license.legacyUserCountUpdatedAt,
        now,
      });

    const offlineInstallations: Array<EnterpriseLicensePageOfflineInstallation> =
      await EnterpriseLicensePageAPI.getOfflineInstallations(license.id!);

    const expiresAt: Date = license.expiresAt!;

    return {
      companyName: license.companyName || "",
      maskedLicenseKey: EnterpriseLicenseUsageUtil.maskLicenseKey(
        license.licenseKey || "",
      ),
      expiresAt: expiresAt.toISOString(),
      graceEndsAt: new Date(
        expiresAt.getTime() +
          ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS * 24 * 60 * 60 * 1000,
      ).toISOString(),
      isEvaluation: Boolean(license.isEvaluationLicense),
      canBeWhiteLabelled: Boolean(license.canBeWhiteLabelled),
      userLimit:
        typeof license.userLimit === "number" && license.userLimit > 0
          ? license.userLimit
          : null,
      userCount,
      installations: instances.map(
        (
          instance: EnterpriseLicenseInstance,
        ): EnterpriseLicensePageInstallation => {
          return {
            host: instance.host || null,
            version: instance.oneuptimeVersion || null,
            userCount:
              typeof instance.userCount === "number"
                ? instance.userCount
                : null,
            lastReportedAt: instance.lastReportedAt
              ? OneUptimeDate.fromString(instance.lastReportedAt).toISOString()
              : null,
          };
        },
      ),
      canIssueOfflineTokens:
        LicenseSigner.isEdDsaEnabled() &&
        Boolean(LicenseSigner.getState().kid),
      offlineInstallations,
      offlineInstallationsLeft: Math.max(
        0,
        MAX_SELF_SERVED_OFFLINE_INSTALLATIONS - offlineInstallations.length,
      ),
      viewerEmail: opened.email,
      linkExpiresAt: opened.link.expiresAt!.toISOString(),
    };
  }

  /*
   * The installations offline tokens were issued for - on the page or by
   * OneUptime - newest first, each once.
   */
  public static async getOfflineInstallations(
    licenseId: ObjectID,
  ): Promise<Array<EnterpriseLicensePageOfflineInstallation>> {
    const issued: Array<EnterpriseLicenseActivity> =
      await EnterpriseLicenseActivityService.findBy({
        query: {
          enterpriseLicenseId: licenseId,
          activityType: EnterpriseLicenseActivityType.OfflineTokenIssued,
          instanceId: QueryHelper.notNull(),
        },
        select: {
          _id: true,
          instanceId: true,
          createdAt: true,
        },
        sort: {
          createdAt: SortOrder.Descending,
        },
        skip: 0,
        limit: LIMIT_MAX,
        props: {
          isRoot: true,
        },
      });

    const installations: Array<EnterpriseLicensePageOfflineInstallation> = [];

    for (const activity of issued) {
      if (
        !activity.instanceId ||
        installations.some(
          (installation: EnterpriseLicensePageOfflineInstallation) => {
            return installation.instanceId === activity.instanceId;
          },
        )
      ) {
        continue;
      }

      installations.push({
        instanceId: activity.instanceId,
        lastIssuedAt: activity.createdAt
          ? OneUptimeDate.fromString(activity.createdAt).toISOString()
          : "",
      });
    }

    return installations;
  }

  /*
   * A token for an installation that had one before, or for one more while
   * the license has room: past that, OneUptime issues them.
   */
  public static async assertMaySelfServeInstance(data: {
    licenseId: ObjectID;
    instanceId: string;
  }): Promise<void> {
    const installations: Array<EnterpriseLicensePageOfflineInstallation> =
      await EnterpriseLicensePageAPI.getOfflineInstallations(data.licenseId);

    const isKnown: boolean = installations.some(
      (installation: EnterpriseLicensePageOfflineInstallation): boolean => {
        return installation.instanceId === data.instanceId;
      },
    );

    if (
      !isKnown &&
      installations.length >= MAX_SELF_SERVED_OFFLINE_INSTALLATIONS
    ) {
      throw new BadDataException(
        `This license has offline license tokens for ${installations.length} installations already. To add another installation, write to sales@oneuptime.com.`,
      );
    }
  }

  /*
   * After the answer: each license the address is a contact of is sent a
   * link of its own. Nothing is sent to an address that is not. Nothing is
   * looked up until the answer has gone (the next turn of the event loop).
   */
  public static sendRequestedLinksInBackground(data: {
    email: string;
    origin: RequestOrigin;
  }): void {
    setImmediate(() => {
      EnterpriseLicensePageAPI.sendRequestedLinks(data).catch(
        (err: unknown) => {
          logger.error(
            `Enterprise license server: could not send the license page links asked for: ${err instanceof Error ? err.message : String(err)}`,
          );
        },
      );
    });
  }

  public static async sendRequestedLinks(data: {
    email: string;
    origin?: RequestOrigin | undefined;
  }): Promise<number> {
    const licenses: Array<EnterpriseLicense> =
      await EnterpriseLicensePageAPI.findLicensesOfContact(data.email);

    for (const license of licenses) {
      await LicenseCustomerEmails.sendPageLink({
        license,
        email: data.email,
        origin: data.origin,
      });
    }

    return licenses.length;
  }

  // The licenses an address is a contact of: their email, or one of the others.
  public static async findLicensesOfContact(
    email: string,
  ): Promise<Array<EnterpriseLicense>> {
    const byEmail: Array<EnterpriseLicense> =
      await EnterpriseLicenseService.findBy({
        query: {
          email: new Email(email),
        },
        select: LICENSE_EMAIL_SELECT,
        skip: 0,
        limit: 20,
        props: {
          isRoot: true,
        },
      });

    const byOtherContacts: Array<EnterpriseLicense> =
      await EnterpriseLicenseService.findBy({
        query: {
          otherContactEmails: QueryHelper.search(email),
        },
        select: LICENSE_EMAIL_SELECT,
        skip: 0,
        limit: 20,
        props: {
          isRoot: true,
        },
      });

    const licenses: Array<EnterpriseLicense> = [];

    for (const license of [...byEmail, ...byOtherContacts]) {
      if (
        !license.id ||
        !EnterpriseLicenseContacts.isContact(license, email) ||
        licenses.some((known: EnterpriseLicense): boolean => {
          return known.id!.toString() === license.id!.toString();
        })
      ) {
        continue;
      }

      licenses.push(license);
    }

    return licenses;
  }
}
