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
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * A CUSTOM CHANNEL THAT IS TURNED OFF ON HOW TO REACH ME (#20730): it stays
 * in everybody's rules. The page names it, marks its step as not sent right
 * now, says who can turn it on, offers it for no new step, and saves the
 * ladder with the step in it. The page and its reads are the real ones; the
 * server is stood in for.
 */

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationRule/OnCallRulesTabs",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/TestPageCard",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/PushNotificationsTurnedOff",
  () => {
    return {
      __esModule: true,
      usePushNotificationsTurnedOff: () => {
        return false;
      },
    };
  },
);

jest.mock("../../../UI/Utils/ServerSending", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Utils/ServerSending",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    useProjectCanSend: () => {
      return null;
    },
  };
});

import HowToReachMe from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationRule/HowToReachMe";
import {
  NOT_SENT_RIGHT_NOW,
  STEPS_NOT_SENT_NOW_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationRule/PagingLadder/StepsNotSentNow";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import UserEmail from "../../../Models/DatabaseModels/UserEmail";
import UserNotificationRule from "../../../Models/DatabaseModels/UserNotificationRule";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import NotificationRuleType from "../../../Types/NotificationRule/NotificationRuleType";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import { withoutIsolates } from "../../../UI/Utils/CodeReadsAsWritten";
import LeaveGuard from "../../../UI/Utils/LeaveGuard";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import UserUtil from "../../../UI/Utils/User";

const ME: string = "a0000000-0000-4000-8000-000000000001";
const ANA: string = "a0000000-0000-4000-8000-0000000000a1";
const PROJECT: string = "8f2a1b3c-4d5e-4f60-9a7b-1c2d3e4f5a6b";
const CRITICAL: string = "b0000000-0000-4000-8000-000000000001";
const EMAIL: string = "c0000000-0000-4000-8000-000000000001";
const CHANNEL: string = "c0000000-0000-4000-8000-00000000000c";

const EMAIL_LINE: string = "Email: me@example.com";
const CHANNEL_LINE: string = "Custom channel: Company app";

// What the server says of the channels that are on: null for no answer.
let turnedOn: Array<JSONObject> | null = [];
let saved: Array<JSONObject> = [];

// Email at once, and the channel after ten minutes, on every card.
const RULES: Array<JSONObject> = [
  NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
  NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE,
].flatMap(
  (ruleType: NotificationRuleType, index: number): Array<JSONObject> => {
    const rule: JSONObject = {
      ruleType: ruleType,
      incidentSeverityId: CRITICAL,
      isOptOut: false,
      pushNotificationLevel: "Critical",
      repeatEveryMinutes: 0,
    };

    return [
      {
        ...rule,
        _id: `d0000000-0000-4000-8000-0000000000${index}1`,
        userEmailId: EMAIL,
        notifyAfterMinutes: 0,
      },
      {
        ...rule,
        _id: `d0000000-0000-4000-8000-0000000000${index}2`,
        customNotificationChannelId: CHANNEL,
        customNotificationChannel: { name: "Company app" },
        notifyAfterMinutes: 10,
      },
    ];
  },
);

const ROWS: Array<[{ new (): BaseModel }, Array<JSONObject>]> = [
  [IncidentSeverity, [{ _id: CRITICAL, name: "Critical Incident" }]],
  [UserEmail, [{ _id: EMAIL, email: "me@example.com", isVerified: true }]],
  [UserNotificationRule, RULES],
];

const settle: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });
};

const open: (props?: Record<string, unknown>) => Promise<void> = async (
  props?: Record<string, unknown>,
): Promise<void> => {
  render(
    <MemoryRouter>
      <HowToReachMe userPreferencesKeyPrefix="test" {...(props || {})} />
    </MemoryRouter>,
  );
  await screen.findByTestId("paging-ladder");
  await settle();
};

// Each step by its method, and whether it is marked as not sent.
const steps: () => Array<[string, boolean]> = (): Array<[string, boolean]> => {
  return screen
    .getAllByTestId("paging-ladder-step")
    .map((row: HTMLElement): [string, boolean] => {
      const mark: HTMLElement | null = within(row).queryByTestId(
        "paging-ladder-not-sent-now-mark",
      );

      return [
        within(row).getByTestId("paging-ladder-method").textContent || "",
        mark?.textContent === NOT_SENT_RIGHT_NOW,
      ];
    });
};

const notice: () => string | null = (): string | null => {
  const said: HTMLElement | null = screen.queryByTestId(
    `${STEPS_NOT_SENT_NOW_TEST_ID}-turned-off`,
  );

  return said && withoutIsolates(said.textContent || "");
};

