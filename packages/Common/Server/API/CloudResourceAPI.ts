import CloudResource from "../../Models/DatabaseModels/CloudResource";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import {
  APP_PLATFORMS_SUMMARY_ROUTE,
  AppPlatformsSummary,
  AppPlatformsSummaryWindows,
  appPlatformsSummaryToJSON,
  readAppPlatformsSummaryWindows,
} from "../../Types/Cloud/AppPlatformsSummary";
import UserMiddleware from "../Middleware/UserAuthorization";
import CloudResourceService, {
  Service as CloudResourceServiceType,
} from "../Services/CloudResourceService";
import AppPlatformsSummaryReader from "../Utils/AppPlatforms/AppPlatformsSummary";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import BaseAPI from "./BaseAPI";
import CommonAPI from "./CommonAPI";

/*
 * Cloud resources - App Platforms' environments and the resources Cloud
 * discovers: the CRUD routes, and
 *
 *   POST /cloud-resource/app-platforms-summary
 *     { liveWindowMinutes?, deploysWindowHours? }
 *     App Platforms at a glance (#12437): the environments, by whether
 *     they report and by cloud, the instances live now, the environments'
 *     apps and how many run, and the deploys of the window - what the
 *     strip on App Platforms' Overview draws, in one request where it
 *     asked eleven. Counted as the caller may read each table
 *     (AppPlatformsSummaryReader), so a script, the CLI or an AI agent
 *     reads what the person or key it acts for would.
 */
export default class CloudResourceAPI extends BaseAPI<
  CloudResource,
  CloudResourceServiceType
> {
  public constructor() {
    super(CloudResource, CloudResourceService);

    const path: string = new this.entityType().getCrudApiPath()!.toString();

    this.router.post(
      `${path}${APP_PLATFORMS_SUMMARY_ROUTE}`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.readAppPlatformsSummary(req, res);
        } catch (err) {
          next(err);
        }
      },
    );
  }

  private async readAppPlatformsSummary(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    // The windows first: a request that names one wrongly is refused at once.
    const windows: AppPlatformsSummaryWindows = readAppPlatformsSummaryWindows(
      req.body,
    );

    const props: DatabaseCommonInteractionProps =
      await CommonAPI.getDatabaseCommonInteractionProps(req);

    // A project's summary: without one, say so rather than "no permission".
    CommonAPI.assertTenantScoped(props);

    const summary: AppPlatformsSummary = await AppPlatformsSummaryReader.read({
      props,
      windows,
    });

    return Response.sendJsonObjectResponse(
      req,
      res,
      appPlatformsSummaryToJSON(summary),
    );
  }
}
