import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * The discussion beside a postmortem (#12073, #12074): its threads, open
 * ones in the order their words come and resolved ones folded away; Reply,
 * Resolve and Reopen; Edit only for whoever wrote a comment, Delete for them
 * and for the project's owners and admins; a comment on words selected in
 * the postmortem, or on all of it; @mentions picked from the project's
 * people, and only those still named when it is posted are told.
 */

const createMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();
const deleteItemMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      create: (...args: Array<unknown>): unknown => {
        return createMock(...args);
      },
      updateById: (...args: Array<unknown>): unknown => {
        return updateByIdMock(...args);
      },
      deleteItem: (...args: Array<unknown>): unknown => {
        return deleteItemMock(...args);
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

import PostmortemCommentsPanel, {
  ComponentProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemCommentsPanel";
import { PostmortemCommentsState } from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/usePostmortemComments";
import IncidentPostmortemComment from "../../../Models/DatabaseModels/IncidentPostmortemComment";
import User from "../../../Models/DatabaseModels/User";
import ObjectID from "../../../Types/ObjectID";
import { MentionCandidate } from "../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";

const WAIT: { timeout: number } = { timeout: 10000 };

const INCIDENT_ID: string = "22222222-2222-4222-8222-222222222222";
const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const ME: string = "12121212-1212-4212-8212-121212121212";
const ALICE: string = "66666666-6666-4666-8666-666666666660";
const BOB: string = "99999999-9999-4999-8999-999999999991";

const THREAD_ON_WORDS: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const THREAD_ON_ALL: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const MY_REPLY: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const RESOLVED_THREAD: string = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const NEW_COMMENT: string = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";

interface Written {
  id: string;
  note: string;
  by: string;
  byName: string;
  threadId?: string;
  quotedText?: string;
  isResolved?: boolean;
  resolvedAt?: string;
  createdAt: string;
  mentionedUserIds?: Array<string>;
}

const write: (data: Written) => IncidentPostmortemComment = (
  data: Written,
): IncidentPostmortemComment => {
  const comment: IncidentPostmortemComment = new IncidentPostmortemComment();
  comment._id = data.id;
  comment.note = data.note;
  comment.createdAt = new Date(data.createdAt);
  comment.createdByUserId = new ObjectID(data.by);
  const user: User = new User();
  user._id = data.by;
  user.name = data.byName as never;
  comment.createdByUser = user;
  comment.isResolved = Boolean(data.isResolved);
  comment.mentionedUserIds = data.mentionedUserIds || [];

  if (data.threadId) {
    comment.threadId = new ObjectID(data.threadId);
  }

  if (data.quotedText) {
    comment.quotedText = data.quotedText;
  }

  if (data.resolvedAt) {
    comment.resolvedAt = new Date(data.resolvedAt);
    const resolver: User = new User();
    resolver._id = ALICE;
    resolver.name = "Alice Smith" as never;
    comment.resolvedByUser = resolver;
  }

  return comment;
};

const DISCUSSION: Array<IncidentPostmortemComment> = [
  write({
    id: THREAD_ON_ALL,
    note: "Should we share this with the customer?",
    by: ALICE,
    byName: "Alice Smith",
    createdAt: "2026-12-01T08:00:00Z",
  }),
  write({
    id: THREAD_ON_WORDS,
    note: "Was this the only node affected?",
    by: ALICE,
    byName: "Alice Smith",
    quotedText: "The primary disk filled up",
    createdAt: "2026-12-01T09:00:00Z",
  }),
  write({
    id: MY_REPLY,
    note: "Yes, only the primary.",
    by: ME,
    byName: "Morgan Lee",
    threadId: THREAD_ON_WORDS,
    createdAt: "2026-12-01T09:30:00Z",
    mentionedUserIds: [ALICE],
  }),
  write({
    id: RESOLVED_THREAD,
    note: "Typo in the summary.",
    by: BOB,
    byName: "Bob Jones",
    isResolved: true,
    resolvedAt: "2026-12-01T11:00:00Z",
    createdAt: "2026-12-01T07:00:00Z",
  }),
];

const PEOPLE: Array<MentionCandidate> = [
  { id: ALICE, label: "Alice Smith", detail: "alice@example.com" },
  { id: BOB, label: "Bob Jones", detail: "bob@example.com" },
];

const reloadMock: MockFunction = getJestMockFunction();
const onSelectThreadMock: MockFunction = getJestMockFunction();
const onPendingQuoteDoneMock: MockFunction = getJestMockFunction();

// The panel as the page draws it, given what a test changes; rerendered as the page would.
const panelOf: (overrides?: Partial<ComponentProps>) => React.ReactElement = (
  overrides: Partial<ComponentProps> = {},
): React.ReactElement => {
  const comments: PostmortemCommentsState = {
    comments: DISCUSSION,
    hasLoaded: true,
    error: "",
    reload: async (): Promise<void> => {
      await reloadMock();
    },
  };

  return (
    <PostmortemCommentsPanel
      incidentId={new ObjectID(INCIDENT_ID)}
      projectId={new ObjectID(PROJECT_ID)}
      comments={comments}
      // The thread on words is where its words are; the other is on all of it.
      positions={new Map<string, number>([[THREAD_ON_WORDS, 12]])}
      activeThreadId={null}
      onSelectThread={(threadId: string | null): void => {
        onSelectThreadMock(threadId);
      }}
      pendingQuote={null}
      onPendingQuoteDone={(threadId: string | null): void => {
        onPendingQuoteDoneMock(threadId);
      }}
      canComment={true}
      canResolve={true}
      isModerator={false}
      currentUserId={ME}
      getMentionCandidates={async (
        query: string,
      ): Promise<Array<MentionCandidate>> => {
        return PEOPLE.filter((person: MentionCandidate): boolean => {
          return person.label.toLowerCase().startsWith(query.toLowerCase());
        });
      }}
      {...overrides}
    />
  );
};

const renderPanel: (overrides?: Partial<ComponentProps>) => RenderResult = (
  overrides: Partial<ComponentProps> = {},
): RenderResult => {
  return render(panelOf(overrides));
};

const threadOf: (threadId: string) => HTMLElement = (
  threadId: string,
): HTMLElement => {
  return screen
    .getAllByTestId("postmortem-comment-thread")
    .find((thread: HTMLElement): boolean => {
      return thread.getAttribute("data-thread-id") === threadId;
    })!;
};

beforeEach(() => {
  createMock.mockReset();
  createMock.mockResolvedValue({ data: { _id: NEW_COMMENT } });
  updateByIdMock.mockReset();
  updateByIdMock.mockResolvedValue({});
  deleteItemMock.mockReset();
  deleteItemMock.mockResolvedValue({});
  reloadMock.mockReset();
  reloadMock.mockResolvedValue(undefined);
  onSelectThreadMock.mockReset();
  onPendingQuoteDoneMock.mockReset();
});

afterEach(() => {
  cleanup();
});

describe("the threads", () => {
  test("open ones on words first, in the order the words come, then ones on the whole postmortem; resolved ones folded", async () => {
    renderPanel();

    // Each comment reads as Markdown, drawn once its viewer has loaded.
    await screen.findByText(/Yes, only the primary\./, {}, WAIT);

    const open: HTMLElement = screen.getByTestId("postmortem-open-threads");
    const threads: Array<string | null> = within(open)
      .getAllByTestId("postmortem-comment-thread")
      .map((thread: HTMLElement): string | null => {
        return thread.getAttribute("data-thread-id");
      });

    expect(threads).toEqual([THREAD_ON_WORDS, THREAD_ON_ALL]);
    expect(screen.getByText("2 open threads")).toBeInTheDocument();
    // The thread on words quotes them; its reply is under it.
    expect(
      within(threadOf(THREAD_ON_WORDS)).getByTestId("postmortem-comment-quote"),
    ).toHaveTextContent("The primary disk filled up");
    expect(
      within(threadOf(THREAD_ON_WORDS)).getByText(/Yes, only the primary\./),
    ).toBeInTheDocument();
    // Resolved ones are not shown until asked for.
    expect(screen.queryByText("Typo in the summary.")).toBeNull();

    fireEvent.click(screen.getByText("Show resolved threads"));

    const resolved: HTMLElement = screen.getByTestId(
      "postmortem-resolved-threads",
    );

    expect(
      await within(resolved).findByText(/Typo in the summary\./, {}, WAIT),
    ).toBeVisible();
    expect(
      within(resolved).getByText("Resolved by Alice Smith"),
    ).toBeInTheDocument();
  });

  test("pressing a thread's quote shows its words in the postmortem - again, while it is the open one (#13590)", () => {
    const panel: RenderResult = renderPanel();

    fireEvent.click(
      within(threadOf(THREAD_ON_WORDS)).getByTestId("postmortem-comment-quote"),
    );

    expect(onSelectThreadMock).toHaveBeenCalledTimes(1);
    expect(onSelectThreadMock).toHaveBeenLastCalledWith(THREAD_ON_WORDS);

    panel.rerender(panelOf({ activeThreadId: THREAD_ON_WORDS }));

    expect(threadOf(THREAD_ON_WORDS)).toHaveAttribute("data-active", "true");

    /*
     * Scrolled away from the words, the reader presses it again: they are
     * shown again, not let go - a second press used to let them go, and
     * right after posting a comment, its thread already open, the first did.
     */
    fireEvent.click(
      within(threadOf(THREAD_ON_WORDS)).getByTestId("postmortem-comment-quote"),
    );

    expect(onSelectThreadMock).toHaveBeenCalledTimes(2);
    expect(onSelectThreadMock).toHaveBeenLastCalledWith(THREAD_ON_WORDS);
    expect(onSelectThreadMock).not.toHaveBeenCalledWith(null);
  });

  test("pressing anywhere on a thread on words shows them: what its comments say, who wrote them, the room around them (#13590)", async () => {
    renderPanel();

    const thread: HTMLElement = threadOf(THREAD_ON_WORDS);

    // It says it can be pressed, and its quote lights up with it under the pointer.
    expect(thread).toHaveClass("group", "cursor-pointer");
    expect(within(thread).getByTestId("postmortem-comment-quote")).toHaveClass(
      "group-hover:border-amber-400",
      "group-hover:text-gray-900",
    );

    fireEvent.click(
      await within(thread).findByText(
        /Was this the only node affected\?/,
        {},
        WAIT,
      ),
    );
    fireEvent.click(
      await within(thread).findByText(/Yes, only the primary\./, {}, WAIT),
    );
    fireEvent.click(within(thread).getByText("Morgan Lee"));
    fireEvent.click(thread);

    expect(onSelectThreadMock).toHaveBeenCalledTimes(4);
    expect(
      onSelectThreadMock.mock.calls.map((call: Array<unknown>): unknown => {
        return call[0];
      }),
    ).toEqual([
      THREAD_ON_WORDS,
      THREAD_ON_WORDS,
      THREAD_ON_WORDS,
      THREAD_ON_WORDS,
    ]);
  });

  test("its buttons do what they say and nothing more: Resolve, Reply, the ⋯ and what is in it (#13590)", async () => {
    renderPanel();

    const thread: HTMLElement = threadOf(THREAD_ON_WORDS);

    await act(async () => {
      fireEvent.click(within(thread).getByTestId("postmortem-comment-resolve"));
    });

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    }, WAIT);

    const mine: HTMLElement = within(thread)
      .getAllByTestId("postmortem-comment")
      .find((element: HTMLElement): boolean => {
        return element.textContent?.includes("Yes, only the primary.") || false;
      })!;

    fireEvent.click(within(mine).getByRole("button", { name: "More actions" }));
    // The ⋯'s menu is drawn over the page: its press reaches the thread only through React.
    fireEvent.click(
      await screen.findByRole("menuitem", { name: "Edit" }, WAIT),
    );

    const text: HTMLElement = await screen.findByTestId(
      "postmortem-comment-edit-text",
      {},
      WAIT,
    );

    // Writing in it, a press in the box or beside it is the writing's.
    fireEvent.click(text);
    fireEvent.click(threadOf(THREAD_ON_WORDS));
    expect(threadOf(THREAD_ON_WORDS)).not.toHaveClass("cursor-pointer");

    fireEvent.click(
      within(threadOf(THREAD_ON_WORDS)).getByTestId(
        "postmortem-comment-reply-button",
      ),
    );

    expect(onSelectThreadMock).not.toHaveBeenCalled();

    // The quote still shows the words, for the one writing about them.
    fireEvent.click(
      within(threadOf(THREAD_ON_WORDS)).getByTestId("postmortem-comment-quote"),
    );

    expect(onSelectThreadMock).toHaveBeenCalledTimes(1);
    expect(onSelectThreadMock).toHaveBeenLastCalledWith(THREAD_ON_WORDS);
  });

  test("selecting a comment's words to copy them is not a press to go to the postmortem's (#13590)", async () => {
    renderPanel();

    const words: HTMLElement = await within(
      threadOf(THREAD_ON_WORDS),
    ).findByText(/Was this the only node affected\?/, {}, WAIT);
    const range: Range = document.createRange();
    range.selectNodeContents(words);
    window.getSelection()!.removeAllRanges();
    window.getSelection()!.addRange(range);

    fireEvent.click(words);

    expect(onSelectThreadMock).not.toHaveBeenCalled();

    // Let go of, a press is a press again.
    window.getSelection()!.removeAllRanges();
    fireEvent.click(words);

    expect(onSelectThreadMock).toHaveBeenLastCalledWith(THREAD_ON_WORDS);
  });

  test("a thread with no words to go to offers none: one on the whole postmortem, and one whose words were deleted (#13590)", async () => {
    renderPanel({
      // The thread on words had its words deleted from the postmortem since.
      positions: new Map<string, number>(),
    });

    const onAll: HTMLElement = threadOf(THREAD_ON_ALL);
    const deleted: HTMLElement = threadOf(THREAD_ON_WORDS);

    expect(onAll).not.toHaveClass("cursor-pointer");
    expect(deleted).not.toHaveClass("cursor-pointer");

    fireEvent.click(
      await within(onAll).findByText(
        /Should we share this with the customer\?/,
        {},
        WAIT,
      ),
    );
    fireEvent.click(deleted);

    // Its quote is still read - as a quote, not a button that goes nowhere.
    const quote: HTMLElement = within(deleted).getByTestId(
      "postmortem-comment-quote",
    );

    expect(quote).toHaveTextContent("The primary disk filled up");
    expect(quote.tagName).toBe("P");
    expect(within(deleted).queryByRole("button", { name: /disk/ })).toBeNull();

    fireEvent.click(quote);

    expect(onSelectThreadMock).not.toHaveBeenCalled();
  });

  test("a thread pressed here is not scrolled to as well - that stopped the postmortem going to its words; one opened from its words is (#13590)", () => {
    const scrolled: Array<{ element: Element; options: unknown }> = [];
    const prototype: { scrollIntoView?: unknown } = Element.prototype as {
      scrollIntoView?: unknown;
    };
    const original: PropertyDescriptor | undefined =
      Object.getOwnPropertyDescriptor(Element.prototype, "scrollIntoView");

    prototype.scrollIntoView = function (
      this: Element,
      options?: unknown,
    ): void {
      scrolled.push({ element: this, options: options });
    };

    try {
      const panel: RenderResult = renderPanel();

      fireEvent.click(
        within(threadOf(THREAD_ON_WORDS)).getByTestId(
          "postmortem-comment-quote",
        ),
      );
      // The page opens it, as asked.
      panel.rerender(panelOf({ activeThreadId: THREAD_ON_WORDS }));

      expect(scrolled).toEqual([]);

      // Let go of, then opened by a press on its words in the postmortem.
      panel.rerender(panelOf({ activeThreadId: null }));
      panel.rerender(panelOf({ activeThreadId: THREAD_ON_WORDS }));

      expect(scrolled).toHaveLength(1);
      expect(scrolled[0]!.element).toBe(threadOf(THREAD_ON_WORDS));
      expect(scrolled[0]!.options).toEqual({
        block: "nearest",
        behavior: "smooth",
      });

      // Pressed here again, while open: still not scrolled to.
      fireEvent.click(threadOf(THREAD_ON_WORDS));
      panel.rerender(panelOf({ activeThreadId: THREAD_ON_WORDS }));

      expect(scrolled).toHaveLength(1);
    } finally {
      if (original) {
        Object.defineProperty(Element.prototype, "scrollIntoView", original);
      } else {
        delete prototype.scrollIntoView;
      }
    }
  });

  test("Resolve is drawn as the ⋯ beside it is: a bare icon, washed grey under the pointer, named for what it does (#13590)", () => {
    renderPanel();

    const mine: HTMLElement = within(threadOf(THREAD_ON_WORDS))
      .getAllByTestId("postmortem-comment")
      .find((element: HTMLElement): boolean => {
        return element.textContent?.includes("Yes, only the primary.") || false;
      })!;
    const resolve: HTMLElement = within(threadOf(THREAD_ON_WORDS)).getByTestId(
      "postmortem-comment-resolve",
    );
    const more: HTMLElement = within(mine).getByRole("button", {
      name: "More actions",
    });

    expect(resolve.tagName).toBe("BUTTON");
    expect(resolve).toHaveAttribute("type", "button");
    expect(resolve).toHaveAccessibleName("Resolve");
    expect(resolve.className).toBe(more.className);
    expect(resolve).toHaveClass("hover:bg-gray-100", "rounded-md");
  });

  test("with none at all, it says how to start one, with the box for the first comment right there", () => {
    renderPanel({
      comments: {
        comments: [],
        hasLoaded: true,
        error: "",
        reload: async (): Promise<void> => {},
      },
    });

    expect(
      screen.getByText(
        "Select words in the postmortem and press Comment, or comment on the whole postmortem.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByTestId("postmortem-comment-page-text")).toBeVisible();
    // Nothing to add to with a button of its own: the box is the way.
    expect(screen.queryByTestId("postmortem-comment-on-postmortem")).toBeNull();
  });

  test("comments that did not load say so, with a way to try again", () => {
    renderPanel({
      comments: {
        comments: [],
        hasLoaded: true,
        error: "The server is unavailable.",
        reload: async (): Promise<void> => {
          await reloadMock();
        },
      },
    });

    expect(screen.getByText("The server is unavailable.")).toBeInTheDocument();
  });
});

describe("replying and resolving", () => {
  test("a reply joins the thread, and the discussion is read again", async () => {
    renderPanel();

    fireEvent.click(
      within(threadOf(THREAD_ON_ALL)).getByTestId(
        "postmortem-comment-reply-button",
      ),
    );
    fireEvent.change(
      await screen.findByTestId("postmortem-comment-reply-text", {}, WAIT),
      { target: { value: "Yes, once it is reviewed." } },
    );

    await act(async () => {
      fireEvent.click(screen.getByTestId("postmortem-comment-reply-submit"));
    });

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(1);
    }, WAIT);

    const reply: IncidentPostmortemComment = (
      createMock.mock.calls[0]![0] as { model: IncidentPostmortemComment }
    ).model;

    expect(reply.note).toBe("Yes, once it is reviewed.");
    expect(reply.threadId?.toString()).toBe(THREAD_ON_ALL);
    expect(reply.incidentId?.toString()).toBe(INCIDENT_ID);
    expect(reply.projectId?.toString()).toBe(PROJECT_ID);
    expect(reloadMock).toHaveBeenCalled();
  });

  test("Resolve resolves the whole thread, from its first comment; Reopen opens it again", async () => {
    renderPanel();

    await act(async () => {
      fireEvent.click(
        within(threadOf(THREAD_ON_WORDS)).getByTestId(
          "postmortem-comment-resolve",
        ),
      );
    });

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    }, WAIT);

    const resolve: { id: ObjectID; data: Record<string, unknown> } =
      updateByIdMock.mock.calls[0]![0] as {
        id: ObjectID;
        data: Record<string, unknown>;
      };

    expect(resolve.id.toString()).toBe(THREAD_ON_WORDS);
    expect(resolve.data).toEqual({ isResolved: true });

    fireEvent.click(screen.getByText("Show resolved threads"));

    await act(async () => {
      fireEvent.click(
        within(threadOf(RESOLVED_THREAD)).getByTestId(
          "postmortem-comment-reopen",
        ),
      );
    });

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(2);
    }, WAIT);
    expect(
      (updateByIdMock.mock.calls[1]![0] as { data: Record<string, unknown> })
        .data,
    ).toEqual({ isResolved: false });
  });

  test("someone who may not comment or resolve reads the discussion with neither", () => {
    renderPanel({ canComment: false, canResolve: false });

    expect(screen.queryByTestId("postmortem-comment-reply-button")).toBeNull();
    expect(screen.queryByTestId("postmortem-comment-resolve")).toBeNull();
    expect(screen.queryByTestId("postmortem-comment-on-postmortem")).toBeNull();
  });

  test("a resolved thread takes no replies", () => {
    renderPanel();

    fireEvent.click(screen.getByText("Show resolved threads"));

    expect(
      within(threadOf(RESOLVED_THREAD)).queryByTestId(
        "postmortem-comment-reply-button",
      ),
    ).toBeNull();
  });
});

