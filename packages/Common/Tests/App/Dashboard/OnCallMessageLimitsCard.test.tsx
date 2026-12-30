import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import i18next from "i18next";
import React from "react";
import { initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import Project from "../../../Models/DatabaseModels/Project";
import { JSONObject } from "../../../Types/JSON";
import { withPlainSpaces } from "../../../Types/NoBreakSpaces";
import ObjectID from "../../../Types/ObjectID";
import {
  MOST_ON_CALL_LIMIT_MINUTES,
  MOST_ON_CALL_MESSAGES,
} from "../../../Types/OnCallDutyPolicy/OnCallMessageLimit";
import Permission from "../../../Types/Permission";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";
import OnCallMessageLimitsCard from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/MessageLimits/OnCallMessageLimitsCard";
import {
  ON_CALL_MESSAGE_LIMITS_TEST_ID,
  OnCallMessageLimitsCopy,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/MessageLimits/OnCallMessageLimitsCopy";
import OnCallMessageLimits from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/Settings/MessageLimits";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import {
  DASHBOARD_LANGUAGES,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * HOW MANY SMS MESSAGES AND CALLS AN ALERT STORM SENDS ONE PERSON, AS A
 * PROJECT SETS IT (issue #14381).
 *
 * On-Call Duty -> Settings -> SMS & Call Limits: the real card, over the
 * project and its severities stood in for. What is pinned is what a person
 * sees and what is saved:
 *
 *   - one switch, off until someone turns it on, and nothing under it while
 *     it is off;
 *   - on, sensible numbers are filled in and the most severe severity of
 *     incidents and of alerts gets through, with nothing left to do;
 *   - each change saves at once and alone, says so, and goes back with the
 *     reason when it is refused;
 *   - a severity that was archived is not offered, and one that is still
 *     picked stays in sight; with none picked the card says what that means;
 *   - with SMS and calls off in the project it says there is nothing to
 *     limit yet, and where they are turned on;
 *   - anyone but a Project Owner or Admin sees it locked;
 *   - in the reader's language.
 */

// As in a browser on a desktop, where react-select keeps the focus on its input.
jest.mock("react-select", () => {
  const createEvent: Document["createEvent"] = document.createEvent;

  document.createEvent = ((type: string): Event => {
    if (type === "TouchEvent") {
      throw new Error("No touch screen here.");
    }

    return createEvent.call(document, type);
  }) as Document["createEvent"];

  try {
    return jest.requireActual("react-select");
  } finally {
    document.createEvent = createEvent;
  }
});

const PROJECT_ID: ObjectID = new ObjectID(
  "14381000-2b4d-4e5f-8a9b-0c1d2e3f4a5b",
);

const SEV_1: string = "14381000-0000-4000-8000-0000000000a1";
const SEV_2: string = "14381000-0000-4000-8000-0000000000a2";
const OLD_SEV: string = "14381000-0000-4000-8000-0000000000a3";
const HIGH: string = "14381000-0000-4000-8000-0000000000b1";
const LOW: string = "14381000-0000-4000-8000-0000000000b2";

const SWITCH: string = `${ON_CALL_MESSAGE_LIMITS_TEST_ID}-switch`;
const NUMBERS: string = `${ON_CALL_MESSAGE_LIMITS_TEST_ID}-numbers`;
const SEVERITIES: string = `${ON_CALL_MESSAGE_LIMITS_TEST_ID}-severities`;
const SMS: string = `${NUMBERS}-onCallSmsLimit`;
const CALLS: string = `${NUMBERS}-onCallPhoneCallLimit`;
const MINUTES: string = `${NUMBERS}-onCallLimitMinutes`;
const OF_INCIDENTS: string = `${SEVERITIES}-IncidentSeverity`;
const OF_ALERTS: string = `${SEVERITIES}-AlertSeverity`;

type Stored = {
  limitOnCallSmsAndCalls?: boolean | undefined;
  onCallSmsLimit?: number | undefined;
  onCallPhoneCallLimit?: number | undefined;
  onCallLimitMinutes?: number | undefined;
  onCallLimitExemptSeverityIds?: Array<string> | undefined;
  enableSmsNotifications?: boolean | undefined;
  enableCallNotifications?: boolean | undefined;
};

type SeverityRow = {
  _id: string;
  name: string;
  order: number;
  color: string;
  isArchived: boolean;
};

// What the project holds, as the card reads it.
let stored: Stored;
let incidentSeverities: Array<SeverityRow>;
let alertSeverities: Array<SeverityRow>;
let getItemSpy: jest.SpyInstance;
let getListSpy: jest.SpyInstance;
let updateSpy: jest.SpyInstance;

function severity(
  id: string,
  name: string,
  order: number,
  data: { isArchived: boolean } = { isArchived: false },
): SeverityRow {
  return { _id: id, name, order, color: "#dc2626", ...data };
}

function grant(permissions: Array<Permission>): void {
  jest.spyOn(PermissionUtil, "getAllPermissions").mockReturnValue(permissions);
}

async function flush(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
  });
}

async function renderCard(): Promise<void> {
  await act(async () => {
    render(
      <MemoryRouter>
        <OnCallMessageLimitsCard projectId={PROJECT_ID} />
      </MemoryRouter>,
    );
  });
  await flush();
  await screen.findByTestId(SWITCH);
}

async function flip(): Promise<void> {
  await act(async () => {
    fireEvent.click(screen.getByTestId(SWITCH));
  });
  await flush();
  await flush();
}

function plainText(element: HTMLElement): string {
  return withoutIsolateMarks(withPlainSpaces(element.textContent || ""));
}

function pickerInput(testId: string): HTMLElement {
  return within(screen.getByTestId(testId)).getByRole("combobox", {
    hidden: true,
  });
}

// What a picker of one value shows: not its label, nor what it reads out.
function shown(testId: string): string {
  const drawn: HTMLElement = screen
    .getByTestId(testId)
    .cloneNode(true) as HTMLElement;

  drawn.firstElementChild!.remove();

  for (const readOut of Array.from(drawn.querySelectorAll("[aria-live]"))) {
    readOut.remove();
  }

  return plainText(drawn);
}

async function open(testId: string): Promise<Array<HTMLElement>> {
  await act(async () => {
    fireEvent.focus(pickerInput(testId));
    fireEvent.keyDown(pickerInput(testId), { key: "ArrowDown", keyCode: 40 });
  });

  return screen.findAllByRole("option");
}

async function choices(testId: string): Promise<Array<string>> {
  const texts: Array<string> = (await open(testId)).map(plainText);

  await act(async () => {
    fireEvent.keyDown(pickerInput(testId), { key: "Escape", keyCode: 27 });
  });

  return texts;
}

async function pick(testId: string, text: string): Promise<void> {
  const option: HTMLElement | undefined = (await open(testId)).find(
    (candidate: HTMLElement): boolean => {
      return plainText(candidate).startsWith(text);
    },
  );

  expect(option).toBeDefined();

  await act(async () => {
    fireEvent.click(option!);
  });
  await flush();
  await flush();
}

// The severities of one kind that get through, by the button that takes each off.
function picked(testId: string): Array<string> {
  return within(screen.getByTestId(testId))
    .queryAllByRole("button", { name: /^Remove / })
    .map((button: HTMLElement): string => {
      return withoutIsolateMarks(
        button.getAttribute("aria-label") || "",
      ).replace("Remove ", "");
    });
}

async function takeOff(testId: string, name: string): Promise<void> {
  await act(async () => {
    fireEvent.click(
      within(screen.getByTestId(testId)).getByRole("button", {
        name: (label: string): boolean => {
          return withoutIsolateMarks(label) === `Remove ${name}`;
        },
      }),
    );
  });
  await flush();
  await flush();
}

function saved(): Array<JSONObject> {
  return updateSpy.mock.calls.map((call: Array<unknown>): JSONObject => {
    return (call[0] as { data: JSONObject }).data;
  });
}

function textOf(testId: string): string {
  return plainText(screen.getByTestId(testId));
}

async function setLanguage(code: string): Promise<void> {
  await act(async (): Promise<void> => {
    await i18next.changeLanguage(code);
  });
}

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: Object.fromEntries(
      DASHBOARD_LANGUAGES.map((code: string) => {
        return [code, { translation: readDashboardLocale(code) }];
      }),
    ),
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

beforeEach(() => {
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest
    .spyOn(PermissionUtil, "getProjectPermissions")
    .mockReturnValue(null as never);
  grant([Permission.ProjectOwner]);
  jest
    .spyOn(API, "getFriendlyMessage")
    .mockImplementation((err: unknown): string => {
      return (err as { message?: string }).message || String(err);
    });

  stored = {
    limitOnCallSmsAndCalls: true,
    onCallSmsLimit: 10,
    onCallPhoneCallLimit: 5,
    onCallLimitMinutes: 5,
    enableSmsNotifications: true,
    enableCallNotifications: true,
  };
  incidentSeverities = [
    severity(OLD_SEV, "Sev 0", 1, { isArchived: true }),
    severity(SEV_1, "Sev 1", 2),
    severity(SEV_2, "Sev 2", 3),
  ];
  alertSeverities = [
    severity(HIGH, "Page now", 1),
    severity(LOW, "Can wait", 2),
  ];

  getItemSpy = jest.spyOn(ModelAPI, "getItem").mockImplementation((async () => {
    const project: Project = new Project();
    project.id = PROJECT_ID;
    Object.assign(project, stored);

    return project;
  }) as never);
  getListSpy = jest
    .spyOn(ModelAPI, "getList")
    .mockImplementation((async (data: { modelType: unknown }) => {
      const rows: Array<SeverityRow> =
        data.modelType === IncidentSeverity
          ? incidentSeverities
          : alertSeverities;

      return {
        data: rows.map((row: SeverityRow): IncidentSeverity | AlertSeverity => {
          return data.modelType === IncidentSeverity
            ? (IncidentSeverity.fromJSON(
                row as JSONObject,
                IncidentSeverity,
              ) as IncidentSeverity)
            : (AlertSeverity.fromJSON(
                row as JSONObject,
                AlertSeverity,
              ) as AlertSeverity);
        }),
        count: rows.length,
        skip: 0,
        limit: rows.length,
      };
    }) as never);
  updateSpy = jest
    .spyOn(ModelAPI, "updateById")
    .mockImplementation((async (data: { data: JSONObject }) => {
      Object.assign(stored, data.data);
      return undefined;
    }) as never);
});

afterEach(async () => {
  cleanup();
  jest.restoreAllMocks();
  await i18next.changeLanguage("en");
});

describe("off, as every project starts", () => {
  beforeEach(() => {
    stored = { limitOnCallSmsAndCalls: false };
  });

  test("is one switch, that says every page sends all of its messages", async () => {
    await renderCard();

    expect(screen.getByText("SMS & Call Limits")).toBeInTheDocument();
    expect(screen.getByTestId(SWITCH)).toHaveAttribute("aria-checked", "false");
    expect(
      screen.getByRole("switch", {
        name: "Limit SMS and calls per person",
      }),
    ).toBe(screen.getByTestId(SWITCH));
    expect(screen.getByText(OnCallMessageLimitsCopy.switchOff)).toBeVisible();
    // Nothing that does nothing.
    expect(screen.queryByTestId(`${NUMBERS}-row`)).toBeNull();
    expect(screen.queryByTestId(`${SEVERITIES}-row`)).toBeNull();
    expect(updateSpy).not.toHaveBeenCalled();
  });

  test("turned on, has its numbers and the most severe severities filled in, and saves the switch alone", async () => {
    await renderCard();
    await flip();

    await waitFor(() => {
      expect(screen.getByTestId(`${NUMBERS}-row`)).toBeInTheDocument();
    });
    expect(saved()).toEqual([{ limitOnCallSmsAndCalls: true }]);
    expect(screen.getByText(OnCallMessageLimitsCopy.switchOn)).toBeVisible();
    expect(shown(SMS)).toBe("10");
    expect(shown(CALLS)).toBe("5");
    expect(shown(MINUTES)).toBe("5 minutes");
    expect(picked(OF_INCIDENTS)).toEqual(["Sev 1"]);
    expect(picked(OF_ALERTS)).toEqual(["Page now"]);
  });

  test("turned off again, hides what it goes by", async () => {
    stored = { limitOnCallSmsAndCalls: true };

    await renderCard();
    expect(screen.getByTestId(`${NUMBERS}-row`)).toBeInTheDocument();

    await flip();

    await waitFor(() => {
      expect(screen.queryByTestId(`${NUMBERS}-row`)).toBeNull();
    });
    expect(screen.queryByTestId(`${SEVERITIES}-row`)).toBeNull();
    expect(saved()).toEqual([{ limitOnCallSmsAndCalls: false }]);
  });
});

describe("how many, and within how long", () => {
  test("shows what the project has, read once with its severities, the most severe first", async () => {
    stored.onCallSmsLimit = 20;
    stored.onCallPhoneCallLimit = 3;
    stored.onCallLimitMinutes = 15;

    await renderCard();

    expect(getItemSpy).toHaveBeenCalledTimes(1);
    expect(getItemSpy).toHaveBeenCalledWith({
      modelType: Project,
      id: PROJECT_ID,
      select: {
        limitOnCallSmsAndCalls: true,
        onCallSmsLimit: true,
        onCallPhoneCallLimit: true,
        onCallLimitMinutes: true,
        onCallLimitExemptSeverityIds: true,
        enableSmsNotifications: true,
        enableCallNotifications: true,
        enableWhatsAppNotifications: true,
        enableTelegramNotifications: true,
      },
    });
    expect(getListSpy).toHaveBeenCalledTimes(2);

    for (const [asked] of getListSpy.mock.calls) {
      expect(asked).toEqual(
        expect.objectContaining({
          query: { projectId: PROJECT_ID },
          sort: { order: "ASC" },
        }),
      );
    }

    expect(shown(SMS)).toBe("20");
    expect(shown(CALLS)).toBe("3");
    expect(shown(MINUTES)).toBe("15 minutes");
    expect(textOf(`${NUMBERS}-description`)).toBe(
      "A held page waits up to 15 minutes for its summary.",
    );
  });

  test("each has a name of its own beside the setting's", async () => {
    await renderCard();

    for (const [testId, name] of [
      [SMS, "Limit for one person SMS"],
      [CALLS, "Limit for one person Phone Calls"],
      [MINUTES, "Limit for one person Time Window"],
      [OF_INCIDENTS, "Severities that always get through Incident Severities"],
      [OF_ALERTS, "Severities that always get through Alert Severities"],
    ] as const) {
      expect(screen.getByRole("combobox", { name })).toBe(pickerInput(testId));
    }
  });

  test("offers numbers within what the server takes, in order", async () => {
    await renderCard();

    const sms: Array<string> = await choices(SMS);
    const calls: Array<string> = await choices(CALLS);
    const minutes: Array<string> = await choices(MINUTES);

    expect(sms).toEqual([
      "1",
      "2",
      "3",
      "5",
      "10",
      "15",
      "20",
      "30",
      "50",
      "100",
    ]);
    expect(calls).toEqual(["1", "2", "3", "5", "10", "15", "20", "30"]);
    expect(minutes).toEqual([
      "1 minute",
      "2 minutes",
      "5 minutes",
      "10 minutes",
      "15 minutes",
      "30 minutes",
    ]);

    for (const text of [...sms, ...calls]) {
      expect(Number(text)).toBeLessThanOrEqual(MOST_ON_CALL_MESSAGES);
    }

    for (const text of minutes) {
      expect(parseInt(text, 10)).toBeLessThanOrEqual(
        MOST_ON_CALL_LIMIT_MINUTES,
      );
    }
  });

  test("a number set through the API is among the choices, in its place", async () => {
    stored.onCallSmsLimit = 7;

    await renderCard();

    expect(shown(SMS)).toBe("7");
    expect((await choices(SMS)).slice(0, 6)).toEqual([
      "1",
      "2",
      "3",
      "5",
      "7",
      "10",
    ]);
  });

  test("a pick saves at once and alone, and the wait it means is said", async () => {
    await renderCard();
    await pick(MINUTES, "10");

    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(updateSpy).toHaveBeenCalledWith({
      modelType: Project,
      id: PROJECT_ID,
      data: { onCallLimitMinutes: 10 },
    });
    await waitFor(() => {
      expect(textOf(`${NUMBERS}-status`)).toBe("Saved");
    });
    expect(textOf(`${NUMBERS}-description`)).toBe(
      "A held page waits up to 10 minutes for its summary.",
    );

    // The next one sends its own column, not the one saved before.
    await pick(CALLS, "2");

    expect(saved()).toEqual([
      { onCallLimitMinutes: 10 },
      { onCallPhoneCallLimit: 2 },
    ]);
    expect(shown(CALLS)).toBe("2");
  });

  test("two picks before the first is saved both reach the project", async () => {
    let answerFirst: () => void = (): void => {};
    updateSpy.mockImplementationOnce((async (data: { data: JSONObject }) => {
      await new Promise<void>((resolve: () => void): void => {
        answerFirst = resolve;
      });
      Object.assign(stored, data.data);
    }) as never);

    await renderCard();
    await pick(SMS, "20");
    await pick(CALLS, "10");

    expect(updateSpy).toHaveBeenCalledTimes(1);

    await act(async () => {
      answerFirst();
    });
    await waitFor(() => {
      expect(updateSpy).toHaveBeenCalledTimes(2);
    });

    expect(saved()).toEqual([
      { onCallSmsLimit: 20 },
      { onCallPhoneCallLimit: 10 },
    ]);
    expect(stored).toMatchObject({
      onCallSmsLimit: 20,
      onCallPhoneCallLimit: 10,
    });
  });

  test("a refused pick goes back to what the project has, with the reason", async () => {
    updateSpy.mockImplementation((async () => {
      throw new Error("You may not change this project's settings.");
    }) as never);

    await renderCard();
    await pick(SMS, "50");

    await waitFor(() => {
      expect(textOf(`${NUMBERS}-error`)).toContain(
        "You may not change this project's settings.",
      );
    });
    expect(shown(SMS)).toBe("10");
  });

  test("a value no project can have is shown as the one filled in", async () => {
    stored.onCallSmsLimit = 0;
    stored.onCallPhoneCallLimit = 4000;
    stored.onCallLimitMinutes = undefined;

    await renderCard();

    expect(shown(SMS)).toBe("10");
    expect(shown(CALLS)).toBe("5");
    expect(shown(MINUTES)).toBe("5 minutes");
  });
});

describe("the severities that always get through", () => {
  test("are the most severe one in use of each kind until somebody picks", async () => {
    await renderCard();

    // The archived Sev 0 is above it, and no page has it any more.
    expect(picked(OF_INCIDENTS)).toEqual(["Sev 1"]);
    expect(picked(OF_ALERTS)).toEqual(["Page now"]);
    expect(textOf(`${SEVERITIES}-description`)).toBe(
      "Their pages are never held, however many there are.",
    );
    expect(updateSpy).not.toHaveBeenCalled();
  });

  test("one more is saved with those that were there, of both kinds", async () => {
    await renderCard();
    await pick(OF_INCIDENTS, "Sev 2");

    expect(saved()).toHaveLength(1);
    expect(
      [
        ...(saved()[0]!["onCallLimitExemptSeverityIds"] as Array<string>),
      ].sort(),
    ).toEqual([SEV_1, SEV_2, HIGH].sort());
    expect(picked(OF_INCIDENTS)).toEqual(["Sev 1", "Sev 2"]);
    expect(picked(OF_ALERTS)).toEqual(["Page now"]);
    await waitFor(() => {
      expect(textOf(`${SEVERITIES}-status`)).toBe("Saved");
    });
  });

  test("with the last one taken off, the project's choice is none, and the card says so", async () => {
    await renderCard();
    await takeOff(OF_ALERTS, "Page now");

    expect(saved()).toEqual([{ onCallLimitExemptSeverityIds: [SEV_1] }]);
    expect(textOf(`${SEVERITIES}-description`)).toBe(
      "Their pages are never held, however many there are.",
    );

    await takeOff(OF_INCIDENTS, "Sev 1");

    expect(saved()[1]).toEqual({ onCallLimitExemptSeverityIds: [] });
    expect(textOf(`${SEVERITIES}-description`)).toBe(
      "No severity is picked, so pages of every severity can be held.",
    );
    expect(shown(OF_INCIDENTS)).toBe("None");
  });

  test("an empty choice is kept as one, not filled in again", async () => {
    stored.onCallLimitExemptSeverityIds = [];

    await renderCard();

    expect(picked(OF_INCIDENTS)).toEqual([]);
    expect(picked(OF_ALERTS)).toEqual([]);
  });

  test("an archived severity is not offered, and one that is still picked can be taken off", async () => {
    await renderCard();
    expect(await choices(OF_INCIDENTS)).toEqual(["Sev 2"]);
    cleanup();

    stored.onCallLimitExemptSeverityIds = [OLD_SEV.toUpperCase(), LOW];
    await renderCard();

    expect(picked(OF_INCIDENTS)).toEqual(["Sev 0"]);
    expect(picked(OF_ALERTS)).toEqual(["Can wait"]);

    await takeOff(OF_INCIDENTS, "Sev 0");

    expect(saved()).toEqual([{ onCallLimitExemptSeverityIds: [LOW] }]);
    expect(await choices(OF_INCIDENTS)).toEqual(["Sev 1", "Sev 2"]);
  });

  test("a refused change goes back, with the reason", async () => {
    updateSpy.mockImplementation((async () => {
      throw new Error("This severity belongs to another project.");
    }) as never);

    await renderCard();
    await pick(OF_ALERTS, "Can wait");

    await waitFor(() => {
      expect(textOf(`${SEVERITIES}-error`)).toContain(
        "This severity belongs to another project.",
      );
    });
    expect(picked(OF_ALERTS)).toEqual(["Page now"]);
  });
});

describe("while SMS and phone calls are both off in the project", () => {
  beforeEach(() => {
    stored.enableSmsNotifications = false;
    stored.enableCallNotifications = false;
  });

  test("says that there is nothing to limit yet, and where to turn them on", async () => {
    await renderCard();

    const row: HTMLElement = screen.getByTestId(`${SWITCH}-row`);

    expect(plainText(row)).toContain(
      "SMS and phone calls are off in this project, so there is nothing to limit yet. Turn them on in Project Settings → Notifications → Notification Channels.",
    );
    expect(within(row).getByRole("link")).toHaveAttribute(
      "href",
      expect.stringContaining("/settings/notification-settings"),
    );
  });

  test("names no link to someone who may not turn them on", async () => {
    grant([Permission.ProjectAdmin]);

    await renderCard();

    const row: HTMLElement = screen.getByTestId(`${SWITCH}-row`);

    expect(plainText(row)).toContain(OnCallMessageLimitsCopy.channelsOff);
    expect(within(row).queryByRole("link")).toBeNull();
  });

  test.each([
    ["with one of them on", { enableCallNotifications: true }],
    ["with the limit off", { limitOnCallSmsAndCalls: false }],
  ])("says nothing of it %s", async (_when: string, change: Stored) => {
    Object.assign(stored, change);

    await renderCard();

    expect(plainText(screen.getByTestId(`${SWITCH}-row`))).not.toContain(
      "nothing to limit yet",
    );
  });
});

describe("who may change it", () => {
  test("a Project Admin may", async () => {
    grant([Permission.ProjectAdmin]);

    await renderCard();

    expect(screen.getByTestId(SWITCH)).not.toHaveAttribute(
      "aria-disabled",
      "true",
    );
    expect(pickerInput(SMS)).not.toBeDisabled();
    expect(pickerInput(OF_ALERTS)).not.toBeDisabled();
  });

  test.each([
    [[Permission.ProjectMember]],
    [[Permission.ProjectMember, Permission.EditProject]],
    [[Permission.Viewer]],
  ])(
    "is locked for %p, who still sees what it is set to",
    async (permissions: Array<Permission>) => {
      grant(permissions);

      await renderCard();

      expect(screen.getByTestId(SWITCH)).toHaveAttribute(
        "aria-disabled",
        "true",
      );

      for (const testId of [SMS, CALLS, MINUTES, OF_INCIDENTS, OF_ALERTS]) {
        expect(pickerInput(testId)).toBeDisabled();
      }

      expect(shown(SMS)).toBe("10");
      expect(updateSpy).not.toHaveBeenCalled();
    },
  );
});

describe("when it cannot be read", () => {
  test("says why, and Try again reads again", async () => {
    getItemSpy.mockImplementationOnce((async () => {
      throw new Error("Network error. Please check your connection.");
    }) as never);

    await act(async () => {
      render(
        <MemoryRouter>
          <OnCallMessageLimitsCard projectId={PROJECT_ID} />
        </MemoryRouter>,
      );
    });

    expect(
      await screen.findByText("Network error. Please check your connection."),
    ).toBeInTheDocument();
    expect(screen.queryByTestId(SWITCH)).toBeNull();

    await act(async () => {
      fireEvent.click(
        screen.getByRole("button", { name: /Try again|Refresh/i }),
      );
    });

    expect(await screen.findByTestId(SWITCH)).toBeInTheDocument();
  });

  test("a project it cannot find says so", async () => {
    getItemSpy.mockImplementation((async () => {
      return null;
    }) as never);

    await act(async () => {
      render(
        <MemoryRouter>
          <OnCallMessageLimitsCard projectId={PROJECT_ID} />
        </MemoryRouter>,
      );
    });

    expect(await screen.findByText("Project not found.")).toBeInTheDocument();
  });
});

describe("the page", () => {
  test("draws the card for the project that is open", async () => {
    await act(async () => {
      render(
        <MemoryRouter>
          <OnCallMessageLimits {...({} as PageComponentProps)} />
        </MemoryRouter>,
      );
    });

    expect(await screen.findByTestId(SWITCH)).toBeInTheDocument();
    expect(getItemSpy).toHaveBeenCalledWith(
      expect.objectContaining({ id: PROJECT_ID }),
    );
  });
});

describe("in the reader's language", () => {
  // Every sentence of the card, apart from names that are the same in English.
  test.each(DASHBOARD_LANGUAGES)(
    "%s has words for all of it",
    (code: string) => {
      const words: Record<string, string> = readDashboardLocale(code);

      for (const [name, sentence] of Object.entries(OnCallMessageLimitsCopy)) {
        expect(words[sentence]).toEqual(expect.any(String));

        if (name !== "smsLabel" && name !== "severityPlaceholder") {
          expect(words[sentence]).not.toBe(sentence);
        }
      }
    },
  );

  test("German, with the numbers and the length of the wait", async () => {
    const german: Record<string, string> = readDashboardLocale("de");

    await setLanguage("de");
    await renderCard();

    expect(
      screen.getByText(german[OnCallMessageLimitsCopy.cardTitle]!),
    ).toBeInTheDocument();
    expect(
      screen.getByText(german[OnCallMessageLimitsCopy.switchOn]!),
    ).toBeVisible();
    expect(shown(MINUTES)).toBe("5 Minuten");
    expect(textOf(`${NUMBERS}-description`)).toContain("5 Minuten");
    expect(textOf(`${NUMBERS}-description`)).not.toContain("held page");
  });
});
