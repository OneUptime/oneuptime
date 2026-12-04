import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React, { FunctionComponent } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type * as AskAiEventsModule from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/AskAiEvents";
import type AskAiPanelType from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/AskAiPanel";
import type LazyAskAiPanelType from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/LazyAskAiPanel";
import type DashboardCommandPaletteType from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/DashboardCommandPalette";
import type LazyDashboardCommandPaletteType from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/LazyDashboardCommandPalette";
import type * as LocaleAreasModule from "../../../../App/FeatureSet/Dashboard/src/Utils/LocaleAreas";
import type * as LazyLibraryModule from "../../../UI/Utils/LazyLibrary";
import { isAskAiShortcut } from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/AskAiShortcut";
import { isCommandPaletteShortcut } from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/CommandPaletteShortcut";
import { SHELL_SURFACE_PREFETCH_DELAY_MS } from "../../../../App/FeatureSet/Dashboard/src/Components/Shell/ShellSurface";
import type EventNameEnum from "../../../../App/FeatureSet/Dashboard/src/Utils/EventName";
import type GlobalEventsClass from "../../../UI/Utils/GlobalEvents";

/*
 * The command palette and Ask AI are mounted on every page of the Dashboard
 * and draw nothing until they are opened, yet every page's first load
 * carried the whole of both (#12412). Each is a file of its own now,
 * fetched once the page has settled; a way in used before then fetches it
 * at once and opens it the moment it is there, as it was asked to.
 *
 * The real palette and panel are stood in for here by surfaces that answer
 * the same events as they do (COMMAND_PALETTE_TOGGLE, and AI_CHAT_TOGGLE
 * with the requests AskAiEvents keeps), so what is pinned is what the
 * stand-ins in front of them do. A surface, once fetched, is there from
 * the first frame of every page after: each test starts from a cold module
 * cache, as a browser that has fetched nothing yet, with every module on
 * the one React the renderer draws with.
 *
 * App.tsx hands each stand-in its surface, loaded as an area of its own:
 * with its words in the reader's language, which every language's core
 * carried before every page's first render until then (withLocaleArea,
 * #12651). Each test hands them theirs as App.tsx builds them, from the
 * same modules; LocaleAreasWiring holds App.tsx to it.
 */

