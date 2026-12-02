/**
 * Workflow Tools
 * Hand-written tools that encapsulate common incident-response workflows so
 * agents do not need insider knowledge of OneUptime's data model (e.g. that
 * resolving an incident means creating an IncidentStateTimeline row pointing
 * at the project's "Resolved" state).
 */

import { McpToolInfo, JSONSchema } from "../Types/McpTypes";
import OneUptimeOperation from "../Types/OneUptimeOperation";
import {
  readOnlyToolAnnotations,
  writeToolAnnotations,
} from "./ToolAnnotations";
import ModelType from "../Types/ModelType";
import OneUptimeApiService from "../Services/OneUptimeApiService";
import { requireString, requireUuid } from "./ToolArguments";
import { CALL_READ_TOOL_NAME, getCallReadToolDefinition } from "./CallReadTool";
import {
  MOVE_IN_LIST_TOOL_NAME,
  getMoveInListToolDefinition,
  moveInList,
} from "./MoveInList";
import {
  SETUP_TOOL_DEFINITIONS,
  handleSetupTool,
  isSetupTool,
} from "./SetupTools";
import {
  DATA_SECURITY_TOOL_DEFINITIONS,
  DataSecurityToolDefinition,
  handleDataSecurityTool,
  isDataSecurityTool,
} from "./DataSecurityTools";
import McpCredentialUtil, {
  McpCredential,
  McpCredentialInput,
  McpCredentialType,
} from "../Types/McpCredential";
import { JSONObject, JSONArray } from "Common/Types/JSON";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { DATA_OBSERVABILITY_API_ROUTES } from "Common/Types/DataObservability/DataObservabilityApiTypes";
import { readDataLineageDepth } from "Common/Types/DataObservability/DataTableLineage";
import AcknowledgedStateUtil from "Common/Utils/AcknowledgedState";
import { StateListType } from "Common/Utils/StateOrder";

type StateFlag = "isAcknowledgedState" | "isResolvedState";

interface WorkflowToolDefinition {
  name: string;
  title: string;
  description: string;
  inputSchema: JSONSchema;
  readOnly: boolean;
  /*
   * What it writes is published, as a write to one of
   * ToolAnnotations' PUBLISHED_TABLE_NAMES is: an incident's new state, or
   * a public note, shown on the status page and sent to its subscribers.
   */
  published?: boolean;
  /*
   * It emails addresses outside the project, as invite_people's
   * invitations do (#10041): open-world, as a published write is.
   */
  mailsOutsideProject?: boolean;
  /*
   * It points OneUptime at an address outside it, as create_monitor does:
   * set_up_website_monitoring's monitor checks the address it is given.
   * Open-world, as a published write is.
   */
  pointsOutside?: boolean;
}

