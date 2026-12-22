import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OnCallDutyPolicyTimeLog from "Common/Models/DatabaseModels/OnCallDutyPolicyTimeLog";
import User from "Common/Models/DatabaseModels/User";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  ON_CALL_TIME_BY_USER_PATH,
  OnCallTimeByUserEntryJSON,
  OnCallTimeByUserJSON,
  toOnCallTimeByUserRequestJSON,
} from "Common/Types/OnCallDutyPolicy/OnCallTimeByUser";
import { OnCallTimeRange } from "Common/Types/OnCallDutyPolicy/OnCallTimeInRange";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

// A person's row of User On-Call Time.
export interface OnCallTimeOfUser {
  user: User;
  minutes: number;
}

/*
 * USER ON-CALL TIME, ASKED OF THE SERVER (#12444).
 *
 * The report read every on-call time log of its range itself - each joined
 * to its person, 10,000 a page, twice as it opened - to add up one row a
 * person. It sends the range to POST
 * /on-call-duty-policy-time-log/minutes-by-user now, and gets each person
 * and their minutes back (see Common/Types/OnCallDutyPolicy/OnCallTimeByUser).
 * This file imports no React.
 */
export default class OnCallTimeByUserApi {
  // Each person with a log the reader can read, in the order the report lists them.
  public static async fetchMinutesByUser(data: {
    projectId: ObjectID;
    range: OnCallTimeRange;
  }): Promise<Array<OnCallTimeOfUser>> {
    /*
     * A custom route, so the tenantid header is added here: the route reads
     * the project from it - the report's own, as its read named it.
     */
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: URL.fromString(APP_API_URL.toString())
          .addRoute(new OnCallDutyPolicyTimeLog().getCrudApiPath()!)
          .addRoute(ON_CALL_TIME_BY_USER_PATH),
        data: toOnCallTimeByUserRequestJSON(
          data.range,
        ) as unknown as JSONObject,
        headers: {
          ...ModelAPI.getCommonHeaders(),
          tenantid: data.projectId.toString(),
        },
      });

    // API.post can resolve with an error response as well as throw one.
    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    const answer: OnCallTimeByUserJSON =
      response.data as unknown as OnCallTimeByUserJSON;

    return (answer.users || []).map(
      (entry: OnCallTimeByUserEntryJSON): OnCallTimeOfUser => {
        return {
          user: BaseModel.fromJSONObject<User>(entry.user, User),
          minutes: entry.minutes,
        };
      },
    );
  }
}
