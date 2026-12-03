import { describe, expect, test } from "@jest/globals";
import { WatchlistReaderKind } from "../../../Types/SecurityEvent/SecurityWatchlistFilter";
import {
  SECURITY_WATCHLIST_READERS_PATH,
  SecurityWatchlistReadersByKey,
  addSecurityWatchlistReader,
  readSecurityWatchlistReadersAnswer,
  toSecurityWatchlistReadersAnswerJSON,
} from "../../../Types/SecurityEvent/SecurityWatchlistReaders";

/*
 * WHAT READS EACH WATCHLIST, AS THE SERVER ANSWERS IT (#12433).
 *
 * POST /security-watchlist/readers answers each list's readers by its name
 * key; the Watchlists pages read the answer back into what they used to
 * build in the browser. What is not a reader is left out.
 */

const RULE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
const MONITOR_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb1";
const HUNT_ID: string = "cccccccc-cccc-4ccc-8ccc-ccccccccccc1";

function readers(): SecurityWatchlistReadersByKey {
  const readersByKey: SecurityWatchlistReadersByKey = new Map();

  addSecurityWatchlistReader(readersByKey, "VIP_Users", {
    kind: WatchlistReaderKind.DetectionRule,
    id: RULE_ID,
    name: "VIP sign-in",
  });
  addSecurityWatchlistReader(readersByKey, " vip_users ", {
    kind: WatchlistReaderKind.Monitor,
    id: MONITOR_ID,
    name: "VIP failures",
  });
  addSecurityWatchlistReader(readersByKey, "admin_addresses", {
    kind: WatchlistReaderKind.Hunt,
    id: HUNT_ID,
    name: "Weekly admin review",
  });

  return readersByKey;
}

describe("what reads each watchlist, as the server answers it", () => {
  test("is asked under the watchlists' path", () => {
    expect(SECURITY_WATCHLIST_READERS_PATH).toBe("/readers");
  });

  test("a reader is kept under its list's name key, whatever case or spaces name it", () => {
    expect(Array.from(readers().keys())).toEqual([
      "vip_users",
      "admin_addresses",
    ]);
    expect(readers().get("vip_users")).toEqual([
      {
        kind: WatchlistReaderKind.DetectionRule,
        id: RULE_ID,
        name: "VIP sign-in",
      },
      {
        kind: WatchlistReaderKind.Monitor,
        id: MONITOR_ID,
        name: "VIP failures",
      },
    ]);
  });

  test("the answer reads back as it was written, through JSON", () => {
    const answer: unknown = JSON.parse(
      JSON.stringify(toSecurityWatchlistReadersAnswerJSON(readers())),
    );

    expect(answer).toEqual({
      lists: [
        {
          key: "vip_users",
          readers: [
            { kind: "Detection Rule", id: RULE_ID, name: "VIP sign-in" },
            { kind: "Monitor", id: MONITOR_ID, name: "VIP failures" },
          ],
        },
        {
          key: "admin_addresses",
          readers: [{ kind: "Hunt", id: HUNT_ID, name: "Weekly admin review" }],
        },
      ],
    });
    expect(readSecurityWatchlistReadersAnswer(answer)).toEqual(readers());
  });

  test("an answer with nothing in it reads as no readers", () => {
    expect(toSecurityWatchlistReadersAnswerJSON(new Map())).toEqual({
      lists: [],
    });
    expect(readSecurityWatchlistReadersAnswer({ lists: [] }).size).toBe(0);
  });

  test.each([
    ["nothing", undefined],
    ["a list", []],
    ["text", "lists"],
    ["no lists", {}],
    ["lists that are not a list", { lists: { key: "vip_users" } }],
  ])("%s reads as no readers", (_what: string, data: unknown) => {
    expect(readSecurityWatchlistReadersAnswer(data).size).toBe(0);
  });

  test("what is not a reader is left out, and the rest kept", () => {
    const read: SecurityWatchlistReadersByKey =
      readSecurityWatchlistReadersAnswer({
        lists: [
          null,
          "vip_users",
          { readers: [] },
          { key: "", readers: [{ kind: "Hunt", id: HUNT_ID, name: "x" }] },
          { key: "no_readers" },
          {
            key: "vip_users",
            readers: [
              null,
              [],
              { kind: "Dashboard", id: RULE_ID, name: "Not a reader's kind" },
              { kind: "Monitor", name: "No id" },
              { kind: "Monitor", id: "", name: "An empty id" },
              { kind: "Monitor", id: MONITOR_ID },
              { kind: "Hunt", id: HUNT_ID, name: "Weekly admin review" },
            ],
          },
        ],
      });

    expect(Array.from(read.entries())).toEqual([
      [
        "vip_users",
        [
          { kind: WatchlistReaderKind.Monitor, id: MONITOR_ID, name: "" },
          {
            kind: WatchlistReaderKind.Hunt,
            id: HUNT_ID,
            name: "Weekly admin review",
          },
        ],
      ],
    ]);
  });
});
