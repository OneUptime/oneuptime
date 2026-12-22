import ServerSendingStatusUtil, {
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { describe, expect, test } from "@jest/globals";

/*
 * ONEUPTIME HEALTH'S COUNTS, BESIDE THE SENDING STATUS (#12790).
 *
 * GET /global-config/sending-status carries what the Workers' latest check
 * found: how many things to fix and to watch, and the first to fix. A page
 * reads it as the server sent it, and an answer from a server older than
 * it reads as it always did.
 */

const SENT: Record<string, unknown> = {
  channels: [],
  globalProbes: null,
  health: {
    fixCount: 2,
    warnCount: 1,
    worstTitle: "  Migrations ",
    checkedAt: "2026-12-05T10:00:00.000Z",
  },
};

describe("reading OneUptime Health's counts", () => {
  test("as sent, the title trimmed", () => {
    expect(ServerSendingStatusUtil.parseAnswer(SENT)?.health).toEqual({
      fixCount: 2,
      warnCount: 1,
      worstTitle: "Migrations",
      checkedAt: "2026-12-05T10:00:00.000Z",
    });
  });

  test("an older server's answer has none, and reads as it did", () => {
    expect(
      ServerSendingStatusUtil.parseAnswer({ channels: [], globalProbes: null }),
    ).toEqual({ channels: [], globalProbes: null });
  });

  test("counts that are not counts, or no time checked, are none", () => {
    expect(
      ServerSendingStatusUtil.parseHealth({
        fixCount: -3,
        warnCount: "many",
        worstTitle: 7,
        checkedAt: "2026-12-05T10:00:00.000Z",
      }),
    ).toEqual({
      fixCount: 0,
      warnCount: 0,
      worstTitle: null,
      checkedAt: "2026-12-05T10:00:00.000Z",
    });
    expect(
      ServerSendingStatusUtil.parseHealth({ fixCount: 1, checkedAt: "never" }),
    ).toBeNull();
    expect(ServerSendingStatusUtil.parseHealth(null)).toBeNull();
  });

  test("something to fix is only that: things to watch alone are not", () => {
    const answer: ServerSendingStatusAnswer =
      ServerSendingStatusUtil.parseAnswer(SENT)!;

    expect(ServerSendingStatusUtil.getHealthToFix(answer)?.fixCount).toBe(2);
    expect(
      ServerSendingStatusUtil.getHealthToFix({
        ...answer,
        health: { ...answer.health!, fixCount: 0 },
      }),
    ).toBeNull();
    expect(ServerSendingStatusUtil.getHealthToFix(null)).toBeNull();
  });
});
