/*
 * EVERY TOOL CARRIES THE TITLE AND THE HINTS MCP DIRECTORIES ASK FOR.
 *
 * Anthropic's Claude Connectors Directory requires every tool to have a
 * `title` annotation and a `readOnlyHint` or `destructiveHint` annotation:
 * its developer portal flags each tool that lacks one, to be fixed on the
 * server before it is submitted, and its reviewers hold tool names to 64
 * characters. On 2026-12-02 the portal flagged each of the 57 tools in
 * oneuptime.com/mcp's default listing "Missing title annotation": each had
 * its title only on the tool, where MCP's 2025-06-18 spec and ChatGPT read
 * it. So every tool says its title in both places, in the same words.
 * ChatGPT's app directory requires `readOnlyHint`, `destructiveHint` and
 * `openWorldHint` on every tool, each true or false. Claude lets a tool
 * marked read-only run without asking each time, so the hints have to be
 * right as well as present.
 *
 * The rule they are held to here is Tools/ToolAnnotations': every tool
 * states all three, a tool is destructive exactly when it is not read-only,
 * and a tool is open-world exactly when it reaches past the caller's project:
 * the public status page tools, which read any public status page on the
 * instance, the writes that are published - shown on a status page and
 * sent to its subscribers - the writes that point OneUptime at an address
 * outside it, as a monitor made or changed does, and the invitations that
 * email people outside the project. No directory or client is left to guess.
 *
 * OpenAI's plugin review also flags an update tool that takes nothing but an
 * id, so every update tool here has a field to change.
 *
 * The tools are read the way a client reads them: tools/list, answered by
 * the handlers ToolHandler registers, through the MCP SDK's own Client over
 * an in-memory transport. That is every tool generateAllTools() makes - the
 * tools generated for database and analytics models, and the workflow,
 * setup, Data Security, helper, docs and public status page tools written by
 * hand. Every other listing - the default `core` one the directory reads at
 * /mcp, or one a ?toolsets= asks for - is some of these tools, listed by the
 * same handler.
 */

import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("Common/Server/Utils/Logger", () => {
  /*
   * Only the logger itself is silenced. The module's other exports stay real:
   * the API's error responder calls one of them on every refusal.
   */
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Logger",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      info: jest.fn(),
      error: jest.fn(),
      warn: jest.fn(),
      debug: jest.fn(),
      trace: jest.fn(),
    },
  };
});
jest.mock("../Utils/MCPLogger");

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import { ListToolsResult, Tool } from "@modelcontextprotocol/sdk/types.js";
import { registerToolHandlers } from "../Handlers/ToolHandler";
import RequestGate, { McpToolAccess } from "../OAuth/RequestGate";
import { McpServer, createMCPServerInstance } from "../Server/MCPServer";
import { isPublicStatusPageTool } from "../Tools/PublicStatusPageTools";
import {
  getListedToolAnnotations,
  isOutsideAddressTable,
  isPublishedTable,
  writeToolAnnotations,
} from "../Tools/ToolAnnotations";
import { generateAllTools } from "../Tools/ToolGenerator";
import McpCredentialUtil from "../Types/McpCredential";
import { McpToolInfo, ToolAnnotations } from "../Types/McpTypes";
import OneUptimeOperation from "../Types/OneUptimeOperation";

/*
 * The tools written by hand that publish: acknowledging or resolving an
 * incident moves it to another state, a note can be a public one, and Ask
 * AI's setup actions publish a status page, or put monitors on one (#7241).
 */
const PUBLISHING_WORKFLOW_TOOLS: Array<string> = [
  "acknowledge_incident",
  "resolve_incident",
  "add_incident_note",
  "publish_status_page",
  "add_monitors_to_status_page",
];

/*
 * The tools written by hand that email people outside the project: an
 * invitation goes to an address that need not be anyone in it yet
 * (#10041), so it reaches past the project as a published write does.
 */
const MAILING_WORKFLOW_TOOLS: Array<string> = ["invite_people"];

/*
 * The tools written by hand that point OneUptime at an address outside it:
 * set_up_website_monitoring and set_up_monitor make monitors that check the
 * address they are given, as create_monitor does.
 */
const OUTSIDE_ADDRESS_WORKFLOW_TOOLS: Array<string> = [
  "set_up_website_monitoring",
  "set_up_monitor",
];

