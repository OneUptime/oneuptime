import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import React from "react";
import { I18nextProvider, initReactI18next } from "react-i18next";
import { Location } from "react-router-dom";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "../../../Models/DatabaseModels/ScheduledMaintenanceState";
import ScheduledMaintenanceStateTimeline from "../../../Models/DatabaseModels/ScheduledMaintenanceStateTimeline";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import EventHistoryDayList from "../../../UI/Components/EventHistoryList/EventHistoryDayList";
import EventItem, {
  ComponentProps as EventItemProps,
} from "../../../UI/Components/EventItem/EventItem";
import Navigation from "../../../UI/Utils/Navigation";
import englishLocale from "../../../../App/FeatureSet/StatusPage/src/Locales/en.json";
import { getIncidentEventItem } from "../../../../App/FeatureSet/StatusPage/src/Pages/Incidents/Detail";
import { getScheduledEventEventItem } from "../../../../App/FeatureSet/StatusPage/src/Pages/ScheduledEvent/Detail";
import SubscribeSideMenu from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/SideMenu";
import StatusPageInTab from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPageInTab";

const STATUS_PAGE_ID: string = "11111111-1111-4111-8111-111111111111";

const translation: i18n = createInstance();

beforeAll(async () => {
  await translation.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: englishLocale },
    },
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  StatusPageInTab.set(STATUS_PAGE_ID);
  Navigation.setLocation({
    pathname: "/subscribe/email",
    search: "",
    hash: "",
    state: null,
    key: "test",
  } as Location);
});

afterEach(() => {
  cleanup();
  StatusPageInTab.set(null);
});

describe("Status Page detail views show the actual current state, not the oldest timeline entry", () => {
  test("getIncidentEventItem shows Resolved on detail pages even when timelines arrive oldest-first", () => {
    const incidentId: ObjectID = new ObjectID(
      "22222222-2222-4222-8222-222222222222",
    );

    const investigating: IncidentState = new IncidentState();
    investigating._id = "33333333-3333-4333-8333-333333333331";
    investigating.name = "Investigating";
    investigating.color = new Color("#ef4444");
    investigating.isCreatedState = true;

    const resolved: IncidentState = new IncidentState();
    resolved._id = "33333333-3333-4333-8333-333333333332";
    resolved.name = "Resolved";
    resolved.color = new Color("#10b981");
    resolved.isResolvedState = true;

    const incident: Incident = new Incident();
    incident._id = incidentId.toString();
    incident.title = "Webhook delivery delays";
    incident.currentIncidentState = resolved;

    const oldestTimeline: IncidentStateTimeline = new IncidentStateTimeline();
    oldestTimeline.incidentId = incidentId;
    oldestTimeline.incidentState = investigating;
    oldestTimeline.startsAt = new Date("2026-11-28T08:00:00.000Z");

    const latestTimeline: IncidentStateTimeline = new IncidentStateTimeline();
    latestTimeline.incidentId = incidentId;
    latestTimeline.incidentState = resolved;
    latestTimeline.startsAt = new Date("2026-11-28T09:15:00.000Z");

    const withCurrentState: EventItemProps = getIncidentEventItem({
      incident,
      incidentPublicNotes: [],
      incidentStateTimelines: [oldestTimeline, latestTimeline],
      incidentStates: [investigating, resolved],
      statusPageResources: [],
      monitorsInGroup: {},
      isPreviewPage: false,
      isSummary: false,
    });

    expect(withCurrentState.currentStatus).toBe("Resolved");
    expect(withCurrentState.currentStatusColor?.toString()).toBe("#10b981");

    // Even if currentIncidentState is absent, fallback picks the LATEST timeline state.
    const incidentWithoutCurrent: Incident = new Incident();
    incidentWithoutCurrent._id = incidentId.toString();
    incidentWithoutCurrent.title = "Webhook delivery delays";

    const fallbackResult: EventItemProps = getIncidentEventItem({
      incident: incidentWithoutCurrent,
      incidentPublicNotes: [],
      incidentStateTimelines: [oldestTimeline, latestTimeline],
      incidentStates: [investigating, resolved],
      statusPageResources: [],
      monitorsInGroup: {},
      isPreviewPage: false,
      isSummary: false,
    });

    expect(fallbackResult.currentStatus).toBe("Resolved");
    expect(fallbackResult.currentStatusColor?.toString()).toBe("#10b981");
  });

  test("getScheduledEventEventItem shows Completed on detail pages when timelines arrive oldest-first", () => {
    const eventId: ObjectID = new ObjectID(
      "44444444-4444-4444-8444-444444444444",
    );

    const scheduled: ScheduledMaintenanceState =
      new ScheduledMaintenanceState();
    scheduled._id = "55555555-5555-4555-8555-555555555551";
    scheduled.name = "Scheduled";
    scheduled.color = new Color("#3b82f6");
    scheduled.isScheduledState = true;

    const completed: ScheduledMaintenanceState =
      new ScheduledMaintenanceState();
    completed._id = "55555555-5555-4555-8555-555555555552";
    completed.name = "Completed";
    completed.color = new Color("#10b981");
    completed.isEndedState = true;

    const maintenance: ScheduledMaintenance = new ScheduledMaintenance();
    maintenance._id = eventId.toString();
    maintenance.title = "Database failover";
    maintenance.currentScheduledMaintenanceState = completed;
    maintenance.startsAt = new Date("2026-11-28T06:00:00.000Z");
    maintenance.endsAt = new Date("2026-11-28T07:00:00.000Z");

    const scheduledTimeline: ScheduledMaintenanceStateTimeline =
      new ScheduledMaintenanceStateTimeline();
    scheduledTimeline.scheduledMaintenanceId = eventId;
    scheduledTimeline.scheduledMaintenanceState = scheduled;
    scheduledTimeline.startsAt = new Date("2026-11-27T12:00:00.000Z");

    const completedTimeline: ScheduledMaintenanceStateTimeline =
      new ScheduledMaintenanceStateTimeline();
    completedTimeline.scheduledMaintenanceId = eventId;
    completedTimeline.scheduledMaintenanceState = completed;
    completedTimeline.startsAt = new Date("2026-11-28T07:00:00.000Z");

    const result: EventItemProps = getScheduledEventEventItem({
      scheduledMaintenance: maintenance,
      scheduledMaintenanceEventsPublicNotes: [],
      scheduledMaintenanceStateTimelines: [
        scheduledTimeline,
        completedTimeline,
      ],
      scheduledMaintenanceStates: [scheduled, completed],
      statusPageResources: [],
      monitorsInGroup: {},
      isPreviewPage: false,
      isSummary: false,
    });

    expect(result.currentStatus).toBe("Completed");
    expect(result.currentStatusColor?.toString()).toBe("#10b981");
  });
});

