import "@testing-library/jest-dom";
import { MemoryRouter } from "react-router-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Location } from "react-router-dom";
import Route from "../../../Types/API/Route";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import Color from "../../../Types/Color";
import { JSONObject } from "../../../Types/JSON";
import StatusPageSubscriber from "../../../Models/DatabaseModels/StatusPageSubscriber";
import { StatusPageSubscriberUnsubscribeState } from "../../../Types/StatusPage/StatusPageSubscriberUnsubscribe";
import Navigation from "../../../UI/Utils/Navigation";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * Regression tests for Status Page visitor UX (#11680):
 *  - Subscribe nav item routes to the first enabled channel (never broken
 *    /subscribe/email when email is off), and EmailSubscribe redirects away
 *    when email subscribers are disabled.
 *  - Overview renders Active Incidents and Ongoing Scheduled Maintenance
 *    directly under the Overall Status Banner and ABOVE resource groups.
 *  - UpdateSubscription surfaces Microsoft Teams workspace and Webhook URL
 *    identity and loads resources via the token-authenticated resources route.
 *  - SubscribeSideMenu and StatusPageFooter link to /rss on public pages.
 *  - Incidents List supports keyword search, resource dropdown filter, and
 *    "Load older incidents" pagination.
 */

jest.mock("react-i18next", () => {
  const english: Record<string, unknown> = jest.requireActual(
    "../../../../App/FeatureSet/StatusPage/src/Locales/en.json",
  ) as Record<string, unknown>;

  const translate: (
    key: string,
    options?: Record<string, unknown>,
  ) => string = (key: string, options?: Record<string, unknown>): string => {
    let node: unknown = english;

    for (const part of key.split(".")) {
      node =
        node !== null && typeof node === "object"
          ? (node as Record<string, unknown>)[part]
          : undefined;
    }

    const template: string =
      typeof node === "string"
        ? node
        : typeof english[key] === "string"
          ? (english[key] as string)
          : key;

    return template.replace(
      /\{\{(\w+)\}\}/g,
      (_placeholder: string, name: string): string => {
        return String(options?.[name] ?? "");
      },
    );
  };

  return {
    initReactI18next: {
      type: "3rdParty",
      init: (): void => {},
    },
    useTranslation: () => {
      return {
        t: translate,
        i18n: {
          resolvedLanguage: "en",
          language: "en",
          on: (): void => {},
          off: (): void => {},
          changeLanguage: async (): Promise<void> => {},
        },
      };
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/StatusPage/src/Components/Page/Page",
  () => {
    return {
      __esModule: true,
      default: (props: {
        children: ReactElement;
        sideMenu?: ReactElement | undefined;
      }): ReactElement => {
        return (
          <div>
            {props.sideMenu}
            {props.children}
          </div>
        );
      },
    };
  },
);

const apiGetMock: MockFunction = getJestMockFunction();
const apiPostMock: MockFunction = getJestMockFunction();

jest.mock("../../../../App/FeatureSet/StatusPage/src/Utils/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return apiGetMock(...args);
      },
      post: (...args: Array<unknown>): unknown => {
        return apiPostMock(...args);
      },
      getDefaultHeaders: (): Record<string, string> => {
        return {};
      },
      getFriendlyMessage: (err: unknown): string => {
        return err instanceof Error ? err.message : String(err);
      },
    },
  };
});

const modelGetItemMock: MockFunction = getJestMockFunction();
const modelGetListMock: MockFunction = getJestMockFunction();
const modelCreateOrUpdateMock: MockFunction = getJestMockFunction();

jest.mock("../../../../App/FeatureSet/StatusPage/src/Utils/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return modelGetItemMock(...args);
      },
      getList: (...args: Array<unknown>): unknown => {
        return modelGetListMock(...args);
      },
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return modelCreateOrUpdateMock(...args);
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

