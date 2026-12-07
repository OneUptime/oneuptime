import jwt from "jsonwebtoken";
import logger from "../../Logger";
import WorkspaceAppOutcomes from "../WorkspaceAppOutcomes";
import BotFrameworkOpenIdMetadata, {
  BotFrameworkSigningKey,
  OpenIdMetadataLike,
} from "./BotFrameworkOpenIdMetadata";
import MicrosoftTeamsServiceUrl from "./MicrosoftTeamsServiceUrl";
import {
  MicrosoftTeamsIncomingOutcome,
  WorkspaceAppProblem,
} from "../../../../Types/Workspace/WorkspaceAppHealth";
import {
  AuthenticationConstants,
  ConfigurationBotFrameworkAuthentication,
  ConfigurationBotFrameworkAuthenticationOptions,
  GovernmentConstants,
  type Activity,
} from "./Botbuilder";

/*
 * WHETHER THE TEAMS BOT TAKES WHAT TEAMS SENDS IT (#13057).
 *
 * Every activity Microsoft Teams posts to the bot - a button pressed on an
 * incident's card, a command, the install event OneUptime learns a team or
 * a chat from - carries a token the Bot Framework signed, which the Bot
 * Framework SDK checks in CloudAdapter.process: its signature, its issuer,
 * and its audience, which must be MICROSOFT_TEAMS_APP_CLIENT_ID. When the
 * Azure Bot Teams sends through is registered under another app ID, or in
 * the other Azure cloud, every activity fails that check: the SDK answers
 * Teams with a 401 itself, prints its error to the console, and returns
 * as if nothing happened. Microsoft Entra ID signs the bot in all the
 * same, so the server's own check of its app said it worked.
 *
 * watch() wraps the check of the bot's authentication. A token it accepts
 * is told to WorkspaceAppOutcomes as accepted. A token it refuses is read
 * again here, after the SDK has answered - never holding Teams up - and
 * told as refused only when the Bot Framework signed it, as the SDK checks
 * one (the cloud's published keys, from the SDK's own cache of them,
 * endorsed for Teams; its issuer; not expired, with five minutes of clock
 * skew) and signed RS256, as the Bot Framework signs, for a Teams service
 * URL, and:
 *
 *   - issued by this cloud's Bot Framework for another app ID: the Azure
 *     Bot's Microsoft App ID is not MICROSOFT_TEAMS_APP_CLIENT_ID
 *     (BotAppIdMismatch, with the app ID the token is for - no secret);
 *   - or issued by the other cloud's for this app ID: MICROSOFT_TEAMS_CLOUD
 *     names the wrong cloud (BotCloudMismatch, with the token's issuer).
 *
 * Anything else - no token, a token nobody signed, an expired one, one
 * for another app from the other cloud - is told nothing: anyone can post
 * to the route. WorkspaceAppHealthStatus counts a refusal only from a
 * tenant a project here is connected to, and the Teams app fails only once
 * several are refused with none accepted since. No token is ever logged
 * or kept: only the app ID it is for, or its issuer.
 */

// The Bot Framework of one Azure cloud: who issues the tokens Teams sends a bot, and where its keys are.
interface BotFrameworkCloud {
  issuer: string;
  openIdMetadataUrl: string;
}

// The channel Teams' activities name, and its keys are endorsed for.
const TEAMS_CHANNEL_ID: string = "msteams";

// As the SDK checks a token: five minutes of clock skew.
const CLOCK_TOLERANCE_SECONDS: number = 5 * 60;

// An app ID, as Microsoft Entra ID writes one.
const APP_ID: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

type AuthenticateRequest =
  ConfigurationBotFrameworkAuthentication["authenticateRequest"];

const readString: (value: unknown) => string = (value: unknown): string => {
  return typeof value === "string" ? value.trim() : "";
};

const readObject: (value: unknown) => Record<string, unknown> = (
  value: unknown,
): Record<string, unknown> => {
  return value && typeof value === "object"
    ? (value as Record<string, unknown>)
    : {};
};

