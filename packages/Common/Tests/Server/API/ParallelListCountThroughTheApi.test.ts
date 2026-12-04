import { mockRouter } from "./Helpers";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import { FindOperator } from "typeorm";

/*
 * A LIST AND ITS COUNT, READ AT ONCE, THROUGH THE API (#12193).
 *
 * A list of a private incident's, alert's or episode's parts - its
 * timeline, notes, owners, members - or of the logs that name one, or of a
 * person's own AI chats, is read by POST /<path>/get-list: a page of rows
 * and how many there are. Each service here narrows both reads alike, in
 * its read hook and in its countBy (ParallelListCountReadHooksGuard), so
 * BaseAPI reads the two at the same time. Each request runs as it does in
 * production - BaseAPI's handler, the service's own hooks, the server's
 * permission layer - and stops where SQL would be sent: a repository that
 * holds every read until the test answers it.
 *
 *   - the page and the count are both sent before either is answered;
 *   - each is narrowed by the service's hook once, on a query of its own:
 *     the count is held to exactly what the page is;
 *   - the list answers with the page and the count, as before.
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

jest.mock("../../../Server/Utils/Logger");

import BaseAPI from "../../../Server/API/BaseAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import AIAgentTaskPullRequestService from "../../../Server/Services/AIAgentTaskPullRequestService";
import AIConversationMessageService from "../../../Server/Services/AIConversationMessageService";
import AIConversationService from "../../../Server/Services/AIConversationService";
import AIRunEventService from "../../../Server/Services/AIRunEventService";
import AIRunService from "../../../Server/Services/AIRunService";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeInternalNoteService from "../../../Server/Services/AlertEpisodeInternalNoteService";
import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeOwnerTeamService from "../../../Server/Services/AlertEpisodeOwnerTeamService";
import AlertEpisodeOwnerUserService from "../../../Server/Services/AlertEpisodeOwnerUserService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertEpisodeStateTimelineService from "../../../Server/Services/AlertEpisodeStateTimelineService";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import AlertInternalNoteService from "../../../Server/Services/AlertInternalNoteService";
import AlertMeasurementValueService from "../../../Server/Services/AlertMeasurementValueService";
import AlertOwnerTeamService from "../../../Server/Services/AlertOwnerTeamService";
import AlertOwnerUserService from "../../../Server/Services/AlertOwnerUserService";
import AlertService from "../../../Server/Services/AlertService";
import AlertStateTimelineService from "../../../Server/Services/AlertStateTimelineService";
import AlertVideoCallService from "../../../Server/Services/AlertVideoCallService";
import AutoRemediationDecisionService from "../../../Server/Services/AutoRemediationDecisionService";
import AutoRemediationSuggestionService from "../../../Server/Services/AutoRemediationSuggestionService";
import CallLogService from "../../../Server/Services/CallLogService";
import DataAlertService from "../../../Server/Services/DataAlertService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import EmailLogService from "../../../Server/Services/EmailLogService";
import IncidentAlertService from "../../../Server/Services/IncidentAlertService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeInternalNoteService from "../../../Server/Services/IncidentEpisodeInternalNoteService";
import IncidentEpisodeMemberService from "../../../Server/Services/IncidentEpisodeMemberService";
import IncidentEpisodeOwnerTeamService from "../../../Server/Services/IncidentEpisodeOwnerTeamService";
import IncidentEpisodeOwnerUserService from "../../../Server/Services/IncidentEpisodeOwnerUserService";
import IncidentEpisodePublicNoteService from "../../../Server/Services/IncidentEpisodePublicNoteService";
import IncidentEpisodeRoleMemberService from "../../../Server/Services/IncidentEpisodeRoleMemberService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentEpisodeStateTimelineService from "../../../Server/Services/IncidentEpisodeStateTimelineService";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import IncidentInternalNoteService from "../../../Server/Services/IncidentInternalNoteService";
import IncidentMeasurementValueService from "../../../Server/Services/IncidentMeasurementValueService";
import IncidentMemberService from "../../../Server/Services/IncidentMemberService";
import IncidentOwnerTeamService from "../../../Server/Services/IncidentOwnerTeamService";
import IncidentOwnerUserService from "../../../Server/Services/IncidentOwnerUserService";
import IncidentPostmortemActionItemService from "../../../Server/Services/IncidentPostmortemActionItemService";
import IncidentPostmortemCommentService from "../../../Server/Services/IncidentPostmortemCommentService";
import IncidentPostmortemVersionService from "../../../Server/Services/IncidentPostmortemVersionService";
import IncidentPublicNoteService from "../../../Server/Services/IncidentPublicNoteService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentSlaService from "../../../Server/Services/IncidentSlaService";
import IncidentStateTimelineService from "../../../Server/Services/IncidentStateTimelineService";
import IncidentVideoCallService from "../../../Server/Services/IncidentVideoCallService";
import LlmLogService from "../../../Server/Services/LlmLogService";
import MetricTypeService from "../../../Server/Services/MetricTypeService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyExecutionLogTimelineService from "../../../Server/Services/OnCallDutyPolicyExecutionLogTimelineService";
import PushNotificationLogService from "../../../Server/Services/PushNotificationLogService";
import RunbookExecutionService from "../../../Server/Services/RunbookExecutionService";
import RunnerJobService from "../../../Server/Services/RunnerJobService";
import SmsLogService from "../../../Server/Services/SmsLogService";
import TelegramLogService from "../../../Server/Services/TelegramLogService";
import TelemetryExceptionActivityService from "../../../Server/Services/TelemetryExceptionActivityService";
import TelemetryExceptionService from "../../../Server/Services/TelemetryExceptionService";
import WebhookLogService from "../../../Server/Services/WebhookLogService";
import WhatsAppLogService from "../../../Server/Services/WhatsAppLogService";
import WorkspaceNotificationLogService from "../../../Server/Services/WorkspaceNotificationLogService";
import WorkspaceUserAuthTokenService from "../../../Server/Services/WorkspaceUserAuthTokenService";
import { OnFind } from "../../../Server/Types/Database/Hooks";
import FindBy from "../../../Server/Types/Database/FindBy";
import Query from "../../../Server/Types/Database/Query";
import { ExpressRequest, ExpressResponse } from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import { shouldBypassRecordPrivacy } from "../../../Server/Utils/PrivacyFilterUtil";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../../Types/BaseDatabase/Includes";
import { PlanType } from "../../../Types/Billing/SubscriptionPlan";
import JSONFunctions from "../../../Types/JSONFunctions";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import PositiveNumber from "../../../Types/PositiveNumber";
import UserType from "../../../Types/UserType";
import { getJestSpyOn } from "../../Spy";

const PROJECT_ID: ObjectID = new ObjectID(
  "0193c0de-7e57-4ccc-8ddd-000000000001",
);
const USER_ID: ObjectID = new ObjectID("0193c0de-7e57-4ccc-8ddd-000000000002");
const EXCEPTION_ID: string = "0193c0de-7e57-4ccc-8ddd-000000000003";
const UNREADABLE_EXCEPTION_ID: string = "0193c0de-7e57-4ccc-8ddd-000000000004";

type AnyService = DatabaseService<BaseModel>;

function asService(service: unknown): AnyService {
  return service as AnyService;
}

/*
 * Every service whose read hook only rewrites the query, as its countBy
 * does: the ones #11748 opted in, and the ones #12193 did.
 */
