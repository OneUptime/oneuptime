import CommonAPI from "../../../Server/API/CommonAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import ProjectService from "../../../Server/Services/ProjectService";
import Project from "../../../Models/DatabaseModels/Project";
import RumApplicationService from "../../../Server/Services/RumApplicationService";
import RumApplicationOwnerUserService from "../../../Server/Services/RumApplicationOwnerUserService";
import RumApplicationOwnerTeamService from "../../../Server/Services/RumApplicationOwnerTeamService";
import RumSessionReplayViewService from "../../../Server/Services/RumSessionReplayViewService";
import RumSessionService from "../../../Server/Services/RumSessionService";
import RumSessionChunkService from "../../../Server/Services/RumSessionChunkService";
import ExceptionInstanceService from "../../../Server/Services/ExceptionInstanceService";
import TelemetryExceptionService from "../../../Server/Services/TelemetryExceptionService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import SessionReplayIdentity from "../../../Server/Utils/SessionReplay/SessionReplayIdentity";
import PreviousEncryptionSecret from "../../../Server/Utils/EncryptionSecretRotation/PreviousEncryptionSecret";
import SessionReplayReadService, {
  DEFAULT_SESSION_REPLAY_USERS_LIMIT,
  MAX_SESSION_REPLAY_SESSION_ID_LENGTH,
  MAX_SESSION_REPLAY_SUMMARIES_BATCH_SIZE,
  SessionReplayUsersRequest,
} from "../../../Server/Utils/SessionReplay/SessionReplayReadService";
import NotFoundException from "../../../Types/Exception/NotFoundException";
import {
  MAX_SESSION_REPLAY_CHUNKS_PER_READ,
  SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH,
  SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS,
  SESSION_REPLAY_MAX_SESSION_MS,
} from "../../../Types/Rum/SessionReplay";
import RumApplication from "../../../Models/DatabaseModels/RumApplication";
import RumSessionReplayView from "../../../Models/DatabaseModels/RumSessionReplayView";
import Label from "../../../Models/DatabaseModels/Label";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import Redis from "../../../Server/Infrastructure/Redis";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Dictionary from "../../../Types/Dictionary";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
import Exception from "../../../Types/Exception/Exception";
import ExceptionCode from "../../../Types/Exception/ExceptionCode";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import { PermissionHelper } from "../../../Types/PermissionHelper";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import UserType from "../../../Types/UserType";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import PaymentRequiredException from "../../../Types/Exception/PaymentRequiredException";
import SubscriptionPlan, {
  PlanType,
} from "../../../Types/Billing/SubscriptionPlan";
import {
  isTestBillingEnabled,
  setTestBillingEnabled,
} from "../Enterprise/TestBillingFlag";
import crypto from "crypto";
import zlib from "zlib";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

/*
 * The session-replay playback routes are the ONLY reader of the two
 * replay analytics tables: both models omit `crudApiPath`, so
 * ModelPermission is never invoked and the `payload` column's own read
 * ACL is, by itself, decorative. Every guarantee therefore has to be
 * proved at the handler, which is what this file does.
 *
 * A note on status codes. The requirement these tests were written
 * against says an under-privileged caller "gets 401". This repo maps
 * NotAuthenticatedException to 401 (not logged in) and
 * NotAuthorizedException to 422 (logged in, insufficient rights) - see
 * Types/Exception/ExceptionCode.ts - and every permission guard in the
 * codebase, including UserMiddleware.requirePermission, raises the
 * latter. Emitting 401 for an authenticated-but-unauthorized caller on
 * these five routes alone would be both HTTP-incorrect and inconsistent
 * with the rest of the API, so the tests assert the repo's real denial
 * (NotAuthorizedException / 422). The security property being pinned -
 * that a Viewer or ProjectMember cannot reach a recording - is identical.
 */

type RouterFunction = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

type RecordedRoute = {
  method: string;
  uri: string;
  handlers: Array<RouterFunction>;
};

const recordedRoutes: Array<RecordedRoute> = [];

type RecordRouteFunction = (
  method: string,
) => (uri: string, ...handlers: Array<RouterFunction>) => void;

const recordRoute: RecordRouteFunction = (method: string) => {
  return (uri: string, ...handlers: Array<RouterFunction>): void => {
    recordedRoutes.push({
      method: method.toUpperCase(),
      uri: uri,
      handlers: handlers,
    });
  };
};

const sessionReplayRouter: JSONObject = {
  get: recordRoute("get"),
  post: recordRoute("post"),
  put: recordRoute("put"),
  delete: recordRoute("delete"),
} as unknown as JSONObject;

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return sessionReplayRouter;
    },
    getClientIp: () => {
      return "203.0.113.7";
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendEntityArrayResponse: jest.fn(),
    sendJsonObjectResponse: jest.fn(),
    sendEmptySuccessResponse: jest.fn(),
    sendEntityResponse: jest.fn(),
    sendErrorResponse: jest.fn(),
  };
});

/*
 * The replay plan gate reads IsBillingEnabled. It is made a live switch so
 * the gate can be exercised, and it starts from whatever the environment
 * says - exactly what every other test in this file has always run under.
 */
jest.mock("../../../Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("../Enterprise/TestBillingFlag") =
    jest.requireActual(
      "../Enterprise/TestBillingFlag",
    ) as typeof import("../Enterprise/TestBillingFlag");
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  billingFlag.setTestBillingEnabled(actual["IsBillingEnabled"] === true);

  return billingFlag.withLiveBillingFlag(actual);
});

const LIST_ROUTE: string = "/telemetry/rum/session-replay/list";
const SUMMARIES_ROUTE: string = "/telemetry/rum/session-replay/summaries";
const MANIFEST_ROUTE: string = "/telemetry/rum/session-replay/manifest";
const CHUNKS_ROUTE: string = "/telemetry/rum/session-replay/chunks";
const HEARTBEAT_ROUTE: string = "/telemetry/rum/session-replay/heartbeat";
const FOR_EXCEPTION_ROUTE: string =
  "/telemetry/rum/session-replay/for-exception";
const INGEST_STATUS_ROUTE: string =
  "/telemetry/rum/session-replay/ingest-status";
const VIEWS_ROUTE: string = "/telemetry/rum/session-replay/views";
const USERS_ROUTE: string = "/telemetry/rum/session-replay/users";
const USER_FLOW_ROUTE: string = "/telemetry/rum/session-replay/user-flow";
const RESOLVE_ROUTE: string = "/telemetry/rum/session-replay/resolve";

/* A visitor id as the recorder mints it: 32 lowercase hex characters. */
const VISITOR_ID: string = "0123456789abcdef0123456789abcdef";

function findRoute(uri: string): RecordedRoute {
  const route: RecordedRoute | undefined = recordedRoutes.find(
    (candidate: RecordedRoute): boolean => {
      return candidate.method === "POST" && candidate.uri === uri;
    },
  );

  if (!route) {
    throw new Error(`Route not registered: ${uri}`);
  }

  return route;
}

type CallResult = {
  /* Exception handed to Response.sendErrorResponse by a guard or handler. */
  deniedWith: Exception | undefined;
  /* Exception thrown out of the handler into express' error path. */
  thrownToNext: unknown;
  /* True when the final route handler was actually entered. */
  reachedHandler: boolean;
  jsonBody: JSONObject | undefined;
  sentBuffer: Buffer | undefined;
  headers: Dictionary<string>;
};

/*
 * Runs a recorded route's middleware chain for real, starting at
 * requireUserAuthentication.
 *
 * Index 0 is UserMiddleware.getUserMiddleware, whose only job is to load
 * the session and populate userType / tenantId / tenant permissions on
 * the request - exactly the fields these fixtures set directly. Its
 * presence is asserted separately rather than executed, because running
 * it would require a live session store and would prove nothing about
 * authorization.
 */
async function callRoute(data: {
  uri: string;
  request: JSONObject;
  body: JSONObject;
  /*
   * Extra request headers (e.g. accept-encoding). Absent by default so
   * every test that does not name one runs the identity path exactly as
   * before the chunk route learned to gzip.
   */
  headers?: Dictionary<string>;
}): Promise<CallResult> {
  const route: RecordedRoute = findRoute(data.uri);

  const headers: Dictionary<string> = {};
  let sentBuffer: Buffer | undefined = undefined;

  const req: ExpressRequest = {
    ...data.request,
    body: data.body,
    params: {},
    query: {},
    headers: { "user-agent": "jest-agent", ...(data.headers ?? {}) },
  } as unknown as ExpressRequest;

  const res: ExpressResponse = {
    setHeader: (key: string, value: string): void => {
      headers[key] = value;
    },
    send: (payload: Buffer): void => {
      sentBuffer = payload;
    },
    status: jest.fn().mockReturnThis(),
    json: jest.fn(),
  } as unknown as ExpressResponse;

  /*
   * Held in a const container rather than in loop-scoped `let`s so the
   * per-iteration `next` closures never capture a mutable outer binding.
   */
  const outcome: { thrownToNext: unknown; reachedHandler: boolean } = {
    thrownToNext: undefined,
    reachedHandler: false,
  };

  for (let index: number = 1; index < route.handlers.length; index++) {
    const handler: RouterFunction | undefined = route.handlers[index];

    if (!handler) {
      break;
    }

    if (index === route.handlers.length - 1) {
      outcome.reachedHandler = true;
    }

    const step: { calledNext: boolean } = { calledNext: false };

    const next: NextFunction = ((error?: unknown): void => {
      step.calledNext = true;

      if (error) {
        outcome.thrownToNext = error;
      }
    }) as unknown as NextFunction;

    await handler(req, res, next);

    /*
     * A guard that answered the request itself never calls next, which
     * is precisely the denial being asserted.
     */
    if (!step.calledNext) {
      break;
    }
  }

  const sendErrorResponse: jest.Mock =
    Response.sendErrorResponse as unknown as jest.Mock;
  const sendJsonObjectResponse: jest.Mock =
    Response.sendJsonObjectResponse as unknown as jest.Mock;

  const errorCall: Array<unknown> | undefined = sendErrorResponse.mock
    .calls[0] as Array<unknown> | undefined;

  const jsonCall: Array<unknown> | undefined = sendJsonObjectResponse.mock
    .calls[0] as Array<unknown> | undefined;

  return {
    deniedWith: errorCall ? (errorCall[2] as Exception) : undefined,
    thrownToNext: outcome.thrownToNext,
    reachedHandler: outcome.reachedHandler,
    jsonBody: jsonCall ? (jsonCall[2] as JSONObject) : undefined,
    sentBuffer: sentBuffer,
    headers: headers,
  };
}

function buildPrincipal(data: {
  projectId: ObjectID;
  userId: ObjectID;
  permissions: Array<Permission>;
  labelIds?: Array<ObjectID> | undefined;
  /*
   * TeamPermission.scope is a real, admin-settable column (All / Owned /
   * Labels), and Owned is excluded from BOTH PermissionHelper filters -
   * so a fixture that never sets it cannot see the fail-open it causes.
   */
  scope?: PermissionScope | undefined;
}): {
  request: JSONObject;
  databaseProps: DatabaseCommonInteractionProps;
} {
  /*
   * isBlockPermission must be an explicit false, not omitted:
   * DatabaseCommonInteractionPropsUtil.getUserPermissions filters tenant
   * permissions with a strict `isBlockPermission === false`, so an
   * undefined here would silently drop every permission the fixture
   * grants - which is exactly what AccessTokenService writes for a real
   * team permission.
   */
  const userPermissions: Array<UserPermission> = data.permissions.map(
    (permission: Permission): UserPermission => {
      return {
        _type: "UserPermission",
        permission: permission,
        labelIds: data.labelIds || [],
        isBlockPermission: false,
        ...(data.scope !== undefined && { scope: data.scope }),
      };
    },
  );

  const tenantPermission: UserTenantAccessPermission = {
    _type: "UserTenantAccessPermission",
    projectId: data.projectId,
    permissions: userPermissions,
  };

  const permissionMap: Dictionary<UserTenantAccessPermission> = {};
  permissionMap[data.projectId.toString()] = tenantPermission;

  const databaseProps: DatabaseCommonInteractionProps = {
    tenantId: data.projectId,
    userId: data.userId,
    userType: UserType.User,
    userTenantAccessPermission: permissionMap,
  };

  return {
    request: {
      userType: UserType.User,
      tenantId: data.projectId,
      userTenantAccessPermission: permissionMap,
      userAuthorization: { userId: data.userId },
    } as unknown as JSONObject,
    databaseProps: databaseProps,
  };
}

/*
 * Adds an UNSCOPED ReadRumSessionReplay row on top of whatever the
 * principal already holds. The list guard does not accept
 * ReadRumSessionReplayPayload, so a payload-scoped reviewer needs this to
 * get into /list at all - which is precisely the shape that makes the
 * identity column's label scope worth checking separately.
 */
function grantUnscopedListPermission(
  databaseProps: DatabaseCommonInteractionProps,
  projectId: ObjectID,
): void {
  const tenantPermission: UserTenantAccessPermission | undefined =
    databaseProps.userTenantAccessPermission?.[projectId.toString()];

  if (!tenantPermission) {
    throw new Error("Principal has no tenant permission to extend.");
  }

  tenantPermission.permissions.push({
    _type: "UserPermission",
    permission: Permission.ReadRumSessionReplay,
    labelIds: [],
    isBlockPermission: false,
  });
}

/* Minimal stand-in for the ClickHouse client's ResultSet. */
function fakeResultSet(rows: Array<JSONObject>): unknown {
  return {
    json: async (): Promise<JSONObject> => {
      return { data: rows } as unknown as JSONObject;
    },
  };
}

function buildHeaderRow(data: {
  sessionId: string;
  projectId: ObjectID;
  rumApplicationId: ObjectID;
}): JSONObject {
  return {
    sessionId: data.sessionId,
    headerProjectId: data.projectId.toString(),
    applicationId: data.rumApplicationId.toString(),
    aggStartTime: 1700000000000,
    aggEndTime: 1700000060000,
    aggDurationMs: 60000,
    aggIsFinalized: true,
    aggSealedReason: "final-chunk",
    aggChunkCount: 4,
    aggMaxChunkIndex: 3,
    aggMissingChunkCount: 0,
    aggEventCount: 400,
    aggPayloadBytes: 4096,
    aggHasError: true,
    aggErrorCount: 1,
    aggRageClickCount: 0,
    aggDeadClickCount: 0,
    aggErrorClickCount: 0,
    aggRefreshRageCount: 0,
    aggPageCount: 2,
    aggTriggerReason: "error",
    aggMaskingMode: "MaskAllText",
    aggConsentState: "Granted",
    aggRecorderKind: "dom",
    aggRecorderVersion: "1.0.0",
    aggRrwebVersion: "2.1.1",
    aggSchemaVersion: 1,
    aggWireVersion: 1,
    aggEntryUrl: "https://example.com/",
    aggExitUrl: "https://example.com/checkout",
    aggRoutes: ["/", "/checkout"],
    aggBrowserName: "Chrome",
    aggBrowserVersion: "120",
    aggOsName: "macOS",
    aggDeviceType: "desktop",
    aggCountryCode: "GB",
    aggViewportWidth: 1440,
    aggViewportHeight: 900,
    aggFidelityNotices: ["canvas-not-recorded"],
    aggFullSnapshotChunkIndexes: [0, 2],
    aggTraceIds: [],
    aggExceptionFingerprints: ["fp-1"],
    aggClockSkewMs: 12,
    aggIdentifiedUserKey: "hmac-key",
    aggSamplePercentage: 10,
  };
}

