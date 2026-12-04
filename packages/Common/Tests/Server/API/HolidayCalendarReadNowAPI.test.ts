import CommonAPI from "../../../Server/API/CommonAPI";
import HolidayCalendarAPI, {
  HOLIDAY_CALENDAR_NOT_FOUND_MESSAGE,
} from "../../../Server/API/HolidayCalendarAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import HolidayCalendarService from "../../../Server/Services/HolidayCalendarService";
import {
  NextFunction,
  OneUptimeRequest,
  OneUptimeResponse,
} from "../../../Server/Utils/Express";
import HolidayCalendarRefresher, {
  HOLIDAY_CALENDAR_NO_LINK_MESSAGE,
  HOLIDAY_CALENDAR_READ_TOO_SOON_MESSAGE,
} from "../../../Server/Utils/OnCall/HolidayCalendarRefresher";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import HolidayCalendar from "../../../Models/DatabaseModels/HolidayCalendar";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../Types/Exception/NotFoundException";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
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
    setNoCacheHeaders: jest.fn(),
  };
});

jest.mock("../../../Server/Utils/Logger");

/*
 * POST /holiday-calendar/:id/read-now (#12639): Read now, on a holiday
 * calendar's link card - its link read at once instead of at its next daily
 * read.
 *
 * Behind a signed-in caller (a person or an API key) who names the project,
 * for a calendar the caller may update - asked as an update asks it; one
 * they may not is answered as missing, as is an id that is no id, before
 * anything is read. The read runs as OneUptime (HolidayCalendarRefresher,
 * whose own tests cover the read), and the answer is the calendar's status
 * as the caller reads it - never its link. A read refused (no link, or too
 * soon after the last) is the answer.
 */

const PATH: string = "/holiday-calendar/:id/read-now";

const PROJECT_ID: ObjectID = new ObjectID(
  "12639a00-0000-4000-8000-000000000001",
);
const CALENDAR_ID: string = "12639a00-0000-4000-8000-0000000000c1";
const USER_ID: string = "12639a00-0000-4000-8000-0000000000a1";

function member(): DatabaseCommonInteractionProps {
  return {
    tenantId: PROJECT_ID,
    userId: new ObjectID(USER_ID),
    userType: UserType.User,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: [
          {
            _type: "UserPermission",
            permission: Permission.ProjectMember,
            labelIds: [],
            isBlockPermission: false,
          } as UserPermission,
        ],
      },
    },
  } as DatabaseCommonInteractionProps;
}

function readCalendar(): HolidayCalendar {
  const calendar: HolidayCalendar = new HolidayCalendar(
    new ObjectID(CALENDAR_ID),
  );
  calendar.name = "Denmark";
  calendar.calendarHost = "holidays.example.test";
  calendar.lastReadAt = new Date("2026-12-03T09:00:00.000Z");
  calendar.lastReadAttemptAt = new Date("2026-12-03T09:00:00.000Z");
  calendar.nextReadAt = new Date("2026-12-04T09:00:00.000Z");
  return calendar;
}

