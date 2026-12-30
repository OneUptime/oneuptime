import {
  PostmortemDocumentChannel,
  PostmortemDocumentChannelHandlers,
} from "../../Utils/Realtime";
import {
  PostmortemDocumentEvent,
  PostmortemDocumentEventKind,
  PostmortemDocumentJoinAnswer,
  PostmortemDocumentRefusal,
  PostmortemDocumentUpdateAnswer,
} from "../../../Types/Realtime/PostmortemDocumentMessages";
import {
  base64ToBytes,
  bytesToBase64,
} from "../../../Utils/CollaborativeDocument/DocumentYjs";
import * as awarenessProtocol from "y-protocols/awareness";
import * as Y from "yjs";

/*
 * ONE PAGE'S COPY OF A DOCUMENT WRITTEN TOGETHER, KEPT IN STEP (#12071).
 *
 * The editor on the page edits a Yjs document; this keeps it in step with
 * everyone else's through a channel to the server (Realtime
 * .openPostmortemDocument in the Dashboard, a stand-in in the tests):
 *
 *   - Joining sends what the page holds (its state vector) and applies what
 *     the server says it is missing; then the page sends what the server is
 *     missing - edits made while offline included. Every reconnect does the
 *     same, so nothing anyone typed is lost.
 *   - Each edit made on the page is held for a moment, merged with the ones
 *     after it, and sent; one is on its way at a time. Its answer says it was
 *     kept: until then the document has unsaved changes.
 *   - The others' edits are applied as they come, and so are their cursors
 *     (y-protocols awareness), whose person the server sets.
 *
 * What the page shows about it - Saved, Saving, Offline, why it may not be
 * changed - is its state (getState, subscribe).
 */

export enum DocumentSyncStatus {
  // Joining for the first time: the document is not here yet.
  Connecting = "Connecting",
  // Every edit made here is kept by the server.
  Saved = "Saved",
  // Edits made here are on their way.
  Saving = "Saving",
  // The connection dropped: edits made now are sent once it is back.
  Offline = "Offline",
  // The server refused the document or an edit: see refusal.
  Refused = "Refused",
}

export interface DocumentSyncState {
  status: DocumentSyncStatus;
  // Whether the document holds what the server has: it was joined once.
  hasLoaded: boolean;
  // Whether the person may change it, as the server said.
  canEdit: boolean;
  refusal: PostmortemDocumentRefusal | null;
  // Edits made here that the server has not kept yet.
  hasUnsavedChanges: boolean;
}

// What the session's document and cursors are sent through.
export interface DocumentSyncTransport {
  open: (
    handlers: PostmortemDocumentChannelHandlers,
  ) => PostmortemDocumentChannel;
}

export interface DocumentSyncPerson {
  id: string;
  name: string;
  color: string;
}

// The origin of what the others did, applied here: never sent back.
export const REMOTE_ORIGIN: string = "oneuptime-remote";

// An update with nothing in it: no structs, no deletions.
const isEmptyUpdate: (update: Uint8Array) => boolean = (
  update: Uint8Array,
): boolean => {
  return (
    update.byteLength <= 2 &&
    update.every((byte: number): boolean => {
      return byte === 0;
    })
  );
};

/*
 * Whether the page holds edits the server has not seen: a client whose
 * clock here is past the server's. (Deletions are not counted by clocks:
 * the page's own count of edits not yet kept covers those.)
 */
export const hasStructsServerLacks: (
  pageStateVector: Uint8Array,
  serverStateVector: Uint8Array,
) => boolean = (
  pageStateVector: Uint8Array,
  serverStateVector: Uint8Array,
): boolean => {
  const server: Map<number, number> = Y.decodeStateVector(serverStateVector);

  for (const [client, clock] of Y.decodeStateVector(pageStateVector)) {
    if (clock > (server.get(client) || 0)) {
      return true;
    }
  }

  return false;
};

/*
 * The document as a fresh copy: content deleted since it was written is
 * gone from the copy (garbage-collected), where the page's own copy keeps
 * it for undo. What a page sends after an edit too large to keep was
 * removed again.
 */
export const compactDocument: (document: Y.Doc) => Y.Doc = (
  document: Y.Doc,
): Y.Doc => {
  const copy: Y.Doc = new Y.Doc();
  Y.applyUpdate(copy, Y.encodeStateAsUpdate(document));
  return copy;
};

// The refusals the page waits out and tries again after.
const PASSING_REFUSALS: Array<PostmortemDocumentRefusal> = [
  PostmortemDocumentRefusal.Failed,
  PostmortemDocumentRefusal.AuthenticationRequired,
  PostmortemDocumentRefusal.NotJoined,
];

