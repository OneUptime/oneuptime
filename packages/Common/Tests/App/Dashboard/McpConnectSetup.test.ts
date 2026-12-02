import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  DEFAULT_MCP_TOOLSETS,
  MCP_API_KEY_PLACEHOLDER,
  MCP_CLIENTS,
  MCP_CLIENT_CONFIG_FILES,
  MCP_SIGN_IN_ANSWERS,
  MCP_SIGN_IN_COPY,
  MCP_SIGN_IN_TITLE,
  MCP_TOOLSET_OPTIONS,
  McpClient,
  McpConnectSetupStep,
  McpSignIn,
  buildMcpUrlWithToolsets,
  getEstimatedToolCountForToolsets,
  getMcpConnectSetup,
  toggleMcpToolset,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Mcp/McpConnectSetup";
import {
  MCP_API_KEY_NOTE,
  MCP_CHECK_HEALTH_LABEL,
  MCP_COPY_KEY_BUTTON,
  MCP_CREATE_API_KEY_BUTTON,
  MCP_CREATE_API_KEY_PROMPT,
  MCP_CREATE_KEY_SUBMIT,
  MCP_HEALTH_HEALTHY_LABEL,
  MCP_HEALTH_UNREACHABLE_LABEL,
  MCP_HIDE_KEY_BUTTON,
  MCP_KEY_ACCESS_LABEL,
  MCP_KEY_ACCESS_READ_ONLY_DESC,
  MCP_KEY_ACCESS_READ_WRITE_DESC,
  MCP_KEY_CREATED_NOTICE,
  MCP_KEY_MISSING_SECRET_ERROR,
  MCP_KEY_NAME_LABEL,
  MCP_KEY_NAME_REQUIRED_ERROR,
  MCP_KEY_NO_PROJECT_ERROR,
  MCP_KEY_ROLE_WARNING_TEMPLATE,
  MCP_SERVER_CARD_DESCRIPTION,
  MCP_SIGNED_IN_NOTE,
  MCP_TOOLSETS_DESCRIPTION,
  MCP_TOOLSETS_TITLE,
  MCP_TOOL_COUNT_TEMPLATE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Mcp/McpServerCard";
import { DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

/*
 * Project Settings > AI > MCP Server asks how a client signs in, then shows
 * one client's setup for that way (McpConnectSetup). Each setup's sentence
 * is a translation key whose {{slots}} the card draws - the /mcp command,
 * the client's file, Claude's menu - and each snippet is what the client
 * reads, with this instance's address in it.
 */

const MCP_URL: string = "https://oneuptime.example.com/mcp";

// The slots McpServerCard draws.
const DRAWN_SLOTS: ReadonlyArray<string> = [
  "command",
  "codexLogin",
  "file",
  "connectorsMenu",
  "addConnector",
  "chatgptAppsMenu",
  "createApp",
];

const LANGUAGES: ReadonlyArray<string> = [...DASHBOARD_LANGUAGES];

const LOCALES: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "Dashboard",
  "src",
  "Locales",
);

function locale(code: string): Record<string, string> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES, `${code}.json`), "utf8"),
  ) as Record<string, string>;
}

