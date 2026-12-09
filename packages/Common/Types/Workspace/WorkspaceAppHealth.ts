import { JSONObject } from "../JSON";
import { translationKey } from "../Translator";

/*
 * THE SLACK AND MICROSOFT TEAMS APPS THIS SERVER RUNS WITH (#12944).
 *
 * A self-hosted server runs its own Slack app (SLACK_APP_CLIENT_ID,
 * SLACK_APP_CLIENT_SECRET, SLACK_APP_SIGNING_SECRET) and its own Microsoft
 * Entra app for Teams (MICROSOFT_TEAMS_APP_CLIENT_ID, _CLIENT_SECRET,
 * _TENANT_ID). Either can break for every project at once, and only the
 * log said so, a line a request:
 *
 *   - Teams: an Entra client secret expires, 24 months after it is made at
 *     the most and often after 6. Entra then refuses the bot's token
 *     request (AADSTS7000222), and every project's Teams posts fail;
 *   - Slack: a wrong or rotated signing secret makes the server refuse every
 *     button press, slash command and event Slack sends, and a wrong client
 *     ID or secret every connection and sign-in.
 *
 * So the server remembers how its apps fare, an entry an app in GlobalConfig
 * (slackAppHealth, microsoftTeamsAppHealth), written as it learns it
 * (Server/Utils/Workspace/WorkspaceAppHealthStatus):
 *
 *   - Slack's requests (SlackAuthorization): accepted, or refused because
 *     their signature does not match. Refused for 10 minutes or more - three
 *     times at least, and none accepted since the first - says the signing
 *     secret is wrong. Only a refused request that names a Slack workspace
 *     or Enterprise organization a project on this server is connected to
 *     counts (#13058): Slack's routes are public, and anyone can send a
 *     request whose signature does not match;
 *   - Slack's token exchanges, a project connecting Slack and a person
 *     signing in with it: refused with invalid_client_id or
 *     bad_client_secret, the app's own credentials;
 *   - the Teams bot's token requests to Microsoft Entra ID, those every
 *     project's posts make and the server's own check (CheckMicrosoftTeamsApp,
 *     once a day, and once an hour while it fails): Entra's refusal, by its
 *     AADSTS code;
 *   - the Teams bot's posts (WorkspaceBrokenState): the Bot Framework
 *     refusing the bot itself, with a 401 or BotNotRegistered, until a post
 *     goes out (#13054). Every project posts as the one bot, so that is the
 *     server's to put right, never a project's connection;
 *   - what Teams sends the bot (BotFrameworkIncomingTokens): the bot
 *     refusing every activity's token because it is for another app ID
 *     than MICROSOFT_TEAMS_APP_CLIENT_ID, or from the Bot Framework of the
 *     other Azure cloud (#13057). Entra signs the bot in all the same, so
 *     nothing else shows it. Only a token whose signature the Bot Framework
 *     made counts, from a tenant a project here is connected to - anyone
 *     can send the route a token - and only several of them, with none
 *     accepted since the first.
 *
 * News is written at once, the same news at most once an hour. Each entry is
 * marked with keyed hashes of the settings it was learned with, so settings
 * changed since read as not checked yet. What is kept is OneUptime's words
 * and the provider's error code - with Entra's first sentence for a refusal
 * OneUptime has no words for - never a secret.
 *
 * Read by the server setup checklist (its optional check, Slack and
 * Microsoft Teams) and by OneUptime Health, which words each problem with
 * its fix, and so by `npm run doctor`.
 *
 * Pure, with no Node or browser APIs.
 */

export enum WorkspaceApp {
  Slack = "slack",
  MicrosoftTeams = "microsoft-teams",
}

// Where an app stands.
export enum WorkspaceAppState {
  // None of its settings is set.
  NotSetUp = "not-set-up",
  // Set, and nothing has shown yet whether it works with these settings.
  Untested = "untested",
  Working = "working",
  // Set, and it does not work: why is in its failures.
  Failing = "failing",
}

// What is wrong with an app, each with words and a fix of its own.
export enum WorkspaceAppProblem {
  // One of the app's settings is set, and another is not.
  SettingMissing = "setting-missing",
  // Slack's requests are refused: their signature does not match SLACK_APP_SIGNING_SECRET.
  SigningSecretRefused = "signing-secret-refused",
  // Slack refused the app's client ID or secret in a token exchange.
  ClientCredentialsRefused = "client-credentials-refused",
  // Microsoft Entra ID refuses the Teams app's sign-in: its client secret expired (AADSTS7000222),
  SecretExpired = "secret-expired",
  // is not one of the app's secrets (AADSTS7000215),
  SecretInvalid = "secret-invalid",
  // names an app the tenant does not have (AADSTS700016),
  AppNotFound = "app-not-found",
  // names no tenant Entra knows (AADSTS90002, AADSTS900023),
  TenantNotFound = "tenant-not-found",
  // is of an app that is disabled (AADSTS7000112),
  AppDisabled = "app-disabled",
  // or for a reason OneUptime has no words of its own for.
  SignInRefused = "sign-in-refused",
  // The Bot Framework refuses the Teams bot's posts, every project's: 401, BotNotRegistered (#13054).
  BotRefused = "bot-refused",
  // Teams sends the bot tokens for another app ID than MICROSOFT_TEAMS_APP_CLIENT_ID (#13057),
  BotAppIdMismatch = "bot-app-id-mismatch",
  // or from the Bot Framework of the other Azure cloud than MICROSOFT_TEAMS_CLOUD names.
  BotCloudMismatch = "bot-cloud-mismatch",
}

/*
 * What the server keeps of its Slack app (GlobalConfig.slackAppHealth), in
 * two halves: the requests Slack sends, checked against
 * SLACK_APP_SIGNING_SECRET, and the token exchanges, made with
 * SLACK_APP_CLIENT_ID and _SECRET. Each half is marked with a keyed hash of
 * its settings (WorkspaceAppHealthStatus), and read as nothing known once
 * they change.
 */
export interface SlackAppHealthEntry {
  signingSecretFingerprint: string | null;
  // The last request whose signature matched, written at most once an hour.
  lastAcceptedAt: string | null;
  // The refusals since the last request accepted: the first, the last, how many were noted.
  refusedSince: string | null;
  lastRefusedAt: string | null;
  refusedCount: number;
  /*
   * Noted since only refusals of requests that name a workspace this server
   * is connected to count (#13058). A run noted before, which forged
   * requests could have made, is not read.
   */
  refusalsOfConnectedWorkspaces: boolean;
  clientFingerprint: string | null;
  // The last token exchange Slack took, written at most once an hour.
  lastExchangedAt: string | null;
  // Since when Slack refuses the app's credentials, and its error.
  exchangeFailingSince: string | null;
  lastExchangeFailedAt: string | null;
  exchangeError: string | null;
}

/*
 * What the server keeps of its Microsoft Teams app
 * (GlobalConfig.microsoftTeamsAppHealth), marked with a keyed hash of
 * MICROSOFT_TEAMS_APP_CLIENT_ID, _CLIENT_SECRET and _TENANT_ID.
 */
export interface MicrosoftTeamsAppHealthEntry {
  fingerprint: string | null;
  // The last token Microsoft Entra ID gave, written at most once an hour.
  lastSignedInAt: string | null;
  // Since when Entra refuses the app's sign-in, and why.
  failingSince: string | null;
  lastFailedAt: string | null;
  problem: WorkspaceAppProblem | null;
  // Entra's code, AADSTS7000222, and its first sentence.
  errorCode: string | null;
  errorDescription: string | null;
  // The server's own check: when it last asked, and why it could not.
  lastCheckedAt: string | null;
  checkProblem: string | null;
  /*
   * Since when the Bot Framework refuses the bot's posts, and its answer:
   * "401 Unauthorized", "403 BotNotRegistered" (#13054). Entra signed the
   * bot in, and the Azure Bot the posts go through does not take it.
   */
  botRefusedSince: string | null;
  lastBotRefusedAt: string | null;
  botRefusal: string | null;
  /*
   * The tokens of what Teams sends the bot that it refused (#13057), each
   * signed by the Bot Framework: the first, the last, how many were noted,
   * why, and the token's own word for it - the app ID it is for, or the
   * Bot Framework that issued it. Marked with a keyed hash of the settings
   * the bot checks a token with (MICROSOFT_TEAMS_APP_CLIENT_ID and
   * MICROSOFT_TEAMS_CLOUD), not those the rest is marked with: a new client
   * secret changes nothing here.
   */
  incomingFingerprint: string | null;
  incomingRefusedSince: string | null;
  lastIncomingRefusedAt: string | null;
  incomingRefusedCount: number;
  incomingProblem: WorkspaceAppProblem | null;
  incomingRefusal: string | null;
}

