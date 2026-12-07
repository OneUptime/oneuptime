import TabElement, { Tab, TabsVariant } from "./Tab";
import { TabPanelOpenedContext } from "./MountWhenTabOpened";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";

export const DEFAULT_TABS_URL_PARAM_KEY: string = "tab";

/*
 * Tracks active URL query keys claimed by mounted <Tabs> instances so two
 * simultaneously mounted tab strips do not overwrite each other's param.
 */
const claimedTabUrlParams: Set<string> = new Set<string>();

/*
 * Tracks URL query keys that <Tabs> itself wrote via history.replaceState so
 * test runners can strip only tab-owned params between tests without clobbering
 * pathnames or unrelated query params.
 */
const writtenTabUrlParams: Set<string> = new Set<string>();

export function resetClaimedTabUrlParams(): void {
  claimedTabUrlParams.clear();
}

export function resetTabUrlStateForTests(): void {
  claimedTabUrlParams.clear();

  if (
    writtenTabUrlParams.size > 0 &&
    typeof window !== "undefined" &&
    typeof window.history?.replaceState === "function"
  ) {
    try {
      const url: URL = new URL(window.location.href);
      let changed: boolean = false;

      for (const paramKey of writtenTabUrlParams) {
        if (url.searchParams.has(paramKey)) {
          url.searchParams.delete(paramKey);
          changed = true;
        }
      }

      if (changed) {
        window.history.replaceState(
          window.history.state,
          "",
          `${url.pathname}${url.search}${url.hash}`,
        );
      }
    } catch {
      // Ignore history errors in restricted environments.
    }
  }

  writtenTabUrlParams.clear();
}

type GlobalWithTabsUrlReset = typeof globalThis & {
  __oneuptimeResetTabsUrlState?: Set<() => void>;
};

if (typeof globalThis !== "undefined") {
  const globalWithReset: GlobalWithTabsUrlReset =
    globalThis as GlobalWithTabsUrlReset;

  if (!globalWithReset.__oneuptimeResetTabsUrlState) {
    globalWithReset.__oneuptimeResetTabsUrlState = new Set<() => void>();
  }

  globalWithReset.__oneuptimeResetTabsUrlState.add(resetTabUrlStateForTests);
}

export function toTabUrlSlug(name: string): string {
  const slug: string = name
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");

  return slug || name.trim().toLowerCase();
}

function readTabParamFromUrl(paramKey: string): string | null {
  if (typeof window === "undefined") {
    return null;
  }

  try {
    const params: URLSearchParams = new URLSearchParams(window.location.search);
    return params.get(paramKey);
  } catch {
    return null;
  }
}

function writeTabParamToUrl(paramKey: string, slug: string | null): void {
  if (
    typeof window === "undefined" ||
    typeof window.history?.replaceState !== "function"
  ) {
    return;
  }

  try {
    const url: URL = new URL(window.location.href);

    if (slug) {
      url.searchParams.set(paramKey, slug);
    } else {
      url.searchParams.delete(paramKey);
    }

    const nextAddress: string = `${url.pathname}${url.search}${url.hash}`;
    const currentAddress: string = `${window.location.pathname}${window.location.search}${window.location.hash}`;

    if (nextAddress !== currentAddress) {
      window.history.replaceState(window.history.state, "", nextAddress);

      if (slug) {
        writtenTabUrlParams.add(paramKey);
      } else {
        writtenTabUrlParams.delete(paramKey);
      }
    }
  } catch {
    // Ignore history errors in restricted environments.
  }
}

function findTabByUrlValue(
  tabs: Array<Tab>,
  rawValue: string | null,
): Tab | undefined {
  if (!rawValue) {
    return undefined;
  }

  const trimmed: string = rawValue.trim();

  if (!trimmed) {
    return undefined;
  }

  const lower: string = trimmed.toLowerCase();
  const slug: string = toTabUrlSlug(trimmed);

  return tabs.find((tab: Tab): boolean => {
    return (
      tab.name === trimmed ||
      tab.name.toLowerCase() === lower ||
      toTabUrlSlug(tab.name) === slug
    );
  });
}