const WORKFLOW_TOOL_DEFINITIONS: WorkflowToolDefinition[] = [
  {
    name: "acknowledge_incident",
    title: "Acknowledge Incident",
    description:
      "Acknowledge an incident: marks it as being worked on by moving it to the project's 'Acknowledged' state. Equivalent to pressing 'Acknowledge' in the OneUptime dashboard. An incident that is already acknowledged - in the Acknowledged state, a state placed after it, or resolved - is left as it is.",
    inputSchema: {
      type: "object",
      properties: {
        incidentId: {
          type: "string",
          description:
            "UUID of the incident to acknowledge. Use list_incidents to find it.",
        },
      },
      required: ["incidentId"],
      additionalProperties: false,
    },
    readOnly: false,
    published: true,
  },
  {
    name: "resolve_incident",
    title: "Resolve Incident",
    description:
      "Resolve an incident: moves it to the project's 'Resolved' state. Equivalent to pressing 'Resolve' in the OneUptime dashboard.",
    inputSchema: {
      type: "object",
      properties: {
        incidentId: {
          type: "string",
          description:
            "UUID of the incident to resolve. Use list_incidents to find it.",
        },
      },
      required: ["incidentId"],
      additionalProperties: false,
    },
    readOnly: false,
    published: true,
  },
  {
    name: "acknowledge_alert",
    title: "Acknowledge Alert",
    description:
      "Acknowledge an alert: marks it as being worked on by moving it to the project's 'Acknowledged' state. An alert that is already acknowledged - in the Acknowledged state, a state placed after it, or resolved - is left as it is.",
    inputSchema: {
      type: "object",
      properties: {
        alertId: {
          type: "string",
          description:
            "UUID of the alert to acknowledge. Use list_alerts to find it.",
        },
      },
      required: ["alertId"],
      additionalProperties: false,
    },
    readOnly: false,
  },
  {
    name: "resolve_alert",
    title: "Resolve Alert",
    description:
      "Resolve an alert: moves it to the project's 'Resolved' state.",
    inputSchema: {
      type: "object",
      properties: {
        alertId: {
          type: "string",
          description:
            "UUID of the alert to resolve. Use list_alerts to find it.",
        },
      },
      required: ["alertId"],
      additionalProperties: false,
    },
    readOnly: false,
  },
  {
    name: "add_incident_note",
    title: "Add Incident Note",
    description:
      "Add a note to an incident. Only the people who can see the incident in OneUptime can read an internal note; public notes are posted to the status page for subscribers/customers. Markdown is supported.",
    inputSchema: {
      type: "object",
      properties: {
        incidentId: {
          type: "string",
          description: "UUID of the incident to annotate.",
        },
        note: {
          type: "string",
          description: "The note content (Markdown supported).",
        },
        visibility: {
          type: "string",
          enum: ["internal", "public"],
          description:
            "Where the note is visible: 'internal' (only the people who can see the incident, default) or 'public' (posted to the status page).",
          default: "internal",
        },
      },
      required: ["incidentId", "note"],
      additionalProperties: false,
    },
    readOnly: false,
    // A public note is; an internal one is not, but the tool can post either.
    published: true,
  },
  {
    name: "add_alert_note",
    title: "Add Alert Note",
    description:
      "Add an internal note to an alert. Only the people who can see the alert in OneUptime can read it. Markdown is supported.",
    inputSchema: {
      type: "object",
      properties: {
        alertId: {
          type: "string",
          description: "UUID of the alert to annotate.",
        },
        note: {
          type: "string",
          description: "The note content (Markdown supported).",
        },
      },
      required: ["alertId", "note"],
      additionalProperties: false,
    },
    readOnly: false,
  },
  {
    name: "get_data_table_freshness",
    title: "Get Data Table Freshness",
    description:
      "Whether a table Data Observability watches is fresh, before you use its data: fresh or late by its own learned rhythm, when it last changed and how often it usually does, its open alerts, the pipelines that write it with how their latest run went, and the data products it is part of. Pass table: its schema.table key (public.orders), its name alone (orders), or its ID. A name several databases share answers with each match. Read-only.",
    inputSchema: {
      type: "object",
      properties: {
        table: {
          type: "string",
          description:
            "The table: its schema.table key (public.orders), its name alone (orders), or its ID.",
        },
      },
      required: ["table"],
      additionalProperties: false,
    },
    readOnly: true,
  },
  {
    name: "get_data_table_lineage",
    title: "Get Data Table Lineage",
    description:
      "What a table Data Observability watches is built from and what is built from it, before you change it or trust its data: the tables upstream and downstream, several steps each way, that are late, dropped, have open alerts, or whose pipeline failed its last run - nearest first, with how many steps away and the tables between - then the rest, the pipelines that load the upstream tables from outside with their latest run, and the BI dashboards built on it. Pass table: its schema.table key (public.orders), its name alone (orders), or its ID; and depth: the steps each way, 1 to 5 (default 3). A name several databases share answers with each match. Read-only.",
    inputSchema: {
      type: "object",
      properties: {
        table: {
          type: "string",
          description:
            "The table: its schema.table key (public.orders), its name alone (orders), or its ID.",
        },
        depth: {
          type: "number",
          description:
            "How many steps each way (default 3, max 5). Ask with more when the answer says the lineage goes on.",
        },
      },
      required: ["table"],
      additionalProperties: false,
    },
    readOnly: true,
  },
  {
    name: "oneuptime_whoami",
    title: "Who Am I",
    description:
      "Get the project your credentials belong to (ID and name), and - when signed in with OAuth - who you are signed in as and whether you may make changes. Call this first to understand your context. Note: create tools infer projectId from your credentials automatically, so you never need to pass it.",
    inputSchema: {
      type: "object",
      properties: {},
      additionalProperties: false,
    },
    readOnly: true,
  },
  {
    name: "get_setup_health",
    title: "Get Setup Health",
    description:
      "Check what is misconfigured or missing in this project (monitors with no on-call policy, unverified notification methods, disconnected probes, status pages without monitors) and the recommended fix for each finding. Read-only.",
    inputSchema: {
      type: "object",
      properties: {
        refresh: {
          type: "boolean",
          description:
            "Recompute findings instead of returning cached results.",
        },
      },
      additionalProperties: false,
    },
    readOnly: true,
  },
];

