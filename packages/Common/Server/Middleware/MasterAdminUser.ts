import UserMiddleware from "./UserAuthorization";
import { ExpressRequest } from "../Utils/Express";
import JSONWebToken from "../Utils/JsonWebToken";
import JsonWebTokenPurpose from "../../Types/JsonWebTokenPurpose";
import ObjectID from "../../Types/ObjectID";

/*
 * The master admin a request comes from, for the audit line a master-admin
 * route writes, or undefined when it cannot be read. The master admin
 * middleware checks the session but does not put it on the request, so the
 * token is read again here. Only the audit uses it, so a failure to read it
 * never blocks the action.
 */
export const readMasterAdminUserId: (
  req: ExpressRequest,
) => ObjectID | undefined = (req: ExpressRequest): ObjectID | undefined => {
  try {
    const accessToken: string | undefined =
      UserMiddleware.getAccessTokenFromExpressRequest(req);

    if (!accessToken) {
      return undefined;
    }

    return JSONWebToken.decode(accessToken, JsonWebTokenPurpose.UserSession)
      .userId;
  } catch {
    return undefined;
  }
};