export interface ComponentProps {
  tabs: Array<Tab>;
  onTabChange: (tab: Tab) => void;
  /*
   * What the row of tabs is for, in English and looked up like any other
   * words ("Incident on-call rules", "Pod"). A screen reader says it as it
   * enters the row: every row was called "Tabs", so two on a page could not
   * be told apart (#9136).
   */
  label: string;
  /**
   * Tab selected on first render (e.g. restored from a URL param).
   * Falls back to the first tab when absent or unknown.
   */
  initialTabName?: string | undefined;
  /**
   * Query parameter name used to sync the active tab to the URL via
   * `history.replaceState` so Refresh, Back, and shared links preserve the
   * active tab.
   *
   * Defaults to `"tab"` when `initialTabName` is not passed (pages passing
   * `initialTabName` often manage their own URL parameter such as `?channel=`
   * or `?kind=`, and can still opt in by passing a string `urlParamKey`).
   * Pass `false` to disable URL syncing (e.g., for tabs inside a modal).
   */
  urlParamKey?: string | false | undefined;
  /*
   * Focus the tab selected on first render, as a click on it leaves it:
   * for a page that opens a tab for the reader (AppPlatforms' Set up
   * alerts), so a keyboard carries on from there.
   */
  focusInitialTab?: boolean | undefined;
  /*
   * A few tabs inside a card, such as one per client to set up: on a narrow
   * screen the tab row wraps onto a second line instead of scrolling
   * sideways, so no tab is out of sight, and the panel starts at the card's
   * edge like everything else in it. Left out, the row scrolls on a phone
   * and the panel is set in a little, as it always was.
   */
  wrap?: boolean | undefined;
  // Pills (the default) or an underlined row (TabsVariant).
  variant?: TabsVariant | undefined;
  /*
   * Keep inactive tab panels mounted (with the HTML `hidden` attribute)
   * instead of unmounting them on switch. Useful when switching tabs must
   * preserve background polling, live header status callbacks, or chart zoom
   * state without re-fetching. A part of a panel that only the reader needs
   * waits for its tab to be opened inside MountWhenTabOpened.
   */
  keepPanelsMounted?: boolean | undefined;
  /*
   * Programmatically move the active tab (for example, when a header notice
   * jumps the reader to the Telemetry & AI tab).
   */
  selectedTabName?: string | undefined;
}

/*
 * The ARIA tabs pattern (https://www.w3.org/WAI/ARIA/apg/patterns/tabs/):
 * a tablist named by `label`, tabs that are buttons, one of them in the Tab
 * order (roving tabindex), the arrow keys, Home and End moving between them
 * and choosing as they go, and the panel named by its tab. Every id comes
 * from useId, so it holds no space and two rows on one page never share one.
 */
