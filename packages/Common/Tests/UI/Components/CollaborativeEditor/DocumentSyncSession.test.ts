import DocumentSyncSession, {
  DocumentSyncState,
  DocumentSyncStatus,
  DocumentSyncTransport,
  REMOTE_ORIGIN,
} from "../../../../UI/Components/CollaborativeEditor/DocumentSyncSession";
import type {
  PostmortemDocumentChannel,
  PostmortemDocumentChannelHandlers,
} from "../../../../UI/Utils/Realtime";
import {
  AwarenessEntry,
  readAwarenessUpdate,
} from "../../../../Server/Utils/Realtime/PostmortemAwareness";
import {
  PostmortemDocumentEventKind,
  PostmortemDocumentRefusal,
  PostmortemDocumentUpdateAnswer,
} from "../../../../Types/Realtime/PostmortemDocumentMessages";
import {
  applyMarkdownToYDoc,
  base64ToBytes,
  bytesToBase64,
  createYDocFromMarkdown,
  yDocToMarkdown,
} from "../../../../Utils/CollaborativeDocument/DocumentYjs";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import * as awarenessProtocol from "y-protocols/awareness";
import * as Y from "yjs";

/*
 * ONE PAGE'S COPY OF A POSTMORTEM WRITTEN TOGETHER, KEPT IN STEP (#12071).
 *
 * A page's DocumentSyncSession talks to a stand-in for the server here,
 * through the same channel the Dashboard's realtime connection gives it
 * (Realtime.openPostmortemDocument): a join answered with what the page is
 * missing and the server's state vector, edits answered once kept, and the
 * others' edits and cursors as events.
 *
 *   - joining applies what the server has, then sends what it is missing -
 *     edits made before the join, or while offline, included;
 *   - edits made here are held for a moment, merged, and sent one at a time;
 *     the page shows Saving until each is kept, Saved after, Offline while
 *     the connection is down;
 *   - a join or an edit that failed is tried again; one refused as read-only
 *     or too large is not, and the page says why;
 *   - the others' edits and cursors are applied as they come, never sent
 *     back;
 *   - two pages editing at once end with the same document as the server.
 */

// Fake timers for the session's own; promises run as they do.
const FAKE_TIMERS: {
  doNotFake: Array<"nextTick" | "setImmediate" | "queueMicrotask">;
} = { doNotFake: ["nextTick", "setImmediate", "queueMicrotask"] };

// Lets the promises in flight - answers, sends - run to their end.
const flush: () => Promise<void> = async (): Promise<void> => {
  for (let index: number = 0; index < 50; index++) {
    await Promise.resolve();
  }
};

const advance: (ms: number) => Promise<void> = async (
  ms: number,
): Promise<void> => {
  jest.advanceTimersByTime(ms);
  await flush();
};

/*
 * The server's side of one page's channel: joined or not, connected or not,
 * and everything the page sent.
 */
class FakeChannel {
  public connected: boolean = true;
  public joined: boolean = false;
  public closed: boolean = false;
  public joins: number = 0;
  public sentUpdates: Array<Uint8Array> = [];
  public sentAwareness: Array<Uint8Array> = [];
  public handlers: PostmortemDocumentChannelHandlers;
  private server: FakeServer;

  public constructor(
    server: FakeServer,
    handlers: PostmortemDocumentChannelHandlers,
  ) {
    this.server = server;
    this.handlers = handlers;
  }

  // As the realtime channel joins: at once, and after every reconnect.
  public join(): void {
    if (this.closed || !this.connected) {
      return;
    }

    this.joins++;
    const stateVector: Uint8Array = base64ToBytes(
      this.handlers.getStateVector(),
    );

    this.server.answer((): void => {
      if (this.closed || !this.connected) {
        return;
      }

      const refusal: PostmortemDocumentRefusal | undefined =
        this.server.joinRefusals.shift();

      if (refusal) {
        this.joined = false;
        this.handlers.onJoined({ isJoined: false, refusal: refusal });
        return;
      }

      this.joined = true;
      this.handlers.onJoined({
        isJoined: true,
        canEdit: this.server.canEdit,
        update: bytesToBase64(
          Y.encodeStateAsUpdate(this.server.document, stateVector),
        ),
        stateVector: bytesToBase64(Y.encodeStateVector(this.server.document)),
      });
    });
  }

