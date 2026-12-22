import UserPreferences, {
  UserPreferenceType,
} from "../../../Utils/UserPreferences";
import User from "../../Utils/User";
import { useCallback, useEffect, useSyncExternalStore } from "react";

/*
 * Whether a person collapsed the desktop navigation sidebar, remembered for
 * them across pages and browser tabs (#13493).
 *
 * Stored per person under UserPreferenceType.SideMenuCollapsed, matching
 * useFacetSidebarWidth: the choice belongs to the screen it was set on,
 * reads synchronously on first render so the sidebar never flashes wide
 * before collapsing, syncs across mounted menus and open tabs through the
 * storage event, and clears automatically on sign-out via User.clear().
 *
 * Every browser storage read and write is guarded so a private or blocked
 * storage window still remembers the collapse state for the page session.
 */

export interface UseSideMenuCollapsedResult {
  isCollapsed: boolean;
  setIsCollapsed: (collapsed: boolean) => void;
  toggleCollapsed: () => void;
}

const getPersonId: () => string = (): string => {
  try {
    return User.getUserId()?.toString() || "";
  } catch {
    return "";
  }
};

export const getSideMenuCollapsedPreferenceKey: (personId: string) => string = (
  personId: string,
): string => {
  const trimmed: string = personId.trim();
  return trimmed || "anyone";
};

export const getSideMenuCollapsedStorageKey: (
  preferenceKey: string,
) => string = (preferenceKey: string): string => {
  return `${UserPreferenceType.SideMenuCollapsed}.${preferenceKey}`;
};

export const readStoredSideMenuCollapsed: (preferenceKey: string) => boolean = (
  preferenceKey: string,
): boolean => {
  try {
    return (
      UserPreferences.getUserPreferenceByTypeAsBoolean({
        key: preferenceKey,
        userPreferenceType: UserPreferenceType.SideMenuCollapsed,
      }) === true
    );
  } catch {
    return false;
  }
};

export const writeStoredSideMenuCollapsed: (
  preferenceKey: string,
  collapsed: boolean,
) => boolean = (preferenceKey: string, collapsed: boolean): boolean => {
  try {
    if (!collapsed) {
      UserPreferences.removeUserPreferenceByType({
        key: preferenceKey,
        userPreferenceType: UserPreferenceType.SideMenuCollapsed,
      });
      return true;
    }

    UserPreferences.saveUserPreferenceByTypeAsBoolean({
      key: preferenceKey,
      userPreferenceType: UserPreferenceType.SideMenuCollapsed,
      value: true,
    });
    return true;
  } catch {
    return false;
  }
};

class SideMenuCollapsedMemory {
  private states: Map<string, boolean> = new Map();
  private listeners: Set<() => void> = new Set();

  public get(preferenceKey: string): boolean {
    if (!this.states.has(preferenceKey)) {
      this.states.set(
        preferenceKey,
        readStoredSideMenuCollapsed(preferenceKey),
      );
    }

    return this.states.get(preferenceKey) === true;
  }

  public set(preferenceKey: string, collapsed: boolean): void {
    writeStoredSideMenuCollapsed(preferenceKey, collapsed);
    this.update(preferenceKey, collapsed);
  }

  public reload(preferenceKey: string): void {
    this.update(preferenceKey, readStoredSideMenuCollapsed(preferenceKey));
  }

  public clear(): void {
    this.states.clear();
    this.notify();
  }

  public subscribe(listener: () => void): () => void {
    this.listeners.add(listener);

    return (): void => {
      this.listeners.delete(listener);
    };
  }

  private update(preferenceKey: string, collapsed: boolean): void {
    if (
      this.states.has(preferenceKey) &&
      this.states.get(preferenceKey) === collapsed
    ) {
      return;
    }

    this.states.set(preferenceKey, collapsed);
    this.notify();
  }

  private notify(): void {
    for (const listener of Array.from(this.listeners)) {
      listener();
    }
  }
}

const memory: SideMenuCollapsedMemory = new SideMenuCollapsedMemory();

export const forgetSideMenuCollapsed: () => void = (): void => {
  memory.clear();
};

const subscribe: (listener: () => void) => () => void = (
  listener: () => void,
): (() => void) => {
  return memory.subscribe(listener);
};

const useSideMenuCollapsed: () => UseSideMenuCollapsedResult =
  (): UseSideMenuCollapsedResult => {
    const preferenceKey: string =
      getSideMenuCollapsedPreferenceKey(getPersonId());

    const getSnapshot: () => boolean = useCallback((): boolean => {
      return memory.get(preferenceKey);
    }, [preferenceKey]);

    const isCollapsed: boolean = useSyncExternalStore(
      subscribe,
      getSnapshot,
      getSnapshot,
    );

    useEffect(() => {
      if (typeof window === "undefined") {
        return undefined;
      }

      const storageKey: string = getSideMenuCollapsedStorageKey(preferenceKey);

      const onStorage: (event: StorageEvent) => void = (
        event: StorageEvent,
      ): void => {
        if (event.key !== storageKey && event.key !== null) {
          return;
        }

        memory.reload(preferenceKey);
      };

      window.addEventListener("storage", onStorage);

      return () => {
        window.removeEventListener("storage", onStorage);
      };
    }, [preferenceKey]);

    const setIsCollapsed: (collapsed: boolean) => void = useCallback(
      (collapsed: boolean): void => {
        memory.set(preferenceKey, collapsed);
      },
      [preferenceKey],
    );

    const toggleCollapsed: () => void = useCallback((): void => {
      memory.set(preferenceKey, !memory.get(preferenceKey));
    }, [preferenceKey]);

    return {
      isCollapsed,
      setIsCollapsed,
      toggleCollapsed,
    };
  };

export default useSideMenuCollapsed;
