// UX rule: Docs/ux/README.md#one-control-for-one-job
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import React, { ReactElement, useState } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Button from "../../../UI/Components/Button/Button";
import DetailIdLine from "../../../UI/Components/Detail/DetailIdLine";
import HiddenText from "../../../UI/Components/HiddenText/HiddenText";
import Link from "../../../UI/Components/Link/Link";
import ObjectIDView from "../../../UI/Components/ObjectID/ObjectIDView";
import InfoTooltip from "../../../UI/Components/Tooltip/InfoTooltip";
import Tooltip from "../../../UI/Components/Tooltip/Tooltip";
import { getPressedControl } from "../../../UI/Components/Tooltip/TooltipPress";
import Clipboard from "../../../UI/Utils/Clipboard";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A PRESS PUTS A TOOLTIP AWAY (Tooltip/TooltipPress, #22182).
 *
 * A tooltip names a link or a button; once that is pressed it only covers
 * what the press opened. The rule is Tooltip's own, so no caller has a flag
 * for it: these tests hold what each kind of trigger does under a mouse, a
 * finger and the keyboard. The same is tried in real browsers, whose events
 * these repeat (packages/E2E/SharedUi/Tooltips.spec.ts).
 */

const NAME: string = "Refresh the list";

async function settle(milliseconds: number = 300): Promise<void> {
  await act(async () => {
    await jest.advanceTimersByTimeAsync(milliseconds);
  });
}

function shown(): Array<string> {
  return screen
    .queryAllByRole("tooltip")
    .filter((tooltip: HTMLElement): boolean => {
      // One that is on its way out is still in the page for a moment.
      return (
        tooltip.closest<HTMLElement>("[data-tippy-root]")?.style.visibility !==
        "hidden"
      );
    })
    .map((tooltip: HTMLElement): string => {
      return tooltip.textContent || "";
    });
}

/*
 * jsdom has no PointerEvent, and lays nothing out: an event says where it is
 * as a mouse's does, and a test that needs a place gives one (placeAt).
 */
interface At {
  clientX: number;
  clientY: number;
}

const AT: At = { clientX: 50, clientY: 20 };
const ELSEWHERE: At = { clientX: 500, clientY: 400 };

function pointer(element: Element, type: string, at: At = AT): void {
  fireEvent(
    element,
    new MouseEvent(type, { bubbles: true, cancelable: true, ...at }),
  );
}

// The pointer comes over it, and so over every box around it.
function enter(element: Element, at: At): void {
  for (
    let entered: Element | null = element;
    entered && entered !== document.body;
    entered = entered.parentElement
  ) {
    fireEvent.mouseEnter(entered, at);
  }
}

async function hover(element: Element, at: At = AT): Promise<void> {
  pointer(element, "pointerover", at);
  enter(element, at);
  await settle();
}

// The pointer leaves it for the page around it.
async function leave(element: Element): Promise<void> {
  fireEvent.mouseLeave(element, {
    ...ELSEWHERE,
    relatedTarget: document.body,
  });
  pointer(document.body, "pointerover", ELSEWHERE);
  await settle();
}

function mouseDown(element: Element, at: At = AT): void {
  pointer(element, "pointerdown", at);
  fireEvent.mouseDown(element, at);

  const focusable: HTMLElement | null = element.closest<HTMLElement>(
    "a, button, [tabindex]",
  );

  act(() => {
    focusable?.focus();
  });
}

function mouseUp(element: Element, at: At = AT): void {
  fireEvent.mouseUp(element, at);
  fireEvent.click(element, { ...at, detail: 1 });
}

async function click(element: Element, at: At = AT): Promise<void> {
  mouseDown(element, at);
  mouseUp(element, at);
  await settle();
}

/*
 * A finger's tap, as Chromium, Firefox and WebKit send it: the pointer goes
 * down and up, and the mouse's events follow. No leaving: the browser goes on
 * hovering what was tapped until something else is.
 */
async function tap(element: Element): Promise<void> {
  pointer(element, "pointerover");
  pointer(element, "pointerdown");
  pointer(element, "pointerup");
  enter(element, AT);
  await act(async () => {
    await Promise.resolve();
  });
  fireEvent.mouseDown(element, AT);
  act(() => {
    element.closest<HTMLElement>("a, button, [tabindex]")?.focus();
  });
  mouseUp(element);
  await settle();
}

// Enter on what has the focus: a button and a link hear a click after it.
async function pressEnter(): Promise<void> {
  const focused: Element = document.activeElement!;

  if (fireEvent.keyDown(focused, { key: "Enter" })) {
    fireEvent.click(focused, { detail: 0 });
  }

  await settle();
}

async function tabTo(element: HTMLElement): Promise<void> {
  fireEvent.keyDown(document.activeElement || document.body, { key: "Tab" });
  act(() => {
    element.focus();
  });
  await settle();
}

function placeAt(element: Element, box: DOMRect): void {
  element.getBoundingClientRect = (): DOMRect => {
    return box;
  };
}

beforeEach(() => {
  jest.useFakeTimers();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  jest.useRealTimers();
});

describe("what does something when it is pressed", () => {
  const CONTROLS: Array<[string, ReactElement]> = [
    [
      "a button",
      <button key="button" type="button" data-testid="pressed">
        Refresh
      </button>,
    ],
    [
      "a link",
      <a key="link" href="#incidents" data-testid="pressed">
        Incidents
      </a>,
    ],
    [
      "a box around a link, as the top bar and the side menu have",
      <span key="box">
        <a href="#incidents" data-testid="pressed">
          Incidents
        </a>
      </span>,
    ],
  ];

  describe.each(CONTROLS)("%s", (_name: string, control: ReactElement) => {
    async function trigger(): Promise<HTMLElement> {
      render(
        <>
          <button type="button">Before</button>
          <Tooltip text={NAME} isShownOnFocusWithin={true}>
            {control}
          </Tooltip>
        </>,
      );

      return screen.getByTestId("pressed");
    }

    // What Tippy listens on: the control, or the box around it.
    function hovered(element: HTMLElement): Element {
      return element.closest("span") || element;
    }

    test("loses its tooltip as the mouse goes down, and has it back once the pointer has left and returned", async () => {
      const element: HTMLElement = await trigger();

      await hover(hovered(element));
      expect(shown()).toEqual([NAME]);

      mouseDown(element);
      expect(shown()).toEqual([]);

      mouseUp(element);
      await settle();
      expect(shown()).toEqual([]);

      // At rest there, or a little moved within it: nobody asked again.
      pointer(element, "pointerover");
      await settle(5000);
      expect(shown()).toEqual([]);

      await leave(hovered(element));
      await hover(hovered(element));
      expect(shown()).toEqual([NAME]);
    });

    test("shows none on a tap, nor after it", async () => {
      const element: HTMLElement = await trigger();

      await tap(element);
      expect(shown()).toEqual([]);

      await settle(5000);
      expect(shown()).toEqual([]);
    });

    test("loses it on Enter, and has it back once the keyboard has left and returned", async () => {
      const element: HTMLElement = await trigger();

      await tabTo(element);
      expect(shown()).toEqual([NAME]);

      await pressEnter();
      expect(shown()).toEqual([]);
      expect(element).toHaveFocus();

      await tabTo(screen.getByRole("button", { name: "Before" }));
      await tabTo(element);
      expect(shown()).toEqual([NAME]);
    });

    test("shows it to a mouse that comes over it after the keyboard pressed it", async () => {
      const element: HTMLElement = await trigger();

      await tabTo(element);
      await pressEnter();
      expect(shown()).toEqual([]);

      await hover(hovered(element));
      expect(shown()).toEqual([NAME]);
    });
  });

  test("a mark inside a link loses its tooltip as the link is pressed", async () => {
    render(
      <a href="#monitor">
        Checkout API
        <Tooltip text="Checked every minute">
          <span data-testid="mark">1m</span>
        </Tooltip>
      </a>,
    );

    await hover(screen.getByTestId("mark"));
    expect(shown()).toEqual(["Checked every minute"]);

    await click(screen.getByTestId("mark"));
    expect(shown()).toEqual([]);
  });

  test("a link that only acts hears no click from the keyboard, and loses its tooltip all the same", async () => {
    const onClick: MockFunction = getJestMockFunction();

    render(
      <Tooltip text={NAME} isShownOnFocusWithin={true}>
        <span>
          <Link onClick={onClick as () => void}>Refresh</Link>
        </span>
      </Tooltip>,
    );

    await tabTo(screen.getByRole("button", { name: "Refresh" }));
    expect(shown()).toEqual([NAME]);

    await pressEnter();
    expect(onClick).toHaveBeenCalledTimes(1);
    expect(shown()).toEqual([]);
  });

  test("a tooltip made on first use is not made to show by a tap", async () => {
    render(
      <Tooltip text={NAME} lazy={true}>
        <button type="button">Refresh</button>
      </Tooltip>,
    );

    await tap(screen.getByRole("button"));

    expect(shown()).toEqual([]);
  });

  test("a press with a slow tooltip on its way leaves none to come", async () => {
    render(
      <Tooltip richContent={<p>Two incidents that day</p>}>
        <button type="button">October 6</button>
      </Tooltip>,
    );

    const button: HTMLElement = screen.getByRole("button");

    // Rich ones wait a moment before they show: pressed before that is over.
    pointer(button, "pointerover");
    fireEvent.mouseEnter(button, AT);
    await click(button);
    await settle(5000);

    expect(shown()).toEqual([]);
  });

  test("a script's own click, on the hidden link of a download, is not a press", async () => {
    render(
      <Tooltip text={NAME}>
        <a href="#file" data-testid="link">
          Download
        </a>
      </Tooltip>,
    );

    const link: HTMLElement = screen.getByTestId("link");

    await hover(link);
    act(() => {
      link.click();
    });
    await settle();

    expect(shown()).toEqual([NAME]);
  });

  test("a press on one control leaves the tooltip of another alone", async () => {
    render(
      <>
        <Tooltip text={NAME}>
          <button type="button">Refresh</button>
        </Tooltip>
        <button type="button" onMouseDown={preventDefault}>
          Other
        </button>
      </>,
    );

    await tabTo(screen.getByRole("button", { name: "Refresh" }));
    expect(shown()).toEqual([NAME]);

    // A press that leaves the focus where it was.
    pointer(screen.getByRole("button", { name: "Other" }), "pointerdown");
    await settle();

    expect(shown()).toEqual([NAME]);
  });

  test.each([
    ["a link", '<a href="/x"><i id="t"></i></a>'],
    ["a button", '<button><i id="t"></i></button>'],
    ["a menu's item", '<div role="menuitem"><i id="t"></i></div>'],
    ["a list's option", '<div role="option"><i id="t"></i></div>'],
    ["a tab", '<div role="tab"><i id="t"></i></div>'],
    ["a switch", '<div role="switch"><i id="t"></i></div>'],
    ["a label", '<label><i id="t"></i></label>'],
    ["a field", '<input id="t" />'],
  ])("%s is known as a control", (_name: string, html: string) => {
    const page: HTMLElement = document.createElement("div");
    page.innerHTML = html;

    expect(getPressedControl(page.querySelector("#t"))).toBe(
      page.firstElementChild,
    );
  });
});

function preventDefault(event: React.SyntheticEvent): void {
  event.preventDefault();
}

describe("a control that is drawn anew by its press", () => {
  const PLACE: DOMRect = {
    left: 10,
    top: 10,
    right: 130,
    bottom: 46,
    width: 120,
    height: 36,
    x: 10,
    y: 10,
  } as DOMRect;

  /*
   * A Button with a tooltip is another element while it is busy, and another
   * again once it is done: a browser says the pointer comes over each, though
   * it never moved.
   */
  function RefreshButton(): ReactElement {
    const [isBusy, setIsBusy] = useState<boolean>(false);

    return (
      <Button
        title="Refresh"
        tooltip={NAME}
        isLoading={isBusy}
        onClick={() => {
          setIsBusy(true);
          setTimeout(() => {
            setIsBusy(false);
          }, 1000);
        }}
        dataTestId="refresh"
      />
    );
  }

  // Every element is where the button is; nothing else is on this page.
  function layOutInPlace(): void {
    jest
      .spyOn(Element.prototype, "getBoundingClientRect")
      .mockImplementation(() => {
        return PLACE;
      });
  }

  function trigger(): HTMLElement {
    return (
      screen.queryByTestId("refresh-disabled-wrapper") ||
      screen.getByTestId("refresh")
    );
  }

  // The page redraws under a pointer at rest.
  async function comesUnderThePointer(element: HTMLElement): Promise<void> {
    pointer(element, "pointerover");
    fireEvent.mouseEnter(element, AT);
    await settle(200);
  }

  test("does not show its tooltip again while the pointer rests there, busy or done", async () => {
    layOutInPlace();
    render(<RefreshButton />);

    const before: HTMLElement = trigger();

    await hover(before);
    expect(shown()).toEqual([NAME]);

    mouseDown(before);
    mouseUp(before);

    const busy: HTMLElement = trigger();

    expect(busy).not.toBe(before);
    await comesUnderThePointer(busy);
    expect(shown()).toEqual([]);

    await settle(1200);

    const done: HTMLElement = trigger();

    expect(done).not.toBe(busy);
    await comesUnderThePointer(done);
    expect(shown()).toEqual([]);

    await leave(done);
    await hover(done);
    expect(shown()).toEqual([NAME]);
  });

  test("does not show it again as the keyboard's focus is handed on to it", async () => {
    layOutInPlace();
    render(<RefreshButton />);

    await tabTo(trigger());
    expect(shown()).toEqual([NAME]);

    fireEvent.keyDown(trigger(), { key: "Enter" });
    fireEvent.click(trigger(), { detail: 0 });
    await settle(200);

    // The button's own doing (ButtonKeepsItsPlace).
    expect(screen.getByTestId("refresh-disabled-wrapper")).toHaveFocus();
    expect(shown()).toEqual([]);

    await settle(1200);
    expect(screen.getByTestId("refresh")).toHaveFocus();
    expect(shown()).toEqual([]);
  });

  test("something else that comes under the pointer elsewhere on the next page shows its own", async () => {
    render(
      <Tooltip text="Acknowledge this incident">
        <button type="button">Acknowledge</button>
      </Tooltip>,
    );

    const gone: HTMLElement = document.createElement("button");
    document.body.appendChild(gone);
    placeAt(gone, PLACE);
    pointer(gone, "pointerdown");
    gone.remove();

    const button: HTMLElement = screen.getByRole("button");
    placeAt(button, {
      ...PLACE,
      left: 300,
      right: 420,
      top: 300,
      bottom: 336,
    } as DOMRect);

    await hover(button, { clientX: 310, clientY: 310 });

    expect(shown()).toEqual(["Acknowledge this incident"]);
  });
});

describe("the focus a dialog hands back as it closes", () => {
  async function openAndClose(close: () => void): Promise<void> {
    render(
      <>
        <Tooltip text="Edit this monitor">
          <button type="button">Edit</button>
        </Tooltip>
        <button type="button">Cancel</button>
      </>,
    );

    const edit: HTMLElement = screen.getByRole("button", { name: "Edit" });

    await hover(edit);
    await click(edit);
    // The dialog covers the button, and has the focus.
    await leave(edit);
    act(() => {
      screen.getByRole("button", { name: "Cancel" }).focus();
    });
    close();
    act(() => {
      edit.focus();
    });
    await settle();
  }

  test("closed with the mouse, brings no tooltip back", async () => {
    await openAndClose(() => {
      const cancel: HTMLElement = screen.getByRole("button", {
        name: "Cancel",
      });

      mouseDown(cancel, ELSEWHERE);
      mouseUp(cancel, ELSEWHERE);
    });

    expect(shown()).toEqual([]);
  });

  test("closed with Escape, says where the keyboard is", async () => {
    await openAndClose(() => {
      fireEvent.keyDown(document.activeElement!, { key: "Escape" });
    });

    expect(shown()).toEqual(["Edit this monitor"]);
  });
});

describe("what does nothing when it is pressed", () => {
  const LONG_NAME: string = "Checkout API (production, eu-central-1)";

  test("a cut name keeps its tooltip under a mouse's press", async () => {
    render(
      <Tooltip text={LONG_NAME}>
        <span>Checkout API (prod…</span>
      </Tooltip>,
    );

    const name: HTMLElement = screen.getByText("Checkout API (prod…");

    await hover(name);
    await click(name);

    expect(shown()).toEqual([LONG_NAME]);
  });

  test("a cut name shows it on a tap, and keeps it", async () => {
    render(
      <Tooltip text={LONG_NAME}>
        <span>Checkout API (prod…</span>
      </Tooltip>,
    );

    await tap(screen.getByText("Checkout API (prod…"));
    await settle(5000);

    expect(shown()).toEqual([LONG_NAME]);
  });

  test.each([
    [
      "a locked button that says so",
      <button key="aria" type="button" aria-disabled={true}>
        Delete
      </button>,
    ],
    [
      "a box around a button that is off",
      <span key="box" tabIndex={0}>
        <button type="button" disabled={true}>
          Delete
        </button>
      </span>,
    ],
  ])(
    "%s keeps its reason on a tap",
    async (_name: string, control: ReactElement) => {
      render(<Tooltip text="Only an owner may delete it.">{control}</Tooltip>);

      await tap(screen.getByRole("button"));
      await settle(5000);

      expect(shown()).toEqual(["Only an owner may delete it."]);
    },
  );
});

describe("a button that only explains, an (i)", () => {
  const P95: string = "95% of page loads finished faster than this.";

  function info(): HTMLElement {
    return screen.getByRole("button", { name: "About p95 duration" });
  }

  test("shows its words on a tap, until the next one anywhere else", async () => {
    render(
      <>
        <InfoTooltip label="p95 duration" text={P95} />
        <p>Elsewhere</p>
      </>,
    );

    await tap(info());
    await settle(5000);
    expect(shown()).toEqual([P95]);

    /*
     * The press alone puts it away: Safari gives a pressed button no focus,
     * so there is none to lose.
     */
    fireEvent.mouseDown(screen.getByText("Elsewhere"));
    await settle();
    expect(shown()).toEqual([]);
  });

  test("a click keeps them while the pointer moves on to read, and a second one puts them away", async () => {
    render(<InfoTooltip label="p95 duration" text={P95} />);

    await hover(info());
    await click(info());
    await leave(info());
    expect(shown()).toEqual([P95]);

    await hover(info());
    await click(info());
    expect(shown()).toEqual([]);
  });

  test("a mouse that presses it as it gets there shows them, slow as they are to come", async () => {
    render(
      <>
        {/* Rich words wait a moment before they show, so as not to flicker. */}
        <Tooltip richContent={<p>{P95}</p>} isShownOnPress={true}>
          <button type="button" aria-label="About p95 duration">
            i
          </button>
        </Tooltip>
        <p>Elsewhere</p>
      </>,
    );

    pointer(info(), "pointerover");
    enter(info(), AT);
    await click(info());
    await leave(info());
    expect(shown()).toEqual([P95]);

    fireEvent.mouseDown(screen.getByText("Elsewhere"));
    await settle();
    expect(shown()).toEqual([]);
  });

  test("without a press they go as the pointer leaves, as ever", async () => {
    render(<InfoTooltip label="p95 duration" text={P95} />);

    await hover(info());
    expect(shown()).toEqual([P95]);

    await leave(info());
    expect(shown()).toEqual([]);
  });
});

describe("a tooltip that says what the press did", () => {
  const RECORD_ID: string = "0193b2a4-7c1e-7d3a-9f00-3c5e8a7d1b20";

  beforeEach(() => {
    jest.spyOn(Clipboard, "copyToClipboard").mockResolvedValue(true);
  });

  const COPIES: Array<[string, string, () => ReactElement, () => HTMLElement]> =
    [
      [
        "a record's ID line",
        "Copy ID to clipboard",
        () => {
          return <DetailIdLine recordId={RECORD_ID} />;
        },
        () => {
          return screen.getByTestId("detail-id-copy");
        },
      ],
      [
        "an ID drawn as a field",
        "Click to copy",
        () => {
          return <ObjectIDView objectId={RECORD_ID} />;
        },
        () => {
          return screen.getByText(RECORD_ID).parentElement!;
        },
      ],
    ];

  test.each(COPIES)(
    "%s: “Copied!” takes the place of its name and goes by itself",
    async (
      _name: string,
      name: string,
      element: () => ReactElement,
      trigger: () => HTMLElement,
    ) => {
      render(element());

      await hover(trigger());
      expect(shown()).toEqual([name]);

      await click(trigger());
      expect(shown()).toEqual(["Copied!"]);

      // Pressed again meanwhile, it still says so.
      await click(trigger());
      expect(shown()).toEqual(["Copied!"]);

      await settle(2500);
      expect(shown()).toEqual([]);

      await leave(trigger());
      await hover(trigger());
      expect(shown()).toEqual([name]);
    },
  );

  test("the keyboard's press on an ID drawn as a field is answered too", async () => {
    render(<ObjectIDView objectId={RECORD_ID} />);

    await tabTo(screen.getByRole("button", { name: RECORD_ID }));
    await pressEnter();
    expect(shown()).toEqual(["Copied!"]);

    await settle(2500);
    expect(shown()).toEqual([]);
  });

  test.each(COPIES)(
    "%s: a tap says “Copied!”, and nothing before or after it",
    async (
      _name: string,
      _text: string,
      element: () => ReactElement,
      trigger: () => HTMLElement,
    ) => {
      render(element());

      await tap(trigger());
      expect(shown()).toEqual(["Copied!"]);

      await settle(2500);
      expect(shown()).toEqual([]);
    },
  );

  test("a refused copy says so in the same place", async () => {
    jest.spyOn(Clipboard, "copyToClipboard").mockResolvedValue(false);
    render(<HiddenText text="s3cret" isCopyable={true} />);

    await click(screen.getByRole("button", { name: "Click to reveal" }));
    await click(screen.getByTestId("copy-to-clipboard-icon"));
    expect(shown()).toEqual(["Copy failed"]);

    await settle(5000);
    expect(shown()).toEqual([]);
  });

  test("whoever has moved on is not called back", async () => {
    let hasCopied: (value: boolean) => void = (): void => {};

    jest.spyOn(Clipboard, "copyToClipboard").mockImplementation(() => {
      return new Promise<boolean>((resolve: (value: boolean) => void) => {
        hasCopied = resolve;
      });
    });
    render(<DetailIdLine recordId={RECORD_ID} />);

    const button: HTMLElement = screen.getByTestId("detail-id-copy");

    await hover(button);
    await click(button);
    await leave(button);

    await act(async () => {
      hasCopied(true);
      await Promise.resolve();
    });
    await settle();

    expect(shown()).toEqual([]);
    // The button still says it, where it was pressed.
    expect(screen.getByTestId("detail-id-status")).toHaveTextContent("Copied");
  });

  test("a hover of its own while it says so is a tooltip like any other", async () => {
    render(<DetailIdLine recordId={RECORD_ID} />);

    const button: HTMLElement = screen.getByTestId("detail-id-copy");

    await hover(button);
    await click(button);
    await leave(button);
    await hover(button);
    expect(shown()).toEqual(["Copied!"]);

    await settle(2500);
    expect(shown()).toEqual(["Copy ID to clipboard"]);
  });
});
