import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

/*
 * ASKING EACH PROVIDER WHETHER IT STILL TAKES THE SERVER'S CREDENTIALS,
 * WITHOUT SENDING ANYTHING (#12949).
 *
 * Each provider's check is one read - Twilio's account, Telegram's getMe,
 * WhatsApp's phone number, SendGrid's scopes, Postmark's server, Resend's
 * domains, Mailgun's domain, Amazon SES's account - or, for a mail server,
 * a sign-in and no message. The providers are stood in for here: every
 * request is caught, so the tests see that each check reads and never
 * sends. Refused is only what refuses the credentials or the account, in
 * the provider's words, and never with the credentials in them; a
 * provider not reached, or a key that may only send, could not tell.
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      error: jest.fn(),
      warn: jest.fn(),
    },
    EXTERNAL_FAULT: {},
  };
});

import ServerCredentialsChecks, {
  SENDGRID_SCOPES_URL,
} from "../../FeatureSet/Notification/Utils/ServerCredentialsChecks";
import TwilioHttpClient from "../../FeatureSet/Notification/Utils/TwilioHttpClient";
import { TransporterPool } from "../../FeatureSet/Notification/Services/MailService";
import SMTPOAuthService from "../../FeatureSet/Notification/Services/SMTPOAuthService";
import {
  scrubSecretsFromMessage,
  scrubSecretsFromText,
} from "../../API/AdminHealthProbes";
import AwsDefaultCredentialChain, {
  AwsCredentialChainError,
} from "Common/Server/Utils/Aws/AwsDefaultCredentialChain";
import OutboundFetch from "Common/Server/Utils/OutboundFetch";
import URL from "Common/Types/API/URL";
import Email from "Common/Types/Email";
import AmazonSesAuthenticationType from "Common/Types/Email/AmazonSesAuthenticationType";
import EmailServer from "Common/Types/Email/EmailServer";
import MailgunRegion from "Common/Types/Email/MailgunRegion";
import MailTransportType from "Common/Types/Email/MailTransportType";
import OAuthProviderType from "Common/Types/Email/OAuthProviderType";
import SMTPAuthenticationType from "Common/Types/Email/SMTPAuthenticationType";
import {
  ServerCredentialsCheckOutcome,
  ServerCredentialsCheckResult,
} from "Common/Types/ServerSending/ServerCredentialsCheck";

interface CaughtRequest {
  method: string;
  url: string;
  headers: Record<string, string>;
  body: unknown;
}

// Every request a check made, as it made it.
let requests: Array<CaughtRequest> = [];

// The providers' HTTP APIs, answering every request with `answer`.
function answerEveryRequest(
  answer: (request: CaughtRequest) => Response | Promise<Response>,
): void {
  jest
    .spyOn(OutboundFetch, "fetch")
    .mockImplementation(
      async (
        url: string | globalThis.URL,
        init?: RequestInit | undefined,
      ): Promise<Response> => {
        const request: CaughtRequest = {
          method: String(init?.method || "GET"),
          url: String(url),
          headers: { ...((init?.headers || {}) as Record<string, string>) },
          body: init?.body,
        };

        requests.push(request);

        return await answer(request);
      },
    );
}

function json(
  status: number,
  body: unknown,
  headers: Record<string, string> = {},
): Response {
  return new Response(JSON.stringify(body), {
    status: status,
    headers: { "Content-Type": "application/json", ...headers },
  });
}

// Twilio's client, answering the account's read with `answer`.
function twilioAnswers(
  answer: () => Promise<{ statusCode: number; body: unknown }>,
): void {
  jest.spyOn(TwilioHttpClient, "create").mockReturnValue({
    request: async (options: Record<string, unknown>): Promise<unknown> => {
      requests.push({
        method: String(options["method"]),
        url: String(options["uri"]),
        headers: {
          username: String(options["username"]),
          password: String(options["password"]),
        },
        body: options["data"],
      });

      return { ...(await answer()), headers: {} };
    },
  } as unknown as ReturnType<typeof TwilioHttpClient.create>);
}

function expectOnlyReads(): void {
  expect(requests.length).toBeGreaterThan(0);

  for (const request of requests) {
    expect({ url: request.url, method: request.method.toUpperCase() }).toEqual({
      url: request.url,
      method: "GET",
    });
    expect(request.body).toBeUndefined();
  }
}

beforeEach(() => {
  requests = [];
});

afterEach(() => {
  jest.restoreAllMocks();
});

const ACCOUNT_SID: string = "AC11111111111111111111111111111111";
const AUTH_TOKEN: string = "revoked-auth-token-0123456789";

describe("Twilio: the account, read with its SID and auth token", () => {
  async function check(): Promise<ServerCredentialsCheckOutcome> {
    return await ServerCredentialsChecks.checkTwilio({
      accountSid: ACCOUNT_SID,
      authToken: AUTH_TOKEN,
    });
  }

  test("an active account: taken, read with one GET of the account and no message", async () => {
    twilioAnswers(async () => {
      return { statusCode: 200, body: { sid: ACCOUNT_SID, status: "active" } };
    });

    expect(await check()).toEqual({
      result: ServerCredentialsCheckResult.Accepted,
    });
    expect(requests).toEqual([
      {
        method: "get",
        url: `https://api.twilio.com/2010-04-01/Accounts/${ACCOUNT_SID}.json`,
        headers: { username: ACCOUNT_SID, password: AUTH_TOKEN },
        body: undefined,
      },
    ]);
  });

  test("a revoked auth token: refused, in the words the Notification Logs give 20003", async () => {
    twilioAnswers(async () => {
      return {
        statusCode: 401,
        body: {
          code: 20003,
          message: "Authenticate",
          more_info: "https://www.twilio.com/docs/errors/20003",
          status: 401,
        },
      };
    });

    expect(await check()).toEqual({
      result: ServerCredentialsCheckResult.Refused,
      reason:
        "Twilio error 20003: Twilio did not accept the account's credentials.",
    });
    expectOnlyReads();
  });

  test.each([
    [
      "suspended",
      "Twilio says the account is suspended: it sends no SMS and makes no calls until Twilio restores it.",
    ],
    [
      "closed",
      "Twilio says the account is closed: it sends no SMS and makes no calls.",
    ],
  ])(
    "a %s account: refused, and says so",
    async (status: string, words: string) => {
      twilioAnswers(async () => {
        return { statusCode: 200, body: { sid: ACCOUNT_SID, status: status } };
      });

      expect(await check()).toEqual({
        result: ServerCredentialsCheckResult.Refused,
        reason: words,
      });
    },
  );

  test("Twilio not reached: could not tell, and where to look", async () => {
    twilioAnswers(async () => {
      throw Object.assign(new Error("connect ECONNREFUSED 10.0.0.1:443"), {
        code: "ECONNREFUSED",
      });
    });

    const outcome: ServerCredentialsCheckOutcome = await check();

    expect(outcome.result).toBe(ServerCredentialsCheckResult.Unchecked);
    expect(outcome.reason).toBe(
      "Twilio could not be reached: connect ECONNREFUSED 10.0.0.1:443. Run the Network check on Admin Health to see whether this server can reach it.",
    );
  });

  test("Twilio failing itself: could not tell", async () => {
    twilioAnswers(async () => {
      return {
        statusCode: 503,
        body: { code: 20500, message: "Internal Server Error" },
      };
    });

    expect((await check()).result).toBe(ServerCredentialsCheckResult.Unchecked);
  });

  test("never says the auth token, whatever Twilio answers", async () => {
    twilioAnswers(async () => {
      return {
        statusCode: 401,
        body: { message: `Bad token ${AUTH_TOKEN}` },
      };
    });

    const outcome: ServerCredentialsCheckOutcome = await check();

    expect(outcome.result).toBe(ServerCredentialsCheckResult.Refused);
    expect(outcome.reason).not.toContain(AUTH_TOKEN);
    expect(outcome.reason).toContain("[redacted]");
  });
});

describe("Telegram: getMe", () => {
  const BOT_TOKEN: string = "1234567890:ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghi";

  test("a bot Telegram knows: taken, through getMe and nothing else", async () => {
    answerEveryRequest(() => {
      return json(200, { ok: true, result: { id: 1, is_bot: true } });
    });

    expect(
      await ServerCredentialsChecks.checkTelegram({ botToken: BOT_TOKEN }),
    ).toEqual({ result: ServerCredentialsCheckResult.Accepted });
    expect(
      requests.map((request: CaughtRequest) => {
        return request.url;
      }),
    ).toEqual([`https://api.telegram.org/bot${BOT_TOKEN}/getMe`]);
    expectOnlyReads();
  });

  test("a revoked bot token: refused, in Telegram's words", async () => {
    answerEveryRequest(() => {
      return json(401, {
        ok: false,
        error_code: 401,
        description: "Unauthorized",
      });
    });

    expect(
      await ServerCredentialsChecks.checkTelegram({ botToken: BOT_TOKEN }),
    ).toEqual({
      result: ServerCredentialsCheckResult.Refused,
      reason: "Telegram did not accept the bot token: HTTP 401 (Unauthorized).",
    });
  });

  test("Telegram not reached: could not tell, without the token the address holds", async () => {
    answerEveryRequest(() => {
      throw Object.assign(new TypeError("fetch failed"), {
        cause: {
          code: "ENOTFOUND",
          message: `getaddrinfo ENOTFOUND api.telegram.org/bot${BOT_TOKEN}`,
        },
      });
    });

    const outcome: ServerCredentialsCheckOutcome =
      await ServerCredentialsChecks.checkTelegram({ botToken: BOT_TOKEN });

    expect(outcome.result).toBe(ServerCredentialsCheckResult.Unchecked);
    expect(outcome.reason).toContain("Telegram could not be reached");
    expect(outcome.reason).not.toContain(BOT_TOKEN);
  });
});

describe("WhatsApp: the phone number messages go out from", () => {
  const ACCESS_TOKEN: string = "EAAG-expired-access-token";

  async function check(): Promise<ServerCredentialsCheckOutcome> {
    return await ServerCredentialsChecks.checkWhatsApp({
      accessToken: ACCESS_TOKEN,
      phoneNumberId: "106540352242922",
    });
  }

  test("a token Meta takes: taken, through a read of the number", async () => {
    answerEveryRequest(() => {
      return json(200, { id: "106540352242922" });
    });

    expect(await check()).toEqual({
      result: ServerCredentialsCheckResult.Accepted,
    });
    expect(requests[0]!.url).toBe(
      "https://graph.facebook.com/v23.0/106540352242922?fields=id",
    );
    expect(requests[0]!.headers["Authorization"]).toBe(
      `Bearer ${ACCESS_TOKEN}`,
    );
    expectOnlyReads();
  });

  test("an expired access token: refused, in OneUptime's words for Meta's code", async () => {
    answerEveryRequest(() => {
      return json(400, {
        error: {
          message: "Error validating access token: Session has expired",
          type: "OAuthException",
          code: 190,
        },
      });
    });

    expect(await check()).toEqual({
      result: ServerCredentialsCheckResult.Refused,
      reason: "Meta error 190: Meta did not accept the WhatsApp access token.",
    });
  });

  test("a token that may send but not read the number: could not tell", async () => {
    answerEveryRequest(() => {
      return json(403, {
        error: { message: "(#200) Permissions error", code: 200 },
      });
    });

    expect((await check()).result).toBe(ServerCredentialsCheckResult.Unchecked);
  });
});

describe("the email providers with an HTTP API", () => {
  const SENDER: Pick<EmailServer, "fromEmail" | "fromName"> = {
    fromEmail: new Email("alerts@example.com"),
    fromName: "OneUptime",
  };

  test("SendGrid: its own scopes; a revoked key refused", async () => {
    answerEveryRequest(() => {
      return json(200, { scopes: ["mail.send"] });
    });

    expect(await ServerCredentialsChecks.checkSendGrid("SG.key")).toEqual({
      result: ServerCredentialsCheckResult.Accepted,
    });
    expect(requests[0]!.url).toBe(SENDGRID_SCOPES_URL);
    expectOnlyReads();

    jest.restoreAllMocks();
    answerEveryRequest(() => {
      return json(401, {
        errors: [{ field: null, message: "authorization required" }],
      });
    });

    const outcome: ServerCredentialsCheckOutcome =
      await ServerCredentialsChecks.checkSendGrid("SG.key");

    expect(outcome.result).toBe(ServerCredentialsCheckResult.Refused);
    expect(outcome.reason).toContain("authorization required");
  });

  test("Postmark: the server; a token it does not know refused", async () => {
    answerEveryRequest(() => {
      return json(401, {
        ErrorCode: 10,
        Message: "Bad or missing Server API token.",
      });
    });

    const outcome: ServerCredentialsCheckOutcome =
      await ServerCredentialsChecks.checkPostmark("postmark-token");

    expect(outcome.result).toBe(ServerCredentialsCheckResult.Refused);
    expect(outcome.reason).toContain("Bad or missing Server API token.");
    expect(requests[0]!.url).toBe("https://api.postmarkapp.com/server");
    expect(requests[0]!.headers["X-Postmark-Server-Token"]).toBe(
      "postmark-token",
    );
    expectOnlyReads();
  });

  test("Resend: its domains; a key that is not valid refused, one that may only send could not tell", async () => {
    answerEveryRequest(() => {
      return json(400, {
        statusCode: 400,
        name: "validation_error",
        message: "API key is invalid",
      });
    });

    expect((await ServerCredentialsChecks.checkResend("re_key")).result).toBe(
      ServerCredentialsCheckResult.Refused,
    );
    expect(requests[0]!.url).toBe("https://api.resend.com/domains");

    jest.restoreAllMocks();
    answerEveryRequest(() => {
      return json(401, {
        statusCode: 401,
        name: "restricted_api_key",
        message: "This API key is restricted to only send emails",
      });
    });

    expect((await ServerCredentialsChecks.checkResend("re_key")).result).toBe(
      ServerCredentialsCheckResult.Unchecked,
    );
    expectOnlyReads();
  });

  test("Mailgun: the domain, in its region; disabled or unknown refused, a sending key could not tell", async () => {
    const server: EmailServer = {
      ...SENDER,
      transportType: MailTransportType.Mailgun,
      username: "",
      password: "",
      apiKey: "key-mailgun",
      mailgunDomain: "mg.example.com",
      mailgunRegion: MailgunRegion.EU,
    } as EmailServer;

    const answers: Array<Response> = [
      json(200, { domain: { name: "mg.example.com", state: "active" } }),
      json(200, { domain: { name: "mg.example.com", state: "disabled" } }),
      json(404, { message: "Domain not found" }),
      new Response("Forbidden", { status: 401 }),
    ];

    answerEveryRequest(() => {
      return answers.shift()!;
    });

    const results: Array<ServerCredentialsCheckResult> = [];

    for (let index: number = 0; index < 4; index++) {
      results.push((await ServerCredentialsChecks.checkMailgun(server)).result);
    }

    expect(results).toEqual([
      ServerCredentialsCheckResult.Accepted,
      ServerCredentialsCheckResult.Refused,
      ServerCredentialsCheckResult.Refused,
      ServerCredentialsCheckResult.Unchecked,
    ]);
    expect(requests[0]!.url).toBe(
      "https://api.eu.mailgun.net/v3/domains/mg.example.com",
    );
    expect(requests[0]!.headers["Authorization"]).toBe(
      `Basic ${Buffer.from("api:key-mailgun").toString("base64")}`,
    );
    expectOnlyReads();
  });

  describe("Amazon SES: GetAccount, signed", () => {
    const SECRET: string = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";

    const server: EmailServer = {
      ...SENDER,
      transportType: MailTransportType.AmazonSES,
      username: "",
      password: "",
      awsAuthenticationType: AmazonSesAuthenticationType.AccessKey,
      awsAccessKeyId: "AKIAIOSFODNN7EXAMPLE",
      awsSecretAccessKey: SECRET,
      awsRegion: "us-east-1",
    } as EmailServer;

    test("an account that may send: taken, through a signed GET of the account", async () => {
      answerEveryRequest(() => {
        return json(200, {
          SendingEnabled: true,
          EnforcementStatus: "HEALTHY",
          ProductionAccessEnabled: true,
        });
      });

      expect(await ServerCredentialsChecks.checkAmazonSes(server)).toEqual({
        result: ServerCredentialsCheckResult.Accepted,
      });
      expect(requests[0]!.url).toBe(
        "https://email.us-east-1.amazonaws.com/v2/email/account",
      );
      expect(requests[0]!.headers["Authorization"]).toMatch(
        /^AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE\/\d{8}\/us-east-1\/ses\/aws4_request/,
      );
      expectOnlyReads();
    });

    test("sending paused for the account: refused, and says so", async () => {
      answerEveryRequest(() => {
        return json(200, {
          SendingEnabled: false,
          EnforcementStatus: "SHUTDOWN",
        });
      });

      expect(await ServerCredentialsChecks.checkAmazonSes(server)).toEqual({
        result: ServerCredentialsCheckResult.Refused,
        reason:
          "Amazon SES has paused sending for this account in us-east-1 (enforcement status SHUTDOWN).",
      });
    });

    test("a key AWS does not know: refused, without the secret; one that may only send could not tell", async () => {
      answerEveryRequest(() => {
        return json(
          403,
          {
            message: `The security token included in the request is invalid. ${SECRET}`,
          },
          { "x-amzn-ErrorType": "UnrecognizedClientException:" },
        );
      });

      const refused: ServerCredentialsCheckOutcome =
        await ServerCredentialsChecks.checkAmazonSes(server);

      expect(refused.result).toBe(ServerCredentialsCheckResult.Refused);
      expect(refused.reason).toContain("UnrecognizedClientException");
      expect(refused.reason).not.toContain(SECRET);

      jest.restoreAllMocks();
      answerEveryRequest(() => {
        return json(
          403,
          { message: "User is not authorized to perform ses:GetAccount" },
          { "x-amzn-ErrorType": "AccessDeniedException:" },
        );
      });

      expect(
        (await ServerCredentialsChecks.checkAmazonSes(server)).result,
      ).toBe(ServerCredentialsCheckResult.Unchecked);
    });

    test("the server's IAM role: signed with its credentials; a role it cannot find refused, one that did not answer could not tell", async () => {
      const roleServer: EmailServer = {
        ...server,
        awsAuthenticationType: AmazonSesAuthenticationType.ServerIamRole,
        awsAccessKeyId: undefined,
        awsSecretAccessKey: undefined,
      } as EmailServer;

      const getCredentials: Mock<AwsDefaultCredentialChain["getCredentials"]> =
        jest.fn<AwsDefaultCredentialChain["getCredentials"]>();
      const chain: AwsDefaultCredentialChain = {
        getCredentials: getCredentials,
      } as unknown as AwsDefaultCredentialChain;

      getCredentials.mockResolvedValueOnce({
        accessKeyId: "ASIAROLEKEY",
        secretAccessKey: "role-secret",
        sessionToken: "role-session-token",
        expiresAt: null,
        source: "web-identity",
      } as Awaited<ReturnType<AwsDefaultCredentialChain["getCredentials"]>>);

      answerEveryRequest(() => {
        return json(200, { SendingEnabled: true });
      });

      expect(
        await ServerCredentialsChecks.checkAmazonSes(roleServer, chain),
      ).toEqual({ result: ServerCredentialsCheckResult.Accepted });
      expect(requests[0]!.headers["Authorization"]).toContain(
        "Credential=ASIAROLEKEY/",
      );
      expect(requests[0]!.headers["X-Amz-Security-Token"]).toBe(
        "role-session-token",
      );

      getCredentials.mockRejectedValueOnce(
        new AwsCredentialChainError("No AWS credentials were found.", {
          isRetryable: false,
          source: null,
        }),
      );

      expect(
        (await ServerCredentialsChecks.checkAmazonSes(roleServer, chain))
          .result,
      ).toBe(ServerCredentialsCheckResult.Refused);

      getCredentials.mockRejectedValueOnce(
        new AwsCredentialChainError("The instance metadata did not answer.", {
          isRetryable: true,
          source: null,
        }),
      );

      expect(
        (await ServerCredentialsChecks.checkAmazonSes(roleServer, chain))
          .result,
      ).toBe(ServerCredentialsCheckResult.Unchecked);
    });
  });
});

describe("a mail server: EHLO and AUTH, and no message", () => {
  const PASSWORD: string = "smtp-password-123";

  const server: EmailServer = {
    transportType: MailTransportType.SMTP,
    host: URL.fromString("smtp.example.com").hostname,
    port: undefined,
    secure: false,
    username: "alerts@example.com",
    password: PASSWORD,
    fromEmail: new Email("alerts@example.com"),
    fromName: "OneUptime",
    authType: SMTPAuthenticationType.UsernamePassword,
  } as unknown as EmailServer;

  function transporterThat(verify: () => Promise<true>): {
    verify: Mock<() => Promise<true>>;
    sendMail: Mock<() => Promise<void>>;
  } {
    const transporter: {
      verify: Mock<() => Promise<true>>;
      sendMail: Mock<() => Promise<void>>;
    } = {
      verify: jest.fn(verify),
      sendMail: jest.fn(async (): Promise<void> => {}),
    };

    jest
      .spyOn(TransporterPool, "getTransporter")
      .mockResolvedValue(
        transporter as unknown as Awaited<
          ReturnType<typeof TransporterPool.getTransporter>
        >,
      );

    return transporter;
  }

  test("signed in: taken, and nothing sent", async () => {
    const transporter: ReturnType<typeof transporterThat> = transporterThat(
      async (): Promise<true> => {
        return true;
      },
    );

    expect(await ServerCredentialsChecks.checkSmtp(server)).toEqual({
      result: ServerCredentialsCheckResult.Accepted,
    });
    expect(transporter.verify).toHaveBeenCalledTimes(1);
    expect(transporter.sendMail).not.toHaveBeenCalled();
  });

  test("a sign-in refused: refused, in the mail server's words, without the password", async () => {
    const transporter: ReturnType<typeof transporterThat> = transporterThat(
      async (): Promise<true> => {
        throw Object.assign(
          new Error(
            `Invalid login: 535 5.7.8 Username and Password not accepted (${PASSWORD})`,
          ),
          { code: "EAUTH", responseCode: 535 },
        );
      },
    );

    const outcome: ServerCredentialsCheckOutcome =
      await ServerCredentialsChecks.checkSmtp(server);

    expect(outcome.result).toBe(ServerCredentialsCheckResult.Refused);
    expect(outcome.reason).toContain(
      "The mail server did not accept the credentials: Invalid login: 535 5.7.8",
    );
    expect(outcome.reason).not.toContain(PASSWORD);
    expect(transporter.sendMail).not.toHaveBeenCalled();
  });

  test("a mail server not reached: could not tell", async () => {
    transporterThat(async (): Promise<true> => {
      throw Object.assign(new Error("connect ECONNREFUSED 10.0.0.2:587"), {
        code: "ECONNECTION",
      });
    });

    expect((await ServerCredentialsChecks.checkSmtp(server)).result).toBe(
      ServerCredentialsCheckResult.Unchecked,
    );
  });

  test("an OAuth token the token URL refused: refused", async () => {
    jest
      .spyOn(TransporterPool, "getTransporter")
      .mockRejectedValue(
        new Error(
          'Failed to authenticate with OAuth provider: 401 Unauthorized - {"error":"invalid_client"}',
        ),
      );

    expect((await ServerCredentialsChecks.checkSmtp(server)).result).toBe(
      ServerCredentialsCheckResult.Refused,
    );
  });
});

describe("Microsoft Graph: a token, as the emails are sent with", () => {
  const SECRET: string = "graph-client-secret";

  const server: EmailServer = {
    transportType: MailTransportType.MicrosoftGraph,
    username: "alerts@example.com",
    password: "",
    fromEmail: new Email("alerts@example.com"),
    fromName: "OneUptime",
    clientId: "client-id",
    clientSecret: SECRET,
    tokenUrl: URL.fromString(
      "https://login.microsoftonline.com/tenant/oauth2/v2.0/token",
    ),
    scope: "https://graph.microsoft.com/.default",
    oauthProviderType: OAuthProviderType.ClientCredentials,
  } as unknown as EmailServer;

  test("a token given: taken", async () => {
    const getAccessToken: SpyInstance<typeof SMTPOAuthService.getAccessToken> =
      jest.spyOn(SMTPOAuthService, "getAccessToken").mockResolvedValue("token");

    expect(await ServerCredentialsChecks.checkMicrosoftGraph(server)).toEqual({
      result: ServerCredentialsCheckResult.Accepted,
    });
    expect(getAccessToken).toHaveBeenCalledWith(
      expect.objectContaining({
        clientId: "client-id",
        username: "alerts@example.com",
        providerType: OAuthProviderType.ClientCredentials,
      }),
    );
  });

  test("a client the token URL refuses: refused, without the secret; the token URL failing itself could not tell", async () => {
    jest
      .spyOn(SMTPOAuthService, "getAccessToken")
      .mockRejectedValueOnce(
        new Error(
          `Failed to authenticate with OAuth provider: 401 Unauthorized - {"error":"invalid_client","error_description":"AADSTS7000215: Invalid client secret provided. ${SECRET}"}`,
        ),
      )
      .mockRejectedValueOnce(
        new Error(
          "Failed to authenticate with OAuth provider: 503 Service Unavailable",
        ),
      );

    const refused: ServerCredentialsCheckOutcome =
      await ServerCredentialsChecks.checkMicrosoftGraph(server);

    expect(refused.result).toBe(ServerCredentialsCheckResult.Refused);
    expect(refused.reason).toContain("invalid_client");
    expect(refused.reason).not.toContain(SECRET);

    expect(
      (await ServerCredentialsChecks.checkMicrosoftGraph(server)).result,
    ).toBe(ServerCredentialsCheckResult.Unchecked);
  });
});

/*
 * OneUptime Health and the doctor scrub secrets from what they show
 * (scrubSecretsFromMessage, #13393), and the command-line support bundles
 * with SecretPatterns.json's rules (scrubSecretsFromText's), which read a
 * value after "token", "secret" or "password" and a space as one: there a
 * refusal worded "the bot token (HTTP 401..." read "the bot token
 * '***REDACTED***' 401...". Each refusal is worded so both leave it as it
 * is.
 */
