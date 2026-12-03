import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * HOW TO CONNECT AN MCP CLIENT: TOOLSETS, ONE SIGN-IN CHOICE, THEN ONE CLIENT.
 *
 * Project Settings > AI > MCP Server asks how the client signs in, lets the
 * user pick optional MCP toolsets (defaulting to the curated `core` profile),
 * and shows the setup of the one client picked, for that way only.
 *
 * Each setup is the one the MCP Server docs give, word for word, with this
 * instance's address in it (AiDocsFacts holds them to each other).
 *
 * React-free on purpose: App's tests read this without the page.
 */

export enum McpSignIn {
  OneUptime = "oneuptime",
  ApiKey = "api-key",
}

export enum McpClient {
  ClaudeCode = "claude-code",
  ClaudeDesktop = "claude-desktop",
  VsCode = "vscode",
  Cursor = "cursor",
  ChatGpt = "chatgpt",
  CodexCli = "codex-cli",
  Windsurf = "windsurf",
}

export type McpToolsetId =
  | "core"
  | "incidents"
  | "alerts"
  | "monitors"
  | "telemetry"
  | "on-call"
  | "status-pages"
  | "slos"
  | "workflows"
  | "infrastructure"
  | "security"
  | "data-security"
  | "data-observability"
  | "cloud-costs"
  | "setup"
  | "all";

export interface McpToolsetOption {
  id: McpToolsetId;
  label: string;
  estimatedTools: number;
}

export const MCP_ALL_TOOLS_ESTIMATE: number = 448;
const SHARED_HELPER_TOOL_OVERLAP: number = 6;

export const DEFAULT_MCP_TOOLSETS: ReadonlyArray<McpToolsetId> = ["core"];

/*
 * Matches MCP_TOOLSET_DEFINITIONS on the MCP server
 * (packages/App/FeatureSet/MCP/Tools/Toolsets.ts).
 */
export const MCP_TOOLSET_OPTIONS: ReadonlyArray<McpToolsetOption> = [
  { id: "core", label: translationKey("Core"), estimatedTools: 57 },
  { id: "incidents", label: translationKey("Incidents"), estimatedTools: 69 },
  { id: "alerts", label: translationKey("Alerts"), estimatedTools: 51 },
  { id: "monitors", label: translationKey("Monitors"), estimatedTools: 37 },
  { id: "telemetry", label: translationKey("Telemetry"), estimatedTools: 37 },
  { id: "on-call", label: translationKey("On-Call"), estimatedTools: 29 },
  {
    id: "status-pages",
    label: translationKey("Status Pages"),
    estimatedTools: 49,
  },
  { id: "slos", label: translationKey("SLOs"), estimatedTools: 31 },
  { id: "workflows", label: translationKey("Workflows"), estimatedTools: 56 },
  {
    id: "infrastructure",
    label: translationKey("Infrastructure"),
    estimatedTools: 44,
  },
  { id: "security", label: translationKey("Security"), estimatedTools: 64 },
  {
    id: "data-security",
    label: translationKey("Data Security"),
    estimatedTools: 90,
  },
  {
    id: "data-observability",
    label: translationKey("Data Observability"),
    estimatedTools: 66,
  },
  {
    id: "cloud-costs",
    label: translationKey("Cloud Costs"),
    estimatedTools: 50,
  },
  { id: "setup", label: translationKey("Setup"), estimatedTools: 43 },
  { id: "all", label: translationKey("All tools"), estimatedTools: 448 },
];

const TOOLSET_ORDER: ReadonlyArray<McpToolsetId> = MCP_TOOLSET_OPTIONS.map(
  (option: McpToolsetOption): McpToolsetId => {
    return option.id;
  },
);

const TOOLSET_ESTIMATES: Readonly<Record<McpToolsetId, number>> =
  Object.fromEntries(
    MCP_TOOLSET_OPTIONS.map((option: McpToolsetOption): [string, number] => {
      return [option.id, option.estimatedTools];
    }),
  ) as Record<McpToolsetId, number>;

export function toggleMcpToolset(
  current: ReadonlyArray<McpToolsetId>,
  toggled: McpToolsetId,
): Array<McpToolsetId> {
  if (toggled === "all") {
    return current.length === 1 && current[0] === "all" ? ["core"] : ["all"];
  }

  const withoutAll: Array<McpToolsetId> = current.filter(
    (id: McpToolsetId): boolean => {
      return id !== "all";
    },
  );

  const next: Set<McpToolsetId> = new Set(withoutAll);

  if (next.has(toggled)) {
    next.delete(toggled);
  } else {
    next.add(toggled);
  }

  if (next.size === 0) {
    return ["core"];
  }

  return TOOLSET_ORDER.filter((id: McpToolsetId): boolean => {
    return next.has(id);
  });
}

