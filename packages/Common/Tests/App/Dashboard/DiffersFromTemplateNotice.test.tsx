import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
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
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import type { Mock } from "jest-mock";
import React from "react";
import { I18nextProvider } from "react-i18next";
import MonitorTemplate from "../../../Models/DatabaseModels/MonitorTemplate";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import ObjectID from "../../../Types/ObjectID";
import PermissionGate, {
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import Toast from "../../../UI/Utils/Toast";
import * as ChangeApi from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorTemplateChangeApi";
import DiffersFromTemplateNotice, {
  canReadTemplateOfMonitor,
  ComponentProps as NoticeProps,
  DIFFERS_NOTICE_TEST_ID,
  DIFFERS_TEXT,
  DIFFERS_TITLES,
  PartOfMonitor,
  SYNC_THIS_MONITOR,
  SYNCED_THIS_MONITOR,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/DiffersFromTemplateNotice";
import { MonitorTemplatePart } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorTemplateSyncDialog";
import {
  DASHBOARD_LANGUAGES,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";

/*
 * A MONITOR THAT DIFFERS FROM ITS TEMPLATE SAYS SO (#16490).
 *
 * A monitor linked to a template opened an alert and no incident, although
 * the template had both: it was linked before the incident was added, and
 * nobody had synced since. Nothing on its pages named the template or said
 * that the two differ. Above its criteria and above its interval it does
 * now, with one button that takes what the template says.
 */

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorTemplateChangeApi",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorTemplateChangeApi",
    ) as Record<string, unknown>;

    return {
      ...actual,
      __esModule: true,
      getMonitorDifferences: jest.fn(),
      syncOneMonitor: jest.fn(),
    };
  },
);

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type AnyFunction = (...args: Array<any>) => any;

const readDifferences: Mock<AnyFunction> =
  ChangeApi.getMonitorDifferences as unknown as Mock<AnyFunction>;
const syncOne: Mock<AnyFunction> =
  ChangeApi.syncOneMonitor as unknown as Mock<AnyFunction>;

const TEMPLATE_ID: string = "50000000-0000-4000-8000-000000000001";
const MONITOR_ID: ObjectID = new ObjectID(
  "60000000-0000-4000-8000-000000000001",
);

const PINGS: MonitorTemplate = new MonitorTemplate(new ObjectID(TEMPLATE_ID));
PINGS.templateName = "Branch office routers";

const PARTS: Array<PartOfMonitor> = [
  MonitorTemplatePart.Criteria,
  MonitorTemplatePart.Interval,
];

const instances: Record<string, i18n> = {};
let toasts: Array<string>;
let onSynced: Mock<() => void>;
let gate: PermissionGateResult;

beforeAll(async () => {
  for (const language of ["en", "de"]) {
    const instance: i18n = createInstance();

    await instance.init({
      lng: language,
      fallbackLng: "en",
      resources: {
        en: { translation: readDashboardLocale("en") },
        [language]: { translation: readDashboardLocale(language) },
      },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });
    instances[language] = instance;
  }
});

