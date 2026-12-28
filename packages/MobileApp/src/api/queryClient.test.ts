import { describe, expect, test } from "@jest/globals";
import { onlineManager, type Query } from "@tanstack/react-query";
import { queryClient, shouldDehydratePersistedQuery } from "./queryClient";

function fakeQuery(
  queryKey: readonly unknown[],
  status: "success" | "pending" | "error" = "success",
): Query {
  return {
    queryKey,
    state: { status },
  } as unknown as Query;
}

describe("shouldDehydratePersistedQuery", () => {
  test("persists ordinary successful operational queries", () => {
    expect(
      shouldDehydratePersistedQuery(fakeQuery(["incidents", "all-projects"])),
    ).toBe(true);
    expect(
      shouldDehydratePersistedQuery(fakeQuery(["incident", "proj-1", "inc-1"])),
    ).toBe(true);
  });

  test("never persists pending or errored queries", () => {
    expect(
      shouldDehydratePersistedQuery(
        fakeQuery(["incidents", "all-projects"], "pending"),
      ),
    ).toBe(false);
    expect(
      shouldDehydratePersistedQuery(
        fakeQuery(["incidents", "all-projects"], "error"),
      ),
    ).toBe(false);
  });

  test("excludes personal calendar feed bearer URLs", () => {
    expect(
      shouldDehydratePersistedQuery(
        fakeQuery(["oncall", "calendar-feed", "proj-1", "user-1"]),
      ),
    ).toBe(false);
  });

  test("excludes override-team-people because its Map/Set payload cannot survive JSON serialization", () => {
    expect(
      shouldDehydratePersistedQuery(
        fakeQuery(["override-team-people", "proj-1", "team-1"]),
      ),
    ).toBe(false);
  });
});

/*
 * react-query now hears when the app leaves the screen and when the phone
 * loses its network (api/queryManagers). The shared client keeps every query
 * doing what it did before: only the queries that ask - the badge - wait for
 * the network or refetch on a return.
 */
describe("The shared client's defaults", () => {
  test("ask the server whatever NetInfo says, and refetch on neither a return nor a reconnect", () => {
    const defaults: ReturnType<typeof queryClient.getDefaultOptions> =
      queryClient.getDefaultOptions();

    expect(defaults.queries?.networkMode).toBe("always");
    expect(defaults.queries?.refetchOnWindowFocus).toBe(false);
    expect(defaults.queries?.refetchOnReconnect).toBe(false);
    expect(defaults.mutations?.networkMode).toBe("always");
  });

  test("offline, a screen's query still asks and fails, so the screen shows its error rather than an empty list", async () => {
    const queryFn: jest.Mock = jest.fn(async (): Promise<never> => {
      throw new Error("Network Error");
    });

    onlineManager.setOnline(false);

    try {
      const settled: string = await Promise.race([
        queryClient
          .fetchQuery({
            queryKey: ["offline-default-probe"],
            queryFn: queryFn,
            retry: false,
          })
          .then(
            (): string => {
              return "answered";
            },
            (): string => {
              return "failed";
            },
          ),
        new Promise<string>((resolve: (value: string) => void) => {
          setTimeout((): void => {
            resolve("waiting for the network");
          }, 200);
        }),
      ]);

      expect(settled).toBe("failed");
      expect(queryFn).toHaveBeenCalledTimes(1);
    } finally {
      onlineManager.setOnline(true);
      queryClient.clear();
    }
  });
});
