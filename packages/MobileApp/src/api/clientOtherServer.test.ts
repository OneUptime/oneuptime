import axios, {
  AxiosError,
  type AxiosResponse,
  type InternalAxiosRequestConfig,
} from "axios";
import AsyncStorage from "@react-native-async-storage/async-storage";
import * as SecureStore from "expo-secure-store";
import { beforeEach, describe, expect, test } from "@jest/globals";
import type { SessionEndReason } from "../auth/sessionEnded";
import {
  clearTokens,
  getCachedAccessToken,
  getTokens,
  storeTokens,
} from "../storage/keychain";
import { setServerUrl } from "../storage/serverUrl";
import {
  clearAllSsoTokens,
  storeGlobalSsoToken,
  storeSsoToken,
} from "../storage/ssoTokens";
import { clearAllSsoDenials } from "../sso/ssoDenials";
import { logout } from "./auth";
import apiClient, {
  resetSessionRenewalForTests,
  setOnAuthFailure,
} from "./client";

/*
 * A SESSION IS FOR THE SERVER IT WAS MADE ON, AND FOR NO OTHER.
 *
 * The app keeps the address of its server and its session apart, and every
 * request goes to the address. The two are not always changed together: a
 * sign-in can finish while the app is being connected to another server, and
 * a request can be sent again after the person has moved on. So the session
 * says which server issued it, and the client hands it to that one only -
 * whatever the address says, and whoever changed it.
 *
 * Every request the app makes ends in the network below, which writes down
 * what each server was sent. The stores and the client are the real ones.
 */

const HOME: string = "https://oneuptime.home.example";
const OTHER: string = "https://oneuptime.other.example";

const PROJECT_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

const LIST: string = "/api/incident/get-list";

interface Session {
  accessToken: string;
  refreshToken: string;
  refreshTokenExpiresAt: string;
}

const HOME_SESSION: Session = {
  accessToken: "home-access-token",
  refreshToken: "home-refresh-token",
  refreshTokenExpiresAt: "2099-01-01T00:00:00.000Z",
};

const OTHER_SESSION: Session = {
  accessToken: "other-access-token",
  refreshToken: "other-refresh-token",
  refreshTokenExpiresAt: "2099-01-01T00:00:00.000Z",
};

// What a server received: the address, and everything beside it as one text.
interface Received {
  url: string;
  said: string;
}

let received: Array<Received> = [];

type Answer = (config: InternalAxiosRequestConfig) => Promise<AxiosResponse>;

let answer: Answer;

function answerWith(
  config: InternalAxiosRequestConfig,
  status: number,
  data: unknown = {},
): Promise<AxiosResponse> {
  const response: AxiosResponse = {
    data,
    status,
    statusText: String(status),
    headers: {},
    config,
  } as AxiosResponse;

  return status < 400
    ? Promise.resolve(response)
    : Promise.reject(
        new AxiosError(
          `Request failed with status code ${status}`,
          String(status),
          config,
          undefined,
          response,
        ),
      );
}

async function network(
  config: InternalAxiosRequestConfig,
): Promise<AxiosResponse> {
  received.push({
    url: axios.getUri(config),
    said: JSON.stringify([config.headers, config.data ?? null]),
  });

  return await answer(config);
}

function sentTo(serverUrl: string): Array<Received> {
  return received.filter((request: Received): boolean => {
    return request.url.startsWith(`${serverUrl}/`);
  });
}

// Everything a server was sent, as one text: no token may be in another's.
function allSaidTo(serverUrl: string): string {
  return JSON.stringify(sentTo(serverUrl));
}

async function signInAt(serverUrl: string, session: Session): Promise<void> {
  await storeTokens({ ...session, serverUrl });
}

let authFailures: Array<SessionEndReason | null> = [];

beforeEach(async () => {
  apiClient.defaults.adapter = network;
  axios.defaults.adapter = network;
  received = [];
  answer = (config: InternalAxiosRequestConfig): Promise<AxiosResponse> => {
    return answerWith(config, 200);
  };
  authFailures = [];
  setOnAuthFailure((reason: SessionEndReason | null): void => {
    authFailures.push(reason);
  });

  resetSessionRenewalForTests();
  clearAllSsoDenials();
  await AsyncStorage.clear();
  await clearAllSsoTokens();
  await clearTokens();
  await setServerUrl(HOME);
});

describe("the app is connected to another server while a session is stored", () => {
  beforeEach(async () => {
    await signInAt(HOME, HOME_SESSION);
    await storeSsoToken(PROJECT_ID, "home-project-sso-token");
    await storeGlobalSsoToken("home-global-sso-token");
  });

  test("its own server is sent the session, as ever", async () => {
    await apiClient.get(LIST);

    const said: string = allSaidTo(HOME);

    expect(said).toContain("Bearer home-access-token");
    expect(said).toContain("home-project-sso-token");
    expect(said).toContain("home-global-sso-token");
  });

  test.each([
    ["another server", OTHER],
    ["one whose address only begins the same", `${HOME}.other.example`],
    ["one on the same host, on another port", `${HOME}:8443`],
  ])("%s is sent nothing of it", async (_: string, address: string) => {
    await setServerUrl(address);

    await apiClient.get(LIST, { headers: { tenantid: PROJECT_ID } });

    expect(sentTo(address)).toHaveLength(1);
    // The request goes out, as somebody's who is not signed in there.
    expect(allSaidTo(address)).toContain(PROJECT_ID);
    expect(allSaidTo(address)).not.toContain("Bearer");
    expect(allSaidTo(address)).not.toContain("home-");
  });

  test("a refusal there does not hand over the refresh token, and ends the session", async () => {
    await setServerUrl(OTHER);
    answer = (config: InternalAxiosRequestConfig): Promise<AxiosResponse> => {
      return answerWith(config, 401);
    };

    await expect(apiClient.get(LIST)).rejects.toMatchObject({
      response: { status: 401 },
    });

    expect(allSaidTo(OTHER)).not.toContain("home-");
    // It is ended where it was made.
    expect(sentTo(HOME)[0]?.url).toBe(`${HOME}/identity/logout`);
    expect(allSaidTo(HOME)).toContain("home-refresh-token");
    expect(authFailures).toEqual([null]);
    expect(await getTokens()).toBeNull();
    expect(getCachedAccessToken()).toBeNull();
  });

  test("its single sign-on tokens do not go along with the next server's session", async () => {
    // Left over: a sign-out forgets them, but the phone can refuse to.
    await clearTokens();
    await setServerUrl(OTHER);
    await signInAt(OTHER, OTHER_SESSION);

    await apiClient.get(LIST);

    expect(allSaidTo(OTHER)).toContain("Bearer other-access-token");
    expect(allSaidTo(OTHER)).not.toContain("home-");
  });

  test("signing out ends the session at its own server", async () => {
    await setServerUrl(OTHER);

    await logout();

    expect(allSaidTo(HOME)).toContain("home-refresh-token");
    expect(sentTo(HOME)[0]?.url).toBe(`${HOME}/identity/logout`);
    expect(allSaidTo(OTHER)).not.toContain("home-");
    expect(await getTokens()).toBeNull();
  });
});

