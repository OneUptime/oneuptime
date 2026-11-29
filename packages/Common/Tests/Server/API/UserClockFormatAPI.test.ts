import UserAPI from "../../../Server/API/UserAPI";
import UserService from "../../../Server/Services/UserService";
import {
  ExpressResponse,
  OneUptimeRequest,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import User from "../../../Models/DatabaseModels/User";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import UpdateByID from "../../../Server/Types/Database/UpdateByID";
import { OnUpdate } from "../../../Server/Types/Database/Hooks";
import FindOneByID from "../../../Server/Types/Database/FindOneByID";
import { getColumnAccessControlForAllColumns } from "../../../Types/Database/AccessControl/ColumnAccessControl";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import {
  ClockFormat,
  UNSUPPORTED_USER_CLOCK_MESSAGE,
} from "../../../Types/UserClock";
import { mockRouter } from "./Helpers";
import { getJestSpyOn } from "../../Spy";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendEmptySuccessResponse: jest.fn(),
    sendEntityResponse: jest.fn(),
    sendEntityArrayResponse: jest.fn(),
    sendJsonObjectResponse: jest.fn(),
    sendErrorResponse: jest.fn(),
  };
});

/*
 * A PERSON'S CLOCK, SAVED AND READ THROUGH THE API (#10304).
 *
 * User Profile's Clock saves a person's 12- or 24-hour clock through the
 * user's update route, PUT /api/user/:id with { "data": { "clockFormat":
 * ... } }, as the API and Terraform do, and the Dashboard reads it back
 * through POST /api/user/:id/get-item. Each request here goes through the
 * real UserAPI (BaseAPI's update and get), and the save through
 * UserService's own hook, which stores a clock as one of the two
 * ("24h" is "24-hour"), stores an empty one as none - Automatic - and
 * refuses anything else with what it takes. The row itself is held in
 * memory where the database would hold it.
 */

const PERSON_ID: ObjectID = new ObjectID(
  "10304000-0000-4000-8000-000000000001",
);

// The person's row, as the database holds it.
let stored: JSONObject = {};

const response: ExpressResponse = {
  status: jest.fn().mockReturnThis(),
  json: jest.fn().mockReturnThis(),
  send: jest.fn().mockReturnThis(),
  setHeader: jest.fn(),
} as unknown as ExpressResponse;

// The request as the Dashboard sends it: the person's own session.
const requestOf: (data: {
  body: JSONObject;
  id?: ObjectID | undefined;
}) => OneUptimeRequest = (data: {
  body: JSONObject;
  id?: ObjectID | undefined;
}): OneUptimeRequest => {
  return {
    params: { id: (data.id || PERSON_ID).toString() },
    query: {},
    body: data.body,
    headers: {},
    userAuthorization: { userId: PERSON_ID, isMasterAdmin: false },
  } as unknown as OneUptimeRequest;
};

// What UserService's own hook makes of a write, as the save runs it.
const runSaveHook: (updateBy: UpdateBy<User>) => Promise<OnUpdate<User>> = (
  updateBy: UpdateBy<User>,
): Promise<OnUpdate<User>> => {
  return (
    UserService as unknown as {
      onBeforeUpdate: (updateBy: UpdateBy<User>) => Promise<OnUpdate<User>>;
    }
  ).onBeforeUpdate(updateBy);
};

const api: UserAPI = new UserAPI();

const save: (data: JSONObject) => Promise<void> = async (
  data: JSONObject,
): Promise<void> => {
  await api.updateItem(requestOf({ body: { data: data } }), response);
};

// The clock the get-item route answers with.
const read: () => Promise<unknown> = async (): Promise<unknown> => {
  (Response.sendEntityResponse as jest.Mock).mockClear();

  await api.getItem(
    requestOf({ body: { select: { clockFormat: true } } }),
    response,
  );

  const sent: User = (Response.sendEntityResponse as jest.Mock).mock
    .calls[0]![2] as User;

  return sent.clockFormat;
};