/*
 * Every workflow tool: the ones above, the move of a row of an ordered
 * list (MoveInList), whose resources are read off the models - so built the
 * first time it is asked for, once the models are there to read - and Ask
 * AI's setup actions, one call each (SetupTools, #7241).
 */
let workflowToolDefinitions: Array<WorkflowToolDefinition> | null = null;

function getWorkflowToolDefinitions(): Array<WorkflowToolDefinition> {
  if (!workflowToolDefinitions) {
    workflowToolDefinitions = [
      ...WORKFLOW_TOOL_DEFINITIONS,
      getCallReadToolDefinition(),
      getMoveInListToolDefinition(),
      ...SETUP_TOOL_DEFINITIONS,
      /*
       * Ask AI's Data Security actions and their two reads (#10378, #10889):
       * one that changes a store in its cloud, or opens a pull request,
       * reaches outside the project.
       */
      ...DATA_SECURITY_TOOL_DEFINITIONS.map(
        (definition: DataSecurityToolDefinition): WorkflowToolDefinition => {
          return {
            name: definition.name,
            title: definition.title,
            description: definition.description,
            inputSchema: definition.inputSchema,
            readOnly: definition.readOnly,
            pointsOutside: definition.reachesOutside === true,
          };
        },
      ),
    ];
  }

  return workflowToolDefinitions;
}

/**
 * Generate workflow tools
 */
export function generateWorkflowTools(): McpToolInfo[] {
  return getWorkflowToolDefinitions().map(
    (definition: WorkflowToolDefinition): McpToolInfo => {
      return {
        name: definition.name,
        title: definition.title,
        description: definition.description,
        inputSchema: definition.inputSchema,
        annotations: definition.readOnly
          ? readOnlyToolAnnotations()
          : writeToolAnnotations({
              openWorld:
                definition.published === true ||
                definition.mailsOutsideProject === true ||
                definition.pointsOutside === true,
            }),
        modelName: "Workflow",
        operation: definition.readOnly
          ? OneUptimeOperation.Read
          : OneUptimeOperation.Create,
        modelType: ModelType.Database,
        singularName: definition.title,
        pluralName: definition.title,
        tableName: "Workflow",
        apiPath: "",
      };
    },
  );
}

/**
 * Check if a tool is a workflow tool (requires an API key or a sign-in)
 */
export function isWorkflowTool(toolName: string): boolean {
  return getWorkflowToolDefinitions().some(
    (definition: WorkflowToolDefinition) => {
      return definition.name === toolName;
    },
  );
}

/**
 * Whether a workflow tool only reads. The rest change something, which a
 * client that signed in read-only may not do.
 */
export function isReadOnlyWorkflowTool(toolName: string): boolean {
  return getWorkflowToolDefinitions().some(
    (definition: WorkflowToolDefinition) => {
      return definition.name === toolName && definition.readOnly;
    },
  );
}

/**
 * Handle workflow tool execution. Returns a response envelope object;
 * errors are thrown and surfaced by the caller as isError tool results.
 */