export default class DocumentSyncSession {
  // How long an edit waits for the ones after it before it is sent.
  public static readonly SEND_DELAY_MS: number = 60;

  // How long a cursor waits for the moves after it before it is sent.
  public static readonly AWARENESS_DELAY_MS: number = 80;

  // How long a failed join or edit waits before it is tried again.
  public static readonly RETRY_DELAY_MS: number = 3000;

  public readonly document: Y.Doc;
  public readonly awareness: awarenessProtocol.Awareness;
  // Whose page this is, as its entry in the awareness says.
  public readonly person: DocumentSyncPerson;

  private transport: DocumentSyncTransport;
  private channel: PostmortemDocumentChannel | null = null;
  private listeners: Set<(state: DocumentSyncState) => void> = new Set();
  private state: DocumentSyncState = {
    status: DocumentSyncStatus.Connecting,
    hasLoaded: false,
    canEdit: false,
    refusal: null,
    hasUnsavedChanges: false,
  };

  private isJoined: boolean = false;
  private isDestroyed: boolean = false;
  /*
   * Edits made here that the server has not said it kept. A join sends what
   * the server is missing only while there are some: a page that only reads
   * sends nothing, however the two copies' deletions are written down.
   */
  private hasLocalChanges: boolean = false;
  /*
   * An edit too large to keep was refused. Every edit after it depends on
   * it, so it is never sent again: the next edit joins again, and sends
   * what the server is missing read off a compacted copy - the refused
   * content gone from it once it was removed here.
   */
  private mustCompact: boolean = false;
  private resyncTimer: ReturnType<typeof setTimeout> | null = null;
  private pendingUpdate: Uint8Array | null = null;
  private isSending: boolean = false;
  private sendTimer: ReturnType<typeof setTimeout> | null = null;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private awarenessTimer: ReturnType<typeof setTimeout> | null = null;
  private pendingAwarenessClients: Set<number> = new Set<number>();
  private lastHelloReplyAt: number = 0;

  public constructor(options: {
    transport: DocumentSyncTransport;
    person: DocumentSyncPerson;
    document?: Y.Doc | undefined;
  }) {
    this.transport = options.transport;
    this.document = options.document || new Y.Doc();
    this.awareness = new awarenessProtocol.Awareness(this.document);
    this.person = {
      id: options.person.id,
      name: options.person.name,
      color: options.person.color,
    };
    this.awareness.setLocalStateField("user", this.person);

    this.document.on("update", this.onDocumentUpdate);
    this.awareness.on("update", this.onAwarenessUpdate);
  }

  public start(): void {
    if (this.channel || this.isDestroyed) {
      return;
    }

    this.channel = this.transport.open({
      getStateVector: (): string => {
        return bytesToBase64(Y.encodeStateVector(this.document));
      },
      onJoined: (answer: PostmortemDocumentJoinAnswer): void => {
        this.onJoined(answer);
      },
      onEvent: (event: PostmortemDocumentEvent): void => {
        this.onEvent(event);
      },
      onDisconnected: (): void => {
        this.onDisconnected();
      },
    });
  }

  public getState(): DocumentSyncState {
    return this.state;
  }

  public subscribe(listener: (state: DocumentSyncState) => void): () => void {
    this.listeners.add(listener);

    return (): void => {
      this.listeners.delete(listener);
    };
  }

  // Leaves: the others see this page's cursor go.
  public destroy(): void {
    if (this.isDestroyed) {
      return;
    }

    this.isDestroyed = true;

    for (const timer of [
      this.sendTimer,
      this.retryTimer,
      this.awarenessTimer,
      this.resyncTimer,
    ]) {
      if (timer) {
        clearTimeout(timer);
      }
    }

    awarenessProtocol.removeAwarenessStates(
      this.awareness,
      [this.document.clientID],
      "local",
    );
    this.flushAwareness();

    this.document.off("update", this.onDocumentUpdate);
    this.awareness.off("update", this.onAwarenessUpdate);
    this.awareness.destroy();
    this.channel?.close();
    this.channel = null;
    this.listeners.clear();
  }

  // ---- joining -----------------------------------------------------------------------

