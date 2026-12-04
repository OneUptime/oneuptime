import { DEFAULT_META_WHATSAPP_API_VERSION } from "../Config";
import AmazonSesMailProvider, {
  AMAZON_SES_CREDENTIAL_REFUSAL_CODES,
  AMAZON_SES_SIGNING_SERVICE,
  AmazonSesError,
} from "../Services/MailProviders/AmazonSesMailProvider";
import HttpMailApi, {
  MailApiAnswer,
} from "../Services/MailProviders/HttpMailApi";
import MailgunMailProvider from "../Services/MailProviders/MailgunMailProvider";
import PostmarkMailProvider, {
  PostmarkError,
  PostmarkErrorCode,
} from "../Services/MailProviders/PostmarkMailProvider";
import ResendMailProvider, {
  ResendError,
} from "../Services/MailProviders/ResendMailProvider";
import SendGridMailProvider from "../Services/MailProviders/SendGridMailProvider";
import { TransporterPool } from "../Services/MailService";
import SMTPOAuthService from "../Services/SMTPOAuthService";
import TwilioHttpClient from "./TwilioHttpClient";
import AwsDefaultCredentialChain, {
  AwsChainCredentials,
  AwsCredentialChainError,
} from "Common/Server/Utils/Aws/AwsDefaultCredentialChain";
import OutboundFetch, {
  OutboundProxyRefusal,
} from "Common/Server/Utils/OutboundFetch";
import {
  POSTMARK_API_URL,
  RESEND_API_URL,
  SENDGRID_API_URL,
  TELEGRAM_API_URL,
  TWILIO_API_URL,
  WHATSAPP_API_URL,
} from "Common/Server/Utils/Network/NetworkCheckTargets";
import AwsSecurityHubClient, {
  AwsSigV4SignResult,
} from "Common/Server/Utils/SecurityEvent/Connectors/AwsSecurityHub/AwsSecurityHubClient";
import TwilioSendFailure from "Common/Types/CallAndSMS/TwilioSendFailure";
import AmazonSesAuthenticationType, {
  toAmazonSesAuthenticationType,
} from "Common/Types/Email/AmazonSesAuthenticationType";
import EmailServer from "Common/Types/Email/EmailServer";
import {
  getMailgunApiBaseUrl,
  toMailgunRegion,
} from "Common/Types/Email/MailgunRegion";
import OAuthProviderType from "Common/Types/Email/OAuthProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import {
  ServerCredentialsCheckOutcome,
  ServerCredentialsCheckResult,
} from "Common/Types/ServerSending/ServerCredentialsCheck";
import WhatsAppSendFailure, {
  readWhatsAppCode,
} from "Common/Types/WhatsApp/WhatsAppSendFailure";
import { type SMTPSentMessageInfo, type Transporter } from "nodemailer";

/*
 * ASKS EACH PROVIDER WHETHER IT STILL TAKES THE SERVER'S CREDENTIALS,
 * WITHOUT SENDING ANYTHING (#12949).
 *
 * One read-only request per provider, the way its sender reaches it - the
 * Twilio client's route (TwilioHttpClient), the outbound proxy every other
 * request of the server takes (OutboundFetch), the SMTP transporter the
 * emails go out on - and never a message:
 *
 *   - Twilio           GET /2010-04-01/Accounts/{Sid}.json, which also says
 *                      when the account is suspended or closed;
 *   - SMTP             EHLO and AUTH (transporter.verify()), then QUIT;
 *   - Microsoft Graph  a token, as the emails are sent with;
 *   - SendGrid         GET /v3/scopes;
 *   - Amazon SES       GetAccount (GET /v2/email/account), which also says
 *                      when SES has paused the account's sending;
 *   - Mailgun          GET /v3/domains/{domain};
 *   - Postmark         GET /server;
 *   - Resend           GET /domains;
 *   - Telegram         getMe;
 *   - WhatsApp         GET /{phone-number-id}.
 *
 * Each says what it found (ServerCredentialsCheckOutcome): taken; refused,
 * in the provider's words - what a refused send would have said; or that
 * it could not tell, and why. Refused is only what says the credentials
 * or the account are refused - a 401, a suspended account. A key that may
 * only send (a restricted Resend key, a Mailgun sending key, an IAM user
 * allowed ses:SendEmail alone), a provider that fails itself or is not
 * reached says nothing of the channel: whether this server can reach a
 * provider at all is what Admin Health's Network check answers. A
 * provider's words are scrubbed of the credentials before they are kept.
 */

