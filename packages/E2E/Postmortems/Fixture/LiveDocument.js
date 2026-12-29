/*
 * An incident's live postmortem, as the server keeps it, in the page: what
 * Realtime.openPostmortemDocument talks to in the fixture (#12071). A join
 * is answered with what the page is missing, an edit is kept, and every edit
 * and cursor goes to everyone else here.
 *
 * Someone else can be writing it too (collaborator=bob): Bob Jones joins,
 * his cursor shows on the page in his colour with his name, and he types a
 * sentence into the postmortem as the page watches - his edits merged into
 * the page's as the real server merges them. pasteAtTop is someone else's
 * paste: paragraphs over what the reader has got to, all at once.
 */
import * as Y from "yjs";
import * as awarenessProtocol from "y-protocols/awareness";
import {
  applyDocumentToYFragment,
  base64ToBytes,
  bytesToBase64,
  getDocumentFragment,
  yDocToMarkdown,
} from "Common/Utils/CollaborativeDocument/DocumentYjs";
import { markdownToDocument } from "Common/Utils/CollaborativeDocument/MarkdownToDocument";
import {
  PostmortemDocumentEventKind,
  PostmortemDocumentRefusal,
} from "Common/Types/Realtime/PostmortemDocumentMessages";

const OTHERS = "fixture-someone-else";

// The words a thread is on, marked as the editor marks them.
function markWords(node, words, threadId) {
  if (!node.content) {
    return false;
  }

  for (let index = 0; index < node.content.length; index++) {
    const child = node.content[index];

    if (child.type === "text" && child.text && child.text.includes(words)) {
      const at = child.text.indexOf(words);
      const pieces = [];

      if (at > 0) {
        pieces.push({ ...child, text: child.text.slice(0, at) });
      }

      pieces.push({
        ...child,
        text: words,
        marks: [
          ...(child.marks || []),
          { type: "comment", attrs: { threadId: threadId } },
        ],
      });

      if (at + words.length < child.text.length) {
        pieces.push({ ...child, text: child.text.slice(at + words.length) });
      }

      node.content.splice(index, 1, ...pieces);
      return true;
    }

    if (markWords(child, words, threadId)) {
      return true;
    }
  }

  return false;
}

// The text of the paragraph holding the words, and where they start in it.
function findText(document, words) {
  const walk = (type) => {
    for (const child of type.toArray()) {
      if (child instanceof Y.XmlText) {
        const plain = child
          .toDelta()
          .map((part) => {
            return typeof part.insert === "string" ? part.insert : "";
          })
          .join("");
        const at = plain.indexOf(words);

        if (at >= 0) {
          return { text: child, offset: at };
        }
      } else if (child instanceof Y.XmlElement) {
        const found = walk(child);

        if (found) {
          return found;
        }
      }
    }

    return null;
  };

  return walk(getDocumentFragment(document));
}

