// Must stay the first import: the client's URLs are built from HOST on load.
import { DASHBOARD_ORIGIN } from "../../UI/Utils/API/DashboardHost";
import FakeAxiosServer, {
  FakeReply,
  FakeTransport,
  SentRequest,
  settle,
} from "../../UI/Utils/API/FakeAxiosServer";
import "@testing-library/jest-dom";
import {
  afterEach,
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
import axios from "axios";
import React from "react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import {
  FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE,
  FORM_FOLLOW_UP_PARAMETER,
  FORM_FOLLOW_UP_ROUTE,
  FORM_FOLLOW_UP_STOP_ROUTE,
  FORM_MY_REQUESTS_ROUTE,
  FORM_REQUEST_PARAMETER,
  formatFormFollowUpCredential,
} from "../../../Types/Form/FormFollowUp";
import {
  FORM_PRIVATE_USER_API_ROUTE,
  FORM_RESET_PASSWORD_PARAMETER,
  FORM_SIGN_IN_STATE_ROUTE,
  FormPrivateUserApiRoutes,
} from "../../../Types/Form/FormPrivateUserSignIn";
import { JSONObject } from "../../../Types/JSON";
import "../../../../App/FeatureSet/Accounts/src/Utils/i18n";
import FormPage from "../../../../App/FeatureSet/Accounts/src/Pages/Form";
import { FORM_SIGN_IN_TEST_ID } from "../../../../App/FeatureSet/Accounts/src/Components/FormSignIn/FormSignInView";

jest.mock("axios", () => {
  // Keep the real helpers (axios.isAxiosError, AxiosError) and fake only the call.
  return Object.assign(jest.fn(), jest.requireActual("axios"));
});

/*
 * A FORM THAT TAKES NO MORE SUBMISSIONS (#20896), on its link, as its
 * visitors meet it: the real page, its real API client and the real English
 * locale - only the network is a stand-in.
 *
 *   - whoever comes with the link of a request it took opens the request,
 *     under the form's name, and can stop following it; nothing leads to the
 *     form;
 *   - on a form that asks its visitors to sign in, they sign in first, and
 *     find My requests;
 *   - whoever comes for the form itself reads that it is not available;
 *   - its questions are never asked for.
 */

const mockedAxios: FakeTransport = axios as unknown as FakeTransport;

const SHARE_KEY: string = "8a4f2c1e-3b5d-4c6e-9f70-1a2b3c4d5e6f";
const FORM_ID: string = "0f000000-0000-4000-8000-000000000001";
const SUBMISSION_ID: string = "5d3c2b1a-0f9e-4d8c-8b7a-6f5e4d3c2b1a";
const CREDENTIAL: string = formatFormFollowUpCredential({
  followerId: "3f2504e0-4f89-41d3-9a0c-0305e82c3301",
  token: "ab".repeat(32),
});
const EMAIL: string = "jane@example.com";
const NOT_AVAILABLE: string =
  "This form is not available. It may have been turned off, or the link may be out of date.";

const FORM_URL: string = `${DASHBOARD_ORIGIN}/api/form/public/${SHARE_KEY}`;
const STATE_URL: string = `${FORM_URL}${FORM_SIGN_IN_STATE_ROUTE}`;
const REQUEST_URL: string = `${FORM_URL}${FORM_FOLLOW_UP_ROUTE}`;
const STOP_URL: string = `${FORM_URL}${FORM_FOLLOW_UP_STOP_ROUTE}`;
const MINE_URL: string = `${FORM_URL}${FORM_MY_REQUESTS_ROUTE}`;

const privateUserUrl: (route: string) => string = (route: string): string => {
  return `${DASHBOARD_ORIGIN}/api/form${FORM_PRIVATE_USER_API_ROUTE}${route}/${FORM_ID}`;
};

const LOGIN_URL: string = privateUserUrl(FormPrivateUserApiRoutes.login);
const REFRESH_URL: string = privateUserUrl(
  FormPrivateUserApiRoutes.refreshToken,
);
const METHODS_URL: string = privateUserUrl(
  FormPrivateUserApiRoutes.signInMethods,
);

const JANE: JSONObject = {
  id: "3f2504e0-4f89-41d3-9a0c-0305e82c3301",
  email: EMAIL,
  name: "Jane",
  isSubmitter: true,
  isYou: true,
};

const REQUEST: JSONObject = {
  submissionId: SUBMISSION_ID,
  formName: "Report a Problem",
  title: "Checkout fails",
  reference: "INC-42",
  submittedAt: "2026-11-20T10:00:00.000Z",
  state: { name: "Investigating", color: "#d97706", isClosed: false },
  answers: [],
  messages: [],
  people: [JANE],
  you: JANE,
  canAddPeople: true,
};

