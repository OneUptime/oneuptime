import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import { readMasterAdminUserId } from "Common/Server/Middleware/MasterAdminUser";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import RaisedLogLevelAudit from "Common/Server/Utils/RaisedLogLevelAudit";
import RaisedLogLevelStore from "Common/Server/Utils/RaisedLogLevelStore";
import Response from "Common/Server/Utils/Response";
import { RaisedLogLevel } from "Common/Types/AdminDashboard/RaisedLogLevel";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * RAISE ONE KIND OF SERVICE'S LOG LEVEL FOR A WHILE (#12835): OneUptime
 * Health > Diagnostic Logs, for master admins signed in, never the master
 * API key - DEBUG lines are sensitive.
 *
 *   GET  /api/admin/log-level       the raises that hold now
 *   POST /api/admin/log-level       { service, level, minutes }: raise one
 *   POST /api/admin/log-level/end   { service }: end its raise now
 *
 * Every raise, and every raise ended early, is recorded in OneUptime Health
 * > Instance Logs and in the server's log (RaisedLogLevelAudit), and so is
 * every raise that ran out, by the app process that saw it go.
 */

const router: ExpressRouter = Express.getRouter();

const userIdOf: (req: ExpressRequest) => string | null = (
  req: ExpressRequest,
): string | null => {
  const userId: ObjectID | undefined = readMasterAdminUserId(req);

  return userId ? userId.toString() : null;
};

/*
 * Record what was done in Instance Logs. The server's log says it first,
 * whatever LOG_LEVEL is; when Postgres cannot take the entry - the time a
 * raised level is most wanted - the raise or its end holds all the same.
 */
const recordInInstanceLogs: (
  what: string,
  recording: () => Promise<void>,
) => Promise<void> = async (
  what: string,
  recording: () => Promise<void>,
): Promise<void> => {
  try {
    await recording();
  } catch (err) {
    logger.error(
      `Could not record in OneUptime Health > Instance Logs that ${what}: the server's log above says so.`,
    );
    logger.error(err);
  }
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
      const raises: Array<RaisedLogLevel> = await RaisedLogLevelStore.readAll();

      return Response.sendJsonObjectResponse(req, res, {
        raises: raises as unknown as JSONArray,
      });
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
      const raise: RaisedLogLevel = await RaisedLogLevelStore.raise({
        service: body["service"],
        level: body["level"],
        minutes: body["minutes"],
        raisedByUserId: userIdOf(req),
      });

      await recordInInstanceLogs(
        `the log level of the ${raise.service} was raised`,
        (): Promise<void> => {
          return RaisedLogLevelAudit.recordRaised(raise);
        },
      );

      return Response.sendJsonObjectResponse(req, res, {
        raise: raise as unknown as JSONObject,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/end",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const body: JSONObject = (req.body || {}) as JSONObject;
      const ended: RaisedLogLevel | null = await RaisedLogLevelStore.end(
        body["service"],
      );

      if (ended) {
        await recordInInstanceLogs(
          `the raised log level of the ${ended.service} was ended`,
          (): Promise<void> => {
            return RaisedLogLevelAudit.recordEnded({
              raise: ended,
              endedByUserId: userIdOf(req),
            });
          },
        );
      }

      return Response.sendJsonObjectResponse(req, res, {
        ended: ended as unknown as JSONObject,
      });
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