export default class BotFrameworkIncomingTokens {
  /*
   * Watches the token check of every activity the bot's adapter is made
   * to process with this authentication: what it answers, it still
   * answers, and what it throws, it still throws.
   */
  public static watch(
    authentication: ConfigurationBotFrameworkAuthentication,
    options: ConfigurationBotFrameworkAuthenticationOptions,
  ): ConfigurationBotFrameworkAuthentication {
    if (typeof authentication.authenticateRequest !== "function") {
      return authentication;
    }

    const check: AuthenticateRequest =
      authentication.authenticateRequest.bind(authentication);

    authentication.authenticateRequest = async (
      activity: Activity,
      authHeader: string,
    ): ReturnType<AuthenticateRequest> => {
      let result: Awaited<ReturnType<AuthenticateRequest>>;

      try {
        result = await check(activity, authHeader);
      } catch (err) {
        // Read again once Teams has its answer: only a token the Bot Framework signed counts.
        void BotFrameworkIncomingTokens.tellRefusal({
          activity: activity,
          authHeader: authHeader,
          options: options,
        });

        throw err;
      }

      void WorkspaceAppOutcomes.microsoftTeamsIncoming({ isAccepted: true });

      return result;
    };

    return authentication;
  }

  /*
   * Why the bot refused a token, when the Bot Framework signed it and it
   * says something of the bot's settings: null for anything else. Never
   * throws.
   */
  public static async readRefusal(data: {
    activity: unknown;
    authHeader: string;
    options: ConfigurationBotFrameworkAuthenticationOptions;
  }): Promise<MicrosoftTeamsIncomingOutcome | null> {
    try {
      return await BotFrameworkIncomingTokens.read(data);
    } catch {
      return null;
    }
  }

  // The tenant an activity names: Teams writes it in its channel data, and on its conversation.
  public static getTenantId(activity: unknown): string | undefined {
    const tenant: Record<string, unknown> = readObject(
      readObject(readObject(activity)["channelData"])["tenant"],
    );
    const conversation: Record<string, unknown> = readObject(
      readObject(activity)["conversation"],
    );

    return (
      readString(tenant["id"]) ||
      readString(conversation["tenantId"]) ||
      undefined
    );
  }

  private static async read(data: {
    activity: unknown;
    authHeader: string;
    options: ConfigurationBotFrameworkAuthenticationOptions;
  }): Promise<MicrosoftTeamsIncomingOutcome | null> {
    const clientId: string = readString(data.options["MicrosoftAppId"]);
    const channelService: string = readString(data.options["ChannelService"]);
    const isGovernment: boolean =
      channelService === GovernmentConstants.ChannelService;

    // A cloud of the SDK's other than these two is not read here.
    if (!clientId || (channelService && !isGovernment)) {
      return null;
    }

    if (readObject(data.activity)["channelId"] !== TEAMS_CHANNEL_ID) {
      return null;
    }

    // "Bearer <token>", as the SDK reads it.
    const parts: Array<string> = (data.authHeader || "").split(" ");

    if (parts.length !== 2 || parts[0] !== "Bearer" || !parts[1]) {
      return null;
    }

    const token: string = parts[1];
    const decoded: jwt.Jwt | null = jwt.decode(token, { complete: true });

    if (!decoded || !decoded.payload || typeof decoded.payload !== "object") {
      return null;
    }

    const ownCloud: BotFrameworkCloud =
      BotFrameworkIncomingTokens.getCloud(isGovernment);
    const otherCloud: BotFrameworkCloud =
      BotFrameworkIncomingTokens.getCloud(!isGovernment);
    const issuer: string = readString(decoded.payload.iss);
    const cloud: BotFrameworkCloud | null =
      issuer === ownCloud.issuer
        ? ownCloud
        : issuer === otherCloud.issuer
          ? otherCloud
          : null;
    const keyId: string = readString(decoded.header?.kid);

    if (!cloud || !keyId) {
      return null;
    }

    const payload: jwt.JwtPayload | null =
      await BotFrameworkIncomingTokens.verify(token, keyId, cloud);
    const audience: string = readString(payload?.aud);

    if (
      !payload ||
      !APP_ID.test(audience) ||
      !MicrosoftTeamsServiceUrl.isTrusted(readString(payload["serviceurl"]))
    ) {
      return null;
    }

    if (cloud === ownCloud) {
      // The SDK compares the app ID exactly.
      return audience === clientId
        ? null
        : {
            isAccepted: false,
            problem: WorkspaceAppProblem.BotAppIdMismatch,
            refusal: audience,
          };
    }

    // Another app in the other cloud is no bot of this server's.
    return audience.toLowerCase() === clientId.toLowerCase()
      ? {
          isAccepted: false,
          problem: WorkspaceAppProblem.BotCloudMismatch,
          refusal: cloud.issuer,
        }
      : null;
  }

