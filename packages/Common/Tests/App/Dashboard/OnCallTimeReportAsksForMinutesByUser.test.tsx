import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * USER ON-CALL TIME (On-Call → Reports) ASKS THE SERVER FOR EACH PERSON'S
 * MINUTES (#12444).
 *
 * The report read every on-call time log of its range itself - each joined
 * to its person, 10,000 a page, and all of them twice as it opened - to add
 * them up in the browser. It sends the range now, once as it opens and once
 * for each range picked, and draws the people and the minutes the server
 * answers, in the order it answers them. Held here: what it asks, how
 * often, that it lists no time log, and that a refusal is shown.
 */

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      getCommonHeaders: (): Record<string, string> => {
        return { tenantid: "12444000-0000-4000-8000-000000000001" };
      },
    },
  };
});

// The range picker, as one button: it picks the past week.
jest.mock("../../../UI/Components/Date/RangeStartAndEndDateView", () => {
  const react: typeof import("react") = jest.requireActual(
    "react",
  ) as typeof import("react");
  const timeRange: { default: Record<string, string> } = jest.requireActual(
    "../../../Types/Time/TimeRange",
  ) as { default: Record<string, string> };

  return {
    __esModule: true,
    default: (props: { onChange: (value: unknown) => void }) => {
      return react.createElement(
        "button",
        {
          type: "button",
          onClick: () => {
            props.onChange({ range: timeRange.default["PAST_ONE_WEEK"] });
          },
        },
        "Pick the past week",
      );
    },
  };
});

import OnCallDutyTimeLogTable from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/TimeLog/OnCallDutyTimeLogTable";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import User from "../../../Models/DatabaseModels/User";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import OneUptimeDate from "../../../Types/Date";
import Email from "../../../Types/Email";
import { JSONObject } from "../../../Types/JSON";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import {
  ON_CALL_TIME_BY_USER_PATH,
  OnCallTimeByUserJSON,
} from "../../../Types/OnCallDutyPolicy/OnCallTimeByUser";
import { RangeStartAndEndDateTimeUtil } from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";
import API from "../../../UI/Utils/API/API";

const NOW: Date = new Date("2026-11-24T09:30:00.000Z");
const PROJECT_ID: ObjectID = new ObjectID(
  "12444000-0000-4000-8000-000000000001",
);
const ADA_ID: string = "12444000-0000-4000-8000-0000000000a1";
const GRACE_ID: string = "12444000-0000-4000-8000-0000000000a2";

// A person as the server answers them: BaseModel.toJSON of the User.
function person(id: string, name: string, email: string): JSONObject {
  const user: User = new User();
  user._id = id;
  user.name = new Name(name);
  user.email = new Email(email);

  return BaseModel.toJSON(user, User);
}

const ANSWER: OnCallTimeByUserJSON = {
  users: [
    {
      userId: GRACE_ID,
      minutes: 26 * 60 + 5,
      user: person(GRACE_ID, "Grace Hopper", "grace@example.com"),
    },
    {
      userId: ADA_ID,
      minutes: 45,
      user: person(ADA_ID, "Ada Lovelace", "ada@example.com"),
    },
  ],
};

let postMock: MockFunction;

interface Asked {
  url: string;
  data: JSONObject;
  headers: Record<string, string>;
}

function asked(): Array<Asked> {
  return postMock.mock.calls.map((call: Array<unknown>): Asked => {
    const options: {
      url: { toString: () => string };
      data: JSONObject;
      headers: Record<string, string>;
    } = call[0] as never;

    return {
      url: options.url.toString(),
      data: options.data,
      headers: options.headers,
    };
  });
}

/*
 * A person's time as the report shows it: hours and minutes, each number
 * held to its word by a no-break space, read as testing-library reads the
 * page's text (every space one space).
 */
function shown(minutes: number): string {
  return OneUptimeDate.getHoursAndMinutesFromMinutes(minutes).replace(
    /\s+/g,
    " ",
  );
}

function rangeOf(range: TimeRange): JSONObject {
  const startAndEndDate: InBetween<Date> =
    RangeStartAndEndDateTimeUtil.getStartAndEndDate({ range });

  return {
    startsAt: startAndEndDate.startValue.toISOString(),
    endsAt: startAndEndDate.endValue.toISOString(),
  };
}

