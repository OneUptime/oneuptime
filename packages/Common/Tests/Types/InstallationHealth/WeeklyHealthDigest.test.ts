import {
  isWeeklyHealthDigestOn,
  isWeeklyHealthDigestOnByDefault,
} from "../../../Types/InstallationHealth/WeeklyHealthDigest";
import { describe, expect, test } from "@jest/globals";

/*
 * Whether the weekly health digest is sent (#12801), as the Outage
 * Notifications card shows it: by the rule the Workers send it by
 * (health_record.rs in ou-workers, whose tests hold what the email says).
 */
describe("whether the digest is sent at all", () => {
  test("until a master admin chooses: on a self-hosted server, and not on OneUptime Cloud", () => {
    expect(isWeeklyHealthDigestOnByDefault(false)).toBe(true);
    expect(isWeeklyHealthDigestOnByDefault(true)).toBe(false);
    expect(isWeeklyHealthDigestOn(undefined, false)).toBe(true);
    expect(isWeeklyHealthDigestOn(null, false)).toBe(true);
    expect(isWeeklyHealthDigestOn(null, true)).toBe(false);
  });

  test("once a master admin chooses, as chosen", () => {
    expect(isWeeklyHealthDigestOn(false, false)).toBe(false);
    expect(isWeeklyHealthDigestOn(true, true)).toBe(true);
  });
});
