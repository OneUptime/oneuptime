import GlobalConfigService from "../../Services/GlobalConfigService";
import ProbeService from "../../Services/ProbeService";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import ServerChannelSetup, {
  SERVER_CHANNEL_SETUP_SELECT,
  ServerSetUpProblemReading,
} from "./ServerChannelSetup";
import ServerSendingOutcomes, {
  ServerSendingOutcome,
} from "./ServerSendingOutcomes";
import ServerSendingSettings from "./ServerSendingSettings";
import ServerDeliveryOutcome, {
  ServerDeliveryChange,
} from "./ServerDeliveryOutcome";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import { ProbeConnectionStatus } from "../../../Models/DatabaseModels/Probe";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import ServerCredentialsCheck, {
  ServerCredentialsCheckOutcome,
} from "../../../Types/ServerSending/ServerCredentialsCheck";
import ServerSendingStatusUtil, {
  SERVER_EXTENDED_SENDING_CHANNELS,
  SERVER_SENDING_CHANNELS,
  ServerChannelFailure,
  ServerChannelStatus,
  ServerExtendedSendingChannel,
  ServerGlobalProbesStatus,
  ServerSendingChannel,
  ServerSendingFailureScope,
  ServerSendingHealth,
  ServerSendingHealthChannel,
  ServerSendingHealthEntry,
  ServerSendingSettingsFingerprints,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";

/*
 * CAN THIS SERVER SEND? THE ONE ANSWER ON THE SERVER.
 *
 * Per channel - email, SMS, calls, push - from the server's own settings
 * (ServerChannelSetup, the rules the Notification service sends by) and from
 * what the server remembers of its own last sends (GlobalConfig.
 * serverSendingHealth), as Types/ServerSending/ServerSendingStatus words it:
 * not-set-up, untested, working, or failing since when and why.
 *
 * Read by:
 *
 *   - GET /global-config/vars (anybody): canSendEmail, so the sign-in pages,
 *     the invite dialogs, Home and Create Monitor stop promising an email the
 *     server cannot send;
 *   - GET /global-config/sending-status (master admins): every channel, and
 *     whether the global probes report - the banner, and the server's setup
 *     checklist (#6824) and Welcome checklist (#6803) after it;
 *   - Forgot password, sign-in links and a sign-up that needs a link emailed
 *     (Identity): refused while email is not set up, the same answer for
 *     every address.
 *
 * Written by:
 *
 *   - the senders, through ServerSendingOutcomes, which the Notification
 *     service points at recordOutcome when it starts;
 *   - the daily check of the server's credentials, which sends nothing
 *     (recordCredentialsCheck, #12949);
 *   - GlobalConfigService, which starts a channel again at untested when its
 *     settings are saved (forgetChannels).
 *
 * SMS, calls and email can also change without a save, when the
 * GLOBAL_TWILIO_ environment variables set the Twilio account (#7515) or
 * the GLOBAL_EMAIL_ ones the email settings (#7738): their entries are
 * marked with the settings they were learned with, and one learned with
 * others is read as untested (ServerSendingSettings, #7736, #7803).
 */

/*
 * How long this server keeps what it read of the server's last sends before
 * it reads them again, for deciding whether a send is news worth a write.
 * Whatever is written is read fresh first.
 */
export const SERVER_SENDING_HEALTH_CACHE_TTL_MS: number = 60 * 1000;

// Per channel, the fingerprints of the settings it sends with (ServerSendingSettings).
type ChannelFingerprints = Partial<
  Record<ServerSendingHealthChannel, ServerSendingSettingsFingerprints | null>
>;

export interface ServerExtendedChannelHealthStatus {
  channel: ServerExtendedSendingChannel;
  state: ServerSendingState;
  hasWorked: boolean;
  lastWorkedAt: string | null;
  failingSince: string | null;
  lastFailure: string | null;
  setUpProblem: string | null;
  /*
   * When the credentials were last checked, without sending (#12949); why
   * that check could not tell, when it could not; and failing because
   * they were refused then.
   */
  credentialsCheckedAt?: string | null | undefined;
  credentialsUnchecked?: string | null | undefined;
  isCredentialsRefused?: boolean | undefined;
}

// One channel a check of the credentials speaks for, and the settings it checked.
export interface ServerCredentialsCheckedChannel {
  channel: ServerSendingHealthChannel;
  /*
   * The fingerprint of the settings that were checked, for email, SMS and
   * calls (ServerSendingSettings): null for a channel without one.
   */
  fingerprint: string | null;
}

interface CachedHealth {
  health: ServerSendingHealth;
  // The settings it was read with: an email, SMS or call entry is news for those.
  fingerprints: ChannelFingerprints;
  readAt: number;
}

export default class ServerSendingStatus {
  private static cachedHealth: CachedHealth | null = null;

  // For tests: forget what this server read.
  public static clearCache(): void {
    ServerSendingStatus.cachedHealth = null;
  }

  // The row the answers read: the settings, and what the server remembers.
  @CaptureSpan()
  public static async readConfig(): Promise<GlobalConfig | null> {
    return await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        ...SERVER_CHANNEL_SETUP_SELECT,
        serverSendingHealth: true,
      },
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * What the server remembers of a channel's sends with the settings it
   * sends with now: an email, SMS or call entry learned with other settings
   * is read as nothing remembered.
   */
  public static getCurrentEntry(
    health: ServerSendingHealth,
    channel: ServerSendingChannel,
    config: GlobalConfig | null,
  ): ServerSendingHealthEntry {
    return ServerSendingStatusUtil.getCurrentEntry(
      health,
      channel,
      ServerSendingSettings.getFingerprints(channel, config),
    );
  }

  // Every channel's status, from a row read with readConfig.
  public static getStatusesFrom(
    config: GlobalConfig | null,
  ): Array<ServerChannelStatus> {
    return SERVER_SENDING_CHANNELS.map(
      (channel: ServerSendingChannel): ServerChannelStatus => {
        return ServerSendingStatus.getStatusFrom(config, channel);
      },
    );
  }

  public static getStatusFrom(
    config: GlobalConfig | null,
    channel: ServerSendingChannel,
  ): ServerChannelStatus {
    const health: ServerSendingHealth = ServerSendingStatusUtil.readHealth(
      config?.serverSendingHealth,
    );

    // What is missing, in English and in words a page says in its reader's language (#9437).
    const setUpProblem: ServerSetUpProblemReading | null =
      ServerChannelSetup.readSetUpProblem(channel, config);

    return ServerSendingStatusUtil.getStatus({
      channel: channel,
      setUpProblem: setUpProblem?.english || null,
      setUpProblemWords: setUpProblem?.words || null,
      entry: ServerSendingStatus.getCurrentEntry(health, channel, config),
    });
  }

  @CaptureSpan()
  public static async getStatuses(): Promise<Array<ServerChannelStatus>> {
    return ServerSendingStatus.getStatusesFrom(
      await ServerSendingStatus.readConfig(),
    );
  }

  @CaptureSpan()
  public static async getStatus(
    channel: ServerSendingChannel,
  ): Promise<ServerChannelStatus> {
    return ServerSendingStatus.getStatusFrom(
      await ServerSendingStatus.readConfig(),
      channel,
    );
  }

  public static getExtendedChannelStatusFrom(
    config: GlobalConfig | null,
    channel: ServerExtendedSendingChannel,
  ): ServerExtendedChannelHealthStatus {
    const health: ServerSendingHealth = ServerSendingStatusUtil.readHealth(
      config?.serverSendingHealth,
    );
    const setUpProblem: string | null =
      ServerChannelSetup.getExtendedSetUpProblem(channel, config);
    const entry: ServerSendingHealthEntry = ServerSendingStatusUtil.getEntry(
      health,
      channel,
    );
    // Its sends refused, or the messages they sent not delivered (#12936).
    const failure: ServerChannelFailure =
      ServerSendingStatusUtil.getFailure(entry);
    const state: ServerSendingState = ServerSendingStatusUtil.getState({
      isSetUp: !setUpProblem,
      entry,
    });

    return {
      channel,
      state: state,
      hasWorked: Boolean(entry.lastSucceededAt),
      lastWorkedAt: entry.lastSucceededAt,
      failingSince: failure.failingSince,
      lastFailure: failure.lastFailure,
      setUpProblem,
      // What the last check of the credentials found (#12949).
      credentialsCheckedAt: setUpProblem
        ? null
        : entry.credentialsCheckedAt || null,
      credentialsUnchecked:
        setUpProblem || ServerCredentialsCheck.isRefused(entry)
          ? null
          : entry.credentialsUnchecked || null,
      isCredentialsRefused:
        state === ServerSendingState.Failing &&
        Boolean(failure.isCredentialsRefused),
    };
  }

  public static getExtendedChannelStatusesFrom(
    config: GlobalConfig | null,
  ): Array<ServerExtendedChannelHealthStatus> {
    return SERVER_EXTENDED_SENDING_CHANNELS.map(
      (
        channel: ServerExtendedSendingChannel,
      ): ServerExtendedChannelHealthStatus => {
        return ServerSendingStatus.getExtendedChannelStatusFrom(
          config,
          channel,
        );
      },
    );
  }

  @CaptureSpan()
  public static async getExtendedChannelStatuses(): Promise<
    Array<ServerExtendedChannelHealthStatus>
  > {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        metaWhatsAppAccessToken: true,
        metaWhatsAppPhoneNumberId: true,
        telegramBotToken: true,
        serverSendingHealth: true,
      },
      props: {
        isRoot: true,
      },
    });

    return ServerSendingStatus.getExtendedChannelStatusesFrom(config);
  }

  /*
   * Whether the server's email settings would let an email go out at all.
   * What a sign-in page's request is refused on: not set up is known for
   * certain, so nobody is sent to wait for an email that cannot come.
   */
  @CaptureSpan()
  public static async isEmailSetUp(): Promise<boolean> {
    return (
      ServerChannelSetup.getEmailSetUpProblem(
        await ServerSendingStatus.readConfig(),
      ) === null
    );
  }

  /*
   * Whether the server's email settings are read, and are missing or
   * incomplete: what Forgot password, sign-in links and a sign-up that needs
   * a link emailed are refused on, the same answer for every address. A
   * read that fails, or finds no row, is not that: the request goes on as it
   * always did, and the send says how it went.
   */
  @CaptureSpan()
  public static async isEmailKnownNotSetUp(): Promise<boolean> {
    try {
      const config: GlobalConfig | null =
        await ServerSendingStatus.readConfig();

      if (!config) {
        return false;
      }

      return ServerChannelSetup.getEmailSetUpProblem(config) !== null;
    } catch (err) {
      logger.warn("Could not read whether this server's email is set up.");
      logger.warn(err);
      return false;
    }
  }

  /*
   * What a page anybody can open may say about email: false while it is not
   * set up, or is and has never managed to send (canSendPublicly).
   */
  public static canSendEmailPubliclyFrom(config: GlobalConfig | null): boolean {
    return ServerSendingStatusUtil.canSendPublicly(
      ServerSendingStatus.getStatusFrom(config, ServerSendingChannel.Email),
    );
  }

  /*
   * Whether the server's global Twilio / SMS-and-Call gateway is configured
   * and can send publicly, so self-hosted project admins can see whether
   * SMS and Calls are already inherited from the server defaults.
   */
  public static canSendSmsOrCallPubliclyFrom(
    config: GlobalConfig | null,
  ): boolean {
    return (
      ServerSendingStatusUtil.canSendPublicly(
        ServerSendingStatus.getStatusFrom(config, ServerSendingChannel.SMS),
      ) ||
      ServerSendingStatusUtil.canSendPublicly(
        ServerSendingStatus.getStatusFrom(config, ServerSendingChannel.Call),
      )
    );
  }

  @CaptureSpan()
  public static async canSendEmailPublicly(): Promise<boolean> {
    return ServerSendingStatus.canSendEmailPubliclyFrom(
      await ServerSendingStatus.readConfig(),
    );
  }

  /*
   * How many global probes the server has and how many report: monitors
   * that run on them go unchecked when none does. Null when it has none.
   */
  @CaptureSpan()
  public static async getGlobalProbesStatus(): Promise<ServerGlobalProbesStatus | null> {
    const total: PositiveNumber = await ProbeService.countBy({
      query: {
        isGlobalProbe: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (total.toNumber() === 0) {
      return null;
    }

    const reporting: PositiveNumber = await ProbeService.countBy({
      query: {
        isGlobalProbe: true,
        connectionStatus: ProbeConnectionStatus.Connected,
      },
      props: {
        isRoot: true,
      },
    });

    return {
      total: total.toNumber(),
      reporting: reporting.toNumber(),
    };
  }

  // The body of GET /global-config/sending-status.
  @CaptureSpan()
  public static async getAnswer(): Promise<ServerSendingStatusAnswer> {
    const [channels, globalProbes] = await Promise.all([
      ServerSendingStatus.getStatuses(),
      ServerSendingStatus.getGlobalProbesStatus(),
    ]);

    return {
      channels: channels,
      globalProbes: globalProbes,
    };
  }

  /*
   * What the server remembers, read fresh, with the fingerprints of the
   * routes the settings give - never the settings themselves, which hold
   * credentials and are not kept past the read.
   */
  private static async readHealthFromDatabase(): Promise<CachedHealth> {
    const config: GlobalConfig | null = await ServerSendingStatus.readConfig();

    const fingerprints: ChannelFingerprints = {};

    for (const channel of SERVER_SENDING_CHANNELS) {
      fingerprints[channel] = ServerSendingSettings.getFingerprints(
        channel,
        config,
      );
    }

    const read: CachedHealth = {
      health: ServerSendingStatusUtil.readHealth(config?.serverSendingHealth),
      fingerprints: fingerprints,
      readAt: Date.now(),
    };

    ServerSendingStatus.cachedHealth = read;

    return read;
  }

  private static async readHealth(): Promise<CachedHealth> {
    const cached: CachedHealth | null = ServerSendingStatus.cachedHealth;

    if (
      cached &&
      Date.now() - cached.readAt < SERVER_SENDING_HEALTH_CACHE_TTL_MS
    ) {
      return cached;
    }

    return await ServerSendingStatus.readHealthFromDatabase();
  }

  private static async writeHealth(
    health: ServerSendingHealth,
    fingerprints: ChannelFingerprints,
  ): Promise<void> {
    await GlobalConfigService.writeServerSendingHealth(health);

    ServerSendingStatus.cachedHealth = {
      health: health,
      fingerprints: fingerprints,
      readAt: Date.now(),
    };
  }

  /*
   * Writes down how one of the server's own sends went, when it is news: a
   * change at once (the first that goes out, the first that fails, a new
   * reason), the same news at most once an hour
   * (SERVER_SENDING_HEALTH_REWRITE_INTERVAL_MS). What is written is decided
   * again on a fresh read, so two servers sending at once lose nothing but
   * the order of their news.
   *
   * An email, SMS or call entry learned with other settings than the ones
   * the channel sends with now is read as nothing remembered, so the first
   * send with the new settings is news, and the entry written is marked
   * with the settings it was learned with.
   */
  @CaptureSpan()
  public static async recordOutcome(
    outcome: ServerSendingOutcome,
  ): Promise<void> {
    const now: Date = new Date();
    const reason: string = outcome.reason || "";
    const recipient: string = outcome.recipient || "";
    const scope: ServerSendingFailureScope =
      outcome.scope || ServerSendingFailureScope.Server;

    /*
     * What was said after the provider took a message (#12936), by its own
     * rules (ServerDeliveryOutcome): null for how a send went.
     */
    const delivery: ServerDeliveryChange | null =
      ServerDeliveryOutcome.getChange(outcome, now);

    /*
     * A recipient's refusal with no recipient named has nowhere to be kept:
     * it is only that email's, on its log row.
     */
    if (
      !delivery &&
      !outcome.succeeded &&
      scope === ServerSendingFailureScope.Recipient &&
      !recipient
    ) {
      return;
    }

    const isNews: (entry: ServerSendingHealthEntry) => boolean = (
      entry: ServerSendingHealthEntry,
    ): boolean => {
      if (delivery) {
        return delivery.isNews(entry);
      }

      if (outcome.succeeded) {
        return ServerSendingStatusUtil.shouldWriteSucceeded(
          entry,
          now,
          recipient,
        );
      }

      switch (scope) {
        case ServerSendingFailureScope.Recipient:
          return ServerSendingStatusUtil.shouldWriteRecipientRefused(
            entry,
            recipient,
            reason,
            now,
          );
        case ServerSendingFailureScope.Throttled:
          return ServerSendingStatusUtil.shouldWriteThrottled(entry, now);
        default:
          return ServerSendingStatusUtil.shouldWriteFailed(entry, reason, now);
      }
    };

    const written: (
      entry: ServerSendingHealthEntry,
    ) => ServerSendingHealthEntry = (
      entry: ServerSendingHealthEntry,
    ): ServerSendingHealthEntry => {
      if (delivery) {
        return delivery.written(entry);
      }

      if (outcome.succeeded) {
        return ServerSendingStatusUtil.withSucceeded(entry, now, recipient);
      }

      switch (scope) {
        case ServerSendingFailureScope.Recipient:
          return ServerSendingStatusUtil.withRecipientRefused(
            entry,
            recipient,
            reason,
            now,
          );
        case ServerSendingFailureScope.Throttled:
          return ServerSendingStatusUtil.withThrottled(entry, reason, now);
        default:
          return ServerSendingStatusUtil.withFailed(entry, reason, now);
      }
    };

    const known: CachedHealth = await ServerSendingStatus.readHealth();

    if (
      !isNews(
        ServerSendingStatusUtil.getCurrentEntry(
          known.health,
          outcome.channel,
          known.fingerprints[outcome.channel] || null,
        ),
      )
    ) {
      return;
    }

    const fresh: CachedHealth =
      await ServerSendingStatus.readHealthFromDatabase();
    const fingerprints: ServerSendingSettingsFingerprints | null =
      fresh.fingerprints[outcome.channel] || null;
    const entry: ServerSendingHealthEntry =
      ServerSendingStatusUtil.getCurrentEntry(
        fresh.health,
        outcome.channel,
        fingerprints,
      );

    if (!isNews(entry)) {
      return;
    }

    const health: ServerSendingHealth = { ...fresh.health };

    health[outcome.channel] = ServerSendingStatusUtil.withSettingsFingerprint(
      written(entry),
      fingerprints,
    );

    await ServerSendingStatus.writeHealth(health, fresh.fingerprints);
  }

  /*
   * Writes down what a check of the credentials found (#12949,
   * ServerCredentialsCheck), on each channel it speaks for - SMS and calls
   * share their Twilio account - read fresh, as recordOutcome writes a
   * send's. Not on a channel whose settings changed while the check ran
   * (its fingerprint): it says nothing of the new ones, which the next
   * check asks about.
   */
  @CaptureSpan()
  public static async recordCredentialsCheck(data: {
    channels: Array<ServerCredentialsCheckedChannel>;
    outcome: ServerCredentialsCheckOutcome;
    now?: Date | undefined;
  }): Promise<void> {
    const now: Date = data.now || new Date();
    const fresh: CachedHealth =
      await ServerSendingStatus.readHealthFromDatabase();
    const health: ServerSendingHealth = { ...fresh.health };
    let isWritten: boolean = false;

    for (const checked of data.channels) {
      const fingerprints: ServerSendingSettingsFingerprints | null =
        fresh.fingerprints[checked.channel] || null;

      if ((fingerprints?.current || null) !== checked.fingerprint) {
        continue;
      }

      health[checked.channel] = ServerSendingStatusUtil.withSettingsFingerprint(
        ServerCredentialsCheck.withChecked(
          ServerSendingStatusUtil.getCurrentEntry(
            fresh.health,
            checked.channel,
            fingerprints,
          ),
          data.outcome,
          now,
        ),
        fingerprints,
      );
      isWritten = true;
    }

    if (isWritten) {
      await ServerSendingStatus.writeHealth(health, fresh.fingerprints);
    }
  }

  /*
   * Starts channels again at untested: their settings were saved, and what
   * the server remembers was learned with the ones before.
   */
  @CaptureSpan()
  public static async forgetChannels(
    channels: Array<ServerSendingHealthChannel>,
  ): Promise<void> {
    await GlobalConfigService.forgetServerSendingHealthOf(channels);
    ServerSendingStatus.clearCache();
  }

  /*
   * Points the senders at recordOutcome (ServerSendingOutcomes). Called once
   * by the Notification service as it starts.
   */
  public static startRecordingOutcomes(): void {
    ServerSendingOutcomes.register(
      async (outcome: ServerSendingOutcome): Promise<void> => {
        try {
          await ServerSendingStatus.recordOutcome(outcome);
        } catch (err) {
          logger.warn(
            `Could not write down how one of this server's own ${outcome.channel} sends went.`,
          );
          logger.warn(err);
        }
      },
    );
  }
}
