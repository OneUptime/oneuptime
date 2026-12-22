import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import {
  CONFIGURATION_ROUTE,
  ConfigurationAnswer,
} from "Common/Types/Configuration/ConfigurationAnswer";
import { JSONObject } from "Common/Types/JSON";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { translateText } from "Common/UI/Utils/TranslateTemplate";

/*
 * Admin Dashboard > Settings > Configuration, over HTTP (#12880): GET
 * /api/admin/configuration (App/API/AdminConfiguration.ts). A refusal
 * throws, for the page to show the server's words.
 */
export const fetchConfiguration: () => Promise<ConfigurationAnswer> =
  async (): Promise<ConfigurationAnswer> => {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.fetch<JSONObject>({
        method: HTTPMethod.GET,
        url: URL.fromURL(APP_API_URL).addRoute(new Route(CONFIGURATION_ROUTE)),
      });

    if (response instanceof HTTPErrorResponse || !response.isSuccess()) {
      throw response;
    }

    const answer: ConfigurationAnswer =
      response.data as unknown as ConfigurationAnswer;

    if (!answer || !Array.isArray(answer.settings)) {
      throw new Error(
        translateText("The server did not answer with its settings.") as string,
      );
    }

    return answer;
  };
