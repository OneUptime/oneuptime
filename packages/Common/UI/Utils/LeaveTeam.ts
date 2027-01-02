import { APP_API_URL } from "../Config";
import API from "./API/API";
import ModelAPI, { RequestOptions } from "./ModelAPI/ModelAPI";
import HTTPErrorResponse from "../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../Types/API/HTTPResponse";
import URL from "../../Types/API/URL";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import { TEAM_MEMBER_ROUTE } from "../../Types/Team/ResendInvitation";

/*
 * How somebody takes themselves off a team, and turns an invitation down
 * (POST /team-member/:id/leave). Deleting the membership instead takes a
 * permission in its project, which somebody who is only invited does not have.
 *
 * Of an invitation, the server turns down every one to its project that waits,
 * as accepting one accepts them all: ask once for a project, not once for each.
 *
 * Throws what the server answered when it refused.
 */
export const leaveTeam: (data: {
  teamMemberId: ObjectID;
  requestOptions?: RequestOptions | undefined;
}) => Promise<void> = async (data: {
  teamMemberId: ObjectID;
  requestOptions?: RequestOptions | undefined;
}): Promise<void> => {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(
        `${TEAM_MEMBER_ROUTE}/${data.teamMemberId.toString()}/leave`,
      ),
      data: {},
      headers: ModelAPI.getCommonHeaders(data.requestOptions),
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }
};
