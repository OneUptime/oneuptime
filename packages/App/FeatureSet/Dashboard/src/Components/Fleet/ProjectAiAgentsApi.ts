import {
  ProjectAiAgent,
  ProjectAiAgentsRequest,
  ProjectAiAgentsResponse,
  RESOURCE_AI_ACCESS_AGENTS_PATH,
} from "Common/Types/AI/ResourceAiAccessApi";
import AnswerReader from "Common/Types/API/AnswerReader";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

/*
 * Every AI agent of the project whose resource the reader may read (#22235).
 * Their tables have no list of their own: the server looks each agent's
 * resource up, and answers in parts.
 */
export async function fetchProjectAiAgents(): Promise<Array<ProjectAiAgent>> {
  const agents: Array<ProjectAiAgent> = [];
  let request: ProjectAiAgentsRequest | null = {};

  while (request) {
    const part: ProjectAiAgentsResponse = await fetchPart(request);
    agents.push(...part.agents);
    request = part.nextCursor ? { cursor: part.nextCursor } : null;
  }

  return agents;
}

async function fetchPart(
  request: ProjectAiAgentsRequest,
): Promise<ProjectAiAgentsResponse> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromURL(APP_API_URL).addRoute(RESOURCE_AI_ACCESS_AGENTS_PATH),
      data: { ...request },
      headers: ModelAPI.getCommonHeaders(),
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  return AnswerReader.read(response, (): ProjectAiAgentsResponse => {
    const part: ProjectAiAgentsResponse =
      response.data as unknown as ProjectAiAgentsResponse;

    if (!Array.isArray(part.agents)) {
      throw new Error("The answer held no list of AI agents.");
    }

    return part;
  });
}