/*
 * Microsoft Entra ID's answer to a token request that failed, as
 * readEntraError reads what MSAL threw: a refusal of the app's credentials
 * - something to fix - or no answer at all (the network, the proxy, Entra
 * itself unavailable), which says nothing about them.
 */
export interface EntraErrorReading {
  isRefusal: boolean;
  problem: WorkspaceAppProblem | null;
  code: string | null;
  description: string | null;
  // Why no answer came, when it is not a refusal: short, for the checklist.
  detail: string | null;
}

// How a Teams token request went.
export type MicrosoftTeamsSignInOutcome =
  | { isSignedIn: true }
  | { isSignedIn: false; error: EntraErrorReading };

/*
 * How the Teams bot's posts of a message went, as the Bot Framework
 * answered (#13054): one went out, or the bot itself was refused.
 */
export type MicrosoftTeamsPostOutcome =
  | { isPosted: true }
  | { isPosted: false; refusal: string };

/*
 * How the bot's check of a token Teams sent went (#13057): accepted, or
 * refused although the Bot Framework signed it, and why - with the app ID
 * the token is for, or the Bot Framework that issued it.
 */
export type MicrosoftTeamsIncomingOutcome =
  | { isAccepted: true }
  | {
      isAccepted: false;
      problem:
        | WorkspaceAppProblem.BotAppIdMismatch
        | WorkspaceAppProblem.BotCloudMismatch;
      refusal: string;
    };

// How a Slack token exchange went.
export type SlackExchangeOutcome =
  | { isExchanged: true }
  | { isExchanged: false; error: string };

// One thing wrong with an app.
export interface WorkspaceAppFailure {
  problem: WorkspaceAppProblem;
  // Since when, as an ISO date: none for a setting that is not set.
  since: string | null;
  // The provider's own code: bad_client_secret, AADSTS7000222.
  code: string | null;
  // Entra's first sentence, for a refusal OneUptime has no words for.
  error: string | null;
  // The settings that are not set, by their variables' names: SLACK_APP_CLIENT_ID, SLACK_APP_CLIENT_SECRET.
  setting: string | null;
  // The app ID the server runs with, beside the one Teams' tokens are for (#13057): no secret.
  appId?: string | null | undefined;
}

// An app, where it stands, for the checklist and OneUptime Health.
export interface WorkspaceAppStatus {
  app: WorkspaceApp;
  state: WorkspaceAppState;
  failures: Array<WorkspaceAppFailure>;
  // When it last worked: a request accepted, a token exchanged or given.
  lastWorkedAt: string | null;
  // Teams: when the server last checked the app, and why it could not.
  lastCheckedAt: string | null;
  checkProblem: string | null;
}

// A setting of an app, by its variable's name, and whether it is set.
export interface WorkspaceAppSetting {
  name: string;
  isSet: boolean;
}

// A finding of OneUptime Health, before InstallationHealth makes it one.
export interface WorkspaceAppFinding {
  app: WorkspaceApp;
  problem: WorkspaceAppProblem;
  title: string;
  words: string;
  fix: string;
  values: Record<string, string>;
  times: Record<string, string>;
  guidePath: string;
}

// A line the checklist's row says of an app: an English template, its values and times.
export interface WorkspaceAppSetupLine {
  template: string;
  values: Record<string, string>;
  times: Record<string, string>;
}

// How long refusals of Slack's requests last before they say the signing secret is wrong.
export const SLACK_REFUSALS_FAILING_AFTER_MS: number = 10 * 60 * 1000;

// And how many there have to be: a stray request or two is no pattern.
export const SLACK_REFUSALS_FAILING_COUNT: number = 3;

/*
 * Refusals more than an hour apart, while they do not say the signing
 * secret is wrong yet, are not one run of them: the next starts again.
 */
export const SLACK_REFUSALS_GAP_MS: number = 60 * 60 * 1000;

// A refusal that changes nothing is noted at most this often, to count them.
export const SLACK_REFUSAL_NOTE_INTERVAL_MS: number = 5 * 60 * 1000;

/*
 * A Slack workspace's or Enterprise organization's id, as Slack writes it
 * (T0123ABCD, E0123ABCD), and the most a refused request is looked up by:
 * a workspace and its organization, each once.
 */
const SLACK_WORKSPACE_ID: RegExp = /^[A-Z][A-Z0-9]{1,31}$/;
const MAX_SLACK_WORKSPACE_IDS: number = 4;

// The same news is written again at most once an hour.
export const WORKSPACE_APP_REWRITE_INTERVAL_MS: number = 60 * 60 * 1000;

// The server checks its Teams app once a day, when nothing else has.
export const MICROSOFT_TEAMS_CHECK_INTERVAL_MS: number = 24 * 60 * 60 * 1000;

// And once an hour while it fails, or while it could not check.
export const MICROSOFT_TEAMS_RECHECK_INTERVAL_MS: number = 60 * 60 * 1000;

/*
 * How many tokens of what Teams sends the bot has to refuse, each signed by
 * the Bot Framework and none accepted since the first, before they say its
 * settings do not match the Azure Bot (#13057): one could be a stray. Each
 * is noted until then, however close together.
 */
export const MICROSOFT_TEAMS_INCOMING_REFUSALS_FAILING_COUNT: number = 3;

// After that, a refusal for another reason or app ID is noted at most this often.
export const MICROSOFT_TEAMS_INCOMING_NOTE_INTERVAL_MS: number = 5 * 60 * 1000;

// The settings of each app, by their variables' names, in the order they are read.
export const WORKSPACE_APP_SETTING_NAMES: Readonly<
  Record<WorkspaceApp, ReadonlyArray<string>>
> = {
  [WorkspaceApp.Slack]: [
    "SLACK_APP_CLIENT_ID",
    "SLACK_APP_CLIENT_SECRET",
    "SLACK_APP_SIGNING_SECRET",
  ],
  [WorkspaceApp.MicrosoftTeams]: [
    "MICROSOFT_TEAMS_APP_CLIENT_ID",
    "MICROSOFT_TEAMS_APP_CLIENT_SECRET",
    "MICROSOFT_TEAMS_APP_TENANT_ID",
  ],
};

// The apps' own names: titles of OneUptime Health's findings.
export const WORKSPACE_APP_TITLES: Readonly<Record<WorkspaceApp, string>> = {
  [WorkspaceApp.Slack]: translationKey("Slack"),
  [WorkspaceApp.MicrosoftTeams]: translationKey("Microsoft Teams"),
};

// The checklist's check, both apps.
export const WORKSPACE_APPS_TITLE: string = translationKey(
  "Slack and Microsoft Teams",
);

/*
 * Each app's guides, served by this server: how to set it up, and what to
 * do when OneUptime Health says it does not work.
 */
export const WORKSPACE_APP_GUIDES: Readonly<
  Record<WorkspaceApp, { setUp: string; fix: string }>
> = {
  [WorkspaceApp.Slack]: {
    setUp: "/docs/self-hosted/slack-integration",
    fix: "/docs/self-hosted/slack-integration#when-oneuptime-health-says-the-slack-app-does-not-work",
  },
  [WorkspaceApp.MicrosoftTeams]: {
    setUp: "/docs/self-hosted/microsoft-teams-integration",
    fix: "/docs/self-hosted/microsoft-teams-integration#when-oneuptime-health-says-the-microsoft-teams-app-does-not-work",
  },
};

/*
 * What each problem says, and its fix, in English with {{placeholders}}:
 * {{since}} a time, {{code}} the provider's code, {{error}} Entra's
 * sentence, {{setting}} the variables' names, {{app}} the app's name. A fix
 * uses no value its words do not.
 */
export const WORKSPACE_APP_PROBLEM_WORDS: Readonly<
  Record<WorkspaceAppProblem, { words: string; fix: string }>
