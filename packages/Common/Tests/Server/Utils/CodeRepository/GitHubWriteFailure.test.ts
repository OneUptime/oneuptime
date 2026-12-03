import GitHubWriteFailure, {
  GitHubWriteFailureVerdict,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHubWriteFailure";
import { GitHubInstallationNotFoundError } from "../../../../Server/Utils/CodeRepository/GitHub/GitHub";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT A WRITE GITHUB DID NOT TAKE MEANS FOR WRITING IT AGAIN (#12613).
 *
 * AIAgent:ReportGitHubRunOutcomes left every run whose answer GitHub refused
 * unmarked, so a GitHub outage could recover - and so a deleted thread, an
 * archived repository or an App without Issues: Read and write was tried
 * every minute for a day: 1,440 failed writes a run, each one spending the
 * installation's rate limit. GitHubWriteFailure tells the two apart: what
 * GitHub refuses every time is marked and left, what may pass is tried
 * again later, and a rate limit's reset is waited for.
 */

const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

function answer(
  status: number,
  message: string,
  headers: Record<string, string> = {},
): HTTPErrorResponse {
  return new HTTPErrorResponse(status, { message }, headers);
}

function judge(error: unknown): GitHubWriteFailureVerdict {
  return GitHubWriteFailure.judge(error, NOW);
}

describe("GitHubWriteFailure.judge", () => {
  describe("a refusal for good", () => {
    test.each([
      // The issue or pull request deleted, or the repository gone or out of reach.
      [404, "Not Found"],
      // Deleted, or the repository's issues turned off.
      [410, "Issues are disabled for this repo"],
      [403, "Repository was archived so is read-only."],
      [403, "Unable to create comment because issue is locked."],
      [403, "Resource not accessible by integration"],
      // The App never granted Issues: Read and write, at the installation token.
      [422, "The permissions requested are not granted to this installation."],
    ])("%d %s", (status: number, message: string) => {
      const verdict: GitHubWriteFailureVerdict = judge(answer(status, message));

      expect(verdict.isPermanent).toBe(true);
      expect(verdict.reason).toBe(`GitHub answered ${status}: ${message}`);
      expect(verdict.retryNotBefore).toBeUndefined();
    });

    test("an installation uninstalled from GitHub", () => {
      const verdict: GitHubWriteFailureVerdict = judge(
        new GitHubInstallationNotFoundError(),
      );

      expect(verdict.isPermanent).toBe(true);
      expect(verdict.reason).toBe(
        "the GitHub App installation was uninstalled from GitHub",
      );
    });
  });

  describe("a failure that may pass", () => {
    test.each([
      [500, "Server Error"],
      [502, "Bad Gateway"],
      [503, "Service Unavailable"],
      // An installation token that expired between the read and the write.
      [401, "Bad credentials"],
      // GitHub answers 422 too when an endpoint has been spammed.
      [422, "Validation Failed"],
      // A 403 that says nothing lasting.
      [403, "Forbidden"],
    ])("%d %s", (status: number, message: string) => {
      const verdict: GitHubWriteFailureVerdict = judge(answer(status, message));

      expect(verdict.isPermanent).toBe(false);
      expect(verdict.reason).toBe(`GitHub answered ${status}: ${message}`);
    });

    test("a request that never got an answer", () => {
      const verdict: GitHubWriteFailureVerdict = judge(
        new Error("connect ETIMEDOUT 140.82.112.5:443"),
      );

      expect(verdict.isPermanent).toBe(false);
      expect(verdict.reason).toBe("connect ETIMEDOUT 140.82.112.5:443");
      expect(verdict.retryNotBefore).toBeUndefined();
    });

    test("an answer with no words names its status", () => {
      const verdict: GitHubWriteFailureVerdict = judge(
        new HTTPErrorResponse(502, {}, {}),
      );

      expect(verdict.reason).toBe("GitHub answered 502");
    });
  });

  describe("a rate limit", () => {
    test("the primary limit, used up: tried again at the window's reset", () => {
      const reset: number = Math.floor(NOW.getTime() / 1000) + 25 * 60;
      const verdict: GitHubWriteFailureVerdict = judge(
        answer(403, "API rate limit exceeded for installation ID 4242.", {
          "x-ratelimit-remaining": "0",
          "x-ratelimit-reset": String(reset),
        }),
      );

      expect(verdict.isPermanent).toBe(false);
      expect(verdict.retryNotBefore?.toISOString()).toBe(
        "2026-12-03T12:25:00.000Z",
      );
    });

    test("a secondary limit's Retry-After, in seconds", () => {
      const verdict: GitHubWriteFailureVerdict = judge(
        answer(403, "You have exceeded a secondary rate limit.", {
          "Retry-After": "90",
        }),
      );

      expect(verdict.isPermanent).toBe(false);
      expect(verdict.retryNotBefore?.toISOString()).toBe(
        "2026-12-03T12:01:30.000Z",
      );
    });

    test("a 403 that says rate limit, with no header, is still not for good", () => {
      const verdict: GitHubWriteFailureVerdict = judge(
        answer(403, "You have exceeded a secondary rate limit."),
      );

      expect(verdict.isPermanent).toBe(false);
      expect(verdict.retryNotBefore).toBeUndefined();
    });

    test("a rate limit wins over words that would otherwise last", () => {
      // An archived repository's write, refused first for the rate limit.
      const verdict: GitHubWriteFailureVerdict = judge(
        answer(403, "Repository was archived so is read-only.", {
          "retry-after": "30",
        }),
      );

      expect(verdict.isPermanent).toBe(false);
    });

    test("429, with a Retry-After as an HTTP date", () => {
      const verdict: GitHubWriteFailureVerdict = judge(
        answer(429, "Too Many Requests", {
          "retry-after": "Thu, 03 Dec 2026 12:10:00 GMT",
        }),
      );

      expect(verdict.isPermanent).toBe(false);
      expect(verdict.retryNotBefore?.toISOString()).toBe(
        "2026-12-03T12:10:00.000Z",
      );
    });
  });

  describe("readRetryNotBefore", () => {
    test("is never more than an hour ahead", () => {
      expect(
        GitHubWriteFailure.readRetryNotBefore(
          { "retry-after": String(6 * 60 * 60) },
          NOW,
        )?.toISOString(),
      ).toBe("2026-12-03T13:00:00.000Z");
    });

    test("is nothing for a time already past, or a header that says no time", () => {
      expect(
        GitHubWriteFailure.readRetryNotBefore(
          {
            "x-ratelimit-remaining": "0",
            "x-ratelimit-reset": String(Math.floor(NOW.getTime() / 1000) - 5),
          },
          NOW,
        ),
      ).toBeUndefined();
      expect(
        GitHubWriteFailure.readRetryNotBefore({ "retry-after": "soon" }, NOW),
      ).toBeUndefined();
      expect(GitHubWriteFailure.readRetryNotBefore(undefined, NOW)).toBe(
        undefined,
      );
    });

    test("a window with requests left is no wait, whatever its reset", () => {
      expect(
        GitHubWriteFailure.readRetryNotBefore(
          {
            "x-ratelimit-remaining": "4999",
            "x-ratelimit-reset": String(Math.floor(NOW.getTime() / 1000) + 60),
          },
          NOW,
        ),
      ).toBeUndefined();
    });
  });
});
