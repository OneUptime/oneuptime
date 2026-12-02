import {
  AwarenessEntry,
  AwarenessPerson,
  MAX_AWARENESS_CLIENTS_PER_UPDATE,
  readAwarenessUpdate,
  withAwarenessPerson,
  writeAwarenessLeft,
  writeAwarenessUpdate,
} from "../../../../Server/Utils/Realtime/PostmortemAwareness";
import { afterEach, describe, expect, test } from "@jest/globals";
import * as encoding from "lib0/encoding";
import * as awarenessProtocol from "y-protocols/awareness";
import * as Y from "yjs";

/*
 * WHO IS IN A POSTMORTEM, AND WHERE THEIR CURSOR IS (#12071), as the server
 * reads it.
 *
 * Every awareness update a page sends is read on the server before it goes
 * on: in y-protocols' own format, so what the editor's Awareness writes is
 * read, and what the server writes back is applied by it. These use real
 * y-protocols awarenesses - the ones the editor's CollaborationCaret
 * extension uses - on both sides.
 *
 *   - an update reads back as each client's id, clock and state, and is
 *     written back byte for byte;
 *   - anything that is not one - cut short, trailing bytes, a state that is
 *     no object, more clients than one page speaks for - reads as null;
 *   - the person on every state is the one signed in, whatever the page
 *     wrote, so nobody shows a cursor under somebody else's name;
 *   - a page that goes is said to have left: its clients with no state, at
 *     a clock past the last one, which every other page then drops.
 */

const ALICE: AwarenessPerson = {
  id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
  name: "Alice Example",
  color: "#2563eb",
};

// The awarenesses a test made: destroyed after it, which stops their timers.
let made: Array<awarenessProtocol.Awareness> = [];

const createAwareness: () => awarenessProtocol.Awareness =
  (): awarenessProtocol.Awareness => {
    const awareness: awarenessProtocol.Awareness =
      new awarenessProtocol.Awareness(new Y.Doc());
    made.push(awareness);
    return awareness;
  };

afterEach(() => {
  for (const awareness of made) {
    awareness.destroy();
  }

  made = [];
});

// The state a page's editor sets: who it says it is, and its selection.
const pageState: (name: string) => Record<string, unknown> = (
  name: string,
): Record<string, unknown> => {
  return {
    user: { id: "page-says-so", name: name, color: "#000000" },
    cursor: {
      anchor: { type: { client: 1, clock: 2 }, tname: null, item: null },
      head: { type: { client: 1, clock: 5 }, tname: null, item: null },
    },
  };
};

// An update written by hand, as anything on the wire could be.
const writeRaw: (
  count: number,
  entries: Array<{ clientId: number; clock: number; json: string }>,
  trailing?: Array<number>,
) => Uint8Array = (
  count: number,
  entries: Array<{ clientId: number; clock: number; json: string }>,
  trailing: Array<number> = [],
): Uint8Array => {
  const encoder: encoding.Encoder = encoding.createEncoder();
  encoding.writeVarUint(encoder, count);

  for (const entry of entries) {
    encoding.writeVarUint(encoder, entry.clientId);
    encoding.writeVarUint(encoder, entry.clock);
    encoding.writeVarString(encoder, entry.json);
  }

  for (const byte of trailing) {
    encoding.writeUint8(encoder, byte);
  }

  return encoding.toUint8Array(encoder);
};