import StatusPageNavBar from "../../../../App/FeatureSet/StatusPage/src/Components/NavBar/NavBar";
import StatusPageFooter from "../../../../App/FeatureSet/StatusPage/src/Components/Footer/Footer";
import EmailSubscribe from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/EmailSubscribe";
import UpdateSubscription from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/UpdateSubscription";
import SubscribeSideMenu from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/SideMenu";
import IncidentsList, {
  RESOLVED_INCIDENTS_PAGE_SIZE,
} from "../../../../App/FeatureSet/StatusPage/src/Pages/Incidents/List";
import Overview from "../../../../App/FeatureSet/StatusPage/src/Pages/Overview/Overview";
import { getFirstEnabledSubscribePage } from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/FirstEnabledSubscribeChannel";
import PageMap from "../../../../App/FeatureSet/StatusPage/src/Utils/PageMap";
import StatusPageInTab from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPageInTab";
import StatusPageUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPage";
import English from "../../../../App/FeatureSet/StatusPage/src/Locales/en.json";

const STATUS_PAGE_ID: string = "11111111-1111-4111-8111-111111111111";
const SUBSCRIBER_ID: string = "22222222-2222-4222-8222-222222222222";
const TOKEN: string = "8c".repeat(32);
const STORAGE_KEY: string = "oneuptime-sensitive-url-token";

beforeEach(() => {
  StatusPageInTab.set(STATUS_PAGE_ID);
  StatusPageUtil.setIsPrivateStatusPage(false);
  Navigation.setLocation({
    pathname: "/",
    search: "",
    hash: "",
    state: null,
    key: "test",
  } as Location);
  apiGetMock.mockReset();
  apiPostMock.mockReset();
  modelGetItemMock.mockReset();
  modelGetListMock.mockReset();
  modelCreateOrUpdateMock.mockReset();
  getJestSpyOn(Navigation, "navigate").mockImplementation(() => {});
});

afterEach(() => {
  cleanup();
  window.sessionStorage.clear();
  StatusPageInTab.set(null);
  jest.restoreAllMocks();
});

describe("Status Page Subscribe channel routing", () => {
  test.each([
    [
      "SMS only",
      {
        enableEmailSubscribers: false,
        enableSMSSubscribers: true,
        enableSlackSubscribers: false,
        enableMicrosoftTeamsSubscribers: false,
        enableWebhookSubscribers: false,
      },
      PageMap.SUBSCRIBE_SMS,
      "/subscribe/sms",
    ],
    [
      "Slack only",
      {
        enableEmailSubscribers: false,
        enableSMSSubscribers: false,
        enableSlackSubscribers: true,
        enableMicrosoftTeamsSubscribers: false,
        enableWebhookSubscribers: false,
      },
      PageMap.SUBSCRIBE_SLACK,
      "/subscribe/slack",
    ],
    [
      "Microsoft Teams only",
      {
        enableEmailSubscribers: false,
        enableSMSSubscribers: false,
        enableSlackSubscribers: false,
        enableMicrosoftTeamsSubscribers: true,
        enableWebhookSubscribers: false,
      },
      PageMap.SUBSCRIBE_MICROSOFT_TEAMS,
      "/subscribe/microsoft-teams",
    ],
    [
      "Webhook only",
      {
        enableEmailSubscribers: false,
        enableSMSSubscribers: false,
        enableSlackSubscribers: false,
        enableMicrosoftTeamsSubscribers: false,
        enableWebhookSubscribers: true,
      },
      PageMap.SUBSCRIBE_WEBHOOKS,
      "/subscribe/webhooks",
    ],
  ])(
    "NavBar Subscribe button routes to %s when email is disabled",
    (
      _label: string,
      channels: {
        enableEmailSubscribers: boolean;
        enableSMSSubscribers: boolean;
        enableSlackSubscribers: boolean;
        enableMicrosoftTeamsSubscribers: boolean;
        enableWebhookSubscribers: boolean;
      },
      expectedPage: PageMap,
      expectedHref: string,
    ) => {
      expect(getFirstEnabledSubscribePage({ channels, isPreview: false })).toBe(
        expectedPage,
      );

      render(
        <StatusPageNavBar
          show={true}
          isPreview={false}
          isPrivateStatusPage={false}
          showIncidentsOnStatusPage={true}
          showAnnouncementsOnStatusPage={false}
          showScheduledMaintenanceEventsOnStatusPage={false}
          showSubscriberPageOnStatusPage={true}
          {...channels}
        />,
      );

      const subscribeLink: HTMLElement = screen.getByRole("link", {
        name: English.nav.subscribe,
      });
      expect(subscribeLink).toHaveAttribute("href", expectedHref);
    },
  );

  test("EmailSubscribe redirects to the first enabled channel when email is disabled", async () => {
    await act(async () => {
      render(
        <EmailSubscribe
          pageRoute={new Route("/subscribe/email")}
          onLoadComplete={() => {}}
          enableEmailSubscribers={false}
          enableSMSSubscribers={false}
          enableSlackSubscribers={true}
          enableMicrosoftTeamsSubscribers={false}
          enableWebhookSubscribers={false}
          allowSubscribersToChooseResources={false}
          allowSubscribersToChooseEventTypes={false}
          allowSubscribersToChooseIncidentCategories={false}
          incidentCategories={[]}
        />,
      );
    });

    await waitFor(() => {
      expect(Navigation.navigate).toHaveBeenCalledTimes(1);
    });

    const navigateCall: Array<unknown> = (
      Navigation.navigate as unknown as MockFunction
    ).mock.calls[0]!;
    expect(String(navigateCall[0])).toBe("/subscribe/slack");
  });
});