> = {
  [WorkspaceAppProblem.SettingMissing]: {
    words: translationKey(
      "The {{app}} app is only partly set up, so it does not fully work in any project. Not set: {{setting}}.",
    ),
    fix: translationKey(
      "Set {{setting}} in config.env or your Helm values, then restart OneUptime.",
    ),
  },
  [WorkspaceAppProblem.SigningSecretRefused]: {
    words: translationKey(
      "OneUptime has refused Slack's requests since {{since}}: their signature does not match SLACK_APP_SIGNING_SECRET, so buttons, slash commands and events from Slack do nothing in any project.",
    ),
    fix: translationKey(
      "Set SLACK_APP_SIGNING_SECRET (Helm: slackApp.signingSecret) to the Signing Secret under Basic Information on your Slack app's page at api.slack.com, then restart OneUptime.",
    ),
  },
  [WorkspaceAppProblem.ClientCredentialsRefused]: {
    words: translationKey(
      "Slack has refused the Slack app's client ID or secret since {{since}} ({{code}}), so no project can connect Slack and nobody can sign in with it.",
    ),
    fix: translationKey(
      "Set SLACK_APP_CLIENT_ID and SLACK_APP_CLIENT_SECRET (Helm: slackApp.clientId and slackApp.clientSecret) to the Client ID and Client Secret under Basic Information on your Slack app's page at api.slack.com, then restart OneUptime.",
    ),
  },
  [WorkspaceAppProblem.SecretExpired]: {
    words: translationKey(
      "The Microsoft Teams app's client secret has expired: Microsoft Entra ID has refused it since {{since}} ({{code}}), so OneUptime cannot post to Microsoft Teams in any project.",
    ),
    fix: translationKey(
      "Create a new client secret under Certificates & secrets of the app's registration in Microsoft Entra ID, set MICROSOFT_TEAMS_APP_CLIENT_SECRET (Helm: microsoftTeamsApp.clientSecret) to its value, then restart OneUptime.",
    ),
  },
  [WorkspaceAppProblem.SecretInvalid]: {
    words: translationKey(
      "Microsoft Entra ID has refused the Microsoft Teams app's client secret since {{since}} ({{code}}): it is not one of the app's secrets, so OneUptime cannot post to Microsoft Teams in any project.",
    ),
    fix: translationKey(
      "Set MICROSOFT_TEAMS_APP_CLIENT_SECRET (Helm: microsoftTeamsApp.clientSecret) to the secret's Value, not its Secret ID, from Certificates & secrets in Microsoft Entra ID, then restart OneUptime.",
    ),
  },
  [WorkspaceAppProblem.AppNotFound]: {
    words: translationKey(
      "Microsoft Entra ID has not found the Microsoft Teams app since {{since}} ({{code}}), so OneUptime cannot post to Microsoft Teams in any project.",
    ),
    fix: translationKey(
      "Set MICROSOFT_TEAMS_APP_CLIENT_ID to the app's Application (client) ID and MICROSOFT_TEAMS_APP_TENANT_ID to its Directory (tenant) ID, from the app's Overview in Microsoft Entra ID, then restart OneUptime.",
    ),
  },
  [WorkspaceAppProblem.TenantNotFound]: {
    words: translationKey(
      "Microsoft Entra ID has not found the tenant MICROSOFT_TEAMS_APP_TENANT_ID names since {{since}} ({{code}}), so OneUptime cannot post to Microsoft Teams in any project.",
    ),
    fix: translationKey(
      "Set MICROSOFT_TEAMS_APP_TENANT_ID (Helm: microsoftTeamsApp.tenantId) to the Directory (tenant) ID on the app's Overview in Microsoft Entra ID, then restart OneUptime.",
    ),
  },
  [WorkspaceAppProblem.AppDisabled]: {
    words: translationKey(
      "The Microsoft Teams app is disabled in Microsoft Entra ID: its sign-in has been refused since {{since}} ({{code}}), so OneUptime cannot post to Microsoft Teams in any project.",
    ),
    fix: translationKey(
      "Under Enterprise applications in Microsoft Entra ID, open the app's Properties and set Enabled for users to sign-in to Yes.",
    ),
  },
  [WorkspaceAppProblem.SignInRefused]: {
    words: translationKey(
      "Microsoft Entra ID has refused the Microsoft Teams app's sign-in since {{since}} ({{error}}), so OneUptime cannot post to Microsoft Teams in any project.",
    ),
    fix: translationKey(
      "Check MICROSOFT_TEAMS_APP_CLIENT_ID, MICROSOFT_TEAMS_APP_CLIENT_SECRET and MICROSOFT_TEAMS_APP_TENANT_ID against the app's registration in Microsoft Entra ID, then restart OneUptime.",
    ),
  },
  [WorkspaceAppProblem.BotRefused]: {
    words: translationKey(
      "The Bot Framework has refused the Microsoft Teams bot since {{since}} ({{code}}), so OneUptime cannot post to Microsoft Teams in any project.",
    ),
    fix: translationKey(
      "Open the Azure Bot in the Azure portal: its Configuration must show MICROSOFT_TEAMS_APP_CLIENT_ID as its Microsoft App ID and MICROSOFT_TEAMS_APP_TENANT_ID as its App Tenant ID, its type of app must be Single Tenant, and Microsoft Teams must be one of its Channels. The finding clears at the next post that goes out.",
    ),
  },
  [WorkspaceAppProblem.BotAppIdMismatch]: {
    words: translationKey(
      "Microsoft Teams has sent this server messages for the app ID {{code}} since {{since}}, not for MICROSOFT_TEAMS_APP_CLIENT_ID ({{appId}}), so the bot refuses them: buttons, commands and install events from Teams do nothing in any project.",
    ),
    fix: translationKey(
      "In the Azure portal, open the Azure Bot whose messaging endpoint is this server: its Configuration shows the Microsoft App ID Teams' messages are for. Set MICROSOFT_TEAMS_APP_CLIENT_ID, MICROSOFT_TEAMS_APP_CLIENT_SECRET and MICROSOFT_TEAMS_APP_TENANT_ID to that app's registration, then restart OneUptime. The finding clears when the bot next accepts a message from Teams: send it one.",
    ),
  },
  [WorkspaceAppProblem.BotCloudMismatch]: {
    words: translationKey(
      "Microsoft Teams has sent this server messages from the Bot Framework of another Azure cloud ({{code}}) since {{since}}, not the one MICROSOFT_TEAMS_CLOUD names, so the bot refuses them: buttons, commands and install events from Teams do nothing in any project.",
    ),
    fix: translationKey(
      "Set MICROSOFT_TEAMS_CLOUD (Helm: microsoftTeamsApp.cloud) to the cloud your Azure Bot is in: leave it empty, or set gcc, for Azure's public cloud; set gcc-high or dod for Azure Government. Then restart OneUptime. The finding clears when the bot next accepts a message from Teams: send it one.",
    ),
  },
};

// What the checklist's row says of an app that is not failing.
export const WORKSPACE_APP_SETUP_WORDS: {
  lastWorked: string;
  slackNotChecked: string;
  microsoftTeamsNotChecked: string;
  microsoftTeamsCouldNotCheck: string;
} = {
  lastWorked: translationKey("{{app}} last worked on {{time}}."),
  slackNotChecked: translationKey(
    "Slack is checked once it sends this server a request, such as a button press.",
  ),
  microsoftTeamsNotChecked: translationKey(
    "OneUptime checks the Microsoft Teams app within the hour.",
  ),
  microsoftTeamsCouldNotCheck: translationKey(
    "OneUptime could not check the Microsoft Teams app on {{time}}: {{problem}}",
  ),
};

/*
 * Entra's codes OneUptime has words for. Any other code Entra refuses a
 * sign-in with is SignInRefused, with Entra's own first sentence.
 */
const ENTRA_PROBLEMS: Readonly<Record<string, WorkspaceAppProblem>> = {
  AADSTS7000222: WorkspaceAppProblem.SecretExpired,
  AADSTS7000215: WorkspaceAppProblem.SecretInvalid,
  AADSTS700016: WorkspaceAppProblem.AppNotFound,
  AADSTS90002: WorkspaceAppProblem.TenantNotFound,
  AADSTS900023: WorkspaceAppProblem.TenantNotFound,
  AADSTS7000112: WorkspaceAppProblem.AppDisabled,
};

/*
 * The OAuth errors a refusal of the app's own credentials comes as. Any
 * other error with no AADSTS code - server_error, temporarily_unavailable,
 * MSAL's network_error, a proxy's refusal - says nothing about them.
 */
const ENTRA_REFUSAL_ERRORS: ReadonlyArray<string> = [
  "invalid_client",
  "unauthorized_client",
  "invalid_request",
  "invalid_grant",
  "invalid_scope",
];

// An AADSTS code's number, as MSAL keeps it apart (errorNo): 7000222.
const ENTRA_ERROR_NUMBER: RegExp = /^\d{4,}$/;

// Slack's errors for the app's own client ID and secret.
const SLACK_CLIENT_ERRORS: ReadonlyArray<string> = [
  "invalid_client_id",
  "bad_client_secret",
];

