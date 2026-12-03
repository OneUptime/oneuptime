import {
  getBase64DecodedLength,
  MAX_POSTMORTEM_DOCUMENT_AWARENESS_BYTES,
  MAX_POSTMORTEM_DOCUMENT_BYTES,
  MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES,
  parsePostmortemDocumentAwarenessRequest,
  parsePostmortemDocumentEvent,
  parsePostmortemDocumentJoinRequest,
  parsePostmortemDocumentLeaveRequest,
  parsePostmortemDocumentUpdateRequest,
  PostmortemDocumentAwarenessRequest,
  PostmortemDocumentEvent,
  PostmortemDocumentEventKind,
  PostmortemDocumentJoinRequest,
  PostmortemDocumentLeaveRequest,
  PostmortemDocumentRefusal,
  PostmortemDocumentUpdateRequest,
} from "../../../Types/Realtime/PostmortemDocumentMessages";
import { describe, expect, test } from "@jest/globals";
import * as Y from "yjs";

/*
 * WHAT A PAGE AND THE SERVER SAY ABOUT A POSTMORTEM WRITTEN TOGETHER
 * (#12071), read before anything is done with it.
 *
 *   - a join names a project and an incident by id (read in lower case, so
 *     the room is named alike everywhere) and carries the page's state
 *     vector as base64, empty the first time;
 *   - an edit, a cursor and a leave name the same, an edit and a cursor
 *     carrying base64 no larger than they may be, decoded;
 *   - an event a page hears is an Update or an Awareness, its update base64.
 *
 * Anything else is no message: null, so the server refuses it as an
 * InvalidRequest and the page ignores it.
 */

const TENANT_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const INCIDENT_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

// Base64 of `bytes` zero bytes, as a page's Buffer or btoa writes it.
const base64OfLength: (bytes: number) => string = (bytes: number): string => {
  return Buffer.alloc(bytes).toString("base64");
};

// A real Yjs update and state vector, as the editor sends them.
const realUpdate: () => { update: string; stateVector: string } = (): {
  update: string;
  stateVector: string;
} => {
  const document: Y.Doc = new Y.Doc();
  document.getText("t").insert(0, "The disk filled up at 09:12 UTC.");

  return {
    update: Buffer.from(Y.encodeStateAsUpdate(document)).toString("base64"),
    stateVector: Buffer.from(Y.encodeStateVector(document)).toString("base64"),
  };
};

// Things that are not a message at all.
const NOT_OBJECTS: Array<unknown> = [
  null,
  undefined,
  "",
  "JoinPostmortemDocument",
  42,
  true,
];

// Ids a page might send that are no ids.
const NOT_IDS: Array<unknown> = [
  undefined,
  null,
  "",
  "not-an-id",
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa",
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaaa",
  "zzzzzzzz-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
  ` ${TENANT_ID}`,
  12345,
  { _id: TENANT_ID },
  [TENANT_ID],
];

// Text that is not base64 as the state is sent (standard alphabet, padded).
const NOT_BASE64: Array<unknown> = [
  undefined,
  null,
  42,
  true,
  { update: "AAAA" },
  ["AAAA"],
  "A",
  "AA",
  "AAA",
  "AAAAA",
  "AA=A",
  "A===",
  "=AAA",
  "AAA$",
  "AA-_",
  "AA AA AA",
  "AAAA\nAAAA",
  "AAAA====",
];

describe("the size of base64, without decoding it", () => {
  test("is what decoding it gives, padded or not, for every length", () => {
    for (let length: number = 0; length <= 64; length++) {
      const bytes: Buffer = Buffer.alloc(length, 7);
      const text: string = bytes.toString("base64");

      expect(getBase64DecodedLength(text)).toBe(length);
      expect(getBase64DecodedLength(text)).toBe(
        Buffer.from(text, "base64").byteLength,
      );
    }
  });

  test("counts one or two padding characters off", () => {
    expect(getBase64DecodedLength("")).toBe(0);
    expect(getBase64DecodedLength("AAAA")).toBe(3);
    expect(getBase64DecodedLength("AAA=")).toBe(2);
    expect(getBase64DecodedLength("AA==")).toBe(1);
    expect(getBase64DecodedLength("AAAAAAAA")).toBe(6);
  });
});

describe("what may be kept", () => {
  test("an edit up to 4 MiB, a cursor up to 64 KiB, a document up to 16 MiB", () => {
    expect(MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES).toBe(4 * 1024 * 1024);
    expect(MAX_POSTMORTEM_DOCUMENT_AWARENESS_BYTES).toBe(64 * 1024);
    expect(MAX_POSTMORTEM_DOCUMENT_BYTES).toBe(16 * 1024 * 1024);
  });

  test("an edit is never larger than the document it goes into", () => {
    expect(MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES).toBeLessThan(
      MAX_POSTMORTEM_DOCUMENT_BYTES,
    );
    expect(MAX_POSTMORTEM_DOCUMENT_AWARENESS_BYTES).toBeLessThan(
      MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES,
    );
  });
});

