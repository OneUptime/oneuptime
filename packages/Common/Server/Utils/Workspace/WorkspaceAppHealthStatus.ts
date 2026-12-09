import crypto from "crypto";
import GlobalConfigService from "../../Services/GlobalConfigService";
import WorkspaceProjectAuthTokenService from "../../Services/WorkspaceProjectAuthTokenService";
import WorkspaceProjectAuthToken from "../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import {
  EncryptionSecret,
  MicrosoftTeamsAppClientId,
  MicrosoftTeamsAppClientSecret,
  MicrosoftTeamsAppTenantId,
  MicrosoftTeamsCloudSetting,
  SlackAppClientId,
  SlackAppClientSecret,
  SlackAppSigningSecret,
} from "../../EnvironmentConfig";
import PartialEntity from "../../../Types/Database/PartialEntity";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import WorkspaceAppOutcomes, {
  WorkspaceAppOutcome,
} from "./WorkspaceAppOutcomes";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceAppHealthUtil, {
  MicrosoftTeamsAppHealthEntry,
  MicrosoftTeamsSignInOutcome,
  SlackAppHealthEntry,
  WORKSPACE_APP_SETTING_NAMES,
  WorkspaceApp,
  WorkspaceAppSetting,
  WorkspaceAppStatus,
} from "../../../Types/Workspace/WorkspaceAppHealth";

/*
 * THE SLACK AND MICROSOFT TEAMS APPS THIS SERVER RUNS WITH, ON THE SERVER
 * (#12944).
 *
 * Writes down how they fare (Types/Workspace/WorkspaceAppHealth has the
 * rules) on the one settings row, GlobalConfig.slackAppHealth and
 * .microsoftTeamsAppHealth, from:
 *
 *   - what the code that uses them tells WorkspaceAppOutcomes: Slack's
 *     requests accepted or refused for their signature - a refused one only
 *     when it names a Slack workspace a project here is connected to
 *     (#13058) - its token exchanges, the Teams bot's token requests, its
 *     posts the Bot Framework took or refused (#13054) and the tokens
 *     Teams sends it, accepted or refused though the Bot Framework signed
 *     them - a refused one only from a tenant a project here is connected
 *     to (#13057) - recordOutcome, registered as the process starts
 *     (startRecordingOutcomes, Notification/ProcessHooks);
 *   - the server's own check of its Teams app (checkMicrosoftTeamsApp), a
 *     token request the Workers make once a day, and once an hour while it
 *     fails (MicrosoftTeams:CheckApp).
 *
 * News is decided on what this process read in the last minute, and decided
 * again on a fresh read before it is written, so two servers that learn the
 * same thing at once lose nothing but the order of their news. Every write
 * is one statement with no hooks, and leaves updatedAt alone.
 *
 * Read by the server setup checklist (ServerSetupChecklist.readFacts),
 * which OneUptime Health and `npm run doctor` read in turn.
 */

// How long this process keeps what it read before it reads it again.
export const WORKSPACE_APP_HEALTH_CACHE_TTL_MS: number = 60 * 1000;

// What a fingerprint is a hash of, so no other hash of the same settings reads alike.
const FINGERPRINT_SCHEME: string = "workspace-app-health:1";

/*
 * How long this process keeps the ids of the Slack workspaces projects here
 * are connected to (#13058), and of the Microsoft Teams tenants (#13057): a
 * flood of refused requests reads them once.
 */
export const SLACK_CONNECTED_WORKSPACES_CACHE_TTL_MS: number = 60 * 1000;

interface CachedEntries {
  slack: unknown;
  microsoftTeams: unknown;
  readAt: number;
}

export default class WorkspaceAppHealthStatus {
  private static cached: CachedEntries | null = null;

  // The ids connections of each kind are stored under, as last read.
  private static connectedWorkspaces: Map<
    WorkspaceType,
    { ids: ReadonlySet<string>; readAt: number }
  > = new Map();

  // The read of them under way, which every refusal meanwhile waits for.
  private static connectedWorkspacesReads: Map<
    WorkspaceType,
    Promise<ReadonlySet<string>>
  > = new Map();

