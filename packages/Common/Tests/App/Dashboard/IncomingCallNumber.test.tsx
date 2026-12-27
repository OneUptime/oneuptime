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
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * WHICH PHONE RINGS FOR INCOMING CALLS (#13129).
 *
 * An incoming call policy rings a person on the oldest number they verified
 * on this page, else on the oldest one they verified for call notifications,
 * else not at all. The page says which it is and offers one step to have
 * another phone ring.
 *
 * These draw the page with the real list, form and code dialog. Behind them
 * stands a server of two lists that filters, sorts and limits as it is asked
 * to, so a page that asks for the wrong number says the wrong one.
 */

const postMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const createOrUpdateMock: MockFunction = getJestMockFunction();
const deleteItemMock: MockFunction = getJestMockFunction();

/*
 * The arrow wrappers are load bearing: jest.mock is hoisted above the
 * compiled requires, so the consts above are still in their temporal dead
 * zone when the factory body runs.
 */
jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<any>) => {
        return postMock(...args);
      },
      getFriendlyMessage: (error: unknown) => {
        return error instanceof Error ? error.message : "Something went wrong";
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
      createOrUpdate: (...args: Array<any>) => {
        return createOrUpdateMock(...args);
      },
      deleteItem: (...args: Array<any>) => {
        return deleteItemMock(...args);
      },
    },
  };
});

// The reader's language, and its words where that is not English.
let pageLanguage: string = "en";
let pageWords: Record<string, string> = {};

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return pageWords[key] ?? options?.defaultValue ?? key;
        },
        i18n: { language: pageLanguage, resolvedLanguage: pageLanguage },
      };
    },
  };
});

import IncomingCallNumber, {
  RINGING_NUMBER_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/IncomingCallNumber";
import { NOTIFICATION_CHANNEL_OFF_PANEL_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/NotificationChannelOffPanel";
import ProjectNotificationChannelsStore from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/ProjectNotificationChannels";
import { ProjectNotificationChannel } from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/ProjectNotificationChannelsCopy";
import UserCall from "../../../Models/DatabaseModels/UserCall";
import UserIncomingCallNumber from "../../../Models/DatabaseModels/UserIncomingCallNumber";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import Phone from "../../../Types/Phone";
import { PAGE_SKELETON_TEST_ID } from "../../../UI/Components/Page/PageSkeleton";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import { getProjectPermissionsStorageKey } from "../../../UI/Utils/Permission";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

const USER_ID: string = "aaaaaaaa-1111-4111-8111-111111111111";
const PROJECT_ID: string = "dddddddd-4444-4444-8444-444444444444";

const DESK: string = "+15551230101";
const MOBILE: string = "+15551230102";
const HOME: string = "+15551230103";

const EMPTY_ACTION: string = "empty-table-create-button";
// How a button that adds a number begins.
const ADDS: RegExp = /^(Add|Use) /;

interface Held {
  phone: string;
  isVerified: boolean;
}

type AnyNumber = UserCall | UserIncomingCallNumber;

// What the server holds of the person, in the order it was added.
let callNumbers: Array<UserCall> = [];
let ownNumbers: Array<UserIncomingCallNumber> = [];

let added: number = 0;

const toRow: <T extends AnyNumber>(
  modelType: { new (): T },
  held: Held,
) => T = <T extends AnyNumber>(modelType: { new (): T }, held: Held): T => {
  added++;
  const row: T = new modelType();
  row.id = new ObjectID(
    `11111111-7777-4777-8777-${added.toString().padStart(12, "0")}`,
  );
  row.phone = new Phone(held.phone);
  row.isVerified = held.isVerified;
  row.createdAt = new Date(Date.UTC(2026, 0, added));
  return row;
};

const theServerHolds: (own: Array<Held>, forCalls: Array<Held>) => void = (
  own: Array<Held>,
  forCalls: Array<Held>,
): void => {
  callNumbers = forCalls.map((held: Held) => {
    return toRow(UserCall, held);
  });
  ownNumbers = own.map((held: Held) => {
    return toRow(UserIncomingCallNumber, held);
  });
};

// The two lists, read as they are asked for. The order they are held in is the wrong one.
const answerList: (request: any) => Promise<JSONObject> = async (
  request: any,
): Promise<JSONObject> => {
  const held: Array<AnyNumber> =
    request.modelType === UserCall ? callNumbers : ownNumbers;
  const isAscending: boolean = request.sort?.createdAt === SortOrder.Ascending;

  const rows: Array<AnyNumber> = held
    .filter((row: AnyNumber) => {
      return (
        request.query.isVerified === undefined ||
        request.query.isVerified === row.isVerified
      );
    })
    .sort((a: AnyNumber, b: AnyNumber) => {
      const age: number = a.createdAt!.getTime() - b.createdAt!.getTime();
      return isAscending ? age : -age;
    });

  return {
    data: rows.slice(0, request.limit) as never,
    count: rows.length,
    skip: 0,
    limit: request.limit,
  };
};

const signIn: () => void = (): void => {
  localStorage.setItem("user_id", USER_ID);
  localStorage.setItem("is_master_admin", "false");
  sessionStorage.setItem("current_project_id", PROJECT_ID);
  localStorage.setItem(
    "global_permissions",
    JSON.stringify({
      _type: "UserGlobalAccessPermission",
      projectIds: [],
      globalPermissions: [
        Permission.Public,
        Permission.User,
        Permission.CurrentUser,
      ],
    }),
  );
  localStorage.setItem(
    getProjectPermissionsStorageKey(PROJECT_ID)!,
    JSON.stringify({
      projectId: PROJECT_ID,
      permissions: [{ permission: Permission.ProjectMember }],
    }),
  );
};

const withSms: (isOn: boolean) => void = (isOn: boolean): void => {
  ProjectNotificationChannelsStore.reset();
  ProjectNotificationChannelsStore.setFetcher(async () => {
    return {
      [ProjectNotificationChannel.SMS]: isOn,
      [ProjectNotificationChannel.Call]: true,
      [ProjectNotificationChannel.WhatsApp]: false,
      [ProjectNotificationChannel.Telegram]: false,
    };
  });
};

const settle: () => Promise<void> = async (): Promise<void> => {
  await act(async (): Promise<void> => {
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 0);
    });
  });
};

