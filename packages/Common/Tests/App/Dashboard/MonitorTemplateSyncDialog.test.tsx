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
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import type { Mock } from "jest-mock";
import React from "react";
import { I18nextProvider } from "react-i18next";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import {
  emptyMonitorTemplateChangeProgress,
  MonitorTemplateChangeKind,
  MonitorTemplateChangeStatus,
  MonitorTemplateChangeView,
} from "../../../Types/Monitor/MonitorTemplateChange";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import * as ChangeApi from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorTemplateChangeApi";
import MonitorTemplateSyncDialog, {
  ComponentProps as DialogProps,
  FIELDS_OF_PART,
  KEEP_TARGETS_TITLE,
  MonitorTemplatePart,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorTemplateSyncDialog";
import {
  DASHBOARD_LANGUAGES,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";

/*
 * WHAT A SYNC OF A TEMPLATE ASKS BEFORE IT RUNS (#16490).
 *
 * A template of a thousand Ping monitors names one address. Its sync wrote
 * that address over each monitor's own, unless the template had been told
 * beforehand not to: a thousand monitors then checked one device, and the
 * confirmation spoke of "criteria and step settings". A sync leaves each
 * monitor what it watches now, says so, and has a switch for the template
 * whose address is the one they all should have.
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
      startMonitorTemplateChange: jest.fn(),
      syncOneMonitor: jest.fn(),
    };
  },
);

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type AnyFunction = (...args: Array<any>) => any;

const startChange: Mock<AnyFunction> =
  ChangeApi.startMonitorTemplateChange as unknown as Mock<AnyFunction>;
const syncOne: Mock<AnyFunction> =
  ChangeApi.syncOneMonitor as unknown as Mock<AnyFunction>;

const TEMPLATE_ID: string = "50000000-0000-4000-8000-000000000001";
const MONITOR_ID: string = "60000000-0000-4000-8000-000000000001";

const COPIED_TOO: string =
  "No fields are protected. Sync copies all step settings, including destinations and request options when applicable.";

const STARTED: MonitorTemplateChangeView = {
  id: "change-1",
  status: MonitorTemplateChangeStatus.Queued,
  settings: {
    kind: MonitorTemplateChangeKind.Link,
    applyTemplateSettings: true,
    clearTemplateSettings: false,
    deleteTemplateWhenDone: false,
  },
  progress: emptyMonitorTemplateChangeProgress(3),
  lines: [],
  isLinesTruncated: false,
  isStopRequested: false,
  retryableCount: 0,
  isTemplateDeleted: false,
  isAutoImportRulePointed: false,
};

const instances: Record<string, i18n> = {};

let onClose: Mock<() => void>;
let onStarted: Mock<(change: MonitorTemplateChangeView) => void>;
let onSynced: Mock<(monitor: Monitor, resolvedCount: number) => void>;

// A template's steps, each with the fields it keeps out of every sync.
function steps(...protectedPaths: Array<Array<string>>): MonitorSteps {
  const result: MonitorSteps = new MonitorSteps();
  result.setMonitorStepsInstanceArray(
    protectedPaths.map((paths: Array<string>): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.data!.doNotSyncFields = paths;
      return step;
    }),
  );
  return result;
}

const CHECKOUT: Monitor = new Monitor(new ObjectID(MONITOR_ID));
CHECKOUT.name = "Checkout API";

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
  onClose = jest.fn();
  onStarted = jest.fn();
  onSynced = jest.fn();
  startChange.mockReset();
  startChange.mockResolvedValue(STARTED);
  syncOne.mockReset();
  syncOne.mockResolvedValue(0);
});

afterEach(() => {
  cleanup();
});

async function openDialog(
  props: Partial<DialogProps> = {},
  language: string = "en",
): Promise<void> {
  await act(async () => {
    render(
      <I18nextProvider i18n={instances[language]!}>
        <MonitorTemplateSyncDialog
          monitorTemplateId={TEMPLATE_ID}
          monitorType={MonitorType.Ping}
          monitorSteps={steps([])}
          customFieldNames={[]}
          sync={{ part: MonitorTemplatePart.Criteria, linkedMonitorCount: 3 }}
          onClose={onClose}
          onStarted={onStarted}
          onSynced={onSynced}
          {...props}
        />
      </I18nextProvider>,
    );
  });
}

function description(): string {
  return screen.getByTestId("confirm-modal-description").textContent || "";
}

function keepSwitch(): HTMLElement | null {
  return screen.queryByRole("switch");
}

async function submit(): Promise<void> {
  await act(async () => {
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
  });
}

describe("a sync of the criteria to every linked monitor", () => {
  test("leaves each monitor what it watches, says so, and starts one change on the server", async () => {
    await openDialog();

    expect(description()).toBe(
      "Copies the template's criteria and step settings to 3 linked monitors. These fields keep each monitor's current values during sync: Monitor destination. All other step settings are copied from the template. Everything else is kept. This cannot be undone.",
    );
    expect(
      screen.getByRole("switch", { name: "Keep what each monitor watches" }),
    ).toBeChecked();

    await submit();

    expect(startChange).toHaveBeenCalledTimes(1);
    expect(startChange).toHaveBeenCalledWith({
      monitorTemplateId: TEMPLATE_ID,
      settings: {
        kind: MonitorTemplateChangeKind.Link,
        applyTemplateSettings: true,
        clearTemplateSettings: false,
        deleteTemplateWhenDone: false,
        sync: { fields: ["monitorSteps"], keepOwnTargets: true },
      },
      allLinkedToTemplate: true,
    });
    expect(onStarted).toHaveBeenCalledWith(STARTED);
    expect(syncOne).not.toHaveBeenCalled();
  });

  test("switched off, says that destinations are copied too, and asks for that", async () => {
    await openDialog();
    await act(async () => {
      fireEvent.click(keepSwitch()!);
    });

    expect(keepSwitch()).not.toBeChecked();
    expect(description()).toContain(COPIED_TOO);
    expect(description()).not.toContain("keep each monitor's current values");

    await submit();

    expect(startChange).toHaveBeenCalledWith(
      expect.objectContaining({
        settings: expect.objectContaining({
          sync: { fields: ["monitorSteps"], keepOwnTargets: false },
        }),
      }),
    );
  });

  test("a refusal stays in the dialog, and it can be asked again", async () => {
    startChange.mockRejectedValueOnce(
      new HTTPErrorResponse(
        400,
        { message: "The template was not found." },
        {},
      ),
    );

    await openDialog();
    await submit();

    expect(screen.getByText("The template was not found.")).toBeVisible();
    expect(onStarted).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();

    await submit();

    expect(onStarted).toHaveBeenCalledWith(STARTED);
  });
});

describe("the switch is there where it decides something", () => {
  test("not when the template keeps what its monitors watch out of every sync itself", async () => {
    await openDialog({ monitorSteps: steps(["monitorDestination"]) });

    expect(keepSwitch()).toBeNull();
    expect(description()).toContain("during sync: Monitor destination.");
  });

  test("but when one step of two does not", async () => {
    await openDialog({ monitorSteps: steps(["monitorDestination"], []) });

    expect(keepSwitch()).toBeChecked();
  });

  test("and when it keeps the address but not the port", async () => {
    await openDialog({
      monitorType: MonitorType.Port,
      monitorSteps: steps(["monitorDestination"]),
    });

    expect(keepSwitch()).toBeChecked();
    expect(description()).toContain("during sync: Monitor destination, Port.");
  });

  test("not for a type whose steps name nothing it watches", async () => {
    await openDialog({ monitorType: MonitorType.CustomJavaScriptCode });

    expect(keepSwitch()).toBeNull();
    expect(description()).toContain(COPIED_TOO);
  });

  test("not for a network device's monitor, which always keeps its device", async () => {
    await openDialog({ monitorType: MonitorType.NetworkDevice });

    expect(keepSwitch()).toBeNull();
    expect(description()).toContain(
      "Network device bindings are always preserved.",
    );
  });

  test.each([
    MonitorTemplatePart.Interval,
    MonitorTemplatePart.Labels,
    MonitorTemplatePart.CustomFields,
  ])(
    "not for a sync of the %s, which writes no steps",
    async (part: MonitorTemplatePart) => {
      await openDialog({
        customFieldNames: ["Region"],
        sync: { part: part, linkedMonitorCount: 3 },
      });

      expect(keepSwitch()).toBeNull();

      await submit();

      expect(startChange).toHaveBeenCalledWith(
        expect.objectContaining({
          settings: expect.objectContaining({
            sync: { fields: FIELDS_OF_PART[part], keepOwnTargets: true },
          }),
        }),
      );
    },
  );

  test("every part names the template's fields it writes, no field twice", () => {
    expect(FIELDS_OF_PART).toEqual({
      criteria: ["monitorSteps"],
      interval: ["monitoringInterval", "minimumProbeAgreement"],
      labels: ["labels"],
      customFields: ["customFields"],
    });
  });
});

describe("one linked monitor's Sync from Template", () => {
  test("is done at once, and hands back how many incidents and alerts it resolved", async () => {
    syncOne.mockResolvedValue(2);

    await openDialog({ sync: { monitor: CHECKOUT } });

    expect(description()).toBe(
      "Copies the template's criteria, step settings, interval, probe agreement and labels to \"Checkout API\". These fields keep each monitor's current values during sync: Monitor destination. All other step settings are copied from the template. This cannot be undone.",
    );

    await submit();

    expect(syncOne).toHaveBeenCalledWith({
      monitorTemplateId: TEMPLATE_ID,
      monitorId: MONITOR_ID,
      keepOwnTargets: true,
    });
    expect(onSynced).toHaveBeenCalledWith(CHECKOUT, 2);
    expect(startChange).not.toHaveBeenCalled();
  });

  test("switched off, it takes the template's address too", async () => {
    await openDialog({ sync: { monitor: CHECKOUT } });
    await act(async () => {
      fireEvent.click(keepSwitch()!);
    });
    await submit();

    expect(syncOne).toHaveBeenCalledWith(
      expect.objectContaining({ keepOwnTargets: false }),
    );
  });
});

describe("in the reader's language", () => {
  test("the switch and what it leaves are said in German", async () => {
    const german: Record<string, string> = readDashboardLocale("de");

    await openDialog({}, "de");

    expect(
      screen.getByRole("switch", { name: german[KEEP_TARGETS_TITLE]! }),
    ).toBeChecked();
    expect(description()).toContain("Monitor-Ziel");
  });

  test("every language the Dashboard speaks words the switch", () => {
    expect(
      DASHBOARD_LANGUAGES.filter((language: string): boolean => {
        const words: string | undefined =
          readDashboardLocale(language)[KEEP_TARGETS_TITLE];

        return !words || words === KEEP_TARGETS_TITLE;
      }),
    ).toEqual([]);
  });
});
