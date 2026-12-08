import {
  EMPTY_EMAIL_REPUTATION_COUNTS,
  EmailReputationCounts,
} from "../Email/EmailReputation";
import { translationKey } from "../Translator";

/*
 * HOW EVERY PROJECT'S NOTIFICATIONS WENT, WITH NO EXPORTER (#12948).
 *
 * OneUptime's delivery metrics (#6600) are kept only where it sends its
 * own telemetry somewhere, and on Docker Compose it sends none by default:
 * an operator asked "are pages going out?" had per-project logs and each
 * server channel's state, and no count. Every sender records through
 * NotificationDeliveryMetrics, and it now also counts each message in
 * Valkey (Server/Utils/Telemetry/NotificationDeliveryLedger) whether or not
 * there is an exporter: by channel, whose settings sent it (the server's or
 * the project's own), whether it was an on-call page, how it went, and why
 * it failed (NotificationDeliveryReason). Never a project, a person, a
 * phone number or an address: those are not in the counts at all.
 *
 * Counts are kept by the minute for the last hour - a finding clears an
 * hour after the failures stop - and by the hour for the day. On-call
 * policy runs that never started (OnCallPolicyStartFailures) are counted
 * there too, as a channel of their own.
 *
 * This file is what reads them: OneUptime Health > Delivery (GET
 * /api/admin/health/delivery), the support bundle's hourly buckets, and the
 * findings Admin Health, `npm run doctor` and diagnose.sh say. React-free
 * and server-safe. It holds a reason to its shape alone: the server keeps
 * only the codes NotificationDeliveryReason names, and says what each
 * means, so the Admin Dashboard loads none of the providers' catalogues.
 */

// The way a message went: NotificationDeliveryChannel's values.
export enum NotificationDeliveryLedgerChannel {
  Email = "email",
  SMS = "sms",
  Call = "call",
  WhatsApp = "whatsapp",
  Telegram = "telegram",
  Push = "push",
  Webhook = "webhook",
  Slack = "slack",
  MicrosoftTeams = "microsoft_teams",
  Mattermost = "mattermost",
  Matrix = "matrix",
  CustomChannel = "custom_channel",
  // No channel: an on-call policy's run that never started, so it paged nobody.
  OnCallPolicy = "on_call_policy",
}

// Whose settings sent it: the server's own, or a project's own account.
export enum NotificationDeliveryLedgerConfig {
  Server = "server",
  Project = "project",
}

// How it went.
export enum NotificationDeliveryLedgerOutcome {
  // The provider took it.
  Sent = "sent",
  // The provider refused it, or was not reached.
  Failed = "failed",
  // Deliberately not sent: the project's settings or balance.
  NotSent = "not_sent",
  // The provider said later that it reached the phone.
  Delivered = "delivered",
  // The provider said later that it never did, or could not send it.
  Undelivered = "undelivered",
  // A call somebody, or their voicemail, picked up.
  Answered = "answered",
  // A call that rang out, or was busy or declined.
  NotAnswered = "not_answered",
  // An on-call policy's run that never started.
  NotStarted = "not_started",
  /*
   * An email its recipient marked as spam, as the mail service said later
   * (#12950): it arrived, so it is neither a failure nor a delivery.
   */
  Complained = "complained",
}

// What one count is of.
export interface NotificationDeliveryLedgerKey {
  channel: NotificationDeliveryLedgerChannel;
  config: NotificationDeliveryLedgerConfig;
  isOnCallPage: boolean;
  outcome: NotificationDeliveryLedgerOutcome;
  // Why it failed (NotificationDeliveryReason), or "" when nothing said.
  reason: string;
}

export interface NotificationDeliveryLedgerCount
  extends NotificationDeliveryLedgerKey {
  count: number;
}

// A count of one minute: the last hour is read by the minute.
export interface NotificationDeliveryLedgerMinuteCount
  extends NotificationDeliveryLedgerCount {
  minuteMs: number;
}

// A count of one hour: the day is read by the hour.
export interface NotificationDeliveryLedgerHourCount
  extends NotificationDeliveryLedgerCount {
  hourMs: number;
}

/*
 * How many projects had a message fail on a channel, on the server's own
 * settings or on their own: in the last hour and the last 24 hours.
 */
export interface NotificationDeliveryLedgerProjectsRead {
  channel: NotificationDeliveryLedgerChannel;
  config: NotificationDeliveryLedgerConfig;
  lastHour: number;
  lastDay: number;
}