describe("the same server", () => {
  /*
   * A passkey sign-in names the server by its address as a browser writes
   * it, and a person types it as they like: both are the one server.
   */
  test.each([
    ["in capitals", "https://OneUptime.Home.example"],
    ["with its own port", "https://oneuptime.home.example:443"],
  ])(
    "is sent its session, its address written %s",
    async (_: string, address: string) => {
      await setServerUrl(address);
      await signInAt(HOME, HOME_SESSION);

      await apiClient.get(LIST);

      expect(received[0]?.said).toContain("Bearer home-access-token");
    },
  );

  test("two instances under one host are two servers", async () => {
    await setServerUrl(`${HOME}/first`);
    await signInAt(`${HOME}/first`, HOME_SESSION);
    await apiClient.get(LIST);

    await setServerUrl(`${HOME}/second`);
    await apiClient.get(LIST);

    expect(allSaidTo(`${HOME}/first`)).toContain("Bearer home-access-token");
    expect(allSaidTo(`${HOME}/second`)).not.toContain("home-");
  });
});

describe("a request sent again after the person moved to another server", () => {
  test("does not carry the new server's session to the old one", async () => {
    /*
     * A request to the old server is still waiting for its answer when the
     * person signs out, connects to the new one and signs in. Its refusal
     * arrives while the new session is being renewed, so it waits for that
     * renewal - and is then sent again, to the old server.
     */
    let refuseOldRequest: () => void = (): void => {
      return undefined;
    };
    let finishRenewal: () => void = (): void => {
      return undefined;
    };
    const oldRequestRefused: Promise<void> = new Promise<void>(
      (resolve: () => void): void => {
        refuseOldRequest = resolve;
      },
    );
    const renewalFinished: Promise<void> = new Promise<void>(
      (resolve: () => void): void => {
        finishRenewal = resolve;
      },
    );

    answer = async (
      config: InternalAxiosRequestConfig,
    ): Promise<AxiosResponse> => {
      const url: string = axios.getUri(config);

      if (url.endsWith("/identity/refresh-token")) {
        await renewalFinished;
        return await answerWith(config, 200, {
          ...OTHER_SESSION,
          accessToken: "other-renewed-access-token",
        });
      }

      if (url === `${HOME}${LIST}`) {
        await oldRequestRefused;
      }

      return await answerWith(config, url.endsWith(LIST) ? 401 : 200);
    };

    await signInAt(HOME, HOME_SESSION);
    const oldRequest: Promise<unknown> = apiClient
      .get(LIST)
      .catch((error: unknown): unknown => {
        return error;
      });
    await settle();

    await logout();
    await setServerUrl(OTHER);
    await signInAt(OTHER, OTHER_SESSION);
    const newRequest: Promise<unknown> = apiClient
      .get(LIST)
      .catch((error: unknown): unknown => {
        return error;
      });
    await settle();

    refuseOldRequest();
    await settle();
    finishRenewal();
    await Promise.all([oldRequest, newRequest]);

    expect(allSaidTo(OTHER)).toContain("other-renewed-access-token");
    expect(sentTo(HOME).length).toBeGreaterThan(1);
    expect(allSaidTo(HOME)).not.toContain("other-");
  });
});

/*
 * The session of somebody signed in when the app was updated says nothing of
 * its server: it is of the one the app is connected to, and stays so.
 */
describe("a session stored before it named its server", () => {
  const TOKENS_KEY: string = "com.oneuptime.oncall.tokens";

  beforeEach(async () => {
    await SecureStore.setItemAsync(TOKENS_KEY, JSON.stringify(HOME_SESSION));
  });

  test("stays signed in", async () => {
    expect((await getTokens())?.accessToken).toBe("home-access-token");

    await apiClient.get(LIST);

    expect(allSaidTo(HOME)).toContain("Bearer home-access-token");
  });

  test("is of no other server from then on, after a restart too", async () => {
    await getTokens();
    await setServerUrl(OTHER);

    // As the next start of the app finds it.
    expect((await getTokens())?.accessToken).toBe("home-access-token");
    await apiClient.get(LIST);

    expect(sentTo(OTHER)).toHaveLength(1);
    expect(allSaidTo(OTHER)).not.toContain("home-");
  });
});

async function settle(): Promise<void> {
  for (let turn: number = 0; turn < 10; turn++) {
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 0);
    });
  }
}