  public channel(): PostmortemDocumentChannel {
    return {
      sendUpdate: (update: string): Promise<PostmortemDocumentUpdateAnswer> => {
        return new Promise<PostmortemDocumentUpdateAnswer>(
          (
            resolve: (answer: PostmortemDocumentUpdateAnswer) => void,
            reject: (error: Error) => void,
          ): void => {
            if (this.closed || !this.connected) {
              resolve({
                isSaved: false,
                refusal: PostmortemDocumentRefusal.Failed,
              });
              return;
            }

            const bytes: Uint8Array = base64ToBytes(update);
            this.sentUpdates.push(bytes);

            this.server.answer((): void => {
              if (this.server.sendFailures > 0) {
                this.server.sendFailures--;
                reject(new Error("The connection dropped mid-send."));
                return;
              }

              const refusal: PostmortemDocumentRefusal | null =
                this.server.updateRefusals.shift() ||
                (bytes.byteLength > this.server.maxUpdateBytes
                  ? PostmortemDocumentRefusal.TooLarge
                  : null) ||
                (this.server.canEdit
                  ? null
                  : PostmortemDocumentRefusal.ReadOnly);

              if (refusal) {
                resolve({ isSaved: false, refusal: refusal });
                return;
              }

              this.server.keep(this, bytes);
              resolve({ isSaved: true });
            });
          },
        );
      },
      sendAwareness: (update: string): void => {
        if (this.closed || !this.connected) {
          return;
        }

        const bytes: Uint8Array = base64ToBytes(update);
        this.sentAwareness.push(bytes);
        this.server.broadcast(
          this,
          PostmortemDocumentEventKind.Awareness,
          bytes,
        );
      },
      rejoin: (): void => {
        this.join();
      },
      close: (): void => {
        this.closed = true;
        this.joined = false;
      },
    };
  }

  // The connection dropped.
  public disconnect(): void {
    this.connected = false;
    this.joined = false;
    this.handlers.onDisconnected();
  }

  // The connection is back: the channel joins again.
  public reconnect(): void {
    this.connected = true;
    this.join();
  }
}

/*
 * The server, as the pages see it: the document it keeps, and the pages in
 * its room. Answers come on their own (a moment later) or, held, when the
 * test lets them go.
 */
class FakeServer {
  public document: Y.Doc = new Y.Doc();
  public channels: Array<FakeChannel> = [];
  public canEdit: boolean = true;
  public joinRefusals: Array<PostmortemDocumentRefusal> = [];
  public updateRefusals: Array<PostmortemDocumentRefusal> = [];
  public sendFailures: number = 0;
  public maxUpdateBytes: number = Number.POSITIVE_INFINITY;
  public isHoldingAnswers: boolean = false;
  public heldAnswers: Array<() => void> = [];

  public transport(): DocumentSyncTransport {
    return {
      open: (
        handlers: PostmortemDocumentChannelHandlers,
      ): PostmortemDocumentChannel => {
        const channel: FakeChannel = new FakeChannel(this, handlers);
        this.channels.push(channel);
        channel.join();
        return channel.channel();
      },
    };
  }

  public answer(work: () => void): void {
    if (this.isHoldingAnswers) {
      this.heldAnswers.push(work);
      return;
    }

    void Promise.resolve().then(work);
  }

  public async answerHeld(): Promise<void> {
    while (this.heldAnswers.length > 0) {
      this.heldAnswers.shift()!();
      await flush();
    }
  }

  public keep(from: FakeChannel, update: Uint8Array): void {
    Y.applyUpdate(this.document, update, "server");
    this.broadcast(from, PostmortemDocumentEventKind.Update, update);
  }

  public broadcast(
    from: FakeChannel | null,
    kind: PostmortemDocumentEventKind,
    update: Uint8Array,
  ): void {
    for (const channel of this.channels) {
      if (
        channel !== from &&
        channel.joined &&
        channel.connected &&
        !channel.closed
      ) {
        channel.handlers.onEvent({ kind: kind, update: bytesToBase64(update) });
      }
    }
  }

  public text(): string {
    return this.document.getText("t").toString();
  }
}

const PERSON: { id: string; name: string; color: string } = {
  id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
  name: "Alice Example",
  color: "#2563eb",
};

let server: FakeServer;
let sessions: Array<DocumentSyncSession>;
let awarenesses: Array<awarenessProtocol.Awareness>;

const startSession: (document?: Y.Doc) => {
  session: DocumentSyncSession;
  channel: () => FakeChannel;
  states: Array<DocumentSyncState>;
} = (
  document?: Y.Doc,
): {
  session: DocumentSyncSession;
  channel: () => FakeChannel;
  states: Array<DocumentSyncState>;
} => {
  const session: DocumentSyncSession = new DocumentSyncSession({
    transport: server.transport(),
    person: PERSON,
    document: document,
  });
  const states: Array<DocumentSyncState> = [];
  session.subscribe((state: DocumentSyncState): void => {
    states.push(state);
  });
  sessions.push(session);

  const index: number = server.channels.length;
  session.start();

  return {
    session: session,
    channel: (): FakeChannel => {
      return server.channels[index]!;
    },
    states: states,
  };
};

const type: (session: DocumentSyncSession, text: string) => void = (
  session: DocumentSyncSession,
  text: string,
): void => {
  const content: Y.Text = session.document.getText("t");
  content.insert(content.length, text);
};

const textOf: (session: DocumentSyncSession) => string = (
  session: DocumentSyncSession,
): string => {
  return session.document.getText("t").toString();
};

// The statuses a page showed, each once in a row.
const statusesOf: (
  states: Array<DocumentSyncState>,
) => Array<DocumentSyncStatus> = (
  states: Array<DocumentSyncState>,
): Array<DocumentSyncStatus> => {
  const statuses: Array<DocumentSyncStatus> = [];

  for (const state of states) {
    if (statuses[statuses.length - 1] !== state.status) {
      statuses.push(state.status);
    }
  }

  return statuses;
};

