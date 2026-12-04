import UserMiddleware from "../Middleware/UserAuthorization";
import OnCallDutyPolicyTimeLogService, {
  Service as OnCallDutyPolicyTimeLogServiceType,
} from "../Services/OnCallDutyPolicyTimeLogService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import OnCallTimeByUserQuery from "../Utils/OnCall/OnCallTimeByUserQuery";
import Response from "../Utils/Response";
import BaseAPI from "./BaseAPI";
import CommonAPI from "./CommonAPI";
import OnCallDutyPolicyTimeLog from "../../Models/DatabaseModels/OnCallDutyPolicyTimeLog";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import {
  ON_CALL_TIME_BY_USER_PATH,
  OnCallTimeByUserJSON,
  readOnCallTimeByUserRequest,
} from "../../Types/OnCallDutyPolicy/OnCallTimeByUser";
import { OnCallTimeRange } from "../../Types/OnCallDutyPolicy/OnCallTimeInRange";

/*
 * The on-call time log API: its table's routes, and
 *
 *   POST /on-call-duty-policy-time-log/minutes-by-user
 *
 * User On-Call Time (On-Call → Reports): each person's whole minutes on
 * call in the range the body names, one entry a person (#12444; see
 * Types/OnCallDutyPolicy/OnCallTimeByUser). The page read every log of the
 * range itself, each joined to its person, and added them up in the
 * browser; it asks here now, and gets a person's entry where it got their
 * every stint.
 *
 * For a member of the project who may read its on-call time logs, or a
 * server admin, as the page's read was. The logs are read with the
 * caller's own props (OnCallTimeByUserQuery), so a log the caller could
 * not list - a policy an Owned-scoped reader does not own - counts for
 * nothing, and a person with no log the caller can read is not in the
 * answer. It only reads, so a project with On-Call switched off is
 * answered as its logs' reads are.
 */
export default class OnCallDutyPolicyTimeLogAPI extends BaseAPI<
  OnCallDutyPolicyTimeLog,
  OnCallDutyPolicyTimeLogServiceType
> {
  public constructor() {
    super(OnCallDutyPolicyTimeLog, OnCallDutyPolicyTimeLogService);

    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}${ON_CALL_TIME_BY_USER_PATH}`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID =
            props.isMasterAdmin && props.tenantId
              ? props.tenantId
              : CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertCanReadTable({
            modelType: OnCallDutyPolicyTimeLog,
            props,
            errorMessage:
              "You do not have permission to read this project's on-call time logs.",
          });

          const range: OnCallTimeRange = readOnCallTimeByUserRequest(req.body);

          const answer: OnCallTimeByUserJSON =
            await OnCallTimeByUserQuery.getMinutesByUser({
              projectId,
              range,
              props,
            });

          // A stint still going on adds a minute every minute.
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(
            req,
            res,
            answer as unknown as JSONObject,
          );
        } catch (e) {
          next(e);
        }
      },
    );
  }
}
