import React, { useEffect, useRef } from "react";

/*
 * THE OPTION THE ARROW KEYS ARE ON STAYS IN SIGHT (#14304).
 *
 * A picker's list has one active option. The arrow keys move it, and so does
 * the pointer, while the focus stays in the search box, so the browser
 * scrolls to nothing by itself. Moved by a key, or made active by a new list,
 * the option comes into view by as little as it takes, and below its
 * section's heading, which stays at the top of the list and covers what is
 * there: the heading says so with data-list-heading, in the option's
 * role="group". An option the pointer is on is in view already: bringing the
 * rest of it in would put another one under the pointer.
 */
export interface ActiveOptionInSight {
  // Called as something moves the active option: whether it is the pointer.
  setPointedAt: (isPointedAt: boolean) => void;
}

const useActiveOptionInSight: (data: {
  // The id of the active option's element, while there is one.
  activeOptionId: string | undefined;
  /*
   * The list stands where it opens. Until then it hangs at the end of the
   * page, and bringing an option into view would scroll the page to it.
   */
  isListInPlace: boolean;
}) => ActiveOptionInSight = (data: {
  activeOptionId: string | undefined;
  isListInPlace: boolean;
}): ActiveOptionInSight => {
  const isPointedAtRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  useEffect(() => {
    if (!data.activeOptionId || !data.isListInPlace || isPointedAtRef.current) {
      return;
    }

    const option: HTMLElement | null = document.getElementById(
      data.activeOptionId,
    );

    if (!option || typeof option.scrollIntoView !== "function") {
      return;
    }

    const heading: HTMLElement | null | undefined = option
      .closest("[role='group']")
      ?.querySelector<HTMLElement>("[data-list-heading]");

    if (heading) {
      option.style.scrollMarginTop = `${heading.offsetHeight}px`;
    }

    option.scrollIntoView({ block: "nearest" });
  }, [data.activeOptionId, data.isListInPlace]);

  return {
    setPointedAt: (isPointedAt: boolean): void => {
      isPointedAtRef.current = isPointedAt;
    },
  };
};

export default useActiveOptionInSight;
