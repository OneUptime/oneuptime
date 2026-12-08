import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import crypto from "crypto";
import jwt from "jsonwebtoken";

/*
 * WHETHER THE TEAMS BOT TAKES WHAT TEAMS SENDS IT, THROUGH THE REAL BOT
 * FRAMEWORK SDK (#13057).
 *
 * When the Azure Bot Teams sends through is registered under another app ID
 * than MICROSOFT_TEAMS_APP_CLIENT_ID, or in the other Azure cloud, the SDK
 * refuses every activity with a 401 and tells nobody. BotFrameworkIncomingTokens
 * watches its check, and tells WorkspaceAppOutcomes of a refused token only
 * when the Bot Framework signed it: anyone can post to the bot's route.
 *
 * Here with the real botbuilder (RealBotbuilder) and its own cache of the
 * Bot Framework's keys, which holds this test's key instead: nothing leaves
 * the process.
 */

/*
 * botbuilder, botbuilder-core and botframework-connector are one stub in
 * Common's jest (jest.config.json), so they are mocked as one: the real
 * botbuilder, and the real connector it runs on.
 */
jest.mock("botbuilder", () => {
  const helper: {
    loadRealBotbuilder: (fromFile: string) => unknown;
    getNativeRequire: (fromFile: string) => NodeJS.Require;
  } = jest.requireActual("../../../../Helpers/RealBotbuilder") as never;
  const botbuilder: Record<string, unknown> = helper.loadRealBotbuilder(
    __filename,
  ) as Record<string, unknown>;
  const connector: Record<string, unknown> = helper.getNativeRequire(
    __filename,
  )("botframework-connector") as Record<string, unknown>;

  return { ...connector, ...botbuilder };
});

// And the connector's cache of the Bot Framework's keys, the one the real SDK reads.
jest.mock("botframework-connector/lib/auth/jwtTokenExtractor", () => {
  const helper: {
    loadRealBotbuilder: (fromFile: string) => unknown;
    getNativeRequire: (fromFile: string) => NodeJS.Require;
  } = jest.requireActual("../../../../Helpers/RealBotbuilder") as never;

  helper.loadRealBotbuilder(__filename);

  return helper.getNativeRequire(__filename)(
    "botframework-connector/lib/auth/jwtTokenExtractor",
  );
});

import BotFrameworkIncomingTokens from "../../../../../Server/Utils/Workspace/MicrosoftTeams/BotFrameworkIncomingTokens";
import BotFrameworkOpenIdMetadata from "../../../../../Server/Utils/Workspace/MicrosoftTeams/BotFrameworkOpenIdMetadata";
import WorkspaceAppOutcomes, {
  WorkspaceAppOutcome,
} from "../../../../../Server/Utils/Workspace/WorkspaceAppOutcomes";
import {
  MicrosoftTeamsIncomingOutcome,
  WorkspaceAppProblem,
} from "../../../../../Types/Workspace/WorkspaceAppHealth";
import {
  ConfigurationBotFrameworkAuthentication,
  ConfigurationBotFrameworkAuthenticationOptions,
} from "botbuilder";
import { AuthenticationError } from "botframework-connector";

const APP_ID: string = "3f1a8c52-7d0e-4b9a-9d61-2c4b5e6f7a80";
const OTHER_APP_ID: string = "9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d";
const APP_TENANT_ID: string = "0d3b1c0e-58f1-4bd1-8bb0-2b0f6f3f6c11";
const TEAMS_TENANT_ID: string = "5e6f7a80-3f1a-4c52-9d61-2c4b7d0e4b9a";

const PUBLIC_ISSUER: string = "https://api.botframework.com";
const PUBLIC_KEYS: string =
  "https://login.botframework.com/v1/.well-known/openidconfiguration";
const GOVERNMENT_ISSUER: string = "https://api.botframework.us";
const GOVERNMENT_KEYS: string =
  "https://login.botframework.azure.us/v1/.well-known/openidconfiguration";
const GOVERNMENT_CHANNEL_SERVICE: string = "https://botframework.azure.us";

const COMMERCIAL_SERVICE_URL: string = "https://smba.trafficmanager.net/teams/";
const GOVERNMENT_SERVICE_URL: string =
  "https://smba.infra.gov.teams.microsoft.us/teams/";

const KEY_ID: string = "oneuptime-test-key";

function newKeys(): { publicKey: string; privateKey: string } {
  const pair: { publicKey: crypto.KeyObject; privateKey: crypto.KeyObject } =
    crypto.generateKeyPairSync("rsa", { modulusLength: 2048 });

  return {
    publicKey: pair.publicKey
      .export({ type: "spki", format: "pem" })
      .toString(),
    privateKey: pair.privateKey
      .export({ type: "pkcs8", format: "pem" })
      .toString(),
  };
}