// The page, once it has drawn the numbers here or said that there are none.
const openPage: () => Promise<void> = async (): Promise<void> => {
  render(<IncomingCallNumber />);

  await waitFor(() => {
    expect(
      screen.queryAllByTestId("row-actions").length +
        screen.queryAllByTestId(/-no-items$/).length,
    ).toBeGreaterThan(0);
  });
  await settle();
};

const said: () => string = (): string => {
  return document.body.textContent || "";
};

// Everything on the page that adds a number.
const waysToAdd: () => Array<string> = (): Array<string> => {
  return screen
    .queryAllByRole("button")
    .filter((button: HTMLElement) => {
      return (
        button.getAttribute("data-testid") === EMPTY_ACTION ||
        ADDS.test((button.textContent || "").trim())
      );
    })
    .map((button: HTMLElement) => {
      return (button.textContent || "").trim();
    });
};

const phoneField: () => HTMLElement | null = (): HTMLElement | null => {
  return screen.queryByPlaceholderText("+11234567890");
};

const press: (element: HTMLElement) => Promise<void> = async (
  element: HTMLElement,
): Promise<void> => {
  await act(async (): Promise<void> => {
    fireEvent.click(element);
  });
};

// The one button of the empty list, its form filled in and saved.
const addNumber: (phone: string) => Promise<void> = async (
  phone: string,
): Promise<void> => {
  await press(screen.getByTestId(EMPTY_ACTION));

  const field: HTMLElement = await screen.findByPlaceholderText("+11234567890");
  fireEvent.change(field, { target: { value: phone } });
  fireEvent.blur(field);

  await press(screen.getByTestId("modal-footer-submit-button"));

  await waitFor(() => {
    expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
  });
  await settle();
};

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  PermissionGate.clearPermissionPropsCache();
  signIn();
  withSms(true);

  pageLanguage = "en";
  pageWords = {};

  added = 0;
  theServerHolds([], []);

  getListMock.mockReset();
  getListMock.mockImplementation(answerList);

  // As the server does: one that is verified for calls is verified at once.
  createOrUpdateMock.mockReset();
  createOrUpdateMock.mockImplementation(
    async (request: any): Promise<unknown> => {
      const phone: string = request.model.phone.toString();
      const row: UserIncomingCallNumber = toRow(UserIncomingCallNumber, {
        phone,
        isVerified: callNumbers.some((held: UserCall) => {
          return held.isVerified && held.phone?.toString() === phone;
        }),
      });
      ownNumbers.push(row);

      return new HTTPResponse(
        200,
        {
          _id: row.id!.toString(),
          phone: { _type: "Phone", value: phone },
          isVerified: row.isVerified!,
        },
        {},
      );
    },
  );

  deleteItemMock.mockReset();
  deleteItemMock.mockImplementation(async (request: any): Promise<void> => {
    ownNumbers = ownNumbers.filter((row: UserIncomingCallNumber) => {
      return row.id!.toString() !== request.id.toString();
    });
  });

  postMock.mockReset();
  postMock.mockImplementation(async (request: any): Promise<unknown> => {
    if (request.url.toString().endsWith("/verify")) {
      for (const row of ownNumbers) {
        row.isVerified = true;
      }

      return new HTTPResponse(200, {}, {});
    }

    return new HTTPResponse(
      200,
      {
        isVerified: false,
        codeState: "active",
        codeSentAt: new Date().toISOString(),
        codeExpiresAt: new Date(Date.now() + 15 * 60 * 1000).toISOString(),
        resendAvailableInSeconds: 60,
        cannotSendReason: null,
      },
      {},
    );
  });
});