const MINE: JSONObject = {
  formName: "Report a Problem",
  signedInAs: EMAIL,
  requests: [
    {
      submissionId: SUBMISSION_ID,
      title: "Checkout fails",
      submittedAt: "2026-11-20T10:00:00.000Z",
      lastActivityAt: "2026-11-20T10:00:00.000Z",
      state: { name: "Investigating", isClosed: false },
    },
  ],
};

// A form anybody can open, that takes no more submissions.
const CLOSED: FakeReply = {
  status: 200,
  data: {
    requireSignIn: false,
    isSignedIn: false,
    isAcceptingSubmissions: false,
  },
};

// One that asks its visitors to sign in, and who is signed in here.
const closedAndAsking: (signedInAs: string | null) => FakeReply = (
  signedInAs: string | null,
): FakeReply => {
  return {
    status: 200,
    data: {
      requireSignIn: true,
      isAcceptingSubmissions: false,
      formId: FORM_ID,
      name: "Report a Problem",
      signedInAs: signedInAs,
    },
  };
};

let server: FakeAxiosServer;

async function flush(): Promise<void> {
  for (let round: number = 0; round < 6; round++) {
    await act(async () => {
      await settle();
    });
  }
}

async function openPage(search: string = ""): Promise<void> {
  window.history.replaceState(null, "", `/accounts/form/${SHARE_KEY}${search}`);

  await act(async () => {
    render(
      <MemoryRouter initialEntries={[`/accounts/form/${SHARE_KEY}${search}`]}>
        <Routes>
          <Route path="/accounts/form/:shareKey" element={<FormPage />} />
        </Routes>
      </MemoryRouter>,
    );
  });

  await flush();
}

async function click(element: HTMLElement): Promise<void> {
  await act(async () => {
    fireEvent.click(element);
  });

  await flush();
}

function bodiesSentTo(url: string): Array<JSONObject> {
  return server
    .requestsTo(HTTPMethod.POST, url)
    .map((request: SentRequest): JSONObject => {
      return request.data as JSONObject;
    });
}

beforeEach(() => {
  window.localStorage.clear();
  window.sessionStorage.clear();
  document.title = "OneUptime";
  server = new FakeAxiosServer(mockedAxios);
});

afterEach(async () => {
  // The form's questions were not asked for, whatever the visitor did.
  expect(server.requestsTo(HTTPMethod.GET, FORM_URL)).toHaveLength(0);

  cleanup();
  await settle();
  mockedAxios.mockReset();
  window.localStorage.clear();
  window.sessionStorage.clear();
  window.history.replaceState(null, "", "/");
});

describe("a form anybody can open", () => {
  test("opens the request of a link, under the form's name, with no way to the form", async () => {
    server.on(HTTPMethod.GET, STATE_URL, [CLOSED]);
    server.on(HTTPMethod.POST, REQUEST_URL, [{ status: 200, data: REQUEST }]);

    await openPage(`?${FORM_FOLLOW_UP_PARAMETER}=${CREDENTIAL}`);

    expect(bodiesSentTo(REQUEST_URL)).toEqual([
      { access: { credential: CREDENTIAL } },
    ]);
    expect(screen.getByTestId("form-request-title")).toHaveTextContent(
      "Checkout fails",
    );
    expect(
      screen.getByRole("heading", { level: 1, name: "Report a Problem" }),
    ).toBeInTheDocument();
    expect(document.title).toBe("Report a Problem");
    expect(screen.queryByTestId("form-load-failure")).not.toBeInTheDocument();
    expect(screen.queryByTestId("form-request-back")).not.toBeInTheDocument();

    // They can stop following it: that is where the page ends then.
    server.on(HTTPMethod.POST, STOP_URL, [{ status: 200, data: {} }]);
    await click(screen.getByTestId("form-request-stop"));
    await click(screen.getByTestId("form-request-stop-yes"));

    expect(bodiesSentTo(STOP_URL)).toHaveLength(1);
    expect(screen.getByTestId("form-request-stopped")).toHaveTextContent(
      "You no longer follow this request.",
    );
    expect(
      screen.queryByRole("button", { name: "Back to the form" }),
    ).not.toBeInTheDocument();
  });

  test("says why a request does not open, with no way to the form", async () => {
    server.on(HTTPMethod.GET, STATE_URL, [CLOSED]);
    server.on(HTTPMethod.POST, REQUEST_URL, [
      { status: 404, data: { message: FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE } },
    ]);

    await openPage(`?${FORM_FOLLOW_UP_PARAMETER}=${CREDENTIAL}`);

    expect(screen.getByTestId("form-request-load-failure")).toHaveTextContent(
      FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE,
    );
    expect(screen.queryByTestId("form-request-back")).not.toBeInTheDocument();
  });

  test("is not available to somebody who comes for the form", async () => {
    server.on(HTTPMethod.GET, STATE_URL, [CLOSED]);

    await openPage();

    expect(screen.getByTestId("form-load-failure")).toHaveTextContent(
      NOT_AVAILABLE,
    );
    expect(
      screen.queryByTestId("form-my-requests-link"),
    ).not.toBeInTheDocument();
    expect(document.title).toBe("OneUptime");
  });
});

