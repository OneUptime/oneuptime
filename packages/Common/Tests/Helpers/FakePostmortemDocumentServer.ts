import {
  PostmortemDocumentChannel,
  PostmortemDocumentChannelHandlers,
} from "../../UI/Utils/Realtime";
import {
  PostmortemDocumentEventKind,
  PostmortemDocumentJoinAnswer,
  PostmortemDocumentRefusal,
  PostmortemDocumentUpdateAnswer,
} from "../../Types/Realtime/PostmortemDocumentMessages";
import {
  applyMarkdownToYDoc,
  base64ToBytes,
  bytesToBase64,
  createYDocFromMarkdown,
  yDocToMarkdown,
} from "../../Utils/CollaborativeDocument/DocumentYjs";
import * as Y from "yjs";

/*
 * A POSTMORTEM'S SHARED DOCUMENT, AS THE SERVER KEEPS IT, IN MEMORY.
 *
 * What a page's DocumentSyncSession talks to in the UI tests, in place of
 * the realtime connection (Realtime.openPostmortemDocument): a join is
 * answered with what the page is missing, an edit is kept and handed to the
 * other pages, and so is a cursor. Tests make it refuse, answer slowly or
 * not at all, and write into the document as someone else would.
 */

interface OpenChannel {
  handlers: PostmortemDocumentChannelHandlers;
  isOpen: boolean;
}

export default class FakePostmortemDocumentServer {
  public readonly document: Y.Doc;
  // Whether the person on the page may change the postmortem.
  public canEdit: boolean = true;
  // A join refused with this, while set.
  public joinRefusal: PostmortemDocumentRefusal | null = null;
  // Joins are left unanswered while set, as a connection that never comes.
  public isHoldingJoins: boolean = false;
  // Every edit a page sent, as it was sent.
  public readonly updates: Array<string> = [];
  public readonly awarenessUpdates: Array<string> = [];

  private channels: Set<OpenChannel> = new Set<OpenChannel>();
  private heldJoins: Array<OpenChannel> = [];

  public constructor(markdown: string = "") {
    this.document = createYDocFromMarkdown(markdown);
  }

  public getMarkdown(): string {
    return yDocToMarkdown(this.document);
  }

  public getOpenChannelCount(): number {
    return Array.from(this.channels).filter((channel: OpenChannel): boolean => {
      return channel.isOpen;
    }).length;
  }

  // What Realtime.openPostmortemDocument would return.
  public open(
    handlers: PostmortemDocumentChannelHandlers,
  ): PostmortemDocumentChannel {
    const channel: OpenChannel = { handlers: handlers, isOpen: true };
    this.channels.add(channel);
    this.join(channel);

    return {
      sendUpdate: async (
        update: string,
      ): Promise<PostmortemDocumentUpdateAnswer> => {
        if (!channel.isOpen) {
          return {
            isSaved: false,
            refusal: PostmortemDocumentRefusal.NotJoined,
          };
        }

        if (!this.canEdit) {
          return {
            isSaved: false,
            refusal: PostmortemDocumentRefusal.ReadOnly,
          };
        }

        this.updates.push(update);
        Y.applyUpdate(this.document, base64ToBytes(update));
        this.broadcast(PostmortemDocumentEventKind.Update, update, channel);
        return { isSaved: true };
      },
      sendAwareness: (update: string): void => {
        if (!channel.isOpen) {
          return;
        }

        this.awarenessUpdates.push(update);
        this.broadcast(PostmortemDocumentEventKind.Awareness, update, channel);
      },
      rejoin: (): void => {
        if (channel.isOpen) {
          this.join(channel);
        }
      },
      close: (): void => {
        channel.isOpen = false;
        this.channels.delete(channel);
      },
    };
  }

  // The joins left unanswered, answered now.
  public releaseHeldJoins(): void {
    this.isHoldingJoins = false;
    const held: Array<OpenChannel> = this.heldJoins;
    this.heldJoins = [];

    for (const channel of held) {
      this.join(channel);
    }
  }

  // Someone else changes the postmortem to read as the Markdown.
  public writeAsSomeoneElse(markdown: string): void {
    const before: Uint8Array = Y.encodeStateVector(this.document);

    applyMarkdownToYDoc({ document: this.document, markdown: markdown });

    const update: Uint8Array = Y.encodeStateAsUpdate(this.document, before);
    this.broadcast(
      PostmortemDocumentEventKind.Update,
      bytesToBase64(update),
      null,
    );
  }

  // Someone else's cursor, as their page would send it.
  public sendAwarenessAsSomeoneElse(update: Uint8Array): void {
    this.broadcast(
      PostmortemDocumentEventKind.Awareness,
      bytesToBase64(update),
      null,
    );
  }

  // The connection drops for every page: each joins again once it is back.
  public disconnectEveryone(): void {
    for (const channel of this.channels) {
      channel.handlers.onDisconnected();
    }
  }

  private join(channel: OpenChannel): void {
    if (this.isHoldingJoins) {
      this.heldJoins.push(channel);
      return;
    }

    let answer: PostmortemDocumentJoinAnswer;

    if (this.joinRefusal) {
      answer = { isJoined: false, refusal: this.joinRefusal };
    } else {
      const pageState: Uint8Array = base64ToBytes(
        channel.handlers.getStateVector(),
      );

      answer = {
        isJoined: true,
        canEdit: this.canEdit,
        update: bytesToBase64(Y.encodeStateAsUpdate(this.document, pageState)),
        stateVector: bytesToBase64(Y.encodeStateVector(this.document)),
      };
    }

    // Answered after the page has finished opening, as the socket would.
    void Promise.resolve().then((): void => {
      if (channel.isOpen) {
        channel.handlers.onJoined(answer);
      }
    });
  }

  private broadcast(
    kind: PostmortemDocumentEventKind,
    update: string,
    except: OpenChannel | null,
  ): void {
    for (const channel of this.channels) {
      if (channel === except || !channel.isOpen) {
        continue;
      }

      channel.handlers.onEvent({ kind: kind, update: update });
    }
  }
}
