import { Command } from "commander";
import {
  CLIOptions,
  getCurrentContext,
  getResolvedCredentials,
  load,
} from "../Core/ConfigManager";
import {
  AdminDoctorResult,
  executeApiRequest,
  getAdminDoctorHealth,
  getServerVersion,
} from "../Core/ApiClient";
import { ExitCode, handleError } from "../Core/ErrorHandler";
import {
  createJsonOption,
  createOutputOption,
  formatOutput,
  isJsonOutputRequested,
  printInfo,
  resolveOutputFormat,
} from "../Core/OutputFormatter";
import {
  getVersionMismatchWarning,
  maskApiKey,
  readCliVersion,
  readKeyProject,
  versionsMatch,
} from "./UtilityCommands";
import { discoverResources } from "./ResourceCommands";
import {
  CLIContext,
  OutputFormat,
  ResolvedCredentials,
  ResourceInfo,
} from "../Types/CLITypes";
import Log from "Common/Models/AnalyticsModels/Log";
import Service from "Common/Models/DatabaseModels/Service";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import LogSeverity, {
  normalizeLogSeverity,
} from "Common/Types/Log/LogSeverity";
import { getModelApiPathOf } from "Common/Utils/DeveloperDocs/CliCommands";
import chalk from "chalk";

export const DEFAULT_LOGS_SINCE: string = "1h";
export const DEFAULT_LOGS_LIMIT: string = "50";
export const DEFAULT_LOGS_INTERVAL: string = "2";

export type SupportedShell = "bash" | "zsh" | "fish";
const SUPPORTED_SHELLS: ReadonlyArray<SupportedShell> = ["bash", "zsh", "fish"];

const RELATIVE_DURATION: RegExp = /^(\d+)(s|m|h|d)$/i;
const UUID_PATTERN: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export interface DoctorCheck {
  name: string;
  status: "pass" | "warn" | "fail" | "skip";
  detail: string;
}

export function parseSinceDuration(
  since: string,
  now: Date = new Date(),
): Date {
  const trimmed: string = since.trim();
  const match: RegExpMatchArray | null = trimmed.match(RELATIVE_DURATION);

  if (match) {
    const amount: number = Number(match[1]);
    const unit: string = (match[2] || "").toLowerCase();
    let multiplierMs: number = 1000;

    if (unit === "m") {
      multiplierMs = 60 * 1000;
    } else if (unit === "h") {
      multiplierMs = 60 * 60 * 1000;
    } else if (unit === "d") {
      multiplierMs = 24 * 60 * 60 * 1000;
    }

    return new Date(now.getTime() - amount * multiplierMs);
  }

  const parsed: Date = new Date(trimmed);

  if (Number.isNaN(parsed.getTime())) {
    throw new Error(
      `Invalid --since value "${since}". Use a relative duration like 15m, 1h, 24h, 7d, or an ISO-8601 timestamp.`,
    );
  }

  return parsed;
}

function isColorDisabled(): boolean {
  return (
    process.env["NO_COLOR"] !== undefined || process.argv.includes("--no-color")
  );
}

function extractRows(result: JSONValue): Array<JSONObject> {
  if (Array.isArray(result)) {
    return result as Array<JSONObject>;
  }

  if (result && typeof result === "object" && "data" in result) {
    const data: JSONValue | undefined = (result as JSONObject)["data"];

    if (Array.isArray(data)) {
      return data as Array<JSONObject>;
    }
  }

  return [];
}

function readStringField(row: JSONObject, key: string): string {
  const val: JSONValue | undefined = row[key];

  if (val === null || val === undefined) {
    return "";
  }

  if (typeof val === "object" && !Array.isArray(val) && "value" in val) {
    return String((val as JSONObject)["value"] ?? "");
  }

  return String(val);
}

