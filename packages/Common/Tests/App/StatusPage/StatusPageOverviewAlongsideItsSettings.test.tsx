/**
 * @timezone America/New_York
 */
import "@testing-library/jest-dom";
import { act, cleanup, render, waitFor } from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { STATUS_PAGE_BOOTSTRAP_GLOBAL } from "../../../Types/StatusPage/StatusPageBootstrap";
import StatusPageTheme from "../../../Types/StatusPage/StatusPageTheme";
import Navigation from "../../../UI/Utils/Navigation";
import { getJestSpyOn } from "../../Spy";

/*
 * A STATUS PAGE ANYONE MAY READ ASKS FOR ITS OVERVIEW ALONGSIDE ITS
 * SETTINGS (#12396).
 *
 * The overview page asked for the page's overview only once the master page
 * had read the page's settings, the router had drawn the overview and its
 * code had loaded: a round trip after the settings', on every view. A page
 * anyone may read - as the server that rendered its HTML says (Types/
 * StatusPage/StatusPageBootstrap) - has no sign-in to settle first, so the
 * master page asks for both at once, and the overview page takes the
 * answer (App/FeatureSet/StatusPage/src/Utils/OverviewRead.ts).
 *
 * Any other page - one the HTML does not say anyone may read, opened at
 * another of its pages, with a sign-in code to exchange, or at an address
 * the HTML was not rendered for - reads its overview as before. And a read
 * that failed is asked again by the overview page, which fails, or sends
 * the visitor to sign in, as it always did.
 *
 * The real master page and overview page; only the network, the footer, the
 * page chrome and the status page's words are stubbed.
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

    if (typeof node === "string") {
      return node;
    }

    return typeof options?.["defaultValue"] === "string"
      ? (options["defaultValue"] as string)
      : key;
  };

  return {
    initReactI18next: {
      type: "3rdParty",
      init: () => {},
    },
    useTranslation: () => {
      return {
        t: translate,
        i18n: {
          resolvedLanguage: "en",
          language: "en",
          dir: (): string => {
            return "ltr";
          },
        },
      };
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/StatusPage/src/Components/Footer/Footer",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <footer />;
      },
    };
  },
);

// The page chrome's breadcrumbs; none of this is about them.
jest.mock(
  "../../../../App/FeatureSet/StatusPage/src/Components/Page/Page",
  () => {
    return {
      __esModule: true,
      default: (props: { children: React.ReactNode }) => {
        return <div>{props.children}</div>;
      },
    };
  },
);

import API from "../../../../App/FeatureSet/StatusPage/src/Utils/API";
import { STATUS_PAGE_LOGIN_CODE_STORAGE_KEY } from "../../../../App/FeatureSet/StatusPage/src/Utils/LoginCode";
import {
  OVERVIEW_READ_AHEAD_MAX_AGE_MS,
  forgetOverviewReadAhead,
  isOverviewAddress,
  startOverviewReadAhead,
  takeOverviewReadAhead,
} from "../../../../App/FeatureSet/StatusPage/src/Utils/OverviewRead";
import StatusPageUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPage";
import StatusPageThemeUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPageTheme";
import StatusPageMasterPage from "../../../../App/FeatureSet/StatusPage/src/Components/MasterPage/MasterPage";
import Overview from "../../../../App/FeatureSet/StatusPage/src/Pages/Overview/Overview";

const PAGE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaa22396";
const OTHER_PAGE_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbb22396";

// What the overview's address names: the visitor's zone, and no rows (#12393).
const OVERVIEW_PARAMS: JSONObject = {
  timezone: "America/New_York",
  monitorStatusTimelines: "false",
};

// The headers the app's API sends for this page (Utils/API), with the reader's language.
const PAGE_HEADERS: JSONObject = {
  "status-page-id": PAGE_ID,
  tenantid: "",
};

type Answer = HTTPResponse<JSONObject> | HTTPErrorResponse;

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (error: Error) => void;
}

const deferred: <T>() => Deferred<T> = <T,>(): Deferred<T> => {
  let resolve: (value: T) => void = (): void => {};
  let reject: (error: Error) => void = (): void => {};

  const promise: Promise<T> = new Promise<T>(
    (
      resolvePromise: (value: T) => void,
      rejectPromise: (error: Error) => void,
    ): void => {
      resolve = resolvePromise;
      reject = rejectPromise;
    },
  );

  return { promise, resolve, reject };
};

// A read the app sent, which the test answers when it chooses.
interface SentRead {
  url: string;
  params: JSONObject | undefined;
  headers: unknown;
  answer: Deferred<Answer>;
}

let reads: Array<SentRead> = [];
let posts: Array<string> = [];

const answerReadsWhenAsked: () => void = (): void => {
  getJestSpyOn(API, "get").mockImplementation(
    async (options: {
      url: { toString: () => string };
      params?: JSONObject;
      headers?: unknown;
    }): Promise<Answer> => {
      const read: SentRead = {
        url: options.url.toString(),
        params: options.params,
        headers: options.headers,
        answer: deferred<Answer>(),
      };

      reads.push(read);

      return await read.answer.promise;
    },
  );

  // Which page an address is (POST /domain), when the HTML does not say.
  getJestSpyOn(API, "post").mockImplementation(
    async (options: { url: { toString: () => string } }): Promise<Answer> => {
      const url: string = options.url.toString();
      posts.push(url);

      if (url.endsWith("/domain")) {
        return new HTTPResponse<JSONObject>(200, { statusPageId: PAGE_ID }, {});
      }

      return new HTTPErrorResponse(404, { error: "Not found" }, {});
    },
  );
};

const readsOf: (route: "master-page" | "overview") => Array<SentRead> = (
  route: "master-page" | "overview",
): Array<SentRead> => {
  return reads.filter((read: SentRead): boolean => {
    return read.url.includes(`/${route}/`);
  });
};

const ok: (data: JSONObject) => HTTPResponse<JSONObject> = (
  data: JSONObject,
): HTTPResponse<JSONObject> => {
  return new HTTPResponse<JSONObject>(200, data, {});
};

const settingsOf: (id: string) => JSONObject = (id: string): JSONObject => {
  return {
    statusPage: {
      _id: id,
      pageTitle: "Acme Status",
      isPublicStatusPage: true,
      showIncidentsOnStatusPage: true,
    },
    headerLinks: [],
    footerLinks: [],
    hasEnabledSSO: 0,
    allowStatusPageCustomizations: false,
  };
};

// A page with nothing on it yet, as the server sends its overview.
const overviewOf: (id: string) => JSONObject = (id: string): JSONObject => {
  return {
    statusPage: {
      _id: id,
      downtimeMonitorStatuses: [],
      showOverallUptimePercentOnStatusPage: false,
      showUptimeHistoryInDays: 90,
    },
    resourceGroups: [],
    statusPageResources: [],
    monitorStatuses: [],
    monitorStatusTimelines: [],
    statusPageHistoryChartBarColorRules: [],
    incidentStateTimelines: [],
    scheduledMaintenanceStateTimelines: [],
    scheduledMaintenanceStates: [],
    scheduledMaintenanceEvents: [],
    scheduledMaintenanceEventsPublicNotes: [],
    activeAnnouncements: [],
    activeIncidents: [],
    activeEpisodes: [],
    incidentPublicNotes: [],
    episodePublicNotes: [],
    episodeStateTimelines: [],
    timelineIncidents: [],
    monitorsInGroup: {},
    monitorGroupCurrentStatuses: {},
  };
};

const answer: (read: SentRead, response: Answer) => Promise<void> = async (
  read: SentRead,
  response: Answer,
): Promise<void> => {
  await act(async () => {
    read.answer.resolve(response);
  });
};

type BootstrapWindow = Window & Record<string, unknown>;

// What the page's HTML wrote, as the template writes it.
const htmlNames: (bootstrap: unknown) => void = (bootstrap: unknown): void => {
  (window as unknown as BootstrapWindow)[STATUS_PAGE_BOOTSTRAP_GLOBAL] =
    bootstrap;
};

// Where the tab is: the address bar, and the router's own idea of it.
const openAt: (address: string) => void = (address: string): void => {
  window.history.replaceState({}, "", address);
  Navigation.setLocation({
    pathname: address.split("?")[0] || "/",
    search: "",
    hash: "",
    state: null,
    key: "default",
  });
};

/*
 * The app as it starts: the master page, which reads the page's settings,
 * around the page the address shows - the overview, or another.
 */
