import ServerSendingStatusUtil, {
  ServerSendingFailureScope,
  ServerSendingHealthEntry,
  ServerSendingState,
} from "../ServerSending/ServerSendingStatus";
import TwilioConfigUses, {
  TwilioConfigUse,
} from "../CallAndSMS/TwilioConfigUse";
import { JSONObject } from "../JSON";
import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";

/*
 * HOW A PROJECT'S OWN SENDERS ARE DOING (#12937): its Twilio configs
 * (ProjectCallSMSConfig) and its mail servers (ProjectSmtpConfig).
 *
 * The server's own channels keep what their sends taught them
 * (ServerSendingStatus, #6825), and leave out every send through a
 * project's own account or mail server: those failures are the project's
 * to fix. Nothing kept them for the project either, so a project whose
 * Twilio account was suspended, or whose auth token was rotated, had every
 * on-call SMS and call fail with nobody told - an Error row per message in
 * a log nobody reads until someone asks why they were not paged.
 *
 * So each config keeps the entry the server's channels keep, written by
 * the same rules (ServerSendingStatusUtil): when a send last went out,
 * since when they have been failing, what the provider said, and whose
 * problem it is - a refusal of one recipient (a number that does not
 * exist, an address the mail server does not know) is that message's and
 * never says the config fails; a provider asking to slow down does only
 * once it has lasted. Kept a part at a time:
 *
 *   - a Twilio config: its SMS, its calls, and its account - what Twilio
 *     said of the account itself (credentials it does not accept, an
 *     account it suspended), which stops its SMS and its calls alike, and
 *     which the next SMS or call that goes out through it clears;
 *   - a mail server: its email.
 *
 * A send that is news is written at once - the first that goes out, the
 * first that fails, a new reason - and the same news at most once an hour,
 * so a config that sends ten thousand SMS writes a handful of times.
 *
 * Pure, with no server or browser APIs.
 */

export enum ProjectSendingPart {
  SMS = "sms",
  Call = "call",
  // The Twilio account itself: what stops its SMS and its calls alike.
  Account = "account",
  Email = "email",
}

// What a send is: an SMS, a call or an email - never the account itself.
export type ProjectSendingKind =
  | ProjectSendingPart.SMS
  | ProjectSendingPart.Call
  | ProjectSendingPart.Email;

// The parts a Twilio config keeps, and a mail server's.
export const TWILIO_CONFIG_SENDING_PARTS: ReadonlyArray<ProjectSendingPart> = [
  ProjectSendingPart.Account,
  ProjectSendingPart.SMS,
  ProjectSendingPart.Call,
];

export const SMTP_CONFIG_SENDING_PARTS: ReadonlyArray<ProjectSendingPart> = [
  ProjectSendingPart.Email,
];

const ALL_PARTS: ReadonlyArray<ProjectSendingPart> = [
  ProjectSendingPart.SMS,
  ProjectSendingPart.Call,
  ProjectSendingPart.Account,
  ProjectSendingPart.Email,
];

// The longest provider code kept: Twilio's are five or six digits.
const MAX_ERROR_CODE_LENGTH: number = 32;

/*
 * One part's entry: the server's channels' own (ServerSendingHealthEntry),
 * and the provider's code for the last failure, when it gave one - Twilio's
 * 20003 - which says more than its words do ("Authenticate").
 */
export interface ProjectSendingHealthEntry extends ServerSendingHealthEntry {
  errorCode?: string | undefined;
}

export type ProjectSendingHealth = Partial<
  Record<ProjectSendingPart, ProjectSendingHealthEntry>
>;

// How one send through a config went, as its sender tells it.
export interface ProjectSendingOutcome {
  kind: ProjectSendingKind;
  succeeded: boolean;
  // Why it failed, in the provider's words. Ignored for a send that went out.
  reason?: string | undefined;
  // The provider's code for it, when it gave one: Twilio's 20003.
  errorCode?: string | undefined;
  // Whose problem a failure is: left out, the config's.
  scope?: ServerSendingFailureScope | undefined;
  /*
   * Twilio refused the account itself - its credentials, its standing - so
   * its SMS and its calls fail alike.
   */
  isAccountWide?: boolean | undefined;
}

