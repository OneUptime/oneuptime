import { EVERY_HOUR, EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import { IsDevelopment } from "Common/Server/EnvironmentConfig";
import BasicCron from "Common/Server/Utils/BasicCron";
import logger from "Common/Server/Utils/Logger";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import URL from "Common/Types/API/URL";
import API from "Common/Utils/API";
import { commitCountFromLinkHeader } from "../Utils/GitHubCommitCount";
import {
  fetchGitHubContributors,
  GitHubContributorsWalk,
} from "../Utils/GitHubContributors";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { JSONObject, JSONValue } from "Common/Types/JSON";

const GITHUB_STATS_NAMESPACE: string = "home";
const GITHUB_CONTRIBUTORS_CACHE_KEY: string = "githubContributors";
const GITHUB_CONTRIBUTOR_LIST_CACHE_KEY: string = "githubContributorList";
const GITHUB_COMMITS_CACHE_KEY: string = "githubCommits";

/*
 * What the home page shows before the first fetch after a deploy, or while
 * GitHub cannot be reached. Both counts only grow, so a floor taken from the
 * repository stays true; raise it now and then so it does not go stale
 * (October 2026: 122 contributors, 52,979 commits).
 */
const DEFAULT_CONTRIBUTORS: number = 120;
const DEFAULT_COMMITS: number = 52000;

export const getGitHubContributorsCount: () => number = (): number => {
  if (
    !LocalCache.hasValue(GITHUB_STATS_NAMESPACE, GITHUB_CONTRIBUTORS_CACHE_KEY)
  ) {
    return DEFAULT_CONTRIBUTORS;
  }

  return (
    LocalCache.getNumber(
      GITHUB_STATS_NAMESPACE,
      GITHUB_CONTRIBUTORS_CACHE_KEY,
    ) || DEFAULT_CONTRIBUTORS
  );
};

export const getGitHubCommitsCount: () => number = (): number => {
  if (!LocalCache.hasValue(GITHUB_STATS_NAMESPACE, GITHUB_COMMITS_CACHE_KEY)) {
    return DEFAULT_COMMITS;
  }

  return (
    LocalCache.getNumber(GITHUB_STATS_NAMESPACE, GITHUB_COMMITS_CACHE_KEY) ||
    DEFAULT_COMMITS
  );
};

export const formatCount: (count: number) => string = (
  count: number,
): string => {
  if (count >= 1000) {
    /*
     * Round DOWN, like formatStarCount does. The suffix is "+", so the number
     * in front of it is a floor the real figure is at or above -- rounding up
     * turns 28,001 commits into the claim "29k+", which is a claim about work
     * that does not exist. These figures are rendered on the public home page.
     */
    const thousands: number = Math.floor(count / 1000);
    return `${thousands}k+`;
  }
  return `${count}+`;
};

/*
 * The contributors the about page shows: the list this job last read from
 * GitHub, kept between runs. The page reads it and asks GitHub nothing
 * (#12402). It is empty until a run has read one - after a deploy, or while
 * GitHub has refused every run since - and the page then links to GitHub's
 * own list instead.
 */
export const getGitHubContributors: () => Array<JSONObject> =
  (): Array<JSONObject> => {
    const kept: JSONValue = LocalCache.getJSON(
      GITHUB_STATS_NAMESPACE,
      GITHUB_CONTRIBUTOR_LIST_CACHE_KEY,
    );

    return Array.isArray(kept) ? (kept as Array<JSONObject>) : [];
  };

/*
 * Keeps what a walk read, and the home page's count with it, when it is
 * GitHub's whole list, or more than is kept: a walk GitHub refused keeps the
 * last list, and one it cut short never replaces a longer one.
 */
export const keepGitHubContributors: (walk: GitHubContributorsWalk) => void = (
  walk: GitHubContributorsWalk,
): void => {
  if (walk.contributors.length === 0) {
    return;
  }

  if (
    !walk.complete &&
    walk.contributors.length <= getGitHubContributors().length
  ) {
    return;
  }

  LocalCache.setJSON(
    GITHUB_STATS_NAMESPACE,
    GITHUB_CONTRIBUTOR_LIST_CACHE_KEY,
    walk.contributors,
  );
  LocalCache.setNumber(
    GITHUB_STATS_NAMESPACE,
    GITHUB_CONTRIBUTORS_CACHE_KEY,
    walk.contributors.length,
  );
};

let contributorsRefresh: Promise<void> | null = null;

/*
 * Reads GitHub's contributors and keeps them. One walk at a time: a run that
 * starts while another is still walking waits for it rather than asking
 * GitHub for the same pages again.
 */
export const refreshGitHubContributors: () => Promise<void> =
  (): Promise<void> => {
    if (!contributorsRefresh) {
      contributorsRefresh = (async (): Promise<void> => {
        try {
          keepGitHubContributors(await fetchGitHubContributors());
        } finally {
          contributorsRefresh = null;
        }
      })();
    }

    return contributorsRefresh;
  };

const fetchGitHubStats: () => Promise<void> = async (): Promise<void> => {
  try {
    /*
     * The contributors, for the about page, and their count, for the home
     * page: one walk of GitHub's pages for both. Never throws.
     */
    await refreshGitHubContributors();

    // Fetch commits count using pagination header
    const commitsResponse: HTTPResponse<Array<JSONObject>> | HTTPErrorResponse =
      await API.get<Array<JSONObject>>({
        url: URL.fromString(
          "https://api.github.com/repos/oneuptime/oneuptime/commits?sha=master&per_page=1&page=1",
        ),
        headers: {
          Accept: "application/vnd.github.v3+json",
          "User-Agent": "OneUptime-Home",
        },
      });

    if (!(commitsResponse instanceof HTTPErrorResponse)) {
      // The count is the last page's number (commitCountFromLinkHeader).
      const commitsCount: number | null = commitCountFromLinkHeader(
        commitsResponse.headers["link"],
      );

      if (commitsCount !== null) {
        LocalCache.setNumber(
          GITHUB_STATS_NAMESPACE,
          GITHUB_COMMITS_CACHE_KEY,
          commitsCount,
        );
        logger.debug(
          `FetchGitHubStats: Updated commits count to ${commitsCount}`,
          { service: "home", job: "FetchGitHubStats" },
        );
      }
    }
  } catch (error) {
    logger.error("FetchGitHubStats: Error fetching GitHub stats", {
      service: "home",
      job: "FetchGitHubStats",
    });
    logger.error(error, { service: "home", job: "FetchGitHubStats" });
  }
};

BasicCron({
  jobName: "Home:FetchGitHubStats",
  options: {
    schedule: IsDevelopment ? EVERY_FIVE_MINUTE : EVERY_HOUR,
    runOnStartup: true,
  },
  runFunction: async () => {
    logger.debug("FetchGitHubStats: Start", {
      service: "home",
      job: "FetchGitHubStats",
    });
    await fetchGitHubStats();
    logger.debug("FetchGitHubStats: End", {
      service: "home",
      job: "FetchGitHubStats",
    });
  },
});
