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
  waitFor,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import type { Mock } from "jest-mock";
import React from "react";
import { I18nextProvider } from "react-i18next";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorTemplate from "../../../Models/DatabaseModels/MonitorTemplate";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import Toast, { ToastOptions } from "../../../UI/Utils/Toast";
import {
  emptyMonitorTemplateChangeProgress,
  MonitorTemplateChangeKind,
  MonitorTemplateChangeStatus,
  MonitorTemplateChangeView,
} from "../../../Types/Monitor/MonitorTemplateChange";
import MonitorTemplatesView, {
  ACTIVE_CHANGE_REFRESH_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Monitor/Settings/MonitorTemplatesView";
import {
  LINKED_MONITORS_TITLE,
  RESOLVED_BY_SYNC,
  SYNC_TO_LINKED_MONITORS_TITLES,
  SYNCED_MONITOR_RESULT,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Monitor/Settings/MonitorTemplateLinkedMonitorsWords";
import {
  ComponentProps as ChangeDialogProps,
  MonitorTemplateChangeDialogMode,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorTemplateChangeDialog";
import { ComponentProps as DeleteChoiceProps } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorTemplateDeleteChoice";
import {
  APPLY_SETTINGS_TITLE,
  DeleteChoice,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorTemplateChangeModel";
import {
  DIFFERENT_UNTIL_SYNCED,
  MONITORS_THAT_DIFFER,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorsThatDifferNotice";
import * as ChangeApi from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorTemplateChangeApi";
import { PluralTemplate, Translator } from "../../../Types/Translator";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

/*
 * WHAT A TEMPLATE'S PAGE SAYS ABOUT ITS LINKED MONITORS, ONE LANGUAGE EACH
 * (#7678).
 *
 * The sync buttons said how many monitors they reach ("Sync Criteria to 3
 * Linked Monitors"), the Linked Monitors card carried the count in its
 * title, and Link Existing Monitors, Unlink from Template and Sync from
 * Template said what they did - all built in English, so every language
 * read them in English, with Latin digits. Each is a sentence of the
 * locales now: the count in the reader's digits, the form its number takes
 * ("1 verknüpften Monitor", "4 verknüpften Monitoren"), and a monitor's
 * name as it was written.
 *
 * And (#7710): a sync button says the same kind of thing before the count
 * is read as after - in German "Intervall mit verknüpften Monitoren
 * synchronisieren", never the noun "Synchronisierungsintervall" until the
 * count turns it into a command - as its dialog's button does.
 *
 * And (#11260, #11266): Link Existing Monitors is one change the server
 * runs, the template's criteria and interval with it unless switched off,
 * and its progress in a dialog of its own; Unlink from Template opens the
 * change dialog for its monitor, with its two choices; the template's
 * Delete says what happens to the monitors linked to it, and can clear its
 * criteria from them first; and a change still running shows on the page.
 * The dialogs' own words, in German and Persian, are held by
 * MonitorTemplateChangeDialogInLocale.
 *
 * And (#16490): a sync of every linked monitor is such a change too, and
 * while some of them differ from the template the page says so above the
 * card they differ from, with that card's sync button.
 */

interface CardButton {
  title: string;
  disabled?: boolean | undefined;
  onClick?: (() => void) | undefined;
}

interface CapturedDetail {
  name: string;
  cardProps?: { buttons?: Array<CardButton> | undefined } | undefined;
  onSaveSuccess?: ((item: MonitorTemplate) => void) | undefined;
}

interface CapturedCustomFields {
  additionalButtons?: Array<CardButton> | undefined;
}

type ActionButtonClick = (
  monitor: Monitor,
  onCompleteAction: () => void,
  onError: (error: Error) => void,
) => void;

interface CapturedMonitorTable {
  title?: string | undefined;
  cardButtons?: Array<CardButton> | undefined;
  actionButtons?:
    | Array<{ title: string; onClick: ActionButtonClick }>
    | undefined;
}

interface CapturedFormModal {
  title: string;
  error?: string | undefined;
  onSubmit: (values: {
    monitorIds: Array<string>;
    applyTemplateSettings?: boolean | undefined;
  }) => Promise<void> | void;
  formProps?:
    | {
        initialValues?: JSONObject | undefined;
        fields?:
          | Array<{ field?: JSONObject | undefined; title?: string }>
          | undefined;
      }
    | undefined;
}

interface CapturedDelete {
  confirmationContent?: React.ReactElement<DeleteChoiceProps> | undefined;
  hideDeleteToast?: boolean | undefined;
  onDelete?: (() => Promise<void>) | undefined;
  onDeleteSuccess: () => void;
}

let capturedDetails: Array<CapturedDetail> = [];
let capturedCustomFields: Array<CapturedCustomFields> = [];
let capturedTables: Array<CapturedMonitorTable> = [];
let capturedModals: Array<CapturedFormModal> = [];
let capturedDeletes: Array<CapturedDelete> = [];
let capturedChangeDialogs: Array<ChangeDialogProps> = [];

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: () => {
      return null;
    },
  };
});

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (props: CapturedDetail) => {
      capturedDetails.push(props);
      return null;
    },
  };
});

jest.mock("../../../UI/Components/ModelDelete/ModelDelete", () => {
  return {
    __esModule: true,
    default: (props: CapturedDelete) => {
      capturedDeletes.push(props);
      return null;
    },
  };
});

// The change dialog is kept for what the page opens it with.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorTemplateChangeDialog",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorTemplateChangeDialog",
    ) as Record<string, unknown>;

    return {
      ...actual,
      __esModule: true,
      default: (props: ChangeDialogProps) => {
        capturedChangeDialogs.push(props);
        return null;
      },
    };
  },
);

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
      getActiveMonitorTemplateChanges: jest.fn(),
      getMonitorTemplateDifferences: jest.fn(),
      syncOneMonitor: jest.fn(),
    };
  },
);