// What one read of Valkey found.
export interface NotificationDeliveryLedgerRead {
  /*
   * The counts by the minute of the hour now is in, of the hour before it,
   * and of the hour the last 24 hours start in.
   */
  minutes: Array<NotificationDeliveryLedgerMinuteCount>;
  // The counts by the hour of the last 24 hours, this hour's included.
  hours: Array<NotificationDeliveryLedgerHourCount>;
  projects: Array<NotificationDeliveryLedgerProjectsRead>;
}

// The counts of one channel, or of every on-call page, over one window.
export interface NotificationDeliveryCounts {
  sent: number;
  failed: number;
  notSent: number;
  delivered: number;
  undelivered: number;
  answered: number;
  notAnswered: number;
}

export interface NotificationDeliveryWindow {
  counts: NotificationDeliveryCounts;
  /*
   * Of the messages handed to a provider, the share it took and did not
   * report undelivered later, from 0 to 100: null when none was handed to
   * one. Those deliberately not sent are left out, as the metrics leave
   * them out.
   */
  successPercent: number | null;
}

// Projects with a failed message, by whose settings sent it.
export interface NotificationDeliveryProjectsAffected {
  server: number;
  project: number;
}

export interface NotificationDeliveryChannelSummary {
  channel: NotificationDeliveryLedgerChannel;
  lastHour: NotificationDeliveryWindow;
  lastDay: NotificationDeliveryWindow;
  projectsAffected: {
    lastHour: NotificationDeliveryProjectsAffected;
    lastDay: NotificationDeliveryProjectsAffected;
  };
}

// Why messages of a channel failed, sent by whose settings.
export interface NotificationDeliveryReasonSummary {
  channel: NotificationDeliveryLedgerChannel;
  config: NotificationDeliveryLedgerConfig;
  // NotificationDeliveryReason's code, or "" when nothing said why.
  reason: string;
  // The code as the page names it, in every language: "Twilio 20003"; "" with none.
  label: string;
  /*
   * What it means, a key of the Admin Dashboard's locales, and its
   * provider's page: said by the server (NotificationDeliveryReason), null
   * for a code it has no words for.
   */
  meaning: string | null;
  url: string | null;
  lastHour: number;
  lastDay: number;
}

// One hour of counts, as the support bundle keeps them.
export interface NotificationDeliveryHourBucket {
  // When the hour starts, ISO.
  hourStart: string;
  counts: Array<NotificationDeliveryLedgerCount>;
}

// The body of GET /api/admin/health/delivery.
export interface NotificationDeliveryAnswer {
  // False when Valkey could not be read: nothing is then said of delivery.
  isChecked: boolean;
  checkedAt: string;
  // Every channel, in NOTIFICATION_DELIVERY_CHANNELS' order.
  channels: Array<NotificationDeliveryChannelSummary>;
  // Why messages failed, the most in the last hour first.
  reasons: Array<NotificationDeliveryReasonSummary>;
  // Every channel's on-call pages together.
  onCallPages: {
    lastHour: NotificationDeliveryWindow;
    lastDay: NotificationDeliveryWindow;
  };
  policyRunsNotStarted: { lastHour: number; lastDay: number };
  /*
   * The emails the server sent through its own settings in the last 24
   * hours, and those its mail service said bounced for good or were marked
   * as spam (#12950): Settings > Emails' rates (EmailReputation).
   */
  emailReputation?: EmailReputationCounts | undefined;
}

// What the support bundle keeps: the answer, and the last 24 hours by the hour.
export interface NotificationDeliveryBundle extends NotificationDeliveryAnswer {
  hours: Array<NotificationDeliveryHourBucket>;
}

/*
 * What Admin Health judges on-call pages by (InstallationHealthFacts'
 * notificationDelivery): the last hour's alone.
 */
export interface NotificationDeliveryFacts {
  onCallPagesLastHour: NotificationDeliveryCounts;
  // The on-call pages that failed or never arrived, by channel and reason, the most first.
  onCallFailuresLastHour: Array<{
    channel: NotificationDeliveryLedgerChannel;
    reason: string;
    count: number;
  }>;
  policyRunsNotStartedLastHour: number;
  /*
   * The server's own emails of the last 24 hours, bounced and marked as
   * spam (#12950): what Admin Health judges the mail service account by.
   * Left out when the day's counts were not read.
   */
  emailReputation?: EmailReputationCounts | null | undefined;
}