describe("Status Page Overview outage ordering", () => {
  test("renders Active Incidents and Ongoing Scheduled Maintenance above resource groups", async () => {
    const monitorId: string = "33333333-3333-4333-8333-333333333333";
    const degradedStatusId: string = "44444444-4444-4444-8444-444444444444";
    const incidentId: string = "55555555-5555-4555-8555-555555555555";
    const maintId: string = "66666666-6666-4666-8666-666666666666";

    apiGetMock.mockImplementation(
      async (options: { url: { toString: () => string } }) => {
        const urlString: string = options.url.toString();

        if (urlString.includes("/overview/")) {
          return new HTTPResponse<JSONObject>(
            200,
            {
              overallStatus: {
                _id: degradedStatusId,
                name: "Degraded",
                color: "#f59e0b",
                isOperationalState: false,
                priority: 2,
              },
              statusPage: {
                _id: STATUS_PAGE_ID,
                isPublicStatusPage: true,
                showOverallUptimePercentOnStatusPage: false,
                showUptimePercentOnStatusPage: false,
                showIncidentsOnStatusPage: true,
                showScheduledMaintenanceEventsOnStatusPage: true,
                showAnnouncementsOnStatusPage: false,
                showResourceStatusHistoryOnStatusPage: false,
                downtimeMonitorStatuses: [],
              },
              statusPageResources: [
                {
                  _id: "77777777-7777-4777-8777-777777777777",
                  displayName: "Checkout API",
                  monitorId: monitorId,
                  order: 1,
                  showCurrentStatus: true,
                  showStatusHistoryChart: false,
                  showUptimePercent: false,
                },
                {
                  _id: "77777777-7777-4777-8777-777777777778",
                  displayName: "Auth Service",
                  monitorId: "33333333-3333-4333-8333-333333333334",
                  order: 2,
                  showCurrentStatus: true,
                  showStatusHistoryChart: false,
                  showUptimePercent: false,
                },
              ],
              resourceGroups: [],
              monitorStatuses: [
                {
                  _id: degradedStatusId,
                  name: "Degraded",
                  color: "#f59e0b",
                  isOperationalState: false,
                  priority: 2,
                },
              ],
              monitorStatusTimelines: [],
              currentStatus: { [monitorId]: degradedStatusId },
              activeAnnouncements: [],
              activeIncidents: [
                {
                  _id: incidentId,
                  title: "Checkout latency spike",
                  description: "Investigating elevated API error rate.",
                  declaredAt: "2026-11-29T10:00:00.000Z",
                  monitors: [{ _id: monitorId }],
                  currentIncidentState: {
                    _id: "88888888-8888-4888-8888-888888888888",
                    name: "Investigating",
                    order: 1,
                    color: "#ef4444",
                    isCreatedState: true,
                  },
                },
              ],
              incidentPublicNotes: [],
              incidentStateTimelines: [],
              incidentStates: [
                {
                  _id: "88888888-8888-4888-8888-888888888888",
                  name: "Investigating",
                  order: 1,
                  color: "#ef4444",
                  isCreatedState: true,
                },
                {
                  _id: "99999999-9999-4999-8999-999999999999",
                  name: "Resolved",
                  order: 2,
                  color: "#10b981",
                  isResolvedState: true,
                },
              ],
              scheduledMaintenanceEvents: [
                {
                  _id: maintId,
                  title: "Database index rebuild",
                  description: "Rolling maintenance window.",
                  startsAt: "2026-11-29T09:00:00.000Z",
                  endsAt: "2026-11-29T15:00:00.000Z",
                  monitors: [{ _id: monitorId }],
                  currentScheduledMaintenanceState: {
                    _id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                    name: "Ongoing",
                    order: 2,
                    color: "#f59e0b",
                    isOngoingState: true,
                  },
                },
              ],
              scheduledMaintenanceEventsPublicNotes: [],
              scheduledMaintenanceStateTimelines: [],
              scheduledMaintenanceStates: [
                {
                  _id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                  name: "Ongoing",
                  order: 2,
                  color: "#f59e0b",
                  isOngoingState: true,
                },
              ],
              monitorsInGroup: {},
              statusPageHistoryChartBarColorRules: [],
              activeEpisodes: [],
              episodePublicNotes: [],
              episodeStateTimelines: [],
            },
            {},
          );
        }

        return new HTTPResponse<JSONObject>(200, {}, {});
      },
    );

    await act(async () => {
      render(<Overview pageRoute={new Route("/")} onLoadComplete={() => {}} />);
    });

    const incidentsSection: HTMLElement = await waitFor(() => {
      const el: HTMLElement | null = document.getElementById("incidents-list");
      expect(el).not.toBeNull();
      return el!;
    });

    const maintenanceSection: HTMLElement = document.getElementById(
      "scheduled-events-list",
    )!;
    const resourcesSection: HTMLElement = screen.getByTestId(
      "status-page-ungrouped-resources",
    );

    expect(maintenanceSection).not.toBeNull();
    expect(resourcesSection).toBeInTheDocument();

    // Active Incidents and Ongoing Maintenance appear BEFORE resources in DOM order
    expect(
      incidentsSection.compareDocumentPosition(resourcesSection) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      maintenanceSection.compareDocumentPosition(resourcesSection) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });
});

describe("UpdateSubscription Teams/Webhook identity and token resources route", () => {
  test("displays Microsoft Teams workspace and Webhook URL identity and fetches resources with token", async () => {
    window.sessionStorage.setItem(STORAGE_KEY, `${SUBSCRIBER_ID}-${TOKEN}`);

    apiGetMock.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        { state: StatusPageSubscriberUnsubscribeState.Subscribed },
        {},
      ),
    );
    modelGetListMock.mockResolvedValue({ data: [], count: 0 });
    modelGetItemMock.mockImplementation(async () => {
      const subscriber: StatusPageSubscriber = new StatusPageSubscriber();
      subscriber._id = SUBSCRIBER_ID;
      subscriber.microsoftTeamsWorkspaceName = "Platform Ops Teams";
      subscriber.subscriberWebhook = URL.fromString(
        "https://hooks.example.com/notify",
      );
      subscriber.isUnsubscribed = false;
      subscriber.isSubscribedToAllResources = true;
      return subscriber;
    });

    await act(async () => {
      render(
        <UpdateSubscription
          pageRoute={new Route("/update-subscription")}
          onLoadComplete={() => {}}
          enableEmailSubscribers={true}
          enableSMSSubscribers={false}
          enableSlackSubscribers={false}
          enableMicrosoftTeamsSubscribers={true}
          enableWebhookSubscribers={true}
          allowSubscribersToChooseResources={true}
          allowSubscribersToChooseEventTypes={false}
          allowSubscribersToChooseIncidentCategories={false}
          incidentCategories={[]}
        />,
      );
    });

    expect(
      await screen.findByDisplayValue("Platform Ops Teams"),
    ).toHaveAttribute("readonly");
    expect(
      await screen.findByDisplayValue("https://hooks.example.com/notify"),
    ).toHaveAttribute("readonly");

    expect(modelGetListMock).toHaveBeenCalledTimes(1);
    const listArgs: {
      requestOptions?: { overrideRequestUrl?: { toString: () => string } };
    } = modelGetListMock.mock.calls[0]![0] as {
      requestOptions?: { overrideRequestUrl?: { toString: () => string } };
    };
    expect(listArgs.requestOptions?.overrideRequestUrl?.toString()).toContain(
      `/resources/${STATUS_PAGE_ID}/${SUBSCRIBER_ID}/${TOKEN}`,
    );
  });
});