// How long one check may take: the provider's answer, or a mail server's AUTH.
export const SERVER_CREDENTIALS_CHECK_TIMEOUT_MS: number = 20 * 1000;

// What each check reads, on the hosts Admin Health's Network check tries.
export const TWILIO_ACCOUNTS_URL: string = `${TWILIO_API_URL}/2010-04-01/Accounts`;
export const SENDGRID_SCOPES_URL: string = `${SENDGRID_API_URL}/v3/scopes`;
export const POSTMARK_SERVER_URL: string = `${POSTMARK_API_URL}/server`;
export const RESEND_DOMAINS_URL: string = `${RESEND_API_URL}/domains`;
export const AMAZON_SES_ACCOUNT_PATH: string = "/v2/email/account";

// What to look at when a provider was not reached.
const NETWORK_CHECK_HINT: string =
  "Run the Network check on Admin Health to see whether this server can reach it.";

/*
 * Meta's codes that refuse the token or the account itself
 * (WhatsAppSendFailure): a token not valid or expired (190, and 102 for an
 * expired session), the account blocked (368) or locked (131031), a
 * payment problem (131042).
 */
const WHATSAPP_REFUSAL_CODES: ReadonlyArray<string> = [
  "190",
  "102",
  "368",
  "131031",
  "131042",
];

// A signature AWS refused for its time rather than its key: the host's clock.
const AWS_CLOCK_SKEW_WORDS: RegExp =
  /signature expired|signature not yet current|request time and the current time/i;

// The SMTP replies that refuse a sign-in: 535 and 534 (RFC 4954), 530.
const SMTP_AUTH_REFUSAL_CODES: ReadonlyArray<number> = [530, 534, 535];

// A token URL's refusal, as SMTPOAuthService words it: "OAuth provider: 401".
const OAUTH_REFUSAL_STATUS: RegExp = /OAuth provider: (\d{3})/;

// Words of a token URL that refuse the client itself.
const OAUTH_REFUSAL_WORDS: RegExp =
  /invalid_client|unauthorized_client|invalid_grant/;

/*
 * A provider that was not reached, or did not answer in time: the check
 * could not tell, and says why.
 */
class ProviderNotReached extends Error {}

type Outcome = ServerCredentialsCheckOutcome;

const accepted: () => Outcome = (): Outcome => {
  return { result: ServerCredentialsCheckResult.Accepted };
};

const refused: (reason: string) => Outcome = (reason: string): Outcome => {
  return { result: ServerCredentialsCheckResult.Refused, reason: reason };
};

const unchecked: (reason: string) => Outcome = (reason: string): Outcome => {
  return { result: ServerCredentialsCheckResult.Unchecked, reason: reason };
};

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const readRecord: (value: unknown) => Record<string, unknown> = (
  value: unknown,
): Record<string, unknown> => {
  const parsed: unknown =
    typeof value === "string" ? HttpMailApi.readJson(value) : value;

  return isObject(parsed) ? parsed : {};
};

const readWords: (value: unknown) => string = (value: unknown): string => {
  return typeof value === "string" ? value.replace(/\s+/g, " ").trim() : "";
};

const isSuccess: (status: number) => boolean = (status: number): boolean => {
  return status >= 200 && status < 300;
};

export default class ServerCredentialsChecks {
  /*
   * Runs one check, and keeps the credentials out of whatever it says: a
   * provider not reached could not tell, and neither could a check that
   * failed in a way of its own.
   */
  public static async run(data: {
    provider: string;
    secrets: Array<string | undefined>;
    check: () => Promise<Outcome>;
  }): Promise<Outcome> {
    let outcome: Outcome;

    try {
      outcome = await data.check();
    } catch (error) {
      outcome =
        error instanceof ProviderNotReached
          ? unchecked(`${error.message} ${NETWORK_CHECK_HINT}`)
          : unchecked(
              `${data.provider} could not be checked: ${readWords((error as Error)?.message) || "the check failed"}`,
            );
    }

    return outcome.reason
      ? {
          ...outcome,
          reason: HttpMailApi.scrub(outcome.reason, data.secrets),
        }
      : outcome;
  }

