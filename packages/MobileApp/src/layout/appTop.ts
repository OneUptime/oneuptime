import { createContext, useContext, type Context } from "react";
import { HeaderHeightContext } from "@react-navigation/elements";

/*
 * How far below the window's top edge the app starts: 0, or the height of the
 * line that stands above it (components/OfflineBanner.tsx).
 */
export const AppTopContext: Context<number> = createContext<number>(0);

/**
 * How far below the window's top edge the screen this is called in starts:
 * where the app does, and then the bar above the screen. For whatever is
 * placed by the window, as the halves of a folded screen are, and the room a
 * keyboard takes.
 */
export function useScreenTop(): number {
  const appTop: number = useContext(AppTopContext);
  // Nothing outside a navigator (a test).
  const headerHeight: number | undefined = useContext(HeaderHeightContext);
  return appTop + (headerHeight ?? 0);
}
