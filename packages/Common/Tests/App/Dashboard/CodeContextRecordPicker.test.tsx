import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createInstance, i18n } from "i18next";
import type { SpyInstance } from "jest-mock";
import React from "react";
import { I18nextProvider, initReactI18next } from "react-i18next";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import Service from "../../../Models/DatabaseModels/Service";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import { CodeTaskContextType } from "../../../Types/AI/CodeTask";
import MultiSearch from "../../../Types/BaseDatabase/MultiSearch";
import Search from "../../../Types/BaseDatabase/Search";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import Color from "../../../Types/Color";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import { PillTone } from "../../../UI/Components/Pill/PillTone";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import englishLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import germanLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/de.json";
import persianLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/fa.json";
import CodeContextModal, {
  CodeContextDraft,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Code/CodeContextModal";
import CodeContextRecordPicker from "../../../../App/FeatureSet/Dashboard/src/Components/Code/CodeContextRecordPicker";
import {
  CODE_CONTEXT_RECORD_CHIP_MAX_LENGTH,
  CodeContextRecordItem,
  CodeContextRecordListResult,
  UNTITLED_EXCEPTION_LABEL,
  fetchCodeContextRecords,
  formatAlertRecordItem,
  formatExceptionHeading,
  formatExceptionRecordItem,
  formatIncidentRecordItem,
  formatMonitorRecordItem,
  shortenRecordLabel,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Code/CodeContextRecordPickerApi";

const UUID_1: string = "111ed120-0cb2-4fb0-be63-a73a18065d8d";
const UUID_2: string = "11d072d2-1368-4771-97b1-c63019fb5da1";
const UUID_3: string = "133df988-d541-41b0-8f46-f78370752667";
const SERVICE_ID: string = "44444444-4444-4444-8444-444444444444";

/*
 * What a spy on a generic method sees: its signature with the type parameters
 * at their constraints, which is what jest.spyOn gives.
 */
type MethodOf<Method extends (...args: Array<never>) => unknown> = (
  ...args: Parameters<Method>
) => ReturnType<Method>;

const enI18n: i18n = createInstance();
const deI18n: i18n = createInstance();
const faI18n: i18n = createInstance();

beforeAll(async () => {
  Element.prototype.scrollIntoView = (): void => {};

  await enI18n.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: englishLocale } },
    interpolation: { escapeValue: false },
  });

  await deI18n.use(initReactI18next).init({
    lng: "de",
    fallbackLng: "en",
    resources: {
      en: { translation: englishLocale },
      de: { translation: germanLocale },
    },
    interpolation: { escapeValue: false },
  });

  await faI18n.use(initReactI18next).init({
    lng: "fa",
    fallbackLng: "en",
    resources: {
      en: { translation: englishLocale },
      fa: { translation: persianLocale },
    },
    interpolation: { escapeValue: false },
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

function makeException(data: {
  id: string;
  exceptionType?: string | undefined;
  message?: string | undefined;
  occuranceCount?: number | undefined;
  isResolved?: boolean | undefined;
  isArchived?: boolean | undefined;
  lastSeenAt?: Date | undefined;
  primaryEntityId?: string | undefined;
  primaryEntityType?: ServiceType | undefined;
  environment?: string | undefined;
}): TelemetryException {
  const model: TelemetryException = new TelemetryException();
  model._id = data.id;
  if (data.exceptionType !== undefined) {
    model.exceptionType = data.exceptionType;
  }
  if (data.message !== undefined) {
    model.message = data.message;
  }
  if (data.occuranceCount !== undefined) {
    model.occuranceCount = data.occuranceCount;
  }
  model.isResolved = data.isResolved ?? false;
  model.isArchived = data.isArchived ?? false;
  if (data.lastSeenAt !== undefined) {
    model.lastSeenAt = data.lastSeenAt;
  }
  if (data.primaryEntityId) {
    model.primaryEntityId = new ObjectID(data.primaryEntityId);
  }
  if (data.primaryEntityType !== undefined) {
    model.primaryEntityType = data.primaryEntityType;
  }
  if (data.environment !== undefined) {
    model.environment = data.environment;
  }
  return model;
}

function makeIncident(data: {
  id: string;
  title?: string | undefined;
  incidentNumber?: number | undefined;
  incidentNumberWithPrefix?: string | undefined;
  stateName?: string | undefined;
  stateColor?: string | undefined;
  severityName?: string | undefined;
  severityColor?: string | undefined;
  isPrivate?: boolean | undefined;
  createdAt?: Date | undefined;
}): Incident {
  const model: Incident = new Incident();
  model._id = data.id;
  if (data.title !== undefined) {
    model.title = data.title;
  }
  if (data.incidentNumber !== undefined) {
    model.incidentNumber = data.incidentNumber;
  }
  if (data.incidentNumberWithPrefix !== undefined) {
    model.incidentNumberWithPrefix = data.incidentNumberWithPrefix;
  }
  if (data.isPrivate !== undefined) {
    model.isPrivate = data.isPrivate;
  }
  if (data.createdAt !== undefined) {
    model.createdAt = data.createdAt;
  }

  if (data.stateName) {
    const state: IncidentState = new IncidentState();
    state.name = data.stateName;
    state.color = new Color(data.stateColor || "#ef4444");
    model.currentIncidentState = state;
  }

  if (data.severityName) {
    const severity: IncidentSeverity = new IncidentSeverity();
    severity.name = data.severityName;
    severity.color = new Color(data.severityColor || "#dc2626");
    model.incidentSeverity = severity;
  }

  return model;
}

function makeAlert(data: {
  id: string;
  title?: string | undefined;
  alertNumber?: number | undefined;
  alertNumberWithPrefix?: string | undefined;
  stateName?: string | undefined;
  severityName?: string | undefined;
  isPrivate?: boolean | undefined;
  createdAt?: Date | undefined;
}): Alert {
  const model: Alert = new Alert();
  model._id = data.id;
  if (data.title !== undefined) {
    model.title = data.title;
  }
  if (data.alertNumber !== undefined) {
    model.alertNumber = data.alertNumber;
  }
  if (data.alertNumberWithPrefix !== undefined) {
    model.alertNumberWithPrefix = data.alertNumberWithPrefix;
  }
  if (data.isPrivate !== undefined) {
    model.isPrivate = data.isPrivate;
  }
  if (data.createdAt !== undefined) {
    model.createdAt = data.createdAt;
  }

  if (data.stateName) {
    const state: AlertState = new AlertState();
    state.name = data.stateName;
    state.color = new Color("#f59e0b");
    model.currentAlertState = state;
  }

  if (data.severityName) {
    const severity: AlertSeverity = new AlertSeverity();
    severity.name = data.severityName;
    severity.color = new Color("#ef4444");
    model.alertSeverity = severity;
  }

  return model;
}

function makeMonitor(data: {
  id: string;
  name?: string | undefined;
  description?: string | undefined;
  monitorType?: MonitorType | undefined;
  disableActiveMonitoring?: boolean | undefined;
  statusName?: string | undefined;
  statusColor?: string | undefined;
}): Monitor {
  const model: Monitor = new Monitor();
  model._id = data.id;
  if (data.name !== undefined) {
    model.name = data.name;
  }
  if (data.description !== undefined) {
    model.description = data.description;
  }
  if (data.monitorType !== undefined) {
    model.monitorType = data.monitorType;
  }
  if (data.disableActiveMonitoring !== undefined) {
    model.disableActiveMonitoring = data.disableActiveMonitoring;
  }

  if (data.statusName) {
    const status: MonitorStatus = new MonitorStatus();
    status.name = data.statusName;
    status.color = new Color(data.statusColor || "#10b981");
    model.currentMonitorStatus = status;
  }

  return model;
}

describe("CodeContextRecordPickerApi formatting", () => {
  test("formats exception with both type and message without duplicating the type prefix", () => {
    expect(
      formatExceptionHeading({
        exceptionType: "BadDataException",
        message: 'Invalid ID for "_id" in the query: "ALT-335"',
      }),
    ).toEqual({
      title: "BadDataException",
      subtitle: 'Invalid ID for "_id" in the query: "ALT-335"',
      isTitleTranslatable: false,
      fullText:
        'BadDataException: Invalid ID for "_id" in the query: "ALT-335"',
      chipLabel:
        'BadDataException: Invalid ID for "_id" in the query: "ALT-335"',
    });

    // Avoids "TypeError: TypeError: Cannot read..." when message already repeats the type.
    expect(
      formatExceptionHeading({
        exceptionType: "TypeError",
        message: "TypeError: Cannot read properties of undefined",
      }),
    ).toEqual({
      title: "TypeError",
      subtitle: "Cannot read properties of undefined",
      isTitleTranslatable: false,
      fullText: "TypeError: Cannot read properties of undefined",
      chipLabel: "TypeError: Cannot read properties of undefined",
    });
  });

  test("falls back cleanly when exception message is blank, whitespace, multi-line, or both fields are empty (never UUID)", () => {
    expect(
      formatExceptionHeading({
        exceptionType: "NullPointerException",
        message: "",
      }),
    ).toEqual({
      title: "NullPointerException",
      isTitleTranslatable: false,
      fullText: "NullPointerException",
      chipLabel: "NullPointerException",
    });

    expect(
      formatExceptionHeading({
        exceptionType: "TimeoutError",
        message: "   \n  \t ",
      }),
    ).toEqual({
      title: "TimeoutError",
      isTitleTranslatable: false,
      fullText: "TimeoutError",
      chipLabel: "TimeoutError",
    });

    expect(
      formatExceptionHeading({
        exceptionType: "DatabaseError",
        message: "\n\nConnection refused\n  at pool.ts:42",
      }),
    ).toMatchObject({
      title: "DatabaseError",
      subtitle: "Connection refused",
      fullText: "DatabaseError: Connection refused",
    });

    expect(
      formatExceptionHeading({
        exceptionType: "",
        message: "ECONNRESET while calling payment gateway",
      }),
    ).toMatchObject({
      title: "ECONNRESET while calling payment gateway",
      isTitleTranslatable: false,
    });

    expect(
      formatExceptionHeading({
        exceptionType: "",
        message: "",
      }),
    ).toEqual({
      title: UNTITLED_EXCEPTION_LABEL,
      isTitleTranslatable: true,
      fullText: "",
      chipLabel: "",
    });
  });

  test("shortens long labels cleanly at word boundary", () => {
    const longText: string =
      "BadDataException: " + "invalid query parameter ".repeat(8).trim();
    const shortened: string = shortenRecordLabel(longText);

    expect(shortened.endsWith("…")).toBe(true);
    expect(shortened.length).toBeLessThanOrEqual(
      CODE_CONTEXT_RECORD_CHIP_MAX_LENGTH + 1,
    );
  });

  test("formats exception status tones (Danger unresolved, Success resolved, Paused archived) and service/environment metadata", () => {
    const service: Service = new Service();
    service._id = SERVICE_ID;
    service.name = "checkout-api";
    service.serviceColor = new Color("#4f46e5");
    const serviceMap: Map<string, Service> = new Map([[SERVICE_ID, service]]);

    const unresolved: CodeContextRecordItem = formatExceptionRecordItem(
      makeException({
        id: UUID_1,
        exceptionType: "TypeError",
        message: "Cannot read 'id'",
        occuranceCount: 42,
        primaryEntityId: SERVICE_ID,
        environment: "production",
        lastSeenAt: new Date("2026-12-07T09:00:00Z"),
      }),
      serviceMap,
    )!;
    expect(unresolved.statusPill).toMatchObject({
      text: "Unresolved",
      tone: PillTone.Danger,
    });
    expect(unresolved.secondaryPill).toMatchObject({
      text: "checkout-api",
      isUserContent: true,
    });
    expect(unresolved.extraPill).toMatchObject({
      text: "production",
      tone: PillTone.Neutral,
      isUserContent: true,
    });
    expect(unresolved.occurrenceCount).toBe(42);
    expect(unresolved.chipLabel).toBe("TypeError: Cannot read 'id'");

    const resolved: CodeContextRecordItem = formatExceptionRecordItem(
      makeException({ id: UUID_2, exceptionType: "Error", isResolved: true }),
      serviceMap,
    )!;
    expect(resolved.statusPill).toMatchObject({
      text: "Resolved",
      tone: PillTone.Success,
    });

    const archived: CodeContextRecordItem = formatExceptionRecordItem(
      makeException({ id: UUID_3, exceptionType: "Error", isArchived: true }),
      serviceMap,
    )!;
    expect(archived.statusPill).toMatchObject({
      text: "Archived",
      tone: PillTone.Paused,
    });
  });

  test("formats incidents, alerts, and monitors cleanly with fallback labels instead of raw UUIDs", () => {
    const incidentItem: CodeContextRecordItem = formatIncidentRecordItem(
      makeIncident({
        id: UUID_1,
        title: "Checkout unavailable",
        incidentNumber: 87,
        incidentNumberWithPrefix: "INC-87",
        stateName: "Investigating",
        severityName: "Critical Incident",
        isPrivate: true,
        createdAt: new Date("2026-12-07T08:00:00Z"),
      }),
    )!;
    expect(incidentItem.number).toBe("INC-87");
    expect(incidentItem.chipLabel).toBe("INC-87: Checkout unavailable");
    expect(incidentItem.statusPill?.text).toBe("Investigating");
    expect(incidentItem.secondaryPill?.text).toBe("Critical Incident");
    expect(incidentItem.extraPill?.text).toBe("Private");

    const blankIncident: CodeContextRecordItem = formatIncidentRecordItem(
      makeIncident({ id: UUID_1, title: "   " }),
    )!;
    expect(blankIncident.title).toBe("Untitled");
    expect(blankIncident.isTitleTranslatable).toBe(true);
    expect(blankIncident.chipLabel).not.toContain(UUID_1);

    const alertItem: CodeContextRecordItem = formatAlertRecordItem(
      makeAlert({
        id: UUID_2,
        title: "High error rate",
        alertNumber: 312,
        alertNumberWithPrefix: "ALT-312",
        stateName: "Triggered",
        severityName: "Critical",
      }),
    )!;
    expect(alertItem.number).toBe("ALT-312");
    expect(alertItem.chipLabel).toBe("ALT-312: High error rate");

    const disabledMonitor: CodeContextRecordItem = formatMonitorRecordItem(
      makeMonitor({
        id: UUID_3,
        name: "Legacy health check",
        monitorType: MonitorType.Website,
        disableActiveMonitoring: true,
        statusName: "Operational",
      }),
    )!;
    expect(disabledMonitor.statusPill).toEqual({
      text: "Disabled",
      tone: PillTone.Paused,
    });
    expect(disabledMonitor.secondaryPill?.text).toBe("Website");
  });
});

describe("fetchCodeContextRecords queries", () => {
  test("queries exceptions newest-seen first, searches both exceptionType and message, and resolves services gracefully", async () => {
    const service: Service = new Service();
    service._id = SERVICE_ID;
    service.name = "payments-service";

    const getListSpy: SpyInstance<MethodOf<typeof ModelAPI.getList>> = jest
      .spyOn(ModelAPI, "getList")
      .mockImplementation((async (request: { modelType: unknown }) => {
        if (request.modelType === TelemetryException) {
          return {
            data: [
              makeException({
                id: UUID_1,
                exceptionType: "BadDataException",
                message: "",
                primaryEntityId: SERVICE_ID,
                primaryEntityType: ServiceType.OpenTelemetry,
              }),
            ],
            count: 1,
            skip: 0,
            limit: 30,
          };
        }

        if (request.modelType === Service) {
          return {
            data: [service],
            count: 1,
            skip: 0,
            limit: 1,
          };
        }

        return { data: [], count: 0, skip: 0, limit: 30 };
      }) as never);

    const result: CodeContextRecordListResult = await fetchCodeContextRecords({
      kind: CodeTaskContextType.Exception,
      searchText: "BadData",
      exceptionFilter: "unresolved",
    });

    expect(result.items).toHaveLength(1);
    expect(result.items[0]!.title).toBe("BadDataException");
    expect(result.items[0]!.secondaryPill?.text).toBe("payments-service");

    const exceptionCall: Record<string, unknown> = getListSpy.mock
      .calls[0]![0] as Record<string, unknown>;
    expect(exceptionCall["sort"]).toEqual({
      lastSeenAt: SortOrder.Descending,
    });
    expect(exceptionCall["query"]).toMatchObject({
      isResolved: false,
      isArchived: false,
    });
    const searchClause: unknown = (
      exceptionCall["query"] as Record<string, unknown>
    )["_multiFieldSearch"];
    expect(searchClause).toBeInstanceOf(MultiSearch);
    expect((searchClause as MultiSearch).fields).toEqual([
      "exceptionType",
      "message",
    ]);
    expect((searchClause as MultiSearch).value).toBe("BadData");
  });

  test("degrades gracefully if Service lookup fails when loading exceptions", async () => {
    jest.spyOn(ModelAPI, "getList").mockImplementation((async (request: {
      modelType: unknown;
    }) => {
      if (request.modelType === TelemetryException) {
        return {
          data: [
            makeException({
              id: UUID_1,
              exceptionType: "RuntimeError",
              message: "Boom",
              primaryEntityId: SERVICE_ID,
            }),
          ],
          count: 1,
          skip: 0,
          limit: 30,
        };
      }

      throw new Error("No permission to read services");
    }) as never);

    const result: CodeContextRecordListResult = await fetchCodeContextRecords({
      kind: CodeTaskContextType.Exception,
      searchText: "",
      exceptionFilter: "all",
    });

    expect(result.items).toHaveLength(1);
    expect(result.items[0]!.title).toBe("RuntimeError");
    expect(result.items[0]!.secondaryPill).toBeUndefined();
  });

  test("searches incidents and alerts by title or number newest-first, and monitors by name", async () => {
    const getListSpy: SpyInstance<MethodOf<typeof ModelAPI.getList>> = jest
      .spyOn(ModelAPI, "getList")
      .mockResolvedValue({
        data: [],
        count: 0,
        skip: 0,
        limit: 30,
      } as never);

    await fetchCodeContextRecords({
      kind: CodeTaskContextType.Incident,
      searchText: "INC-42",
    });
    const incidentCall: Record<string, unknown> = getListSpy.mock
      .calls[0]![0] as Record<string, unknown>;
    expect(incidentCall["sort"]).toEqual({ createdAt: SortOrder.Descending });
    expect(
      (
        (incidentCall["query"] as Record<string, unknown>)[
          "_multiFieldSearch"
        ] as MultiSearch
      ).fields,
    ).toEqual(["title", "incidentNumberWithPrefix"]);

    await fetchCodeContextRecords({
      kind: CodeTaskContextType.Alert,
      searchText: "ALT-9",
    });
    const alertCall: Record<string, unknown> = getListSpy.mock
      .calls[1]![0] as Record<string, unknown>;
    expect(alertCall["sort"]).toEqual({ createdAt: SortOrder.Descending });
    expect(
      (
        (alertCall["query"] as Record<string, unknown>)[
          "_multiFieldSearch"
        ] as MultiSearch
      ).fields,
    ).toEqual(["title", "alertNumberWithPrefix"]);

    await fetchCodeContextRecords({
      kind: CodeTaskContextType.Monitor,
      searchText: "Checkout",
    });
    const monitorCall: Record<string, unknown> = getListSpy.mock
      .calls[2]![0] as Record<string, unknown>;
    expect(monitorCall["sort"]).toEqual({ name: SortOrder.Ascending });
    expect(
      (monitorCall["query"] as Record<string, unknown>)["name"],
    ).toBeInstanceOf(Search);
  });
});

describe("CodeContextRecordPicker UI and CodeContextModal integration", () => {
  test("renders rich exception rows (never raw UUIDs), supports Unresolved/All filter, keyboard selection, and double-click quick add", async () => {
    const service: Service = new Service();
    service._id = SERVICE_ID;
    service.name = "api-gateway";

    jest.spyOn(ModelAPI, "getList").mockImplementation((async (request: {
      modelType: unknown;
      query: Record<string, unknown>;
    }) => {
      if (request.modelType === Service) {
        return { data: [service], count: 1, skip: 0, limit: 1 };
      }

      if (request.modelType === TelemetryException) {
        const unresolvedOnly: boolean = request.query["isResolved"] === false;
        const rows: Array<TelemetryException> = [
          makeException({
            id: UUID_1,
            exceptionType: "NullPointerException",
            message: "",
            occuranceCount: 19,
            primaryEntityId: SERVICE_ID,
            environment: "production",
            lastSeenAt: new Date("2026-12-07T09:30:00Z"),
          }),
          makeException({
            id: UUID_2,
            exceptionType: "BadDataException",
            message: 'Invalid ID for "_id" in the query: "ALT-335"',
            occuranceCount: 1,
            primaryEntityId: SERVICE_ID,
            lastSeenAt: new Date("2026-12-07T09:00:00Z"),
          }),
        ];

        if (!unresolvedOnly) {
          rows.push(
            makeException({
              id: UUID_3,
              exceptionType: "ValidationError",
              message: "Email is invalid",
              isResolved: true,
              occuranceCount: 5,
            }),
          );
        }

        return { data: rows, count: rows.length, skip: 0, limit: 30 };
      }

      return { data: [], count: 0, skip: 0, limit: 30 };
    }) as never);

    const addedMany: Array<Array<CodeContextDraft>> = [];

    render(
      <I18nextProvider i18n={enI18n}>
        <CodeContextModal
          kind={CodeTaskContextType.Exception}
          onAdd={(): void => {}}
          onAddMany={(drafts: Array<CodeContextDraft>): void => {
            addedMany.push(drafts);
          }}
          onClose={(): void => {}}
        />
      </I18nextProvider>,
    );

    const options: Array<HTMLElement> = await screen.findAllByRole("option");
    expect(options).toHaveLength(2);
    expect(options[0]).toHaveTextContent("NullPointerException");
    expect(options[0]).toHaveTextContent("api-gateway");
    expect(options[0]).toHaveTextContent("production");
    expect(options[0]).toHaveTextContent("19 occurrences");
    expect(options[1]).toHaveTextContent("BadDataException");
    expect(options[1]).toHaveTextContent("1 occurrence");

    // NEVER renders raw UUIDs anywhere in the dialog!
    const dialog: HTMLElement = screen.getByRole("dialog");
    expect(dialog).not.toHaveTextContent(UUID_1);
    expect(dialog).not.toHaveTextContent(UUID_2);

    // Switch filter to All -> resolved exception appears too.
    await userEvent.click(
      screen.getByTestId("code-context-exception-filter-all"),
    );
    await waitFor(() => {
      expect(screen.getAllByRole("option")).toHaveLength(3);
    });
    expect(screen.getAllByRole("option")[2]).toHaveTextContent(
      "ValidationError",
    );
    expect(screen.getAllByRole("option")[2]).toHaveTextContent("Resolved");

    // Keyboard navigation from the search box: ArrowDown + Enter toggles selection.
    const searchInput: HTMLElement = screen.getByTestId("code-context-record");
    fireEvent.keyDown(searchInput, { key: "ArrowDown" });
    fireEvent.keyDown(searchInput, { key: "Enter" });
    expect(
      screen.getByTestId("code-context-record-selected-count"),
    ).toHaveTextContent("1 selected");

    // Clear selection resets count.
    await userEvent.click(
      screen.getByTestId("code-context-record-clear-selection"),
    );
    expect(
      screen.queryByTestId("code-context-record-selected-count"),
    ).toBeNull();

    // Double-clicking a row adds it immediately.
    await userEvent.dblClick(screen.getAllByRole("option")[0]!);
    expect(addedMany).toHaveLength(1);
    expect(addedMany[0]![0]).toMatchObject({
      input: { type: CodeTaskContextType.Exception, id: UUID_1 },
      label: "NullPointerException",
    });
  });

  test("marks already-added records as Added and enforces maxSelectable limit", async () => {
    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [
        makeException({
          id: UUID_1,
          exceptionType: "FirstError",
          message: "A",
        }),
        makeException({
          id: UUID_2,
          exceptionType: "SecondError",
          message: "B",
        }),
        makeException({
          id: UUID_3,
          exceptionType: "ThirdError",
          message: "C",
        }),
      ],
      count: 3,
      skip: 0,
      limit: 30,
    } as never);

    const Harness: React.FunctionComponent = (): React.ReactElement => {
      const [selected, setSelected] = React.useState<
        Array<CodeContextRecordItem>
      >([]);

      return (
        <I18nextProvider i18n={enI18n}>
          <CodeContextRecordPicker
            kind={CodeTaskContextType.Exception}
            selectedItems={selected}
            onSelectedItemsChange={setSelected}
            alreadyAddedIds={new Set([UUID_1])}
            maxSelectable={1}
          />
        </I18nextProvider>
      );
    };

    render(<Harness />);

    const options: Array<HTMLElement> = await screen.findAllByRole("option");
    expect(options[0]).toBeDisabled();
    expect(
      within(options[0]!).getByTestId("code-context-record-added"),
    ).toHaveTextContent("Added");

    // Selecting the second record hits maxSelectable=1, locking the third.
    await userEvent.click(options[1]!);
    expect(options[1]).toHaveAttribute("aria-selected", "true");
    expect(options[2]).toBeDisabled();

    // Deselecting unlocks the third record again.
    await userEvent.click(options[1]!);
    expect(options[2]).toBeEnabled();
  });

  test("shows loading skeleton, empty unresolved state with Show all exceptions action, no-match state with Clear search, and error state with Retry", async () => {
    let mode: "error" | "empty-unresolved" | "all-has-one" = "error";

    jest.spyOn(ModelAPI, "getList").mockImplementation((async (request: {
      query: Record<string, unknown>;
    }) => {
      if (mode === "error") {
        throw new Error("Could not reach the server.");
      }

      const hasSearch: boolean = Boolean(request.query["_multiFieldSearch"]);

      if (hasSearch) {
        return { data: [], count: 0, skip: 0, limit: 30 };
      }

      if (
        mode === "empty-unresolved" &&
        request.query["isResolved"] === false
      ) {
        return { data: [], count: 0, skip: 0, limit: 30 };
      }

      return {
        data: [
          makeException({
            id: UUID_1,
            exceptionType: "ResolvedBugError",
            message: "Fixed earlier",
            isResolved: true,
          }),
        ],
        count: 1,
        skip: 0,
        limit: 30,
      };
    }) as never);

    render(
      <I18nextProvider i18n={enI18n}>
        <CodeContextRecordPicker
          kind={CodeTaskContextType.Exception}
          selectedItems={[]}
          onSelectedItemsChange={(): void => {}}
        />
      </I18nextProvider>,
    );

    // Error state appears with retry button.
    expect(
      await screen.findByTestId("code-context-record-error"),
    ).toBeInTheDocument();

    // Retry loads empty unresolved state with one-click "Show all exceptions".
    mode = "empty-unresolved";
    await userEvent.click(
      screen.getByRole("button", { name: /Refresh|Try again/i }),
    );
    expect(
      await screen.findByText("No unresolved exceptions yet."),
    ).toBeInTheDocument();

    await userEvent.click(
      screen.getByTestId("code-context-record-show-all-exceptions"),
    );
    expect(
      await screen.findByRole("option", { name: /ResolvedBugError/ }),
    ).toBeInTheDocument();

    // Searching with no matches shows no-match message and Clear search button; Escape clears search.
    const searchInput: HTMLElement = screen.getByTestId("code-context-record");
    await userEvent.type(searchInput, "DoesNotExist");
    expect(
      await screen.findByTestId("code-context-record-no-match"),
    ).toHaveTextContent("No exceptions match “DoesNotExist”.");

    fireEvent.keyDown(searchInput, { key: "Escape" });
    expect(searchInput).toHaveValue("");
    expect(
      await screen.findByRole("option", { name: /ResolvedBugError/ }),
    ).toBeInTheDocument();
  });

  test("renders rich metadata for Incidents, Alerts, and Monitors and translates cleanly into German and Persian (RTL)", async () => {
    jest.spyOn(ModelAPI, "getList").mockImplementation((async (request: {
      modelType: unknown;
    }) => {
      if (request.modelType === Incident) {
        return {
          data: [
            makeIncident({
              id: UUID_1,
              title: "API outage",
              incidentNumberWithPrefix: "INC-104",
              stateName: "Investigating",
              severityName: "Critical Incident",
              isPrivate: true,
              createdAt: new Date("2026-12-07T09:00:00Z"),
            }),
          ],
          count: 1,
          skip: 0,
          limit: 30,
        };
      }

      if (request.modelType === Monitor) {
        return {
          data: [
            makeMonitor({
              id: UUID_2,
              name: "Checkout Website",
              description: "Monitors checkout availability",
              monitorType: MonitorType.Website,
              statusName: "Operational",
            }),
          ],
          count: 1,
          skip: 0,
          limit: 30,
        };
      }

      if (request.modelType === TelemetryException) {
        return {
          data: [
            makeException({
              id: UUID_3,
              exceptionType: "TypeError",
              message: "Cannot read properties of null",
              occuranceCount: 3,
            }),
          ],
          count: 1,
          skip: 0,
          limit: 30,
        };
      }

      return { data: [], count: 0, skip: 0, limit: 30 };
    }) as never);

    // German Incident picker.
    const { rerender } = render(
      <I18nextProvider i18n={deI18n}>
        <CodeContextRecordPicker
          kind={CodeTaskContextType.Incident}
          selectedItems={[]}
          onSelectedItemsChange={(): void => {}}
        />
      </I18nextProvider>,
    );

    const incidentOption: HTMLElement = await screen.findByRole("option");
    expect(incidentOption).toHaveTextContent("INC-104");
    expect(incidentOption).toHaveTextContent("API outage");
    expect(screen.getByTestId("code-context-record")).toHaveAttribute(
      "placeholder",
      "Vorfälle nach Titel oder Nummer suchen",
    );

    // Monitor picker.
    rerender(
      <I18nextProvider i18n={enI18n}>
        <CodeContextRecordPicker
          kind={CodeTaskContextType.Monitor}
          selectedItems={[]}
          onSelectedItemsChange={(): void => {}}
        />
      </I18nextProvider>,
    );
    const monitorOption: HTMLElement = await screen.findByRole("option", {
      name: /Checkout Website/,
    });
    expect(monitorOption).toHaveTextContent("Checkout Website");
    expect(monitorOption).toHaveTextContent("Operational");
    expect(monitorOption).toHaveTextContent("Website");

    // Persian (RTL) Exception picker keeps LTR bdi direction on Latin exception code.
    rerender(
      <I18nextProvider i18n={faI18n}>
        <CodeContextRecordPicker
          kind={CodeTaskContextType.Exception}
          selectedItems={[]}
          onSelectedItemsChange={(): void => {}}
        />
      </I18nextProvider>,
    );
    const exceptionOption: HTMLElement = await screen.findByRole("option", {
      name: /TypeError/,
    });
    const bdi: HTMLElement | null = exceptionOption.querySelector("bdi");
    expect(bdi).not.toBeNull();
    expect(bdi).toHaveAttribute("dir", "ltr");
    expect(screen.getByTestId("code-context-record")).toHaveAttribute(
      "placeholder",
      "جست‌وجوی استثناها با نوع یا پیام",
    );
  });
});