export function buildMcpUrlWithToolsets(
  baseUrl: string,
  toolsets: ReadonlyArray<McpToolsetId>,
): string {
  if (
    toolsets.length === 0 ||
    (toolsets.length === 1 && toolsets[0] === "core")
  ) {
    return baseUrl;
  }

  const separator: string = baseUrl.includes("?") ? "&" : "?";
  return `${baseUrl}${separator}toolsets=${toolsets.join(",")}`;
}

export function getEstimatedToolCountForToolsets(
  toolsets: ReadonlyArray<McpToolsetId>,
): number {
  if (toolsets.length === 0) {
    return TOOLSET_ESTIMATES["core"];
  }

  if (toolsets.includes("all")) {
    return MCP_ALL_TOOLS_ESTIMATE;
  }

  if (toolsets.length === 1) {
    return TOOLSET_ESTIMATES[toolsets[0]!] || TOOLSET_ESTIMATES["core"];
  }

  let total: number = 0;

  for (const id of toolsets) {
    total += TOOLSET_ESTIMATES[id] || 0;
  }

  // Subtract shared discovery/docs helper tools counted in each domain toolset.
  const deduplicated: number =
    total - SHARED_HELPER_TOOL_OVERLAP * (toolsets.length - 1);

  return Math.min(MCP_ALL_TOOLS_ESTIMATE, Math.max(1, deduplicated));
}

// The question the choice answers.
export const MCP_SIGN_IN_TITLE: string = translationKey("Sign in with");

// Signing in first: nothing secret to copy, and the client acts as you.
export const MCP_SIGN_IN_ANSWERS: ReadonlyArray<McpSignIn> = [
  McpSignIn.OneUptime,
  McpSignIn.ApiKey,
];

export const MCP_SIGN_IN_COPY: Record<
  McpSignIn,
  { title: string; description: string }
> = {
  [McpSignIn.OneUptime]: {
    title: translationKey("OneUptime"),
    description: translationKey(
      "The client opens OneUptime for you to sign in, then acts as you, with your permissions and never more. You can limit it to read only.",
    ),
  },
  [McpSignIn.ApiKey]: {
    title: translationKey("API key"),
    description: translationKey(
      "For an agent that runs unattended, such as a scheduled job. It acts with the key's permissions, in the key's project.",
    ),
  },
};

export const MCP_CLIENTS: ReadonlyArray<McpClient> = [
  McpClient.ClaudeCode,
  McpClient.ClaudeDesktop,
  McpClient.VsCode,
  McpClient.Cursor,
  McpClient.ChatGpt,
  McpClient.CodexCli,
  McpClient.Windsurf,
];

// A client's tab: the product's name, the same in every language.
export const MCP_CLIENT_NAMES: Record<McpClient, string> = {
  [McpClient.ClaudeCode]: "Claude Code",
  [McpClient.ClaudeDesktop]: "Claude Desktop",
  [McpClient.VsCode]: "VS Code",
  [McpClient.Cursor]: "Cursor",
  [McpClient.ChatGpt]: "ChatGPT",
  [McpClient.CodexCli]: "Codex CLI",
  [McpClient.Windsurf]: "Windsurf",
};

// The file a client's setup goes in, where it has one.
export const MCP_CLIENT_CONFIG_FILES: Record<McpClient, string> = {
  [McpClient.ClaudeCode]: "",
  [McpClient.ClaudeDesktop]: "claude_desktop_config.json",
  [McpClient.VsCode]: ".vscode/mcp.json",
  [McpClient.Cursor]: "~/.cursor/mcp.json",
  [McpClient.ChatGpt]: "",
  [McpClient.CodexCli]: "",
  [McpClient.Windsurf]: "~/.codeium/windsurf/mcp_config.json",
};

// Stands for the key in a snippet; never a key itself.
export const MCP_API_KEY_PLACEHOLDER: string = "your-api-key-here";

export interface McpConnectSetupStep {
  /*
   * What to do, as a sentence template. Its slots are drawn by the page:
   * {{command}} the /mcp command, {{codexLogin}} the Codex CLI login command,
   * {{file}} the client's file, {{connectorsMenu}} and {{addConnector}}
   * Claude's menu, and {{chatgptAppsMenu}} and {{createApp}} ChatGPT's menu.
   */
  instruction: string;
  // The snippet to copy, if this setup has one.
  code?: { language: "bash" | "json"; text: string } | undefined;
}

/**
 * The setup of one client, for one way of signing in.
 */
