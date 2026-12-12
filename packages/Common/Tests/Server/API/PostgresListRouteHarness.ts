import { mockRouter } from "./Helpers";
import CacheGenerations from "../../../Server/Infrastructure/CacheGenerations";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import Semaphore from "../../../Server/Infrastructure/Semaphore";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import ProjectService from "../../../Server/Services/ProjectService";
import UserService from "../../../Server/Services/UserService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import JSONWebToken from "../../../Server/Utils/JsonWebToken";
import MonitorLatestArrivals from "../../../Server/Utils/Monitor/MonitorLatestArrivals";
import MultiTenantQuery from "../../../Server/Utils/MultiTenantQuery";
import RealtimeAccessChanges from "../../../Server/Utils/Realtime/RealtimeAccessChanges";
import Response from "../../../Server/Utils/Response";
import PermissionSnapshots from "../../../Server/Utils/UserPermission/PermissionSnapshots";
import Entities from "../../../Models/DatabaseModels/Index";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { DASHBOARD_HOME_OVERVIEW_ROUTE } from "../../../Types/Dashboard/DashboardHomeOverview";
import Dictionary from "../../../Types/Dictionary";
import NotFoundException from "../../../Types/Exception/NotFoundException";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import JSONWebTokenData from "../../../Types/JsonWebTokenData";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { PROJECT_PERMISSIONS_HASH_HEADER } from "../../../Types/PermissionSnapshot";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import API from "../../../UI/Utils/API/API";
import PermissionSnapshotRefresh from "../../../UI/Utils/API/PermissionSnapshotRefresh";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "../../../UI/Utils/Permission";
import { showProjectInTab } from "../../Helpers/TabProjectPermissions";
import { getJestSpyOn } from "../../Spy";
import { jest } from "@jest/globals";
import { DataSource } from "typeorm";

/*
 * LISTS READ THROUGH THE REAL SERVER, ON MIGRATED POSTGRES (#10580, #10581).
 *
 * What a picker or a list filter asks for is only proven by asking the
 * database: a query that reads right in a unit test can still be one
 * Postgres answers differently (an empty column under `<>`), and a search
 * that pages the right rows in a fake API can still miss a row past a cap.
 * Each read here goes through the list route the app registers (POST
 * <model path>/get-list) as a member of the project: the real user
 * middleware reading the member's team and its permission rows from the
 * tables, the permission pipeline, the query serializer and TypeORM.
 *
 * The tables a suite writes are copied from public into a uniquely named
 * schema that is dropped afterwards; every row is synthetic. Every other
 * table a read touches is found, empty, in public.
 *
 * A suite opts in with RUN_POSTGRES_PICKER_SEARCH_TESTS=true against a
 * database the registered migrations have been applied to, and reads the
 * flag itself (process.env["RUN_POSTGRES_PICKER_SEARCH_TESTS"]): that is how
 * Tests/Ops/PostgresSuitesRunInCi finds a suite, and checks a workflow runs
 * it. Each suite file also mocks what this harness needs mocked (jest.mock
 * is hoisted only in the file it is written in): EnvironmentConfig (no
 * billing), Express's router (mockRouter), Response (captured) and the
 * app's DataSourceOptions (the data source is built here). Copy them from
 * an existing suite, e.g. ListIsNotFilterPostgres.test.ts.
 *
 *   RUN_POSTGRES_PICKER_SEARCH_TESTS=true \
 *   PICKER_SEARCH_TEST_DATABASE_HOST=127.0.0.1 \
 *   PICKER_SEARCH_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... node node_modules/.bin/jest --runInBand \
 *     Tests/Server/API/ListIsNotFilterPostgres.test.ts --forceExit
 */

// The tables every member's request reads, besides the suite's own.
export const MEMBER_TABLES: Array<string> = [
  "User",
  "Project",
  "Team",
  "TeamMember",
  "TeamPermission",
  "TeamPermissionLabel",
  "Label",
  "CustomRole",
  "CustomRolePermission",
  "CustomRolePermissionLabel",
  "TeamCustomRole",
];

export interface ListedPage<TModel extends BaseModel = BaseModel> {
  rows: Array<TModel>;
  count: number;
}

export interface ListRequest {
  // The model's route, as its crudApiPath names it: "/monitor".
  path: string;
  query: Dictionary<unknown>;
  select: Dictionary<unknown>;
  sort?: Dictionary<unknown> | undefined;
  limit: number;
  skip?: number | undefined;
  // Who asks, and in which project: the member set up first, unless named.
  userId?: ObjectID | undefined;
  projectId?: ObjectID | undefined;
}

