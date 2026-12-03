import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import { APIRequestOptions } from "Common/Utils/API";
import { EVERY_FIVE_MINUTE, EVERY_HOUR } from "Common/Utils/CronTime";
import { IsDevelopment } from "Common/Server/EnvironmentConfig";
import LocalCache from "Common/Server/Infrastructure/LocalCache";

/*
 * THE ABOUT PAGE'S CONTRIBUTORS, KEPT BY THE HOURLY JOB (#12402).
 *
 * /about used to walk GitHub's contributor pages on a visitor's request
 * whenever it held no list: after every deploy, and on every visit while
 * GitHub refused this server (60 requests an hour, unauthenticated, shared
 * with every other GitHub figure the site shows), each visitor waited on
 * GitHub, and each visit spent another request. The hourly job already
 * walked the same pages to count them. Now it keeps the list too, and the
 * page only reads it (RouteResponses.test.ts asks /about over HTTP).
 */

interface CronOptions {
  jobName: string;
  options: { schedule: string; runOnStartup: boolean };
  runFunction: () => Promise<void>;
}

const mockCrons: Array<CronOptions> = [];

jest.mock("Common/Server/Utils/BasicCron", () => {
  return {
    __esModule: true,
    default: (options: CronOptions): void => {
      mockCrons.push(options);
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      error: jest.fn(),
      warn: jest.fn(),
      info: jest.fn(),
      debug: jest.fn(),
    },
  };
});

type Answer = HTTPResponse<Array<JSONObject>> | HTTPErrorResponse | Error;

// What GitHub answers page N of the contributors, and every address asked.
let mockContributorsPage: (page: number) => Answer = (): Answer => {
  return new Error("No answer was set up for this request.");
};
const mockAsked: Array<string> = [];

jest.mock("Common/Utils/API", () => {
  return {
    __esModule: true,
    default: {
      get: async (
        options: APIRequestOptions,
      ): Promise<HTTPResponse<Array<JSONObject>> | HTTPErrorResponse> => {
        const url: string = options.url.toString();

        mockAsked.push(url);

        // Answer on a later turn of the event loop, as a real request does.
        await new Promise<void>((resolve: () => void) => {
          setImmediate(resolve);
        });

        const answer: Answer = mockAnswerFor(url);

        if (answer instanceof Error) {
          throw answer;
        }

        return answer;
      },
    },
  };
});

function mockAnswerFor(url: string): Answer {
  if (url.includes("/commits")) {
    // The commit count's request, which these tests do not look at.
    return new HTTPResponse<Array<JSONObject>>(200, [], {});
  }

  return mockContributorsPage(Number(new URL(url).searchParams.get("page")));
}

import {
  getGitHubContributors,
  getGitHubContributorsCount,
  refreshGitHubContributors,
} from "../Jobs/FetchGitHubStats";
import { CONTRIBUTORS_PER_PAGE } from "../Utils/GitHubContributors";

interface MutableLocalCache {
  cache: Record<string, unknown>;
}

function contributor(index: number): JSONObject {
  return { login: `contributor-${index}`, contributions: 1000 - index };
}

function contributors(from: number, count: number): Array<JSONObject> {
  return Array.from({ length: count }, (_: unknown, i: number) => {
    return contributor(from + i);
  });
}

function pageOf(entries: Array<JSONObject>): HTTPResponse<Array<JSONObject>> {
  return new HTTPResponse<Array<JSONObject>>(200, entries, {});
}

// GitHub answering with `list`, a page of CONTRIBUTORS_PER_PAGE at a time.
function gitHubHolds(list: Array<JSONObject>): (page: number) => Answer {
  return (page: number): Answer => {
    return pageOf(
      list.slice(
        (page - 1) * CONTRIBUTORS_PER_PAGE,
        page * CONTRIBUTORS_PER_PAGE,
      ),
    );
  };
}

function rateLimited(): HTTPErrorResponse {
  return new HTTPErrorResponse(
    403,
    { message: "API rate limit exceeded for 203.0.113.7." },
    {},
  );
}

function theHourlyRun(): CronOptions {
  const run: CronOptions | undefined = mockCrons.find((cron: CronOptions) => {
    return cron.jobName === "Home:FetchGitHubStats";
  });

  expect(run).toBeDefined();

  return run!;
}

beforeEach(() => {
  (LocalCache as unknown as MutableLocalCache).cache = {};
  mockAsked.length = 0;
});