const startApp: (options?: {
  showsOverview?: boolean | undefined;
  isPreview?: boolean | undefined;
}) => Promise<void> = async (options?: {
  showsOverview?: boolean | undefined;
  isPreview?: boolean | undefined;
}): Promise<void> => {
  await act(async () => {
    render(
      <MemoryRouter>
        <StatusPageMasterPage
          isPreview={options?.isPreview === true}
          isPrivateStatusPage={false}
          enableEmailSubscribers={false}
          enableSMSSubscribers={false}
          onLoadComplete={() => {}}
        >
          {options?.showsOverview === false ? (
            <div data-testid="another-page" />
          ) : (
            <Overview pageRoute={new Route("/")} onLoadComplete={() => {}} />
          )}
        </StatusPageMasterPage>
      </MemoryRouter>,
    );
  });

  // The settings are asked for: whatever is asked with them is out too.
  await waitFor(() => {
    expect(readsOf("master-page")).toHaveLength(1);
  });
};

const overviewIsDrawn: () => Promise<void> = async (): Promise<void> => {
  await waitFor(() => {
    expect(document.getElementById("overview-empty-state")).not.toBeNull();
  });
};

beforeEach(() => {
  reads = [];
  posts = [];
  forgetOverviewReadAhead();
  window.localStorage.clear();
  window.sessionStorage.clear();
  StatusPageUtil.setStatusPageId(null);
  delete (window as unknown as BootstrapWindow)[STATUS_PAGE_BOOTSTRAP_GLOBAL];
  // The page's own domain, at its overview: the root of the address.
  openAt("/");

  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: (query: string) => {
      return {
        media: query,
        matches: false,
        addEventListener: (): void => {},
        removeEventListener: (): void => {},
      };
    },
  });

  answerReadsWhenAsked();
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  forgetOverviewReadAhead();
  window.localStorage.clear();
  window.sessionStorage.clear();
  StatusPageUtil.setStatusPageId(null);
  delete (window as unknown as BootstrapWindow)[STATUS_PAGE_BOOTSTRAP_GLOBAL];
  StatusPageThemeUtil.setPageTheme(StatusPageTheme.Light);
  openAt("/");
});