describe("a comment's writer, and the project's admins", () => {
  test("only its writer may edit what it says; their mentions are kept", async () => {
    renderPanel();

    const comments: Array<HTMLElement> =
      screen.getAllByTestId("postmortem-comment");
    const mine: HTMLElement = comments.find((element: HTMLElement): boolean => {
      return element.textContent?.includes("Yes, only the primary.") || false;
    })!;
    const alices: HTMLElement = comments.find(
      (element: HTMLElement): boolean => {
        return element.textContent?.includes("Should we share this") || false;
      },
    )!;

    // Not theirs, and not a moderator: no menu at all on Alice's comment.
    expect(
      within(alices).queryByRole("button", { name: "More actions" }),
    ).toBeNull();

    fireEvent.click(within(mine).getByRole("button", { name: "More actions" }));
    fireEvent.click(
      await screen.findByRole("menuitem", { name: "Edit" }, WAIT),
    );

    const text: HTMLElement = await screen.findByTestId(
      "postmortem-comment-edit-text",
      {},
      WAIT,
    );

    expect(text).toHaveValue("Yes, only the primary.");

    fireEvent.change(text, {
      target: { value: "Yes, only the primary. The replica was fine." },
    });

    await act(async () => {
      fireEvent.click(screen.getByTestId("postmortem-comment-edit-submit"));
    });

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    }, WAIT);

    const edit: { id: ObjectID; data: Record<string, unknown> } = updateByIdMock
      .mock.calls[0]![0] as {
      id: ObjectID;
      data: Record<string, unknown>;
    };

    expect(edit.id.toString()).toBe(MY_REPLY);
    expect(edit.data["note"]).toBe(
      "Yes, only the primary. The replica was fine.",
    );
    expect(edit.data["mentionedUserIds"]).toEqual([ALICE]);
  });

  test("deleting one's own comment asks first, naming it", async () => {
    renderPanel();

    const mine: HTMLElement = screen
      .getAllByTestId("postmortem-comment")
      .find((element: HTMLElement): boolean => {
        return element.textContent?.includes("Yes, only the primary.") || false;
      })!;

    fireEvent.click(within(mine).getByRole("button", { name: "More actions" }));
    fireEvent.click(
      await screen.findByRole("menuitem", { name: "Delete" }, WAIT),
    );

    const confirm: HTMLElement = await screen.findByTestId("modal", {}, WAIT);

    expect(confirm).toHaveTextContent(
      "Delete your comment “Yes, only the primary.”? Replies to it are deleted with it.",
    );
    expect(deleteItemMock).not.toHaveBeenCalled();

    await act(async () => {
      fireEvent.click(
        within(confirm).getByTestId("modal-footer-submit-button"),
      );
    });

    await waitFor(() => {
      expect(deleteItemMock).toHaveBeenCalledTimes(1);
    }, WAIT);
    expect(
      (deleteItemMock.mock.calls[0]![0] as { id: ObjectID }).id.toString(),
    ).toBe(MY_REPLY);
  });

  test("a project admin may delete anyone's comment, and edit none but their own", async () => {
    renderPanel({ isModerator: true });

    const alices: HTMLElement = screen
      .getAllByTestId("postmortem-comment")
      .find((element: HTMLElement): boolean => {
        return element.textContent?.includes("Should we share this") || false;
      })!;

    fireEvent.click(
      within(alices).getByRole("button", { name: "More actions" }),
    );

    expect(
      await screen.findByRole("menuitem", { name: "Delete" }, WAIT),
    ).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Edit" })).toBeNull();
  });

  test("a delete the server refuses says why", async () => {
    deleteItemMock.mockRejectedValue(
      new Error("Only its writer can delete it."),
    );

    renderPanel();

    const mine: HTMLElement = screen
      .getAllByTestId("postmortem-comment")
      .find((element: HTMLElement): boolean => {
        return element.textContent?.includes("Yes, only the primary.") || false;
      })!;

    fireEvent.click(within(mine).getByRole("button", { name: "More actions" }));
    fireEvent.click(
      await screen.findByRole("menuitem", { name: "Delete" }, WAIT),
    );
    await act(async () => {
      fireEvent.click(
        within(await screen.findByTestId("modal", {}, WAIT)).getByTestId(
          "modal-footer-submit-button",
        ),
      );
    });

    expect(
      await screen.findByText("Only its writer can delete it.", {}, WAIT),
    ).toBeInTheDocument();
  });
});