// The channels a message goes by, in the order the page lists them.
export const NOTIFICATION_DELIVERY_CHANNELS: ReadonlyArray<NotificationDeliveryLedgerChannel> =
  [
    NotificationDeliveryLedgerChannel.Email,
    NotificationDeliveryLedgerChannel.SMS,
    NotificationDeliveryLedgerChannel.Call,
    NotificationDeliveryLedgerChannel.Push,
    NotificationDeliveryLedgerChannel.WhatsApp,
    NotificationDeliveryLedgerChannel.Telegram,
    NotificationDeliveryLedgerChannel.Slack,
    NotificationDeliveryLedgerChannel.MicrosoftTeams,
    NotificationDeliveryLedgerChannel.Mattermost,
    NotificationDeliveryLedgerChannel.Matrix,
    NotificationDeliveryLedgerChannel.Webhook,
    NotificationDeliveryLedgerChannel.CustomChannel,
  ];

// Each channel's name: keys of the Admin Dashboard's locales.
export const NOTIFICATION_DELIVERY_CHANNEL_NAMES: Readonly<
  Record<NotificationDeliveryLedgerChannel, string>
> = {
  [NotificationDeliveryLedgerChannel.Email]: translationKey("Email"),
  [NotificationDeliveryLedgerChannel.SMS]: translationKey("SMS"),
  [NotificationDeliveryLedgerChannel.Call]: translationKey("Phone call"),
  [NotificationDeliveryLedgerChannel.WhatsApp]: translationKey("WhatsApp"),
  [NotificationDeliveryLedgerChannel.Telegram]: translationKey("Telegram"),
  [NotificationDeliveryLedgerChannel.Push]: translationKey("Push notification"),
  [NotificationDeliveryLedgerChannel.Webhook]: translationKey("Webhook"),
  [NotificationDeliveryLedgerChannel.Slack]: translationKey("Slack"),
  [NotificationDeliveryLedgerChannel.MicrosoftTeams]:
    translationKey("Microsoft Teams"),
  [NotificationDeliveryLedgerChannel.Mattermost]: translationKey("Mattermost"),
  [NotificationDeliveryLedgerChannel.Matrix]: translationKey("Matrix"),
  [NotificationDeliveryLedgerChannel.CustomChannel]:
    translationKey("Custom channel"),
  [NotificationDeliveryLedgerChannel.OnCallPolicy]:
    translationKey("On-call policy"),
};

/*
 * On-call pages fail, as Admin Health says it: at least this many failed
 * or never arrived in the last hour...
 */
export const ON_CALL_PAGES_FAILING_MIN_COUNT: number = 5;

// ... and at least this share of those handed to a provider.
export const ON_CALL_PAGES_FAILING_MIN_SHARE: number = 0.2;

// The reasons a finding names, the most first: the page lists every one.
export const ON_CALL_PAGES_FAILING_MAX_REASONS: number = 3;

// The separator of a count's field in Valkey.
const FIELD_SEPARATOR: string = "|";

/*
 * A reason's shape: "<source>:<code>", as NotificationDeliveryReason keeps
 * one - no "|", no "@", no space. Which codes are kept is its to say.
 */
const REASON_TEXT: RegExp = /^[a-z]+:[A-Za-z0-9_.-]{1,48}$/;

/*
 * Each source's name, as a code is labelled: a name in every language. A
 * network code says its own name: "ECONNREFUSED".
 */
const REASON_SOURCE_LABELS: Readonly<Record<string, string>> = {
  twilio: "Twilio",
  meta: "Meta",
  telegram: "Telegram",
  expo: "Expo",
  smtp: "SMTP",
  http: "HTTP",
  slack: "Slack",
  net: "",
};

const MINUTE_MS: number = 60 * 1000;

const HOUR_MS: number = 60 * MINUTE_MS;

const DAY_MS: number = 24 * HOUR_MS;

const FAILURE_OUTCOMES: ReadonlyArray<NotificationDeliveryLedgerOutcome> = [
  NotificationDeliveryLedgerOutcome.Failed,
  NotificationDeliveryLedgerOutcome.Undelivered,
];

function isOneOf<T extends string>(
  values: Record<string, T>,
  value: string,
): value is T {
  return (Object.values(values) as Array<string>).includes(value);
}