const MAX_TEXT_LENGTH: number = 300;
const MAX_COUNT: number = 1000000;

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const readDate: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const date: Date = new Date(value);

  return Number.isNaN(date.getTime()) ? null : date.toISOString();
};

const readText: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.replace(/\s+/g, " ").trim();

  return text ? text.slice(0, MAX_TEXT_LENGTH) : null;
};

const readCount: (value: unknown) => number = (value: unknown): number => {
  return typeof value === "number" &&
    Number.isInteger(value) &&
    value >= 0 &&
    value <= MAX_COUNT
    ? value
    : 0;
};

const isProblem: (value: unknown) => value is WorkspaceAppProblem = (
  value: unknown,
): value is WorkspaceAppProblem => {
  return Object.values(WorkspaceAppProblem).includes(
    value as WorkspaceAppProblem,
  );
};

// Milliseconds since a date, or null when there is none.
const ageOf: (iso: string | null, now: Date) => number | null = (
  iso: string | null,
  now: Date,
): number | null => {
  if (!iso) {
    return null;
  }

  const time: number = new Date(iso).getTime();

  return Number.isNaN(time) ? null : now.getTime() - time;
};

// The later of two dates, either of which may be none.
const laterOf: (
  first: string | null,
  second: string | null,
) => string | null = (
  first: string | null,
  second: string | null,
): string | null => {
  if (!first || !second) {
    return first || second;
  }

  return new Date(first).getTime() >= new Date(second).getTime()
    ? first
    : second;
};

const EMPTY_SLACK_ENTRY: SlackAppHealthEntry = {
  signingSecretFingerprint: null,
  lastAcceptedAt: null,
  refusedSince: null,
  lastRefusedAt: null,
  refusedCount: 0,
  refusalsOfConnectedWorkspaces: false,
  clientFingerprint: null,
  lastExchangedAt: null,
  exchangeFailingSince: null,
  lastExchangeFailedAt: null,
  exchangeError: null,
};

const EMPTY_TEAMS_ENTRY: MicrosoftTeamsAppHealthEntry = {
  fingerprint: null,
  lastSignedInAt: null,
  failingSince: null,
  lastFailedAt: null,
  problem: null,
  errorCode: null,
  errorDescription: null,
  lastCheckedAt: null,
  checkProblem: null,
  botRefusedSince: null,
  lastBotRefusedAt: null,
  botRefusal: null,
  incomingFingerprint: null,
  incomingRefusedSince: null,
  lastIncomingRefusedAt: null,
  incomingRefusedCount: 0,
  incomingProblem: null,
  incomingRefusal: null,
};

// What Teams' refused tokens can say (#13057): no other problem is read back from them.
const INCOMING_PROBLEMS: ReadonlyArray<WorkspaceAppProblem> = [
  WorkspaceAppProblem.BotAppIdMismatch,
  WorkspaceAppProblem.BotCloudMismatch,
];

// The refusals of Teams' tokens, as an entry's own: none, when none are noted.
const NO_INCOMING_REFUSALS: Pick<
  MicrosoftTeamsAppHealthEntry,
  | "incomingRefusedSince"
  | "lastIncomingRefusedAt"
  | "incomingRefusedCount"
  | "incomingProblem"
  | "incomingRefusal"
> = {
  incomingRefusedSince: null,
  lastIncomingRefusedAt: null,
  incomingRefusedCount: 0,
  incomingProblem: null,
  incomingRefusal: null,
};

export default class WorkspaceAppHealthUtil {
  // The Slack app's entry, read whole from whatever was stored.
  public static readSlackEntry(value: unknown): SlackAppHealthEntry {
    if (!isObject(value)) {
      return { ...EMPTY_SLACK_ENTRY };
    }

    /*
     * A run of refusals noted before only requests naming a workspace this
     * server is connected to counted (#13058) is not read: forged requests
     * could have made it. The next refusal that counts starts one again.
     */
    const isRunCounted: boolean =
      value["refusalsOfConnectedWorkspaces"] === true;

    return {
      signingSecretFingerprint: readText(value["signingSecretFingerprint"]),
      lastAcceptedAt: readDate(value["lastAcceptedAt"]),
      refusedSince: isRunCounted ? readDate(value["refusedSince"]) : null,
      lastRefusedAt: isRunCounted ? readDate(value["lastRefusedAt"]) : null,
      refusedCount: isRunCounted ? readCount(value["refusedCount"]) : 0,
      refusalsOfConnectedWorkspaces: isRunCounted,
      clientFingerprint: readText(value["clientFingerprint"]),
      lastExchangedAt: readDate(value["lastExchangedAt"]),
      exchangeFailingSince: readDate(value["exchangeFailingSince"]),
      lastExchangeFailedAt: readDate(value["lastExchangeFailedAt"]),
      exchangeError: readText(value["exchangeError"]),
    };
  }

  // The Microsoft Teams app's entry, read whole from whatever was stored.
  public static readMicrosoftTeamsEntry(
    value: unknown,
  ): MicrosoftTeamsAppHealthEntry {
    if (!isObject(value)) {
      return { ...EMPTY_TEAMS_ENTRY };
    }

    /*
     * Refusals of Teams' tokens are read whole or not at all (#13057): a
     * run without its start, or for a reason they cannot say, is none.
     */
    const incomingProblem: unknown = value["incomingProblem"];
    const incomingRefusedSince: string | null = readDate(
      value["incomingRefusedSince"],
    );
    const lastIncomingRefusedAt: string | null = readDate(
      value["lastIncomingRefusedAt"],
    );
    const isIncomingRun: boolean =
      Boolean(incomingRefusedSince && lastIncomingRefusedAt) &&
      INCOMING_PROBLEMS.includes(incomingProblem as WorkspaceAppProblem);

    return {
      fingerprint: readText(value["fingerprint"]),
      lastSignedInAt: readDate(value["lastSignedInAt"]),
      failingSince: readDate(value["failingSince"]),
      lastFailedAt: readDate(value["lastFailedAt"]),
      problem: isProblem(value["problem"]) ? value["problem"] : null,
      errorCode: readText(value["errorCode"]),
      errorDescription: readText(value["errorDescription"]),
      lastCheckedAt: readDate(value["lastCheckedAt"]),
      checkProblem: readText(value["checkProblem"]),
      botRefusedSince: readDate(value["botRefusedSince"]),
      lastBotRefusedAt: readDate(value["lastBotRefusedAt"]),
      botRefusal: readText(value["botRefusal"]),
      incomingFingerprint: readText(value["incomingFingerprint"]),
      ...(isIncomingRun
        ? {
            incomingRefusedSince: incomingRefusedSince,
            lastIncomingRefusedAt: lastIncomingRefusedAt,
            incomingRefusedCount: readCount(value["incomingRefusedCount"]),
            incomingProblem: incomingProblem as WorkspaceAppProblem,
            incomingRefusal: readText(value["incomingRefusal"]),
          }
        : NO_INCOMING_REFUSALS),
    };
  }

  public static toJSON(
    entry: SlackAppHealthEntry | MicrosoftTeamsAppHealthEntry,
  ): JSONObject {
    return JSON.parse(JSON.stringify(entry)) as JSONObject;
  }

  /*
   * The Slack entry, as far as it was learned with the settings the server
   * runs with now: a half learned with others reads as nothing known, and
   * is marked with the settings now, for the next write.
   */
  public static getCurrentSlackEntry(
    entry: SlackAppHealthEntry,
    fingerprints: { signingSecret: string; client: string },
  ): SlackAppHealthEntry {
    const current: SlackAppHealthEntry = { ...entry };

    if (entry.signingSecretFingerprint !== fingerprints.signingSecret) {
      current.signingSecretFingerprint = fingerprints.signingSecret;
      current.lastAcceptedAt = null;
      current.refusedSince = null;
      current.lastRefusedAt = null;
      current.refusedCount = 0;
      current.refusalsOfConnectedWorkspaces = false;
    }

    if (entry.clientFingerprint !== fingerprints.client) {
      current.clientFingerprint = fingerprints.client;
      current.lastExchangedAt = null;
      current.exchangeFailingSince = null;
      current.lastExchangeFailedAt = null;
      current.exchangeError = null;
    }

    return current;
  }

