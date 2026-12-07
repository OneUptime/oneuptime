import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import CommonAPI from "Common/Server/API/CommonAPI";
import EnterpriseEdition from "Common/Server/Enterprise/EnterpriseEdition";
import EnterpriseFeature from "Common/Server/Enterprise/EnterpriseFeature";
import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import UserMiddleware from "Common/Server/Middleware/UserAuthorization";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import Response from "Common/Server/Utils/Response";
import { SERVER_CHANNEL_SETUP_SELECT } from "Common/Server/Utils/ServerSending/ServerChannelSetup";
import ServerSendingStatus from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import ProductBrandingUtil from "Common/Types/Branding/ProductBranding";
import BadDataException from "Common/Types/Exception/BadDataException";
import {
  HELP_AND_SUPPORT_LINKS_ITEMS,
  HELP_AND_SUPPORT_LINKS_ROUTE,
  HELP_AND_SUPPORT_SETTINGS_ROUTE,
  HelpAndSupportSettings,
  HelpItemChange,
  readHelpAndSupportSettings,
  readHelpItemChange,
  toHelpAndSupportJSON,
} from "Common/Types/HelpAndSupport/HelpAndSupport";
import {
  HelpAndSupportAnswer,
  toHelpAndSupportAnswerJSON,
} from "Common/Types/HelpAndSupport/HelpAndSupportAnswer";
import { readSeededItems } from "Common/Types/HelpAndSupport/HelpAndSupportSeed";
import ObjectID from "Common/Types/ObjectID";
import helpAndSupportProvider from "../HelpAndSupportProvider";
import helpAndSupportSeeding from "../HelpAndSupportSeeding";

/*
 * Enterprise Help and Support routes, mounted under "/api":
 *
 *   GET  /global-config/help-and-support/links   signed-in users: custom chat
 *                                                and mobile app links (or {}
 *                                                while the license is lapsed)
 *   GET  /global-config/help-and-support         master admins / master API
 *                                                key: stored settings for the
 *                                                Admin Dashboard page (always
 *                                                readable so admins see what
 *                                                is stored when read-only)
 *   POST /global-config/help-and-support         master admins: change one
 *                                                setting (402 unless the
 *                                                Enterprise license covers
 *                                                EnterpriseFeature.HelpAndSupport)
 *
 * A router of routes only, no router.use() (see EnterpriseArea).
 */

export interface HelpAndSupportRouterDependencies {
  isFeatureActive: () => boolean;
  assertFeatureAvailable: () => Promise<void>;
  getSettings: () => Promise<HelpAndSupportSettings>;
  save: (change: HelpItemChange) => Promise<HelpAndSupportSettings>;
  getAnswer: () => Promise<HelpAndSupportAnswer>;
}

/*
 * What Admin Dashboard > Settings > Help and Support is told: the settings as
 * they are stored, read fresh, and what its defaults and its choices do on
 * this server.
 */
export const getHelpAndSupportAnswer: () => Promise<HelpAndSupportAnswer> =
  async (): Promise<HelpAndSupportAnswer> => {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        helpAndSupport: true,
        adminNotificationEmail: true,
        // Whether the server can send email: read, never sent on.
        ...SERVER_CHANNEL_SETUP_SELECT,
        serverSendingHealth: true,
      },
      props: {
        isRoot: true,
      },
    });

    return {
      settings: readHelpAndSupportSettings(config?.helpAndSupport),
      isOneUptimeCloud: IsBillingEnabled,
      adminNotificationEmail: config?.adminNotificationEmail
        ? config.adminNotificationEmail.toString()
        : null,
      canSendEmail: ServerSendingStatus.canSendEmailPubliclyFrom(config),
      isProductRenamed: ProductBrandingUtil.isRenamed(
        EnterpriseEdition.getProductBranding(),
      ),
      // What came from the server's configuration, and what it set that was refused (#10938).
      seededItems: readSeededItems(config?.helpAndSupport),
      seedProblems: helpAndSupportSeeding.getProblems(),
    };
  };