describe("a page anyone may read, opened at its overview", () => {
  beforeEach(() => {
    htmlNames({
      statusPageId: PAGE_ID,
      host: window.location.hostname,
      isOpenToEveryone: true,
    });
  });

  test("asks for its overview beside its settings, not after them", async () => {
    await startApp();

    // The settings have not answered, and the overview is asked for already.
    expect(readsOf("overview")).toHaveLength(1);
    expect(readsOf("overview")[0]!.url).toContain(`/overview/${PAGE_ID}`);
    // As the overview page asks for it: the visitor's zone, no rows, its headers.
    expect(readsOf("overview")[0]!.params).toEqual(OVERVIEW_PARAMS);
    expect(readsOf("overview")[0]!.headers).toMatchObject(PAGE_HEADERS);
    expect(posts).toEqual([]);

    await answer(readsOf("overview")[0]!, ok(overviewOf(PAGE_ID)));
    await answer(readsOf("master-page")[0]!, ok(settingsOf(PAGE_ID)));
    await overviewIsDrawn();

    // The overview page drew that answer, and asked for none of its own.
    expect(readsOf("overview")).toHaveLength(1);
  });

  test("the overview page waits for that answer when the settings answer first", async () => {
    await startApp();

    await answer(readsOf("master-page")[0]!, ok(settingsOf(PAGE_ID)));
    await act(async () => {
      await Promise.resolve();
    });

    expect(readsOf("overview")).toHaveLength(1);

    await answer(readsOf("overview")[0]!, ok(overviewOf(PAGE_ID)));
    await overviewIsDrawn();

    expect(readsOf("overview")).toHaveLength(1);
  });

  test("a read that failed is asked again by the overview page, which draws that answer", async () => {
    await startApp();

    await answer(
      readsOf("overview")[0]!,
      new HTTPErrorResponse(500, { error: "Server error" }, {}),
    );
    await answer(readsOf("master-page")[0]!, ok(settingsOf(PAGE_ID)));

    await waitFor(() => {
      expect(readsOf("overview")).toHaveLength(2);
    });
    expect(readsOf("overview")[1]!.params).toEqual(OVERVIEW_PARAMS);

    await answer(readsOf("overview")[1]!, ok(overviewOf(PAGE_ID)));
    await overviewIsDrawn();
  });

  test("a read that threw is asked again too", async () => {
    await startApp();

    await act(async () => {
      readsOf("overview")[0]!.answer.reject(new Error("Network Error"));
    });
    await answer(readsOf("master-page")[0]!, ok(settingsOf(PAGE_ID)));

    await waitFor(() => {
      expect(readsOf("overview")).toHaveLength(2);
    });

    await answer(readsOf("overview")[1]!, ok(overviewOf(PAGE_ID)));
    await overviewIsDrawn();
  });

  test("opened at another of its pages, it asks for no overview", async () => {
    openAt("/incidents");

    await startApp({ showsOverview: false });
    await answer(readsOf("master-page")[0]!, ok(settingsOf(PAGE_ID)));

    expect(readsOf("overview")).toEqual([]);
  });

  test("with a sign-in code to exchange first, it reads its overview after its settings", async () => {
    window.sessionStorage.setItem(STATUS_PAGE_LOGIN_CODE_STORAGE_KEY, "code");

    await startApp();

    expect(readsOf("overview")).toEqual([]);
  });

  test("on a preview, it reads its overview after its settings", async () => {
    openAt(`/status-page/${PAGE_ID}`);

    await startApp({ isPreview: true });

    expect(readsOf("overview")).toEqual([]);
  });
});