// The server's document, written by another page beforehand.
const serverWrites: (text: string) => void = (text: string): void => {
  const writer: Y.Doc = new Y.Doc();
  writer.getText("t").insert(0, text);
  Y.applyUpdate(server.document, Y.encodeStateAsUpdate(writer));
};

// Another page's awareness, as the server passes it on.
const otherPage: (name: string) => awarenessProtocol.Awareness = (
  name: string,
): awarenessProtocol.Awareness => {
  const awareness: awarenessProtocol.Awareness =
    new awarenessProtocol.Awareness(new Y.Doc());
  awareness.setLocalState({
    user: { id: name, name: name, color: "#16a34a" },
    cursor: null,
  });
  awarenesses.push(awareness);
  return awareness;
};

// The clients an awareness update speaks for, and their states.
const clientsOf: (update: Uint8Array) => Array<{
  clientId: number;
  state: Record<string, unknown> | null;
}> = (
  update: Uint8Array,
): Array<{ clientId: number; state: Record<string, unknown> | null }> => {
  return (readAwarenessUpdate(update) || []).map(
    (
      entry: AwarenessEntry,
    ): { clientId: number; state: Record<string, unknown> | null } => {
      return { clientId: entry.clientId, state: entry.state };
    },
  );
};

beforeEach(() => {
  jest.useFakeTimers(FAKE_TIMERS);
  server = new FakeServer();
  sessions = [];
  awarenesses = [];
});

afterEach(() => {
  for (const session of sessions) {
    session.destroy();
  }

  for (const awareness of awarenesses) {
    awareness.destroy();
  }

  jest.useRealTimers();
});

describe("joining", () => {
  test("a page that holds nothing gets the server's document, and says it is saved", async () => {
    server.document = createYDocFromMarkdown(
      "## Summary\n\nThe primary ran out of disk.",
    );

    const { session, channel, states } = startSession();

    expect(session.getState()).toEqual({
      status: DocumentSyncStatus.Connecting,
      hasLoaded: false,
      canEdit: false,
      refusal: null,
      hasUnsavedChanges: false,
    });

    await flush();

    expect(yDocToMarkdown(session.document)).toBe(
      "## Summary\n\nThe primary ran out of disk.",
    );
    expect(session.getState()).toEqual({
      status: DocumentSyncStatus.Saved,
      hasLoaded: true,
      canEdit: true,
      refusal: null,
      hasUnsavedChanges: false,
    });
    expect(statusesOf(states)).toEqual([DocumentSyncStatus.Saved]);
    // Nothing of its own to send.
    expect(channel().sentUpdates).toEqual([]);
  });

  test("the server's document is applied as the others' work: never sent back", async () => {
    serverWrites("Hello from the server.");
    const origins: Array<unknown> = [];

    const { session, channel } = startSession();
    session.document.on(
      "update",
      (_update: Uint8Array, origin: unknown): void => {
        origins.push(origin);
      },
    );

    await flush();
    await advance(DocumentSyncSession.SEND_DELAY_MS * 2);

    expect(origins).toEqual([REMOTE_ORIGIN]);
    expect(channel().sentUpdates).toEqual([]);
  });

  test("edits made before the page joined - offline, or while it connected - are sent once it has", async () => {
    serverWrites("Server says hello. ");

    // Typed into a copy the page held from before.
    const held: Y.Doc = new Y.Doc();
    held.getText("t").insert(0, "Typed offline. ");

    server.isHoldingAnswers = true;
    const { session, channel, states } = startSession(held);

    // And typed while the join was on its way.
    type(session, "Typed while connecting.");
    expect(session.getState().status).toBe(DocumentSyncStatus.Connecting);
    expect(session.getState().hasUnsavedChanges).toBe(true);

    await advance(DocumentSyncSession.SEND_DELAY_MS);
    // Not joined yet: nothing goes.
    expect(channel().sentUpdates).toEqual([]);

    await server.answerHeld();
    server.isHoldingAnswers = false;
    await server.answerHeld();

    expect(channel().sentUpdates).toHaveLength(1);
    expect(server.text()).toContain("Server says hello.");
    expect(server.text()).toContain("Typed offline.");
    expect(server.text()).toContain("Typed while connecting.");
    expect(textOf(session)).toBe(server.text());
    expect(session.getState()).toMatchObject({
      status: DocumentSyncStatus.Saved,
      hasUnsavedChanges: false,
    });
    expect(statusesOf(states)).toEqual([
      DocumentSyncStatus.Connecting,
      DocumentSyncStatus.Saving,
      DocumentSyncStatus.Saved,
    ]);
  });

  test("the page joins with its own state vector, so it is sent only what it is missing", async () => {
    serverWrites("Already here.");
    const held: Y.Doc = new Y.Doc();
    Y.applyUpdate(held, Y.encodeStateAsUpdate(server.document));

    const { channel } = startSession(held);
    const update: Array<string> = [];
    const onJoined: PostmortemDocumentChannelHandlers["onJoined"] =
      channel().handlers.onJoined;
    channel().handlers.onJoined = (
      answer: Parameters<PostmortemDocumentChannelHandlers["onJoined"]>[0],
    ): void => {
      if (answer.isJoined) {
        update.push(answer.update);
      }
      onJoined(answer);
    };

    await flush();

    // It held everything: the answer brings nothing new.
    expect(update).toEqual([bytesToBase64(new Uint8Array([0, 0]))]);
  });

  /*
   * BUG: Y.encodeStateAsUpdate(document, serverStateVector) always carries
   * the document's whole delete set, so once anyone has deleted anything
   * the "missing" update onJoined computes is never empty
   * (isEmptyUpdate). Every join of a person who may edit then sends an
   * edit that adds nothing, and the server's applyUpdate counts it as one:
   * the document is marked to write back, the person becomes its last
   * editor (whom the write-back, the feed and the mention notifications
   * name) and an editor of the session - for opening the page.
   */
  test("a page that typed nothing sends nothing on joining, even a document someone deleted words from", async () => {
    // Another page typed, then deleted: the server's document has deletions.
    const writer: Y.Doc = new Y.Doc();
    writer.getText("t").insert(0, "Root cause: the disk, maybe.");
    writer.getText("t").delete(20, 7);
    Y.applyUpdate(server.document, Y.encodeStateAsUpdate(writer));

    const { session, channel, states } = startSession();
    await flush();
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(textOf(session)).toBe("Root cause: the disk.");
    // Nothing was typed here: nothing to send, nothing to save.
    expect(channel().sentUpdates).toEqual([]);
    expect(statusesOf(states)).toEqual([DocumentSyncStatus.Saved]);
  });

  test("a page that typed nothing, on a document nobody deleted from, sends nothing on joining", async () => {
    serverWrites("Root cause: the disk.");

    const { session, channel, states } = startSession();
    await flush();
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(textOf(session)).toBe("Root cause: the disk.");
    expect(channel().sentUpdates).toEqual([]);
    expect(statusesOf(states)).toEqual([DocumentSyncStatus.Saved]);
  });
});