export async function handleWorkflowTool(
  toolName: string,
  args: Record<string, unknown>,
  // An API key (a bare string) or an OAuth credential. See Types/McpCredential.
  credential: McpCredentialInput,
): Promise<JSONObject> {
  switch (toolName) {
    case "acknowledge_incident":
      return changeState({
        kind: "incident",
        id: requireUuid(args, "incidentId"),
        flag: "isAcknowledgedState",
        credential,
      });
    case "resolve_incident":
      return changeState({
        kind: "incident",
        id: requireUuid(args, "incidentId"),
        flag: "isResolvedState",
        credential,
      });
    case "acknowledge_alert":
      return changeState({
        kind: "alert",
        id: requireUuid(args, "alertId"),
        flag: "isAcknowledgedState",
        credential,
      });
    case "resolve_alert":
      return changeState({
        kind: "alert",
        id: requireUuid(args, "alertId"),
        flag: "isResolvedState",
        credential,
      });
    case "add_incident_note":
      return addIncidentNote(args, credential);
    case "add_alert_note":
      return addAlertNote(args, credential);
    case "get_data_table_freshness":
      return getDataTableFreshness(args, credential);
    case "get_data_table_lineage":
      return getDataTableLineage(args, credential);
    case "oneuptime_whoami":
      return whoami(credential);
    case "get_setup_health":
      return getSetupHealth(args, credential);
    case CALL_READ_TOOL_NAME:
      throw new Error(
        `${CALL_READ_TOOL_NAME} must be dispatched through ToolHandler.`,
      );
    case MOVE_IN_LIST_TOOL_NAME:
      return moveInList(args, credential);
    default:
      if (isSetupTool(toolName)) {
        return handleSetupTool(toolName, args, credential);
      }

      if (isDataSecurityTool(toolName)) {
        return handleDataSecurityTool(toolName, args, credential);
      }

      throw new Error(`Unknown workflow tool: ${toolName}`);
  }
}

/**
 * The rows of a list response.
 *
 * The API client hands a list back as the rows themselves: HTTPResponse
 * unwraps the `{ data, count, skip, limit }` envelope a get-list endpoint
 * answers with, so `makeAuthenticatedApiCall` returns the array. Reading
 * `.data` off that array finds nothing - which made every list these tools
 * read look empty ("no project visible", "could not find the Acknowledged
 * state") whatever the caller was allowed to see. The envelope is still
 * accepted, for a caller that passes one through untouched.
 */
function listRows(response: unknown): JSONArray {
  if (Array.isArray(response)) {
    return response as JSONArray;
  }

  const wrapped: unknown = (response as JSONObject | null | undefined)?.[
    "data"
  ];

  return Array.isArray(wrapped) ? (wrapped as JSONArray) : [];
}

/**
 * Look up the project's state row (e.g. Acknowledged / Resolved) for
 * incidents or alerts.
 */
async function findStateId(data: {
  kind: "incident" | "alert";
  flag: StateFlag;
  credential: McpCredentialInput;
}): Promise<{
  stateId: string;
  stateName: string;
  stateOrder: number | undefined;
}> {
  const statePath: string =
    data.kind === "incident" ? "/incident-state" : "/alert-state";

  /*
   * The project's acknowledged or resolved state: the first from the top
   * that carries the flag - the one the dashboard's Acknowledge and Resolve
   * move a record into (Common/Utils/ResolvedState).
   */
  const response: unknown = await OneUptimeApiService.makeAuthenticatedApiCall({
    method: "POST",
    path: `/api${statePath}/get-list`,
    body: {
      query: { [data.flag]: true },
      select: { _id: true, name: true, order: true },
      sort: { order: SortOrder.Ascending },
      skip: 0,
      limit: 1,
    } as JSONObject,
    credential: data.credential,
  });

  const rows: JSONArray = listRows(response);
  const firstRow: JSONObject | undefined = rows[0] as JSONObject | undefined;

  if (!firstRow || !firstRow["_id"]) {
    const friendlyFlag: string =
      data.flag === "isAcknowledgedState" ? "Acknowledged" : "Resolved";
    throw new Error(
      `Could not find the project's '${friendlyFlag}' ${data.kind} state. ${describeCaller(data.credential)} may lack permission to read ${data.kind} states.`,
    );
  }

  return {
    stateId: firstRow["_id"] as string,
    stateName: (firstRow["name"] as string) || "",
    stateOrder:
      typeof firstRow["order"] === "number"
        ? (firstRow["order"] as number)
        : undefined,
  };
}

