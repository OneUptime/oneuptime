import { focusManager, type QueryClient } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  PUSH_REFRESH_WINDOW_MS,
  isRefreshedByPush,
  pushRefreshTarget,
  refreshForPush,
  resetPushRefreshWindows,
} from "./pushRefresh";

/*
 * A push about an incident, an alert, an episode or a security case is news
 * the badge and the lists have not had yet. It refreshes them at once, in the
 * push's project - and an outage's burst of pushes asks the server at most
 * twice per kind of record and project in each 10 seconds.
 */

type Target = NonNullable<ReturnType<typeof pushRefreshTarget>>;

function targetOf(data: Record<string, unknown>): Target {
  const target: ReturnType<typeof pushRefreshTarget> = pushRefreshTarget(data);
  expect(target).not.toBeNull();
  return target!;
}

describe("What a push refreshes", () => {
  test("an incident: its project's incident and incident episode lists and counts, and the responder's pages", () => {
    const target: Target = targetOf({
      type: "incident-created",
      entityType: "incident",
      entityId: "inc-1",
      projectId: "proj-1",
    });

    expect(
      isRefreshedByPush(["incidents", "unresolved-count", "proj-1"], target),
    ).toBe(true);
    expect(
      isRefreshedByPush(["incidents", "proj-1", "state:open"], target),
    ).toBe(true);
    expect(
      isRefreshedByPush(
        ["incident-episodes", "unresolved-count", "proj-1"],
        target,
      ),
    ).toBe(true);
    expect(
      isRefreshedByPush(["oncall", "my-pages", "proj-1", 25], target),
    ).toBe(true);

    // Another project's, another kind's, and what no push is about.
    expect(
      isRefreshedByPush(["incidents", "unresolved-count", "proj-2"], target),
    ).toBe(false);
    expect(
      isRefreshedByPush(["alerts", "unresolved-count", "proj-1"], target),
    ).toBe(false);
    expect(isRefreshedByPush(["oncall", "schedules", "proj-1"], target)).toBe(
      false,
    );
    expect(isRefreshedByPush(["monitors", "proj-1"], target)).toBe(false);
  });

  test("an incident episode refreshes what an incident does", () => {
    const target: Target = targetOf({
      entityType: "incident-episode",
      projectId: "proj-1",
    });

    expect(
      isRefreshedByPush(["incidents", "unresolved-count", "proj-1"], target),
    ).toBe(true);
    expect(isRefreshedByPush(["incident-episodes", "proj-1"], target)).toBe(
      true,
    );
  });

  test("an alert or alert episode: alerts and alert episodes, and the responder's pages", () => {
    for (const entityType of ["alert", "alert-episode"]) {
      const target: Target = targetOf({
        entityType: entityType,
        projectId: "proj-1",
      });

      expect(
        isRefreshedByPush(["alerts", "unresolved-count", "proj-1"], target),
      ).toBe(true);
      expect(isRefreshedByPush(["alert-episodes", "proj-1"], target)).toBe(
        true,
      );
      expect(
        isRefreshedByPush(["oncall", "my-pages", "proj-1", 25], target),
      ).toBe(true);
      expect(
        isRefreshedByPush(["incidents", "unresolved-count", "proj-1"], target),
      ).toBe(false);
    }
  });

  test("a security case: security cases and their open count, and no pages", () => {
    const target: Target = targetOf({
      entityType: "security-case",
      projectId: "proj-1",
    });

    expect(
      isRefreshedByPush(
        ["security-cases-open-count", "proj-1", "open-1"],
        target,
      ),
    ).toBe(true);
    expect(
      isRefreshedByPush(["security-cases", "proj-1", "open", "s1"], target),
    ).toBe(true);
    expect(
      isRefreshedByPush(["oncall", "my-pages", "proj-1", 25], target),
    ).toBe(false);
  });

  test("a push that names no project refreshes its kind in every project", () => {
    const target: Target = targetOf({ entityType: "incident" });

    expect(
      isRefreshedByPush(["incidents", "unresolved-count", "proj-1"], target),
    ).toBe(true);
    expect(
      isRefreshedByPush(["incidents", "unresolved-count", "proj-2"], target),
    ).toBe(true);
  });

  test("a push about something no list or badge shows refreshes nothing", () => {
    for (const data of [
      { entityType: "monitor", projectId: "proj-1" },
      { entityType: "scheduled-maintenance", projectId: "proj-1" },
      { entityType: "test-page", projectId: "proj-1" },
      { type: "generic" },
      {},
      null,
      "incident",
    ]) {
      expect(pushRefreshTarget(data)).toBeNull();
    }
  });
});

