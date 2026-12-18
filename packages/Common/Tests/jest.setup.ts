import "@testing-library/jest-dom";
import { configure } from "@testing-library/react";
import { afterEach, jest } from "@jest/globals";
import { TextEncoder, TextDecoder } from "util";
import { webcrypto, randomUUID } from "crypto";
import {
  CENSUS_ENVIRONMENT_VARIABLE,
  refuseRealRequests,
} from "./Helpers/RealNetworkRequests";

/*
 * THE HOST THE CLIENT BUILDS ITS URLS FROM, AS CI GIVES IT.
 *
 * Common/UI/Config builds the Dashboard client's API URL (APP_API_URL) and
 * the other service URLs from HOST and HTTP_PROTOCOL once, as it loads.
 * `npm test` exports the repository's config.env first, which CI writes
 * (test-setup.sh) with config.example.env's HOST=localhost and
 * HTTP_PROTOCOL=http. A suite run as `npx jest <file>` has the shell's env
 * instead, with no HOST: APP_API_URL was "http:///api", which reads back as
 * a host named "api", so the page sent PUT /incident-member/<id> where the
 * server answers PUT /api/incident-member/<id>. Every suite that sends a
 * page's requests to the server's own routes (DashboardRequestsOverHttp)
 * failed then with a 404 that CI never had - the incident roles card's
 * Reassign and the watchlist pages among them. Each is given what CI gives
 * it, when the run gives nothing. A suite that needs another host sets it
 * before the client loads, as before (Tests/UI/Utils/API/DashboardHost).
 */
process.env["HOST"] = process.env["HOST"] || "localhost";
process.env["HTTP_PROTOCOL"] = process.env["HTTP_PROTOCOL"] || "http";

// Polyfill TextEncoder/TextDecoder for jsdom
// eslint-disable-next-line @typescript-eslint/no-explicit-any
(global as any).TextEncoder = TextEncoder;
// eslint-disable-next-line @typescript-eslint/no-explicit-any
(global as any).TextDecoder = TextDecoder;

/*
 * jsdom does not expose crypto.randomUUID, so back it with Node's webcrypto
 * (UUID.ts calls globalThis.crypto.randomUUID() to stay browser-bundle-safe).
 */
if (!globalThis.crypto) {
  Object.defineProperty(globalThis, "crypto", {
    value: webcrypto,
    configurable: true,
  });
}
if (typeof globalThis.crypto.randomUUID !== "function") {
  Object.defineProperty(globalThis.crypto, "randomUUID", {
    value: randomUUID,
    configurable: true,
  });
}

// Mock window.scrollTo for jsdom
Object.defineProperty(window, "scrollTo", {
  value: jest.fn(),
  writable: true,
});

/*
 * Testing Library waits a default of one second for findBy/waitFor. That is a
 * generous budget for a state update and a hopeless one for a React.lazy
 * boundary: the first component to render LazyMarkdownViewer has to resolve
 * the dynamic import and put MarkdownViewer (plus its mermaid mock) through
 * ts-jest before any assertion on the markdown text can pass. Locally that is
 * ~400 ms; on a CI runner with the other shard workers competing for the same
 * cores it goes past a second, and the test fails having rendered the Suspense
 * fallback -- a timeout wearing the costume of a missing element.
 *
 * ~20 components reach the viewer through that wrapper (FeedItem, EventItem,
 * Detail, BaseModelTable and the rest), so this is a whole class of flake
 * rather than one test, and it belongs here rather than at one call site.
 * Five seconds is still short enough that a genuinely broken assertion fails
 * promptly instead of sitting out the 60 s testTimeout.
 */
configure({ asyncUtilTimeout: 5000 });

/*
 * No suite reaches the network through jsdom's XMLHttpRequest: a request
 * that would leave is refused at once, as a refused connection, and fails
 * the test that sent it, naming it (Tests/Helpers/RealNetworkRequests.ts).
 * ONEUPTIME_NETWORK_CENSUS=1 lists every request instead of failing on it.
 */
refuseRealRequests({
  census: process.env[CENSUS_ENVIRONMENT_VARIABLE] === "1",
});

/*
 * Strip query parameters written by <Tabs> (e.g. ?tab=...) after each test so
 * clicking a tab in one jsdom test never leaks into the next test's initial tab.
 */
afterEach(() => {
  const resetters: Set<() => void> | undefined = (
    globalThis as typeof globalThis & {
      __oneuptimeResetTabsUrlState?: Set<() => void>;
    }
  ).__oneuptimeResetTabsUrlState;

  if (resetters) {
    for (const reset of resetters) {
      reset();
    }
  }
});