describe("reading an awareness update", () => {
  test("reads what the editor's awareness writes: each client's id, clock and state", () => {
    const page: awarenessProtocol.Awareness = createAwareness();
    page.setLocalState(pageState("Alice"));

    const update: Uint8Array = awarenessProtocol.encodeAwarenessUpdate(page, [
      page.clientID,
    ]);

    expect(readAwarenessUpdate(update)).toEqual([
      {
        clientId: page.clientID,
        clock: page.meta.get(page.clientID)!.clock,
        state: pageState("Alice"),
      },
    ]);
  });

  test("writes it back byte for byte", () => {
    const page: awarenessProtocol.Awareness = createAwareness();
    page.setLocalState(pageState("Alice"));
    page.setLocalStateField("cursor", null);

    const update: Uint8Array = awarenessProtocol.encodeAwarenessUpdate(page, [
      page.clientID,
    ]);
    const entries: Array<AwarenessEntry> | null = readAwarenessUpdate(update);

    expect(entries).not.toBeNull();
    expect(Array.from(writeAwarenessUpdate(entries!))).toEqual(
      Array.from(update),
    );
  });

  test("reads every client an update speaks for, in order, a client that left with no state", () => {
    const first: awarenessProtocol.Awareness = createAwareness();
    const second: awarenessProtocol.Awareness = createAwareness();
    const room: awarenessProtocol.Awareness = createAwareness();

    first.setLocalState(pageState("First"));
    second.setLocalState(pageState("Second"));

    // The room hears both pages, then the second goes.
    awarenessProtocol.applyAwarenessUpdate(
      room,
      awarenessProtocol.encodeAwarenessUpdate(first, [first.clientID]),
      "remote",
    );
    awarenessProtocol.applyAwarenessUpdate(
      room,
      awarenessProtocol.encodeAwarenessUpdate(second, [second.clientID]),
      "remote",
    );
    awarenessProtocol.removeAwarenessStates(second, [second.clientID], "local");
    awarenessProtocol.applyAwarenessUpdate(
      room,
      awarenessProtocol.encodeAwarenessUpdate(second, [second.clientID]),
      "remote",
    );

    const update: Uint8Array = awarenessProtocol.encodeAwarenessUpdate(room, [
      first.clientID,
      second.clientID,
    ]);

    expect(readAwarenessUpdate(update)).toEqual([
      { clientId: first.clientID, clock: 1, state: pageState("First") },
      { clientId: second.clientID, clock: 2, state: null },
    ]);
  });

  test("an update for no client reads as none", () => {
    expect(readAwarenessUpdate(writeRaw(0, []))).toEqual([]);
  });

  test("an empty state is a state", () => {
    expect(
      readAwarenessUpdate(writeRaw(1, [{ clientId: 7, clock: 0, json: "{}" }])),
    ).toEqual([{ clientId: 7, clock: 0, state: {} }]);
  });

  test("anything cut short reads as null", () => {
    const page: awarenessProtocol.Awareness = createAwareness();
    page.setLocalState(pageState("Alice"));
    const update: Uint8Array = awarenessProtocol.encodeAwarenessUpdate(page, [
      page.clientID,
    ]);

    expect(readAwarenessUpdate(new Uint8Array([]))).toBeNull();

    for (let length: number = 1; length < update.byteLength; length++) {
      expect(readAwarenessUpdate(update.slice(0, length))).toBeNull();
    }
  });

  test("bytes after the last client read as null", () => {
    expect(
      readAwarenessUpdate(
        writeRaw(1, [{ clientId: 7, clock: 1, json: "{}" }], [0]),
      ),
    ).toBeNull();
  });

  test("an update that says it has more clients than it holds reads as null", () => {
    expect(
      readAwarenessUpdate(writeRaw(2, [{ clientId: 7, clock: 1, json: "{}" }])),
    ).toBeNull();
  });

  test("a state that is not an object - a list, a number, text, true - reads as null", () => {
    for (const json of ["[]", "[1,2]", "1", '"Alice"', "true", "false"]) {
      expect(
        readAwarenessUpdate(writeRaw(1, [{ clientId: 7, clock: 1, json }])),
      ).toBeNull();
    }
  });

  test("a state that is not JSON reads as null", () => {
    for (const json of ["", "{", "{user:1}", "undefined", "NaN"]) {
      expect(
        readAwarenessUpdate(writeRaw(1, [{ clientId: 7, clock: 1, json }])),
      ).toBeNull();
    }
  });

  test("a Yjs document update is no awareness update", () => {
    const document: Y.Doc = new Y.Doc();
    document.getText("t").insert(0, "Root cause: the disk filled up.");

    expect(readAwarenessUpdate(Y.encodeStateAsUpdate(document))).toBeNull();
  });

  test("one update speaks for 16 clients at most", () => {
    expect(MAX_AWARENESS_CLIENTS_PER_UPDATE).toBe(16);

    const clients: (
      count: number,
    ) => Array<{ clientId: number; clock: number; json: string }> = (
      count: number,
    ): Array<{ clientId: number; clock: number; json: string }> => {
      const entries: Array<{ clientId: number; clock: number; json: string }> =
        [];

      for (let index: number = 0; index < count; index++) {
        entries.push({ clientId: index + 1, clock: 1, json: "{}" });
      }

      return entries;
    };

    expect(readAwarenessUpdate(writeRaw(16, clients(16)))).toHaveLength(16);
    expect(readAwarenessUpdate(writeRaw(17, clients(17)))).toBeNull();
  });

  test("a count far past the cap is refused before anything else is read", () => {
    expect(readAwarenessUpdate(writeRaw(2 ** 31, []))).toBeNull();
  });
});

