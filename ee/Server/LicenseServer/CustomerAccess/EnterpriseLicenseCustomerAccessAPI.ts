import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import EnterpriseLicenseService from "Common/Server/Services/EnterpriseLicenseService";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import Response from "Common/Server/Utils/Response";
import OneUptimeDate from "Common/Types/Date";
import EnterpriseLicenseEmailDelivery from "Common/Types/EnterpriseLicense/EnterpriseLicenseEmailDelivery";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import LicenseCustomerEmails, {
  LICENSE_EMAIL_SELECT,
  LicenseEmailKind,
  LicenseEmailResult,
} from "./LicenseCustomerEmails";
import LicensePageLinks from "./LicensePageLinks";

/*
 * WHAT ONEUPTIME'S MASTER ADMINS DO FOR A LICENSE'S CUSTOMER (#13779), from
 * the license's page in the Admin Dashboard:
 *
 *   POST /enterprise-license/:enterpriseLicenseId/send-license-email
 *     the license email, to every contact, now - each with a new link to
 *     the license page. Answers who it went to and how it went.
 *   POST /enterprise-license/:enterpriseLicenseId/revoke-page-links
 *     every link to the license page stops working: a contact who left, a
 *     link forwarded too far. Answers how many.
 *
 * Master admins only, OneUptime Cloud only (the LicenseServer area mounts
 * this router only when billing is enabled, and each handler checks again).
 * A plain router: routes only, no router.use() layers (see EnterpriseArea).
 */

export const SEND_LICENSE_EMAIL_ROUTE: string =
  "/enterprise-license/:enterpriseLicenseId/send-license-email";

export const REVOKE_PAGE_LINKS_ROUTE: string =
  "/enterprise-license/:enterpriseLicenseId/revoke-page-links";

// What a master admin reads for a license id that names no license.
export const LICENSE_NOT_FOUND_MESSAGE: string =
  "This Enterprise license was not found. It may have been deleted: open Enterprise Licenses to find the license again.";

export default class EnterpriseLicenseCustomerAccessAPI {
  public router: ExpressRouter;

  public constructor() {
    this.router = Express.getRouter();

    this.router.post(
      SEND_LICENSE_EMAIL_ROUTE,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const result: LicenseEmailResult =
            await EnterpriseLicenseCustomerAccessAPI.sendLicenseEmailNow(
              req.params["enterpriseLicenseId"],
            );

          return Response.sendJsonObjectResponse(req, res, {
            deliveryStatus: result.delivery,
            recipients: result.recipients,
          });
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.post(
      REVOKE_PAGE_LINKS_ROUTE,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const license: EnterpriseLicense =
            await EnterpriseLicenseCustomerAccessAPI.findLicense(
              req.params["enterpriseLicenseId"],
            );

          const revokedCount: number = await LicensePageLinks.revokeAll({
            licenseId: license.id!,
          });

          logger.info(
            `Enterprise license server: ${revokedCount} license page link(s) of license ${license.id!.toString()} revoked by a master admin.`,
          );

          return Response.sendJsonObjectResponse(req, res, { revokedCount });
        } catch (err) {
          next(err);
        }
      },
    );
  }

  public getRouter(): ExpressRouter {
    return this.router;
  }

  public static async findLicense(rawId: unknown): Promise<EnterpriseLicense> {
    if (!IsBillingEnabled) {
      throw new BadDataException(
        "Enterprise licenses are issued only by OneUptime Cloud.",
      );
    }

    const id: string = typeof rawId === "string" ? rawId.trim() : "";

    if (!ObjectID.isValidUUID(id)) {
      throw new BadDataException(LICENSE_NOT_FOUND_MESSAGE);
    }

    const license: EnterpriseLicense | null =
      await EnterpriseLicenseService.findOneById({
        id: new ObjectID(id),
        select: LICENSE_EMAIL_SELECT,
        props: {
          isRoot: true,
        },
      });

    if (!license) {
      throw new BadDataException(LICENSE_NOT_FOUND_MESSAGE);
    }

    return license;
  }

  /*
   * The license email, now, to every contact. The license is then no
   * longer waiting for its automatic one, and its customer knows its
   * expiry.
   */
  public static async sendLicenseEmailNow(
    rawId: unknown,
  ): Promise<LicenseEmailResult> {
    const license: EnterpriseLicense =
      await EnterpriseLicenseCustomerAccessAPI.findLicense(rawId);

    if (LicenseCustomerEmails.getContacts(license).length === 0) {
      throw new BadDataException(
        "This license has no contacts to email. Add the customer's email address to the license first.",
      );
    }

    const result: LicenseEmailResult =
      await LicenseCustomerEmails.sendLicenseEmail({
        license,
        kind: LicenseEmailKind.Ready,
        now: OneUptimeDate.getCurrentDate(),
      });

    // An email nobody was sent is not sent: the job may still try it.
    if (
      result.delivery === EnterpriseLicenseEmailDelivery.Sent ||
      result.delivery === EnterpriseLicenseEmailDelivery.PartlySent
    ) {
      await EnterpriseLicenseService.updateOneById({
        id: license.id!,
        data: {
          isLicenseEmailPending: false,
          customerNotifiedExpiresAt: license.expiresAt!,
        },
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });
    }

    return result;
  }
}
