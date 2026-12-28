import SecurityWatchlist from "Common/Models/DatabaseModels/SecurityWatchlist";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import {
  SECURITY_WATCHLIST_READERS_PATH,
  SecurityWatchlistReadersByKey,
  readSecurityWatchlistReadersAnswer,
} from "Common/Types/SecurityEvent/SecurityWatchlistReaders";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

/*
 * WHAT READS EACH OF THE PROJECT'S WATCHLISTS, ASKED OF THE SERVER (#12433).
 *
 * The Watchlists pages read every detection rule with its YAML, every
 * Security Events monitor with its steps and every hunt with its search to
 * find the few that read a list. They ask the server now (POST
 * /security-watchlist/readers, SecurityWatchlistReaders), which answers
 * each list's readers by its name key, among the records the reader may
 * read.
 */
export default class SecurityWatchlistReadersApi {
  public static async read(): Promise<SecurityWatchlistReadersByKey> {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: URL.fromString(APP_API_URL.toString())
          .addRoute(new SecurityWatchlist().getCrudApiPath()!)
          .addRoute(SECURITY_WATCHLIST_READERS_PATH),
        data: {},
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    return readSecurityWatchlistReadersAnswer(response.data);
  }
}