describe("the person on every state", () => {
  test("is the one signed in on the page, whatever the page wrote", () => {
    const entries: Array<AwarenessEntry> = [
      {
        clientId: 7,
        clock: 3,
        state: {
          user: {
            id: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
            name: "The CTO",
            color: "#ff0000",
          },
          cursor: { anchor: 1, head: 4 },
        },
      },
    ];

    expect(withAwarenessPerson(entries, ALICE)).toEqual([
      {
        clientId: 7,
        clock: 3,
        state: {
          user: {
            id: ALICE.id,
            name: ALICE.name,
            color: ALICE.color,
          },
          cursor: { anchor: 1, head: 4 },
        },
      },
    ]);
  });

  test("is replaced whole: nothing else the page claimed about the person stays", () => {
    const [entry] = withAwarenessPerson(
      [
        {
          clientId: 7,
          clock: 1,
          state: {
            user: {
              name: "Alice",
              isProjectOwner: true,
              avatar: "https://example.com/evil.png",
            },
          },
        },
      ],
      ALICE,
    );

    expect(entry!.state!["user"]).toEqual({
      id: ALICE.id,
      name: ALICE.name,
      color: ALICE.color,
    });
  });

  test("is added to a state that named nobody", () => {
    const [entry] = withAwarenessPerson(
      [{ clientId: 7, clock: 1, state: { cursor: null } }],
      ALICE,
    );

    expect(entry!.state).toEqual({
      cursor: null,
      user: { id: ALICE.id, name: ALICE.name, color: ALICE.color },
    });
  });

  test("a client that left stays left: no person is put on it", () => {
    const left: AwarenessEntry = { clientId: 7, clock: 4, state: null };

    expect(withAwarenessPerson([left], ALICE)).toEqual([left]);
  });

  test("what the page sent is not changed: the person goes on a copy", () => {
    const state: Record<string, unknown> = pageState("Mallory");
    const entries: Array<AwarenessEntry> = [
      { clientId: 7, clock: 1, state: state },
    ];

    withAwarenessPerson(entries, ALICE);

    expect(entries[0]!.state).toBe(state);
    expect(state).toEqual(pageState("Mallory"));
  });

  test("another page's awareness shows the person the server set, not the one the page claimed", () => {
    const mallory: awarenessProtocol.Awareness = createAwareness();
    const other: awarenessProtocol.Awareness = createAwareness();
    mallory.setLocalState(pageState("Alice, honestly"));

    const sent: Array<AwarenessEntry> | null = readAwarenessUpdate(
      awarenessProtocol.encodeAwarenessUpdate(mallory, [mallory.clientID]),
    );
    const malloryPerson: AwarenessPerson = {
      id: "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
      name: "Mallory",
      color: "#16a34a",
    };

    awarenessProtocol.applyAwarenessUpdate(
      other,
      writeAwarenessUpdate(withAwarenessPerson(sent!, malloryPerson)),
      "server",
    );

    expect(other.getStates().get(mallory.clientID)).toEqual({
      ...pageState("ignored"),
      user: malloryPerson,
    });
  });
});

describe("a page that goes", () => {
  test("is said to have left: its clients with no state, one clock past the last", () => {
    expect(
      readAwarenessUpdate(
        writeAwarenessLeft([
          { clientId: 7, clock: 3 },
          { clientId: 9, clock: 0 },
        ]),
      ),
    ).toEqual([
      { clientId: 7, clock: 4, state: null },
      { clientId: 9, clock: 1, state: null },
    ]);
  });

  test("with no clients, says nothing about anyone", () => {
    expect(readAwarenessUpdate(writeAwarenessLeft([]))).toEqual([]);
  });

  test("every other page drops its cursor", () => {
    const leaving: awarenessProtocol.Awareness = createAwareness();
    const staying: awarenessProtocol.Awareness = createAwareness();
    leaving.setLocalState(pageState("Leaving"));
    leaving.setLocalStateField("cursor", { anchor: 3, head: 3 });

    awarenessProtocol.applyAwarenessUpdate(
      staying,
      awarenessProtocol.encodeAwarenessUpdate(leaving, [leaving.clientID]),
      "server",
    );
    expect(staying.getStates().has(leaving.clientID)).toBe(true);

    const removed: Array<number> = [];
    staying.on(
      "change",
      (changes: { removed: Array<number> }, _origin: unknown): void => {
        removed.push(...changes.removed);
      },
    );

    awarenessProtocol.applyAwarenessUpdate(
      staying,
      writeAwarenessLeft([
        {
          clientId: leaving.clientID,
          clock: leaving.meta.get(leaving.clientID)!.clock,
        },
      ]),
      "server",
    );

    expect(staying.getStates().has(leaving.clientID)).toBe(false);
    expect(removed).toEqual([leaving.clientID]);
  });

  test("its last cursor, arriving late, does not bring it back", () => {
    const leaving: awarenessProtocol.Awareness = createAwareness();
    const staying: awarenessProtocol.Awareness = createAwareness();
    leaving.setLocalState(pageState("Leaving"));

    const lastCursor: Uint8Array = awarenessProtocol.encodeAwarenessUpdate(
      leaving,
      [leaving.clientID],
    );

    awarenessProtocol.applyAwarenessUpdate(staying, lastCursor, "server");
    awarenessProtocol.applyAwarenessUpdate(
      staying,
      writeAwarenessLeft([
        {
          clientId: leaving.clientID,
          clock: leaving.meta.get(leaving.clientID)!.clock,
        },
      ]),
      "server",
    );

    // The same cursor again, as a slow server or a retry might send it.
    awarenessProtocol.applyAwarenessUpdate(staying, lastCursor, "server");

    expect(staying.getStates().has(leaving.clientID)).toBe(false);
  });

  test("a page that is still here is not taken away by someone saying it left", () => {
    const page: awarenessProtocol.Awareness = createAwareness();
    page.setLocalState(pageState("Still here"));

    awarenessProtocol.applyAwarenessUpdate(
      page,
      writeAwarenessLeft([
        { clientId: page.clientID, clock: page.meta.get(page.clientID)!.clock },
      ]),
      "server",
    );

    // y-protocols keeps a page's own state, and says so with a newer clock.
    expect(page.getLocalState()).toEqual(pageState("Still here"));
  });
});
