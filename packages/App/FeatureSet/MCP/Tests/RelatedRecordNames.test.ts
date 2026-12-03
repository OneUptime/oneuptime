/*
 * AN INCIDENT SAYS, BY NAME, WHICH STATE IT IS IN AND HOW SEVERE IT IS.
 *
 * On 2 Dec 2026 ChatGPT's default model, connected to a demo project and
 * asked "Which incidents in my OneUptime project are still open?", listed two
 * resolved incidents under "Open incidents", headed its answer "3 open" and
 * wrote "Severity: Not yet mapped to its name". list_incidents gave each
 * incident's state and severity as IDs alone: the default select asked for
 * the relations as `true`, which the API answers with the related record's
 * ID (SelectUtil.sanitizeSelect). A model that thought first called
 * list_incident_states and matched the IDs itself; one that did not, did not.
 *
 * Now a relation to a state, a status or a severity is selected with the
 * fields that say what it is (SelectFieldGenerator
 * .NAMING_FIELDS_OF_RELATED_TABLES). These hold:
 *
 *   - what the MCP server asks the API for: by default, and when an agent's
 *     own select names such a relation or the field that holds its ID;
 *   - that the API's own permission layer takes it from a project API key
 *     holding Viewer, and leaves none of the names out;
 *   - what an agent reads: list_incidents, list_alerts and list_monitors,
 *     called through the MCP client against that permission layer and a
 *     store that answers the columns it lets through, name each record's
 *     state or status, and severity;
 *   - that every field named this way is one a relation reads for every
 *     reader of the record, so naming it never makes a read fail.
 */

import {
  afterEach,
  beforeAll,
  beforeEach,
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
import { registerToolHandlers } from "../Handlers/ToolHandler";
import { McpServer, createMCPServerInstance } from "../Server/MCPServer";
import OneUptimeApiService, {
  OneUptimeApiError,
} from "../Services/OneUptimeApiService";
import {
  generateAllFieldsSelect,
  getNamingFieldsOfRelation,
  NAMING_FIELDS_OF_RELATED_TABLES,
  withRelatedRecordNames,
} from "../Services/SelectFieldGenerator";
import { DESCRIBE_RESOURCE_TOOL_NAME } from "../Tools/HelperTools";
import { generateAllTools } from "../Tools/ToolGenerator";
import { McpToolInfo } from "../Types/McpTypes";
import ModelType from "../Types/ModelType";
import OneUptimeOperation from "../Types/OneUptimeOperation";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import AlertStateTimeline from "Common/Models/DatabaseModels/AlertStateTimeline";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import DatabaseModels from "Common/Models/DatabaseModels/Index";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "Common/Models/DatabaseModels/MonitorStatusTimeline";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ModelPermission from "Common/Server/Types/Database/Permissions/Index";
import Route from "Common/Types/API/Route";
import Headers from "Common/Types/API/Headers";
import DatabaseCommonInteractionProps from "Common/Types/BaseDatabase/DatabaseCommonInteractionProps";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import Color from "Common/Types/Color";
import RelationReadersUtil from "Common/Types/Database/RelationReadersUtil";
import {
  getTableColumns,
  TableColumnMetadata,
} from "Common/Types/Database/TableColumn";
import TableColumnType from "Common/Types/Database/TableColumnType";
import NotAuthorizedException from "Common/Types/Exception/NotAuthorizedException";
import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import Permission, { UserPermission } from "Common/Types/Permission";
import UserType from "Common/Types/UserType";

const API_KEY: string = "3b241101-e2bb-4255-8caf-4136c566a962";

const PROJECT_ID: ObjectID = ObjectID.generate();

const SELECT_REFUSAL: RegExp = /permissions to select on\s*-\s*([A-Za-z0-9_]+)/;

type ModelClass = { new (): BaseModel };

type MakeApiRequestArgs = [
  OneUptimeOperation,
  Route,
  Headers,
  JSONObject | undefined,
];

/*
 * A project API key holding Viewer: the least that reads incidents, alerts
 * and monitors, as the API reads it.
 */
function viewerApiKey(): DatabaseCommonInteractionProps {
  return {
    currentPlan: PlanType.Enterprise,
    isSubscriptionUnpaid: false,
    tenantId: PROJECT_ID,
    userType: UserType.API,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        projectId: PROJECT_ID,
        permissions: [
          {
            permission: Permission.Viewer,
            labelIds: [],
            isBlockPermission: false,
            _type: "UserPermission",
          } as UserPermission,
        ],
        _type: "UserTenantAccessPermission",
      },
    },
  } as unknown as DatabaseCommonInteractionProps;
}

