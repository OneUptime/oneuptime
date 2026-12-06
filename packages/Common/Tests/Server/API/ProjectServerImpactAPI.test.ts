import { mockRouter } from "./Helpers";
import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * GET /project-server-impact (#12798): whether this server is behind on
 * storing telemetry, sending notifications or checking monitors, and since
 * when, for ANY signed-in member of the project - and nothing else: never
 * which datastore or queue, what it said, or a setting. The reader is
 * stood in for; its own suite holds what it reads.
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
    sendErrorResponse: jest.fn(),
    sendEmptySuccessResponse: jest.fn(),
    setNoCacheHeaders: jest.fn(),
  };
});

const read: jest.Mock = jest.fn();

jest.mock(
  "../../../Server/Utils/ServerSending/ProjectServerImpactReader",
  () => {
    return {
      __esModule: true,
      default: {
        read: (...args: Array<unknown>): unknown => {
          return read(...args);
        },
      },
    };
  },
);

import CommonAPI from "../../../Server/API/CommonAPI";
import "../../../Server/API/ProjectServerImpactAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../Types/ObjectID";
import { PROJECT_SERVER_IMPACT_API_PATH } from "../../../Types/ServerSending/ProjectServerImpact";

const PROJECT: ObjectID = new ObjectID("12798000-0000-4000-8000-000000000001");
const MEMBER: DatabaseCommonInteractionProps = {
  tenantId: PROJECT,
  userId: new ObjectID("12798000-0000-4000-8000-0000000000a1"),
};

type RouterFunction = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

async function ask(): Promise<{ thrown: unknown; sent: unknown }> {
  const route: ReturnType<typeof mockRouter.match> = mockRouter.match(
    "GET",
    PROJECT_SERVER_IMPACT_API_PATH,
  );

  let thrown: unknown = undefined;

  await (route.handlerFunction as RouterFunction)(
    { params: {}, query: {}, headers: {} } as unknown as ExpressRequest,
    {} as ExpressResponse,
    ((err: unknown) => {
      thrown = err;
    }) as NextFunction,
  );

  return {
    thrown: thrown,
    sent: (Response.sendJsonObjectResponse as unknown as jest.Mock).mock
      .calls[0]?.[2],
  };
}

beforeEach(() => {
  jest.restoreAllMocks();
  (Response.sendJsonObjectResponse as unknown as jest.Mock).mockClear();
  (Response.setNoCacheHeaders as unknown as jest.Mock).mockClear();

  read.mockReset();
  read.mockResolvedValue({
    telemetryDelayed: { since: "2026-12-06T14:05:00.000Z" },
    notificationsDelayed: null,
    monitorsCheckedLate: null,
  });

  jest
    .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
    .mockResolvedValue(MEMBER as never);
  jest
    .spyOn(CommonAPI, "assertAuthenticatedProjectMember")
    .mockReturnValue(PROJECT as never);
});

describe("GET /project-server-impact", () => {
  test("is at /project-server-impact, behind the signed-in member's middleware", () => {
    expect(
      mockRouter.match("GET", PROJECT_SERVER_IMPACT_API_PATH).middleware,
    ).toBe(UserMiddleware.getUserMiddleware);
  });

  test("any member of the project is answered, and the answer is not kept by a browser or a proxy", async () => {
    const { thrown, sent } = await ask();

    expect(thrown).toBeUndefined();
    expect(sent).toEqual({
      telemetryDelayed: { since: "2026-12-06T14:05:00.000Z" },
      notificationsDelayed: null,
      monitorsCheckedLate: null,
    });
    expect(CommonAPI.assertAuthenticatedProjectMember).toHaveBeenCalledWith(
      MEMBER,
    );
    expect(Response.setNoCacheHeaders).toHaveBeenCalledTimes(1);
  });

  test("somebody who is not a member is refused before anything is read", async () => {
    jest
      .spyOn(CommonAPI, "assertAuthenticatedProjectMember")
      .mockImplementation(() => {
        throw new NotAuthorizedException("Not a member.");
      });

    const { thrown, sent } = await ask();

    expect(thrown).toBeInstanceOf(NotAuthorizedException);
    expect(sent).toBeUndefined();
    expect(read).not.toHaveBeenCalled();
  });

  test("three answers and nothing else, whatever the reader holds", async () => {
    read.mockResolvedValue({
      telemetryDelayed: {
        since: "2026-12-06T14:05:00.000Z",
        finding: "clickhouse-inserts-refused-243",
      },
      notificationsDelayed: { since: "2026-12-06T13:50:00.000Z" },
      monitorsCheckedLate: null,
      queue: "WorkerCritical",
      datastore: "ClickHouse at clickhouse.internal:8123",
    });

    const { sent } = await ask();

    expect(sent).toEqual({
      telemetryDelayed: { since: "2026-12-06T14:05:00.000Z" },
      notificationsDelayed: { since: "2026-12-06T13:50:00.000Z" },
      monitorsCheckedLate: null,
    });
  });
});
