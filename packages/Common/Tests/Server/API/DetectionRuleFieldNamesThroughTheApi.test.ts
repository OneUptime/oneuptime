import { mockRouter } from "./Helpers";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * PUT and POST /api/detection-rule, with a Group By Field or a Distinct
 * Count Field sent as null (#12539).
 *
 * The issue's request - PUT /api/detection-rule/<id> with
 * { "data": { "groupByField": null } } - was answered with a 500, the
 * server logging "Cannot read properties of null (reading 'trim')", and so
 * was the same with distinctCountField, and a create that sent either as
 * null. Null is the column's own empty, which every rule that never set the
 * field holds: the rule groups every match together, or counts matching
 * events. Now it is saved as it is sent, text is still trimmed, and a value
 * that is no field name at all is a bad request that says what to send.
 *
 * The production DetectionRuleAPI's routes and the real DetectionRuleService
 * - hooks, permission checks, required fields - over an in-memory table of
 * the project's rules, as a security admin.
 */

jest.mock("../../../Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return mockRouter;
      },
    },
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEmptySuccessResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
      sendEntityResponse: jest.fn(),
      sendEntityArrayResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
    },
  };
});

// The refusals below are deliberate; @CaptureSpan logs each one's stack.
jest.mock("../../../Server/Utils/Logger");

import DetectionRuleAPI from "../../../Server/API/DetectionRuleAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import DetectionRuleService from "../../../Server/Services/DetectionRuleService";
import { ExpressRequest, ExpressResponse } from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
import {
  InMemoryTable,
  StoredRow,
  useInMemoryTable,
} from "../TestingUtils/InMemoryRepository";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";
import { ON_HIGHEST_PLAN } from "../TestingUtils/RequestPlan";

const PROJECT_ID: ObjectID = new ObjectID(
  "12539a0a-1111-4111-8111-111111111111",
);

const RULE_ID: string = "12539a0a-2222-4222-8222-222222222222";

const SIGMA_YAML: string = [
  "title: Failed logon burst",
  "detection:",
  "  selection:",
  "    className: Authentication",
  "    statusName: Failure",
  "  condition: selection",
].join("\n");

const GROUP_BY_FIELD_ERROR: string =
  "Group By Field must be the name of a security event field, such as principalHost, or empty to group every match together.";
const DISTINCT_COUNT_FIELD_ERROR: string =
  "Distinct Count Field must be the name of a security event field, such as principalUser, or empty to count matching events.";

// Values a client may send that are no field name.
const NOT_TEXT: Array<[string, unknown]> = [
  ["a number", 5],
  ["a switch", false],
  ["an object", { field: "principalIp" }],
  ["a list", ["principalIp", "principalUser"]],
];

/*
 * A rule that counts the distinct users each address tries, as stored: both
 * field names set, so either may be cleared.
 */
function storedRuleRow(): StoredRow {
  return {
    _id: RULE_ID,
    projectId: PROJECT_ID,
    name: "Password spraying from one IP",
    sigmaRuleYaml: SIGMA_YAML,
    isEnabled: true,
    isRealTime: false,
    evaluationIntervalInMinutes: 5,
    matchCountThreshold: 10,
    groupByField: "principalIp",
    distinctCountField: "principalUser",
    shouldCreateCase: true,
    shouldCreateAlert: false,
    shouldCreateIncident: false,
    shouldWriteDetectionFinding: true,
  };
}

function securityAdmin(): DatabaseCommonInteractionProps {
  return {
    ...ON_HIGHEST_PLAN,
    tenantId: PROJECT_ID,
    userId: ObjectID.generate(),
    userType: UserType.User,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: [
          {
            _type: "UserPermission",
            permission: Permission.SecurityAdmin,
            labelIds: [],
            isBlockPermission: false,
          } as UserPermission,
        ],
      },
    },
  } as unknown as DatabaseCommonInteractionProps;
}

function response(): ExpressResponse {
  return {
    status: jest.fn().mockReturnThis(),
    json: jest.fn().mockReturnThis(),
    send: jest.fn().mockReturnThis(),
  } as unknown as ExpressResponse;
}

// PUT /api/detection-rule/:id, with the request body as the client sent it (JSON).
async function put(body: JSONObject): Promise<void> {
  await new DetectionRuleAPI().updateItem(
    {
      params: { id: RULE_ID },
      body: JSON.parse(JSON.stringify(body)) as JSONObject,
      headers: {},
    } as unknown as ExpressRequest,
    response(),
  );
}

// POST /api/detection-rule, with the request body as the client sent it (JSON).
async function post(body: JSONObject): Promise<void> {
  await new DetectionRuleAPI().createItem(
    {
      params: {},
      body: JSON.parse(JSON.stringify(body)) as JSONObject,
      headers: {},
    } as unknown as ExpressRequest,
    response(),
  );
}

// What a request threw: a BadDataException is answered 400, anything else 500.
async function refusalOf(request: Promise<void>): Promise<Error> {
  try {
    await request;
  } catch (error) {
    return error as Error;
  }

  throw new Error("The request was expected to be refused.");
}

let rules: InMemoryTable;