  /*
   * The Teams entry, as far as it was learned with the settings now. Given
   * the fingerprint of the settings the bot checks Teams' tokens with, the
   * refusals of those tokens (#13057) are judged by it alone: kept when
   * only the client secret or tenant changed, read as none when the app ID
   * or the cloud did.
   */
  public static getCurrentMicrosoftTeamsEntry(
    entry: MicrosoftTeamsAppHealthEntry,
    fingerprint: string,
    incomingFingerprint?: string | undefined,
  ): MicrosoftTeamsAppHealthEntry {
    const current: MicrosoftTeamsAppHealthEntry =
      entry.fingerprint === fingerprint
        ? { ...entry }
        : { ...EMPTY_TEAMS_ENTRY, fingerprint: fingerprint };

    if (incomingFingerprint === undefined) {
      return current;
    }

    if (entry.incomingFingerprint !== incomingFingerprint) {
      return {
        ...current,
        incomingFingerprint: incomingFingerprint,
        ...NO_INCOMING_REFUSALS,
      };
    }

    return {
      ...current,
      incomingFingerprint: entry.incomingFingerprint,
      incomingRefusedSince: entry.incomingRefusedSince,
      lastIncomingRefusedAt: entry.lastIncomingRefusedAt,
      incomingRefusedCount: entry.incomingRefusedCount,
      incomingProblem: entry.incomingProblem,
      incomingRefusal: entry.incomingRefusal,
    };
  }

  /*
   * The Slack workspace and Enterprise organization ids a refused request
   * names (SlackAuthorization), as Slack writes them - T0123ABCD,
   * E0123ABCD - each once, and a few at most: anything else names nothing.
   */
  public static readSlackWorkspaceIds(value: unknown): Array<string> {
    if (!Array.isArray(value)) {
      return [];
    }

    const ids: Array<string> = [];

    for (const item of value) {
      const id: string = typeof item === "string" ? item.trim() : "";

      if (SLACK_WORKSPACE_ID.test(id) && !ids.includes(id)) {
        ids.push(id);
      }

      if (ids.length >= MAX_SLACK_WORKSPACE_IDS) {
        break;
      }
    }

    return ids;
  }

  /*
   * Whether a request refused for its signature counts toward "the signing
   * secret is wrong" (#13058): only one that names a Slack workspace or
   * Enterprise organization a project on this server is connected to,
   * which a stranger would have to know. Its timestamp and signature are
   * headers anyone can write, and Slack's routes are public, so any other
   * refusal could be anyone's: noise that says nothing of the secret.
   */
  public static isRefusalCounted(data: {
    workspaceIds: unknown;
    connectedWorkspaceIds: ReadonlySet<string>;
  }): boolean {
    return WorkspaceAppHealthUtil.readSlackWorkspaceIds(data.workspaceIds).some(
      (id: string): boolean => {
        return data.connectedWorkspaceIds.has(id);
      },
    );
  }

  /*
   * Whether Slack's requests say the signing secret is wrong: refused for
   * SLACK_REFUSALS_FAILING_AFTER_MS at least, SLACK_REFUSALS_FAILING_COUNT
   * times at least, and none accepted since the first.
   */
  public static isSigningSecretRefused(entry: SlackAppHealthEntry): boolean {
    if (!entry.refusedSince || !entry.lastRefusedAt) {
      return false;
    }

    const lasted: number =
      new Date(entry.lastRefusedAt).getTime() -
      new Date(entry.refusedSince).getTime();

    return (
      entry.refusedCount >= SLACK_REFUSALS_FAILING_COUNT &&
      lasted >= SLACK_REFUSALS_FAILING_AFTER_MS
    );
  }

  // Whether a refusal now goes on the refusals before it, rather than starting again.
  private static continuesRefusals(
    entry: SlackAppHealthEntry,
    now: Date,
  ): boolean {
    if (!entry.refusedSince || !entry.lastRefusedAt) {
      return false;
    }

    if (WorkspaceAppHealthUtil.isSigningSecretRefused(entry)) {
      return true;
    }

    const gap: number | null = ageOf(entry.lastRefusedAt, now);

    return gap !== null && gap <= SLACK_REFUSALS_GAP_MS;
  }

  // The Slack entry after a request was accepted, or refused for its signature.
  public static withSlackRequest(
    entry: SlackAppHealthEntry,
    isAccepted: boolean,
    now: Date,
  ): SlackAppHealthEntry {
    const at: string = now.toISOString();

    if (isAccepted) {
      return {
        ...entry,
        lastAcceptedAt: at,
        refusedSince: null,
        lastRefusedAt: null,
        refusedCount: 0,
        refusalsOfConnectedWorkspaces: false,
      };
    }

    if (!WorkspaceAppHealthUtil.continuesRefusals(entry, now)) {
      return {
        ...entry,
        refusedSince: at,
        lastRefusedAt: at,
        refusedCount: 1,
        refusalsOfConnectedWorkspaces: true,
      };
    }

    return {
      ...entry,
      lastRefusedAt: at,
      refusedCount: Math.min(entry.refusedCount + 1, MAX_COUNT),
      refusalsOfConnectedWorkspaces: true,
    };
  }

  /*
   * Whether a request is news worth a write: the first accepted after
   * refusals, or in an hour; the first refusal of a run, the one that makes
   * the run say the signing secret is wrong, one every few minutes before
   * that (so they are counted), and the same news an hour later.
   */
  public static isSlackRequestNews(
    entry: SlackAppHealthEntry,
    isAccepted: boolean,
    now: Date,
  ): boolean {
    if (isAccepted) {
      if (entry.refusedSince) {
        return true;
      }

      const age: number | null = ageOf(entry.lastAcceptedAt, now);

      return age === null || age >= WORKSPACE_APP_REWRITE_INTERVAL_MS;
    }

    if (!WorkspaceAppHealthUtil.continuesRefusals(entry, now)) {
      return true;
    }

    const isRefused: boolean =
      WorkspaceAppHealthUtil.isSigningSecretRefused(entry);

    if (
      !isRefused &&
      WorkspaceAppHealthUtil.isSigningSecretRefused(
        WorkspaceAppHealthUtil.withSlackRequest(entry, false, now),
      )
    ) {
      return true;
    }

    const sinceLast: number | null = ageOf(entry.lastRefusedAt, now);

    return (
      sinceLast === null ||
      sinceLast >=
        (isRefused
          ? WORKSPACE_APP_REWRITE_INTERVAL_MS
          : SLACK_REFUSAL_NOTE_INTERVAL_MS)
    );
  }

  /*
   * Whether a Slack token exchange's error is the app's own credentials'
   * fault: anything else - a code used twice, a redirect not allowed -
   * is one person's exchange, not the app's.
   */
  public static isSlackClientError(error: string | null | undefined): boolean {
    return SLACK_CLIENT_ERRORS.includes((error || "").trim());
  }

  // The Slack entry after a token exchange went as it did.
  public static withSlackExchange(
    entry: SlackAppHealthEntry,
    outcome: SlackExchangeOutcome,
    now: Date,
  ): SlackAppHealthEntry {
    const at: string = now.toISOString();

    if (outcome.isExchanged) {
      return {
        ...entry,
        lastExchangedAt: at,
        exchangeFailingSince: null,
        lastExchangeFailedAt: null,
        exchangeError: null,
      };
    }

    return {
      ...entry,
      exchangeFailingSince: entry.exchangeFailingSince || at,
      lastExchangeFailedAt: at,
      exchangeError: readText(outcome.error),
    };
  }

  // Whether a token exchange is news: a change at once, the same an hour later.
  public static isSlackExchangeNews(
    entry: SlackAppHealthEntry,
    outcome: SlackExchangeOutcome,
    now: Date,
  ): boolean {
    if (outcome.isExchanged) {
      if (entry.exchangeFailingSince) {
        return true;
      }

      const age: number | null = ageOf(entry.lastExchangedAt, now);

      return age === null || age >= WORKSPACE_APP_REWRITE_INTERVAL_MS;
    }

    if (
      !entry.exchangeFailingSince ||
      entry.exchangeError !== readText(outcome.error)
    ) {
      return true;
    }

    const age: number | null = ageOf(entry.lastExchangeFailedAt, now);

    return age === null || age >= WORKSPACE_APP_REWRITE_INTERVAL_MS;
  }

