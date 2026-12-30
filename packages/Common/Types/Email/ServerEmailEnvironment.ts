import { EmailServerType } from "../../Models/DatabaseModels/GlobalConfig";
import { JSONObject } from "../JSON";
import AmazonSesAuthenticationType from "./AmazonSesAuthenticationType";
import MailgunRegion from "./MailgunRegion";
import MailTransportType from "./MailTransportType";
import OAuthProviderType from "./OAuthProviderType";
import SMTPAuthenticationType from "./SMTPAuthenticationType";

/*
 * THE SERVER'S OWN EMAIL SETTINGS, SET BY ENVIRONMENT VARIABLES (#7738), AS
 * THE ADMIN DASHBOARD SHOWS THEM.
 *
 * Once GLOBAL_EMAIL_SERVER_TYPE is set, the server sends its own email with
 * what the GLOBAL_EMAIL_ variables say, and not with what is saved under
 * Settings > Emails. The server alone reads them and says what is wrong with
 * them (rust/crates/ou-auth/src/server_email/environment.rs): here stand
 * their names, and the answer that the page asks the server for.
 */
export enum ServerEmailEnvironmentVariable {
  ServerType = "GLOBAL_EMAIL_SERVER_TYPE",
  FromEmail = "GLOBAL_EMAIL_FROM_EMAIL",
  FromName = "GLOBAL_EMAIL_FROM_NAME",
  SmtpTransport = "GLOBAL_EMAIL_SMTP_TRANSPORT",
  SmtpHost = "GLOBAL_EMAIL_SMTP_HOST",
  SmtpPort = "GLOBAL_EMAIL_SMTP_PORT",
  SmtpRequireTls = "GLOBAL_EMAIL_SMTP_REQUIRE_TLS",
  SmtpAuthType = "GLOBAL_EMAIL_SMTP_AUTH_TYPE",
  SmtpUsername = "GLOBAL_EMAIL_SMTP_USERNAME",
  SmtpPassword = "GLOBAL_EMAIL_SMTP_PASSWORD",
  SmtpOAuthProviderType = "GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE",
  SmtpOAuthClientId = "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID",
  SmtpOAuthClientSecret = "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET",
  SmtpOAuthTokenUrl = "GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL",
  SmtpOAuthScope = "GLOBAL_EMAIL_SMTP_OAUTH_SCOPE",
  SendgridApiKey = "GLOBAL_EMAIL_SENDGRID_API_KEY",
  AmazonSesAuthenticationType = "GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE",
  AmazonSesAccessKeyId = "GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID",
  AmazonSesSecretAccessKey = "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY",
  AmazonSesRegion = "GLOBAL_EMAIL_AMAZON_SES_REGION",
  MailgunApiKey = "GLOBAL_EMAIL_MAILGUN_API_KEY",
  MailgunDomain = "GLOBAL_EMAIL_MAILGUN_DOMAIN",
  MailgunRegion = "GLOBAL_EMAIL_MAILGUN_REGION",
  PostmarkServerToken = "GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN",
  ResendApiKey = "GLOBAL_EMAIL_RESEND_API_KEY",
}

// The variables that hold a password or a key: shown only as whether they are set.
const SERVER_EMAIL_SECRET_VARIABLES: ReadonlyArray<ServerEmailEnvironmentVariable> =
  [
    ServerEmailEnvironmentVariable.SmtpPassword,
    ServerEmailEnvironmentVariable.SmtpOAuthClientSecret,
    ServerEmailEnvironmentVariable.SendgridApiKey,
    ServerEmailEnvironmentVariable.AmazonSesSecretAccessKey,
    ServerEmailEnvironmentVariable.MailgunApiKey,
    ServerEmailEnvironmentVariable.PostmarkServerToken,
    ServerEmailEnvironmentVariable.ResendApiKey,
  ];

/*
 * The choices some of the variables make, each with what the variable is
 * written as. First the transports a mail server of its own sends through.
 */
export type ServerEmailSmtpTransport =
  | MailTransportType.SMTP
  | MailTransportType.MicrosoftGraph;

export const SERVER_EMAIL_SMTP_TRANSPORT_VALUES: Readonly<
  Record<ServerEmailSmtpTransport, string>
> = {
  [MailTransportType.SMTP]: "smtp",
  [MailTransportType.MicrosoftGraph]: "microsoft-graph",
};

export const SERVER_EMAIL_SMTP_AUTH_TYPE_VALUES: Readonly<
  Record<SMTPAuthenticationType, string>
> = {
  [SMTPAuthenticationType.UsernamePassword]: "username-and-password",
  [SMTPAuthenticationType.OAuth]: "oauth",
  [SMTPAuthenticationType.None]: "none",
};

export const SERVER_EMAIL_SMTP_OAUTH_PROVIDER_TYPE_VALUES: Readonly<
  Record<OAuthProviderType, string>
> = {
  [OAuthProviderType.ClientCredentials]: "client-credentials",
  [OAuthProviderType.JWTBearer]: "jwt-bearer",
};