describe("Refreshing", () => {
  let invalidateQueries: jest.Mock;
  let client: QueryClient;

  beforeEach(() => {
    jest.useFakeTimers();
    resetPushRefreshWindows();
    invalidateQueries = jest.fn(async (): Promise<void> => {
      return undefined;
    });
    client = { invalidateQueries: invalidateQueries } as unknown as QueryClient;
  });

  afterEach(() => {
    resetPushRefreshWindows();
    focusManager.setFocused(undefined);
    jest.useRealTimers();
  });

  function incidentPush(projectId: string): Record<string, string> {
    return { entityType: "incident", entityId: "inc-1", projectId: projectId };
  }

  test("asks only the screens showing what changed, and lets a refresh on its way answer", () => {
    refreshForPush(client, incidentPush("proj-1"));

    expect(invalidateQueries).toHaveBeenCalledTimes(1);
    const [filters, options] = invalidateQueries.mock.calls[0] as [
      { refetchType: string; predicate: unknown },
      { cancelRefetch: boolean },
    ];
    expect(filters.refetchType).toBe("active");
    expect(typeof filters.predicate).toBe("function");
    expect(options.cancelRefetch).toBe(false);
  });

  test("a burst refreshes at once, then once more at the end of the 10 seconds", () => {
    refreshForPush(client, incidentPush("proj-1"));
    for (let push: number = 0; push < 4; push++) {
      jest.advanceTimersByTime(700);
      refreshForPush(client, incidentPush("proj-1"));
    }

    expect(invalidateQueries).toHaveBeenCalledTimes(1);

    jest.advanceTimersByTime(PUSH_REFRESH_WINDOW_MS);
    expect(invalidateQueries).toHaveBeenCalledTimes(2);

    jest.advanceTimersByTime(5 * PUSH_REFRESH_WINDOW_MS);
    expect(invalidateQueries).toHaveBeenCalledTimes(2);
  });

  test("a push after the 10 seconds refreshes at once again", () => {
    refreshForPush(client, incidentPush("proj-1"));
    jest.advanceTimersByTime(PUSH_REFRESH_WINDOW_MS);

    refreshForPush(client, incidentPush("proj-1"));

    expect(invalidateQueries).toHaveBeenCalledTimes(2);
  });

  test("each kind of record and each project has its own 10 seconds", () => {
    refreshForPush(client, incidentPush("proj-1"));
    refreshForPush(client, incidentPush("proj-2"));
    refreshForPush(client, { entityType: "alert", projectId: "proj-1" });

    expect(invalidateQueries).toHaveBeenCalledTimes(3);
  });

  test("away from the screen, nothing asks the server: what the push is about is marked out of date", () => {
    focusManager.setFocused(false);

    refreshForPush(client, incidentPush("proj-1"));

    const [filters] = invalidateQueries.mock.calls[0] as [
      { refetchType: string },
    ];
    expect(filters.refetchType).toBe("none");
  });

  test("a push about nothing a list or badge shows asks nothing", () => {
    refreshForPush(client, { entityType: "monitor", projectId: "proj-1" });

    expect(invalidateQueries).not.toHaveBeenCalled();
  });
});
