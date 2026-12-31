/*
 * The status page API, answered from Data.js (see Index.js). Every request
 * the app makes is recorded on window.__statusPageThemeFixture, and one the
 * fixture does not answer is recorded as unexpected and answered 404.
 */
import API from "../../../App/FeatureSet/StatusPage/src/Utils/API";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import {
  ANNOUNCEMENT_ID,
  INCIDENT_ID,
  MAINTENANCE_ID,
  PAGE_ID,
  SUBSCRIBER_ID,
  buildFixture,
} from "./Data";

const params = new URLSearchParams(window.location.search);

const fixture = buildFixture({
  theme: params.get("theme") || "Light",
  visualTheme: params.get("visualTheme") || null,
  isPrivate: params.get("private") === "1",
  hasSso: params.get("sso") === "1",
  hasDarkLogo: params.get("darkLogo") === "1",
  // A page with no logo, named in its header (#7467).
  hasNoLogo: params.get("logo") === "none",
  language: params.get("lang") || null,
  wideGrid: params.get("grid") === "wide",
  // Resources nothing checks, drawn as Not monitored (#6989).
  notMonitored: params.get("notMonitored") === "1",
  // Every resource operational, and nothing under way.
  allOperational: params.get("allOperational") === "1",
  // The uptime report, which a page may start new subscribers without (#12474).
  sendsReports: ["1", "off"].includes(params.get("reports")),
  reportsStartOff: params.get("reports") === "off",
  // Uptime measured during a shop's service hours, not around the clock (#1599).
  hasServiceHours: params.get("serviceHours") === "1",
  // Subscribers pick their resources and event types.
  hasChoices: params.get("choices") === "1",
});

// The subscription whose emails link to the page, by the token in their links.
const SUBSCRIPTION = `${PAGE_ID}/${SUBSCRIBER_ID}/${"a".repeat(64)}`;
const EMAIL = "ann@example.com";

const record = {
  requests: [],
  // What each request that carries something sends, by its method and path.
  sent: {},
  unexpected: [],
};

window.__statusPageThemeFixture = record;

const API_PREFIX = "/status-page-api";

const answers = {
  /*
   * The page on its own domain ("/" here): which page this host is, as the
   * API answers for a verified custom domain.
   */
  "/domain": { statusPageId: PAGE_ID },
  [`/master-page/${PAGE_ID}`]: fixture.masterPage,
  [`/overview/${PAGE_ID}`]: fixture.overview,
  [`/incidents/${PAGE_ID}`]: fixture.incidents,
  [`/incidents/${PAGE_ID}/${INCIDENT_ID}`]: fixture.incidents,
  [`/episodes/${PAGE_ID}`]: fixture.episodes,
  [`/announcements/${PAGE_ID}`]: fixture.announcements,
  [`/announcements/${PAGE_ID}/${ANNOUNCEMENT_ID}`]: fixture.announcements,
  [`/scheduled-maintenance-events/${PAGE_ID}`]: fixture.scheduledEvents,
  [`/scheduled-maintenance-events/${PAGE_ID}/${MAINTENANCE_ID}`]:
    fixture.scheduledEvents,
  [`/resources/${PAGE_ID}`]: fixture.resources,
  [`/subscribe/${PAGE_ID}`]: { subscriberId: SUBSCRIBER_ID },
  [`/unsubscribe/${SUBSCRIPTION}`]: {
    state: "Subscribed",
    channel: "Email",
    contact: EMAIL,
    wasAddedByTeam: false,
  },
  [`/get-subscription/${SUBSCRIPTION}`]: {
    _id: SUBSCRIBER_ID,
    subscriberEmail: EMAIL,
    isSubscriptionConfirmed: true,
    isUnsubscribed: false,
    isSubscribedToAllResources: true,
    statusPageResources: [],
    isSubscribedToAllEventTypes: true,
    statusPageEventTypes: [],
    isSubscribedToReports: true,
  },
  [`/resources/${SUBSCRIPTION}`]: fixture.resources,
  [`/update-subscription/${SUBSCRIPTION}`]: {
    updated: true,
    subscriberId: SUBSCRIBER_ID,
  },
};

API.fetch = async (options) => {
  const url = new URL(options.url.toString());
  const apiPath = url.pathname.startsWith(API_PREFIX)
    ? url.pathname.slice(API_PREFIX.length)
    : url.pathname;

  record.requests.push(`${options.method} ${apiPath}`);

  if (options.data) {
    record.sent[`${options.method} ${apiPath}`] = options.data;
  }

  const answer = answers[apiPath];

  if (answer) {
    // A copy each time: the app is free to change what it is handed.
    return new HTTPResponse(200, JSON.parse(JSON.stringify(answer)), {});
  }

  record.unexpected.push(`${options.method} ${url.pathname}`);

  return new HTTPErrorResponse(
    404,
    { message: `The fixture does not answer ${url.pathname}` },
    {},
  );
};