const SERVICES: Array<[string, AnyService]> = [
  // #11748.
  ["IncidentService", asService(IncidentService)],
  ["AlertService", asService(AlertService)],
  ["IncidentEpisodeService", asService(IncidentEpisodeService)],
  ["AlertEpisodeService", asService(AlertEpisodeService)],
  ["IncidentFeedService", asService(IncidentFeedService)],
  ["AlertFeedService", asService(AlertFeedService)],
  ["EmailLogService", asService(EmailLogService)],
  ["CallLogService", asService(CallLogService)],
  // A private incident's parts.
  ["IncidentStateTimelineService", asService(IncidentStateTimelineService)],
  ["IncidentInternalNoteService", asService(IncidentInternalNoteService)],
  ["IncidentPublicNoteService", asService(IncidentPublicNoteService)],
  ["IncidentOwnerUserService", asService(IncidentOwnerUserService)],
  ["IncidentOwnerTeamService", asService(IncidentOwnerTeamService)],
  ["IncidentMemberService", asService(IncidentMemberService)],
  [
    "IncidentMeasurementValueService",
    asService(IncidentMeasurementValueService),
  ],
  [
    "IncidentPostmortemActionItemService",
    asService(IncidentPostmortemActionItemService),
  ],
  [
    "IncidentPostmortemCommentService",
    asService(IncidentPostmortemCommentService),
  ],
  [
    "IncidentPostmortemVersionService",
    asService(IncidentPostmortemVersionService),
  ],
  ["IncidentSlaService", asService(IncidentSlaService)],
  ["IncidentVideoCallService", asService(IncidentVideoCallService)],
  // A private alert's parts.
  ["AlertStateTimelineService", asService(AlertStateTimelineService)],
  ["AlertInternalNoteService", asService(AlertInternalNoteService)],
  ["AlertOwnerUserService", asService(AlertOwnerUserService)],
  ["AlertOwnerTeamService", asService(AlertOwnerTeamService)],
  ["AlertMeasurementValueService", asService(AlertMeasurementValueService)],
  ["AlertVideoCallService", asService(AlertVideoCallService)],
  ["DataAlertService", asService(DataAlertService)],
  // A private episode's parts.
  [
    "IncidentEpisodeStateTimelineService",
    asService(IncidentEpisodeStateTimelineService),
  ],
  [
    "IncidentEpisodeInternalNoteService",
    asService(IncidentEpisodeInternalNoteService),
  ],
  [
    "IncidentEpisodePublicNoteService",
    asService(IncidentEpisodePublicNoteService),
  ],
  ["IncidentEpisodeFeedService", asService(IncidentEpisodeFeedService)],
  [
    "IncidentEpisodeOwnerUserService",
    asService(IncidentEpisodeOwnerUserService),
  ],
  [
    "IncidentEpisodeOwnerTeamService",
    asService(IncidentEpisodeOwnerTeamService),
  ],
  [
    "IncidentEpisodeRoleMemberService",
    asService(IncidentEpisodeRoleMemberService),
  ],
  [
    "AlertEpisodeStateTimelineService",
    asService(AlertEpisodeStateTimelineService),
  ],
  [
    "AlertEpisodeInternalNoteService",
    asService(AlertEpisodeInternalNoteService),
  ],
  ["AlertEpisodeFeedService", asService(AlertEpisodeFeedService)],
  ["AlertEpisodeOwnerUserService", asService(AlertEpisodeOwnerUserService)],
  ["AlertEpisodeOwnerTeamService", asService(AlertEpisodeOwnerTeamService)],
  // Rows of two private records: an episode's members, an incident's alerts.
  ["IncidentEpisodeMemberService", asService(IncidentEpisodeMemberService)],
  ["AlertEpisodeMemberService", asService(AlertEpisodeMemberService)],
  ["IncidentAlertService", asService(IncidentAlertService)],
  // Rows naming an incident or an alert, or neither.
  ["AutoRemediationDecisionService", asService(AutoRemediationDecisionService)],
  [
    "AutoRemediationSuggestionService",
    asService(AutoRemediationSuggestionService),
  ],
  // Rows naming the private records they are about (PrivateRecordReadFilter).
  ["SmsLogService", asService(SmsLogService)],
  ["WebhookLogService", asService(WebhookLogService)],
  ["TelegramLogService", asService(TelegramLogService)],
  ["WhatsAppLogService", asService(WhatsAppLogService)],
  ["PushNotificationLogService", asService(PushNotificationLogService)],
  [
    "WorkspaceNotificationLogService",
    asService(WorkspaceNotificationLogService),
  ],
  ["LlmLogService", asService(LlmLogService)],
  ["RunbookExecutionService", asService(RunbookExecutionService)],
  [
    "OnCallDutyPolicyExecutionLogService",
    asService(OnCallDutyPolicyExecutionLogService),
  ],
  [
    "OnCallDutyPolicyExecutionLogTimelineService",
    asService(OnCallDutyPolicyExecutionLogTimelineService),
  ],
  // What an AI run wrote, and a person's own chats.
  ["AIRunService", asService(AIRunService)],
  ["AIRunEventService", asService(AIRunEventService)],
  ["AIConversationService", asService(AIConversationService)],
  ["AIConversationMessageService", asService(AIConversationMessageService)],
  ["AIAgentTaskPullRequestService", asService(AIAgentTaskPullRequestService)],
  ["RunnerJobService", asService(RunnerJobService)],
  // Workspace links a person made by signing in.
  ["WorkspaceUserAuthTokenService", asService(WorkspaceUserAuthTokenService)],
  // Read through the caller's telemetry scope.
  ["MetricTypeService", asService(MetricTypeService)],
  ["TelemetryExceptionService", asService(TelemetryExceptionService)],
  [
    "TelemetryExceptionActivityService",
    asService(TelemetryExceptionActivityService),
  ],
];

