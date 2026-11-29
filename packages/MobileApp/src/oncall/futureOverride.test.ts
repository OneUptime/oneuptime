import {
  adjustScheduledDate,
  buildOverrideRequest,
  createDefaultScheduledWindow,
  type BuildOverrideResult,
  type OverrideWindow,
} from "./overrideDraft";

describe("future on-call override scheduling helpers", () => {
  test("createDefaultScheduledWindow rounds to a clean 30-minute boundary at least 1h in the future with zero seconds", () => {
    const now: number = Date.parse("2026-10-12T14:17:43.250Z");
    const window: OverrideWindow = createDefaultScheduledWindow(now);

    expect(window.startsAt.getTime()).toBeGreaterThanOrEqual(
      now + 60 * 60 * 1000,
    );
    expect(window.startsAt.getUTCSeconds()).toBe(0);
    expect(window.startsAt.getUTCMilliseconds()).toBe(0);
    expect(window.startsAt.getUTCMinutes() % 30).toBe(0);
    expect(window.endsAt.getTime() - window.startsAt.getTime()).toBe(
      4 * 60 * 60 * 1000,
    );
  });

  test("adjustScheduledDate moves dates by days, hours, and 30m increments with zero seconds", () => {
    const base: Date = new Date("2026-10-12T16:00:25.500Z");
    const plusDay: Date = adjustScheduledDate(base, 24 * 60);
    const minus30m: Date = adjustScheduledDate(base, -30);

    expect(plusDay.toISOString()).toBe("2026-10-13T16:00:00.000Z");
    expect(minus30m.toISOString()).toBe("2026-10-12T15:30:00.000Z");
  });

  test("buildOverrideRequest honors a future scheduled window verbatim", () => {
    const now: number = Date.parse("2026-10-12T10:00:00.000Z");
    const startsAt: Date = new Date("2026-10-15T09:00:00.000Z");
    const endsAt: Date = new Date("2026-10-15T17:00:00.000Z");

    const result: BuildOverrideResult = buildOverrideRequest(
      {
        direction: "cover-me",
        projectId: "proj-1",
        counterpartUserId: "user-2",
        durationHours: 4,
        window: { startsAt, endsAt },
      },
      "user-1",
      now,
    );

    expect(result.ok).toBe(true);
    if (result.ok) {
      expect(result.input.startsAt.toISOString()).toBe(
        "2026-10-15T09:00:00.000Z",
      );
      expect(result.input.endsAt.toISOString()).toBe(
        "2026-10-15T17:00:00.000Z",
      );
      expect(result.input.overrideUserId).toBe("user-1");
      expect(result.input.routeAlertsToUserId).toBe("user-2");
    }
  });
});
