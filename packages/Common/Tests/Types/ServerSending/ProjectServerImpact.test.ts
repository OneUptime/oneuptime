import ProjectServerImpact, {
  NO_SERVER_IMPACT,
  PROJECT_SERVER_IMPACT_API_PATH,
} from "../../../Types/ServerSending/ProjectServerImpact";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT A PROJECT'S MEMBERS ARE TOLD WHILE THIS SERVER IS BEHIND (#12798).
 *
 * Their logs and traces stopped arriving and they debugged their own
 * collector; an incident fired and nobody was paged yet; monitors were
 * checked late. Only master admins were told. Now three answers - telemetry
 * delayed, notifications delayed, monitors checked late - each since when.
 * What the server says of each is Rust's (server_impact.rs, with its tests);
 * these are how a page reads it.
 */

describe("as a page reads it", () => {
  test("is at /project-server-impact", () => {
    expect(PROJECT_SERVER_IMPACT_API_PATH).toBe("/project-server-impact");
  });

  test("a time is an answer", () => {
    expect(
      ProjectServerImpact.parse({
        telemetryDelayed: { since: "2026-12-06T14:05:00Z" },
        notificationsDelayed: null,
        monitorsCheckedLate: { since: "2026-12-06T13:00:00.000Z" },
      }),
    ).toEqual({
      telemetryDelayed: { since: "2026-12-06T14:05:00.000Z" },
      notificationsDelayed: null,
      monitorsCheckedLate: { since: "2026-12-06T13:00:00.000Z" },
    });
  });

  test("anything else - an older server's 404, a failed read - is nothing to tell", () => {
    for (const value of [
      undefined,
      null,
      "error",
      [],
      { error: "Not found" },
      {
        telemetryDelayed: true,
        notificationsDelayed: { since: "yesterday-ish" },
        monitorsCheckedLate: { since: 5 },
      },
    ]) {
      expect(ProjectServerImpact.parse(value)).toEqual(NO_SERVER_IMPACT);
    }
  });
});