describe("saving what is typed here", () => {
  test("Connecting, then Saved; typing shows Saving until the server kept it, then Saved", async () => {
    const { session, channel, states } = startSession();
    await flush();

    type(session, "We were paged at 09:14 UTC.");

    expect(session.getState()).toMatchObject({
      status: DocumentSyncStatus.Saving,
      hasUnsavedChanges: true,
    });

    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(channel().sentUpdates).toHaveLength(1);
    expect(server.text()).toBe("We were paged at 09:14 UTC.");
    expect(session.getState()).toMatchObject({
      status: DocumentSyncStatus.Saved,
      hasUnsavedChanges: false,
    });
    expect(statusesOf(states)).toEqual([
      DocumentSyncStatus.Saved,
      DocumentSyncStatus.Saving,
      DocumentSyncStatus.Saved,
    ]);
  });

  test("what is typed within 60 ms goes as one edit", async () => {
    const { session, channel } = startSession();
    await flush();

    type(session, "One. ");
    await advance(20);
    type(session, "Two. ");
    await advance(20);
    type(session, "Three.");

    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(channel().sentUpdates).toHaveLength(1);
    expect(server.text()).toBe("One. Two. Three.");
  });

  test("one edit is on its way at a time; what is typed meanwhile goes next, merged", async () => {
    const { session, channel, states } = startSession();
    await flush();
    server.isHoldingAnswers = true;

    type(session, "First. ");
    await advance(DocumentSyncSession.SEND_DELAY_MS);
    expect(channel().sentUpdates).toHaveLength(1);

    type(session, "Second. ");
    await advance(DocumentSyncSession.SEND_DELAY_MS);
    type(session, "Third.");
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    // The first is still on its way: nothing else has gone.
    expect(channel().sentUpdates).toHaveLength(1);
    expect(session.getState().status).toBe(DocumentSyncStatus.Saving);

    // Kept: the rest goes, as one.
    server.heldAnswers.shift()!();
    await flush();
    expect(channel().sentUpdates).toHaveLength(2);
    expect(session.getState()).toMatchObject({
      status: DocumentSyncStatus.Saving,
      hasUnsavedChanges: true,
    });

    await server.answerHeld();

    expect(server.text()).toBe("First. Second. Third.");
    expect(session.getState()).toMatchObject({
      status: DocumentSyncStatus.Saved,
      hasUnsavedChanges: false,
    });
    expect(statusesOf(states)).toEqual([
      DocumentSyncStatus.Saved,
      DocumentSyncStatus.Saving,
      DocumentSyncStatus.Saved,
    ]);
  });

  test("the others' edits are applied, and never sent back", async () => {
    const mine: ReturnType<typeof startSession> = startSession();
    const theirs: ReturnType<typeof startSession> = startSession();
    await flush();

    type(theirs.session, "Bob typed this.");
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(textOf(mine.session)).toBe("Bob typed this.");
    await advance(DocumentSyncSession.SEND_DELAY_MS * 2);

    expect(mine.channel().sentUpdates).toEqual([]);
    expect(mine.session.getState()).toMatchObject({
      status: DocumentSyncStatus.Saved,
      hasUnsavedChanges: false,
    });
  });

  test("an edit of the others' that does not apply changes nothing, and breaks nothing", async () => {
    const { session, channel } = startSession();
    await flush();

    channel().handlers.onEvent({
      kind: PostmortemDocumentEventKind.Update,
      update: bytesToBase64(new TextEncoder().encode("not an update at all")),
    });
    channel().handlers.onEvent({
      kind: PostmortemDocumentEventKind.Awareness,
      update: bytesToBase64(new Uint8Array([7])),
    });

    type(session, "Still saving.");
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(server.text()).toBe("Still saving.");
    expect(session.getState().status).toBe(DocumentSyncStatus.Saved);
  });
});