// The Bot Framework's key, and a key nobody publishes.
const BOT_FRAMEWORK_KEY: { publicKey: string; privateKey: string } = newKeys();
const STRANGERS_KEY: { publicKey: string; privateKey: string } = newKeys();

/*
 * This test's key, put where the SDK keeps the keys it fetched for a
 * cloud's Bot Framework - endorsed as given, for Teams unless told
 * otherwise - so nothing is fetched.
 */
function publishKeyAt(
  metadataUrl: string,
  endorsements: Array<string> = ["msteams"],
): void {
  BotFrameworkOpenIdMetadata.getSdkCache().set(metadataUrl, {
    getKey: async (
      keyId: string,
    ): Promise<{ key: string; endorsements: Array<string> } | null> => {
      return keyId === KEY_ID
        ? { key: BOT_FRAMEWORK_KEY.publicKey, endorsements: endorsements }
        : null;
    },
  });
}

// A token as a cloud's Bot Framework signs one for a request from Teams.
function signedToken(data: {
  issuer?: string | undefined;
  audience?: string | undefined;
  serviceUrl?: string | undefined;
  privateKey?: string | undefined;
  expiresInSeconds?: number | undefined;
}): string {
  return jwt.sign(
    {
      serviceurl: data.serviceUrl || COMMERCIAL_SERVICE_URL,
    },
    data.privateKey || BOT_FRAMEWORK_KEY.privateKey,
    {
      algorithm: "RS256",
      keyid: KEY_ID,
      issuer: data.issuer || PUBLIC_ISSUER,
      audience: data.audience || APP_ID,
      expiresIn: data.expiresInSeconds ?? 3600,
      notBefore: -60,
    },
  );
}

function teamsActivity(
  serviceUrl: string = COMMERCIAL_SERVICE_URL,
): Record<string, unknown> {
  return {
    type: "message",
    id: "activity-1",
    channelId: "msteams",
    serviceUrl: serviceUrl,
    from: { id: "29:person" },
    recipient: { id: `28:${APP_ID}` },
    conversation: { id: "a:conversation", tenantId: TEAMS_TENANT_ID },
    channelData: { tenant: { id: TEAMS_TENANT_ID } },
    text: "help",
  };
}

function optionsFor(
  channelService?: string | undefined,
): ConfigurationBotFrameworkAuthenticationOptions {
  return {
    MicrosoftAppId: APP_ID,
    MicrosoftAppPassword: "teams-client-secret",
    MicrosoftAppType: "SingleTenant",
    MicrosoftAppTenantId: APP_TENANT_ID,
    ...(channelService ? { ChannelService: channelService } : {}),
  } as ConfigurationBotFrameworkAuthenticationOptions;
}

async function readRefusal(data: {
  token: string;
  activity?: Record<string, unknown> | undefined;
  channelService?: string | undefined;
  authHeader?: string | undefined;
}): Promise<MicrosoftTeamsIncomingOutcome | null> {
  return await BotFrameworkIncomingTokens.readRefusal({
    activity: data.activity || teamsActivity(),
    authHeader: data.authHeader ?? `Bearer ${data.token}`,
    options: optionsFor(data.channelService),
  });
}

let told: Array<WorkspaceAppOutcome> = [];

// What was told, once the watch has had time to read a refusal.
async function settle(): Promise<Array<WorkspaceAppOutcome>> {
  for (let round: number = 0; round < 20; round++) {
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 5);
    });
  }

  return told;
}

beforeEach(() => {
  told = [];
  WorkspaceAppOutcomes.register(
    async (outcome: WorkspaceAppOutcome): Promise<void> => {
      told.push(outcome);
    },
  );
  jest.spyOn(console, "error").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  WorkspaceAppOutcomes.register(null);
  BotFrameworkOpenIdMetadata.getSdkCache().clear();
  jest.restoreAllMocks();
});

