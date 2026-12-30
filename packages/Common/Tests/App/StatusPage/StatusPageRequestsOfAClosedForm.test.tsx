import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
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
import Route from "../../../Types/API/Route";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Status page > Requests, where a form takes no more submissions (#20896):
 * the form is not offered, but the requests it took still open - from the
 * link in an email, and from the list of whoever is signed in to the page.
 * Nothing leads to a new request when no form takes any.
 *
 * The real page renders; the page chrome and the network are stubbed. Copy
 * resolves against the status page's real en.json.
 */

jest.mock("react-i18next", () => {
  const english: Record<string, unknown> = jest.requireActual(
    "../../../../App/FeatureSet/StatusPage/src/Locales/en.json",
  ) as Record<string, unknown>;

  const translate: (key: string, values?: Record<string, unknown>) => string = (
    key: string,
    values?: Record<string, unknown>,
  ): string => {
    let node: unknown = english;

    for (const part of key.split(".")) {
      node =
        node !== null && typeof node === "object"
          ? (node as Record<string, unknown>)[part]
          : undefined;
    }

    const text: string = typeof node === "string" ? node : key;

    return text.replace(
      /\{\{(\w+)\}\}/g,
      (_match: string, name: string): string => {
        return String(values?.[name]);
      },
    );
  };

  return {
    initReactI18next: { type: "3rdParty", init: () => {} },
    useTranslation: () => {
      return { t: translate };
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/StatusPage/src/Components/Page/Page",
  () => {
    return {
      __esModule: true,
      default: (props: { children: ReactElement }): ReactElement => {
        return <div>{props.children}</div>;
      },
    };
  },
);

// The reply box's Markdown editor, as a plain text box.
jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownEditor", () => {
  return {
    __esModule: true,
    default: (props: { dataTestId?: string }): ReactElement => {
      return <textarea data-testid={props.dataTestId} />;
    },
  };
});

const STATUS_PAGE_ID: string = "11111111-1111-4111-8111-111111111111";
const CLOSED_FORM_ID: string = "22222222-2222-4222-8222-222222222222";
const OPEN_FORM_ID: string = "33333333-3333-4333-8333-333333333333";
const SUBMISSION_ID: string = "5d3c2b1a-0f9e-4d8c-8b7a-6f5e4d3c2b1a";
const CREDENTIAL: string = `3f2504e0-4f89-41d3-9a0c-0305e82c3301-${"ab".repeat(32)}`;
const EMAIL: string = "jane@example.com";

jest.mock("../../../../App/FeatureSet/StatusPage/src/Utils/StatusPage", () => {
  return {
    __esModule: true,
    default: {
      getStatusPageId: (): ObjectID => {
        return new ObjectID("11111111-1111-4111-8111-111111111111");
      },
      checkIfUserHasLoggedIn: (): void => {},
      isPreviewPage: (): boolean => {
        return false;
      },
    },
  };
});

const apiGet: MockFunction = getJestMockFunction();
const apiPost: MockFunction = getJestMockFunction();

jest.mock("../../../../App/FeatureSet/StatusPage/src/Utils/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return apiGet(...args);
      },
      post: (...args: Array<unknown>): unknown => {
        return apiPost(...args);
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

import Requests from "../../../../App/FeatureSet/StatusPage/src/Pages/Requests/Requests";
import English from "../../../../App/FeatureSet/StatusPage/src/Locales/en.json";

const COPY: Record<string, string> = English.requests;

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
  submittedAt: "2026-11-20T10:00:00.000Z",
  state: { name: "Investigating", isClosed: false },
  answers: [],
  messages: [],
  stateChanges: [],
  people: [JANE],
  you: JANE,
  canAddPeople: true,
};

const LISTED: JSONObject = {
  formId: CLOSED_FORM_ID,
  formName: "Report a Problem",
  submissionId: SUBMISSION_ID,
  title: "Checkout fails",
  submittedAt: "2026-11-20T10:00:00.000Z",
  lastActivityAt: "2026-11-20T10:00:00.000Z",
  state: { name: "Investigating", isClosed: false },
  isFollowing: true,
};

const OPEN_FORM: JSONObject = {
  formId: OPEN_FORM_ID,
  name: "Ask for Access",
  enableFollowUps: true,
  allowSignedInVisitorsToSeeAllRequests: false,
  requireSignIn: false,
};

// What the page's list of forms and requests answers.
let list: JSONObject;

async function openPage(search: string = ""): Promise<void> {
  window.history.replaceState(null, "", `/requests${search}`);

  await act(async () => {
    render(
      <Requests
        pageRoute={new Route("/requests")}
        onLoadComplete={(): void => {}}
      />,
    );
  });
}

async function click(element: HTMLElement): Promise<void> {
  await act(async () => {
    fireEvent.click(element);
  });
}

// The addresses the page posted to, and what it sent there.
function posted(): Array<[string, unknown]> {
  return apiPost.mock.calls.map((call: Array<unknown>): [string, unknown] => {
    const sent: { url: { toString: () => string }; data: unknown } =
      call[0] as { url: { toString: () => string }; data: unknown };

    return [new URL(sent.url.toString()).pathname, sent.data];
  });
}

const FOLLOW_UP_PATH: RegExp = new RegExp(
  `/forms/${STATUS_PAGE_ID}/${CLOSED_FORM_ID}/follow-up$`,
);

beforeEach(() => {
  window.sessionStorage.clear();
  list = { forms: [], requests: [] };
  apiGet.mockReset();
  apiPost.mockReset();
  apiGet.mockImplementation(async (): Promise<unknown> => {
    return new HTTPResponse<JSONObject>(200, list, {});
  });
  apiPost.mockImplementation(async (): Promise<unknown> => {
    return new HTTPResponse<JSONObject>(200, REQUEST, {});
  });
});

afterEach(() => {
  cleanup();
  window.sessionStorage.clear();
  window.history.replaceState(null, "", "/");
});

describe("a status page whose only form takes no more submissions", () => {
  test("opens the request of a link, with nothing to go back to", async () => {
    await openPage(`?formId=${CLOSED_FORM_ID}&followUp=${CREDENTIAL}`);

    expect(
      await screen.findByTestId("status-page-request-detail"),
    ).toHaveTextContent("Checkout fails");
    expect(posted()).toEqual([
      [
        expect.stringMatching(FOLLOW_UP_PATH),
        { access: { credential: CREDENTIAL } },
      ],
    ]);
    expect(
      screen.queryByTestId("status-page-request-back"),
    ).not.toBeInTheDocument();
    expect(screen.queryByText(COPY["newRequest"]!)).not.toBeInTheDocument();

    // They can stop following it: that is where the page ends then.
    await click(screen.getByTestId("status-page-request-stop"));
    await click(screen.getByRole("button", { name: COPY["stopFollowing"]! }));

    expect(screen.getByTestId("status-page-request-stopped")).toHaveTextContent(
      COPY["stoppedFollowing"]!,
    );
    expect(screen.queryByText(COPY["newRequest"]!)).not.toBeInTheDocument();
  });

  test("lists the requests of whoever is signed in, and offers no new one", async () => {
    list = { forms: [], requests: [LISTED], signedInAs: EMAIL };

    await openPage();

    expect(
      await screen.findByTestId("status-page-requests-list"),
    ).toHaveTextContent(EMAIL);
    expect(
      screen.queryByTestId("status-page-new-request-button"),
    ).not.toBeInTheDocument();

    await click(screen.getByTestId(`status-page-request-row-${SUBMISSION_ID}`));

    expect(posted()).toEqual([
      [
        expect.stringMatching(FOLLOW_UP_PATH),
        { access: { submissionId: SUBMISSION_ID } },
      ],
    ]);

    await click(await screen.findByTestId("status-page-request-back"));

    expect(
      await screen.findByTestId("status-page-requests-list"),
    ).toBeInTheDocument();
  });

  test("says that there is no form to whoever comes for none of its requests", async () => {
    for (const signedInAs of [undefined, EMAIL]) {
      list = { forms: [], requests: [], signedInAs: signedInAs };

      await openPage();

      expect(
        await screen.findByText(COPY["noFormsTitle"]!),
      ).toBeInTheDocument();
      cleanup();
    }
  });
});

test("beside a form that takes submissions, a request says which form it was sent through", async () => {
  list = { forms: [OPEN_FORM], requests: [LISTED], signedInAs: EMAIL };

  await openPage();

  expect(
    await screen.findByTestId(`status-page-request-row-${SUBMISSION_ID}`),
  ).toHaveTextContent("Report a Problem");
  expect(
    screen.getByTestId("status-page-new-request-button"),
  ).toBeInTheDocument();
});