  // For tests: forget what this process read.
  public static clearCache(): void {
    WorkspaceAppHealthStatus.cached = null;
    WorkspaceAppHealthStatus.connectedWorkspaces = new Map();
    WorkspaceAppHealthStatus.connectedWorkspacesReads = new Map();
  }

  // The settings of each app the server runs with, by name, and whether each is set.
  public static getSettings(): Record<
    WorkspaceApp,
    Array<WorkspaceAppSetting>
  > {
    const values: Record<string, string | null> = {
      SLACK_APP_CLIENT_ID: SlackAppClientId,
      SLACK_APP_CLIENT_SECRET: SlackAppClientSecret,
      SLACK_APP_SIGNING_SECRET: SlackAppSigningSecret,
      MICROSOFT_TEAMS_APP_CLIENT_ID: MicrosoftTeamsAppClientId,
      MICROSOFT_TEAMS_APP_CLIENT_SECRET: MicrosoftTeamsAppClientSecret,
      MICROSOFT_TEAMS_APP_TENANT_ID: MicrosoftTeamsAppTenantId,
    };

    const of: (app: WorkspaceApp) => Array<WorkspaceAppSetting> = (
      app: WorkspaceApp,
    ): Array<WorkspaceAppSetting> => {
      return WORKSPACE_APP_SETTING_NAMES[app].map(
        (name: string): WorkspaceAppSetting => {
          return {
            name: name,
            isSet: Boolean((values[name] || "").trim()),
          };
        },
      );
    };

    return {
      [WorkspaceApp.Slack]: of(WorkspaceApp.Slack),
      [WorkspaceApp.MicrosoftTeams]: of(WorkspaceApp.MicrosoftTeams),
    };
  }

  // A keyed hash of settings, each part length-prefixed: never a setting itself.
  public static fingerprint(parts: Array<string | null>): string {
    const message: string = [FINGERPRINT_SCHEME, ...parts]
      .map((part: string | null): string => {
        const text: string = (part || "").trim();
        return `${text.length}:${text}`;
      })
      .join("");

    return crypto
      .createHmac("sha256", EncryptionSecret.toString())
      .update(message)
      .digest("hex");
  }

  public static getSlackFingerprints(): {
    signingSecret: string;
    client: string;
  } {
    return {
      signingSecret: WorkspaceAppHealthStatus.fingerprint([
        "slack-signing-secret",
        SlackAppSigningSecret,
      ]),
      client: WorkspaceAppHealthStatus.fingerprint([
        "slack-client",
        SlackAppClientId,
        SlackAppClientSecret,
      ]),
    };
  }

  public static getMicrosoftTeamsFingerprint(): string {
    return WorkspaceAppHealthStatus.fingerprint([
      "microsoft-teams",
      MicrosoftTeamsAppClientId,
      MicrosoftTeamsAppClientSecret,
      MicrosoftTeamsAppTenantId,
    ]);
  }

  // The settings the Teams bot checks the tokens Teams sends with (#13057).
  public static getMicrosoftTeamsIncomingFingerprint(): string {
    return WorkspaceAppHealthStatus.fingerprint([
      "microsoft-teams-incoming",
      MicrosoftTeamsAppClientId,
      MicrosoftTeamsCloudSetting,
    ]);
  }

  // Whether every setting of the app is set: only then is anything learned of it.
  public static isSetUp(app: WorkspaceApp): boolean {
    return WorkspaceAppHealthStatus.getSettings()[app].every(
      (setting: WorkspaceAppSetting): boolean => {
        return setting.isSet;
      },
    );
  }

