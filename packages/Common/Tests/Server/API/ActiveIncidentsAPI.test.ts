import { mockRouter } from "./Helpers";
import CommonAPI from "../../../Server/API/CommonAPI";
import IncidentAPI, {
  ACTIVE_INCIDENTS_READ,
} from "../../../Server/API/IncidentAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import Incident from "../../../Models/DatabaseModels/Incident";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../../Types/BaseDatabase/Includes";
import Search from "../../../Types/BaseDatabase/Search";
import Dictionary from "../../../Types/Dictionary";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserGlobalAccessPermission,
} from "../../../Types/Permission";
import PositiveNumber from "../../../Types/PositiveNumber";
import UserType from "../../../Types/UserType";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * POST /incident/active/get-list and /incident/active/count: the incidents
 * that are not resolved yet, in one project or across every project the
 * caller belongs to (#12604).
 *
 * Each route is the stock list or count read (BaseAPI) with one thing
 * added: the query is kept to the states each project counts as not
 * resolved (ActiveIncidentsQuery). Here the routes run for real down to the
 * incident service, whose reads are recorded: both reads of a list - the
 * page and its count - are narrowed, each with the caller's own props (never
 * as OneUptime), with everything the caller asked kept; the count route the
 * same; an ordinary list is never narrowed. Who may read what is the
 * service's and the permission layer's, unchanged, and
 * ActiveIncidentsAcrossProjectsPostgres holds the whole read to it over HTTP.
 */

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendJsonObjectResponse: jest.fn(),
    sendEntityArrayResponse: jest.fn(),
    sendEntityResponse: jest.fn(),
    sendEmptySuccessResponse: jest.fn(),
    sendErrorResponse: jest.fn(),
    sendFileResponse: jest.fn(),
    setNoCacheHeaders: jest.fn(),
  };
});

const LIST_ROUTE: string = "/incident/active/get-list";
const COUNT_ROUTE: string = "/incident/active/count";

const USER_ID: ObjectID = new ObjectID("12604000-0000-4000-8000-000000000001");
const PROJECT_A: ObjectID = new ObjectID(
  "12604000-0000-4000-8000-0000000000a0",
);
const PROJECT_B: ObjectID = new ObjectID(
  "12604000-0000-4000-8000-0000000000b0",
);

// The states each project counts as not resolved.
const OPEN_STATES: Dictionary<Array<string>> = {
  [PROJECT_A.toString()]: [
    "12604000-0000-4000-8000-0000000000a1",
    "12604000-0000-4000-8000-0000000000a2",
  ],
  [PROJECT_B.toString()]: ["12604000-0000-4000-8000-0000000000b1"],
};

interface ServiceRead {
  what: "list" | "count";
  query: Dictionary<unknown>;
  props: DatabaseCommonInteractionProps;
}

let reads: Array<ServiceRead> = [];
let callerProps: DatabaseCommonInteractionProps;

function acrossProjects(): DatabaseCommonInteractionProps {
  return {
    userId: USER_ID,
    userType: UserType.User,
    isMultiTenantRequest: true,
    userGlobalAccessPermission: {
      _type: "UserGlobalAccessPermission",
      projectIds: [PROJECT_A, PROJECT_B],
      globalPermissions: [Permission.Public, Permission.User],
    } as UserGlobalAccessPermission,
  };
}

function inProject(projectId: ObjectID): DatabaseCommonInteractionProps {
  return {
    ...acrossProjects(),
    isMultiTenantRequest: false,
    tenantId: projectId,
  };
}

interface RouteCall {
  thrown: unknown;
  sent: Array<unknown> | undefined;
}

async function post(route: string, body: JSONObject): Promise<RouteCall> {
  const req: ExpressRequest = {
    params: {},
    query: {},
    body: body,
    headers: {},
  } as unknown as ExpressRequest;

  const res: ExpressResponse = {} as ExpressResponse;
  const next: MockFunction = getJestMockFunction();

  await mockRouter
    .match("post", route)
    .handlerFunction(req, res, next as unknown as NextFunction);

  const send: jest.Mock = (route === COUNT_ROUTE
    ? Response.sendJsonObjectResponse
    : Response.sendEntityArrayResponse) as unknown as jest.Mock;

  return {
    thrown: next.mock.calls[0] ? next.mock.calls[0][0] : undefined,
    sent: send.mock.calls[0] as Array<unknown> | undefined,
  };
}