function emptyCounts(): NotificationDeliveryCounts {
  return {
    sent: 0,
    failed: 0,
    notSent: 0,
    delivered: 0,
    undelivered: 0,
    answered: 0,
    notAnswered: 0,
  };
}

// Adds a count to the counts of its outcome.
function addTo(
  counts: NotificationDeliveryCounts,
  outcome: NotificationDeliveryLedgerOutcome,
  count: number,
): void {
  switch (outcome) {
    case NotificationDeliveryLedgerOutcome.Sent:
      counts.sent += count;
      return;
    case NotificationDeliveryLedgerOutcome.Failed:
      counts.failed += count;
      return;
    case NotificationDeliveryLedgerOutcome.NotSent:
      counts.notSent += count;
      return;
    case NotificationDeliveryLedgerOutcome.Delivered:
      counts.delivered += count;
      return;
    case NotificationDeliveryLedgerOutcome.Undelivered:
      counts.undelivered += count;
      return;
    case NotificationDeliveryLedgerOutcome.Answered:
      counts.answered += count;
      return;
    case NotificationDeliveryLedgerOutcome.NotAnswered:
      counts.notAnswered += count;
      return;
    default:
      return;
  }
}

export default class NotificationDeliveryLedgerUtil {
  // A count's field in Valkey: its channel, settings, page, outcome and reason.
  public static toField(key: NotificationDeliveryLedgerKey): string {
    return [
      key.channel,
      key.config,
      key.isOnCallPage ? "1" : "0",
      key.outcome,
      key.reason,
    ].join(FIELD_SEPARATOR);
  }

  // A field read back, or null for one this version does not write.
  public static parseField(
    field: string,
  ): NotificationDeliveryLedgerKey | null {
    const parts: Array<string> = field.split(FIELD_SEPARATOR);

    if (parts.length !== 5) {
      return null;
    }

    const [channel, config, page, outcome, reason] = parts as [
      string,
      string,
      string,
      string,
      string,
    ];

    if (
      !isOneOf(NotificationDeliveryLedgerChannel, channel) ||
      !isOneOf(NotificationDeliveryLedgerConfig, config) ||
      (page !== "1" && page !== "0") ||
      !isOneOf(NotificationDeliveryLedgerOutcome, outcome) ||
      !NotificationDeliveryLedgerUtil.isReasonShaped(reason)
    ) {
      return null;
    }

    return {
      channel: channel,
      config: config,
      isOnCallPage: page === "1",
      outcome: outcome,
      reason: reason,
    };
  }

  // Whether a reason is "" or shaped as one: "<source>:<code>".
  public static isReasonShaped(reason: string): boolean {
    return reason === "" || REASON_TEXT.test(reason);
  }

  // A reason as the page and the findings name it: "Twilio 20003", "ECONNREFUSED".
  public static getReasonLabel(reason: string): string {
    if (!NotificationDeliveryLedgerUtil.isReasonShaped(reason) || !reason) {
      return "";
    }

    const separator: number = reason.indexOf(":");
    const source: string = reason.substring(0, separator);
    const code: string = reason.substring(separator + 1);
    const name: string | undefined = REASON_SOURCE_LABELS[source];

    return name ? `${name} ${code}` : code;
  }

  // A count as Valkey holds it: a whole number above zero, else none.
  public static toCount(value: unknown): number {
    const count: number = Number(value);

    return Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
  }

  // Where a window starts: the minute it starts in, read whole.
  public static getWindowStartMs(nowMs: number, lengthMs: number): number {
    return Math.floor((nowMs - lengthMs) / MINUTE_MS) * MINUTE_MS;
  }

  public static getHourStartMs(ms: number): number {
    return Math.floor(ms / HOUR_MS) * HOUR_MS;
  }

  /*
   * The hours whose counts by the minute are read: this hour, the one
   * before it, and the one the last 24 hours start in.
   */
  public static getMinuteHours(nowMs: number): Array<number> {
    const thisHourMs: number =
      NotificationDeliveryLedgerUtil.getHourStartMs(nowMs);

    return [
      thisHourMs,
      thisHourMs - HOUR_MS,
      NotificationDeliveryLedgerUtil.getHourStartMs(
        NotificationDeliveryLedgerUtil.getWindowStartMs(nowMs, DAY_MS),
      ),
    ];
  }