function formatLogLine(
  row: JSONObject,
  serviceNameById: Map<string, string>,
  noColor: boolean,
): string {
  const time: string = readStringField(row, "time") || "";
  const severity: string = (
    readStringField(row, "severityText") || "INFO"
  ).toUpperCase();
  const serviceId: string = readStringField(row, "primaryEntityId");
  const serviceLabel: string =
    (serviceId && serviceNameById.get(serviceId)) || serviceId || "-";
  const body: string = readStringField(row, "body");

  if (noColor) {
    return `${time} [${severity}] [${serviceLabel}] ${body}`;
  }

  let coloredSeverity: string = chalk.blue(severity);

  if (severity === "ERROR" || severity === "FATAL") {
    coloredSeverity = chalk.red(severity);
  } else if (severity === "WARNING" || severity === "WARN") {
    coloredSeverity = chalk.yellow(severity);
  } else if (severity === "DEBUG" || severity === "TRACE") {
    coloredSeverity = chalk.gray(severity);
  }

  return `${chalk.gray(time)} [${coloredSeverity}] [${chalk.cyan(serviceLabel)}] ${body}`;
}

async function resolveServiceFilter(
  serviceArg: string,
  creds: ResolvedCredentials,
): Promise<{ id: string; name: string }> {
  const trimmed: string = serviceArg.trim();

  if (UUID_PATTERN.test(trimmed)) {
    return { id: trimmed, name: trimmed };
  }

  const result: JSONValue = await executeApiRequest({
    apiUrl: creds.apiUrl,
    apiKey: creds.apiKey,
    apiPath: getModelApiPathOf(Service),
    operation: "list",
    query: {},
    select: { _id: true, name: true },
    skip: 0,
    limit: 200,
  });

  const rows: Array<JSONObject> = extractRows(result);
  const exact: JSONObject | undefined = rows.find((row: JSONObject) => {
    return readStringField(row, "name").toLowerCase() === trimmed.toLowerCase();
  });

  if (!exact) {
    throw new Error(
      `Service "${serviceArg}" not found. Run \`oneuptime service list\` to see available services.`,
    );
  }

  return {
    id: readStringField(exact, "_id"),
    name: readStringField(exact, "name") || trimmed,
  };
}