/*
 * The services that narrow by the caller's telemetry scope read it from
 * the caller's grants and the resources they reach, which a caller here
 * holds none of. Each of their scope reads is answered here with a
 * condition of its own, so both hooks have something to add.
 */
const SCOPED_ID: string = "0193c0de-7e57-4ccc-8ddd-0000000000aa";

function stubTelemetryScopes(): void {
  getJestSpyOn(MetricTypeService, "addCatalogueScope").mockImplementation(
    (async (
      query: Record<string, unknown>,
    ): Promise<Record<string, unknown>> => {
      return { ...(query || {}), _id: SCOPED_ID };
    }) as never,
  );

  getJestSpyOn(
    TelemetryExceptionService,
    "addExceptionScope",
  ).mockImplementation((async (
    query: Record<string, unknown>,
  ): Promise<Record<string, unknown>> => {
    return { ...(query || {}), primaryEntityId: SCOPED_ID };
  }) as never);

  getJestSpyOn(
    TelemetryExceptionActivityService,
    "keepToReadableExceptions",
  ).mockImplementation((async (
    query: Record<string, unknown>,
  ): Promise<Record<string, unknown>> => {
    return { ...(query || {}), telemetryExceptionId: EXCEPTION_ID };
  }) as never);
}

/*
 * A signed-in person holding every permission that reads `service`'s rows
 * but the two that see every private record (Project Owner, Project
 * Admin) - where there is such a permission. Fresh per call: the
 * permission layer adds Public and Current User to the props it is handed.
 */