describe("the words of a refusal, where OneUptime Health shows them", () => {
  test("Telegram's, Postmark's and an OAuth provider's refusals read the same once scrubbed of secrets", async () => {
    const reasons: Array<string> = [];

    answerEveryRequest((request: CaughtRequest) => {
      return request.url.includes("postmarkapp.com")
        ? json(401, {
            ErrorCode: 10,
            Message: "Bad or missing Server API token.",
          })
        : json(401, {
            ok: false,
            error_code: 401,
            description: "Unauthorized",
          });
    });

    reasons.push(
      (
        await ServerCredentialsChecks.checkTelegram({
          botToken: "1234567890:ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghi",
        })
      ).reason || "",
      (await ServerCredentialsChecks.checkPostmark("postmark-token")).reason ||
        "",
    );

    jest
      .spyOn(SMTPOAuthService, "getAccessToken")
      .mockRejectedValue(
        new Error(
          'Failed to authenticate with OAuth provider: 401 Unauthorized - {"error":"invalid_client"}',
        ),
      );

    reasons.push(
      (
        await ServerCredentialsChecks.checkMicrosoftGraph({
          transportType: MailTransportType.MicrosoftGraph,
          username: "alerts@example.com",
          password: "",
          fromEmail: new Email("alerts@example.com"),
          fromName: "OneUptime",
          clientId: "client-id",
          clientSecret: "client-secret",
          tokenUrl: URL.fromString(
            "https://login.microsoftonline.com/tenant/oauth2/v2.0/token",
          ),
          scope: "https://graph.microsoft.com/.default",
          oauthProviderType: OAuthProviderType.ClientCredentials,
        } as unknown as EmailServer)
      ).reason || "",
    );

    expect(reasons).toEqual([
      "Telegram did not accept the bot token: HTTP 401 (Unauthorized).",
      "Postmark did not accept the Server API Token: HTTP 401, Postmark error 10: Bad or missing Server API token.",
      'The OAuth provider did not accept the credentials: Failed to authenticate with OAuth provider: 401 Unauthorized - {"error":"invalid_client"}',
    ]);

    for (const reason of reasons) {
      expect(scrubSecretsFromMessage(reason)).toBe(reason);
      expect(scrubSecretsFromText(reason)).toBe(reason);
    }
  });
});