export function generateCompletionScript(
  shell: SupportedShell,
  program: Command,
): string {
  const topLevelCommands: Array<string> = program.commands
    .map((cmd: Command): string => {
      return cmd.name();
    })
    .sort();
  const resourceSubcommands: Array<string> = [
    "list",
    "get",
    "create",
    "update",
    "delete",
    "count",
    "fields",
  ];
  const globalFlags: Array<string> = [
    "--api-key",
    "--url",
    "--context",
    "--output",
    "--json",
    "--no-color",
    "--version",
    "--help",
  ];

  const cmdList: string = topLevelCommands.join(" ");
  const subList: string = resourceSubcommands.join(" ");
  const flagList: string = globalFlags.join(" ");

  if (shell === "bash") {
    return [
      "# Bash completion for oneuptime",
      '# Enable with: eval "$(oneuptime completion bash)"',
      "_oneuptime_completions() {",
      "  local cur prev",
      '  cur="${COMP_WORDS[COMP_CWORD]}"',
      '  prev="${COMP_WORDS[COMP_CWORD-1]}"',
      "",
      "  if [[ ${COMP_CWORD} -eq 1 ]]; then",
      `    COMPREPLY=( $(compgen -W "${cmdList} ${flagList}" -- "$cur") )`,
      "    return 0",
      "  fi",
      "",
      '  case "${COMP_WORDS[1]}" in',
      "    context)",
      '      COMPREPLY=( $(compgen -W "list use current delete" -- "$cur") )',
      "      return 0 ;;",
      "    completion)",
      '      COMPREPLY=( $(compgen -W "bash zsh fish" -- "$cur") )',
      "      return 0 ;;",
      "    logs)",
      '      COMPREPLY=( $(compgen -W "--service --severity --since --search --limit --follow --interval --output --json --help" -- "$cur") )',
      "      return 0 ;;",
      "    login)",
      '      COMPREPLY=( $(compgen -W "--context-name --api-key-stdin --skip-verify --url --output --json --help" -- "$cur") )',
      "      return 0 ;;",
      "    resources)",
      '      COMPREPLY=( $(compgen -W "--type --search --output --json --help" -- "$cur") )',
      "      return 0 ;;",
      "    *)",
      "      if [[ ${COMP_CWORD} -eq 2 ]]; then",
      `        COMPREPLY=( $(compgen -W "${subList}" -- "$cur") )`,
      "      else",
      `        COMPREPLY=( $(compgen -W "${flagList} --force --yes" -- "$cur") )`,
      "      fi",
      "      return 0 ;;",
      "  esac",
      "}",
      "complete -F _oneuptime_completions oneuptime",
      "",
    ].join("\n");
  }

  if (shell === "zsh") {
    const zshCommands: string = topLevelCommands
      .map((name: string): string => {
        return `    '${name}'`;
      })
      .join("\n");

    return [
      "#compdef oneuptime",
      "# Zsh completion for oneuptime",
      '# Enable with: eval "$(oneuptime completion zsh)"',
      "_oneuptime() {",
      "  local -a commands",
      "  commands=(",
      zshCommands,
      "  )",
      "",
      "  if (( CURRENT == 2 )); then",
      "    _describe 'command' commands",
      "    return",
      "  fi",
      "",
      "  case $words[2] in",
      "    context)",
      "      _values 'subcommand' list use current delete",
      "      ;;",
      "    completion)",
      "      _values 'shell' bash zsh fish",
      "      ;;",
      "    logs)",
      "      _arguments '--service[Filter by service]:service:' '--severity[Filter by severity]:severity:(Trace Debug Information Warning Error Fatal)' '--since[Time window]:duration:' '--search[Filter body text]:text:' '--limit[Max rows]:limit:' '(-f --follow)'{-f,--follow}'[Stream new logs]' '--interval[Poll interval seconds]:seconds:' '--json[Print JSON]'",
      "      ;;",
      "    *)",
      `      _values 'action' ${subList}`,
      "      ;;",
      "  esac",
      "}",
      "compdef _oneuptime oneuptime",
      "",
    ].join("\n");
  }

  // Fish completion
  const fishLines: Array<string> = [
    "# Fish completion for oneuptime",
    "# Enable with: oneuptime completion fish | source",
    "complete -c oneuptime -f",
  ];

  for (const name of topLevelCommands) {
    fishLines.push(
      `complete -c oneuptime -n "__fish_use_subcommand" -a "${name}"`,
    );
  }

  for (const sub of ["list", "use", "current", "delete"]) {
    fishLines.push(
      `complete -c oneuptime -n "__fish_seen_subcommand_from context" -a "${sub}"`,
    );
  }

  for (const sh of SUPPORTED_SHELLS) {
    fishLines.push(
      `complete -c oneuptime -n "__fish_seen_subcommand_from completion" -a "${sh}"`,
    );
  }

  const resources: Array<ResourceInfo> = discoverResources();
  const sampleResources: string = resources
    .slice(0, 40)
    .map((r: ResourceInfo): string => {
      return r.name;
    })
    .join(" ");

  for (const action of resourceSubcommands) {
    fishLines.push(
      `complete -c oneuptime -n "__fish_seen_subcommand_from ${sampleResources}" -a "${action}"`,
    );
  }

  fishLines.push("");
  return fishLines.join("\n");
}

function getProgramOptions(program: Command): CLIOptions {
  const opts: Record<string, unknown> = program.opts();

  return {
    apiKey: opts["apiKey"] as string | undefined,
    url: opts["url"] as string | undefined,
    context: opts["context"] as string | undefined,
  };
}

function formatDoctorStatus(
  status: DoctorCheck["status"],
  noColor: boolean,
): string {
  const label: string = status.toUpperCase().padEnd(4);

  if (noColor) {
    return `[${label}]`;
  }

  switch (status) {
    case "pass":
      return `[${chalk.green(label)}]`;
    case "warn":
      return `[${chalk.yellow(label)}]`;
    case "fail":
      return `[${chalk.red(label)}]`;
    case "skip":
    default:
      return `[${chalk.gray(label)}]`;
  }
}