/**
 * The state an incident or alert is in now - its id, name, place and flags -
 * or null when the record could not be read (the write that follows then
 * gets the API's own answer).
 */
async function findCurrentState(data: {
  kind: "incident" | "alert";
  id: string;
  credential: McpCredentialInput;
}): Promise<JSONObject | null> {
  const stateRelation: string =
    data.kind === "incident" ? "currentIncidentState" : "currentAlertState";

  const response: unknown = await OneUptimeApiService.makeAuthenticatedApiCall({
    method: "POST",
    path: `/api/${data.kind}/get-list`,
    body: {
      query: { _id: data.id },
      select: {
        _id: true,
        [stateRelation]: {
          _id: true,
          name: true,
          order: true,
          isAcknowledgedState: true,
          isResolvedState: true,
        },
      },
      skip: 0,
      limit: 1,
    } as JSONObject,
    credential: data.credential,
  });

  const record: JSONObject | undefined = listRows(response)[0] as
    | JSONObject
    | undefined;
  const state: unknown = record?.[stateRelation];

  return state && typeof state === "object" && !Array.isArray(state)
    ? (state as JSONObject)
    : null;
}

/**
 * Acknowledge/resolve an incident or alert by creating a state timeline
 * entry — the same thing the OneUptime dashboard does.
 */
async function changeState(data: {
  kind: "incident" | "alert";
  id: string;
  flag: StateFlag;
  credential: McpCredentialInput;
}): Promise<JSONObject> {
  const { stateId, stateName, stateOrder } = await findStateId({
    kind: data.kind,
    flag: data.flag,
    credential: data.credential,
  });

  /*
   * Acknowledge is for a record not acknowledged yet - by the one rule
   * (Common/Utils/AcknowledgedState): one in the Acknowledged state, a state
   * placed after it ("Investigating") or a resolved one already is, and
   * moving it to Acknowledged would move it back up its list. Such a record
   * is left as it is, as the dashboard, Slack and Microsoft Teams leave it.
   */
  if (data.flag === "isAcknowledgedState") {
    const currentState: JSONObject | null = await findCurrentState({
      kind: data.kind,
      id: data.id,
      credential: data.credential,
    });

    if (
      currentState &&
      AcknowledgedStateUtil.isStateAcknowledged({
        list:
          data.kind === "incident"
            ? StateListType.IncidentState
            : StateListType.AlertState,
        states: [
          {
            _id: stateId,
            order: stateOrder,
            isAcknowledgedState: true,
          },
        ],
        state: currentState,
      })
    ) {
      const currentName: string =
        (currentState["name"] as string) || "its current state";

      throw new Error(
        `${data.kind === "incident" ? "Incident" : "Alert"} ${data.id} is already acknowledged: it is in '${currentName}', which is '${stateName}' or a state after it. It was left as it is.`,
      );
    }
  }

  const timelinePath: string =
    data.kind === "incident"
      ? "/incident-state-timeline"
      : "/alert-state-timeline";
  const idField: string = data.kind === "incident" ? "incidentId" : "alertId";
  const stateField: string =
    data.kind === "incident" ? "incidentStateId" : "alertStateId";

  await OneUptimeApiService.makeAuthenticatedApiCall({
    method: "POST",
    path: `/api${timelinePath}`,
    body: {
      data: {
        [idField]: data.id,
        [stateField]: stateId,
      },
    } as JSONObject,
    credential: data.credential,
  });

  return {
    success: true,
    operation: toolNameForState(data.kind, data.flag),
    [idField]: data.id,
    newState: stateName,
    message: `${data.kind === "incident" ? "Incident" : "Alert"} moved to state '${stateName}'.`,
  } as JSONObject;
}