const getDefaultDependencies: () => HelpAndSupportRouterDependencies =
  (): HelpAndSupportRouterDependencies => {
    return {
      isFeatureActive: (): boolean => {
        return EnterpriseEdition.isFeatureActive(
          EnterpriseFeature.HelpAndSupport,
        );
      },
      assertFeatureAvailable: async (): Promise<void> => {
        await EnterpriseEdition.assertFeatureAvailable(
          EnterpriseFeature.HelpAndSupport,
        );
      },
      getSettings: (): Promise<HelpAndSupportSettings> => {
        return helpAndSupportProvider.getSettings();
      },
      save: (change: HelpItemChange): Promise<HelpAndSupportSettings> => {
        return helpAndSupportProvider.save(change);
      },
      getAnswer: (): Promise<HelpAndSupportAnswer> => {
        return getHelpAndSupportAnswer();
      },
    };
  };

export const createHelpAndSupportRouter: (
  dependencies?: Partial<HelpAndSupportRouterDependencies>,
) => ExpressRouter = (
  dependencies?: Partial<HelpAndSupportRouterDependencies>,
): ExpressRouter => {
  const deps: HelpAndSupportRouterDependencies = {
    ...getDefaultDependencies(),
    ...(dependencies || {}),
  };

  const router: ExpressRouter = Express.getRouter();

  /*
   * GET /global-config/help-and-support/links - where this server sends its
   * people for help, as a signed-in person sees it (Types/HelpAndSupport,
   * #10864-#10866): each place's choice, and the link or address of the
   * server's own. env.js carries every choice, but holds back a chat link -
   * often an invitation into the server's own workspace - and the mobile
   * app's page: anybody can read env.js, and only signed-in people read this.
   * A signed-in person, never an API key. Answers {} when the Enterprise
   * license is lapsed so every link reverts to OneUptime's defaults.
   */
  router.get(
    HELP_AND_SUPPORT_LINKS_ROUTE,
    UserMiddleware.getUserMiddleware,
    async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
      try {
        CommonAPI.assertAuthenticatedUser(
          await CommonAPI.getDatabaseCommonInteractionProps(req),
          "Sign in to OneUptime as yourself to see where to get help.",
        );

        Response.setNoCacheHeaders(res);

        if (!deps.isFeatureActive()) {
          return Response.sendJsonObjectResponse(req, res, {});
        }

        return Response.sendJsonObjectResponse(
          req,
          res,
          toHelpAndSupportJSON(
            await deps.getSettings(),
            HELP_AND_SUPPORT_LINKS_ITEMS,
          ),
        );
      } catch (err) {
        return next(err);
      }
    },
  );

  /*
   * GET /global-config/help-and-support - Admin Dashboard > Settings > Help
   * and Support (#10864-#10866): every place that offers help, on OneUptime's
   * default, the server's own address or link, or hidden, and what the page
   * needs to say what each default does (Types/HelpAndSupport/
   * HelpAndSupportAnswer). Read fresh, not from the copy pages are served
   * from. Master admins, or the server's master API key (read-only).
   */
  router.get(
    HELP_AND_SUPPORT_SETTINGS_ROUTE,
    MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware,
    async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
      try {
        Response.setNoCacheHeaders(res);

        return Response.sendJsonObjectResponse(
          req,
          res,
          toHelpAndSupportAnswerJSON(await deps.getAnswer()),
        );
      } catch (err) {
        return next(err);
      }
    },
  );

  /*
   * POST /global-config/help-and-support - a master admin changing one place
   * ({ item, choice, value }): back to OneUptime's default, to an address or
   * link of the server's own, to the server's own words, or hidden. Requires
   * an active Enterprise license covering EnterpriseFeature.HelpAndSupport.
   * Every value is checked here, whatever the page checked: links take https,
   * http and mailto only, an address must be one valid address, and the
   * sign-in screen's message is plain text (readHelpItemChange). Answers the
   * page as it now stands.
   */
  router.post(
    HELP_AND_SUPPORT_SETTINGS_ROUTE,
    MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
    async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
      try {
        await deps.assertFeatureAvailable();

        const change: HelpItemChange | string = readHelpItemChange(req.body);

        if (typeof change === "string") {
          throw new BadDataException(change);
        }

        await deps.save(change);

        logger.info(
          `A master admin set where this server sends people for help: ${change.item} is now ${change.setting.choice}.`,
        );

        Response.setNoCacheHeaders(res);

        return Response.sendJsonObjectResponse(
          req,
          res,
          toHelpAndSupportAnswerJSON(await deps.getAnswer()),
        );
      } catch (err) {
        return next(err);
      }
    },
  );

  return router;
};

export default createHelpAndSupportRouter;