describe("offline", () => {
  test("the connection dropping shows Offline; what is typed meanwhile is sent once it is back", async () => {
    const { session, channel, states } = startSession();
    await flush();

    channel().disconnect();
    expect(session.getState().status).toBe(DocumentSyncStatus.Offline);

    type(session, "Typed on the train.");
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(session.getState()).toMatchObject({
      status: DocumentSyncStatus.Offline,
      hasUnsavedChanges: true,
    });
    expect(channel().sentUpdates).toEqual([]);

    channel().reconnect();
    await flush();

    expect(server.text()).toBe("Typed on the train.");
    expect(session.getState()).toMatchObject({
      status: DocumentSyncStatus.Saved,
      hasUnsavedChanges: false,
    });
    expect(statusesOf(states)).toEqual([
      DocumentSyncStatus.Saved,
      DocumentSyncStatus.Offline,
      DocumentSyncStatus.Saving,
      DocumentSyncStatus.Saved,
    ]);
  });

  test("dropping before the document ever loaded is still Connecting", async () => {
    server.isHoldingAnswers = true;
    const { session, channel } = startSession();

    channel().disconnect();

    expect(session.getState().status).toBe(DocumentSyncStatus.Connecting);
    expect(session.getState().hasLoaded).toBe(false);
  });

  test("an edit on its way as the connection dropped is sent again on the next join", async () => {
    const { session, channel } = startSession();
    await flush();

    // Lost with the connection.
    server.sendFailures = 1;
    type(session, "Nearly lost.");
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(server.text()).toBe("");
    expect(session.getState().hasUnsavedChanges).toBe(true);

    // Tried again after a moment: joining again sends what the server is missing.
    await advance(DocumentSyncSession.RETRY_DELAY_MS);

    expect(channel().joins).toBe(2);
    expect(server.text()).toBe("Nearly lost.");
    expect(session.getState()).toMatchObject({
      status: DocumentSyncStatus.Saved,
      hasUnsavedChanges: false,
    });
  });
});

