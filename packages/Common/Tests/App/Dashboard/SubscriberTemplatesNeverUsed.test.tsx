import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A TEMPLATE NOBODY EVER GETS IS NOT OFFERED, AND SAYS SO WHERE IT IS (#20557).
 *
 * Every webhook gets the standard JSON payload, and a confirmation, the
 * welcome and a report are filled in from an Email template only. The
 * Dashboard offered to write the others too: a Webhook tab with a ready JSON
 * text to start from, and SMS, Slack and Microsoft Teams templates of every
 * event.
 *
 * The tables and cards are stubbed and their props recorded; the tabs are
 * drawn for real.
 */

const recordedTables: Array<Record<string, unknown>> = [];

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): ReactElement => {
      recordedTables.push(props);
      return React.createElement("div");
    },
  };
});

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return React.createElement("div");
    },
  };
});

jest.mock("../../../UI/Components/ModelDelete/ModelDelete", () => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return React.createElement("div");
    },
  };
});

jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return React.createElement("div");
    },
  };
});

const countMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      count: (...args: Array<unknown>): unknown => {
        return countMock(...args);
      },
      getList: async (): Promise<unknown> => {
        return { data: [], count: 0, skip: 0, limit: 0 };
      },
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
    },
  };
});

import SubscriberNotificationTemplates from "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/Settings/SubscriberNotificationTemplates";
import SubscriberNotificationTemplateView from "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/Settings/SubscriberNotificationTemplateView";
import {
  ONLY_EMAIL_TEMPLATES_USED,
  WEBHOOK_TEMPLATES_NOT_USED,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/SubscriberTemplateConfiguration";
import StatusPageSubscriberNotificationTemplate from "../../../Models/DatabaseModels/StatusPageSubscriberNotificationTemplate";
import StatusPageSubscriberNotificationTemplateStatusPage from "../../../Models/DatabaseModels/StatusPageSubscriberNotificationTemplateStatusPage";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import StatusPageSubscriberNotificationEventType from "../../../Types/StatusPage/StatusPageSubscriberNotificationEventType";
import StatusPageSubscriberNotificationMethod from "../../../Types/StatusPage/StatusPageSubscriberNotificationMethod";
import { PAGE_SKELETON_TEST_ID } from "../../../UI/Components/Page/PageSkeleton";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";

const PROJECT_ID: string = "20557000-0000-4000-8000-000000000001";
const TEMPLATE_ID: string = "20557000-0000-4000-8000-000000000002";
const PATH: string = "/status-pages/settings/subscriber-templates";

const { Email, SMS, Slack, MicrosoftTeams, Webhook } =
  StatusPageSubscriberNotificationMethod;
const {
  SubscriberSubscriptionConfirmation,
  SubscriberSubscribed,
  SubscriberReport,
  SubscriberIncidentCreated,
} = StatusPageSubscriberNotificationEventType;

beforeEach(() => {
  window.history.replaceState(null, "", PATH);
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest
    .spyOn(Navigation, "getLastParamAsObjectID")
    .mockReturnValue(new ObjectID(TEMPLATE_ID));
});

afterEach(() => {
  cleanup();
  recordedTables.length = 0;
  countMock.mockReset();
  getItemMock.mockReset();
  jest.restoreAllMocks();
});

async function renderPage(page: ReactElement): Promise<void> {
  await act(async (): Promise<void> => {
    render(<MemoryRouter>{page}</MemoryRouter>);
  });
}

async function renderTemplates(): Promise<void> {
  await renderPage(
    <SubscriberNotificationTemplates
      pageRoute={new Route(PATH)}
      currentProject={null}
      hasPaymentMethod={false}
    />,
  );
}

async function renderTemplate(
  notificationMethod: StatusPageSubscriberNotificationMethod,
  eventType: StatusPageSubscriberNotificationEventType,
): Promise<void> {
  const template: StatusPageSubscriberNotificationTemplate =
    new StatusPageSubscriberNotificationTemplate();
  template.notificationMethod = notificationMethod;
  template.eventType = eventType;
  getItemMock.mockImplementation(async (): Promise<unknown> => {
    return template;
  });

  await renderPage(
    <SubscriberNotificationTemplateView
      pageRoute={new Route(`${PATH}/${TEMPLATE_ID}`)}
      currentProject={null}
      hasPaymentMethod={false}
    />,
  );
}

function tabs(): Array<string> {
  return screen.getAllByRole("tab").map((tab: HTMLElement): string => {
    return tab.textContent || "";
  });
}

function lastTable(modelType: unknown): Record<string, unknown> {
  const table: Record<string, unknown> | undefined = [...recordedTables]
    .reverse()
    .find((props: Record<string, unknown>): boolean => {
      return props["modelType"] === modelType;
    });

  if (!table) {
    throw new Error("The page drew no such table");
  }

  return table;
}

// The events the table's form offers a new template for.
function offeredEvents(table: Record<string, unknown>): Array<unknown> {
  const field: Record<string, unknown> | undefined = (
    table["formFields"] as Array<Record<string, unknown>>
  ).find((formField: Record<string, unknown>): boolean => {
    return Boolean(
      (formField["field"] as Record<string, unknown>)["eventType"],
    );
  });

  return (field!["dropdownOptions"] as Array<{ value: unknown }>).map(
    (option: { value: unknown }): unknown => {
      return option.value;
    },
  );
}

describe("Subscriber Templates", () => {
  test("a project without Webhook templates has no tab for them", async () => {
    countMock.mockImplementation(async (): Promise<number> => {
      return 0;
    });

    await renderTemplates();

    expect(tabs()).toEqual([Email, SMS, Slack, MicrosoftTeams]);
    expect(countMock).toHaveBeenCalledTimes(1);

    const { modelType, query } = countMock.mock.calls[0]![0] as {
      modelType: unknown;
      query: Record<string, unknown>;
    };

    expect(modelType).toBe(StatusPageSubscriberNotificationTemplate);
    expect(String(query["projectId"])).toBe(PROJECT_ID);
    expect(query["notificationMethod"]).toBe(Webhook);
  });

  test("the ones a project has are listed and can be deleted, and none can be added", async () => {
    countMock.mockImplementation(async (): Promise<number> => {
      return 2;
    });
    // As Back from the page of one of them opens it.
    window.history.replaceState(null, "", `${PATH}?tab=webhook`);

    await renderTemplates();

    expect(tabs()).toEqual([Email, SMS, Slack, MicrosoftTeams, Webhook]);
    expect(screen.getByRole("tab", { name: Webhook })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    const table: Record<string, unknown> = lastTable(
      StatusPageSubscriberNotificationTemplate,
    );

    expect(
      (table["query"] as Record<string, unknown>)["notificationMethod"],
    ).toBe(Webhook);
    expect(table["isCreateable"]).toBe(false);
    expect(table["isDeleteable"]).toBe(true);
    expect(table["isViewable"]).toBe(true);
    expect((table["cardProps"] as Record<string, unknown>)["description"]).toBe(
      WEBHOOK_TEMPLATES_NOT_USED,
    );
  });

  test("no tab is drawn before it is known, and all of them when it cannot be read", async () => {
    let refuse: (error: Error) => void = (): void => {};
    countMock.mockImplementation((): Promise<number> => {
      return new Promise<number>(
        (_resolve: (count: number) => void, reject: (error: Error) => void) => {
          refuse = reject;
        },
      );
    });

    await renderTemplates();

    expect(screen.getByTestId(PAGE_SKELETON_TEST_ID)).toBeInTheDocument();
    expect(screen.queryAllByRole("tab")).toEqual([]);

    await act(async (): Promise<void> => {
      refuse(new Error("Request failed"));
    });

    expect(tabs()).toEqual([Email, SMS, Slack, MicrosoftTeams, Webhook]);
  });

  test.each([
    [Email, true],
    [SMS, false],
    [Slack, false],
    [MicrosoftTeams, false],
  ] as Array<[StatusPageSubscriberNotificationMethod, boolean]>)(
    "a new %s template is offered for the events that use one",
    async (
      method: StatusPageSubscriberNotificationMethod,
      isForEveryEvent: boolean,
    ) => {
      countMock.mockImplementation(async (): Promise<number> => {
        return 0;
      });
      window.history.replaceState(
        null,
        "",
        `${PATH}?tab=${method.toLowerCase().replace(" ", "-")}`,
      );

      await renderTemplates();

      const table: Record<string, unknown> = lastTable(
        StatusPageSubscriberNotificationTemplate,
      );

      expect(
        (table["query"] as Record<string, unknown>)["notificationMethod"],
      ).toBe(method);
      expect(table["isCreateable"]).toBe(true);

      const offered: Array<unknown> = offeredEvents(table);

      for (const eventType of Object.values(
        StatusPageSubscriberNotificationEventType,
      )) {
        const usesOnlyEmail: boolean = [
          SubscriberSubscriptionConfirmation,
          SubscriberSubscribed,
          SubscriberReport,
        ].includes(eventType);

        expect([eventType, offered.includes(eventType)]).toEqual([
          eventType,
          isForEveryEvent || !usesOnlyEmail,
        ]);
      }
    },
  );
});

describe("a template's own page", () => {
  test.each([
    [Webhook, SubscriberIncidentCreated, WEBHOOK_TEMPLATES_NOT_USED],
    [SMS, SubscriberSubscribed, ONLY_EMAIL_TEMPLATES_USED],
    [Slack, SubscriberReport, ONLY_EMAIL_TEMPLATES_USED],
  ] as Array<
    [
      StatusPageSubscriberNotificationMethod,
      StatusPageSubscriberNotificationEventType,
      string,
    ]
  >)(
    "a %s template of %s is said not to be used, and is linked to no more pages",
    async (
      method: StatusPageSubscriberNotificationMethod,
      eventType: StatusPageSubscriberNotificationEventType,
      reason: string,
    ) => {
      await renderTemplate(method, eventType);

      const notUsed: HTMLElement = screen.getByTestId("template-not-used");

      expect(notUsed).toHaveTextContent("This Template Is Not Used");
      expect(notUsed).toHaveTextContent(reason);

      const pages: Record<string, unknown> = lastTable(
        StatusPageSubscriberNotificationTemplateStatusPage,
      );

      expect(pages["isCreateable"]).toBe(false);
      expect(pages["isDeleteable"]).toBe(true);
      expect(
        (pages["cardProps"] as Record<string, unknown>)["description"],
      ).toBe("Status pages this template is linked to.");
    },
  );

  test.each([
    [Email, SubscriberReport],
    [SMS, SubscriberIncidentCreated],
    [
      Slack,
      StatusPageSubscriberNotificationEventType.SubscriberManageSubscription,
    ],
  ] as Array<
    [
      StatusPageSubscriberNotificationMethod,
      StatusPageSubscriberNotificationEventType,
    ]
  >)(
    "a %s template of %s can be linked, with nothing said",
    async (
      method: StatusPageSubscriberNotificationMethod,
      eventType: StatusPageSubscriberNotificationEventType,
    ) => {
      await renderTemplate(method, eventType);

      expect(screen.queryByTestId("template-not-used")).toBeNull();
      expect(
        lastTable(StatusPageSubscriberNotificationTemplateStatusPage)[
          "isCreateable"
        ],
      ).toBe(true);
    },
  );
});