  private onJoined(answer: PostmortemDocumentJoinAnswer): void {
    if (this.isDestroyed) {
      return;
    }

    if (!answer.isJoined) {
      this.isJoined = false;

      if (PASSING_REFUSALS.includes(answer.refusal)) {
        // Tried again: a reconnect joins by itself too.
        this.scheduleRetry();
        this.setState({
          status: this.state.hasLoaded
            ? DocumentSyncStatus.Offline
            : DocumentSyncStatus.Connecting,
        });
        return;
      }

      this.setState({
        status: DocumentSyncStatus.Refused,
        refusal: answer.refusal,
        canEdit: false,
      });
      return;
    }

    this.isJoined = true;

    Y.applyUpdate(this.document, base64ToBytes(answer.update), REMOTE_ORIGIN);

    const serverStateVector: Uint8Array = base64ToBytes(answer.stateVector);

    // What the server is missing: everything made here since it last heard.
    const missing: Uint8Array = Y.encodeStateAsUpdate(
      this.mustCompact ? compactDocument(this.document) : this.document,
      serverStateVector,
    );
    this.mustCompact = false;

    const hasSomethingToSend: boolean =
      (this.hasLocalChanges ||
        hasStructsServerLacks(
          Y.encodeStateVector(this.document),
          serverStateVector,
        )) &&
      !isEmptyUpdate(missing);

    this.pendingUpdate = null;

    if (answer.canEdit && hasSomethingToSend) {
      this.pendingUpdate = missing;
    }

    /*
     * Edits made here, offline, that the server will not take now: the
     * person may no longer change the postmortem. Not saved, and said so.
     */
    const isLosingEdits: boolean = !answer.canEdit && hasSomethingToSend;

    this.setState({
      hasLoaded: true,
      canEdit: answer.canEdit,
      refusal: answer.canEdit ? null : PostmortemDocumentRefusal.ReadOnly,
      status: this.pendingUpdate
        ? DocumentSyncStatus.Saving
        : isLosingEdits
          ? DocumentSyncStatus.Refused
          : DocumentSyncStatus.Saved,
      hasUnsavedChanges: Boolean(this.pendingUpdate) || isLosingEdits,
    });

    // The others see this page again at once.
    this.pendingAwarenessClients.add(this.document.clientID);
    this.flushAwareness();

    this.flushUpdates();
  }

  private onDisconnected(): void {
    if (this.isDestroyed) {
      return;
    }

    this.isJoined = false;

    // The others' cursors would go stale here: they come back as they move.
    const others: Array<number> = Array.from(
      this.awareness.getStates().keys(),
    ).filter((clientId: number): boolean => {
      return clientId !== this.document.clientID;
    });

    awarenessProtocol.removeAwarenessStates(
      this.awareness,
      others,
      REMOTE_ORIGIN,
    );

    this.setState({
      status: this.state.hasLoaded
        ? DocumentSyncStatus.Offline
        : DocumentSyncStatus.Connecting,
    });
  }

  private scheduleRetry(): void {
    if (this.retryTimer || this.isDestroyed) {
      return;
    }

    this.retryTimer = setTimeout((): void => {
      this.retryTimer = null;
      this.channel?.rejoin();
    }, DocumentSyncSession.RETRY_DELAY_MS);
  }

  // ---- what the others did -------------------------------------------------------------

  private onEvent(event: PostmortemDocumentEvent): void {
    if (this.isDestroyed) {
      return;
    }

    try {
      if (event.kind === PostmortemDocumentEventKind.Update) {
        Y.applyUpdate(
          this.document,
          base64ToBytes(event.update),
          REMOTE_ORIGIN,
        );
        return;
      }

      const before: Set<number> = new Set<number>(
        this.awareness.getStates().keys(),
      );

      awarenessProtocol.applyAwarenessUpdate(
        this.awareness,
        base64ToBytes(event.update),
        REMOTE_ORIGIN,
      );

      // Someone new is here: they see this page's cursor without waiting for it to move.
      const isSomeoneNew: boolean = Array.from(
        this.awareness.getStates().keys(),
      ).some((clientId: number): boolean => {
        return !before.has(clientId);
      });

      if (isSomeoneNew && Date.now() - this.lastHelloReplyAt > 500) {
        this.lastHelloReplyAt = Date.now();
        this.pendingAwarenessClients.add(this.document.clientID);
        this.scheduleAwareness();
      }
    } catch {
      // An event that does not apply changes nothing; the next join catches up.
    }
  }

  // ---- what this page does -------------------------------------------------------------

  private onDocumentUpdate = (update: Uint8Array, origin: unknown): void => {
    if (origin === REMOTE_ORIGIN || this.isDestroyed) {
      return;
    }

    this.hasLocalChanges = true;

    if (this.mustCompact) {
      this.setState({ hasUnsavedChanges: true });
      this.scheduleResync();
      return;
    }

    this.pendingUpdate = this.pendingUpdate
      ? Y.mergeUpdates([this.pendingUpdate, update])
      : update;

    this.setState({
      hasUnsavedChanges: true,
      status: this.isJoined
        ? DocumentSyncStatus.Saving
        : this.state.hasLoaded
          ? DocumentSyncStatus.Offline
          : DocumentSyncStatus.Connecting,
    });

    if (!this.sendTimer) {
      this.sendTimer = setTimeout((): void => {
        this.sendTimer = null;
        this.flushUpdates();
      }, DocumentSyncSession.SEND_DELAY_MS);
    }
  };