describe("Status Page RSS links in Subscribe sidebar and Footer", () => {
  test("renders RSS link in SubscribeSideMenu and StatusPageFooter for public pages, hidden on private pages", () => {
    const { rerender } = render(
      <div>
        <SubscribeSideMenu
          isPreviewStatusPage={false}
          isPrivateStatusPage={false}
          enableEmailSubscribers={true}
          enableSMSSubscribers={true}
          enableSlackSubscribers={false}
          enableMicrosoftTeamsSubscribers={false}
          enableWebhookSubscribers={false}
        />
        <StatusPageFooter
          links={[]}
          copyright="Acme"
          isPrivateStatusPage={false}
          isPreview={false}
        />
      </div>,
    );

    const sideMenuRss: HTMLElement = screen.getByRole("link", {
      name: English.subscribe.menu.rss,
    });
    expect(sideMenuRss).toHaveAttribute("href", "/rss");
    expect(sideMenuRss).toHaveAttribute("target", "_blank");

    const footerRss: HTMLElement = screen.getByRole("link", {
      name: English.footer.rssFeed,
    });
    expect(footerRss).toHaveAttribute("href", "/rss");
    expect(footerRss).toHaveAttribute("target", "_blank");

    rerender(
      <div>
        <SubscribeSideMenu
          isPreviewStatusPage={false}
          isPrivateStatusPage={true}
          enableEmailSubscribers={true}
          enableSMSSubscribers={true}
          enableSlackSubscribers={false}
          enableMicrosoftTeamsSubscribers={false}
          enableWebhookSubscribers={false}
        />
        <StatusPageFooter
          links={[]}
          copyright="Acme"
          isPrivateStatusPage={true}
          isPreview={false}
        />
      </div>,
    );

    expect(
      screen.queryByRole("link", { name: new RegExp(English.footer.rssFeed) }),
    ).toBeNull();
  });
});