beforeEach(() => {
  turnedOn = [];
  saved = [];
  LeaveGuard.reset();
  window.history.replaceState({}, "", `/dashboard/${PROJECT}/user-settings`);
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT));
  jest.spyOn(UserUtil, "getUserId").mockReturnValue(new ObjectID(ME));
  jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(false);
  jest.spyOn(ModelAPI, "getItem").mockResolvedValue(null);
  jest
    .spyOn(ModelAPI, "getList")
    .mockImplementation(async (data: unknown): Promise<never> => {
      const { modelType } = data as { modelType: { new (): BaseModel } };
      const rows: Array<JSONObject> =
        ROWS.find(([of]: [{ new (): BaseModel }, Array<JSONObject>]) => {
          return of === modelType;
        })?.[1] || [];

      return {
        data: BaseModel.fromJSONArray(rows, modelType),
        count: rows.length,
        skip: 0,
        limit: rows.length,
      } as never;
    });
  jest
    .spyOn(API, "post")
    .mockImplementation(async (options: unknown): Promise<never> => {
      const { url, data } = options as {
        url: { toString(): string };
        data: JSONObject;
      };

      if (url.toString().endsWith("/paging-ladder/apply")) {
        saved.push(data);
        return new HTTPResponse(200, {}, {}) as never;
      }

      expect(url.toString()).toMatch(
        /\/custom-notification-channel\/available$/,
      );

      return (
        turnedOn
          ? new HTTPResponse(200, { channels: turnedOn }, {})
          : new HTTPErrorResponse(503, {}, {})
      ) as never;
    });
});

afterEach(() => {
  cleanup();
  LeaveGuard.reset();
  jest.restoreAllMocks();
});

describe("a custom channel that is turned off, on How to Reach Me", () => {
  test("is named, marked as not sent, and said to be off, with who can turn it on", async () => {
    await open();

    expect(steps()).toEqual([
      [EMAIL_LINE, false],
      [CHANNEL_LINE, true],
    ]);
    expect(notice()).toBe(
      "Company app is turned off on this server, so its steps are not sent. Ask your server's admin to turn it on.",
    );
  });

  test("tells a master admin where to turn it on", async () => {
    jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(true);
    await open();

    expect(notice()).toBe(
      "Company app is turned off on this server, so its steps are not sent. Turn it on in the Admin Dashboard. Open Admin Dashboard",
    );
    expect(
      screen.getByRole("link", { name: "Open Admin Dashboard" }),
    ).toHaveAttribute(
      "href",
      expect.stringMatching(/\/admin\/settings\/custom-channels$/),
    );
  });

  test("is offered for no new step, and stays in a ladder that is saved", async () => {
    await open();

    fireEvent.click(screen.getByTestId("paging-ladder-add-step-button"));
    expect(
      screen
        .getAllByTestId(/^paging-ladder-add-option-/)
        .map((option: HTMLElement): string => {
          return option.textContent || "";
        }),
    ).toEqual([EMAIL_LINE]);
    fireEvent.click(
      screen.getByTestId(`paging-ladder-add-option-userEmailId:${EMAIL}`),
    );
    await settle();

    fireEvent.click(screen.getByTestId("paging-ladder-save"));
    await waitFor(() => {
      expect(saved).toHaveLength(1);
    });

    expect(
      (saved[0]!["steps"] as Array<JSONObject>).map(
        (step: JSONObject): Array<unknown> => {
          return [step["methodId"], step["notifyAfterMinutes"]];
        },
      ),
    ).toEqual([
      [EMAIL, 0],
      [CHANNEL, 10],
      [EMAIL, expect.any(Number)],
    ]);
    await settle();
  });

  test("is named and marked for an administrator who looks at a member's ladder", async () => {
    await open({
      userId: new ObjectID(ANA),
      person: { displayName: "Ana Lopez", firstName: "Ana" },
      notificationMethods: [
        {
          methodType: "Email",
          methodId: EMAIL,
          maskedIdentifier: "a•••@example.com",
          isVerified: true,
        },
      ],
      isEditable: true,
    });

    expect(steps()).toEqual([
      ["Email: a•••@example.com", false],
      [CHANNEL_LINE, true],
    ]);
    expect(notice()).toContain("Company app is turned off on this server");
  });
});

test.each([
  ["is on", [{ _id: CHANNEL, name: "Company app" }]],
  ["may be on, as the server does not say", null],
])(
  "a custom channel that %s is named, and not said to be off",
  async (_state: string, channels: Array<JSONObject> | null) => {
    turnedOn = channels;
    await open();

    expect(steps()).toEqual([
      [EMAIL_LINE, false],
      [CHANNEL_LINE, false],
    ]);
    expect(notice()).toBeNull();
  },
);
