import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { JSONObject } from "../../../Types/JSON";

/*
 * env.js tells the frontends how the server was installed (#12793), so the
 * where-to-look line under an error the server could not explain names
 * this install's commands: kubectl and diagnose.sh on Kubernetes, npm run
 * doctor on Docker Compose. It is derived on the server, never copied from
 * a variable of that name, and OneUptime Cloud, which never shows the line,
 * does not carry it.
 */

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

async function variablesWith(env: Record<string, string>): Promise<JSONObject> {
  jest.resetModules();

  for (const key of [
    "INSTALLED_WITH",
    "INSTALL_SOURCE",
    "KUBERNETES_SERVICE_HOST",
    "POD_NAME",
    "BILLING_ENABLED",
    "SERVER_INSTALL_KIND",
    "SERVER_INSTALL_SOURCE",
  ]) {
    delete process.env[key];
  }

  Object.assign(process.env, env);

  const { getFrontendEnvironmentVariables } = await import(
    "../../../Server/Utils/FrontendEnvironment"
  );

  return getFrontendEnvironmentVariables();
}

afterEach(() => {
  process.env = { ...originalEnv };
});

describe("the install env.js says the server is", () => {
  test("Docker Compose, by the mark docker-compose.base.yml sets on the app", async () => {
    expect(
      (await variablesWith({ INSTALLED_WITH: "docker-compose" }))[
        "SERVER_INSTALL_KIND"
      ],
    ).toBe("docker-compose");
  });

  test("Kubernetes, by what Kubernetes and the Helm chart hand every pod", async () => {
    expect(
      (
        await variablesWith({
          KUBERNETES_SERVICE_HOST: "10.0.0.1",
          POD_NAME: "oneuptime-app-0",
        })
      )["SERVER_INSTALL_KIND"],
    ).toBe("kubernetes");
  });

  test("unknown when it cannot tell, and never what a variable of that name says", async () => {
    expect(
      (await variablesWith({ SERVER_INSTALL_KIND: "kubernetes" }))[
        "SERVER_INSTALL_KIND"
      ],
    ).toBe("unknown");
  });

  test("nothing on OneUptime Cloud", async () => {
    const variables: JSONObject = await variablesWith({
      BILLING_ENABLED: "true",
      KUBERNETES_SERVICE_HOST: "10.0.0.1",
      POD_NAME: "oneuptime-app-0",
    });

    expect("SERVER_INSTALL_KIND" in variables).toBe(false);
  });
});

/*
 * The standalone quickstart (compose.quickstart.yml) marks its app as
 * Docker Compose and as the quickstart (#12818), and env.js says so, so
 * where to look names its doctor service rather than npm run doctor.
 */
describe("the install's source env.js says the server is", () => {
  test("the quickstart, by the mark compose.quickstart.yml sets beside Docker Compose's", async () => {
    const variables: JSONObject = await variablesWith({
      INSTALLED_WITH: "docker-compose",
      INSTALL_SOURCE: "quickstart",
    });

    expect(variables["SERVER_INSTALL_KIND"]).toBe("docker-compose");
    expect(variables["SERVER_INSTALL_SOURCE"]).toBe("quickstart");
  });

  test("nothing on the repository's install, on Kubernetes, from a variable of that name, or on OneUptime Cloud", async () => {
    for (const env of [
      { INSTALLED_WITH: "docker-compose" },
      { INSTALLED_WITH: "docker-compose", INSTALL_SOURCE: "repository" },
      {
        INSTALL_SOURCE: "quickstart",
        KUBERNETES_SERVICE_HOST: "10.0.0.1",
        POD_NAME: "oneuptime-app-0",
      },
      { INSTALL_SOURCE: "quickstart" },
      { INSTALLED_WITH: "docker-compose", SERVER_INSTALL_SOURCE: "quickstart" },
      {
        BILLING_ENABLED: "true",
        INSTALLED_WITH: "docker-compose",
        INSTALL_SOURCE: "quickstart",
      },
    ]) {
      expect({
        env,
        given: "SERVER_INSTALL_SOURCE" in (await variablesWith(env)),
      }).toEqual({ env, given: false });
    }
  });
});