  // The SDK's own words for a cloud's Bot Framework.
  private static getCloud(isGovernment: boolean): BotFrameworkCloud {
    return isGovernment
      ? {
          issuer: GovernmentConstants.ToBotFromChannelTokenIssuer,
          openIdMetadataUrl:
            GovernmentConstants.ToBotFromChannelOpenIdMetadataUrl,
        }
      : {
          issuer: AuthenticationConstants.ToBotFromChannelTokenIssuer,
          openIdMetadataUrl:
            AuthenticationConstants.ToBotFromChannelOpenIdMetadataUrl,
        };
  }

  /*
   * The token's claims, when the cloud's Bot Framework signed it with a key
   * endorsed for Teams, as the SDK checks one: null when it did not, or
   * the keys cannot be had. The keys are those the SDK keeps
   * (BotFrameworkOpenIdMetadata), fetched again at most once an hour for a
   * key they do not hold.
   */
  private static async verify(
    token: string,
    keyId: string,
    cloud: BotFrameworkCloud,
  ): Promise<jwt.JwtPayload | null> {
    const metadata: Partial<OpenIdMetadataLike> = readObject(
      BotFrameworkOpenIdMetadata.getSdkCache().get(cloud.openIdMetadataUrl),
    ) as Partial<OpenIdMetadataLike>;

    if (typeof metadata.getKey !== "function") {
      return null;
    }

    let key: BotFrameworkSigningKey | null = null;

    try {
      key = await metadata.getKey(keyId);
    } catch {
      return null;
    }

    if (!key || typeof key.key !== "string") {
      return null;
    }

    if (
      Array.isArray(key.endorsements) &&
      key.endorsements.length > 0 &&
      !key.endorsements.includes(TEAMS_CHANNEL_ID)
    ) {
      return null;
    }

    try {
      // The token never chooses its algorithm (TokenSigningKeyGuard).
      const verified: string | jwt.JwtPayload = jwt.verify(token, key.key, {
        algorithms: ["RS256"],
        issuer: cloud.issuer,
        clockTolerance: CLOCK_TOLERANCE_SECONDS,
      });

      return verified && typeof verified === "object" ? verified : null;
    } catch {
      return null;
    }
  }

  // Tells a refusal that says something of the bot's settings. Never throws.
  private static async tellRefusal(data: {
    activity: unknown;
    authHeader: string;
    options: ConfigurationBotFrameworkAuthenticationOptions;
  }): Promise<void> {
    try {
      const outcome: MicrosoftTeamsIncomingOutcome | null =
        await BotFrameworkIncomingTokens.readRefusal(data);

      if (!outcome) {
        return;
      }

      await WorkspaceAppOutcomes.microsoftTeamsIncoming(
        outcome,
        BotFrameworkIncomingTokens.getTenantId(data.activity),
      );
    } catch {
      // Nothing told this time, and nothing of the token written anywhere.
      logger.debug(
        "Could not read why the Microsoft Teams bot refused a token.",
      );
    }
  }
}
