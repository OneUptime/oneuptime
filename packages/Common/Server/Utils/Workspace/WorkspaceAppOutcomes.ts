import {
  MicrosoftTeamsIncomingOutcome,
  MicrosoftTeamsPostOutcome,
  SlackExchangeOutcome,
} from "../../../Types/Workspace/WorkspaceAppHealth";

/*
 * HOW THE SERVER'S OWN SLACK AND MICROSOFT TEAMS APPS FARE, AS THE CODE THAT
 * USES THEM TELLS IT (#12944).
 *
 *   - SlackAuthorization: whether each request Slack sends is accepted, or
 *     refused because its signature does not match SLACK_APP_SIGNING_SECRET,
 *     with the Slack workspaces a refused one names (#13058);
 *   - SlackAPI: how each token exchange with the app's client ID and secret
 *     went, a project connecting Slack or a person signing in with it;
 *   - the Teams bot's token client (BotFrameworkTokenRequests): how each
 *     token request to Microsoft Entra ID went, every project's posts';
 *   - WorkspaceBrokenState: how the Teams bot's posts of a message went,
 *     one out, or the bot itself refused by the Bot Framework (#13054);
 *   - BotFrameworkIncomingTokens: how the bot's check of each token Teams
 *     sends went, accepted, or refused although the Bot Framework signed
 *     it, from a tenant a project here is connected to (#13057).
 *
 * What writes it down (WorkspaceAppHealthStatus) is registered as the
 * process starts (Notification/ProcessHooks). Until then, and in a test that
 * does not register it, nothing is written: this file imports nothing that
 * reaches the database, so the code that tells it needs no stand-in.
 *
 * Never throws, and never holds a request up: what is told is handed on,
 * and nobody waits for it but a test.
 */

export type WorkspaceAppOutcome =
  | {
      kind: "slack-request";
      isAccepted: boolean;
      /*
       * The Slack workspace and Enterprise organization ids a refused
       * request names (#13058): only one naming a workspace this server is
       * connected to says anything of the signing secret.
       */
      workspaceIds?: Array<string> | undefined;
    }
  | { kind: "slack-exchange"; outcome: SlackExchangeOutcome }
  | { kind: "microsoft-teams-post"; outcome: MicrosoftTeamsPostOutcome }
  | {
      kind: "microsoft-teams-incoming";
      outcome: MicrosoftTeamsIncomingOutcome;
      /*
       * The tenant the activity of a refused token names: only one a
       * project here is connected to says anything of the bot's settings.
       */
      tenantId?: string | undefined;
    }
  | { kind: "microsoft-teams-sign-in"; isSignedIn: true }
  | { kind: "microsoft-teams-sign-in"; isSignedIn: false; error: unknown };

export type WorkspaceAppOutcomeRecorder = (
  outcome: WorkspaceAppOutcome,
) => Promise<void>;

export default class WorkspaceAppOutcomes {
  private static recorder: WorkspaceAppOutcomeRecorder | null = null;

  public static register(recorder: WorkspaceAppOutcomeRecorder | null): void {
    WorkspaceAppOutcomes.recorder = recorder;
  }

  public static isRegistered(): boolean {
    return WorkspaceAppOutcomes.recorder !== null;
  }

  // Hands an outcome on. The promise never rejects; only a test waits for it.
  public static async tell(outcome: WorkspaceAppOutcome): Promise<void> {
    const recorder: WorkspaceAppOutcomeRecorder | null =
      WorkspaceAppOutcomes.recorder;

    if (!recorder) {
      return;
    }

    try {
      await recorder(outcome);
    } catch {
      // Nothing remembered this time; the next request tells it again.
    }
  }

  /*
   * A request from Slack, accepted or refused for its signature - a refused
   * one with the Slack workspaces its body names (#13058).
   */
  public static slackRequest(
    isAccepted: boolean,
    workspaceIds?: Array<string> | undefined,
  ): Promise<void> {
    return WorkspaceAppOutcomes.tell(
      workspaceIds
        ? {
            kind: "slack-request",
            isAccepted: isAccepted,
            workspaceIds: workspaceIds,
          }
        : { kind: "slack-request", isAccepted: isAccepted },
    );
  }

  // A token exchange with the Slack app's client ID and secret.
  public static slackExchange(outcome: SlackExchangeOutcome): Promise<void> {
    return WorkspaceAppOutcomes.tell({
      kind: "slack-exchange",
      outcome: outcome,
    });
  }

  // How the Teams bot's posts of a message went, as the Bot Framework answered.
  public static microsoftTeamsPost(
    outcome: MicrosoftTeamsPostOutcome,
  ): Promise<void> {
    return WorkspaceAppOutcomes.tell({
      kind: "microsoft-teams-post",
      outcome: outcome,
    });
  }

  /*
   * How the Teams bot's check of a token Teams sent went (#13057) - a
   * refused one with the tenant its activity names.
   */
  public static microsoftTeamsIncoming(
    outcome: MicrosoftTeamsIncomingOutcome,
    tenantId?: string | undefined,
  ): Promise<void> {
    return WorkspaceAppOutcomes.tell(
      tenantId
        ? {
            kind: "microsoft-teams-incoming",
            outcome: outcome,
            tenantId: tenantId,
          }
        : { kind: "microsoft-teams-incoming", outcome: outcome },
    );
  }

  // A token Microsoft Entra ID gave the Teams bot.
  public static microsoftTeamsSignedIn(): Promise<void> {
    return WorkspaceAppOutcomes.tell({
      kind: "microsoft-teams-sign-in",
      isSignedIn: true,
    });
  }

  // A token request of the Teams bot that failed, with what MSAL threw.
  public static microsoftTeamsSignInFailed(error: unknown): Promise<void> {
    return WorkspaceAppOutcomes.tell({
      kind: "microsoft-teams-sign-in",
      isSignedIn: false,
      error: error,
    });
  }
}