  // The hours whose counts by the hour are read: the last 24, this one's included.
  public static getDayHours(nowMs: number): Array<number> {
    const thisHourMs: number =
      NotificationDeliveryLedgerUtil.getHourStartMs(nowMs);
    const hours: Array<number> = [];

    for (let index: number = 23; index >= 0; index--) {
      hours.push(thisHourMs - index * HOUR_MS);
    }

    return hours;
  }

  // The counts of the last hour, read by the minute.
  public static getLastHour(
    minutes: ReadonlyArray<NotificationDeliveryLedgerMinuteCount>,
    nowMs: number,
  ): Array<NotificationDeliveryLedgerCount> {
    const fromMs: number = NotificationDeliveryLedgerUtil.getWindowStartMs(
      nowMs,
      HOUR_MS,
    );

    return minutes.filter(
      (entry: NotificationDeliveryLedgerMinuteCount): boolean => {
        return (
          entry.minuteMs >= fromMs &&
          // A server whose clock is ahead may have counted the next minute already.
          entry.minuteMs <= nowMs + MINUTE_MS
        );
      },
    );
  }

  /*
   * The counts of the last 24 hours: each whole hour's by the hour, and
   * the minutes of the hour they start in that are in them.
   */
  public static getLastDay(
    read: Pick<NotificationDeliveryLedgerRead, "minutes" | "hours">,
    nowMs: number,
  ): Array<NotificationDeliveryLedgerCount> {
    const fromMs: number = NotificationDeliveryLedgerUtil.getWindowStartMs(
      nowMs,
      DAY_MS,
    );
    const firstHourMs: number =
      NotificationDeliveryLedgerUtil.getHourStartMs(fromMs);
    const thisHourMs: number =
      NotificationDeliveryLedgerUtil.getHourStartMs(nowMs);

    return [
      ...read.minutes.filter(
        (entry: NotificationDeliveryLedgerMinuteCount): boolean => {
          return (
            NotificationDeliveryLedgerUtil.getHourStartMs(entry.minuteMs) ===
              firstHourMs && entry.minuteMs >= fromMs
          );
        },
      ),
      ...read.hours.filter(
        (entry: NotificationDeliveryLedgerHourCount): boolean => {
          return entry.hourMs > firstHourMs && entry.hourMs <= thisHourMs;
        },
      ),
    ];
  }

  // The counts of `entries` that `matches`, by outcome.
  public static countOutcomes(
    entries: ReadonlyArray<NotificationDeliveryLedgerCount>,
    matches: (entry: NotificationDeliveryLedgerCount) => boolean,
  ): NotificationDeliveryCounts {
    const counts: NotificationDeliveryCounts = emptyCounts();

    for (const entry of entries) {
      if (matches(entry)) {
        addTo(counts, entry.outcome, entry.count);
      }
    }

    return counts;
  }

  // Failed, or never arrived: what a success rate takes off.
  public static getFailures(counts: NotificationDeliveryCounts): number {
    return counts.failed + counts.undelivered;
  }

  // NotificationDeliveryWindow's successPercent.
  public static getSuccessPercent(
    counts: NotificationDeliveryCounts,
  ): number | null {
    const handedOver: number = counts.sent + counts.failed;

    if (handedOver <= 0) {
      return null;
    }

    const succeeded: number = Math.max(
      0,
      handedOver - NotificationDeliveryLedgerUtil.getFailures(counts),
    );

    return Math.min(100, (succeeded / handedOver) * 100);
  }

  public static toWindow(
    counts: NotificationDeliveryCounts,
  ): NotificationDeliveryWindow {
    return {
      counts: counts,
      successPercent: NotificationDeliveryLedgerUtil.getSuccessPercent(counts),
    };
  }