export function createLiveDocument(options) {
  const document = new Y.Doc();
  const content = markdownToDocument(options.markdown || "");

  for (const thread of options.threads || []) {
    markWords(content, thread.words, thread.threadId);
  }

  applyDocumentToYFragment({
    fragment: getDocumentFragment(document),
    document: content,
  });

  const channels = new Set();

  const broadcast = (kind, update, except) => {
    for (const channel of channels) {
      if (channel !== except && channel.isOpen) {
        channel.handlers.onEvent({ kind: kind, update: update });
      }
    }
  };

  // What Realtime.openPostmortemDocument returns.
  const open = (handlers) => {
    const channel = { handlers: handlers, isOpen: true };
    channels.add(channel);

    const join = () => {
      setTimeout(() => {
        if (!channel.isOpen) {
          return;
        }

        if (options.refusal) {
          handlers.onJoined({
            isJoined: false,
            refusal: PostmortemDocumentRefusal[options.refusal],
          });
          return;
        }

        handlers.onJoined({
          isJoined: true,
          canEdit: options.canEdit !== false,
          update: bytesToBase64(
            Y.encodeStateAsUpdate(
              document,
              base64ToBytes(handlers.getStateVector()),
            ),
          ),
          stateVector: bytesToBase64(Y.encodeStateVector(document)),
        });
      }, 60);
    };

    join();

    return {
      sendUpdate: async (update) => {
        if (options.canEdit === false) {
          return {
            isSaved: false,
            refusal: PostmortemDocumentRefusal.ReadOnly,
          };
        }

        window.__fixture.documentUpdates += 1;
        Y.applyUpdate(document, base64ToBytes(update), channel);
        broadcast(PostmortemDocumentEventKind.Update, update, channel);
        return { isSaved: true };
      },
      sendAwareness: (update) => {
        broadcast(PostmortemDocumentEventKind.Awareness, update, channel);
      },
      rejoin: join,
      close: () => {
        channel.isOpen = false;
        channels.delete(channel);
      },
    };
  };

  // Someone else on the postmortem: their own copy, kept in step with it.
  const startCollaborator = (person) => {
    const theirs = new Y.Doc();
    Y.applyUpdate(theirs, Y.encodeStateAsUpdate(document), OTHERS);

    document.on("update", (update, origin) => {
      if (origin !== OTHERS) {
        Y.applyUpdate(theirs, update, OTHERS);
      }
    });
    theirs.on("update", (update, origin) => {
      if (origin !== OTHERS) {
        Y.applyUpdate(document, update, OTHERS);
        broadcast(
          PostmortemDocumentEventKind.Update,
          bytesToBase64(update),
          null,
        );
      }
    });

    const awareness = new awarenessProtocol.Awareness(theirs);
    awareness.on("update", ({ added, updated, removed }) => {
      const changed = [...added, ...updated, ...removed];
      broadcast(
        PostmortemDocumentEventKind.Awareness,
        bytesToBase64(
          awarenessProtocol.encodeAwarenessUpdate(awareness, changed),
        ),
        null,
      );
    });

    const place = (found, offset) => {
      const position = Y.relativePositionToJSON(
        Y.createRelativePositionFromTypeIndex(found.text, offset),
      );
      awareness.setLocalStateField("cursor", {
        anchor: position,
        head: position,
      });
    };

    setTimeout(() => {
      awareness.setLocalStateField("user", {
        id: person.id,
        name: person.name,
        color: person.color,
      });

      const found = findText(theirs, person.typesAfter);

      if (!found) {
        return;
      }

      let offset = found.offset + person.typesAfter.length;
      place(found, offset);

      // A sentence, typed a few letters at a time, the cursor after each.
      const letters = Array.from(person.types);
      let index = 0;
      const typeSome = () => {
        if (index >= letters.length) {
          window.__fixture.collaboratorDone = true;
          return;
        }

        const chunk = letters.slice(index, index + 3).join("");
        found.text.insert(offset, chunk);
        offset += chunk.length;
        index += 3;
        place(found, offset);
        setTimeout(typeSome, 25);
      };

      setTimeout(typeSome, 300);
    }, 400);
  };

  const pasteAtTop = (paragraphs) => {
    const before = Y.encodeStateVector(document);

    document.transact(() => {
      getDocumentFragment(document).insert(
        0,
        paragraphs.map((words) => {
          const paragraph = new Y.XmlElement("paragraph");
          paragraph.insert(0, [new Y.XmlText(words)]);
          return paragraph;
        }),
      );
    }, OTHERS);
    broadcast(
      PostmortemDocumentEventKind.Update,
      bytesToBase64(Y.encodeStateAsUpdate(document, before)),
      null,
    );
  };

  return {
    open: open,
    startCollaborator: startCollaborator,
    pasteAtTop: pasteAtTop,
    getMarkdown: () => {
      return yDocToMarkdown(document);
    },
  };
}