describe("refusals", () => {
  test("a join that failed is tried again after 3 seconds", async () => {
    serverWrites("Here at last.");
    server.joinRefusals = [PostmortemDocumentRefusal.Failed];

    const { session, channel } = startSession();
    await flush();

    expect(session.getState()).toMatchObject({
      status: DocumentSyncStatus.Connecting,
      hasLoaded: false,
    });

    await advance(DocumentSyncSession.RETRY_DELAY_MS - 1);
    expect(channel().joins).toBe(1);

    await advance(1);
    expect(channel().joins).toBe(2);
    expect(textOf(session)).toBe("Here at last.");
    expect(session.getState().status).toBe(DocumentSyncStatus.Saved);
  });

  test("a session to renew, or a join the server lost, is waited out the same way; a page that had loaded shows Offline meanwhile", async () => {
    for (const refusal of [
      PostmortemDocumentRefusal.AuthenticationRequired,
      PostmortemDocumentRefusal.NotJoined,
    ]) {
      const { session, channel } = startSession();
      await flush();

      server.joinRefusals = [refusal];
      channel().disconnect();
      channel().reconnect();
      await flush();

      expect(session.getState().status).toBe(DocumentSyncStatus.Offline);

      await advance(DocumentSyncSession.RETRY_DELAY_MS);

      expect(session.getState().status).toBe(DocumentSyncStatus.Saved);
    }
  });

  test("a person who may not read the postmortem is told so, and the page does not try again", async () => {
    for (const refusal of [
      PostmortemDocumentRefusal.NotAuthorized,
      PostmortemDocumentRefusal.SsoRequired,
      PostmortemDocumentRefusal.InvalidRequest,
    ]) {
      server.joinRefusals = [refusal];
      const { session, channel } = startSession();
      await flush();

      expect(session.getState()).toEqual({
        status: DocumentSyncStatus.Refused,
        hasLoaded: false,
        canEdit: false,
        refusal: refusal,
        hasUnsavedChanges: false,
      });

      await advance(DocumentSyncSession.RETRY_DELAY_MS * 3);
      expect(channel().joins).toBe(1);
    }
  });

  test("a person who may only read joins read-only, and nothing typed is sent", async () => {
    serverWrites("Read this.");
    server.canEdit = false;

    const { session, channel } = startSession();
    await flush();

    expect(session.getState()).toEqual({
      status: DocumentSyncStatus.Saved,
      hasLoaded: true,
      canEdit: false,
      refusal: PostmortemDocumentRefusal.ReadOnly,
      hasUnsavedChanges: false,
    });

    type(session, "Not mine to write.");
    await advance(DocumentSyncSession.SEND_DELAY_MS * 2);

    expect(channel().sentUpdates).toEqual([]);
    expect(server.text()).toBe("Read this.");
  });

  /*
   * BUG: onJoined drops what the server is missing when the answer says
   * the person may not edit (pendingUpdate = null), and then sets
   * hasUnsavedChanges false and status Saved. The words typed offline stay
   * on the page, are never kept, and the page says "Saved" - which, by
   * DocumentSyncStatus.Saved, means every edit made here is kept.
   */
  test("a page that joins read-only with edits of its own made offline does not say they were saved", async () => {
    const { session, channel } = startSession();
    await flush();

    channel().disconnect();
    type(session, "Typed offline, before my role changed.");
    server.canEdit = false;
    channel().reconnect();
    await flush();

    // The server does not have them: they are not saved.
    expect(server.text()).toBe("");
    expect(session.getState().hasUnsavedChanges).toBe(true);
    expect(session.getState().status).not.toBe(DocumentSyncStatus.Saved);
  });

  test("an edit refused because the person may no longer edit: read-only, kept here, not sent again", async () => {
    const { session, channel } = startSession();
    await flush();

    server.canEdit = false;
    type(session, "Just lost my edit rights.");
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(session.getState()).toEqual({
      status: DocumentSyncStatus.Refused,
      hasLoaded: true,
      canEdit: false,
      refusal: PostmortemDocumentRefusal.ReadOnly,
      hasUnsavedChanges: true,
    });

    type(session, " More.");
    await advance(DocumentSyncSession.SEND_DELAY_MS * 2);
    await advance(DocumentSyncSession.RETRY_DELAY_MS);

    expect(channel().sentUpdates).toHaveLength(1);
  });

  test("an edit refused as too large: the page says so, and may still edit", async () => {
    const { session } = startSession();
    await flush();

    server.updateRefusals = [PostmortemDocumentRefusal.TooLarge];
    type(session, "A very large paste.");
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(session.getState()).toMatchObject({
      status: DocumentSyncStatus.Refused,
      refusal: PostmortemDocumentRefusal.TooLarge,
      canEdit: true,
      hasUnsavedChanges: true,
    });
    expect(server.text()).toBe("");
  });

  /*
   * BUG: an edit refused as TooLarge stays in pendingUpdate, and every edit
   * after it is merged into it (Y.mergeUpdates keeps the content of what
   * was deleted). Taking the paste out again, as the refusal's message
   * says, sends the paste and its deletion together - still too large -
   * so nothing typed on the page is ever saved again until it is
   * reloaded, which loses it. Nothing rejoins after TooLarge, which would
   * send the (compacted) difference instead.
   */
  test("a paste refused as too large, once taken out again, lets the page save again", async () => {
    server.maxUpdateBytes = 2000;
    const { session } = startSession();
    await flush();

    type(session, "Root cause: ");
    await advance(DocumentSyncSession.SEND_DELAY_MS);
    expect(session.getState().status).toBe(DocumentSyncStatus.Saved);

    // A log pasted by mistake: too large to keep.
    type(session, "log line ".repeat(1000));
    await advance(DocumentSyncSession.SEND_DELAY_MS);
    expect(session.getState().refusal).toBe(PostmortemDocumentRefusal.TooLarge);

    // Undone, as the message says, and a sentence typed instead.
    const content: Y.Text = session.document.getText("t");
    content.delete("Root cause: ".length, "log line ".repeat(1000).length);
    type(session, "the disk filled up.");
    await advance(DocumentSyncSession.SEND_DELAY_MS);
    await advance(DocumentSyncSession.RETRY_DELAY_MS);

    expect(server.text()).toBe("Root cause: the disk filled up.");
    expect(session.getState()).toMatchObject({
      status: DocumentSyncStatus.Saved,
      hasUnsavedChanges: false,
    });
  });

  test("an edit that failed is tried again: the next join sends what the server is missing", async () => {
    const { session, channel } = startSession();
    await flush();

    server.updateRefusals = [PostmortemDocumentRefusal.Failed];
    type(session, "Tried twice.");
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(server.text()).toBe("");
    expect(session.getState()).toMatchObject({
      hasUnsavedChanges: true,
    });

    await advance(DocumentSyncSession.RETRY_DELAY_MS);

    expect(channel().joins).toBe(2);
    expect(server.text()).toBe("Tried twice.");
    expect(session.getState()).toMatchObject({
      status: DocumentSyncStatus.Saved,
      hasUnsavedChanges: false,
    });
  });

  test("retries never pile up: one is waiting at a time", async () => {
    const { session, channel } = startSession();
    await flush();

    server.updateRefusals = [
      PostmortemDocumentRefusal.Failed,
      PostmortemDocumentRefusal.Failed,
    ];
    type(session, "One.");
    await advance(DocumentSyncSession.SEND_DELAY_MS);
    channel().handlers.onJoined({
      isJoined: false,
      refusal: PostmortemDocumentRefusal.Failed,
    });

    await advance(DocumentSyncSession.RETRY_DELAY_MS);

    expect(channel().joins).toBe(2);
  });
});

