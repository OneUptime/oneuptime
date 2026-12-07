import UserMiddleware from "../Middleware/UserAuthorization";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import ProjectServerImpactReader from "../Utils/ServerSending/ProjectServerImpactReader";
import CommonAPI from "./CommonAPI";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "../../Types/JSON";
import {
  PROJECT_SERVER_IMPACT_API_PATH,
  ProjectServerImpactAnswer,
  SERVER_IMPACT_AREAS,
} from "../../Types/ServerSending/ProjectServerImpact";

/*
 * GET /project-server-impact (Types/ServerSending/ProjectServerImpact,
 * #12798): whether this server is behind on storing telemetry, on sending
 * notifications, or on checking monitors, and since when - for the
 * Dashboard to say so in the pages it is about, while it lasts.
 *
 * A signed-in member of the project in the tenantid header, and nobody
 * else. Three answers and nothing more: never which datastore or queue,
 * what it said, or any setting - those are the server's admins' (OneUptime
 * Health, master admins only). The same for every project, read at most
 * every five seconds (ProjectServerImpactReader).
 *
 * A bare router, as ProjectCanSendAPI is: it reads no single model's CRUD
 * routes.
 */

const router: ExpressRouter = Express.getRouter();

router.get(
  PROJECT_SERVER_IMPACT_API_PATH,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      CommonAPI.assertAuthenticatedProjectMember(props);

      const answer: ProjectServerImpactAnswer =
        await ProjectServerImpactReader.read();

      Response.setNoCacheHeaders(res);

      // Each answer as it is named, and nothing else the reader may hold.
      const body: JSONObject = {};

      for (const area of SERVER_IMPACT_AREAS) {
        const since: string | null = answer[area]?.since || null;

        body[area] = since ? { since: since } : null;
      }

      return Response.sendJsonObjectResponse(req, res, body);
    } catch (err) {
      next(err);
    }
  },
);

export default router;