  /*
   * One read-only request, answered: its status, headers and body as text.
   * A request that got no answer - the network, the outbound proxy, the
   * time it may take - throws ProviderNotReached.
   */
  public static async read(data: {
    provider: string;
    url: string;
    headers: Record<string, string>;
  }): Promise<MailApiAnswer> {
    const controller: AbortController = new AbortController();
    const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
      controller.abort();
    }, SERVER_CREDENTIALS_CHECK_TIMEOUT_MS);

    try {
      const response: Response = await OutboundFetch.fetch(data.url, {
        method: "GET",
        headers: data.headers,
        signal: controller.signal,
      });

      return {
        status: response.status,
        headers: response.headers,
        bodyText: await response.text(),
      };
    } catch (error) {
      // The outbound proxy refused it, or its setting is not one this server can use.
      if (
        error instanceof OutboundProxyRefusal ||
        error instanceof BadDataException
      ) {
        throw new ProviderNotReached(
          `${data.provider} could not be reached. ${error.message}`,
        );
      }

      if (
        controller.signal.aborted ||
        (error as { name?: unknown } | null)?.name === "AbortError"
      ) {
        throw new ProviderNotReached(
          `${data.provider} did not answer within ${Math.round(SERVER_CREDENTIALS_CHECK_TIMEOUT_MS / 1000)} seconds.`,
        );
      }

      throw new ProviderNotReached(
        `${data.provider} could not be reached: ${HttpMailApi.describeNetworkError(error)}.`,
      );
    } finally {
      clearTimeout(timer);
    }
  }

  // Twilio: the account, read with its own SID and auth token.
  public static async checkTwilio(account: {
    accountSid: string;
    authToken: string;
  }): Promise<Outcome> {
    const accountSid: string = account.accountSid.trim();
    const authToken: string = account.authToken.trim();

    return await ServerCredentialsChecks.run({
      provider: "Twilio",
      secrets: [authToken],
      check: async (): Promise<Outcome> => {
        let answer: { statusCode: number; body: unknown };

        try {
          answer = await TwilioHttpClient.create().request({
            method: "get",
            uri: `${TWILIO_ACCOUNTS_URL}/${encodeURIComponent(accountSid)}.json`,
            username: accountSid,
            password: authToken,
            headers: { Accept: "application/json" },
            timeout: SERVER_CREDENTIALS_CHECK_TIMEOUT_MS,
          });
        } catch (error) {
          throw new ProviderNotReached(
            `Twilio could not be reached: ${HttpMailApi.describeNetworkError(error)}.`,
          );
        }

        return ServerCredentialsChecks.readTwilioAnswer(
          answer.statusCode,
          answer.body,
        );
      },
    });
  }

  /*
   * What Twilio's answer about the account says: active; suspended or
   * closed, which sends nothing; or the credentials refused, in the words
   * the Notification Logs give its code - "Twilio error 20003: Twilio did
   * not accept the account's credentials."
   */
  public static readTwilioAnswer(statusCode: number, body: unknown): Outcome {
    const record: Record<string, unknown> = readRecord(body);

    if (isSuccess(statusCode)) {
      const status: string = readWords(record["status"]).toLowerCase();

      if (status === "suspended") {
        return refused(
          "Twilio says the account is suspended: it sends no SMS and makes no calls until Twilio restores it.",
        );
      }

      if (status === "closed") {
        return refused(
          "Twilio says the account is closed: it sends no SMS and makes no calls.",
        );
      }

      return accepted();
    }

    const code: unknown = record["code"];
    const message: string = readWords(record["message"]);
    const hasCode: boolean =
      (typeof code === "number" && Number.isFinite(code)) ||
      (typeof code === "string" && code.trim() !== "");

    if (statusCode === 401 || statusCode === 403) {
      return refused(
        hasCode
          ? TwilioSendFailure.describeCode({ code: code, message: message })
          : `Twilio did not accept the account's credentials (HTTP ${statusCode})${message ? `: ${message}` : "."}`,
      );
    }

    return unchecked(
      `Twilio answered the check with HTTP ${statusCode}${hasCode ? `: ${TwilioSendFailure.describeCode({ code: code, message: message })}` : message ? `: ${message}` : "."}`,
    );
  }

  // Telegram: the bot, as getMe reads it.
  public static async checkTelegram(config: {
    botToken: string;
  }): Promise<Outcome> {
    const botToken: string = config.botToken.trim();

    return await ServerCredentialsChecks.run({
      provider: "Telegram",
      secrets: [botToken],
      check: async (): Promise<Outcome> => {
        const answer: MailApiAnswer = await ServerCredentialsChecks.read({
          provider: "Telegram",
          url: `${TELEGRAM_API_URL}/bot${botToken}/getMe`,
          headers: { Accept: "application/json" },
        });

        const body: Record<string, unknown> = readRecord(answer.bodyText);
        const description: string = readWords(body["description"]);

        if (isSuccess(answer.status) && body["ok"] !== false) {
          return accepted();
        }

        /*
         * 401 for a token Telegram does not take, 404 for one it does not
         * know. Worded so that what scrubs secrets from text reads no
         * secret in it: "token" is never followed by a space.
         */
        if (answer.status === 401 || answer.status === 404) {
          return refused(
            `Telegram did not accept the bot token: HTTP ${answer.status}${description ? ` (${description})` : ""}.`,
          );
        }

        return unchecked(
          `Telegram answered the check with HTTP ${answer.status}${description ? `: ${description}` : ""}.`,
        );
      },
    });
  }

  // WhatsApp: the phone number the messages go out from, read with the access token.
  public static async checkWhatsApp(config: {
    accessToken: string;
    phoneNumberId: string;
    apiVersion?: string | undefined;
  }): Promise<Outcome> {
    const accessToken: string = config.accessToken.trim();
    const apiVersion: string =
      config.apiVersion?.trim() || DEFAULT_META_WHATSAPP_API_VERSION;

    return await ServerCredentialsChecks.run({
      provider: "WhatsApp",
      secrets: [accessToken],
      check: async (): Promise<Outcome> => {
        const answer: MailApiAnswer = await ServerCredentialsChecks.read({
          provider: "WhatsApp",
          url: `${WHATSAPP_API_URL}/${encodeURIComponent(apiVersion)}/${encodeURIComponent(config.phoneNumberId.trim())}?fields=id`,
          headers: {
            Accept: "application/json",
            Authorization: `Bearer ${accessToken}`,
          },
        });

        if (isSuccess(answer.status)) {
          return accepted();
        }

        const error: Record<string, unknown> = readRecord(
          readRecord(answer.bodyText)["error"],
        );
        const code: string | null = readWhatsAppCode(error["code"]);
        const message: string = readWords(error["message"]);
        const said: string = code
          ? WhatsAppSendFailure.describe({ code: code, message: message })
          : message || "Meta did not say why.";

        if (
          answer.status === 401 ||
          (code && WHATSAPP_REFUSAL_CODES.includes(code))
        ) {
          return refused(said);
        }

        /*
         * Anything else - a token that may send but not read the number,
         * Meta asking to slow down, Meta's own failure - says nothing of
         * whether messages go out.
         */
        return unchecked(
          `Meta answered the check with HTTP ${answer.status}: ${said}`,
        );
      },
    });
  }

  // SMTP: EHLO and AUTH with the settings the emails go out with, and no message.
  public static async checkSmtp(server: EmailServer): Promise<Outcome> {
    return await ServerCredentialsChecks.run({
      provider: "The mail server",
      secrets: [server.password, server.clientSecret],
      check: async (): Promise<Outcome> => {
        try {
          /*
           * The transporter the emails go out on, for its sign-in and its
           * guard on where the mail server is: verify() opens a connection
           * of its own, signs in and quits.
           */
          const transporter: Transporter<SMTPSentMessageInfo> =
            await TransporterPool.getTransporter(server, {
              timeout: SERVER_CREDENTIALS_CHECK_TIMEOUT_MS,
            });

          await transporter.verify();

          return accepted();
        } catch (error) {
          return ServerCredentialsChecks.readSmtpError(error);
        }
      },
    });
  }

  /*
   * What a failed EHLO and AUTH says: the sign-in refused (EAUTH, 535),
   * or its OAuth token refused by the token URL; anything else - the
   * server not reached, TLS - could not tell.
   */
  public static readSmtpError(error: unknown): Outcome {
    const record: Record<string, unknown> = isObject(error) ? error : {};
    const message: string =
      readWords(record["message"]) || "the mail server did not say why";
    const responseCode: unknown = record["responseCode"];

    if (
      record["code"] === "EAUTH" ||
      (typeof responseCode === "number" &&
        SMTP_AUTH_REFUSAL_CODES.includes(responseCode))
    ) {
      return refused(
        `The mail server did not accept the credentials: ${message}`,
      );
    }

    const tokenRefusal: Outcome | null =
      ServerCredentialsChecks.readOAuthRefusal(message);

    if (tokenRefusal) {
      return tokenRefusal;
    }

    return unchecked(
      `The mail server could not be checked: ${message} ${NETWORK_CHECK_HINT}`,
    );
  }

  // Microsoft Graph: a token, as the emails are sent with.
  public static async checkMicrosoftGraph(
    server: EmailServer,
  ): Promise<Outcome> {
    return await ServerCredentialsChecks.run({
      provider: "Microsoft Graph",
      secrets: [server.clientSecret],
      check: async (): Promise<Outcome> => {
        if (
          !server.clientId ||
          !server.clientSecret ||
          !server.tokenUrl ||
          !server.scope
        ) {
          return unchecked(
            "The Microsoft Graph settings are not all set, so they could not be checked.",
          );
        }

        try {
          await SMTPOAuthService.getAccessToken({
            clientId: server.clientId,
            clientSecret: server.clientSecret,
            tokenUrl: server.tokenUrl,
            scope: server.scope,
            username: server.username || server.fromEmail.toString(),
            providerType:
              server.oauthProviderType || OAuthProviderType.ClientCredentials,
          });

          return accepted();
        } catch (error) {
          const message: string =
            readWords((error as Error)?.message) ||
            "the OAuth provider gave no access token.";

          return (
            ServerCredentialsChecks.readOAuthRefusal(message) ||
            unchecked(`Microsoft Graph could not be checked: ${message}`)
          );
        }
      },
    });
  }

  /*
   * A token URL that refused the client - a 4xx other than throttling, or
   * its words for a client it does not take - as SMTPOAuthService words
   * it; null for anything else.
   */
  public static readOAuthRefusal(message: string): Outcome | null {
    const status: number = Number(OAUTH_REFUSAL_STATUS.exec(message)?.[1]);

    if (
      (status >= 400 && status < 500 && status !== 408 && status !== 429) ||
      OAUTH_REFUSAL_WORDS.test(message)
    ) {
      return refused(
        `The OAuth provider did not accept the credentials: ${message}`,
      );
    }

    return null;
  }

  // SendGrid: the API key's own scopes, which any key may read.
  public static async checkSendGrid(apiKey: string): Promise<Outcome> {
    const key: string = apiKey.trim();

    return await ServerCredentialsChecks.run({
      provider: "SendGrid",
      secrets: [key],
      check: async (): Promise<Outcome> => {
        const answer: MailApiAnswer = await ServerCredentialsChecks.read({
          provider: "SendGrid",
          url: SENDGRID_SCOPES_URL,
          headers: {
            Accept: "application/json",
            Authorization: `Bearer ${key}`,
          },
        });

        if (isSuccess(answer.status)) {
          return accepted();
        }

        const said: string = SendGridMailProvider.describeApiErrors(
          SendGridMailProvider.readApiErrors(answer.bodyText),
        );

        // Any key may read its own scopes: a 401 is the key refused.
        if (answer.status === 401) {
          return refused(
            `SendGrid did not accept the API key (HTTP ${answer.status})${said ? `: ${said}` : "."}`,
          );
        }

        return unchecked(
          `SendGrid answered the check with HTTP ${answer.status}${said ? `: ${said}` : "."}`,
        );
      },
    });
  }

  // Postmark: the server the Server API Token belongs to.
  public static async checkPostmark(serverToken: string): Promise<Outcome> {
    const token: string = serverToken.trim();

    return await ServerCredentialsChecks.run({
      provider: "Postmark",
      secrets: [token],
      check: async (): Promise<Outcome> => {
        const answer: MailApiAnswer = await ServerCredentialsChecks.read({
          provider: "Postmark",
          url: POSTMARK_SERVER_URL,
          headers: {
            Accept: "application/json",
            "X-Postmark-Server-Token": token,
          },
        });

        if (isSuccess(answer.status)) {
          return accepted();
        }

        const error: PostmarkError = PostmarkMailProvider.readError(answer);
        const status: string = `HTTP ${answer.status}${error.errorCode !== undefined ? `, Postmark error ${error.errorCode}` : ""}`;

        // 401, or ErrorCode 10: "Bad or missing API token".
        if (
          answer.status === 401 ||
          error.errorCode === PostmarkErrorCode.BadOrMissingServerToken
        ) {
          return refused(
            `Postmark did not accept the Server API Token: ${status}${error.message ? `: ${error.message}` : "."}`,
          );
        }

        return unchecked(
          `Postmark answered the check with ${status}${error.message ? `: ${error.message}` : "."}`,
        );
      },
    });
  }

  // Resend: the account's domains.
  public static async checkResend(apiKey: string): Promise<Outcome> {
    const key: string = apiKey.trim();

    return await ServerCredentialsChecks.run({
      provider: "Resend",
      secrets: [key],
      check: async (): Promise<Outcome> => {
        const answer: MailApiAnswer = await ServerCredentialsChecks.read({
          provider: "Resend",
          url: RESEND_DOMAINS_URL,
          headers: {
            Accept: "application/json",
            Authorization: `Bearer ${key}`,
            "User-Agent": ResendMailProvider.getUserAgent(),
          },
        });

        if (isSuccess(answer.status)) {
          return accepted();
        }

        const error: ResendError = ResendMailProvider.readError(answer);
        const status: string = `HTTP ${answer.status}${error.name ? ` ${error.name}` : ""}`;

        // A key that may only send email may not read anything else.
        if (error.name === "restricted_api_key") {
          return unchecked(
            `This Resend API key may only send email, so OneUptime cannot check it without sending (${status}).`,
          );
        }

        if (
          answer.status === 401 ||
          answer.status === 403 ||
          error.name === "invalid_api_key" ||
          error.name === "missing_api_key" ||
          error.message.toLowerCase().includes("api key is invalid")
        ) {
          return refused(
            `Resend did not accept the API key (${status})${error.message ? `: ${error.message}` : "."}`,
          );
        }

        return unchecked(
          `Resend answered the check with ${status}${error.message ? `: ${error.message}` : "."}`,
        );
      },
    });
  }

  // Mailgun: the sending domain, read with the API key.
  public static async checkMailgun(server: EmailServer): Promise<Outcome> {
    const key: string = (server.apiKey || "").trim();
    const domain: string = (server.mailgunDomain || "").trim().toLowerCase();

    return await ServerCredentialsChecks.run({
      provider: "Mailgun",
      secrets: [key],
      check: async (): Promise<Outcome> => {
        const answer: MailApiAnswer = await ServerCredentialsChecks.read({
          provider: "Mailgun",
          url: `${getMailgunApiBaseUrl(toMailgunRegion(server.mailgunRegion))}/v3/domains/${encodeURIComponent(domain)}`,
          headers: {
            Accept: "application/json",
            Authorization: MailgunMailProvider.getAuthorization(key),
          },
        });

        const said: string = MailgunMailProvider.readMessage(answer);

        if (isSuccess(answer.status)) {
          const state: string = readWords(
            readRecord(readRecord(answer.bodyText)["domain"])["state"],
          ).toLowerCase();

          return state === "disabled"
            ? refused(`Mailgun says the domain ${domain} is disabled.`)
            : accepted();
        }

        if (answer.status === 404) {
          return refused(
            `Mailgun does not know the domain ${domain} in this account (HTTP 404)${said ? `: ${said}` : "."}`,
          );
        }

        /*
         * A domain's sending key may send and read nothing else, so a 401
         * cannot tell a revoked key from one: the check cannot tell.
         */
        if (answer.status === 401 || answer.status === 403) {
          return unchecked(
            `Mailgun did not let this API key read the domain ${domain} (HTTP ${answer.status}): a sending key may only send, so OneUptime cannot check it without sending.`,
          );
        }

        return unchecked(
          `Mailgun answered the check with HTTP ${answer.status}${said ? `: ${said}` : "."}`,
        );
      },
    });
  }

  // Amazon SES: GetAccount, signed with the access key or the server's IAM role.
  public static async checkAmazonSes(
    server: EmailServer,
    credentialChain?: AwsDefaultCredentialChain | undefined,
  ): Promise<Outcome> {
    const region: string = (server.awsRegion || "").trim().toLowerCase();
    const usesServerIamRole: boolean =
      toAmazonSesAuthenticationType(server.awsAuthenticationType) ===
      AmazonSesAuthenticationType.ServerIamRole;
    const secrets: Array<string | undefined> = [server.awsSecretAccessKey];

    return await ServerCredentialsChecks.run({
      provider: "Amazon SES",
      secrets: secrets,
      check: async (): Promise<Outcome> => {
        let accessKeyId: string = (server.awsAccessKeyId || "").trim();
        let secretAccessKey: string = (server.awsSecretAccessKey || "").trim();
        let sessionToken: string | undefined = undefined;

        if (usesServerIamRole) {
          let credentials: AwsChainCredentials;

          try {
            credentials = await (
              credentialChain || AwsDefaultCredentialChain.getShared()
            ).getCredentials({ regionHint: region });
          } catch (error) {
            if (error instanceof AwsCredentialChainError) {
              const words: string = `Amazon SES could not sign in with this server's IAM role. ${error.message}`;

              return error.isRetryable ? unchecked(words) : refused(words);
            }

            throw error;
          }

          accessKeyId = credentials.accessKeyId;
          secretAccessKey = credentials.secretAccessKey;
          sessionToken = credentials.sessionToken || undefined;
          secrets.push(secretAccessKey, sessionToken);
        }

        const host: string = AmazonSesMailProvider.getHost(region);
        const signed: AwsSigV4SignResult = AwsSecurityHubClient.signRequest({
          method: "GET",
          host: host,
          path: AMAZON_SES_ACCOUNT_PATH,
          headers: { Accept: "application/json" },
          body: "",
          accessKeyId: accessKeyId,
          secretAccessKey: secretAccessKey,
          sessionToken: sessionToken,
          region: region,
          service: AMAZON_SES_SIGNING_SERVICE,
          date: new Date(),
        });

        secrets.push(signed.signature);

        const answer: MailApiAnswer = await ServerCredentialsChecks.read({
          provider: "Amazon SES",
          url: `https://${host}${AMAZON_SES_ACCOUNT_PATH}`,
          headers: signed.headers,
        });

        if (isSuccess(answer.status)) {
          const account: Record<string, unknown> = readRecord(answer.bodyText);
          const enforcement: string = readWords(account["EnforcementStatus"]);

          if (
            account["SendingEnabled"] === false ||
            enforcement.toUpperCase() === "SHUTDOWN"
          ) {
            return refused(
              `Amazon SES has paused sending for this account in ${region}${enforcement ? ` (enforcement status ${enforcement})` : ""}.`,
            );
          }

          return accepted();
        }

        const error: AmazonSesError = AmazonSesMailProvider.readError(answer);
        const status: string = `HTTP ${answer.status}${error.code ? ` ${error.code}` : ""}`;

        /*
         * A key AWS does not know or that expired, or a secret that does
         * not sign as the key: not a signature refused for the clock.
         */
        if (
          AMAZON_SES_CREDENTIAL_REFUSAL_CODES.includes(error.code) ||
          ((error.code === "SignatureDoesNotMatch" ||
            error.code === "InvalidSignatureException") &&
            !AWS_CLOCK_SKEW_WORDS.test(error.message))
        ) {
          return refused(
            `Amazon SES did not accept the credentials (${status})${error.message ? `: ${error.message}` : "."}`,
          );
        }

        // An IAM identity allowed ses:SendEmail alone may not read the account.
        if (error.code.startsWith("AccessDenied")) {
          return unchecked(
            `This IAM identity may not read the Amazon SES account (${status}), so OneUptime cannot check it without sending.`,
          );
        }

        return unchecked(
          `Amazon SES answered the check with ${status}${error.message ? `: ${error.message}` : "."}`,
        );
      },
    });
  }
}