const Tabs: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [currentTabName, setCurrentTabName] = useState<string | null>(null);
  const hasInitialized: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const requestedUrlParamKey: string | null =
    props.urlParamKey === false
      ? null
      : typeof props.urlParamKey === "string" &&
          props.urlParamKey.trim().length > 0
        ? props.urlParamKey.trim()
        : props.initialTabName === undefined
          ? DEFAULT_TABS_URL_PARAM_KEY
          : null;

  const ownedUrlParamKeyRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);

  /*
   * Claim the URL param in an effect (never during render) so SPA route
   * transitions from one tabbed page to another release the outgoing page's
   * claim before the incoming page evaluates ownership, while two
   * simultaneously mounted tab strips still avoid colliding.
   */
  useEffect(() => {
    if (
      requestedUrlParamKey &&
      !claimedTabUrlParams.has(requestedUrlParamKey)
    ) {
      claimedTabUrlParams.add(requestedUrlParamKey);
      ownedUrlParamKeyRef.current = requestedUrlParamKey;
    }

    return () => {
      const key: string | null = ownedUrlParamKeyRef.current;

      if (key) {
        claimedTabUrlParams.delete(key);
        ownedUrlParamKeyRef.current = null;
      }
    };
  }, [requestedUrlParamKey]);

  const baseId: string = useId();

  type GetTabIdFunction = (index: number) => string;

  const getTabId: GetTabIdFunction = (index: number): string => {
    return `${baseId}tab-${index}`;
  };

  const tabPanelId: string = `${baseId}tabpanel`;

  const getTabPanelId: (index: number) => string = (index: number): string => {
    return props.keepPanelsMounted ? `${baseId}tabpanel-${index}` : tabPanelId;
  };

  /*
   * When the active tab changes as a result of keyboard arrow navigation we move
   * DOM focus onto the newly active tab (roving tabindex pattern). This ref keeps
   * us from stealing focus when the tab changes for any other reason (e.g. click).
   */
  const moveFocusToActiveTab: React.MutableRefObject<boolean> = useRef<boolean>(
    Boolean(props.focusInitialTab),
  );

  const currentIndex: number = props.tabs.findIndex((t: Tab) => {
    return t.name === currentTabName;
  });

  /*
   * The tabs shown so far, for the MountWhenTabOpened parts of a kept-mounted
   * panel. Set while rendering, so a part mounts in the commit that first
   * shows its tab: onTabChange, which runs an action waiting for the tab,
   * comes after it.
   */
  const [openedTabNames, setOpenedTabNames] = useState<Array<string>>([]);

  if (currentTabName !== null && !openedTabNames.includes(currentTabName)) {
    setOpenedTabNames([...openedTabNames, currentTabName]);
  }

  useEffect(() => {
    if (moveFocusToActiveTab.current && currentIndex >= 0) {
      document.getElementById(getTabId(currentIndex))?.focus();
      moveFocusToActiveTab.current = false;
    }
  }, [currentTabName]);

  /*
   * Only play the subtle panel entrance when switching between tabs, not on
   * first mount (where the page itself handles arrival and a URL-driven modal
   * inside a tab should never sit beneath an animating ancestor).
   */
  const hasSwitchedTabRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  type SelectTabFunction = (name: string) => void;

  const selectTab: SelectTabFunction = (name: string): void => {
    if (name !== currentTabName) {
      hasSwitchedTabRef.current = true;
    }

    setCurrentTabName(name);

    const urlKey: string | null = ownedUrlParamKeyRef.current;

    if (urlKey) {
      const nextIndex: number = props.tabs.findIndex((t: Tab) => {
        return t.name === name;
      });

      writeTabParamToUrl(urlKey, nextIndex > 0 ? toTabUrlSlug(name) : null);
    }
  };

  type ActivateTabAtFunction = (index: number) => void;

  const activateTabAt: ActivateTabAtFunction = (index: number): void => {
    const tab: Tab | undefined = props.tabs[index];

    if (!tab) {
      return;
    }

    moveFocusToActiveTab.current = true;
    selectTab(tab.name);
  };

  type HandleTabListKeyDownFunction = (
    event: React.KeyboardEvent<HTMLElement>,
  ) => void;

  const handleTabListKeyDown: HandleTabListKeyDownFunction = (
    event: React.KeyboardEvent<HTMLElement>,
  ): void => {
    const count: number = props.tabs.length;

    if (count === 0) {
      return;
    }

    const fromIndex: number = currentIndex < 0 ? 0 : currentIndex;

    /*
     * The row reads in the page's direction: in a right-to-left page the
     * tab on the right is the one before, so ArrowRight goes back.
     */
    const isRightToLeft: boolean =
      (event.currentTarget.closest("[dir]")?.getAttribute("dir") ||
        document.documentElement.dir) === "rtl";
    const forwardKey: string = isRightToLeft ? "ArrowLeft" : "ArrowRight";
    const backwardKey: string = isRightToLeft ? "ArrowRight" : "ArrowLeft";

    if (event.key === forwardKey || event.key === "ArrowDown") {
      event.preventDefault();
      activateTabAt((fromIndex + 1) % count);
    } else if (event.key === backwardKey || event.key === "ArrowUp") {
      event.preventDefault();
      activateTabAt((fromIndex - 1 + count) % count);
    } else if (event.key === "Home") {
      event.preventDefault();
      activateTabAt(0);
    } else if (event.key === "End") {
      event.preventDefault();
      activateTabAt(count - 1);
    }
  };

  const tabsRef: React.MutableRefObject<Array<Tab>> = useRef<Array<Tab>>(
    props.tabs,
  );
  tabsRef.current = props.tabs;

  // Keep active tab synced on browser Back / Forward navigation.
  useEffect(() => {
    const urlKey: string | null = ownedUrlParamKeyRef.current;

    if (!urlKey || typeof window === "undefined") {
      return undefined;
    }

    const handlePopState: () => void = (): void => {
      const currentTabs: Array<Tab> = tabsRef.current;

      if (currentTabs.length === 0) {
        return;
      }

      const matched: Tab | undefined = findTabByUrlValue(
        currentTabs,
        readTabParamFromUrl(urlKey),
      );

      hasSwitchedTabRef.current = true;
      setCurrentTabName(matched ? matched.name : currentTabs[0]!.name);
    };

    window.addEventListener("popstate", handlePopState);

    return () => {
      window.removeEventListener("popstate", handlePopState);
    };
  }, [requestedUrlParamKey]);

  // Initialize current tab only once, or when the tab list names change
  useEffect(() => {
    const tabNames: Array<string> = props.tabs.map((t: Tab) => {
      return t.name;
    });

    if (!hasInitialized.current && props.tabs.length > 0) {
      hasInitialized.current = true;

      const urlKey: string | null = ownedUrlParamKeyRef.current;
      const fromUrl: Tab | undefined = urlKey
        ? findTabByUrlValue(props.tabs, readTabParamFromUrl(urlKey))
        : undefined;

      if (fromUrl) {
        setCurrentTabName(fromUrl.name);
        return;
      }

      setCurrentTabName(
        props.initialTabName && tabNames.includes(props.initialTabName)
          ? props.initialTabName
          : props.tabs[0]!.name,
      );
      return;
    }

    // If current tab no longer exists in the list, reset to first
    if (currentTabName && !tabNames.includes(currentTabName)) {
      setCurrentTabName(props.tabs.length > 0 ? props.tabs[0]!.name : null);
    }
  }, [
    props.tabs
      .map((t: Tab) => {
        return t.name;
      })
      .join(","),
  ]);

  // Sync programmatic tab selection when provided by the parent.
  useEffect(() => {
    if (!props.selectedTabName) {
      return;
    }

    const exists: boolean = props.tabs.some((t: Tab): boolean => {
      return t.name === props.selectedTabName;
    });

    if (exists && props.selectedTabName !== currentTabName) {
      selectTab(props.selectedTabName);
    }
  }, [props.selectedTabName]);

  // Find the current tab object by name
  const currentTab: Tab | undefined = props.tabs[currentIndex];

  useEffect(() => {
    if (currentTab && props.onTabChange) {
      props.onTabChange(currentTab);
    }
  }, [currentTabName]);

  const isUnderline: boolean = props.variant === TabsVariant.Underline;

  let tabListClassName: string =
    "flex space-x-2 overflow-x-auto md:overflow-visible md:space-x-4";

  if (props.wrap) {
    tabListClassName = "flex flex-wrap gap-2 py-3 md:gap-x-4";
  }

  if (isUnderline) {
    tabListClassName = `flex gap-x-6 border-b border-gray-200 ${
      props.wrap ? "flex-wrap" : "overflow-x-auto"
    }`;
  }

  let tabPanelClassName: string = props.wrap ? "mt-3" : "mt-3 ml-1";

  if (isUnderline) {
    tabPanelClassName = "mt-4";
  }

  return (
    <div>
      <div
        role="tablist"
        aria-orientation="horizontal"
        className={tabListClassName}
        aria-label={translator.translateText(props.label)}
        onKeyDown={handleTabListKeyDown}
      >
        {props.tabs.map((tab: Tab, index: number) => {
          return (
            <TabElement
              key={tab.name}
              id={getTabId(index)}
              tab={tab}
              onClick={() => {
                selectTab(tab.name);
              }}
              isSelected={index === currentIndex}
              tabPanelId={getTabPanelId(index)}
              isInWrappingRow={props.wrap}
              variant={props.variant}
            />
          );
        })}
      </div>
      {props.keepPanelsMounted ? (
        props.tabs.map((tab: Tab, index: number) => {
          const isSelected: boolean = index === currentIndex;

          return (
            <div
              key={tab.name}
              id={getTabPanelId(index)}
              role="tabpanel"
              hidden={!isSelected}
              tabIndex={isSelected ? 0 : undefined}
              aria-labelledby={getTabId(index)}
              className={
                isSelected
                  ? `${tabPanelClassName} ${hasSwitchedTabRef.current ? "ou-animate-panel-in " : ""}rounded-md focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2`
                  : "hidden"
              }
            >
              <TabPanelOpenedContext.Provider
                value={isSelected || openedTabNames.includes(tab.name)}
              >
                {tab.children}
              </TabPanelOpenedContext.Provider>
            </div>
          );
        })
      ) : currentTab ? (
        <div
          key={currentTab.name}
          id={tabPanelId}
          role="tabpanel"
          /*
           * In the Tab order, so Tab moves from the row into a panel that
           * holds no control of its own and a screen reader says its name.
           */
          tabIndex={0}
          aria-labelledby={getTabId(currentIndex)}
          className={`${tabPanelClassName} ${hasSwitchedTabRef.current ? "ou-animate-panel-in " : ""}rounded-md focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2`}
        >
          {currentTab.children}
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

export default Tabs;
