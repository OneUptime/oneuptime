import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import { readMasterAdminUserId } from "Common/Server/Middleware/MasterAdminUser";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import SelfMonitoringSetup from "Common/Server/Utils/SelfMonitoring/SelfMonitoringSetup";
import SelfMonitoringStatusReader from "Common/Server/Utils/SelfMonitoring/SelfMonitoringStatusReader";
import SelfMonitoringWatcher from "Common/Server/Utils/SelfMonitoring/SelfMonitoringWatcher";
import BadDataException from "Common/Types/Exception/BadDataException";
import NotAuthorizedException from "Common/Types/Exception/NotAuthorizedException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { SelfMonitoringStatus } from "Common/Types/SelfMonitoring/SelfMonitoring";

/*
 * MONITOR THIS ONEUPTIME (#12833): Admin Dashboard > Settings, for master
 * admins signed in. Never the master API key: turning it on makes a project
 * whose owner is the person who did.
 *
 *   GET  /api/admin/self-monitoring   what it is now (SelfMonitoringStatus)
 *   POST /api/admin/self-monitoring   { enabled }: turn it on or off
 *
 * This process takes the change up at once; every other process within a
 * minute (SelfMonitoringWatcher, and the global probes' /alive).
 */

export const SELF_MONITORING_ENABLED_REQUIRED_MESSAGE: string =
  "Say whether to turn Monitor This OneUptime on or off: enabled, true or false.";

const router: ExpressRouter = Express.getRouter();

const send: (
  req: ExpressRequest,
  res: ExpressResponse,
  status: SelfMonitoringStatus,
) => void = (
  req: ExpressRequest,
  res: ExpressResponse,
  status: SelfMonitoringStatus,
): void => {
  return Response.sendJsonObjectResponse(
    req,
    res,
    status as unknown as JSONObject,
  );
};

router.get(
  "/",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return send(req, res, await SelfMonitoringStatusReader.read());
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const body: JSONObject = (req.body || {}) as JSONObject;
      const enabled: unknown = body["enabled"];

      if (typeof enabled !== "boolean") {
        throw new BadDataException(SELF_MONITORING_ENABLED_REQUIRED_MESSAGE);
      }

      const userId: ObjectID | undefined = readMasterAdminUserId(req);

      if (!userId) {
        throw new NotAuthorizedException(
          "Sign in as a master admin to turn Monitor This OneUptime on or off.",
        );
      }

      if (enabled) {
        await SelfMonitoringSetup.turnOn({ userId });
      } else {
        await SelfMonitoringSetup.turnOff({ userId });
      }

      // This process now; the others within a minute.
      await SelfMonitoringWatcher.readNow();

      return send(req, res, await SelfMonitoringStatusReader.read());
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