describe("POST /holiday-calendar/:id/read-now", () => {
  let request: OneUptimeRequest;
  let response: OneUptimeResponse;
  let next: jest.Mock;
  let props: DatabaseCommonInteractionProps;
  let updatable: jest.SpyInstance;
  let readNow: jest.SpyInstance;
  let statusRead: jest.SpyInstance;

  async function post(id: string = CALENDAR_ID): Promise<void> {
    request.params = { id: id };

    await mockRouter
      .match("post", PATH)
      .handlerFunction(request, response, next as unknown as NextFunction);
  }

  function refusal(): Error {
    expect(next).toHaveBeenCalledTimes(1);
    return next.mock.calls[0]![0] as Error;
  }

  beforeEach(() => {
    jest.clearAllMocks();
    mockRouter.routes.length = 0;

    new HolidayCalendarAPI();

    props = member();

    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockImplementation(async () => {
        return props;
      });

    updatable = jest
      .spyOn(HolidayCalendarService, "findOneUpdatableById")
      .mockResolvedValue(new HolidayCalendar(new ObjectID(CALENDAR_ID)));

    readNow = jest
      .spyOn(HolidayCalendarRefresher, "readNow")
      .mockResolvedValue({ read: true, error: null, changed: true } as never);

    statusRead = jest
      .spyOn(HolidayCalendarService, "findOneById")
      .mockResolvedValue(readCalendar());

    request = {
      headers: {},
      params: {},
      body: {},
    } as unknown as OneUptimeRequest;
    response = {
      send: jest.fn(),
      json: jest.fn(),
      status: jest.fn().mockReturnThis(),
    } as unknown as OneUptimeResponse;
    next = jest.fn();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("is registered once, behind the signed-in caller and the On-Call product switch", () => {
    const routes: Array<{ method: string; uri: string }> =
      mockRouter.routes.filter((route: { method: string; uri: string }) => {
        return route.uri === PATH;
      });

    expect(routes).toHaveLength(1);
    expect(routes[0]!.method).toBe("POST");

    const registered: { middlewares: Array<unknown> } = mockRouter.match(
      "post",
      PATH,
    ) as unknown as { middlewares: Array<unknown> };

    expect(registered.middlewares[0]).toBe(UserMiddleware.getUserMiddleware);
    // The second turns the route away while the project's On-Call is off.
    expect(registered.middlewares).toHaveLength(2);
    expect(typeof registered.middlewares[1]).toBe("function");
  });

  it("reads the calendar's link now, for a caller who may update it, and answers what the read found", async () => {
    await post();

    expect(next).not.toHaveBeenCalled();

    // Asked as an update asks it, as the caller.
    expect(updatable).toHaveBeenCalledTimes(1);
    const asked: { id: ObjectID; props: DatabaseCommonInteractionProps } =
      updatable.mock.calls[0]![0] as {
        id: ObjectID;
        props: DatabaseCommonInteractionProps;
      };
    expect(asked.id.toString()).toBe(CALENDAR_ID);
    expect(asked.props).toBe(props);

    // The read, by its id.
    expect(readNow).toHaveBeenCalledTimes(1);
    expect((readNow.mock.calls[0]![0] as ObjectID).toString()).toBe(
      CALENDAR_ID,
    );

    // The status, read after the read and as the caller reads it.
    expect(statusRead).toHaveBeenCalledTimes(1);
    expect(readNow.mock.invocationCallOrder[0]!).toBeLessThan(
      statusRead.mock.invocationCallOrder[0]!,
    );

    const statusAsked: {
      select: Record<string, boolean>;
      props: DatabaseCommonInteractionProps;
    } = statusRead.mock.calls[0]![0] as {
      select: Record<string, boolean>;
      props: DatabaseCommonInteractionProps;
    };
    expect(statusAsked.props).toBe(props);
    expect(Object.keys(statusAsked.select).sort()).toEqual(
      [
        "_id",
        "calendarHost",
        "lastReadAt",
        "lastReadAttemptAt",
        "lastReadError",
        "lastReadHttpStatus",
        "name",
        "nextReadAt",
      ].sort(),
    );
    // The link is never read back.
    expect(statusAsked.select["calendarUrl"]).toBeUndefined();

    const sent: jest.Mock = Response.sendEntityResponse as unknown as jest.Mock;
    expect(sent).toHaveBeenCalledTimes(1);
    expect((sent.mock.calls[0]![2] as HolidayCalendar).name).toBe("Denmark");
    expect(sent.mock.calls[0]![3]).toBe(HolidayCalendar);
  });

  it("an API key of the project may read it now too", async () => {
    props = {
      ...member(),
      userId: undefined,
      userType: UserType.API,
    } as DatabaseCommonInteractionProps;

    await post();

    expect(next).not.toHaveBeenCalled();
    expect(readNow).toHaveBeenCalledTimes(1);
  });

  it("a calendar the caller may not update - or that is not there - is answered as missing, and nothing is read", async () => {
    updatable.mockResolvedValue(null);

    await post();

    const error: Error = refusal();
    expect(error).toBeInstanceOf(NotFoundException);
    expect(error.message).toBe(HOLIDAY_CALENDAR_NOT_FOUND_MESSAGE);
    expect(readNow).not.toHaveBeenCalled();
    expect(Response.sendEntityResponse).not.toHaveBeenCalled();
  });

  it("an id that is no id is refused before the database is asked", async () => {
    await post("not-an-id");

    const error: Error = refusal();
    expect(error).toBeInstanceOf(BadDataException);
    expect(error.message).toBe(HOLIDAY_CALENDAR_NOT_FOUND_MESSAGE);
    expect(updatable).not.toHaveBeenCalled();
    expect(readNow).not.toHaveBeenCalled();
  });

  it("a caller who names no project, or is not in it, is refused before anything is asked", async () => {
    props = {
      userId: new ObjectID(USER_ID),
      userType: UserType.User,
    } as DatabaseCommonInteractionProps;

    await post();

    expect(refusal()).toBeInstanceOf(BadDataException);
    expect(updatable).not.toHaveBeenCalled();

    next.mockClear();
    props = {
      tenantId: PROJECT_ID,
      userId: new ObjectID(USER_ID),
      userType: UserType.User,
      userTenantAccessPermission: {},
    } as DatabaseCommonInteractionProps;

    await post();

    expect(refusal()).toBeInstanceOf(NotAuthorizedException);
    expect(updatable).not.toHaveBeenCalled();
    expect(readNow).not.toHaveBeenCalled();
  });

  it("a read refused - no link, or too soon after the last - is the answer, and no status is sent", async () => {
    for (const message of [
      HOLIDAY_CALENDAR_NO_LINK_MESSAGE,
      HOLIDAY_CALENDAR_READ_TOO_SOON_MESSAGE,
    ]) {
      next.mockClear();
      (Response.sendEntityResponse as unknown as jest.Mock).mockClear();
      readNow.mockRejectedValueOnce(new BadDataException(message));

      await post();

      const error: Error = refusal();
      expect(error).toBeInstanceOf(BadDataException);
      expect(error.message).toBe(message);
      expect(Response.sendEntityResponse).not.toHaveBeenCalled();
    }
  });

  it("a calendar deleted while it was read is answered as missing", async () => {
    statusRead.mockResolvedValue(null);

    await post();

    const error: Error = refusal();
    expect(error).toBeInstanceOf(NotFoundException);
    expect(error.message).toBe(HOLIDAY_CALENDAR_NOT_FOUND_MESSAGE);
    expect(Response.sendEntityResponse).not.toHaveBeenCalled();
  });
});