describe("why the bot refused a token, read again", () => {
  test("signed by this cloud's Bot Framework for another app ID: the Azure Bot's app ID is not the server's", async () => {
    publishKeyAt(PUBLIC_KEYS);

    expect(
      await readRefusal({ token: signedToken({ audience: OTHER_APP_ID }) }),
    ).toEqual({
      isAccepted: false,
      problem: WorkspaceAppProblem.BotAppIdMismatch,
      refusal: OTHER_APP_ID,
    });
  });

  test("signed by the other cloud's Bot Framework for this app ID: MICROSOFT_TEAMS_CLOUD names the wrong cloud, either way round", async () => {
    publishKeyAt(PUBLIC_KEYS);
    publishKeyAt(GOVERNMENT_KEYS);

    expect(
      await readRefusal({
        token: signedToken({
          issuer: GOVERNMENT_ISSUER,
          serviceUrl: GOVERNMENT_SERVICE_URL,
        }),
        activity: teamsActivity(GOVERNMENT_SERVICE_URL),
      }),
    ).toEqual({
      isAccepted: false,
      problem: WorkspaceAppProblem.BotCloudMismatch,
      refusal: GOVERNMENT_ISSUER,
    });
    expect(
      await readRefusal({
        token: signedToken({ issuer: PUBLIC_ISSUER }),
        channelService: GOVERNMENT_CHANNEL_SERVICE,
      }),
    ).toEqual({
      isAccepted: false,
      problem: WorkspaceAppProblem.BotCloudMismatch,
      refusal: PUBLIC_ISSUER,
    });
  });

  test("and in Azure Government, a token for another app ID is the app ID's", async () => {
    publishKeyAt(GOVERNMENT_KEYS);

    expect(
      await readRefusal({
        token: signedToken({
          issuer: GOVERNMENT_ISSUER,
          audience: OTHER_APP_ID,
          serviceUrl: GOVERNMENT_SERVICE_URL,
        }),
        channelService: GOVERNMENT_CHANNEL_SERVICE,
      }),
    ).toMatchObject({ problem: WorkspaceAppProblem.BotAppIdMismatch });
  });

  test.each([
    [
      "signed with a key the Bot Framework does not publish",
      {
        token: signedToken({
          audience: OTHER_APP_ID,
          privateKey: STRANGERS_KEY.privateKey,
        }),
      },
    ],
    [
      "expired",
      {
        token: signedToken({
          audience: OTHER_APP_ID,
          expiresInSeconds: -3600,
        }),
      },
    ],
    [
      "issued by anyone else",
      {
        token: signedToken({
          audience: OTHER_APP_ID,
          issuer: "https://sts.windows.net/whoever/",
        }),
      },
    ],
    [
      "for the server's own app ID, from its own cloud: refused for some other reason",
      { token: signedToken({}) },
    ],
    [
      "for another app, from the other cloud: no bot of this server's",
      {
        token: signedToken({
          issuer: GOVERNMENT_ISSUER,
          audience: OTHER_APP_ID,
          serviceUrl: GOVERNMENT_SERVICE_URL,
        }),
      },
    ],
    [
      "for an audience that is no app ID",
      { token: signedToken({ audience: "https://api.botframework.com" }) },
    ],
    [
      "naming a service URL that is not Teams'",
      {
        token: signedToken({
          audience: OTHER_APP_ID,
          serviceUrl: "https://attacker.example.com/teams/",
        }),
      },
    ],
    [
      "on an activity of another channel",
      {
        token: signedToken({ audience: OTHER_APP_ID }),
        activity: { ...teamsActivity(), channelId: "webchat" },
      },
    ],
    ["with no token at all", { token: "", authHeader: "" }],
    [
      "with a token that is no token",
      { token: "", authHeader: "Bearer not-a-token" },
    ],
    [
      "with a token in another scheme",
      {
        token: "",
        authHeader: `Basic ${signedToken({ audience: OTHER_APP_ID })}`,
      },
    ],
    [
      "for a cloud of the SDK's other than these two",
      {
        token: signedToken({ audience: OTHER_APP_ID }),
        channelService: "https://botframework.example.com",
      },
    ],
  ])(
    "nothing, for a token %s",
    async (
      _name: string,
      data: {
        token: string;
        activity?: Record<string, unknown> | undefined;
        channelService?: string | undefined;
        authHeader?: string | undefined;
      },
    ) => {
      publishKeyAt(PUBLIC_KEYS);
      publishKeyAt(GOVERNMENT_KEYS);

      expect(await readRefusal(data)).toBeNull();
    },
  );

  test("nothing, for a key the Bot Framework endorses for other channels only", async () => {
    publishKeyAt(PUBLIC_KEYS, ["webchat"]);

    expect(
      await readRefusal({ token: signedToken({ audience: OTHER_APP_ID }) }),
    ).toBeNull();
  });

  test("nothing, when the keys cannot be had: never a throw", async () => {
    BotFrameworkOpenIdMetadata.getSdkCache().set(PUBLIC_KEYS, {
      getKey: async (): Promise<never> => {
        throw new Error("Failed to load Keys: 503");
      },
    });

    expect(
      await readRefusal({ token: signedToken({ audience: OTHER_APP_ID }) }),
    ).toBeNull();

    BotFrameworkOpenIdMetadata.getSdkCache().delete(PUBLIC_KEYS);

    expect(
      await readRefusal({ token: signedToken({ audience: OTHER_APP_ID }) }),
    ).toBeNull();
  });

  test("the tenant an activity names, from its channel data or its conversation", () => {
    expect(BotFrameworkIncomingTokens.getTenantId(teamsActivity())).toBe(
      TEAMS_TENANT_ID,
    );
    expect(
      BotFrameworkIncomingTokens.getTenantId({
        conversation: { tenantId: TEAMS_TENANT_ID },
      }),
    ).toBe(TEAMS_TENANT_ID);

    for (const activity of [null, "text", {}, { channelData: { tenant: 4 } }]) {
      expect(BotFrameworkIncomingTokens.getTenantId(activity)).toBeUndefined();
    }
  });
});

