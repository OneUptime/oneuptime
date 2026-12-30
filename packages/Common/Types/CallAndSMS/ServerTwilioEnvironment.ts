import { toCallVoiceValue } from "../Call/CallVoice";
import { JSONObject } from "../JSON";
import CallAndSmsProviderTypes, {
  CallAndSmsProviderType,
} from "./CallAndSmsProviderType";
import { TWILIO_CONFIG_USES, TwilioConfigUse } from "./TwilioConfigUse";

/*
 * WHAT ENVIRONMENT VARIABLES SET OF THE SERVER'S SMS AND CALLS (#7515).
 *
 * An installation that keeps its configuration in code - Helm values,
 * Terraform's helm_release, a config.env kept in git - sets with variables
 * what others choose in Admin Dashboard > Settings > Call and SMS: the
 * server's Twilio account, the voice of its calls, whether projects choose
 * theirs, and the provider that SMS or calls go out through. While one is
 * set, the server sends with what it says, and the page shows that in place
 * of the saved setting, which applies again once the variable is unset.
 *
 * The server reads the variables (rust/crates/ou-notifications/src/
 * telephony_config/). This is what it tells the page of them: what is wrong
 * is said by the variable's name, and a password, a key or a token never.
 */

// The Twilio account's variables, each named beside the field it sets.
export enum ServerTwilioEnvironmentVariable {
  AccountSid = "GLOBAL_TWILIO_ACCOUNT_SID",
  AuthToken = "GLOBAL_TWILIO_AUTH_TOKEN",
  UsedFor = "GLOBAL_TWILIO_USED_FOR",
  PrimaryPhoneNumber = "GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER",
  SecondaryPhoneNumbers = "GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS",
  SmsPhoneNumbers = "GLOBAL_TWILIO_SMS_PHONE_NUMBERS",
}

// Where the Admin Dashboard asks the server what the variables set.
export const SERVER_TWILIO_ENVIRONMENT_ROUTE: string =
  "/global-config/twilio-environment";

// What GLOBAL_SMS_PROVIDER says of SMS, or GLOBAL_CALL_PROVIDER of calls.
export interface ProviderFromEnvironment {
  // Null for one that OneUptime does not know, or cannot send them through.
  provider: CallAndSmsProviderType | null;
  // What is wrong with it or its settings: nothing goes out until it is fixed.
  problem: string | null;
}

export interface ServerTwilioEnvironmentAnswer {
  /*
   * The account: of its auth token only whether there is one. Its problems
   * without isSetByEnvironment are variables that nothing reads, set without
   * GLOBAL_TWILIO_ACCOUNT_SID.
   */
  isSetByEnvironment: boolean;
  usedFor: TwilioConfigUse | null;
  accountSid: string | null;
  hasAuthToken: boolean;
  primaryPhoneNumber: string | null;
  secondaryPhoneNumbers: string | null;
  smsPhoneNumbers: string | null;
  problems: Array<string>;
  /*
   * GLOBAL_TWILIO_CALL_VOICE (#11064), whoever sets the account: the voice
   * it names, none for one OneUptime does not offer.
   */
  isCallVoiceSetByEnvironment: boolean;
  callVoice: string | null;
  callVoiceProblem: string | null;
  /*
   * GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE (#11462): whether it is the
   * switch, and where it puts it, off for a value that is neither true nor
   * false.
   */
  isLetProjectsChooseCallVoiceSetByEnvironment: boolean;
  letProjectsChooseCallVoice: boolean;
  letProjectsChooseCallVoiceProblem: string | null;
  // Null while the variable is not set: the page's provider is the one in use.
  smsProvider: ProviderFromEnvironment | null;
  callProvider: ProviderFromEnvironment | null;
}

const text: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && value.trim() ? value : null;
};

const fields: (value: unknown) => JSONObject | null = (
  value: unknown,
): JSONObject | null => {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as JSONObject)
    : null;
};

const providerFromJSON: (json: unknown) => ProviderFromEnvironment | null = (
  json: unknown,
): ProviderFromEnvironment | null => {
  const data: JSONObject | null = fields(json);

  if (!data) {
    return null;
  }

  const provider: unknown = data["provider"];

  return {
    provider: CallAndSmsProviderTypes.isProviderType(provider)
      ? provider
      : null,
    problem: text(data["problem"]),
  };
};

export default class ServerTwilioEnvironment {
  /*
   * The answer as the page reads it. What the server does not say, or says
   * in another form, is not set: the page shows what is saved, and the
   * server still refuses a save that a variable decides over.
   */
  public static answerFromJSON(json: unknown): ServerTwilioEnvironmentAnswer {
    const data: JSONObject = fields(json) || {};
    const usedFor: unknown = data["usedFor"];
    const isSwitchSet: boolean =
      data["isLetProjectsChooseCallVoiceSetByEnvironment"] === true;

    return {
      isSetByEnvironment: data["isSetByEnvironment"] === true,
      usedFor: (TWILIO_CONFIG_USES as ReadonlyArray<unknown>).includes(usedFor)
        ? (usedFor as TwilioConfigUse)
        : null,
      accountSid: text(data["accountSid"]),
      hasAuthToken: data["hasAuthToken"] === true,
      primaryPhoneNumber: text(data["primaryPhoneNumber"]),
      secondaryPhoneNumbers: text(data["secondaryPhoneNumbers"]),
      smsPhoneNumbers: text(data["smsPhoneNumbers"]),
      problems: Array.isArray(data["problems"])
        ? (data["problems"] as Array<unknown>).filter(
            (problem: unknown): problem is string => {
              return text(problem) !== null;
            },
          )
        : [],
      isCallVoiceSetByEnvironment: data["isCallVoiceSetByEnvironment"] === true,
      // Only a voice of OneUptime's list: anything else reads as none.
      callVoice: toCallVoiceValue(data["callVoice"]) || null,
      callVoiceProblem: text(data["callVoiceProblem"]),
      isLetProjectsChooseCallVoiceSetByEnvironment: isSwitchSet,
      letProjectsChooseCallVoice:
        isSwitchSet && data["letProjectsChooseCallVoice"] === true,
      letProjectsChooseCallVoiceProblem: text(
        data["letProjectsChooseCallVoiceProblem"],
      ),
      smsProvider: providerFromJSON(data["smsProvider"]),
      callProvider: providerFromJSON(data["callProvider"]),
    };
  }
}