  // What GET /api/admin/health/delivery answers, from one read.
  public static summarize(
    read: NotificationDeliveryLedgerRead,
    now: Date,
  ): NotificationDeliveryAnswer {
    const nowMs: number = now.getTime();
    const lastHour: Array<NotificationDeliveryLedgerCount> =
      NotificationDeliveryLedgerUtil.getLastHour(read.minutes, nowMs);
    const lastDay: Array<NotificationDeliveryLedgerCount> =
      NotificationDeliveryLedgerUtil.getLastDay(read, nowMs);

    const channels: Array<NotificationDeliveryChannelSummary> =
      NOTIFICATION_DELIVERY_CHANNELS.map(
        (
          channel: NotificationDeliveryLedgerChannel,
        ): NotificationDeliveryChannelSummary => {
          const isChannel: (
            entry: NotificationDeliveryLedgerCount,
          ) => boolean = (entry: NotificationDeliveryLedgerCount): boolean => {
            return entry.channel === channel;
          };

          return {
            channel: channel,
            lastHour: NotificationDeliveryLedgerUtil.toWindow(
              NotificationDeliveryLedgerUtil.countOutcomes(lastHour, isChannel),
            ),
            lastDay: NotificationDeliveryLedgerUtil.toWindow(
              NotificationDeliveryLedgerUtil.countOutcomes(lastDay, isChannel),
            ),
            projectsAffected:
              NotificationDeliveryLedgerUtil.getProjectsAffected(
                read.projects,
                channel,
              ),
          };
        },
      );

    const isOnCallPage: (entry: NotificationDeliveryLedgerCount) => boolean = (
      entry: NotificationDeliveryLedgerCount,
    ): boolean => {
      return (
        entry.isOnCallPage &&
        entry.channel !== NotificationDeliveryLedgerChannel.OnCallPolicy
      );
    };

    return {
      isChecked: true,
      checkedAt: now.toISOString(),
      channels: channels,
      reasons: NotificationDeliveryLedgerUtil.getReasons(lastHour, lastDay),
      onCallPages: {
        lastHour: NotificationDeliveryLedgerUtil.toWindow(
          NotificationDeliveryLedgerUtil.countOutcomes(lastHour, isOnCallPage),
        ),
        lastDay: NotificationDeliveryLedgerUtil.toWindow(
          NotificationDeliveryLedgerUtil.countOutcomes(lastDay, isOnCallPage),
        ),
      },
      policyRunsNotStarted: {
        lastHour:
          NotificationDeliveryLedgerUtil.countPolicyRunsNotStarted(lastHour),
        lastDay:
          NotificationDeliveryLedgerUtil.countPolicyRunsNotStarted(lastDay),
      },
      emailReputation: NotificationDeliveryLedgerUtil.getEmailReputation(
        read,
        now,
      ),
    };
  }

  /*
   * The emails the server sent through its own settings in the last 24
   * hours, and those its mail service said later bounced for good or were
   * marked as spam (#12950). A project's own mail server is its own
   * account, judged by its own provider: left out.
   */
  public static getEmailReputation(
    read: Pick<NotificationDeliveryLedgerRead, "minutes" | "hours">,
    now: Date,
  ): EmailReputationCounts {
    const counts: EmailReputationCounts = { ...EMPTY_EMAIL_REPUTATION_COUNTS };

    for (const entry of NotificationDeliveryLedgerUtil.getLastDay(
      read,
      now.getTime(),
    )) {
      if (
        entry.channel !== NotificationDeliveryLedgerChannel.Email ||
        entry.config !== NotificationDeliveryLedgerConfig.Server
      ) {
        continue;
      }

      switch (entry.outcome) {
        case NotificationDeliveryLedgerOutcome.Sent:
          counts.sent += entry.count;
          break;
        case NotificationDeliveryLedgerOutcome.Undelivered:
          counts.bounced += entry.count;
          break;
        case NotificationDeliveryLedgerOutcome.Complained:
          counts.complained += entry.count;
          break;
        default:
          break;
      }
    }

    return counts;
  }

  // What is answered when Valkey could not be read: nothing said of delivery.
  public static getUncheckedAnswer(now: Date): NotificationDeliveryAnswer {
    const none: NotificationDeliveryWindow =
      NotificationDeliveryLedgerUtil.toWindow(emptyCounts());

    return {
      isChecked: false,
      checkedAt: now.toISOString(),
      channels: [],
      reasons: [],
      onCallPages: { lastHour: none, lastDay: none },
      policyRunsNotStarted: { lastHour: 0, lastDay: 0 },
      emailReputation: { ...EMPTY_EMAIL_REPUTATION_COUNTS },
    };
  }