describe("EventItem and EventHistoryDayList polish", () => {
  test("EventItem renders bold title, bordered card, and omits footer when no eventViewRoute is given", () => {
    const { container } = render(
      <I18nextProvider i18n={translation}>
        <EventItem
          eventTitle="Database upgrade"
          eventType="Scheduled Maintenance"
          eventTypeColor={new Color("#f59e0b")}
          isDetailItem={true}
          eventSecondDescription="Scheduled at Dec 1, 2026"
          eventResourcesAffected={["Primary Database"]}
          eventTimeline={[]}
        />
      </I18nextProvider>,
    );

    const card: Element = container.firstElementChild!;
    expect(card).toHaveClass("border", "border-gray-200", "rounded-xl");

    const heading: HTMLElement = screen.getByRole("heading", {
      name: "Database upgrade",
    });
    expect(heading).toHaveClass("font-semibold", "text-gray-900");

    // No dead empty footer on detail pages.
    expect(
      container.querySelector(".active-event-box-body-timestamp"),
    ).toBeNull();
  });

  test("EventHistoryDayList uses pure responsive flex layout without inline negative margins", () => {
    const { container } = render(
      <I18nextProvider i18n={translation}>
        <EventHistoryDayList
          date={new Date("2026-12-01T12:00:00.000Z")}
          items={[
            {
              eventTitle: "API timeout",
              eventType: "Incident",
              eventTypeColor: new Color("#ef4444"),
              isDetailItem: false,
              eventSecondDescription: "Declared at Dec 1, 2026",
              eventTimeline: [],
            },
          ]}
        />
      </I18nextProvider>,
    );

    const wrapper: HTMLElement = container.firstElementChild as HTMLElement;
    expect(wrapper).toHaveClass("flex", "flex-col", "md:flex-row");
    expect(wrapper.getAttribute("style")).toBeNull();
  });
});

describe("SubscribeSideMenu neutral responsive channel bar", () => {
  test("renders direct 1-tap channel links with neutral active styling and no collapsible dropdown button", () => {
    render(
      <I18nextProvider i18n={translation}>
        <SubscribeSideMenu
          isPreviewStatusPage={false}
          isPrivateStatusPage={false}
          enableEmailSubscribers={true}
          enableSMSSubscribers={true}
          enableSlackSubscribers={true}
          enableMicrosoftTeamsSubscribers={false}
          enableWebhookSubscribers={true}
        />
      </I18nextProvider>,
    );

    const nav: HTMLElement = screen.getByTestId("subscribe-channel-nav");
    expect(nav).toHaveClass("flex-wrap", "md:flex-col");

    const emailLink: HTMLElement = screen.getByRole("link", {
      name: englishLocale.subscribe.menu.email,
    });
    expect(emailLink).toHaveAttribute("aria-current", "page");
    expect(emailLink).toHaveClass("bg-gray-100", "text-gray-900");
    expect(emailLink.className).not.toMatch(/indigo/);

    expect(
      screen.getByRole("link", { name: englishLocale.subscribe.menu.sms }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("link", { name: englishLocale.subscribe.menu.rss }),
    ).toHaveAttribute("href", "/rss");
    expect(screen.queryByRole("button")).toBeNull();
  });
});