function readerOf(service: AnyService): DatabaseCommonInteractionProps {
  const readPermissions: Array<Permission> =
    new service.modelType().readRecordPermissions || [];
  const withoutBypass: Array<Permission> = readPermissions.filter(
    (permission: Permission): boolean => {
      return (
        permission !== Permission.ProjectOwner &&
        permission !== Permission.ProjectAdmin
      );
    },
  );
  const permissions: Array<Permission> =
    withoutBypass.length > 0 ? withoutBypass : readPermissions;

  return {
    userId: USER_ID,
    userType: UserType.User,
    tenantId: PROJECT_ID,
    /*
     * A request that names its project carries the project's plan
     * (CommonAPI). Without it, where billing is on - as in CI - a list of a
     * table its plan decides (an on-call policy's execution log, an AI
     * agent's pull requests) reads the plan from the database first.
     */
    currentPlan: PlanType.Enterprise,
    isSubscriptionUnpaid: false,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: permissions.map(
          (permission: Permission): UserPermission => {
            return {
              _type: "UserPermission",
              permission: permission,
              labelIds: [],
              isBlockPermission: false,
            };
          },
        ),
      },
    },
  };
}

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (error: Error) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve: (value: T) => void = (): void => {};
  let reject: (error: Error) => void = (): void => {};
  const promise: Promise<T> = new Promise<T>(
    (done: (value: T) => void, fail: (error: Error) => void) => {
      resolve = done;
      reject = fail;
    },
  );

  return { promise, resolve, reject };
}

interface ReadOptions {
  where: Record<string, unknown>;
}

// The service's repository, holding each read until the test answers it.
interface HeldReads {
  find: Mock<(options: ReadOptions) => Promise<Array<BaseModel>>>;
  count: Mock<(options: ReadOptions) => Promise<number>>;
  page: Deferred<Array<BaseModel>>;
  total: Deferred<number>;
}

function holdReads(service: AnyService): HeldReads {
  const page: Deferred<Array<BaseModel>> = deferred<Array<BaseModel>>();
  const total: Deferred<number> = deferred<number>();
  const repository: Pick<HeldReads, "find" | "count"> = {
    find: jest.fn((): Promise<Array<BaseModel>> => {
      return page.promise;
    }),
    count: jest.fn((): Promise<number> => {
      return total.promise;
    }),
  };

  getJestSpyOn(service, "getRepository").mockReturnValue(repository as never);

  return { ...repository, page, total };
}

// Common's jest environment (jsdom) has no setImmediate.
function nextTurn(): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });
}

/*
 * Turns of the event loop until `isDone` - or 200 of them, many more than
 * any read here takes to reach its repository: then whether it is done.
 */
async function turnsUntil(isDone: () => boolean): Promise<boolean> {
  for (let turn: number = 0; turn < 200 && !isDone(); turn++) {
    await nextTurn();
  }

  return isDone();
}