function copyOf(select: JSONObject): JSONObject {
  return JSON.parse(JSON.stringify(select)) as JSONObject;
}

// What the API passes of a select, read as it reads one: or why it refuses.
async function passedByTheApi(
  modelType: ModelClass,
  select: JSONObject,
): Promise<JSONObject> {
  const checked: { select: unknown } =
    await ModelPermission.checkReadQueryPermission(
      modelType as never,
      {},
      JSONFunctions.deserialize(copyOf(select)) as never,
      viewerApiKey(),
    );

  return checked.select as JSONObject;
}

/*
 * The MCP server's read, against the permission layer: it drops each column
 * the API refuses and asks again (OneUptimeApiService). What the API passed
 * in the end, and what had to be dropped.
 */
async function readAsMcpWould(
  modelType: ModelClass,
  select: JSONObject,
): Promise<{ passed: JSONObject; dropped: Array<string> }> {
  const asked: JSONObject = copyOf(select);
  const dropped: Array<string> = [];

  for (let attempt: number = 0; attempt < 50; attempt++) {
    try {
      return { passed: await passedByTheApi(modelType, asked), dropped };
    } catch (error) {
      const column: string | undefined = (error as Error).message.match(
        SELECT_REFUSAL,
      )?.[1];

      if (
        !(error instanceof NotAuthorizedException) ||
        !column ||
        !(column in asked)
      ) {
        throw error;
      }

      delete asked[column];
      dropped.push(column);
    }
  }

  throw new Error("The read never succeeded.");
}

/*
 * What a store answers for a select the API passed: each column it names,
 * and of a related record only the fields its own select names, as the
 * database's join projects them.
 */
function projected(record: JSONObject, select: JSONObject): JSONObject {
  const row: JSONObject = {};

  for (const [column, wanted] of Object.entries(select)) {
    const value: JSONValue | undefined = record[column];

    if (value === undefined) {
      continue;
    }

    if (wanted === true || value === null) {
      row[column] = value;
      continue;
    }

    const fieldsOf: (related: JSONObject) => JSONObject = (
      related: JSONObject,
    ): JSONObject => {
      const picked: JSONObject = {};

      for (const field of Object.keys(wanted as JSONObject)) {
        if (related[field] !== undefined) {
          picked[field] = related[field] as JSONValue;
        }
      }

      return picked;
    };

    row[column] = Array.isArray(value)
      ? (value as JSONArray).map((related: JSONValue): JSONObject => {
          return fieldsOf(related as JSONObject);
        })
      : fieldsOf(value as JSONObject);
  }

  return row;
}

function modelClassOf(tableName: string): ModelClass {
  const found: ModelClass | undefined = DatabaseModels.find(
    (candidate: ModelClass): boolean => {
      return new candidate().tableName === tableName;
    },
  );

  if (!found) {
    throw new Error(`No database model ${tableName}.`);
  }

  return found;
}

// The relations of a select that ask for fields of their record.
function namedRelationsOf(select: JSONObject): Array<string> {
  return Object.keys(select).filter((column: string): boolean => {
    return typeof select[column] === "object" && select[column] !== null;
  });
}

