import WhereToLookWords from "../../../../UI/Components/ErrorMessage/WhereToLookWords";
import { getErrorReader } from "../../../../UI/Utils/ErrorReader";
import {
  getPageServerInstallKind,
  getPageServerInstallSource,
} from "../../../../UI/Utils/ServerInstallKind";
import {
  getExplanationWords,
  readUnexplainedError,
  SERVER_DOWN_MESSAGE,
  splitAtWhereToLookCommand,
  UNEXPLAINED_ERROR_MESSAGES,
  UnexplainedError,
  UnexplainedErrorWords,
  WHERE_TO_LOOK_ON_INSTALL,
  WHERE_TO_LOOK_ON_QUICKSTART,
  getUnexplainedServerErrorMessage,
} from "../../../../Types/Exception/UnexplainedError";
import {
  SERVER_INSTALL_KIND_ENVIRONMENT_KEY,
  SERVER_INSTALL_SOURCE_ENVIRONMENT_KEY,
  ServerInstallSource,
} from "../../../../Types/InstallationHealth/InstallKindWords";
import { ServerInstallKind } from "../../../../Types/ServerSetup/ServerSetupChecklist";
import fs from "fs";
import path from "path";
import React from "react";
import "@testing-library/jest-dom";
import { cleanup, render, RenderResult } from "@testing-library/react";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * WHERE TO LOOK, ON THE SERVER'S OWN INSTALL (#12793).
 *
 * Under an error the server could not explain, its admin is told where to
 * look. That used to be `npm run doctor` in "the server's oneuptime
 * folder" on every install, though a Kubernetes install has neither. Now
 * the page's env.js says how the server was installed (FrontendEnvironment)
 * and:
 *
 *   - Docker Compose reads the words as they were;
 *   - Kubernetes names kubectl logs, to find a reference, and diagnose.sh;
 *   - a server that cannot tell names both, each with its install, each
 *     drawn as a command.
 */

const KUBECTL_LOGS: string =
  "kubectl logs -n <namespace> -l appname=oneuptime --prefix --since=1h --tail=-1 | grep <reference>";

const FEATURE_SETS: string = path.resolve(
  __dirname,
  "../../../../../App/FeatureSet",
);

const APPS: Array<string> = ["Dashboard", "AdminDashboard", "Accounts"];

const errorOf: (message: string) => UnexplainedError = (
  message: string,
): UnexplainedError => {
  return readUnexplainedError(message)!;
};

const ERRORS: Array<{ name: string; error: UnexplainedError }> = [
  {
    name: "with a reference",
    error: errorOf(getUnexplainedServerErrorMessage("a1b2c3d4")),
  },
  { name: "with none", error: errorOf(UNEXPLAINED_ERROR_MESSAGES.server) },
  { name: "the server down", error: errorOf(SERVER_DOWN_MESSAGE) },
];

const whereToLook: (
  error: UnexplainedError,
  installKind: ServerInstallKind | undefined,
) => string = (
  error: UnexplainedError,
  installKind: ServerInstallKind | undefined,
): string => {
  return getExplanationWords({
    error: error,
    isCloud: false,
    isMasterAdmin: true,
    installKind: installKind,
  }).whereToLook!;
};

// Every command a sentence names, in order.
const commandsOf: (sentence: string) => Array<string> = (
  sentence: string,
): Array<string> => {
  const commands: Array<string> = [];
  let rest: string = sentence;

  for (;;) {
    const parts: ReturnType<typeof splitAtWhereToLookCommand> =
      splitAtWhereToLookCommand(rest);

    if (!parts) {
      return commands;
    }

    commands.push(parts.command);
    rest = parts.after;
  }
};

afterEach(() => {
  cleanup();
  delete process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY];
  delete process.env[SERVER_INSTALL_SOURCE_ENVIRONMENT_KEY];
});