describe("the refusals and events a page knows", () => {
  /*
   * The page reads a refusal by its name (Realtime.openPostmortemDocument
   * checks it is one of these): renaming one is a change of the wire.
   */
  test("each refusal is sent as its own name", () => {
    expect(Object.values(PostmortemDocumentRefusal)).toEqual([
      "InvalidRequest",
      "AuthenticationRequired",
      "SsoRequired",
      "NotAuthorized",
      "ReadOnly",
      "NotJoined",
      "TooLarge",
      "Failed",
    ]);
    expect(Object.keys(PostmortemDocumentRefusal)).toEqual(
      Object.values(PostmortemDocumentRefusal),
    );
  });

  test("an event is an Update or an Awareness", () => {
    expect(Object.values(PostmortemDocumentEventKind)).toEqual([
      "Update",
      "Awareness",
    ]);
  });
});

describe("a join", () => {
  test("names the project and the incident, with the page's state vector", () => {
    const { stateVector } = realUpdate();

    const request: PostmortemDocumentJoinRequest | null =
      parsePostmortemDocumentJoinRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        stateVector: stateVector,
      });

    expect(request).toEqual({
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID,
      stateVector: stateVector,
    });
  });

  test("reads the ids in lower case, so the room is named alike everywhere", () => {
    expect(
      parsePostmortemDocumentJoinRequest({
        tenantId: TENANT_ID.toUpperCase(),
        incidentId: INCIDENT_ID.toUpperCase(),
        stateVector: "",
      }),
    ).toEqual({
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID,
      stateVector: "",
    });
  });

  test("with an empty state vector, the first time a page opens it", () => {
    expect(
      parsePostmortemDocumentJoinRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        stateVector: "",
      }),
    ).toEqual({
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID,
      stateVector: "",
    });
  });

  test("keeps only what it reads: anything else the page sent is left behind", () => {
    expect(
      parsePostmortemDocumentJoinRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        stateVector: "AAAA",
        canEdit: true,
        userId: "someone-else",
      }),
    ).toEqual({
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID,
      stateVector: "AAAA",
    });
  });

  test("a state vector of 64 KiB is read, a larger one is not", () => {
    expect(
      parsePostmortemDocumentJoinRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        stateVector: base64OfLength(65536),
      }),
    ).not.toBeNull();

    expect(
      parsePostmortemDocumentJoinRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        stateVector: base64OfLength(65537),
      }),
    ).toBeNull();
  });

  test("without a state vector, or with one that is not base64, is no join", () => {
    expect(
      parsePostmortemDocumentJoinRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
      }),
    ).toBeNull();

    for (const stateVector of NOT_BASE64) {
      expect(
        parsePostmortemDocumentJoinRequest({
          tenantId: TENANT_ID,
          incidentId: INCIDENT_ID,
          stateVector: stateVector,
        }),
      ).toBeNull();
    }
  });

  test("without a project and an incident named by id, is no join", () => {
    for (const id of NOT_IDS) {
      expect(
        parsePostmortemDocumentJoinRequest({
          tenantId: id,
          incidentId: INCIDENT_ID,
          stateVector: "",
        }),
      ).toBeNull();

      expect(
        parsePostmortemDocumentJoinRequest({
          tenantId: TENANT_ID,
          incidentId: id,
          stateVector: "",
        }),
      ).toBeNull();
    }
  });

  test("anything that is not an object is no join", () => {
    for (const data of [...NOT_OBJECTS, [], {}]) {
      expect(parsePostmortemDocumentJoinRequest(data)).toBeNull();
    }
  });
});

describe("an edit", () => {
  test("names the postmortem and carries a Yjs update", () => {
    const { update } = realUpdate();

    const request: PostmortemDocumentUpdateRequest | null =
      parsePostmortemDocumentUpdateRequest({
        tenantId: TENANT_ID.toUpperCase(),
        incidentId: INCIDENT_ID,
        update: update,
        stateVector: "AAAA",
      });

    expect(request).toEqual({
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID,
      update: update,
    });
  });

  test("of up to 4 MiB is read, a larger one is not", () => {
    expect(
      parsePostmortemDocumentUpdateRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        update: base64OfLength(MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES),
      }),
    ).not.toBeNull();

    expect(
      parsePostmortemDocumentUpdateRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        update: base64OfLength(MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES + 1),
      }),
    ).toBeNull();
  });

  test("with nothing in it is no edit", () => {
    expect(
      parsePostmortemDocumentUpdateRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        update: "",
      }),
    ).toBeNull();
  });

  test("that is not base64, or names no postmortem, is no edit", () => {
    for (const update of NOT_BASE64) {
      expect(
        parsePostmortemDocumentUpdateRequest({
          tenantId: TENANT_ID,
          incidentId: INCIDENT_ID,
          update: update,
        }),
      ).toBeNull();
    }

    for (const id of NOT_IDS) {
      expect(
        parsePostmortemDocumentUpdateRequest({
          tenantId: TENANT_ID,
          incidentId: id,
          update: "AAAA",
        }),
      ).toBeNull();
    }

    for (const data of NOT_OBJECTS) {
      expect(parsePostmortemDocumentUpdateRequest(data)).toBeNull();
    }
  });
});