describe("what list_ and get_ tools ask the API for, by default", () => {
  test("an incident's state, by name and whether it is a resolved one, and its severity, by name", () => {
    const select: JSONObject = generateAllFieldsSelect(
      "Incident",
      ModelType.Database,
    );

    expect(select["currentIncidentState"]).toEqual({
      name: true,
      isResolvedState: true,
    });
    expect(select["incidentSeverity"]).toEqual({ name: true });

    // The IDs still come back, as they always did.
    expect(select["currentIncidentStateId"]).toBe(true);
    expect(select["incidentSeverityId"]).toBe(true);
  });

  test("an alert's state and severity, the same way", () => {
    const select: JSONObject = generateAllFieldsSelect(
      "Alert",
      ModelType.Database,
    );

    expect(select["currentAlertState"]).toEqual({
      name: true,
      isResolvedState: true,
    });
    expect(select["alertSeverity"]).toEqual({ name: true });
    expect(select["currentAlertStateId"]).toBe(true);
    expect(select["alertSeverityId"]).toBe(true);
  });

  test("a monitor's status, by name and whether it is operational or offline", () => {
    const select: JSONObject = generateAllFieldsSelect(
      "Monitor",
      ModelType.Database,
    );

    expect(select["currentMonitorStatus"]).toEqual({
      name: true,
      isOperationalState: true,
      isOfflineState: true,
    });
    expect(select["currentMonitorStatusId"]).toBe(true);
  });

  test("a scheduled maintenance event's state, by name and whether it is under way or over", () => {
    const select: JSONObject = generateAllFieldsSelect(
      "ScheduledMaintenance",
      ModelType.Database,
    );

    expect(select["currentScheduledMaintenanceState"]).toEqual({
      name: true,
      isOngoingState: true,
      isEndedState: true,
      isResolvedState: true,
    });
  });

  test("the state or status each entry of a timeline moved to", () => {
    expect(
      generateAllFieldsSelect("IncidentStateTimeline", ModelType.Database)[
        "incidentState"
      ],
    ).toEqual({ name: true, isResolvedState: true });
    expect(
      generateAllFieldsSelect("AlertStateTimeline", ModelType.Database)[
        "alertState"
      ],
    ).toEqual({ name: true, isResolvedState: true });
    expect(
      generateAllFieldsSelect("MonitorStatusTimeline", ModelType.Database)[
        "monitorStatus"
      ],
    ).toEqual({ name: true, isOperationalState: true, isOfflineState: true });
  });

  test("a relation to anything else still comes back as its ID", () => {
    const select: JSONObject = generateAllFieldsSelect(
      "Incident",
      ModelType.Database,
    );

    expect(select["project"]).toBe(true);
    expect(select["createdByUser"]).toBe(true);
    expect(select["monitors"]).toBe(true);
    expect(select["labels"]).toBe(true);
  });

  test("every read gets select objects of its own, so a retry that drops a column changes no other read", () => {
    const first: JSONObject = generateAllFieldsSelect(
      "Incident",
      ModelType.Database,
    );

    (first["currentIncidentState"] as JSONObject)["color"] = true;
    delete first["incidentSeverity"];

    const second: JSONObject = generateAllFieldsSelect(
      "Incident",
      ModelType.Database,
    );

    expect(second["currentIncidentState"]).toEqual({
      name: true,
      isResolvedState: true,
    });
    expect(second["incidentSeverity"]).toEqual({ name: true });
  });

  test("telemetry asks for no relation", () => {
    const select: JSONObject = generateAllFieldsSelect(
      "Log",
      ModelType.Analytics,
    );

    expect(namedRelationsOf(select)).toEqual([]);
  });
});