  /*
   * What MSAL threw for a token request, read for Microsoft Entra ID's
   * answer: its AADSTS code - MSAL's errorNo, or the code in Entra's
   * description - and its first sentence, without its trace and
   * correlation IDs. A refusal of the app's credentials is something to
   * fix; an error with no answer from Entra, or one Entra answers when it
   * cannot serve (HTTP 5xx), is only that the request could not be made.
   */
  public static readEntraError(error: unknown): EntraErrorReading {
    // An Error is an object too: MSAL's AuthError keeps its fields on it.
    const fields: Record<string, unknown> = isObject(error) ? error : {};

    const errorCode: string =
      typeof fields["errorCode"] === "string" ? fields["errorCode"] : "";
    const errorMessage: string =
      typeof fields["errorMessage"] === "string" ? fields["errorMessage"] : "";
    const message: string =
      error instanceof Error
        ? error.message
        : typeof fields["message"] === "string"
          ? fields["message"]
          : typeof error === "string"
            ? error
            : "";
    const status: number | null =
      typeof fields["status"] === "number" ? fields["status"] : null;
    const errorNo: string =
      typeof fields["errorNo"] === "string" ||
      typeof fields["errorNo"] === "number"
        ? String(fields["errorNo"]).trim()
        : "";

    const text: string = `${errorMessage} ${message}`;
    const fromText: RegExpMatchArray | null = text.match(/AADSTS(\d{4,})/);
    const code: string | null = ENTRA_ERROR_NUMBER.test(errorNo)
      ? `AADSTS${errorNo}`
      : fromText
        ? `AADSTS${fromText[1]}`
        : null;

    const isUnavailable: boolean =
      (status !== null && status >= 500) ||
      errorCode === "server_error" ||
      errorCode === "temporarily_unavailable";

    // The first line of what was said, without the IDs after it.
    const firstLine: string | null =
      readText(
        (errorMessage || message || "").split("\n")[0]?.split(" Trace ID:")[0],
      ) || (errorCode ? readText(errorCode) : null);

    if (!isUnavailable && (code || ENTRA_REFUSAL_ERRORS.includes(errorCode))) {
      return {
        isRefusal: true,
        problem:
          (code && ENTRA_PROBLEMS[code]) || WorkspaceAppProblem.SignInRefused,
        code: code,
        // Entra's sentence; without an AADSTS code, what it said at first.
        description:
          (code ? WorkspaceAppHealthUtil.getEntraSentence(text, code) : null) ||
          firstLine,
        detail: null,
      };
    }

    return {
      isRefusal: false,
      problem: null,
      code: code,
      description: null,
      detail: firstLine,
    };
  }

  /*
   * Entra's first sentence, from its description: "AADSTS7000222: The
   * provided client secret keys for app '...' are expired." MSAL wraps it
   * ("Error(s): 7000222 - Timestamp: ... - Description: AADSTS7000222:
   * ... Trace ID: ..."), and the IDs after it are no help to anyone.
   */
  private static getEntraSentence(
    text: string,
    code: string | null,
  ): string | null {
    const flat: string = text.replace(/\s+/g, " ");
    const start: number = code ? flat.indexOf(`${code}:`) : -1;

    if (start === -1) {
      return code;
    }

    const rest: string = flat.slice(start);
    const end: RegExpMatchArray | null = rest.match(/^.+?[.!?](?= |$)/);
    const sentence: string = (end ? end[0] : rest)
      .split(" Trace ID:")[0]!
      .split(" - Correlation ID:")[0]!
      .trim();

    return readText(sentence) || code;
  }

  // The Teams entry after a token request went as it did.
  public static withMicrosoftTeamsSignIn(
    entry: MicrosoftTeamsAppHealthEntry,
    outcome: MicrosoftTeamsSignInOutcome,
    now: Date,
  ): MicrosoftTeamsAppHealthEntry {
    const at: string = now.toISOString();

    if (outcome.isSignedIn) {
      return {
        ...entry,
        lastSignedInAt: at,
        failingSince: null,
        lastFailedAt: null,
        problem: null,
        errorCode: null,
        errorDescription: null,
      };
    }

    if (!outcome.error.isRefusal) {
      return { ...entry };
    }

    return {
      ...entry,
      failingSince: entry.failingSince || at,
      lastFailedAt: at,
      problem: outcome.error.problem || WorkspaceAppProblem.SignInRefused,
      errorCode: outcome.error.code,
      errorDescription: outcome.error.description,
    };
  }

  /*
   * Whether a token request is news: a sign-in after refusals, or in an
   * hour; a refusal at first, with another code, or an hour later. A
   * request that got no answer from Entra is never news here: it says
   * nothing about the app.
   */
  public static isMicrosoftTeamsSignInNews(
    entry: MicrosoftTeamsAppHealthEntry,
    outcome: MicrosoftTeamsSignInOutcome,
    now: Date,
  ): boolean {
    if (outcome.isSignedIn) {
      if (entry.failingSince) {
        return true;
      }

      const age: number | null = ageOf(entry.lastSignedInAt, now);

      return age === null || age >= WORKSPACE_APP_REWRITE_INTERVAL_MS;
    }

    if (!outcome.error.isRefusal) {
      return false;
    }

    if (
      !entry.failingSince ||
      entry.errorCode !== outcome.error.code ||
      entry.problem !== outcome.error.problem
    ) {
      return true;
    }

    const age: number | null = ageOf(entry.lastFailedAt, now);

    return age === null || age >= WORKSPACE_APP_REWRITE_INTERVAL_MS;
  }

  /*
   * The Teams entry after the bot's posts of a message went as they did
   * (#13054): one that went out ends a refusal of the bot; a refusal of the
   * bot itself is kept with the Bot Framework's answer, since the first.
   */
  public static withMicrosoftTeamsPost(
    entry: MicrosoftTeamsAppHealthEntry,
    outcome: MicrosoftTeamsPostOutcome,
    now: Date,
  ): MicrosoftTeamsAppHealthEntry {
    const at: string = now.toISOString();

    if (outcome.isPosted) {
      return {
        ...entry,
        botRefusedSince: null,
        lastBotRefusedAt: null,
        botRefusal: null,
      };
    }

    return {
      ...entry,
      botRefusedSince: entry.botRefusedSince || at,
      lastBotRefusedAt: at,
      botRefusal: readText(outcome.refusal),
    };
  }

  /*
   * Whether a post is news: one that went out while the bot was refused; a
   * refusal at first, with another answer, or an hour later. A post that
   * goes out while nothing is wrong is never news: Entra's sign-ins say
   * when the app last worked.
   */
  public static isMicrosoftTeamsPostNews(
    entry: MicrosoftTeamsAppHealthEntry,
    outcome: MicrosoftTeamsPostOutcome,
    now: Date,
  ): boolean {
    if (outcome.isPosted) {
      return Boolean(entry.botRefusedSince);
    }

    if (
      !entry.botRefusedSince ||
      entry.botRefusal !== readText(outcome.refusal)
    ) {
      return true;
    }

    const age: number | null = ageOf(entry.lastBotRefusedAt, now);

    return age === null || age >= WORKSPACE_APP_REWRITE_INTERVAL_MS;
  }

  /*
   * Whether the tokens Teams sends say the bot's settings do not match its
   * Azure Bot (#13057): MICROSOFT_TEAMS_INCOMING_REFUSALS_FAILING_COUNT of
   * them refused at least, each signed by the Bot Framework, and none
   * accepted since the first. However far apart: a token for another app
   * ID is never accepted until someone changes a setting.
   */
  public static isMicrosoftTeamsIncomingRefused(
    entry: MicrosoftTeamsAppHealthEntry,
  ): boolean {
    return (
      Boolean(entry.incomingRefusedSince && entry.incomingProblem) &&
      entry.incomingRefusedCount >=
        MICROSOFT_TEAMS_INCOMING_REFUSALS_FAILING_COUNT
    );
  }

  /*
   * The Teams entry after the bot checked a token Teams sent: one accepted
   * ends the refusals; one refused is counted on them, with its reason and
   * the token's word for it, the last one's.
   */
  public static withMicrosoftTeamsIncoming(
    entry: MicrosoftTeamsAppHealthEntry,
    outcome: MicrosoftTeamsIncomingOutcome,
    now: Date,
  ): MicrosoftTeamsAppHealthEntry {
    if (outcome.isAccepted) {
      return { ...entry, ...NO_INCOMING_REFUSALS };
    }

    const at: string = now.toISOString();

    return {
      ...entry,
      incomingRefusedSince: entry.incomingRefusedSince || at,
      lastIncomingRefusedAt: at,
      incomingRefusedCount: Math.min(entry.incomingRefusedCount + 1, MAX_COUNT),
      incomingProblem: outcome.problem,
      incomingRefusal: readText(outcome.refusal),
    };
  }

