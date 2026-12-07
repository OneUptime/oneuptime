/*
 * THE CODING AGENT PLUGIN IS ONE THE DIRECTORIES TAKE, AND ITS SKILLS SAY WHAT
 * THE PRODUCT DOES.
 *
 * Scripts/MCP/BuildCodingAgentPlugin.js builds the folder OneUptime publishes
 * for Cursor's Marketplace, the Claude directory and Antigravity's Marketplace
 * from CodingAgentPlugin/ and the ChatGPT package's listing. The directories
 * refuse a plugin only once it is submitted, and a skill that names a tool the
 * server does not have fails only in front of someone. These run the build and
 * hold what it writes:
 *
 * - plugin.json and mcp.json to the Agent Plugins 1.0.0 schemas (copied in
 *   AgentPlugins/), which Cursor's checklist asks of a root manifest;
 * - .cursor-plugin/plugin.json and .claude-plugin/plugin.json to the fields
 *   each client documents, and the folder to the Claude directory's automated
 *   checks (claude.com/docs/plugins/pre-submission-checklist);
 * - .antigravity-plugin/plugin.json to Antigravity's schema (copied in
 *   Antigravity/) and to what its Marketplace asks of a listing, and its logo
 *   and mcp_config.json to antigravity.google/docs/build-plugins;
 * - every skill to the Agent Skills format, every tool one names to those the
 *   server lists at the plugin's address (an agent calls only tools it is
 *   shown), every JSON example in one to the server, and what one says about
 *   OneUptime to the code it describes.
 */

import { afterAll, describe, expect, jest, test } from "@jest/globals";

jest.mock("../Utils/MCPLogger");

