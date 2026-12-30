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
  screen,
} from "@testing-library/react";
import React, { FunctionComponent, ReactElement } from "react";
import { createPortal } from "react-dom";
import useAnchoredFieldPopup, {
  ANCHORED_POPUP_BOUNDARY_ATTRIBUTE,
  AnchoredFieldPopup,
  AnchoredFieldPopupPlacement,
  shouldAnchoredPopupOpenAbove,
} from "../../../../UI/Types/UseAnchoredFieldPopup";

/*
 * Where an anchored popup opens. Below its anchor unless it asks for above
 * (preferredPlacement) - the note composer's template menu does, because its
 * trigger sits at the foot of the note - and either way it moves to the
 * other side when its own side leaves it less than a useful height (160px)
 * and the other side has more room. Its maxHeight is the room it got, so it
 * never runs off the screen.
 *
 * In a phone's dialog the list of people and schedules (opensAboveInPhoneDialog)
 * prefers above: what is picked and the dialog's buttons are under its button,
 * and it lay over both, one row high (#22203). It keeps the side it opened on.
 * Above its button it goes where the button goes; below, it stays where it
 * opened.
 */

describe("shouldAnchoredPopupOpenAbove", () => {
  test.each([
    // [preferred, above, below, opens above]
    ["below", 50, 600, false],
    ["below", 600, 600, false],
    ["below", 600, 400, false],
    ["below", 600, 159, true],
    ["below", 100, 159, false],
    ["below", 100, 20, true],
    ["above", 600, 50, true],
    ["above", 160, 600, true],
    ["above", 400, 600, true],
    ["above", 159, 600, false],
    ["above", 159, 100, true],
    ["above", 20, 100, false],
  ] as Array<[AnchoredFieldPopupPlacement, number, number, boolean]>)(
    "prefers %s, %ipx above and %ipx below: above is %s",
    (
      preferredPlacement: AnchoredFieldPopupPlacement,
      spaceAbove: number,
      spaceBelow: number,
      isAbove: boolean,
    ) => {
      expect(
        shouldAnchoredPopupOpenAbove({
          preferredPlacement,
          spaceAbove,
          spaceBelow,
        }),
      ).toBe(isAbove);
    },
  );

  test("with no room either way it stays on the side it prefers", () => {
    expect(
      shouldAnchoredPopupOpenAbove({
        preferredPlacement: "below",
        spaceAbove: 0,
        spaceBelow: 0,
      }),
    ).toBe(false);
    expect(
      shouldAnchoredPopupOpenAbove({
        preferredPlacement: "above",
        spaceAbove: 0,
        spaceBelow: 0,
      }),
    ).toBe(true);
  });
});

describe("shouldAnchoredPopupOpenAbove, for a popup that needs 240px", () => {
  test.each([
    // [preferred, above, below, opens above]
    ["above", 240, 600, true],
    // Not enough above, and more below.
    ["above", 239, 600, false],
    // Not enough on either side: where there is more.
    ["above", 200, 150, true],
    ["above", 150, 200, false],
    ["above", 200, 200, true],
    ["below", 600, 240, false],
    ["below", 600, 239, true],
    ["below", 200, 239, false],
  ] as Array<[AnchoredFieldPopupPlacement, number, number, boolean]>)(
    "prefers %s, %ipx above and %ipx below: above is %s",
    (
      preferredPlacement: AnchoredFieldPopupPlacement,
      spaceAbove: number,
      spaceBelow: number,
      isAbove: boolean,
    ) => {
      expect(
        shouldAnchoredPopupOpenAbove({
          preferredPlacement,
          spaceAbove,
          spaceBelow,
          neededHeight: 240,
        }),
      ).toBe(isAbove);
    },
  );
});

interface HarnessProps {
  preferredPlacement?: AnchoredFieldPopupPlacement | undefined;
  opensAboveInPhoneDialog?: boolean | undefined;
}

const Harness: FunctionComponent<HarnessProps> = (
  props: HarnessProps,
): ReactElement => {
  const popup: AnchoredFieldPopup = useAnchoredFieldPopup({
    popupWidth: 320,
    popupMaxHeight: 420,
    preferredPlacement: props.preferredPlacement,
    opensAboveInPhoneDialog: props.opensAboveInPhoneDialog,
  });

  return (
    <div>
      <div ref={popup.anchorRef}>
        <button
          type="button"
          onClick={() => {
            popup.togglePopup();
          }}
        >
          Open
        </button>
      </div>
      {popup.isPopupOpen &&
        popup.portalTarget &&
        createPortal(
          <div
            ref={popup.popupRef}
            data-testid="popup"
            data-top={String(popup.popupPosition?.top)}
            data-bottom={String(popup.popupPosition?.bottom)}
            data-max-height={String(popup.popupPosition?.maxHeight)}
          />,
          popup.portalTarget,
        )}
    </div>
  );
};