afterEach(() => {
  cleanup();
  ProjectNotificationChannelsStore.setFetcher(null);
  ProjectNotificationChannelsStore.reset();
});

describe("which phone rings", () => {
  const verified: (phone: string) => Held = (phone: string): Held => {
    return { phone, isVerified: true };
  };
  const waiting: (phone: string) => Held = (phone: string): Held => {
    return { phone, isVerified: false };
  };

  test.each<{
    case: string;
    forCalls: Array<Held>;
    title: string;
    description: string;
    action: string;
  }>([
    {
      case: "no number anywhere",
      forCalls: [],
      title: "Incoming calls ring none of your phones",
      description: "Add a number, so that callers can reach you.",
      action: "Add Phone Number",
    },
    {
      case: "one for calls that was never verified",
      forCalls: [waiting(DESK)],
      title: "Incoming calls ring none of your phones",
      description: "Add a number, so that callers can reach you.",
      action: "Add Phone Number",
    },
    {
      case: "one for calls",
      forCalls: [verified(DESK)],
      title: `Incoming calls ring ${DESK}`,
      description: "It is your number for call notifications.",
      action: "Use Another Number",
    },
    {
      case: "several for calls: the oldest",
      forCalls: [verified(DESK), verified(MOBILE)],
      title: `Incoming calls ring ${DESK}`,
      description: "It is your number for call notifications.",
      action: "Use Another Number",
    },
    {
      case: "several for calls: the oldest that is verified",
      forCalls: [waiting(DESK), verified(MOBILE), verified(HOME)],
      title: `Incoming calls ring ${MOBILE}`,
      description: "It is your number for call notifications.",
      action: "Use Another Number",
    },
  ])(
    "no number here, $case",
    async (expected: {
      forCalls: Array<Held>;
      title: string;
      description: string;
      action: string;
    }) => {
      theServerHolds([], expected.forCalls);
      await openPage();

      expect(screen.getByText(expected.title)).toBeInTheDocument();
      expect(screen.getByText(expected.description)).toBeInTheDocument();
      // One step, and only one.
      expect(waysToAdd()).toEqual([expected.action]);
      expect(screen.queryByTestId(RINGING_NUMBER_TEST_ID)).toBeNull();
    },
  );

  test.each<{
    case: string;
    own: Array<Held>;
    forCalls: Array<Held>;
    sentence: string;
  }>([
    {
      case: "verified",
      own: [verified(MOBILE)],
      forCalls: [],
      sentence: `Incoming calls ring ${MOBILE}. To use another phone, delete this number and add the other one.`,
    },
    {
      case: "verified: it comes before the one for calls",
      own: [verified(MOBILE)],
      forCalls: [verified(DESK)],
      sentence: `Incoming calls ring ${MOBILE}. To use another phone, delete this number and add the other one.`,
    },
    {
      case: "waiting for its code",
      own: [waiting(MOBILE)],
      forCalls: [],
      sentence:
        "Incoming calls ring none of your phones until you verify the number below.",
    },
    {
      case: "waiting for its code: the one for calls rings until then",
      own: [waiting(MOBILE)],
      forCalls: [verified(DESK)],
      sentence: `Incoming calls ring ${DESK}, your number for call notifications, until you verify the number below.`,
    },
    {
      case: "two, the older one waiting: the verified one",
      own: [waiting(HOME), verified(MOBILE)],
      forCalls: [verified(DESK)],
      sentence: `Incoming calls ring ${MOBILE}. To use another phone, delete this number and add the other one.`,
    },
    {
      case: "two, both verified: the oldest",
      own: [verified(HOME), verified(MOBILE)],
      forCalls: [],
      sentence: `Incoming calls ring ${HOME}. To use another phone, delete this number and add the other one.`,
    },
  ])(
    "a number here, $case",
    async (expected: {
      own: Array<Held>;
      forCalls: Array<Held>;
      sentence: string;
    }) => {
      theServerHolds(expected.own, expected.forCalls);
      await openPage();

      expect(screen.getByTestId(RINGING_NUMBER_TEST_ID).textContent).toBe(
        expected.sentence,
      );
      // A person has one number here: a second is refused, so none is offered.
      expect(waysToAdd()).toEqual([]);

      // Each number is listed, and only one that waits for its code has Verify.
      expect(screen.getAllByTestId("row-actions")).toHaveLength(
        expected.own.length,
      );
      expect(screen.queryAllByRole("button", { name: "Verify" })).toHaveLength(
        expected.own.filter((held: Held) => {
          return !held.isVerified;
        }).length,
      );
    },
  );

  test("read right to left, the number keeps its plus in front", async () => {
    pageLanguage = "fa";
    pageWords = readDashboardLocale("fa");
    const inPersian: (sentence: string, phone: string) => string = (
      sentence: string,
      phone: string,
    ): string => {
      // An isolate that reads left to right, among the page's own words.
      return pageWords[sentence]!.replace(
        "{{phoneNumber}}",
        `\u2066${phone}\u2069`,
      );
    };

    theServerHolds([], [verified(DESK)]);
    await openPage();
    expect(
      screen.getByText(inPersian("Incoming calls ring {{phoneNumber}}", DESK)),
    ).toBeInTheDocument();

    cleanup();
    theServerHolds([verified(MOBILE)], []);
    await openPage();
    expect(screen.getByTestId(RINGING_NUMBER_TEST_ID).textContent).toBe(
      inPersian(
        "Incoming calls ring {{phoneNumber}}. To use another phone, delete this number and add the other one.",
        MOBILE,
      ),
    );
  });

  test("the person's own numbers in this project are asked for, and no others", async () => {
    await openPage();

    for (const modelType of [UserCall, UserIncomingCallNumber]) {
      const asked: Array<any> = getListMock.mock.calls
        .map((call: Array<any>) => {
          return call[0];
        })
        .filter((request: any) => {
          return request.modelType === modelType;
        });

      expect(asked).toHaveLength(1);
      expect(asked[0].query.projectId.toString()).toBe(PROJECT_ID);
      expect(asked[0].query.userId.toString()).toBe(USER_ID);
    }
  });

  test("nothing is said before it is known, and a failed read can be tried again", async () => {
    theServerHolds([], [verified(DESK)]);

    let refuse: (error: Error) => void = (): void => {};
    getListMock.mockImplementationOnce((): Promise<unknown> => {
      return new Promise<unknown>(
        (_resolve: unknown, reject: (error: Error) => void): void => {
          refuse = reject;
        },
      );
    });

    render(<IncomingCallNumber />);
    await settle();
    expect(screen.getByTestId(PAGE_SKELETON_TEST_ID)).toBeInTheDocument();
    expect(said()).not.toContain("Incoming calls ring");
    expect(waysToAdd()).toEqual([]);

    await act(async (): Promise<void> => {
      refuse(new Error("The server could not be reached."));
    });
    expect(said()).toContain("The server could not be reached.");
    expect(said()).not.toContain("Incoming calls ring");

    await press(screen.getByRole("button", { name: /Refresh|Try again/ }));
    expect(
      await screen.findByText(`Incoming calls ring ${DESK}`),
    ).toBeInTheDocument();
  });

  test("while SMS is off the page still says which phone rings, and offers no other", async () => {
    withSms(false);
    theServerHolds([], [verified(DESK)]);
    await openPage();

    expect(screen.getByText(`Incoming calls ring ${DESK}`)).toBeInTheDocument();
    expect(waysToAdd()).toEqual([]);
    expect(
      screen.getByTestId(NOTIFICATION_CHANNEL_OFF_PANEL_TEST_ID),
    ).toBeInTheDocument();
  });
});