function toolNameForState(kind: "incident" | "alert", flag: StateFlag): string {
  const verb: string =
    flag === "isAcknowledgedState" ? "acknowledge" : "resolve";
  return `${verb}_${kind}`;
}

async function addIncidentNote(
  args: Record<string, unknown>,
  credential: McpCredentialInput,
): Promise<JSONObject> {
  const incidentId: string = requireUuid(args, "incidentId");
  const note: string = requireString(args, "note");
  const visibility: string =
    (args["visibility"] as string) === "public" ? "public" : "internal";

  const path: string =
    visibility === "public"
      ? "/api/incident-public-note"
      : "/api/incident-internal-note";

  const created: unknown = await OneUptimeApiService.makeAuthenticatedApiCall({
    method: "POST",
    path,
    body: {
      data: {
        incidentId,
        note,
      },
    } as JSONObject,
    credential,
  });

  return {
    success: true,
    operation: "add_incident_note",
    incidentId,
    visibility,
    noteId: ((created as JSONObject)?.["_id"] as string) || null,
    message:
      visibility === "public"
        ? "Public note posted — it is visible on the status page."
        : "Internal note added — only the people who can see the incident can read it.",
  } as JSONObject;
}

async function addAlertNote(
  args: Record<string, unknown>,
  credential: McpCredentialInput,
): Promise<JSONObject> {
  const alertId: string = requireUuid(args, "alertId");
  const note: string = requireString(args, "note");

  const created: unknown = await OneUptimeApiService.makeAuthenticatedApiCall({
    method: "POST",
    path: "/api/alert-internal-note",
    body: {
      data: {
        alertId,
        note,
      },
    } as JSONObject,
    credential,
  });

  return {
    success: true,
    operation: "add_alert_note",
    alertId,
    noteId: ((created as JSONObject)?.["_id"] as string) || null,
    message: "Internal note added to the alert.",
  } as JSONObject;
}

/**
 * Whether a watched table is fresh, from Data Observability's own route
 * (/api/data-observability/tables/freshness), read as the caller: one
 * answer per table the name matches, each with a sentence an agent can quote.
 */
async function getDataTableFreshness(
  args: Record<string, unknown>,
  credential: McpCredentialInput,
): Promise<JSONObject> {
  const table: string = requireString(args, "table");

  const response: unknown = await OneUptimeApiService.makeAuthenticatedApiCall({
    method: "POST",
    path: "/api/data-observability/tables/freshness",
    body: { table } as JSONObject,
    credential,
  });
  const tables: JSONArray =
    ((response as JSONObject | null)?.["tables"] as JSONArray | undefined) ||
    [];

  return {
    success: true,
    operation: "get_data_table_freshness",
    table,
    matches: tables.length,
    tables,
    message:
      tables.length === 0
        ? `No table Data Observability watches is called "${table}".`
        : tables
            .map((row: unknown): string => {
              return String((row as JSONObject)["answer"] || "");
            })
            .join("\n"),
  } as JSONObject;
}

/**
 * What a watched table is built from and what is built from it, from Data
 * Observability's own route (/api/data-observability/tables/lineage/answer),
 * read as the caller: one answer per table the name matches, each told in
 * lines an agent can quote - problems first.
 *
 * The lineage is the message. Each match is listed by its ID, name and
 * database only, to ask about one of them again: the route's own structure
 * of the lineage tells the same tables again, at twice the length, and an
 * MCP client reads every byte of a result into its model's context.
 */