// The query as the Dashboard sends it: serialized, as the body carries it.
function sent(query: Dictionary<unknown>): JSONObject {
  return {
    query: JSONFunctions.serialize(query as JSONObject),
    select: JSONFunctions.serialize({ title: true } as JSONObject),
    sort: {},
  };
}

// The states a read was kept to, lower-cased and sorted.
function statesKeptBy(read: ServiceRead): Array<string> {
  const operator: {
    getSql: (alias: string) => string;
    objectLiteralParameters: Dictionary<unknown>;
  } = read.query["currentIncidentStateId"] as never;

  const [name] = Object.keys(operator.objectLiteralParameters);

  expect(operator.getSql("c")).toBe(`(c = ANY(CAST(:${name} AS uuid[])))`);

  return (operator.objectLiteralParameters[name!] as Array<string>)
    .map((id: string): string => {
      return id.toLowerCase();
    })
    .sort();
}

beforeAll(() => {
  mockRouter.routes.length = 0;
  new IncidentAPI();
});

beforeEach(() => {
  jest.clearAllMocks();
  reads = [];
  callerProps = acrossProjects();

  jest
    .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
    .mockImplementation((async (): Promise<DatabaseCommonInteractionProps> => {
      return { ...callerProps };
    }) as never);

  jest
    .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
    .mockImplementation((async (
      projectId: ObjectID,
    ): Promise<Array<ObjectID>> => {
      return (OPEN_STATES[projectId.toString()] || []).map(
        (id: string): ObjectID => {
          return new ObjectID(id);
        },
      );
    }) as never);

  jest.spyOn(IncidentService, "findBy").mockImplementation((async (data: {
    query: Dictionary<unknown>;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<Incident>> => {
    reads.push({ what: "list", query: data.query, props: data.props });
    return [];
  }) as never);

  jest.spyOn(IncidentService, "countBy").mockImplementation((async (data: {
    query: Dictionary<unknown>;
    props: DatabaseCommonInteractionProps;
  }): Promise<PositiveNumber> => {
    reads.push({ what: "count", query: data.query, props: data.props });
    return new PositiveNumber(3);
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the routes", () => {
  test.each([LIST_ROUTE, COUNT_ROUTE])(
    "POST %s resolves the session, then requires one, before it reads",
    (route: string) => {
      const middlewares: Array<unknown> = mockRouter.match(
        "post",
        route,
      ).middlewares;

      expect(middlewares).toEqual([
        UserMiddleware.getUserMiddleware,
        UserMiddleware.requireUserAuthentication,
      ]);
    },
  );

  test("each is registered once, and the stock list and count are still there", () => {
    for (const route of [
      LIST_ROUTE,
      COUNT_ROUTE,
      "/incident/get-list",
      "/incident/count",
    ]) {
      expect(
        mockRouter.routes.filter(
          (registered: { method: string; uri: string }): boolean => {
            return registered.method === "POST" && registered.uri === route;
          },
        ),
      ).toHaveLength(1);
    }
  });
});

describe("POST /incident/active/get-list", () => {
  test("the page and its count are both kept to the open states of every project the caller belongs to", async () => {
    const call: RouteCall = await post(LIST_ROUTE, sent({}));

    expect(call.thrown).toBeUndefined();
    expect(
      reads
        .map((read: ServiceRead): string => {
          return read.what;
        })
        .sort(),
    ).toEqual(["count", "list"]);

    for (const read of reads) {
      expect(statesKeptBy(read)).toEqual(
        [
          ...OPEN_STATES[PROJECT_A.toString()]!,
          ...OPEN_STATES[PROJECT_B.toString()]!,
        ].sort(),
      );
    }

    // The count the answer carries is the narrowed count.
    expect(call.sent?.[3]).toEqual(new PositiveNumber(3));
  });

  test("each read is the caller's own, across projects - never OneUptime's", async () => {
    await post(LIST_ROUTE, sent({}));

    expect(reads).toHaveLength(2);

    for (const read of reads) {
      expect(read.props.isRoot).toBeFalsy();
      expect(read.props.isMultiTenantRequest).toBe(true);
      expect(read.props.userId?.toString()).toBe(USER_ID.toString());
      expect(read.props.tenantId).toBeUndefined();
    }
  });

  test("everything the caller asked for is kept beside it", async () => {
    await post(
      LIST_ROUTE,
      sent({
        projectId: new Includes([PROJECT_B.toString()]),
        title: new Search("checkout"),
        currentIncidentState: { isCreatedState: true },
      }),
    );

    for (const read of reads) {
      expect(read.query["projectId"]).toBeInstanceOf(Includes);
      expect((read.query["projectId"] as Includes).values).toEqual([
        PROJECT_B.toString(),
      ]);
      expect(read.query["title"]).toBeInstanceOf(Search);
      expect(read.query["currentIncidentState"]).toEqual({
        isCreatedState: true,
      });
      expect(statesKeptBy(read)).toHaveLength(3);
    }
  });

  test("a request in one project is kept to that project's open states", async () => {
    callerProps = inProject(PROJECT_B);

    await post(LIST_ROUTE, sent({}));

    expect(reads).toHaveLength(2);

    for (const read of reads) {
      expect(statesKeptBy(read)).toEqual(OPEN_STATES[PROJECT_B.toString()]);
      expect(read.props.tenantId?.toString()).toBe(PROJECT_B.toString());
      expect(read.props.isRoot).toBeFalsy();
    }
  });

  test("a filter on states keeps the open ones of them", async () => {
    await post(
      LIST_ROUTE,
      sent({
        currentIncidentStateId: new Includes([
          OPEN_STATES[PROJECT_A.toString()]![1]!,
          "12604000-0000-4000-8000-0000000000a3",
        ]),
      }),
    );

    for (const read of reads) {
      expect(statesKeptBy(read)).toEqual([
        OPEN_STATES[PROJECT_A.toString()]![1]!,
      ]);
    }
  });

  test("a condition on the state it cannot read as states is refused, and nothing is read", async () => {
    const call: RouteCall = await post(
      LIST_ROUTE,
      sent({ currentIncidentStateId: new Search("Created") }),
    );

    expect(call.thrown).toBeInstanceOf(BadDataException);
    expect(reads).toEqual([]);
    expect(call.sent).toBeUndefined();
  });

  test("a project whose states cannot be read fails the list, rather than leaving its incidents out unsaid", async () => {
    jest
      .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
      .mockRejectedValue(new Error("connection lost") as never);

    const call: RouteCall = await post(LIST_ROUTE, sent({}));

    expect((call.thrown as Error).message).toBe("connection lost");
    expect(reads).toEqual([]);
  });
});

describe("POST /incident/active/count", () => {
  test("counts the caller's incidents in the open states, as the caller", async () => {
    callerProps = acrossProjects();

    const call: RouteCall = await post(COUNT_ROUTE, {
      query: JSONFunctions.serialize({
        currentIncidentState: { isCreatedState: true },
      } as JSONObject),
    });

    expect(call.thrown).toBeUndefined();
    expect(reads).toHaveLength(1);
    expect(reads[0]!.what).toBe("count");
    expect(reads[0]!.props.isRoot).toBeFalsy();
    expect(reads[0]!.props.isMultiTenantRequest).toBe(true);
    expect(reads[0]!.query["currentIncidentState"]).toEqual({
      isCreatedState: true,
    });
    expect(statesKeptBy(reads[0]!)).toHaveLength(3);
    expect(call.sent?.[2]).toEqual({ count: 3 });
  });
});

describe("the stock reads are left as they were", () => {
  test("POST /incident/get-list and /incident/count are never narrowed", async () => {
    await post("/incident/get-list", sent({}));
    await post("/incident/count", { query: {} });

    expect(reads).toHaveLength(3);

    for (const read of reads) {
      expect(read.query["currentIncidentStateId"]).toBeUndefined();
    }

    expect(
      IncidentStateService.getUnresolvedIncidentStateIds,
    ).not.toHaveBeenCalled();
  });

  test("the narrowing adds the state condition and nothing else", async () => {
    const narrowed: Dictionary<unknown> =
      (await ACTIVE_INCIDENTS_READ.narrowQuery!({
        query: { title: "Checkout" } as never,
        props: acrossProjects(),
      })) as Dictionary<unknown>;

    expect(Object.keys(narrowed).sort()).toEqual([
      "currentIncidentStateId",
      "title",
    ]);
    expect(narrowed["title"]).toBe("Checkout");
  });
});