describe("the hourly job keeps the about page's contributors", () => {
  test("it runs when the server starts, then every hour", () => {
    const run: CronOptions = theHourlyRun();

    expect(run.options.runOnStartup).toBe(true);
    expect(run.options.schedule).toBe(
      IsDevelopment ? EVERY_FIVE_MINUTE : EVERY_HOUR,
    );
  });

  test("a run keeps the list it read, and the home page's count with it", async () => {
    mockContributorsPage = gitHubHolds(contributors(1, 3));

    await theHourlyRun().runFunction();

    expect(getGitHubContributors()).toEqual(contributors(1, 3));
    expect(getGitHubContributorsCount()).toBe(3);
  });

  test("the next run replaces it: the list follows GitHub's", async () => {
    mockContributorsPage = gitHubHolds(contributors(1, 3));
    await theHourlyRun().runFunction();

    // A contributor's account was deleted, two new ones arrived.
    const now: Array<JSONObject> = [
      contributor(1),
      contributor(3),
      contributor(4),
      contributor(5),
    ];
    mockContributorsPage = gitHubHolds(now);
    await theHourlyRun().runFunction();

    expect(getGitHubContributors()).toEqual(now);
    expect(getGitHubContributorsCount()).toBe(4);
  });

  test("a run GitHub refuses keeps the list read before", async () => {
    mockContributorsPage = gitHubHolds(contributors(1, 3));
    await theHourlyRun().runFunction();

    mockContributorsPage = (): Answer => {
      return rateLimited();
    };
    await theHourlyRun().runFunction();

    expect(getGitHubContributors()).toEqual(contributors(1, 3));
    expect(getGitHubContributorsCount()).toBe(3);
  });

  test("a run whose request fails keeps the list read before, and throws nothing", async () => {
    mockContributorsPage = gitHubHolds(contributors(1, 3));
    await theHourlyRun().runFunction();

    mockContributorsPage = (): Answer => {
      return new Error("Request failed to api.github.com. Host not found");
    };
    await expect(refreshGitHubContributors()).resolves.toBeUndefined();

    expect(getGitHubContributors()).toEqual(contributors(1, 3));
  });

  test("a walk GitHub cut short fills an empty list, but never replaces a longer one", async () => {
    const all: Array<JSONObject> = contributors(0, CONTRIBUTORS_PER_PAGE + 50);
    const firstPageOnly: (page: number) => Answer = (page: number): Answer => {
      return page === 1 ? gitHubHolds(all)(1) : rateLimited();
    };

    // Nothing kept yet: part of the list is better than none.
    mockContributorsPage = firstPageOnly;
    await refreshGitHubContributors();
    expect(getGitHubContributors()).toHaveLength(CONTRIBUTORS_PER_PAGE);

    mockContributorsPage = gitHubHolds(all);
    await refreshGitHubContributors();
    expect(getGitHubContributors()).toEqual(all);

    // Cut short again: the whole list read before stays.
    mockContributorsPage = firstPageOnly;
    await refreshGitHubContributors();
    expect(getGitHubContributors()).toEqual(all);
    expect(getGitHubContributorsCount()).toBe(all.length);
  });

  test("an empty answer never empties the list", async () => {
    mockContributorsPage = gitHubHolds(contributors(1, 3));
    await refreshGitHubContributors();

    mockContributorsPage = gitHubHolds([]);
    await refreshGitHubContributors();

    expect(getGitHubContributors()).toEqual(contributors(1, 3));
  });

  test("two refreshes at once walk GitHub's pages once", async () => {
    mockContributorsPage = gitHubHolds(contributors(1, 3));

    await Promise.all([
      refreshGitHubContributors(),
      refreshGitHubContributors(),
      theHourlyRun().runFunction(),
    ]);

    expect(
      mockAsked.filter((url: string) => {
        return url.includes("/contributors");
      }),
    ).toHaveLength(1);
    expect(getGitHubContributors()).toEqual(contributors(1, 3));

    // Once that walk has ended, the next refresh walks again.
    await refreshGitHubContributors();
    expect(
      mockAsked.filter((url: string) => {
        return url.includes("/contributors");
      }),
    ).toHaveLength(2);
  });

  test("before any run has read a list, the page has none to show", () => {
    expect(getGitHubContributors()).toEqual([]);
  });
});
