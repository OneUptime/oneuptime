import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React, { ReactElement, useState } from "react";
import useActiveOptionInSight, {
  ActiveOptionInSight,
} from "../../../../UI/Components/Dropdown/UseActiveOptionInSight";

/*
 * THE OPTION THE ARROW KEYS ARE ON STAYS IN SIGHT (#14304).
 *
 * The focus stays in a picker's search box while the arrow keys move through
 * its list, so the browser scrolls to nothing. The list of people followed
 * the keys; the list of records and the one of affected resources did not,
 * and the option about to be picked was out of sight after a few presses.
 */

const HEADING_HEIGHT_PX: number = 28;

interface Scroll {
  option: string | null;
  scrollMarginTop: string;
  options: unknown;
}

let scrolls: Array<Scroll> = [];

beforeEach(() => {
  scrolls = [];

  // jsdom has neither: record what is brought into view, and how.
  (
    Element.prototype as unknown as { scrollIntoView: (o: unknown) => void }
  ).scrollIntoView = function (this: Element, options: unknown): void {
    scrolls.push({
      option: this.textContent,
      scrollMarginTop: (this as HTMLElement).style.scrollMarginTop,
      options,
    });
  };
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
    configurable: true,
    get(this: HTMLElement): number {
      return this.hasAttribute("data-list-heading") ? HEADING_HEIGHT_PX : 0;
    },
  });
});

afterEach(() => {
  cleanup();
  delete (Element.prototype as unknown as { scrollIntoView?: unknown })
    .scrollIntoView;
  delete (HTMLElement.prototype as unknown as { offsetHeight?: unknown })
    .offsetHeight;
});

const NAMES: Array<string> = ["Ada", "Bob", "Cleo"];

function List(props: {
  startsAt?: number;
  isListInPlace?: boolean;
  hasHeading?: boolean;
}): ReactElement {
  const [active, setActive] = useState<number>(props.startsAt ?? -1);
  const [isInPlace, setIsInPlace] = useState<boolean>(
    props.isListInPlace ?? true,
  );
  const activeOption: ActiveOptionInSight = useActiveOptionInSight({
    activeOptionId: active >= 0 ? `option-${active}` : undefined,
    isListInPlace: isInPlace,
  });

  return (
    <div>
      <input
        aria-label="Search"
        onKeyDown={(): void => {
          activeOption.setPointedAt(false);
          setActive(active + 1);
        }}
      />
      <button
        type="button"
        onClick={(): void => {
          setIsInPlace(true);
        }}
      >
        Place the list
      </button>
      <div role="group" aria-label="People">
        {props.hasHeading ? <div data-list-heading>People</div> : null}
        {NAMES.map((name: string, index: number): ReactElement => {
          return (
            <div
              key={name}
              id={`option-${index}`}
              onMouseEnter={(): void => {
                activeOption.setPointedAt(true);
                setActive(index);
              }}
            >
              {name}
            </div>
          );
        })}
      </div>
    </div>
  );
}

function pressDown(): void {
  fireEvent.keyDown(screen.getByRole("textbox"), { key: "ArrowDown" });
}

describe("useActiveOptionInSight", () => {
  test("nothing is scrolled while no option is active", () => {
    render(<List />);

    expect(scrolls).toEqual([]);
  });

  test("each option a key moves to comes into view, by as little as it takes", () => {
    render(<List />);

    pressDown();
    pressDown();

    expect(scrolls).toEqual([
      { option: "Ada", scrollMarginTop: "", options: { block: "nearest" } },
      { option: "Bob", scrollMarginTop: "", options: { block: "nearest" } },
    ]);
  });

  test("it stops below its section's heading, which covers the top of the list", () => {
    render(<List hasHeading={true} />);

    pressDown();

    expect(scrolls[0]?.scrollMarginTop).toBe(`${HEADING_HEIGHT_PX}px`);
  });

  test("the option under the pointer stays where it is", () => {
    render(<List />);

    fireEvent.mouseEnter(screen.getByText("Cleo"));

    expect(scrolls).toEqual([]);
  });

  test("a key after the pointer scrolls again", () => {
    render(<List />);

    fireEvent.mouseEnter(screen.getByText("Ada"));
    pressDown();

    expect(
      scrolls.map((scroll: Scroll): string | null => {
        return scroll.option;
      }),
    ).toEqual(["Bob"]);
  });

  test("a list that is not at its place yet scrolls nothing, and catches up once it is", () => {
    render(<List startsAt={1} isListInPlace={false} />);

    // It hangs at the end of the page: scrolling to it would move the page.
    expect(scrolls).toEqual([]);

    fireEvent.click(screen.getByRole("button", { name: "Place the list" }));

    expect(
      scrolls.map((scroll: Scroll): string | null => {
        return scroll.option;
      }),
    ).toEqual(["Bob"]);
  });

  test("an option that is gone by then is no error", () => {
    render(<List startsAt={99} />);

    expect(scrolls).toEqual([]);
  });
});