  // After a refused edit, the next edits join again once they settle.
  private scheduleResync(): void {
    if (this.resyncTimer || this.isDestroyed) {
      return;
    }

    this.resyncTimer = setTimeout((): void => {
      this.resyncTimer = null;

      if (!this.mustCompact || !this.channel) {
        return;
      }

      this.isJoined = false;
      this.setState({
        status: DocumentSyncStatus.Saving,
        refusal: null,
      });
      this.channel.rejoin();
    }, DocumentSyncSession.SEND_DELAY_MS);
  }

  // Sends what is waiting, one edit on its way at a time.
  private flushUpdates(): void {
    if (
      this.isSending ||
      !this.isJoined ||
      !this.pendingUpdate ||
      !this.channel ||
      !this.state.canEdit
    ) {
      return;
    }

    const update: Uint8Array = this.pendingUpdate;
    this.pendingUpdate = null;
    this.isSending = true;

    this.channel
      .sendUpdate(bytesToBase64(update))
      .then((answer: PostmortemDocumentUpdateAnswer): void => {
        this.isSending = false;

        if (this.isDestroyed) {
          return;
        }

        if (answer.isSaved) {
          const isDone: boolean = !this.pendingUpdate && !this.mustCompact;

          if (isDone) {
            this.hasLocalChanges = false;
          }

          this.setState({
            hasUnsavedChanges: !isDone,
            status: isDone
              ? DocumentSyncStatus.Saved
              : DocumentSyncStatus.Saving,
            refusal:
              this.state.refusal === PostmortemDocumentRefusal.TooLarge
                ? null
                : this.state.refusal,
          });
          this.flushUpdates();
          return;
        }

        if (answer.refusal === PostmortemDocumentRefusal.TooLarge) {
          /*
           * Never sent again: what was typed after it is sent, from a
           * compacted copy, by the join the next edit makes.
           */
          this.pendingUpdate = null;
          this.mustCompact = true;
          this.setState({
            refusal: PostmortemDocumentRefusal.TooLarge,
            status: DocumentSyncStatus.Refused,
            hasUnsavedChanges: true,
          });
          return;
        }

        // Not kept: it waits with whatever came after it.
        this.pendingUpdate = this.pendingUpdate
          ? Y.mergeUpdates([update, this.pendingUpdate])
          : update;

        if (answer.refusal === PostmortemDocumentRefusal.ReadOnly) {
          this.setState({
            canEdit: false,
            refusal: PostmortemDocumentRefusal.ReadOnly,
            status: DocumentSyncStatus.Refused,
          });
          return;
        }

        // A passing failure: join again, which sends what the server is missing.
        this.isJoined = false;
        this.scheduleRetry();
      })
      .catch((): void => {
        this.isSending = false;
        this.pendingUpdate = this.pendingUpdate
          ? Y.mergeUpdates([update, this.pendingUpdate])
          : update;
        this.isJoined = false;
        this.scheduleRetry();
      });
  }

  private onAwarenessUpdate = (
    changes: {
      added: Array<number>;
      updated: Array<number>;
      removed: Array<number>;
    },
    origin: unknown,
  ): void => {
    if (origin === REMOTE_ORIGIN) {
      return;
    }

    for (const clientId of [
      ...changes.added,
      ...changes.updated,
      ...changes.removed,
    ]) {
      this.pendingAwarenessClients.add(clientId);
    }

    this.scheduleAwareness();
  };

  private scheduleAwareness(): void {
    if (this.awarenessTimer || this.isDestroyed) {
      return;
    }

    this.awarenessTimer = setTimeout((): void => {
      this.awarenessTimer = null;
      this.flushAwareness();
    }, DocumentSyncSession.AWARENESS_DELAY_MS);
  }

  private flushAwareness(): void {
    if (
      !this.channel ||
      !this.isJoined ||
      this.pendingAwarenessClients.size === 0
    ) {
      return;
    }

    const clients: Array<number> = Array.from(this.pendingAwarenessClients);
    this.pendingAwarenessClients.clear();

    this.channel.sendAwareness(
      bytesToBase64(
        awarenessProtocol.encodeAwarenessUpdate(this.awareness, clients),
      ),
    );
  }

  private setState(change: Partial<DocumentSyncState>): void {
    this.state = { ...this.state, ...change };

    for (const listener of Array.from(this.listeners)) {
      listener(this.state);
    }
  }
}