  // The last 24 hours, by the hour, as the support bundle keeps them: the oldest first.
  public static getHourBuckets(
    read: NotificationDeliveryLedgerRead,
    now: Date,
  ): Array<NotificationDeliveryHourBucket> {
    return NotificationDeliveryLedgerUtil.getDayHours(now.getTime()).map(
      (hourMs: number): NotificationDeliveryHourBucket => {
        return {
          hourStart: new Date(hourMs).toISOString(),
          counts: read.hours
            .filter((entry: NotificationDeliveryLedgerHourCount): boolean => {
              return entry.hourMs === hourMs;
            })
            .map(
              (
                entry: NotificationDeliveryLedgerHourCount,
              ): NotificationDeliveryLedgerCount => {
                return {
                  channel: entry.channel,
                  config: entry.config,
                  isOnCallPage: entry.isOnCallPage,
                  outcome: entry.outcome,
                  reason: entry.reason,
                  count: entry.count,
                };
              },
            ),
        };
      },
    );
  }

  // What Admin Health judges on-call pages by, from the last hour's counts by the minute.
  public static getFacts(
    minutes: ReadonlyArray<NotificationDeliveryLedgerMinuteCount>,
    now: Date,
  ): NotificationDeliveryFacts {
    const lastHour: Array<NotificationDeliveryLedgerCount> =
      NotificationDeliveryLedgerUtil.getLastHour(minutes, now.getTime());
    const failures: Map<
      string,
      {
        channel: NotificationDeliveryLedgerChannel;
        reason: string;
        count: number;
      }
    > = new Map();

    for (const entry of lastHour) {
      if (
        !entry.isOnCallPage ||
        entry.channel === NotificationDeliveryLedgerChannel.OnCallPolicy ||
        !FAILURE_OUTCOMES.includes(entry.outcome)
      ) {
        continue;
      }

      const key: string = `${entry.channel}${FIELD_SEPARATOR}${entry.reason}`;
      const kept: {
        channel: NotificationDeliveryLedgerChannel;
        reason: string;
        count: number;
      } = failures.get(key) || {
        channel: entry.channel,
        reason: entry.reason,
        count: 0,
      };

      kept.count += entry.count;
      failures.set(key, kept);
    }

    return {
      onCallPagesLastHour: NotificationDeliveryLedgerUtil.countOutcomes(
        lastHour,
        (entry: NotificationDeliveryLedgerCount): boolean => {
          return (
            entry.isOnCallPage &&
            entry.channel !== NotificationDeliveryLedgerChannel.OnCallPolicy
          );
        },
      ),
      onCallFailuresLastHour: Array.from(failures.values()).sort(
        (
          a: { channel: string; reason: string; count: number },
          b: { channel: string; reason: string; count: number },
        ): number => {
          return b.count - a.count || a.channel.localeCompare(b.channel);
        },
      ),
      policyRunsNotStartedLastHour:
        NotificationDeliveryLedgerUtil.countPolicyRunsNotStarted(lastHour),
    };
  }

  /*
   * Whether on-call pages fail, as Admin Health says it: at least
   * ON_CALL_PAGES_FAILING_MIN_COUNT failed or never arrived in the last
   * hour, and at least ON_CALL_PAGES_FAILING_MIN_SHARE of those handed to
   * a provider. A few pages to numbers that do not exist on a busy server
   * are not the server failing.
   */
  public static isOnCallPagesFailing(
    facts: NotificationDeliveryFacts | null | undefined,
  ): boolean {
    if (!facts) {
      return false;
    }

    const failures: number = NotificationDeliveryLedgerUtil.getFailures(
      facts.onCallPagesLastHour,
    );
    const handedOver: number = Math.max(
      facts.onCallPagesLastHour.sent + facts.onCallPagesLastHour.failed,
      failures,
    );

    return (
      failures >= ON_CALL_PAGES_FAILING_MIN_COUNT &&
      handedOver > 0 &&
      failures / handedOver >= ON_CALL_PAGES_FAILING_MIN_SHARE
    );
  }

  /*
   * The reasons the finding names, the most first, in English as a
   * finding's values are: "SMS: Twilio 20003 (9); Email: SMTP 535 (3)".
   * Never a phone number or an address: a reason is a code.
   */
  public static describeFailures(facts: NotificationDeliveryFacts): string {
    const shown: Array<{
      channel: NotificationDeliveryLedgerChannel;
      reason: string;
      count: number;
    }> = facts.onCallFailuresLastHour.slice(
      0,
      ON_CALL_PAGES_FAILING_MAX_REASONS,
    );
    const others: number = facts.onCallFailuresLastHour
      .slice(ON_CALL_PAGES_FAILING_MAX_REASONS)
      .reduce((sum: number, entry: { count: number }): number => {
        return sum + entry.count;
      }, 0);

    const parts: Array<string> = shown.map(
      (entry: {
        channel: NotificationDeliveryLedgerChannel;
        reason: string;
        count: number;
      }): string => {
        const label: string =
          NotificationDeliveryLedgerUtil.getReasonLabel(entry.reason) ||
          "no error code";

        return `${NOTIFICATION_DELIVERY_CHANNEL_NAMES[entry.channel]}: ${label} (${entry.count})`;
      },
    );

    if (others > 0) {
      parts.push(`other reasons (${others})`);
    }

    // Counts that name no failure say no code rather than nothing.
    return parts.join("; ") || "no error code";
  }