// Where a config, or one kind of message through it, stands.
export interface ProjectSenderStatus {
  // Untested, Working or Failing: a config that exists is set up.
  state: ServerSendingState;
  lastSucceededAt: string | null;
  // The earliest failing part's: since when it has not worked.
  failingSince: string | null;
  // The latest failure's words and code, as the provider gave them.
  lastFailure: string | null;
  errorCode: string | null;
  // The parts that fail, in the order asked for.
  failingParts: Array<ProjectSendingPart>;
}

// What a failing Twilio config fails to send, as a finding words it.
export enum ProjectTwilioFailing {
  SmsAndCalls = "sms_and_calls",
  Sms = "sms",
  Calls = "calls",
}

const EMPTY_ENTRY: ProjectSendingHealthEntry = {
  lastSucceededAt: null,
  lastFailedAt: null,
  failingSince: null,
  lastFailure: null,
};

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const readErrorCode: (value: unknown) => string | undefined = (
  value: unknown,
): string | undefined => {
  if (typeof value !== "string" && typeof value !== "number") {
    return undefined;
  }

  const code: string = String(value).trim();

  return code && code.length <= MAX_ERROR_CODE_LENGTH ? code : undefined;
};

const earliest: (a: string | null, b: string | null) => string | null = (
  a: string | null,
  b: string | null,
): string | null => {
  if (!a) {
    return b;
  }

  if (!b) {
    return a;
  }

  return new Date(a).getTime() <= new Date(b).getTime() ? a : b;
};

const latest: (a: string | null, b: string | null) => string | null = (
  a: string | null,
  b: string | null,
): string | null => {
  if (!a) {
    return b;
  }

  if (!b) {
    return a;
  }

  return new Date(a).getTime() >= new Date(b).getTime() ? a : b;
};

export default class ProjectSendingHealthUtil {
  // One part's entry, read whole from whatever was stored.
  public static readEntry(value: unknown): ProjectSendingHealthEntry {
    const entry: ProjectSendingHealthEntry =
      ServerSendingStatusUtil.readEntry(value);

    if (isObject(value)) {
      const errorCode: string | undefined = readErrorCode(value["errorCode"]);

      if (errorCode) {
        entry.errorCode = errorCode;
      }
    }

    return entry;
  }

  /*
   * What a config remembers, read from its stored column: anything that is
   * not an entry of a known part is left out.
   */
  public static readHealth(value: unknown): ProjectSendingHealth {
    const health: ProjectSendingHealth = {};

    if (!isObject(value)) {
      return health;
    }

    for (const part of ALL_PARTS) {
      if (isObject(value[part])) {
        health[part] = ProjectSendingHealthUtil.readEntry(value[part]);
      }
    }

    return health;
  }

  // The health as its column stores it.
  public static toJSON(health: ProjectSendingHealth): JSONObject {
    const json: JSONObject = {};

    for (const part of ALL_PARTS) {
      const entry: ProjectSendingHealthEntry | undefined = health[part];

      if (entry) {
        json[part] = { ...entry } as JSONObject;
      }
    }

    return json;
  }

  public static getEntry(
    health: ProjectSendingHealth,
    part: ProjectSendingPart,
  ): ProjectSendingHealthEntry {
    return health[part] ? { ...health[part]! } : { ...EMPTY_ENTRY };
  }

  // The part an SMS or a call through a Twilio config is kept in.
  public static getTwilioPart(
    kind: TwilioMessageKind,
  ): ProjectSendingPart.SMS | ProjectSendingPart.Call {
    return kind === TwilioMessageKind.Call
      ? ProjectSendingPart.Call
      : ProjectSendingPart.SMS;
  }