describe("having another phone ring", () => {
  test("a new number asks for its code, and rings once it is verified", async () => {
    theServerHolds([], [{ phone: DESK, isVerified: true }]);
    await openPage();
    await addNumber(MOBILE);

    const sent: UserIncomingCallNumber =
      createOrUpdateMock.mock.calls[0]![0].model;
    expect(sent.phone?.toString()).toBe(MOBILE);
    expect(sent.userId?.toString()).toBe(USER_ID);
    expect(sent.projectId?.toString()).toBe(PROJECT_ID);

    // Until it is verified, the number for calls rings.
    expect(screen.getByTestId(RINGING_NUMBER_TEST_ID)).toHaveTextContent(
      `Incoming calls ring ${DESK}, your number for call notifications, until you verify the number below.`,
    );

    const code: HTMLElement = await screen.findByTestId(
      "verification-code-input",
    );
    fireEvent.change(code, { target: { value: "424242" } });
    await press(screen.getByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(screen.getByTestId(RINGING_NUMBER_TEST_ID)).toHaveTextContent(
        `Incoming calls ring ${MOBILE}. To use another phone, delete this number and add the other one.`,
      );
    });
    expect(screen.queryByTestId("verification-code-input")).toBeNull();
  });

  test("a number that is verified for calls rings at once, without a code (#11675)", async () => {
    theServerHolds(
      [],
      [
        { phone: DESK, isVerified: true },
        { phone: MOBILE, isVerified: true },
      ],
    );
    await openPage();
    await addNumber(MOBILE);

    await waitFor(() => {
      expect(screen.getByTestId(RINGING_NUMBER_TEST_ID)).toHaveTextContent(
        `Incoming calls ring ${MOBILE}. To use another phone, delete this number and add the other one.`,
      );
    });
    expect(screen.queryByTestId("verification-code-input")).toBeNull();
    expect(postMock).not.toHaveBeenCalled();
  });

  test("the form closed without saving adds nothing, and opens again", async () => {
    theServerHolds([], [{ phone: DESK, isVerified: true }]);
    await openPage();

    for (let time: number = 0; time < 2; time++) {
      expect(phoneField()).toBeNull();
      await press(screen.getByTestId(EMPTY_ACTION));
      expect(
        await screen.findByPlaceholderText("+11234567890"),
      ).toBeInTheDocument();
      await press(screen.getByTestId("modal-footer-close-button"));
      await waitFor(() => {
        expect(phoneField()).toBeNull();
      });
    }

    expect(createOrUpdateMock).not.toHaveBeenCalled();
    expect(screen.getByText(`Incoming calls ring ${DESK}`)).toBeInTheDocument();
  });

  test("with the number here deleted, the page says which one rings now", async () => {
    theServerHolds(
      [{ phone: MOBILE, isVerified: true }],
      [{ phone: DESK, isVerified: true }],
    );
    await openPage();

    const [row] = screen.getAllByTestId("row-actions");
    const more: HTMLElement | null = within(row!).queryByTestId(
      "row-actions-more-button",
    );
    if (more) {
      await press(more);
    }
    await press(
      more
        ? screen.getByRole("menuitem", { name: "Delete" })
        : within(row!).getByRole("button", { name: "Delete" }),
    );
    await press(screen.getByTestId("modal-footer-submit-button"));

    expect(
      await screen.findByText(`Incoming calls ring ${DESK}`),
    ).toBeInTheDocument();
    expect(ownNumbers).toEqual([]);
    expect(waysToAdd()).toEqual(["Use Another Number"]);
  });
});
