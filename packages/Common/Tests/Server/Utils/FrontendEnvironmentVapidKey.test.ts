import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { JSONObject } from "../../../Types/JSON";

/*
 * env.js gives the Dashboard the public key browsers subscribe to push with
 * (#12843): the one of the pair the server pushes with - VAPID_PUBLIC_KEY
 * with VAPID_PRIVATE_KEY, or the installation's own while neither is set -
 * and none when the server has no pair, so the Dashboard never registers a
 * browser nothing is pushed to.
 */

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

const ENVIRONMENT_PUBLIC_KEY: string = "the-public-key-of-the-environment";

async function variablesWith(data: {
  env: Record<string, string>;
  installationPair: boolean;
}): Promise<{ variables: JSONObject; installationPublicKey: string | null }> {
  jest.resetModules();

  for (const key of [
    "VAPID_PUBLIC_KEY",
    "VAPID_PRIVATE_KEY",
    "VAPID_PRIVATE_KEY_FILE",
  ]) {
    delete process.env[key];
  }

  Object.assign(process.env, data.env);

  const { default: VapidKeys } = await import(
    "../../../Server/Utils/VapidKeys"
  );
  let installationPublicKey: string | null = null;

  if (data.installationPair) {
    const pair: { publicKey: string; privateKey: string } =
      VapidKeys.generateKeyPair();

    VapidKeys.useInstallationKeys(pair);
    installationPublicKey = pair.publicKey;
  }

  const { getFrontendEnvironmentVariables } = await import(
    "../../../Server/Utils/FrontendEnvironment"
  );

  return {
    variables: getFrontendEnvironmentVariables(),
    installationPublicKey,
  };
}

afterEach(() => {
  process.env = { ...originalEnv };
});

describe("the browser push key env.js gives the Dashboard", () => {
  test("is VAPID_PUBLIC_KEY when both keys are set", async () => {
    const { variables } = await variablesWith({
      env: {
        VAPID_PUBLIC_KEY: ENVIRONMENT_PUBLIC_KEY,
        VAPID_PRIVATE_KEY: "the-private-key-of-the-environment",
      },
      installationPair: true,
    });

    expect(variables["VAPID_PUBLIC_KEY"]).toBe(ENVIRONMENT_PUBLIC_KEY);
  });

  test("is the installation's own while neither key is set", async () => {
    const { variables, installationPublicKey } = await variablesWith({
      env: {},
      installationPair: true,
    });

    expect(installationPublicKey).toBeTruthy();
    expect(variables["VAPID_PUBLIC_KEY"]).toBe(installationPublicKey);
  });

  test("is none without a pair: no key set and none made yet, or a public key without its private key", async () => {
    expect(
      "VAPID_PUBLIC_KEY" in
        (await variablesWith({ env: {}, installationPair: false })).variables,
    ).toBe(false);
    expect(
      "VAPID_PUBLIC_KEY" in
        (
          await variablesWith({
            env: { VAPID_PUBLIC_KEY: ENVIRONMENT_PUBLIC_KEY },
            installationPair: true,
          })
        ).variables,
    ).toBe(false);
  });

  test("never carries a private key", async () => {
    const { variables } = await variablesWith({
      env: {
        VAPID_PUBLIC_KEY: ENVIRONMENT_PUBLIC_KEY,
        VAPID_PRIVATE_KEY: "the-private-key-of-the-environment",
      },
      installationPair: false,
    });

    expect(JSON.stringify(variables)).not.toContain(
      "the-private-key-of-the-environment",
    );
    expect("VAPID_PRIVATE_KEY" in variables).toBe(false);
  });
});
