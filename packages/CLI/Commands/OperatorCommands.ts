import { Command } from "commander";
import {
  CLIOptions,
  getCurrentContext,
  getResolvedCredentials,
  load,
} from "../Core/ConfigManager";
import {
  AdminDoctorResult,
  ApiRequestError,
  executeApiRequest,
  getAdminDoctorHealth,
  getServerVersion,
  readAnswerHeader,
} from "../Core/ApiClient";
import { ExitCode, handleError } from "../Core/ErrorHandler";
import {
  createJsonOption,
  createOutputOption,
  formatOutput,
  isJsonOutputRequested,
  isQuietRequested,
  isStructuredOutputRequested,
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
import { addResourceSubcommands, discoverResources } from "./ResourceCommands";
import { getResourceSubcommands } from "../Utils/ResourceFields";
import { createSpinner, Spinner } from "../Utils/Spinner";
import {
  ServerHealthFinding,
  ServerHealthUnchecked,
  ServerHealthVerdict,
  serverHealthLinesOf,
  serverHealthVerdictOf,
} from "../Utils/ServerHealth";
import {
  InstallationTarget,
  runInstallationDoctor,
} from "../Utils/InstallationDoctor";
import {
  FOLLOW_MAX_IDLE_INTERVAL_SECONDS,
  nextFollowCursor,
  nextFollowIntervalSeconds,
  parseRetryAfterSeconds,
  parseServerDate,
} from "../Utils/LogFollow";
import {
  CLIContext,
  OutputFormat,
  ResolvedCredentials,
  ResourceInfo,
} from "../Types/CLITypes";
import Log from "Common/Models/AnalyticsModels/Log";
import Service from "Common/Models/DatabaseModels/Service";
import Headers from "Common/Types/API/Headers";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import LogSeverity, {
  normalizeLogSeverity,
} from "Common/Types/Log/LogSeverity";
import { getModelApiPathOf } from "Common/Utils/DeveloperDocs/CliCommands";
import chalk from "chalk";

export const DEFAULT_LOGS_SINCE: string = "1h";
export const DEFAULT_LOGS_LIMIT: string = "50";
export const DEFAULT_LOGS_INTERVAL: string = "2";

// One answer to `oneuptime logs`: its rows, oldest first, and the server's time of it.
interface LogBatch {
  rows: Array<JSONObject>;
  answeredAt: Date | undefined;
}

// What a follow printed of a batch: how many lines, and the newest one's time.
interface EmittedRows {
  printed: number;
  newestLineTime: Date | undefined;
}

export type SupportedShell = "bash" | "zsh" | "fish" | "powershell";
export const SUPPORTED_SHELLS: ReadonlyArray<SupportedShell> = [
  "bash",
  "zsh",
  "fish",
  "powershell",
];

const RELATIVE_DURATION: RegExp = /^(\d+)(s|m|h|d)$/i;
const UUID_PATTERN: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export interface DoctorCheck {
  name: string;
  status: "pass" | "warn" | "fail" | "skip";
  detail: string;
  // server-health's: what the server's own checks found, and which could not run (#12810).
  findings?: Array<ServerHealthFinding> | undefined;
  unchecked?: Array<ServerHealthUnchecked> | undefined;
}

/*
 * `oneuptime doctor`'s options that check an installation itself, on
 * Docker Compose or on Kubernetes, rather than the server an API key
 * reaches (#12819, Utils/InstallationDoctor).
 */
export interface DoctorCommandOptions {
  compose?: string | boolean | undefined;
  kubernetes?: boolean | undefined;
  namespace?: string | undefined;
  release?: string | undefined;
  kubeContext?: string | undefined;
  component?: string | undefined;
  all?: boolean | undefined;
  logs?: boolean | undefined;
  since?: string | undefined;
  reference?: string | undefined;
  fix?: boolean | undefined;
  yes?: boolean | undefined;
  bundle?: boolean | undefined;
}

// Each of them that only --compose or --kubernetes reads, with its flag.
const INSTALLATION_DOCTOR_FLAGS: ReadonlyArray<
  [keyof DoctorCommandOptions, string]
> = [
  ["namespace", "--namespace"],
  ["release", "--release"],
  ["kubeContext", "--kube-context"],
  ["component", "--component"],
  ["all", "--all"],
  ["logs", "--logs"],
  ["since", "--since"],
  ["reference", "--reference"],
  ["fix", "--fix"],
  ["yes", "--yes"],
  ["bundle", "--bundle"],
];

/*
 * The installation `oneuptime doctor` checks: Docker Compose's, the Helm
 * release's, or null for the server the API key reaches. A sentence for a
 * command line that names both, or an installation's option without one.
 */
export function doctorTargetOf(
  options: DoctorCommandOptions,
): { target: InstallationTarget | null } | { problem: string } {
  const isCompose: boolean = options.compose !== undefined;
  const isKubernetes: boolean = Boolean(options.kubernetes);

  if (isCompose && isKubernetes) {
    return {
      problem:
        "--compose and --kubernetes check different installations: give one of them.",
    };
  }

  if (isCompose) {
    return { target: "compose" };
  }

  if (isKubernetes) {
    return { target: "kubernetes" };
  }

  for (const [key, flag] of INSTALLATION_DOCTOR_FLAGS) {
    if (options[key] !== undefined && options[key] !== false) {
      return {
        problem: `${flag} is for checking an installation: give --compose (Docker Compose) or --kubernetes with it.`,
      };
    }
  }

  return { target: null };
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

const STANDARD_RESOURCE_SUBCOMMANDS: ReadonlyArray<string> = [
  "list",
  "get",
  "create",
  "update",
  "delete",
  "count",
  "fields",
];

function collectCommandFlags(cmd: Command): Array<string> {
  const flags: Set<string> = new Set<string>();

  for (const opt of cmd.options) {
    if (opt.long) {
      flags.add(opt.long);
    }
  }

  flags.add("--help");
  return Array.from(flags).sort();
}

function collectGlobalFlags(program: Command): Array<string> {
  const flags: Set<string> = new Set<string>(collectCommandFlags(program));
  flags.add("--version");
  return Array.from(flags).sort();
}

interface CompletionMetadata {
  topLevelCommands: Array<string>;
  builtInCommands: Array<string>;
  globalFlags: Array<string>;
  outputFormats: Array<string>;
  builtInSubcommands: Map<string, Array<string>>;
  builtInFlags: Map<string, Array<string>>;
  resourceSubcommandsBySpecial: Map<string, Array<string>>;
  resourceExtraActions: Map<string, Array<string>>;
  resourceSubcommandFlags: Map<string, Array<string>>;
}

function collectCompletionMetadata(program: Command): CompletionMetadata {
  const resources: Array<ResourceInfo> = discoverResources();
  const resourceNameSet: Set<string> = new Set<string>(
    resources.map((r: ResourceInfo): string => {
      return r.name;
    }),
  );

  const topLevelCommands: Array<string> = program.commands
    .map((cmd: Command): string => {
      return cmd.name();
    })
    .sort();

  const builtInCommands: Array<string> = topLevelCommands.filter(
    (name: string): boolean => {
      return !resourceNameSet.has(name);
    },
  );
  if (!builtInCommands.includes("help")) {
    builtInCommands.push("help");
    builtInCommands.sort();
  }

  const globalFlags: Array<string> = collectGlobalFlags(program);
  const outputFormats: Array<string> = Object.values(OutputFormat);

  const builtInSubcommands: Map<string, Array<string>> = new Map();
  const builtInFlags: Map<string, Array<string>> = new Map();

  for (const cmd of program.commands) {
    const name: string = cmd.name();
    if (resourceNameSet.has(name)) {
      continue;
    }

    if (cmd.commands.length > 0) {
      builtInSubcommands.set(
        name,
        cmd.commands.map((sub: Command): string => {
          return sub.name();
        }),
      );
    }

    builtInFlags.set(name, collectCommandFlags(cmd));
  }

  const resourceSubcommandsBySpecial: Map<string, Array<string>> = new Map();
  const resourceExtraActions: Map<string, Array<string>> = new Map();

  for (const resource of resources) {
    const allSubs: Array<string> = getResourceSubcommands(resource);
    const extras: Array<string> = allSubs.filter((sub: string): boolean => {
      return !STANDARD_RESOURCE_SUBCOMMANDS.includes(sub);
    });

    if (extras.length > 0) {
      resourceSubcommandsBySpecial.set(resource.name, allSubs);
      resourceExtraActions.set(resource.name, extras);
    }
  }

  // Derive resource subcommand flags dynamically from Commander using a hydrated resource.
  const resourceSubcommandFlags: Map<string, Array<string>> = new Map();
  const sampleResourceCmd: Command | undefined = program.commands.find(
    (cmd: Command): boolean => {
      return cmd.name() === "incident";
    },
  );

  if (sampleResourceCmd) {
    addResourceSubcommands(sampleResourceCmd);
    for (const sub of sampleResourceCmd.commands) {
      resourceSubcommandFlags.set(sub.name(), collectCommandFlags(sub));
    }
  }

  return {
    topLevelCommands,
    builtInCommands,
    globalFlags,
    outputFormats,
    builtInSubcommands,
    builtInFlags,
    resourceSubcommandsBySpecial,
    resourceExtraActions,
    resourceSubcommandFlags,
  };
}

function generateBashCompletion(meta: CompletionMetadata): string {
  const cmdList: string = meta.topLevelCommands.join(" ");
  const subList: string = STANDARD_RESOURCE_SUBCOMMANDS.join(" ");
  const flagList: string = meta.globalFlags.join(" ");
  const formatList: string = meta.outputFormats.join(" ");
  const shellList: string = SUPPORTED_SHELLS.join(" ");
  const contextSubs: string = (
    meta.builtInSubcommands.get("context") || [
      "list",
      "use",
      "current",
      "delete",
    ]
  ).join(" ");

  const builtInCases: Array<string> = [];

  for (const [cmdName, subs] of meta.builtInSubcommands.entries()) {
    if (cmdName === "context") {
      continue;
    }
    builtInCases.push(
      `    ${cmdName})`,
      `      COMPREPLY=( $(compgen -W "${subs.join(" ")} ${flagList}" -- "$cur") )`,
      "      return 0 ;;",
    );
  }

  for (const [cmdName, flags] of meta.builtInFlags.entries()) {
    if (
      cmdName === "context" ||
      cmdName === "completion" ||
      meta.builtInSubcommands.has(cmdName)
    ) {
      continue;
    }
    const mergedFlags: string = Array.from(
      new Set([...flags, ...meta.globalFlags]),
    )
      .sort()
      .join(" ");
    builtInCases.push(
      `    ${cmdName})`,
      `      COMPREPLY=( $(compgen -W "${mergedFlags}" -- "$cur") )`,
      "      return 0 ;;",
    );
  }

  const specialResourceCases: Array<string> = [];
  for (const [resName, subs] of meta.resourceSubcommandsBySpecial.entries()) {
    specialResourceCases.push(
      `    ${resName})`,
      "      if [[ ${COMP_CWORD} -eq 2 ]]; then",
      `        COMPREPLY=( $(compgen -W "${subs.join(" ")}" -- "$cur") )`,
      "        return 0",
      "      fi ;;",
    );
  }

  const subFlagCases: Array<string> = [];
  for (const [subName, flags] of meta.resourceSubcommandFlags.entries()) {
    const merged: string = Array.from(new Set([...flags, ...meta.globalFlags]))
      .sort()
      .join(" ");
    subFlagCases.push(
      `    ${subName})`,
      `      COMPREPLY=( $(compgen -W "${merged}" -- "$cur") )`,
      "      return 0 ;;",
    );
  }

  return [
    "# Bash completion for oneuptime",
    '# Enable with: eval "$(oneuptime completion bash)"',
    "_oneuptime_contexts() {",
    '  local cfg="$HOME/.oneuptime/config.json"',
    '  if [[ -f "$cfg" ]]; then',
    "    if command -v jq >/dev/null 2>&1; then",
    "      jq -r '.contexts // {} | keys[]' \"$cfg\" 2>/dev/null",
    "    elif command -v node >/dev/null 2>&1; then",
    '      node -e \'try{const c=JSON.parse(require("fs").readFileSync(process.argv[1],"utf8"));for(const k of Object.keys(c.contexts||{}))console.log(k)}catch{}\' "$cfg" 2>/dev/null',
    "    fi",
    "  fi",
    "}",
    "",
    "_oneuptime_completions() {",
    "  local cur prev",
    '  cur="${COMP_WORDS[COMP_CWORD]}"',
    '  prev="${COMP_WORDS[COMP_CWORD-1]}"',
    "",
    '  if [[ "$prev" == "--context" ]]; then',
    '    COMPREPLY=( $(compgen -W "$(_oneuptime_contexts)" -- "$cur") )',
    "    return 0",
    "  fi",
    "",
    '  if [[ "$prev" == "-o" || "$prev" == "--output" ]]; then',
    `    COMPREPLY=( $(compgen -W "${formatList}" -- "$cur") )`,
    "    return 0",
    "  fi",
    "",
    "  if [[ ${COMP_CWORD} -eq 1 ]]; then",
    `    COMPREPLY=( $(compgen -W "${cmdList} ${flagList}" -- "$cur") )`,
    "    return 0",
    "  fi",
    "",
    '  case "${COMP_WORDS[1]}" in',
    "    context)",
    "      if [[ ${COMP_CWORD} -eq 2 ]]; then",
    `        COMPREPLY=( $(compgen -W "${contextSubs}" -- "$cur") )`,
    '      elif [[ "${COMP_WORDS[2]}" == "use" || "${COMP_WORDS[2]}" == "delete" ]]; then',
    '        COMPREPLY=( $(compgen -W "$(_oneuptime_contexts)" -- "$cur") )',
    "      else",
    `        COMPREPLY=( $(compgen -W "${flagList}" -- "$cur") )`,
    "      fi",
    "      return 0 ;;",
    "    completion)",
    `      COMPREPLY=( $(compgen -W "${shellList}" -- "$cur") )`,
    "      return 0 ;;",
    ...builtInCases,
    ...specialResourceCases,
    "  esac",
    "",
    "  if [[ ${COMP_CWORD} -eq 2 ]]; then",
    `    COMPREPLY=( $(compgen -W "${subList}" -- "$cur") )`,
    "    return 0",
    "  fi",
    "",
    '  case "${COMP_WORDS[2]}" in',
    ...subFlagCases,
    "    *)",
    `      COMPREPLY=( $(compgen -W "${flagList}" -- "$cur") )`,
    "      return 0 ;;",
    "  esac",
    "}",
    "complete -F _oneuptime_completions oneuptime",
    "",
  ].join("\n");
}

function generateZshCompletion(meta: CompletionMetadata): string {
  const subList: string = STANDARD_RESOURCE_SUBCOMMANDS.join(" ");
  const flagList: string = meta.globalFlags.join(" ");
  const formatList: string = meta.outputFormats.join(" ");
  const shellList: string = SUPPORTED_SHELLS.join(" ");
  const contextSubs: string = (
    meta.builtInSubcommands.get("context") || [
      "list",
      "use",
      "current",
      "delete",
    ]
  ).join(" ");

  const zshCommands: string = meta.topLevelCommands
    .map((name: string): string => {
      return `    '${name}'`;
    })
    .join("\n");

  const builtInCases: Array<string> = [];
  for (const [cmdName, subs] of meta.builtInSubcommands.entries()) {
    if (cmdName === "context") {
      continue;
    }
    builtInCases.push(
      `    ${cmdName})`,
      `      _values 'subcommand' ${subs.join(" ")}`,
      "      ;;",
    );
  }

  for (const [cmdName, flags] of meta.builtInFlags.entries()) {
    if (
      cmdName === "context" ||
      cmdName === "completion" ||
      meta.builtInSubcommands.has(cmdName)
    ) {
      continue;
    }
    const merged: Array<string> = Array.from(
      new Set([...flags, ...meta.globalFlags]),
    ).sort();
    builtInCases.push(
      `    ${cmdName})`,
      `      _values 'option' ${merged.join(" ")}`,
      "      ;;",
    );
  }

  const specialCases: Array<string> = [];
  for (const [resName, subs] of meta.resourceSubcommandsBySpecial.entries()) {
    specialCases.push(
      `    ${resName})`,
      "      if (( CURRENT == 3 )); then",
      `        _values 'action' ${subs.join(" ")}`,
      "      else",
      `        _values 'option' ${flagList}`,
      "      fi",
      "      ;;",
    );
  }

  return [
    "#compdef oneuptime",
    "# Zsh completion for oneuptime",
    '# Enable with: eval "$(oneuptime completion zsh)"',
    "_oneuptime_contexts() {",
    '  local cfg="$HOME/.oneuptime/config.json"',
    "  local -a contexts",
    '  if [[ -f "$cfg" ]]; then',
    "    if command -v jq >/dev/null 2>&1; then",
    '      contexts=(${(f)"$(jq -r \'.contexts // {} | keys[]\' "$cfg" 2>/dev/null)"})',
    "    elif command -v node >/dev/null 2>&1; then",
    '      contexts=(${(f)"$(node -e \'try{const c=JSON.parse(require("fs").readFileSync(process.argv[1],"utf8"));for(const k of Object.keys(c.contexts||{}))console.log(k)}catch{}\' "$cfg" 2>/dev/null)"})',
    "    fi",
    "  fi",
    "  _describe 'context' contexts",
    "}",
    "",
    "_oneuptime() {",
    '  local prev="${words[CURRENT-1]}"',
    '  if [[ "$prev" == "--context" ]]; then',
    "    _oneuptime_contexts",
    "    return",
    "  fi",
    '  if [[ "$prev" == "-o" || "$prev" == "--output" ]]; then',
    `    _values 'format' ${formatList}`,
    "    return",
    "  fi",
    "",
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
    "      if (( CURRENT == 3 )); then",
    `        _values 'subcommand' ${contextSubs}`,
    '      elif [[ "$words[3]" == "use" || "$words[3]" == "delete" ]]; then',
    "        _oneuptime_contexts",
    "      fi",
    "      ;;",
    "    completion)",
    `      _values 'shell' ${shellList}`,
    "      ;;",
    ...builtInCases,
    ...specialCases,
    "    *)",
    "      if (( CURRENT == 3 )); then",
    `        _values 'action' ${subList}`,
    "      else",
    `        _values 'option' ${flagList}`,
    "      fi",
    "      ;;",
    "  esac",
    "}",
    "compdef _oneuptime oneuptime",
    "",
  ].join("\n");
}

function generateFishCompletion(
  meta: CompletionMetadata,
  program: Command,
): string {
  const builtInsList: string = meta.builtInCommands.join(" ");
  const formatList: string = meta.outputFormats.join(" ");

  const fishLines: Array<string> = [
    "# Fish completion for oneuptime",
    "# Enable with: oneuptime completion fish | source",
    "complete -c oneuptime -f",
    "",
    "function __oneuptime_contexts",
    '  set -l cfg "$HOME/.oneuptime/config.json"',
    '  if test -f "$cfg"',
    "    if command -q jq",
    "      jq -r '.contexts // {} | keys[]' \"$cfg\" 2>/dev/null",
    "    else if command -q node",
    '      node -e \'try{const c=JSON.parse(require("fs").readFileSync(process.argv[1],"utf8"));for(const k of Object.keys(c.contexts||{}))console.log(k)}catch{}\' "$cfg" 2>/dev/null',
    "    end",
    "  end",
    "end",
    "",
    "function __oneuptime_positionals",
    "  set -l tokens (commandline -opc)",
    "  set -e tokens[1]",
    "  set -l skip_next 0",
    "  for tok in $tokens",
    "    if test $skip_next -eq 1",
    "      set skip_next 0",
    "      continue",
    "    end",
    "    switch $tok",
    "      case --api-key --url --context -o --output",
    "        set skip_next 1",
    "      case '-*'",
    "        continue",
    "      case '*'",
    "        echo $tok",
    "    end",
    "  end",
    "end",
    "",
    "function __oneuptime_using_resource",
    "  set -l pos (__oneuptime_positionals)",
    "  test (count $pos) -eq 1; or return 1",
    `  contains -- "$pos[1]" ${builtInsList}; and return 1`,
    "  return 0",
    "end",
    "",
    "function __oneuptime_needs_subcommand",
    "  set -l pos (__oneuptime_positionals)",
    "  test (count $pos) -eq 1",
    "end",
    "",
  ];

  // Global flags derived from Commander
  for (const opt of program.options) {
    const longName: string | undefined = opt.long?.replace(/^--/, "");
    const shortName: string | undefined = opt.short?.replace(/^-/, "");

    if (!longName) {
      continue;
    }

    const shortPart: string = shortName ? ` -s ${shortName}` : "";

    if (longName === "context") {
      fishLines.push(
        `complete -c oneuptime${shortPart} -l ${longName} -xa "(__oneuptime_contexts)"`,
      );
    } else if (longName === "output") {
      fishLines.push(
        `complete -c oneuptime${shortPart} -l ${longName} -xa "${formatList}"`,
      );
    } else {
      fishLines.push(`complete -c oneuptime${shortPart} -l ${longName}`);
    }
  }

  for (const name of meta.topLevelCommands) {
    fishLines.push(
      `complete -c oneuptime -n "__fish_use_subcommand" -a "${name}"`,
    );
  }

  // Built-in command subcommands (context, dbt, dsym, data-checks, ...)
  for (const [cmdName, subs] of meta.builtInSubcommands.entries()) {
    for (const sub of subs) {
      fishLines.push(
        `complete -c oneuptime -n "__fish_seen_subcommand_from ${cmdName}; and __oneuptime_needs_subcommand" -a "${sub}"`,
      );
    }
  }

  // Dynamic saved contexts for `context use` and `context delete`
  fishLines.push(
    'complete -c oneuptime -n "__fish_seen_subcommand_from context; and __fish_seen_subcommand_from use delete" -a "(__oneuptime_contexts)"',
  );

  for (const sh of SUPPORTED_SHELLS) {
    fishLines.push(
      `complete -c oneuptime -n "__fish_seen_subcommand_from completion" -a "${sh}"`,
    );
  }

  // Built-in command flags derived dynamically from Commander
  for (const [cmdName, flags] of meta.builtInFlags.entries()) {
    if (cmdName === "context" || cmdName === "completion") {
      continue;
    }
    for (const flag of flags) {
      const longName: string = flag.replace(/^--/, "");
      if (longName === "help" || longName === "output" || longName === "json") {
        continue;
      }
      fishLines.push(
        `complete -c oneuptime -n "__fish_seen_subcommand_from ${cmdName}" -l ${longName}`,
      );
    }
  }

  // Standard operations for EVERY resource (no 40-resource cap!)
  for (const action of STANDARD_RESOURCE_SUBCOMMANDS) {
    fishLines.push(
      `complete -c oneuptime -n "__oneuptime_using_resource" -a "${action}"`,
    );
  }

  // Resource-specific action subcommands (acknowledge, resolve, start, end, add-note, breakdown, export)
  for (const [resName, extras] of meta.resourceExtraActions.entries()) {
    for (const action of extras) {
      fishLines.push(
        `complete -c oneuptime -n "__fish_seen_subcommand_from ${resName}; and __oneuptime_needs_subcommand" -a "${action}"`,
      );
    }
  }

  // Resource subcommand flags derived dynamically from Commander
  for (const [subName, flags] of meta.resourceSubcommandFlags.entries()) {
    for (const flag of flags) {
      const longName: string = flag.replace(/^--/, "");
      if (longName === "help" || longName === "output" || longName === "json") {
        continue;
      }
      fishLines.push(
        `complete -c oneuptime -n "__fish_seen_subcommand_from ${subName}" -l ${longName}`,
      );
    }
  }

  fishLines.push("");
  return fishLines.join("\n");
}

function psStringList(items: ReadonlyArray<string>): string {
  return items
    .map((item: string): string => {
      return `'${item.replace(/'/g, "''")}'`;
    })
    .join(", ");
}

function generatePowerShellCompletion(meta: CompletionMetadata): string {
  const builtInSubEntries: Array<string> = [];
  for (const [cmdName, subs] of meta.builtInSubcommands.entries()) {
    builtInSubEntries.push(`        '${cmdName}' = @(${psStringList(subs)})`);
  }

  const builtInFlagEntries: Array<string> = [];
  for (const [cmdName, flags] of meta.builtInFlags.entries()) {
    if (meta.builtInSubcommands.has(cmdName) || cmdName === "completion") {
      continue;
    }
    const merged: Array<string> = Array.from(
      new Set([...flags, ...meta.globalFlags]),
    ).sort();
    builtInFlagEntries.push(
      `        '${cmdName}' = @(${psStringList(merged)})`,
    );
  }

  const specialResourceEntries: Array<string> = [];
  for (const [resName, subs] of meta.resourceSubcommandsBySpecial.entries()) {
    specialResourceEntries.push(
      `        '${resName}' = @(${psStringList(subs)})`,
    );
  }

  const subFlagEntries: Array<string> = [];
  for (const [subName, flags] of meta.resourceSubcommandFlags.entries()) {
    const merged: Array<string> = Array.from(
      new Set([...flags, ...meta.globalFlags]),
    ).sort();
    subFlagEntries.push(`        '${subName}' = @(${psStringList(merged)})`);
  }

  return [
    "# PowerShell completion for oneuptime",
    "# Enable with: oneuptime completion powershell | Out-String | Invoke-Expression",
    "Register-ArgumentCompleter -Native -CommandName oneuptime -ScriptBlock {",
    "    param($wordToComplete, $commandAst, $cursorPosition)",
    "",
    "    function Get-OneUptimeContexts {",
    "        $cfgPath = Join-Path $HOME '.oneuptime/config.json'",
    "        if (Test-Path $cfgPath) {",
    "            try {",
    "                $cfg = Get-Content -Path $cfgPath -Raw | ConvertFrom-Json",
    "                if ($null -ne $cfg.contexts) {",
    "                    return @($cfg.contexts.PSObject.Properties.Name)",
    "                }",
    "            } catch {}",
    "        }",
    "        return @()",
    "    }",
    "",
    `    $topCommands = @(${psStringList(meta.topLevelCommands)})`,
    `    $globalFlags = @(${psStringList(meta.globalFlags)})`,
    `    $outputFormats = @(${psStringList(meta.outputFormats)})`,
    `    $shells = @(${psStringList(SUPPORTED_SHELLS)})`,
    `    $resourceSubs = @(${psStringList(STANDARD_RESOURCE_SUBCOMMANDS)})`,
    "    $builtInSubs = @{",
    ...builtInSubEntries,
    "    }",
    "    $builtInFlags = @{",
    ...builtInFlagEntries,
    "    }",
    "    $specialResourceSubs = @{",
    ...specialResourceEntries,
    "    }",
    "    $subFlags = @{",
    ...subFlagEntries,
    "    }",
    "",
    "    $elements = @($commandAst.CommandElements | ForEach-Object { $_.Extent.Text })",
    "    $prev = if ($elements.Count -ge 2) { $elements[$elements.Count - 1] } else { '' }",
    "    if ($wordToComplete -ne '' -and $elements.Count -ge 2) {",
    "        $prev = $elements[$elements.Count - 2]",
    "    }",
    "",
    "    $candidates = @()",
    "    if ($prev -eq '--context') {",
    "        $candidates = Get-OneUptimeContexts",
    "    } elseif ($prev -eq '-o' -or $prev -eq '--output') {",
    "        $candidates = $outputFormats",
    "    } else {",
    "        $positionals = @()",
    "        $skipNext = $false",
    "        for ($i = 1; $i -lt $elements.Count; $i++) {",
    "            $tok = $elements[$i]",
    "            if ($i -eq ($elements.Count - 1) -and $wordToComplete -ne '') { continue }",
    "            if ($skipNext) { $skipNext = $false; continue }",
    "            if ($tok -in @('--api-key', '--url', '--context', '-o', '--output')) { $skipNext = $true; continue }",
    "            if ($tok.StartsWith('-')) { continue }",
    "            $positionals += $tok",
    "        }",
    "",
    "        if ($positionals.Count -eq 0) {",
    "            $candidates = $topCommands + $globalFlags",
    "        } elseif ($positionals.Count -eq 1) {",
    "            $cmd = $positionals[0]",
    "            if ($cmd -eq 'completion') {",
    "                $candidates = $shells",
    "            } elseif ($builtInSubs.ContainsKey($cmd)) {",
    "                $candidates = $builtInSubs[$cmd]",
    "            } elseif ($builtInFlags.ContainsKey($cmd)) {",
    "                $candidates = $builtInFlags[$cmd]",
    "            } elseif ($specialResourceSubs.ContainsKey($cmd)) {",
    "                $candidates = $specialResourceSubs[$cmd]",
    "            } else {",
    "                $candidates = $resourceSubs",
    "            }",
    "        } else {",
    "            $cmd = $positionals[0]",
    "            $sub = $positionals[1]",
    "            if ($cmd -eq 'context' -and ($sub -eq 'use' -or $sub -eq 'delete')) {",
    "                $candidates = Get-OneUptimeContexts",
    "            } elseif ($subFlags.ContainsKey($sub)) {",
    "                $candidates = $subFlags[$sub]",
    "            } else {",
    "                $candidates = $globalFlags",
    "            }",
    "        }",
    "    }",
    "",
    '    $candidates | Where-Object { $_ -like "$wordToComplete*" } | ForEach-Object {',
    "        [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)",
    "    }",
    "}",
    "",
  ].join("\n");
}

export function generateCompletionScript(
  shell: SupportedShell,
  program: Command,
): string {
  const meta: CompletionMetadata = collectCompletionMetadata(program);

  if (shell === "bash") {
    return generateBashCompletion(meta);
  }

  if (shell === "zsh") {
    return generateZshCompletion(meta);
  }

  if (shell === "powershell") {
    return generatePowerShellCompletion(meta);
  }

  return generateFishCompletion(meta, program);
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
      "Diagnose CLI configuration, server reachability, authentication, and installation health; with --compose or --kubernetes, check an installation itself",
    )
    .addOption(createOutputOption())
    .addOption(createJsonOption())
    .option(
      "--compose [folder]",
      "Check the OneUptime installed with Docker Compose in this folder (the current one when not given), with npm run doctor's checks",
    )
    .option(
      "--kubernetes",
      "Check the OneUptime Helm release kubectl reaches, with kubectl alone: no bash, jq or curl, on any OS",
    )
    .option(
      "-n, --namespace <namespace>",
      "With --kubernetes: the namespace OneUptime runs in (found when not given)",
    )
    .option(
      "-r, --release <release>",
      "With --kubernetes: the Helm release (found when not given)",
    )
    .option(
      "--kube-context <context>",
      "With --kubernetes: the kubectl context to use instead of the current one (--context names it too)",
    )
    .option(
      "--component <component>",
      "With --kubernetes: read the logs of this component only, such as app or nginx",
    )
    .option(
      "--all",
      "With --compose or --kubernetes: list the checks that passed too",
    )
    .option(
      "--logs",
      "With --compose or --kubernetes: show the errors each component logged in the last hour",
    )
    .option(
      "--since <duration>",
      "With --logs: how far back to read the logs, such as 30m, 6h or 2d",
    )
    .option(
      "--reference <reference>",
      "With --compose: show the log lines that name the reference an error message gave",
    )
    .option(
      "--fix",
      "With --compose: offer each fix it can make, and make it when you answer yes",
    )
    .option("--yes", "With --fix: make every fix it offers without asking")
    .option(
      "--bundle",
      "With --compose: also write one archive of the report, logs and versions to attach to a support request",
    )
    .action(async (options: DoctorCommandOptions, cmd: Command) => {
      const chosen:
        | { target: InstallationTarget | null }
        | { problem: string } = doctorTargetOf(options);

      if ("problem" in chosen) {
        return handleError(new Error(chosen.problem));
      }

      // An installation itself, as npm run doctor and diagnose.sh check it (#12819).
      if (chosen.target) {
        const code: number = await runInstallationDoctor(
          chosen.target,
          {
            json: isJsonOutputRequested(cmd),
            quiet: isQuietRequested(cmd),
            all: options.all,
            logs: options.logs,
            since: options.since,
            reference: options.reference,
            fix: options.fix,
            yes: options.yes,
            bundle: options.bundle,
            namespace: options.namespace,
            release: options.release,
            /*
             * The global --context names a CLI context, which checking a
             * cluster has no use for: there it names the kubectl context,
             * as it does for kubectl and diagnose.sh.
             */
            kubeContext:
              options.kubeContext ||
              (chosen.target === "kubernetes"
                ? getProgramOptions(program).context
                : undefined),
            component: options.component,
          },
          typeof options.compose === "string" ? options.compose : undefined,
        );

        // Set, not exited with: what it printed reaches a pipe whole.
        process.exitCode = code;
        return;
      }

      const asStructured: boolean = isStructuredOutputRequested(cmd);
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
        const spinner: Spinner = createSpinner(
          `Checking server reachability at ${creds.apiUrl}...`,
          { disabled: asStructured },
        ).start();

        try {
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
          spinner.update("Checking authentication...");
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
          spinner.update("Checking installation health...");
          try {
            const doctorResult: AdminDoctorResult = await getAdminDoctorHealth({
              apiUrl: creds.apiUrl,
              apiKey: creds.apiKey,
            });

            if (doctorResult.status === "ok") {
              // What OneUptime Health lists: fail on a finding to fix (#12810).
              const verdict: ServerHealthVerdict = serverHealthVerdictOf(
                doctorResult.data,
                creds.apiUrl,
              );
              checks.push({
                name: "server-health",
                status: verdict.status,
                detail: verdict.detail,
                findings: verdict.findings,
                unchecked: verdict.unchecked,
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
        } finally {
          spinner.stop();
        }
      }

      const ok: boolean = !checks.some((check: DoctorCheck): boolean => {
        return check.status === "fail";
      });

      if (asStructured) {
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
                  // The server's findings, each with its stable id (#12810).
                  ...(check.findings
                    ? {
                        findings: check.findings.map(
                          (finding: ServerHealthFinding): JSONObject => {
                            return {
                              id: finding.id,
                              level: finding.level,
                              title: finding.title,
                              sentence: finding.sentence,
                              fix: finding.fix,
                              link: finding.link,
                            };
                          },
                        ),
                      }
                    : {}),
                  ...(check.unchecked
                    ? {
                        unchecked: check.unchecked.map(
                          (entry: ServerHealthUnchecked): JSONObject => {
                            return {
                              check: entry.check,
                              title: entry.title,
                              sentence: entry.sentence,
                            };
                          },
                        ),
                      }
                    : {}),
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

          // Under server-health, each of the server's findings and its fix.
          for (const line of serverHealthLinesOf(
            check.findings || [],
            check.unchecked || [],
          )) {
            // eslint-disable-next-line no-console
            console.log(line);
          }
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
      "Polling interval in seconds when following; doubles after each poll that finds nothing new, up to 30 seconds",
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

          // The rows at or after a time, oldest first, and the server's time of the answer.
          const fetchBatch: (fromDate: Date) => Promise<LogBatch> = async (
            fromDate: Date,
          ): Promise<LogBatch> => {
            let answeredAt: Date | undefined = undefined;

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
              onAnswerHeaders: (headers: Headers): void => {
                answeredAt = parseServerDate(readAnswerHeader(headers, "date"));
              },
            });

            return { rows: extractRows(response).reverse(), answeredAt };
          };

          const outputFormat: OutputFormat = resolveOutputFormat(cmd);
          const noColor: boolean = isColorDisabled();
          const initialBatch: LogBatch = await fetchBatch(sinceDate);
          const initialRows: Array<JSONObject> = initialBatch.rows;

          if (!options.follow) {
            if (
              outputFormat === OutputFormat.JSON ||
              outputFormat === OutputFormat.YAML
            ) {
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

          /*
           * Follow mode: stream initial batch, then poll cleanly until
           * SIGINT/SIGTERM. Each poll reads from the server's time of the
           * last answer, less an overlap, and the wait grows while polls
           * print nothing (#12464, Utils/LogFollow).
           */
          const seen: Set<string> = new Set();
          let cursor: Date = sinceDate;
          let waitSeconds: number = intervalSec;

          // Prints the rows not printed before: how many, and the newest one's time.
          const emitRows: (rows: Array<JSONObject>) => EmittedRows = (
            rows: Array<JSONObject>,
          ): EmittedRows => {
            const emitted: EmittedRows = {
              printed: 0,
              newestLineTime: undefined,
            };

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
                  (!emitted.newestLineTime ||
                    parsedTime > emitted.newestLineTime)
                ) {
                  emitted.newestLineTime = parsedTime;
                }
              }

              emitted.printed++;

              if (outputFormat === OutputFormat.JSON) {
                // eslint-disable-next-line no-console
                console.log(JSON.stringify(row));
              } else {
                // eslint-disable-next-line no-console
                console.log(formatLogLine(row, serviceNameById, noColor));
              }
            }

            return emitted;
          };

          const emitBatch: (batch: LogBatch) => number = (
            batch: LogBatch,
          ): number => {
            const emitted: EmittedRows = emitRows(batch.rows);

            cursor = nextFollowCursor({
              cursor,
              newestLineTime: emitted.newestLineTime,
              answeredAt: batch.answeredAt,
            });

            return emitted.printed;
          };

          emitBatch(initialBatch);

          let stopped: boolean = false;
          const stop: () => void = (): void => {
            stopped = true;
          };

          process.once("SIGINT", stop);
          process.once("SIGTERM", stop);

          try {
            while (!stopped) {
              const waitMs: number = Math.round(waitSeconds * 1000);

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
                const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
                  cleanup();
                  resolve();
                }, waitMs);
                process.once("SIGINT", wake);
                process.once("SIGTERM", wake);
              });

              if (stopped) {
                break;
              }

              let batch: LogBatch;

              try {
                batch = await fetchBatch(cursor);
              } catch (error) {
                if (
                  !(error instanceof ApiRequestError) ||
                  error.statusCode !== 429
                ) {
                  throw error;
                }

                // Too many requests: wait as long as the server asks, then poll again.
                waitSeconds = Math.max(
                  intervalSec,
                  parseRetryAfterSeconds(error.retryAfter, new Date()) ??
                    FOLLOW_MAX_IDLE_INTERVAL_SECONDS,
                );
                continue;
              }

              waitSeconds = nextFollowIntervalSeconds({
                lastIntervalSeconds: waitSeconds,
                intervalSeconds: intervalSec,
                printedLines: emitBatch(batch),
              });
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
    .description(
      "Generate shell completion script for bash, zsh, fish, or powershell",
    )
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

      if (isStructuredOutputRequested(cmd)) {
        // eslint-disable-next-line no-console
        console.log(formatOutput({ shell, script }, resolveOutputFormat(cmd)));
        return;
      }

      // eslint-disable-next-line no-console
      console.log(script);
    });
}