describe("a select an agent writes", () => {
  test("naming a relation to a state or a severity, gets what it is called", () => {
    expect(
      withRelatedRecordNames("Incident", ModelType.Database, {
        title: true,
        currentIncidentState: true,
        incidentSeverity: true,
      }),
    ).toEqual({
      title: true,
      currentIncidentState: { name: true, isResolvedState: true },
      incidentSeverity: { name: true },
    });
  });

  test("naming only the field that holds its ID, gets the relation's name beside it", () => {
    expect(
      withRelatedRecordNames("Incident", ModelType.Database, {
        title: true,
        currentIncidentStateId: true,
        incidentSeverityId: true,
      }),
    ).toEqual({
      title: true,
      currentIncidentStateId: true,
      incidentSeverityId: true,
      currentIncidentState: { name: true, isResolvedState: true },
      incidentSeverity: { name: true },
    });

    expect(
      withRelatedRecordNames("Monitor", ModelType.Database, {
        name: true,
        currentMonitorStatusId: true,
      }),
    ).toEqual({
      name: true,
      currentMonitorStatusId: true,
      currentMonitorStatus: {
        name: true,
        isOperationalState: true,
        isOfflineState: true,
      },
    });
  });

  test("naming a relation's own fields, is read as written", () => {
    expect(
      withRelatedRecordNames("Incident", ModelType.Database, {
        title: true,
        currentIncidentStateId: true,
        currentIncidentState: { color: true },
      }),
    ).toEqual({
      title: true,
      currentIncidentStateId: true,
      currentIncidentState: { color: true },
    });
  });

  test("naming neither, gets no relation it did not ask for", () => {
    expect(
      withRelatedRecordNames("Incident", ModelType.Database, {
        _id: true,
        title: true,
        projectId: true,
      }),
    ).toEqual({ _id: true, title: true, projectId: true });
  });

  test("is left as it was handed in", () => {
    const written: JSONObject = {
      currentIncidentState: true,
      incidentSeverityId: true,
    };

    withRelatedRecordNames("Incident", ModelType.Database, written);

    expect(written).toEqual({
      currentIncidentState: true,
      incidentSeverityId: true,
    });
  });

  test("of telemetry, or of no resource there is, is read as written", () => {
    expect(
      withRelatedRecordNames("Log", ModelType.Analytics, { body: true }),
    ).toEqual({ body: true });
    expect(
      withRelatedRecordNames("NoSuchTable", ModelType.Database, {
        name: true,
      }),
    ).toEqual({ name: true });
  });
});

describe("the request list_incidents sends", () => {
  let makeApiRequest: jest.SpyInstance;

  beforeAll(() => {
    OneUptimeApiService.initialize({ url: "https://test.oneuptime.com" });
  });

  beforeEach(() => {
    makeApiRequest = jest
      .spyOn(
        OneUptimeApiService as unknown as {
          makeApiRequest: (...args: MakeApiRequestArgs) => Promise<unknown>;
        },
        "makeApiRequest",
      )
      .mockResolvedValue({ data: [], count: 0 }) as unknown as jest.SpyInstance;
  });

  afterEach(() => {
    makeApiRequest.mockRestore();
  });

  function sentSelect(call: number = 0): JSONObject {
    return (makeApiRequest.mock.calls[call]?.[3] as JSONObject)[
      "select"
    ] as JSONObject;
  }

  async function listIncidents(
    args: Record<string, unknown>,
  ): Promise<unknown> {
    return OneUptimeApiService.executeOperation(
      "Incident",
      OneUptimeOperation.List,
      ModelType.Database,
      "/incident",
      args,
      API_KEY,
    );
  }

  test("asks, with no select, for each incident's state and severity by name", async () => {
    await listIncidents({});

    expect(sentSelect()["currentIncidentState"]).toEqual({
      name: true,
      isResolvedState: true,
    });
    expect(sentSelect()["incidentSeverity"]).toEqual({ name: true });
  });

  test("asks, with a select naming the state's ID field, for its name too", async () => {
    await listIncidents({ select: ["title", "currentIncidentStateId"] });

    expect(sentSelect()).toEqual({
      title: true,
      currentIncidentStateId: true,
      currentIncidentState: { name: true, isResolvedState: true },
    });
  });

  test("drops the state relation when the API refuses it, and keeps its ID field", async () => {
    makeApiRequest
      .mockRejectedValueOnce(
        new OneUptimeApiError(
          "API request failed: 403 - You do not have permissions to select on - currentIncidentState.",
          403,
        ),
      )
      .mockResolvedValueOnce({ data: [], count: 0 });

    await listIncidents({ select: ["title", "currentIncidentState"] });

    expect(makeApiRequest).toHaveBeenCalledTimes(2);
    expect(sentSelect(1)).toEqual({ title: true });

    makeApiRequest.mockClear();
    makeApiRequest
      .mockRejectedValueOnce(
        new OneUptimeApiError(
          "API request failed: 403 - You do not have permissions to select on - currentIncidentState.",
          403,
        ),
      )
      .mockResolvedValueOnce({ data: [], count: 0 });

    await listIncidents({ select: ["title", "currentIncidentStateId"] });

    expect(sentSelect(1)).toEqual({
      title: true,
      currentIncidentStateId: true,
    });
  });
});