function slotsOf(sentence: string): Array<string> {
  return Array.from(sentence.matchAll(/\{\{(\w+)\}\}/g)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

type Case = [McpClient, McpSignIn];

const CASES: Array<Case> = MCP_CLIENTS.flatMap(
  (client: McpClient): Array<Case> => {
    return MCP_SIGN_IN_ANSWERS.map((signIn: McpSignIn): Case => {
      return [client, signIn];
    });
  },
);

function setupOf(client: McpClient, signIn: McpSignIn): McpConnectSetupStep {
  return getMcpConnectSetup({ client, signIn, mcpUrl: MCP_URL });
}

// Every sentence the card can show, and the ones that are not product names.
const SENTENCES: Array<string> = [
  MCP_SIGN_IN_TITLE,
  ...MCP_SIGN_IN_ANSWERS.flatMap((answer: McpSignIn): Array<string> => {
    return [
      MCP_SIGN_IN_COPY[answer].title,
      MCP_SIGN_IN_COPY[answer].description,
    ];
  }),
  ...CASES.map(([client, signIn]: Case): string => {
    return setupOf(client, signIn).instruction;
  }),
  MCP_SERVER_CARD_DESCRIPTION,
  MCP_SIGNED_IN_NOTE,
  MCP_API_KEY_NOTE,
  MCP_TOOLSETS_TITLE,
  MCP_TOOLSETS_DESCRIPTION,
  MCP_TOOL_COUNT_TEMPLATE,
  MCP_CHECK_HEALTH_LABEL,
  MCP_HEALTH_HEALTHY_LABEL,
  MCP_HEALTH_UNREACHABLE_LABEL,
  MCP_CREATE_API_KEY_BUTTON,
  MCP_CREATE_API_KEY_PROMPT,
  MCP_KEY_NAME_LABEL,
  MCP_KEY_ACCESS_LABEL,
  MCP_KEY_ACCESS_READ_ONLY_DESC,
  MCP_KEY_ACCESS_READ_WRITE_DESC,
  MCP_KEY_CREATED_NOTICE,
  MCP_KEY_NAME_REQUIRED_ERROR,
  MCP_KEY_NO_PROJECT_ERROR,
  MCP_KEY_MISSING_SECRET_ERROR,
  MCP_KEY_ROLE_WARNING_TEMPLATE,
  MCP_COPY_KEY_BUTTON,
  MCP_HIDE_KEY_BUTTON,
  MCP_CREATE_KEY_SUBMIT,
  "Server URL",
  "Your client",
  "Project Settings → Advanced → API Keys",
  "Connected MCP Clients",
];

describe("signing in", () => {
  test("is asked first, with OneUptime the first answer and an API key the second", () => {
    expect(MCP_SIGN_IN_ANSWERS).toEqual([
      McpSignIn.OneUptime,
      McpSignIn.ApiKey,
    ]);
  });
});

describe("a client's setup", () => {
  test.each(CASES)(
    "%s, %s: its sentence uses only the slots the card draws, and a file only where the client has one",
    (client: McpClient, signIn: McpSignIn) => {
      const slots: Array<string> = slotsOf(setupOf(client, signIn).instruction);

      for (const slot of slots) {
        expect(DRAWN_SLOTS).toContain(slot);
      }

      expect(slots.includes("file")).toBe(
        Boolean(MCP_CLIENT_CONFIG_FILES[client]) &&
          setupOf(client, signIn).code?.language === "json",
      );
      // The /mcp command is Claude Code's, and it signs in with it.
      expect(slots.includes("command")).toBe(
        client === McpClient.ClaudeCode && signIn === McpSignIn.OneUptime,
      );
    },
  );

  test.each(CASES)(
    "%s, %s: a JSON snippet is JSON, and every snippet names this instance's address",
    (client: McpClient, signIn: McpSignIn) => {
      const code: McpConnectSetupStep["code"] = setupOf(client, signIn).code;

      if (!code) {
        // Only Claude Desktop and ChatGPT OAuth connector menus have nothing to copy.
        expect([McpClient.ClaudeDesktop, McpClient.ChatGpt]).toContain(client);
        expect(signIn).toBe(McpSignIn.OneUptime);
        return;
      }

      expect(code.text).toContain(MCP_URL);

      if (code.language === "json") {
        expect(() => {
          return JSON.parse(code.text);
        }).not.toThrow();
      }
    },
  );

  test.each(MCP_CLIENTS)(
    "%s: signing in carries no key; an API key is sent in x-api-key",
    (client: McpClient) => {
      const signedIn: string =
        setupOf(client, McpSignIn.OneUptime).code?.text || "";
      const withKey: string =
        setupOf(client, McpSignIn.ApiKey).code?.text || "";

      expect(signedIn).not.toMatch(/x-api-key|header/i);
      expect(withKey).toContain("x-api-key");
    },
  );

  test("VS Code asks for the key when the server starts, so the file never holds it", () => {
    const vsCode: Record<string, unknown> = JSON.parse(
      setupOf(McpClient.VsCode, McpSignIn.ApiKey).code!.text,
    ) as Record<string, unknown>;

    expect(JSON.stringify(vsCode)).not.toContain(MCP_API_KEY_PLACEHOLDER);
    expect(vsCode["inputs"]).toEqual([
      {
        type: "promptString",
        id: "oneuptime-api-key",
        description: "OneUptime API Key",
        password: true,
      },
    ]);
  });

  test("Cursor reads mcpServers, VS Code servers: each has its own setup", () => {
    for (const signIn of MCP_SIGN_IN_ANSWERS) {
      const cursor: Record<string, unknown> = JSON.parse(
        setupOf(McpClient.Cursor, signIn).code!.text,
      ) as Record<string, unknown>;
      const vsCode: Record<string, unknown> = JSON.parse(
        setupOf(McpClient.VsCode, signIn).code!.text,
      ) as Record<string, unknown>;

      expect(Object.keys(cursor)).toEqual(["mcpServers"]);
      expect(Object.keys(vsCode)[0]).toBe("servers");
    }
  });

  test("Windsurf uses mcpServers with serverUrl and ChatGPT / Codex CLI include the MCP URL", () => {
    const windsurf: Record<
      string,
      Record<string, Record<string, unknown>>
    > = JSON.parse(
      setupOf(McpClient.Windsurf, McpSignIn.OneUptime).code!.text,
    ) as Record<string, Record<string, Record<string, unknown>>>;
    expect(windsurf["mcpServers"]!["oneuptime"]!["serverUrl"]).toBe(MCP_URL);

    expect(
      setupOf(McpClient.CodexCli, McpSignIn.OneUptime).code!.text,
    ).toContain(`codex mcp add oneuptime --url ${MCP_URL}`);

    const chatGptKey: Record<string, unknown> = JSON.parse(
      setupOf(McpClient.ChatGpt, McpSignIn.ApiKey).code!.text,
    ) as Record<string, unknown>;
    expect(chatGptKey["url"]).toBe(MCP_URL);
  });

  test("injects a one-time API key override into snippets that hold a key", () => {
    const secret: string = "ou-test-secret-key-123";
    for (const client of [
      McpClient.ClaudeCode,
      McpClient.ClaudeDesktop,
      McpClient.Cursor,
      McpClient.ChatGpt,
      McpClient.CodexCli,
      McpClient.Windsurf,
    ]) {
      const snippet: string = getMcpConnectSetup({
        client,
        signIn: McpSignIn.ApiKey,
        mcpUrl: MCP_URL,
        apiKey: secret,
      }).code!.text;
      expect(snippet).toContain(secret);
      expect(snippet).not.toContain(MCP_API_KEY_PLACEHOLDER);
    }
  });
});

describe("toolset URL builder and toggles", () => {
  test("keeps base URL clean for default core toolset and appends ?toolsets= for custom selections", () => {
    expect(buildMcpUrlWithToolsets(MCP_URL, DEFAULT_MCP_TOOLSETS)).toBe(
      MCP_URL,
    );
    expect(buildMcpUrlWithToolsets(MCP_URL, ["core", "security"])).toBe(
      `${MCP_URL}?toolsets=core,security`,
    );
    expect(buildMcpUrlWithToolsets(MCP_URL, ["all"])).toBe(
      `${MCP_URL}?toolsets=all`,
    );
  });

  test("toggles domain chips, handles exclusive 'all', and never leaves selection empty", () => {
    expect(toggleMcpToolset(["core"], "security")).toEqual([
      "core",
      "security",
    ]);
    expect(toggleMcpToolset(["core", "security"], "core")).toEqual([
      "security",
    ]);
    expect(toggleMcpToolset(["security"], "security")).toEqual(["core"]);
    expect(toggleMcpToolset(["core", "security"], "all")).toEqual(["all"]);
    expect(toggleMcpToolset(["all"], "incidents")).toEqual(["incidents"]);
    expect(toggleMcpToolset(["all"], "all")).toEqual(["core"]);
  });

  test("estimates tool counts cleanly for core, combinations, and all", () => {
    expect(MCP_TOOLSET_OPTIONS.length).toBeGreaterThanOrEqual(15);
    expect(getEstimatedToolCountForToolsets(["core"])).toBeLessThanOrEqual(60);
    expect(
      getEstimatedToolCountForToolsets(["core", "security"]),
    ).toBeGreaterThan(getEstimatedToolCountForToolsets(["core"]));
    expect(getEstimatedToolCountForToolsets(["all"])).toBeGreaterThan(300);
  });
});

describe("the card's words", () => {
  const english: Record<string, string> = locale("en");

  test.each(SENTENCES)("%s is a key", (sentence: string) => {
    expect(english[sentence]).toBe(sentence);
  });

  test.each(LANGUAGES)(
    "%s: every sentence is translated, with its slots kept",
    (language: string) => {
      const translated: Record<string, string> = locale(language);
      const untranslated: Array<string> = [];

      for (const sentence of SENTENCES) {
        const value: string | undefined = translated[sentence];

        expect({ sentence, has: typeof value }).toEqual({
          sentence,
          has: "string",
        });
        expect({ sentence, slots: slotsOf(value!).sort() }).toEqual({
          sentence,
          slots: slotsOf(sentence).sort(),
        });

        // A product's name reads the same in every language.
        if (value === sentence && sentence !== "OneUptime") {
          untranslated.push(sentence);
        }
      }

      expect(untranslated).toEqual([]);
    },
  );
});