  @CaptureSpan()
  public static async readConfig(): Promise<GlobalConfig | null> {
    return await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        slackAppHealth: true,
        microsoftTeamsAppHealth: true,
      },
      props: {
        isRoot: true,
      },
    });
  }

  // Both apps, where they stand, from a settings row read with both columns.
  public static getStatusesFrom(
    config: Partial<GlobalConfig> | null,
  ): Array<WorkspaceAppStatus> {
    const settings: Record<
      WorkspaceApp,
      Array<WorkspaceAppSetting>
    > = WorkspaceAppHealthStatus.getSettings();

    return [
      WorkspaceAppHealthUtil.getSlackStatus({
        settings: settings[WorkspaceApp.Slack],
        entry: WorkspaceAppHealthStatus.currentSlackEntry(
          config?.slackAppHealth,
        ),
      }),
      WorkspaceAppHealthUtil.getMicrosoftTeamsStatus({
        settings: settings[WorkspaceApp.MicrosoftTeams],
        entry: WorkspaceAppHealthStatus.currentMicrosoftTeamsEntry(
          config?.microsoftTeamsAppHealth,
        ),
        clientId: MicrosoftTeamsAppClientId,
      }),
    ];
  }

  // Both apps, where they stand now.
  @CaptureSpan()
  public static async readStatuses(): Promise<Array<WorkspaceAppStatus>> {
    return WorkspaceAppHealthStatus.getStatusesFrom(
      await WorkspaceAppHealthStatus.readConfig(),
    );
  }

  private static currentSlackEntry(value: unknown): SlackAppHealthEntry {
    return WorkspaceAppHealthUtil.getCurrentSlackEntry(
      WorkspaceAppHealthUtil.readSlackEntry(value),
      WorkspaceAppHealthStatus.getSlackFingerprints(),
    );
  }

  private static currentMicrosoftTeamsEntry(
    value: unknown,
  ): MicrosoftTeamsAppHealthEntry {
    return WorkspaceAppHealthUtil.getCurrentMicrosoftTeamsEntry(
      WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(value),
      WorkspaceAppHealthStatus.getMicrosoftTeamsFingerprint(),
      WorkspaceAppHealthStatus.getMicrosoftTeamsIncomingFingerprint(),
    );
  }

  private static async readFromDatabase(): Promise<CachedEntries> {
    const config: GlobalConfig | null =
      await WorkspaceAppHealthStatus.readConfig();

    const read: CachedEntries = {
      slack: config?.slackAppHealth || null,
      microsoftTeams: config?.microsoftTeamsAppHealth || null,
      readAt: Date.now(),
    };

    WorkspaceAppHealthStatus.cached = read;

    return read;
  }

  private static async readCached(): Promise<CachedEntries> {
    const cached: CachedEntries | null = WorkspaceAppHealthStatus.cached;

    if (
      cached &&
      Date.now() - cached.readAt < WORKSPACE_APP_HEALTH_CACHE_TTL_MS
    ) {
      return cached;
    }

    return await WorkspaceAppHealthStatus.readFromDatabase();
  }

  // One app's column, written alone: no hooks, no updatedAt.
  private static async write(
    app: WorkspaceApp,
    entry: SlackAppHealthEntry | MicrosoftTeamsAppHealthEntry,
  ): Promise<void> {
    const column: keyof GlobalConfig =
      app === WorkspaceApp.Slack ? "slackAppHealth" : "microsoftTeamsAppHealth";
    const data: PartialEntity<GlobalConfig> = {};

    (data as Record<string, unknown>)[column] =
      WorkspaceAppHealthUtil.toJSON(entry);

    await GlobalConfigService.updateColumnsByIdWithoutHooks({
      id: ObjectID.getZeroObjectID(),
      data: data,
      skipUpdateDateColumn: true,
    });

    const cached: CachedEntries | null = WorkspaceAppHealthStatus.cached;

    if (cached) {
      WorkspaceAppHealthStatus.cached = {
        ...cached,
        [app === WorkspaceApp.Slack ? "slack" : "microsoftTeams"]:
          WorkspaceAppHealthUtil.toJSON(entry),
      };
    }
  }

  /*
   * Writes one app's entry when what was learned is news: decided on what
   * this process read lately, then again on a fresh read, which the entry
   * written is made from.
   */
  private static async writeIfNews<T>(data: {
    app: WorkspaceApp;
    current: (value: unknown) => T;
    isNews: (entry: T) => boolean;
    next: (entry: T) => SlackAppHealthEntry | MicrosoftTeamsAppHealthEntry;
  }): Promise<void> {
    const pick: (entries: CachedEntries) => unknown = (
      entries: CachedEntries,
    ): unknown => {
      return data.app === WorkspaceApp.Slack
        ? entries.slack
        : entries.microsoftTeams;
    };

    const known: T = data.current(
      pick(await WorkspaceAppHealthStatus.readCached()),
    );

    if (!data.isNews(known)) {
      return;
    }

    const fresh: T = data.current(
      pick(await WorkspaceAppHealthStatus.readFromDatabase()),
    );

    if (!data.isNews(fresh)) {
      return;
    }

    await WorkspaceAppHealthStatus.write(data.app, data.next(fresh));
  }

  /*
   * Whether a request refused for its signature names a Slack workspace or
   * Enterprise organization a project on this server is connected to
   * (#13058), by the ids the connections are stored under - read at most
   * once a minute however many requests are refused, so a flood of forged
   * ones costs one read. False when it names none, or they cannot be read:
   * a refusal not counted leaves the Slack app as it stands.
   */
  @CaptureSpan()
  public static async isOfConnectedSlackWorkspace(
    workspaceIds: unknown,
  ): Promise<boolean> {
    if (
      WorkspaceAppHealthUtil.readSlackWorkspaceIds(workspaceIds).length === 0
    ) {
      return false;
    }

    try {
      return WorkspaceAppHealthUtil.isRefusalCounted({
        workspaceIds: workspaceIds,
        connectedWorkspaceIds:
          await WorkspaceAppHealthStatus.readConnectedWorkspaces(
            WorkspaceType.Slack,
          ),
      });
    } catch (err) {
      logger.warn(
        "Could not read the Slack workspaces this server is connected to.",
      );
      logger.warn(err);
      return false;
    }
  }

  /*
   * Whether the activity of a token the Teams bot refused names a tenant a
   * project on this server is connected to (#13057), as the Slack
   * workspaces are read (#13058). A token the Bot Framework signed for
   * another bot is one its owner can send here too; the tenant is one a
   * stranger would have to know. False when it names none, or they cannot
   * be read: a refusal not counted leaves the Teams app as it stands.
   */
  @CaptureSpan()
  public static async isOfConnectedMicrosoftTeamsTenant(
    tenantId: string | null | undefined,
  ): Promise<boolean> {
    // A tenant ID is a GUID, which no one case writes.
    const id: string = (tenantId || "").trim().toLowerCase();

    if (!id) {
      return false;
    }

    try {
      const connected: ReadonlySet<string> =
        await WorkspaceAppHealthStatus.readConnectedWorkspaces(
          WorkspaceType.MicrosoftTeams,
        );

      for (const connectedId of connected) {
        if (connectedId.trim().toLowerCase() === id) {
          return true;
        }
      }

      return false;
    } catch (err) {
      logger.warn(
        "Could not read the Microsoft Teams tenants this server is connected to.",
      );
      logger.warn(err);
      return false;
    }
  }

  private static async readConnectedWorkspaces(
    workspaceType: WorkspaceType,
  ): Promise<ReadonlySet<string>> {
    const cached: { ids: ReadonlySet<string>; readAt: number } | undefined =
      WorkspaceAppHealthStatus.connectedWorkspaces.get(workspaceType);

    if (
      cached &&
      Date.now() - cached.readAt < SLACK_CONNECTED_WORKSPACES_CACHE_TTL_MS
    ) {
      return cached.ids;
    }

    let read: Promise<ReadonlySet<string>> | undefined =
      WorkspaceAppHealthStatus.connectedWorkspacesReads.get(workspaceType);

    if (!read) {
      read = WorkspaceAppHealthStatus.readConnectedWorkspacesFromDatabase(
        workspaceType,
      ).finally((): void => {
        WorkspaceAppHealthStatus.connectedWorkspacesReads.delete(workspaceType);
      });

      WorkspaceAppHealthStatus.connectedWorkspacesReads.set(
        workspaceType,
        read,
      );
    }

    return await read;
  }

  private static async readConnectedWorkspacesFromDatabase(
    workspaceType: WorkspaceType,
  ): Promise<ReadonlySet<string>> {
    const connections: Array<WorkspaceProjectAuthToken> =
      await WorkspaceProjectAuthTokenService.findBy({
        query: {
          workspaceType: workspaceType,
        },
        select: {
          workspaceProjectId: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    const ids: Set<string> = new Set<string>();

    for (const connection of connections) {
      if (connection.workspaceProjectId) {
        ids.add(connection.workspaceProjectId);
      }
    }

    WorkspaceAppHealthStatus.connectedWorkspaces.set(workspaceType, {
      ids: ids,
      readAt: Date.now(),
    });

    return ids;
  }

  /*
   * Writes down what the code that uses an app told, when it is news. Only
   * an app whose every setting is set learns anything: a half-set app says
   * so from its settings alone.
   */
  @CaptureSpan()
  public static async recordOutcome(
    outcome: WorkspaceAppOutcome,
    now: Date = new Date(),
  ): Promise<void> {
    switch (outcome.kind) {
      case "slack-request": {
        if (!WorkspaceAppHealthStatus.isSetUp(WorkspaceApp.Slack)) {
          return;
        }

        /*
         * A refusal counts only when the request names a Slack workspace
         * or Enterprise organization a project here is connected to
         * (#13058): a forged request must not say the signing secret is
         * wrong.
         */
        if (
          !outcome.isAccepted &&
          !(await WorkspaceAppHealthStatus.isOfConnectedSlackWorkspace(
            outcome.workspaceIds,
          ))
        ) {
          return;
        }

        await WorkspaceAppHealthStatus.writeIfNews<SlackAppHealthEntry>({
          app: WorkspaceApp.Slack,
          current: WorkspaceAppHealthStatus.currentSlackEntry,
          isNews: (entry: SlackAppHealthEntry): boolean => {
            return WorkspaceAppHealthUtil.isSlackRequestNews(
              entry,
              outcome.isAccepted,
              now,
            );
          },
          next: (entry: SlackAppHealthEntry): SlackAppHealthEntry => {
            return WorkspaceAppHealthUtil.withSlackRequest(
              entry,
              outcome.isAccepted,
              now,
            );
          },
        });
        return;
      }
      case "slack-exchange": {
        if (!WorkspaceAppHealthStatus.isSetUp(WorkspaceApp.Slack)) {
          return;
        }

        await WorkspaceAppHealthStatus.writeIfNews<SlackAppHealthEntry>({
          app: WorkspaceApp.Slack,
          current: WorkspaceAppHealthStatus.currentSlackEntry,
          isNews: (entry: SlackAppHealthEntry): boolean => {
            return WorkspaceAppHealthUtil.isSlackExchangeNews(
              entry,
              outcome.outcome,
              now,
            );
          },
          next: (entry: SlackAppHealthEntry): SlackAppHealthEntry => {
            return WorkspaceAppHealthUtil.withSlackExchange(
              entry,
              outcome.outcome,
              now,
            );
          },
        });
        return;
      }
      case "microsoft-teams-post": {
        if (!WorkspaceAppHealthStatus.isSetUp(WorkspaceApp.MicrosoftTeams)) {
          return;
        }

        await WorkspaceAppHealthStatus.writeIfNews<MicrosoftTeamsAppHealthEntry>(
          {
            app: WorkspaceApp.MicrosoftTeams,
            current: WorkspaceAppHealthStatus.currentMicrosoftTeamsEntry,
            isNews: (entry: MicrosoftTeamsAppHealthEntry): boolean => {
              return WorkspaceAppHealthUtil.isMicrosoftTeamsPostNews(
                entry,
                outcome.outcome,
                now,
              );
            },
            next: (
              entry: MicrosoftTeamsAppHealthEntry,
            ): MicrosoftTeamsAppHealthEntry => {
              return WorkspaceAppHealthUtil.withMicrosoftTeamsPost(
                entry,
                outcome.outcome,
                now,
              );
            },
          },
        );
        return;
      }
      case "microsoft-teams-incoming": {
        if (!WorkspaceAppHealthStatus.isSetUp(WorkspaceApp.MicrosoftTeams)) {
          return;
        }

        // A refused token counts only from a tenant a project here is connected to.
        if (
          !outcome.outcome.isAccepted &&
          !(await WorkspaceAppHealthStatus.isOfConnectedMicrosoftTeamsTenant(
            outcome.tenantId,
          ))
        ) {
          return;
        }

        await WorkspaceAppHealthStatus.writeIfNews<MicrosoftTeamsAppHealthEntry>(
          {
            app: WorkspaceApp.MicrosoftTeams,
            current: WorkspaceAppHealthStatus.currentMicrosoftTeamsEntry,
            isNews: (entry: MicrosoftTeamsAppHealthEntry): boolean => {
              return WorkspaceAppHealthUtil.isMicrosoftTeamsIncomingNews(
                entry,
                outcome.outcome,
                now,
              );
            },
            next: (
              entry: MicrosoftTeamsAppHealthEntry,
            ): MicrosoftTeamsAppHealthEntry => {
              return WorkspaceAppHealthUtil.withMicrosoftTeamsIncoming(
                entry,
                outcome.outcome,
                now,
              );
            },
          },
        );
        return;
      }
      default: {
        if (!WorkspaceAppHealthStatus.isSetUp(WorkspaceApp.MicrosoftTeams)) {
          return;
        }

        const signIn: MicrosoftTeamsSignInOutcome = outcome.isSignedIn
          ? { isSignedIn: true }
          : {
              isSignedIn: false,
              error: WorkspaceAppHealthUtil.readEntraError(outcome.error),
            };

        await WorkspaceAppHealthStatus.writeIfNews<MicrosoftTeamsAppHealthEntry>(
          {
            app: WorkspaceApp.MicrosoftTeams,
            current: WorkspaceAppHealthStatus.currentMicrosoftTeamsEntry,
            isNews: (entry: MicrosoftTeamsAppHealthEntry): boolean => {
              return WorkspaceAppHealthUtil.isMicrosoftTeamsSignInNews(
                entry,
                signIn,
                now,
              );
            },
            next: (
              entry: MicrosoftTeamsAppHealthEntry,
            ): MicrosoftTeamsAppHealthEntry => {
              return WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
                entry,
                signIn,
                now,
              );
            },
          },
        );
        return;
      }
    }
  }

  /*
   * The server's own check of its Teams app: a token request with the
   * settings it runs with, as the bot makes one (requestToken, on the
   * outbound proxy's route), when one is due - never checked with these
   * settings, once a day, once an hour while Entra refuses it or while the
   * check could not ask. Its outcome is written with when it was made: a
   * check that could not ask says so, and never says the app works.
   */
  @CaptureSpan()
  public static async checkMicrosoftTeamsApp(data: {
    requestToken: () => Promise<MicrosoftTeamsSignInOutcome>;
    now?: (() => Date) | undefined;
  }): Promise<void> {
    if (!WorkspaceAppHealthStatus.isSetUp(WorkspaceApp.MicrosoftTeams)) {
      return;
    }

    const now: () => Date =
      data.now ||
      ((): Date => {
        return new Date();
      });

    const entry: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthStatus.currentMicrosoftTeamsEntry(
        (await WorkspaceAppHealthStatus.readFromDatabase()).microsoftTeams,
      );

    if (!WorkspaceAppHealthUtil.isMicrosoftTeamsCheckDue(entry, now())) {
      return;
    }

    const outcome: MicrosoftTeamsSignInOutcome = await data.requestToken();

    // What the bot's posts wrote while the request was out is kept.
    const after: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthStatus.currentMicrosoftTeamsEntry(
        (await WorkspaceAppHealthStatus.readFromDatabase()).microsoftTeams,
      );

    await WorkspaceAppHealthStatus.write(
      WorkspaceApp.MicrosoftTeams,
      WorkspaceAppHealthUtil.withMicrosoftTeamsCheck(after, outcome, now()),
    );
  }

  /*
   * Points WorkspaceAppOutcomes at recordOutcome. Called once by each
   * process that serves Slack's requests or posts to Slack and Teams, as it
   * starts (Notification/ProcessHooks).
   */
  public static startRecordingOutcomes(): void {
    WorkspaceAppOutcomes.register(
      async (outcome: WorkspaceAppOutcome): Promise<void> => {
        try {
          await WorkspaceAppHealthStatus.recordOutcome(outcome);
        } catch (err) {
          logger.warn(
            "Could not write down how the Slack or Microsoft Teams app this server runs with fared.",
          );
          logger.warn(err);
        }
      },
    );
  }
}
