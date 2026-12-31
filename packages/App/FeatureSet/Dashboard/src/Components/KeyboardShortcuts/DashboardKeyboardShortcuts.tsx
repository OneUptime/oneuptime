import EventName from "../../Utils/EventName";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  DASHBOARD_GO_TO_LEADER_KEY,
  DashboardGoToShortcut,
  DashboardKeyAction,
  DashboardKeyResolution,
  getChordHudGoToShortcuts,
  getListedDashboardGoToShortcuts,
  resolveDashboardKeyPress,
} from "../../Utils/KeyboardShortcuts";
import { ProjectProductsState } from "../../Utils/ProjectProducts/ProjectProductsStore";
import useProjectProducts from "../../Utils/ProjectProducts/UseProjectProducts";
import ProductKey from "Common/Types/Product/ProductKey";
import { getOffProducts } from "Common/Types/Product/ServerProducts";
// The same ":"-guard the command palette navigates behind — one definition.
import { isRoutePathNavigable } from "../CommandPalette/DashboardCommandPaletteHelpers";
import { EVENT_TRIAGE_KEYS } from "../EventView/useEventTriageShortcuts";
import Route from "Common/Types/API/Route";
import DirectionArrow from "Common/UI/Components/DirectionArrow/DirectionArrow";
import KeyboardKey from "Common/UI/Components/KeyboardShortcut/KeyboardKey";
import KeyboardShortcut, {
  KeyboardShortcutSize,
  KeyboardShortcutVariant,
} from "Common/UI/Components/KeyboardShortcut/KeyboardShortcut";
import KeyboardShortcutsModal, {
  KeyboardShortcutDescription,
  KeyboardShortcutGroup,
} from "Common/UI/Components/KeyboardShortcut/KeyboardShortcutsModal";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import Navigation from "Common/UI/Utils/Navigation";
import {
  EMPTY_KEYBOARD_SEQUENCE_STATE,
  hasOpenModalDialog,
  KEYBOARD_SEQUENCE_TIMEOUT_IN_MS,
  KeyboardSequenceState,
} from "Common/UI/Utils/GlobalKeyboardShortcut";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

/**
 * The dashboard's global keyboard layer. Mounted once in App.tsx, beside the
 * command palette and the Ask AI dialog, and it owns two things:
 *
 *  - "g then <key>" navigation, so moving between products costs two
 *    keystrokes instead of a trip through a menu, and
 *  - "?", which opens the dialog listing every global shortcut — including the
 *    ones other components own (Cmd/Ctrl+K, Cmd/Ctrl+I, "/"), because a
 *    shortcut nobody can find is a shortcut nobody uses.
 *
 * Deliberately thin: every decision about whether a keypress is ours lives in
 * resolveDashboardKeyPress, where it can be pinned without a browser. All this
 * does is read the DOM for the two facts the resolver needs, and carry out the
 * answer.
 */