export const SERVER_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE_VALUES: Readonly<
  Record<AmazonSesAuthenticationType, string>
> = {
  [AmazonSesAuthenticationType.AccessKey]: "access-key",
  [AmazonSesAuthenticationType.ServerIamRole]: "server-iam-role",
};

export const SERVER_EMAIL_MAILGUN_REGION_VALUES: Readonly<
  Record<MailgunRegion, string>
> = {
  [MailgunRegion.US]: "us",
  [MailgunRegion.EU]: "eu",
};

// Where the Admin Dashboard asks the server whether the variables set its email.
export const SERVER_EMAIL_ENVIRONMENT_ROUTE: string =
  "/global-config/email-environment";

// One of the variables the chosen settings read, as the Admin Dashboard shows it.
export interface ServerEmailEnvironmentField {
  variable: ServerEmailEnvironmentVariable;
  // What it holds; null for a password or a key, or a variable left empty.
  value: string | null;
  // A password or a key: shown only as whether it is set.
  isSecret: boolean;
  isSet: boolean;
}

/*
 * The variables as the Admin Dashboard is told them (GET
 * /global-config/email-environment): the settings without a password or a
 * key - only whether each is set - and what is wrong with them.
 */
export interface ServerEmailEnvironmentAnswer {
  isSetByEnvironment: boolean;
  serverType: EmailServerType | null;
  // The variables the chosen settings read, in the order the page lists them.
  fields: Array<ServerEmailEnvironmentField>;
  problems: Array<string>;
  ignored: Array<ServerEmailEnvironmentVariable>;
}

// "amazonses" for "Amazon SES", "amazon-ses" and "AMAZON_SES".
const comparable: (value: string) => string = (value: string): string => {
  return value.toLowerCase().replace(/[^a-z]/g, "");
};

export default class ServerEmailEnvironment {
  /*
   * The choice a variable names: the documented value, or the Admin
   * Dashboard's own words for it, in any case and with spaces, hyphens or
   * underscores. The default when it is empty, or null when it names none.
   */
  public static readChoice<T extends string>(
    value: string | undefined,
    values: Readonly<Record<T, string>>,
    defaultChoice: T | null,
  ): T | null {
    const written: string = comparable((value || "").trim());

    if (!written) {
      return defaultChoice;
    }

    for (const choice of Object.keys(values) as Array<T>) {
      if (
        comparable(choice) === written ||
        comparable(values[choice]) === written
      ) {
        return choice;
      }
    }

    return null;
  }

  /*
   * The answer as the Admin Dashboard reads it back. Anything that is not
   * the answer's shape reads as the variables not set, so the page shows
   * the saved settings and their Edit buttons, and the server still refuses
   * a write it must not take.
   */
  public static answerFromJSON(json: unknown): ServerEmailEnvironmentAnswer {
    const data: JSONObject =
      json && typeof json === "object" && !Array.isArray(json)
        ? (json as JSONObject)
        : {};

    const isVariable: (
      variable: unknown,
    ) => variable is ServerEmailEnvironmentVariable = (
      variable: unknown,
    ): variable is ServerEmailEnvironmentVariable => {
      return (
        Object.values(ServerEmailEnvironmentVariable) as Array<unknown>
      ).includes(variable);
    };

    const texts: (key: string) => Array<string> = (
      key: string,
    ): Array<string> => {
      return Array.isArray(data[key])
        ? (data[key] as Array<unknown>).filter(
            (text: unknown): text is string => {
              return typeof text === "string" && text.length > 0;
            },
          )
        : [];
    };

    const serverType: unknown = data["serverType"];

    const fields: Array<ServerEmailEnvironmentField> = Array.isArray(
      data["fields"],
    )
      ? (data["fields"] as Array<unknown>).flatMap(
          (field: unknown): Array<ServerEmailEnvironmentField> => {
            if (!field || typeof field !== "object" || Array.isArray(field)) {
              return [];
            }

            const entry: JSONObject = field as JSONObject;

            if (!isVariable(entry["variable"])) {
              return [];
            }

            const variable: ServerEmailEnvironmentVariable = entry["variable"];
            const isSecret: boolean =
              SERVER_EMAIL_SECRET_VARIABLES.includes(variable);
            const value: unknown = entry["value"];

            return [
              {
                variable: variable,
                // A secret's value is never shown, whatever came back.
                value:
                  !isSecret && typeof value === "string" && value.trim()
                    ? value
                    : null,
                isSecret: isSecret,
                isSet: entry["isSet"] === true,
              },
            ];
          },
        )
      : [];

    return {
      isSetByEnvironment: data["isSetByEnvironment"] === true,
      serverType: (Object.values(EmailServerType) as Array<unknown>).includes(
        serverType,
      )
        ? (serverType as EmailServerType)
        : null,
      fields: fields,
      problems: texts("problems"),
      ignored: texts("ignored").filter(isVariable),
    };
  }
}
