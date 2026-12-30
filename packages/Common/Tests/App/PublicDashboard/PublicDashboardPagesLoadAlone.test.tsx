// Must stay the first import: the client's URLs are built from HOST on load.
import "../../UI/Utils/API/DashboardHost";
import FakeAxiosServer, {
  FakeReply,
  FakeTransport,
  settle,
} from "../../UI/Utils/API/FakeAxiosServer";
import React from "react";
import * as Router from "react-router-dom";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import { JSONObject } from "../../../Types/JSON";
import type NavigationModule from "../../../UI/Utils/Navigation";

/*
 * A VISITOR DOWNLOADS THE PAGE THEY SEE, AND NO OTHER (#22197).
 *
 * Every page of a public dashboard but its sign-in pages used to be in one
 * file, so whoever opened a dashboard downloaded the form of a password
 * prompt with it. Each page is a file of its own now, asked for when it is
 * drawn (App.tsx). One is asked for before it is: the dashboard, once its
 * password prompt is there, so the password opens it at once.
 *
 * The real app and the real API client run here, with a scripted server in
 * place of axios; each page is a stand-in which says that it was asked for.
 */

const SOURCE: string = "../../../../App/FeatureSet/PublicDashboard/src";

const DASHBOARD_ID: string = "ab000000-0000-4000-8000-0000000000c7";

const PREVIEW_PATH: string = `/public-dashboard/${DASHBOARD_ID}`;

const DASHBOARD: string = "DashboardView/DashboardViewPage";

const PASSWORD_PROMPT: string = "MasterPassword/MasterPassword";

const PAGES: Array<string> = [
  DASHBOARD,
  PASSWORD_PROMPT,
  "NotFound/NotFound",
  "Forbidden/Forbidden",
  "SignIn/SignIn",
  "SignIn/ForgotPassword",
  "SignIn/ResetPassword",
];

// The pages asked for, in the order they were.
const asked: Array<string> = [];

// A page whose file does not arrive.
let missingPage: string | null = null;

const openDashboard: (data: {
  path?: string | undefined;
  answer: FakeReply;
}) => void = (data: { path?: string | undefined; answer: FakeReply }): void => {
  const path: string = `${PREVIEW_PATH}${data.path || ""}`;

  window.history.replaceState(null, "", path);

  const App: React.FunctionComponent = (
    jest.requireActual(`${SOURCE}/App`) as {
      default: React.FunctionComponent;
    }
  ).default;
  const { PUBLIC_DASHBOARD_API_URL } = jest.requireActual(
    `${SOURCE}/Utils/Config`,
  ) as { PUBLIC_DASHBOARD_API_URL: { toString: () => string } };

  new FakeAxiosServer(jest.requireMock("axios") as FakeTransport).on(
    HTTPMethod.POST,
    `${PUBLIC_DASHBOARD_API_URL.toString()}/metadata/${DASHBOARD_ID}`,
    [data.answer],
  );

  render(
    <Router.MemoryRouter initialEntries={[path]}>
      <App />
    </Router.MemoryRouter>,
  );
};

const dashboardWith: (settings?: JSONObject) => FakeReply = (
  settings: JSONObject = {},
): FakeReply => {
  return {
    status: 200,
    data: {
      _id: DASHBOARD_ID,
      name: "Checkout",
      isPublicDashboard: true,
      enableMasterPassword: false,
      ...settings,
    },
  };
};

// The page's file, which says that it was asked for, or does not arrive.
const standInFor: (page: string) => void = (page: string): void => {
  jest.doMock(`${SOURCE}/Pages/${page}`, () => {
    asked.push(page);

    if (page === missingPage) {
      throw new Error("Failed to fetch dynamically imported module");
    }

    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div>{page}</div>;
      },
    };
  });
};

const seePage: (page: string) => Promise<void> = async (
  page: string,
): Promise<void> => {
  expect(
    await screen.findByText(page, undefined, { timeout: 30000 }),
  ).toBeVisible();
};

let navigateSpy: SpyInstance<typeof NavigationModule.navigate>;

beforeEach(() => {
  // Each test starts with no page loaded, as a browser that opens the address does.
  jest.resetModules();
  asked.length = 0;
  missingPage = null;
  window.localStorage.clear();
  window.sessionStorage.clear();

  // Keep the renderer and the router on the same React after the reset.
  jest.doMock("react", () => {
    return React;
  });
  jest.doMock("react-router-dom", () => {
    return Router;
  });
  jest.doMock("axios", () => {
    // Keep the real helpers (axios.isAxiosError, AxiosError) and fake only the call.
    return Object.assign(jest.fn(), jest.requireActual("axios"));
  });

  PAGES.forEach(standInFor);

  navigateSpy = jest
    .spyOn(
      (
        jest.requireActual("../../../UI/Utils/Navigation") as {
          default: typeof NavigationModule;
        }
      ).default,
      "navigate",
    )
    .mockImplementation((): void => {});
});

afterEach(async () => {
  cleanup();
  await settle();
  jest.restoreAllMocks();
  window.localStorage.clear();
  window.sessionStorage.clear();
});

// The app itself loads with the first test, on a machine that may be busy.
const APP_TIMEOUT_MS: number = 90000;

describe("a page of a public dashboard loads alone", () => {
  test(
    "a dashboard comes without the form of a password prompt, and without any other page",
    async () => {
      openDashboard({ answer: dashboardWith() });

      await seePage(DASHBOARD);
      await settle();

      expect(asked).toEqual([DASHBOARD]);
      expect(navigateSpy).not.toHaveBeenCalled();
    },
    APP_TIMEOUT_MS,
  );

  test(
    "a password prompt is there first, and what it opens is fetched behind it",
    async () => {
      openDashboard({
        path: "/master-password",
        answer: dashboardWith({ enableMasterPassword: true }),
      });

      await seePage(PASSWORD_PROMPT);
      await waitFor(() => {
        expect(asked).toEqual([PASSWORD_PROMPT, DASHBOARD]);
      });

      // Fetched, not shown: the password has not been entered.
      expect(screen.getByText(PASSWORD_PROMPT)).toBeVisible();
      expect(screen.queryByText(DASHBOARD)).not.toBeInTheDocument();
    },
    APP_TIMEOUT_MS,
  );

  test(
    "a password prompt stays where the dashboard cannot be fetched behind it",
    async () => {
      missingPage = DASHBOARD;

      openDashboard({
        path: "/master-password",
        answer: dashboardWith({ enableMasterPassword: true }),
      });

      await seePage(PASSWORD_PROMPT);
      await waitFor(() => {
        expect(asked).toEqual([PASSWORD_PROMPT, DASHBOARD]);
      });
      await settle();

      expect(screen.getByText(PASSWORD_PROMPT)).toBeVisible();
    },
    APP_TIMEOUT_MS,
  );

  test.each([
    [
      "a sign-in page",
      "/sign-in",
      dashboardWith({ requireSignIn: true }),
      "SignIn/SignIn",
    ],
    [
      "the page of an address that shows no dashboard",
      "",
      { status: 404, data: { error: "Dashboard not found" } },
      "NotFound/NotFound",
    ],
    [
      "the page of a visitor the dashboard does not let in",
      "/forbidden",
      { status: 403, data: { error: "Your IP address is blocked." } },
      "Forbidden/Forbidden",
    ],
  ])(
    "%s comes without the dashboard",
    async (_what: string, path: string, answer: FakeReply, page: string) => {
      openDashboard({ path, answer });

      await seePage(page);
      await settle();

      expect(asked).toEqual([page]);
    },
    APP_TIMEOUT_MS,
  );
});