export function registerOperatorCommands(program: Command): void {
  // Doctor command: check connectivity, auth, version parity, and server health
  program
    .command("doctor")
    .description(
      "Diagnose CLI configuration, server reachability, authentication, and installation health",
    )
    .addOption(createOutputOption())
    .addOption(createJsonOption())
    .action(async (_options: unknown, cmd: Command) => {
      const asJson: boolean = isJsonOutputRequested(cmd);
      const cliOpts: CLIOptions = getProgramOptions(program);
      const cliVersion: string = readCliVersion();
      const checks: Array<DoctorCheck> = [];
      let exitCode: ExitCode = ExitCode.Success;

      const ctx: CLIContext | null = cliOpts.context
        ? load().contexts[cliOpts.context] || null
        : getCurrentContext();

      let creds: ResolvedCredentials | null = null;

      try {
        creds = getResolvedCredentials(cliOpts);
        const contextName: string | null =
          ctx && ctx.apiKey === creds.apiKey && ctx.apiUrl === creds.apiUrl
            ? ctx.name
            : null;
        checks.push({
          name: "credentials",
          status: "pass",
          detail: contextName
            ? `Using context "${contextName}" (${creds.apiUrl}, key ${maskApiKey(creds.apiKey)})`
            : `Using ${creds.apiUrl} (key ${maskApiKey(creds.apiKey)})`,
        });
      } catch (error) {
        checks.push({
          name: "credentials",
          status: "fail",
          detail: error instanceof Error ? error.message : String(error),
        });
        exitCode = ExitCode.AuthError;
      }

      if (creds) {
        // 1. Server reachability & version check
        let serverVersion: string | null = null;
        try {
          serverVersion = await getServerVersion(creds.apiUrl);
          const matched: boolean | null = versionsMatch(
            cliVersion,
            serverVersion,
          );

          if (matched === false && serverVersion) {
            checks.push({
              name: "version",
              status: "warn",
              detail: getVersionMismatchWarning(cliVersion, serverVersion),
            });
          } else {
            checks.push({
              name: "reachability",
              status: "pass",
              detail: serverVersion
                ? `Reachable at ${creds.apiUrl} (server ${serverVersion}, CLI ${cliVersion})`
                : `Reachable at ${creds.apiUrl} (CLI ${cliVersion})`,
            });
          }
        } catch (error) {
          checks.push({
            name: "reachability",
            status: "fail",
            detail: `Could not reach ${creds.apiUrl}: ${error instanceof Error ? error.message : String(error)}`,
          });
          exitCode = ExitCode.GeneralError;
        }

        // 2. Authentication check
        try {
          const project: { _id: string; name: string } | null =
            await readKeyProject(creds);
          checks.push({
            name: "authentication",
            status: "pass",
            detail: project
              ? `Authenticated for project "${project.name}" (${project._id})`
              : "API key accepted by server (limited project read scope)",
          });
        } catch (error) {
          checks.push({
            name: "authentication",
            status: "fail",
            detail: error instanceof Error ? error.message : String(error),
          });
          if (exitCode === ExitCode.Success) {
            exitCode = ExitCode.AuthError;
          }
        }

        // 3. Installation health doctor endpoint (when authenticated as admin)
        try {
          const doctorResult: AdminDoctorResult = await getAdminDoctorHealth({
            apiUrl: creds.apiUrl,
            apiKey: creds.apiKey,
          });

          if (doctorResult.status === "ok") {
            const overall: string =
              typeof doctorResult.data?.["status"] === "string"
                ? doctorResult.data["status"]
                : "healthy";
            checks.push({
              name: "server-health",
              status: overall.toLowerCase() === "healthy" ? "pass" : "warn",
              detail: `Admin doctor status: ${overall}`,
            });
          } else if (doctorResult.status === "skipped") {
            checks.push({
              name: "server-health",
              status: "skip",
              detail:
                "Skipped /api/admin/health/doctor (master admin access required)",
            });
          } else {
            checks.push({
              name: "server-health",
              status: "warn",
              detail: `Admin doctor returned HTTP ${doctorResult.statusCode}: ${doctorResult.message || "error"}`,
            });
          }
        } catch (error) {
          checks.push({
            name: "server-health",
            status: "skip",
            detail: `Skipped /api/admin/health/doctor: ${error instanceof Error ? error.message : String(error)}`,
          });
        }
      }

      const ok: boolean = !checks.some((check: DoctorCheck): boolean => {
        return check.status === "fail";
      });

      if (asJson) {
        // eslint-disable-next-line no-console
        console.log(
          formatOutput(
            {
              ok,
              cliVersion,
              checks: checks.map((check: DoctorCheck): JSONObject => {
                return {
                  name: check.name,
                  status: check.status,
                  detail: check.detail,
                };
              }),
            },
            resolveOutputFormat(cmd),
          ),
        );
      } else {
        const noColor: boolean = isColorDisabled();

        for (const check of checks) {
          // eslint-disable-next-line no-console
          console.log(
            `${formatDoctorStatus(check.status, noColor)} ${check.name}: ${check.detail}`,
          );
        }
      }

      if (!ok) {
        process.exit(
          exitCode === ExitCode.Success ? ExitCode.GeneralError : exitCode,
        );
      }
    });

  // Logs command: operator-friendly log querying and tailing
  program
    .command("logs")
    .description("Query and stream application logs")
    .option("--service <name>", "Filter by service name or ID")
    .option(
      "--severity <level>",
      "Filter by severity: Trace, Debug, Information, Warning, Error, Fatal",
    )
    .option(
      "--since <duration>",
      "Show logs since duration (e.g. 15m, 1h, 24h, 7d) or ISO timestamp",
      DEFAULT_LOGS_SINCE,
    )
    .option("--search <text>", "Filter logs whose body contains text")
    .option("--limit <n>", "Maximum logs per fetch", DEFAULT_LOGS_LIMIT)
    .option("-f, --follow", "Stream new logs continuously")
    .option(
      "--interval <seconds>",
      "Polling interval in seconds when following",
      DEFAULT_LOGS_INTERVAL,
    )
    .addOption(createOutputOption())
    .addOption(createJsonOption())
    .action(
      async (
        options: {
          service?: string;
          severity?: string;
          since: string;
          search?: string;
          limit: string;
          follow?: boolean;
          interval: string;
        },
        cmd: Command,
      ) => {
        try {
          const creds: ResolvedCredentials = getResolvedCredentials(
            getProgramOptions(program),
          );
          const sinceDate: Date = parseSinceDuration(options.since);
          const limit: number = Number.parseInt(options.limit, 10);

          if (Number.isNaN(limit) || limit < 1) {
            throw new Error(
              `Invalid --limit value "${options.limit}". Provide a positive integer.`,
            );
          }

          const intervalSec: number = Number.parseFloat(options.interval);

          if (Number.isNaN(intervalSec) || intervalSec <= 0) {
            throw new Error(
              `Invalid --interval value "${options.interval}". Provide a positive number of seconds.`,
            );
          }

          let severityValue: LogSeverity | undefined;

          if (options.severity) {
            const normalized: LogSeverity | null = normalizeLogSeverity(
              options.severity,
            );

            if (!normalized) {
              throw new Error(
                `Invalid --severity value "${options.severity}". Use one of: Trace, Debug, Information, Warning, Error, Fatal.`,
              );
            }

            severityValue = normalized;
          }

          const serviceNameById: Map<string, string> = new Map();
          let serviceId: string | undefined;

          if (options.service) {
            const resolvedService: { id: string; name: string } =
              await resolveServiceFilter(options.service, creds);
            serviceId = resolvedService.id;
            serviceNameById.set(resolvedService.id, resolvedService.name);
          }

          const buildQuery: (fromDate: Date) => JSONObject = (
            fromDate: Date,
          ): JSONObject => {
            const query: JSONObject = {
              time: {
                _type: "GreaterThanOrEqual",
                value: fromDate.toISOString(),
              },
            };

            if (serviceId) {
              query["primaryEntityId"] = serviceId;
            }

            if (severityValue) {
              query["severityText"] = severityValue;
            }

            if (options.search) {
              query["body"] = {
                _type: "Search",
                value: options.search,
              };
            }

            return query;
          };

          const select: JSONObject = {
            time: true,
            timeUnixNano: true,
            severityText: true,
            primaryEntityId: true,
            body: true,
            traceId: true,
            spanId: true,
          };

          const logModel: Log = new Log();
          const logApiPath: string = `/${(logModel.crudApiPath?.toString() || "logs").replace(/^\/+/, "")}`;

          const fetchBatch: (
            fromDate: Date,
          ) => Promise<Array<JSONObject>> = async (
            fromDate: Date,
          ): Promise<Array<JSONObject>> => {
            const response: JSONValue = await executeApiRequest({
              apiUrl: creds.apiUrl,
              apiKey: creds.apiKey,
              apiPath: logApiPath,
              operation: "list",
              query: buildQuery(fromDate),
              select,
              skip: 0,
              limit,
              sort: { time: "DESC" },
            });

            return extractRows(response).reverse();
          };

          const outputFormat: OutputFormat = resolveOutputFormat(cmd);
          const noColor: boolean = isColorDisabled();
          const initialRows: Array<JSONObject> = await fetchBatch(sinceDate);

          if (!options.follow) {
            if (outputFormat === OutputFormat.JSON) {
              // eslint-disable-next-line no-console
              console.log(formatOutput(initialRows, outputFormat));
              return;
            }

            if (initialRows.length === 0) {
              printInfo("No logs found matching the filter.");
              return;
            }

            for (const row of initialRows) {
              // eslint-disable-next-line no-console
              console.log(formatLogLine(row, serviceNameById, noColor));
            }
            return;
          }

          // Follow mode: stream initial batch, then poll cleanly until SIGINT/SIGTERM
          const seen: Set<string> = new Set();
          let cursor: Date = sinceDate;

          const emitRows: (rows: Array<JSONObject>) => void = (
            rows: Array<JSONObject>,
          ): void => {
            for (const row of rows) {
              const timeStr: string = readStringField(row, "time");
              const nanoStr: string = readStringField(row, "timeUnixNano");
              const bodyStr: string = readStringField(row, "body");
              const key: string = `${nanoStr || timeStr}|${bodyStr}`;

              if (seen.has(key)) {
                continue;
              }

              seen.add(key);

              if (seen.size > 5000) {
                const firstKey: string | undefined = seen.values().next().value;
                if (firstKey !== undefined) {
                  seen.delete(firstKey);
                }
              }

              if (timeStr) {
                const parsedTime: Date = new Date(timeStr);
                if (
                  !Number.isNaN(parsedTime.getTime()) &&
                  parsedTime > cursor
                ) {
                  cursor = parsedTime;
                }
              }

              if (outputFormat === OutputFormat.JSON) {
                // eslint-disable-next-line no-console
                console.log(JSON.stringify(row));
              } else {
                // eslint-disable-next-line no-console
                console.log(formatLogLine(row, serviceNameById, noColor));
              }
            }
          };

          emitRows(initialRows);

          let stopped: boolean = false;
          const stop: () => void = (): void => {
            stopped = true;
          };

          process.once("SIGINT", stop);
          process.once("SIGTERM", stop);

          try {
            while (!stopped) {
              await new Promise<void>((resolve: () => void) => {
                const cleanup: () => void = (): void => {
                  process.removeListener("SIGINT", wake);
                  process.removeListener("SIGTERM", wake);
                };
                const wake: () => void = (): void => {
                  clearTimeout(timer);
                  cleanup();
                  resolve();
                };
                const timer: ReturnType<typeof setTimeout> = setTimeout(
                  () => {
                    cleanup();
                    resolve();
                  },
                  Math.round(intervalSec * 1000),
                );
                process.once("SIGINT", wake);
                process.once("SIGTERM", wake);
              });

              if (stopped) {
                break;
              }

              const nextRows: Array<JSONObject> = await fetchBatch(cursor);
              emitRows(nextRows);
            }
          } finally {
            process.removeListener("SIGINT", stop);
            process.removeListener("SIGTERM", stop);
          }
        } catch (error) {
          handleError(error);
        }
      },
    );

  // Shell completion command
  program
    .command("completion <shell>")
    .description("Generate shell completion script for bash, zsh, or fish")
    .addOption(createOutputOption())
    .addOption(createJsonOption())
    .action((shellArg: string, _options: unknown, cmd: Command) => {
      const normalized: string = shellArg.trim().toLowerCase();

      if (!SUPPORTED_SHELLS.includes(normalized as SupportedShell)) {
        handleError(
          new Error(
            `Unsupported shell "${shellArg}". Supported shells: ${SUPPORTED_SHELLS.join(", ")}.`,
          ),
        );
        return;
      }

      const shell: SupportedShell = normalized as SupportedShell;
      const script: string = generateCompletionScript(shell, program);

      if (isJsonOutputRequested(cmd)) {
        // eslint-disable-next-line no-console
        console.log(formatOutput({ shell, script }, resolveOutputFormat(cmd)));
        return;
      }

      // eslint-disable-next-line no-console
      console.log(script);
    });
}