function storedRule(): StoredRow {
  const row: StoredRow | undefined = rules.get(RULE_ID);

  if (!row) {
    throw new Error("The rule is not stored.");
  }

  return row;
}

beforeEach(() => {
  jest
    .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
    .mockImplementation((async (): Promise<DatabaseCommonInteractionProps> => {
      return securityAdmin();
    }) as never);

  stubProjectDirectory({ projectId: PROJECT_ID });
  rules = useInMemoryTable(DetectionRuleService, [storedRuleRow()]);
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("PUT /api/detection-rule/:id with a field name sent as null (#12539)", () => {
  test('the issue\'s request, { "groupByField": null }, is saved: the rule groups every match together', async () => {
    await put({ data: { groupByField: null } });

    expect(Response.sendEmptySuccessResponse).toHaveBeenCalledTimes(1);

    const row: StoredRow = storedRule();

    expect(row["groupByField"]).toBeNull();
    // Nothing else is touched.
    expect(row["distinctCountField"]).toBe("principalUser");
    expect(row["matchCountThreshold"]).toBe(10);
  });

  test('{ "distinctCountField": null } is saved: the rule counts matching events', async () => {
    await put({ data: { distinctCountField: null } });

    expect(Response.sendEmptySuccessResponse).toHaveBeenCalledTimes(1);

    const row: StoredRow = storedRule();

    expect(row["distinctCountField"]).toBeNull();
    expect(row["groupByField"]).toBe("principalIp");
  });

  test("both sent as null in one request, beside a change, are saved with it", async () => {
    await put({
      data: {
        groupByField: null,
        distinctCountField: null,
        matchCountThreshold: 1,
      },
    });

    const row: StoredRow = storedRule();

    expect(row["groupByField"]).toBeNull();
    expect(row["distinctCountField"]).toBeNull();
    expect(row["matchCountThreshold"]).toBe(1);
  });

  test("an empty text clears a field as null does", async () => {
    await put({ data: { groupByField: "", distinctCountField: "   " } });

    const row: StoredRow = storedRule();

    expect(row["groupByField"]).toBe("");
    expect(row["distinctCountField"]).toBe("");
  });

  test("a field name sent with spaces around it is saved trimmed", async () => {
    await put({
      data: { groupByField: " principalHost\t", distinctCountField: "\nuser " },
    });

    const row: StoredRow = storedRule();

    expect(row["groupByField"]).toBe("principalHost");
    expect(row["distinctCountField"]).toBe("user");
  });

  test.each(NOT_TEXT)(
    "%s for a field name is a bad request that says what to send, and nothing is written",
    async (_kind: string, value: unknown) => {
      const grouped: Error = await refusalOf(
        put({ data: { groupByField: value } as JSONObject }),
      );

      expect(grouped).toBeInstanceOf(BadDataException);
      expect(grouped.message).toBe(GROUP_BY_FIELD_ERROR);

      const counted: Error = await refusalOf(
        put({ data: { distinctCountField: value } as JSONObject }),
      );

      expect(counted).toBeInstanceOf(BadDataException);
      expect(counted.message).toBe(DISTINCT_COUNT_FIELD_ERROR);

      expect(rules.updates).toHaveLength(0);
      expect(Response.sendEmptySuccessResponse).not.toHaveBeenCalled();

      const row: StoredRow = storedRule();

      expect(row["groupByField"]).toBe("principalIp");
      expect(row["distinctCountField"]).toBe("principalUser");
    },
  );
});

describe("POST /api/detection-rule with field names sent as null (#12539)", () => {
  test("a rule created with both as null is created, grouping nothing and counting events", async () => {
    await post({
      data: {
        projectId: PROJECT_ID.toString(),
        sigmaRuleYaml: SIGMA_YAML,
        groupByField: null,
        distinctCountField: null,
      },
    });

    expect(Response.sendEntityResponse).toHaveBeenCalledTimes(1);
    expect(rules.inserts).toHaveLength(1);

    const row: StoredRow = rules.inserts[0]!;

    expect(row["name"]).toBe("Failed logon burst");
    expect(row["groupByField"]).toBeNull();
    expect(row["distinctCountField"]).toBeNull();
  });

  test("a rule created with padded field names is created with them trimmed", async () => {
    await post({
      data: {
        projectId: PROJECT_ID.toString(),
        sigmaRuleYaml: SIGMA_YAML,
        groupByField: "principalIp ",
        distinctCountField: " principalUser",
      },
    });

    const row: StoredRow = rules.inserts[0]!;

    expect(row["groupByField"]).toBe("principalIp");
    expect(row["distinctCountField"]).toBe("principalUser");
  });

  test.each(NOT_TEXT)(
    "%s for a field name is a bad request that says what to send, and nothing is created",
    async (_kind: string, value: unknown) => {
      const refused: Error = await refusalOf(
        post({
          data: {
            projectId: PROJECT_ID.toString(),
            sigmaRuleYaml: SIGMA_YAML,
            distinctCountField: value,
          } as JSONObject,
        }),
      );

      expect(refused).toBeInstanceOf(BadDataException);
      expect(refused.message).toBe(DISTINCT_COUNT_FIELD_ERROR);
      expect(rules.inserts).toHaveLength(0);
    },
  );
});