function placeAnchorAt(
  top: number,
  height: number = 32,
  // Where the body of the dialog around it ends, and its buttons begin.
  dialogBodyBottom: number = 768,
): void {
  jest
    .spyOn(HTMLElement.prototype, "getBoundingClientRect")
    .mockImplementation(function (this: HTMLElement): DOMRect {
      const bottom: number = this.hasAttribute(
        ANCHORED_POPUP_BOUNDARY_ATTRIBUTE,
      )
        ? dialogBodyBottom
        : top + height;

      return {
        top,
        bottom,
        left: 40,
        right: 140,
        width: 100,
        height: bottom - top,
        x: 40,
        y: top,
        toJSON: () => {
          return {};
        },
      } as DOMRect;
    });
}

function open(): HTMLElement {
  act(() => {
    screen.getByRole("button", { name: "Open" }).click();
  });
  return screen.getByTestId("popup");
}

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("useAnchoredFieldPopup placement", () => {
  // jsdom's window is 1024x768.

  test("opens below by default when there is room below", () => {
    placeAnchorAt(100);
    render(<Harness />);
    const popup: HTMLElement = open();

    expect(popup).toHaveAttribute("data-top", String(100 + 32 + 4));
    expect(popup).toHaveAttribute("data-bottom", "undefined");
    expect(popup).toHaveAttribute("data-max-height", "420");
  });

  test("a popup that prefers above opens above when there is room above", () => {
    placeAnchorAt(600);
    render(<Harness preferredPlacement="above" />);
    const popup: HTMLElement = open();

    expect(popup).toHaveAttribute("data-top", "undefined");
    // Measured from the bottom of the window, up to just above the anchor.
    expect(popup).toHaveAttribute("data-bottom", String(768 - 600 + 4));
    expect(popup).toHaveAttribute("data-max-height", "420");
  });

  test("a popup that prefers above is clamped to the room above it", () => {
    placeAnchorAt(300);
    render(<Harness preferredPlacement="above" />);
    const popup: HTMLElement = open();

    expect(popup).toHaveAttribute("data-bottom", String(768 - 300 + 4));
    expect(popup).toHaveAttribute("data-max-height", String(300 - 4 - 8));
  });

  test("a popup that prefers above opens below when above is too short and below is roomier", () => {
    placeAnchorAt(60);
    render(<Harness preferredPlacement="above" />);
    const popup: HTMLElement = open();

    expect(popup).toHaveAttribute("data-top", String(60 + 32 + 4));
    expect(popup).toHaveAttribute("data-bottom", "undefined");
  });

  test("a popup that prefers below still flips above at the foot of the window", () => {
    placeAnchorAt(700);
    render(<Harness />);
    const popup: HTMLElement = open();

    expect(popup).toHaveAttribute("data-top", "undefined");
    expect(popup).toHaveAttribute("data-bottom", String(768 - 700 + 4));
  });
});

/*
 * A phone's window, 390 by 844: a dialog is a sheet at its foot, whose buttons
 * begin where its body ends.
 */
