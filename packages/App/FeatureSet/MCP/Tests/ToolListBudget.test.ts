/*
 * TOOLS/LIST STAYS SMALL ENOUGH TO LOAD.
 *
 * tools/list is one answer, and a client that does not defer its tools puts
 * every word of it in front of the model before anyone has asked anything. On
 * 2026-11-02 oneuptime.com answered it with 283 tools and 1,202,028 bytes,
 * about 300,000 tokens at four characters a token: more than most models hold.
 * The tools were not too many (Rootly lists about 255 in Claude's connector
 * directory); their schemas were too big. A list and a count tool each carried
 * every field of their model with its operators and an example, and the same
 * words were repeated on every tool.
 *
 * So a list and a count tool now say how to write a filter and leave the fields
 * to oneuptime_describe_resource, which an agent asks about one resource at a
 * time (Tests/DescribeResource), and generated schemas carry no examples.
 *
 * Every new model adds six tools, so this answer grows with the product. The
 * budget is what stops it growing back unnoticed: when a change goes over it,
 * make the tools say less, or raise it in the same change and say why. What is
 * said once in a helper costs an agent that needs it; what is said on a tool
 * costs every client on every connection.
 *
 * The answer is read the way a client reads it: through the MCP SDK's Client,
 * over an in-memory transport, and measured as the JSON that crosses the wire.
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
import { AjvJsonSchemaValidator } from "@modelcontextprotocol/sdk/validation/ajv-provider.js";
import { registerToolHandlers } from "../Handlers/ToolHandler";
import { McpServer, createMCPServerInstance } from "../Server/MCPServer";
import { DESCRIBE_RESOURCE_TOOL_NAME } from "../Tools/HelperTools";
import { generateAllTools } from "../Tools/ToolGenerator";
import {
  CORE_TOOLSET_MAX_TOOLS,
  filterToolsByToolsets,
} from "../Tools/Toolsets";
import McpCredentialUtil from "../Types/McpCredential";
import { McpToolInfo } from "../Types/McpTypes";
import ModelType from "../Types/ModelType";

/*
 * The budget for the whole answer: about 70,000 tokens at four bytes a token.
 * 250,000 on 2026-11-02; 260,000 on 2026-11-04, when Cloud Budget's six
 * tools (about 5,600 bytes) took the answer to 254,308, so AI agents manage
 * cloud budgets as people do (fu-cloud-costs); 280,000 on 2026-11-16, when
 * every database list tool's sort took a relation's field and { direction,
 * nulls } as the API does (#8840): 262 bytes on each of 54 list tools took
 * the answer from 259,929 to 274,077, so an agent can list incidents by
 * severity and put the undeclared last; 290,000 on 2026-11-19, when Ask
 * AI's setup actions became five tools of their own (4,672 bytes: set up
 * website monitoring, paging, a status page, monitors on one, and who is
 * told) and took the answer from 276,431 to 281,103, so an agent sets up a
 * monitor, who is paged and a status page with one call each, where
 * create_monitor alone takes some hundred lines of JSON (#7241). Kept at
 * 290,000 on 2026-11-20, when Ask AI's other four setup actions became
 * tools too (4,795 bytes: a service's recommended monitors, people added
 * to a policy, invitations, and How to Reach Me) and the two that make a
 * monitor said what it costs on the Free plan, which took the answer to
 * 284,919 (#10041, #9995). 300,000 on 2026-11-26, when Ask AI's Data
 * Security actions became ten tools (10,132 bytes: scrub a finding, judge
 * one, change an issue, set a store's owners, draft a rule from a sentence
 * and save it, respond on a store, Fix with AI, and read and decide OneUptime
 * AI's proposals) and took the answer from 286,206 to 296,338, so an agent
 * acts on Data Security as its buttons do, as the person signed in (#10378,
 * #10889). They were cut by 990 bytes first: the actions a response can take
 * are named once, in its schema, and a saved draft's fields say only which
 * kind of rule they belong to. 313,500 on 2026-11-26: Cloud Cost View,
 * Cloud Cost Group and Cloud Cost Line Item's eighteen tools (12,458 bytes,
 * #11006) had taken the answer past 300,000 with no word here, and Required
 * Tag's six tools (3,592 bytes, #11012) took it from 309,708 to 313,300, so
 * an agent allocates a cloud bill to teams and sets the tags a cloud's
 * resources must carry as people do. Those are generated, as every model's
 * are, and say each thing once - the create a model's required fields, in
 * its own words, an update nothing more - so there was nothing on them to
 * cut. The Data Security tools were cut by 726 bytes, by their own rule:
 * what an argument is, its schema says once (no description restates an
 * argument's values, no argument repeats its enum, no ID says it is an ID),
 * which took the answer to 312,574. The budget is that and a small margin,
 * not the 315,000 the Required Tag tools set. Cloud Tag Setting, the one
 * row of who is told about an untagged resource, has no tools. 315,000 on
 * 2026-11-27: Cloud Budget's create and update took twelve fields more
 * (#11008) - what a budget counts (a scope, a cost group, a filter), its
 * period, fiscal year and plan, its own unusual day, and who is told below
 * 100% - which took the answer past 313,500 to 314,246, so an agent makes a
 * quarterly budget for a cost group as people do. They are generated and
 * say each thing once; the amount's description was cut by 101 bytes first.
 * 320,500 the same day: Cloud Cost Report's six tools (#11009) took the
 * answer to 319,980 with no word here, so an agent schedules a cost report
 * as people do. They are generated too, with nothing on them to cut.
 * 320,250 later that day: the descriptions of our own models' columns that
 * a create tool still carried were cut where they said what the schema
 * already says, by 213 bytes - a budget's amount named the periods its
 * period's enum lists (#11008), a cost group's view (#11006) and a
 * compliance setting's resource said they were IDs, which their format
 * says, and a compliance setting's kind of resource and framework listed
 * the values their enums list (the framework's list had missed NSA/CISA
 * Hardening, which the enum has). That took the answer to 319,767; the
 * budget is that and a small margin. Kept at 320,250 on 2026-11-28: a cost
 * report's scope, period and cost basis, a cost group's split, a line
 * item's kind and repeat and a view's grouping now list their values
 * (6fd66defbef, e67ba4095bc), and a data store may be OpenSearch
 * (6e799311ccb), which took the answer to 320,346. Those enums are what
 * the API accepts, so the cut was where a description said them again: a
 * reconciliation's two measures, a custom data type's sensitivity and
 * oneuptime_help's topic, by 215 bytes, to 320,131. 355,000 on 2026-11-29
 * (#11689): six missing core SRE models joined the catalog (Service Level
 * Objective, On-Call Schedule, Workflow, Runbook, Service and Host: 36 CRUD
 * tools), plus get_setup_health, search_docs and read_docs, and DateTime and
 * Color fields now accept either a plain ISO-8601/hex string or the API's
 * {_type, value} envelope via anyOf — taking the full ?toolsets=all catalog to
 * ~351,228 bytes. At the same time, the default `/mcp` endpoint now serves the
 * curated `core` profile (<= 60 tools, <= 50,000 bytes, tested below), so IDE
 * clients like VS Code and Cursor stay well below their tool-count and token
 * limits out of the box. 357,000 on 2026-11-29 (#11669): Ask AI's three new
 * conversational setup actions joined MCP (set_up_monitor, set_up_slo, and
 * apply_setup_health_fix), trimmed by 746 bytes so no description restates
 * its enum, taking the full ?toolsets=all catalog to 355,369 bytes while the
 * default `core` profile stays well below 50,000 bytes. 372,000 on
 * 2026-12-02: every tool now names itself in its annotations too
 * (annotations.title, the same words as its title), as the Claude
 * Connectors Directory asks - its submission portal flagged all 57 tools of
 * the default listing "Missing title annotation". That is each of the 448
 * tools' title once more, 14,666 bytes, which took the answer from 356,831
 * to 371,497, and the default `core` listing from 58,042 to 59,637. The
 * title on the tool stays, as MCP's 2025-06-18 spec and ChatGPT name a tool
 * by it, so there was nothing to cut in exchange. The budget is that and a
 * small margin. 373,500 on 2026-12-02 (#12038): `oneuptime_call_read_tool`
 * joined the catalog as a strictly read-only cross-domain dispatcher for
 * agents on the default `core` profile (and `oneuptime_help` gained a one-line
 * mention of it), taking the full ?toolsets=all catalog (449 tools) from
 * 371,497 to 372,513 bytes. 381,000 on 2026-12-02 (#12110): collaborative
 * postmortems added IncidentPostmortemComment (6 CRUD tools, #12073) and
 * IncidentPostmortemVersion (5 tools, #12076) to the `incidents` toolset
 * (11 generated tools, 7,340 bytes), taking the full ?toolsets=all catalog
 * (460 tools) from 372,513 to 379,853 bytes while the default `core` profile
 * stayed unchanged. 413,000 on 2026-12-07 (#13201): 37 curated read-only SRE
 * & Analytics intelligence tools backed by OneUptime's internal `AIToolbox`
 * (`get_trace`, `baseline_anomaly`, `top_exceptions`, `log_histogram`,
 * `get_profile_hotspots`, `compare_profiles`, `recent_changes`,
 * `find_code_for_exception`, `query_slos`, timelines, investigations, and
 * resource/RUM/security analytics) joined the `sre` (alias `intelligence`)
 * toolset (31,502 bytes after compacting schema descriptions), taking
 * `?toolsets=all` (497 tools) from 379,853 to 411,355 bytes while the default
 * `core` profile swapped 6 redundant raw CRUD reads for the 6 flagship SRE
 * intelligence tools and stayed at 60 tools under 64,000 bytes. 421,000 on
 * 2026-12-07 (#13202): 9 curated closed-loop AI SRE and automation tools
 * (`list_ai_insights`, `list_code_tasks`, `list_auto_remediation_suggestions`,
 * `get_ai_outcomes`, `record_deployment`, `trigger_runbook`,
 * `trigger_workflow`, `confirm_or_dismiss_insight`, `start_code_task`, sharing
 * `get_ai_investigation` without duplication) joined the `closed-loop` (alias
 * `ai`) toolset (8,682 bytes), taking `?toolsets=all` (506 tools) from 411,355
 * to 420,037 bytes while the default `core` profile stayed unchanged at 60
 * tools under 64,000 bytes. 422,500 on 2026-12-07 (#13214):
 * `query_feature_flag_impact` joined the `sre` toolset (989 bytes) so agents
 * can inspect OpenTelemetry `feature_flag.*` variant regressions directly,
 * taking `?toolsets=all` (507 tools) from 420,037 to 421,026 bytes while the
 * default `core` profile stayed unchanged at 60 tools under 64,000 bytes.
 * 425,500 on 2026-12-07 (#13203): 2 external PR production-verification tools
 * (`watch_pull_request_in_production` and `get_pull_request_production_verdict`)
 * joined `closed-loop` (with the read-only verdict tool also in `sre`, 3,336
 * bytes total), taking `?toolsets=all` (509 tools) from 421,026 to 424,362
 * bytes while the default `core` profile stayed unchanged at 60 tools under
 * 64,000 bytes. 427,000 on 2026-12-11 (#13586): agentless host collection
 * gave Host ten fields a create or an update writes (its collection method,
 * protocol, address, port, TLS, probe, credential profile, trusted
 * fingerprint, interval and options), which `create_host` and `update_host`
 * each name and type with no description to trim (537 bytes apiece), taking
 * `?toolsets=all` (509 tools) from 424,678 to 425,752 bytes while the default
 * `core` profile, whose one Host tool is `list_hosts`, stayed unchanged.
 */
