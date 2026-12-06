import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import SlackAPI from "../../../Server/API/SlackAPI";
import WorkspaceAppOutcomes from "../../../Server/Utils/Workspace/WorkspaceAppOutcomes";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";

/*
 * WHAT A SLACK TOKEN EXCHANGE SAYS OF THE SERVER'S OWN SLACK APP (#12944).
 *
 * A project connecting Slack, and a person signing in with it, exchange a
 * code for a token with SLACK_APP_CLIENT_ID and SLACK_APP_CLIENT_SECRET.
 * Slack refusing those two - invalid_client_id, bad_client_secret - is the
 * app's problem, every project's, and OneUptime Health says so; any other
 * refusal is this person's (a code used twice, a wrong redirect) and says
 * nothing of the app. The person is refused as before either way.
 */

type TokenResponseBodyReader = (
  response: HTTPErrorResponse | HTTPResponse<JSONObject>,
) => JSONObject;

const getTokenResponseBody: TokenResponseBodyReader = (
  response: HTTPErrorResponse | HTTPResponse<JSONObject>,
): JSONObject => {
  return (
    SlackAPI as unknown as { getTokenResponseBody: TokenResponseBodyReader }
  ).getTokenResponseBody(response);
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a Slack token exchange", () => {
  test("Slack taking the app's client ID and secret is told as exchanged", () => {
    const slackExchange: SpyInstance<
      typeof WorkspaceAppOutcomes.slackExchange
    > = jest
      .spyOn(WorkspaceAppOutcomes, "slackExchange")
      .mockResolvedValue(undefined);

    expect(
      getTokenResponseBody(
        new HTTPResponse<JSONObject>(200, { ok: true, team: {} }, {}),
      ),
    ).toEqual({ ok: true, team: {} });
    expect(slackExchange.mock.calls).toEqual([[{ isExchanged: true }]]);
  });

  test.each(["invalid_client_id", "bad_client_secret"])(
    "Slack refusing the app's own credentials (%s) is told, and the person is refused as before",
    (error: string) => {
      const slackExchange: SpyInstance<
        typeof WorkspaceAppOutcomes.slackExchange
      > = jest
        .spyOn(WorkspaceAppOutcomes, "slackExchange")
        .mockResolvedValue(undefined);

      expect(() => {
        return getTokenResponseBody(
          new HTTPResponse<JSONObject>(200, { ok: false, error: error }, {}),
        );
      }).toThrow(`Slack refused the token request: ${error}.`);
      expect(slackExchange.mock.calls).toEqual([
        [{ isExchanged: false, error: error }],
      ]);
    },
  );

  test.each(["invalid_code", "bad_redirect_uri", "code_already_used"])(
    "a refusal of this person's exchange (%s) says nothing of the app",
    (error: string) => {
      const slackExchange: SpyInstance<
        typeof WorkspaceAppOutcomes.slackExchange
      > = jest
        .spyOn(WorkspaceAppOutcomes, "slackExchange")
        .mockResolvedValue(undefined);

      expect(() => {
        return getTokenResponseBody(
          new HTTPResponse<JSONObject>(200, { ok: false, error: error }, {}),
        );
      }).toThrow();
      expect(slackExchange).not.toHaveBeenCalled();
    },
  );

  test("an HTTP error from Slack says nothing of the app", () => {
    const slackExchange: SpyInstance<
      typeof WorkspaceAppOutcomes.slackExchange
    > = jest
      .spyOn(WorkspaceAppOutcomes, "slackExchange")
      .mockResolvedValue(undefined);

    expect(() => {
      return getTokenResponseBody(new HTTPErrorResponse(502, {}, {}));
    }).toThrow("Slack answered the token request with HTTP 502.");
    expect(slackExchange).not.toHaveBeenCalled();
  });
});