describe("the API reads the names for a project API key holding Viewer", () => {
  test.each<[string, ModelClass]>([
    ["Incident", Incident],
    ["Alert", Alert],
    ["Monitor", Monitor],
    ["ScheduledMaintenance", ScheduledMaintenance],
    ["IncidentStateTimeline", IncidentStateTimeline],
    ["AlertStateTimeline", AlertStateTimeline],
    ["MonitorStatusTimeline", MonitorStatusTimeline],
  ])(
    "%s: every state, status and severity is read with what it is called, and none is dropped",
    async (tableName: string, modelType: ModelClass) => {
      const select: JSONObject = generateAllFieldsSelect(
        tableName,
        ModelType.Database,
      );
      const named: Array<string> = namedRelationsOf(select);

      expect(named.length).toBeGreaterThan(0);

      const { passed, dropped } = await readAsMcpWould(modelType, select);

      expect(
        dropped.filter((column: string): boolean => {
          return named.includes(column);
        }),
      ).toEqual([]);

      for (const relation of named) {
        // The API reads the record's ID beside the fields asked for.
        expect([relation, passed[relation]]).toEqual([
          relation,
          { ...(select[relation] as JSONObject), _id: true },
        ]);
      }
    },
  );
});

describe("what an agent reads", () => {
  const tools: Array<McpToolInfo> = generateAllTools();

  let makeApiRequest: jest.SpyInstance;
  let mcpServer: McpServer | undefined;
  let client: Client | undefined;

  beforeAll(() => {
    OneUptimeApiService.initialize({ url: "https://test.oneuptime.com" });
  });

  afterEach(async () => {
    await client?.close();
    await mcpServer?.close();
    client = undefined;
    mcpServer = undefined;
    makeApiRequest?.mockRestore();
  });

  /*
   * The API, for one stored record: the request's select is read by the
   * API's own permission layer for a Viewer's key - a refusal goes back as
   * the 403 the API answers it with - and the record answers the columns it
   * lets through.
   */
  function answerWith(modelType: ModelClass, record: BaseModel): void {
    const stored: JSONObject = BaseModel.toJSON(record, modelType as never);

    makeApiRequest = jest
      .spyOn(
        OneUptimeApiService as unknown as {
          makeApiRequest: (...args: MakeApiRequestArgs) => Promise<unknown>;
        },
        "makeApiRequest",
      )
      .mockImplementation(
        async (...args: MakeApiRequestArgs): Promise<unknown> => {
          let passed: JSONObject;

          try {
            passed = await passedByTheApi(
              modelType,
              (args[3] as JSONObject)["select"] as JSONObject,
            );
          } catch (error) {
            throw new OneUptimeApiError(
              `API request failed: 403 - ${(error as Error).message}`,
              403,
            );
          }

          return { data: [projected(stored, passed)], count: 1 };
        },
      ) as unknown as jest.SpyInstance;
  }

  async function call(
    name: string,
    args: Record<string, unknown> = {},
  ): Promise<JSONObject> {
    const [clientTransport, serverTransport]: [
      InMemoryTransport,
      InMemoryTransport,
    ] = InMemoryTransport.createLinkedPair();

    mcpServer = createMCPServerInstance();
    registerToolHandlers(mcpServer, tools, API_KEY);
    await mcpServer.connect(serverTransport);

    client = new Client({
      name: "related-record-names-test",
      version: "1.0.0",
    });
    await client.connect(clientTransport);

    const result: {
      isError?: boolean;
      content: Array<{ type: string; text: string }>;
    } = (await client.callTool({ name, arguments: args })) as {
      isError?: boolean;
      content: Array<{ type: string; text: string }>;
    };

    // A failed call says why, here.
    expect({
      name,
      failure: result.isError === true ? result.content[0]?.text : undefined,
    }).toEqual({ name, failure: undefined });

    return JSON.parse(result.content[0]!.text) as JSONObject;
  }

  function firstRecord(answer: JSONObject): JSONObject {
    return (answer["data"] as JSONArray)[0] as JSONObject;
  }

  function incidentState(data: {
    name: string;
    isResolvedState: boolean;
  }): IncidentState {
    const state: IncidentState = new IncidentState();

    state._id = ObjectID.generate().toString();
    state.name = data.name;
    state.isResolvedState = data.isResolvedState;
    state.isAcknowledgedState = false;
    state.color = new Color("#16a34a");
    state.description = "Set by the people working the incident.";

    return state;
  }

  function aResolvedIncident(): Incident {
    const severity: IncidentSeverity = new IncidentSeverity();

    severity._id = ObjectID.generate().toString();
    severity.name = "Major";
    severity.color = new Color("#f97316");

    const state: IncidentState = incidentState({
      name: "Resolved",
      isResolvedState: true,
    });

    const incident: Incident = new Incident();

    incident._id = ObjectID.generate().toString();
    incident.projectId = PROJECT_ID;
    incident.title = "Checkout API returns 502";
    incident.currentIncidentState = state;
    incident.currentIncidentStateId = new ObjectID(state._id!);
    incident.incidentSeverity = severity;
    incident.incidentSeverityId = new ObjectID(severity._id!);

    return incident;
  }

  test("list_incidents names each incident's state, says whether it is resolved, and names its severity", async () => {
    const incident: Incident = aResolvedIncident();

    answerWith(Incident, incident);

    const record: JSONObject = firstRecord(await call("list_incidents"));

    expect(record["title"]).toBe("Checkout API returns 502");
    expect(record["currentIncidentState"]).toEqual({
      _id: incident.currentIncidentState!._id,
      name: "Resolved",
      isResolvedState: true,
    });
    expect(record["incidentSeverity"]).toEqual({
      _id: incident.incidentSeverity!._id,
      name: "Major",
    });
  });

  test("list_incidents with a select of the ID fields alone still names them", async () => {
    const incident: Incident = aResolvedIncident();

    answerWith(Incident, incident);

    const record: JSONObject = firstRecord(
      await call("list_incidents", {
        select: ["title", "currentIncidentStateId", "incidentSeverityId"],
      }),
    );

    expect(
      (record["currentIncidentState"] as JSONObject | undefined)?.["name"],
    ).toBe("Resolved");
    expect(
      (record["incidentSeverity"] as JSONObject | undefined)?.["name"],
    ).toBe("Major");
  });

  test("get_incident names them too", async () => {
    const incident: Incident = aResolvedIncident();
    const stored: JSONObject = BaseModel.toJSON(incident, Incident);

    makeApiRequest = jest
      .spyOn(
        OneUptimeApiService as unknown as {
          makeApiRequest: (...args: MakeApiRequestArgs) => Promise<unknown>;
        },
        "makeApiRequest",
      )
      .mockImplementation(
        async (...args: MakeApiRequestArgs): Promise<unknown> => {
          return projected(
            stored,
            await passedByTheApi(
              Incident,
              (args[3] as JSONObject)["select"] as JSONObject,
            ),
          );
        },
      ) as unknown as jest.SpyInstance;

    const answer: JSONObject = await call("get_incident", {
      id: incident._id,
    });
    const record: JSONObject = answer["data"] as JSONObject;

    expect(
      (record["currentIncidentState"] as JSONObject | undefined)?.["name"],
    ).toBe("Resolved");
    expect(
      (record["incidentSeverity"] as JSONObject | undefined)?.["name"],
    ).toBe("Major");
  });

  test("list_alerts names each alert's state, says whether it is resolved, and names its severity", async () => {
    const state: AlertState = new AlertState();

    state._id = ObjectID.generate().toString();
    state.name = "Acknowledged";
    state.isResolvedState = false;

    const severity: AlertSeverity = new AlertSeverity();

    severity._id = ObjectID.generate().toString();
    severity.name = "Critical";

    const alert: Alert = new Alert();

    alert._id = ObjectID.generate().toString();
    alert.projectId = PROJECT_ID;
    alert.title = "Disk almost full on db-1";
    alert.currentAlertState = state;
    alert.currentAlertStateId = new ObjectID(state._id!);
    alert.alertSeverity = severity;
    alert.alertSeverityId = new ObjectID(severity._id!);

    answerWith(Alert, alert);

    const record: JSONObject = firstRecord(await call("list_alerts"));

    expect(record["currentAlertState"]).toEqual({
      _id: state._id,
      name: "Acknowledged",
      isResolvedState: false,
    });
    expect(record["alertSeverity"]).toEqual({
      _id: severity._id,
      name: "Critical",
    });
  });

  test("list_monitors names each monitor's status, and says whether it is operational or offline", async () => {
    const status: MonitorStatus = new MonitorStatus();

    status._id = ObjectID.generate().toString();
    status.name = "Degraded";
    status.isOperationalState = false;
    status.isOfflineState = false;
    status.color = new Color("#eab308");

    const monitor: Monitor = new Monitor();

    monitor._id = ObjectID.generate().toString();
    monitor.projectId = PROJECT_ID;
    monitor.name = "Checkout API";
    monitor.currentMonitorStatus = status;
    monitor.currentMonitorStatusId = new ObjectID(status._id!);

    answerWith(Monitor, monitor);

    const record: JSONObject = firstRecord(await call("list_monitors"));

    expect(record["currentMonitorStatus"]).toEqual({
      _id: status._id,
      name: "Degraded",
      isOperationalState: false,
      isOfflineState: false,
    });
  });

  test("oneuptime_describe_resource marks the relations that come back named, and says so where it says how to select", async () => {
    const incident: JSONObject = await call(DESCRIBE_RESOURCE_TOOL_NAME, {
      resource: "Incident",
    });
    const fields: Record<string, JSONObject> = incident["fields"] as Record<
      string,
      JSONObject
    >;

    expect(fields["currentIncidentState"]?.["comesBackWith"]).toEqual([
      "name",
      "isResolvedState",
    ]);
    expect(fields["incidentSeverity"]?.["comesBackWith"]).toEqual(["name"]);
    expect(fields["project"]?.["comesBackWith"]).toBeUndefined();
    expect(fields["currentIncidentStateId"]?.["comesBackWith"]).toBeUndefined();
    expect((incident["usage"] as JSONObject)["select"]).toContain(
      "comesBackWith",
    );

    const team: JSONObject = await call(DESCRIBE_RESOURCE_TOOL_NAME, {
      resource: "Team",
    });

    expect((team["usage"] as JSONObject)["select"]).not.toContain(
      "comesBackWith",
    );
  });
});