const MAX_TOOLS_LIST_BYTES: number = 427_000;

/*
 * The budget for the default curated `core` profile served at `/mcp`. 60,000
 * on 2026-12-01 (#11909): the ChatGPT and coding agent plugins connect to
 * `/mcp` with no ?toolsets=, so core is every tool they can call, and it
 * lacked eight that their skills and ChatGPT's review test cases call
 * (list_incident_states, create_monitor, set_up_service_monitor,
 * add_monitors_to_status_page, add_to_on_call_policy, set_how_to_reach_me,
 * invite_people and list_change_events). They took core from 46,749 bytes to
 * 58,042. Staying under 50,000 meant cutting 8,000 bytes from descriptions
 * that the full catalog serves too. Kept at 60,000 on 2026-12-02, when each
 * tool's title in its annotations, for the Claude Connectors Directory, took
 * core's 57 tools to 59,637 bytes. 64,000 on 2026-12-02 (#12038): `core`
 * filled its last three slots (57 -> 60 of 60 max) with
 * `oneuptime_call_read_tool`, `list_incident_internal_notes`, and
 * `list_monitor_status_events` so agents on default `/mcp` can read responder
 * notes, monitor outage timelines, and any other read-only resource across the
 * product without switching toolsets, taking core from 59,637 to 62,946 bytes.
 */
