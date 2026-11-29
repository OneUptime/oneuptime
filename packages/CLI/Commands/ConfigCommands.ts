import { Command } from "commander";
import * as ConfigManager from "../Core/ConfigManager";
import { handleError } from "../Core/ErrorHandler";
import { CLIContext, OutputFormat } from "../Types/CLITypes";
import {
  createJsonOption,
  createOutputOption,
  formatOutput,
  isJsonOutputRequested,
  printSuccess,
  printError,
  printInfo,
  printWarning,
  resolveOutputFormat,
} from "../Core/OutputFormatter";
import { maskApiKey, readKeyProject } from "./UtilityCommands";
import {
  isInteractiveTerminal,
  promptSecret,
  promptText,
  readStdinTrimmed,
} from "../Utils/InteractivePrompt";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import Table from "cli-table3";
import chalk from "chalk";

export const DEFAULT_INSTANCE_URL: string = "https://oneuptime.com";
const HTTP_URL_SCHEME: RegExp = /^https?:\/\//i;

export function registerConfigCommands(program: Command): void {
  // Login command
  const loginCmd: Command = program
    .command("login")
    .description("Authenticate with a OneUptime instance")
    .argument(
      "[api-key]",
      "API key for authentication (omit to prompt securely or use --api-key-stdin)",
    )
    .argument(
      "[instance-url]",
      "OneUptime instance URL (e.g. https://oneuptime.com)",
    )
    .option("--context-name <name>", "Name for this context", "default")
    .option("--api-key-stdin", "Read the API key from standard input")
    .option(
      "--skip-verify",
      "Save credentials without validating them against the server",
    )
    .addOption(createOutputOption())
    .addOption(createJsonOption())
    .action(
      async (
        apiKeyArg: string | undefined,
        instanceUrlArg: string | undefined,
        options: {
          contextName: string;
          apiKeyStdin?: boolean;
          skipVerify?: boolean;
        },
        cmd: Command,
      ) => {
        try {
          const globals: Record<string, unknown> = cmd.optsWithGlobals();
          const globalUrl: string | undefined =
            typeof globals["url"] === "string" ? globals["url"] : undefined;
          const globalApiKey: string | undefined =
            typeof globals["apiKey"] === "string"
              ? globals["apiKey"]
              : undefined;

          let resolvedUrl: string = (
            instanceUrlArg ||
            globalUrl ||
            process.env["ONEUPTIME_URL"] ||
            ""
          ).trim();

          if (!resolvedUrl && isInteractiveTerminal()) {
            resolvedUrl = (
              await promptText("OneUptime instance URL", DEFAULT_INSTANCE_URL)
            ).trim();
          }

          if (!resolvedUrl) {
            throw new Error(
              "Instance URL is required. Pass --url <url>, set ONEUPTIME_URL, or run `oneuptime login` interactively.",
            );
          }

          const normalizedUrl: string = resolvedUrl.replace(/\/+$/, "");

          if (!HTTP_URL_SCHEME.test(normalizedUrl)) {
            throw new Error(
              `Invalid instance URL "${resolvedUrl}". Include http:// or https:// (for example, https://oneuptime.com).`,
            );
          }

          // Validate URL syntax before attempting a network request or saving.
          URL.fromString(normalizedUrl);

          let resolvedApiKey: string = "";
          let passedKeyInArgv: boolean = false;

          if (options.apiKeyStdin) {
            resolvedApiKey = await readStdinTrimmed();
          } else if (apiKeyArg) {
            resolvedApiKey = apiKeyArg.trim();
            passedKeyInArgv = true;
          } else if (globalApiKey) {
            resolvedApiKey = globalApiKey.trim();
            passedKeyInArgv = true;
          } else if (process.env["ONEUPTIME_API_KEY"]) {
            resolvedApiKey = process.env["ONEUPTIME_API_KEY"].trim();
          } else if (isInteractiveTerminal()) {
            resolvedApiKey = (await promptSecret("API key")).trim();
          }

          if (!resolvedApiKey) {
            throw new Error(
              "API key is required. Run `oneuptime login` interactively, pass --api-key-stdin, or set ONEUPTIME_API_KEY.",
            );
          }

          if (
            passedKeyInArgv &&
            !isJsonOutputRequested(cmd) &&
            process.stderr.isTTY
          ) {
            printWarning(
              "Passing an API key as a command argument can expose it in shell history or process listings. Prefer interactive `oneuptime login`, `--api-key-stdin`, or ONEUPTIME_API_KEY.",
            );
          }

          let verified: boolean = false;
          let project: { _id: string; name: string } | null = null;

          if (!options.skipVerify) {
            project = await readKeyProject({
              apiUrl: normalizedUrl,
              apiKey: resolvedApiKey,
            });
            verified = true;
          }

          const context: CLIContext = {
            name: options.contextName,
            apiUrl: normalizedUrl,
            apiKey: resolvedApiKey,
          };

          ConfigManager.addContext(context);
          ConfigManager.setCurrentContext(context.name);

          if (isJsonOutputRequested(cmd)) {
            // eslint-disable-next-line no-console
            console.log(
              formatOutput(
                {
                  name: context.name,
                  apiUrl: context.apiUrl,
                  isCurrent: true,
                  verified,
                  ...(project ? { project } : {}),
                },
                resolveOutputFormat(cmd),
              ),
            );
            return;
          }

          printSuccess(
            `Logged in successfully. Context "${context.name}" is now active.`,
          );
        } catch (error) {
          handleError(error);
        }
      },
    );

  // Suppress unused variable warning - loginCmd is used for registration
  void loginCmd;

  // Context commands
  const contextCmd: Command = program
    .command("context")
    .description("Manage CLI contexts (environments/projects)");

  contextCmd
    .command("list")
    .description("List all configured contexts")
    .addOption(createOutputOption())
    .addOption(createJsonOption())
    .action((_options: unknown, cmd: Command) => {
      const contexts: Array<CLIContext & { isCurrent: boolean }> =
        ConfigManager.listContexts();

      const outputFormat: OutputFormat = resolveOutputFormat(cmd);

      if (outputFormat === OutputFormat.JSON) {
        // Same fields as the table; API keys are never printed.
        const rows: Array<JSONObject> = contexts.map(
          (ctx: CLIContext & { isCurrent: boolean }): JSONObject => {
            return {
              name: ctx.name,
              apiUrl: ctx.apiUrl,
              isCurrent: ctx.isCurrent,
            };
          },
        );
        // eslint-disable-next-line no-console
        console.log(formatOutput(rows, outputFormat));
        return;
      }

      if (contexts.length === 0) {
        printInfo(
          "No contexts configured. Run `oneuptime login` to create one.",
        );
        return;
      }

      const noColor: boolean =
        process.env["NO_COLOR"] !== undefined ||
        process.argv.includes("--no-color");

      const table: Table.Table = new Table({
        head: ["", "Name", "URL"].map((h: string) => {
          return noColor ? h : chalk.cyan(h);
        }),
        style: { head: [], border: [] },
      });

      for (const ctx of contexts) {
        table.push([ctx.isCurrent ? "*" : "", ctx.name, ctx.apiUrl]);
      }

      // eslint-disable-next-line no-console
      console.log(table.toString());
    });

  contextCmd
    .command("use <name>")
    .description("Switch to a different context")
    .addOption(createOutputOption())
    .addOption(createJsonOption())
    .action((name: string, _options: unknown, cmd: Command) => {
      try {
        ConfigManager.setCurrentContext(name);

        if (isJsonOutputRequested(cmd)) {
          // eslint-disable-next-line no-console
          console.log(
            formatOutput({ name, isCurrent: true }, resolveOutputFormat(cmd)),
          );
          return;
        }

        printSuccess(`Switched to context "${name}".`);
      } catch (error) {
        printError(error instanceof Error ? error.message : String(error));
        process.exit(1);
      }
    });

  contextCmd
    .command("current")
    .description("Show the current active context")
    .addOption(createOutputOption())
    .addOption(createJsonOption())
    .action((_options: unknown, cmd: Command) => {
      const ctx: CLIContext | null = ConfigManager.getCurrentContext();
      const asJson: boolean = isJsonOutputRequested(cmd);

      if (!ctx) {
        if (asJson) {
          // eslint-disable-next-line no-console
          console.log(formatOutput(null, resolveOutputFormat(cmd)));
          return;
        }

        printInfo(
          "No current context set. Run `oneuptime login` to create one.",
        );
        return;
      }

      const maskedKey: string = maskApiKey(ctx.apiKey);

      if (asJson) {
        // eslint-disable-next-line no-console
        console.log(
          formatOutput(
            { name: ctx.name, apiUrl: ctx.apiUrl, apiKey: maskedKey },
            resolveOutputFormat(cmd),
          ),
        );
        return;
      }

      // eslint-disable-next-line no-console
      console.log(`Context: ${ctx.name}`);
      // eslint-disable-next-line no-console
      console.log(`URL:     ${ctx.apiUrl}`);
      // eslint-disable-next-line no-console
      console.log(`API Key: ${maskedKey}`);
    });

  contextCmd
    .command("delete <name>")
    .description("Delete a context")
    .addOption(createOutputOption())
    .addOption(createJsonOption())
    .action((name: string, _options: unknown, cmd: Command) => {
      try {
        ConfigManager.removeContext(name);

        if (isJsonOutputRequested(cmd)) {
          // eslint-disable-next-line no-console
          console.log(
            formatOutput({ name, deleted: true }, resolveOutputFormat(cmd)),
          );
          return;
        }

        printSuccess(`Context "${name}" deleted.`);
      } catch (error) {
        printError(error instanceof Error ? error.message : String(error));
        process.exit(1);
      }
    });
}