describe("the bot's own check, watched", () => {
  function watched(
    channelService?: string | undefined,
  ): ConfigurationBotFrameworkAuthentication {
    const options: ConfigurationBotFrameworkAuthenticationOptions =
      optionsFor(channelService);

    return BotFrameworkIncomingTokens.watch(
      new ConfigurationBotFrameworkAuthentication(options),
      options,
    );
  }

  test("a token for another app ID: the SDK still refuses it in its own words, and the refusal is told with the activity's tenant", async () => {
    publishKeyAt(PUBLIC_KEYS);

    const refusal: unknown = await watched()
      .authenticateRequest(
        teamsActivity() as never,
        `Bearer ${signedToken({ audience: OTHER_APP_ID })}`,
      )
      .catch((err: unknown): unknown => {
        return err;
      });

    expect(refusal).toBeInstanceOf(AuthenticationError);
    expect((refusal as Error).message).toBe(
      `Unauthorized. Invalid AppId passed on token: ${OTHER_APP_ID}`,
    );
    expect(await settle()).toEqual([
      {
        kind: "microsoft-teams-incoming",
        outcome: {
          isAccepted: false,
          problem: WorkspaceAppProblem.BotAppIdMismatch,
          refusal: OTHER_APP_ID,
        },
        tenantId: TEAMS_TENANT_ID,
      },
    ]);
  });

  test("a token from Azure Government at a commercial bot: refused, and told as the other cloud's", async () => {
    publishKeyAt(PUBLIC_KEYS);
    publishKeyAt(GOVERNMENT_KEYS);

    await expect(
      watched().authenticateRequest(
        teamsActivity(GOVERNMENT_SERVICE_URL) as never,
        `Bearer ${signedToken({
          issuer: GOVERNMENT_ISSUER,
          serviceUrl: GOVERNMENT_SERVICE_URL,
        })}`,
      ),
    ).rejects.toThrow("Unauthorized");
    expect(await settle()).toEqual([
      expect.objectContaining({
        kind: "microsoft-teams-incoming",
        outcome: {
          isAccepted: false,
          problem: WorkspaceAppProblem.BotCloudMismatch,
          refusal: GOVERNMENT_ISSUER,
        },
      }),
    ]);
  });

  test("a token the SDK takes is answered as before, and told as accepted", async () => {
    publishKeyAt(PUBLIC_KEYS);

    const result: { claimsIdentity: { isAuthenticated: boolean } } =
      (await watched().authenticateRequest(
        teamsActivity() as never,
        `Bearer ${signedToken({})}`,
      )) as never;

    expect(result.claimsIdentity.isAuthenticated).toBe(true);
    expect(await settle()).toEqual([
      { kind: "microsoft-teams-incoming", outcome: { isAccepted: true } },
    ]);
  });

  test("a forged token is refused, and nothing is told: anyone can post to the route", async () => {
    publishKeyAt(PUBLIC_KEYS);

    /*
     * The SDK rethrows jsonwebtoken's own error, which is no Error of this
     * test's realm (jest's toThrow would not see it): read its words.
     */
    const forged: unknown = await watched()
      .authenticateRequest(
        teamsActivity() as never,
        `Bearer ${signedToken({
          audience: OTHER_APP_ID,
          privateKey: STRANGERS_KEY.privateKey,
        })}`,
      )
      .catch((err: unknown): unknown => {
        return err;
      });

    expect((forged as Error).message).toBe("invalid signature");
    await expect(
      watched().authenticateRequest(teamsActivity() as never, ""),
    ).rejects.toThrow("Unauthorized");
    expect(await settle()).toEqual([]);
  });

  test("an authentication with no check of its own is handed back as it is", () => {
    const stub: ConfigurationBotFrameworkAuthentication =
      {} as ConfigurationBotFrameworkAuthentication;

    expect(BotFrameworkIncomingTokens.watch(stub, optionsFor())).toBe(stub);
  });
});