export interface ItemRequest {
  // The model's route, as its crudApiPath names it: "/project".
  path: string;
  id: ObjectID;
  select: Dictionary<unknown>;
  // Who asks, and in which project.
  userId?: ObjectID | undefined;
  projectId?: ObjectID | undefined;
  /*
   * Asked with one of the project's API keys instead of as the person
   * (the `apikey` header): the key's own middleware builds its set.
   */
  apiKey?: ObjectID | undefined;
}

/*
 * A list across every project the person is a member of (#11653): the
 * `is-multi-tenant-query` header, and no project, as the Dashboard and the
 * mobile app send it. Each project answers with its own permissions.
 */
export interface AcrossProjectsListRequest {
  path: string;
  query: Dictionary<unknown>;
  select: Dictionary<unknown>;
  sort?: Dictionary<unknown> | undefined;
  limit: number;
  skip?: number | undefined;
  userId: ObjectID;
}

/*
 * The Dashboard's own handling of an answer's headers: it fetches the
 * permission snapshots they name by their hashes, and keeps them.
 */
type AnswerHeadersHandler = {
  onResponseSuccessHeaders: (
    headers: Dictionary<string>,
    requestHeaders?: Dictionary<string> | undefined,
  ) => Promise<Dictionary<string>>;
};

export default class PostgresListRouteHarness {
  public readonly schema: string;
  private readonly tables: Array<string>;
  private dataSource: DataSource | null = null;
  // The headers the last answer set (res.set), by name.
  private lastAnswerHeaders: Dictionary<string> = {};
  // The request the last answer answered, as its middlewares read it.
  private lastAnsweredRequest: ExpressRequest | null = null;
  /*
   * The dashboard's reads routed through the server (routeModelAPIReads,
   * routeHomeOverviewPosts), in the order they were sent: each waits for the
   * one before it, answered or refused.
   */
  private readsInLine: Promise<unknown> = Promise.resolve();

  public constructor(data: { schemaPrefix: string; tables: Array<string> }) {
    this.schema = `${data.schemaPrefix}_${ObjectID.generate()
      .toString()
      .split("-")
      .join("")}`;

    // Each table once, the member's first.
    this.tables = Array.from(new Set([...MEMBER_TABLES, ...data.tables]));
  }

  public get database(): DataSource {
    if (!this.dataSource) {
      throw new Error("The harness is not set up.");
    }

    return this.dataSource;
  }

