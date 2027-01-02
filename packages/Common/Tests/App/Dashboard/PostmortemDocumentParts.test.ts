import {
  countDiffChanges,
  DiffLine,
  DiffLineKind,
  diffLines,
  MAX_DIFF_CELLS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemVersionDiff";
import {
  groupCommentThreads,
  hasSameThreadOrder,
  keepUnchangedThreads,
  PostmortemCommentThread,
  PostmortemCommentThreads,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemCommentThreads";
import { POSTMORTEM_COMMENT_SELECT } from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/usePostmortemComments";
import {
  getMentionedUserIds,
  getMentionQuery,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemCommentComposer";
import {
  getNoteSummary,
  getPostmortemKeyFacts,
  getStructuredTemplateBlocks,
  getTimelineTable,
  POSTMORTEM_TEMPLATE_SECTIONS,
  PostmortemKeyFacts,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemDocumentContent";
import { getPostmortemSlashCommands } from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemSlashCommands";
import {
  INCIDENT_POSTMORTEM_FORM_FIELDS,
  INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/IncidentPostmortemForm";
import IncidentPostmortemComment from "../../../Models/DatabaseModels/IncidentPostmortemComment";
import Incident from "../../../Models/DatabaseModels/Incident";
import User from "../../../Models/DatabaseModels/User";
import ObjectID from "../../../Types/ObjectID";
import Fields from "../../../UI/Components/Forms/Types/Fields";
import { SlashCommandItem } from "../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import { getGlobalTranslator } from "../../../UI/Utils/TranslateTemplate";
import { documentToMarkdown } from "../../../Utils/CollaborativeDocument/DocumentToMarkdown";
import {
  createDocument,
  DocumentNode,
} from "../../../Utils/CollaborativeDocument/DocumentJson";
import { describe, expect, test } from "@jest/globals";
import { FastestRun, fastestRun } from "../../Helpers/FastestRun";

/*
 * The pure parts of the postmortem written together: comparing versions,
 * threading comments, reading @mentions, the blocks the editor inserts, the
 * facts above the postmortem, the "/" menu, and the Publishing form.
 */

describe("comparing two versions, line by line", () => {
  test("lines kept, removed and added, in the order a reader reads them", () => {
    const lines: Array<DiffLine> = diffLines(
      "## Summary\nThe disk filled.\n## Impact",
      "## Summary\nThe primary disk filled.\n## Impact\nCheckouts failed.",
    );

    expect(lines).toEqual([
      { kind: DiffLineKind.Same, text: "## Summary" },
      { kind: DiffLineKind.Removed, text: "The disk filled." },
      { kind: DiffLineKind.Added, text: "The primary disk filled." },
      { kind: DiffLineKind.Same, text: "## Impact" },
      { kind: DiffLineKind.Added, text: "Checkouts failed." },
    ]);
    expect(countDiffChanges(lines)).toEqual({ added: 2, removed: 1 });
  });

  test("the same text is no change; Windows line endings read as the same lines", () => {
    const lines: Array<DiffLine> = diffLines("a\r\nb", "a\nb");

    expect(
      lines.every((line: DiffLine): boolean => {
        return line.kind === DiffLineKind.Same;
      }),
    ).toBe(true);
    expect(countDiffChanges(lines)).toEqual({ added: 0, removed: 0 });
  });

  test("from nothing, every line is added; to nothing, every line removed", () => {
    expect(countDiffChanges(diffLines("", "a\nb"))).toEqual({
      added: 2,
      removed: 0,
    });
    expect(countDiffChanges(diffLines("a\nb", ""))).toEqual({
      added: 0,
      removed: 2,
    });
  });

  test("blank lines come and go with their paragraphs: not counted as changes", () => {
    const lines: Array<DiffLine> = diffLines(
      "## Stored note\n\nWhat we told the customer.",
      "## Stored note",
    );

    expect(
      lines.filter((line: DiffLine): boolean => {
        return line.kind === DiffLineKind.Removed;
      }),
    ).toHaveLength(2);
    expect(countDiffChanges(lines)).toEqual({ added: 0, removed: 1 });
  });

  test("two versions too long to compare in time read as the one replaced by the other", () => {
    const side: number = Math.ceil(Math.sqrt(MAX_DIFF_CELLS)) + 10;
    const before: string = Array.from(
      { length: side },
      (_: unknown, index: number): string => {
        return `old ${index}`;
      },
    ).join("\n");
    const after: string = Array.from(
      { length: side },
      (_: unknown, index: number): string => {
        return `new ${index}`;
      },
    ).join("\n");

    const lines: Array<DiffLine> = diffLines(before, after);

    expect(countDiffChanges(lines)).toEqual({ added: side, removed: side });
    expect(lines[0]!.kind).toBe(DiffLineKind.Removed);
    expect(lines[lines.length - 1]!.kind).toBe(DiffLineKind.Added);
  });
});

const comment: (data: {
  id: string;
  threadId?: string;
  isResolved?: boolean;
  createdAt: string;
  resolvedAt?: string;
}) => IncidentPostmortemComment = (data: {
  id: string;
  threadId?: string;
  isResolved?: boolean;
  createdAt: string;
  resolvedAt?: string;
}): IncidentPostmortemComment => {
  const model: IncidentPostmortemComment = new IncidentPostmortemComment();
  model._id = data.id;
  model.createdAt = new Date(data.createdAt);
  model.isResolved = Boolean(data.isResolved);

  if (data.threadId) {
    model.threadId = data.threadId as never;
  }

  if (data.resolvedAt) {
    model.resolvedAt = new Date(data.resolvedAt);
  }

  return model;
};

const ids: (threads: Array<PostmortemCommentThread>) => Array<string> = (
  threads: Array<PostmortemCommentThread>,
): Array<string> => {
  return threads.map((thread: PostmortemCommentThread): string => {
    return String(thread.root._id);
  });
};

describe("the comments, as threads", () => {
  const A: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
  const B: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
  const C: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
  const D: string = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

  test("open threads on words come in the order the words come, then the ones on the whole postmortem by age", () => {
    const threads: PostmortemCommentThreads = groupCommentThreads({
      comments: [
        comment({ id: A, createdAt: "2026-12-01T10:00:00Z" }),
        comment({ id: B, createdAt: "2026-12-01T09:00:00Z" }),
        comment({ id: C, createdAt: "2026-12-01T11:00:00Z" }),
        comment({ id: D, createdAt: "2026-12-01T08:00:00Z" }),
      ],
      positions: new Map<string, number>([
        [C, 5],
        [A, 40],
      ]),
    });

    expect(ids(threads.open)).toEqual([C, A, D, B]);
    expect(threads.open[0]!.position).toBe(5);
    expect(threads.open[2]!.position).toBeNull();
  });

  test("replies join their thread, oldest first; a reply whose thread is gone is gone too", () => {
    const threads: PostmortemCommentThreads = groupCommentThreads({
      comments: [
        comment({ id: A, createdAt: "2026-12-01T10:00:00Z" }),
        comment({
          id: C,
          threadId: A,
          createdAt: "2026-12-01T10:30:00Z",
        }),
        comment({
          id: B,
          threadId: A,
          createdAt: "2026-12-01T10:10:00Z",
        }),
        comment({
          id: D,
          threadId: "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
          createdAt: "2026-12-01T10:20:00Z",
        }),
      ],
      positions: new Map<string, number>(),
    });

    expect(threads.open).toHaveLength(1);
    expect(
      threads.open[0]!.replies.map(
        (reply: IncidentPostmortemComment): string => {
          return String(reply._id);
        },
      ),
    ).toEqual([B, C]);
  });

  test("resolved threads are apart, the most recently resolved first", () => {
    const threads: PostmortemCommentThreads = groupCommentThreads({
      comments: [
        comment({
          id: A,
          isResolved: true,
          createdAt: "2026-12-01T08:00:00Z",
          resolvedAt: "2026-12-01T12:00:00Z",
        }),
        comment({
          id: B,
          isResolved: true,
          createdAt: "2026-12-01T09:00:00Z",
          resolvedAt: "2026-12-01T13:00:00Z",
        }),
        comment({ id: C, createdAt: "2026-12-01T10:00:00Z" }),
      ],
      positions: new Map<string, number>(),
    });

    expect(ids(threads.open)).toEqual([C]);
    expect(ids(threads.resolved)).toEqual([B, A]);
  });
});

/*
 * With 200 threads beside it, every letter typed in a postmortem - by anyone
 * - drew all of them again, and took a fifth of a second to show (#16271).
 * So the threads nobody touched stay the objects they were, however often
 * the comments are read again, and React leaves them as they are.
 */
describe("a thread nobody touched stays the one it was", () => {
  const A: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
  const B: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
  const REPLY: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
  const ALICE: string = "66666666-6666-4666-8666-666666666660";
  const BOB: string = "99999999-9999-4999-8999-999999999991";

  const user: (id: string, name: string) => User = (
    id: string,
    name: string,
  ): User => {
    const person: User = new User();
    person._id = id;
    person.name = name as never;
    return person;
  };

  type Change = (comment: IncidentPostmortemComment) => void;

  // The discussion as the server sends it, new objects each time: thread A with a reply, and thread B.
  const read: (data?: {
    root?: Change;
    reply?: Change;
    positions?: Array<[string, number]>;
  }) => PostmortemCommentThreads = (data?: {
    root?: Change;
    reply?: Change;
    positions?: Array<[string, number]>;
  }): PostmortemCommentThreads => {
    const comments: Array<IncidentPostmortemComment> = [
      comment({ id: A, createdAt: "2026-12-01T10:00:00Z" }),
      comment({ id: REPLY, threadId: A, createdAt: "2026-12-01T10:30:00Z" }),
      comment({ id: B, createdAt: "2026-12-01T11:00:00Z" }),
    ];

    for (const one of comments) {
      one.note = `What ${String(one._id).slice(0, 1)} says`;
      one.createdByUserId = new ObjectID(ALICE);
      one.createdByUser = user(ALICE, "Alice Smith");
      one.mentionedUserIds = [BOB];
    }

    comments[0]!.quotedText = "the disk filled up";
    data?.root?.(comments[0]!);
    data?.reply?.(comments[1]!);

    return groupCommentThreads({
      comments: comments,
      positions: new Map<string, number>(
        data?.positions || [
          [A, 5],
          [B, 40],
        ],
      ),
    });
  };

  // What changes when each of the things read about a comment does; null for what no thread shows.
  const CHANGES: Record<string, Change | null> = {
    _id: (one: IncidentPostmortemComment): void => {
      one._id = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
    },
    // The panel is one incident's.
    incidentId: null,
    // Which thread a comment is in: another thread, and that is seen by its replies.
    threadId: null,
    note: (one: IncidentPostmortemComment): void => {
      one.note = "What it says now";
    },
    quotedText: (one: IncidentPostmortemComment): void => {
      one.quotedText = "the primary disk filled up";
    },
    mentionedUserIds: (one: IncidentPostmortemComment): void => {
      one.mentionedUserIds = [BOB, ALICE];
    },
    isResolved: (one: IncidentPostmortemComment): void => {
      one.isResolved = !one.isResolved;
    },
    resolvedAt: (one: IncidentPostmortemComment): void => {
      one.resolvedAt = new Date("2026-12-02T08:00:00Z");
    },
    resolvedByUser: (one: IncidentPostmortemComment): void => {
      one.resolvedByUser = user(BOB, "Bob Jones");
    },
    editedAt: (one: IncidentPostmortemComment): void => {
      one.editedAt = new Date("2026-12-02T08:00:00Z");
    },
    createdAt: (one: IncidentPostmortemComment): void => {
      one.createdAt = new Date("2026-12-01T10:15:00Z");
    },
    createdByUserId: (one: IncidentPostmortemComment): void => {
      one.createdByUserId = new ObjectID(BOB);
    },
    createdByUser: (one: IncidentPostmortemComment): void => {
      one.createdByUser = user(ALICE, "Alice Jones");
    },
  };

  test("read again as they were, they are the same objects; the first time, the ones read", () => {
    const first: PostmortemCommentThreads = read();
    const kept: PostmortemCommentThreads = keepUnchangedThreads(first, read());

    expect(kept.open).toHaveLength(2);
    expect(kept.open[0]).toBe(first.open[0]);
    expect(kept.open[1]).toBe(first.open[1]);

    const none: PostmortemCommentThreads = { open: [], resolved: [] };

    expect(keepUnchangedThreads(none, first).open[0]).toBe(first.open[0]);
    expect(keepUnchangedThreads(first, none)).toEqual(none);
  });

  test("everything read about a comment says whether a thread shows it", () => {
    /*
     * A thing added to what is read and not to what is compared would change
     * on the server and stay as it was on the page: add it to getContents
     * (PostmortemCommentThreads.ts) and here.
     */
    expect(Object.keys(CHANGES).sort()).toEqual(
      Object.keys(POSTMORTEM_COMMENT_SELECT).sort(),
    );
  });

  test.each(
    Object.keys(CHANGES).filter((key: string): boolean => {
      return CHANGES[key] !== null;
    }),
  )(
    "a comment's %s changed: its thread is the new one, the other stays",
    (key: string) => {
      const before: PostmortemCommentThreads = read();

      for (const where of ["root", "reply"]) {
        const now: PostmortemCommentThreads = read({
          [where]: CHANGES[key]!,
        });
        const kept: PostmortemCommentThreads = keepUnchangedThreads(
          before,
          now,
        );
        const threadA: PostmortemCommentThread = [
          ...kept.open,
          ...kept.resolved,
        ].find((thread: PostmortemCommentThread): boolean => {
          return String(thread.root._id) !== B;
        })!;
        const threadB: PostmortemCommentThread = kept.open.find(
          (thread: PostmortemCommentThread): boolean => {
            return String(thread.root._id) === B;
          },
        )!;

        expect([...before.open, ...before.resolved]).not.toContain(threadA);
        expect(threadB).toBe(before.open[1]);
      }
    },
  );

  test("a reply more or a reply less is a change", () => {
    const before: PostmortemCommentThreads = read();
    const without: PostmortemCommentThreads = read();
    without.open[0]!.replies = [];

    expect(keepUnchangedThreads(before, without).open[0]).toBe(without.open[0]);
    expect(keepUnchangedThreads(without, before).open[0]).toBe(before.open[0]);
  });

  test("its words moved: it stays, in its new place among the others; its words deleted: it changed", () => {
    const before: PostmortemCommentThreads = read();
    const moved: PostmortemCommentThreads = keepUnchangedThreads(
      before,
      read({
        positions: [
          [B, 7],
          [A, 90],
        ],
      }),
    );

    expect(moved.open).toEqual([before.open[1], before.open[0]]);
    expect(moved.open[0]).toBe(before.open[1]);
    expect(moved.open[1]).toBe(before.open[0]);

    // Its quote is no way to its words any more.
    const deleted: PostmortemCommentThreads = keepUnchangedThreads(
      before,
      read({ positions: [[B, 7]] }),
    );

    expect(deleted.open[0]).toBe(before.open[1]);
    expect(deleted.open[1]).not.toBe(before.open[0]);
    expect(deleted.open[1]!.position).toBeNull();
  });

  test("words that only moved keep the threads' order; words added, deleted or moved past others do not", () => {
    const now: ReadonlyMap<string, number> = new Map<string, number>([
      [A, 5],
      [B, 40],
    ]);
    const same: (positions: Array<[string, number]>) => boolean = (
      positions: Array<[string, number]>,
    ): boolean => {
      return hasSameThreadOrder(now, new Map<string, number>(positions));
    };

    // A letter typed before both of them, or between them.
    expect(
      same([
        [A, 6],
        [B, 41],
      ]),
    ).toBe(true);
    expect(
      same([
        [B, 41],
        [A, 5],
      ]),
    ).toBe(true);
    expect(
      same([
        [A, 50],
        [B, 41],
      ]),
    ).toBe(false);
    expect(same([[A, 5]])).toBe(false);
    expect(
      same([
        [A, 5],
        [REPLY, 40],
      ]),
    ).toBe(false);
    expect(
      same([
        [A, 5],
        [B, 40],
        [REPLY, 60],
      ]),
    ).toBe(false);
    expect(
      hasSameThreadOrder(new Map<string, number>(), new Map<string, number>()),
    ).toBe(true);
  });
});

describe("@mentions in a comment", () => {
  test("the name being typed after an @ at the start or after a space", () => {
    expect(getMentionQuery("Thanks @Ali")).toBe("Ali");
    expect(getMentionQuery("@")).toBe("");
    expect(getMentionQuery("@Alice Sm")).toBe("Alice Sm");
  });

  test("no mention in an email address, across lines, or past a name's length", () => {
    expect(getMentionQuery("mail alice@example")).toBeNull();
    expect(getMentionQuery("@Alice\nhello")).toBeNull();
    expect(getMentionQuery("@one two three four")).toBeNull();
    expect(getMentionQuery("no at sign")).toBeNull();
  });

  test("only the people still named in the text are mentioned, once each", () => {
    const alice: { id: string; label: string } = {
      id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
      label: "Alice Smith",
    };
    const bob: { id: string; label: string } = {
      id: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
      label: "Bob Jones",
    };

    expect(
      getMentionedUserIds("@Alice Smith, can you check? cc @Alice Smith", [
        alice,
        bob,
        alice,
      ]),
    ).toEqual([alice.id]);
  });
});

describe("what the editor puts into the postmortem", () => {
  test("its sections, each a heading with a line saying what goes there", () => {
    const blocks: Array<DocumentNode> = getStructuredTemplateBlocks(
      getGlobalTranslator(),
    );
    const markdown: string = documentToMarkdown(createDocument(blocks));

    expect(blocks).toHaveLength(POSTMORTEM_TEMPLATE_SECTIONS.length * 2);
    for (const section of POSTMORTEM_TEMPLATE_SECTIONS) {
      expect(markdown).toContain(`## ${section.heading}`);
    }
    // The prompt under each heading is a hint, in italics: to write over.
    expect(blocks[1]!.content![0]!.marks).toEqual([{ type: "italic" }]);
  });

  test("the timeline as a table, oldest first, each event on one line", () => {
    const table: DocumentNode | null = getTimelineTable({
      events: [
        { at: new Date("2026-11-30T10:30:00Z"), text: "Moved to Resolved" },
        {
          at: new Date("2026-11-30T09:00:00Z"),
          text: "Moved to Identified\n\n  with  spaces",
        },
        { at: new Date("invalid"), text: "No time" },
        { at: new Date("2026-11-30T09:30:00Z"), text: "   " },
      ],
      timeHeading: "Time",
      eventHeading: "Event",
      formatTime: (date: Date): string => {
        return date.toISOString().slice(11, 16);
      },
    });

    expect(documentToMarkdown(createDocument([table!]))).toBe(
      [
        "| Time | Event |",
        "| --- | --- |",
        "| 09:00 | Moved to Identified with spaces |",
        "| 10:30 | Moved to Resolved |",
      ].join("\n"),
    );
  });

  test("no events, no table; never more rows than asked", () => {
    expect(
      getTimelineTable({
        events: [],
        timeHeading: "Time",
        eventHeading: "Event",
        formatTime: String,
      }),
    ).toBeNull();

    const table: DocumentNode | null = getTimelineTable({
      events: Array.from({ length: 10 }, (_: unknown, index: number) => {
        return { at: new Date(Date.UTC(2026, 0, 1, index)), text: `e${index}` };
      }),
      timeHeading: "Time",
      eventHeading: "Event",
      formatTime: String,
      maxRows: 3,
    });

    // A header row and three events.
    expect(table!.content).toHaveLength(4);
  });

  test("a note's first line, as plain words, for the timeline", () => {
    expect(
      getNoteSummary("\n\n## **Paged** the [on-call](https://x.y)\nmore"),
    ).toBe("Paged the on-call");
    expect(getNoteSummary("- [ ] item")).toBe("[ ] item");
    expect(getNoteSummary(null)).toBe("");
    expect(getNoteSummary("x".repeat(300)).length).toBe(160);
    expect(getNoteSummary("![a](b) [c](d) [e] [f](g")).toBe("a c [e] [f](g");
  });

  test("a note's first line is read in time in line with its length", () => {
    for (const unit of ["[", "![", "[a]("]) {
      const note: string = unit.repeat(400000 / unit.length);
      const timed: FastestRun<string> = fastestRun({
        run: (): string => {
          return getNoteSummary(note);
        },
        limitInMs: 2000,
      });

      expect(timed.inMs).toBeLessThan(2000);
      expect(timed.result.startsWith(unit)).toBe(true);
    }
  });
});

describe("the facts above the postmortem", () => {
  const ACKNOWLEDGED: string = "acknowledged";
  const RESOLVED: string = "resolved";

  test("started when declared; acknowledged and resolved the first time each state came", () => {
    const facts: PostmortemKeyFacts = getPostmortemKeyFacts({
      declaredAt: new Date("2026-11-30T09:00:00Z"),
      timelines: [
        { stateId: "identified", startsAt: new Date("2026-11-30T09:00:00Z") },
        { stateId: ACKNOWLEDGED, startsAt: new Date("2026-11-30T09:05:00Z") },
        { stateId: RESOLVED, startsAt: new Date("2026-11-30T10:30:00Z") },
      ],
      acknowledgedStateIds: [ACKNOWLEDGED],
      resolvedStateIds: [RESOLVED],
    });

    expect(facts.startedAt?.toISOString()).toBe("2026-11-30T09:00:00.000Z");
    expect(facts.acknowledgedAt?.toISOString()).toBe(
      "2026-11-30T09:05:00.000Z",
    );
    expect(facts.resolvedAt?.toISOString()).toBe("2026-11-30T10:30:00.000Z");
    expect(facts.isResolved).toBe(true);
    expect(facts.durationEndsAt?.toISOString()).toBe(
      "2026-11-30T10:30:00.000Z",
    );
  });

  test("still open, it has no end: its duration runs on", () => {
    const facts: PostmortemKeyFacts = getPostmortemKeyFacts({
      declaredAt: new Date("2026-11-30T09:00:00Z"),
      timelines: [
        { stateId: ACKNOWLEDGED, startsAt: new Date("2026-11-30T09:05:00Z") },
      ],
      acknowledgedStateIds: [ACKNOWLEDGED],
      resolvedStateIds: [RESOLVED],
    });

    expect(facts.isResolved).toBe(false);
    expect(facts.durationEndsAt).toBeUndefined();
    expect(facts.resolvedAt).toBeUndefined();
  });
});

describe("the editor's / menu", () => {
  test("the postmortem's own blocks come first: the timeline, then the sections", () => {
    const inserted: Array<string> = [];
    const items: Array<SlashCommandItem> = getPostmortemSlashCommands({
      insertTimeline: (): void => {
        inserted.push("timeline");
      },
      insertSections: (): void => {
        inserted.push("sections");
      },
    });

    expect(
      items.slice(0, 2).map((item: SlashCommandItem): string => {
        return item.id;
      }),
    ).toEqual(["timeline", "sections"]);

    items[0]!.run({} as never);
    items[1]!.run({} as never);

    expect(inserted).toEqual(["timeline", "sections"]);
  });

  test("every block has its own id, a title, words saying what it is, and words that find it", () => {
    const items: Array<SlashCommandItem> = getPostmortemSlashCommands({
      insertTimeline: (): void => {},
      insertSections: (): void => {},
    });
    const seen: Set<string> = new Set<string>();

    for (const item of items) {
      expect(seen.has(item.id)).toBe(false);
      seen.add(item.id);
      expect(item.title.trim()).not.toBe("");
      expect(item.description.trim()).not.toBe("");
      expect(item.keywords.length).toBeGreaterThan(0);
    }
  });
});

describe("the Publishing form", () => {
  const names: (fields: Fields<Incident>) => Array<string> = (
    fields: Fields<Incident>,
  ): Array<string> => {
    return fields.map((field: Fields<Incident>[number]): string => {
      return Object.keys(field.field || {})[0] || "";
    });
  };

  test("is the postmortem form without its note, on one page", () => {
    expect(names(INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS)).toEqual(
      names(INCIDENT_POSTMORTEM_FORM_FIELDS).filter((name: string): boolean => {
        return name !== "postmortemNote";
      }),
    );

    for (const field of INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS) {
      expect(field.stepId).toBeUndefined();
    }
  });

  test("leaves the postmortem form itself as it was", () => {
    expect(names(INCIDENT_POSTMORTEM_FORM_FIELDS)[0]).toBe("postmortemNote");
    expect(INCIDENT_POSTMORTEM_FORM_FIELDS[0]!.stepId).toBe("postmortem");
  });
});