/*
 * THE RECOMMENDATION COVERAGE ROUTE IS ANSWERED IN EVERY SUITE (#11170).
 *
 * Every resource's side menu, a part's alerts card, a cloud account's
 * recommendations and the telemetry guided setup ask the server which
 * recommended monitors exist (POST /monitor/recommendation-coverage). They
 * read the project's monitors through ModelAPI before, which every page
 * suite stands in for; since #11170 each suite that draws one sent the
 * request, and the rule above failed it (StorageArrayPages and the rest).
 *
 * So the Dashboard's coverage client answers every suite as the server
 * would, from the monitors the suite's ModelAPI stands in for
 * (Tests/App/Dashboard/MonitorCoverageAnswer), and sends nothing. A suite that
 * answers coverage itself - MonitorCoverageServer.serveCoverageFrom, or a
 * jest.spyOn of findCoveringMonitors - still does, and the client's own
 * suite tests the real request with jest.unmock. The module is loaded only
 * by a suite that draws one of those pages.
 */
jest.mock(
  "../../App/FeatureSet/Dashboard/src/Components/Recommendations/MonitorRecommendationCoverageApi",
  () => {
    const client: { default: { findCoveringMonitors: unknown } } =
      jest.requireActual(
        "../../App/FeatureSet/Dashboard/src/Components/Recommendations/MonitorRecommendationCoverageApi",
      ) as { default: { findCoveringMonitors: unknown } };
    const standIn: { answerCoverageFromModelApi: unknown } = jest.requireActual(
      "./App/Dashboard/MonitorCoverageAnswer",
    ) as { answerCoverageFromModelApi: unknown };

    client.default.findCoveringMonitors = standIn.answerCoverageFromModelApi;

    return client;
  },
);

/*
 * THE HOST SERVICE MONITORS ROUTE IS ANSWERED IN EVERY SUITE (#12433).
 *
 * A host's Windows service page and its systemd unit page ask the server
 * which monitors watch the service (POST /monitor/host-service-monitors).
 * They read the project's Host and Metrics monitors through ModelAPI
 * before, which every suite that draws one stands in for, so the request
 * would fail each of them here.
 *
 * So the Dashboard's client answers every suite as the server would, from
 * the monitors the suite's ModelAPI stands in for
 * (Tests/App/Dashboard/HostServiceMonitorsAnswer), and sends nothing. The
 * client's own suite tests the real request with jest.unmock. The module is
 * loaded only by a suite that draws a service's page.
 */
jest.mock(
  "../../App/FeatureSet/Dashboard/src/Components/Host/HostServiceMonitorsApi",
  () => {
    const client: { default: { findMonitors: unknown } } = jest.requireActual(
      "../../App/FeatureSet/Dashboard/src/Components/Host/HostServiceMonitorsApi",
    ) as { default: { findMonitors: unknown } };
    const standIn: { answerHostServiceMonitorsFromModelApi: unknown } =
      jest.requireActual("./App/Dashboard/HostServiceMonitorsAnswer") as {
        answerHostServiceMonitorsFromModelApi: unknown;
      };

    client.default.findMonitors = standIn.answerHostServiceMonitorsFromModelApi;

    return client;
  },
);

/*
 * THE TRIAL HOLD-BACK LETS EVERY SUITE'S PROJECT THROUGH.
 *
 * test-setup.sh turns billing on for the whole suite (BILLING_ENABLED=true),
 * so each route, service and job that a trial or Free project without a card
 * is held back from (Server/Utils/Billing/TrialFeatureGate) would first read
 * the suite's project from Postgres, which no unit suite has, and fail with
 * "Database not connected" or refuse the call before what the suite tests
 * ran. So in every suite the gate answers that the project pays, and reads
 * nothing. A suite that needs another answer spies on mayUse; the gate's own
 * suites (TrialFeatureGate, DataStoreTrialHeldBack) test the real gate with
 * jest.unmock. The module is loaded only by a suite that reaches it.
 */
jest.mock("../Server/Utils/Billing/TrialFeatureGate", () => {
  const gate: Record<string, unknown> = jest.requireActual(
    "../Server/Utils/Billing/TrialFeatureGate",
  ) as Record<string, unknown>;

  const letThrough: (value: unknown) => unknown = (value: unknown): unknown => {
    if (value) {
      (value as { mayUse: unknown }).mayUse = async (): Promise<boolean> => {
        return true;
      };
    }

    return value;
  };

  /*
   * The gate and the services it reads import each other, so a suite can
   * reach the gate while its module is still loading, before it exports its
   * class: the class is let through the moment the module exports it.
   */
  let gateClass: unknown = letThrough(gate["default"]);

  Object.defineProperty(gate, "default", {
    configurable: true,
    enumerable: true,
    get: (): unknown => {
      return gateClass;
    },
    set: (value: unknown): void => {
      gateClass = letThrough(value);
    },
  });

  return gate;
});