/*
 * The tools written by hand that change something in a system outside
 * OneUptime, through a connection the project made (#10378, #13202): a response
 * on a data store changes the store's settings in its cloud account, Fix with
 * AI and start_code_task open pull requests in the project's repository, and
 * trigger_runbook / trigger_workflow invoke configured runbooks and workflows
 * that may reach external infrastructure, webhooks, or integrations.
 */
const OUTSIDE_SYSTEM_WORKFLOW_TOOLS: Array<string> = [
  "respond_on_data_store",
  "fix_data_security_issue_with_ai",
  "trigger_runbook",
  "trigger_workflow",
  "start_code_task",
  "watch_pull_request_in_production",
];

// The longest tool name the Claude Connectors Directory accepts.
const MAX_TOOL_NAME_LENGTH: number = 64;

// The hints ChatGPT's app directory requires on every tool, true or false.
const REQUIRED_HINTS: Array<
  "readOnlyHint" | "destructiveHint" | "openWorldHint"
> = ["readOnlyHint", "destructiveHint", "openWorldHint"];

function isText(value: unknown): value is string {
  return typeof value === "string" && value.trim() !== "";
}

// What a directory would flag on a tool as it is listed: nothing, if it passes.
function directoryFlags(tool: Tool): Array<string> {
  const flags: Array<string> = [];
  const annotatedTitle: unknown = tool.annotations?.title;

  if (!isText(tool.title)) {
    flags.push("no title");
  }

  // What Claude's directory names a tool by: "Missing title annotation".
  if (!isText(annotatedTitle)) {
    flags.push("no title annotation");
  } else if (isText(tool.title) && annotatedTitle !== tool.title) {
    flags.push("a title annotation other than its title");
  }

  for (const hint of REQUIRED_HINTS) {
    if (typeof tool.annotations?.[hint] !== "boolean") {
      flags.push(`no ${hint}`);
    }
  }

  if (tool.name.length > MAX_TOOL_NAME_LENGTH) {
    flags.push(`a name longer than ${MAX_TOOL_NAME_LENGTH} characters`);
  }

  return flags;
}

// Each tool a directory would flag, by name, with what it would flag on it.
function flaggedTools(tools: Array<Tool>): Array<[string, Array<string>]> {
  return tools
    .map((tool: Tool): [string, Array<string>] => {
      return [tool.name, directoryFlags(tool)];
    })
    .filter(([, flags]: [string, Array<string>]): boolean => {
      return flags.length > 0;
    });
}

function nameOf(tool: { name: string }): string {
  return tool.name;
}