jest.mock("../../../UI/Components/CustomFields/CustomFieldsDetail", () => {
  return {
    __esModule: true,
    default: (props: CapturedCustomFields) => {
      capturedCustomFields.push(props);
      return null;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorTable",
  () => {
    return {
      __esModule: true,
      default: (props: CapturedMonitorTable) => {
        capturedTables.push(props);
        return null;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorSteps",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);

// The link dialog is kept for its submit: the change it starts is checked here.
jest.mock("../../../UI/Components/FormModal/BasicFormModal", () => {
  return {
    __esModule: true,
    default: (props: CapturedFormModal) => {
      capturedModals.push(props);
      return null;
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  const ObjectIDType: typeof ObjectID = (
    jest.requireActual("../../../Types/ObjectID") as {
      default: typeof ObjectID;
    }
  ).default;

  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectIDType("10000000-0000-4000-8000-000000000001");
      },
      getCurrentProject: () => {
        return {
          id: new ObjectIDType("10000000-0000-4000-8000-000000000001"),
        };
      },
      getCurrentPlan: () => {
        return null;
      },
    },
  };
});

const TEMPLATE_ID: string = "50000000-0000-4000-8000-000000000001";
const CHECKOUT_ID: string = "60000000-0000-4000-8000-000000000001";

const GERMAN: Record<string, string> = readDashboardLocale("de");
const PERSIAN: Record<string, string> = readDashboardLocale("fa");

// The template's linked monitors, as the server counts them.
let linkedMonitors: number = 0;

// The toasts of the page: a title, and the line under it.
let saidInTheCorner: Array<[string, unknown]> = [];

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type AnyFunction = (...args: Array<any>) => any;

const startChange: Mock<AnyFunction> =
  ChangeApi.startMonitorTemplateChange as unknown as Mock<AnyFunction>;
const activeChanges: Mock<AnyFunction> =
  ChangeApi.getActiveMonitorTemplateChanges as unknown as Mock<AnyFunction>;
const readDifferences: Mock<AnyFunction> =
  ChangeApi.getMonitorTemplateDifferences as unknown as Mock<AnyFunction>;
const syncOne: Mock<AnyFunction> =
  ChangeApi.syncOneMonitor as unknown as Mock<AnyFunction>;

const NONE_DIFFER: ChangeApi.MonitorTemplateDifferences = {
  linkedMonitors: 0,
  criteria: { count: 0, monitors: [] },
  interval: { count: 0, monitors: [] },
};

function changeView(
  overrides: Partial<MonitorTemplateChangeView> = {},
): MonitorTemplateChangeView {
  return {
    id: "change-1",
    status: MonitorTemplateChangeStatus.Queued,
    settings: {
      kind: MonitorTemplateChangeKind.Link,
      applyTemplateSettings: true,
      clearTemplateSettings: false,
      deleteTemplateWhenDone: false,
    },
    monitorTemplateId: TEMPLATE_ID,
    monitorTemplateName: "Checkout",
    progress: emptyMonitorTemplateChangeProgress(1),
    lines: [],
    isLinesTruncated: false,
    isStopRequested: false,
    retryableCount: 0,
    isTemplateDeleted: false,
    isAutoImportRulePointed: false,
    createdAt: new Date().toISOString(),
    ...overrides,
  };
}

const instances: Record<string, i18n> = {};

beforeAll(async () => {
  for (const [language, words] of Object.entries({
    en: readDashboardLocale("en"),
    de: GERMAN,
    fa: PERSIAN,
  })) {
    const instance: i18n = createInstance();

    await instance.init({
      lng: language,
      fallbackLng: "en",
      resources: {
        en: { translation: readDashboardLocale("en") },
        [language]: { translation: words },
      },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });
    instances[language] = instance;
  }
});

beforeEach(() => {
  capturedDetails = [];
  capturedCustomFields = [];
  capturedTables = [];
  capturedModals = [];
  capturedDeletes = [];
  capturedChangeDialogs = [];
  linkedMonitors = 0;

  startChange.mockReset();
  startChange.mockResolvedValue(changeView());
  activeChanges.mockReset();
  activeChanges.mockResolvedValue([]);
  readDifferences.mockReset();
  readDifferences.mockResolvedValue(NONE_DIFFER);
  syncOne.mockReset();
  syncOne.mockResolvedValue(0);
  saidInTheCorner = [];
  jest
    .spyOn(Toast, "success")
    .mockImplementation((title: string, options?: ToastOptions): string => {
      saidInTheCorner.push([title, options?.description]);
      return "";
    });

  const template: MonitorTemplate = new MonitorTemplate();
  template.monitorType = MonitorType.API;
  template.monitorSteps = new MonitorSteps();
  template.templateName = "Checkout";

  jest
    .spyOn(Navigation, "getLastParamAsObjectID")
    .mockReturnValue(new ObjectID(TEMPLATE_ID));
  jest.spyOn(ModelAPI, "count").mockImplementation((async () => {
    return linkedMonitors;
  }) as never);
  jest.spyOn(ModelAPI, "getItem").mockResolvedValue(template as never);
  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 0,
  } as never);
  jest
    .spyOn(API, "post")
    .mockResolvedValue(
      new HTTPResponse<JSONObject>(200, {}, {}) as never as HTTPErrorResponse,
    );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  resetTabVisibility();
});

async function openPage(language: string): Promise<void> {
  await act(async () => {
    render(
      <I18nextProvider i18n={instances[language]!}>
        <MonitorTemplatesView
          pageRoute={
            new Route(`/dashboard/monitors/settings/templates/${TEMPLATE_ID}`)
          }
          currentProject={null}
          hasPaymentMethod={true}
        />
      </I18nextProvider>,
    );
  });

  // The criteria and interval cards come once the template's type is read.
  await waitFor(() => {
    expect(
      capturedDetails.some((detail: CapturedDetail): boolean => {
        return detail.name === "Monitoring Interval";
      }),
    ).toBe(true);
  });
}

function lastDetail(name: string): CapturedDetail {
  return capturedDetails
    .filter((detail: CapturedDetail): boolean => {
      return detail.name === name;
    })
    .pop()!;
}

// What the four sync buttons and the Linked Monitors card are called now.
function titles(): {
  criteria: string;
  interval: string;
  labels: string;
  customFields: string;
  linkedMonitors: string;
} {
  return {
    criteria: lastDetail("Criteria").cardProps!.buttons![0]!.title,
    interval: lastDetail("Monitoring Interval").cardProps!.buttons![0]!.title,
    labels: lastDetail("Labels").cardProps!.buttons![0]!.title,
    customFields:
      capturedCustomFields[capturedCustomFields.length - 1]!
        .additionalButtons![0]!.title,
    linkedMonitors: capturedTables[capturedTables.length - 1]!.title!,
  };
}

function lastTable(): CapturedMonitorTable {
  return capturedTables[capturedTables.length - 1]!;
}

// Opens Link Existing Monitors and submits the monitors picked.
async function link(
  monitorIds: Array<string>,
  applyTemplateSettings?: boolean,
): Promise<void> {
  const linkButton: CardButton = lastTable().cardButtons!.find(
    (button: CardButton): boolean => {
      return button.title === "Link Existing Monitors";
    },
  )!;

  capturedModals = [];

  await act(async () => {
    linkButton.onClick!();
  });

  await waitFor(() => {
    expect(capturedModals.length).toBeGreaterThan(0);
  });

  await act(async () => {
    await capturedModals[capturedModals.length - 1]!.onSubmit({
      monitorIds: monitorIds,
      ...(applyTemplateSettings === undefined
        ? {}
        : { applyTemplateSettings: applyTemplateSettings }),
    });
  });
}

function lastChangeDialog(): ChangeDialogProps {
  return capturedChangeDialogs[capturedChangeDialogs.length - 1]!;
}

function lastDelete(): CapturedDelete {
  return capturedDeletes[capturedDeletes.length - 1]!;
}

// The change dialog says its change finished: the page reads its count again.
async function changeFinished(): Promise<void> {
  await act(async () => {
    lastChangeDialog().onChanged!();
  });
}

// Starts a row action of the Linked Monitors table on Checkout API: its confirmation opens.
async function openRowAction(title: string): Promise<void> {
  const monitor: Monitor = new Monitor(new ObjectID(CHECKOUT_ID));
  monitor.name = "Checkout API";

  const action: { title: string; onClick: ActionButtonClick } =
    lastTable().actionButtons!.find((button: { title: string }): boolean => {
      return button.title === title;
    })!;

  await act(async () => {
    action.onClick(
      monitor,
      () => {},
      () => {},
    );
  });
}

// The open dialog's own button, pressed.
async function confirm(): Promise<void> {
  await act(async () => {
    fireEvent.click(await screen.findByTestId("modal-footer-submit-button"));
  });
}

// Runs a row action of the Linked Monitors table on Checkout API, and confirms it.
async function runRowAction(title: string): Promise<void> {
  await openRowAction(title);
  await confirm();
}

// Presses a card's sync button: its dialog opens.
async function pressSyncButton(
  card: "Criteria" | "Monitoring Interval",
): Promise<void> {
  await act(async () => {
    lastDetail(card).cardProps!.buttons![0]!.onClick!();
  });
}

/*
 * A card button's title as the button draws it in `language`: Button looks
 * its title up as it is written (useTranslateValue's translateString), so
 * a title with no count, which the page hands over in English, is drawn in
 * the reader's words.
 */
function asDrawn(language: string, title: string): string {
  return instances[language]!.t(title, {
    defaultValue: title,
    keySeparator: false,
    nsSeparator: false,
  });
}

// A counted line's general form in the language of `words`, for 3: English where it has none.
function forThree(
  words: Record<string, string>,
  template: { other: string },
): string {
  return (words[template.other] || template.other).replace("{{count}}", "3");
}

/*
 * How each language the Dashboard speaks says "sync ..." as a command, the
 * verb where its grammar puts it: first ("Sync", "Synkroniser",
 * "Синхронизировать"), last ("... synchronisieren", "... सिंक करें",
 * "... 동기화", "...同期"), or after its object in Dutch ("Interval
 * synchroniseren naar ..."). A noun - "Synchronisierungsintervall", "सिंक
 * अंतराल", "동기화 간격", "the synchronization interval" - matches none
 * (#7710). Persian and Arabic name the action with its noun on every
 * button, so theirs only say it is one.
 */
const SYNC_COMMAND: Record<string, RegExp> = {
  en: /^Sync /,
  ar: /^مزامنة /,
  da: /^Synkronis[eé]r /,
  de: / synchronisieren$/,
  es: /^Sincronizar /,
  fa: /^همگام/,
  fr: /^Synchroniser /,
  hi: / सिंक करें$/,
  it: /^Sincronizza /,
  ja: /同期$/,
  ko: / 동기화$/,
  nl: / synchroniseren( |$)/,
  no: /^Synkroniser /,
  pt: /^Sincronizar /,
  ru: /^Синхронизировать /,
  sv: /^Synkronisera /,
  "zh-CN": /^(将.+)?同步/,
  "zh-TW": /^(將.+)?同步/,
};

// The four sync buttons: each one's title before the count is read, and its dialog's button.
const SYNC_BUTTONS: Array<{
  counted: PluralTemplate;
  countless: string;
  dialogButton: string;
}> = [
  {
    counted: SYNC_TO_LINKED_MONITORS_TITLES.criteria,
    countless: "Sync Criteria to Linked Monitors",
    dialogButton: "Sync Criteria",
  },
  {
    counted: SYNC_TO_LINKED_MONITORS_TITLES.interval,
    countless: "Sync Interval to Linked Monitors",
    dialogButton: "Sync Interval",
  },
  {
    counted: SYNC_TO_LINKED_MONITORS_TITLES.labels,
    countless: "Sync Labels to Linked Monitors",
    dialogButton: "Sync Labels",
  },
  {
    counted: SYNC_TO_LINKED_MONITORS_TITLES.customFields,
    countless: "Sync Custom Fields to Linked Monitors",
    dialogButton: "Sync Custom Fields",
  },
];

describe("Link Existing Monitors and the sync buttons, in German", () => {
  test("after a link of 1 monitor and then of 3 finishes: the titles are German, each in its number's form", async () => {
    await openPage("de");

    await link([CHECKOUT_ID]);
    linkedMonitors = 1;
    await changeFinished();

    await waitFor(() => {
      expect(titles()).toEqual({
        criteria: "Kriterien mit 1 verknüpften Monitor synchronisieren",
        interval: "Intervall mit 1 verknüpften Monitor synchronisieren",
        labels: "Beschriftungen mit 1 verknüpften Monitor synchronisieren",
        customFields:
          "Benutzerdefinierte Felder mit 1 verknüpften Monitor synchronisieren",
        linkedMonitors: "Verknüpfte Monitore (1)",
      });
    });

    await link([
      "60000000-0000-4000-8000-000000000002",
      "60000000-0000-4000-8000-000000000003",
      "60000000-0000-4000-8000-000000000004",
    ]);
    linkedMonitors = 4;
    await changeFinished();

    await waitFor(() => {
      expect(titles()).toEqual({
        criteria: "Kriterien mit 4 verknüpften Monitoren synchronisieren",
        interval: "Intervall mit 4 verknüpften Monitoren synchronisieren",
        labels: "Beschriftungen mit 4 verknüpften Monitoren synchronisieren",
        customFields:
          "Benutzerdefinierte Felder mit 4 verknüpften Monitoren synchronisieren",
        linkedMonitors: "Verknüpfte Monitore (4)",
      });
    });
  });

  test("Sync from Template says it in German, the monitor's name as written", async () => {
    await openPage("de");
    await runRowAction("Sync from Template");

    await waitFor(() => {
      expect(saidInTheCorner).toEqual([
        ["„Checkout API“ wurde aus dieser Vorlage synchronisiert.", undefined],
      ]);
    });
    // Nothing to click away: the page is free again.
    expect(screen.queryByTestId("modal-title")).toBeNull();
    // The monitor goes on watching what it watches.
    expect(syncOne).toHaveBeenCalledWith({
      monitorTemplateId: TEMPLATE_ID,
      monitorId: CHECKOUT_ID,
      keepOwnTargets: true,
    });
  });

  test("Sync from Template says how many incidents and alerts it resolved, after what it synced (#11453)", async () => {
    syncOne.mockResolvedValue(3);

    await openPage("de");
    await runRowAction("Sync from Template");

    const resolved: string = GERMAN[RESOLVED_BY_SYNC.other]!.replace(
      "{{count}}",
      "3",
    );

    await waitFor(() => {
      expect(saidInTheCorner).toEqual([
        ["„Checkout API“ wurde aus dieser Vorlage synchronisiert.", resolved],
      ]);
    });
  });

  test("each sync button says to sync before the count is read, as after it, and so does its dialog (#7710)", async () => {
    // The linked monitors' count is on its way: the buttons have no count to say yet.
    let answerCount: (count: number) => void = (): void => {};

    jest.spyOn(ModelAPI, "count").mockImplementation((() => {
      return new Promise<number>((resolve: (count: number) => void) => {
        answerCount = resolve;
      });
    }) as never);

    await openPage("de");

    const before: ReturnType<typeof titles> = titles();

    // The page hands each button the title the guard below reads in every language.
    expect([
      before.criteria,
      before.interval,
      before.labels,
      before.customFields,
    ]).toEqual(
      SYNC_BUTTONS.map((button: { countless: string }): string => {
        return button.countless;
      }),
    );

    expect({
      criteria: asDrawn("de", before.criteria),
      interval: asDrawn("de", before.interval),
      labels: asDrawn("de", before.labels),
      customFields: asDrawn("de", before.customFields),
    }).toEqual({
      criteria: "Kriterien mit verknüpften Monitoren synchronisieren",
      interval: "Intervall mit verknüpften Monitoren synchronisieren",
      labels: "Beschriftungen mit verknüpften Monitoren synchronisieren",
      customFields:
        "Benutzerdefinierte Felder mit verknüpften Monitoren synchronisieren",
    });

    // The Interval button's dialog: its title is the button's, and its own button says to sync.
    await pressSyncButton("Monitoring Interval");

    expect((await screen.findByTestId("modal-title")).textContent).toBe(
      "Intervall mit verknüpften Monitoren synchronisieren",
    );
    expect(screen.getByTestId("modal-footer-submit-button").textContent).toBe(
      "Intervall synchronisieren",
    );

    await act(async () => {
      answerCount(3);
    });

    await waitFor(() => {
      expect(titles().interval).toBe(
        "Intervall mit 3 verknüpften Monitoren synchronisieren",
      );
    });

    // Before the count and after it, every one is a command: "... synchronisieren".
    const after: ReturnType<typeof titles> = titles();

    for (const title of [
      asDrawn("de", before.criteria),
      asDrawn("de", before.interval),
      asDrawn("de", before.labels),
      asDrawn("de", before.customFields),
      after.criteria,
      after.interval,
      after.labels,
      after.customFields,
    ]) {
      expect(title).toMatch(SYNC_COMMAND["de"]!);
    }
  });
});

describe("Link Existing Monitors and the sync buttons, in Persian", () => {
  test("after a link of 1 monitor and then of 3 finishes: the titles are Persian, with Persian digits", async () => {
    await openPage("fa");

    await link([CHECKOUT_ID]);
    linkedMonitors = 1;
    await changeFinished();

    await waitFor(() => {
      expect(titles()).toEqual({
        criteria: "همگام‌سازی معیارها با ۱ مانیتور پیوندشده",
        interval: "همگام‌سازی بازه با ۱ مانیتور پیوندشده",
        labels: "همگام‌سازی برچسب‌ها با ۱ مانیتور پیوندشده",
        customFields: "همگام‌سازی فیلدهای سفارشی با ۱ مانیتور پیوندشده",
        linkedMonitors: "مانیتورهای پیوندشده (۱)",
      });
    });

    await link([
      "60000000-0000-4000-8000-000000000002",
      "60000000-0000-4000-8000-000000000003",
      "60000000-0000-4000-8000-000000000004",
    ]);
    linkedMonitors = 4;
    await changeFinished();

    await waitFor(() => {
      expect(titles()).toEqual({
        criteria: "همگام‌سازی معیارها با ۴ مانیتور پیوندشده",
        interval: "همگام‌سازی بازه با ۴ مانیتور پیوندشده",
        labels: "همگام‌سازی برچسب‌ها با ۴ مانیتور پیوندشده",
        customFields: "همگام‌سازی فیلدهای سفارشی با ۴ مانیتور پیوندشده",
        linkedMonitors: "مانیتورهای پیوندشده (۴)",
      });
    });

    // Not a Latin digit anywhere.
    expect(JSON.stringify(titles())).not.toMatch(/[0-9]/);
  });
});

/*
 * A linked monitor has a copy of the criteria, and an edit of the template
 * reaches it when somebody syncs. Nothing said so (#16490): a template that
 * was given an incident to open stood above monitors that opened none.
 */
describe("the page says which linked monitors differ from the template (#16490)", () => {
  const CORE_SWITCH: { id: string; name: string } = {
    id: "60000000-0000-4000-8000-000000000011",
    name: "core-sw-01",
  };
  const EDGE_SWITCH: { id: string; name: string } = {
    id: "60000000-0000-4000-8000-000000000012",
    name: "edge-sw-07 (Halle 3)",
  };

  const TWO_DIFFER: ChangeApi.MonitorTemplateDifferences = {
    linkedMonitors: 1200,
    criteria: { count: 2, monitors: [CORE_SWITCH, EDGE_SWITCH] },
    interval: { count: 0, monitors: [] },
  };

  const CRITERIA_NOTICE: string = "monitor-template-criteria-differ";
  const INTERVAL_NOTICE: string = "monitor-template-interval-differ";

  // The button that a notice carries: the sync of what differs.
  function noticeButton(testId: string): HTMLElement {
    return within(screen.getByTestId(testId)).getByRole("button");
  }

  test("nothing is said while every linked monitor has what the template says", async () => {
    await openPage("de");

    expect(readDifferences).toHaveBeenCalledWith(TEMPLATE_ID);
    expect(screen.queryByTestId(CRITERIA_NOTICE)).toBeNull();
    expect(screen.queryByTestId(INTERVAL_NOTICE)).toBeNull();
    expect(lastDetail("Criteria").cardProps!.buttons).toHaveLength(1);
  });

  test("nor when they could not be compared: the sync buttons stay on their cards", async () => {
    readDifferences.mockRejectedValue(
      new HTTPErrorResponse(500, { message: "Server Error" }, {}),
    );

    await openPage("de");

    expect(screen.queryByTestId(CRITERIA_NOTICE)).toBeNull();
    expect(lastDetail("Criteria").cardProps!.buttons).toHaveLength(1);
  });

  test("two of 1,200 differ in their criteria: the page says so in the reader's language and links to each", async () => {
    linkedMonitors = 1200;
    readDifferences.mockResolvedValue(TWO_DIFFER);

    await openPage("de");

    const notice: HTMLElement = await screen.findByTestId(CRITERIA_NOTICE);

    expect(notice).toHaveTextContent(
      dashboardTranslator("de").translatePlural(
        MONITORS_THAT_DIFFER.criteria,
        2,
        { total: "1.200" },
      ),
    );
    expect(
      within(notice)
        .getAllByRole("link")
        .map((link: HTMLElement) => {
          return [link.textContent, link.getAttribute("href")];
        }),
    ).toEqual([
      [CORE_SWITCH.name, expect.stringContaining(CORE_SWITCH.id)],
      [EDGE_SWITCH.name, expect.stringContaining(EDGE_SWITCH.id)],
    ]);

    // The interval is the same everywhere: nothing is said of it.
    expect(screen.queryByTestId(INTERVAL_NOTICE)).toBeNull();
  });

  test("more than it names are said as a number only", async () => {
    readDifferences.mockResolvedValue({
      ...TWO_DIFFER,
      criteria: { count: 900, monitors: [CORE_SWITCH, EDGE_SWITCH] },
    });

    await openPage("en");

    const notice: HTMLElement = await screen.findByTestId(CRITERIA_NOTICE);

    expect(notice).toHaveTextContent(
      "900 of 1,200 linked monitors do not use these criteria",
    );
    expect(within(notice).queryAllByRole("link")).toEqual([]);
  });

  test("the sync button moves into the notice while it is there, and starts one change for every linked monitor", async () => {
    linkedMonitors = 1200;
    readDifferences.mockResolvedValue(TWO_DIFFER);

    await openPage("en");
    await screen.findByTestId(CRITERIA_NOTICE);

    // One button for one thing: the card's own is gone, the interval's is not.
    expect(lastDetail("Criteria").cardProps!.buttons).toEqual([]);
    expect(lastDetail("Monitoring Interval").cardProps!.buttons).toHaveLength(
      1,
    );
    expect(noticeButton(CRITERIA_NOTICE)).toHaveTextContent(
      "Sync Criteria to 1,200 Linked Monitors",
    );

    await act(async () => {
      fireEvent.click(noticeButton(CRITERIA_NOTICE));
    });
    await confirm();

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
    // Its progress, in the dialog of any change.
    expect(lastChangeDialog()).toMatchObject({
      mode: MonitorTemplateChangeDialogMode.Progress,
      changeId: "change-1",
    });
  });

  test("the interval's notice syncs the interval and the probe agreement, and nothing else", async () => {
    readDifferences.mockResolvedValue({
      ...NONE_DIFFER,
      linkedMonitors: 2,
      interval: { count: 1, monitors: [CORE_SWITCH] },
    });

    await openPage("en");

    expect(await screen.findByTestId(INTERVAL_NOTICE)).toHaveTextContent(
      "1 of 2 linked monitors does not use this interval and probe agreement",
    );

    await act(async () => {
      fireEvent.click(noticeButton(INTERVAL_NOTICE));
    });
    await confirm();

    expect(startChange).toHaveBeenCalledWith(
      expect.objectContaining({
        settings: expect.objectContaining({
          sync: {
            fields: ["monitoringInterval", "minimumProbeAgreement"],
            keepOwnTargets: true,
          },
        }),
      }),
    );
  });

  test("while a change of the template's monitors runs, only the change is said: it may be the one that brings them in line", async () => {
    readDifferences.mockResolvedValue(TWO_DIFFER);
    activeChanges.mockResolvedValue([
      changeView({ status: MonitorTemplateChangeStatus.Running }),
    ]);

    await openPage("en");
    await screen.findByTestId("monitor-template-active-change");

    expect(screen.queryByTestId(CRITERIA_NOTICE)).toBeNull();
  });

  test("once a sync is done they are compared again, and the notice goes", async () => {
    readDifferences.mockResolvedValue(TWO_DIFFER);

    await openPage("en");
    await screen.findByTestId(CRITERIA_NOTICE);
    await act(async () => {
      fireEvent.click(noticeButton(CRITERIA_NOTICE));
    });
    await confirm();

    readDifferences.mockResolvedValue(NONE_DIFFER);
    await changeFinished();

    await waitFor(() => {
      expect(screen.queryByTestId(CRITERIA_NOTICE)).toBeNull();
    });
    expect(lastDetail("Criteria").cardProps!.buttons).toHaveLength(1);
  });

  test("an edit of the template's criteria compares them at once", async () => {
    await openPage("en");
    expect(screen.queryByTestId(CRITERIA_NOTICE)).toBeNull();

    readDifferences.mockResolvedValue(TWO_DIFFER);
    const saved: MonitorTemplate = new MonitorTemplate();
    saved.monitorSteps = new MonitorSteps();

    await act(async () => {
      lastDetail("Criteria").onSaveSuccess!(saved);
    });

    expect(await screen.findByTestId(CRITERIA_NOTICE)).toBeVisible();
  });
});

describe("the page's words about its linked monitors", () => {
  test("are worded in every language the Dashboard speaks, each count form", () => {
    const english: Record<string, string> = readDashboardLocale("en");
    const counted: Array<{ one: string; other: string }> = [
      SYNC_TO_LINKED_MONITORS_TITLES.criteria,
      SYNC_TO_LINKED_MONITORS_TITLES.interval,
      SYNC_TO_LINKED_MONITORS_TITLES.labels,
      SYNC_TO_LINKED_MONITORS_TITLES.customFields,
      RESOLVED_BY_SYNC,
      MONITORS_THAT_DIFFER.criteria,
      MONITORS_THAT_DIFFER.interval,
    ];
    const sentences: Array<string> = [
      LINKED_MONITORS_TITLE,
      SYNCED_MONITOR_RESULT,
      DIFFERENT_UNTIL_SYNCED,
    ];

    for (const template of counted) {
      expect(english[template.other]).toBe(template.other);
      expect(english[`${template.other}_one`]).toBe(template.one);
    }

    for (const sentence of sentences) {
      expect(english[sentence]).toBe(sentence);
    }

    for (const language of DASHBOARD_LANGUAGES) {
      const words: Record<string, string> = readDashboardLocale(language);
      const english3: Array<string> = counted.map(
        (template: { other: string }): string => {
          return forThree(english, template);
        },
      );
      const worded3: Array<string> = counted.map(
        (template: { other: string }): string => {
          return forThree(words, template);
        },
      );

      expect({
        language,
        counted: worded3.filter((text: string, index: number): boolean => {
          return text === english3[index];
        }),
        sentences: sentences.filter((sentence: string): boolean => {
          return !words[sentence] || words[sentence] === sentence;
        }),
      }).toEqual({ language, counted: [], sentences: [] });
    }
  });

  test("every sync button is a command in every language, before the count is read as after it, and so is its dialog's button (#7710)", () => {
    expect(Object.keys(SYNC_COMMAND).sort()).toEqual(
      ["en", ...DASHBOARD_LANGUAGES].sort(),
    );

    const english: Record<string, string> = readDashboardLocale("en");

    for (const button of SYNC_BUTTONS) {
      expect(english[button.countless]).toBe(button.countless);
      expect(english[button.dialogButton]).toBe(button.dialogButton);
    }

    for (const language of ["en", ...DASHBOARD_LANGUAGES]) {
      const reader: Translator = dashboardTranslator(language);
      const command: RegExp = SYNC_COMMAND[language]!;
      const notCommands: Array<string> = [];

      for (const button of SYNC_BUTTONS) {
        for (const title of [
          reader.translateText(button.countless)!,
          reader.translatePlural(button.counted, 1),
          reader.translatePlural(button.counted, 3),
          reader.translateText(button.dialogButton)!,
        ]) {
          if (!command.test(title)) {
            notCommands.push(title);
          }
        }
      }

      expect({ language, notCommands }).toEqual({ language, notCommands: [] });
    }
  });

  test("the Interval button says the same command before the count is read as after it, in the languages that once named it (#7710)", () => {
    // Each said "the synchronization interval" until the count was read, and its dialog's button always did.
    const interval: Record<
      string,
      { countless: string; counted: string; dialogButton: string }
    > = {
      de: {
        countless: "Intervall mit verknüpften Monitoren synchronisieren",
        counted: "Intervall mit 3 verknüpften Monitoren synchronisieren",
        dialogButton: "Intervall synchronisieren",
      },
      pt: {
        countless: "Sincronizar Intervalo com Monitores Vinculados",
        counted: "Sincronizar Intervalo com 3 Monitores Vinculados",
        dialogButton: "Sincronizar Intervalo",
      },
      nl: {
        countless: "Interval synchroniseren naar gekoppelde monitoren",
        counted: "Interval synchroniseren naar 3 gekoppelde monitoren",
        dialogButton: "Interval synchroniseren",
      },
      no: {
        countless: "Synkroniser intervall til koblede monitorer",
        counted: "Synkroniser intervall til 3 koblede monitorer",
        dialogButton: "Synkroniser intervall",
      },
      hi: {
        countless: "लिंक किए गए मॉनिटर के साथ अंतराल सिंक करें",
        counted: "लिंक किए गए 3 मॉनिटर के साथ अंतराल सिंक करें",
        dialogButton: "अंतराल सिंक करें",
      },
      ko: {
        countless: "연결된 모니터에 간격 동기화",
        counted: "연결된 모니터 3개에 간격 동기화",
        dialogButton: "간격 동기화",
      },
    };

    for (const [language, expected] of Object.entries(interval)) {
      const reader: Translator = dashboardTranslator(language);

      expect({
        language,
        countless: reader.translateText("Sync Interval to Linked Monitors"),
        counted: reader.translatePlural(
          SYNC_TO_LINKED_MONITORS_TITLES.interval,
          3,
        ),
        dialogButton: reader.translateText("Sync Interval"),
      }).toEqual({ language, ...expected });
    }
  });
});

describe("Link Existing Monitors, Unlink from Template and Delete change the template's monitors on the server (#11260, #11266)", () => {
  test("Link Existing Monitors asks whether the template's criteria and interval come too, on until switched off", async () => {
    await openPage("de");

    const linkButton: CardButton = lastTable().cardButtons!.find(
      (button: CardButton): boolean => {
        return button.title === "Link Existing Monitors";
      },
    )!;

    await act(async () => {
      linkButton.onClick!();
    });

    const form: CapturedFormModal = capturedModals[capturedModals.length - 1]!;

    expect(form.formProps?.initialValues).toEqual({
      monitorIds: [],
      applyTemplateSettings: true,
    });
    expect(
      form.formProps?.fields?.map(
        (field: { field?: JSONObject | undefined; title?: string }) => {
          return [Object.keys(field.field || {})[0], field.title];
        },
      ),
    ).toEqual([
      ["monitorIds", expect.anything()],
      ["applyTemplateSettings", APPLY_SETTINGS_TITLE],
    ]);
  });

  test("it starts one change for every monitor picked - an import's too - and shows its progress, not a request per monitor", async () => {
    await openPage("de");
    await link([CHECKOUT_ID, "60000000-0000-4000-8000-000000000002"]);

    expect(startChange).toHaveBeenCalledTimes(1);
    expect(startChange).toHaveBeenCalledWith({
      monitorTemplateId: TEMPLATE_ID,
      settings: {
        kind: MonitorTemplateChangeKind.Link,
        applyTemplateSettings: true,
        clearTemplateSettings: false,
        deleteTemplateWhenDone: false,
      },
      monitorIds: [CHECKOUT_ID, "60000000-0000-4000-8000-000000000002"],
    });

    // Not the old loop: no link-monitor request from the browser.
    expect(API.post).not.toHaveBeenCalled();

    expect(lastChangeDialog()).toMatchObject({
      mode: MonitorTemplateChangeDialogMode.Progress,
      changeId: "change-1",
      template: {
        id: TEMPLATE_ID,
        name: "Checkout",
        monitorType: MonitorType.API,
      },
    });
  });

  test("switched off, the monitors keep their own criteria until a sync", async () => {
    await openPage("de");
    await link([CHECKOUT_ID], false);

    expect(startChange).toHaveBeenCalledWith(
      expect.objectContaining({
        settings: expect.objectContaining({ applyTemplateSettings: false }),
      }),
    );
  });

  test("a change the server refuses to start is said in the link dialog, which stays open", async () => {
    startChange.mockRejectedValue(
      new HTTPErrorResponse(
        400,
        { message: "Pick at most 10,000 monitors." },
        {},
      ),
    );

    await openPage("de");
    await link([CHECKOUT_ID]);

    await waitFor(() => {
      expect(capturedModals[capturedModals.length - 1]!.error).toBe(
        "Pick at most 10,000 monitors.",
      );
    });
    expect(capturedChangeDialogs).toEqual([]);
  });

  test("Unlink from Template opens the change dialog for that one monitor, from this template", async () => {
    await openPage("de");
    await openRowAction("Unlink from Template");

    expect(lastChangeDialog().mode).toBe(
      MonitorTemplateChangeDialogMode.Unlink,
    );
    expect(
      lastChangeDialog().monitors?.map((monitor: Monitor) => {
        return [monitor.id?.toString(), monitor.name];
      }),
    ).toEqual([[CHECKOUT_ID, "Checkout API"]]);
    expect(lastChangeDialog().template).toEqual({
      id: TEMPLATE_ID,
      name: "Checkout",
      monitorType: MonitorType.API,
    });
    expect(API.post).not.toHaveBeenCalled();
  });

  test("the Linked Monitors table knows its template, for its Move to Another Template and Unlink from Template", async () => {
    await openPage("de");

    expect(
      (lastTable() as CapturedMonitorTable & { linkedToTemplate?: unknown })
        .linkedToTemplate,
    ).toEqual({
      id: TEMPLATE_ID,
      name: "Checkout",
      monitorType: MonitorType.API,
    });
  });

  test("with no monitors linked, Delete asks nothing more and deletes the template", async () => {
    const deleteItem: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "deleteItem")
      .mockResolvedValue(undefined as never);
    const navigate: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((() => {}) as never);

    await openPage("de");

    expect(lastDelete().confirmationContent).toBeUndefined();
    expect(lastDelete().hideDeleteToast).toBe(false);

    await act(async () => {
      await lastDelete().onDelete!();
      lastDelete().onDeleteSuccess();
    });

    expect(deleteItem).toHaveBeenCalledWith({
      modelType: MonitorTemplate,
      id: new ObjectID(TEMPLATE_ID),
    });
    expect(startChange).not.toHaveBeenCalled();
    expect(navigate).toHaveBeenCalledTimes(1);
  });

  test("with monitors linked, Delete asks what happens to them; keeping their settings deletes the template as it always did", async () => {
    linkedMonitors = 851;

    const deleteItem: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "deleteItem")
      .mockResolvedValue(undefined as never);
    jest.spyOn(Navigation, "navigate").mockImplementation((() => {}) as never);

    await openPage("de");

    await waitFor(() => {
      expect(lastDelete().confirmationContent?.props).toMatchObject({
        templateName: "Checkout",
        linkedMonitorCount: 851,
      });
    });

    await act(async () => {
      await lastDelete().onDelete!();
    });

    expect(deleteItem).toHaveBeenCalledTimes(1);
    expect(startChange).not.toHaveBeenCalled();
  });

  test("clearing the template's criteria from them first is a change on the server that deletes the template once nothing is linked to it", async () => {
    linkedMonitors = 851;
    startChange.mockResolvedValue(
      changeView({
        id: "change-delete",
        settings: {
          kind: MonitorTemplateChangeKind.Unlink,
          applyTemplateSettings: false,
          clearTemplateSettings: true,
          deleteTemplateWhenDone: true,
        },
      }),
    );

    const deleteItem: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "deleteItem")
      .mockResolvedValue(undefined as never);
    const navigate: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((() => {}) as never);

    await openPage("de");

    await waitFor(() => {
      expect(lastDelete().confirmationContent).toBeDefined();
    });

    await act(async () => {
      lastDelete().confirmationContent!.props.onChange(
        DeleteChoice.ClearCriteria,
      );
    });

    // The change says what it did: the delete's own toast would say it is gone already.
    expect(lastDelete().hideDeleteToast).toBe(true);

    await act(async () => {
      await lastDelete().onDelete!();
      lastDelete().onDeleteSuccess();
    });

    expect(startChange).toHaveBeenCalledWith({
      monitorTemplateId: TEMPLATE_ID,
      settings: {
        kind: MonitorTemplateChangeKind.Unlink,
        applyTemplateSettings: false,
        clearTemplateSettings: true,
        deleteTemplateWhenDone: true,
      },
      allLinkedToTemplate: true,
    });
    expect(deleteItem).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    expect(lastChangeDialog()).toMatchObject({
      mode: MonitorTemplateChangeDialogMode.Progress,
      changeId: "change-delete",
    });

    // Once the template is gone, its page goes too.
    await act(async () => {
      lastChangeDialog().onTemplateDeleted!();
    });
    expect(navigate).toHaveBeenCalledTimes(1);
  });

  test("a change of the template's monitors still running shows on its page, and opens its progress", async () => {
    activeChanges.mockResolvedValue([
      changeView({
        id: "change-running",
        status: MonitorTemplateChangeStatus.Running,
        progress: {
          ...emptyMonitorTemplateChangeProgress(2000),
          processed: 400,
          changed: 400,
        },
      }),
    ]);

    await openPage("de");

    const banner: HTMLElement = await screen.findByTestId(
      "monitor-template-active-change",
    );

    expect(activeChanges).toHaveBeenCalledWith(TEMPLATE_ID);
    expect(banner.textContent).toContain("400");
    expect(banner.textContent).toContain("2.000");

    await act(async () => {
      fireEvent.click(banner);
    });

    expect(lastChangeDialog()).toMatchObject({
      mode: MonitorTemplateChangeDialogMode.Progress,
      changeId: "change-running",
    });
  });

  test("while its dialog is closed, the line follows the change, and once it is done the page reads its monitors again", async () => {
    jest.useFakeTimers();
    tickOnTheInterval();

    try {
      activeChanges.mockResolvedValue([
        changeView({
          id: "change-running",
          status: MonitorTemplateChangeStatus.Running,
          progress: {
            ...emptyMonitorTemplateChangeProgress(2000),
            processed: 400,
            changed: 400,
          },
        }),
      ]);

      await openPage("de");
      await screen.findByTestId("monitor-template-active-change");

      const counted: Mock<AnyFunction> =
        ModelAPI.count as unknown as Mock<AnyFunction>;
      const countsBefore: number = counted.mock.calls.length;

      // Further on.
      activeChanges.mockResolvedValue([
        changeView({
          id: "change-running",
          status: MonitorTemplateChangeStatus.Running,
          progress: {
            ...emptyMonitorTemplateChangeProgress(2000),
            processed: 1500,
            changed: 1500,
          },
        }),
      ]);

      await act(async () => {
        jest.advanceTimersByTime(ACTIVE_CHANGE_REFRESH_MS);
      });

      await waitFor(() => {
        expect(
          screen.getByTestId("monitor-template-active-change").textContent,
        ).toContain("1.500");
      });
      expect(counted.mock.calls.length).toBe(countsBefore);

      // Done.
      activeChanges.mockResolvedValue([]);

      await act(async () => {
        jest.advanceTimersByTime(ACTIVE_CHANGE_REFRESH_MS);
      });

      await waitFor(() => {
        expect(
          screen.queryByTestId("monitor-template-active-change"),
        ).toBeNull();
      });
      expect(counted.mock.calls.length).toBeGreaterThan(countsBefore);
    } finally {
      jest.useRealTimers();
    }
  });

  /*
   * #12692: the line was read every ten seconds on a setInterval of its
   * own, on and on in a tab left hidden.
   */
  describe("the line follows the change only while the tab is shown", () => {
    const RUNNING: MonitorTemplateChangeView = changeView({
      id: "change-running",
      status: MonitorTemplateChangeStatus.Running,
      progress: {
        ...emptyMonitorTemplateChangeProgress(2000),
        processed: 400,
        changed: 400,
      },
    });

    test("hidden for an hour nothing is read; shown again, once at once, and again ten seconds later", async () => {
      jest.useFakeTimers();
      tickOnTheInterval();

      try {
        activeChanges.mockResolvedValue([RUNNING]);

        await openPage("de");
        await screen.findByTestId("monitor-template-active-change");
        const reads: number = activeChanges.mock.calls.length;

        await setTabVisibility("hidden");
        await advance(60 * 60 * 1000);
        expect(activeChanges.mock.calls.length).toBe(reads);

        await setTabVisibility("visible");
        expect(activeChanges.mock.calls.length).toBe(reads + 1);

        await advance(ACTIVE_CHANGE_REFRESH_MS - 1000);
        expect(activeChanges.mock.calls.length).toBe(reads + 1);
        await advance(1000);
        expect(activeChanges.mock.calls.length).toBe(reads + 2);
        expect(
          screen.getByTestId("monitor-template-active-change"),
        ).toBeInTheDocument();
      } finally {
        jest.useRealTimers();
      }
    });

    test("a read that outlasts the ten seconds is left to land: none starts on top of it", async () => {
      jest.useFakeTimers();
      tickOnTheInterval();

      try {
        activeChanges.mockResolvedValue([RUNNING]);

        await openPage("de");
        await screen.findByTestId("monitor-template-active-change");
        const reads: number = activeChanges.mock.calls.length;
        let answer: () => void = (): void => {};

        activeChanges.mockImplementation(() => {
          return new Promise((resolve: (value: unknown) => void) => {
            answer = (): void => {
              resolve([RUNNING]);
            };
          });
        });

        await advance(ACTIVE_CHANGE_REFRESH_MS);
        expect(activeChanges.mock.calls.length).toBe(reads + 1);

        // A minute goes by while it runs: not a read among it.
        await advance(60 * 1000);
        expect(activeChanges.mock.calls.length).toBe(reads + 1);

        activeChanges.mockResolvedValue([RUNNING]);
        await act(async () => {
          answer();
        });

        // The next ten seconds read once more, not the six it skipped.
        await advance(ACTIVE_CHANGE_REFRESH_MS);
        expect(activeChanges.mock.calls.length).toBe(reads + 2);
      } finally {
        jest.useRealTimers();
      }
    });
  });
});