const mockFetched: { palette: number; panel: number } = {
  palette: 0,
  panel: 0,
};

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/DashboardCommandPalette",
  () => {
    mockFetched.palette++;

    // The renderer's React (beforeEach), and this test's copy of the events.
    const ReactInMock: typeof React = jest.requireMock("react") as typeof React;
    const Events: typeof GlobalEventsClass = (
      jest.requireActual("../../../UI/Utils/GlobalEvents") as {
        default: typeof GlobalEventsClass;
      }
    ).default;
    const Names: typeof EventNameEnum = (
      jest.requireActual(
        "../../../../App/FeatureSet/Dashboard/src/Utils/EventName",
      ) as { default: typeof EventNameEnum }
    ).default;

    // Answers the toggle as the palette does: open: true opens, else it toggles.
    const StandInPalette: FunctionComponent<{
      projects?: Array<unknown>;
    }> = (props: { projects?: Array<unknown> }): React.ReactElement => {
      const [isOpen, setIsOpen] = ReactInMock.useState<boolean>(false);
      const [query, setQuery] = ReactInMock.useState<string>("");

      ReactInMock.useEffect(() => {
        const toggle: (event: CustomEvent) => void = (
          event: CustomEvent,
        ): void => {
          const detail: { open?: boolean; initialQuery?: string } =
            (event.detail || {}) as { open?: boolean; initialQuery?: string };

          setQuery(
            typeof detail.initialQuery === "string" ? detail.initialQuery : "",
          );

          if (detail.open === true) {
            setIsOpen(true);
            return;
          }

          setIsOpen((open: boolean) => {
            return !open;
          });
        };

        Events.addEventListener(Names.COMMAND_PALETTE_TOGGLE, toggle);

        return () => {
          Events.removeEventListener(Names.COMMAND_PALETTE_TOGGLE, toggle);
        };
      }, []);

      return ReactInMock.createElement(
        "div",
        { "data-testid": "palette" },
        `${isOpen ? `open "${query}"` : "closed"} with ${
          props.projects?.length || 0
        } projects`,
      );
    };

    return { __esModule: true, default: StandInPalette };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/AskAiPanel",
  () => {
    mockFetched.panel++;

    const ReactInMock: typeof React = jest.requireMock("react") as typeof React;
    const Events: typeof GlobalEventsClass = (
      jest.requireActual("../../../UI/Utils/GlobalEvents") as {
        default: typeof GlobalEventsClass;
      }
    ).default;
    const Names: typeof EventNameEnum = (
      jest.requireActual(
        "../../../../App/FeatureSet/Dashboard/src/Utils/EventName",
      ) as { default: typeof EventNameEnum }
    ).default;
    const AskAi: typeof AskAiEventsModule = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/AskAiEvents",
    ) as typeof AskAiEventsModule;

    // What the panel opens on, and whether it lets the next navigation by.
    const shownFor: (request: AskAiEventsModule.AskAiRequest) => string = (
      request: AskAiEventsModule.AskAiRequest,
    ): string => {
      return `open ${request.prompt || "as it is"}${
        request.isForwarded ? ", forwarded" : ""
      }`;
    };

    // Answers AI_CHAT_TOGGLE and the kept request as the panel does.
    const StandInPanel: FunctionComponent = (): React.ReactElement => {
      const [shown, setShown] = ReactInMock.useState<string>("closed");

      ReactInMock.useEffect(() => {
        const pending: AskAiEventsModule.AskAiRequest | null =
          AskAi.takePendingAskAiRequest();

        if (pending) {
          setShown(shownFor(pending));
        }
      }, []);

      ReactInMock.useEffect(() => {
        const onToggle: (event: CustomEvent) => void = (
          event: CustomEvent,
        ): void => {
          const read: AskAiEventsModule.AskAiEventRead =
            AskAi.readAskAiEvent(event);

          AskAi.takePendingAskAiRequest();

          if (read.isToggle) {
            setShown((now: string) => {
              return now === "closed" ? "open as it is" : "closed";
            });
            return;
          }

          setShown(shownFor(read.request));
        };

        Events.addEventListener(Names.AI_CHAT_TOGGLE, onToggle);

        return () => {
          Events.removeEventListener(Names.AI_CHAT_TOGGLE, onToggle);
        };
      }, []);

      return ReactInMock.createElement(
        "div",
        { "data-testid": "panel" },
        shown,
      );
    };

    return { __esModule: true, default: StandInPanel };
  },
);

type PaletteLauncher = typeof LazyDashboardCommandPaletteType;
type PanelLauncher = typeof LazyAskAiPanelType;

// The areas App.tsx loads the palette and the panel as, named as it imports them.
const PALETTE_AREA: string =
  "./Components/CommandPalette/DashboardCommandPalette";
const PANEL_AREA: string = "./Components/AIChat/AskAiPanel";

/*
 * What each test loads afresh: the stand-ins, the surfaces they are handed,
 * the events they answer, and where an area's words are loaded from.
 */
interface Shell {
  PaletteLauncher: PaletteLauncher;
  PanelLauncher: PanelLauncher;
  palette: LazyLibraryModule.LazyLibrary<typeof DashboardCommandPaletteType>;
  panel: LazyLibraryModule.LazyLibrary<typeof AskAiPanelType>;
  askAi: typeof AskAiEventsModule;
  events: typeof GlobalEventsClass;
  names: typeof EventNameEnum;
  localeAreas: typeof LocaleAreasModule;
}

let shell: Shell;

const keyDown: (
  target: Document | Window | HTMLElement,
  key: string,
) => boolean = (
  target: Document | Window | HTMLElement,
  key: string,
): boolean => {
  // fireEvent returns false when a handler prevented the default.
  return fireEvent.keyDown(target, { key: key, metaKey: true });
};

