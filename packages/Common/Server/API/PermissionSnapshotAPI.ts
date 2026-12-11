import UserMiddleware from "../Middleware/UserAuthorization";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
  OneUptimeRequest,
} from "../Utils/Express";
import Response from "../Utils/Response";
import PermissionSnapshots from "../Utils/UserPermission/PermissionSnapshots";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import { PERMISSION_SNAPSHOT_ROUTE } from "../../Types/PermissionSnapshot";

/*
 * GET /api/permission-snapshot (#13705): the signed-in person's permission
 * snapshots themselves - their global permissions, and their rows in the
 * project the request's tenantid names - with the hash of each.
 *
 * An answer's headers carry only the hash of a snapshot that is out of date
 * (UserMiddleware, PermissionSnapshots.setHashHeaders); the browser asks
 * here for the snapshot, and the mobile app too. The snapshots are the ones
 * getUserMiddleware read for this very request, serialized and hashed as
 * every answer's headers hash them, so the hash the browser keeps is the one
 * the server compares the next request's with.
 *
 * Only for a person signed in: an anonymous caller is asked to sign in again
 * (401, UserMiddleware.requireUserAuthentication) - the browser renews its
 * session on that - and an API key, which no browser keeps snapshots for,
 * is refused. A project the person is not in answers no project snapshot,
 * and one whose sign-in they have not completed is refused by
 * getUserMiddleware, as every request about it is. Never kept by a cache:
 * every answer under /api is sent no-store unless its route says otherwise
 * (NoStoreByDefault).
 */
export const NOT_A_PERSON_MESSAGE: string =
  "Permission snapshots are kept for people signed in to OneUptime, not for API keys.";

const router: ExpressRouter = Express.getRouter();

router.get(
  PERMISSION_SNAPSHOT_ROUTE,
  UserMiddleware.getUserMiddleware,
  UserMiddleware.requireUserAuthentication,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      if (!(req as OneUptimeRequest).userAuthorization?.userId) {
        throw new NotAuthorizedException(NOT_A_PERSON_MESSAGE);
      }

      Response.sendJsonObjectResponse(
        req,
        res,
        PermissionSnapshots.toAnswer(PermissionSnapshots.ofRequest(req)),
      );
    } catch (err) {
      next(err);
    }
  },
);

export default router;