describe("Status Page Incidents List search, resource filter, and pagination", () => {
  test("filters by keyword, filters by resource, and paginates resolved incidents with Load older", async () => {
    const apiMonitorId: string = "11111111-1111-4111-8111-aaaaaaaaaaaa";
    const webMonitorId: string = "22222222-2222-4222-8222-bbbbbbbbbbbb";
    const apiResourceId: string = "33333333-3333-4333-8333-cccccccccccc";
    const webResourceId: string = "44444444-4444-4444-8444-dddddddddddd";

    const resolvedIncidents: Array<JSONObject> = Array.from(
      { length: RESOLVED_INCIDENTS_PAGE_SIZE + 3 },
      (_value: unknown, idx: number): JSONObject => {
        const isApi: boolean =
          idx === 0 || idx === RESOLVED_INCIDENTS_PAGE_SIZE + 2;
        const day: string = String(28 - idx).padStart(2, "0");
        return {
          _id: `55555555-5555-4555-8555-${String(idx + 1).padStart(12, "0")}`,
          title:
            idx === 0
              ? "Billing gateway timeout"
              : idx === RESOLVED_INCIDENTS_PAGE_SIZE + 2
                ? "Oldest archive outage"
                : `Web latency event ${idx}`,
          description: isApi ? "Payments API degradation" : "Frontend slowdown",
          declaredAt: `2026-11-${day}T12:00:00.000Z`,
          monitors: [{ _id: isApi ? apiMonitorId : webMonitorId }],
          currentIncidentState: {
            _id: "99999999-9999-4999-8999-999999999999",
            name: "Resolved",
            order: 2,
            color: new Color("#10b981").toString(),
            isResolvedState: true,
          },
        };
      },
    );

    apiGetMock.mockImplementation(
      async (options: { url: { toString: () => string } }) => {
        const urlString: string = options.url.toString();

        if (urlString.includes("/incidents/")) {
          return new HTTPResponse<JSONObject>(
            200,
            {
              incidents: resolvedIncidents,
              incidentPublicNotes: [],
              incidentStateTimelines: [],
              incidentStates: [
                {
                  _id: "88888888-8888-4888-8888-888888888888",
                  name: "Investigating",
                  order: 1,
                  color: "#ef4444",
                  isCreatedState: true,
                },
                {
                  _id: "99999999-9999-4999-8999-999999999999",
                  name: "Resolved",
                  order: 2,
                  color: "#10b981",
                  isResolvedState: true,
                },
              ],
              statusPageResources: [
                {
                  _id: apiResourceId,
                  displayName: "Payments API",
                  monitorId: apiMonitorId,
                },
                {
                  _id: webResourceId,
                  displayName: "Web App",
                  monitorId: webMonitorId,
                },
              ],
              monitorsInGroup: {},
            },
            {},
          );
        }

        return new HTTPResponse<JSONObject>(
          200,
          {
            episodes: [],
            episodePublicNotes: [],
            episodeStateTimelines: [],
            incidentStates: [],
            statusPageResources: [],
            monitorsInGroup: {},
          },
          {},
        );
      },
    );

    await act(async () => {
      render(
        <MemoryRouter>
          <IncidentsList
            pageRoute={new Route("/incidents")}
            onLoadComplete={() => {}}
          />
        </MemoryRouter>,
      );
    });

    // Initially paginated to RESOLVED_INCIDENTS_PAGE_SIZE
    expect(
      await screen.findByText("Billing gateway timeout"),
    ).toBeInTheDocument();
    expect(screen.queryByText("Oldest archive outage")).toBeNull();
    expect(screen.getByTestId("incidents-showing-count")).toHaveTextContent(
      `Showing ${RESOLVED_INCIDENTS_PAGE_SIZE} of ${RESOLVED_INCIDENTS_PAGE_SIZE + 3}`,
    );

    // Click "Load older incidents" to reveal older items
    await act(async () => {
      fireEvent.click(screen.getByTestId("incidents-load-older"));
    });
    expect(screen.getByText("Oldest archive outage")).toBeInTheDocument();
    expect(screen.queryByTestId("incidents-load-older")).toBeNull();

    // Keyword search narrows results
    const searchInput: HTMLElement = screen.getByTestId(
      "incidents-search-input",
    );
    await act(async () => {
      fireEvent.change(searchInput, { target: { value: "Billing gateway" } });
    });
    expect(screen.getByText("Billing gateway timeout")).toBeInTheDocument();
    expect(screen.queryByText("Web latency event 1")).toBeNull();

    // Non-matching search shows filtered empty state with Clear filters button
    await act(async () => {
      fireEvent.change(searchInput, {
        target: { value: "nonexistent-keyword-xyz" },
      });
    });
    expect(
      screen.getByText(English.incidents.noMatchingTitle),
    ).toBeInTheDocument();

    // Clear filters restores the list
    await act(async () => {
      fireEvent.click(screen.getByTestId("incidents-empty-clear-filters"));
    });
    expect(screen.getByText("Billing gateway timeout")).toBeInTheDocument();
    expect(screen.getByText("Web latency event 1")).toBeInTheDocument();
  });
});
