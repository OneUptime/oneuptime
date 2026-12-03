import { describe, expect, test } from "@jest/globals";
import type { Query } from "@tanstack/react-query";
import { shouldDehydratePersistedQuery } from "./queryClient";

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
