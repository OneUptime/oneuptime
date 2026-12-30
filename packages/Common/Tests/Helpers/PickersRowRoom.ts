/*
 * FILTER BUTTONS AND DROP-DOWNS ON ONE LINE, AND WHEN THAT LINE IS FULL.
 *
 * On a wide page a list's filter buttons ("All", "Alert open", "No alert
 * open") and its drop-downs share a line, and the drop-downs go under the
 * buttons where a language's words leave them too little room. A line wraps
 * by what each part of it asks for at least. The row of drop-downs asked for
 * nothing ("min-w-0") while its drop-downs kept to 11rem each, so it always
 * "fitted", and lay over the last button instead: in Japanese, at 1280px,
 * "オープンなアラートなし" could not be read or pressed.
 *
 * jsdom lays nothing out, so this reads both sums off the classes: what the
 * row asks for, and what the drop-downs in it need with the gaps between them.
 */

const REM_OF_A_GAP: Record<string, number> = {
  "gap-2": 0.5,
  "gap-3": 0.75,
};

// The least width a class list gives an element on a wide page, in rem.
function leastWidthInRem(element: Element): number {
  for (const variant of ["xl", "sm"]) {
    const width: string | undefined = element.className.match(
      new RegExp(`(?:^|\\s)${variant}:min-w-\\[([\\d.]+)rem\\]`),
    )?.[1];

    if (width) {
      return Number(width);
    }
  }

  return 0;
}

export interface PickersRowRoom {
  pickers: number;
  asksForInRem: number;
  needsInRem: number;
}

// `filters` holds the buttons first and the row of drop-downs last.
export function getPickersRowRoom(filters: HTMLElement): PickersRowRoom {
  const row: Element = filters.lastElementChild!;
  const pickers: Array<Element> = Array.from(row.children);
  const gap: number =
    Object.entries(REM_OF_A_GAP).find(([name]: [string, number]): boolean => {
      return row.classList.contains(name);
    })?.[1] || 0;

  return {
    pickers: pickers.length,
    asksForInRem: leastWidthInRem(row),
    needsInRem: pickers.reduce(
      (sum: number, picker: Element): number => {
        return sum + leastWidthInRem(picker);
      },
      gap * (pickers.length - 1),
    ),
  };
}