describe("where to look, by install", () => {
  test.each(ERRORS)(
    "$name: Docker Compose, and a reader that was not told, read the words as they were",
    ({ error }: { error: UnexplainedError }) => {
      const before: string = whereToLook(error, undefined);

      expect(whereToLook(error, ServerInstallKind.DockerCompose)).toBe(before);
      expect(before).toContain("npm run doctor");
      expect(Object.values(UnexplainedErrorWords)).toContain(before);
    },
  );

  test.each(ERRORS)(
    "$name: Kubernetes names kubectl logs or diagnose.sh, never npm run or the oneuptime folder",
    ({ error }: { error: UnexplainedError }) => {
      const sentence: string = whereToLook(error, ServerInstallKind.Kubernetes);

      expect(sentence).not.toMatch(/npm run|oneuptime folder/);
      expect(commandsOf(sentence)).toHaveLength(1);
      expect([KUBECTL_LOGS, "./diagnose.sh"]).toContain(
        commandsOf(sentence)[0],
      );
    },
  );

  test("a reference is looked for with kubectl logs, and the rest with diagnose.sh", () => {
    expect(
      commandsOf(whereToLook(ERRORS[0]!.error, ServerInstallKind.Kubernetes)),
    ).toEqual([KUBECTL_LOGS]);
    expect(
      commandsOf(whereToLook(ERRORS[1]!.error, ServerInstallKind.Kubernetes)),
    ).toEqual(["./diagnose.sh"]);
  });

  test.each(ERRORS)(
    "$name: a server that cannot tell names both, each with its install",
    ({ error }: { error: UnexplainedError }) => {
      const sentence: string = whereToLook(error, ServerInstallKind.Unknown);
      const commands: Array<string> = commandsOf(sentence);

      expect(commands).toHaveLength(2);
      expect(commands[0]).toMatch(/^npm run doctor/);
      expect([KUBECTL_LOGS, "./diagnose.sh"]).toContain(commands[1]);
      expect(sentence).toContain("on Docker Compose");
      expect(sentence).toContain("on Kubernetes");
    },
  );

  test("OneUptime Cloud and a visitor are told nothing of the server, whatever it runs on", () => {
    for (const installKind of Object.values(ServerInstallKind)) {
      for (const { error } of ERRORS) {
        expect(
          getExplanationWords({
            error,
            isCloud: true,
            isMasterAdmin: true,
            installKind,
          }).whereToLook,
        ).toBe(null);
        expect(
          getExplanationWords({
            error,
            isCloud: false,
            isMasterAdmin: false,
            isVisitor: true,
            installKind,
          }).whereToLook,
        ).toBe(null);
      }
    }
  });
});

/*
 * THE STANDALONE QUICKSTART (#12818): Docker Compose with neither the
 * repository nor Node.js on the host, so with no npm run doctor and no
 * oneuptime folder. Where to look names its own commands, run beside
 * compose.quickstart.yml: its logs, and its doctor service.
 */
describe("where to look, on the standalone quickstart", () => {
  const QUICKSTART_LOGS: string =
    "docker compose -f compose.quickstart.yml logs --since 24h | grep <reference>";
  const APP_LOG: string =
    "docker compose -f compose.quickstart.yml logs app --since 1h";
  const DOCTOR: string =
    "docker compose -f compose.quickstart.yml run --rm doctor";

  const onQuickstart: (
    error: UnexplainedError,
    installKind: ServerInstallKind | undefined,
  ) => string | null = (
    error: UnexplainedError,
    installKind: ServerInstallKind | undefined,
  ): string | null => {
    return getExplanationWords({
      error: error,
      isCloud: false,
      isMasterAdmin: true,
      installKind: installKind,
      installSource: ServerInstallSource.Quickstart,
    }).whereToLook;
  };

  test.each(ERRORS)(
    "$name: names the quickstart's own commands, never npm run or the oneuptime folder",
    ({ error }: { error: UnexplainedError }) => {
      const sentence: string = onQuickstart(
        error,
        ServerInstallKind.DockerCompose,
      )!;

      expect(Object.values(WHERE_TO_LOOK_ON_QUICKSTART)).toContain(sentence);
      expect(sentence).not.toMatch(/npm run|oneuptime folder/);
      expect(sentence).toContain("beside compose.quickstart.yml");
      expect(commandsOf(sentence).length).toBeGreaterThan(0);

      for (const command of commandsOf(sentence)) {
        expect([QUICKSTART_LOGS, APP_LOG, DOCTOR]).toContain(command);
      }
    },
  );

  test("a reference is looked for in its logs; a failure with none, and the server down, name its doctor", () => {
    expect(
      commandsOf(
        onQuickstart(ERRORS[0]!.error, ServerInstallKind.DockerCompose)!,
      ),
    ).toEqual([QUICKSTART_LOGS]);
    expect(
      commandsOf(
        onQuickstart(ERRORS[1]!.error, ServerInstallKind.DockerCompose)!,
      ),
    ).toEqual([DOCTOR, APP_LOG]);
    expect(
      commandsOf(
        onQuickstart(ERRORS[2]!.error, ServerInstallKind.DockerCompose)!,
      ),
    ).toEqual([DOCTOR]);
  });

  test("the failure's reference is put in its logs command, and only a reference", () => {
    const sentence: string =
      WHERE_TO_LOOK_ON_QUICKSTART.adminWhereToLookWithReference;

    expect(splitAtWhereToLookCommand(sentence, "a1b2c3d4")?.command).toBe(
      "docker compose -f compose.quickstart.yml logs --since 24h | grep a1b2c3d4",
    );

    for (const notAReference of [null, "A1B2C3D4", "a1b2c3d4; rm -rf /"]) {
      expect(splitAtWhereToLookCommand(sentence, notAReference)?.command).toBe(
        QUICKSTART_LOGS,
      );
    }

    // The doctor looks for no failure: it is drawn as it is.
    expect(
      splitAtWhereToLookCommand(
        WHERE_TO_LOOK_ON_QUICKSTART.serverDownWhereToLook,
        "a1b2c3d4",
      )?.command,
    ).toBe(DOCTOR);
  });

  test.each(ERRORS)(
    "$name: only on Docker Compose; a server that is not, or cannot tell, reads its own words",
    ({ error }: { error: UnexplainedError }) => {
      for (const installKind of [
        ServerInstallKind.Kubernetes,
        ServerInstallKind.Unknown,
        undefined,
      ]) {
        expect(onQuickstart(error, installKind)).toBe(
          whereToLook(error, installKind),
        );
      }
    },
  );

  test("OneUptime Cloud and a visitor are told nothing of it", () => {
    for (const { error } of ERRORS) {
      expect(
        getExplanationWords({
          error,
          isCloud: true,
          isMasterAdmin: true,
          installKind: ServerInstallKind.DockerCompose,
          installSource: ServerInstallSource.Quickstart,
        }).whereToLook,
      ).toBe(null);
      expect(
        getExplanationWords({
          error,
          isCloud: false,
          isMasterAdmin: false,
          isVisitor: true,
          installKind: ServerInstallKind.DockerCompose,
          installSource: ServerInstallSource.Quickstart,
        }).whereToLook,
      ).toBe(null);
    }
  });

  test("the page's install source is what env.js says, and nothing when it says nothing or something else", () => {
    expect(getPageServerInstallSource()).toBe(undefined);
    expect(getErrorReader().installSource).toBe(undefined);

    process.env[SERVER_INSTALL_SOURCE_ENVIRONMENT_KEY] = "quickstart";
    expect(getPageServerInstallSource()).toBe(ServerInstallSource.Quickstart);
    expect(getErrorReader().installSource).toBe(ServerInstallSource.Quickstart);

    process.env[SERVER_INSTALL_SOURCE_ENVIRONMENT_KEY] = "repository";
    expect(getPageServerInstallSource()).toBe(undefined);
  });

  test.each(APPS)(
    "every %s locale writes each command of the quickstart's sentences as English does, once",
    (app: string) => {
      const directory: string = path.join(FEATURE_SETS, app, "src", "Locales");

      for (const file of fs.readdirSync(directory)) {
        if (!file.endsWith(".json")) {
          continue;
        }

        const words: Record<string, unknown> = JSON.parse(
          fs.readFileSync(path.join(directory, file), "utf8"),
        ) as Record<string, unknown>;

        for (const key of Object.values(WHERE_TO_LOOK_ON_QUICKSTART)) {
          const translated: string = String(words[key]);

          expect({
            app,
            file,
            key,
            commands: commandsOf(translated),
          }).toEqual({ app, file, key, commands: commandsOf(key) });

          for (const command of commandsOf(key)) {
            expect(translated.split(command).length - 1).toBe(1);
          }
        }
      }
    },
  );
});