beforeEach(() => {
  toasts = [];
  onSynced = jest.fn();
  gate = { isAllowed: true };
  readDifferences.mockReset();
  readDifferences.mockResolvedValue({ criteria: true, interval: true });
  syncOne.mockReset();
  syncOne.mockResolvedValue(0);
  jest.spyOn(Toast, "success").mockImplementation(((title: string) => {
    toasts.push(title);
    return "toast";
  }) as never);
  jest
    .spyOn(PermissionGate, "checkColumnUpdate")
    .mockImplementation((): PermissionGateResult => {
      return gate;
    });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

function notice(
  props: Partial<NoticeProps> = {},
  language: string = "en",
): React.ReactElement {
  return (
    <I18nextProvider i18n={instances[language]!}>
      <DiffersFromTemplateNotice
        monitorId={MONITOR_ID}
        part={MonitorTemplatePart.Criteria}
        monitorTemplate={PINGS}
        onSynced={onSynced}
        {...props}
      />
    </I18nextProvider>
  );
}

async function open(
  props: Partial<NoticeProps> = {},
  language: string = "en",
): Promise<ReturnType<typeof render>> {
  let view: ReturnType<typeof render> | undefined;

  await act(async () => {
    view = render(notice(props, language));
  });

  return view!;
}

function syncButton(): HTMLElement {
  return within(screen.getByTestId(DIFFERS_NOTICE_TEST_ID)).getByRole(
    "button",
    { name: "Sync from Template" },
  );
}

async function press(button: HTMLElement): Promise<void> {
  await act(async () => {
    fireEvent.click(button);
  });
}

describe("a monitor whose criteria are not the template's", () => {
  test("names the template, a link to it, and says that the two differ", async () => {
    await open();

    const banner: HTMLElement = screen.getByTestId(DIFFERS_NOTICE_TEST_ID);

    expect(readDifferences).toHaveBeenCalledWith({
      monitorTemplateId: TEMPLATE_ID,
      monitorId: MONITOR_ID.toString(),
    });
    expect(banner).toHaveTextContent(
      "These criteria differ from the template's",
    );
    expect(banner).toHaveTextContent(
      "This monitor is linked to Branch office routers, and takes what the template says when you sync it.",
    );
    expect(
      within(banner).getByRole("link", { name: "Branch office routers" }),
    ).toHaveAttribute("href", expect.stringContaining(TEMPLATE_ID));
  });

  test("Sync from Template asks first, then takes the criteria and keeps what the monitor watches", async () => {
    await open();
    await press(syncButton());

    expect(screen.getByTestId("confirm-modal-description")).toHaveTextContent(
      "Replaces this monitor's criteria and step settings with those of Branch office routers. It keeps what it watches. This cannot be undone.",
    );
    expect(syncOne).not.toHaveBeenCalled();

    await press(screen.getByTestId("modal-footer-submit-button"));

    expect(syncOne).toHaveBeenCalledWith({
      monitorTemplateId: TEMPLATE_ID,
      monitorId: MONITOR_ID.toString(),
      fields: ["monitorSteps"],
      keepOwnTargets: true,
    });
    expect(toasts).toEqual(["Synced from Branch office routers."]);
    expect(onSynced).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("confirm-modal-description")).toBeNull();
  });

  test("a refusal stays in the dialog: nothing says it was synced", async () => {
    syncOne.mockRejectedValue(
      new HTTPErrorResponse(400, { message: "Monitor not found" }, {}),
    );

    await open();
    await press(syncButton());
    await press(screen.getByTestId("modal-footer-submit-button"));

    expect(screen.getByText("Monitor not found")).toBeVisible();
    expect(toasts).toEqual([]);
    expect(onSynced).not.toHaveBeenCalled();
  });

  test("someone who may not edit the monitor reads it, and the button says why it is off", async () => {
    gate = {
      isAllowed: false,
      disabledReason: "You need one of these permissions: Project Owner.",
    };

    await open();

    expect(syncButton()).toBeDisabled();
  });
});

describe("a monitor whose interval is not the template's", () => {
  test("says it on its own page, and syncs the interval and the probe agreement alone", async () => {
    await open({ part: MonitorTemplatePart.Interval });

    expect(screen.getByTestId(DIFFERS_NOTICE_TEST_ID)).toHaveTextContent(
      "This interval or probe agreement differs from the template's",
    );

    await press(syncButton());
    await press(screen.getByTestId("modal-footer-submit-button"));

    expect(syncOne).toHaveBeenCalledWith(
      expect.objectContaining({
        fields: ["monitoringInterval", "minimumProbeAgreement"],
        keepOwnTargets: true,
      }),
    );
  });
});

describe("nothing is said", () => {
  test("of a monitor linked to no template, and nothing is asked", async () => {
    await open({ monitorTemplate: undefined });

    expect(readDifferences).not.toHaveBeenCalled();
    expect(screen.queryByTestId(DIFFERS_NOTICE_TEST_ID)).toBeNull();
  });

  test.each(PARTS)(
    "above the %s when only the other part differs",
    async (part: PartOfMonitor) => {
      readDifferences.mockResolvedValue({
        criteria: part !== MonitorTemplatePart.Criteria,
        interval: part !== MonitorTemplatePart.Interval,
      });

      await open({ part: part });

      expect(screen.queryByTestId(DIFFERS_NOTICE_TEST_ID)).toBeNull();
    },
  );

  test("when the two could not be compared", async () => {
    readDifferences.mockRejectedValue(
      new HTTPErrorResponse(500, { message: "Server Error" }, {}),
    );

    await open();

    expect(screen.queryByTestId(DIFFERS_NOTICE_TEST_ID)).toBeNull();
  });
});

test("the two are compared again once the page saved the monitor", async () => {
  readDifferences.mockResolvedValue({ criteria: false, interval: false });

  const view: ReturnType<typeof render> = await open({ refreshToggle: "0" });
  expect(screen.queryByTestId(DIFFERS_NOTICE_TEST_ID)).toBeNull();

  readDifferences.mockResolvedValue({ criteria: true, interval: false });
  await act(async () => {
    view.rerender(notice({ refreshToggle: "1" }));
  });

  expect(readDifferences).toHaveBeenCalledTimes(2);
  expect(screen.getByTestId(DIFFERS_NOTICE_TEST_ID)).toBeVisible();
});

test("a template's name is asked for only by someone who may read templates", () => {
  const read: { column: boolean; template: boolean } = {
    column: true,
    template: true,
  };
  jest
    .spyOn(PermissionGate, "canReadColumn")
    .mockImplementation((): boolean => {
      return read.column;
    });
  jest
    .spyOn(PermissionGate, "check")
    .mockImplementation((): PermissionGateResult => {
      return { isAllowed: read.template };
    });

  expect(canReadTemplateOfMonitor()).toBe(true);
  read.template = false;
  expect(canReadTemplateOfMonitor()).toBe(false);
  read.template = true;
  read.column = false;
  expect(canReadTemplateOfMonitor()).toBe(false);
});

describe("in the reader's language", () => {
  test("in German the note is German, the template's name as it was written", async () => {
    const german: Record<string, string> = readDashboardLocale("de");

    await open({}, "de");

    const banner: HTMLElement = screen.getByTestId(DIFFERS_NOTICE_TEST_ID);

    expect(banner).toHaveTextContent(
      german[DIFFERS_TITLES[MonitorTemplatePart.Criteria]]!,
    );
    expect(banner).toHaveTextContent(
      german[DIFFERS_TEXT]!.replace(
        "{{templateName}}",
        "Branch office routers",
      ),
    );
  });

  test("every language the Dashboard speaks words all of it", () => {
    const sentences: Array<string> = [
      ...Object.values(DIFFERS_TITLES),
      DIFFERS_TEXT,
      ...Object.values(SYNC_THIS_MONITOR),
      SYNCED_THIS_MONITOR,
    ];

    for (const language of DASHBOARD_LANGUAGES) {
      const words: Record<string, string> = readDashboardLocale(language);

      expect({
        language,
        english: sentences.filter((sentence: string): boolean => {
          return !words[sentence] || words[sentence] === sentence;
        }),
      }).toEqual({ language, english: [] });
    }
  });
});