describe("Session replay playback API", () => {
  let projectId: ObjectID;
  let userId: ObjectID;
  let applicationAId: ObjectID;
  let applicationBId: ObjectID;
  let labelAId: ObjectID;
  let labelBId: ObjectID;

  let headerQuerySpy: jest.SpyInstance;
  let chunkQuerySpy: jest.SpyInstance;
  let exceptionQuerySpy: jest.SpyInstance;
  let findOneBySpy: jest.SpyInstance;
  let findBySpy: jest.SpyInstance;
  let ownerUserFindBySpy: jest.SpyInstance;
  let recordViewSpy: jest.SpyInstance;
  let recordSecondsWatchedSpy: jest.SpyInstance;
  let viewFindOneBySpy: jest.SpyInstance;

  beforeAll(() => {
    recordedRoutes.length = 0;
    /*
     * Loaded lazily rather than with a top-level import. TelemetryAPI
     * calls Express.getRouter() at module scope, so a static import would
     * run the mock factory during the import phase - before the const
     * router above is initialised - and die in the temporal dead zone.
     */
    // eslint-disable-next-line @typescript-eslint/no-require-imports
    require("../../../Server/API/TelemetryAPI");
  });

  beforeEach(() => {
    jest.clearAllMocks();

    projectId = ObjectID.generate();
    userId = ObjectID.generate();
    applicationAId = ObjectID.generate();
    applicationBId = ObjectID.generate();
    labelAId = ObjectID.generate();
    labelBId = ObjectID.generate();

    headerQuerySpy = jest
      .spyOn(RumSessionService, "executeQuery")
      .mockResolvedValue(fakeResultSet([]) as never);

    chunkQuerySpy = jest
      .spyOn(RumSessionChunkService, "executeQuery")
      .mockResolvedValue(fakeResultSet([]) as never);

    /*
     * The exception -> replay lookup consults the exception instance
     * table for live sessions before it reads headers. Empty by default;
     * the for-exception suite overrides it where the side index matters.
     */
    exceptionQuerySpy = jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockResolvedValue(fakeResultSet([]) as never);

    SessionReplayReadService.clearActivitySummaryCache();
    SessionReplayReadService.setPublishedRecorderVersionProvider(null);

    findOneBySpy = jest.spyOn(RumApplicationService, "findOneBy");
    findBySpy = jest.spyOn(RumApplicationService, "findBy");

    // Nobody owns anything unless a test says so.
    ownerUserFindBySpy = jest
      .spyOn(RumApplicationOwnerUserService, "findBy")
      .mockResolvedValue([] as never);
    jest
      .spyOn(RumApplicationOwnerTeamService, "findBy")
      .mockResolvedValue([] as never);

    recordViewSpy = jest.spyOn(RumSessionReplayViewService, "recordView");
    recordSecondsWatchedSpy = jest
      .spyOn(RumSessionReplayViewService, "recordSecondsWatched")
      .mockResolvedValue(undefined);
    viewFindOneBySpy = jest
      .spyOn(RumSessionReplayViewService, "findOneBy")
      .mockResolvedValue(null);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function mockProps(props: DatabaseCommonInteractionProps): void {
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(props);
  }

  function mockApplication(data: {
    id: ObjectID;
    labelIds: Array<ObjectID>;
  }): void {
    const application: RumApplication = new RumApplication();
    application.id = data.id;
    application.projectId = projectId;
    application.labels = data.labelIds.map((labelId: ObjectID): Label => {
      const label: Label = new Label();
      label.id = labelId;
      return label;
    });

    findOneBySpy.mockResolvedValue(application);
    /*
     * The scope resolver asks which applications carry a caller's labels
     * (`labels` in the query); the scans list every application. Both read
     * through findBy, so the fake answers the label question honestly.
     */
    findBySpy.mockImplementation(async (findBy: unknown) => {
      const labelFilter: unknown = (
        findBy as { query?: { labels?: unknown } } | undefined
      )?.query?.labels;

      if (Array.isArray(labelFilter)) {
        const wanted: Array<string> = labelFilter.map((id: unknown) => {
          return String(id);
        });

        return data.labelIds.some((labelId: ObjectID): boolean => {
          return wanted.includes(labelId.toString());
        })
          ? [application]
          : [];
      }

      return [application];
    });
  }

  /*
   * The RUM applications the caller owns, as the owner tables list them:
   * asked for the caller (which applications do they own?) or for one
   * application (who owns it?).
   */
  function mockOwnedApplications(applicationIds: Array<ObjectID>): void {
    ownerUserFindBySpy.mockImplementation((async (findBy: {
      query: JSONObject;
    }) => {
      const forApplication: unknown = findBy.query["rumApplicationId"];

      return applicationIds
        .filter((rumApplicationId: ObjectID): boolean => {
          return (
            forApplication === undefined ||
            String(forApplication) === rumApplicationId.toString()
          );
        })
        .map((rumApplicationId: ObjectID) => {
          return { rumApplicationId: rumApplicationId, userId: userId };
        });
    }) as never);
  }

  function mockSessionHeader(rumApplicationId: ObjectID): void {
    headerQuerySpy.mockResolvedValue(
      fakeResultSet([
        buildHeaderRow({
          sessionId: "session-1",
          projectId: projectId,
          rumApplicationId: rumApplicationId,
        }),
      ]) as never,
    );
  }

  /*
   * A view row the CALLER owns. The handler queries with viewedByUserId in
   * the predicate, so this stands in for "the lookup matched".
   */
  function mockOwnView(data: {
    viewId: ObjectID;
    rumApplicationId: ObjectID;
  }): void {
    const view: RumSessionReplayView = new RumSessionReplayView();
    view.id = data.viewId;
    view.projectId = projectId;
    view.rumApplicationId = data.rumApplicationId;
    view.viewedByUserId = userId;

    viewFindOneBySpy.mockResolvedValue(view);
  }

  function mockRecordedView(): ObjectID {
    const viewId: ObjectID = ObjectID.generate();
    const view: RumSessionReplayView = new RumSessionReplayView();
    view.id = viewId;
    recordViewSpy.mockResolvedValue(view);
    return viewId;
  }

  describe("guard shape", () => {
    test("all eleven routes are registered and every one carries the three-middleware guard", () => {
      for (const uri of [
        LIST_ROUTE,
        SUMMARIES_ROUTE,
        RESOLVE_ROUTE,
        USERS_ROUTE,
        USER_FLOW_ROUTE,
        MANIFEST_ROUTE,
        CHUNKS_ROUTE,
        HEARTBEAT_ROUTE,
        VIEWS_ROUTE,
        FOR_EXCEPTION_ROUTE,
        INGEST_STATUS_ROUTE,
      ]) {
        const route: RecordedRoute = findRoute(uri);

        expect(route.handlers).toHaveLength(4);
        expect(route.handlers[0]).toBe(UserMiddleware.getUserMiddleware);
        expect(route.handlers[1]).toBe(
          UserMiddleware.requireUserAuthentication,
        );
      }
    });

    /*
     * handlers[2] is the permission guard itself, and swapping the payload
     * guard for the list guard on /manifest or /chunks would leave the
     * shape assertion above entirely green. The three payload routes must
     * share ONE guard instance and the two list routes another, and the
     * two must not be the same object.
     */
    test("the payload routes and the list routes carry different permission guards", () => {
      const payloadGuard: RouterFunction | undefined =
        findRoute(MANIFEST_ROUTE).handlers[2];
      const listGuard: RouterFunction | undefined =
        findRoute(LIST_ROUTE).handlers[2];

      expect(payloadGuard).toBeDefined();
      expect(listGuard).toBeDefined();
      expect(payloadGuard).not.toBe(listGuard);

      for (const uri of [
        MANIFEST_ROUTE,
        CHUNKS_ROUTE,
        HEARTBEAT_ROUTE,
        VIEWS_ROUTE,
      ]) {
        expect(findRoute(uri).handlers[2]).toBe(payloadGuard);
      }

      expect(findRoute(FOR_EXCEPTION_ROUTE).handlers[2]).toBe(listGuard);
      /* The rollup projects nothing the list does not: same guard instance. */
      expect(findRoute(USERS_ROUTE).handlers[2]).toBe(listGuard);
      /* Nor do the journeys, narrowed or not. */
      expect(findRoute(USER_FLOW_ROUTE).handlers[2]).toBe(listGuard);
      /*
       * Audit summaries admit audit-only roles so optional enrichment cannot
       * redirect them, but the handler exposes metadata only after a separate
       * application-scoped list-permission check.
       */
      const summaryGuard: RouterFunction | undefined =
        findRoute(SUMMARIES_ROUTE).handlers[2];
      expect(summaryGuard).toBeDefined();
      expect(summaryGuard).not.toBe(listGuard);
      expect(summaryGuard).not.toBe(payloadGuard);
      /*
       * Resolve admits every telemetry reader so a replay link on a log line
       * cannot 422 a Viewer on each expand; the handler filters to the list
       * scope. Its own instance, so it can never be mistaken for either.
       */
      const resolveGuard: RouterFunction | undefined =
        findRoute(RESOLVE_ROUTE).handlers[2];
      expect(resolveGuard).toBeDefined();
      expect(resolveGuard).not.toBe(listGuard);
      expect(resolveGuard).not.toBe(payloadGuard);
      expect(resolveGuard).not.toBe(summaryGuard);
    });
  });

  /*
   * The one caller the note on status codes at the top of this file does NOT
   * cover: somebody with no credentials at all. That is a 401 - it is the case
   * NotAuthenticatedException exists for - and in practice it is a reviewer
   * whose replay tab sat open past the access-token lifetime, so the cookie
   * stopped being sent. The browser client refreshes the session and replays
   * the request on a 401 and on nothing else, which is why these assert the
   * code and not merely a refusal.
   */
  describe("an expired session is asked to authenticate, on every route", () => {
    const allRoutes: Array<string> = [
      LIST_ROUTE,
      SUMMARIES_ROUTE,
      RESOLVE_ROUTE,
      USERS_ROUTE,
      USER_FLOW_ROUTE,
      MANIFEST_ROUTE,
      CHUNKS_ROUTE,
      HEARTBEAT_ROUTE,
      VIEWS_ROUTE,
      FOR_EXCEPTION_ROUTE,
      INGEST_STATUS_ROUTE,
    ];

    function expectAuthenticationRequired(denied: Exception | undefined): void {
      expect(denied).toBeInstanceOf(NotAuthenticatedException);
      expect(denied?.code).toBe(ExceptionCode.NotAuthenticatedException);
      expect(denied?.code).toBe(401);
      expect(denied?.message).toBe(
        UserMiddleware.AUTHENTICATION_REQUIRED_MESSAGE,
      );
    }

    test.each(allRoutes)(
      "%s refuses a Public caller carrying a tenant with 401 and reads nothing",
      async (uri: string) => {
        const result: CallResult = await callRoute({
          uri: uri,
          request: {
            userType: UserType.Public,
            tenantId: projectId,
          } as unknown as JSONObject,
          body: { sessionId: "session-1" },
        });

        expectAuthenticationRequired(result.deniedWith);
        expect(result.reachedHandler).toBe(false);
        expect(result.thrownToNext).toBeUndefined();
        expect(headerQuerySpy).not.toHaveBeenCalled();
        expect(chunkQuerySpy).not.toHaveBeenCalled();
        expect(recordViewSpy).not.toHaveBeenCalled();
      },
    );

    /*
     * requireUserAuthentication answers first on the real chain, so this runs
     * each route's permission guard (handlers[2]) by itself. It must ask "who
     * are you?" before comparing permissions too; otherwise an anonymous
     * request that ever reached it would get the 422 - the answer that left
     * the customer's dashboard stuck.
     */
    test.each(allRoutes)(
      "%s: the permission guard alone answers an anonymous caller with 401, not 422",
      async (uri: string) => {
        const guard: RouterFunction | undefined = findRoute(uri).handlers[2];

        expect(guard).toBeDefined();

        const req: ExpressRequest = {
          userType: UserType.Public,
          tenantId: projectId,
          headers: {},
        } as unknown as ExpressRequest;

        const res: ExpressResponse = {
          status: jest.fn().mockReturnThis(),
          send: jest.fn(),
        } as unknown as ExpressResponse;

        const next: jest.Mock = jest.fn();

        await guard!(req, res, next as unknown as NextFunction);

        expect(next).not.toHaveBeenCalled();

        const sendErrorResponse: jest.Mock =
          Response.sendErrorResponse as unknown as jest.Mock;

        expectAuthenticationRequired(
          sendErrorResponse.mock.calls[0]?.[2] as Exception | undefined,
        );
      },
    );

    test("a logged-in caller without the payload permission still gets the 422, not a 401", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectMember],
      });

      mockProps(principal.databaseProps);

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      expect(result.deniedWith).toBeInstanceOf(NotAuthorizedException);
      expect(result.deniedWith).not.toBeInstanceOf(NotAuthenticatedException);
      expect(result.deniedWith?.code).toBe(
        ExceptionCode.NotAuthorizedException,
      );
      expect(result.reachedHandler).toBe(false);
    });
  });

  /*
   * The chunk table's replace key is (projectId, sessionId, tabId,
   * chunkIndex) - rumApplicationId is a plain column. sessionId is minted
   * by the browser, so two applications can share one. Authorizing an
   * application and then reading on (projectId, sessionId) alone is a
   * cross-application disclosure.
   */
  describe("chunk reads are pinned to the authorized application", () => {
    test("the manifest query filters on the application resolved from the header", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });
      mockRecordedView();

      await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      const statement: Statement = chunkQuerySpy.mock.calls[0]![0] as Statement;

      expect(statement.query).toContain("rumApplicationId = ");
      expect(Object.values(statement.query_params)).toContain(
        applicationAId.toString(),
      );
    });

    test("the chunk query filters on the application resolved from the header", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          { chunkIndex: 0, servedPayload: "[1]", isServed: 1 },
        ]) as never,
      );

      await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: [0],
        },
      });

      expect(chunkQuerySpy).toHaveBeenCalledTimes(1);

      const statement: Statement = chunkQuerySpy.mock.calls[0]![0] as Statement;
      expect(statement.query).toContain("rumApplicationId = ");
      expect(Object.values(statement.query_params)).toContain(
        applicationAId.toString(),
      );
      expect(Object.values(statement.query_params)).not.toContain(
        applicationBId.toString(),
      );
    });

    /*
     * A caller-supplied rumApplicationId is a DISAMBIGUATOR: it narrows
     * which header row is read, and the application THAT row names is
     * what gets authorized. Naming an application the session was never
     * recorded under finds no header, so it cannot widen access.
     */
    test("a caller-supplied rumApplicationId only narrows the header read and is authorized on its own merits", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      /* No header exists under application B, whatever the body says. */
      headerQuerySpy.mockResolvedValue(fakeResultSet([]) as never);
      mockApplication({ id: applicationAId, labelIds: [] });

      const result: CallResult = await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: [0],
          rumApplicationId: applicationBId.toString(),
        },
      });

      const headerStatement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(headerStatement.query).toContain("rumApplicationId = ");
      expect(Object.values(headerStatement.query_params)).toContain(
        applicationBId.toString(),
      );

      expect(result.thrownToNext).toBeInstanceOf(NotFoundException);
      expect(chunkQuerySpy).not.toHaveBeenCalled();
    });

    test("a malformed disambiguator is a bad request", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1", rumApplicationId: "nope" },
      });

      expect(result.thrownToNext).toBeInstanceOf(BadDataException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
      expect(recordViewSpy).not.toHaveBeenCalled();
    });

    test("a sessionId that exists under two applications is refused rather than resolved to the newest", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelAId],
      });

      mockProps(principal.databaseProps);

      /*
       * Application A is the caller's own and sorts first (newest). Under
       * the old LIMIT 1 the label check would pass on A and the chunk
       * reads would then serve B's recording.
       */
      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          buildHeaderRow({
            sessionId: "session-1",
            projectId: projectId,
            rumApplicationId: applicationAId,
          }),
          buildHeaderRow({
            sessionId: "session-1",
            projectId: projectId,
            rumApplicationId: applicationBId,
          }),
        ]) as never,
      );
      mockApplication({ id: applicationAId, labelIds: [labelAId] });
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      expect(result.thrownToNext).toBeInstanceOf(BadDataException);
      expect(chunkQuerySpy).not.toHaveBeenCalled();
      expect(recordViewSpy).not.toHaveBeenCalled();
    });
  });

  /*
   * PermissionScope.Owned is excluded from getNonAccessControlPermissions
   * AND from getAccessControlPermissions, because the ORM enforces it
   * separately via OwnedScopePermission. This bespoke path has no such
   * step, so an Owned grant must be refused, never treated as unscoped.
   */
  /*
   * An Owned-scoped grant reads the recordings of the RUM applications the
   * caller (or one of their teams) owns - the scope every telemetry read
   * follows - and nothing else: never the whole project.
   */
  describe("PermissionScope.Owned reads only the applications the caller owns", () => {
    function ownedPrincipal(permission: Permission): {
      request: JSONObject;
      databaseProps: DatabaseCommonInteractionProps;
    } {
      return buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [permission],
        scope: PermissionScope.Owned,
      });
    }

    test("an Owned-scoped payload grant cannot read a recording of an application it does not own", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownedPrincipal(Permission.ReadRumSessionReplayPayload);

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });
      mockOwnedApplications([applicationBId]);
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      expect(result.thrownToNext).toBeInstanceOf(NotAuthorizedException);
      expect(recordViewSpy).not.toHaveBeenCalled();
      expect(chunkQuerySpy).not.toHaveBeenCalled();
    });

    test("an Owned-scoped payload grant reads a recording of an application it owns", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownedPrincipal(Permission.ReadRumSessionReplayPayload);

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });
      mockOwnedApplications([applicationAId]);
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.deniedWith).toBeUndefined();
      expect(recordViewSpy).toHaveBeenCalled();
      /*
       * The recording's application is the one decided on: who owns it is
       * looked up for it, rather than every application the caller owns.
       */
      const ownerQueries: Array<JSONObject> = ownerUserFindBySpy.mock.calls.map(
        (call: Array<unknown>): JSONObject => {
          return (call[0] as { query: JSONObject }).query;
        },
      );
      expect(ownerQueries).toHaveLength(1);
      expect(String(ownerQueries[0]!["rumApplicationId"])).toBe(
        applicationAId.toString(),
      );
    });

    test("the playback's pages ask nothing more of the database once the owners are known", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownedPrincipal(Permission.ReadRumSessionReplayPayload);

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });
      mockOwnedApplications([applicationAId]);

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          { chunkIndex: 0, servedPayload: "[1]", isServed: 1 },
        ]) as never,
      );

      for (const chunkIndex of [0, 1, 2]) {
        const page: CallResult = await callRoute({
          uri: CHUNKS_ROUTE,
          request: principal.request,
          body: {
            sessionId: "session-1",
            tabId: "tab-1",
            chunkIndexes: [chunkIndex],
          },
        });

        expect(page.thrownToNext).toBeUndefined();
      }

      expect(chunkQuerySpy).toHaveBeenCalledTimes(3);
      // One application load, one owners lookup, and no project-wide scan.
      expect(findOneBySpy).toHaveBeenCalledTimes(1);
      expect(ownerUserFindBySpy).toHaveBeenCalledTimes(1);
      expect(findBySpy).not.toHaveBeenCalled();
    });

    test("a label-scoped viewer's pages are decided from the application's own labels", async () => {
      const viewer: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelAId],
      });

      mockProps(viewer.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          { chunkIndex: 0, servedPayload: "[1]", isServed: 1 },
        ]) as never,
      );

      for (const chunkIndex of [0, 1, 2]) {
        const page: CallResult = await callRoute({
          uri: CHUNKS_ROUTE,
          request: viewer.request,
          body: {
            sessionId: "session-1",
            tabId: "tab-1",
            chunkIndexes: [chunkIndex],
          },
        });

        expect(page.thrownToNext).toBeUndefined();
      }

      expect(chunkQuerySpy).toHaveBeenCalledTimes(3);
      // Neither the labelled applications nor the owners are looked up.
      expect(findBySpy).not.toHaveBeenCalled();
      expect(ownerUserFindBySpy).not.toHaveBeenCalled();
    });

    test("an Owned-scoped list grant that owns nothing reads no exception's sessions, never the whole project's", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownedPrincipal(Permission.ReadRumSessionReplay);

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });

      const result: CallResult = await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: { fingerprint: "fp-1" },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect((result.jsonBody as JSONObject | undefined)?.["sessions"]).toEqual(
        [],
      );
      /* Above all: no unfiltered project-wide query was issued. */
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("an Owned-scoped grant lists the sessions of an application it owns, and no other", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownedPrincipal(Permission.ReadRumSessionReplay);

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });
      mockOwnedApplications([applicationAId]);

      const owned: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect(owned.thrownToNext).toBeUndefined();
      expect(headerQuerySpy).toHaveBeenCalled();

      jest.clearAllMocks();
      mockProps({ ...principal.databaseProps });
      mockApplication({ id: applicationBId, labelIds: [labelBId] });
      mockOwnedApplications([applicationAId]);

      const notOwned: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationBId.toString() },
      });

      expect(notOwned.thrownToNext).toBeInstanceOf(NotAuthorizedException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    /*
     * The identity column is optional: a refusal leaves it out. A lookup
     * that fails is an error rather than a refusal, so the listing reports
     * it instead of quietly coming back without the column.
     */
    test("a failed owners lookup is an error, not a listing without the identity column", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownedPrincipal(Permission.ReadRumSessionReplayPayload);

      grantUnscopedListPermission(principal.databaseProps, projectId);

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });
      ownerUserFindBySpy.mockRejectedValue(new Error("owner lookup failed"));

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect(String(result.thrownToNext)).toContain("owner lookup failed");
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });
  });

  /*
   * A block with labels takes away the applications carrying them, whatever
   * else the caller holds - an owner's unscoped grant included.
   */
  describe("a block with labels takes applications away", () => {
    function principalWithBlock(): {
      request: JSONObject;
      databaseProps: DatabaseCommonInteractionProps;
    } {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      principal.databaseProps.userTenantAccessPermission![
        projectId.toString()
      ]!.permissions.push({
        _type: "UserPermission",
        permission: Permission.ReadRumSessionReplayPayload,
        labelIds: [labelBId],
        isBlockPermission: true,
      });

      return principal;
    }

    test("an unscoped payload grant with a labelled block cannot watch a recording of a blocked application", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWithBlock();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationBId);
      mockApplication({ id: applicationBId, labelIds: [labelBId] });
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      expect(result.thrownToNext).toBeInstanceOf(NotAuthorizedException);
      expect(recordViewSpy).not.toHaveBeenCalled();
      expect(chunkQuerySpy).not.toHaveBeenCalled();
    });

    test("the same grant still watches a recording of an application the block does not reach", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWithBlock();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(recordViewSpy).toHaveBeenCalled();
    });

    test("a block with no labels refuses the recording outright", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWithBlock();
      principal.databaseProps.userTenantAccessPermission![
        projectId.toString()
      ]!.permissions[1]!.labelIds = [];

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      /* The route guard refuses it first - the scope never widens it back. */
      expect(result.deniedWith ?? result.thrownToNext).toBeInstanceOf(
        NotAuthorizedException,
      );
      expect(recordViewSpy).not.toHaveBeenCalled();
    });
  });

  /*
   * The core of the design: the payload guard must NOT be the OR-list
   * createTelemetryReadAccessGuard builds, which already contains
   * ProjectMember, Viewer and TelemetryViewer. If someone ever
   * "simplifies" these routes onto that helper, these four cases fail.
   */
  describe("payload routes reject the roles createTelemetryReadAccessGuard would have admitted", () => {
    const deniedRoles: Array<{ name: string; permission: Permission }> = [
      { name: "Viewer", permission: Permission.Viewer },
      { name: "ProjectMember", permission: Permission.ProjectMember },
      { name: "TelemetryViewer", permission: Permission.TelemetryViewer },
      { name: "TelemetryMember", permission: Permission.TelemetryMember },
    ];

    test.each(deniedRoles)(
      "a $name-only principal is denied /manifest",
      async (role: { name: string; permission: Permission }) => {
        const principal: {
          request: JSONObject;
          databaseProps: DatabaseCommonInteractionProps;
        } = buildPrincipal({
          projectId: projectId,
          userId: userId,
          permissions: [role.permission],
        });

        mockProps(principal.databaseProps);
        mockSessionHeader(applicationAId);
        mockApplication({ id: applicationAId, labelIds: [] });
        mockRecordedView();

        const result: CallResult = await callRoute({
          uri: MANIFEST_ROUTE,
          request: principal.request,
          body: { sessionId: "session-1" },
        });

        expect(result.deniedWith).toBeInstanceOf(NotAuthorizedException);
        expect(result.deniedWith?.code).toBe(422);
        expect(result.reachedHandler).toBe(false);
        // Nothing was read, and no audit row claims a view that never happened.
        expect(headerQuerySpy).not.toHaveBeenCalled();
        expect(recordViewSpy).not.toHaveBeenCalled();
      },
    );

    test.each(deniedRoles)(
      "a $name-only principal is denied /chunks",
      async (role: { name: string; permission: Permission }) => {
        const principal: {
          request: JSONObject;
          databaseProps: DatabaseCommonInteractionProps;
        } = buildPrincipal({
          projectId: projectId,
          userId: userId,
          permissions: [role.permission],
        });

        mockProps(principal.databaseProps);
        mockSessionHeader(applicationAId);
        mockApplication({ id: applicationAId, labelIds: [] });

        const result: CallResult = await callRoute({
          uri: CHUNKS_ROUTE,
          request: principal.request,
          body: {
            sessionId: "session-1",
            tabId: "tab-1",
            chunkIndexes: [0],
          },
        });

        expect(result.deniedWith).toBeInstanceOf(NotAuthorizedException);
        expect(result.deniedWith?.code).toBe(422);
        expect(result.reachedHandler).toBe(false);
        expect(chunkQuerySpy).not.toHaveBeenCalled();
      },
    );

    test("ReadRumSessionReplay alone is not enough to watch a recording", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplay],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      expect(result.deniedWith).toBeInstanceOf(NotAuthorizedException);
      expect(result.reachedHandler).toBe(false);
    });

    test("ReadRumSessionReplayPayload alone reaches the manifest handler", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      expect(result.deniedWith).toBeUndefined();
      expect(result.thrownToNext).toBeUndefined();
      expect(result.reachedHandler).toBe(true);
      expect(result.jsonBody).toBeDefined();
    });
  });

  describe("application scope", () => {
    test("a caller scoped to application A is refused a session in application B", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelAId],
      });

      mockProps(principal.databaseProps);
      // The session belongs to application B, which carries a different label.
      mockSessionHeader(applicationBId);
      mockApplication({ id: applicationBId, labelIds: [labelBId] });
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      expect(result.thrownToNext).toBeInstanceOf(NotAuthorizedException);
      expect((result.thrownToNext as Exception).code).toBe(422);
      // The audit row is written only after authorization succeeds.
      expect(recordViewSpy).not.toHaveBeenCalled();
    });

    test("the owning application is resolved from the session header, never from the request body", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelAId],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationBId);
      mockApplication({ id: applicationBId, labelIds: [labelBId] });
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          // A caller-supplied application id must be ignored entirely.
          rumApplicationId: applicationAId.toString(),
        },
      });

      expect(result.thrownToNext).toBeInstanceOf(NotAuthorizedException);

      const lookupArgs: JSONObject = findOneBySpy.mock
        .calls[0]![0] as JSONObject;
      const query: JSONObject = lookupArgs["query"] as JSONObject;
      expect(query["_id"]).toBe(applicationBId.toString());
    });

    test("a caller whose label matches the owning application is allowed", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelAId],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [labelAId, labelBId] });
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.deniedWith).toBeUndefined();
      expect(recordViewSpy).toHaveBeenCalledTimes(1);
    });

    test("the tenant comes from databaseProps, not from the body", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });
      mockRecordedView();

      const otherProjectId: ObjectID = ObjectID.generate();

      await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          projectId: otherProjectId.toString(),
          tenantId: otherProjectId.toString(),
        },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      const params: Record<string, unknown> = statement.query_params;

      expect(Object.values(params)).toContain(projectId.toString());
      expect(Object.values(params)).not.toContain(otherProjectId.toString());
    });
  });

  describe("list query", () => {
    /*
     * A list finds its page's sessions first (#12248), then reads only
     * their headers. An unfiltered newest-first list finds them in the sort
     * key (the key read); any other list asks its own statement for their
     * ids. This answers every read as a table holding `rows`, one version
     * a session, would.
     */
    function answerListReads(rows: Array<JSONObject>): void {
      headerQuerySpy.mockImplementation((async (
        statement: Statement,
      ): Promise<unknown> => {
        if (statement.query.includes("AS newestStartTime")) {
          return fakeResultSet(
            rows.map((row: JSONObject): JSONObject => {
              return {
                newestStartTime: row["aggStartTime"] ?? 0,
                newestSessionId: row["sessionId"],
              };
            }),
          );
        }

        if (statement.query.includes("AS pageSessionId")) {
          return fakeResultSet(
            rows.map((row: JSONObject): JSONObject => {
              return { pageSessionId: row["sessionId"] };
            }),
          );
        }

        return fakeResultSet(rows);
      }) as never);
    }

    function listReads(): Array<Statement> {
      return (headerQuerySpy.mock.calls as Array<Array<unknown>>).map(
        (call: Array<unknown>): Statement => {
          return call[0] as Statement;
        },
      );
    }

    // The read of the page's headers: the list's statement, every column argMax'd.
    function headersRead(): Statement {
      const headers: Array<Statement> = listReads().filter(
        (statement: Statement): boolean => {
          return statement.query.includes("AS applicationId");
        },
      );

      expect(headers).toHaveLength(1);

      return headers[0]!;
    }

    test("de-duplicates ReplacingMergeTree rows with argMax over the session identity", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplay],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });
      answerListReads([{ sessionId: "a", aggStartTime: 1700000000000 }]);

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      // The page's sessions in the sort key, then only their headers.
      expect(headerQuerySpy).toHaveBeenCalledTimes(2);

      const query: string = headersRead().query;

      expect(query).toContain("argMax(");
      expect(query).toContain("argMax(startTime, version)");
      expect(query).toContain(
        "GROUP BY projectId, rumApplicationId, sessionId",
      );

      for (const read of listReads()) {
        // No FINAL support exists in this repo; it must never appear.
        expect(read.query).not.toContain(" FINAL");
        // A read must never resurrect rows past their retention date.
        expect(read.query).toContain("retentionDate >= now()");
        /*
         * 'break' silently returns partial results; the whole point of not
         * using BaseAnalyticsAPI is to avoid that.
         */
        expect(read.query).toContain("timeout_overflow_mode = 'throw'");
      }
    });

    /*
     * Watching implies listing.
     *
     * RumSession's table read ACL contains ReadRumSessionReplayPayload for a
     * reason it states outright: a role granted only the watch permission
     * could fetch payloads - the payload routes authorize on it alone - while
     * being 401'd on the manifest and the list, which is an incoherent grant
     * rather than a safer one. The list guard did not mirror it, so the
     * natural support-engineer role ("Watch Session Replays" + "Read RUM
     * Application") got a permission error on the session list and a silently
     * missing "Watch what the user saw" card on every exception page.
     */
    test("a caller with only the watch permission can still list sessions", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect(result.deniedWith).toBeUndefined();
      expect(headerQuerySpy).toHaveBeenCalledTimes(1);
    });

    test("a Viewer still cannot list sessions", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.Viewer],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect(result.deniedWith).toBeInstanceOf(NotAuthorizedException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    /*
     * The identity filter takes the end-user REFERENCE a person can see in
     * the list, and the server derives the digest with the same per-project
     * HMAC the ingest used. It used to take the digest itself - a value
     * displayed nowhere in the product and computed by no endpoint - so
     * every input a human could plausibly type returned nothing.
     */
    test("an end-user reference is hashed server side before it reaches the query", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        /* Holds the narrower identity permission - see the gate test below. */
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: { identifiedUserRef: "jane@example.com" },
        },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;

      const expectedKey: string = SessionReplayIdentity.buildUserKey({
        projectId: projectId,
        userRef: "jane@example.com",
      });

      const bound: string = JSON.stringify(statement.query_params);

      /* The raw reference must never reach the query. */
      expect(bound).not.toContain("jane@example.com");
      expect(bound).toContain(expectedKey);
    });

    /*
     * An ENCRYPTION_SECRET rotation leaves the keys stored in ClickHouse as
     * they are (#13027): the person's sessions from before it carry the key
     * the previous secret made. While ENCRYPTION_SECRET_PREVIOUS is set, the
     * search matches it too, so those sessions are found - and an erasure by
     * user, which starts with this search, can name them.
     */
    test("during an ENCRYPTION_SECRET rotation, a reference matches the key of the sessions from before it too", async () => {
      const previousSecret: string = "the-old-key-9d8c7b6a5f4e3d2c1b0a";

      jest
        .spyOn(PreviousEncryptionSecret, "get")
        .mockReturnValue(new ObjectID(previousSecret));

      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: { identifiedUserRef: " jane@example.com " },
        },
      });

      // What ingest wrote after the rotation, and what it wrote before it.
      const keyNow: string = SessionReplayIdentity.buildUserKey({
        projectId: projectId,
        userRef: "jane@example.com",
      });
      const keyBefore: string = crypto
        .createHmac("sha256", `${previousSecret}:${projectId.toString()}`)
        .update("jane@example.com")
        .digest("hex");

      expect(keyBefore).not.toBe(keyNow);

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      const bound: string = JSON.stringify(statement.query_params);

      expect(bound).toContain(keyNow);
      expect(bound).toContain(keyBefore);
      expect(bound).not.toContain("jane@example.com");
      /* Over the newest version, and in the semi-join's narrow read. */
      expect(statement.query).toMatch(
        /aggIdentifiedUserKey IN \(\{p\d+:Array\(String\)\}\)/,
      );
      expect(statement.query).toMatch(
        /AND identifiedUserKey IN \(\{p\d+:Array\(String\)\}\)/,
      );
    });

    /*
     * The identity FILTER is gated by the same ACL as the identity COLUMN.
     *
     * Without this, a caller deliberately denied the label could still ask
     * "does jane@example.com have sessions here" and read every other field
     * of the answer - a dictionary attack that de-anonymises the list one
     * candidate at a time, and hands back identifiedUserKey as a stable
     * pseudonym to join against the route filter. It only became reachable
     * once the ingest started populating the column; before that the
     * predicate matched nothing whoever asked.
     */
    test("a caller without the identity permission cannot filter by end user", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        /* Can list, deliberately excluded from SESSION_REPLAY_IDENTITY_PERMISSIONS. */
        permissions: [Permission.TelemetryAdmin],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });
      answerListReads([{ sessionId: "a", aggStartTime: 1700000000000 }]);

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: { identifiedUserRef: "jane@example.com" },
        },
      });

      const expectedKey: string = SessionReplayIdentity.buildUserKey({
        projectId: projectId,
        userRef: "jane@example.com",
      });

      // Every read, the page's headers among them.
      expect(headersRead().query).toContain("AS aggIdentifiedUserKey");

      for (const statement of listReads()) {
        /* Neither the reference nor its digest may reach the query. */
        const bound: string = JSON.stringify(statement.query_params);

        expect(bound).not.toContain("jane@example.com");
        expect(bound).not.toContain(expectedKey);

        /*
         * aggIdentifiedUserKey is always a SELECT alias; what must be absent
         * is the HAVING predicate over it, with one key or several.
         */
        expect(statement.query).not.toContain("aggIdentifiedUserKey =");
        expect(statement.query).not.toContain("aggIdentifiedUserKey IN");
      }
    });

    /*
     * Dropping the filter silently is the dangerous half of that gate. The
     * request "show me jane@example.com's sessions" then answers 200 with
     * every session in the application and the caller has no way to tell -
     * least of all when the application has no sessions at all, where even
     * inspecting the rows cannot reveal it. A support engineer opens the
     * wrong recording, and each opening writes an audit row against a real
     * end user. The Dashboard already reads this field and shows a notice.
     */
    /*
     * The visitor id is the recorder's own random per-browser token, and
     * the list already hands it to every caller on every row - so filtering
     * by it discloses nothing the caller does not have, and it is NOT gated
     * like identifiedUserRef. A TelemetryAdmin denied the label can still
     * ask for "every session from this browser", and the filter is applied,
     * not dropped and named in ignoredFilters.
     */
    test("filters.visitorId is bound into the query for a caller without the identity permission, never dropped", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.TelemetryAdmin],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: { visitorId: VISITOR_ID },
        },
      });

      expect(result.deniedWith).toBeUndefined();
      expect(headerQuerySpy).toHaveBeenCalledTimes(1);

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      const having: string = statement.query.substring(
        statement.query.indexOf("HAVING 1 = 1"),
      );

      expect(having).toMatch(/AND aggVisitorId = \{p\d+:String\}/);
      expect(statement.query).not.toContain(`'${VISITOR_ID}'`);
      expect(Object.values(statement.query_params)).toContain(VISITOR_ID);
      /* Nothing identity-gated was named for it. */
      expect(statement.query).not.toContain("identifiedUserLabel");
      expect(result.jsonBody?.["ignoredFilters"]).toEqual([]);
    });

    /*
     * A visitor id that is not one can match nothing, and an unfiltered
     * list with a 200 is the wrong answer to "every session from this
     * browser" - the same reasoning as an unusable identifiedUserRef.
     */
    test.each([
      "0123456789ABCDEF0123456789ABCDEF",
      "0123456789abcdef",
      "",
      42,
      true,
      { visitorId: VISITOR_ID },
      [VISITOR_ID],
    ])(
      "filters.visitorId %p is a bad request, never an unfiltered list",
      async (value: unknown) => {
        const principal: {
          request: JSONObject;
          databaseProps: DatabaseCommonInteractionProps;
        } = ownerPrincipal();

        const result: CallResult = await callRoute({
          uri: LIST_ROUTE,
          request: principal.request,
          body: {
            rumApplicationId: applicationAId.toString(),
            filters: { visitorId: value as string },
          },
        });

        expect(result.deniedWith).toBeInstanceOf(BadDataException);
        expect(result.deniedWith?.message).toContain("visitorId");
        expect(headerQuerySpy).not.toHaveBeenCalled();
      },
    );

    test("a null visitorId filter is 'no filter', like an absent one", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();

      answerListReads([{ sessionId: "a", aggStartTime: 1700000000000 }]);

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: { visitorId: null },
        },
      });

      expect(result.deniedWith).toBeUndefined();

      // Read as the unfiltered list is: in the sort key, then the page's headers.
      expect(listReads()[0]!.query).toContain("AS newestStartTime");
      expect(headersRead().query).not.toContain("aggVisitorId =");

      for (const read of listReads()) {
        expect(read.query).not.toContain("visitorId =");
      }
    });

    test("the list projects each session's digest and visitor id for every caller", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.TelemetryAdmin],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      answerListReads([
        {
          sessionId: "a",
          applicationId: applicationAId.toString(),
          aggIdentifiedUserKey: "hmac-1",
          aggVisitorId: VISITOR_ID,
        },
        { sessionId: "b", applicationId: applicationAId.toString() },
      ]);

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      const sessions: Array<JSONObject> = (result.jsonBody as JSONObject)[
        "sessions"
      ] as unknown as Array<JSONObject>;

      expect(sessions[0]!["identifiedUserKey"]).toBe("hmac-1");
      expect(sessions[0]!["visitorId"]).toBe(VISITOR_ID);
      /* An older recorder's session: "", never undefined. */
      expect(sessions[1]!["visitorId"]).toBe("");
    });

    test("a dropped identity filter is NAMED in the response, not silently ignored", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.TelemetryAdmin],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: { identifiedUserRef: "jane@example.com" },
        },
      });

      expect(result.jsonBody?.["ignoredFilters"]).toEqual([
        "identifiedUserRef",
      ]);
    });

    test("a list that honoured every filter says so with an empty ignoredFilters", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: { identifiedUserRef: "jane@example.com" },
        },
      });

      /*
       * Always present, so a client never has to tell "nothing was ignored"
       * apart from "an older server that never said".
       */
      expect(result.jsonBody?.["ignoredFilters"]).toEqual([]);
    });

    /*
     * Every array filter becomes an `IN (...)` inside a HAVING that
     * ClickHouse evaluates per group over the whole window, so an uncapped
     * array is the caller's length times the sessions in range - a cheap
     * denial of service for anyone holding the list permission.
     */
    test("filter arrays and free-text filters are capped before they reach the query", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const manyBrowsers: Array<string> = [];

      for (let index: number = 0; index < 5000; index++) {
        manyBrowsers.push(`browser-${index}`);
      }

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: {
            browserNames: manyBrowsers,
            route: "r".repeat(10_000),
          },
        },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;

      const bound: Array<unknown> = Object.values(statement.query_params);

      const browserArray: Array<string> | undefined = bound.find(
        (value: unknown): boolean => {
          return Array.isArray(value) && (value as Array<string>).length > 1;
        },
      ) as Array<string> | undefined;

      expect(browserArray).toBeDefined();
      expect(browserArray!.length).toBeLessThanOrEqual(50);

      const routeValue: string | undefined = bound.find(
        (value: unknown): boolean => {
          return typeof value === "string" && value.startsWith("rrr");
        },
      ) as string | undefined;

      expect(routeValue).toBeDefined();
      expect(routeValue!.length).toBeLessThanOrEqual(256);
    });

    /*
     * A filter the server cannot honour must be refused, not dropped. The
     * silent-drop shape returns the WHOLE project's sessions with a 200 and
     * gives the caller no way to tell that the person they asked about was
     * not the one being answered about.
     */
    test("an unusable end-user reference is refused, not silently ignored", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: { identifiedUserRef: "z".repeat(4096) },
        },
      });

      expect(result.deniedWith).toBeInstanceOf(BadDataException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("omits identifiedUserLabel for a caller without the narrower identity permission", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplay],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });
      answerListReads([{ sessionId: "a", aggStartTime: 1700000000000 }]);

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect(headersRead().query).not.toContain("identifiedUserLabel");

      for (const read of listReads()) {
        expect(read.query).not.toContain("identifiedUserLabel");
      }
    });

    /*
     * The strictest column in the schema. A caller can hold
     * ReadRumSessionReplay unscoped (so the list route admits them for
     * every application) while their identity grant -
     * ReadRumSessionReplayPayload - is scoped to one label. Checking only
     * that the permission NAME is present hands them named end users for
     * applications outside that label.
     */
    test("omits identifiedUserLabel when the identity grant is scoped to a different application", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelAId],
      });

      grantUnscopedListPermission(principal.databaseProps, projectId);

      mockProps(principal.databaseProps);
      /* Application B is outside the identity grant's label. */
      mockApplication({ id: applicationBId, labelIds: [labelBId] });
      answerListReads([{ sessionId: "a", aggStartTime: 1700000000000 }]);

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationBId.toString() },
      });

      expect(headersRead().query).not.toContain("identifiedUserLabel");

      for (const read of listReads()) {
        expect(read.query).not.toContain("identifiedUserLabel");
      }
    });

    test("selects identifiedUserLabel when the identity grant covers this application", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelAId],
      });

      grantUnscopedListPermission(principal.databaseProps, projectId);

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });
      answerListReads([{ sessionId: "a", aggStartTime: 1700000000000 }]);

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect(headersRead().query).toContain(
        "argMax(identifiedUserLabel, version) AS aggIdentifiedUserLabel",
      );
    });

    test("a malformed rumApplicationId is a bad request, not a database error", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplay],
      });

      mockProps(principal.databaseProps);

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: "nope" },
      });

      expect(result.thrownToNext).toBeInstanceOf(BadDataException);
      expect(findOneBySpy).not.toHaveBeenCalled();
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("selects identifiedUserLabel for a ProjectAdmin", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectAdmin],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });
      answerListReads([{ sessionId: "a", aggStartTime: 1700000000000 }]);

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect(headersRead().query).toContain(
        "argMax(identifiedUserLabel, version) AS aggIdentifiedUserLabel",
      );
    });

    test("the frustration filter is applied SERVER-side, over the argMax aliases", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectAdmin],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: { hasFrustration: true },
        },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;

      /*
       * The old client-side version filtered only the fetched page, so a
       * project whose frustrated sessions sat on page 2 showed an empty
       * list under a label that promised otherwise. The aliases matter
       * too: raw columns would sum across ReplacingMergeTree versions.
       */
      expect(statement.query).toContain(
        "(aggRageClickCount + aggDeadClickCount + aggErrorClickCount + aggRefreshRageCount + aggCustomSignalFrustrationCount) > 0",
      );
    });

    /*
     * Issue #6443: "sessions where Payment failed fired". The name is bound
     * as a parameter into exact membership over the argMax'd names, and a
     * value that is not a string is no filter rather than a 500.
     */
    test("filters.customSignalName is bound into exact membership over the names alias", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectAdmin],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: { customSignalName: "Payment failed" },
        },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;

      expect(statement.query).toMatch(
        /AND has\(aggCustomSignalNames, \{p\d+:String\}\)/,
      );
      expect(statement.query).not.toContain("Payment failed");
      expect(Object.values(statement.query_params)).toContain("Payment failed");

      headerQuerySpy.mockClear();
      answerListReads([{ sessionId: "a", aggStartTime: 1700000000000 }]);

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: { customSignalName: 42 },
        },
      });

      // Ignored: read as the unfiltered list is, and no read names it.
      expect(listReads()[0]!.query).toContain("AS newestStartTime");
      expect(headersRead().query).not.toContain("has(aggCustomSignalNames");

      for (const read of listReads()) {
        expect(read.query).not.toContain("has(aggCustomSignalNames");
      }
    });

    /*
     * `false` means "sessions with NO frustration signals" and must be
     * honoured, not dropped. The route admits any boolean and hasError /
     * isFinalized beside it both honour false, so accepting the value and
     * ignoring it returned the whole unfiltered list with a 200 and no
     * indication why. The Dashboard never sends it, so this branch has no
     * producer and this is its only cover.
     */
    test("hasFrustration false selects the clean sessions rather than being dropped", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectAdmin],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: { hasFrustration: false },
        },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;

      expect(statement.query).toContain(
        "(aggRageClickCount + aggDeadClickCount + aggErrorClickCount + aggRefreshRageCount + aggCustomSignalFrustrationCount) = 0",
      );
      expect(statement.query).not.toContain(
        "(aggRageClickCount + aggDeadClickCount + aggErrorClickCount + aggRefreshRageCount + aggCustomSignalFrustrationCount) > 0",
      );
    });

    function ownerPrincipal(): {
      request: JSONObject;
      databaseProps: DatabaseCommonInteractionProps;
    } {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      return principal;
    }

    test("the new quick filters, url prefix and tags reach the query as HAVING predicates", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: {
            hasIdentifiedUser: true,
            isPlayable: true,
            hasTraces: true,
            urlPrefix: "/checkout",
            tags: { build: "1.2.3", ignored: 4 },
          },
        },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      const having: string = statement.query.substring(
        statement.query.indexOf("HAVING 1 = 1"),
      );

      expect(having).toContain("aggIdentifiedUserKey != ''");
      expect(having).toContain("aggIsFinalized = 0 OR aggChunkCount > 0");
      expect(having).toContain("aggTraceCount > 0");
      expect(having).toContain("arrayExists(r -> startsWith(r, ");
      expect(having).toContain("mapContains(aggTags, ");

      const bound: Array<unknown> = Object.values(statement.query_params);
      expect(bound).toContain("/checkout");
      expect(bound).toContain("build");
      expect(bound).toContain("1.2.3");
      /* A non-string tag value is not a filter. */
      expect(bound).not.toContain("ignored");
    });

    test("search is bound into the query, and names the label only for an identity-permitted caller", async () => {
      const owner: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();

      await callRoute({
        uri: LIST_ROUTE,
        request: owner.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          startTime: "2026-08-01T00:00:00.000Z",
          endTime: "2026-08-08T00:00:00.000Z",
          filters: { search: "jane" },
        },
      });

      const permitted: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(permitted.query).toContain(
        "positionCaseInsensitiveUTF8(aggIdentifiedUserLabel, ",
      );
      expect(permitted.query).not.toContain("'jane'");
      expect(Object.values(permitted.query_params)).toContain("jane");

      jest.clearAllMocks();

      const telemetryAdmin: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.TelemetryAdmin],
      });

      mockProps(telemetryAdmin.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      await callRoute({
        uri: LIST_ROUTE,
        request: telemetryAdmin.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          startTime: "2026-08-01T00:00:00.000Z",
          endTime: "2026-08-08T00:00:00.000Z",
          filters: { search: "jane" },
        },
      });

      const gated: Statement = headerQuerySpy.mock.calls[0]![0] as Statement;
      expect(gated.query).toContain("startsWith(sessionId, ");
      expect(gated.query).not.toContain("identifiedUserLabel");
    });

    test("a search longer than the cap is refused before any query", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          filters: {
            search: "x".repeat(SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH + 1),
          },
        },
      });

      expect(result.deniedWith).toBeInstanceOf(BadDataException);
      expect(result.deniedWith?.message).toContain(
        `${SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH}`,
      );
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("a search over a window wider than the cap says to narrow the range, distinctly", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();

      const endTime: Date = new Date("2026-08-08T00:00:00.000Z");
      const startTime: Date = new Date(
        endTime.getTime() -
          (SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS + 1) *
            24 *
            60 *
            60 *
            1000,
      );

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          startTime: startTime.toISOString(),
          endTime: endTime.toISOString(),
          filters: { search: "acme" },
        },
      });

      expect(result.deniedWith).toBeInstanceOf(BadDataException);
      expect(result.deniedWith?.message).toMatch(/narrow the range/i);
      expect(result.deniedWith?.message).toContain(
        `${SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS} days`,
      );
      expect(headerQuerySpy).not.toHaveBeenCalled();

      /* The same window WITHOUT a search is fine. */
      jest.clearAllMocks();
      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const unsearched: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          startTime: startTime.toISOString(),
          endTime: endTime.toISOString(),
        },
      });

      expect(unsearched.deniedWith).toBeUndefined();
      expect(headerQuerySpy).toHaveBeenCalledTimes(1);
    });

    test("an unknown sortBy is a bad request", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          sortBy: "payloadBytes",
        },
      });

      expect(result.deniedWith).toBeInstanceOf(BadDataException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("sortBy orders the query and the next cursor carries the sort key", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();

      answerListReads([
        { sessionId: "a", aggErrorCount: 9, aggStartTime: 3 },
        { sessionId: "b", aggErrorCount: 4, aggStartTime: 2 },
      ]);

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          sortBy: "errorCount",
          limit: 1,
        },
      });

      // The page's ids by its own statement, then their headers: both in the sort's order.
      expect(listReads()).toHaveLength(2);

      for (const read of listReads()) {
        expect(read.query).toContain(
          "ORDER BY aggErrorCount DESC, sessionId DESC",
        );
      }

      expect((result.jsonBody as JSONObject)["nextCursor"]).toEqual({
        sortBy: "errorCount",
        sortValue: 9,
        sessionId: "a",
      });
    });

    test("the newest-first list still emits and accepts the legacy cursor shape", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();

      answerListReads([
        { sessionId: "a", aggStartTime: 1700000002000 },
        { sessionId: "b", aggStartTime: 1700000001000 },
      ]);

      const firstPage: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString(), limit: 1 },
      });

      expect((firstPage.jsonBody as JSONObject)["nextCursor"]).toEqual({
        startTimeUnixMs: 1700000002000,
        sessionId: "a",
      });

      jest.clearAllMocks();
      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          limit: 1,
          cursor: { startTimeUnixMs: 1700000002000, sessionId: "a" },
        },
      });

      const statement: Statement = headersRead();
      expect(statement.query).toMatch(
        /AND \(aggStartTime < \{p\d+:Double\} OR \(aggStartTime = \{p\d+:Double\} AND sessionId < \{p\d+:String\}\)\)/,
      );
      expect(Object.values(statement.query_params)).toContain("a");

      // The key read starts after the cursor too.
      const keyRead: Statement = listReads()[0]!;
      expect(keyRead.query).toMatch(
        /AND startTime <= \{p\d+:DateTime64\(9\)\} AND \(startTime < \{p\d+:DateTime64\(9\)\} OR sessionId < \{p\d+:String\}\)/,
      );
      expect(Object.values(keyRead.query_params)).toContain("a");
    });

    test("a cursor from another ordering, or a malformed one, is refused", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();

      const mismatched: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          sortBy: "durationMs",
          cursor: { sortBy: "errorCount", sortValue: 3, sessionId: "a" },
        },
      });

      expect(mismatched.thrownToNext).toBeInstanceOf(BadDataException);

      jest.clearAllMocks();
      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const malformed: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          cursor: { nonsense: true },
        },
      });

      expect(malformed.deniedWith).toBeInstanceOf(BadDataException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    /*
     * parseSessionReplayListCursor only checks Number.isFinite, so 1e300
     * passes it - and for the startTime ordering it becomes
     * `new Date(1e300)`, an Invalid Date that renders as NaN text and is
     * rejected by the ClickHouse driver. A crafted or corrupted cursor
     * answered 500 instead of the 400 the handler promises.
     */
    test("a cursor sortValue that cannot be bound is a 400, never a driver error", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();

      const absurd: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          cursor: { startTimeUnixMs: 1e300, sessionId: "a" },
        },
      });

      expect(absurd.deniedWith).toBeInstanceOf(BadDataException);
      expect(headerQuerySpy).not.toHaveBeenCalled();

      jest.clearAllMocks();
      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      /* A count cannot be negative, so no page begins there either. */
      const negative: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          sortBy: "errorCount",
          cursor: { sortBy: "errorCount", sortValue: -1, sessionId: "a" },
        },
      });

      expect(negative.deniedWith).toBeInstanceOf(BadDataException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test.each([2.5, 0, -1, "20"])(
      "limit %p is a bad request rather than a ClickHouse error",
      async (limit: unknown) => {
        const principal: {
          request: JSONObject;
          databaseProps: DatabaseCommonInteractionProps;
        } = ownerPrincipal();

        const result: CallResult = await callRoute({
          uri: LIST_ROUTE,
          request: principal.request,
          body: {
            rumApplicationId: applicationAId.toString(),
            limit: limit as number,
          },
        });

        expect(result.thrownToNext).toBeInstanceOf(BadDataException);
        expect((result.thrownToNext as Exception).message).toContain("limit");
        expect(headerQuerySpy).not.toHaveBeenCalled();
      },
    );

    test("an unparseable startTime, or a window that ends before it starts, is a bad request", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();

      const garbage: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          startTime: "yesterday-ish",
        },
      });

      expect(garbage.thrownToNext).toBeInstanceOf(BadDataException);
      expect(headerQuerySpy).not.toHaveBeenCalled();

      jest.clearAllMocks();
      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const inverted: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          startTime: "2026-08-08T00:00:00.000Z",
          endTime: "2026-08-01T00:00:00.000Z",
        },
      });

      expect(inverted.deniedWith).toBeInstanceOf(BadDataException);
      expect(inverted.deniedWith?.message).toContain("startTime");
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("projects the new list columns, with traits only for an identity-permitted caller", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();

      answerListReads([
        {
          sessionId: "a",
          applicationId: applicationAId.toString(),
          aggStartTime: 1700000000000,
          aggEndTime: 1700000090000,
          aggRoutes: ["/a", "/b"],
          aggTraceCount: 2,
          aggExceptionGroupCount: 1,
          aggClickCount: 12,
          aggActiveMs: 50000,
          aggFirstErrorOffsetMs: 3000,
          aggExpiresAt: 1700604800000,
          aggTags: { env: "prod" },
          aggIdentifiedUserLabel: "jane@example.com",
          aggIdentifiedUserTraits: { plan: "pro" },
        },
      ]);

      const result: CallResult = await callRoute({
        uri: LIST_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      const sessions: Array<JSONObject> = (result.jsonBody as JSONObject)[
        "sessions"
      ] as unknown as Array<JSONObject>;
      const row: JSONObject = sessions[0]!;

      expect(row["routes"]).toEqual(["/a", "/b"]);
      expect(row["traceCount"]).toBe(2);
      expect(row["exceptionGroupCount"]).toBe(1);
      expect(row["clickCount"]).toBe(12);
      expect(row["activeMs"]).toBe(50000);
      expect(row["firstErrorOffsetMs"]).toBe(3000);
      expect(row["expiresAtUnixMs"]).toBe(1700604800000);
      expect(row["tags"]).toEqual({ env: "prod" });
      expect(row["startTimeUnixMs"]).toBe(1700000000000);
      expect(row["endTimeUnixMs"]).toBe(1700000090000);
      expect(row["identifiedUserLabel"]).toBe("jane@example.com");
      expect(row["identifiedUserTraits"]).toEqual({ plan: "pro" });
    });
  });

  describe("session summary batch", () => {
    function principalWith(
      permissions: Array<Permission>,
      labelIds: Array<ObjectID> = [],
    ): {
      request: JSONObject;
      databaseProps: DatabaseCommonInteractionProps;
    } {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: permissions,
        labelIds: labelIds,
      });

      mockProps(principal.databaseProps);
      return principal;
    }

    function summaryRow(data: {
      sessionId: string;
      startTimeUnixMs: number;
      entryUrl: string;
    }): JSONObject {
      return {
        sessionId: data.sessionId,
        aggStartTime: data.startTimeUnixMs,
        aggDurationMs: 62000,
        aggEntryUrl: data.entryUrl,
        aggBrowserName: "Chrome",
        aggBrowserVersion: "128",
        aggOsName: "macOS",
        aggDeviceType: "desktop",
        /* Even a surprising driver row cannot add identity to the reply. */
        aggIdentifiedUserLabel: "jane@example.com",
        aggVisitorId: VISITOR_ID,
      };
    }

    test("returns compact summaries in request order from one application-pinned query", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ReadRumSessionReplay]);

      mockApplication({ id: applicationAId, labelIds: [] });
      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          summaryRow({
            sessionId: "session-b",
            startTimeUnixMs: 1700000200000,
            entryUrl: "https://example.com/checkout",
          }),
          summaryRow({
            sessionId: "session-a",
            startTimeUnixMs: 1700000100000,
            entryUrl: "https://example.com/",
          }),
        ]) as never,
      );

      const otherProjectId: ObjectID = ObjectID.generate();
      const result: CallResult = await callRoute({
        uri: SUMMARIES_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          sessionIds: ["session-a", "session-b", "session-a"],
          /* Caller-supplied tenancy is ignored. */
          projectId: otherProjectId.toString(),
        },
      });

      expect(result.deniedWith).toBeUndefined();
      expect(result.thrownToNext).toBeUndefined();
      expect(result.reachedHandler).toBe(true);
      expect(headerQuerySpy).toHaveBeenCalledTimes(1);
      expect(chunkQuerySpy).not.toHaveBeenCalled();

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      const values: Array<unknown> = Object.values(statement.query_params);

      expect(statement.query).toContain("sessionId IN (");
      expect(statement.query).toContain(
        "GROUP BY projectId, rumApplicationId, sessionId",
      );
      expect(statement.query).toContain("argMax(startTime, version)");
      expect(statement.query).toContain("retentionDate >= now()");
      expect(statement.query).not.toContain("identifiedUserLabel");
      expect(statement.query).not.toContain("identifiedUserTraits");
      expect(statement.query).not.toContain("visitorId");
      expect(values).toContain(projectId.toString());
      expect(values).toContain(applicationAId.toString());
      expect(values).not.toContain(otherProjectId.toString());
      expect(values).toContainEqual(["session-a", "session-b"]);

      expect((result.jsonBody as JSONObject)["sessions"]).toEqual([
        {
          sessionId: "session-a",
          startTime: new Date(1700000100000),
          startTimeUnixMs: 1700000100000,
          durationMs: 62000,
          entryUrl: "https://example.com/",
          browserName: "Chrome",
          browserVersion: "128",
          osName: "macOS",
          deviceType: "desktop",
        },
        {
          sessionId: "session-b",
          startTime: new Date(1700000200000),
          startTimeUnixMs: 1700000200000,
          durationMs: 62000,
          entryUrl: "https://example.com/checkout",
          browserName: "Chrome",
          browserVersion: "128",
          osName: "macOS",
          deviceType: "desktop",
        },
      ]);
    });

    test("the list and watch permissions can resolve summaries, while Viewer cannot", async () => {
      for (const permission of [
        Permission.ReadRumSessionReplay,
        Permission.ReadRumSessionReplayPayload,
      ]) {
        const principal: {
          request: JSONObject;
          databaseProps: DatabaseCommonInteractionProps;
        } = principalWith([permission]);
        mockApplication({ id: applicationAId, labelIds: [] });

        const result: CallResult = await callRoute({
          uri: SUMMARIES_ROUTE,
          request: principal.request,
          body: {
            rumApplicationId: applicationAId.toString(),
            sessionIds: ["session-a"],
          },
        });

        expect(result.deniedWith).toBeUndefined();
        expect(result.thrownToNext).toBeUndefined();

        jest.clearAllMocks();
      }

      const viewer: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.Viewer]);
      mockApplication({ id: applicationAId, labelIds: [] });

      const denied: CallResult = await callRoute({
        uri: SUMMARIES_ROUTE,
        request: viewer.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          sessionIds: ["session-a"],
        },
      });

      expect(denied.deniedWith).toBeInstanceOf(NotAuthorizedException);
      expect(denied.reachedHandler).toBe(false);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("an audit-only caller gets an empty success without reading session metadata", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ReadRumSessionReplayAudit]);

      mockApplication({ id: applicationAId, labelIds: [] });

      const result: CallResult = await callRoute({
        uri: SUMMARIES_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          sessionIds: ["session-a"],
        },
      });

      expect(result.deniedWith).toBeUndefined();
      expect(result.thrownToNext).toBeUndefined();
      expect(result.reachedHandler).toBe(true);
      expect(result.jsonBody).toEqual({ sessions: [] });
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("an audit grant for this application cannot borrow a list grant from another label", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ReadRumSessionReplayAudit], [labelAId]);
      const tenantPermission: UserTenantAccessPermission | undefined =
        principal.databaseProps.userTenantAccessPermission?.[
          projectId.toString()
        ];

      if (!tenantPermission) {
        throw new Error("Principal has no tenant permission to extend.");
      }

      tenantPermission.permissions.push({
        _type: "UserPermission",
        permission: Permission.ReadRumSessionReplay,
        labelIds: [labelBId],
        isBlockPermission: false,
      });
      mockApplication({ id: applicationAId, labelIds: [labelAId] });

      const result: CallResult = await callRoute({
        uri: SUMMARIES_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          sessionIds: ["session-a"],
        },
      });

      expect(result.deniedWith).toBeUndefined();
      expect(result.thrownToNext).toBeUndefined();
      expect(result.jsonBody).toEqual({ sessions: [] });
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("a label-scoped caller cannot probe another application", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ReadRumSessionReplay], [labelAId]);

      mockApplication({ id: applicationBId, labelIds: [labelBId] });

      const result: CallResult = await callRoute({
        uri: SUMMARIES_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationBId.toString(),
          sessionIds: ["session-a"],
        },
      });

      expect(result.thrownToNext).toBeInstanceOf(NotAuthorizedException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test.each([
      { name: "a missing array", sessionIds: undefined },
      { name: "a scalar", sessionIds: "session-a" },
      { name: "an empty array", sessionIds: [] },
      { name: "an empty id", sessionIds: [""] },
      { name: "a numeric id", sessionIds: [123] },
      {
        name: "an overlong id",
        sessionIds: ["x".repeat(MAX_SESSION_REPLAY_SESSION_ID_LENGTH + 1)],
      },
    ])(
      "rejects $name before authorization or querying",
      async ({ sessionIds }: { sessionIds: unknown }) => {
        const principal: {
          request: JSONObject;
          databaseProps: DatabaseCommonInteractionProps;
        } = principalWith([Permission.ProjectOwner]);

        const body: JSONObject = {
          rumApplicationId: applicationAId.toString(),
        };

        if (sessionIds !== undefined) {
          body["sessionIds"] = sessionIds as never;
        }

        const result: CallResult = await callRoute({
          uri: SUMMARIES_ROUTE,
          request: principal.request,
          body: body,
        });

        expect(result.thrownToNext).toBeInstanceOf(BadDataException);
        expect(findOneBySpy).not.toHaveBeenCalled();
        expect(headerQuerySpy).not.toHaveBeenCalled();
      },
    );

    test("rejects an oversized raw batch even when every id is the same", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      const result: CallResult = await callRoute({
        uri: SUMMARIES_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          sessionIds: Array<string>(
            MAX_SESSION_REPLAY_SUMMARIES_BATCH_SIZE + 1,
          ).fill("session-a"),
        },
      });

      expect(result.thrownToNext).toBeInstanceOf(BadDataException);
      expect(findOneBySpy).not.toHaveBeenCalled();
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("rejects a malformed application id before any database read", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      const result: CallResult = await callRoute({
        uri: SUMMARIES_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: "not-a-uuid",
          sessionIds: ["session-a"],
        },
      });

      expect(result.thrownToNext).toBeInstanceOf(BadDataException);
      expect(findOneBySpy).not.toHaveBeenCalled();
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });
  });

  /*
   * Session id -> application, project-wide, for the replay links on log,
   * span and exception surfaces. There is no application in the request to
   * authorize, so every guarantee is about what the answer is FILTERED to:
   * the caller's session-list label scope, and ids that exactly one
   * application recorded.
   */
  describe("resolve", () => {
    function principalWith(
      permissions: Array<Permission>,
      labelIds: Array<ObjectID> = [],
    ): {
      request: JSONObject;
      databaseProps: DatabaseCommonInteractionProps;
    } {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: permissions,
        labelIds: labelIds,
      });

      mockProps(principal.databaseProps);
      return principal;
    }

    function projectApplications(
      applications: Array<{ id: ObjectID; labelIds: Array<ObjectID> }>,
    ): void {
      const rows: Array<RumApplication> = applications.map(
        (data: { id: ObjectID; labelIds: Array<ObjectID> }) => {
          const application: RumApplication = new RumApplication();
          application.id = data.id;
          application.projectId = projectId;
          application.labels = data.labelIds.map((labelId: ObjectID): Label => {
            const label: Label = new Label();
            label.id = labelId;
            return label;
          });
          return application;
        },
      );

      // Label questions are answered per application; scans list them all.
      findBySpy.mockImplementation(async (findBy: unknown) => {
        const labelFilter: unknown = (
          findBy as { query?: { labels?: unknown } } | undefined
        )?.query?.labels;

        if (!Array.isArray(labelFilter)) {
          return rows;
        }

        const wanted: Array<string> = labelFilter.map((id: unknown) => {
          return String(id);
        });

        return rows.filter((application: RumApplication): boolean => {
          return (application.labels || []).some((label: Label): boolean => {
            return wanted.includes(label.id!.toString());
          });
        });
      });
    }

    /* One grouped row, as ClickHouse returns it after QUALIFY. */
    function resolvedRow(data: {
      sessionId: string;
      rumApplicationId: ObjectID;
      startTimeUnixMs?: number;
      matchedApplicationCount?: number | string;
    }): JSONObject {
      return {
        sessionId: data.sessionId,
        applicationId: data.rumApplicationId.toString(),
        aggStartTime: data.startTimeUnixMs ?? 1700000000000,
        /* UInt64: ClickHouse quotes it in JSON. */
        matchedApplicationCount: data.matchedApplicationCount ?? "1",
      };
    }

    function qualifySection(query: string): string {
      const index: number = query.indexOf("QUALIFY");

      if (index < 0) {
        throw new Error("Statement has no QUALIFY section");
      }

      return query.substring(index);
    }

    function whereSection(query: string): string {
      return query.substring(query.indexOf("WHERE"), query.indexOf("GROUP BY"));
    }

    test("resolves a page of ids project-wide, in request order, from one argMax query", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          resolvedRow({
            sessionId: "session-b",
            rumApplicationId: applicationAId,
            startTimeUnixMs: 1700000200000,
          }),
          resolvedRow({
            sessionId: "session-a",
            rumApplicationId: applicationBId,
            startTimeUnixMs: 1700000100000,
          }),
          /* An unsolicited driver row never reaches the answer. */
          resolvedRow({
            sessionId: "not-requested",
            rumApplicationId: applicationAId,
          }),
        ]) as never,
      );

      const otherProjectId: ObjectID = ObjectID.generate();
      const result: CallResult = await callRoute({
        uri: RESOLVE_ROUTE,
        request: principal.request,
        body: {
          sessionIds: ["session-a", "session-b", "session-a", "missing"],
          /* Caller-supplied tenancy and application are both ignored. */
          projectId: otherProjectId.toString(),
          rumApplicationId: applicationAId.toString(),
        },
      });

      expect(result.deniedWith).toBeUndefined();
      expect(result.thrownToNext).toBeUndefined();
      expect(result.reachedHandler).toBe(true);
      expect(headerQuerySpy).toHaveBeenCalledTimes(1);
      expect(chunkQuerySpy).not.toHaveBeenCalled();
      /* Unrestricted: no application scan, no application load. */
      expect(findBySpy).not.toHaveBeenCalled();
      expect(findOneBySpy).not.toHaveBeenCalled();

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      const values: Array<unknown> = Object.values(statement.query_params);

      expect(statement.query).toContain("sessionId IN (");
      expect(statement.query).toContain(
        "GROUP BY projectId, rumApplicationId, sessionId",
      );
      expect(statement.query).toContain("argMax(startTime, version)");
      expect(statement.query).toContain(
        "count() OVER (PARTITION BY sessionId)",
      );
      expect(statement.query).toContain("QUALIFY matchedApplicationCount = 1");
      expect(statement.query).toContain("retentionDate >= now()");
      expect(statement.query).not.toContain("rumApplicationId IN (");
      expect(statement.query).not.toContain("rumApplicationId = ");

      for (const forbiddenColumn of [
        "identifiedUserKey",
        "identifiedUserLabel",
        "identifiedUserTraits",
        "visitorId",
        "payload",
        "entryUrl",
      ]) {
        expect(statement.query).not.toContain(forbiddenColumn);
      }

      expect(values).toContain(projectId.toString());
      expect(values).not.toContain(otherProjectId.toString());
      expect(values).not.toContain(applicationAId.toString());
      expect(values).toContainEqual(["session-a", "session-b", "missing"]);

      expect(result.jsonBody).toEqual({
        sessions: [
          {
            sessionId: "session-a",
            rumApplicationId: applicationBId.toString(),
            startTime: new Date(1700000100000),
            startTimeUnixMs: 1700000100000,
          },
          {
            sessionId: "session-b",
            rumApplicationId: applicationAId.toString(),
            startTime: new Date(1700000200000),
            startTimeUnixMs: 1700000200000,
          },
        ],
        isApplicationScopeTruncated: false,
      });
    });

    test.each([
      { name: "ProjectAdmin", permission: Permission.ProjectAdmin },
      { name: "TelemetryAdmin", permission: Permission.TelemetryAdmin },
      {
        name: "ReadRumSessionReplay",
        permission: Permission.ReadRumSessionReplay,
      },
      /* Watching implies listing, here as on /list. */
      {
        name: "ReadRumSessionReplayPayload",
        permission: Permission.ReadRumSessionReplayPayload,
      },
    ])(
      "an unscoped $name grant resolves across the whole project",
      async ({ permission }: { permission: Permission }) => {
        const principal: {
          request: JSONObject;
          databaseProps: DatabaseCommonInteractionProps;
        } = principalWith([permission]);

        headerQuerySpy.mockResolvedValue(
          fakeResultSet([
            resolvedRow({
              sessionId: "session-a",
              rumApplicationId: applicationAId,
            }),
          ]) as never,
        );

        const result: CallResult = await callRoute({
          uri: RESOLVE_ROUTE,
          request: principal.request,
          body: { sessionIds: ["session-a"] },
        });

        expect(result.deniedWith).toBeUndefined();
        expect(result.thrownToNext).toBeUndefined();
        expect(headerQuerySpy).toHaveBeenCalledTimes(1);
        expect(
          (headerQuerySpy.mock.calls[0]![0] as Statement).query,
        ).not.toContain("rumApplicationId IN (");
        expect(
          (
            (result.jsonBody as JSONObject)["sessions"] as Array<JSONObject>
          )[0]?.["rumApplicationId"],
        ).toBe(applicationAId.toString());
      },
    );

    test("a block with labels leaves its applications out AFTER the ambiguity count, without listing the project's applications", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ReadRumSessionReplay]);

      principal.databaseProps.userTenantAccessPermission![
        projectId.toString()
      ]!.permissions.push({
        _type: "UserPermission",
        permission: Permission.ReadRumSessionReplay,
        labelIds: [labelBId],
        isBlockPermission: true,
      });

      projectApplications([
        { id: applicationAId, labelIds: [labelAId] },
        { id: applicationBId, labelIds: [labelBId] },
      ]);

      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          resolvedRow({
            sessionId: "session-a",
            rumApplicationId: applicationAId,
          }),
          /* A row the exclusion should have removed never reaches the answer. */
          resolvedRow({
            sessionId: "session-b",
            rumApplicationId: applicationBId,
          }),
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: RESOLVE_ROUTE,
        request: principal.request,
        body: { sessionIds: ["session-a", "session-b"] },
      });

      expect(result.deniedWith).toBeUndefined();
      expect(result.thrownToNext).toBeUndefined();

      // Only the blocked label is looked up; the applications are never listed.
      expect(findBySpy).toHaveBeenCalledTimes(1);
      expect(
        (findBySpy.mock.calls[0]![0] as { query: { labels?: unknown } }).query
          .labels,
      ).toBeDefined();

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;

      expect(qualifySection(statement.query)).toContain(
        "rumApplicationId NOT IN (",
      );
      expect(whereSection(statement.query)).not.toContain("rumApplicationId");
      expect(Object.values(statement.query_params)).toContainEqual([
        applicationBId.toString(),
      ]);

      expect(result.jsonBody).toEqual({
        sessions: [
          {
            sessionId: "session-a",
            rumApplicationId: applicationAId.toString(),
            startTime: new Date(1700000000000),
            startTimeUnixMs: 1700000000000,
          },
        ],
        isApplicationScopeTruncated: false,
      });
    });

    test("a label-scoped caller is filtered to its applications AFTER the ambiguity count", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ReadRumSessionReplay], [labelAId]);

      projectApplications([
        { id: applicationAId, labelIds: [labelAId] },
        { id: applicationBId, labelIds: [labelBId] },
      ]);

      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          resolvedRow({
            sessionId: "session-a",
            rumApplicationId: applicationAId,
          }),
          /*
           * A row QUALIFY should have removed. Even so, it must never tell
           * this caller which application recorded session-b.
           */
          resolvedRow({
            sessionId: "session-b",
            rumApplicationId: applicationBId,
          }),
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: RESOLVE_ROUTE,
        request: principal.request,
        body: { sessionIds: ["session-a", "session-b"] },
      });

      expect(result.deniedWith).toBeUndefined();
      expect(result.thrownToNext).toBeUndefined();
      expect(findBySpy).toHaveBeenCalledTimes(1);

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;

      /*
       * In QUALIFY, not WHERE: counted before filtering, an id shared with
       * an application outside the caller's labels still counts as two.
       */
      expect(qualifySection(statement.query)).toContain(
        "rumApplicationId IN (",
      );
      expect(whereSection(statement.query)).not.toContain("rumApplicationId");
      expect(Object.values(statement.query_params)).toContainEqual([
        applicationAId.toString(),
      ]);
      expect(Object.values(statement.query_params)).not.toContainEqual([
        applicationAId.toString(),
        applicationBId.toString(),
      ]);

      expect(result.jsonBody?.["sessions"]).toEqual([
        {
          sessionId: "session-a",
          rumApplicationId: applicationAId.toString(),
          startTime: new Date(1700000000000),
          startTimeUnixMs: 1700000000000,
        },
      ]);
    });

    test("a label-scoped caller whose labels reach no application gets an empty success and no query", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ReadRumSessionReplay], [labelAId]);

      projectApplications([{ id: applicationBId, labelIds: [labelBId] }]);

      const result: CallResult = await callRoute({
        uri: RESOLVE_ROUTE,
        request: principal.request,
        body: { sessionIds: ["session-a"] },
      });

      expect(result.deniedWith).toBeUndefined();
      expect(result.thrownToNext).toBeUndefined();
      expect(result.jsonBody).toEqual({
        sessions: [],
        isApplicationScopeTruncated: false,
      });
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    /*
     * The surfaces that call this are open to every telemetry reader. A 422
     * for them would reject the Dashboard lookup on every expanded row, and
     * a rejection is the one answer it does not cache. They hold no list
     * grant, so the answer is empty - and it is empty WITHOUT a read.
     */
    test.each([
      { name: "Viewer", permission: Permission.Viewer },
      { name: "ProjectMember", permission: Permission.ProjectMember },
      { name: "TelemetryMember", permission: Permission.TelemetryMember },
      { name: "TelemetryViewer", permission: Permission.TelemetryViewer },
      {
        name: "ReadTelemetryServiceLog",
        permission: Permission.ReadTelemetryServiceLog,
      },
      {
        name: "ReadTelemetryServiceTraces",
        permission: Permission.ReadTelemetryServiceTraces,
      },
      {
        name: "ReadTelemetryException",
        permission: Permission.ReadTelemetryException,
      },
    ])(
      "a $name without a session-list grant gets an empty success and reads nothing",
      async ({ permission }: { permission: Permission }) => {
        const principal: {
          request: JSONObject;
          databaseProps: DatabaseCommonInteractionProps;
        } = principalWith([permission]);

        headerQuerySpy.mockResolvedValue(
          fakeResultSet([
            resolvedRow({
              sessionId: "session-a",
              rumApplicationId: applicationAId,
            }),
          ]) as never,
        );

        const result: CallResult = await callRoute({
          uri: RESOLVE_ROUTE,
          request: principal.request,
          body: { sessionIds: ["session-a"] },
        });

        expect(result.deniedWith).toBeUndefined();
        expect(result.thrownToNext).toBeUndefined();
        expect(result.reachedHandler).toBe(true);
        expect(result.jsonBody).toEqual({
          sessions: [],
          isApplicationScopeTruncated: false,
        });
        expect(headerQuerySpy).not.toHaveBeenCalled();
        expect(findBySpy).not.toHaveBeenCalled();
      },
    );

    test("a role outside both the telemetry and session-list tiers is refused by the guard", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ReadRumSessionReplayAudit]);

      const result: CallResult = await callRoute({
        uri: RESOLVE_ROUTE,
        request: principal.request,
        body: { sessionIds: ["session-a"] },
      });

      expect(result.deniedWith).toBeInstanceOf(NotAuthorizedException);
      expect(result.reachedHandler).toBe(false);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("an Owned-scoped list grant that owns nothing is answered empty, never widened to the project", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplay],
        scope: PermissionScope.Owned,
      });

      mockProps(principal.databaseProps);
      projectApplications([{ id: applicationAId, labelIds: [labelAId] }]);

      const result: CallResult = await callRoute({
        uri: RESOLVE_ROUTE,
        request: principal.request,
        body: { sessionIds: ["session-a"] },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.jsonBody).toEqual({
        sessions: [],
        isApplicationScopeTruncated: false,
      });
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("an Owned-scoped list grant resolves only the applications it owns", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplay],
        scope: PermissionScope.Owned,
      });

      mockProps(principal.databaseProps);
      projectApplications([
        { id: applicationAId, labelIds: [labelAId] },
        { id: applicationBId, labelIds: [labelBId] },
      ]);
      mockOwnedApplications([applicationAId]);

      await callRoute({
        uri: RESOLVE_ROUTE,
        request: principal.request,
        body: { sessionIds: ["session-a"] },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(Object.values(statement.query_params)).toContainEqual([
        applicationAId.toString(),
      ]);
      expect(JSON.stringify(statement.query_params)).not.toContain(
        applicationBId.toString(),
      );
    });

    test("an id recorded under more than one application is left out, not guessed", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          resolvedRow({
            sessionId: "session-a",
            rumApplicationId: applicationAId,
          }),
          resolvedRow({
            sessionId: "shared",
            rumApplicationId: applicationAId,
            matchedApplicationCount: "2",
          }),
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: RESOLVE_ROUTE,
        request: principal.request,
        body: { sessionIds: ["session-a", "shared"] },
      });

      expect(
        (result.jsonBody?.["sessions"] as Array<JSONObject>).map(
          (row: JSONObject): unknown => {
            return row["sessionId"];
          },
        ),
      ).toEqual(["session-a"]);
    });

    test("the plan gate refuses before any read", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      principal.databaseProps.currentPlan = PlanType.Free;

      const planCheck: jest.SpyInstance = jest
        .spyOn(SubscriptionPlan, "isFeatureAccessibleOnCurrentPlan")
        .mockReturnValue(false);

      const wasBillingEnabled: boolean = isTestBillingEnabled();

      setTestBillingEnabled(true);

      try {
        const result: CallResult = await callRoute({
          uri: RESOLVE_ROUTE,
          request: principal.request,
          body: { sessionIds: ["session-a"] },
        });

        expect(result.thrownToNext).toBeInstanceOf(PaymentRequiredException);
        expect(planCheck).toHaveBeenCalledWith(
          PlanType.Growth,
          PlanType.Free,
          expect.anything(),
        );
        expect(findBySpy).not.toHaveBeenCalled();
        expect(headerQuerySpy).not.toHaveBeenCalled();
      } finally {
        setTestBillingEnabled(wasBillingEnabled);
      }
    });

    test.each([
      { name: "a missing array", sessionIds: undefined },
      { name: "a scalar", sessionIds: "session-a" },
      { name: "an empty array", sessionIds: [] },
      { name: "an empty id", sessionIds: [""] },
      { name: "a numeric id", sessionIds: [123] },
      {
        name: "an overlong id",
        sessionIds: ["x".repeat(MAX_SESSION_REPLAY_SESSION_ID_LENGTH + 1)],
      },
      {
        name: "an oversized batch of one repeated id",
        sessionIds: Array<string>(
          MAX_SESSION_REPLAY_SUMMARIES_BATCH_SIZE + 1,
        ).fill("session-a"),
      },
    ])(
      "rejects $name before authorization or querying",
      async ({ sessionIds }: { sessionIds: unknown }) => {
        const principal: {
          request: JSONObject;
          databaseProps: DatabaseCommonInteractionProps;
        } = principalWith([Permission.ReadRumSessionReplay], [labelAId]);

        const body: JSONObject = {};

        if (sessionIds !== undefined) {
          body["sessionIds"] = sessionIds as never;
        }

        const result: CallResult = await callRoute({
          uri: RESOLVE_ROUTE,
          request: principal.request,
          body: body,
        });

        expect(result.thrownToNext).toBeInstanceOf(BadDataException);
        expect(findBySpy).not.toHaveBeenCalled();
        expect(headerQuerySpy).not.toHaveBeenCalled();
      },
    );

    test("accepts exactly the batch cap and binds every id once", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      const sessionIds: Array<string> = Array.from(
        { length: MAX_SESSION_REPLAY_SUMMARIES_BATCH_SIZE },
        (_value: unknown, index: number): string => {
          return `session-${index}`;
        },
      );

      const result: CallResult = await callRoute({
        uri: RESOLVE_ROUTE,
        request: principal.request,
        body: { sessionIds: sessionIds },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(headerQuerySpy).toHaveBeenCalledTimes(1);
      expect(
        Object.values(
          (headerQuerySpy.mock.calls[0]![0] as Statement).query_params,
        ),
      ).toContainEqual(sessionIds);
    });
  });

  /*
   * The per-user rollup: /list grouped by person. It shares the list's
   * guard, prologue and identity decision, and pins its own cursor shape.
   * Everything about the statement itself is pinned in
   * SessionReplayReadServiceQueries.test.ts; here it is the handler's
   * contract - what reaches the service and what leaves the route.
   */
  describe("users", () => {
    function rollupRow(overrides: JSONObject = {}): JSONObject {
      return {
        rollupKey: "u:hmac-1",
        rollupIdentifiedUserKey: "hmac-1",
        rollupVisitorId: VISITOR_ID,
        rollupSessionCount: 3,
        rollupLiveSessionCount: 1,
        rollupFirstSeenUnixMs: 1700000000000,
        rollupLastSeenUnixMs: 1700000900000,
        rollupTotalDurationMs: 180000,
        rollupErrorCount: 2,
        rollupFrustrationCount: 4,
        rollupErrorSessionCount: 1,
        rollupPageCount: 9,
        rollupLastSessionId: "session-3",
        rollupLastEntryUrl: "https://example.com/checkout",
        rollupBrowserName: "Chrome",
        rollupBrowserVersion: "128",
        rollupOsName: "macOS",
        rollupDeviceType: "desktop",
        rollupCountryCode: "GB",
        rollupIdentifiedUserLabel: "jane@example.com",
        rollupIdentifiedUserTraits: { plan: "pro" },
        ...overrides,
      };
    }

    function principalWith(permissions: Array<Permission>): {
      request: JSONObject;
      databaseProps: DatabaseCommonInteractionProps;
    } {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: permissions,
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      return principal;
    }

    test("a caller with the list permission reaches the handler and gets the rollup", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ReadRumSessionReplay]);

      headerQuerySpy.mockResolvedValue(fakeResultSet([rollupRow()]) as never);

      const result: CallResult = await callRoute({
        uri: USERS_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect(result.reachedHandler).toBe(true);
      expect(result.deniedWith).toBeUndefined();
      expect(result.thrownToNext).toBeUndefined();
      expect(headerQuerySpy).toHaveBeenCalledTimes(1);

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(statement.query).toContain("GROUP BY rollupKey");
      expect(statement.query).toContain(
        "GROUP BY projectId, rumApplicationId, sessionId",
      );
      expect(statement.query).toContain("retentionDate >= now()");
      expect(statement.query).toContain("timeout_overflow_mode = 'throw'");
      expect(statement.query).not.toContain(" FINAL");
      expect(Object.values(statement.query_params)).toContain(
        applicationAId.toString(),
      );

      const body: JSONObject = result.jsonBody as JSONObject;
      const users: Array<JSONObject> = body[
        "users"
      ] as unknown as Array<JSONObject>;

      expect(users).toHaveLength(1);
      expect(users[0]!["groupKey"]).toBe("u:hmac-1");
      expect(users[0]!["kind"]).toBe("identified");
      expect(users[0]!["identifiedUserKey"]).toBe("hmac-1");
      expect(users[0]!["visitorId"]).toBe(VISITOR_ID);
      expect(users[0]!["sessionCount"]).toBe(3);
      expect(users[0]!["liveSessionCount"]).toBe(1);
      expect(users[0]!["lastSessionId"]).toBe("session-3");
      expect(users[0]!["lastEntryUrl"]).toBe("https://example.com/checkout");
      expect(users[0]!["lastSeenUnixMs"]).toBe(1700000900000);
      expect(body["nextCursor"]).toBeNull();
    });

    test("a caller with only the watch permission can read the rollup, a Viewer cannot", async () => {
      const watcher: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ReadRumSessionReplayPayload]);

      const allowed: CallResult = await callRoute({
        uri: USERS_ROUTE,
        request: watcher.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect(allowed.deniedWith).toBeUndefined();
      expect(headerQuerySpy).toHaveBeenCalledTimes(1);

      jest.clearAllMocks();

      const viewer: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.Viewer]);

      const denied: CallResult = await callRoute({
        uri: USERS_ROUTE,
        request: viewer.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect(denied.deniedWith).toBeInstanceOf(NotAuthorizedException);
      expect(denied.reachedHandler).toBe(false);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("a caller scoped to another application is refused before any query", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplay],
        labelIds: [labelAId],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationBId, labelIds: [labelBId] });

      const result: CallResult = await callRoute({
        uri: USERS_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationBId.toString() },
      });

      expect(result.thrownToNext).toBeInstanceOf(NotAuthorizedException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("a malformed rumApplicationId is a bad request, not a database error", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      const result: CallResult = await callRoute({
        uri: USERS_ROUTE,
        request: principal.request,
        body: { rumApplicationId: "not-a-uuid" },
      });

      expect(result.thrownToNext).toBeInstanceOf(BadDataException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    /*
     * A cursor that is present but not {lastSeenUnixMs: finite >= 0,
     * groupKey: bounded string} is a 400 before any query - a non-finite
     * or negative clock cannot be bound, and an unbounded key would reach
     * ClickHouse as a parameter on a per-group predicate.
     */
    test.each([
      { nonsense: true },
      { lastSeenUnixMs: "1700000000000", groupKey: "u:hmac-1" },
      { lastSeenUnixMs: -1, groupKey: "u:hmac-1" },
      { lastSeenUnixMs: Number.NaN, groupKey: "u:hmac-1" },
      { lastSeenUnixMs: Number.POSITIVE_INFINITY, groupKey: "u:hmac-1" },
      { lastSeenUnixMs: 1700000000000 },
      { lastSeenUnixMs: 1700000000000, groupKey: 7 },
      { lastSeenUnixMs: 1700000000000, groupKey: "k".repeat(129) },
      "u:hmac-1",
      [1700000000000, "u:hmac-1"],
    ])(
      "cursor %p is a bad request without a query",
      async (cursor: unknown) => {
        const principal: {
          request: JSONObject;
          databaseProps: DatabaseCommonInteractionProps;
        } = principalWith([Permission.ProjectOwner]);

        const result: CallResult = await callRoute({
          uri: USERS_ROUTE,
          request: principal.request,
          body: {
            rumApplicationId: applicationAId.toString(),
            cursor: cursor as JSONObject,
          },
        });

        expect(result.deniedWith).toBeInstanceOf(BadDataException);
        expect(result.deniedWith?.message).toContain("cursor");
        expect(headerQuerySpy).not.toHaveBeenCalled();
      },
    );

    /*
     * The anonymous bucket's key is "" and it can be the last row of a
     * page, so the empty key is a VALID tiebreak - accepted and bound as
     * itself, not read as "no cursor".
     */
    test("the anonymous bucket's empty group key is an accepted cursor", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      const result: CallResult = await callRoute({
        uri: USERS_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          cursor: { lastSeenUnixMs: 1700000700000, groupKey: "" },
        },
      });

      expect(result.deniedWith).toBeUndefined();

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(statement.query).toMatch(
        /AND \(rollupLastSeenUnixMs < \{p\d+:Double\} OR \(rollupLastSeenUnixMs = \{p\d+:Double\} AND rollupKey < \{p\d+:String\}\)\)/,
      );
      expect(Object.values(statement.query_params)).toContain("");
    });

    test("an inverted window, or an unparseable bound, is a bad request without a query", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      const inverted: CallResult = await callRoute({
        uri: USERS_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          startTime: "2026-08-08T00:00:00.000Z",
          endTime: "2026-08-01T00:00:00.000Z",
        },
      });

      expect(inverted.deniedWith).toBeInstanceOf(BadDataException);
      expect(inverted.deniedWith?.message).toContain("startTime");
      expect(headerQuerySpy).not.toHaveBeenCalled();

      jest.clearAllMocks();
      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const garbage: CallResult = await callRoute({
        uri: USERS_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          endTime: "last tuesday",
        },
      });

      expect(garbage.thrownToNext).toBeInstanceOf(BadDataException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test.each([2.5, 0, -1, "20"])(
      "limit %p is a bad request rather than a ClickHouse error",
      async (limit: unknown) => {
        const principal: {
          request: JSONObject;
          databaseProps: DatabaseCommonInteractionProps;
        } = principalWith([Permission.ProjectOwner]);

        const result: CallResult = await callRoute({
          uri: USERS_ROUTE,
          request: principal.request,
          body: {
            rumApplicationId: applicationAId.toString(),
            limit: limit as number,
          },
        });

        expect(result.thrownToNext).toBeInstanceOf(BadDataException);
        expect((result.thrownToNext as Exception).message).toContain("limit");
        expect(headerQuerySpy).not.toHaveBeenCalled();
      },
    );

    /*
     * The identity decision is made per principal against the application
     * the access check loaded - exactly as on /list - and handed to the
     * service, which enforces it by not naming the columns.
     */
    test("hands the service includeIdentifiedUserLabel true for an owner and false for a TelemetryAdmin, with the defaults", async () => {
      const listUsersSpy: jest.SpyInstance = jest
        .spyOn(SessionReplayReadService, "listUsers")
        .mockResolvedValue({ users: [], nextCursor: null });

      const owner: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      const before: number = Date.now();

      await callRoute({
        uri: USERS_ROUTE,
        request: owner.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect(listUsersSpy).toHaveBeenCalledTimes(1);

      const ownerRequest: SessionReplayUsersRequest = listUsersSpy.mock
        .calls[0]![0] as SessionReplayUsersRequest;

      expect(ownerRequest.includeIdentifiedUserLabel).toBe(true);
      expect(ownerRequest.projectId.toString()).toBe(projectId.toString());
      expect(ownerRequest.rumApplicationId.toString()).toBe(
        applicationAId.toString(),
      );
      expect(ownerRequest.limit).toBe(DEFAULT_SESSION_REPLAY_USERS_LIMIT);
      expect(ownerRequest.cursor).toBeUndefined();
      /* The 7-day default window, like /list (a DST edge may shift it an hour). */
      const windowMs: number =
        ownerRequest.endTime.getTime() - ownerRequest.startTime.getTime();
      expect(windowMs).toBeGreaterThan(6.9 * 24 * 60 * 60 * 1000);
      expect(windowMs).toBeLessThan(7.1 * 24 * 60 * 60 * 1000);
      expect(ownerRequest.endTime.getTime()).toBeGreaterThanOrEqual(before);

      jest.clearAllMocks();
      listUsersSpy.mockResolvedValue({ users: [], nextCursor: null });

      const telemetryAdmin: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.TelemetryAdmin]);

      await callRoute({
        uri: USERS_ROUTE,
        request: telemetryAdmin.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      const adminRequest: SessionReplayUsersRequest = listUsersSpy.mock
        .calls[0]![0] as SessionReplayUsersRequest;

      expect(adminRequest.includeIdentifiedUserLabel).toBe(false);
    });

    test("includeIdentifiedUserLabel follows the identity grant's label scope", async () => {
      const listUsersSpy: jest.SpyInstance = jest
        .spyOn(SessionReplayReadService, "listUsers")
        .mockResolvedValue({ users: [], nextCursor: null });

      /* Identity grant scoped to label B; the application carries label A. */
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelBId],
      });
      grantUnscopedListPermission(principal.databaseProps, projectId);

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });

      await callRoute({
        uri: USERS_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      const request: SessionReplayUsersRequest = listUsersSpy.mock
        .calls[0]![0] as SessionReplayUsersRequest;

      expect(request.includeIdentifiedUserLabel).toBe(false);
    });

    test("the window, limit and cursor reach the service as given", async () => {
      const listUsersSpy: jest.SpyInstance = jest
        .spyOn(SessionReplayReadService, "listUsers")
        .mockResolvedValue({ users: [], nextCursor: null });

      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      await callRoute({
        uri: USERS_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          startTime: "2026-08-01T00:00:00.000Z",
          endTime: "2026-08-08T00:00:00.000Z",
          limit: 7,
          cursor: { lastSeenUnixMs: 1700000900000, groupKey: "u:hmac-1" },
        },
      });

      const request: SessionReplayUsersRequest = listUsersSpy.mock
        .calls[0]![0] as SessionReplayUsersRequest;

      expect(request.startTime.toISOString()).toBe("2026-08-01T00:00:00.000Z");
      expect(request.endTime.toISOString()).toBe("2026-08-08T00:00:00.000Z");
      expect(request.limit).toBe(7);
      expect(request.cursor).toEqual({
        lastSeenUnixMs: 1700000900000,
        groupKey: "u:hmac-1",
      });
    });

    test("omits the label and traits, and never names them, for a caller without the identity permission", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.TelemetryAdmin]);

      /* The row carries them; the handler must not have asked for them. */
      headerQuerySpy.mockResolvedValue(fakeResultSet([rollupRow()]) as never);

      const result: CallResult = await callRoute({
        uri: USERS_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(statement.query).not.toContain("identifiedUserLabel");
      expect(statement.query).not.toContain("identifiedUserTraits");

      const users: Array<JSONObject> = (result.jsonBody as JSONObject)[
        "users"
      ] as unknown as Array<JSONObject>;

      expect(users[0]!["identifiedUserLabel"]).toBeUndefined();
      expect(users[0]!["identifiedUserTraits"]).toBeUndefined();
      /* The ungated keys are still there. */
      expect(users[0]!["identifiedUserKey"]).toBe("hmac-1");
      expect(users[0]!["visitorId"]).toBe(VISITOR_ID);
    });

    test("includes the label and traits, named at both levels, for a ProjectOwner", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      headerQuerySpy.mockResolvedValue(fakeResultSet([rollupRow()]) as never);

      const result: CallResult = await callRoute({
        uri: USERS_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(statement.query).toContain(
        "argMax(identifiedUserLabel, version) AS aggIdentifiedUserLabel",
      );
      expect(statement.query).toContain(
        "argMax(aggIdentifiedUserLabel, aggStartTime) AS rollupIdentifiedUserLabel",
      );

      const users: Array<JSONObject> = (result.jsonBody as JSONObject)[
        "users"
      ] as unknown as Array<JSONObject>;

      expect(users[0]!["identifiedUserLabel"]).toBe("jane@example.com");
      expect(users[0]!["identifiedUserTraits"]).toEqual({ plan: "pro" });
    });

    test("pages by the last row's clock and key, keeping the anonymous bucket as a row", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          rollupRow(),
          rollupRow({
            rollupKey: "",
            rollupIdentifiedUserKey: "",
            rollupVisitorId: "",
            rollupLastSeenUnixMs: 1700000700000,
            rollupSessionCount: 12,
          }),
          rollupRow({
            rollupKey: `v:${VISITOR_ID}`,
            rollupIdentifiedUserKey: "",
            rollupLastSeenUnixMs: 1700000600000,
          }),
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: USERS_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString(), limit: 2 },
      });

      const body: JSONObject = result.jsonBody as JSONObject;
      const users: Array<JSONObject> = body[
        "users"
      ] as unknown as Array<JSONObject>;

      expect(users).toHaveLength(2);
      expect(users[1]!["kind"]).toBe("anonymous");
      expect(users[1]!["groupKey"]).toBe("");
      expect(users[1]!["identifiedUserKey"]).toBe("");
      expect(users[1]!["sessionCount"]).toBe(12);
      expect(body["nextCursor"]).toEqual({
        lastSeenUnixMs: 1700000700000,
        groupKey: "",
      });
    });

    test("the tenant comes from databaseProps, not from the body", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = principalWith([Permission.ProjectOwner]);

      const otherProjectId: ObjectID = ObjectID.generate();

      await callRoute({
        uri: USERS_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          projectId: otherProjectId.toString(),
        },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      const bound: Array<unknown> = Object.values(statement.query_params);

      expect(bound).toContain(projectId.toString());
      expect(bound).not.toContain(otherProjectId.toString());
    });
  });

  describe("user flow", () => {
    const USER_KEY: string = "a".repeat(64);

    function principalWith(permissions: Array<Permission>): {
      request: JSONObject;
      databaseProps: DatabaseCommonInteractionProps;
    } {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: permissions,
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      return principal;
    }

    /* Every statement the read ran: the header, the count and the chunks. */
    function statements(): Array<Statement> {
      return [...headerQuerySpy.mock.calls, ...chunkQuerySpy.mock.calls].map(
        (call: Array<unknown>): Statement => {
          return call[0] as Statement;
        },
      );
    }

    function readBody(
      principal: { request: JSONObject },
      filters?: JSONObject,
    ): Promise<CallResult> {
      return callRoute({
        uri: USER_FLOW_ROUTE,
        request: principal.request,
        body: {
          rumApplicationId: applicationAId.toString(),
          ...(filters ? { filters: filters } : {}),
        },
      });
    }

    function headerRow(overrides: JSONObject = {}): JSONObject {
      return {
        flowSessionId: "session-1",
        flowStartUnixMs: 1700000000000,
        flowDeviceType: "desktop",
        flowBrowserName: "Chrome",
        flowCountryCode: "GB",
        flowEntryUrl: "https://example.com/",
        flowIdentifiedUserKey: USER_KEY,
        flowVisitorId: VISITOR_ID,
        flowIsFinalized: true,
        flowChunkCount: 3,
        flowSealedReason: "",
        ...overrides,
      };
    }

    test("a read over everyone names nobody, in the statements or the answer", async () => {
      /*
       * Over everyone, the window's newest sessions are found in the sort
       * key first (#12538): one is found here, so its headers and chunks are
       * read after it, and every statement is looked at.
       */
      headerQuerySpy.mockImplementation((async (
        statement: Statement,
      ): Promise<unknown> => {
        if (statement.query.includes("AS newestSessionId")) {
          return fakeResultSet([
            { newestSessionId: "session-1", newestStartTime: 1700000000000 },
          ]);
        }

        if (statement.query.includes("AS flowDeviceType")) {
          return fakeResultSet([
            {
              flowSessionId: "session-1",
              flowStartUnixMs: 1700000000000,
              flowDeviceType: "desktop",
              flowBrowserName: "Chrome",
              flowCountryCode: "GB",
              flowEntryUrl: "https://example.com/",
              flowIsFinalized: true,
              flowChunkCount: 3,
              flowSealedReason: "",
            },
          ]);
        }

        return fakeResultSet([]);
      }) as never);

      const result: CallResult = await readBody(
        principalWith([Permission.ProjectOwner]),
      );

      expect(result.deniedWith).toBeUndefined();
      expect(result.thrownToNext).toBeUndefined();
      expect(result.jsonBody?.["scope"]).toBeNull();
      // The key read, the headers of the session it found, and its chunks.
      expect(statements().length).toBeGreaterThanOrEqual(3);
      expect(chunkQuerySpy).toHaveBeenCalled();

      for (const statement of statements()) {
        expect(statement.query).not.toMatch(/identifiedUser|visitorId/);
      }
    });

    test("a null filter reads as no filter, as it does on the list", async () => {
      const result: CallResult = await readBody(
        principalWith([Permission.ProjectOwner]),
        { visitorId: null, identifiedUserRef: null },
      );

      expect(result.thrownToNext).toBeUndefined();
      expect(result.jsonBody?.["scope"]).toBeNull();
    });

    test("a reference is hashed on the server and reaches every statement as the key", async () => {
      const result: CallResult = await readBody(
        principalWith([Permission.ProjectOwner]),
        { identifiedUserRef: "jane@example.com" },
      );

      const expectedKey: string = SessionReplayIdentity.buildUserKey({
        projectId: projectId,
        userRef: "jane@example.com",
      });

      expect(statements()).toHaveLength(3);

      for (const statement of statements()) {
        expect(statement.query).toContain("HAVING argMax(identifiedUserKey");

        const bound: Array<unknown> = Object.values(statement.query_params);

        expect(bound).toContain(expectedKey);
        expect(bound).not.toContain("jane@example.com");
      }

      /* The page writes this into its link, in place of the reference. */
      expect(result.jsonBody?.["scope"]).toEqual({
        kind: "user",
        identifiedUserKey: expectedKey,
        visitorId: "",
        sessionId: "",
        identifiedUserLabel: "",
      });
    });

    // As the list's user filter: the person's journeys from before an ENCRYPTION_SECRET rotation are theirs too (#13027).
    test("during a rotation, a reference reaches every statement as both of the person's keys, and the scope names the new one", async () => {
      const previousSecret: string = "the-old-key-9d8c7b6a5f4e3d2c1b0a";

      jest
        .spyOn(PreviousEncryptionSecret, "get")
        .mockReturnValue(new ObjectID(previousSecret));

      const result: CallResult = await readBody(
        principalWith([Permission.ProjectOwner]),
        { identifiedUserRef: "jane@example.com" },
      );

      const keyNow: string = SessionReplayIdentity.buildUserKey({
        projectId: projectId,
        userRef: "jane@example.com",
      });
      const keyBefore: string = crypto
        .createHmac("sha256", `${previousSecret}:${projectId.toString()}`)
        .update("jane@example.com")
        .digest("hex");

      expect(statements()).toHaveLength(3);

      for (const statement of statements()) {
        expect(statement.query).toMatch(
          /HAVING argMax\(identifiedUserKey, version\) IN \(\{p\d+:Array\(String\)\}\)/,
        );

        const bound: string = JSON.stringify(statement.query_params);

        expect(bound).toContain(keyNow);
        expect(bound).toContain(keyBefore);
        expect(bound).not.toContain("jane@example.com");
      }

      expect(result.jsonBody?.["scope"]).toEqual({
        kind: "user",
        identifiedUserKey: keyNow,
        visitorId: "",
        sessionId: "",
        identifiedUserLabel: "",
      });
    });

    /*
     * The list drops this filter and says so, because the rest of the list
     * is worth reading. Here the rest is everybody else's journeys, under
     * the name of the person asked about, so nothing runs at all.
     */
    test("a reference from a role denied identity is refused, and nothing is read", async () => {
      for (const permission of [
        Permission.TelemetryAdmin,
        Permission.ReadRumSessionReplay,
      ]) {
        jest.clearAllMocks();

        const result: CallResult = await readBody(principalWith([permission]), {
          identifiedUserRef: "jane@example.com",
        });

        expect(result.reachedHandler).toBe(true);
        expect(result.thrownToNext).toBeInstanceOf(BadDataException);
        expect(String((result.thrownToNext as Exception).message)).toContain(
          "cannot read end-user identity",
        );
        expect(result.jsonBody).toBeUndefined();
        expect(statements()).toHaveLength(0);
      }
    });

    /*
     * The refusal names the grant as the roles screen titles it (#6635),
     * never a "session replay identity permission" no screen lists.
     */
    test("that refusal names the permission the roles screen shows", async () => {
      const result: CallResult = await readBody(
        principalWith([Permission.ReadRumSessionReplay]),
        { identifiedUserRef: "jane@example.com" },
      );
      const message: string = String(
        (result.thrownToNext as Exception).message,
      );

      expect(
        PermissionHelper.getTitle(Permission.ReadRumSessionReplayPayload),
      ).toBe("Watch Session Replays");
      expect(message).toBe(
        'Your role cannot read end-user identity, so it cannot look a user up by their reference. Pick them from the list of users instead. Ask a Project Admin for the "Watch Session Replays" permission.',
      );
      expect(message).not.toContain("identity permission");
    });

    /*
     * Not a 403. The Dashboard's API layer takes a 403 for "no access to
     * this page" and sends the whole app to the Forbidden screen, which is
     * no answer to having typed a reference into a filter.
     */
    test("that refusal is a 400 the page can show, never a 403", async () => {
      const result: CallResult = await readBody(
        principalWith([Permission.TelemetryAdmin]),
        { identifiedUserRef: "jane@example.com" },
      );

      expect((result.thrownToNext as Exception).code).toBe(
        ExceptionCode.BadDataException,
      );
    });

    test("whether the reference exists cannot be told from the refusal", async () => {
      const principal: { request: JSONObject } = principalWith([
        Permission.TelemetryAdmin,
      ]);

      headerQuerySpy.mockResolvedValue(fakeResultSet([headerRow()]) as never);

      const known: CallResult = await readBody(principal, {
        identifiedUserRef: "jane@example.com",
      });

      headerQuerySpy.mockResolvedValue(fakeResultSet([]) as never);

      const unknown: CallResult = await readBody(principal, {
        identifiedUserRef: "nobody@example.com",
      });

      expect((known.thrownToNext as Exception).message).toBe(
        (unknown.thrownToNext as Exception).message,
      );
    });

    test("the key needs no identity permission, and the label stays out of the read", async () => {
      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          headerRow({ flowIdentifiedUserLabel: "jane@example.com" }),
        ]) as never,
      );

      const result: CallResult = await readBody(
        principalWith([Permission.TelemetryAdmin]),
        { identifiedUserKey: USER_KEY },
      );

      expect(result.thrownToNext).toBeUndefined();

      for (const statement of statements()) {
        expect(statement.query).not.toContain("identifiedUserLabel");
        expect(Object.values(statement.query_params)).toContain(USER_KEY);
      }

      /* Absent, not empty: "hidden from you", never "nobody said". */
      expect(result.jsonBody?.["scope"]).toEqual({
        kind: "user",
        identifiedUserKey: USER_KEY,
        visitorId: "",
        sessionId: "",
      });
      expect(JSON.stringify(result.jsonBody)).not.toContain("jane@example.com");
    });

    test("a role with identity reads the label with the key", async () => {
      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          headerRow({ flowIdentifiedUserLabel: "jane@example.com" }),
        ]) as never,
      );

      const result: CallResult = await readBody(
        principalWith([Permission.ProjectOwner]),
        { identifiedUserKey: USER_KEY },
      );

      expect(
        (result.jsonBody?.["scope"] as JSONObject)?.["identifiedUserLabel"],
      ).toBe("jane@example.com");
    });

    test("the label follows the identity grant's label scope", async () => {
      /* Identity grant scoped to label B; the application carries label A. */
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelBId],
      });
      grantUnscopedListPermission(principal.databaseProps, projectId);

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });

      const byKey: CallResult = await readBody(principal, {
        identifiedUserKey: USER_KEY,
      });

      expect(byKey.thrownToNext).toBeUndefined();
      expect(byKey.jsonBody?.["scope"]).not.toHaveProperty(
        "identifiedUserLabel",
      );

      const byReference: CallResult = await readBody(principal, {
        identifiedUserRef: "jane@example.com",
      });

      expect(byReference.thrownToNext).toBeInstanceOf(BadDataException);
    });

    test("a visitor is narrowed on the newest header and named in the answer", async () => {
      headerQuerySpy.mockResolvedValue(fakeResultSet([headerRow()]) as never);

      const result: CallResult = await readBody(
        principalWith([Permission.ReadRumSessionReplay]),
        { visitorId: VISITOR_ID },
      );

      expect(result.thrownToNext).toBeUndefined();

      for (const statement of statements()) {
        expect(statement.query).toContain("HAVING argMax(visitorId, version)");
        expect(Object.values(statement.query_params)).toContain(VISITOR_ID);
      }

      expect(result.jsonBody?.["scope"]).toEqual({
        kind: "visitor",
        identifiedUserKey: "",
        visitorId: VISITOR_ID,
        sessionId: "",
      });
    });

    test("a session is narrowed in the WHERE, and says whose it is", async () => {
      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          headerRow({ flowIdentifiedUserLabel: "jane@example.com" }),
        ]) as never,
      );

      const result: CallResult = await readBody(
        principalWith([Permission.ProjectOwner]),
        { sessionId: "session-1" },
      );

      expect(result.thrownToNext).toBeUndefined();

      for (const statement of statements()) {
        expect(statement.query).toContain("AND sessionId = ");
        expect(statement.query).not.toContain("HAVING");
        expect(Object.values(statement.query_params)).toContain("session-1");
      }

      expect(result.jsonBody?.["scope"]).toEqual({
        kind: "session",
        identifiedUserKey: USER_KEY,
        visitorId: VISITOR_ID,
        sessionId: "session-1",
        identifiedUserLabel: "jane@example.com",
      });
    });

    /*
     * Every one of these, dropped quietly, would answer 200 with everyone's
     * journeys for a question about one person.
     */
    test("a filter that cannot be applied is a 400, and nothing is read", async () => {
      const cases: Array<JSONObject> = [
        { identifiedUserRef: "" },
        { identifiedUserRef: "   " },
        { identifiedUserRef: "z".repeat(4096) },
        { identifiedUserRef: 42 },
        { identifiedUserKey: "" },
        { identifiedUserKey: "hmac-1" },
        { identifiedUserKey: "A".repeat(64) },
        { identifiedUserKey: 42 },
        { visitorId: "" },
        { visitorId: "not-a-visitor" },
        { visitorId: VISITOR_ID.toUpperCase() },
        { sessionId: "" },
        { sessionId: "s".repeat(4096) },
        { sessionId: 42 },
      ] as unknown as Array<JSONObject>;

      const principal: { request: JSONObject } = principalWith([
        Permission.ProjectOwner,
      ]);

      for (const filters of cases) {
        headerQuerySpy.mockClear();
        chunkQuerySpy.mockClear();

        const result: CallResult = await readBody(principal, filters);

        expect(result.thrownToNext).toBeInstanceOf(BadDataException);
        expect(result.jsonBody).toBeUndefined();
        expect(statements()).toHaveLength(0);
      }
    });

    test("one person or session at a time", async () => {
      const result: CallResult = await readBody(
        principalWith([Permission.ProjectOwner]),
        { identifiedUserKey: USER_KEY, sessionId: "session-1" },
      );

      expect(result.thrownToNext).toBeInstanceOf(BadDataException);
      expect(statements()).toHaveLength(0);
    });

    test("every statement stays pinned to the tenant and the application", async () => {
      await readBody(principalWith([Permission.ProjectOwner]), {
        identifiedUserKey: USER_KEY,
      });

      expect(statements()).toHaveLength(3);

      for (const statement of statements()) {
        const bound: Array<unknown> = Object.values(statement.query_params);

        expect(bound).toContain(projectId.toString());
        expect(bound).toContain(applicationAId.toString());
      }
    });

    test("a caller outside the application's labels is refused before a filter is read", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplay],
        labelIds: [labelBId],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });

      const result: CallResult = await readBody(principal, {
        identifiedUserKey: USER_KEY,
      });

      expect(result.thrownToNext).toBeInstanceOf(NotAuthorizedException);
      expect(statements()).toHaveLength(0);
    });

    test("a Viewer is refused by the list guard", async () => {
      const result: CallResult = await readBody(
        principalWith([Permission.Viewer]),
        { identifiedUserKey: USER_KEY },
      );

      expect(result.deniedWith).toBeInstanceOf(NotAuthorizedException);
      expect(result.reachedHandler).toBe(false);
      expect(statements()).toHaveLength(0);
    });
  });

  describe("manifest", () => {
    test("never names the payload column and writes the read audit row", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });
      const viewId: ObjectID = mockRecordedView();

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          {
            tabId: "tab-1",
            chunkIndex: 0,
            chunkStartOffsetMs: 0,
            chunkEndOffsetMs: 15000,
            eventCount: 100,
            hasFullSnapshot: true,
            chunkPayloadBytes: 1024,
            errorCount: 2,
            rageClickCount: 1,
            deadClickCount: 4,
            errorClickCount: 6,
            refreshRageCount: 5,
            routeCount: 3,
          },
          {
            tabId: "tab-1",
            chunkIndex: 3,
            chunkStartOffsetMs: 45000,
            chunkEndOffsetMs: 60000,
            eventCount: 100,
            hasFullSnapshot: false,
            chunkPayloadBytes: 1024,
            errorCount: 0,
            rageClickCount: 0,
            deadClickCount: 0,
            errorClickCount: 0,
            refreshRageCount: 0,
            routeCount: 0,
          },
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1", accessReason: "incident triage" },
      });

      const statement: Statement = chunkQuerySpy.mock.calls[0]![0] as Statement;

      expect(statement.query).not.toContain("payload,");
      expect(statement.query).not.toMatch(/\bpayload\b(?!Bytes)/);
      expect(statement.query).toContain("LIMIT 1 BY tabId, chunkIndex");

      /*
       * The signal counters must be projected: the player's error,
       * frustration and route timeline lanes and the "next error" jump are
       * fed exclusively by these per-chunk columns. Dropping one from the
       * SELECT silently blanks a lane — it parses as 0 client-side.
       */
      for (const counterColumn of [
        "errorCount",
        "rageClickCount",
        "deadClickCount",
        "errorClickCount",
        "refreshRageCount",
        "routeCount",
        /* The application's own signals (issue #6443). */
        "customSignalCount",
        "customSignalFrustrationCount",
      ]) {
        expect(statement.query).toContain(counterColumn);
      }

      expect(recordViewSpy).toHaveBeenCalledTimes(1);
      const auditArgs: JSONObject = recordViewSpy.mock
        .calls[0]![0] as JSONObject;
      expect((auditArgs["projectId"] as ObjectID).toString()).toBe(
        projectId.toString(),
      );
      expect((auditArgs["rumApplicationId"] as ObjectID).toString()).toBe(
        applicationAId.toString(),
      );
      expect(auditArgs["sessionId"]).toBe("session-1");
      expect(auditArgs["accessReason"]).toBe("incident triage");
      expect(auditArgs["ipAddress"]).toBe("203.0.113.7");

      const body: JSONObject = result.jsonBody as JSONObject;
      expect(body["viewId"]).toBe(viewId.toString());

      const tabs: Array<JSONObject> = body[
        "tabs"
      ] as unknown as Array<JSONObject>;
      expect(tabs).toHaveLength(1);
      expect(tabs[0]!["chunkIndexes"]).toEqual([0, 3]);
      expect(tabs[0]!["fullSnapshotChunkIndexes"]).toEqual([0]);

      /*
       * Every counter gets a DISTINCT nonzero value, asserted individually:
       * the client parses missing keys to 0, so a counter dropped from the
       * SELECT (or two counters cross-wired in the row mapping) fails
       * loudly here instead of silently blanking a timeline lane.
       */
      const manifestChunks: Array<JSONObject> = tabs[0]![
        "chunks"
      ] as unknown as Array<JSONObject>;
      expect(manifestChunks[0]!["errorCount"]).toBe(2);
      expect(manifestChunks[0]!["rageClickCount"]).toBe(1);
      expect(manifestChunks[0]!["deadClickCount"]).toBe(4);
      expect(manifestChunks[0]!["errorClickCount"]).toBe(6);
      expect(manifestChunks[0]!["refreshRageCount"]).toBe(5);
      expect(manifestChunks[0]!["routeCount"]).toBe(3);
      expect(manifestChunks[1]!["errorCount"]).toBe(0);

      /*
       * The hole between chunk 0 and chunk 3 must be reported. Playback
       * that silently crosses a gap renders a DOM the user never saw.
       */
      const gaps: Array<JSONObject> = tabs[0]![
        "gaps"
      ] as unknown as Array<JSONObject>;
      expect(gaps).toHaveLength(1);
      expect(gaps[0]!["fromIndex"]).toBe(0);
      expect(gaps[0]!["toIndex"]).toBe(3);
      expect(gaps[0]!["missingMs"]).toBe(30000);
    });

    test("a session that does not exist in this tenant is refused before any audit row", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      headerQuerySpy.mockResolvedValue(fakeResultSet([]) as never);

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "does-not-exist" },
      });

      expect(result.thrownToNext).toBeInstanceOf(NotFoundException);
      expect((result.thrownToNext as Exception).message).toMatch(/^not-found:/);
      expect(recordViewSpy).not.toHaveBeenCalled();
    });

    /*
     * A link from an incident a week later must say "expired on <date>",
     * not "not found": the two need different actions from the reader.
     * The retention-filtered header read finds nothing, so a second read
     * without the filter answers when the row aged out - and only dates
     * and the application id, never a row's content.
     */
    test("an expired session is a distinguishable 404 that names the expiry", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      headerQuerySpy
        .mockResolvedValueOnce(fakeResultSet([]) as never)
        .mockResolvedValueOnce(
          fakeResultSet([
            {
              applicationId: applicationAId.toString(),
              expiresAtUnixMs: Date.UTC(2026, 7, 8),
              startTimeUnixMs: Date.UTC(2026, 7, 1),
            },
          ]) as never,
        );

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-old" },
      });

      expect(result.thrownToNext).toBeInstanceOf(NotFoundException);
      const message: string = (result.thrownToNext as Exception).message;
      expect(message).toMatch(/^expired:/);
      expect(message).toContain("2026-08-08");
      expect(message).toContain("7-day retention");

      const expiryStatement: Statement = headerQuerySpy.mock
        .calls[1]![0] as Statement;
      expect(expiryStatement.query).not.toContain("retentionDate >= now()");
      expect(recordViewSpy).not.toHaveBeenCalled();
    });

    /*
     * The expiry answer discloses that a recording existed, when it
     * started, and what retention the owning application runs - and it is
     * produced on the path where there is no header left to authorize
     * against, so it used to be answered BEFORE any access check. A
     * label-scoped reviewer could therefore probe session ids and learn all
     * three for applications outside their scope: exactly the existence
     * probing assertSessionReplayApplicationAccess refuses "the same way"
     * for a session that does exist.
     */
    test("the expiry answer is withheld from a caller outside the owning application's scope", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        /* Scoped to application B's label; the expired recording is A's. */
        labelIds: [labelBId],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });

      headerQuerySpy
        .mockResolvedValueOnce(fakeResultSet([]) as never)
        .mockResolvedValueOnce(
          fakeResultSet([
            {
              applicationId: applicationAId.toString(),
              expiresAtUnixMs: Date.UTC(2026, 7, 8),
              startTimeUnixMs: Date.UTC(2026, 7, 1),
            },
          ]) as never,
        );

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-old" },
      });

      expect(result.thrownToNext).toBeInstanceOf(NotFoundException);

      const message: string = (result.thrownToNext as Exception).message;

      /* The generic answer: no date, no retention, no admission it existed. */
      expect(message).toMatch(/^not-found:/);
      expect(message).not.toContain("2026-08-08");
      expect(message).not.toContain("retention");
    });

    test("projects the clock, expiry, tags and engagement counters on the header, and the per-tab first offset", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.TelemetryAdmin],
      });

      mockProps(principal.databaseProps);
      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          {
            ...buildHeaderRow({
              sessionId: "session-1",
              projectId: projectId,
              rumApplicationId: applicationAId,
            }),
            aggClientReportedStart: 1699999999500,
            aggTags: { build: "1.2.3" },
            aggExpiresAt: 1700604800000,
            aggClickCount: 41,
            aggCustomEventCount: 3,
            aggActiveMs: 36000,
            aggFirstErrorOffsetMs: 12000,
            aggAttributes: { "recorder.capabilities": "click-events,tags" },
          },
        ]) as never,
      );
      mockApplication({ id: applicationAId, labelIds: [] });
      mockRecordedView();

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          {
            tabId: "tab-2",
            chunkIndex: 0,
            chunkStartOffsetMs: 134000,
            chunkEndOffsetMs: 150000,
            eventCount: 10,
            hasFullSnapshot: 1,
            chunkPayloadBytes: 10,
            clickCount: 2,
            url: "https://example.com/help",
          },
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      const body: JSONObject = result.jsonBody as JSONObject;
      const header: JSONObject = body["header"] as JSONObject;

      expect(header["startTimeUnixMs"]).toBe(1700000000000);
      expect(header["endTimeUnixMs"]).toBe(1700000060000);
      expect(header["clientReportedStartUnixMs"]).toBe(1699999999500);
      expect(header["tags"]).toEqual({ build: "1.2.3" });
      expect(header["expiresAtUnixMs"]).toBe(1700604800000);
      expect(header["clickCount"]).toBe(41);
      expect(header["customEventCount"]).toBe(3);
      expect(header["activeMs"]).toBe(36000);
      expect(header["firstErrorOffsetMs"]).toBe(12000);
      expect(header["recorderCapabilities"]).toEqual(["click-events", "tags"]);

      const tabs: Array<JSONObject> = body[
        "tabs"
      ] as unknown as Array<JSONObject>;
      expect(tabs[0]!["firstChunkStartOffsetMs"]).toBe(134000);
      const chunks: Array<JSONObject> = tabs[0]![
        "chunks"
      ] as unknown as Array<JSONObject>;
      expect(chunks[0]!["clickCount"]).toBe(2);
      expect(chunks[0]!["url"]).toBe("https://example.com/help");
      /* A finalized recording: every tab of it is closed, with no extra read. */
      expect(tabs[0]!["hasRecordingEnded"]).toBe(true);
    });

    /*
     * The recorder mints a new tab id on every page load, so the player
     * needs to know WHICH tab of a live session is still open to list open
     * tabs before closed ones. The route ships the read service's per-tab
     * flag untouched, alongside the session-level one on the header.
     */
    test("each tab of a live recording carries its own hasRecordingEnded on the wire", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.TelemetryAdmin],
      });

      mockProps(principal.databaseProps);
      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          {
            ...buildHeaderRow({
              sessionId: "session-1",
              projectId: projectId,
              rumApplicationId: applicationAId,
            }),
            aggIsFinalized: false,
            aggSealedReason: "",
          },
        ]) as never,
      );
      mockApplication({ id: applicationAId, labelIds: [] });
      mockRecordedView();

      /*
       * Two chunk-table statements run for a live session: the manifest
       * index and the grouped per-tab end facts. Answer each by what it is.
       */
      chunkQuerySpy.mockImplementation(
        async (statement: Statement): Promise<unknown> => {
          if (statement.query.includes("tabHasFinalChunk")) {
            return fakeResultSet([
              {
                sessionId: "session-1",
                tabId: "tab-1",
                tabHasFinalChunk: 1,
                tabFinalChunkEndUnixMs: 1700000060000,
                tabLastChunkStartUnixMs: 1700000045000,
                tabMaxChunkIndex: 0,
                tabLastChunkStoredAtUnixMs: 1700000061000,
              },
              {
                sessionId: "session-1",
                tabId: "tab-2",
                tabHasFinalChunk: 0,
                tabFinalChunkEndUnixMs: 0,
                tabLastChunkStartUnixMs: 1700000100000,
                tabMaxChunkIndex: 0,
                tabLastChunkStoredAtUnixMs: 1700000101000,
              },
            ]);
          }

          return fakeResultSet([
            {
              tabId: "tab-1",
              chunkIndex: 0,
              chunkStartOffsetMs: 0,
              chunkEndOffsetMs: 45000,
              eventCount: 10,
              hasFullSnapshot: 1,
              chunkPayloadBytes: 10,
              clickCount: 1,
              url: "https://example.com/",
            },
            {
              tabId: "tab-2",
              chunkIndex: 0,
              chunkStartOffsetMs: 100000,
              chunkEndOffsetMs: 110000,
              eventCount: 10,
              hasFullSnapshot: 1,
              chunkPayloadBytes: 10,
              clickCount: 1,
              url: "https://example.com/checkout",
            },
          ]);
        },
      );

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      const body: JSONObject = result.jsonBody as JSONObject;
      const tabs: Array<JSONObject> = body[
        "tabs"
      ] as unknown as Array<JSONObject>;

      const endedByTabId: Record<string, unknown> = {};

      for (const tab of tabs) {
        endedByTabId[tab["tabId"] as string] = tab["hasRecordingEnded"];
      }

      expect(endedByTabId).toEqual({ "tab-1": true, "tab-2": false });

      /* One tab is still recording, so the session itself has not ended. */
      const header: JSONObject = body["header"] as JSONObject;
      expect(header["isFinalized"]).toBe(false);
      expect(header["hasRecordingEnded"]).toBe(false);
    });

    /*
     * The pseudonymous digest and the visitor id are what the player hands
     * back to /list for "this person's other sessions". Neither names
     * anyone and the list already returns both to every list-capable
     * caller, so they ride on the header read itself for a caller WITHOUT
     * the identity permission - not on the separate, gated identity read.
     */
    test("the header carries identifiedUserKey and visitorId for a caller without the identity permission", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.TelemetryAdmin],
      });

      mockProps(principal.databaseProps);
      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          {
            ...buildHeaderRow({
              sessionId: "session-1",
              projectId: projectId,
              rumApplicationId: applicationAId,
            }),
            aggVisitorId: VISITOR_ID,
          },
        ]) as never,
      );
      mockApplication({ id: applicationAId, labelIds: [] });
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      /* One header read, and it is the one that projected both keys. */
      expect(headerQuerySpy).toHaveBeenCalledTimes(1);
      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(statement.query).toContain(
        "argMax(identifiedUserKey, version) AS aggIdentifiedUserKey",
      );
      expect(statement.query).toContain(
        "argMax(visitorId, version) AS aggVisitorId",
      );
      expect(statement.query).not.toContain("identifiedUserLabel");

      const header: JSONObject = (result.jsonBody as JSONObject)[
        "header"
      ] as JSONObject;
      expect(header["identifiedUserKey"]).toBe("hmac-key");
      expect(header["visitorId"]).toBe(VISITOR_ID);
      expect(header["identifiedUserLabel"]).toBeUndefined();
      expect(header["identifiedUserTraits"]).toBeUndefined();
    });

    test("the header keeps identifiedUserKey and visitorId beside the label for an identity-permitted caller", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      headerQuerySpy.mockImplementation(async (statement: Statement) => {
        if (statement.query.includes("identifiedUserTraits")) {
          return fakeResultSet([
            {
              aggIdentifiedUserLabel: "jane@example.com",
              aggIdentifiedUserTraits: { plan: "pro" },
            },
          ]);
        }

        return fakeResultSet([
          {
            ...buildHeaderRow({
              sessionId: "session-1",
              projectId: projectId,
              rumApplicationId: applicationAId,
            }),
            aggVisitorId: VISITOR_ID,
          },
        ]);
      });
      mockApplication({ id: applicationAId, labelIds: [] });
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      const header: JSONObject = (result.jsonBody as JSONObject)[
        "header"
      ] as JSONObject;
      expect(header["identifiedUserKey"]).toBe("hmac-key");
      expect(header["visitorId"]).toBe(VISITOR_ID);
      expect(header["identifiedUserLabel"]).toBe("jane@example.com");
      expect(header["identifiedUserTraits"]).toEqual({ plan: "pro" });
    });

    /*
     * The identity columns carry the narrowest ACL in the schema. A
     * TelemetryAdmin can watch a recording but is deliberately excluded
     * from SESSION_REPLAY_IDENTITY_PERMISSIONS, so no statement issued on
     * their behalf may even NAME identifiedUserLabel or the traits map.
     */
    test("omits identifiedUserLabel and traits, and never names them, without the identity permission", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.TelemetryAdmin],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      for (const call of headerQuerySpy.mock.calls) {
        const statement: Statement = call[0] as Statement;
        expect(statement.query).not.toContain("identifiedUserLabel");
        expect(statement.query).not.toContain("identifiedUserTraits");
      }

      const header: JSONObject = (result.jsonBody as JSONObject)[
        "header"
      ] as JSONObject;
      expect(header["identifiedUserLabel"]).toBeUndefined();
      expect(header["identifiedUserTraits"]).toBeUndefined();
    });

    test("includes identifiedUserLabel and traits, read by a separate application-pinned statement, with the identity permission", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelAId],
      });

      mockProps(principal.databaseProps);
      headerQuerySpy.mockImplementation(async (statement: Statement) => {
        if (statement.query.includes("identifiedUserTraits")) {
          return fakeResultSet([
            {
              aggIdentifiedUserLabel: "jane@example.com",
              aggIdentifiedUserTraits: { plan: "pro" },
            },
          ]);
        }

        return fakeResultSet([
          buildHeaderRow({
            sessionId: "session-1",
            projectId: projectId,
            rumApplicationId: applicationAId,
          }),
        ]);
      });
      mockApplication({ id: applicationAId, labelIds: [labelAId] });
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      const identityStatements: Array<Statement> = headerQuerySpy.mock.calls
        .map((call: Array<unknown>): Statement => {
          return call[0] as Statement;
        })
        .filter((statement: Statement): boolean => {
          return statement.query.includes("identifiedUserLabel");
        });

      expect(identityStatements).toHaveLength(1);
      expect(identityStatements[0]!.query).toContain(
        "argMax(identifiedUserTraits, version) AS aggIdentifiedUserTraits",
      );
      expect(identityStatements[0]!.query).toContain("rumApplicationId = ");
      expect(Object.values(identityStatements[0]!.query_params)).toContain(
        applicationAId.toString(),
      );

      /* The header read itself still never names them. */
      const headerStatement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(headerStatement.query).not.toContain("identifiedUserLabel");

      const header: JSONObject = (result.jsonBody as JSONObject)[
        "header"
      ] as JSONObject;
      expect(header["identifiedUserLabel"]).toBe("jane@example.com");
      expect(header["identifiedUserTraits"]).toEqual({ plan: "pro" });
    });

    /*
     * #12252. The identity read used to probe the session-id bloom index of
     * every granule the application keeps, on every manifest call and every
     * live poll. It now reads where the header says the session starts,
     * which is where the row its answer comes from is.
     */
    test("the identity read reads where the header starts, a second either side", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      headerQuerySpy.mockImplementation(async (statement: Statement) => {
        if (statement.query.includes("identifiedUserTraits")) {
          return fakeResultSet([
            {
              aggIdentifiedUserLabel: "jane@example.com",
              aggIdentifiedUserTraits: { plan: "pro" },
            },
          ]);
        }

        return fakeResultSet([
          {
            ...buildHeaderRow({
              sessionId: "session-1",
              projectId: projectId,
              rumApplicationId: applicationAId,
            }),
            // 2023-11-14T22:15:23.456Z
            aggStartTime: 1700000123456,
          },
        ]);
      });
      mockApplication({ id: applicationAId, labelIds: [] });
      mockRecordedView();

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          rumApplicationId: applicationAId.toString(),
        },
      });

      const identityStatement: Statement | undefined = headerQuerySpy.mock.calls
        .map((call: Array<unknown>): Statement => {
          return call[0] as Statement;
        })
        .find((statement: Statement): boolean => {
          return statement.query.includes("identifiedUserLabel");
        });

      expect(identityStatement).toBeDefined();

      const startBound: (operator: string) => Array<unknown> = (
        operator: string,
      ): Array<unknown> => {
        return [
          ...identityStatement!.query.matchAll(
            new RegExp(
              `startTime ${operator} \\{(p\\d+):DateTime64\\(9\\)\\}`,
              "g",
            ),
          ),
        ].map((match: RegExpMatchArray): unknown => {
          return identityStatement!.query_params[match[1]!];
        });
      };

      expect(startBound(">=")).toEqual(["2023-11-14 22:15:22.456000000"]);
      expect(startBound("<=")).toEqual(["2023-11-14 22:15:24.456000000"]);

      // The header read finds the session wherever it starts, as before.
      const headerStatement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(headerStatement.query).not.toContain("startTime >=");
      expect(headerStatement.query).not.toContain("startTime <=");

      const header: JSONObject = (result.jsonBody as JSONObject)[
        "header"
      ] as JSONObject;
      expect(header["identifiedUserLabel"]).toBe("jane@example.com");
      expect(header["startTimeUnixMs"]).toBe(1700000123456);
    });

    test("omits the identity columns when the identity grant is scoped to a different application", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelAId],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationBId);
      /* B carries label A too so the payload read is allowed... */
      mockApplication({ id: applicationBId, labelIds: [labelAId] });
      mockRecordedView();

      const allowed: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });
      expect(allowed.thrownToNext).toBeUndefined();

      /* ...whereas with only a foreign label the whole read is refused. */
      jest.clearAllMocks();
      // A new request carries new props (the scope is worked out per request).
      mockProps({ ...principal.databaseProps });
      mockSessionHeader(applicationBId);
      mockApplication({ id: applicationBId, labelIds: [labelBId] });

      const refused: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      expect(refused.thrownToNext).toBeInstanceOf(NotAuthorizedException);
      for (const call of headerQuerySpy.mock.calls) {
        expect((call[0] as Statement).query).not.toContain(
          "identifiedUserLabel",
        );
      }
    });

    /*
     * Live polling. The player re-fetches the manifest every 30s while a
     * session is recording; each poll is the same viewing, and one audit
     * row per VIEW is the contract the E2E pins.
     */
    test("isRefresh with the caller's own viewId for this session skips the audit write and echoes the id", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      const viewId: ObjectID = ObjectID.generate();
      mockOwnView({ viewId: viewId, rumApplicationId: applicationAId });

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          isRefresh: true,
          viewId: viewId.toString(),
        },
      });

      expect(recordViewSpy).not.toHaveBeenCalled();
      expect((result.jsonBody as JSONObject)["viewId"]).toBe(viewId.toString());

      /* Ownership AND the session are in the lookup's own predicate. */
      const lookupArgs: JSONObject = viewFindOneBySpy.mock
        .calls[0]![0] as JSONObject;
      const query: JSONObject = lookupArgs["query"] as JSONObject;
      expect((query["viewedByUserId"] as ObjectID).toString()).toBe(
        userId.toString(),
      );
      expect(query["sessionId"]).toBe("session-1");
      expect(query["_id"]).toBe(viewId.toString());
    });

    test("isRefresh with a viewId that is not the caller's own for this session records a fresh view", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });
      const freshViewId: ObjectID = mockRecordedView();

      /* The row is somebody else's, or for another session: no match. */
      viewFindOneBySpy.mockResolvedValue(null);

      const result: CallResult = await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          isRefresh: true,
          viewId: ObjectID.generate().toString(),
        },
      });

      expect(recordViewSpy).toHaveBeenCalledTimes(1);
      expect((result.jsonBody as JSONObject)["viewId"]).toBe(
        freshViewId.toString(),
      );
    });

    test("isRefresh with a view row for a different application than the one authorized records a fresh view", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });
      mockRecordedView();

      const viewId: ObjectID = ObjectID.generate();
      mockOwnView({ viewId: viewId, rumApplicationId: applicationBId });

      await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          isRefresh: true,
          viewId: viewId.toString(),
        },
      });

      expect(recordViewSpy).toHaveBeenCalledTimes(1);
    });

    test("a malformed linkedIncidentId is dropped from the audit row rather than failing the read", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });
      mockRecordedView();

      const incidentId: ObjectID = ObjectID.generate();

      await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          linkedIncidentId: "not-a-uuid",
          linkedExceptionFingerprint: "fp-1",
        },
      });

      const dropped: JSONObject = recordViewSpy.mock.calls[0]![0] as JSONObject;
      expect(dropped["linkedIncidentId"]).toBeUndefined();
      expect(dropped["linkedExceptionFingerprint"]).toBe("fp-1");

      jest.clearAllMocks();
      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });
      mockRecordedView();

      await callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          linkedIncidentId: incidentId.toString(),
        },
      });

      const kept: JSONObject = recordViewSpy.mock.calls[0]![0] as JSONObject;
      expect((kept["linkedIncidentId"] as ObjectID).toString()).toBe(
        incidentId.toString(),
      );
    });
  });

  /*
   * #12252. A miss used to be read again on every request: the header read
   * and the retention-free expired-header read, each a bloom-index probe
   * of every granule the project keeps. The player polls an unfinalized
   * session's manifest every 30 s through every failure, so a session
   * erased while it was open was asked about twice a minute until the tab
   * closed. A miss is now kept for 30 s, and only its data: the caller's
   * scope and the erasure tombstone are checked on every request.
   */
  describe("a session id the header read cannot find", () => {
    const BASE_NOW: number = Date.UTC(2026, 11, 3, 12, 0, 0);
    const GONE: string = "session-gone";

    let clock: jest.SpyInstance;

    beforeEach(() => {
      clock = jest.spyOn(Date, "now").mockReturnValue(BASE_NOW);
    });

    function ownerPrincipal(): {
      request: JSONObject;
      databaseProps: DatabaseCommonInteractionProps;
    } {
      return buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });
    }

    // What the expired-header read answers for a recording of application A.
    function expiredRow(): JSONObject {
      return {
        applicationId: applicationAId.toString(),
        expiresAtUnixMs: Date.UTC(2026, 7, 8),
        startTimeUnixMs: Date.UTC(2026, 7, 1),
      };
    }

    // The manifest request a player polling GONE under application A makes.
    async function poll(
      principal: { request: JSONObject },
      body: JSONObject = {
        sessionId: GONE,
        rumApplicationId: applicationAId.toString(),
        isRefresh: true,
        viewId: ObjectID.generate().toString(),
      },
    ): Promise<CallResult> {
      return callRoute({
        uri: MANIFEST_ROUTE,
        request: principal.request,
        body: body,
      });
    }

    function messageOf(result: CallResult): string {
      expect(result.thrownToNext).toBeInstanceOf(NotFoundException);

      return (result.thrownToNext as Exception).message;
    }

    // Tombstones as Redis holds them, for the ids in `erased`.
    function fakeTombstones(erased: Set<string>): void {
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      jest.spyOn(Redis, "getClient").mockReturnValue({
        sismember: async (_key: string, member: string): Promise<number> => {
          return erased.has(member) ? 1 : 0;
        },
      } as never);
    }

    test("a repeated unknown id within 30 s reaches ClickHouse once, and is refused the same way", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();
      mockProps(principal.databaseProps);

      const first: CallResult = await poll(principal);

      // The header read, then the expired-header read.
      expect(headerQuerySpy).toHaveBeenCalledTimes(2);
      expect(messageOf(first)).toMatch(/^not-found:/);

      for (const offsetMs of [1000, 15000, 29999]) {
        clock.mockReturnValue(BASE_NOW + offsetMs);

        const again: CallResult = await poll(principal);

        expect(messageOf(again)).toBe(messageOf(first));
      }

      expect(headerQuerySpy).toHaveBeenCalledTimes(2);
      expect(chunkQuerySpy).not.toHaveBeenCalled();
      expect(recordViewSpy).not.toHaveBeenCalled();
    });

    test("30 s after the miss it is read again, and a header that has landed since is played", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();
      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });
      mockRecordedView();

      expect(messageOf(await poll(principal))).toMatch(/^not-found:/);
      expect(headerQuerySpy).toHaveBeenCalledTimes(2);

      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          buildHeaderRow({
            sessionId: GONE,
            projectId: projectId,
            rumApplicationId: applicationAId,
          }),
        ]) as never,
      );
      clock.mockReturnValue(BASE_NOW + 30000);

      const landed: CallResult = await poll(principal, {
        sessionId: GONE,
        rumApplicationId: applicationAId.toString(),
      });

      expect(landed.thrownToNext).toBeUndefined();

      // The header read ran again (the owner's identity read is beside it).
      const headerReads: number = headerQuerySpy.mock.calls.filter(
        (call: Array<unknown>): boolean => {
          return (call[0] as Statement).query.includes("AS headerProjectId");
        },
      ).length;
      expect(headerReads).toBe(2);

      const header: JSONObject = (landed.jsonBody as JSONObject)[
        "header"
      ] as JSONObject;
      expect(header["sessionId"]).toBe(GONE);
    });

    test("an expiry kept from one caller is still withheld from a caller outside the application's scope", async () => {
      const owner: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();
      const outsider: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        // Application B's label; the expired recording is A's.
        labelIds: [labelBId],
      });

      mockApplication({ id: applicationAId, labelIds: [labelAId] });
      headerQuerySpy
        .mockResolvedValueOnce(fakeResultSet([]) as never)
        .mockResolvedValueOnce(fakeResultSet([expiredRow()]) as never);

      mockProps(owner.databaseProps);
      const ownersAnswer: string = messageOf(await poll(owner));

      mockProps(outsider.databaseProps);
      const outsidersAnswer: string = messageOf(await poll(outsider));

      mockProps(owner.databaseProps);
      const ownersSecondAnswer: string = messageOf(await poll(owner));

      expect(ownersAnswer).toMatch(/^expired:/);
      expect(ownersAnswer).toContain("2026-08-08");
      // The generic answer: no date, no retention, no admission it existed.
      expect(outsidersAnswer).toMatch(/^not-found:/);
      expect(outsidersAnswer).not.toContain("2026-08-08");
      expect(outsidersAnswer).not.toContain("retention");
      // What was kept is the expiry, not anybody's answer.
      expect(ownersSecondAnswer).toBe(ownersAnswer);
      expect(headerQuerySpy).toHaveBeenCalledTimes(2);
    });

    test("an outsider's miss keeps nothing an owner is then refused by", async () => {
      const owner: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();
      const outsider: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelBId],
      });

      mockApplication({ id: applicationAId, labelIds: [labelAId] });
      headerQuerySpy
        .mockResolvedValueOnce(fakeResultSet([]) as never)
        .mockResolvedValueOnce(fakeResultSet([expiredRow()]) as never);

      mockProps(outsider.databaseProps);
      expect(messageOf(await poll(outsider))).toMatch(/^not-found:/);

      mockProps(owner.databaseProps);
      expect(messageOf(await poll(owner))).toMatch(/^expired:/);
      expect(headerQuerySpy).toHaveBeenCalledTimes(2);
    });

    test("an erasure since the miss is reported at once, without reading ClickHouse", async () => {
      const erased: Set<string> = new Set<string>();
      fakeTombstones(erased);

      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();
      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });
      headerQuerySpy
        .mockResolvedValueOnce(fakeResultSet([]) as never)
        .mockResolvedValueOnce(fakeResultSet([expiredRow()]) as never);

      expect(messageOf(await poll(principal))).toMatch(/^expired:/);

      erased.add(GONE);
      clock.mockReturnValue(BASE_NOW + 5000);

      expect(messageOf(await poll(principal))).toMatch(/^erased:/);
      expect(headerQuerySpy).toHaveBeenCalledTimes(2);
    });

    test("a failed read keeps nothing: the next request reads again", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();
      mockProps(principal.databaseProps);

      const outage: Error = new Error("ClickHouse is unavailable");
      headerQuerySpy.mockRejectedValueOnce(outage as never);

      expect((await poll(principal)).thrownToNext).toBe(outage);
      expect(headerQuerySpy).toHaveBeenCalledTimes(1);

      // The header read answers, and the expired-header read fails.
      headerQuerySpy
        .mockResolvedValueOnce(fakeResultSet([]) as never)
        .mockRejectedValueOnce(outage as never);

      expect((await poll(principal)).thrownToNext).toBe(outage);
      expect(headerQuerySpy).toHaveBeenCalledTimes(3);

      expect(messageOf(await poll(principal))).toMatch(/^not-found:/);
      expect(headerQuerySpy).toHaveBeenCalledTimes(5);
    });

    test("an id refused as ambiguous is not kept", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();
      mockProps(principal.databaseProps);
      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          buildHeaderRow({
            sessionId: GONE,
            projectId: projectId,
            rumApplicationId: applicationAId,
          }),
          buildHeaderRow({
            sessionId: GONE,
            projectId: projectId,
            rumApplicationId: applicationBId,
          }),
        ]) as never,
      );

      const body: JSONObject = { sessionId: GONE };

      expect((await poll(principal, body)).thrownToNext).toBeInstanceOf(
        BadDataException,
      );
      expect((await poll(principal, body)).thrownToNext).toBeInstanceOf(
        BadDataException,
      );
      expect(headerQuerySpy).toHaveBeenCalledTimes(2);
    });

    test("a miss under one application answers neither for another nor for none", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();
      mockProps(principal.databaseProps);

      expect(messageOf(await poll(principal))).toMatch(/^not-found:/);
      expect(headerQuerySpy).toHaveBeenCalledTimes(2);

      expect(
        messageOf(
          await poll(principal, {
            sessionId: GONE,
            rumApplicationId: applicationBId.toString(),
          }),
        ),
      ).toMatch(/^not-found:/);
      expect(headerQuerySpy).toHaveBeenCalledTimes(4);

      expect(messageOf(await poll(principal, { sessionId: GONE }))).toMatch(
        /^not-found:/,
      );
      expect(headerQuerySpy).toHaveBeenCalledTimes(6);
    });

    test("a miss in one project answers nothing in another", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();
      mockProps(principal.databaseProps);

      expect(messageOf(await poll(principal))).toMatch(/^not-found:/);

      const otherProjectId: ObjectID = ObjectID.generate();
      const otherOwner: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: otherProjectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });
      mockProps(otherOwner.databaseProps);

      expect(messageOf(await poll(otherOwner))).toMatch(/^not-found:/);
      expect(headerQuerySpy).toHaveBeenCalledTimes(4);

      const projectsRead: Array<unknown> = headerQuerySpy.mock.calls.map(
        (call: Array<unknown>): unknown => {
          return Object.values((call[0] as Statement).query_params);
        },
      );
      expect(JSON.stringify(projectsRead[2])).toContain(
        otherProjectId.toString(),
      );
    });

    test("the chunk and viewer reads of a stale tab are answered from the miss too", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = ownerPrincipal();
      mockProps(principal.databaseProps);

      expect(messageOf(await poll(principal))).toMatch(/^not-found:/);
      expect(headerQuerySpy).toHaveBeenCalledTimes(2);

      const chunks: CallResult = await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: GONE,
          tabId: "tab-1",
          chunkIndexes: [0],
          rumApplicationId: applicationAId.toString(),
        },
      });

      const views: CallResult = await callRoute({
        uri: VIEWS_ROUTE,
        request: principal.request,
        body: {
          sessionId: GONE,
          rumApplicationId: applicationAId.toString(),
        },
      });

      expect(messageOf(chunks)).toMatch(/^not-found:/);
      expect(messageOf(views)).toMatch(/^not-found:/);
      expect(headerQuerySpy).toHaveBeenCalledTimes(2);
      expect(chunkQuerySpy).not.toHaveBeenCalled();
    });
  });

  describe("chunks", () => {
    function payloadPrincipal(): {
      request: JSONObject;
      databaseProps: DatabaseCommonInteractionProps;
    } {
      return buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.TelemetryAdmin],
      });
    }

    test(`rejects more than ${MAX_SESSION_REPLAY_CHUNKS_PER_READ} chunks without touching ClickHouse`, async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      const tooManyIndexes: Array<number> = Array.from(
        { length: MAX_SESSION_REPLAY_CHUNKS_PER_READ + 1 },
        (_unused: unknown, index: number): number => {
          return index;
        },
      );

      const result: CallResult = await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: tooManyIndexes,
        },
      });

      expect(result.deniedWith).toBeInstanceOf(BadDataException);
      expect(result.deniedWith?.message).toContain(
        `${MAX_SESSION_REPLAY_CHUNKS_PER_READ}`,
      );
      expect(chunkQuerySpy).not.toHaveBeenCalled();
      // The cap is checked before the session is even resolved.
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    /*
     * The cap has to bound the bytes this endpoint actually returns.
     * `payloadBytes` is the POST-GZIP wire size the recorder uploaded,
     * while the `payload` column holds the DECOMPRESSED JSON that is
     * served. Measuring the former let 8 chunks that pass a 8 MiB check
     * decompress into tens of megabytes of response. It is measured in
     * the SAME statement that ships the bytes, so the column is
     * decompressed once per page rather than once for a pre-check and
     * again for the read.
     */
    test("measures the stored (decompressed) size in the one statement that ships the bytes", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          { chunkIndex: 0, servedPayload: "[1]", isServed: 1 },
        ]) as never,
      );

      await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: [0],
        },
      });

      expect(chunkQuerySpy).toHaveBeenCalledTimes(1);

      const statement: Statement = chunkQuerySpy.mock.calls[0]![0] as Statement;

      expect(statement.query).toContain("length(payload)");
      expect(statement.query).not.toContain("toFloat64(payloadBytes)");
    });

    /*
     * A page that does not fit is answered with the prefix that does -
     * never with a refusal. The old 400 ("Request fewer chunks") was
     * reachable by the player's own page plan, because it plans against
     * the wire size the manifest exposes while the cap is on decompressed
     * bytes, and the player had no recovery for it.
     */
    test("serves the prefix of whole chunks that fits, names the rest, and never refuses", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      const fatPayload: string = "a".repeat(5 * 1024 * 1024);

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          { chunkIndex: 0, servedPayload: fatPayload, isServed: 1 },
          { chunkIndex: 1, servedPayload: fatPayload, isServed: 1 },
          { chunkIndex: 2, servedPayload: "", isServed: 0 },
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: [0, 1, 2],
        },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.deniedWith).toBeUndefined();

      const buffer: Buffer = result.sentBuffer as unknown as Buffer;
      expect(buffer.readUInt32LE(0)).toBe(0);
      expect(buffer.readUInt32LE(4)).toBe(fatPayload.length);
      expect(buffer.length).toBe(8 + fatPayload.length);
      expect(result.headers["X-OneUptime-Replay-Omitted-Chunks"]).toBe("1,2");
    });

    /*
     * A full snapshot between (cap - 8 bytes) and the cap - or one that
     * re-serialised slightly larger than the ingest inflate cap - used
     * to fail EVERY fetch, so playback of that tab dead-ended at it. A
     * lone chunk is bounded by the ingest cap already.
     */
    test("a single chunk at or over the read cap is still served", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      const edgePayload: string = "a".repeat(8 * 1024 * 1024);

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          { chunkIndex: 0, servedPayload: edgePayload, isServed: 1 },
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: [0],
        },
      });

      expect(result.thrownToNext).toBeUndefined();
      const buffer: Buffer = result.sentBuffer as unknown as Buffer;
      expect(buffer.length).toBe(8 + edgePayload.length);
      expect(
        result.headers["X-OneUptime-Replay-Omitted-Chunks"],
      ).toBeUndefined();
    });

    /*
     * A 480-chunk session is 60 chunk pages. Each used to re-run the
     * header GROUP BY and re-load the application's labels; now the
     * chunk route serves both from a 30s cache the manifest refreshes.
     * The label DECISION is still made per request against the caller's
     * permissions.
     */
    test("consecutive chunk pages reuse the resolved header and application", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          { chunkIndex: 0, servedPayload: "[1]", isServed: 1 },
        ]) as never,
      );

      for (const chunkIndex of [0, 1, 2]) {
        await callRoute({
          uri: CHUNKS_ROUTE,
          request: principal.request,
          body: {
            sessionId: "session-1",
            tabId: "tab-1",
            chunkIndexes: [chunkIndex],
          },
        });
      }

      expect(chunkQuerySpy).toHaveBeenCalledTimes(3);
      expect(headerQuerySpy).toHaveBeenCalledTimes(1);
      expect(findOneBySpy).toHaveBeenCalledTimes(1);

      /*
       * A revoked grant takes effect on the very next page: the cached
       * data is re-checked against the caller's current permissions.
       */
      const viewer: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelBId],
      });

      mockProps(viewer.databaseProps);

      const refused: CallResult = await callRoute({
        uri: CHUNKS_ROUTE,
        request: viewer.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: [3],
        },
      });

      expect(refused.thrownToNext).toBeInstanceOf(NotAuthorizedException);
      expect(chunkQuerySpy).toHaveBeenCalledTimes(3);
    });

    test("returns length-prefixed binary frames and de-duplicates by version", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          { chunkIndex: 0, servedPayload: "[1]", isServed: 1 },
          { chunkIndex: 1, servedPayload: "[22]", isServed: 1 },
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: [0, 1],
        },
      });

      const buffer: Buffer = result.sentBuffer as unknown as Buffer;
      expect(buffer).toBeDefined();

      expect(buffer.readUInt32LE(0)).toBe(0);
      expect(buffer.readUInt32LE(4)).toBe(3);
      expect(buffer.subarray(8, 11).toString("utf8")).toBe("[1]");
      expect(buffer.readUInt32LE(11)).toBe(1);
      expect(buffer.readUInt32LE(15)).toBe(4);
      expect(buffer.subarray(19, 23).toString("utf8")).toBe("[22]");

      expect(result.headers["Content-Type"]).toBe("application/octet-stream");
      // A recording is personal data - it must never enter a shared cache.
      expect(result.headers["Cache-Control"]).toBe("no-store");

      const payloadStatement: Statement = chunkQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(payloadStatement.query).toContain(
        "ORDER BY chunkIndex ASC, version DESC LIMIT 1 BY chunkIndex",
      );
    });

    /*
     * The payload column is stored decompressed and the body is
     * application/octet-stream, which nginx's gzip_types does not cover,
     * so the route must compress on the wire itself or a page ships as
     * 1-8 MB of raw JSON. The browser's fetch() inflates transparently,
     * so the decoded bytes must be the very same frames.
     */
    test("gzips the frames when the caller accepts gzip", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      const payload: string = "[" + "1,".repeat(600) + "1]";

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          { chunkIndex: 0, servedPayload: payload, isServed: 1 },
          { chunkIndex: 1, servedPayload: "[22]", isServed: 1 },
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: [0, 1],
        },
        headers: { "accept-encoding": "gzip, deflate, br" },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.deniedWith).toBeUndefined();

      const sent: Buffer = result.sentBuffer as unknown as Buffer;
      expect(sent).toBeDefined();

      expect(result.headers["Content-Encoding"]).toBe("gzip");
      expect(result.headers["Vary"]).toBe("Accept-Encoding");
      expect(result.headers["Content-Type"]).toBe("application/octet-stream");
      expect(result.headers["Cache-Control"]).toBe("no-store");
      // Content-Length describes the bytes actually sent, not the frames.
      expect(result.headers["Content-Length"]).toBe(String(sent.length));
      expect(sent.length).toBeLessThan(8 + payload.length);

      const decoded: Buffer = zlib.gunzipSync(sent);
      expect(decoded.length).toBe(8 + payload.length + 8 + 4);
      expect(decoded.readUInt32LE(0)).toBe(0);
      expect(decoded.readUInt32LE(4)).toBe(payload.length);
      expect(decoded.subarray(8, 8 + payload.length).toString("utf8")).toBe(
        payload,
      );
      expect(decoded.readUInt32LE(8 + payload.length)).toBe(1);
      expect(decoded.readUInt32LE(12 + payload.length)).toBe(4);
      expect(decoded.subarray(16 + payload.length).toString("utf8")).toBe(
        "[22]",
      );
    });

    test("honours a positive q-value and the x-gzip alias", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      const payload: string = "[" + "1,".repeat(600) + "1]";

      for (const acceptEncoding of [
        "deflate;q=1.0, gzip;q=0.5",
        "X-GZIP",
        " br , gzip ; q=0.1 ",
      ]) {
        chunkQuerySpy.mockResolvedValue(
          fakeResultSet([
            { chunkIndex: 0, servedPayload: payload, isServed: 1 },
          ]) as never,
        );

        const result: CallResult = await callRoute({
          uri: CHUNKS_ROUTE,
          request: principal.request,
          body: {
            sessionId: "session-1",
            tabId: "tab-1",
            chunkIndexes: [0],
          },
          headers: { "accept-encoding": acceptEncoding },
        });

        expect(result.thrownToNext).toBeUndefined();
        expect(result.headers["Content-Encoding"]).toBe("gzip");

        const decoded: Buffer = zlib.gunzipSync(
          result.sentBuffer as unknown as Buffer,
        );
        expect(decoded.readUInt32LE(4)).toBe(payload.length);
      }
    });

    test("sends identity frames when Accept-Encoding is absent", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      const payload: string = "[" + "1,".repeat(600) + "1]";

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          { chunkIndex: 0, servedPayload: payload, isServed: 1 },
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: [0],
        },
      });

      const sent: Buffer = result.sentBuffer as unknown as Buffer;

      expect(result.headers["Content-Encoding"]).toBeUndefined();
      // The answer still depends on the request header, so Vary is set.
      expect(result.headers["Vary"]).toBe("Accept-Encoding");
      expect(result.headers["Content-Length"]).toBe(String(8 + payload.length));
      expect(sent.length).toBe(8 + payload.length);
      expect(sent.readUInt32LE(0)).toBe(0);
      expect(sent.readUInt32LE(4)).toBe(payload.length);
    });

    test("sends identity frames when only br and deflate are accepted", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      const payload: string = "[" + "1,".repeat(600) + "1]";

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          { chunkIndex: 0, servedPayload: payload, isServed: 1 },
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: [0],
        },
        headers: { "accept-encoding": "br, deflate" },
      });

      const sent: Buffer = result.sentBuffer as unknown as Buffer;

      expect(result.headers["Content-Encoding"]).toBeUndefined();
      expect(result.headers["Vary"]).toBe("Accept-Encoding");
      expect(sent.length).toBe(8 + payload.length);
      expect(sent.readUInt32LE(4)).toBe(payload.length);
    });

    test("gzip;q=0 is an explicit refusal of gzip", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      const payload: string = "[" + "1,".repeat(600) + "1]";

      for (const acceptEncoding of ["gzip;q=0", "gzip;q=0.0, identity"]) {
        chunkQuerySpy.mockResolvedValue(
          fakeResultSet([
            { chunkIndex: 0, servedPayload: payload, isServed: 1 },
          ]) as never,
        );

        const result: CallResult = await callRoute({
          uri: CHUNKS_ROUTE,
          request: principal.request,
          body: {
            sessionId: "session-1",
            tabId: "tab-1",
            chunkIndexes: [0],
          },
          headers: { "accept-encoding": acceptEncoding },
        });

        const sent: Buffer = result.sentBuffer as unknown as Buffer;

        expect(result.headers["Content-Encoding"]).toBeUndefined();
        expect(sent.length).toBe(8 + payload.length);
        expect(sent.readUInt32LE(4)).toBe(payload.length);
      }
    });

    /* Mirrors nginx's gzip_min_length: a tiny page gains nothing. */
    test("does not gzip a page below the minimum size even when gzip is accepted", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          { chunkIndex: 0, servedPayload: "[1]", isServed: 1 },
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: [0],
        },
        headers: { "accept-encoding": "gzip, deflate, br" },
      });

      const sent: Buffer = result.sentBuffer as unknown as Buffer;

      expect(result.headers["Content-Encoding"]).toBeUndefined();
      expect(result.headers["Vary"]).toBe("Accept-Encoding");
      expect(result.headers["Content-Length"]).toBe("11");
      expect(sent.length).toBe(11);
      expect(sent.readUInt32LE(0)).toBe(0);
      expect(sent.readUInt32LE(4)).toBe(3);
      expect(sent.subarray(8, 11).toString("utf8")).toBe("[1]");
    });

    /*
     * The read cap bounds what the player must hold decoded in memory,
     * so it and the omitted list are judged on the uncompressed frames:
     * two 5 MiB chunks of one repeated byte gzip to a few KB, yet only
     * the first may be served.
     */
    test("judges the read cap and the omitted-chunks header on the uncompressed frames when compressing", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      const fatPayload: string = "a".repeat(5 * 1024 * 1024);

      chunkQuerySpy.mockResolvedValue(
        fakeResultSet([
          { chunkIndex: 0, servedPayload: fatPayload, isServed: 1 },
          { chunkIndex: 1, servedPayload: fatPayload, isServed: 1 },
          { chunkIndex: 2, servedPayload: "", isServed: 0 },
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: [0, 1, 2],
        },
        headers: { "accept-encoding": "gzip, deflate, br" },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.deniedWith).toBeUndefined();

      const sent: Buffer = result.sentBuffer as unknown as Buffer;

      expect(result.headers["Content-Encoding"]).toBe("gzip");
      expect(result.headers["Content-Length"]).toBe(String(sent.length));
      expect(sent.length).toBeLessThan(fatPayload.length);
      expect(result.headers["X-OneUptime-Replay-Omitted-Chunks"]).toBe("1,2");
      expect(result.headers["Cache-Control"]).toBe("no-store");

      const decoded: Buffer = zlib.gunzipSync(sent);
      expect(decoded.readUInt32LE(0)).toBe(0);
      expect(decoded.readUInt32LE(4)).toBe(fatPayload.length);
      expect(decoded.length).toBe(8 + fatPayload.length);
    });

    test("rejects a non-integer chunk index", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = payloadPrincipal();

      mockProps(principal.databaseProps);

      const result: CallResult = await callRoute({
        uri: CHUNKS_ROUTE,
        request: principal.request,
        body: {
          sessionId: "session-1",
          tabId: "tab-1",
          chunkIndexes: [0, "1; DROP TABLE"],
        },
      });

      expect(result.deniedWith).toBeInstanceOf(BadDataException);
      expect(chunkQuerySpy).not.toHaveBeenCalled();
    });
  });

  describe("heartbeat", () => {
    test("floors seconds watched to the 15s cadence and scopes the row to the tenant", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const viewId: ObjectID = ObjectID.generate();
      mockOwnView({ viewId: viewId, rumApplicationId: applicationAId });

      await callRoute({
        uri: HEARTBEAT_ROUTE,
        request: principal.request,
        body: { viewId: viewId.toString(), secondsWatched: 44 },
      });

      expect(recordSecondsWatchedSpy).toHaveBeenCalledTimes(1);
      const args: JSONObject = recordSecondsWatchedSpy.mock
        .calls[0]![0] as JSONObject;
      expect(args["secondsWatched"]).toBe(30);
      expect((args["projectId"] as ObjectID).toString()).toBe(
        projectId.toString(),
      );
      expect((args["viewId"] as ObjectID).toString()).toBe(viewId.toString());
    });

    test("a Viewer cannot reach the heartbeat route at all", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.Viewer],
      });

      mockProps(principal.databaseProps);

      const result: CallResult = await callRoute({
        uri: HEARTBEAT_ROUTE,
        request: principal.request,
        body: { viewId: ObjectID.generate().toString(), secondsWatched: 30 },
      });

      expect(result.deniedWith).toBeInstanceOf(NotAuthorizedException);
      expect(recordSecondsWatchedSpy).not.toHaveBeenCalled();
    });

    /*
     * secondsWatched is a privacy control shown on the player, not a
     * counter. A payload-permitted principal must not be able to inflate
     * a colleague's audit row - the row is looked up as the caller's own,
     * so somebody else's viewId matches nothing.
     */
    test("a viewId belonging to another user is refused and never written", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const someoneElsesViewId: ObjectID = ObjectID.generate();

      /*
       * The service is asked for a row owned by the caller; the row in
       * the table belongs to somebody else, so nothing comes back.
       */
      viewFindOneBySpy.mockResolvedValue(null);

      const result: CallResult = await callRoute({
        uri: HEARTBEAT_ROUTE,
        request: principal.request,
        body: {
          viewId: someoneElsesViewId.toString(),
          secondsWatched: 600,
        },
      });

      expect(result.deniedWith).toBeInstanceOf(NotAuthorizedException);
      expect(recordSecondsWatchedSpy).not.toHaveBeenCalled();

      /* The ownership predicate is the thing being pinned. */
      const lookupArgs: JSONObject = viewFindOneBySpy.mock
        .calls[0]![0] as JSONObject;
      const query: JSONObject = lookupArgs["query"] as JSONObject;
      expect((query["viewedByUserId"] as ObjectID).toString()).toBe(
        userId.toString(),
      );
      expect((query["projectId"] as ObjectID).toString()).toBe(
        projectId.toString(),
      );
    });

    test("a caller outside the view's application label scope cannot advance it", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
        labelIds: [labelAId],
      });

      mockProps(principal.databaseProps);
      /* The view points at application B, which carries a foreign label. */
      mockApplication({ id: applicationBId, labelIds: [labelBId] });

      const viewId: ObjectID = ObjectID.generate();
      mockOwnView({ viewId: viewId, rumApplicationId: applicationBId });

      const result: CallResult = await callRoute({
        uri: HEARTBEAT_ROUTE,
        request: principal.request,
        body: { viewId: viewId.toString(), secondsWatched: 30 },
      });

      expect(result.thrownToNext).toBeInstanceOf(NotAuthorizedException);
      expect(recordSecondsWatchedSpy).not.toHaveBeenCalled();
    });

    test("a malformed viewId is a bad request, not a database error", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);

      const result: CallResult = await callRoute({
        uri: HEARTBEAT_ROUTE,
        request: principal.request,
        body: { viewId: "nope", secondsWatched: 30 },
      });

      expect(result.thrownToNext).toBeInstanceOf(BadDataException);
      expect(viewFindOneBySpy).not.toHaveBeenCalled();
      expect(recordSecondsWatchedSpy).not.toHaveBeenCalled();
    });

    /*
     * secondsWatched is time WATCHED, cumulative and monotonic. The one
     * ownership lookup also carries the row's current figure, so the
     * service is told what it already holds and a heartbeat that does not
     * advance costs no write; the response echoes the figure on record.
     */
    test("hands the service the row's current figure and never reports a lower one", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [] });

      const viewId: ObjectID = ObjectID.generate();
      const view: RumSessionReplayView = new RumSessionReplayView();
      view.id = viewId;
      view.projectId = projectId;
      view.rumApplicationId = applicationAId;
      view.viewedByUserId = userId;
      view.secondsWatched = 90;
      viewFindOneBySpy.mockResolvedValue(view);

      const result: CallResult = await callRoute({
        uri: HEARTBEAT_ROUTE,
        request: principal.request,
        body: { viewId: viewId.toString(), secondsWatched: 44 },
      });

      const args: JSONObject = recordSecondsWatchedSpy.mock
        .calls[0]![0] as JSONObject;
      expect(args["secondsWatched"]).toBe(30);
      expect(args["currentSecondsWatched"]).toBe(90);
      expect((result.jsonBody as JSONObject)["secondsWatched"]).toBe(90);

      /* The lookup selects the figure so no second read is needed. */
      const lookupArgs: JSONObject = viewFindOneBySpy.mock
        .calls[0]![0] as JSONObject;
      expect((lookupArgs["select"] as JSONObject)["secondsWatched"]).toBe(true);
    });
  });

  describe("views", () => {
    test("lists who watched, pinned to the authorized application, for a payload-permitted caller", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplayPayload],
      });

      mockProps(principal.databaseProps);
      mockSessionHeader(applicationAId);
      mockApplication({ id: applicationAId, labelIds: [] });

      const view: RumSessionReplayView = new RumSessionReplayView();
      view.id = ObjectID.generate();
      view.viewedAt = new Date("2026-08-01T10:00:00.000Z");
      view.secondsWatched = 45;
      view.accessReason = "incident triage";
      view.viewedByUserId = userId;

      const getViewsSpy: jest.SpyInstance = jest
        .spyOn(RumSessionReplayViewService, "getViewsForSession")
        .mockResolvedValue([view]);

      const result: CallResult = await callRoute({
        uri: VIEWS_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      const args: JSONObject = getViewsSpy.mock.calls[0]![0] as JSONObject;
      expect((args["rumApplicationId"] as ObjectID).toString()).toBe(
        applicationAId.toString(),
      );
      expect(args["sessionId"]).toBe("session-1");

      const views: Array<JSONObject> = (result.jsonBody as JSONObject)[
        "views"
      ] as unknown as Array<JSONObject>;
      expect(views).toHaveLength(1);
      expect(views[0]!["secondsWatched"]).toBe(45);
      expect(views[0]!["accessReason"]).toBe("incident triage");
      expect(views[0]!["viewedAt"]).toBe("2026-08-01T10:00:00.000Z");
      expect(views[0]!["viewedByUserId"]).toBe(userId.toString());
      /* Listing who watched is not itself a view. */
      expect(recordViewSpy).not.toHaveBeenCalled();
    });

    test("a caller with only the list permission cannot see who watched", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplay],
      });

      mockProps(principal.databaseProps);

      const result: CallResult = await callRoute({
        uri: VIEWS_ROUTE,
        request: principal.request,
        body: { sessionId: "session-1" },
      });

      expect(result.deniedWith).toBeInstanceOf(NotAuthorizedException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });
  });

  describe("for-exception", () => {
    /*
     * The occurrences of the exceptions merged into one count on it
     * (TelemetryExceptionMerge), so a session that threw one of them threw
     * it: the route looks up the exception the fingerprint is the own of,
     * and what was merged into it (TelemetryExceptionService
     * .getGroupFingerprintsOfFingerprint), and asks for any of the group's.
     */
    describe("an exception others were merged into", () => {
      const survivorId: string = "30000000-0000-4000-8000-000000000001";
      let lookups: Array<{ sql: string; params: Array<unknown> }>;

      function mergedInto(data: {
        survivor: Array<string>;
        merged: Array<string>;
      }): void {
        jest.spyOn(TelemetryExceptionService, "getRepository").mockReturnValue({
          manager: {
            query: async (sql: string, params: Array<unknown>) => {
              lookups.push({ sql, params });

              if (sql.includes("ROW_NUMBER()")) {
                return data.merged.map((fingerprint: string) => {
                  return { survivorId, fingerprint };
                });
              }

              return data.survivor.map((id: string) => {
                return { id };
              });
            },
          },
        } as never);
      }

      beforeEach(() => {
        lookups = [];
        TelemetryExceptionService.clearGroupFingerprints();
      });

      afterEach(() => {
        TelemetryExceptionService.clearGroupFingerprints();
      });

      function owner(): {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } {
        return buildPrincipal({
          projectId: projectId,
          userId: userId,
          permissions: [Permission.ProjectOwner],
        });
      }

      test("the sessions that threw an exception merged into it are its sessions too", async () => {
        const principal: {
          request: JSONObject;
          databaseProps: DatabaseCommonInteractionProps;
        } = owner();
        mockProps(principal.databaseProps);
        mergedInto({ survivor: [survivorId], merged: ["fp-merged"] });
        exceptionQuerySpy.mockResolvedValue(
          fakeResultSet([{ sessionId: "threw-the-merged-one" }]) as never,
        );

        const result: CallResult = await callRoute({
          uri: FOR_EXCEPTION_ROUTE,
          request: principal.request,
          body: {
            fingerprint: "fp-1",
            primaryEntityId: applicationAId.toString(),
            primaryEntityType: ServiceType.RealUserMonitor,
          },
        });

        expect(result.thrownToNext).toBeUndefined();

        // The exception of the fingerprint, in the caller's project and service.
        expect(lookups[0]!.params).toEqual([
          projectId.toString(),
          "fp-1",
          20,
          applicationAId.toString(),
        ]);
        expect(lookups[0]!.sql).toContain(
          `"mergedIntoTelemetryExceptionId" IS NULL`,
        );
        // Then what was merged into it.
        expect(lookups[1]!.params).toEqual([
          projectId.toString(),
          [survivorId],
          100,
          10000,
        ]);

        const instances: Statement = exceptionQuerySpy.mock
          .calls[0]![0] as Statement;
        expect(instances.query).toContain("AND fingerprint IN (");
        expect(Object.values(instances.query_params)).toContainEqual([
          "fp-1",
          "fp-merged",
        ]);

        const headers: Statement = headerQuerySpy.mock
          .calls[0]![0] as Statement;
        expect(headers.query).toMatch(
          /hasAny\(exceptionFingerprints, \{p\d+:Array\(String\)\}\)/,
        );
        expect(headers.query).toMatch(
          /hasAny\(aggExceptionFingerprints, \{p\d+:Array\(String\)\}\)/,
        );
        expect(Object.values(headers.query_params)).toContainEqual([
          "threw-the-merged-one",
        ]);
      });

      test("the project looked in is the caller's, whatever the body says", async () => {
        const principal: {
          request: JSONObject;
          databaseProps: DatabaseCommonInteractionProps;
        } = owner();
        mockProps(principal.databaseProps);
        mergedInto({ survivor: [], merged: [] });

        await callRoute({
          uri: FOR_EXCEPTION_ROUTE,
          request: principal.request,
          body: {
            fingerprint: "fp-1",
            projectId: ObjectID.generate().toString(),
          },
        });

        expect(lookups).toHaveLength(1);
        expect(lookups[0]!.params).toEqual([projectId.toString(), "fp-1", 20]);
      });

      test("nothing merged into it, or a lookup that fails: the fingerprint alone, as before any merge", async () => {
        for (const failing of [false, true]) {
          jest.clearAllMocks();
          lookups = [];
          TelemetryExceptionService.clearGroupFingerprints();
          const principal: {
            request: JSONObject;
            databaseProps: DatabaseCommonInteractionProps;
          } = owner();
          mockProps(principal.databaseProps);

          if (failing) {
            jest
              .spyOn(TelemetryExceptionService, "getRepository")
              .mockImplementation(() => {
                throw new Error("Postgres is down");
              });
          } else {
            mergedInto({ survivor: [survivorId], merged: [] });
          }

          const result: CallResult = await callRoute({
            uri: FOR_EXCEPTION_ROUTE,
            request: principal.request,
            body: { fingerprint: "fp-1" },
          });

          expect(result.thrownToNext).toBeUndefined();

          const headers: Statement = headerQuerySpy.mock
            .calls[0]![0] as Statement;
          expect(headers.query).toMatch(
            /hasAny\(exceptionFingerprints, \[\{p\d+:String\}\]\)/,
          );
          expect(headers.query).not.toContain("Array(String)}) OR");
          expect(Object.values(headers.query_params)).toContain("fp-1");
        }
      });
    });

    test("filters to the applications a label-scoped caller can reach", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplay],
        labelIds: [labelAId],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });

      await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: { fingerprint: "fp-1" },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;

      expect(statement.query).toContain("hasAny(exceptionFingerprints,");
      expect(statement.query).toContain("rumApplicationId IN (");
      expect(Object.values(statement.query_params)).toContainEqual([
        applicationAId.toString(),
      ]);
    });

    test("a label-scoped caller that reaches no application gets no rows and issues no query", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplay],
        labelIds: [labelAId],
      });

      mockProps(principal.databaseProps);
      findBySpy.mockResolvedValue([]);

      const result: CallResult = await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: { fingerprint: "fp-1" },
      });

      expect(headerQuerySpy).not.toHaveBeenCalled();
      expect(result.jsonBody?.["sessions"]).toEqual([]);
    });

    test("an unscoped caller queries the whole project without an application filter", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);

      await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: { fingerprint: "fp-1" },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;

      expect(statement.query).not.toContain("rumApplicationId IN (");
      expect(findBySpy).not.toHaveBeenCalled();
    });

    test("validates entity scope and refuses a type without an id", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);

      const bad: CallResult = await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: {
          fingerprint: "fp-1",
          primaryEntityId: "not-an-id",
          primaryEntityType: ServiceType.RealUserMonitor,
        },
      });

      expect(bad.thrownToNext).toBeInstanceOf(BadDataException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
      expect(exceptionQuerySpy).not.toHaveBeenCalled();

      for (const body of [
        {
          fingerprint: "fp-1",
          primaryEntityType: ServiceType.RealUserMonitor,
        },
        {
          fingerprint: "fp-1",
          primaryEntityId: applicationAId.toString(),
          primaryEntityType: "not-a-service-type",
        },
      ]) {
        jest.clearAllMocks();
        mockProps(principal.databaseProps);

        const result: CallResult = await callRoute({
          uri: FOR_EXCEPTION_ROUTE,
          request: principal.request,
          body: body,
        });

        expect(result.thrownToNext).toBeInstanceOf(BadDataException);
        expect(headerQuerySpy).not.toHaveBeenCalled();
        expect(exceptionQuerySpy).not.toHaveBeenCalled();
      }
    });

    test("accepts a legacy id-only scope in conservative scoped-unknown mode", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      exceptionQuerySpy.mockResolvedValue(
        fakeResultSet([{ sessionId: "legacy-session" }]) as never,
      );
      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          {
            sessionId: "legacy-session",
            applicationId: applicationAId.toString(),
            matchedApplicationCount: 2,
          },
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: {
          fingerprint: "fp-1",
          primaryEntityId: applicationAId.toString(),
        },
      });

      expect(result.thrownToNext).toBeUndefined();

      const instanceStatement: Statement = exceptionQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(instanceStatement.query).toContain("AND primaryEntityId = ");
      expect(instanceStatement.query).not.toContain("primaryEntityType");
      expect(Object.values(instanceStatement.query_params)).toContain(
        applicationAId.toString(),
      );

      const headerStatement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(headerStatement.query).toContain(
        "count() OVER (PARTITION BY sessionId) AS matchedApplicationCount",
      );
      expect(headerStatement.query).toContain(
        "QUALIFY matchedApplicationCount = 1",
      );
      expect(headerStatement.query).not.toContain(
        "hasAny(exceptionFingerprints",
      );
      expect(result.jsonBody?.["sessions"]).toEqual([]);
    });

    test("an id-only scope with no instance proof performs no header lookup", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);

      const result: CallResult = await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: {
          fingerprint: "fp-1",
          primaryEntityId: applicationAId.toString(),
        },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.jsonBody?.["sessions"]).toEqual([]);
      expect(exceptionQuerySpy).toHaveBeenCalledTimes(1);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });

    test("applies both parts of a RUM exception's primary-entity scope", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);

      await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: {
          fingerprint: "fp-1",
          primaryEntityId: applicationAId.toString(),
          primaryEntityType: ServiceType.RealUserMonitor,
        },
      });

      const instanceStatement: Statement = exceptionQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(instanceStatement.query).toContain("AND primaryEntityId = ");
      // Written so idx_service_type can skip (#12641).
      expect(instanceStatement.query).toContain(
        "AND assumeNotNull(primaryEntityType) = ",
      );
      expect(Object.values(instanceStatement.query_params)).toContain(
        applicationAId.toString(),
      );
      expect(Object.values(instanceStatement.query_params)).toContain(
        ServiceType.RealUserMonitor,
      );

      const headerStatement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(headerStatement.query).toContain("rumApplicationId = ");
      expect(Object.values(headerStatement.query_params)).toContain(
        applicationAId.toString(),
      );
    });

    test("projects the frustration counters and masking mode the replay card renders", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);

      headerQuerySpy.mockResolvedValue(
        fakeResultSet([
          {
            sessionId: "session-9",
            applicationId: applicationAId.toString(),
            aggStartTime: "2026-07-30 10:00:00.000",
            aggEndTime: "2026-07-30 10:01:00.000",
            aggDurationMs: 60000,
            aggHasError: 1,
            aggErrorCount: 2,
            aggRageClickCount: 3,
            aggDeadClickCount: 4,
            aggErrorClickCount: 6,
            aggRefreshRageCount: 5,
            aggMaskingMode: "MaskAllText",
            aggTriggerReason: "error",
            aggEntryUrl: "https://shop.example.com/checkout",
            aggBrowserName: "Chrome",
            aggOsName: "macOS",
            aggDeviceType: "desktop",
            aggIsFinalized: 1,
          },
        ]) as never,
      );

      const result: CallResult = await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: { fingerprint: "fp-1" },
      });

      /*
       * The card's signals line ("3 rage clicks before the error") and its
       * up-front masking disclosure are fed exclusively by these aliases.
       * The client parses a missing key to 0/"", so dropping one from the
       * SELECT silently degrades the card — it must fail here instead.
       */
      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;

      for (const alias of [
        "aggRageClickCount",
        "aggDeadClickCount",
        "aggErrorClickCount",
        "aggRefreshRageCount",
        "aggMaskingMode",
      ]) {
        expect(statement.query).toContain(alias);
      }

      const sessions: Array<JSONObject> = result.jsonBody?.[
        "sessions"
      ] as unknown as Array<JSONObject>;

      expect(sessions).toHaveLength(1);
      expect(sessions[0]!["rumApplicationId"]).toBe(applicationAId.toString());
      expect(sessions[0]!["rageClickCount"]).toBe(3);
      expect(sessions[0]!["deadClickCount"]).toBe(4);
      expect(sessions[0]!["errorClickCount"]).toBe(6);
      expect(sessions[0]!["refreshRageCount"]).toBe(5);
      expect(sessions[0]!["maskingMode"]).toBe("MaskAllText");
    });

    /*
     * RumSession is partitioned by day. Without a window the lookup
     * scanned every partition the project ever wrote, on every exception
     * page load; a 30-day default covers every retention tier a recording
     * can still be played under.
     */
    test("applies a default window when the caller gives none", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);

      await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: { fingerprint: "fp-1" },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(statement.query).toContain("startTime >= ");
      expect(statement.query).toContain("startTime <= ");
    });

    test("derives the window from the error's own time when the caller sends it", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);

      const errorTimeUnixMs: number = Date.UTC(2026, 7, 5, 12, 0, 0);

      await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: { fingerprint: "fp-1", errorTimeUnixMs: errorTimeUnixMs },
      });

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      const bound: Array<unknown> = Object.values(statement.query_params);

      /*
       * The bound DateTime64 strings carry the window: the start sits one
       * maximum session length (plus padding) before the error.
       */
      const earliestStart: Date = new Date(
        errorTimeUnixMs - SESSION_REPLAY_MAX_SESSION_MS - 5 * 60 * 1000,
      );
      const boundStrings: Array<string> = bound.filter(
        (value: unknown): value is string => {
          return typeof value === "string";
        },
      );
      expect(
        boundStrings.some((value: string): boolean => {
          return value.startsWith(
            earliestStart.toISOString().substring(0, 19).replace("T", " "),
          );
        }),
      ).toBe(true);
    });

    /*
     * The header's fingerprint list is written by the finalizer, 10+
     * minutes after the session goes quiet - which is the whole incident
     * from the reporter's point of view. The exception instance table
     * knows the session id from the moment the error is ingested, so a
     * live session is found through it.
     */
    test("finds a live session through the exception instances before the finalizer has run", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      exceptionQuerySpy.mockResolvedValue(
        fakeResultSet([{ sessionId: "live-session" }]) as never,
      );

      await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: { fingerprint: "fp-1" },
      });

      const instanceStatement: Statement = exceptionQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(instanceStatement.query).toContain("fingerprint = ");
      expect(instanceStatement.query).toContain("sessionId != ''");

      const headerStatement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(headerStatement.query).toContain("OR sessionId IN (");
      expect(Object.values(headerStatement.query_params)).toContainEqual([
        "live-session",
      ]);
    });

    test("a pinned sessionId and a non-integer limit are handled before the query", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      exceptionQuerySpy.mockResolvedValue(
        fakeResultSet([{ sessionId: "s-9" }]) as never,
      );

      await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: { fingerprint: "fp-1", sessionId: "s-9" },
      });

      /*
       * The pin NARROWS the instance lookup rather than replacing it.
       * Returning the pinned id unchecked reduced the header statement to
       * `sessionId = X AND (hasAny(fingerprints, [f]) OR sessionId IN (X))`,
       * whose second arm is trivially true - so the card would claim any
       * accessible session had observed this exception.
       */
      const instanceStatement: Statement = exceptionQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(instanceStatement.query).toContain("fingerprint = ");
      expect(instanceStatement.query).toContain("AND sessionId = ");
      expect(Object.values(instanceStatement.query_params)).toContain("s-9");

      const statement: Statement = headerQuerySpy.mock
        .calls[0]![0] as Statement;
      expect(statement.query).toContain("AND sessionId = ");
      expect(Object.values(statement.query_params)).toContain("s-9");

      jest.clearAllMocks();
      mockProps(principal.databaseProps);

      const bad: CallResult = await callRoute({
        uri: FOR_EXCEPTION_ROUTE,
        request: principal.request,
        body: { fingerprint: "fp-1", limit: 2.5 },
      });

      expect(bad.thrownToNext).toBeInstanceOf(BadDataException);
      expect(headerQuerySpy).not.toHaveBeenCalled();
    });
  });

  describe("ingest-status", () => {
    function mockConfiguredApplication(): void {
      const application: RumApplication = new RumApplication();
      application.id = applicationAId;
      application.projectId = projectId;
      application.labels = [];
      application.appIdentifier = "checkout-web";
      application.isSessionReplayEnabled = true;
      application.sessionReplayAllowedOrigins = ["https://shop.example.com"];
      application.sessionReplaySamplePercentage = 25;
      application.sessionReplayMonthlyBudgetInGB = 2;

      findOneBySpy.mockResolvedValue(application);
      findBySpy.mockResolvedValue([application]);
    }

    function mockProject(isAllowed: boolean): void {
      const project: Project = new Project();
      project.id = projectId;
      project.isSessionReplayAllowed = isAllowed;

      jest.spyOn(ProjectService, "findOneBy").mockResolvedValue(project);
    }

    test("a label-scoped caller whose labels do not reach the application is refused before any disclosure", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ReadRumSessionReplay],
        labelIds: [labelBId],
      });

      mockProps(principal.databaseProps);
      mockApplication({ id: applicationAId, labelIds: [labelAId] });
      mockProject(true);

      const result: CallResult = await callRoute({
        uri: INGEST_STATUS_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect(result.thrownToNext).toBeInstanceOf(NotAuthorizedException);
      expect(result.jsonBody).toBeUndefined();
    });

    test("an application outside this tenant is refused identically to a missing one", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      findOneBySpy.mockResolvedValue(null);
      mockProject(true);

      const result: CallResult = await callRoute({
        uri: INGEST_STATUS_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect(result.thrownToNext).toBeInstanceOf(NotAuthorizedException);
      expect(result.jsonBody).toBeUndefined();
    });

    test("returns the switches, health timestamps and budget figures the panel renders", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      mockConfiguredApplication();
      mockProject(true);

      const result: CallResult = await callRoute({
        uri: INGEST_STATUS_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      const body: JSONObject = result.jsonBody as JSONObject;

      expect(body["isProjectAllowed"]).toBe(true);
      expect(body["isApplicationEnabled"]).toBe(true);
      expect(body["appIdentifier"]).toBe("checkout-web");
      expect(body["allowedOrigins"]).toEqual(["https://shop.example.com"]);
      expect(body["samplePercentage"]).toBe(25);
      expect(body["monthlyBudgetInGB"]).toBe(2);
      expect(body["lastChunkReceivedAt"]).toBeNull();
      expect(body["budgetExceededAt"]).toBeNull();
      /*
       * Jest runs without Redis, so the usage readers answer null —
       * "unknown", which the panel must render as unknown, never as 0.
       * The daily limit is config, not a counter, so it is always known.
       */
      expect(body["projectBytesUsedToday"]).toBeNull();
      expect(body["applicationBytesUsedThisMonth"]).toBeNull();
      expect(body["dailyByteLimit"]).toBeGreaterThan(0);
    });

    /*
     * The full RecordingHealthStatus. Every counter that could not be
     * read is null - the diagnosis renders "unknown" - and every
     * timestamp is ISO or null. Jest runs without Redis, so the refusal
     * and drop counters are the null case here; the activity summary is
     * ClickHouse and is mocked.
     */
    test("carries the policy, liveness stamps and activity summary, with unreadable counters as null", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);

      const application: RumApplication = new RumApplication();
      application.id = applicationAId;
      application.projectId = projectId;
      application.labels = [];
      application.appIdentifier = "checkout-web";
      application.isSessionReplayEnabled = true;
      application.sessionReplayAllowedOrigins = [];
      application.sessionReplaySamplePercentage = 100;
      application.sessionReplayRetentionInDays = 14;
      application.lastSeenAt = new Date("2026-08-05T09:14:00.000Z");
      (application as unknown as JSONObject)["sessionReplayConsentMode"] =
        "NotRequired";
      (application as unknown as JSONObject)["sessionReplayMaskingMode"] =
        "MaskAllText";
      findOneBySpy.mockResolvedValue(application);
      mockProject(true);

      headerQuerySpy
        .mockResolvedValueOnce(
          fakeResultSet([{ sessionCount: 143, unplayableCount: 3 }]) as never,
        )
        .mockResolvedValueOnce(
          fakeResultSet([
            { lastStartUnixMs: Date.UTC(2026, 7, 5, 9, 0) },
          ]) as never,
        );

      const result: CallResult = await callRoute({
        uri: INGEST_STATUS_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      const body: JSONObject = result.jsonBody as JSONObject;

      expect(body["consentMode"]).toBe("NotRequired");
      expect(body["maskingMode"]).toBe("MaskAllText");
      expect(body["retentionInDays"]).toBe(14);
      expect(body["lastConfigFetchAt"]).toBe("2026-08-05T09:14:00.000Z");
      expect(body["lastSessionStartedAt"]).toBe("2026-08-05T09:00:00.000Z");
      expect(body["sessionsLast24h"]).toBe(143);
      expect(body["playableSessionsLast24h"]).toBe(140);
      /* No recorder manifest reader registered, no Redis: unknown, not 0. */
      expect(body["publishedRecorderVersion"]).toBeNull();
      expect(body["refusalsLast24h"]).toBeNull();
      expect(body["dropsLast24h"]).toBeNull();
      /* The pre-existing fields are untouched. */
      expect(body["isProjectAllowed"]).toBe(true);
      expect(body["appIdentifier"]).toBe("checkout-web");
    });

    test("reports the published recorder version from the registered reader, and never-seen stamps as null", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      mockConfiguredApplication();
      mockProject(true);

      SessionReplayReadService.setPublishedRecorderVersionProvider(
        (): string | null => {
          return "3.1.0";
        },
      );

      /* The activity summary read fails: unknown, never zero. */
      headerQuerySpy.mockRejectedValue(
        new Error("clickhouse timeout") as never,
      );

      const result: CallResult = await callRoute({
        uri: INGEST_STATUS_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      const body: JSONObject = result.jsonBody as JSONObject;

      expect(body["publishedRecorderVersion"]).toBe("3.1.0");
      expect(body["lastConfigFetchAt"]).toBeNull();
      expect(body["lastSessionStartedAt"]).toBeNull();
      expect(body["sessionsLast24h"]).toBeNull();
      expect(body["playableSessionsLast24h"]).toBeNull();
      expect(body["retentionInDays"]).toBeNull();
      expect(body["recorderCapabilities"]).toBeNull();
    });

    /*
     * The health card and the installation test both point an operator at
     * "the capabilities of the newest recorder that reported" - the one
     * way to spot a stale cached artifact ("click labels: no") without
     * opening a recording, which writes an audit row. The route never sent
     * the field, so both surfaces said "not reported yet" for every
     * application forever, which reads as a bug rather than as
     * information.
     */
    test("reports the newest session's recorder capabilities, filtered to the known vocabulary", async () => {
      const principal: {
        request: JSONObject;
        databaseProps: DatabaseCommonInteractionProps;
      } = buildPrincipal({
        projectId: projectId,
        userId: userId,
        permissions: [Permission.ProjectOwner],
      });

      mockProps(principal.databaseProps);
      mockConfiguredApplication();
      mockProject(true);

      headerQuerySpy
        .mockResolvedValueOnce(
          fakeResultSet([{ sessionCount: 2, unplayableCount: 0 }]) as never,
        )
        .mockResolvedValueOnce(
          fakeResultSet([
            {
              lastStartUnixMs: Date.UTC(2026, 7, 5, 9, 0),
              aggAttributes: {
                "recorder.capabilities": "click-events,tags,made-up",
              },
            },
          ]) as never,
        );

      const result: CallResult = await callRoute({
        uri: INGEST_STATUS_ROUTE,
        request: principal.request,
        body: { rumApplicationId: applicationAId.toString() },
      });

      expect((result.jsonBody as JSONObject)["recorderCapabilities"]).toEqual([
        "click-events",
        "tags",
      ]);
    });
  });
});