describe("any other page reads its overview after its settings, as before", () => {
  test.each([
    [
      "a page its HTML says not everyone may read",
      (): unknown => {
        return {
          statusPageId: PAGE_ID,
          host: window.location.hostname,
          isOpenToEveryone: false,
        };
      },
    ],
    [
      "a page whose HTML does not say (an HTML from before)",
      (): unknown => {
        return { statusPageId: PAGE_ID, host: window.location.hostname };
      },
    ],
    [
      "a page whose HTML was rendered for another address",
      (): unknown => {
        return {
          statusPageId: PAGE_ID,
          host: "status.other.example",
          isOpenToEveryone: true,
        };
      },
    ],
    [
      "a page whose HTML names nothing (a standalone server's page)",
      (): unknown => {
        return undefined;
      },
    ],
  ])("%s", async (_label: string, bootstrap: () => unknown) => {
    htmlNames(bootstrap());

    await startApp();

    // Nothing is asked for beside the settings.
    expect(readsOf("overview")).toEqual([]);

    await answer(readsOf("master-page")[0]!, ok(settingsOf(PAGE_ID)));

    // The overview page asks, once the page is drawn.
    await waitFor(() => {
      expect(readsOf("overview")).toHaveLength(1);
    });
    expect(readsOf("overview")[0]!.params).toEqual(OVERVIEW_PARAMS);
    expect(readsOf("overview")[0]!.headers).toMatchObject(PAGE_HEADERS);

    await answer(readsOf("overview")[0]!, ok(overviewOf(PAGE_ID)));
    await overviewIsDrawn();

    expect(readsOf("overview")).toHaveLength(1);
  });
});

describe("the read the overview page takes (Utils/OverviewRead)", () => {
  const startAndAnswer: (response: Answer) => Promise<void> = async (
    response: Answer,
  ): Promise<void> => {
    StatusPageUtil.setStatusPageId(new ObjectID(PAGE_ID));
    startOverviewReadAhead(new ObjectID(PAGE_ID));
    reads[reads.length - 1]!.answer.resolve(response);
  };

  test("is the answer, for its own page, once", async () => {
    const response: HTTPResponse<JSONObject> = ok(overviewOf(PAGE_ID));
    await startAndAnswer(response);

    expect(await takeOverviewReadAhead(new ObjectID(PAGE_ID))).toBe(response);
    expect(await takeOverviewReadAhead(new ObjectID(PAGE_ID))).toBeNull();
  });

  test("is nothing for another page, and is gone", async () => {
    await startAndAnswer(ok(overviewOf(PAGE_ID)));

    expect(await takeOverviewReadAhead(new ObjectID(OTHER_PAGE_ID))).toBeNull();
    expect(await takeOverviewReadAhead(new ObjectID(PAGE_ID))).toBeNull();
  });

  test("is nothing when none was started", async () => {
    expect(await takeOverviewReadAhead(new ObjectID(PAGE_ID))).toBeNull();
  });

  test("is nothing for an answer that failed", async () => {
    await startAndAnswer(new HTTPErrorResponse(403, { error: "No" }, {}));

    expect(await takeOverviewReadAhead(new ObjectID(PAGE_ID))).toBeNull();
  });

  test(`is taken up to ${OVERVIEW_READ_AHEAD_MAX_AGE_MS / 1000} seconds after it started, and not after`, async () => {
    jest.useFakeTimers({ now: new Date("2026-12-03T10:00:00.000Z") });

    const response: HTTPResponse<JSONObject> = ok(overviewOf(PAGE_ID));
    await startAndAnswer(response);
    jest.setSystemTime(
      new Date("2026-12-03T10:00:00.000Z").getTime() +
        OVERVIEW_READ_AHEAD_MAX_AGE_MS,
    );

    expect(await takeOverviewReadAhead(new ObjectID(PAGE_ID))).toBe(response);

    await startAndAnswer(ok(overviewOf(PAGE_ID)));
    jest.setSystemTime(
      new Date("2026-12-03T10:00:00.000Z").getTime() +
        2 * OVERVIEW_READ_AHEAD_MAX_AGE_MS +
        1,
    );

    expect(await takeOverviewReadAhead(new ObjectID(PAGE_ID))).toBeNull();
  });

  test.each([
    ["/", true],
    ["", true],
    ["//", true],
    ["/incidents", false],
    ["/announcements/abc", false],
    [`/status-page/${PAGE_ID}`, false],
  ])(
    "the overview's address: %s is %s",
    (pathname: string, isOverview: boolean) => {
      expect(isOverviewAddress(pathname)).toBe(isOverview);
    },
  );
});