describe("a popup that opens above in a phone's dialog", () => {
  const PHONE_HEIGHT: number = 844;
  const BODY_BOTTOM: number = 714;
  const windowSize: [number, number] = [window.innerWidth, window.innerHeight];

  const useWindowOf: (width: number, height: number) => void = (
    width: number,
    height: number,
  ): void => {
    window.innerWidth = width;
    window.innerHeight = height;
  };

  const InDialog: FunctionComponent<HarnessProps> = (
    props: HarnessProps,
  ): ReactElement => {
    return (
      <section {...{ [ANCHORED_POPUP_BOUNDARY_ATTRIBUTE]: "true" }}>
        <Harness opensAboveInPhoneDialog={true} {...props} />
      </section>
    );
  };

  beforeEach(() => {
    useWindowOf(390, PHONE_HEIGHT);
  });

  afterEach(() => {
    useWindowOf(...windowSize);
  });

  test("opens above, where it covers neither the picks nor the buttons under its anchor", () => {
    placeAnchorAt(600, 32, BODY_BOTTOM);
    render(<InDialog />);
    const popup: HTMLElement = open();

    expect(popup).toHaveAttribute("data-top", "undefined");
    expect(popup).toHaveAttribute("data-bottom", String(844 - 600 + 4));
    expect(popup).toHaveAttribute("data-max-height", "420");
  });

  test("opens above with room for three rows there, and for all of it below", () => {
    // 240px above, 418 below.
    placeAnchorAt(252, 32, BODY_BOTTOM);
    render(<InDialog />);
    const popup: HTMLElement = open();

    expect(popup).toHaveAttribute("data-bottom", String(844 - 252 + 4));
    expect(popup).toHaveAttribute("data-max-height", "240");
  });

  test("with less room than that above, it opens below and ends before the dialog's buttons", () => {
    // 239px above; 368 below, up to the buttons.
    placeAnchorAt(251, 32, 663);
    render(<InDialog />);
    const popup: HTMLElement = open();

    expect(popup).toHaveAttribute("data-bottom", "undefined");
    expect(popup).toHaveAttribute("data-top", String(251 + 32 + 4));
    expect(popup).toHaveAttribute(
      "data-max-height",
      String(663 - 251 - 32 - 12),
    );
  });

  test("with less than three rows' room on either side, it opens where there is more", () => {
    // 218px above; 158 below, up to the buttons, where the window has 288.
    placeAnchorAt(230, 32, 432);
    render(<InDialog />);
    const popup: HTMLElement = open();

    expect(popup).toHaveAttribute("data-bottom", String(844 - 230 + 4));
    expect(popup).toHaveAttribute("data-max-height", "218");
  });

  test("on a page of a phone it opens below", () => {
    placeAnchorAt(400);
    render(<Harness opensAboveInPhoneDialog={true} />);
    const popup: HTMLElement = open();

    expect(popup).toHaveAttribute("data-top", String(400 + 32 + 4));
    expect(popup).toHaveAttribute("data-max-height", String(844 - 432 - 12));
  });

  test("in a wider window's dialog it opens below, over the whole window's room", () => {
    // A dialog stands in the middle of the window from 640px on.
    useWindowOf(640, PHONE_HEIGHT);
    placeAnchorAt(500, 32, 600);
    render(<InDialog />);
    const popup: HTMLElement = open();

    expect(popup).toHaveAttribute("data-top", String(500 + 32 + 4));
    expect(popup).toHaveAttribute("data-max-height", String(844 - 532 - 12));
  });

  test("a popup that does not ask for it opens below in a phone's dialog", () => {
    placeAnchorAt(500, 32, BODY_BOTTOM);
    render(<InDialog opensAboveInPhoneDialog={undefined} />);
    const popup: HTMLElement = open();

    expect(popup).toHaveAttribute("data-top", String(500 + 32 + 4));
    expect(popup).toHaveAttribute("data-max-height", String(844 - 532 - 12));
  });

  /*
   * jsdom lays nothing out and has no ResizeObserver; a browser has. This one
   * keeps what is watched, and says that a size changed when the test does.
   */
  describe("while it is open", () => {
    interface Watched {
      elements: Array<Element>;
      notify: () => void;
    }

    let watched: Array<Watched> = [];

    beforeEach(() => {
      watched = [];
      (window as unknown as Record<string, unknown>)["ResizeObserver"] = class {
        private readonly entry: Watched;

        public constructor(callback: () => void) {
          this.entry = { elements: [], notify: callback };
        }

        public observe(element: Element): void {
          this.entry.elements.push(element);

          if (!watched.includes(this.entry)) {
            watched.push(this.entry);
          }
        }

        public unobserve(): void {}

        public disconnect(): void {
          watched = watched.filter((entry: Watched): boolean => {
            return entry !== this.entry;
          });
        }
      };
    });

    afterEach(() => {
      delete (window as unknown as Record<string, unknown>)["ResizeObserver"];
    });

    const drawNextFrame: () => Promise<void> = async (): Promise<void> => {
      await act(async (): Promise<void> => {
        await new Promise<void>((resolve: () => void): void => {
          window.requestAnimationFrame((): void => {
            resolve();
          });
        });
      });
    };

    const sayThatSizesChanged: () => void = (): void => {
      act(() => {
        for (const entry of [...watched]) {
          entry.notify();
        }
      });
    };

    // The dialog grew: it stands at the foot of the screen, so upwards.
    const growTheDialog: (anchorTop: number) => Promise<void> = async (
      anchorTop: number,
    ): Promise<void> => {
      placeAnchorAt(anchorTop, 32, BODY_BOTTOM);
      sayThatSizesChanged();
      await drawNextFrame();
    };

    // The dialog's body is scrolled.
    const scrollTo: (anchorTop: number) => Promise<void> = async (
      anchorTop: number,
    ): Promise<void> => {
      placeAnchorAt(anchorTop, 32, BODY_BOTTOM);
      act(() => {
        fireEvent.scroll(document.body);
      });
      await drawNextFrame();
    };

    test("above its anchor, it goes where the anchor goes, and leaves it free", async () => {
      placeAnchorAt(600, 32, BODY_BOTTOM);
      render(<InDialog />);
      const popup: HTMLElement = open();
      expect(popup).toHaveAttribute("data-bottom", String(844 - 600 + 4));

      await growTheDialog(532);

      expect(popup).toHaveAttribute("data-bottom", String(844 - 532 + 4));
      expect(popup).toHaveAttribute("data-max-height", "420");

      // With less room than it is high, it is cut to what there is.
      await growTheDialog(400);

      expect(popup).toHaveAttribute("data-bottom", String(844 - 400 + 4));
      expect(popup).toHaveAttribute("data-max-height", String(400 - 12));
    });

    /*
     * A size changed while the browser hands sizes out is an error in the
     * browser's console ("ResizeObserver loop …").
     */
    test("it is placed again in the next frame, not while the browser hands out sizes", async () => {
      placeAnchorAt(600, 32, BODY_BOTTOM);
      render(<InDialog />);
      const popup: HTMLElement = open();

      placeAnchorAt(532, 32, BODY_BOTTOM);
      sayThatSizesChanged();
      expect(popup).toHaveAttribute("data-bottom", String(844 - 600 + 4));

      await drawNextFrame();
      expect(popup).toHaveAttribute("data-bottom", String(844 - 532 + 4));
    });

    test("everything the anchor stands in is watched, whatever of it grows", () => {
      placeAnchorAt(600, 32, BODY_BOTTOM);
      const { container } = render(<InDialog />);
      open();

      expect(watched).toHaveLength(1);
      expect(watched[0]!.elements).toEqual(
        expect.arrayContaining([
          screen.getByRole("button", { name: "Open" }).parentElement,
          container.querySelector("section"),
          document.body,
        ]),
      );
    });

    test("below its anchor, it stays where it opened, under the finger", async () => {
      placeAnchorAt(100, 32, BODY_BOTTOM);
      render(<InDialog />);
      const popup: HTMLElement = open();

      await growTheDialog(80);

      expect(popup).toHaveAttribute("data-top", String(100 + 32 + 4));
    });

    test("closed, it watches nothing", () => {
      placeAnchorAt(600, 32, BODY_BOTTOM);
      render(<InDialog />);
      open();
      expect(watched).toHaveLength(1);

      act(() => {
        screen.getByRole("button", { name: "Open" }).click();
      });

      expect(screen.queryByTestId("popup")).toBeNull();
      expect(watched).toHaveLength(0);
    });

    test("it stays on the side it opened on, unless that is too low to be useful", async () => {
      placeAnchorAt(500, 32, BODY_BOTTOM);
      render(<InDialog />);
      const popup: HTMLElement = open();
      expect(popup).toHaveAttribute("data-bottom", String(844 - 500 + 4));

      // Less than three rows above now, but a useful height.
      await scrollTo(200);
      expect(popup).toHaveAttribute("data-bottom", String(844 - 200 + 4));
      expect(popup).toHaveAttribute("data-max-height", String(200 - 12));

      await scrollTo(100);
      expect(popup).toHaveAttribute("data-bottom", "undefined");
      expect(popup).toHaveAttribute("data-top", String(100 + 32 + 4));

      // It is below now, and stays there too.
      await scrollTo(400);
      expect(popup).toHaveAttribute("data-top", String(400 + 32 + 4));
    });

    test("the side is chosen anew each time it opens", () => {
      placeAnchorAt(100, 32, BODY_BOTTOM);
      render(<InDialog />);
      expect(open()).toHaveAttribute("data-bottom", "undefined");

      act(() => {
        screen.getByRole("button", { name: "Open" }).click();
      });
      placeAnchorAt(400, 32, BODY_BOTTOM);

      expect(open()).toHaveAttribute("data-bottom", String(844 - 400 + 4));
    });

    test.each([
      ["on a page of a phone", 390, false],
      ["in a wider window's dialog", 1280, true],
    ] as Array<[string, number, boolean]>)(
      "%s it watches nothing, and takes the side that suits it as it is scrolled",
      async (
        _where: string,
        width: number,
        isInDialog: boolean,
      ): Promise<void> => {
        useWindowOf(width, PHONE_HEIGHT);
        placeAnchorAt(780);
        render(
          isInDialog ? (
            <InDialog />
          ) : (
            <Harness opensAboveInPhoneDialog={true} />
          ),
        );
        const popup: HTMLElement = open();
        expect(popup).toHaveAttribute("data-bottom", String(844 - 780 + 4));
        expect(watched).toHaveLength(0);

        await scrollTo(500);
        expect(popup).toHaveAttribute("data-bottom", "undefined");
        expect(popup).toHaveAttribute("data-top", String(500 + 32 + 4));
      },
    );
  });
});