beforeEach(() => {
  // A cold module cache, as a browser that has fetched nothing yet.
  jest.resetModules();
  mockFetched.palette = 0;
  mockFetched.panel = 0;

  // The stand-ins, the surfaces and the renderer on one React.
  jest.doMock("react", () => {
    return React;
  });

  const lazyLibrary: typeof LazyLibraryModule = jest.requireActual(
    "../../../UI/Utils/LazyLibrary",
  ) as typeof LazyLibraryModule;
  const localeAreas: typeof LocaleAreasModule = jest.requireActual(
    "../../../../App/FeatureSet/Dashboard/src/Utils/LocaleAreas",
  ) as typeof LocaleAreasModule;

  shell = {
    PaletteLauncher: (
      jest.requireActual(
        "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/LazyDashboardCommandPalette",
      ) as { default: PaletteLauncher }
    ).default,
    PanelLauncher: (
      jest.requireActual(
        "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/LazyAskAiPanel",
      ) as { default: PanelLauncher }
    ).default,
    // As App.tsx builds them: each an area, there once its words are in too.
    palette: new lazyLibrary.LazyLibrary<typeof DashboardCommandPaletteType>(
      async (): Promise<typeof DashboardCommandPaletteType> => {
        const loaded: { default: typeof DashboardCommandPaletteType } =
          await localeAreas.withLocaleArea(PALETTE_AREA, () => {
            return import(
              "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/DashboardCommandPalette"
            );
          });

        return loaded.default;
      },
    ),
    panel: new lazyLibrary.LazyLibrary<typeof AskAiPanelType>(
      async (): Promise<typeof AskAiPanelType> => {
        const loaded: { default: typeof AskAiPanelType } =
          await localeAreas.withLocaleArea(PANEL_AREA, () => {
            return import(
              "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/AskAiPanel"
            );
          });

        return loaded.default;
      },
    ),
    askAi: jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/AskAiEvents",
    ) as typeof AskAiEventsModule,
    events: (
      jest.requireActual("../../../UI/Utils/GlobalEvents") as {
        default: typeof GlobalEventsClass;
      }
    ).default,
    names: (
      jest.requireActual(
        "../../../../App/FeatureSet/Dashboard/src/Utils/EventName",
      ) as { default: typeof EventNameEnum }
    ).default,
    localeAreas: localeAreas,
  };
});

afterEach(() => {
  cleanup();
  shell.localeAreas.setLocaleAreaLoader(undefined);
  jest.useRealTimers();
  document.body.innerHTML = "";
  window.history.replaceState(null, "", "/");
});