  /*
   * Where some parts of a config stand together: failing while any of them
   * fails - since the earliest, with the latest failure's words - working
   * once one went out, untested before.
   */
  public static getStatus(
    health: ProjectSendingHealth,
    parts: ReadonlyArray<ProjectSendingPart>,
  ): ProjectSenderStatus {
    let lastSucceededAt: string | null = null;
    let failingSince: string | null = null;
    let newestFailure: ProjectSendingHealthEntry | null = null;
    const failingParts: Array<ProjectSendingPart> = [];

    for (const part of parts) {
      const entry: ProjectSendingHealthEntry =
        ProjectSendingHealthUtil.getEntry(health, part);

      lastSucceededAt = latest(lastSucceededAt, entry.lastSucceededAt);

      if (!entry.failingSince) {
        continue;
      }

      failingParts.push(part);
      failingSince = earliest(failingSince, entry.failingSince);

      if (
        !newestFailure ||
        latest(newestFailure.lastFailedAt, entry.lastFailedAt) ===
          entry.lastFailedAt
      ) {
        newestFailure = entry;
      }
    }

    return {
      state: failingSince
        ? ServerSendingState.Failing
        : lastSucceededAt
          ? ServerSendingState.Working
          : ServerSendingState.Untested,
      lastSucceededAt: lastSucceededAt,
      failingSince: failingSince,
      lastFailure: newestFailure?.lastFailure || null,
      errorCode: newestFailure?.errorCode || null,
      failingParts: failingParts,
    };
  }

  // Where one kind of message through a Twilio config stands: its account's state and its own.
  public static getTwilioStatus(
    health: ProjectSendingHealth,
    kind: TwilioMessageKind,
  ): ProjectSenderStatus {
    return ProjectSendingHealthUtil.getStatus(health, [
      ProjectSendingPart.Account,
      ProjectSendingHealthUtil.getTwilioPart(kind),
    ]);
  }

  /*
   * What a failing Twilio config fails to send: what its account is used
   * for, when Twilio refused the account itself; else the kinds that fail.
   * Null while nothing fails.
   */
  public static getTwilioFailing(
    health: ProjectSendingHealth,
    use: TwilioConfigUse | string | null | undefined,
  ): ProjectTwilioFailing | null {
    const status: ProjectSenderStatus = ProjectSendingHealthUtil.getStatus(
      health,
      TWILIO_CONFIG_SENDING_PARTS,
    );

    if (status.state !== ServerSendingState.Failing) {
      return null;
    }

    const isSmsFailing: boolean = status.failingParts.includes(
      ProjectSendingPart.SMS,
    );
    const isCallFailing: boolean = status.failingParts.includes(
      ProjectSendingPart.Call,
    );

    if (status.failingParts.includes(ProjectSendingPart.Account)) {
      switch (TwilioConfigUses.getUse(use)) {
        case TwilioConfigUse.SmsOnly:
          return ProjectTwilioFailing.Sms;
        case TwilioConfigUse.CallsOnly:
          return ProjectTwilioFailing.Calls;
        default:
          return ProjectTwilioFailing.SmsAndCalls;
      }
    }

    if (isSmsFailing && isCallFailing) {
      return ProjectTwilioFailing.SmsAndCalls;
    }

    return isSmsFailing ? ProjectTwilioFailing.Sms : ProjectTwilioFailing.Calls;
  }

  /*
   * What Twilio said of a failure, as OneUptime quotes Twilio elsewhere
   * (the Notification service's TwilioSendError): its sentence, then its
   * code - what Twilio's own documentation is indexed by. Empty when it
   * said nothing.
   */
  public static getTwilioWords(failure: {
    lastFailure: string | null;
    errorCode: string | null;
  }): string {
    const words: string = (failure.lastFailure || "").trim();

    if (!failure.errorCode) {
      return words;
    }

    // Its full stop left off, so the code can follow it: a character at a time.
    let end: number = words.length;

    while (end > 0 && (words[end - 1] === "." || words[end - 1] === " ")) {
      end--;
    }

    return end > 0
      ? `${words.slice(0, end)} (Twilio error ${failure.errorCode})`
      : `Twilio error ${failure.errorCode}`;
  }

  // The part a failure is written on: the account, for one Twilio refused the account for.
  private static getFailurePart(
    outcome: ProjectSendingOutcome,
  ): ProjectSendingPart {
    if (outcome.isAccountWide && outcome.kind !== ProjectSendingPart.Email) {
      return ProjectSendingPart.Account;
    }

    return outcome.kind;
  }

  private static getScope(
    outcome: ProjectSendingOutcome,
  ): ServerSendingFailureScope {
    return outcome.scope || ServerSendingFailureScope.Server;
  }