  private static getReasons(
    lastHour: ReadonlyArray<NotificationDeliveryLedgerCount>,
    lastDay: ReadonlyArray<NotificationDeliveryLedgerCount>,
  ): Array<NotificationDeliveryReasonSummary> {
    const reasons: Map<string, NotificationDeliveryReasonSummary> = new Map();

    const add: (
      entries: ReadonlyArray<NotificationDeliveryLedgerCount>,
      window: "lastHour" | "lastDay",
    ) => void = (
      entries: ReadonlyArray<NotificationDeliveryLedgerCount>,
      window: "lastHour" | "lastDay",
    ): void => {
      for (const entry of entries) {
        if (
          entry.channel === NotificationDeliveryLedgerChannel.OnCallPolicy ||
          !FAILURE_OUTCOMES.includes(entry.outcome)
        ) {
          continue;
        }

        const key: string = [entry.channel, entry.config, entry.reason].join(
          FIELD_SEPARATOR,
        );
        const kept: NotificationDeliveryReasonSummary = reasons.get(key) || {
          channel: entry.channel,
          config: entry.config,
          reason: entry.reason,
          label: NotificationDeliveryLedgerUtil.getReasonLabel(entry.reason),
          // What it means is the server's to say (NotificationDeliveryReason).
          meaning: null,
          url: null,
          lastHour: 0,
          lastDay: 0,
        };

        kept[window] += entry.count;
        reasons.set(key, kept);
      }
    };

    add(lastHour, "lastHour");
    add(lastDay, "lastDay");

    return Array.from(reasons.values()).sort(
      (
        a: NotificationDeliveryReasonSummary,
        b: NotificationDeliveryReasonSummary,
      ): number => {
        return (
          b.lastHour - a.lastHour ||
          b.lastDay - a.lastDay ||
          NOTIFICATION_DELIVERY_CHANNELS.indexOf(a.channel) -
            NOTIFICATION_DELIVERY_CHANNELS.indexOf(b.channel) ||
          a.reason.localeCompare(b.reason)
        );
      },
    );
  }

  private static getProjectsAffected(
    projects: ReadonlyArray<NotificationDeliveryLedgerProjectsRead>,
    channel: NotificationDeliveryLedgerChannel,
  ): {
    lastHour: NotificationDeliveryProjectsAffected;
    lastDay: NotificationDeliveryProjectsAffected;
  } {
    const of: (
      config: NotificationDeliveryLedgerConfig,
    ) => NotificationDeliveryLedgerProjectsRead | undefined = (
      config: NotificationDeliveryLedgerConfig,
    ): NotificationDeliveryLedgerProjectsRead | undefined => {
      return projects.find(
        (entry: NotificationDeliveryLedgerProjectsRead): boolean => {
          return entry.channel === channel && entry.config === config;
        },
      );
    };

    const server: NotificationDeliveryLedgerProjectsRead | undefined = of(
      NotificationDeliveryLedgerConfig.Server,
    );
    const project: NotificationDeliveryLedgerProjectsRead | undefined = of(
      NotificationDeliveryLedgerConfig.Project,
    );

    return {
      lastHour: {
        server: server?.lastHour || 0,
        project: project?.lastHour || 0,
      },
      lastDay: {
        server: server?.lastDay || 0,
        project: project?.lastDay || 0,
      },
    };
  }

  private static countPolicyRunsNotStarted(
    entries: ReadonlyArray<NotificationDeliveryLedgerCount>,
  ): number {
    return entries.reduce(
      (sum: number, entry: NotificationDeliveryLedgerCount): number => {
        return entry.channel ===
          NotificationDeliveryLedgerChannel.OnCallPolicy &&
          entry.outcome === NotificationDeliveryLedgerOutcome.NotStarted
          ? sum + entry.count
          : sum;
      },
      0,
    );
  }
}