const MAX_CORE_TOOLS_LIST_BYTES: number = 64_000;

/*
 * The most any one tool may take of it. 5,500 on 2026-12-01 (#11910): a
 * create or update tool names and types every field of its model, so a
 * client can check a call, and Status Page has more fields than any other
 * model (76). Its visualTheme field (#11871: a type, a default and four
 * values, 95 bytes) took create_status_page to 5,078 bytes and
 * update_status_page to 5,043, with no description left to trim. Kept at
 * 5,500 on 2026-12-02, when the title in their annotations took them to
 * 5,107 and 5,072.
 */
const MAX_TOOL_BYTES: number = 5_500;

const LIST_OR_COUNT_TOOL: RegExp = /^(list|count)_/;

function bytesOf(value: unknown): number {
  return Buffer.byteLength(JSON.stringify(value), "utf8");
}

// Every key anywhere inside a JSON value.
function keysIn(value: unknown): Array<string> {
  if (!value || typeof value !== "object") {
    return [];
  }

  if (Array.isArray(value)) {
    return value.flatMap(keysIn);
  }

  return Object.entries(value as Record<string, unknown>).flatMap(
    ([key, member]: [string, unknown]): Array<string> => {
      return [key, ...keysIn(member)];
    },
  );
}

function nameOf(tool: { name: string }): string {
  return tool.name;
}