describe("every tool carries the title and the hints MCP directories ask for", () => {
  const tools: Array<McpToolInfo> = generateAllTools();

  let listing: ListToolsResult | undefined;
  let mcpServer: McpServer | undefined;
  let client: Client | undefined;

  beforeAll(async () => {
    const [clientTransport, serverTransport]: [
      InMemoryTransport,
      InMemoryTransport,
    ] = InMemoryTransport.createLinkedPair();

    // A directory lists the tools before anyone has signed in.
    mcpServer = createMCPServerInstance();
    registerToolHandlers(mcpServer, tools, McpCredentialUtil.none());
    await mcpServer.connect(serverTransport);

    client = new Client({
      name: "directory-annotations-test",
      version: "1.0.0",
    });
    await client.connect(clientTransport);

    listing = await client.listTools();
  });

  afterAll(async () => {
    await client?.close();
    await mcpServer?.close();
  });

  function listed(): Array<Tool> {
    return listing?.tools || [];
  }

  test("tools/list answers with every tool, of every kind, on one page (the checks below are not vacuous)", () => {
    expect(listing?.nextCursor).toBeUndefined();
    expect(listed().map(nameOf)).toEqual(tools.map(nameOf));

    const names: Array<string> = listed().map(nameOf);

    for (const name of [
      // Generated for a database model: one tool per operation.
      "create_incident",
      "get_incident",
      "list_incidents",
      "update_incident",
      "delete_incident",
      "count_incidents",
      // Generated for an analytics model: read-only.
      "list_logs",
      "count_logs",
      // Written by hand: workflow, helper and public status page tools.
      "acknowledge_incident",
      "add_incident_note",
      "oneuptime_whoami",
      "oneuptime_help",
      "get_public_status_page_overview",
    ]) {
      expect([name, names.includes(name)]).toEqual([name, true]);
    }

    expect(names.length).toBeGreaterThan(100);
  });

  test("every tool has a title, the same title in its annotations, and says whether it is read-only, destructive and open-world", () => {
    expect(flaggedTools(listed())).toEqual([]);
  });

  test("every tool's annotations carry its title, word for word, whether it was generated or written by hand", () => {
    const unlike: Array<[string, unknown, unknown]> = listed()
      .filter((tool: Tool): boolean => {
        return tool.annotations?.title !== tool.title;
      })
      .map((tool: Tool): [string, unknown, unknown] => {
        return [tool.name, tool.title, tool.annotations?.title];
      });

    expect(unlike).toEqual([]);

    function listedTool(name: string): Tool | undefined {
      return listed().find((tool: Tool): boolean => {
        return tool.name === name;
      });
    }

    // One of each kind, and one from each file of tools written by hand.
    for (const [name, title] of [
      // Generated for a database model, and for an analytics model.
      ["count_alerts", "Count Alerts"],
      ["list_logs", "List Logs"],
      // Workflow, setup, Data Security, helper, move, docs and status page tools.
      ["acknowledge_incident", "Acknowledge Incident"],
      ["set_up_website_monitoring", "Set Up Website Monitoring"],
      ["respond_on_data_store", "Respond On Data Store"],
      ["oneuptime_describe_resource", "Describe OneUptime Resource"],
      ["oneuptime_move_in_list", "Move Row in List"],
      ["search_docs", "Search Docs"],
      ["get_public_status_page_overview", "Get Status Page Overview"],
    ] as Array<[string, string]>) {
      expect([
        name,
        listedTool(name)?.title,
        listedTool(name)?.annotations?.title,
      ]).toEqual([name, title, title]);
    }

    // What Claude's portal reads for count_alerts: its title, and its hints as they were.
    expect(listedTool("count_alerts")?.annotations).toEqual({
      title: "Count Alerts",
      readOnlyHint: true,
      destructiveHint: false,
      openWorldHint: false,
    });
  });

  test("a tool is listed with its own title first in its annotations, and its hints as they were made", () => {
    const hints: ToolAnnotations = writeToolAnnotations({ openWorld: true });
    const listedAnnotations: ToolAnnotations | undefined =
      getListedToolAnnotations({
        title: "Create Incident",
        annotations: hints,
      });

    expect(listedAnnotations).toEqual({
      title: "Create Incident",
      readOnlyHint: false,
      destructiveHint: true,
      openWorldHint: true,
    });
    // First, where MCP's ToolAnnotations has it.
    expect(Object.keys(listedAnnotations || {})[0]).toBe("title");
    // A tool's hints serve every connection, so listing it leaves them as they were.
    expect(hints).toEqual(writeToolAnnotations({ openWorld: true }));
    // Hints given a title of their own are listed with the tool's.
    expect(
      getListedToolAnnotations({
        title: "Create Incident",
        annotations: { ...hints, title: "Open an Incident" },
      })?.title,
    ).toBe("Create Incident");
    // A tool with no title has none to give: the check above flags it.
    expect(getListedToolAnnotations({ annotations: hints })).toBe(hints);
  });

  test("a tool is marked read-only exactly when the server lets a read-only sign-in call it", () => {
    const mismarked: Array<[string, unknown]> = listed()
      .filter((tool: Tool): boolean => {
        const readsOnly: boolean =
          RequestGate.getToolAccess(tool.name, tools) !== McpToolAccess.Write;

        return tool.annotations?.readOnlyHint !== readsOnly;
      })
      .map((tool: Tool): [string, unknown] => {
        return [tool.name, tool.annotations?.readOnlyHint];
      });

    expect(mismarked).toEqual([]);
  });

  test("a tool is marked destructive exactly when it changes something", () => {
    const mismarked: Array<[string, unknown, unknown]> = listed()
      .filter((tool: Tool): boolean => {
        return (
          tool.annotations?.destructiveHint !==
          (tool.annotations?.readOnlyHint === false)
        );
      })
      .map((tool: Tool): [string, unknown, unknown] => {
        return [
          tool.name,
          tool.annotations?.readOnlyHint,
          tool.annotations?.destructiveHint,
        ];
      });

    expect(mismarked).toEqual([]);

    // Writes of every kind: generated, and written by hand.
    const destructive: Array<string> = listed()
      .filter((tool: Tool): boolean => {
        return tool.annotations?.destructiveHint === true;
      })
      .map(nameOf);

    for (const name of [
      "create_incident",
      "update_incident",
      "delete_incident",
      "acknowledge_incident",
      "resolve_incident",
      "add_incident_note",
    ]) {
      expect([name, destructive.includes(name)]).toEqual([name, true]);
    }
  });

  test("a tool is open-world exactly when it reads public status pages, publishes what it writes, points OneUptime at an address outside it, emails outside the project, or changes a cloud account or a repository", () => {
    const openWorld: Array<string> = listed()
      .filter((tool: Tool): boolean => {
        return tool.annotations?.openWorldHint === true;
      })
      .map(nameOf);

    const reachesPastTheProject: Array<string> = tools
      .filter((tool: McpToolInfo): boolean => {
        return (
          isPublicStatusPageTool(tool.name) ||
          PUBLISHING_WORKFLOW_TOOLS.includes(tool.name) ||
          MAILING_WORKFLOW_TOOLS.includes(tool.name) ||
          OUTSIDE_ADDRESS_WORKFLOW_TOOLS.includes(tool.name) ||
          OUTSIDE_SYSTEM_WORKFLOW_TOOLS.includes(tool.name) ||
          (tool.annotations?.readOnlyHint === false &&
            isPublishedTable(tool.tableName)) ||
          // Making or changing one, not deleting it.
          ((tool.operation === OneUptimeOperation.Create ||
            tool.operation === OneUptimeOperation.Update) &&
            isOutsideAddressTable(tool.tableName))
        );
      })
      .map(nameOf);

    expect(openWorld).toEqual(reachesPastTheProject);

    // The writes OpenAI's plugin review flagged as reaching past the project.
    for (const name of [
      "get_public_status_page_overview",
      "create_status_page",
      "update_status_page",
      "create_status_page_announcement",
      "update_status_page_announcement",
      "create_incident",
      "update_incident",
      "create_incident_state_timeline",
      "create_incident_public_note",
      "update_incident_public_note",
      "create_scheduled_maintenance_event",
      "update_scheduled_maintenance_event",
      "create_scheduled_maintenance_state_timeline",
      "add_incident_note",
      "acknowledge_incident",
      "resolve_incident",
      "publish_status_page",
      "add_monitors_to_status_page",
      // It emails addresses outside the project.
      "invite_people",
      /*
       * They point OneUptime at an address outside it. OpenAI's plugin
       * review flagged the three monitor tools marked closed-world; a data
       * store and a BI tool are reached the same way, with what they are
       * given.
       */
      "create_monitor",
      "update_monitor",
      "set_up_website_monitoring",
      "create_data_store",
      "update_data_store",
      "create_bi_tool",
      "update_bi_tool",
    ]) {
      expect([name, openWorld.includes(name)]).toEqual([name, true]);
    }

    // Writes that stay inside the project, and reads of it.
    for (const name of [
      "create_alert",
      "add_alert_note",
      "resolve_alert",
      "create_incident_internal_note",
      // Deleting a monitor or a data store reaches nothing outside.
      "delete_monitor",
      "delete_data_store",
      "list_monitors",
      "update_team",
      "list_incidents",
      "oneuptime_whoami",
      // A service's recommended monitors read the project's own telemetry.
      "set_up_service_monitor",
      "set_up_paging",
      "add_to_on_call_policy",
      "set_how_to_reach_me",
      "who_is_told",
    ]) {
      expect([name, openWorld.includes(name)]).toEqual([name, false]);
    }
  });

  test("every update tool has a field to change besides the id", () => {
    const updates: Array<McpToolInfo> = tools.filter(
      (tool: McpToolInfo): boolean => {
        return tool.operation === OneUptimeOperation.Update;
      },
    );

    const idOnly: Array<string> = updates
      .filter((tool: McpToolInfo): boolean => {
        return (
          Object.keys(tool.inputSchema.properties || {}).filter(
            (field: string): boolean => {
              return field !== "id";
            },
          ).length === 0
        );
      })
      .map(nameOf);

    expect(idOnly).toEqual([]);
    expect(updates.map(nameOf)).toContain("update_incident");
    // An incident's link to an alert has nothing to change once it is made.
    expect(tools.map(nameOf)).toContain("get_incident_alert");
    expect(tools.map(nameOf)).not.toContain("update_incident_alert");
  });

  test("the check flags a tool that lacks any of them, and only that tool", () => {
    const inputSchema: Tool["inputSchema"] = { type: "object" };
    const reads: Tool["annotations"] = {
      readOnlyHint: true,
      destructiveHint: false,
      openWorldHint: false,
    };

    // A tool's hints when it reads, with the title it is named by there.
    const readsAs: (title: string) => Tool["annotations"] = (
      title: string,
    ): Tool["annotations"] => {
      return { title, ...reads };
    };

    expect(
      flaggedTools([
        { name: "no_title", inputSchema, annotations: reads },
        {
          name: "blank_title",
          title: "  ",
          inputSchema,
          annotations: readsAs("  "),
        },
        // A title only in annotations is not the tool's title.
        {
          name: "title_in_annotations",
          inputSchema,
          annotations: readsAs("Title In Annotations"),
        },
        // How every tool was listed when Claude's portal flagged them all.
        {
          name: "title_only_on_the_tool",
          title: "Title Only On The Tool",
          inputSchema,
          annotations: reads,
        },
        {
          name: "blank_title_annotation",
          title: "Blank Title Annotation",
          inputSchema,
          annotations: readsAs(" "),
        },
        // The same title is the same words, as they are written.
        {
          name: "title_in_other_words",
          title: "Title In Other Words",
          inputSchema,
          annotations: readsAs("Title in other words"),
        },
        { name: "no_annotations", title: "No Annotations", inputSchema },
        {
          name: "destructive_only",
          title: "Destructive Only",
          inputSchema,
          annotations: { title: "Destructive Only", destructiveHint: true },
        },
        // Enough for MCP, which reads the rest as their defaults, but not for ChatGPT.
        {
          name: "read_only_only",
          title: "Read Only Only",
          inputSchema,
          annotations: { title: "Read Only Only", readOnlyHint: true },
        },
        {
          name: "writes_without_saying_how",
          title: "Writes Without Saying How",
          inputSchema,
          annotations: {
            title: "Writes Without Saying How",
            readOnlyHint: false,
            openWorldHint: false,
          },
        },
        {
          name: "n".repeat(MAX_TOOL_NAME_LENGTH + 1),
          title: "Long Name",
          inputSchema,
          annotations: readsAs("Long Name"),
        },
        {
          name: "n".repeat(MAX_TOOL_NAME_LENGTH),
          title: "Longest Name",
          inputSchema,
          annotations: readsAs("Longest Name"),
        },
        {
          name: "reads",
          title: "Reads",
          inputSchema,
          annotations: readsAs("Reads"),
        },
        {
          name: "writes",
          title: "Writes",
          inputSchema,
          annotations: {
            title: "Writes",
            readOnlyHint: false,
            destructiveHint: true,
            openWorldHint: false,
          },
        },
      ]),
    ).toEqual([
      ["no_title", ["no title", "no title annotation"]],
      ["blank_title", ["no title", "no title annotation"]],
      ["title_in_annotations", ["no title"]],
      ["title_only_on_the_tool", ["no title annotation"]],
      ["blank_title_annotation", ["no title annotation"]],
      ["title_in_other_words", ["a title annotation other than its title"]],
      [
        "no_annotations",
        [
          "no title annotation",
          "no readOnlyHint",
          "no destructiveHint",
          "no openWorldHint",
        ],
      ],
      ["destructive_only", ["no readOnlyHint", "no openWorldHint"]],
      ["read_only_only", ["no destructiveHint", "no openWorldHint"]],
      ["writes_without_saying_how", ["no destructiveHint"]],
      [
        "n".repeat(MAX_TOOL_NAME_LENGTH + 1),
        [`a name longer than ${MAX_TOOL_NAME_LENGTH} characters`],
      ],
    ]);
  });
});