describe("the page's install", () => {
  test("is what env.js says, and nothing when it says nothing or something else", () => {
    expect(getPageServerInstallKind()).toBe(undefined);
    expect(getErrorReader().installKind).toBe(undefined);

    process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY] = "kubernetes";
    expect(getPageServerInstallKind()).toBe(ServerInstallKind.Kubernetes);
    // Read each time an error is said, as the rest of the reader is.
    expect(getErrorReader().installKind).toBe(ServerInstallKind.Kubernetes);

    process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY] = "helm";
    expect(getPageServerInstallKind()).toBe(undefined);
  });
});

describe("a sentence with a command for each install", () => {
  test("draws each as a command, with its copy button, the words around them unchanged", () => {
    const sentence: string =
      WHERE_TO_LOOK_ON_INSTALL.adminWhereToLookWithReference[
        ServerInstallKind.Unknown
      ];
    const result: RenderResult = render(
      <p data-testid="line">
        <WhereToLookWords text={sentence} />
      </p>,
    );
    const boxes: Array<HTMLElement> = result.getAllByTestId(
      "error-where-to-look-command",
    );

    expect(
      boxes.map((box: HTMLElement): string => {
        return box.querySelector("code")!.textContent || "";
      }),
    ).toEqual(["npm run doctor -- --logs", KUBECTL_LOGS]);

    for (const box of boxes) {
      expect(box.querySelector("code")).toHaveAttribute("dir", "ltr");
      expect(box.querySelector("button")).not.toBe(null);
    }

    expect(result.getByTestId("line").textContent).toBe(sentence);
  });

  test.each(APPS)(
    "every %s locale writes each command of each install's sentence as English does, once",
    (app: string) => {
      const directory: string = path.join(FEATURE_SETS, app, "src", "Locales");

      for (const file of fs.readdirSync(directory)) {
        if (!file.endsWith(".json")) {
          continue;
        }

        const words: Record<string, unknown> = JSON.parse(
          fs.readFileSync(path.join(directory, file), "utf8"),
        ) as Record<string, unknown>;

        for (const byInstall of Object.values(WHERE_TO_LOOK_ON_INSTALL)) {
          for (const key of Object.values(byInstall) as Array<string>) {
            const translated: string = String(words[key]);

            expect({
              app,
              file,
              key,
              commands: commandsOf(translated),
            }).toEqual({ app, file, key, commands: commandsOf(key) });

            for (const command of commandsOf(key)) {
              expect(translated.split(command).length - 1).toBe(1);
            }
          }
        }
      }
    },
  );
});