export function getMcpConnectSetup(data: {
  client: McpClient;
  signIn: McpSignIn;
  mcpUrl: string;
  apiKey?: string | undefined;
}): McpConnectSetupStep {
  const { client, signIn, mcpUrl } = data;
  const withKey: boolean = signIn === McpSignIn.ApiKey;
  const keyValue: string = data.apiKey || MCP_API_KEY_PLACEHOLDER;

  switch (client) {
    case McpClient.ClaudeCode:
      return withKey
        ? {
            instruction: translationKey("Add the server with your API key:"),
            code: {
              language: "bash",
              text: `claude mcp add --transport http oneuptime ${mcpUrl} --header "x-api-key: ${keyValue}"`,
            },
          }
        : {
            instruction: translationKey(
              "Add the server, then run {{command}} inside Claude Code and choose OneUptime to sign in:",
            ),
            code: {
              language: "bash",
              text: `claude mcp add --transport http oneuptime ${mcpUrl}`,
            },
          };

    case McpClient.ClaudeDesktop:
      return withKey
        ? {
            instruction: translationKey("Add this to {{file}}:"),
            code: {
              language: "json",
              text: `{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "${mcpUrl}",
      "headers": {
        "x-api-key": "${keyValue}"
      }
    }
  }
}`,
            },
          }
        : {
            instruction: translationKey(
              "In Claude, open {{connectorsMenu}}, choose {{addConnector}} and enter the server URL above. Claude asks you to sign in to OneUptime the first time it needs your data.",
            ),
          };

    case McpClient.VsCode:
      /*
       * With a key, VS Code asks for it when the server starts (an input
       * with "password": true), so it is never kept in the file.
       */
      return withKey
        ? {
            instruction: translationKey(
              "Add this to {{file}}. VS Code asks for your API key when you start the server:",
            ),
            code: {
              language: "json",
              text: `{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "${mcpUrl}",
      "headers": {
        "x-api-key": "\${input:oneuptime-api-key}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "oneuptime-api-key",
      "description": "OneUptime API Key",
      "password": true
    }
  ]
}`,
            },
          }
        : {
            instruction: translationKey(
              "Add this to {{file}}. VS Code opens OneUptime for you to sign in when you start the server:",
            ),
            code: {
              language: "json",
              text: `{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "${mcpUrl}"
    }
  }
}`,
            },
          };

    case McpClient.Cursor:
      return withKey
        ? {
            instruction: translationKey("Add this to {{file}}:"),
            code: {
              language: "json",
              text: `{
  "mcpServers": {
    "oneuptime": {
      "url": "${mcpUrl}",
      "headers": {
        "x-api-key": "${keyValue}"
      }
    }
  }
}`,
            },
          }
        : {
            instruction: translationKey(
              "Add this to {{file}}. Cursor opens OneUptime for you to sign in:",
            ),
            code: {
              language: "json",
              text: `{
  "mcpServers": {
    "oneuptime": {
      "url": "${mcpUrl}"
    }
  }
}`,
            },
          };

    case McpClient.ChatGpt:
      return withKey
        ? {
            instruction: translationKey(
              "In ChatGPT, open {{chatgptAppsMenu}}, choose {{createApp}} and configure the server URL and header below:",
            ),
            code: {
              language: "json",
              text: `{
  "url": "${mcpUrl}",
  "headers": {
    "x-api-key": "${keyValue}"
  }
}`,
            },
          }
        : {
            instruction: translationKey(
              "In ChatGPT, open {{chatgptAppsMenu}}, choose {{createApp}} and enter the server URL above. ChatGPT asks you to sign in to OneUptime the first time it needs your data.",
            ),
          };

    case McpClient.CodexCli:
      return withKey
        ? {
            instruction: translationKey("Add the server with your API key:"),
            code: {
              language: "bash",
              text: `codex mcp add oneuptime --url ${mcpUrl} --header "x-api-key: ${keyValue}"`,
            },
          }
        : {
            instruction: translationKey(
              "Add the server, then run {{codexLogin}} to sign in with OneUptime:",
            ),
            code: {
              language: "bash",
              text: `codex mcp add oneuptime --url ${mcpUrl}`,
            },
          };

    case McpClient.Windsurf:
      return withKey
        ? {
            instruction: translationKey("Add this to {{file}}:"),
            code: {
              language: "json",
              text: `{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "${mcpUrl}",
      "headers": {
        "x-api-key": "${keyValue}"
      }
    }
  }
}`,
            },
          }
        : {
            instruction: translationKey(
              "Add this to {{file}}. Windsurf opens OneUptime for you to sign in:",
            ),
            code: {
              language: "json",
              text: `{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "${mcpUrl}"
    }
  }
}`,
            },
          };
  }
}