describe("cursors", () => {
  test("this page's is shown to the others as it joins, as the person it is", async () => {
    const { session, channel } = startSession();
    await flush();

    expect(channel().sentAwareness).toHaveLength(1);
    expect(clientsOf(channel().sentAwareness[0]!)).toEqual([
      {
        clientId: session.document.clientID,
        state: { user: PERSON },
      },
    ]);
  });

  test("moving it often sends where it is now, once per 80 ms", async () => {
    const { session, channel } = startSession();
    await flush();
    const before: number = channel().sentAwareness.length;

    for (let position: number = 0; position < 5; position++) {
      session.awareness.setLocalStateField("cursor", { anchor: position });
      await advance(10);
    }

    await advance(DocumentSyncSession.AWARENESS_DELAY_MS);

    expect(channel().sentAwareness.length - before).toBe(1);
    expect(
      clientsOf(
        channel().sentAwareness[channel().sentAwareness.length - 1]!,
      )[0]!.state,
    ).toEqual({ user: PERSON, cursor: { anchor: 4 } });
  });

  test("a page not joined sends no cursor", async () => {
    server.isHoldingAnswers = true;
    const { session, channel } = startSession();

    session.awareness.setLocalStateField("cursor", { anchor: 1 });
    await advance(DocumentSyncSession.AWARENESS_DELAY_MS * 2);

    expect(channel().sentAwareness).toEqual([]);
  });

  test("the others' cursors are shown, and never sent back", async () => {
    const { session, channel } = startSession();
    await flush();
    const bob: awarenessProtocol.Awareness = otherPage("Bob");

    channel().handlers.onEvent({
      kind: PostmortemDocumentEventKind.Awareness,
      update: bytesToBase64(
        awarenessProtocol.encodeAwarenessUpdate(bob, [bob.clientID]),
      ),
    });

    expect(session.awareness.getStates().get(bob.clientID)).toEqual({
      user: { id: "Bob", name: "Bob", color: "#16a34a" },
      cursor: null,
    });

    await advance(DocumentSyncSession.AWARENESS_DELAY_MS);

    for (const sent of channel().sentAwareness) {
      expect(
        clientsOf(sent).map((client: { clientId: number }): number => {
          return client.clientId;
        }),
      ).not.toContain(bob.clientID);
    }
  });

  test("someone new is shown this page's cursor without waiting for it to move - once, not for every move of theirs", async () => {
    const { session, channel } = startSession();
    await flush();
    await advance(1000);
    const before: number = channel().sentAwareness.length;
    const bob: awarenessProtocol.Awareness = otherPage("Bob");

    const hearBob: () => void = (): void => {
      channel().handlers.onEvent({
        kind: PostmortemDocumentEventKind.Awareness,
        update: bytesToBase64(
          awarenessProtocol.encodeAwarenessUpdate(bob, [bob.clientID]),
        ),
      });
    };

    hearBob();
    await advance(DocumentSyncSession.AWARENESS_DELAY_MS);

    expect(channel().sentAwareness.length - before).toBe(1);
    expect(
      clientsOf(channel().sentAwareness[before]!).map(
        (client: { clientId: number }): number => {
          return client.clientId;
        },
      ),
    ).toEqual([session.document.clientID]);

    // Bob moving is not someone new.
    bob.setLocalStateField("cursor", { anchor: 3 });
    hearBob();
    await advance(DocumentSyncSession.AWARENESS_DELAY_MS);

    expect(channel().sentAwareness.length - before).toBe(1);
  });

  test("the connection dropping takes the others' cursors away; this page's stays", async () => {
    const { session, channel } = startSession();
    await flush();
    const bob: awarenessProtocol.Awareness = otherPage("Bob");

    channel().handlers.onEvent({
      kind: PostmortemDocumentEventKind.Awareness,
      update: bytesToBase64(
        awarenessProtocol.encodeAwarenessUpdate(bob, [bob.clientID]),
      ),
    });
    expect(session.awareness.getStates().has(bob.clientID)).toBe(true);
    const sentBefore: number = channel().sentAwareness.length;

    channel().disconnect();

    expect(session.awareness.getStates().has(bob.clientID)).toBe(false);
    expect(session.awareness.getStates().has(session.document.clientID)).toBe(
      true,
    );

    // Their going is not this page's to tell anyone.
    await advance(DocumentSyncSession.AWARENESS_DELAY_MS * 2);
    expect(channel().sentAwareness.length).toBe(sentBefore);
  });
});

