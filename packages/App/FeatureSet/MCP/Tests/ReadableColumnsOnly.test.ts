/*
 * A list tool call by a member whose role cannot read three of the columns it
 * selects is one request to the API (#12183).
 *
 * The API refuses a read for the first selected column its caller may not
 * read, naming it, and OneUptimeApiService answered each refusal by sending
 * the read again without that column: up to eleven requests a call, each a
 * whole read. Its reads now say readableColumnsOnly, and the API leaves
 * those columns out instead (BaseAPI, SelectPermission.withoutUnreadableColumns).
 *
 * API.post is the API here: it reads the select the way the list route
 * does, with the real select check, as a member of the project.
 */

import {
  afterEach,
  beforeAll,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";

jest.mock("../Utils/MCPLogger");
jest.mock("Common/Server/Utils/Logger");

import OneUptimeApiService from "../Services/OneUptimeApiService";
import ModelType from "../Types/ModelType";
import OneUptimeOperation from "../Types/OneUptimeOperation";
import Project from "Common/Models/DatabaseModels/Project";
import SelectPermission from "Common/Server/Types/Database/Permissions/SelectPermission";
import Select from "Common/Server/Types/Database/Select";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import DatabaseCommonInteractionProps from "Common/Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import API from "Common/Utils/API";

const projectId: ObjectID = ObjectID.generate();

const member: DatabaseCommonInteractionProps = {
  userId: ObjectID.generate(),
  tenantId: projectId,
  userTenantAccessPermission: {
    [projectId.toString()]: {
      projectId: projectId,
      permissions: [
        {
          permission: Permission.ProjectMember,
          labelIds: [],
          isBlockPermission: false,
          _type: "UserPermission" as const,
        },
      ],
      _type: "UserTenantAccessPermission",
    },
  },
};

// The read the list route makes of what it was sent, as the member.
function answer(
  data: JSONObject | undefined,
): HTTPResponse<JSONObject> | HTTPErrorResponse {
  let select: Select<Project> = {
    ...((data?.["select"] as JSONObject) || {}),
  } as Select<Project>;

  if (data?.["readableColumnsOnly"] === true) {
    select = SelectPermission.withoutUnreadableColumns(Project, select, member);
  }

  try {
    SelectPermission.checkSelectPermission(Project, select, member);
  } catch (error) {
    return new HTTPErrorResponse(
      403,
      { message: (error as Error).message },
      {},
    );
  }

  return new HTTPResponse<JSONObject>(
    200,
    { data: [{ _id: projectId.toString(), name: "Production" }], count: 1 },
    {},
  );
}

describe("a tool's read of columns its caller may not read", () => {
  let sent: Array<JSONObject | undefined>;

  beforeAll(() => {
    OneUptimeApiService.initialize({ url: "https://test.oneuptime.com" });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const spyOnApi: () => void = (): void => {
    sent = [];
    jest.spyOn(API, "post").mockImplementation((async (options: {
      data?: JSONObject;
    }) => {
      sent.push(options.data);
      return answer(options.data);
    }) as never);
  };

  it("a list lacking read on three selected columns is one request, answered without them", async () => {
    spyOnApi();

    await OneUptimeApiService.executeOperation(
      "Project",
      OneUptimeOperation.List,
      ModelType.Database,
      "/project",
      {
        select: ["_id", "name", "incidentCounter", "isBlocked", "seatLimit"],
      },
      "test-api-key",
    );

    expect(sent).toHaveLength(1);
    expect(sent[0]?.["readableColumnsOnly"]).toBe(true);
    // Asked as the agent asked: the API leaves out what the caller may not read.
    expect(Object.keys((sent[0]?.["select"] as JSONObject) || {})).toEqual([
      "_id",
      "name",
      "incidentCounter",
      "isBlocked",
      "seatLimit",
    ]);
  });

  it("a read of one record says it too", async () => {
    spyOnApi();

    await OneUptimeApiService.executeOperation(
      "Project",
      OneUptimeOperation.Read,
      ModelType.Database,
      "/project",
      {
        id: projectId.toString(),
        select: ["_id", "name", "incidentCounter"],
      },
      "test-api-key",
    );

    expect(sent).toHaveLength(1);
    expect(sent[0]?.["readableColumnsOnly"]).toBe(true);
  });

  /*
   * Without it, the API refuses the read for each such column in turn: the
   * request the service still answers by sending it again without the column
   * named (a related record's column, an older API).
   */
  it("unasked, the same read was refused once for each such column", () => {
    const asked: JSONObject = {
      select: {
        _id: true,
        name: true,
        incidentCounter: true,
        isBlocked: true,
        seatLimit: true,
      },
    };
    const refused: Array<string> = [];

    for (;;) {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        answer(asked);

      if (!(response instanceof HTTPErrorResponse)) {
        break;
      }

      const column: string = response.message.replace(
        /^.*select on - (\w+)\..*$/s,
        "$1",
      );
      refused.push(column);
      delete (asked["select"] as JSONObject)[column];
    }

    expect(refused).toEqual(["incidentCounter", "isBlocked", "seatLimit"]);
  });
});
