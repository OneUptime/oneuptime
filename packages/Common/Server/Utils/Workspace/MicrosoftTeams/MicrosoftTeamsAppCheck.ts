import BotFrameworkCredentialsFactory from "./BotFrameworkTokenRequests";
import {
  AppCredentials,
  AuthenticationConstants,
  ConfigurationBotFrameworkAuthenticationOptions,
  GovernmentConstants,
  type ServiceClientCredentials,
} from "./Botbuilder";
import MicrosoftTeamsUtil from "./MicrosoftTeams";
import WorkspaceAppHealthUtil, {
  MicrosoftTeamsSignInOutcome,
} from "../../../../Types/Workspace/WorkspaceAppHealth";

/*
 * THE SERVER'S OWN CHECK OF ITS MICROSOFT TEAMS APP (#12944).
 *
 * One token request with the settings the server runs with
 * (MICROSOFT_TEAMS_APP_CLIENT_ID, _CLIENT_SECRET, _TENANT_ID), made as the
 * bot makes its own: the credentials the Bot Framework SDK's factory
 * chooses for the cloud the bot runs in - the public cloud's sign-in and
 * scope, or the US Government channel's - asked for on the outbound proxy's
 * route (BotFrameworkCredentialsFactory). So an expired client secret is
 * found within a day on a server whose projects post nothing, and the check
 * fails wherever the bot's own requests would.
 *
 * Its own factory, which tells no outcome (WorkspaceAppHealthStatus writes
 * the check's), and a token asked for anew, never one from a cache.
 */
export default class MicrosoftTeamsAppCheck {
  public static async requestToken(): Promise<MicrosoftTeamsSignInOutcome> {
    try {
      const options: ConfigurationBotFrameworkAuthenticationOptions =
        MicrosoftTeamsUtil.getBotAuthenticationOptions();
      const isGovernment: boolean =
        options["ChannelService"] === GovernmentConstants.ChannelService;

      const credentials: ServiceClientCredentials =
        await new BotFrameworkCredentialsFactory(options, {
          tellsOutcomes: false,
        }).createCredentials(
          String(options["MicrosoftAppId"] || ""),
          isGovernment
            ? GovernmentConstants.ToChannelFromBotOAuthScope
            : AuthenticationConstants.ToChannelFromBotOAuthScope,
          isGovernment
            ? GovernmentConstants.ToChannelFromBotLoginUrl
            : AuthenticationConstants.ToChannelFromBotLoginUrl,
          true,
        );

      if (!(credentials instanceof AppCredentials)) {
        return {
          isSignedIn: false,
          error: WorkspaceAppHealthUtil.readEntraError(
            new Error(
              "The Microsoft Teams app has no credentials to sign in with.",
            ),
          ),
        };
      }

      await credentials.getToken(true);

      return { isSignedIn: true };
    } catch (error) {
      return {
        isSignedIn: false,
        error: WorkspaceAppHealthUtil.readEntraError(error),
      };
    }
  }
}