async function getDataTableLineage(
  args: Record<string, unknown>,
  credential: McpCredentialInput,
): Promise<JSONObject> {
  const table: string = requireString(args, "table");
  const depth: number = readDataLineageDepth(args["depth"]);

  const response: unknown = await OneUptimeApiService.makeAuthenticatedApiCall({
    method: "POST",
    path: `/api${DATA_OBSERVABILITY_API_ROUTES.tableLineageAnswer}`,
    body: { table, depth } as JSONObject,
    credential,
  });
  const tables: Array<JSONObject> = (
    ((response as JSONObject | null)?.["tables"] as JSONArray | undefined) || []
  ).map((row: unknown): JSONObject => {
    return (row as JSONObject | null) || {};
  });
  const answers: Array<string> = tables.map((row: JSONObject): string => {
    return String(row["answer"] || "");
  });

  return {
    success: true,
    operation: "get_data_table_lineage",
    table,
    depth,
    matches: tables.length,
    tables: tables.map((row: JSONObject): JSONObject => {
      return {
        dataAssetId: (row["dataAssetId"] as string | undefined) || null,
        name: (row["name"] as string | undefined) || null,
        database: (row["database"] as string | undefined) || null,
      };
    }),
    message:
      tables.length === 0
        ? `No table Data Observability watches is called "${table}".`
        : [
            ...(tables.length > 1
              ? [
                  `${tables.length} watched tables are called "${table}". The lineage of each:`,
                ]
              : []),
            ...answers,
          ].join("\n\n"),
  } as JSONObject;
}

/**
 * How to refer to the caller in a message an agent will read: by the kind of
 * credential it holds, so the advice that follows ("ask an admin to grant the
 * key…", "your account lacks…") points at the right thing to fix.
 */
function describeCaller(input: McpCredentialInput): string {
  return McpCredentialUtil.isOAuth(input) ? "Your account" : "The API key";
}

/**
 * Return the project the credential is scoped to. Project is tenant-scoped by
 * _id, so a project-scoped key - or a sign-in, which is for one project -
 * sees exactly its own project.
 */
async function whoami(input: McpCredentialInput): Promise<JSONObject> {
  const credential: McpCredential = McpCredentialUtil.from(input);

  const response: unknown = await OneUptimeApiService.makeAuthenticatedApiCall({
    method: "POST",
    path: "/api/project/get-list",
    body: {
      query: {},
      select: { _id: true, name: true },
      skip: 0,
      limit: 10,
    } as JSONObject,
    credential: input,
  });

  const rows: JSONArray = listRows(response);
  const projects: JSONArray = rows.map((row: unknown): JSONObject => {
    const projectRow: JSONObject = row as JSONObject;
    return {
      projectId: projectRow["_id"] || null,
      projectName: projectRow["name"] || null,
    };
  });

  if (credential.type === McpCredentialType.OAuth) {
    const canWrite: boolean = McpCredentialUtil.canWrite(credential);

    return {
      success: true,
      operation: "oneuptime_whoami",
      projects,
      authentication: "oauth",
      signedInAs: {
        email: credential.principal.user.email.toString(),
        name: credential.principal.user.name,
      },
      client: credential.principal.grant.name || null,
      access: canWrite ? "read-and-write" : "read-only",
      message:
        (projects.length > 0
          ? "You are signed in with OAuth and act as this OneUptime user in the project above, with that user's permissions. projectId is inferred automatically on create operations."
          : "You are signed in with OAuth, but this user cannot read the project - their teams may not grant read permission on Project.") +
        (canWrite
          ? ""
          : " This connection is read-only: tools that create, update, delete, acknowledge or resolve will be refused until the user authorizes read and write access."),
    } as JSONObject;
  }

  return {
    success: true,
    operation: "oneuptime_whoami",
    projects,
    message:
      projects.length > 0
        ? "These are the project(s) your API key can access. projectId is inferred automatically on create operations."
        : "No project visible to this API key — it may lack read permission on Project.",
  } as JSONObject;
}

/**
 * Fetch the project's Setup Health findings (misconfigurations and recommended
 * fixes) via GET /api/setup-health.
 */
async function getSetupHealth(
  args: Record<string, unknown>,
  credential: McpCredentialInput,
): Promise<JSONObject> {
  const refresh: boolean = args["refresh"] === true;

  const response: unknown = await OneUptimeApiService.makeAuthenticatedApiCall({
    method: "GET",
    path: "/api/setup-health",
    ...(refresh ? { params: { refresh: "true" } } : {}),
    credential,
    toolName: "get_setup_health",
  });

  return {
    success: true,
    operation: "get_setup_health",
    data: response as JSONObject,
  } as JSONObject;
}