describe("closing", () => {
  test("the others see this page's cursor go, the channel closes, and nothing more is heard or sent", async () => {
    const { session, channel, states } = startSession();
    await flush();
    const before: number = states.length;

    session.destroy();

    const last: Uint8Array =
      channel().sentAwareness[channel().sentAwareness.length - 1]!;
    expect(clientsOf(last)).toEqual([
      { clientId: session.document.clientID, state: null },
    ]);
    expect(channel().closed).toBe(true);

    // Gone: nothing heard is applied, nothing said to anyone.
    channel().handlers.onEvent({
      kind: PostmortemDocumentEventKind.Update,
      update: bytesToBase64(
        Y.encodeStateAsUpdate(createYDocFromMarkdown("## Late")),
      ),
    });
    channel().handlers.onJoined({
      isJoined: false,
      refusal: PostmortemDocumentRefusal.Failed,
    });
    channel().handlers.onDisconnected();
    await advance(DocumentSyncSession.RETRY_DELAY_MS * 2);

    expect(states.length).toBe(before);
    expect(yDocToMarkdown(session.document)).toBe("");
    expect(channel().joins).toBe(1);

    // Closing twice is closing once.
    expect((): void => {
      session.destroy();
    }).not.toThrow();
  });

  test("an edit kept after the page closed changes nothing on it", async () => {
    server.isHoldingAnswers = true;
    const { session, channel, states } = startSession();
    await server.answerHeld();

    type(session, "Sent as the page closed.");
    await advance(DocumentSyncSession.SEND_DELAY_MS);
    expect(channel().sentUpdates).toHaveLength(1);
    const before: number = states.length;

    session.destroy();
    await server.answerHeld();

    expect(states.length).toBe(before);
  });

  test("a page started twice opens one channel; a page closed is not started again", () => {
    const { session } = startSession();
    session.start();
    expect(server.channels).toHaveLength(1);

    session.destroy();
    session.start();
    expect(server.channels).toHaveLength(1);
  });

  test("a listener that stops listening hears nothing more", async () => {
    const session: DocumentSyncSession = new DocumentSyncSession({
      transport: server.transport(),
      person: PERSON,
    });
    sessions.push(session);
    const heard: Array<DocumentSyncStatus> = [];
    const stop: () => void = session.subscribe(
      (state: DocumentSyncState): void => {
        heard.push(state.status);
      },
    );

    session.start();
    await flush();
    stop();
    type(session, "Unheard.");
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(heard).toEqual([DocumentSyncStatus.Saved]);
  });
});

describe("two pages writing at once", () => {
  test("end with the same document as the server, everyone's words in it", async () => {
    serverWrites("Summary. ");
    const alice: ReturnType<typeof startSession> = startSession();
    const bob: ReturnType<typeof startSession> = startSession();
    await flush();

    // Both type at once, before either hears the other.
    server.isHoldingAnswers = true;
    type(alice.session, "Alice: the disk filled up. ");
    type(bob.session, "Bob: WAL archiving was off. ");
    await advance(DocumentSyncSession.SEND_DELAY_MS);
    type(alice.session, "Alice again.");
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    server.isHoldingAnswers = false;
    await server.answerHeld();
    await advance(DocumentSyncSession.SEND_DELAY_MS * 2);

    expect(textOf(alice.session)).toBe(server.text());
    expect(textOf(bob.session)).toBe(server.text());
    expect(server.text()).toContain("Summary.");
    expect(server.text()).toContain("Alice: the disk filled up.");
    expect(server.text()).toContain("Alice again.");
    expect(server.text()).toContain("Bob: WAL archiving was off.");

    for (const page of [alice, bob]) {
      expect(page.session.getState()).toMatchObject({
        status: DocumentSyncStatus.Saved,
        hasUnsavedChanges: false,
      });
    }
  });

  test("one of them offline for a while: still the same document once it is back", async () => {
    const alice: ReturnType<typeof startSession> = startSession();
    const bob: ReturnType<typeof startSession> = startSession();
    await flush();

    bob.channel().disconnect();

    type(alice.session, "Alice wrote this while Bob was away. ");
    type(bob.session, "Bob wrote this on the train. ");
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(textOf(bob.session)).toBe("Bob wrote this on the train. ");

    bob.channel().reconnect();
    await flush();
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    expect(textOf(alice.session)).toBe(server.text());
    expect(textOf(bob.session)).toBe(server.text());
    expect(server.text()).toContain("Alice wrote this while Bob was away.");
    expect(server.text()).toContain("Bob wrote this on the train.");
  });

  test("a postmortem written in the editor's own form converges too", async () => {
    server.document = createYDocFromMarkdown(
      "## Summary\n\nThe disk filled up.",
    );
    const alice: ReturnType<typeof startSession> = startSession();
    const bob: ReturnType<typeof startSession> = startSession();
    await flush();

    applyMarkdownToYDoc({
      document: alice.session.document,
      markdown:
        "## Summary\n\nThe disk filled up.\n\n## Timeline\n\n09:12 UTC.",
      origin: "editor",
    });
    applyMarkdownToYDoc({
      document: bob.session.document,
      markdown:
        "## Summary\n\nThe disk filled up.\n\n## Action items\n\n- [ ] Alert at 80%.",
      origin: "editor",
    });
    await advance(DocumentSyncSession.SEND_DELAY_MS);
    await advance(DocumentSyncSession.SEND_DELAY_MS);

    const markdown: string = yDocToMarkdown(server.document);
    expect(yDocToMarkdown(alice.session.document)).toBe(markdown);
    expect(yDocToMarkdown(bob.session.document)).toBe(markdown);
    expect(markdown).toContain("## Timeline");
    expect(markdown).toContain("## Action items");
  });
});
