/*
 * What an incident's postmortem says, read on a phone: where it stands, a
 * preview of its note, and what is still owed on its action items.
 *
 * The action item rules mirror Common/Types/Incident/PostmortemActionItemStatus
 * (the app reads Common's models as types only, so it cannot import that
 * file's code): the same three statuses, the same names the Dashboard shows,
 * and the same rule for when an item is overdue.
 */

export type PostmortemActionItemStatus = "Open" | "Done" | "WontDo";

/*
 * Each status as people read it. Open reads "To Do": in many languages
 * "Open" is the verb, a button's word, as the Dashboard notes.
 */
export const ACTION_ITEM_STATUS_NAMES: Readonly<
  Record<PostmortemActionItemStatus, string>
> = {
  Open: "To Do",
  Done: "Done",
  WontDo: "Won't Do",
};

const ONE_DAY_MS: number = 24 * 60 * 60 * 1000;
// A fenced code block's opening or closing line.
const CODE_FENCE: RegExp = /^\s*(```|~~~)/;
// A Markdown heading.
const HEADING: RegExp = /^#{1,6}\s/;

// Reads a status off the wire: anything this build does not know is Open.
export function parseActionItemStatus(
  value: unknown,
): PostmortemActionItemStatus {
  return value === "Done" || value === "WontDo" ? value : "Open";
}

// Done or Won't Do: no longer owed.
export function isActionItemClosed(
  status: PostmortemActionItemStatus,
): boolean {
  return status !== "Open";
}

function timeOf(value: string | null | undefined): number | null {
  if (!value) {
    return null;
  }
  const time: number = new Date(value).getTime();
  return Number.isNaN(time) ? null : time;
}

/*
 * Open, and its due day is over. A due date is the start of its day in the
 * time zone of whoever set it, so the day is over a day after it.
 */
export function isActionItemOverdue(data: {
  status: PostmortemActionItemStatus;
  dueDate?: string | null | undefined;
  now: Date;
}): boolean {
  const due: number | null = timeOf(data.dueDate);
  if (isActionItemClosed(data.status) || due === null) {
    return false;
  }
  return data.now.getTime() >= due + ONE_DAY_MS;
}

export interface ActionItemForOrdering {
  status: PostmortemActionItemStatus;
  dueDate?: string | null | undefined;
  closedAt?: string | null | undefined;
}

/*
 * What is still owed comes first, soonest due at the top and undated ones
 * after; then what is closed, most recently closed first. Equal items keep
 * the order they came in.
 */
export function orderActionItems<T extends ActionItemForOrdering>(
  items: ReadonlyArray<T>,
): Array<T> {
  const rank: (item: T) => [number, number] = (item: T): [number, number] => {
    if (!isActionItemClosed(item.status)) {
      const due: number | null = timeOf(item.dueDate);
      return due === null ? [1, 0] : [0, due];
    }
    const closed: number | null = timeOf(item.closedAt);
    return [2, closed === null ? 0 : -closed];
  };

  return items
    .map((item: T, index: number) => {
      return { item, index, key: rank(item) };
    })
    .sort(
      (
        a: { index: number; key: [number, number] },
        b: { index: number; key: [number, number] },
      ): number => {
        return a.key[0] - b.key[0] || a.key[1] - b.key[1] || a.index - b.index;
      },
    )
    .map((entry: { item: T }): T => {
      return entry.item;
    });
}

export interface ActionItemProgress {
  total: number;
  closed: number;
  overdue: number;
}

export function summarizeActionItems(
  items: ReadonlyArray<ActionItemForOrdering>,
  now: Date,
): ActionItemProgress {
  let closed: number = 0;
  let overdue: number = 0;
  for (const item of items) {
    if (isActionItemClosed(item.status)) {
      closed += 1;
    } else if (
      isActionItemOverdue({ status: item.status, dueDate: item.dueDate, now })
    ) {
      overdue += 1;
    }
  }
  return { total: items.length, closed, overdue };
}

/*
 * The opening of a long note, cut between its blocks (paragraphs, lists,
 * headings) rather than inside one, so the preview never ends mid-sentence
 * or mid-table. A fenced code block is one block, blank lines and all. The
 * first block is always kept, however long it is.
 */
export function previewMarkdown(
  markdown: string,
  maxCharacters: number,
): { text: string; isTruncated: boolean } {
  const blocks: Array<string> = [];
  let current: Array<string> = [];
  let inFence: boolean = false;

  for (const line of markdown.replace(/\r\n?/g, "\n").split("\n")) {
    if (CODE_FENCE.test(line)) {
      inFence = !inFence;
    }
    if (!inFence && line.trim() === "") {
      if (current.length > 0) {
        blocks.push(current.join("\n"));
        current = [];
      }
      continue;
    }
    current.push(line);
  }
  if (current.length > 0) {
    blocks.push(current.join("\n"));
  }

  const kept: Array<string> = [];
  let length: number = 0;
  for (const block of blocks) {
    if (kept.length > 0 && length + block.length > maxCharacters) {
      break;
    }
    kept.push(block);
    length += block.length;
  }
  // A cut preview does not end on a heading with nothing under it.
  while (
    kept.length > 1 &&
    kept.length < blocks.length &&
    HEADING.test(kept[kept.length - 1]!)
  ) {
    kept.pop();
  }

  return {
    text: kept.join("\n\n"),
    isTruncated: kept.length < blocks.length,
  };
}