describe("a cursor", () => {
  test("names the postmortem and carries an awareness update", () => {
    const request: PostmortemDocumentAwarenessRequest | null =
      parsePostmortemDocumentAwarenessRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID.toUpperCase(),
        update: "AQID",
      });

    expect(request).toEqual({
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID,
      update: "AQID",
    });
  });

  test("of up to 64 KiB is read, a larger one is not", () => {
    expect(
      parsePostmortemDocumentAwarenessRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        update: base64OfLength(MAX_POSTMORTEM_DOCUMENT_AWARENESS_BYTES),
      }),
    ).not.toBeNull();

    expect(
      parsePostmortemDocumentAwarenessRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        update: base64OfLength(MAX_POSTMORTEM_DOCUMENT_AWARENESS_BYTES + 1),
      }),
    ).toBeNull();
  });

  test("an edit's size is no cursor's: 100 KiB is an edit, not a cursor", () => {
    const update: string = base64OfLength(100 * 1024);

    expect(
      parsePostmortemDocumentUpdateRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        update: update,
      }),
    ).not.toBeNull();
    expect(
      parsePostmortemDocumentAwarenessRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        update: update,
      }),
    ).toBeNull();
  });

  test("empty, not base64, or naming no postmortem, is no cursor", () => {
    expect(
      parsePostmortemDocumentAwarenessRequest({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        update: "",
      }),
    ).toBeNull();

    for (const update of NOT_BASE64) {
      expect(
        parsePostmortemDocumentAwarenessRequest({
          tenantId: TENANT_ID,
          incidentId: INCIDENT_ID,
          update: update,
        }),
      ).toBeNull();
    }

    for (const id of NOT_IDS) {
      expect(
        parsePostmortemDocumentAwarenessRequest({
          tenantId: id,
          incidentId: INCIDENT_ID,
          update: "AAAA",
        }),
      ).toBeNull();
    }

    for (const data of NOT_OBJECTS) {
      expect(parsePostmortemDocumentAwarenessRequest(data)).toBeNull();
    }
  });
});

describe("a leave", () => {
  test("names the postmortem, in lower case, and nothing else", () => {
    const request: PostmortemDocumentLeaveRequest | null =
      parsePostmortemDocumentLeaveRequest({
        tenantId: TENANT_ID.toUpperCase(),
        incidentId: INCIDENT_ID.toUpperCase(),
        update: "AAAA",
      });

    expect(request).toEqual({ tenantId: TENANT_ID, incidentId: INCIDENT_ID });
  });

  test("naming no postmortem is no leave", () => {
    for (const id of NOT_IDS) {
      expect(
        parsePostmortemDocumentLeaveRequest({
          tenantId: TENANT_ID,
          incidentId: id,
        }),
      ).toBeNull();
    }

    for (const data of [...NOT_OBJECTS, {}]) {
      expect(parsePostmortemDocumentLeaveRequest(data)).toBeNull();
    }
  });
});

describe("an event a page hears", () => {
  test("is an edit or a cursor, its update kept as it came", () => {
    const { update } = realUpdate();

    for (const kind of [
      PostmortemDocumentEventKind.Update,
      PostmortemDocumentEventKind.Awareness,
    ]) {
      const event: PostmortemDocumentEvent | null =
        parsePostmortemDocumentEvent({
          kind: kind,
          update: update,
          exceptSocketId: "socket-1",
        });

      expect(event).toEqual({ kind: kind, update: update });
    }
  });

  test("of a kind the page does not know is no event", () => {
    for (const kind of [
      "update",
      "UPDATE",
      "Left",
      "Join",
      "",
      undefined,
      null,
      1,
    ]) {
      expect(parsePostmortemDocumentEvent({ kind: kind, update: "AAAA" })).toBe(
        null,
      );
    }
  });

  test("whose update is not base64 is no event", () => {
    for (const update of NOT_BASE64) {
      expect(
        parsePostmortemDocumentEvent({
          kind: PostmortemDocumentEventKind.Update,
          update: update,
        }),
      ).toBeNull();
    }
  });

  test("anything that is not an object is no event", () => {
    for (const data of [...NOT_OBJECTS, [], {}]) {
      expect(parsePostmortemDocumentEvent(data)).toBeNull();
    }
  });
});