  /*
   * Whether a send through a Twilio config clears its account: only one
   * whose account is failing, or asked to slow down, is news for it.
   */
  private static isAccountCleared(
    health: ProjectSendingHealth,
    outcome: ProjectSendingOutcome,
  ): boolean {
    if (outcome.kind === ProjectSendingPart.Email) {
      return false;
    }

    const account: ProjectSendingHealthEntry =
      ProjectSendingHealthUtil.getEntry(health, ProjectSendingPart.Account);

    return Boolean(account.failingSince || account.throttledSince);
  }

  /*
   * Whether how a send went is news worth a write: the first that goes
   * out, the first that fails, a new reason, the same an hour later - the
   * server's channels' rules. A refusal of one recipient never is: it is
   * that message's, on its log row.
   */
  public static isNews(
    health: ProjectSendingHealth,
    outcome: ProjectSendingOutcome,
    now: Date,
  ): boolean {
    if (outcome.succeeded) {
      return (
        ServerSendingStatusUtil.shouldWriteSucceeded(
          ProjectSendingHealthUtil.getEntry(health, outcome.kind),
          now,
        ) || ProjectSendingHealthUtil.isAccountCleared(health, outcome)
      );
    }

    const entry: ProjectSendingHealthEntry = ProjectSendingHealthUtil.getEntry(
      health,
      ProjectSendingHealthUtil.getFailurePart(outcome),
    );

    switch (ProjectSendingHealthUtil.getScope(outcome)) {
      case ServerSendingFailureScope.Recipient:
        return false;
      case ServerSendingFailureScope.Throttled:
        return ServerSendingStatusUtil.shouldWriteThrottled(entry, now);
      default:
        return (
          ServerSendingStatusUtil.shouldWriteFailed(
            entry,
            outcome.reason || "",
            now,
          ) ||
          (readErrorCode(outcome.errorCode) || undefined) !== entry.errorCode
        );
    }
  }

  // The health after a send went as the outcome says.
  public static withOutcome(
    health: ProjectSendingHealth,
    outcome: ProjectSendingOutcome,
    now: Date,
  ): ProjectSendingHealth {
    const next: ProjectSendingHealth = { ...health };

    if (outcome.succeeded) {
      next[outcome.kind] = ServerSendingStatusUtil.withSucceeded(
        ProjectSendingHealthUtil.getEntry(health, outcome.kind),
        now,
      );

      // It went out through the account: the account works.
      if (ProjectSendingHealthUtil.isAccountCleared(health, outcome)) {
        next[ProjectSendingPart.Account] =
          ServerSendingStatusUtil.withSucceeded(
            ProjectSendingHealthUtil.getEntry(
              health,
              ProjectSendingPart.Account,
            ),
            now,
          );
      }

      return next;
    }

    const scope: ServerSendingFailureScope =
      ProjectSendingHealthUtil.getScope(outcome);

    if (scope === ServerSendingFailureScope.Recipient) {
      return next;
    }

    const part: ProjectSendingPart =
      ProjectSendingHealthUtil.getFailurePart(outcome);
    const entry: ProjectSendingHealthEntry = ProjectSendingHealthUtil.getEntry(
      health,
      part,
    );
    const reason: string = outcome.reason || "";
    const errorCode: string | undefined = readErrorCode(outcome.errorCode);

    const written: ProjectSendingHealthEntry =
      scope === ServerSendingFailureScope.Throttled
        ? ServerSendingStatusUtil.withThrottled(entry, reason, now)
        : ServerSendingStatusUtil.withFailed(entry, reason, now);

    // The code goes with the words it was given with.
    if (written.lastFailedAt !== entry.lastFailedAt) {
      delete written.errorCode;

      if (errorCode) {
        written.errorCode = errorCode;
      }
    }

    next[part] = written;

    return next;
  }

  // Whether any of these parts fails.
  public static isFailing(
    health: ProjectSendingHealth,
    parts: ReadonlyArray<ProjectSendingPart>,
  ): boolean {
    return (
      ProjectSendingHealthUtil.getStatus(health, parts).state ===
      ServerSendingState.Failing
    );
  }
}