  /*
   * Whether a token the bot checked is news: one accepted while refusals
   * are noted; each refused one until they say the settings do not match,
   * so they are counted; after that, one for another reason or app ID at
   * most every few minutes, and the same an hour later. A token accepted
   * while nothing is refused is never news: Entra's sign-ins say when the
   * app last worked.
   */
  public static isMicrosoftTeamsIncomingNews(
    entry: MicrosoftTeamsAppHealthEntry,
    outcome: MicrosoftTeamsIncomingOutcome,
    now: Date,
  ): boolean {
    if (outcome.isAccepted) {
      return Boolean(entry.incomingRefusedSince);
    }

    if (!WorkspaceAppHealthUtil.isMicrosoftTeamsIncomingRefused(entry)) {
      return true;
    }

    const isChanged: boolean =
      entry.incomingProblem !== outcome.problem ||
      entry.incomingRefusal !== readText(outcome.refusal);
    const age: number | null = ageOf(entry.lastIncomingRefusedAt, now);

    return (
      age === null ||
      age >=
        (isChanged
          ? MICROSOFT_TEAMS_INCOMING_NOTE_INTERVAL_MS
          : WORKSPACE_APP_REWRITE_INTERVAL_MS)
    );
  }

  // The Teams entry after the server's own check, and why it could not ask, if it could not.
  public static withMicrosoftTeamsCheck(
    entry: MicrosoftTeamsAppHealthEntry,
    outcome: MicrosoftTeamsSignInOutcome,
    now: Date,
  ): MicrosoftTeamsAppHealthEntry {
    return {
      ...WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(entry, outcome, now),
      lastCheckedAt: now.toISOString(),
      checkProblem:
        !outcome.isSignedIn && !outcome.error.isRefusal
          ? outcome.error.detail || "no answer from Microsoft Entra ID"
          : null,
    };
  }

  /*
   * Whether the server's own check of its Teams app is due: never checked
   * with these settings; once an hour while Entra refuses it, or while the
   * check could not ask; once a day while nothing else - a project's post
   * - has signed it in.
   */
  public static isMicrosoftTeamsCheckDue(
    entry: MicrosoftTeamsAppHealthEntry,
    now: Date,
  ): boolean {
    if (entry.failingSince || entry.checkProblem) {
      const age: number | null = ageOf(
        laterOf(entry.lastCheckedAt, entry.lastFailedAt),
        now,
      );

      return age === null || age >= MICROSOFT_TEAMS_RECHECK_INTERVAL_MS;
    }

    const age: number | null = ageOf(
      laterOf(entry.lastCheckedAt, entry.lastSignedInAt),
      now,
    );

    return age === null || age >= MICROSOFT_TEAMS_CHECK_INTERVAL_MS;
  }

  // An app's settings that are not set while another is, by name, if any.
  private static getMissingSetting(settings: Array<WorkspaceAppSetting>): {
    isAnySet: boolean;
    missing: string | null;
  } {
    const isAnySet: boolean = settings.some(
      (setting: WorkspaceAppSetting): boolean => {
        return setting.isSet;
      },
    );
    const missing: Array<string> = settings
      .filter((setting: WorkspaceAppSetting): boolean => {
        return !setting.isSet;
      })
      .map((setting: WorkspaceAppSetting): string => {
        return setting.name;
      });

    return {
      isAnySet: isAnySet,
      missing: isAnySet && missing.length > 0 ? missing.join(", ") : null,
    };
  }

  private static status(data: {
    app: WorkspaceApp;
    failures: Array<WorkspaceAppFailure>;
    lastWorkedAt: string | null;
    isUntested?: boolean | undefined;
    lastCheckedAt?: string | null | undefined;
    checkProblem?: string | null | undefined;
  }): WorkspaceAppStatus {
    return {
      app: data.app,
      state:
        data.failures.length > 0
          ? WorkspaceAppState.Failing
          : data.lastWorkedAt && !data.isUntested
            ? WorkspaceAppState.Working
            : WorkspaceAppState.Untested,
      failures: data.failures,
      lastWorkedAt: data.lastWorkedAt,
      lastCheckedAt: data.lastCheckedAt || null,
      checkProblem: data.checkProblem || null,
    };
  }

  private static notSetUp(app: WorkspaceApp): WorkspaceAppStatus {
    return {
      app: app,
      state: WorkspaceAppState.NotSetUp,
      failures: [],
      lastWorkedAt: null,
      lastCheckedAt: null,
      checkProblem: null,
    };
  }

  private static settingMissing(setting: string): WorkspaceAppFailure {
    return {
      problem: WorkspaceAppProblem.SettingMissing,
      since: null,
      code: null,
      error: null,
      setting: setting,
    };
  }

  /*
   * Where the Slack app stands: not set up while none of its settings is,
   * failing while one is not, while its requests say the signing secret is
   * wrong, or while Slack refuses its client ID or secret; working once a
   * request was accepted or a token exchanged with these settings.
   */
  public static getSlackStatus(data: {
    settings: Array<WorkspaceAppSetting>;
    // The entry as getCurrentSlackEntry gives it.
    entry: SlackAppHealthEntry;
  }): WorkspaceAppStatus {
    const settings: { isAnySet: boolean; missing: string | null } =
      WorkspaceAppHealthUtil.getMissingSetting(data.settings);

    if (!settings.isAnySet) {
      return WorkspaceAppHealthUtil.notSetUp(WorkspaceApp.Slack);
    }

    const entry: SlackAppHealthEntry = data.entry;
    const lastWorkedAt: string | null = laterOf(
      entry.lastAcceptedAt,
      entry.lastExchangedAt,
    );

    if (settings.missing) {
      return WorkspaceAppHealthUtil.status({
        app: WorkspaceApp.Slack,
        failures: [WorkspaceAppHealthUtil.settingMissing(settings.missing)],
        lastWorkedAt: lastWorkedAt,
      });
    }

    const failures: Array<WorkspaceAppFailure> = [];

    if (WorkspaceAppHealthUtil.isSigningSecretRefused(entry)) {
      failures.push({
        problem: WorkspaceAppProblem.SigningSecretRefused,
        since: entry.refusedSince,
        code: null,
        error: null,
        setting: null,
      });
    }

    if (entry.exchangeFailingSince) {
      failures.push({
        problem: WorkspaceAppProblem.ClientCredentialsRefused,
        since: entry.exchangeFailingSince,
        code: entry.exchangeError,
        error: null,
        setting: null,
      });
    }

    return WorkspaceAppHealthUtil.status({
      app: WorkspaceApp.Slack,
      failures: failures,
      lastWorkedAt: lastWorkedAt,
    });
  }

  /*
   * Where the Teams app stands: not set up while none of its settings is,
   * failing while one is not, while Entra refuses its sign-in, while the
   * Bot Framework refuses its posts (#13054), or while the bot refuses the
   * tokens Teams sends (#13057); working once Entra signed it in with these
   * settings - unless the server's last check, made since, could not ask,
   * which leaves it not checked.
   */
  public static getMicrosoftTeamsStatus(data: {
    settings: Array<WorkspaceAppSetting>;
    // The entry as getCurrentMicrosoftTeamsEntry gives it.
    entry: MicrosoftTeamsAppHealthEntry;
    // MICROSOFT_TEAMS_APP_CLIENT_ID, said beside the app ID Teams' tokens are for.
    clientId?: string | null | undefined;
  }): WorkspaceAppStatus {
    const settings: { isAnySet: boolean; missing: string | null } =
      WorkspaceAppHealthUtil.getMissingSetting(data.settings);

    if (!settings.isAnySet) {
      return WorkspaceAppHealthUtil.notSetUp(WorkspaceApp.MicrosoftTeams);
    }

    const entry: MicrosoftTeamsAppHealthEntry = data.entry;

    if (settings.missing) {
      return WorkspaceAppHealthUtil.status({
        app: WorkspaceApp.MicrosoftTeams,
        failures: [WorkspaceAppHealthUtil.settingMissing(settings.missing)],
        lastWorkedAt: entry.lastSignedInAt,
      });
    }

    const failures: Array<WorkspaceAppFailure> = entry.failingSince
      ? [
          {
            problem: entry.problem || WorkspaceAppProblem.SignInRefused,
            since: entry.failingSince,
            code: entry.errorCode,
            error: entry.errorDescription || entry.errorCode,
            setting: null,
          },
        ]
      : [];

    if (entry.botRefusedSince) {
      failures.push({
        problem: WorkspaceAppProblem.BotRefused,
        since: entry.botRefusedSince,
        code: entry.botRefusal,
        error: null,
        setting: null,
      });
    }

    if (
      entry.incomingProblem &&
      WorkspaceAppHealthUtil.isMicrosoftTeamsIncomingRefused(entry)
    ) {
      failures.push({
        problem: entry.incomingProblem,
        since: entry.incomingRefusedSince,
        code: entry.incomingRefusal,
        error: null,
        setting: null,
        ...(entry.incomingProblem === WorkspaceAppProblem.BotAppIdMismatch
          ? { appId: readText(data.clientId) }
          : {}),
      });
    }

    const checkedSince: number | null =
      entry.checkProblem && entry.lastCheckedAt
        ? new Date(entry.lastCheckedAt).getTime()
        : null;
    const isCheckNewer: boolean =
      checkedSince !== null &&
      (!entry.lastSignedInAt ||
        new Date(entry.lastSignedInAt).getTime() < checkedSince);

    return WorkspaceAppHealthUtil.status({
      app: WorkspaceApp.MicrosoftTeams,
      failures: failures,
      lastWorkedAt: entry.lastSignedInAt,
      isUntested: isCheckNewer,
      lastCheckedAt: entry.lastCheckedAt,
      checkProblem: isCheckNewer ? entry.checkProblem : null,
    });
  }