beforeEach(() => {
  jest.clearAllMocks();
  stored = {};

  getJestSpyOn(UserService, "updateOneById").mockImplementation(
    async (updateById: UpdateByID<User>): Promise<number> => {
      const hooked: OnUpdate<User> = await runSaveHook({
        query: { _id: updateById.id },
        data: updateById.data,
        props: updateById.props,
      } as unknown as UpdateBy<User>);

      stored = {
        ...stored,
        ...(hooked.updateBy.data as unknown as JSONObject),
      };

      return 1;
    },
  );

  getJestSpyOn(UserService, "findOneById").mockImplementation(
    async (findBy: FindOneByID<User>): Promise<User | null> => {
      const user: User = new User();
      user.id = findBy.id as ObjectID;

      if (findBy.select && "clockFormat" in findBy.select) {
        user.clockFormat = stored["clockFormat"] as string | null as string;
      }

      return user;
    },
  );
});

describe("a person's clock, through the user's routes", () => {
  test.each<[string, ClockFormat]>([
    ["24-hour", ClockFormat.TwentyFourHour],
    ["12-hour", ClockFormat.TwelveHour],
    // As a script or Terraform might write it.
    ["24h", ClockFormat.TwentyFourHour],
    [" 12 ", ClockFormat.TwelveHour],
  ])(
    "saving %p stores and reads back %p",
    async (sent: string, kept: ClockFormat) => {
      await save({ clockFormat: sent });

      expect(stored["clockFormat"]).toBe(kept);
      expect(await read()).toBe(kept);
    },
  );

  test("saving it empty goes back to Automatic: none stored, none read", async () => {
    await save({ clockFormat: ClockFormat.TwentyFourHour });
    expect(await read()).toBe(ClockFormat.TwentyFourHour);

    await save({ clockFormat: "" });
    expect(stored["clockFormat"]).toBeNull();
    expect(await read()).toBeNull();

    await save({ clockFormat: ClockFormat.TwelveHour });
    await save({ clockFormat: null });
    expect(stored["clockFormat"]).toBeNull();
    expect(await read()).toBeNull();
  });

  test.each<[unknown]>([["25-hour"], ["Automatic"], ["h23"], [24], [true]])(
    "refuses %p with what it takes, and keeps the clock it had",
    async (sent: unknown) => {
      await save({ clockFormat: ClockFormat.TwentyFourHour });

      const saving: Promise<void> = save({ clockFormat: sent } as JSONObject);

      await expect(saving).rejects.toThrow(BadDataException);
      await expect(save({ clockFormat: sent } as JSONObject)).rejects.toThrow(
        UNSUPPORTED_USER_CLOCK_MESSAGE,
      );

      expect(stored["clockFormat"]).toBe(ClockFormat.TwentyFourHour);
      expect(await read()).toBe(ClockFormat.TwentyFourHour);
    },
  );

  test("a save that names no clock leaves the one saved", async () => {
    await save({ clockFormat: ClockFormat.TwelveHour });
    await save({ timezone: "Europe/Berlin" });

    expect(stored["clockFormat"]).toBe(ClockFormat.TwelveHour);
    expect(stored["timezone"]).toBe("Europe/Berlin");
    expect(await read()).toBe(ClockFormat.TwelveHour);
  });
});

describe("who may set and read a clock", () => {
  test("only the person themselves reads and changes it, and a sign-up sets none", () => {
    const access: JSONObject = getColumnAccessControlForAllColumns(new User())[
      "clockFormat"
    ] as unknown as JSONObject;

    expect(access).toEqual({
      create: [],
      read: [Permission.CurrentUser],
      update: [Permission.CurrentUser],
    });
  });

  test("it sits beside the time zone and the language, which are the person's own the same way", () => {
    const columns: JSONObject = getColumnAccessControlForAllColumns(
      new User(),
    ) as unknown as JSONObject;

    expect((columns["timezone"] as JSONObject)["update"]).toEqual([
      Permission.CurrentUser,
    ]);
    expect((columns["language"] as JSONObject)["update"]).toEqual([
      Permission.CurrentUser,
    ]);
  });
});