import Ajv2020, { ValidateFunction } from "ajv/dist/2020";
import { execFileSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import {
  CALL_READ_TOOL_NAME,
  resolveReadToolCall,
} from "../Tools/CallReadTool";
import { isClosedLoopTool } from "../Tools/ClosedLoopTools";
import { getFilterProblem } from "../Tools/FilterCheck";
import { handleHelperTool, isHelperTool } from "../Tools/HelperTools";
import {
  generatePublicStatusPageTools,
  isPublicStatusPageTool,
} from "../Tools/PublicStatusPageTools";
import { generateAllTools } from "../Tools/ToolGenerator";
import { resolveRequestTools } from "../Tools/Toolsets";
import { isWorkflowTool } from "../Tools/WorkflowTools";
import RequestGate, { McpToolAccess } from "../OAuth/RequestGate";
import { JSONSchemaProperty, McpToolInfo } from "../Types/McpTypes";
import ApiKey from "Common/Models/DatabaseModels/ApiKey";
import McpOAuthGrant from "Common/Models/DatabaseModels/McpOAuthGrant";
import {
  parseGetPullRequestVerdictInput,
  parseWatchPullRequestInput,
  resolveExternalWatchPlan,
} from "Common/Server/Utils/AI/CodeFix/ExternalPullRequestWatch";
import {
  AGENT_WEBHOOK_DELIVERY_HEADER,
  AGENT_WEBHOOK_EVENT_HEADER,
  AGENT_WEBHOOK_SIGNATURE_HEADER,
  AGENT_WEBHOOK_TIMESTAMP_HEADER,
} from "Common/Server/Utils/Mcp/McpEventBroadcaster";
import AIInsightHumanVerdict from "Common/Types/AI/AIInsightHumanVerdict";
import AIInsightType from "Common/Types/AI/AIInsightType";
import { AiOutcomesPart } from "Common/Types/AI/AiOutcomes";
import {
  ExternalPullRequestCheckType,
  LogPatternFixKind,
  MetricHealthFixKind,
  TelemetryFixSignal,
} from "Common/Types/AI/FixProductionBaseline";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import { JSONObject, JSONValue, ObjectType } from "Common/Types/JSON";
import LogSeverity from "Common/Types/Log/LogSeverity";
import { MCP_CLOSED_LOOP_EVENT_TYPES } from "Common/Types/Mcp/McpClosedLoopEvent";
import { CheckOn, FilterType } from "Common/Types/Monitor/CriteriaFilter";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import SloStatus from "Common/Types/ServiceLevelObjective/SloStatus";
import { getOpenTelemetryGuidesIndexUrl } from "Common/Types/Telemetry/OpenTelemetryGuides";
import { DatabaseBaseModelType } from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import {
  CLI_FIELDS_SUBCOMMAND,
  CliFieldFlag,
  CliOperation,
  getCliFieldFlags,
} from "Common/Utils/DeveloperDocs/CliCommands";
import {
  CliResource,
  getCliDatabaseModelType,
  getCliResource,
  getCliResources,
} from "Common/Utils/DeveloperDocs/CliResources";
import { ChangeEventType } from "Common/Utils/Telemetry/ChangeEventFields";

interface Skill {
  directory: string;
  frontmatter: JSONObject;
  text: string;
}

interface ToolExample {
  tool: string;
  args: JSONObject;
}

const MCP_DIRECTORY: string = path.resolve(__dirname, "..");
const PACKAGES_DIRECTORY: string = path.resolve(MCP_DIRECTORY, "../../..");
const REPO_ROOT: string = path.resolve(PACKAGES_DIRECTORY, "..");
const CHATGPT_DIRECTORY: string = path.join(MCP_DIRECTORY, "ChatGPTPlugin");
const SCHEMA_DIRECTORY: string = path.join(__dirname, "AgentPlugins");
const ANTIGRAVITY_SCHEMA_DIRECTORY: string = path.join(
  __dirname,
  "Antigravity",
);
const CLI_DIRECTORY: string = path.join(PACKAGES_DIRECTORY, "CLI");
const BRAND_ICON: string = path.join(
  PACKAGES_DIRECTORY,
  "Common/Server/Static/Brand/favicons/oneuptime-up-v1.svg",
);
const OPEN_TELEMETRY_GUIDES: string = path.join(
  PACKAGES_DIRECTORY,
  "Home/Utils/Integrations/OpenTelemetry/GuideShared.ts",
);

/*
 * js-yaml from Common/node_modules, as the Docs tests load it and for the same
 * reason: Common declares js-yaml 4, App declares no YAML parser. Its `load`
 * uses the safe schema, and a skill's front matter is YAML.
 */
interface JsYamlModule {
  load: (text: string) => unknown;
}

/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
const YAML: JsYamlModule = require(
  path.join(PACKAGES_DIRECTORY, "Common", "node_modules", "js-yaml"),
);
/* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

const TEMPORARY_DIRECTORY: string = fs.mkdtempSync(
  path.join(os.tmpdir(), "coding-agent-plugin-"),
);
const PLUGIN_DIRECTORY: string = path.join(TEMPORARY_DIRECTORY, "oneuptime");

execFileSync(
  process.execPath,
  [
    path.join(REPO_ROOT, "Scripts/MCP/BuildCodingAgentPlugin.js"),
    PLUGIN_DIRECTORY,
  ],
  { stdio: "pipe" },
);

afterAll(() => {
  fs.rmSync(TEMPORARY_DIRECTORY, { recursive: true, force: true });
});

const PLAN_REQUIREMENT: string =
  "On OneUptime Cloud, connecting an MCP client and using API keys need the Growth plan or higher.";
const NO_CREDENTIAL_NEEDED: string =
  "The public status page tools need no credential.";

/*
 * What a tool is called: a verb the server's tools start with, then the rest
 * of a snake_case name - Ask AI's setup tools' set_up_, publish_, who_ and
 * invite_ among them (#7241, #10041), plus the SRE intelligence and
 * closed-loop tool verbs (#13201, #13202, #13203, #13205).
 */
const TOOL_NAME_PATTERN: RegExp =
  /\b(?:acknowledge|add|apply|baseline|compare|confirm|count|create|delete|draft|find|fix|get|invite|judge|list|log|lookup|oneuptime|publish|query|read|recent|record|resolve|respond|save|scrub|search|set|start|top|trigger|update|watch|who)_[a-z][a-z_]*\b/g;

// Placeholder for an ObjectID in skill examples ("<service id>", "<pull request id>").
const ID_PLACEHOLDER_PATTERN: RegExp = /<[a-z ]+ id>/g;

const CORE_SKILL_NAMES: ReadonlyArray<string> = [
  "add-opentelemetry",
  "investigate-incident",
  "set-up-monitoring",
  "use-oneuptime-cli",
];

const CLOSED_LOOP_SKILL_NAMES: ReadonlyArray<string> = [
  "fix-production-exception",
  "optimize-hot-code-from-profile",
  "triage-deploy-regression",
  "verify-pr-in-production",
];

const EXPECTED_SKILL_NAMES: ReadonlyArray<string> = [
  ...CORE_SKILL_NAMES,
  ...CLOSED_LOOP_SKILL_NAMES,
].sort();

// A JSON example of a call: its info string names the tool after the language.
const TOOL_EXAMPLE_PATTERN: RegExp = /```json ([a-z_]+)\n([\s\S]*?)\n```/g;

const FRONTMATTER_PATTERN: RegExp = /^---\n([\s\S]*?)\n---\n/;

const CHATGPT_MENTION_PATTERN: RegExp = /ChatGPT|OpenAI|com\.openai/;

// Names Windows or macOS refuse, which stop the Claude directory's validation.
const REFUSED_FILE_NAME_PATTERN: RegExp = /[:*?"<>|]|[. ]$/;

const PUBLISHED_FILE_PATTERN: RegExp =
  /\.(?:json|md|png|svg)$|\/?(?:LICENSE|NOTICE)$/;

// What an image shown on someone else's page must not do: run or fetch.
const ACTIVE_SVG_PATTERN: RegExp =
  /<script|<foreignObject|<image|\shref=|\son[a-z]+=|url\(|@import/i;

// An SVG document's opening tag, and each attribute in it.
const SVG_ROOT_PATTERN: RegExp = /^<svg [^>]*>/;
const SVG_ATTRIBUTE_PATTERN: RegExp = / ([A-Za-z]+)="([^"]*)"/g;

// The package launchers the Claude directory holds or blocks.
const LAUNCHER_PATTERN: RegExp =
  /\b(?:npx|bunx|uvx|pnpm dlx|yarn dlx|pipx run)\b/;

const PACKAGE_SOURCE_PATTERN: RegExp =
  /(?:^|\/)(?:\.npmrc|bunfig\.toml|uv\.toml|package\.json)$/;

// An API key, a MCP OAuth secret, or a real UUID where a placeholder belongs.
const CREDENTIAL_PATTERN: RegExp =
  /\bsk-[A-Za-z0-9]{8,}|\boumcp_[a-z]{2}_|[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-/;

const STATUS_PAGE_RESOURCE_TOOL_PATTERN: RegExp =
  /status_page_(?:resource|group|monitor)/;

const INGESTION_KEY_TOOL_PATTERN: RegExp = /ingestion_key/;

function readText(...segments: Array<string>): string {
  return fs.readFileSync(path.join(...segments), "utf8");
}

function readJson(...segments: Array<string>): JSONObject {
  return JSON.parse(readText(...segments)) as JSONObject;
}

function pluginFile(relativePath: string): string {
  return path.join(PLUGIN_DIRECTORY, relativePath);
}

// Every file under a directory, as a path from it, dotfiles included.
function filesUnder(
  directory: string,
  from: string = directory,
): Array<string> {
  return fs
    .readdirSync(directory, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const full: string = path.join(directory, entry.name);

      return entry.isDirectory()
        ? filesUnder(full, from)
        : [path.relative(from, full).split(path.sep).join("/")];
    });
}

function schemaValidator(
  file: string,
  directory: string = SCHEMA_DIRECTORY,
): ValidateFunction {
  return new Ajv2020({ strict: false, allErrors: true }).compile(
    readJson(directory, file),
  );
}

// The opening tag of an SVG document, and the sizes it gives.
function svgRoot(svg: string): {
  tag: string;
  width: number;
  height: number;
  viewBox: Array<number>;
} {
  const tag: string = SVG_ROOT_PATTERN.exec(svg)?.[0] || "";
  const attributes: Record<string, string> = {};

  for (const match of tag.matchAll(SVG_ATTRIBUTE_PATTERN)) {
    attributes[match[1]!] = match[2]!;
  }

  return {
    tag,
    width: Number(attributes["width"]),
    height: Number(attributes["height"]),
    viewBox: (attributes["viewBox"] || "").split(" ").map(Number),
  };
}

function schemaErrors(validate: ValidateFunction, value: unknown): unknown {
  validate(value);

  return validate.errors || [];
}

function readSkill(directory: string): Skill {
  const text: string = readText(
    PLUGIN_DIRECTORY,
    "skills",
    directory,
    "SKILL.md",
  );
  const match: RegExpExecArray | null = FRONTMATTER_PATTERN.exec(text);

  if (!match) {
    throw new Error(`${directory}/SKILL.md opens with no front matter`);
  }

  return {
    directory,
    frontmatter: YAML.load(match[1]!) as JSONObject,
    text,
  };
}

function toolExamplesIn(text: string): Array<ToolExample> {
  return [...text.matchAll(TOOL_EXAMPLE_PATTERN)].map(
    (match: RegExpMatchArray): ToolExample => {
      return {
        tool: match[1]!,
        args: JSON.parse(match[2]!) as JSONObject,
      };
    },
  );
}

const PLUGIN_MANIFEST: JSONObject = readJson(PLUGIN_DIRECTORY, "plugin.json");
const CURSOR_MANIFEST: JSONObject = readJson(
  PLUGIN_DIRECTORY,
  ".cursor-plugin/plugin.json",
);
const CLAUDE_MANIFEST: JSONObject = readJson(
  PLUGIN_DIRECTORY,
  ".claude-plugin/plugin.json",
);
const ANTIGRAVITY_MANIFEST: JSONObject = readJson(
  PLUGIN_DIRECTORY,
  ".antigravity-plugin/plugin.json",
);
const AGENT_PLUGINS_MCP: JSONObject = readJson(PLUGIN_DIRECTORY, "mcp.json");
const CLAUDE_MCP: JSONObject = readJson(PLUGIN_DIRECTORY, ".mcp.json");
const ANTIGRAVITY_MCP: JSONObject = readJson(
  PLUGIN_DIRECTORY,
  "mcp_config.json",
);
const README: string = readText(PLUGIN_DIRECTORY, "README.md");

const CHATGPT_MANIFEST: JSONObject = readJson(CHATGPT_DIRECTORY, "plugin.json");
const CHATGPT_LISTING: JSONObject = (
  (CHATGPT_MANIFEST["extensions"] as JSONObject)["com.openai"] as JSONObject
)["interface"] as JSONObject;

const REGISTRY_URL: string = (
  readJson(MCP_DIRECTORY, "server.json")["remotes"] as Array<JSONObject>
)[0]!["url"] as string;

const SKILLS: Array<Skill> = fs
  .readdirSync(pluginFile("skills"))
  .sort()
  .map(readSkill);

function skillNamed(name: string): Skill {
  const skill: Skill | undefined = SKILLS.find((candidate: Skill): boolean => {
    return candidate.directory === name;
  });

  if (!skill) {
    throw new Error(`There is no ${name} skill`);
  }

  return skill;
}

const TOOLS: Map<string, McpToolInfo> = new Map(
  generateAllTools().map((tool: McpToolInfo): [string, McpToolInfo] => {
    return [tool.name, tool];
  }),
);

/*
 * The tools the server shows a client at the plugin's address, read as the
 * route reads them: with no ?toolsets=, its curated core profile, not every
 * tool it has. A skill that names any other tool sends the agent to one it
 * cannot call.
 */
const REGISTRY_TOOLSETS: string | null = new URL(REGISTRY_URL).searchParams.get(
  "toolsets",
);
const DEFAULT_RESOLVED_TOOLS: ReturnType<typeof resolveRequestTools> =
  resolveRequestTools(
    [...TOOLS.values()],
    REGISTRY_TOOLSETS === null ? undefined : REGISTRY_TOOLSETS,
  );
const LISTED_TOOLS: Set<string> = new Set(
  DEFAULT_RESOLVED_TOOLS.listedTools.map((tool: McpToolInfo): string => {
    return tool.name;
  }),
);
const CALLABLE_TOOLS: Set<string> = new Set(
  DEFAULT_RESOLVED_TOOLS.callableTools.map((tool: McpToolInfo): string => {
    return tool.name;
  }),
);
const CLOSED_LOOP_LISTED_TOOLS: Set<string> = new Set(
  resolveRequestTools(
    [...TOOLS.values()],
    "core,sre,closed-loop",
  ).listedTools.map((tool: McpToolInfo): string => {
    return tool.name;
  }),
);

function replaceIdPlaceholders(args: JSONObject): JSONObject {
  const ids: Map<string, string> = new Map();
  const replaced: string = JSON.stringify(args).replace(
    ID_PLACEHOLDER_PATTERN,
    (placeholder: string): string => {
      if (!ids.has(placeholder)) {
        ids.set(placeholder, ObjectID.generate().toString());
      }

      return ids.get(placeholder)!;
    },
  );

  return JSON.parse(replaced) as JSONObject;
}

function assertArgsMatchToolSchema(
  toolName: string,
  args: JSONObject,
): McpToolInfo {
  const tool: McpToolInfo | undefined = TOOLS.get(toolName);

  expect([toolName, Boolean(tool)]).toEqual([toolName, true]);

  const properties: Record<string, JSONSchemaProperty> = (tool!.inputSchema
    .properties || {}) as Record<string, JSONSchemaProperty>;

  expect([
    toolName,
    Object.keys(args).filter((key: string): boolean => {
      return !(key in properties);
    }),
  ]).toEqual([toolName, []]);

  for (const required of tool!.inputSchema.required || []) {
    expect([toolName, required in args]).toEqual([toolName, true]);
  }

  for (const [key, value] of Object.entries(args)) {
    const schema: JSONSchemaProperty | undefined = properties[key];

    if (schema?.enum) {
      expect([toolName, key, schema.enum.includes(value as never)]).toEqual([
        toolName,
        key,
        true,
      ]);
    }

    if (Array.isArray(value) && schema?.items?.enum) {
      for (const item of value) {
        expect([
          toolName,
          key,
          schema.items.enum.includes(item as never),
        ]).toEqual([toolName, key, true]);
      }
    }
  }

  return tool!;
}

function assertToolHasProperties(
  toolName: string,
  propertyNames: ReadonlyArray<string>,
): void {
  const tool: McpToolInfo | undefined = TOOLS.get(toolName);

  expect([toolName, Boolean(tool)]).toEqual([toolName, true]);

  const properties: Record<string, JSONSchemaProperty> = (tool!.inputSchema
    .properties || {}) as Record<string, JSONSchemaProperty>;

  expect([
    toolName,
    propertyNames.filter((prop: string): boolean => {
      return !(prop in properties);
    }),
  ]).toEqual([toolName, []]);
}

function assertStepsAppearInOrder(
  skill: Skill,
  markers: ReadonlyArray<string>,
): void {
  // Check the workflow body after "## Before you start" so the toolset summary does not skew order.
  const loopHeading: number = skill.text.indexOf("## The closed loop");
  const numberedHeading: number = skill.text.indexOf("## 1.");
  const startOffset: number =
    loopHeading !== -1
      ? loopHeading
      : numberedHeading !== -1
        ? numberedHeading
        : 0;
  const body: string = skill.text.slice(startOffset);

  const places: Array<number> = markers.map((marker: string): number => {
    const codeFenceIndex: number = body.indexOf(`json ${marker}`);
    const backtickIndex: number = body.indexOf(`\`${marker}\``);
    const plainIndex: number = body.indexOf(marker);

    if (codeFenceIndex !== -1) {
      return codeFenceIndex;
    }

    if (backtickIndex !== -1) {
      return backtickIndex;
    }

    return plainIndex;
  });

  expect(places).not.toContain(-1);
  expect(places).toEqual(
    [...places].sort((a: number, b: number): number => {
      return a - b;
    }),
  );
}

// What oneuptime_describe_resource says a resource's fields can do.
type DescribedFields = Record<
  string,
  { filter?: true; sort?: true } | undefined
>;

// The tools of resources, which oneuptime_describe_resource describes.
const RESOURCE_TOOLS: Array<McpToolInfo> = [...TOOLS.values()].filter(
  (tool: McpToolInfo): boolean => {
    return (
      !isHelperTool(tool.name) &&
      !isPublicStatusPageTool(tool.name) &&
      !isWorkflowTool(tool.name)
    );
  },
);

// The fields of a tool's resource, as an agent reads them before a call.
function describedFieldsOf(toolName: string): DescribedFields {
  const description: { success?: boolean; fields?: DescribedFields } =
    JSON.parse(
      handleHelperTool(
        "oneuptime_describe_resource",
        { resource: toolName },
        RESOURCE_TOOLS,
      ),
    ) as { success?: boolean; fields?: DescribedFields };

  expect([toolName, description.success]).toEqual([toolName, true]);

  return description.fields || {};
}

describe("the coding agent plugin", () => {
  describe("as an Agent Plugin, which is what Cursor's Marketplace loads", () => {
    test("plugin.json meets the published manifest schema", () => {
      expect(
        schemaErrors(schemaValidator("plugin.schema.json"), PLUGIN_MANIFEST),
      ).toEqual([]);
    });

    test("mcp.json meets the published MCP schema", () => {
      expect(
        schemaErrors(schemaValidator("mcp.schema.json"), AGENT_PLUGINS_MCP),
      ).toEqual([]);
    });

    test("the schema check is not vacuous: the ChatGPT package's server entry fails it", () => {
      expect(
        schemaErrors(
          schemaValidator("mcp.schema.json"),
          readJson(CHATGPT_DIRECTORY, "mcp.json"),
        ),
      ).not.toEqual([]);
    });

    test("mcp.json is a plain server entry: no sign-in extension, and no headers", () => {
      expect(AGENT_PLUGINS_MCP["mcpServers"]).toEqual({
        oneuptime: { type: "streamable-http", url: REGISTRY_URL },
      });
    });

    test("both files target the same Agent Plugins version, or a client disables MCP", () => {
      const versionOf: (file: JSONObject) => string = (
        file: JSONObject,
      ): string => {
        return (file["$schema"] as string).split("/").slice(0, -1).join("/");
      };

      expect(versionOf(AGENT_PLUGINS_MCP)).toBe(versionOf(PLUGIN_MANIFEST));
    });
  });

  describe("as a Cursor Plugin", () => {
    const documentedFields: Array<string> = [
      "name",
      "displayName",
      "description",
      "version",
      "author",
      "homepage",
      "repository",
      "license",
      "keywords",
      "logo",
      "mcpServers",
    ];

    test("has only the fields Cursor documents, with a name it accepts", () => {
      expect(
        Object.keys(CURSOR_MANIFEST).filter((key: string): boolean => {
          return !documentedFields.includes(key);
        }),
      ).toEqual([]);
      expect(CURSOR_MANIFEST["name"]).toMatch(/^[a-z0-9]+(?:-[a-z0-9]+)*$/);
      expect(
        Object.keys(CURSOR_MANIFEST["author"] as JSONObject).sort(),
      ).toEqual(["email", "name"]);
    });

    test("names a logo it holds, by a relative path", () => {
      const logo: string = CURSOR_MANIFEST["logo"] as string;

      expect(logo).toBe("assets/logo.png");
      expect(fs.existsSync(pluginFile(logo))).toBe(true);
    });

    test("points at the plain server entry, in a file the plugin holds", () => {
      const file: string = CURSOR_MANIFEST["mcpServers"] as string;

      expect(file).toBe("./.mcp.json");
      expect(fs.existsSync(pluginFile(file))).toBe(true);
    });
  });

  describe("as a Claude plugin", () => {
    test("has a name the directory takes", () => {
      const name: string = CLAUDE_MANIFEST["name"] as string;

      expect(name).toMatch(/^[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?$/);
      expect([
        "claude",
        "anthropic",
        "official",
        "plugin",
        "mcp",
        "test",
      ]).not.toContain(name);
      expect(name).not.toMatch(
        /^(?:claude-|anthropic-|anthropics-|cc-plugin-)/,
      );
    });

    test("sets the fields the directory warns about, and its listing fields", () => {
      for (const field of ["description", "author", "version"]) {
        expect([field, Boolean(CLAUDE_MANIFEST[field])]).toEqual([field, true]);
      }

      for (const field of [
        "documentationUrl",
        "supportUrl",
        "privacyPolicyUrl",
        "termsOfServiceUrl",
      ]) {
        const url: URL = new URL(CLAUDE_MANIFEST[field] as string);

        expect([field, url.protocol]).toEqual([field, "https:"]);
      }

      expect(CLAUDE_MANIFEST["icon"]).toBe("./assets/logo.png");
      expect(fs.existsSync(pluginFile("assets/logo.png"))).toBe(true);
    });

    test("keeps nothing but the manifest in .claude-plugin", () => {
      expect(fs.readdirSync(pluginFile(".claude-plugin"))).toEqual([
        "plugin.json",
      ]);
    });

    test(".mcp.json gives the same server the type and address the directory requires", () => {
      expect(CLAUDE_MCP).toEqual({
        mcpServers: { oneuptime: { type: "http", url: REGISTRY_URL } },
      });
      expect(new URL(REGISTRY_URL).protocol).toBe("https:");
    });
  });

  describe("as an Antigravity plugin", () => {
    const validate: ValidateFunction = schemaValidator(
      "plugin.schema.json",
      ANTIGRAVITY_SCHEMA_DIRECTORY,
    );

    test(".antigravity-plugin/plugin.json meets Antigravity's published schema", () => {
      expect(schemaErrors(validate, ANTIGRAVITY_MANIFEST)).toEqual([]);
    });

    test("the schema check is not vacuous: the Claude manifest's own fields fail it", () => {
      expect(schemaErrors(validate, CLAUDE_MANIFEST)).not.toEqual([]);
    });

    test("sets every field the Marketplace requires, with a name and a display name it takes", () => {
      for (const field of [
        "name",
        "displayName",
        "description",
        "version",
        "logo",
        "suggestedPrompts",
        "author",
      ]) {
        expect([field, Boolean(ANTIGRAVITY_MANIFEST[field])]).toEqual([
          field,
          true,
        ]);
      }

      expect(ANTIGRAVITY_MANIFEST["name"]).toMatch(
        /^[a-z0-9]+(?:-[a-z0-9]+)*$/,
      );
      expect(ANTIGRAVITY_MANIFEST["displayName"]).toBe(
        CHATGPT_LISTING["displayName"],
      );
      expect(ANTIGRAVITY_MANIFEST["displayName"]).not.toMatch(
        /^(?:Antigravity|Gemini|Claude|Cursor)|(?:Plugin|MCP)$/i,
      );
    });

    test("describes itself in 120 to 160 characters: the ChatGPT listing's sentence, naming no client", () => {
      const description: string = ANTIGRAVITY_MANIFEST["description"] as string;

      expect(description.length).toBeGreaterThanOrEqual(120);
      expect(description.length).toBeLessThanOrEqual(160);
      expect(description).toBe(
        (CHATGPT_MANIFEST["description"] as string).replace(
          " from ChatGPT",
          "",
        ),
      );
    });

    test("offers the ChatGPT listing's starter prompts, which Antigravity shows as chips", () => {
      expect(ANTIGRAVITY_MANIFEST["suggestedPrompts"]).toEqual(
        CHATGPT_LISTING["defaultPrompt"],
      );
    });

    test("names its author, home page and repository by https addresses, and searches by lowercase keywords", () => {
      const author: JSONObject = ANTIGRAVITY_MANIFEST["author"] as JSONObject;
      const chatGptAuthor: JSONObject = CHATGPT_MANIFEST[
        "author"
      ] as JSONObject;

      expect(author).toEqual({
        name: chatGptAuthor["name"],
        url: chatGptAuthor["url"],
      });

      for (const url of [
        author["url"],
        ANTIGRAVITY_MANIFEST["homepage"],
        ANTIGRAVITY_MANIFEST["repository"],
      ] as Array<string>) {
        expect([url, new URL(url).protocol]).toEqual([url, "https:"]);
      }

      for (const keyword of ANTIGRAVITY_MANIFEST["keywords"] as Array<string>) {
        expect(keyword).toBe(keyword.toLowerCase());
      }
    });

    test("keeps nothing but the manifest in .antigravity-plugin", () => {
      expect(fs.readdirSync(pluginFile(".antigravity-plugin"))).toEqual([
        "plugin.json",
      ]);
    });

    test("mcp_config.json gives the same server by its address alone: Antigravity signs in from the server's OAuth metadata", () => {
      expect(ANTIGRAVITY_MCP).toEqual({
        mcpServers: { oneuptime: { serverUrl: REGISTRY_URL } },
      });
    });

    test("shows OneUptime's own icon, a square of 512 px with a tenth of it transparent on every side", () => {
      const logo: string = ANTIGRAVITY_MANIFEST["logo"] as string;

      expect(logo).toBe("assets/antigravity-logo.svg");

      const svg: string = readText(PLUGIN_DIRECTORY, logo);
      const icon: string = readText(BRAND_ICON);
      const root: ReturnType<typeof svgRoot> = svgRoot(svg);
      const iconRoot: ReturnType<typeof svgRoot> = svgRoot(icon);

      // The icon itself, byte for byte: only its opening tag differs.
      expect(svg.slice(root.tag.length)).toBe(icon.slice(iconRoot.tag.length));

      expect(root.width).toBe(512);
      expect(root.height).toBe(512);

      /*
       * The icon draws a rounded square that fills its own view, so the
       * wider view leaves the rest transparent: a margin of a tenth of the
       * logo on every side.
       */
      const side: number = iconRoot.viewBox[2]!;
      const margin: number = -root.viewBox[0]!;

      expect(iconRoot.viewBox).toEqual([0, 0, side, side]);
      expect(icon).toContain(`<rect width="${side}" height="${side}" rx=`);
      expect(root.viewBox).toEqual([
        -margin,
        -margin,
        side + 2 * margin,
        side + 2 * margin,
      ]);
      expect(margin / (side + 2 * margin)).toBeCloseTo(0.1, 10);
    });

    test("is an image that neither runs anything nor fetches anything", () => {
      expect(
        readText(PLUGIN_DIRECTORY, ANTIGRAVITY_MANIFEST["logo"] as string),
      ).not.toMatch(ACTIVE_SVG_PATTERN);
    });
  });

  describe("across its manifests", () => {
    test("is the same plugin, at the release's version, from its own repository", () => {
      for (const field of [
        "name",
        "version",
        "description",
        "license",
        "repository",
      ]) {
        expect(CURSOR_MANIFEST[field]).toBe(PLUGIN_MANIFEST[field]);
        expect(CLAUDE_MANIFEST[field]).toBe(PLUGIN_MANIFEST[field]);
      }

      // Antigravity's description is shorter, as its Marketplace asks.
      for (const field of ["name", "version", "license", "repository"]) {
        expect([field, ANTIGRAVITY_MANIFEST[field]]).toEqual([
          field,
          PLUGIN_MANIFEST[field],
        ]);
      }

      expect(PLUGIN_MANIFEST["version"]).toBe(
        readText(REPO_ROOT, "VERSION").trim(),
      );

      // Scripts/MCP/PublishCodingAgentPlugin.sh pushes to this repository.
      expect(PLUGIN_MANIFEST["repository"]).toBe(
        readJson(MCP_DIRECTORY, "CodingAgentPlugin/plugin.json")["repository"],
      );
      expect(PLUGIN_MANIFEST["repository"]).toMatch(
        /^https:\/\/github\.com\/OneUptime\/[A-Za-z0-9_.-]+$/,
      );
      expect(PLUGIN_MANIFEST["repository"]).not.toBe(
        CHATGPT_MANIFEST["repository"],
      );
    });
  });

  describe("what it reuses", () => {
    test("takes its links and its author from the ChatGPT listing", () => {
      expect(CLAUDE_MANIFEST).toMatchObject({
        name: CHATGPT_MANIFEST["name"],
        author: CHATGPT_MANIFEST["author"],
        homepage: CHATGPT_MANIFEST["homepage"],
        license: CHATGPT_MANIFEST["license"],
        keywords: CHATGPT_MANIFEST["keywords"],
        displayName: CHATGPT_LISTING["displayName"],
        supportUrl: CHATGPT_LISTING["supportURL"],
        privacyPolicyUrl: CHATGPT_LISTING["privacyPolicyURL"],
        termsOfServiceUrl: CHATGPT_LISTING["termsOfServiceURL"],
      });
    });

    test("carries its icon byte for byte, and no copy of it in the package", () => {
      expect(
        fs
          .readFileSync(pluginFile("assets/logo.png"))
          .equals(
            fs.readFileSync(path.join(CHATGPT_DIRECTORY, "assets/logo.png")),
          ),
      ).toBe(true);
      expect(
        fs.existsSync(path.join(MCP_DIRECTORY, "CodingAgentPlugin/assets")),
      ).toBe(false);
    });

    test("keeps the listing's list of what you can do in its README", () => {
      const longDescription: string = CHATGPT_LISTING[
        "longDescription"
      ] as string;
      const bullets: Array<string> = longDescription
        .split("\n")
        .filter((line: string): boolean => {
          return line.startsWith("- ");
        });

      expect(bullets.length).toBeGreaterThan(3);

      for (const bullet of bullets) {
        expect(README).toContain(bullet);
      }

      for (const prompt of CHATGPT_LISTING["defaultPrompt"] as Array<string>) {
        expect(README).toContain(`- ${prompt}`);
      }
    });

    test("says ChatGPT nowhere, and leaves no placeholder of LISTING.md behind", () => {
      for (const file of filesUnder(PLUGIN_DIRECTORY)) {
        if (file.endsWith(".png")) {
          continue;
        }

        expect([
          file,
          CHATGPT_MENTION_PATTERN.test(readText(PLUGIN_DIRECTORY, file)),
        ]).toEqual([file, false]);
      }

      expect(README).not.toMatch(/\{\{\w+\}\}/);
    });
  });

  describe("what the Claude directory checks in the folder", () => {
    const files: Array<string> = filesUnder(PLUGIN_DIRECTORY);

    test("has a README of at least 40 words outside its code blocks", () => {
      const prose: string = README.replace(/```[\s\S]*?```/g, " ");

      expect(prose.split(/\s+/).filter(Boolean).length).toBeGreaterThanOrEqual(
        40,
      );
    });

    test("has a license: the repository's, as a file and in the manifest", () => {
      expect(CLAUDE_MANIFEST["license"]).toBe("Apache-2.0");
      expect(readText(PLUGIN_DIRECTORY, "LICENSE")).toBe(
        readText(REPO_ROOT, "LICENSE"),
      );
      expect(readText(PLUGIN_DIRECTORY, "NOTICE")).toBe(
        readText(REPO_ROOT, "NOTICE"),
      );
    });

    test("holds no system files, links, or file names Windows or macOS would refuse", () => {
      for (const file of files) {
        const name: string = path.basename(file);

        expect([
          file,
          [".DS_Store", "Thumbs.db", "desktop.ini"].includes(name),
          fs.lstatSync(pluginFile(file)).isSymbolicLink(),
          REFUSED_FILE_NAME_PATTERN.test(file),
        ]).toEqual([file, false, false, false]);
      }

      const lowerCased: Set<string> = new Set(
        files.map((file: string): string => {
          return file.toLowerCase();
        }),
      );

      expect(lowerCased.size).toBe(files.length);
    });

    test("stays under the limits that hold a version for a reviewer", () => {
      expect(files.length).toBeLessThanOrEqual(512);

      for (const file of files) {
        const size: number = fs.statSync(pluginFile(file)).size;

        expect([file, file.endsWith(".png") || size < 256 * 1024]).toEqual([
          file,
          true,
        ]);
      }
    });

    test("holds only text, SVG and PNG images", () => {
      for (const file of files) {
        expect([file, PUBLISHED_FILE_PATTERN.test(file)]).toEqual([file, true]);
      }
    });

    test("shows its image in Markdown only, as the directory asks", () => {
      expect(README).toContain("![OneUptime](assets/logo.png)");
      expect(README.replace("![OneUptime](assets/logo.png)", "")).not.toContain(
        "assets/logo.png",
      );
    });

    test("carries no launcher and no package source, which the directory holds or blocks", () => {
      for (const file of files.filter((name: string): boolean => {
        return !name.endsWith(".png");
      })) {
        expect([
          file,
          LAUNCHER_PATTERN.test(readText(PLUGIN_DIRECTORY, file)),
        ]).toEqual([file, false]);
      }

      expect(
        files.filter((file: string): boolean => {
          return PACKAGE_SOURCE_PATTERN.test(file);
        }),
      ).toEqual([]);
    });

    test("carries no credential, in a header or anywhere else", () => {
      expect(
        JSON.stringify([AGENT_PLUGINS_MCP, CLAUDE_MCP, ANTIGRAVITY_MCP]),
      ).not.toMatch(/headers|oauth|variables|clientSecret/);

      for (const file of files.filter((name: string): boolean => {
        return !name.endsWith(".png");
      })) {
        expect([
          file,
          CREDENTIAL_PATTERN.test(readText(PLUGIN_DIRECTORY, file)),
        ]).toEqual([file, false]);
      }
    });

    test("says in its README what the plugin runs, sends and fetches", () => {
      for (const named of [
        REGISTRY_URL,
        "@oneuptime/cli",
        "https://oneuptime.com/otlp/v1/validate",
        "GET /mcp/events",
        "/mcp/webhooks",
        CLAUDE_MANIFEST["privacyPolicyUrl"] as string,
      ]) {
        expect(README).toContain(named);
      }
    });
  });

  describe("its skills", () => {
    test("include all eight core and closed-loop skills, each in the place clients look", () => {
      expect(
        SKILLS.map((skill: Skill): string => {
          return skill.directory;
        }),
      ).toEqual(EXPECTED_SKILL_NAMES);

      for (const skill of SKILLS) {
        expect(README).toContain(`\`${skill.directory}\``);
      }
    });

    test("meet the Agent Skills format", () => {
      for (const skill of SKILLS) {
        const name: string = skill.frontmatter["name"] as string;
        const description: unknown = skill.frontmatter["description"];

        expect([
          skill.directory,
          Object.keys(skill.frontmatter).sort(),
        ]).toEqual([skill.directory, ["description", "name"]]);
        expect(name).toBe(skill.directory);
        expect(name.length).toBeLessThanOrEqual(64);
        expect(name).toMatch(/^[a-z0-9]+(?:-[a-z0-9]+)*$/);
        expect(typeof description).toBe("string");
        expect((description as string).length).toBeGreaterThan(0);
        expect((description as string).length).toBeLessThanOrEqual(1024);
      }
    });

    test("say when to reach for them", () => {
      for (const skill of SKILLS) {
        expect([
          skill.directory,
          (skill.frontmatter["description"] as string).includes("Use when"),
        ]).toEqual([skill.directory, true]);
      }
    });

    test("core skills name only tools the server lists at the plugin's default address", () => {
      const named: Array<string> = CORE_SKILL_NAMES.flatMap(
        (name: string): Array<string> => {
          return skillNamed(name).text.match(TOOL_NAME_PATTERN) || [];
        },
      );

      expect(named.length).toBeGreaterThan(20);
      expect(
        named.filter((name: string): boolean => {
          return !LISTED_TOOLS.has(name);
        }),
      ).toEqual([]);
    });

    test("closed-loop skills name only live tools available in core,sre,closed-loop and document toolset/write guardrails", () => {
      const allNamed: Array<string> = [];

      for (const skillName of CLOSED_LOOP_SKILL_NAMES) {
        const skill: Skill = skillNamed(skillName);
        const named: Array<string> = [
          ...new Set(skill.text.match(TOOL_NAME_PATTERN) || []),
        ];

        expect([skillName, named.length >= 6]).toEqual([skillName, true]);
        allNamed.push(...named);

        for (const toolName of named) {
          const tool: McpToolInfo | undefined = TOOLS.get(toolName);

          expect([skillName, toolName, Boolean(tool)]).toEqual([
            skillName,
            toolName,
            true,
          ]);
          expect([
            skillName,
            toolName,
            CLOSED_LOOP_LISTED_TOOLS.has(toolName),
          ]).toEqual([skillName, toolName, true]);
          expect([skillName, toolName, CALLABLE_TOOLS.has(toolName)]).toEqual([
            skillName,
            toolName,
            true,
          ]);

          if (
            !LISTED_TOOLS.has(toolName) &&
            tool!.annotations?.readOnlyHint === true
          ) {
            const dispatched: ReturnType<typeof resolveReadToolCall> =
              resolveReadToolCall({
                args: { tool: toolName, arguments: {} },
                callableTools: DEFAULT_RESOLVED_TOOLS.callableTools,
                getToolAccess: (
                  candidate: string,
                  catalog: Array<McpToolInfo>,
                ): "public" | "read" | "write" => {
                  const access: McpToolAccess = RequestGate.getToolAccess(
                    candidate,
                    catalog,
                  );

                  if (access === McpToolAccess.Public) {
                    return "public";
                  }

                  return access === McpToolAccess.Read ? "read" : "write";
                },
                isPublicTool: isPublicStatusPageTool,
              });

            expect([skillName, toolName, dispatched.ok]).toEqual([
              skillName,
              toolName,
              true,
            ]);
          }
        }

        const writeTools: Array<string> = named.filter(
          (toolName: string): boolean => {
            return TOOLS.get(toolName)?.annotations?.readOnlyHint === false;
          },
        );

        expect([skillName, writeTools.length >= 1]).toEqual([skillName, true]);
        expect(skill.text).toContain("?toolsets=core,sre,closed-loop");
        expect(skill.text).toContain(CALL_READ_TOOL_NAME);
        expect(skill.text).toContain("MCP_READ_ONLY");
        expect(skill.text).toContain("Ask before any write");
      }

      expect(allNamed.length).toBeGreaterThan(25);
    });

    test("show calls that fit the tools' live schemas, enums and server parsers", () => {
      const examples: Array<ToolExample> = SKILLS.flatMap(
        (skill: Skill): Array<ToolExample> => {
          return toolExamplesIn(skill.text);
        },
      );

      expect(examples.length).toBeGreaterThanOrEqual(20);

      for (const example of examples) {
        const tool: McpToolInfo = assertArgsMatchToolSchema(
          example.tool,
          example.args,
        );

        if (example.tool === CALL_READ_TOOL_NAME) {
          const innerTool: string = example.args["tool"] as string;
          const innerArgs: JSONObject =
            (example.args["arguments"] as JSONObject) || {};
          const dispatched: ReturnType<typeof resolveReadToolCall> =
            resolveReadToolCall({
              args: example.args,
              callableTools: DEFAULT_RESOLVED_TOOLS.callableTools,
              getToolAccess: (
                candidate: string,
                catalog: Array<McpToolInfo>,
              ): "public" | "read" | "write" => {
                const access: McpToolAccess = RequestGate.getToolAccess(
                  candidate,
                  catalog,
                );

                if (access === McpToolAccess.Public) {
                  return "public";
                }

                return access === McpToolAccess.Read ? "read" : "write";
              },
              isPublicTool: isPublicStatusPageTool,
            });

          expect([innerTool, dispatched.ok]).toEqual([innerTool, true]);
          assertArgsMatchToolSchema(innerTool, innerArgs);
          continue;
        }

        if (example.tool === "watch_pull_request_in_production") {
          const concrete: JSONObject = replaceIdPlaceholders(example.args);
          const parsed: ReturnType<typeof parseWatchPullRequestInput> =
            parseWatchPullRequestInput(concrete);

          expect(
            resolveExternalWatchPlan({
              ...parsed,
              postVerdictComment: parsed.postVerdictComment !== false,
              now: new Date("2026-01-01T00:00:00.000Z"),
            }).productionCheck,
          ).toBeTruthy();
        }

        if (example.tool === "get_pull_request_production_verdict") {
          const concrete: JSONObject = replaceIdPlaceholders(example.args);

          expect(parseGetPullRequestVerdictInput(concrete)).toBeTruthy();
        }

        if (
          example.args["query"] === undefined &&
          example.args["sort"] === undefined
        ) {
          continue;
        }

        /*
         * A list tool's query and sort name no fields since #5529: an agent
         * looks a resource's fields up with oneuptime_describe_resource. So
         * the example's fields are the ones it says the resource can be
         * filtered and sorted on, and its query is one the API reads as a
         * filter (FilterCheck).
         */
        const described: DescribedFields = describedFieldsOf(example.tool);

        for (const [nested, can] of [
          ["query", "filter"],
          ["sort", "sort"],
        ] as Array<["query" | "sort", "filter" | "sort"]>) {
          expect([
            example.tool,
            nested,
            Object.keys((example.args[nested] as JSONObject) || {}).filter(
              (key: string): boolean => {
                return described[key]?.[can] !== true;
              },
            ),
          ]).toEqual([example.tool, nested, []]);
        }

        expect([
          example.tool,
          getFilterProblem(tool, example.args["query"]),
        ]).toEqual([example.tool, null]);
      }
    });

    test("filter with operators OneUptime has", () => {
      const operators: Array<string> = toolExamplesIn(
        skillNamed("investigate-incident").text,
      ).flatMap((example: ToolExample): Array<string> => {
        return Object.values((example.args["query"] as JSONObject) || {}).map(
          (filter: JSONValue): string => {
            return (filter as JSONObject)["_type"] as string;
          },
        );
      });

      expect(operators.length).toBeGreaterThanOrEqual(3);

      for (const operator of operators) {
        expect(Object.values(ObjectType)).toContain(operator);
      }
    });

    test("state the plan OneUptime Cloud asks for, as the models set it", () => {
      expect(new ApiKey().createBillingPlan).toBe(PlanType.Growth);
      expect(new McpOAuthGrant().createBillingPlan).toBe(PlanType.Growth);

      for (const text of [
        README,
        skillNamed("investigate-incident").text,
        skillNamed("set-up-monitoring").text,
        skillNamed("use-oneuptime-cli").text,
        skillNamed("fix-production-exception").text,
        skillNamed("optimize-hot-code-from-profile").text,
        skillNamed("triage-deploy-regression").text,
        skillNamed("verify-pr-in-production").text,
      ]) {
        expect(text).toContain(PLAN_REQUIREMENT);
        expect(text).toContain(NO_CREDENTIAL_NEEDED);
      }
    });
  });

  describe("the investigate-incident skill", () => {
    const skill: Skill = skillNamed("investigate-incident");

    test("walks the loop of the server's README, in its order", () => {
      const loop: Array<string> = [
        "oneuptime_whoami",
        "list_incidents",
        "acknowledge_incident",
        "list_logs",
        "add_incident_note",
        "resolve_incident",
      ];
      const places: Array<number> = loop.map((tool: string): number => {
        return skill.text.indexOf(`\`${tool}\``) === -1
          ? skill.text.indexOf(`json ${tool}`)
          : skill.text.indexOf(tool);
      });

      expect(places).not.toContain(-1);
      expect(places).toEqual(
        [...places].sort((a: number, b: number): number => {
          return a - b;
        }),
      );
    });

    test("gives the log severities OneUptime stores", () => {
      const sentence: string = skill.text
        .split("\n")
        .find((line: string): boolean => {
          return line.includes("`severityText` is one of");
        }) as string;

      expect((sentence.match(/`[A-Z][a-z]+`/g) || []).sort()).toEqual(
        Object.values(LogSeverity)
          .map((severity: string): string => {
            return `\`${severity}\``;
          })
          .sort(),
      );
    });

    test("reads public status pages with tools that need no credential", () => {
      const publicTools: Array<string> = generatePublicStatusPageTools().map(
        (tool: McpToolInfo): string => {
          return tool.name;
        },
      );

      expect(publicTools.length).toBeGreaterThan(0);

      for (const tool of publicTools) {
        expect(skill.text).toContain(`\`${tool}\``);
      }
    });
  });

  describe("the set-up-monitoring skill", () => {
    const skill: Skill = skillNamed("set-up-monitoring");

    /*
     * The example as the tool would get it: the IDs a skill leaves to the
     * reader become real ones, the same one for the same placeholder. A
     * placeholder is a few words that end in "id", in angle brackets
     * ("<offline status id>"); a pattern for anything in angle brackets
     * would take HTML tags out too, which TestTagStripGuard refuses.
     */
    function monitorExample(): {
      args: JSONObject;
      ids: Map<string, string>;
    } {
      const ids: Map<string, string> = new Map();
      const block: string = [...skill.text.matchAll(TOOL_EXAMPLE_PATTERN)].find(
        (match: RegExpMatchArray): boolean => {
          return match[1] === "create_monitor";
        },
      )![2]!;

      return {
        args: JSON.parse(
          block.replace(/<[a-z ]+ id>/g, (placeholder: string): string => {
            if (!ids.has(placeholder)) {
              ids.set(placeholder, ObjectID.generate().toString());
            }

            return ids.get(placeholder)!;
          }),
        ) as JSONObject,
        ids,
      };
    }

    function criteriaOf(steps: MonitorSteps): Array<JSONObject> {
      const step: JSONObject = (
        (steps.toJSON()["value"] as JSONObject)[
          "monitorStepsInstanceArray"
        ] as Array<JSONObject>
      )[0]!;
      const criteria: Array<JSONObject> = (
        ((step["value"] as JSONObject)["monitorCriteria"] as JSONObject)[
          "value"
        ] as JSONObject
      )["monitorCriteriaInstanceArray"] as Array<JSONObject>;

      return criteria.map((instance: JSONObject): JSONObject => {
        const value: JSONObject = instance["value"] as JSONObject;

        return {
          filterCondition: value["filterCondition"]!,
          filters: value["filters"]!,
          changeMonitorStatus: value["changeMonitorStatus"]!,
          createIncidents: value["createIncidents"]!,
          createAlerts: value["createAlerts"]!,
          monitorStatusId: value["monitorStatusId"]!,
        };
      });
    }

    function defaultSteps(
      monitorType: MonitorType,
      ids: Map<string, string>,
    ): MonitorSteps {
      const idOf: (placeholder: string) => ObjectID = (
        placeholder: string,
      ): ObjectID => {
        return new ObjectID(ids.get(placeholder) as string);
      };

      return MonitorSteps.getDefaultMonitorSteps({
        monitorType,
        monitorName: "Checkout website",
        defaultMonitorStatusId: idOf("<operational status id>"),
        onlineMonitorStatusId: idOf("<operational status id>"),
        offlineMonitorStatusId: idOf("<offline status id>"),
        defaultIncidentSeverityId: idOf("<incident severity id>"),
        defaultAlertSeverityId: idOf("<incident severity id>"),
      });
    }

    function checksOf(monitorType: MonitorType): Set<string> {
      const { ids } = monitorExample();

      return new Set(
        criteriaOf(defaultSteps(monitorType, ids)).flatMap(
          (criteria: JSONObject): Array<string> => {
            return (criteria["filters"] as Array<JSONObject>).map(
              (filter: JSONObject): string => {
                return filter["checkOn"] as string;
              },
            );
          },
        ),
      );
    }

    test("shows a monitor the server would accept", () => {
      const { args } = monitorExample();
      const steps: MonitorSteps = MonitorSteps.fromJSON(
        args["monitorSteps"] as JSONObject,
      );

      expect(
        MonitorSteps.getValidationError(
          steps,
          args["monitorType"] as MonitorType,
        ),
      ).toBeNull();
    });

    test("shows the criteria a new website monitor starts with, as it says", () => {
      const { args, ids } = monitorExample();

      expect(
        criteriaOf(MonitorSteps.fromJSON(args["monitorSteps"] as JSONObject)),
      ).toEqual(criteriaOf(defaultSteps(MonitorType.Website, ids)));
    });

    test("names monitor types, checks and comparisons OneUptime has", () => {
      // The table's rows, below its heading, `monitorType`.
      const monitorTypes: Array<string> = (
        skill.text.match(/^\| `([A-Za-z ]+)` +\|/gm) || []
      )
        .map((row: string): string => {
          return row.replace(/[|`]/g, "").trim();
        })
        .filter((cell: string): boolean => {
          return cell !== "monitorType";
        });

      expect(monitorTypes.length).toBeGreaterThanOrEqual(4);

      for (const monitorType of monitorTypes) {
        expect(Object.values(MonitorType)).toContain(monitorType);
      }

      const { args } = monitorExample();
      const filters: Array<JSONObject> = JSON.stringify(args)
        .match(/\{"checkOn":[^}]*\}/g)!
        .map((filter: string): JSONObject => {
          return JSON.parse(filter) as JSONObject;
        });

      expect(filters.length).toBeGreaterThanOrEqual(6);

      for (const filter of filters) {
        expect(Object.values(CheckOn)).toContain(filter["checkOn"]);
        expect(Object.values(FilterType)).toContain(filter["filterType"]);
      }
    });

    test("says truly which checks the other types start with", () => {
      expect(checksOf(MonitorType.API)).toEqual(checksOf(MonitorType.Website));
      expect(checksOf(MonitorType.Ping)).toEqual(new Set([CheckOn.IsOnline]));
      expect(checksOf(MonitorType.Port)).toEqual(new Set([CheckOn.IsOnline]));
      expect(
        checksOf(MonitorType.SSLCertificate).has(CheckOn.IsValidCertificate),
      ).toBe(true);
      expect(checksOf(MonitorType.SSLCertificate).has(CheckOn.IsOnline)).toBe(
        false,
      );
    });

    /*
     * Since #7241 the server puts a monitor on a status page itself (Ask
     * AI's setup actions as tools, Tools/SetupTools): the skill does it with
     * them, and sends the person to the dashboard for none of it.
     */
    test("puts the monitor on the status page with a tool, and sends nobody to the dashboard for it", () => {
      for (const tool of [
        "publish_status_page",
        "add_monitors_to_status_page",
      ]) {
        expect([tool, TOOLS.has(tool)]).toEqual([tool, true]);
        expect([tool, skill.text.includes(`json ${tool}`)]).toEqual([
          tool,
          true,
        ]);
      }

      expect(skill.text).not.toContain("tell the person to do it");
      expect(skill.text).not.toContain("**Add Monitor**");
      expect(skill.text).not.toContain("no tool that puts a monitor");
      expect(skill.text).not.toMatch(STATUS_PAGE_RESOURCE_TOOL_PATTERN);
    });

    test("sets a website or an API up, and who is paged, one call each, in its order", () => {
      const order: Array<string> = [
        "oneuptime_whoami",
        "set_up_website_monitoring",
        "create_monitor",
        "set_up_paging",
        "who_is_told",
        "publish_status_page",
      ];
      // Where each is called: its example, or else where it is first named.
      const places: Array<number> = order.map((tool: string): number => {
        return skill.text.indexOf(`json ${tool}`) === -1
          ? skill.text.indexOf(tool)
          : skill.text.indexOf(`json ${tool}`);
      });

      expect(places).not.toContain(-1);
      expect(places).toEqual(
        [...places].sort((a: number, b: number): number => {
          return a - b;
        }),
      );
      // They act as the person signed in: the skill says so.
      expect(skill.text).toContain("act as the person signed in");
    });

    /*
     * Ask AI's other four setup actions became tools too (#10041): the
     * skill shows each with a call, the three about who is paged after
     * set_up_paging, where a project that pages people already is sent.
     */
    test("shows a service's recommended monitors, the people on call and how pages reach the person, each with a call", () => {
      for (const tool of [
        "set_up_service_monitor",
        "add_to_on_call_policy",
        "invite_people",
        "set_how_to_reach_me",
      ]) {
        expect([tool, TOOLS.has(tool)]).toEqual([tool, true]);
        expect([tool, skill.text.includes(`json ${tool}`)]).toEqual([
          tool,
          true,
        ]);
      }

      const paging: number = skill.text.indexOf("json set_up_paging");

      for (const tool of [
        "add_to_on_call_policy",
        "invite_people",
        "set_how_to_reach_me",
      ]) {
        expect([tool, skill.text.indexOf(`json ${tool}`) > paging]).toEqual([
          tool,
          true,
        ]);
      }

      expect(skill.text).toContain("makes nothing twice");
    });

    /*
     * A self-hosted server may page a number an admin added before it is
     * verified, and set_how_to_reach_me may name it (#12627): the agent is
     * told both cases, so it never says every step is verified.
     */
    test("says set_how_to_reach_me reaches verified methods, and an admin-added number only where the server pages it", () => {
      expect(skill.text).toContain(
        "It reaches the methods they have verified and, only on a self-hosted server set to page them before they are verified, an SMS or call number an admin added for them: the result names any way that goes to such a number, so never say every step goes to a verified one.",
      );
      expect(skill.text).not.toContain(
        "reaches only the methods they have verified",
      );
    });
  });

  describe("the add-opentelemetry skill", () => {
    const skill: Skill = skillNamed("add-opentelemetry");
    const guide: string = fs.readFileSync(OPEN_TELEMETRY_GUIDES, "utf8");

    function guideConstant(name: string): string {
      const match: RegExpExecArray | null = new RegExp(
        `export const ${name}: string =\\s*["']([^\\n]+)["'];`,
      ).exec(guide);

      if (!match) {
        throw new Error(`GuideShared.ts no longer exports ${name}`);
      }

      return match[1]!;
    }

    test("gives the endpoint, header and key the OpenTelemetry guides give", () => {
      expect(skill.text).toContain(
        `OTEL_EXPORTER_OTLP_ENDPOINT="${guideConstant("CLOUD_OTLP_ENDPOINT")}"`,
      );
      expect(skill.text).toContain(
        `OTEL_EXPORTER_OTLP_HEADERS="${guideConstant("INGESTION_KEY_HEADER")}=${guideConstant("INGESTION_KEY_PLACEHOLDER")}"`,
      );
      expect(skill.text).toContain(guideConstant("OTLP_HTTP_PROTOCOL_LINE"));
      expect(skill.text).toContain(
        `curl -i -H "${guideConstant("INGESTION_KEY_HEADER")}: ${guideConstant("INGESTION_KEY_PLACEHOLDER")}"`,
      );
      expect(skill.text).toContain(
        `${guideConstant("CLOUD_OTLP_ENDPOINT")}/v1/validate`,
      );
    });

    test("names the screens the guides name", () => {
      for (const screen of [
        "services",
        "traces",
        "logs",
        "metrics",
        "ingestionKeys",
      ]) {
        const match: RegExpExecArray | null = new RegExp(
          `${screen}: "(\\*\\*[^"]+\\*\\*)"`,
        ).exec(guide);

        expect(match).not.toBeNull();
        expect(skill.text).toContain(match![1]!);
      }
    });

    test("links the index of the guides", () => {
      expect(skill.text).toContain(getOpenTelemetryGuidesIndexUrl());
    });

    /*
     * If this fails, an MCP client can create an ingestion key: the skill no
     * longer has to ask the person for one.
     */
    test("is right that no tool creates an ingestion key", () => {
      expect(
        [...TOOLS.keys()].filter((name: string): boolean => {
          return INGESTION_KEY_TOOL_PATTERN.test(name);
        }),
      ).toEqual([]);
    });
  });

  describe("the use-oneuptime-cli skill", () => {
    const skill: Skill = skillNamed("use-oneuptime-cli");
    const source: string = ["Program.ts", "Core/OutputFormatter.ts"]
      .concat(
        fs
          .readdirSync(path.join(CLI_DIRECTORY, "Commands"))
          .map((file: string): string => {
            return `Commands/${file}`;
          }),
      )
      .map((file: string): string => {
        return readText(CLI_DIRECTORY, file);
      })
      .join("\n");

    // The flags Commander gives every command, and the program its version.
    const COMMANDER_FLAGS: ReadonlyArray<string> = ["--help", "--version"];

    /*
     * The flags create and update take for a resource's fields, and the
     * email flags beside the ID flags of people: read from the models as
     * the CLI reads them, not written in its sources.
     */
    const fieldFlags: Set<string> = new Set(
      getCliResources().flatMap((resource: CliResource): Array<string> => {
        const modelType: DatabaseBaseModelType | null =
          getCliDatabaseModelType(resource);

        return modelType
          ? getCliFieldFlags(modelType).flatMap(
              (flag: CliFieldFlag): Array<string> => {
                return flag.person
                  ? [flag.flag, flag.person.flag]
                  : [flag.flag];
              },
            )
          : [];
      }),
    );

    test("gives only options the CLI has", () => {
      const options: Array<string> = skill.text.match(
        /(?<![\w-])--[a-z][a-z-]*/g,
      )!;

      expect(options.length).toBeGreaterThan(5);
      expect(fieldFlags.has("--monitor-type")).toBe(true);
      expect(fieldFlags.has("--owner-user-emails")).toBe(true);

      for (const option of new Set(options)) {
        expect([
          option,
          source.includes(`"${option}`) ||
            fieldFlags.has(option) ||
            COMMANDER_FLAGS.includes(option),
        ]).toEqual([option, true]);
      }
    });

    test("runs only commands the CLI has, and subcommands its resources take", () => {
      const topLevel: Array<string> = [
        ...source.matchAll(/\.command\("([a-z-]+)/g),
      ].map((match: RegExpMatchArray): string => {
        return match[1]!;
      });
      const commands: Array<[string, string]> = [
        ...skill.text.matchAll(
          /\boneuptime ([a-z][a-z-]*)(?: ([a-z][a-z-]*))?/g,
        ),
      ].map((match: RegExpMatchArray): [string, string] => {
        return [match[1]!, match[2] || ""];
      });

      expect(commands.length).toBeGreaterThan(10);

      for (const [command, subcommand] of commands) {
        const resource: CliResource | null = getCliResource(command);

        expect([
          command,
          Boolean(resource) || topLevel.includes(command),
        ]).toEqual([command, true]);

        if (!resource) {
          continue;
        }

        // A resource's subcommands: its operations, fields, then its actions.
        expect([
          command,
          subcommand,
          [
            ...resource.operations,
            CLI_FIELDS_SUBCOMMAND,
            ...resource.actions,
          ].includes(subcommand),
        ]).toEqual([command, subcommand, true]);
      }

      expect(commands).toEqual(
        expect.arrayContaining([
          ["incident", "acknowledge"],
          ["incident", "resolve"],
          ["incident", "add-note"],
          ["monitor", "create"],
        ]),
      );
    });

    test("no longer says a monitor cannot go on a status page, or an ingestion key be made, from the CLI", () => {
      for (const name of ["status-page-resource", "telemetry-ingestion-key"]) {
        expect([name, getCliResource(name)?.operations]).toEqual([
          name,
          expect.arrayContaining([CliOperation.Create]),
        ]);
      }

      expect(skill.text).not.toContain("There is no command for");
      expect(skill.text).not.toContain("Telemetry |");
    });

    test("names the variables the CLI reads", () => {
      const configManager: string = readText(
        CLI_DIRECTORY,
        "Core/ConfigManager.ts",
      );
      const variables: Array<string> =
        skill.text.match(/\bONEUPTIME_[A-Z_]+/g)!;

      expect(new Set(variables)).toEqual(
        new Set([
          "ONEUPTIME_API_KEY",
          "ONEUPTIME_URL",
          "ONEUPTIME_TELEMETRY_INGESTION_KEY",
        ]),
      );

      for (const variable of new Set(variables)) {
        expect(configManager).toContain(`process.env["${variable}"]`);
      }
    });

    test("gives the CLI's exit codes and the Node.js it needs", () => {
      const errorHandler: string = readText(
        CLI_DIRECTORY,
        "Core/ErrorHandler.ts",
      );

      expect(errorHandler).toContain("GeneralError = 1");
      expect(errorHandler).toContain("AuthError = 2");
      expect(errorHandler).toContain("NotFound = 3");
      expect(skill.text).toMatch(/^\| `2` +\| No usable API key/m);
      expect(skill.text).toMatch(/^\| `3` +\| Not found/m);

      expect(readJson(CLI_DIRECTORY, "package.json")["engines"]).toEqual({
        node: ">=22",
      });
      expect(skill.text).toContain("Node.js 22 or later");
    });
  });

  describe("the fix-production-exception skill", () => {
    const skill: Skill = skillNamed("fix-production-exception");

    test("walks the closed exception fix-and-verify loop in order", () => {
      assertStepsAppearInOrder(skill, [
        "oneuptime_whoami",
        "top_exceptions",
        "find_code_for_exception",
        "log_histogram",
        "search_logs",
        "get_trace",
        "Reproduce with a failing test first (Red-to-Green)",
        "Implement a minimal fix and verify locally (Green)",
        "watch_pull_request_in_production",
        "get_pull_request_production_verdict",
      ]);
    });

    test("references real arguments of every tool it documents", () => {
      const documentedArgsByTool: ReadonlyArray<
        [string, ReadonlyArray<string>]
      > = [
        ["top_exceptions", ["lastSeenWithinHours", "includeResolved", "limit"]],
        ["find_code_for_exception", ["exceptionId"]],
        [
          "log_histogram",
          ["startTime", "endTime", "severityTexts", "serviceId"],
        ],
        [
          "search_logs",
          [
            "startTime",
            "endTime",
            "severityTexts",
            "bodySearchText",
            "traceId",
            "serviceId",
            "limit",
          ],
        ],
        ["get_trace", ["traceId"]],
        [
          "watch_pull_request_in_production",
          [
            "pullRequestUrl",
            "codeRepositoryId",
            "pullRequestNumber",
            "checkType",
            "exceptionId",
            "exceptionFingerprint",
            "serviceId",
            "insightId",
            "postVerdictComment",
            "source",
          ],
        ],
        [
          "get_pull_request_production_verdict",
          [
            "pullRequestId",
            "pullRequestUrl",
            "codeRepositoryId",
            "pullRequestNumber",
          ],
        ],
      ];

      for (const [toolName, props] of documentedArgsByTool) {
        assertToolHasProperties(toolName, props);

        for (const prop of props) {
          expect([toolName, prop, skill.text.includes(prop)]).toEqual([
            toolName,
            prop,
            true,
          ]);
        }
      }
    });

    test("enforces Red-to-Green reproduction, secret safety, and write-confirmation guardrails", () => {
      expect(skill.text).toContain("Red-to-Green");
      expect(skill.text).toContain(
        "Never copy raw customer PII, tokens, or secrets",
      );
      expect(skill.text).toContain(
        "ask the person before calling `watch_pull_request_in_production`",
      );
      expect(skill.text).toContain(
        "Never tell the person the bug is fixed in production until `status` is `Verified`.",
      );
      expect(isClosedLoopTool("watch_pull_request_in_production")).toBe(true);
    });
  });

  describe("the optimize-hot-code-from-profile skill", () => {
    const skill: Skill = skillNamed("optimize-hot-code-from-profile");

    test("walks the continuous-profile optimization loop in order", () => {
      assertStepsAppearInOrder(skill, [
        "oneuptime_whoami",
        "lookup_context",
        "get_profile_hotspots",
        "compare_profiles",
        "get_profile_function",
        "query_traces",
        "get_trace",
        "baseline_anomaly",
        "Benchmark and cover behavior locally before editing",
        "Optimize cleanly and measure the local delta",
        "watch_pull_request_in_production",
        "get_pull_request_production_verdict",
      ]);
    });

    test("references real arguments of every profiling, trace, anomaly and PR-watch tool it documents", () => {
      const documentedArgsByTool: ReadonlyArray<
        [string, ReadonlyArray<string>]
      > = [
        ["lookup_context", ["type", "nameSearch"]],
        [
          "get_profile_hotspots",
          [
            "serviceId",
            "startTime",
            "endTime",
            "profileType",
            "onlyOwnCode",
            "limit",
          ],
        ],
        [
          "compare_profiles",
          [
            "serviceId",
            "profileType",
            "changeTime",
            "windowMinutes",
            "beforeStartTime",
            "beforeEndTime",
            "afterStartTime",
            "afterEndTime",
            "limit",
          ],
        ],
        [
          "get_profile_function",
          [
            "functionName",
            "fileName",
            "serviceId",
            "profileType",
            "startTime",
            "endTime",
            "beforeStartTime",
            "beforeEndTime",
          ],
        ],
        [
          "query_traces",
          ["serviceId", "groupBy", "metric", "startTime", "endTime", "limit"],
        ],
        ["get_trace", ["traceId"]],
        [
          "baseline_anomaly",
          ["metricName", "entityId", "sensitivity", "windowDays"],
        ],
        [
          "watch_pull_request_in_production",
          [
            "pullRequestUrl",
            "codeRepositoryId",
            "pullRequestNumber",
            "checkType",
            "serviceId",
            "profileFunction",
            "profileFileName",
            "profileType",
            "spanName",
            "insightId",
            "postVerdictComment",
            "source",
          ],
        ],
        [
          "get_pull_request_production_verdict",
          [
            "pullRequestId",
            "pullRequestUrl",
            "codeRepositoryId",
            "pullRequestNumber",
          ],
        ],
      ];

      for (const [toolName, props] of documentedArgsByTool) {
        assertToolHasProperties(toolName, props);

        for (const prop of props) {
          expect([toolName, prop, skill.text.includes(prop)]).toEqual([
            toolName,
            prop,
            true,
          ]);
        }
      }
    });

    test("covers Profile and Performance checks, local benchmarking, and write guardrails", () => {
      expect(skill.text).toContain(
        `\`checkType: "${ExternalPullRequestCheckType.Profile}"\``,
      );
      expect(skill.text).toContain(
        `\`checkType: "${ExternalPullRequestCheckType.Performance}"\``,
      );
      expect(skill.text).toContain(
        "Do not optimize code without a measured hotspot and a local baseline benchmark",
      );
      expect(skill.text).toContain(
        "ask the person before calling `watch_pull_request_in_production`",
      );
    });
  });

  describe("the triage-deploy-regression skill", () => {
    const skill: Skill = skillNamed("triage-deploy-regression");

    test("walks the deploy regression triage and recovery loop in order", () => {
      assertStepsAppearInOrder(skill, [
        "oneuptime_whoami",
        "recent_changes",
        "get_change_details",
        "list_ai_insights",
        "get_ai_investigation",
        "top_exceptions",
        "baseline_anomaly",
        "query_slos",
        "query_feature_flag_impact",
        "Decide: feature flag kill-switch, rollback, or forward fix",
        "watch_pull_request_in_production",
        "record_deployment",
        "confirm_or_dismiss_insight",
        "get_pull_request_production_verdict",
        "get_ai_outcomes",
      ]);
    });

    test("references real arguments and live enum values across triage and verification tools", () => {
      const documentedArgsByTool: ReadonlyArray<
        [string, ReadonlyArray<string>]
      > = [
        [
          "recent_changes",
          ["startTime", "endTime", "serviceId", "limitPerSource"],
        ],
        ["get_change_details", ["changeId"]],
        [
          "list_ai_insights",
          ["insightType", "serviceId", "lookbackDays", "limit"],
        ],
        ["get_ai_investigation", ["incidentId", "alertId"]],
        ["list_auto_remediation_suggestions", ["incidentId", "alertId"]],
        ["query_slos", ["sloStatus", "limit"]],
        [
          "query_feature_flag_impact",
          ["startTime", "endTime", "serviceId", "onlyRegressions", "limit"],
        ],
        [
          "watch_pull_request_in_production",
          [
            "pullRequestUrl",
            "checkType",
            "serviceId",
            "insightId",
            "guardrailWatchHours",
            "postVerdictComment",
            "source",
          ],
        ],
        [
          "record_deployment",
          [
            "title",
            "eventType",
            "serviceId",
            "version",
            "previousVersion",
            "environment",
          ],
        ],
        ["confirm_or_dismiss_insight", ["insightId", "verdict"]],
        ["get_ai_outcomes", ["part", "outcome", "limit"]],
      ];

      for (const [toolName, props] of documentedArgsByTool) {
        assertToolHasProperties(toolName, props);

        for (const prop of props) {
          expect([toolName, prop, skill.text.includes(prop)]).toEqual([
            toolName,
            prop,
            true,
          ]);
        }
      }

      for (const value of [
        AIInsightType.DeployRegression,
        AIInsightType.FeatureFlagRegression,
        SloStatus.AtRisk,
        SloStatus.BudgetExhausted,
        AIInsightHumanVerdict.Confirmed,
        AIInsightHumanVerdict.Dismissed,
        ChangeEventType.Rollback,
        AiOutcomesPart.PullRequestFixes,
      ]) {
        expect([value, skill.text.includes(value)]).toEqual([value, true]);
      }
    });

    test("requires human approval before rollback, PR, deployment marker, insight verdict, or watch", () => {
      expect(skill.text).toContain(
        "Ask before any write — never execute a rollback, open a pull request, record a deployment marker, confirm or dismiss an AI insight, or register a production watch without explicit approval",
      );
      expect(skill.text).toContain("Roll back / revert PR");
      expect(skill.text).toContain("Forward fix PR");
      expect(skill.text).toContain(
        "Never declare production recovered until the post-deploy telemetry and verdict confirm it.",
      );
    });
  });

  describe("the verify-pr-in-production skill", () => {
    const skill: Skill = skillNamed("verify-pr-in-production");

    test("walks registration, deployment recording, verdict polling and live wakeups in order", () => {
      assertStepsAppearInOrder(skill, [
        "oneuptime_whoami",
        "watch_pull_request_in_production",
        "recent_changes",
        "record_deployment",
        "get_pull_request_production_verdict",
        "get_ai_outcomes",
        "GET /mcp/events",
        "POST /mcp/webhooks",
        "DELETE /mcp/webhooks/:id",
      ]);
    });

    test("lists every live checkType, sub-kind, verdict status, deployment eventType, closed-loop event type and webhook header", () => {
      for (const checkType of Object.values(ExternalPullRequestCheckType)) {
        expect([checkType, skill.text.includes(`\`${checkType}\``)]).toEqual([
          checkType,
          true,
        ]);
      }

      for (const logKind of Object.values(LogPatternFixKind)) {
        expect([logKind, skill.text.includes(`\`${logKind}\``)]).toEqual([
          logKind,
          true,
        ]);
      }

      for (const metricKind of Object.values(MetricHealthFixKind)) {
        expect([metricKind, skill.text.includes(`\`${metricKind}\``)]).toEqual([
          metricKind,
          true,
        ]);
      }

      for (const signal of Object.values(TelemetryFixSignal)) {
        expect([signal, skill.text.includes(`\`${signal}\``)]).toEqual([
          signal,
          true,
        ]);
      }

      for (const status of [
        "NotStarted",
        "WaitingForDeploy",
        "Watching",
        "Verified",
        "Regressed",
        "Unverifiable",
      ]) {
        expect([status, skill.text.includes(`\`${status}\``)]).toEqual([
          status,
          true,
        ]);
      }

      for (const eventType of [
        ChangeEventType.Deployment,
        ChangeEventType.ConfigChange,
        ChangeEventType.Scaling,
        ChangeEventType.Rollback,
        ChangeEventType.FeatureFlag,
        ChangeEventType.Custom,
      ]) {
        expect([eventType, skill.text.includes(`\`${eventType}\``)]).toEqual([
          eventType,
          true,
        ]);
      }

      for (const eventType of MCP_CLOSED_LOOP_EVENT_TYPES) {
        expect([eventType, skill.text.includes(`\`${eventType}\``)]).toEqual([
          eventType,
          true,
        ]);
      }

      for (const header of [
        AGENT_WEBHOOK_SIGNATURE_HEADER,
        AGENT_WEBHOOK_EVENT_HEADER,
        AGENT_WEBHOOK_DELIVERY_HEADER,
        AGENT_WEBHOOK_TIMESTAMP_HEADER,
      ]) {
        expect([header, skill.text.includes(`\`${header}\``)]).toEqual([
          header,
          true,
        ]);
      }
    });

    test("references real arguments of watch, deployment, verdict and outcomes tools", () => {
      const documentedArgsByTool: ReadonlyArray<
        [string, ReadonlyArray<string>]
      > = [
        [
          "watch_pull_request_in_production",
          [
            "pullRequestUrl",
            "codeRepositoryId",
            "pullRequestNumber",
            "checkType",
            "exceptionId",
            "exceptionFingerprint",
            "serviceId",
            "spanName",
            "incidentId",
            "alertId",
            "monitorIds",
            "insightId",
            "profileFunction",
            "profileFileName",
            "profileType",
            "logKind",
            "logPattern",
            "logSearchText",
            "metricKind",
            "metricName",
            "attributeKey",
            "namePattern",
            "telemetrySignals",
            "telemetryCandidates",
            "postVerdictComment",
            "guardrailWatchHours",
            "source",
          ],
        ],
        [
          "record_deployment",
          [
            "title",
            "eventType",
            "serviceId",
            "serviceName",
            "version",
            "previousVersion",
            "commitSha",
            "environment",
            "pullRequest",
          ],
        ],
        [
          "get_pull_request_production_verdict",
          [
            "pullRequestId",
            "pullRequestUrl",
            "codeRepositoryId",
            "pullRequestNumber",
          ],
        ],
        ["get_ai_outcomes", ["part", "limit"]],
      ];

      for (const [toolName, props] of documentedArgsByTool) {
        assertToolHasProperties(toolName, props);

        for (const prop of props) {
          expect([toolName, prop, skill.text.includes(prop)]).toEqual([
            toolName,
            prop,
            true,
          ]);
        }
      }
    });

    test("documents constant-time HMAC signature verification and write/destructive safety guardrails", () => {
      expect(skill.text).toContain("sha256=<hex digest>");
      expect(skill.text).toContain("constant-time comparison");
      expect(skill.text).toContain("MCP_ALLOW_DESTRUCTIVE");
      expect(skill.text).toContain(
        "Ask the person for confirmation before calling `watch_pull_request_in_production`",
      );
      expect(skill.text).toContain(
        "Ask the person before registering or deleting a webhook subscription.",
      );
    });
  });
});