describe("tools/list stays small enough for a client to load", () => {
  const tools: Array<McpToolInfo> = generateAllTools();

  let listing: ListToolsResult | undefined;
  let mcpServer: McpServer | undefined;
  let client: Client | undefined;

  beforeAll(async () => {
    const [clientTransport, serverTransport]: [
      InMemoryTransport,
      InMemoryTransport,
    ] = InMemoryTransport.createLinkedPair();

    mcpServer = createMCPServerInstance();
    registerToolHandlers(mcpServer, tools, McpCredentialUtil.none());
    await mcpServer.connect(serverTransport);

    client = new Client({ name: "tool-list-budget-test", version: "1.0.0" });
    await client.connect(clientTransport);

    listing = await client.listTools();
  });

  afterAll(async () => {
    await client?.close();
    await mcpServer?.close();
  });

  const toolInfoByName: Map<string, McpToolInfo> = new Map(
    tools.map((tool: McpToolInfo): [string, McpToolInfo] => {
      return [tool.name, tool];
    }),
  );

  function listed(): Array<Tool> {
    return listing?.tools || [];
  }

  function listOrCountTools(): Array<Tool> {
    return listed().filter((tool: Tool): boolean => {
      const generated: McpToolInfo | undefined = toolInfoByName.get(tool.name);
      return Boolean(generated?.apiPath) && LIST_OR_COUNT_TOOL.test(tool.name);
    });
  }

  function findTool(name: string): Tool {
    const tool: Tool | undefined = listed().find((candidate: Tool): boolean => {
      return candidate.name === name;
    });

    if (!tool) {
      throw new Error(`Tool not found: ${name}`);
    }

    return tool;
  }

  test("reads every tool, so the budget measures the whole answer", () => {
    expect(listing?.nextCursor).toBeUndefined();
    expect(listed().map(nameOf)).toEqual(tools.map(nameOf));
    expect(listed().length).toBeGreaterThan(280);
    expect(listOrCountTools().length).toBeGreaterThan(100);
  });

  test(`the whole answer is at most ${MAX_TOOLS_LIST_BYTES} bytes`, () => {
    const bytes: number = bytesOf({ result: listing, jsonrpc: "2.0", id: 1 });

    // The biggest tools, in the failure: where to start cutting.
    const biggest: Array<string> = [...listed()]
      .sort((a: Tool, b: Tool): number => {
        return bytesOf(b) - bytesOf(a);
      })
      .slice(0, 5)
      .map((tool: Tool): string => {
        return `${tool.name}: ${bytesOf(tool)}`;
      });

    expect({ bytes, withinBudget: bytes <= MAX_TOOLS_LIST_BYTES }).toEqual({
      bytes,
      withinBudget: true,
    });
    expect(biggest).toHaveLength(5);
  });

  test(`no tool takes more than ${MAX_TOOL_BYTES} bytes of it`, () => {
    const overBudget: Array<[string, number]> = listed()
      .map((tool: Tool): [string, number] => {
        return [tool.name, bytesOf(tool)];
      })
      .filter(([, bytes]: [string, number]): boolean => {
        return bytes > MAX_TOOL_BYTES;
      });

    expect(overBudget).toEqual([]);
  });

  test("no tool's schema carries an example", () => {
    const withExamples: Array<string> = listed()
      .filter((tool: Tool): boolean => {
        return keysIn(tool.inputSchema).includes("example");
      })
      .map(nameOf);

    expect(withExamples).toEqual([]);
  });

  test("a list or count tool does not list its model's fields", () => {
    for (const tool of listOrCountTools()) {
      const query: Record<string, unknown> | undefined = tool.inputSchema
        .properties?.["query"] as Record<string, unknown> | undefined;

      expect([tool.name, query?.["properties"]]).toEqual([
        tool.name,
        undefined,
      ]);
      expect([tool.name, query?.["additionalProperties"]]).toEqual([
        tool.name,
        true,
      ]);
    }
  });

  test("a list or count tool says how a filter is written, and where the fields are", () => {
    for (const tool of listOrCountTools()) {
      const query: { description?: string } | undefined = tool.inputSchema
        .properties?.["query"] as { description?: string } | undefined;

      expect([tool.name, query?.description]).toEqual([
        tool.name,
        expect.stringContaining('{"_type":"GreaterThan","value":...}'),
      ]);
      expect(query?.description).toContain(DESCRIBE_RESOURCE_TOOL_NAME);
    }

    expect(listed().map(nameOf)).toContain(DESCRIBE_RESOURCE_TOOL_NAME);
  });

  test("a list tool still says which directions a sort takes", () => {
    const validator: AjvJsonSchemaValidator = new AjvJsonSchemaValidator();

    for (const tool of listOrCountTools().filter((tool: Tool): boolean => {
      return tool.name.startsWith("list_");
    })) {
      const check: (input: unknown) => { valid: boolean } =
        validator.getValidator(tool.inputSchema as never);

      expect([tool.name, check({ sort: { anyField: "DESC" } }).valid]).toEqual([
        tool.name,
        true,
      ]);
      expect([tool.name, check({ sort: { anyField: "UP" } }).valid]).toEqual([
        tool.name,
        false,
      ]);
    }
  });

  /*
   * A database list sorts through a relation and puts the records with no
   * value where it is told (#8840); a telemetry list orders by ASC or DESC
   * alone, all ClickHouse is asked. Said in the schema, not spelled out
   * field by field: ListToolsSortAsTheApiDoes holds each form to the API.
   */
  test("a database list tool's sort takes a relation's field and { direction, nulls }, and a telemetry one only a direction", () => {
    const validator: AjvJsonSchemaValidator = new AjvJsonSchemaValidator();
    let databaseLists: number = 0;
    let telemetryLists: number = 0;

    for (const tool of listOrCountTools().filter((tool: Tool): boolean => {
      return tool.name.startsWith("list_");
    })) {
      const check: (input: unknown) => { valid: boolean } =
        validator.getValidator(tool.inputSchema as never);
      const isTelemetry: boolean =
        tools.find((generated: McpToolInfo): boolean => {
          return generated.name === tool.name;
        })?.modelType === ModelType.Analytics;

      const takes: (sort: unknown) => boolean = (sort: unknown): boolean => {
        return check({ sort }).valid;
      };

      expect([
        tool.name,
        takes({ anyRelation: { anyField: "ASC" } }),
        takes({ anyField: { direction: "DESC", nulls: "LAST" } }),
      ]).toEqual([tool.name, !isTelemetry, !isTelemetry]);

      if (isTelemetry) {
        telemetryLists++;
      } else {
        databaseLists++;
      }
    }

    expect(databaseLists).toBeGreaterThan(50);
    expect(telemetryLists).toBeGreaterThan(5);
  });

  test("a create or update tool still names and types every field, so a client can check a call", () => {
    const validator: AjvJsonSchemaValidator = new AjvJsonSchemaValidator();

    const checkCreate: (input: unknown) => { valid: boolean } =
      validator.getValidator(findTool("create_incident").inputSchema as never);
    const checkUpdate: (input: unknown) => { valid: boolean } =
      validator.getValidator(findTool("update_incident").inputSchema as never);

    const title: string = "Database down";
    const incidentSeverityId: string = "550e8400-e29b-41d4-a716-446655440000";

    expect(checkCreate({ title, incidentSeverityId }).valid).toBe(true);
    // What the schema asks for is what it always asked for.
    expect(checkCreate({ title }).valid).toBe(false);
    expect(checkCreate({ title, incidentSeverityId, nope: 1 }).valid).toBe(
      false,
    );
    expect(checkUpdate({ id: incidentSeverityId, title }).valid).toBe(true);
    expect(checkUpdate({ id: incidentSeverityId, nope: 1 }).valid).toBe(false);
    expect(checkUpdate({ id: incidentSeverityId, title: 1 }).valid).toBe(false);
  });

  test("a create tool explains the fields a call cannot leave out, and an update tool leaves that to the helper", () => {
    const properties: (
      name: string,
    ) => Record<string, { description?: string }> = (
      name: string,
    ): Record<string, { description?: string }> => {
      return findTool(name).inputSchema.properties as Record<
        string,
        { description?: string }
      >;
    };

    expect(properties("create_incident")["title"]?.description).toBe(
      "Title of this incident.",
    );
    expect(
      properties("create_incident")["description"]?.description,
    ).toBeUndefined();
    expect(properties("update_incident")["title"]?.description).toBeUndefined();
    // An id is the one thing a call to update or delete cannot go without.
    expect(properties("update_incident")["id"]?.description).toContain("ID");

    for (const name of ["create_incident", "update_incident"]) {
      expect(findTool(name).description).toContain(DESCRIBE_RESOURCE_TOOL_NAME);
    }
  });

  test("a typed value accepts plain DateTime/Color strings as well as the API envelope", () => {
    const declaredAt: Record<string, unknown> | undefined = findTool(
      "create_incident",
    ).inputSchema.properties?.["declaredAt"] as
      | Record<string, unknown>
      | undefined;

    expect(declaredAt).toEqual({
      anyOf: [
        { type: "string" },
        {
          type: "object",
          properties: {
            _type: { type: "string", enum: ["DateTime"] },
            value: { type: "string" },
          },
          required: ["_type", "value"],
        },
      ],
    });

    const validator: AjvJsonSchemaValidator = new AjvJsonSchemaValidator();
    const checkIncident: (input: unknown) => { valid: boolean } =
      validator.getValidator(findTool("create_incident").inputSchema as never);
    const checkLabel: (input: unknown) => { valid: boolean } =
      validator.getValidator(findTool("update_label").inputSchema as never);

    expect(
      checkIncident({
        title: "Outage",
        incidentSeverityId: "550e8400-e29b-41d4-a716-446655440000",
        declaredAt: "2026-07-04T00:00:00Z",
      }).valid,
    ).toBe(true);
    expect(
      checkIncident({
        title: "Outage",
        incidentSeverityId: "550e8400-e29b-41d4-a716-446655440000",
        declaredAt: { _type: "DateTime", value: "2026-07-04T00:00:00Z" },
      }).valid,
    ).toBe(true);
    expect(
      checkLabel({
        id: "550e8400-e29b-41d4-a716-446655440000",
        color: "#ff0000",
      }).valid,
    ).toBe(true);
    expect(
      checkLabel({
        id: "550e8400-e29b-41d4-a716-446655440000",
        color: { _type: "Color", value: "#ff0000" },
      }).valid,
    ).toBe(true);
    expect(
      checkLabel({
        id: "550e8400-e29b-41d4-a716-446655440000",
        color: { _type: "Name", value: "#ff0000" },
      }).valid,
    ).toBe(false);
  });

  test("every tool's schema compiles, so a client that validates can use it", () => {
    const validator: AjvJsonSchemaValidator = new AjvJsonSchemaValidator();

    for (const tool of listed()) {
      expect(() => {
        return validator.getValidator(tool.inputSchema as never);
      }).not.toThrow();
    }
  });
});

