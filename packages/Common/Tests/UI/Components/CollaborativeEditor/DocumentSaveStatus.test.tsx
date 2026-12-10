import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";
import {
  ALTERNATING_SAVE_LABELS,
  DocumentSaveStatus,
} from "../../../../UI/Components/CollaborativeEditor/DocumentPresence";
import {
  DocumentSyncState,
  DocumentSyncStatus,
} from "../../../../UI/Components/CollaborativeEditor/DocumentSyncSession";

/*
 * Saved and Saving… take turns beside a postmortem's title as someone
 * writes, each time what they wrote is sent and saved. The status keeps the
 * room of the wider of the two, in the reader's language, so nothing beside
 * it moves as they change places (#13583): the header shifted sideways with
 * every word typed. The room is kept, never drawn and never read out: a
 * screen reader hears the status, and only it.
 */

afterEach(() => {
  cleanup();
});

function state(
  status: DocumentSyncStatus,
  overrides: Partial<DocumentSyncState> = {},
): DocumentSyncState {
  return {
    status: status,
    hasLoaded: true,
    canEdit: true,
    refusal: null,
    hasUnsavedChanges: status === DocumentSyncStatus.Saving,
    ...overrides,
  };
}

function status(): HTMLElement {
  return screen.getByTestId("document-save-status");
}

function label(): HTMLElement {
  return screen.getByTestId("document-save-status-label");
}

// The words kept for room: in the status, hidden from sight and from screen readers.
function room(): Array<HTMLElement> {
  return Array.from(
    status().querySelectorAll<HTMLElement>("[aria-hidden='true']"),
  ).filter((element: HTMLElement): boolean => {
    return element.tagName === "SPAN" && element.textContent !== "";
  });
}

describe("the room Saved and Saving… share", () => {
  test("the two that take turns are Saved and Saving…", () => {
    expect(ALTERNATING_SAVE_LABELS).toEqual(["Saved", "Saving…"]);
  });

  test.each([DocumentSyncStatus.Saved, DocumentSyncStatus.Saving])(
    "%s keeps the room of both, one cell over the other",
    (syncStatus: DocumentSyncStatus) => {
      render(<DocumentSaveStatus state={state(syncStatus)} />);

      const kept: Array<HTMLElement> = room();

      expect(
        kept.map((element: HTMLElement): string | null => {
          return element.textContent;
        }),
      ).toEqual(["Saved", "Saving…"]);

      for (const element of kept) {
        // Kept, not drawn.
        expect(element).toHaveClass("invisible");
        expect(element).toHaveClass("col-start-1");
        expect(element).toHaveClass("row-start-1");
      }

      // The words shown sit in the same cell of the same grid.
      expect(label()).toHaveClass("col-start-1");
      expect(label()).toHaveClass("row-start-1");
      expect(label().parentElement).toBe(kept[0]!.parentElement);
      expect(label().parentElement).toHaveClass("inline-grid");
    },
  );

  test("each shows its own words, and only they are read out", () => {
    const { rerender } = render(
      <DocumentSaveStatus state={state(DocumentSyncStatus.Saved)} />,
    );

    expect(label()).toHaveTextContent(/^Saved$/);
    expect(label()).not.toHaveAttribute("aria-hidden");
    expect(status()).toHaveAttribute("role", "status");
    expect(status()).toHaveAttribute("data-status", "Saved");

    rerender(<DocumentSaveStatus state={state(DocumentSyncStatus.Saving)} />);

    expect(label()).toHaveTextContent(/^Saving…$/);
    expect(status()).toHaveAttribute("data-status", "Saving");
    // Nothing in the room is read out.
    expect(room()).toHaveLength(2);
  });

  test("the grid that keeps the room stays as one becomes the other: nothing beside it is laid out again", () => {
    const { rerender } = render(
      <DocumentSaveStatus state={state(DocumentSyncStatus.Saved)} />,
    );
    const grid: HTMLElement = screen.getByTestId("document-save-status-room");

    rerender(<DocumentSaveStatus state={state(DocumentSyncStatus.Saving)} />);

    expect(screen.getByTestId("document-save-status-room")).toBe(grid);
    expect(grid.children).toHaveLength(3);
  });
});

describe("what does not take turns", () => {
  test.each([
    ["Offline", DocumentSyncStatus.Offline, {}],
    ["Connecting…", DocumentSyncStatus.Connecting, { hasLoaded: false }],
    ["View only", DocumentSyncStatus.Saved, { canEdit: false }],
  ] as Array<[string, DocumentSyncStatus, Partial<DocumentSyncState>]>)(
    "%s keeps no room of its own: just its words",
    (
      words: string,
      syncStatus: DocumentSyncStatus,
      overrides: Partial<DocumentSyncState>,
    ) => {
      render(<DocumentSaveStatus state={state(syncStatus, overrides)} />);

      expect(label()).toHaveTextContent(words);
      expect(screen.queryByTestId("document-save-status-room")).toBeNull();
      expect(room()).toHaveLength(0);
    },
  );
});