beforeEach(() => {
  getListMock.mockReset();

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(NOW.getTime());
  });

  postMock = getJestMockFunction();
  postMock.mockImplementation(async (): Promise<HTTPResponse<JSONObject>> => {
    return new HTTPResponse<JSONObject>(
      200,
      ANSWER as unknown as JSONObject,
      {},
    );
  });
  jest.spyOn(API, "post").mockImplementation(postMock as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("User On-Call Time", () => {
  test("opens with one request, for the past month: each person and their minutes, as the server lists them - and no time log is read", async () => {
    render(<OnCallDutyTimeLogTable projectId={PROJECT_ID} />);

    await screen.findByText("Grace Hopper");
    expect(screen.getByText("Ada Lovelace")).toBeInTheDocument();
    expect(screen.getByText(shown(26 * 60 + 5))).toBeInTheDocument();
    expect(screen.getByText(shown(45))).toBeInTheDocument();

    // In the order the server answered: by each person's first stint.
    const text: string = document.body.textContent || "";
    expect(text.indexOf("Grace Hopper")).toBeLessThan(
      text.indexOf("Ada Lovelace"),
    );

    expect(asked()).toEqual([
      {
        url: expect.stringMatching(
          new RegExp(
            `/on-call-duty-policy-time-log${ON_CALL_TIME_BY_USER_PATH}$`,
          ),
        ),
        data: rangeOf(TimeRange.PAST_ONE_MONTH),
        headers: expect.objectContaining({
          tenantid: PROJECT_ID.toString(),
        }),
      },
    ]);

    // The page read every time log of the range, joined to its person, to add them up.
    expect(getListMock).not.toHaveBeenCalled();
  });

  test("a range picked is asked for once more, and its answer drawn", async () => {
    render(<OnCallDutyTimeLogTable projectId={PROJECT_ID} />);

    await screen.findByText("Grace Hopper");

    postMock.mockImplementation(async (): Promise<HTTPResponse<JSONObject>> => {
      return new HTTPResponse<JSONObject>(
        200,
        { users: [ANSWER.users[1]!] } as unknown as JSONObject,
        {},
      );
    });

    fireEvent.click(screen.getByText("Pick the past week"));

    await waitFor(() => {
      expect(postMock).toHaveBeenCalledTimes(2);
    });
    expect(await screen.findByText("Ada Lovelace")).toBeInTheDocument();
    expect(screen.queryByText("Grace Hopper")).not.toBeInTheDocument();

    expect(
      asked().map((each: Asked): JSONObject => {
        return each.data;
      }),
    ).toEqual([
      rangeOf(TimeRange.PAST_ONE_MONTH),
      rangeOf(TimeRange.PAST_ONE_WEEK),
    ]);
    expect(getListMock).not.toHaveBeenCalled();
  });

  test("a reader the server refuses is told why, as when the page's own read was refused", async () => {
    postMock.mockImplementation(async (): Promise<HTTPErrorResponse> => {
      return new HTTPErrorResponse(
        403,
        {
          message:
            "You do not have permission to read this project's on-call time logs.",
        },
        {},
      );
    });

    render(<OnCallDutyTimeLogTable projectId={PROJECT_ID} />);

    expect(
      await screen.findByText(
        "You do not have permission to read this project's on-call time logs.",
        { exact: false },
      ),
    ).toBeInTheDocument();
    expect(postMock).toHaveBeenCalledTimes(1);
  });

  test("nobody on call in the range: the table says there is nothing to show", async () => {
    postMock.mockImplementation(async (): Promise<HTTPResponse<JSONObject>> => {
      return new HTTPResponse<JSONObject>(200, { users: [] }, {});
    });

    render(<OnCallDutyTimeLogTable projectId={PROJECT_ID} />);

    await waitFor(() => {
      expect(postMock).toHaveBeenCalledTimes(1);
    });
    expect(await screen.findByText("Pick the past week")).toBeInTheDocument();
    expect(
      screen.getAllByText(/no on-call policy time logs/i).length,
    ).toBeGreaterThan(0);
    expect(screen.queryByText("Ada Lovelace")).not.toBeInTheDocument();
  });
});