describe("default core toolset stays small enough for IDE MCP clients", () => {
  const allTools: Array<McpToolInfo> = generateAllTools();
  const coreTools: Array<McpToolInfo> = filterToolsByToolsets(allTools, [
    "core",
  ]);

  let listing: ListToolsResult | undefined;
  let mcpServer: McpServer | undefined;
  let client: Client | undefined;

  beforeAll(async () => {
    const [clientTransport, serverTransport]: [
      InMemoryTransport,
      InMemoryTransport,
    ] = InMemoryTransport.createLinkedPair();

    mcpServer = createMCPServerInstance();
    registerToolHandlers(
      mcpServer,
      allTools,
      McpCredentialUtil.none(),
      coreTools,
    );
    await mcpServer.connect(serverTransport);

    client = new Client({
      name: "core-toolset-budget-test",
      version: "1.0.0",
    });
    await client.connect(clientTransport);

    listing = await client.listTools();
  });

  afterAll(async () => {
    await client?.close();
    await mcpServer?.close();
  });

  test(`core toolset lists at most ${CORE_TOOLSET_MAX_TOOLS} tools`, () => {
    const listedTools: Array<Tool> = listing?.tools || [];
    expect(listedTools.length).toBeGreaterThanOrEqual(40);
    expect(listedTools.length).toBeLessThanOrEqual(CORE_TOOLSET_MAX_TOOLS);
  });

  test(`core toolset answer is at most ${MAX_CORE_TOOLS_LIST_BYTES} bytes`, () => {
    const bytes: number = bytesOf({ result: listing, jsonrpc: "2.0", id: 1 });
    expect({ bytes, withinBudget: bytes <= MAX_CORE_TOOLS_LIST_BYTES }).toEqual(
      {
        bytes,
        withinBudget: true,
      },
    );
  });
});