function request(body: JSONObject): ExpressRequest {
  return {
    params: {},
    query: {},
    body: body,
    headers: {},
  } as unknown as ExpressRequest;
}

function response(): ExpressResponse {
  return {
    status: jest.fn().mockReturnThis(),
    json: jest.fn().mockReturnThis(),
    send: jest.fn().mockReturnThis(),
  } as unknown as ExpressResponse;
}

/*
 * The activity of exceptions is read by naming them: two here, of which
 * the caller may read one (stubTelemetryScopes).
 */
function listQueryOf(service: AnyService): JSONObject {
  return service === asService(TelemetryExceptionActivityService)
    ? {
        telemetryExceptionId: new Includes([
          EXCEPTION_ID,
          UNREADABLE_EXCEPTION_ID,
        ]) as unknown as JSONObject,
      }
    : {};
}

function listBody(service: AnyService): JSONObject {
  return {
    query: JSONFunctions.serialize(listQueryOf(service)),
    select: JSONFunctions.serialize({ _id: true } as JSONObject),
    limit: 10,
    skip: 0,
  };
}

// The columns the service's read hook puts a condition on, for `props`.
async function columnsNarrowedBy(
  service: AnyService,
  props: DatabaseCommonInteractionProps,
): Promise<Array<string>> {
  const onFind: OnFind<BaseModel> = await (
    service as unknown as {
      onBeforeFind: (findBy: FindBy<BaseModel>) => Promise<OnFind<BaseModel>>;
    }
  ).onBeforeFind({
    query: listQueryOf(service) as Query<BaseModel>,
    select: { _id: true },
    limit: 10,
    skip: 0,
    props: { ...props },
  });

  const asked: Record<string, unknown> = listQueryOf(service);
  const narrowedQuery: Record<string, unknown> = (onFind.findBy.query ||
    {}) as Record<string, unknown>;

  // A condition the hook added, or one it changed.
  return Object.keys(narrowedQuery).filter((column: string): boolean => {
    return (
      JSON.stringify(describeValue(narrowedQuery[column])) !==
      JSON.stringify(describeValue(asked[column]))
    );
  });
}

/*
 * `sql` with each quoted identifier numbered in the order it first appears:
 * the aliases a condition's subqueries take have random names.
 */
function numberIdentifiers(sql: string): string {
  const numbers: Map<string, number> = new Map();

  return sql.replace(/"[^"]+"/g, (identifier: string): string => {
    if (!numbers.has(identifier)) {
      numbers.set(identifier, numbers.size);
    }

    return `"i${numbers.get(identifier)}"`;
  });
}

/*
 * A read's conditions, as text a test can compare: an id as Postgres
 * renders it, and each condition's bound parameters numbered in the order
 * its SQL names them (their names are random), and its aliases.
 */
function describeValue(value: unknown): unknown {
  if (value instanceof FindOperator) {
    const operator: {
      type: string;
      value: unknown;
      objectLiteralParameters?: Record<string, unknown>;
      getSql?: ((column: string) => string) | undefined;
    } = value as never;
    const parameters: Record<string, unknown> =
      operator.objectLiteralParameters || {};
    let sql: string | null =
      typeof operator.getSql === "function" ? operator.getSql("column") : null;
    const numbered: Record<string, unknown> = {};
    const named: Array<string> = Object.keys(parameters).sort(
      (a: string, b: string): number => {
        return (sql || "").indexOf(a) - (sql || "").indexOf(b);
      },
    );

    named.forEach((name: string, index: number): void => {
      numbered[`p${index}`] = describeValue(parameters[name]);

      if (sql !== null) {
        sql = sql.split(name).join(`p${index}`);
      }
    });

    return {
      type: operator.type,
      value: describeValue(operator.value),
      sql: sql === null ? null : numberIdentifiers(sql),
      parameters: numbered,
    };
  }

  if (value instanceof ObjectID) {
    return value.toString().toLowerCase();
  }

  if (value instanceof Date) {
    return value.toISOString();
  }

  if (Array.isArray(value)) {
    return value.map(describeValue);
  }

  if (typeof value === "function") {
    return "function";
  }

  if (value && typeof value === "object") {
    return Object.fromEntries(
      Object.keys(value)
        .sort()
        .map((key: string): [string, unknown] => {
          return [key, describeValue((value as Record<string, unknown>)[key])];
        }),
    );
  }

  return typeof value === "string" ? value.toLowerCase() : value;
}

let caller: DatabaseCommonInteractionProps;