describe("a new comment", () => {
  test("on words selected in the postmortem: it quotes them, and its id goes back to mark them", async () => {
    renderPanel({ pendingQuote: { text: "The primary disk filled up" } });

    const box: HTMLElement = screen.getByTestId(
      "postmortem-comment-new-thread",
    );

    expect(box).toHaveTextContent("The primary disk filled up");

    fireEvent.change(within(box).getByTestId("postmortem-comment-new-text"), {
      target: { value: "When did the alert fire?" },
    });

    await act(async () => {
      fireEvent.click(within(box).getByTestId("postmortem-comment-new-submit"));
    });

    await waitFor(() => {
      expect(onPendingQuoteDoneMock).toHaveBeenCalledWith(NEW_COMMENT);
    }, WAIT);

    const created: IncidentPostmortemComment = (
      createMock.mock.calls[0]![0] as { model: IncidentPostmortemComment }
    ).model;

    expect(created.quotedText).toBe("The primary disk filled up");
    expect(created.threadId).toBeUndefined();
  });

  test("given up, the words are let go", () => {
    renderPanel({ pendingQuote: { text: "The primary disk filled up" } });

    fireEvent.click(screen.getByTestId("postmortem-comment-new-cancel"));

    expect(onPendingQuoteDoneMock).toHaveBeenCalledWith(null);
    expect(createMock).not.toHaveBeenCalled();
  });

  test("one the server refuses stays in its box, saying why", async () => {
    createMock.mockRejectedValue(new Error("The incident was deleted."));

    renderPanel({ pendingQuote: { text: "The primary disk filled up" } });

    fireEvent.change(screen.getByTestId("postmortem-comment-new-text"), {
      target: { value: "When did the alert fire?" },
    });

    await act(async () => {
      fireEvent.click(screen.getByTestId("postmortem-comment-new-submit"));
    });

    expect(
      await screen.findByText("The incident was deleted.", {}, WAIT),
    ).toBeInTheDocument();
    expect(screen.getByTestId("postmortem-comment-new-text")).toHaveValue(
      "When did the alert fire?",
    );
    expect(onPendingQuoteDoneMock).not.toHaveBeenCalled();
  });

  test("@ lists the project's people; the one picked is named, and mentioned", async () => {
    renderPanel();

    fireEvent.click(screen.getByTestId("postmortem-comment-on-postmortem"));

    const text: HTMLElement = await screen.findByTestId(
      "postmortem-comment-page-text",
      {},
      WAIT,
    );

    fireEvent.change(text, { target: { value: "Thanks @Ali" } });

    const options: Array<HTMLElement> = await screen.findAllByRole(
      "option",
      {},
      WAIT,
    );

    expect(options).toHaveLength(1);
    expect(options[0]).toHaveTextContent("Alice Smith");
    expect(options[0]).toHaveTextContent("alice@example.com");

    fireEvent.click(options[0]!);

    expect(text).toHaveValue("Thanks @Alice Smith ");

    fireEvent.change(text, {
      target: { value: "Thanks @Alice Smith for the graph." },
    });

    await act(async () => {
      fireEvent.click(screen.getByTestId("postmortem-comment-page-submit"));
    });

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(1);
    }, WAIT);

    const created: IncidentPostmortemComment = (
      createMock.mock.calls[0]![0] as { model: IncidentPostmortemComment }
    ).model;

    expect(created.note).toBe("Thanks @Alice Smith for the graph.");
    expect(created.mentionedUserIds).toEqual([ALICE]);
  });

  test("the list of people is the box's: it goes as the focus leaves - a dialog opening takes it - and comes back with it (#13598)", async () => {
    renderPanel();

    fireEvent.click(screen.getByTestId("postmortem-comment-on-postmortem"));

    const text: HTMLElement = await screen.findByTestId(
      "postmortem-comment-page-text",
      {},
      WAIT,
    );

    act(() => {
      text.focus();
    });
    fireEvent.change(text, { target: { value: "Thanks @Ali" } });

    expect(await screen.findAllByRole("option", {}, WAIT)).toHaveLength(1);

    // Version History opens over the page, its first button taking the focus.
    const dialog: HTMLElement = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    const close: HTMLButtonElement = document.createElement("button");
    dialog.appendChild(close);
    document.body.appendChild(dialog);

    act(() => {
      close.focus();
    });

    expect(screen.queryAllByRole("option")).toHaveLength(0);

    // Back in the box, the "@" still being typed: the list with it.
    dialog.remove();
    act(() => {
      text.focus();
    });

    expect(await screen.findAllByRole("option", {}, WAIT)).toHaveLength(1);
  });

  test("a press on a person keeps the focus in the box, and the list until the pick", async () => {
    renderPanel();

    fireEvent.click(screen.getByTestId("postmortem-comment-on-postmortem"));

    const text: HTMLElement = await screen.findByTestId(
      "postmortem-comment-page-text",
      {},
      WAIT,
    );

    act(() => {
      text.focus();
    });
    fireEvent.change(text, { target: { value: "@Ali" } });

    const option: HTMLElement = (
      await screen.findAllByRole("option", {}, WAIT)
    )[0]!;

    // The press itself does not take the focus from the box.
    expect(fireEvent.mouseDown(option)).toBe(false);
    expect(screen.getAllByRole("option")).toHaveLength(1);

    fireEvent.click(option);

    expect(text).toHaveValue("@Alice Smith ");
  });

  test("someone picked and then deleted from the text is not told", async () => {
    renderPanel();

    fireEvent.click(screen.getByTestId("postmortem-comment-on-postmortem"));

    const text: HTMLElement = await screen.findByTestId(
      "postmortem-comment-page-text",
      {},
      WAIT,
    );

    fireEvent.change(text, { target: { value: "@Bo" } });
    fireEvent.click((await screen.findAllByRole("option", {}, WAIT))[0]!);
    fireEvent.change(text, { target: { value: "Never mind." } });

    await act(async () => {
      fireEvent.click(screen.getByTestId("postmortem-comment-page-submit"));
    });

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(1);
    }, WAIT);
    expect(
      (createMock.mock.calls[0]![0] as { model: IncidentPostmortemComment })
        .model.mentionedUserIds,
    ).toEqual([]);
  });
});