describe("the command palette, before and after it is fetched (#12412)", () => {
  test("draws nothing and fetches nothing at first", async () => {
    const Launcher: PaletteLauncher = shell.PaletteLauncher;
    const view: ReturnType<typeof render> = render(
      <Launcher palette={shell.palette} />,
    );

    await act(async () => {
      await Promise.resolve();
    });

    expect(view.container).toBeEmptyDOMElement();
    expect(mockFetched.palette).toBe(0);
  });

  test("Cmd/Ctrl + K before it is there fetches it and opens it, with the props it is drawn with", async () => {
    const Launcher: PaletteLauncher = shell.PaletteLauncher;
    render(<Launcher palette={shell.palette} projects={[] as Array<never>} />);

    // The shortcut is the palette's from the first frame: the browser's own use of it is held back.
    expect(keyDown(document, "k")).toBe(false);

    await waitFor(() => {
      expect(screen.getByTestId("palette")).toHaveTextContent(
        'open "" with 0 projects',
      );
    });
    expect(mockFetched.palette).toBe(1);
  });

  test("the toggle event before it is there opens it on the query asked for", async () => {
    const Launcher: PaletteLauncher = shell.PaletteLauncher;
    render(<Launcher palette={shell.palette} />);

    act(() => {
      shell.events.dispatchEvent(shell.names.COMMAND_PALETTE_TOGGLE, {
        initialQuery: "checkout",
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("palette")).toHaveTextContent(
        'open "checkout"',
      );
    });
  });

  test("is fetched once the page has settled, and then answers its ways in itself", async () => {
    jest.useFakeTimers();
    const Launcher: PaletteLauncher = shell.PaletteLauncher;
    render(<Launcher palette={shell.palette} />);

    act(() => {
      jest.advanceTimersByTime(SHELL_SURFACE_PREFETCH_DELAY_MS - 1);
    });
    expect(mockFetched.palette).toBe(0);

    await act(async () => {
      jest.advanceTimersByTime(1);
      await Promise.resolve();
    });

    jest.useRealTimers();

    await waitFor(() => {
      expect(screen.getByTestId("palette")).toHaveTextContent("closed");
    });
    expect(mockFetched.palette).toBe(1);

    // There, it is the palette's own: a toggle opens it, and a second closes it.
    act(() => {
      shell.events.dispatchEvent(shell.names.COMMAND_PALETTE_TOGGLE);
    });
    expect(screen.getByTestId("palette")).toHaveTextContent('open ""');

    act(() => {
      shell.events.dispatchEvent(shell.names.COMMAND_PALETTE_TOGGLE);
    });
    expect(screen.getByTestId("palette")).toHaveTextContent("closed");
  });

  test("a palette fetched before is there from the first frame", async () => {
    const Launcher: PaletteLauncher = shell.PaletteLauncher;
    const first: ReturnType<typeof render> = render(
      <Launcher palette={shell.palette} />,
    );

    keyDown(document, "k");

    await waitFor(() => {
      expect(screen.getByTestId("palette")).toBeInTheDocument();
    });

    first.unmount();
    render(<Launcher palette={shell.palette} />);

    expect(screen.getByTestId("palette")).toHaveTextContent("closed");
    expect(mockFetched.palette).toBe(1);
  });
});

describe("Ask AI, before and after it is fetched (#12412)", () => {
  test("draws nothing and fetches nothing at first", async () => {
    const Launcher: PanelLauncher = shell.PanelLauncher;
    const view: ReturnType<typeof render> = render(
      <Launcher panel={shell.panel} />,
    );

    await act(async () => {
      await Promise.resolve();
    });

    expect(view.container).toBeEmptyDOMElement();
    expect(mockFetched.panel).toBe(0);
  });

  test("the header's toggle before it is there opens it, once", async () => {
    const Launcher: PanelLauncher = shell.PanelLauncher;
    render(<Launcher panel={shell.panel} />);

    act(() => {
      shell.askAi.toggleAskAi();
    });

    await waitFor(() => {
      expect(screen.getByTestId("panel")).toHaveTextContent("open as it is");
    });
    expect(mockFetched.panel).toBe(1);
  });

  test("a prompt asked for before it is there opens it on that prompt", async () => {
    const Launcher: PanelLauncher = shell.PanelLauncher;
    render(<Launcher panel={shell.panel} />);

    act(() => {
      shell.askAi.openAskAi({ prompt: "Why is checkout slow?" });
    });

    await waitFor(() => {
      expect(screen.getByTestId("panel")).toHaveTextContent(
        "open Why is checkout slow?",
      );
    });
  });

  test("a request made before anything was listening is not lost", async () => {
    shell.askAi.openAskAi({ prompt: "What changed at 9:00?" });

    const Launcher: PanelLauncher = shell.PanelLauncher;
    render(<Launcher panel={shell.panel} />);

    await waitFor(() => {
      expect(screen.getByTestId("panel")).toHaveTextContent(
        "open What changed at 9:00?",
      );
    });
  });

  /*
   * The chat's own address asks for the panel and passes the browser on to
   * the page beside it (AICopilot): the panel lets that one navigation by.
   */
  test("the chat's address, asking before it is there, opens it on the page it passed the browser on to", async () => {
    window.history.replaceState(null, "", "/dashboard/project/ai/chat");

    const Launcher: PanelLauncher = shell.PanelLauncher;
    render(<Launcher panel={shell.panel} />);

    act(() => {
      shell.askAi.openAskAi({ isForwarded: true });
      window.history.replaceState(null, "", "/dashboard/project/home");
    });

    // The forward is done: the next navigation is the person's own.
    await waitFor(() => {
      expect(screen.getByTestId("panel")).toHaveTextContent(/^open as it is$/);
    });
  });

  test("the chat's address, whose forward is still to come when it is there, has it let by", async () => {
    window.history.replaceState(null, "", "/dashboard/project/ai/chat");

    const Launcher: PanelLauncher = shell.PanelLauncher;
    render(<Launcher panel={shell.panel} />);

    act(() => {
      shell.askAi.openAskAi({ isForwarded: true });
    });

    await waitFor(() => {
      expect(screen.getByTestId("panel")).toHaveTextContent(
        /^open as it is, forwarded$/,
      );
    });
  });

  test("Cmd/Ctrl + I before it is there opens it, but not from a text box or over a dialog", async () => {
    const Launcher: PanelLauncher = shell.PanelLauncher;
    render(<Launcher panel={shell.panel} />);

    // Typing: the keys are the editor's italics.
    const textBox: HTMLTextAreaElement = document.createElement("textarea");
    document.body.appendChild(textBox);
    expect(keyDown(textBox, "i")).toBe(true);

    // A dialog over the page keeps them.
    const dialog: HTMLDivElement = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    document.body.appendChild(dialog);
    expect(keyDown(window, "i")).toBe(true);
    dialog.remove();

    await act(async () => {
      await Promise.resolve();
    });
    expect(mockFetched.panel).toBe(0);

    expect(keyDown(window, "i")).toBe(false);

    await waitFor(() => {
      expect(screen.getByTestId("panel")).toHaveTextContent("open as it is");
    });
  });

  test("is fetched once the page has settled, closed", async () => {
    jest.useFakeTimers();
    const Launcher: PanelLauncher = shell.PanelLauncher;
    render(<Launcher panel={shell.panel} />);

    await act(async () => {
      jest.advanceTimersByTime(SHELL_SURFACE_PREFETCH_DELAY_MS);
      await Promise.resolve();
    });

    jest.useRealTimers();

    await waitFor(() => {
      expect(screen.getByTestId("panel")).toHaveTextContent("closed");
    });
    expect(mockFetched.panel).toBe(1);
  });
});

/*
 * Their words load with them, as an area's (#12651): each is there once
 * its code and its words in the reader's language are both in, so its
 * first frame is in that language - fetched once the page has settled, or
 * at once by a way in used before then.
 */
describe("their words in the reader's language, which load with them (#12651)", () => {
  // An area loader as Utils/i18n.ts hands one, holding the words back until released.
  interface HeldWords {
    asked: Array<string>;
    release: () => void;
  }

  const holdWords: (load?: (area: string) => Promise<void>) => HeldWords = (
    load?: (area: string) => Promise<void>,
  ): HeldWords => {
    let release: () => void = (): void => {};
    const held: Promise<void> = new Promise<void>((resolve: () => void) => {
      release = resolve;
    });
    const asked: Array<string> = [];

    shell.localeAreas.setLocaleAreaLoader({
      loadArea: (area: string): Promise<void> => {
        asked.push(area);
        return load ? load(area) : held;
      },
      loadAreasIn: async (): Promise<void> => {},
    });

    return {
      asked: asked,
      release: (): void => {
        release();
      },
    };
  };

  test("Ask AI asked for before it is there opens once its words are in, not on its code alone", async () => {
    const words: HeldWords = holdWords();
    const Launcher: PanelLauncher = shell.PanelLauncher;
    render(<Launcher panel={shell.panel} />);

    act(() => {
      shell.askAi.openAskAi({ prompt: "Why is checkout slow?" });
    });

    await waitFor(() => {
      expect(mockFetched.panel).toBe(1);
    });
    await act(async () => {
      await Promise.resolve();
    });

    // Its code is in, its words are not: nothing is drawn in English first.
    expect(screen.queryByTestId("panel")).not.toBeInTheDocument();
    expect(words.asked).toEqual([PANEL_AREA]);

    await act(async () => {
      words.release();
    });

    await waitFor(() => {
      expect(screen.getByTestId("panel")).toHaveTextContent(
        "open Why is checkout slow?",
      );
    });
  });

  test("Cmd/Ctrl + K before the palette is there opens it once its words are in, not on its code alone", async () => {
    const words: HeldWords = holdWords();
    const Launcher: PaletteLauncher = shell.PaletteLauncher;
    render(<Launcher palette={shell.palette} />);

    expect(keyDown(document, "k")).toBe(false);

    await waitFor(() => {
      expect(mockFetched.palette).toBe(1);
    });
    await act(async () => {
      await Promise.resolve();
    });

    expect(screen.queryByTestId("palette")).not.toBeInTheDocument();
    expect(words.asked).toEqual([PALETTE_AREA]);

    await act(async () => {
      words.release();
    });

    await waitFor(() => {
      expect(screen.getByTestId("palette")).toHaveTextContent('open ""');
    });
  });

  test("fetched once the page has settled, each brings its words, and each its own", async () => {
    const words: HeldWords = holdWords(async (): Promise<void> => {});
    jest.useFakeTimers();
    const Palette: PaletteLauncher = shell.PaletteLauncher;
    const Panel: PanelLauncher = shell.PanelLauncher;
    render(
      <>
        <Palette palette={shell.palette} />
        <Panel panel={shell.panel} />
      </>,
    );

    expect(words.asked).toEqual([]);

    await act(async () => {
      jest.advanceTimersByTime(SHELL_SURFACE_PREFETCH_DELAY_MS);
      await Promise.resolve();
    });

    jest.useRealTimers();

    await waitFor(() => {
      expect(screen.getByTestId("palette")).toHaveTextContent("closed");
      expect(screen.getByTestId("panel")).toHaveTextContent("closed");
    });
    expect([...words.asked].sort()).toEqual([PANEL_AREA, PALETTE_AREA].sort());
  });

  test("words that cannot be fetched leave it in English: it still opens, as it was asked to", async () => {
    holdWords(async (): Promise<void> => {
      throw new Error("Failed to fetch");
    });
    const Launcher: PanelLauncher = shell.PanelLauncher;
    render(<Launcher panel={shell.panel} />);

    act(() => {
      shell.askAi.toggleAskAi();
    });

    await waitFor(() => {
      expect(screen.getByTestId("panel")).toHaveTextContent("open as it is");
    });
  });
});

describe("the shortcuts, with the surface there or not", () => {
  const press: (
    init: KeyboardEventInit,
    target?: HTMLElement | undefined,
  ) => KeyboardEvent = (
    init: KeyboardEventInit,
    target?: HTMLElement | undefined,
  ): KeyboardEvent => {
    const event: KeyboardEvent = new KeyboardEvent("keydown", {
      bubbles: true,
      cancelable: true,
      ...init,
    });

    if (target) {
      Object.defineProperty(event, "target", { value: target });
    }

    return event;
  };

  test("Cmd/Ctrl + K is the palette's alone, with no other modifier", () => {
    expect(isCommandPaletteShortcut(press({ key: "k", metaKey: true }))).toBe(
      true,
    );
    expect(isCommandPaletteShortcut(press({ key: "K", ctrlKey: true }))).toBe(
      true,
    );
    expect(isCommandPaletteShortcut(press({ key: "k" }))).toBe(false);
    expect(
      isCommandPaletteShortcut(
        press({ key: "k", metaKey: true, shiftKey: true }),
      ),
    ).toBe(false);
    expect(
      isCommandPaletteShortcut(
        press({ key: "k", ctrlKey: true, altKey: true }),
      ),
    ).toBe(false);
    expect(isCommandPaletteShortcut(press({ key: "j", metaKey: true }))).toBe(
      false,
    );
  });

  test("Cmd/Ctrl + I is Ask AI's, but a text box's italics where one is typed in", () => {
    const textBox: HTMLTextAreaElement = document.createElement("textarea");
    const input: HTMLInputElement = document.createElement("input");
    const panelBox: HTMLDivElement = document.createElement("div");
    panelBox.setAttribute("data-testid", "ask-ai-panel");
    const composer: HTMLTextAreaElement = document.createElement("textarea");
    panelBox.appendChild(composer);
    document.body.append(textBox, input, panelBox);

    expect(isAskAiShortcut(press({ key: "i", metaKey: true }))).toBe(true);
    expect(isAskAiShortcut(press({ key: "I", ctrlKey: true }))).toBe(true);
    expect(isAskAiShortcut(press({ key: "i", metaKey: true }, textBox))).toBe(
      false,
    );
    expect(isAskAiShortcut(press({ key: "i", ctrlKey: true }, input))).toBe(
      false,
    );
    // Ask AI's own composer has no italics: there, the keys are Ask AI's.
    expect(isAskAiShortcut(press({ key: "i", metaKey: true }, composer))).toBe(
      true,
    );
    expect(
      isAskAiShortcut(press({ key: "i", metaKey: true, altKey: true })),
    ).toBe(false);
    expect(isAskAiShortcut(press({ key: "i" }))).toBe(false);
  });
});