describe("every field a relation is named by", () => {
  test.each(Object.entries(NAMING_FIELDS_OF_RELATED_TABLES))(
    "%s: names it first, and is read through a relation by every reader of the record that names it",
    (tableName: string, fields: ReadonlyArray<string>) => {
      const columns: Record<string, TableColumnMetadata> = getTableColumns(
        new (modelClassOf(tableName))(),
      );

      expect(fields[0]).toBe("name");

      for (const field of fields) {
        expect([
          field,
          RelationReadersUtil.isReadByEveryReaderOfTheRelation(columns[field]),
        ]).toEqual([field, true]);
      }
    },
  );

  test("names the states, statuses and severities of the records agents ask about most", () => {
    const named: Array<string> = [];

    for (const tool of generateAllTools()) {
      // The list tools of records: not the lists hand-written tools make.
      const modelType: ModelClass | undefined =
        tool.operation === OneUptimeOperation.List &&
        tool.modelType === ModelType.Database
          ? DatabaseModels.find((candidate: ModelClass): boolean => {
              return new candidate().tableName === tool.tableName;
            })
          : undefined;

      if (!modelType) {
        continue;
      }

      const model: BaseModel = new modelType();

      for (const [column, metadata] of Object.entries(getTableColumns(model))) {
        if (
          metadata.type === TableColumnType.Entity &&
          getNamingFieldsOfRelation(model, column)
        ) {
          named.push(`${tool.tableName}.${column}`);
        }
      }
    }

    expect(named).toEqual(
      expect.arrayContaining([
        "Incident.currentIncidentState",
        "Incident.incidentSeverity",
        "Alert.currentAlertState",
        "Alert.alertSeverity",
        "Monitor.currentMonitorStatus",
        "ScheduledMaintenance.currentScheduledMaintenanceState",
      ]),
    );
  });
});