describe("a form that asks its visitors to sign in", () => {
  test("signs in whoever comes with a request's link, and opens it", async () => {
    server.on(HTTPMethod.GET, STATE_URL, [
      closedAndAsking(null),
      closedAndAsking(EMAIL),
    ]);
    server.on(HTTPMethod.POST, REFRESH_URL, [
      { status: 401, data: { message: "Signed out." } },
    ]);
    server.on(HTTPMethod.POST, METHODS_URL, [
      {
        status: 200,
        data: {
          isPasswordSignInAllowed: true,
          samlProviders: [],
          oidcProviders: [],
        },
      },
    ]);
    server.on(HTTPMethod.POST, LOGIN_URL, [
      { status: 200, data: { email: EMAIL } },
    ]);
    server.on(HTTPMethod.POST, REQUEST_URL, [{ status: 200, data: REQUEST }]);
    server.on(HTTPMethod.GET, MINE_URL, [{ status: 200, data: MINE }]);

    await openPage(`?${FORM_REQUEST_PARAMETER}=${SUBMISSION_ID}`);

    expect(screen.getByTestId(FORM_SIGN_IN_TEST_ID)).toBeInTheDocument();
    expect(bodiesSentTo(REQUEST_URL)).toEqual([]);

    fireEvent.change(screen.getByLabelText(/^Email/), {
      target: { value: EMAIL },
    });
    fireEvent.change(screen.getByLabelText(/^Password/), {
      target: { value: "correct horse battery staple 9" },
    });
    await click(screen.getByRole("button", { name: "Sign In" }));

    expect(bodiesSentTo(REQUEST_URL)).toEqual([
      { access: { submissionId: SUBMISSION_ID } },
    ]);
    expect(screen.getByTestId("form-request-title")).toHaveTextContent(
      "Checkout fails",
    );

    // From there to the others, which offer no new one.
    await click(screen.getByTestId("form-request-back"));

    expect(
      screen.getByTestId(`form-my-request-${SUBMISSION_ID}`),
    ).toHaveTextContent("Checkout fails");
    expect(screen.queryByTestId("form-new-request")).not.toBeInTheDocument();
  });

  test("asks nobody to sign in who comes for the form: it is not available", async () => {
    server.on(HTTPMethod.GET, STATE_URL, [closedAndAsking(null)]);
    server.on(HTTPMethod.POST, REFRESH_URL, [
      { status: 401, data: { message: "Signed out." } },
    ]);

    await openPage();

    expect(screen.getByTestId("form-load-failure")).toHaveTextContent(
      NOT_AVAILABLE,
    );
    expect(screen.queryByTestId(FORM_SIGN_IN_TEST_ID)).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("form-my-requests-link"),
    ).not.toBeInTheDocument();
  });

  test("offers their requests to somebody who is signed in", async () => {
    server.on(HTTPMethod.GET, STATE_URL, [closedAndAsking(EMAIL)]);
    server.on(HTTPMethod.GET, MINE_URL, [{ status: 200, data: MINE }]);

    await openPage();

    expect(screen.getByTestId("form-load-failure")).toHaveTextContent(
      NOT_AVAILABLE,
    );

    await click(screen.getByTestId("form-my-requests-link"));

    expect(screen.getByTestId("form-my-requests")).toHaveTextContent(EMAIL);
    expect(
      screen.getByRole("heading", { level: 1, name: "Report a Problem" }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("form-new-request")).not.toBeInTheDocument();
  });

  test("lets somebody choose the password they were sent a link for", async () => {
    server.on(HTTPMethod.GET, STATE_URL, [closedAndAsking(null)]);
    server.on(HTTPMethod.POST, METHODS_URL, [
      {
        status: 200,
        data: {
          isPasswordSignInAllowed: true,
          samlProviders: [],
          oidcProviders: [],
        },
      },
    ]);

    await openPage(`?${FORM_RESET_PASSWORD_PARAMETER}=reset-token-1`);

    expect(screen.getByLabelText(/^New Password/)).toBeInTheDocument();
    expect(screen.queryByTestId("form-load-failure")).not.toBeInTheDocument();
  });
});