  // Connects, copies the tables into the suite's schema and mocks the rest.
  public async setUp(): Promise<void> {
    this.dataSource = new DataSource({
      type: "postgres",
      host: process.env["PICKER_SEARCH_TEST_DATABASE_HOST"] || "localhost",
      port: Number(process.env["PICKER_SEARCH_TEST_DATABASE_PORT"] || "5400"),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["PICKER_SEARCH_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      /*
       * No schema of its own: table names stay unqualified, so the tables
       * copied into the suite's schema are found first, and every other
       * table a read touches is found, empty, in public.
       */
      synchronize: false,
      logging: ["error"],
      extra: { options: `-c search_path=${this.schema},public` },
    });

    await this.dataSource.initialize();
    await this.dataSource.query(`CREATE SCHEMA "${this.schema}"`);

    for (const table of this.tables) {
      await this.dataSource.query(
        `CREATE TABLE "${this.schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
      );
    }

    const database: DataSource = this.dataSource;

    getJestSpyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    getJestSpyOn(PostgresAppInstance, "getDataSource").mockReturnValue(
      database,
    );

    // The session token names the member; it is not a signed token here.
    getJestSpyOn(JSONWebToken, "decode").mockImplementation(((
      token: string,
    ): JSONWebTokenData => {
      return {
        userId: new ObjectID(token),
        isMasterAdmin: false,
        isGlobalLogin: true,
      } as JSONWebTokenData;
    }) as never);

    // Permissions are read from the tables every time: nothing is cached.
    getJestSpyOn(GlobalCache, "getJSONObject").mockResolvedValue(null as never);
    // A request across projects reads every project's set at once (#11653).
    getJestSpyOn(GlobalCache, "getJSONObjects").mockImplementation((async (
      _namespace: string,
      keys: Array<string>,
    ): Promise<Array<null>> => {
      return keys.map((): null => {
        return null;
      });
    }) as never);
    getJestSpyOn(GlobalCache, "setJSON").mockResolvedValue(undefined as never);
    getJestSpyOn(GlobalCache, "deleteKey").mockResolvedValue(
      undefined as never,
    );
    getJestSpyOn(RealtimeAccessChanges, "announce").mockReturnValue(
      undefined as never,
    );

    // The heartbeats kept in Redis, laid over monitor rows: none here.
    getJestSpyOn(MonitorLatestArrivals, "putOverRows").mockResolvedValue(
      undefined as never,
    );

    getJestSpyOn(UserService, "isUserBlocked").mockResolvedValue(
      false as never,
    );
    getJestSpyOn(UserService, "updateLastActive").mockResolvedValue(
      undefined as never,
    );
    getJestSpyOn(ProjectService, "updateLastActive").mockResolvedValue(
      undefined as never,
    );
    getJestSpyOn(ProjectService, "getRequireSsoForLogin").mockResolvedValue(
      false as never,
    );
    getJestSpyOn(
      GlobalConfigService,
      "getRequireSsoForLogin",
    ).mockResolvedValue(false as never);

    // The locks and the shared cache generations (Valkey): always free.
    getJestSpyOn(Semaphore, "lock").mockImplementation((async (data: {
      key: string;
      namespace: string;
    }): Promise<unknown> => {
      return { key: data.key, namespace: data.namespace };
    }) as never);
    getJestSpyOn(Semaphore, "release").mockResolvedValue(undefined as never);
    getJestSpyOn(CacheGenerations.prototype, "bump").mockResolvedValue(
      undefined as never,
    );
  }

  public async tearDown(): Promise<void> {
    jest.restoreAllMocks();

    if (this.dataSource?.isInitialized) {
      await this.dataSource.query(`DROP SCHEMA "${this.schema}" CASCADE`);
      await this.dataSource.destroy();
    }
  }

  // One row, its ids written as text.
  public async insert(table: string, row: Dictionary<unknown>): Promise<void> {
    const columns: Array<string> = Object.keys(row);

    await this.database.query(
      `INSERT INTO "${this.schema}"."${table}" (${columns
        .map((column: string): string => {
          return `"${column}"`;
        })
        .join(", ")}) VALUES (${columns
        .map((_column: string, index: number): string => {
          return `$${index + 1}`;
        })
        .join(", ")})`,
      columns.map((column: string): unknown => {
        const value: unknown = row[column];

        return value instanceof ObjectID ? value.toString() : value;
      }),
    );
  }

  // A statement of the suite's own, its tables named in its schema.
  public async query(
    sql: string,
    parameters?: Array<unknown> | undefined,
  ): Promise<unknown> {
    return await this.database.query(sql, parameters);
  }

  public async analyze(table: string): Promise<void> {
    await this.database.query(`ANALYZE "${this.schema}"."${table}"`);
  }

  public async insertProject(id: ObjectID, name: string): Promise<void> {
    await this.insert("Project", {
      _id: id,
      name: name,
      slug: id.toString(),
      version: 1,
    });
  }

  /*
   * A person in a team of the project, the team holding `permission` - on
   * every record, or (labelIds) on the records with one of those labels.
   */
  public async insertMember(data: {
    userId: ObjectID;
    projectId: ObjectID;
    teamId: ObjectID;
    permission: Permission;
    labelIds?: Array<ObjectID> | undefined;
  }): Promise<void> {
    await this.insert("User", {
      _id: data.userId,
      name: "Synthetic Member",
      email: `${data.userId.toString()}@example.com`,
      slug: data.userId.toString(),
      version: 1,
    });

    await this.insertTeamPermission(data);
  }

  // Another team of the project the person is in, holding `permission`.
  public async insertTeamPermission(data: {
    userId: ObjectID;
    projectId: ObjectID;
    teamId: ObjectID;
    permission: Permission;
    labelIds?: Array<ObjectID> | undefined;
  }): Promise<void> {
    await this.insert("Team", {
      _id: data.teamId,
      projectId: data.projectId,
      name: `Team ${data.teamId.toString()}`,
      slug: data.teamId.toString(),
      version: 1,
    });

    await this.insert("TeamMember", {
      _id: ObjectID.generate(),
      projectId: data.projectId,
      teamId: data.teamId,
      userId: data.userId,
      hasAcceptedInvitation: true,
      version: 1,
    });

    const teamPermissionId: ObjectID = ObjectID.generate();

    await this.insert("TeamPermission", {
      _id: teamPermissionId,
      projectId: data.projectId,
      teamId: data.teamId,
      permission: data.permission,
      isBlockPermission: false,
      scope: PermissionScope.All,
      version: 1,
    });

    for (const labelId of data.labelIds || []) {
      await this.insert("TeamPermissionLabel", {
        teamPermissionId: teamPermissionId,
        labelId: labelId,
      });
    }
  }

  public async insertLabel(data: {
    id: ObjectID;
    projectId: ObjectID;
    name: string;
  }): Promise<void> {
    await this.insert("Label", {
      _id: data.id,
      projectId: data.projectId,
      name: data.name,
      slug: data.id.toString(),
      color: "#6366f1",
      version: 1,
    });
  }

  /*
   * A list, through POST <path>/get-list, as ModelAPI sends it: the query,
   * select and sort serialized for the wire, the page in the query string.
   * Throws with the server's answer when the read is refused.
   */
  public async list<TModel extends BaseModel = BaseModel>(
    request: ListRequest & { userId: ObjectID; projectId: ObjectID },
  ): Promise<ListedPage<TModel>> {
    return await this.sendList<TModel>(request, {
      authorization: `Bearer ${request.userId.toString()}`,
      tenantid: request.projectId.toString(),
    });
  }

  /*
   * A list across every project the person is a member of (#11653):
   * POST <path>/get-list with the is-multi-tenant-query header and no
   * project, as the Dashboard and the mobile app send it. Each project is
   * answered with the person's own permissions in it (TenantPermission),
   * and one that refuses the read is left out. Throws with the server's
   * answer when every project refuses it.
   */
  public async listAcrossProjects<TModel extends BaseModel = BaseModel>(
    request: AcrossProjectsListRequest,
  ): Promise<ListedPage<TModel>> {
    return await this.sendList<TModel>(request, {
      authorization: `Bearer ${request.userId.toString()}`,
      [MultiTenantQuery.HEADER]: "true",
    });
  }

  /*
   * A count, through POST <path>/count, as ModelAPI.count sends it: the
   * query serialized for the wire. In the project named (tenantid), or -
   * with no project - across every project the person is a member of, as
   * listAcrossProjects reads them. Throws with the server's answer when the
   * count is refused.
   */
  public async count(request: {
    // The route the count is read from, without "/count": "/incident".
    path: string;
    query: Dictionary<unknown>;
    userId: ObjectID;
    projectId?: ObjectID | undefined;
  }): Promise<number> {
    jest.mocked(Response.sendJsonObjectResponse).mockClear();
    jest.mocked(Response.sendErrorResponse).mockClear();

    const body: JSONObject = JSON.parse(
      JSON.stringify({
        query: JSONFunctions.serialize(request.query as JSONObject),
      }),
    );

    await this.answer({
      uri: `${request.path}/count`,
      what: "The count",
      req: {
        method: "POST",
        params: {},
        query: {},
        cookies: {},
        headers: request.projectId
          ? {
              authorization: `Bearer ${request.userId.toString()}`,
              tenantid: request.projectId.toString(),
            }
          : {
              authorization: `Bearer ${request.userId.toString()}`,
              [MultiTenantQuery.HEADER]: "true",
            },
        body: body,
      } as unknown as ExpressRequest,
    });

    const call: Array<unknown> | undefined = jest.mocked(
      Response.sendJsonObjectResponse,
    ).mock.calls[0];

    if (!call) {
      throw new Error(
        `${request.path}/count answered nothing: ${String(
          jest.mocked(Response.sendErrorResponse).mock.calls[0]?.[2],
        )}`,
      );
    }

    return Number((call[2] as JSONObject)["count"]);
  }

  /*
   * A grouped count, through POST <path>/count-by-group, as
   * ModelAPI.countByGroup sends it (#12436): the query serialized for the
   * wire, and the columns grouped on. In the project named, or - with no
   * project - across every project the person is a member of. The groups it
   * answers, each with its values and how many records hold them. Throws
   * with the server's answer when the count is refused.
   */
  public async countByGroup(request: {
    // The route the count is read from, without "/count-by-group": "/monitor".
    path: string;
    query: Dictionary<unknown>;
    groupBy: Array<string>;
    userId: ObjectID;
    projectId?: ObjectID | undefined;
  }): Promise<Array<{ values: JSONObject; count: number }>> {
    jest.mocked(Response.sendJsonObjectResponse).mockClear();
    jest.mocked(Response.sendErrorResponse).mockClear();

    const body: JSONObject = JSON.parse(
      JSON.stringify({
        query: JSONFunctions.serialize(request.query as JSONObject),
        groupBy: request.groupBy,
      }),
    );

    await this.answer({
      uri: `${request.path}/count-by-group`,
      what: "The grouped count",
      req: {
        method: "POST",
        params: {},
        query: {},
        cookies: {},
        headers: request.projectId
          ? {
              authorization: `Bearer ${request.userId.toString()}`,
              tenantid: request.projectId.toString(),
            }
          : {
              authorization: `Bearer ${request.userId.toString()}`,
              [MultiTenantQuery.HEADER]: "true",
            },
        body: body,
      } as unknown as ExpressRequest,
    });

    const call: Array<unknown> | undefined = jest.mocked(
      Response.sendJsonObjectResponse,
    ).mock.calls[0];

    if (!call) {
      throw new Error(
        `${request.path}/count-by-group answered nothing: ${String(
          jest.mocked(Response.sendErrorResponse).mock.calls[0]?.[2],
        )}`,
      );
    }

    return (((call[2] as JSONObject)["groups"] as Array<JSONObject>) || []).map(
      (group: JSONObject): { values: JSONObject; count: number } => {
        return {
          values: group["values"] as JSONObject,
          count: Number(group["count"]),
        };
      },
    );
  }

  /*
   * A POST to one of the server's own routes that answers one JSON object
   * (Response.sendJsonObjectResponse), as the Dashboard sends it: its body
   * as JSON, as the member, in the project named. The answer as the browser
   * gets it. Throws with the server's answer when the route refuses it.
   * Home's one request reads through it (#12710).
   */
  public async postJsonObject(request: {
    // The route as its router registers it: "/dashboard/home-overview".
    uri: string;
    body: JSONObject;
    userId: ObjectID;
    projectId: ObjectID;
  }): Promise<JSONObject> {
    jest.mocked(Response.sendJsonObjectResponse).mockClear();
    jest.mocked(Response.sendErrorResponse).mockClear();

    await this.answer({
      uri: request.uri,
      what: `POST ${request.uri}`,
      req: {
        method: "POST",
        params: {},
        query: {},
        cookies: {},
        headers: {
          authorization: `Bearer ${request.userId.toString()}`,
          tenantid: request.projectId.toString(),
        },
        body: JSON.parse(JSON.stringify(request.body)),
      } as unknown as ExpressRequest,
    });

    const call: Array<unknown> | undefined = jest.mocked(
      Response.sendJsonObjectResponse,
    ).mock.calls[0];

    if (!call) {
      throw new Error(
        `POST ${request.uri} answered nothing: ${String(
          jest.mocked(Response.sendErrorResponse).mock.calls[0]?.[2],
        )}`,
      );
    }

    // Through JSON, as the browser gets it.
    return JSON.parse(JSON.stringify(call[2])) as JSONObject;
  }

  /*
   * The Dashboard's project list, POST /project/list-user-projects, as its
   * App sends it - across projects - and read as root by the route (#11653).
   * The projects it answers, as the browser gets them.
   */
  public async listUserProjects(data: {
    userId: ObjectID;
  }): Promise<Array<BaseModel>> {
    jest.mocked(Response.sendEntityArrayResponse).mockClear();
    jest.mocked(Response.sendErrorResponse).mockClear();

    await this.answer({
      uri: "/project/list-user-projects",
      what: "The project list",
      req: {
        method: "POST",
        params: {},
        query: {},
        cookies: {},
        headers: {
          authorization: `Bearer ${data.userId.toString()}`,
          [MultiTenantQuery.HEADER]: "true",
        },
        body: {},
      } as unknown as ExpressRequest,
    });

    const call: Array<unknown> | undefined = jest.mocked(
      Response.sendEntityArrayResponse,
    ).mock.calls[0];

    if (!call) {
      throw new Error(
        `/project/list-user-projects answered nothing: ${String(
          jest.mocked(Response.sendErrorResponse).mock.calls[0]?.[2],
        )}`,
      );
    }

    return call[2] as Array<BaseModel>;
  }

  // A list through POST <path>/get-list, with the headers that say who asks, and where.
  private async sendList<TModel extends BaseModel = BaseModel>(
    request: {
      path: string;
      query: Dictionary<unknown>;
      select: Dictionary<unknown>;
      sort?: Dictionary<unknown> | undefined;
      limit: number;
      skip?: number | undefined;
    },
    headers: Dictionary<string>,
  ): Promise<ListedPage<TModel>> {
    jest.mocked(Response.sendEntityArrayResponse).mockClear();
    jest.mocked(Response.sendErrorResponse).mockClear();

    const body: JSONObject = JSON.parse(
      JSON.stringify({
        query: JSONFunctions.serialize(request.query as JSONObject),
        select: JSONFunctions.serialize(request.select as JSONObject),
        sort: JSONFunctions.serialize((request.sort || {}) as JSONObject),
      }),
    );

    await this.answer({
      uri: `${request.path}/get-list`,
      what: "The list",
      req: {
        method: "POST",
        params: {},
        // ModelAPI sends the page in the query string.
        query: {
          limit: String(request.limit),
          skip: String(request.skip || 0),
        },
        cookies: {},
        headers: headers,
        body: body,
      } as unknown as ExpressRequest,
    });

    const call: Array<unknown> | undefined = jest.mocked(
      Response.sendEntityArrayResponse,
    ).mock.calls[0];

    if (!call) {
      throw new Error(
        `${request.path}/get-list answered nothing: ${String(
          jest.mocked(Response.sendErrorResponse).mock.calls[0]?.[2],
        )}`,
      );
    }

    return {
      rows: call[2] as Array<TModel>,
      count: Number((call[3] as { toNumber: () => number }).toNumber()),
    };
  }

  /*
   * One record, through POST <path>/:id/get-item, as ModelAPI.getItem sends
   * it: the select serialized for the wire (#11615). Throws with the
   * server's answer when the read is refused, and answers null for a record
   * the server answers as missing (404), as ModelAPI.getItem does.
   */
  public async getItem<TModel extends BaseModel = BaseModel>(
    request: ItemRequest & { userId: ObjectID; projectId: ObjectID },
  ): Promise<TModel | null> {
    jest.mocked(Response.sendEntityResponse).mockClear();
    jest.mocked(Response.sendErrorResponse).mockClear();

    const body: JSONObject = JSON.parse(
      JSON.stringify({
        select: JSONFunctions.serialize(request.select as JSONObject),
      }),
    );

    try {
      await this.answer({
        uri: `${request.path}/:id/get-item`,
        what: "The read",
        req: {
          method: "POST",
          params: { id: request.id.toString() },
          query: {},
          cookies: {},
          // As the person, or with one of the project's API keys (#11653).
          headers: request.apiKey
            ? {
                apikey: request.apiKey.toString(),
                tenantid: request.projectId.toString(),
              }
            : {
                authorization: `Bearer ${request.userId.toString()}`,
                tenantid: request.projectId.toString(),
              },
          body: body,
        } as unknown as ExpressRequest,
      });
    } catch (error) {
      if (error instanceof NotFoundException) {
        return null;
      }

      throw error;
    }

    const call: Array<unknown> | undefined = jest.mocked(
      Response.sendEntityResponse,
    ).mock.calls[0];

    if (!call) {
      throw new Error(
        `${request.path}/:id/get-item answered nothing: ${String(
          jest.mocked(Response.sendErrorResponse).mock.calls[0]?.[2],
        )}`,
      );
    }

    return call[2] as TModel;
  }

  /*
   * A request through a route the app registers, as the browser sends it:
   * every middleware (the user's, reading their teams and permission rows
   * from the tables), then the handler. Keeps the headers the middlewares
   * set for the browser, and throws what the handler forwards.
   */
  private async answer(data: {
    uri: string;
    // What was asked, for the refusal: "The list".
    what: string;
    req: ExpressRequest;
  }): Promise<void> {
    const res: ExpressResponse = {
      set: jest.fn(),
      setHeader: jest.fn(),
      status: jest.fn().mockReturnThis(),
      json: jest.fn(),
      send: jest.fn(),
    } as unknown as ExpressResponse;

    const route: (typeof mockRouter.routes)[number] = mockRouter.match(
      "post",
      data.uri,
    );

    for (const middleware of route.middlewares) {
      let isPassed: boolean = false;

      await middleware(data.req, res, ((error?: unknown) => {
        if (!error) {
          isPassed = true;
        }
      }) as NextFunction);

      if (!isPassed) {
        throw new Error(
          `${data.what} was refused before it was read: ${String(
            jest.mocked(Response.sendErrorResponse).mock.calls[0]?.[2],
          )}`,
        );
      }
    }

    // What the middlewares told the browser: the hashes of its permission snapshots among them.
    this.lastAnswerHeaders = {};
    this.lastAnsweredRequest = data.req;

    for (const call of jest.mocked(res.set).mock.calls as Array<
      Array<unknown>
    >) {
      if (typeof call[0] === "string" && typeof call[1] === "string") {
        this.lastAnswerHeaders[call[0].toLowerCase()] = call[1];
      }
    }

    let forwardedError: unknown = undefined;

    await route.handlerFunction(data.req, res, ((error: unknown) => {
      forwardedError = error;
    }) as NextFunction);

    if (forwardedError) {
      throw forwardedError;
    }
  }

  /*
   * The dashboard's own reads, through the real list routes (#10646): every
   * ModelAPI.getList answered by list(), as the member, so a picker's or a
   * card's read code runs as it runs in the browser - its query, select,
   * sort and page - against migrated Postgres, and a test pins what the
   * code asks rather than a copy of it. Restored with the other mocks
   * (tearDown). The reads are kept, in order, for a test to look at.
   *
   * They are answered one at a time, however the code sends them: list()
   * reads its answer off the one captured Response, so two reads in flight
   * at once (a page's Promise.all) would each take the other's rows.
   */
  public routeModelAPIReads(data: {
    userId: ObjectID;
    projectId: ObjectID;
  }): Array<ListRequest> {
    const reads: Array<ListRequest> = [];

    getJestSpyOn(ModelAPI, "getList").mockImplementation((async (options: {
      modelType: { new (): BaseModel };
      query: Dictionary<unknown>;
      select: Dictionary<unknown>;
      sort?: Dictionary<unknown> | undefined;
      limit: number;
      skip: number;
    }): Promise<ListResult<BaseModel>> => {
      const path: string = new options.modelType().crudApiPath!.toString();
      const request: ListRequest & { userId: ObjectID; projectId: ObjectID } = {
        path: path,
        query: options.query,
        select: options.select,
        sort: options.sort,
        limit: options.limit,
        skip: options.skip,
        userId: data.userId,
        projectId: data.projectId,
      };

      reads.push(request);

      const page: ListedPage = await this.inLine((): Promise<ListedPage> => {
        return this.list(request);
      });

      return {
        data: page.rows,
        count: page.count,
        skip: options.skip,
        limit: options.limit,
      };
    }) as never);

    return reads;
  }

  /*
   * Home's one request (#12710), as the Dashboard's own code sends it: every
   * API.post to /dashboard/home-overview answered by postJsonObject, as the
   * member, in one line with the reads routeModelAPIReads answers, so Home's
   * read code runs as it runs in the browser. A route that refuses it throws
   * the server's own error at the Dashboard, as a refused list read does.
   * Any other POST is refused. Restored with the other mocks (tearDown). The
   * bodies are kept, in order, as the server got them.
   */
  public routeHomeOverviewPosts(data: {
    userId: ObjectID;
    projectId: ObjectID;
  }): Array<JSONObject> {
    const bodies: Array<JSONObject> = [];

    getJestSpyOn(API, "post").mockImplementation((async (options: {
      url?: unknown;
      data?: unknown;
    }): Promise<HTTPResponse<JSONObject>> => {
      const url: string = String(options.url || "");

      if (!url.includes(DASHBOARD_HOME_OVERVIEW_ROUTE)) {
        throw new Error(`No route here answers POST ${url}.`);
      }

      // Through JSON, as the browser sends it.
      const body: JSONObject = JSON.parse(
        JSON.stringify(options.data || {}),
      ) as JSONObject;

      bodies.push(body);

      const answer: JSONObject = await this.inLine((): Promise<JSONObject> => {
        return this.postJsonObject({
          uri: DASHBOARD_HOME_OVERVIEW_ROUTE,
          body: body,
          userId: data.userId,
          projectId: data.projectId,
        });
      });

      return new HTTPResponse<JSONObject>(200, answer, {});
    }) as never);

    return bodies;
  }

  /*
   * Once every routed read sent so far is answered or refused: a page whose
   * batch was refused part way still sends the reads it had started.
   */
  public async readsSettled(): Promise<void> {
    await this.readsInLine;
  }

  // A routed read, sent once every read sent before it is answered or refused.
  private inLine<T>(read: () => Promise<T>): Promise<T> {
    const answered: Promise<T> = this.readsInLine.then(read);

    // The next read waits for this one, answered or refused.
    this.readsInLine = answered.catch(() => {
      return undefined;
    });

    return answered;
  }

  /*
   * The dashboard's own reads of one record, through the real get-item
   * routes (#11615): every ModelAPI.getItem answered by getItem(), as the
   * reader, as routeModelAPIReads answers the lists - so a page's read code
   * runs as it runs in the browser, its select decided as the read goes
   * out. Answered one at a time, for the same reason. The reads are kept,
   * in order.
   */
  public routeModelAPIItemReads(data: {
    userId: ObjectID;
    projectId: ObjectID;
  }): Array<ItemRequest> {
    const reads: Array<ItemRequest> = [];
    let previous: Promise<unknown> = Promise.resolve();

    getJestSpyOn(ModelAPI, "getItem").mockImplementation((async (options: {
      modelType: { new (): BaseModel };
      id: ObjectID;
      select: Dictionary<unknown>;
    }): Promise<BaseModel | null> => {
      const request: ItemRequest & { userId: ObjectID; projectId: ObjectID } = {
        path: new options.modelType().crudApiPath!.toString(),
        id: options.id,
        select: options.select,
        userId: data.userId,
        projectId: data.projectId,
      };

      reads.push(request);

      const answered: Promise<BaseModel | null> = previous.then(() => {
        return this.getItem(request);
      });

      // The next read waits for this one, answered or refused.
      previous = answered.catch(() => {
        return undefined;
      });

      return await answered;
    }) as never);

    return reads;
  }

  /*
   * WHAT A READER'S BROWSER KNOWS OF THEIR PERMISSIONS, AS THE SERVER
   * TELLS IT (#11561).
   *
   * The dashboard's read code decides what to ask for by the reader's
   * permission snapshot - a column they may not read is left out of a
   * select (PermissionGate.canReadColumn). The server's answers name that
   * snapshot by its hash (UserAuthorization), and the Dashboard's own API
   * code fetches it from GET /api/permission-snapshot and keeps it
   * (#13705). One read through a list route the app registers, as the
   * reader, and its answer's headers handed to that code, in a tab that
   * shows the project; its fetch is answered as the server answers it, for
   * the request the read made (PermissionSnapshotAPI). PermissionGate then
   * reads this reader's permissions as the server holds them, as a page
   * does once its first answer has landed. forgetReaderPermissions forgets
   * them.
   */
  public async keepReaderPermissions(data: {
    // A list route the suite registers: "/service".
    path: string;
    userId: ObjectID;
    projectId: ObjectID;
  }): Promise<void> {
    await this.list({
      path: data.path,
      query: {},
      select: { _id: true },
      sort: {},
      limit: 1,
      userId: data.userId,
      projectId: data.projectId,
    });

    const answeredRequest: ExpressRequest | null = this.lastAnsweredRequest;

    if (
      !this.lastAnswerHeaders[PROJECT_PERMISSIONS_HASH_HEADER] ||
      !answeredRequest
    ) {
      throw new Error(
        `${data.path}/get-list named no project permissions to keep.`,
      );
    }

    showProjectInTab(data.projectId);

    /*
     * The browser's GET /api/permission-snapshot, answered for the request
     * the read made, and read as API reads every answer (HTTPResponse).
     */
    const fetchSnapshots: { mockRestore: () => void } = getJestSpyOn(
      API,
      "fetchPermissionSnapshots",
    ).mockImplementation(async (): Promise<JSONObject> => {
      return JSONFunctions.deserialize(
        PermissionSnapshots.toAnswer(
          PermissionSnapshots.ofRequest(answeredRequest),
        ),
      );
    });

    try {
      await (API as unknown as AnswerHeadersHandler).onResponseSuccessHeaders(
        { ...this.lastAnswerHeaders },
        { tenantid: data.projectId.toString() },
      );
    } finally {
      fetchSnapshots.mockRestore();
    }

    if (!PermissionUtil.getProjectPermissions(data.projectId.toString())) {
      throw new Error(
        `The project permissions ${data.path}/get-list named were not kept.`,
      );
    }
  }

  // Forgets every permission snapshot the browser kept, and the project its tab showed.
  public forgetReaderPermissions(): void {
    window.localStorage.clear();
    window.sessionStorage.clear();
    PermissionSnapshotRefresh.reset();
  }
}

// A model's rows, by one of their columns: names, ids.
export const valuesOf: <TModel extends BaseModel>(
  page: ListedPage<TModel>,
  column: string,
) => Array<string> = <TModel extends BaseModel>(
  page: ListedPage<TModel>,
  column: string,
): Array<string> => {
  return page.rows.map((row: TModel): string => {
    const value: unknown = (row as unknown as Dictionary<unknown>)[column];

    return value === undefined || value === null ? "" : String(value);
  });
};