beforeEach(() => {
  jest.mocked(Response.sendEntityArrayResponse).mockClear();

  jest
    .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
    .mockImplementation((async (): Promise<DatabaseCommonInteractionProps> => {
      return { ...caller };
    }) as never);

  stubTelemetryScopes();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a list and its count, read at once through the API (#12193)", () => {
  test.each(SERVICES)(
    "%s: the page and its count are read at once, each narrowed once by the read hook",
    async (_name: string, service: AnyService) => {
      caller = readerOf(service);

      expect(service.supportsParallelListCount).toBe(true);

      const narrowed: Array<string> = await columnsNarrowedBy(service, caller);

      // A reader who does not see every private record is narrowed.
      if (!shouldBypassRecordPrivacy(caller)) {
        expect(narrowed.length).toBeGreaterThan(0);
      }

      const reads: HeldReads = holdReads(service);
      const req: ExpressRequest = request(listBody(service));
      const res: ExpressResponse = response();

      const listing: Promise<void> = new BaseAPI<BaseModel, AnyService>(
        service.modelType,
        service,
      ).getList(req, res);

      // Both reads are sent before either is answered.
      expect(
        await turnsUntil((): boolean => {
          return (
            reads.find.mock.calls.length === 1 &&
            reads.count.mock.calls.length === 1
          );
        }),
      ).toBe(true);

      reads.page.resolve([]);
      reads.total.resolve(7);
      await listing;

      const sent: Array<unknown> | undefined = jest.mocked(
        Response.sendEntityArrayResponse,
      ).mock.calls[0];

      expect(sent).toBeDefined();
      expect(sent![2]).toEqual([]);
      expect((sent![3] as PositiveNumber).toNumber()).toBe(7);

      const pageWhere: Record<string, unknown> =
        reads.find.mock.calls[0]![0].where;
      const countWhere: Record<string, unknown> =
        reads.count.mock.calls[0]![0].where;

      // Each read has a query of its own.
      expect(countWhere).not.toBe(pageWhere);

      for (const column of narrowed) {
        expect(pageWhere[column]).toBeDefined();
        expect(countWhere[column]).toBeDefined();
      }

      // The count is held to exactly what the page is: narrowed once.
      expect(describeValue(countWhere)).toEqual(describeValue(pageWhere));
    },
  );

  test("the services this was written with read a list and its count at once", () => {
    expect(SERVICES.length).toBe(64);

    expect(
      SERVICES.filter(([, service]: [string, AnyService]): boolean => {
        return service.supportsParallelListCount !== true;
      }).map(([name]: [string, AnyService]): string => {
        return name;
      }),
    ).toEqual([]);
  });

  test("a service that does not say so reads its page, then its count", async () => {
    const service: AnyService = asService(IncidentStateTimelineService);
    const before: boolean = service.supportsParallelListCount;

    caller = readerOf(service);
    service.supportsParallelListCount = false;

    try {
      const reads: HeldReads = holdReads(service);

      const listing: Promise<void> = new BaseAPI<BaseModel, AnyService>(
        service.modelType,
        service,
      ).getList(request(listBody(service)), response());

      expect(
        await turnsUntil((): boolean => {
          return reads.find.mock.calls.length === 1;
        }),
      ).toBe(true);

      // No count while the page is unanswered.
      expect(
        await turnsUntil((): boolean => {
          return reads.count.mock.calls.length > 0;
        }),
      ).toBe(false);

      reads.page.resolve([]);

      expect(
        await turnsUntil((): boolean => {
          return reads.count.mock.calls.length === 1;
        }),
      ).toBe(true);

      reads.total.resolve(0);
      await listing;
    } finally {
      service.supportsParallelListCount = before;
    }
  });

  test("a refused count refuses the list, once the page is read", async () => {
    const service: AnyService = asService(IncidentInternalNoteService);
    caller = readerOf(service);

    const reads: HeldReads = holdReads(service);

    const listing: Promise<void> = new BaseAPI<BaseModel, AnyService>(
      service.modelType,
      service,
    ).getList(request(listBody(service)), response());

    expect(
      await turnsUntil((): boolean => {
        return (
          reads.find.mock.calls.length === 1 &&
          reads.count.mock.calls.length === 1
        );
      }),
    ).toBe(true);

    reads.total.reject(new Error("canceling statement due to timeout"));
    reads.page.resolve([]);

    await expect(listing).rejects.toBeDefined();
    expect(Response.sendEntityArrayResponse).not.toHaveBeenCalled();
  });
});
