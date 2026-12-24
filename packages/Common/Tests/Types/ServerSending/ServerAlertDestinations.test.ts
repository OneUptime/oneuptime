import ServerAlertDestinationsUtil, {
  ServerAlertDestinationKind,
} from "../../../Types/ServerSending/ServerAlertDestinations";
import { describe, expect, test } from "@jest/globals";

/*
 * THE ALERT DESTINATIONS THE CARD LISTS ARE READ STRICTLY (#12789).
 *
 * What a master admin sends is checked, kept and shown by the server, whose
 * tests stand beside it (server_alert_card.rs, server_alert_destinations).
 */

describe("the destinations the card lists", () => {
  test("are those it has a kind and a name for", () => {
    const row: Record<string, unknown> = {
      id: "webhook",
      kind: ServerAlertDestinationKind.Webhook,
      name: "Ops webhook",
      target: "https://hooks.example.com/•••",
      addedAt: "2026-12-05T10:00:00.000Z",
    };

    expect(
      ServerAlertDestinationsUtil.parseRows({
        destinations: [
          row,
          { ...row, id: 1 },
          { ...row, kind: "fax" },
          { ...row, name: null },
          null,
          "webhook",
          // Where it goes and since when are not known: it is listed all the same.
          { id: "slack", kind: "slack", name: "Chat", target: 5 },
        ],
      }),
    ).toEqual([
      row,
      { id: "slack", kind: "slack", name: "Chat", target: "", addedAt: null },
    ]);
  });

  test.each([null, undefined, "rows", [], { destinations: {} }])(
    "%p lists none",
    (value: unknown) => {
      expect(ServerAlertDestinationsUtil.parseRows(value)).toEqual([]);
    },
  );
});

describe("a destination's test", () => {
  test.each([
    [{ took: true, said: null }, true, null],
    [
      { took: true, said: "The on-call policy was not found." },
      true,
      "The on-call policy was not found.",
    ],
    [
      { took: "yes", said: "The receiver answered 404." },
      false,
      "The receiver answered 404.",
    ],
    [{ took: false, said: "" }, false, null],
    [{}, false, null],
    [null, false, null],
  ])("%p", (value: unknown, took: boolean, said: string | null) => {
    expect(ServerAlertDestinationsUtil.parseTestResult(value)).toEqual({
      took: took,
      said: said,
    });
  });
});
