import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/Utils/API";
import logger from "Common/Server/Utils/Logger";

/*
 * The contributors the about page shows, read from GitHub a page at a time by
 * the hourly job (Jobs/FetchGitHubStats.ts), which keeps the list for the
 * page: a visitor's request never waits on GitHub (#12402).
 *
 * The /about route used to walk the pages itself and stop only when a page
 * held fewer than 30 entries. An answer that is not a list has no length -
 * GitHub's error object when the API rate limits this server is exactly
 * that - and `undefined < 30` is false, so the route asked GitHub for the
 * next page forever: the visitor's request never answered, and the server
 * kept calling an API that had already refused it. The walk had no ceiling,
 * and a request that failed outright (a timeout, a DNS failure) threw out of
 * the route and left the visitor waiting with no answer at all.
 *
 * Now the walk ends at the first answer that is not a page of contributors,
 * at the first request that fails, and after MAX_CONTRIBUTOR_PAGES pages
 * whatever happens. It never throws: it returns whatever arrived, or none,
 * and says whether that was GitHub's whole list, so the job never puts a list
 * GitHub cut short in place of a longer one it read before.
 */

export const GITHUB_CONTRIBUTORS_URL: string =
  "https://api.github.com/repos/oneuptime/oneuptime/contributors";

/*
 * GitHub's largest page. Unauthenticated, this server has 60 requests an hour
 * for everything it asks GitHub, so the fewer pages the list takes the better.
 */
export const CONTRIBUTORS_PER_PAGE: number = 100;

/*
 * GitHub ties at most the first 500 author addresses of a repository to
 * accounts, so ten pages of a hundred is more than this list can hold.
 */
export const MAX_CONTRIBUTOR_PAGES: number = 10;

// Long enough for a slow answer, short enough that a walk ends within minutes.
export const CONTRIBUTORS_PAGE_TIMEOUT_IN_MS: number = 10 * 1000;

type IsContributorFunction = (entry: unknown) => entry is JSONObject;

const isContributor: IsContributorFunction = (
  entry: unknown,
): entry is JSONObject => {
  return typeof entry === "object" && entry !== null && !Array.isArray(entry);
};

export interface GitHubContributorsWalk {
  // The contributors read, in GitHub's order: most contributions first.
  contributors: Array<JSONObject>;
  /*
   * Whether that is GitHub's whole list: the walk ended at a page short of
   * full. One GitHub refused, that failed, or that stopped at
   * MAX_CONTRIBUTOR_PAGES holds only what it read before.
   */
  complete: boolean;
}

export type FetchGitHubContributorsFunction =
  () => Promise<GitHubContributorsWalk>;

export const fetchGitHubContributors: FetchGitHubContributorsFunction =
  async (): Promise<GitHubContributorsWalk> => {
    let contributors: Array<JSONObject> = [];

    for (let page: number = 1; page <= MAX_CONTRIBUTOR_PAGES; page++) {
      let response: HTTPResponse<Array<JSONObject>> | HTTPErrorResponse;

      try {
        response = await API.get<Array<JSONObject>>({
          url: URL.fromString(
            `${GITHUB_CONTRIBUTORS_URL}?per_page=${CONTRIBUTORS_PER_PAGE}&page=${page}`,
          ),
          headers: {
            Accept: "application/vnd.github.v3+json",
            "User-Agent": "OneUptime-Home",
          },
          options: {
            timeout: CONTRIBUTORS_PAGE_TIMEOUT_IN_MS,
          },
        });
      } catch (err) {
        logger.warn(
          `GitHub contributors: could not read page ${page}, keeping the ${contributors.length} already read.`,
          { service: "home" },
        );
        logger.debug(err);
        return { contributors, complete: false };
      }

      const entries: unknown = response.data;

      if (response instanceof HTTPErrorResponse || !Array.isArray(entries)) {
        logger.warn(
          `GitHub contributors: GitHub answered page ${page} with status ${response.statusCode} and no list, keeping the ${contributors.length} already read.`,
          { service: "home" },
        );
        return { contributors, complete: false };
      }

      contributors = contributors.concat(entries.filter(isContributor));

      // A page short of full is the last one.
      if (entries.length < CONTRIBUTORS_PER_PAGE) {
        return { contributors, complete: true };
      }
    }

    logger.warn(
      `GitHub contributors: stopped reading after ${MAX_CONTRIBUTOR_PAGES} full pages.`,
      { service: "home" },
    );

    return { contributors, complete: false };
  };