  /*
   * Where both stand, as one: not set up while neither is; failing while
   * either is; not checked yet while either is not; working once each that
   * is set up has. The time is since when the first failure has lasted, or
   * when the last one worked.
   */
  public static summarize(statuses: Array<WorkspaceAppStatus>): {
    state: WorkspaceAppState;
    time: string | null;
  } {
    const setUp: Array<WorkspaceAppStatus> = statuses.filter(
      (status: WorkspaceAppStatus): boolean => {
        return status.state !== WorkspaceAppState.NotSetUp;
      },
    );

    if (setUp.length === 0) {
      return { state: WorkspaceAppState.NotSetUp, time: null };
    }

    const failing: Array<WorkspaceAppStatus> = setUp.filter(
      (status: WorkspaceAppStatus): boolean => {
        return status.state === WorkspaceAppState.Failing;
      },
    );

    if (failing.length > 0) {
      const since: Array<string> = failing
        .flatMap((status: WorkspaceAppStatus): Array<string | null> => {
          return status.failures.map(
            (failure: WorkspaceAppFailure): string | null => {
              return failure.since;
            },
          );
        })
        .filter((value: string | null): value is string => {
          return Boolean(value);
        })
        .sort((first: string, second: string): number => {
          return new Date(first).getTime() - new Date(second).getTime();
        });

      return { state: WorkspaceAppState.Failing, time: since[0] || null };
    }

    if (
      setUp.some((status: WorkspaceAppStatus): boolean => {
        return status.state === WorkspaceAppState.Untested;
      })
    ) {
      return { state: WorkspaceAppState.Untested, time: null };
    }

    return {
      state: WorkspaceAppState.Working,
      time: setUp.reduce(
        (latest: string | null, status: WorkspaceAppStatus): string | null => {
          return laterOf(latest, status.lastWorkedAt);
        },
        null,
      ),
    };
  }

  // What a failure fills its words with, and the times among them.
  private static getValues(
    app: WorkspaceApp,
    failure: WorkspaceAppFailure,
  ): { values: Record<string, string>; times: Record<string, string> } {
    const values: Record<string, string> = {
      app: WORKSPACE_APP_TITLES[app],
    };

    if (failure.code) {
      values["code"] = failure.code;
    }

    if (
      failure.error ||
      failure.code ||
      failure.problem === WorkspaceAppProblem.SignInRefused
    ) {
      // A refusal kept with neither, which Entra never sends, still reads whole.
      values["error"] = failure.error || failure.code || "no reason given";
    }

    if (failure.setting) {
      values["setting"] = failure.setting;
    }

    if (
      failure.appId ||
      failure.problem === WorkspaceAppProblem.BotAppIdMismatch
    ) {
      // Always the server's own: the setting's name when it is not to hand.
      values["appId"] = failure.appId || "MICROSOFT_TEAMS_APP_CLIENT_ID";
    }

    return {
      values: values,
      times: failure.since ? { since: failure.since } : {},
    };
  }

  /*
   * Each problem of each app that fails, as OneUptime Health says it: the
   * app's name, the problem's words and fix, and the guide to it.
   */
  public static getFindings(
    statuses: Array<WorkspaceAppStatus> | null | undefined,
  ): Array<WorkspaceAppFinding> {
    const findings: Array<WorkspaceAppFinding> = [];

    for (const status of statuses || []) {
      if (status.state !== WorkspaceAppState.Failing) {
        continue;
      }

      for (const failure of status.failures) {
        const words: { words: string; fix: string } =
          WORKSPACE_APP_PROBLEM_WORDS[failure.problem];
        const filled: {
          values: Record<string, string>;
          times: Record<string, string>;
        } = WorkspaceAppHealthUtil.getValues(status.app, failure);

        findings.push({
          app: status.app,
          problem: failure.problem,
          title: WORKSPACE_APP_TITLES[status.app],
          words: words.words,
          fix: words.fix,
          values: filled.values,
          times: filled.times,
          guidePath: WORKSPACE_APP_GUIDES[status.app].fix,
        });
      }
    }

    return findings;
  }

  /*
   * What the checklist's row says of an app: each failure, in OneUptime
   * Health's words; when it last worked; or why it is not checked yet.
   */
  public static getSetupLines(
    status: WorkspaceAppStatus,
  ): Array<WorkspaceAppSetupLine> {
    const app: string = WORKSPACE_APP_TITLES[status.app];

    switch (status.state) {
      case WorkspaceAppState.Failing:
        return status.failures.map(
          (failure: WorkspaceAppFailure): WorkspaceAppSetupLine => {
            return {
              template: WORKSPACE_APP_PROBLEM_WORDS[failure.problem].words,
              ...WorkspaceAppHealthUtil.getValues(status.app, failure),
            };
          },
        );
      case WorkspaceAppState.Working:
        return [
          {
            template: WORKSPACE_APP_SETUP_WORDS.lastWorked,
            values: { app: app },
            times: status.lastWorkedAt ? { time: status.lastWorkedAt } : {},
          },
        ];
      case WorkspaceAppState.Untested:
        if (status.app === WorkspaceApp.Slack) {
          return [
            {
              template: WORKSPACE_APP_SETUP_WORDS.slackNotChecked,
              values: {},
              times: {},
            },
          ];
        }

        return [
          status.checkProblem && status.lastCheckedAt
            ? {
                template: WORKSPACE_APP_SETUP_WORDS.microsoftTeamsCouldNotCheck,
                values: { problem: status.checkProblem },
                times: { time: status.lastCheckedAt },
              }
            : {
                template: WORKSPACE_APP_SETUP_WORDS.microsoftTeamsNotChecked,
                values: {},
                times: {},
              },
        ];
      default:
        return [];
    }
  }

  // The guide the checklist's row offers for an app: how to set it up, or how to fix it.
  public static getSetupGuide(status: WorkspaceAppStatus): string {
    return status.state === WorkspaceAppState.NotSetUp
      ? WORKSPACE_APP_GUIDES[status.app].setUp
      : WORKSPACE_APP_GUIDES[status.app].fix;
  }

  /*
   * The apps of a checklist's answer, read in a browser: an app that is not
   * one, or says nothing that can be read, is left out.
   */
  public static parseStatuses(value: unknown): Array<WorkspaceAppStatus> {
    if (!Array.isArray(value)) {
      return [];
    }

    const statuses: Array<WorkspaceAppStatus> = [];

    for (const row of value) {
      if (
        !isObject(row) ||
        !Object.values(WorkspaceApp).includes(row["app"] as WorkspaceApp) ||
        !Object.values(WorkspaceAppState).includes(
          row["state"] as WorkspaceAppState,
        )
      ) {
        continue;
      }

      const failures: Array<WorkspaceAppFailure> = (
        Array.isArray(row["failures"]) ? row["failures"] : []
      )
        .filter((failure: unknown): failure is Record<string, unknown> => {
          return isObject(failure) && isProblem(failure["problem"]);
        })
        .map((failure: Record<string, unknown>): WorkspaceAppFailure => {
          const appId: string | null = readText(failure["appId"]);

          return {
            problem: failure["problem"] as WorkspaceAppProblem,
            since: readDate(failure["since"]),
            code: readText(failure["code"]),
            error: readText(failure["error"]),
            setting: readText(failure["setting"]),
            ...(appId ? { appId: appId } : {}),
          };
        });

      statuses.push({
        app: row["app"] as WorkspaceApp,
        state: row["state"] as WorkspaceAppState,
        failures: failures,
        lastWorkedAt: readDate(row["lastWorkedAt"]),
        lastCheckedAt: readDate(row["lastCheckedAt"]),
        checkProblem: readText(row["checkProblem"]),
      });
    }

    return statuses;
  }
}
