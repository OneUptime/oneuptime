/*
 * Type-only on purpose: the one place the palette is loaded is the import()
 * below, so it stays out of the first load of every page.
 */
import type DashboardCommandPalette from "./DashboardCommandPalette";
import type { ComponentProps } from "./DashboardCommandPalette";
import { isCommandPaletteShortcut } from "./CommandPaletteShortcut";
import { ShellSurface, useShellSurface } from "../Shell/ShellSurface";
import EventName from "../../Utils/EventName";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import { LazyLibrary } from "Common/UI/Utils/LazyLibrary";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
} from "react";

/*
 * The command palette as every page mounts it (App.tsx). It draws nothing
 * until it is opened, yet every page's first load carried it: the palette,
 * the index of every page and of every record's pages it searches
 * (PageSearchIndex, RecordPageSearchIndex) and its record searches (#12412).
 * So it is a file of its own, fetched once the page has settled
 * (ShellSurface). Cmd/Ctrl + K or the COMMAND_PALETTE_TOGGLE event before
 * then fetch it at once, and open it the moment it is there, with the
 * query asked for.
 */
const commandPalette: LazyLibrary<typeof DashboardCommandPalette> =
  new LazyLibrary<typeof DashboardCommandPalette>(
    async (): Promise<typeof DashboardCommandPalette> => {
      return (await import("./DashboardCommandPalette")).default;
    },
  );

// Fetches the palette, once however many ask.
export const loadDashboardCommandPalette: () => Promise<
  typeof DashboardCommandPalette
> = (): Promise<typeof DashboardCommandPalette> => {
  return commandPalette.load();
};

// How the palette was asked to open before it was there.
interface OpenRequest {
  initialQuery: string;
}

const LazyDashboardCommandPalette: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const palette: ShellSurface<typeof DashboardCommandPalette> =
    useShellSurface(commandPalette);
  const openRequest: React.MutableRefObject<OpenRequest | null> =
    useRef<OpenRequest | null>(null);
  const isThere: boolean = palette.surface !== null;
  const ask: () => void = palette.ask;

  // Until the palette is there, its ways in wait for it here.
  useEffect(() => {
    if (isThere) {
      return;
    }

    const onToggle: (event?: CustomEvent) => void = (
      event?: CustomEvent,
    ): void => {
      const detail: { initialQuery?: unknown } | undefined = event?.detail as
        | { initialQuery?: unknown }
        | undefined;

      openRequest.current = {
        initialQuery:
          typeof detail?.initialQuery === "string" ? detail.initialQuery : "",
      };
      ask();
    };

    const onKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (!isCommandPaletteShortcut(event)) {
        return;
      }

      event.preventDefault();
      openRequest.current = { initialQuery: "" };
      ask();
    };

    GlobalEvents.addEventListener(EventName.COMMAND_PALETTE_TOGGLE, onToggle);
    document.addEventListener("keydown", onKeyDown);

    return () => {
      GlobalEvents.removeEventListener(
        EventName.COMMAND_PALETTE_TOGGLE,
        onToggle,
      );
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [isThere, ask]);

  /*
   * Once it is there - its own listeners in place, as a child's effects run
   * before this one's - it opens as it was asked to.
   */
  useEffect(() => {
    const request: OpenRequest | null = openRequest.current;

    if (!isThere || !request) {
      return;
    }

    openRequest.current = null;
    GlobalEvents.dispatchEvent(EventName.COMMAND_PALETTE_TOGGLE, {
      open: true,
      initialQuery: request.initialQuery,
    });
  }, [isThere]);

  // A fetch that failed opens nothing: the next Cmd/Ctrl + K asks again.
  useEffect(() => {
    if (palette.error) {
      openRequest.current = null;
    }
  }, [palette.error]);

  if (!palette.surface) {
    return <></>;
  }

  const Palette: typeof DashboardCommandPalette = palette.surface;

  return <Palette {...props} />;
};

export default LazyDashboardCommandPalette;