const DashboardKeyboardShortcuts: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const [isModalVisible, setIsModalVisible] = useState<boolean>(false);
  const [isChordHudVisible, setIsChordHudVisible] = useState<boolean>(false);
  // The products the project hides leave the dialog's list (#6814).
  const products: ProjectProductsState = useProjectProducts();

  const sequenceStateRef: React.MutableRefObject<KeyboardSequenceState> =
    useRef<KeyboardSequenceState>(EMPTY_KEYBOARD_SEQUENCE_STATE);

  const chordTimeoutRef: React.MutableRefObject<ReturnType<
    typeof setTimeout
  > | null> = useRef<ReturnType<typeof setTimeout> | null>(null);

  const clearChordTimeout: () => void = useCallback((): void => {
    if (chordTimeoutRef.current !== null) {
      clearTimeout(chordTimeoutRef.current);
      chordTimeoutRef.current = null;
    }
  }, []);

  const syncChordHud: (nextState: KeyboardSequenceState) => void = useCallback(
    (nextState: KeyboardSequenceState): void => {
      clearChordTimeout();

      if (nextState.leaderPressedAt !== null) {
        setIsChordHudVisible(true);
        chordTimeoutRef.current = setTimeout(() => {
          sequenceStateRef.current = EMPTY_KEYBOARD_SEQUENCE_STATE;
          chordTimeoutRef.current = null;
          setIsChordHudVisible(false);
        }, KEYBOARD_SEQUENCE_TIMEOUT_IN_MS);
        return;
      }

      setIsChordHudVisible(false);
    },
    [clearChordTimeout],
  );

  useEffect(() => {
    return () => {
      clearChordTimeout();
    };
  }, [clearChordTimeout]);

  const closeModal: () => void = useCallback((): void => {
    setIsModalVisible(false);
  }, []);

  // Opened by the Help menu and the command palette as well as by "?".
  useEffect(() => {
    const toggle: () => void = (): void => {
      sequenceStateRef.current = EMPTY_KEYBOARD_SEQUENCE_STATE;
      syncChordHud(EMPTY_KEYBOARD_SEQUENCE_STATE);
      setIsModalVisible((visible: boolean) => {
        return !visible;
      });
    };

    GlobalEvents.addEventListener(EventName.KEYBOARD_SHORTCUTS_TOGGLE, toggle);

    return () => {
      GlobalEvents.removeEventListener(
        EventName.KEYBOARD_SHORTCUTS_TOGGLE,
        toggle,
      );
    };
  }, [syncChordHud]);

  const navigateToPageMap: (pageMap: PageMap) => void = useCallback(
    (pageMap: PageMap): void => {
      const populatedRoute: Route = RouteUtil.populateRouteParams(
        RouteMap[pageMap] as Route,
      );

      /*
       * No project selected yet, so the path still carries ":projectId".
       * Navigating there would land on a broken URL — better to do nothing and
       * leave the user where they are.
       */
      if (!isRoutePathNavigable(populatedRoute.toString())) {
        return;
      }

      Navigation.navigate(populatedRoute);
    },
    [],
  );

  useEffect(() => {
    const onKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      const resolution: DashboardKeyResolution = resolveDashboardKeyPress({
        event: event,
        isShortcutsModalOpen: isModalVisible,
        isDialogOpen: hasOpenModalDialog(document),
        sequenceState: sequenceStateRef.current,
        now: Date.now(),
      });

      sequenceStateRef.current = resolution.sequenceState;
      syncChordHud(resolution.sequenceState);

      if (resolution.shouldPreventDefault) {
        event.preventDefault();
      }

      switch (resolution.action) {
        case DashboardKeyAction.OpenShortcutsModal:
          setIsModalVisible(true);
          break;
        case DashboardKeyAction.CloseShortcutsModal:
          setIsModalVisible(false);
          break;
        case DashboardKeyAction.NavigateToPage:
          if (resolution.pageMap) {
            navigateToPageMap(resolution.pageMap);
          }
          break;
        default:
          break;
      }
    };

    document.addEventListener("keydown", onKeyDown);

    return () => {
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [isModalVisible, navigateToPageMap, syncChordHud]);

  const hiddenAndOffProducts: Array<ProductKey> = [
    ...products.answer.hidden,
    // Switched off on the server (#6815): not listed either.
    ...getOffProducts(products.answer.offOnServer || {}),
  ];

  if (!isModalVisible) {
    if (!isChordHudVisible) {
      /*
       * Nothing to render until it is asked for — this component is mounted on
       * every page, so its idle state has to be free.
       */
      return <></>;
    }

    const chordHudShortcuts: Array<DashboardGoToShortcut> =
      getChordHudGoToShortcuts(hiddenAndOffProducts);

    return (
      <div
        data-testid="keyboard-chord-hud"
        role="status"
        aria-live="polite"
        aria-label={t("keyboardShortcuts.groups.goTo", "Go to")}
        className="pointer-events-none fixed bottom-4 end-4 z-40 max-w-[calc(100vw-2rem)] ou-animate-menu-in"
      >
        <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1.5 rounded-xl border border-gray-200 bg-white/95 px-3.5 py-2 text-xs text-gray-700 shadow-lg backdrop-blur-sm">
          <KeyboardShortcut
            keys={[DASHBOARD_GO_TO_LEADER_KEY]}
            size={KeyboardShortcutSize.ExtraSmall}
          />
          <DirectionArrow
            isDecorative={true}
            className="text-gray-500 font-medium"
          />
          {chordHudShortcuts.map(
            (shortcut: DashboardGoToShortcut, index: number): ReactElement => {
              return (
                <React.Fragment key={shortcut.key}>
                  {index > 0 && (
                    <span
                      aria-hidden="true"
                      className="h-1 w-1 rounded-full bg-gray-300"
                    />
                  )}
                  <span className="inline-flex items-center gap-1 whitespace-nowrap">
                    <KeyboardShortcut
                      keys={[shortcut.key]}
                      size={KeyboardShortcutSize.ExtraSmall}
                      variant={KeyboardShortcutVariant.Ghost}
                    />
                    <span className="font-medium text-gray-700">
                      {t(
                        shortcut.hudTitleKey || shortcut.titleKey,
                        shortcut.hudDefaultTitle || shortcut.defaultTitle,
                      )}
                    </span>
                  </span>
                </React.Fragment>
              );
            },
          )}
          <span
            aria-hidden="true"
            className="h-1 w-1 rounded-full bg-gray-300"
          />
          <KeyboardShortcut
            keys={[KeyboardKey.Escape]}
            size={KeyboardShortcutSize.ExtraSmall}
            variant={KeyboardShortcutVariant.Ghost}
          />
        </div>
      </div>
    );
  }

  const goToShortcuts: Array<KeyboardShortcutDescription> =
    getListedDashboardGoToShortcuts(hiddenAndOffProducts).map(
      (shortcut: DashboardGoToShortcut): KeyboardShortcutDescription => {
        return {
          id: `go-to-${shortcut.key}`,
          keySequence: [[DASHBOARD_GO_TO_LEADER_KEY], [shortcut.key]],
          description: t(shortcut.titleKey, shortcut.defaultTitle),
        };
      },
    );

  const groups: Array<KeyboardShortcutGroup> = [
    {
      id: "general",
      title: t("keyboardShortcuts.groups.general", "General"),
      shortcuts: [
        {
          id: "command-palette",
          keySequence: [[KeyboardKey.Mod, "K"]],
          description: t(
            "keyboardShortcuts.commandPalette",
            "Open the command palette",
          ),
        },
        {
          id: "ask-ai",
          keySequence: [[KeyboardKey.Mod, "I"]],
          description: t("keyboardShortcuts.askAi", "Ask AI"),
        },
        {
          id: "search-list",
          keySequence: [["/"]],
          description: t(
            "keyboardShortcuts.searchList",
            "Search the list on this page",
          ),
        },
        {
          id: "shortcuts-help",
          keySequence: [["?"]],
          description: t(
            "keyboardShortcuts.showShortcuts",
            "Show keyboard shortcuts",
          ),
        },
        {
          id: "dismiss",
          keySequence: [[KeyboardKey.Escape]],
          description: t(
            "keyboardShortcuts.dismiss",
            "Close a dialog or panel",
          ),
        },
      ],
    },
    {
      id: "go-to",
      title: t("keyboardShortcuts.groups.goTo", "Go to"),
      shortcuts: goToShortcuts,
    },
    {
      id: "triage",
      title: t("keyboardShortcuts.groups.triage", "Incident & alert triage"),
      shortcuts: [
        {
          id: "triage-acknowledge",
          keySequence: [[EVENT_TRIAGE_KEYS.Acknowledge]],
          description: t(
            "keyboardShortcuts.triageAcknowledge",
            "Acknowledge incident or alert",
          ),
        },
        {
          id: "triage-next-state",
          keySequence: [[EVENT_TRIAGE_KEYS.NextState]],
          description: t(
            "keyboardShortcuts.triageNextState",
            "Move to the next state",
          ),
        },
        {
          id: "triage-resolve",
          keySequence: [[EVENT_TRIAGE_KEYS.Resolve]],
          description: t(
            "keyboardShortcuts.triageResolve",
            "Resolve incident or alert",
          ),
        },
        {
          id: "triage-post-update",
          keySequence: [[EVENT_TRIAGE_KEYS.PostUpdate]],
          description: t(
            "keyboardShortcuts.triagePostUpdate",
            "Post update or add note",
          ),
        },
      ],
    },
  ];

  return (
    <KeyboardShortcutsModal
      groups={groups}
      title={t("keyboardShortcuts.title", "Keyboard shortcuts")}
      isTitleTranslated={true}
      description={t(
        "keyboardShortcuts.description",
        "Work faster without leaving the keyboard.",
      )}
      thenLabel={t("keyboardShortcuts.then", "then")}
      closeButtonText={t("common.close", "Close")}
      onClose={closeModal}
    />
  );
};

export default DashboardKeyboardShortcuts;
