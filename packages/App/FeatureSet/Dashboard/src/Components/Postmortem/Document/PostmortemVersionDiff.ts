/*
 * WHAT CHANGED BETWEEN TWO VERSIONS OF A POSTMORTEM (#12076), line by line:
 * the lines both have, the lines only the earlier one had (removed) and the
 * lines only the later one has (added), in the order they read. The longest
 * common subsequence of the lines, as any diff; two postmortems too long to
 * compare line by line (more than MAX_DIFF_CELLS pairs) are said as one
 * block removed and one added, which is still true.
 */

export enum DiffLineKind {
  Same = "Same",
  Added = "Added",
  Removed = "Removed",
}

export interface DiffLine {
  kind: DiffLineKind;
  text: string;
}

export const MAX_DIFF_CELLS: number = 4_000_000;

const splitLines: (text: string) => Array<string> = (
  text: string,
): Array<string> => {
  const normalized: string = text.replace(/\r\n?/g, "\n");
  return normalized === "" ? [] : normalized.split("\n");
};

export const diffLines: (before: string, after: string) => Array<DiffLine> = (
  before: string,
  after: string,
): Array<DiffLine> => {
  const old: Array<string> = splitLines(before);
  const next: Array<string> = splitLines(after);

  if ((old.length + 1) * (next.length + 1) > MAX_DIFF_CELLS) {
    return [
      ...old.map((text: string): DiffLine => {
        return { kind: DiffLineKind.Removed, text: text };
      }),
      ...next.map((text: string): DiffLine => {
        return { kind: DiffLineKind.Added, text: text };
      }),
    ];
  }

  const width: number = next.length + 1;
  const lengths: Uint32Array = new Uint32Array((old.length + 1) * width);

  for (let row: number = old.length - 1; row >= 0; row--) {
    for (let column: number = next.length - 1; column >= 0; column--) {
      lengths[row * width + column] =
        old[row] === next[column]
          ? lengths[(row + 1) * width + column + 1]! + 1
          : Math.max(
              lengths[(row + 1) * width + column]!,
              lengths[row * width + column + 1]!,
            );
    }
  }

  const lines: Array<DiffLine> = [];
  let row: number = 0;
  let column: number = 0;

  while (row < old.length && column < next.length) {
    if (old[row] === next[column]) {
      lines.push({ kind: DiffLineKind.Same, text: old[row]! });
      row++;
      column++;
    } else if (
      lengths[(row + 1) * width + column]! >= lengths[row * width + column + 1]!
    ) {
      lines.push({ kind: DiffLineKind.Removed, text: old[row]! });
      row++;
    } else {
      lines.push({ kind: DiffLineKind.Added, text: next[column]! });
      column++;
    }
  }

  while (row < old.length) {
    lines.push({ kind: DiffLineKind.Removed, text: old[row]! });
    row++;
  }

  while (column < next.length) {
    lines.push({ kind: DiffLineKind.Added, text: next[column]! });
    column++;
  }

  return lines;
};

/*
 * How many lines were added and removed: lines with words on them, as a
 * reader counts them - the blank lines between paragraphs come and go with
 * the paragraphs, and are not changes of their own.
 */
export const countDiffChanges: (lines: Array<DiffLine>) => {
  added: number;
  removed: number;
} = (lines: Array<DiffLine>): { added: number; removed: number } => {
  let added: number = 0;
  let removed: number = 0;

  for (const line of lines) {
    if (line.text.trim() === "") {
      continue;
    }

    if (line.kind === DiffLineKind.Added) {
      added++;
    } else if (line.kind === DiffLineKind.Removed) {
      removed++;
    }
  }

  return { added: added, removed: removed };
};
