import {
  MENTION_PLUGIN_KEY,
  SLASH_COMMANDS_PLUGIN_KEY,
} from "./CollaborativeEditorExtensions";
import { isInSight } from "./InSight";
import {
  getLinkAtCaret,
  getOpenableLinkAddress,
  LinkAtCaret,
} from "./OpenLinks";
import Icon from "../Icon/Icon";
import Button, { ButtonStyleType } from "../Button/Button";
import Input from "../Input/Input";
import { getHandDrawnButtonStateClassName } from "../Button/ButtonStates";
import LayeredPopover from "../Tooltip/LayeredPopover";
import { isInFrontmostEscapeLayer } from "../Tooltip/TooltipEscape";
import IconProp from "../../../Types/Icon/IconProp";
import useTranslator from "../../Utils/UseTranslator";
import { translationKey, Translator } from "../../Utils/TranslateTemplate";
import KeyboardKey, { KeyboardKeyUtil } from "../KeyboardShortcut/KeyboardKey";
import { normalizeLinkUrl } from "../Markdown.tsx/MarkdownEditorEnhancements";
import { Editor } from "@tiptap/core";
import { PluginKey, TextSelection } from "@tiptap/pm/state";
import React, {
  FunctionComponent,
  ReactElement,
  RefObject,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * THE MENU OVER SELECTED WORDS (#12072).
 *
 * The postmortem carries no toolbar: selecting words shows a small menu
 * just above them - bold, italic, strikethrough, code and a link for
 * someone who may write the postmortem, and Comment for anyone who may
 * comment on it. Blocks come from the "/" menu and Markdown's own
 * shortcuts ("## ", "- ", "[ ] ", "> "), and the marks have their keys
 * (Mod-B, Mod-I, Mod-K for a link, Mod-Alt-M to comment), so the page
 * starts with the postmortem, not with twenty buttons.
 *
 * It follows the selection the reader sees: shown while words are
 * selected in the postmortem, gone once the selection is a caret or has
 * left it. Below the words on a touch screen, where the phone's own menu
 * sits above them. Each button keeps the editor's focus and selection
 * while it is pressed.
 *
 * Escape puts it away, as it does every menu, and is spent there (#12705):
 * the link's address closes, back to the menu over the words, as Cancel
 * does; the menu itself goes with the selection, the caret left where the
 * selection ended. So the next Escape is the page's - a postmortem written
 * full screen leaves it - and never the same press.
 *
 * And it is the page's, under whatever stands in front of the page: a
 * dialog or a menu open over the postmortem hides it until it closes
 * (#13598). The words can stay selected while a dialog opens - its focus
 * on a button or on itself leaves the selection where it was - and the
 * menu, drawn on the layer every popup is, was left over the dialog.
 *
 * And it is drawn while the words it hangs from - where the selection
 * starts - can be seen (#13602; InSight): scrolled under the full-screen
 * view's bar, under the page's sticky header or out of the window, they
 * take it with them, and bring it back. Its Escape is the page's then. The
 * link's address, once opened, stays: its field holds the focus, and what
 * is being typed in it.
 *
 * THE CARD UNDER A LINK (#13701).
 *
 * With the caret in a link and nothing selected, a card under the link
 * shows where it goes, as the Markdown editor's link bar does: its address,
 * which opens it in a new tab, then Edit Link - the link's address, as
 * Mod-K opens it - and Remove Link, which leaves its words, and the caret
 * where it was. A press on a link puts the caret in it, so a press shows
 * the card, and one more opens the link; Ctrl+click (Cmd+click on a Mac)
 * opens it at once (OpenLinks). Only an address that may be opened is a
 * link on the card: one that is never to be opened (javascript:, data:) is
 * shown as words. It hangs under the link, where the words over it stay in
 * sight, on a touch screen too.
 *
 * It is the menu's, with what the menu has: for someone who may write the
 * postmortem, with the focus in it; hidden under a dialog or a menu, while
 * the "/" or "@" list hangs where it would, and while the link is out of
 * sight; and Escape puts it away, and is spent there, the caret left in the
 * link. It stays away - and the next Escape is the page's - until the
 * person presses or types in the postmortem again; so does a card the caret
 * lands in as Escape puts the menu over selected words away.
 *
 * The address typed for a link is read as the Markdown editor reads it
 * (normalizeLinkUrl): a bare domain ("runbooks.example.com") is made a web
 * address - kept as written, it was a path of OneUptime's, and opened a
 * page of the Dashboard that does not exist - and javascript:, vbscript:
 * and data: are refused, as is an address the editor makes no link of
 * (C:\share), with why under the field, where Apply closed the field and
 * did nothing.
 */

export const COMMENT_ON_SELECTION: string = translationKey("Comment");
export const LINK_ADDRESS: string = translationKey("Link address");
export const APPLY_LINK: string = translationKey("Apply");
export const REMOVE_LINK: string = translationKey("Remove Link");
export const FORMATTING: string = translationKey("Formatting");
export const LINK_CARD: string = translationKey("Link");
export const OPEN_LINK: string = translationKey("Open Link");
export const EDIT_LINK: string = translationKey("Edit Link");
export const INVALID_LINK_ADDRESS: string =
  translationKey("Enter a valid URL.");

export interface SelectionMenuAction {
  id: string;
  label: string;
  icon: IconProp;
  shortcut?: string | undefined;
  isActive: (editor: Editor) => boolean;
  run: (editor: Editor) => void;
}

const isMarkActive: (name: string) => (editor: Editor) => boolean = (
  name: string,
): ((editor: Editor) => boolean) => {
  return (editor: Editor): boolean => {
    return editor.isActive(name);
  };
};

// The marks the menu sets on the words selected, in the order editors use.
export const getSelectionActions: () => Array<SelectionMenuAction> =
  (): Array<SelectionMenuAction> => {
    return [
      {
        id: "bold",
        // Bold text, not the status page's Bold theme (MeaningKeys).
        label: "Bold (text formatting)",
        icon: IconProp.Bold,
        shortcut: KeyboardKeyUtil.getDisplayLabel([KeyboardKey.Mod, "B"]),
        isActive: isMarkActive("bold"),
        run: (editor: Editor): void => {
          editor.chain().focus().toggleBold().run();
        },
      },
      {
        id: "italic",
        label: "Italic",
        icon: IconProp.Italic,
        shortcut: KeyboardKeyUtil.getDisplayLabel([KeyboardKey.Mod, "I"]),
        isActive: isMarkActive("italic"),
        run: (editor: Editor): void => {
          editor.chain().focus().toggleItalic().run();
        },
      },
      {
        id: "strike",
        label: "Strikethrough",
        icon: IconProp.Strikethrough,
        isActive: isMarkActive("strike"),
        run: (editor: Editor): void => {
          editor.chain().focus().toggleStrike().run();
        },
      },
      {
        id: "code",
        label: "Code",
        icon: IconProp.Code,
        shortcut: KeyboardKeyUtil.getDisplayLabel([KeyboardKey.Mod, "E"]),
        isActive: isMarkActive("code"),
        run: (editor: Editor): void => {
          editor.chain().focus().toggleCode().run();
        },
      },
    ];
  };

// Keeps the editor's focus and selection while a button is pressed.
const keepEditorFocus: (event: React.MouseEvent<HTMLElement>) => void = (
  event: React.MouseEvent<HTMLElement>,
): void => {
  event.preventDefault();
};

const MENU_BUTTON_CLASS: string =
  "inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-gray-600 transition-colors duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11";
const MENU_BUTTON_HOVER_CLASS: string = "hover:bg-gray-100 hover:text-gray-900";
const MENU_BUTTON_ACTIVE_CLASS: string =
  "inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md bg-indigo-50 text-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11";

/*
 * A button of the menu: a mark the words have or have not (isActive, read
 * out as pressed or not), or an action (no isActive).
 */
const MenuButton: FunctionComponent<{
  label: string;
  icon: IconProp;
  shortcut?: string | undefined;
  isActive?: boolean | undefined;
  onClick: () => void;
  dataTestId: string;
}> = (props: {
  label: string;
  icon: IconProp;
  shortcut?: string | undefined;
  isActive?: boolean | undefined;
  onClick: () => void;
  dataTestId: string;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const label: string = translator.translateText(props.label) || props.label;

  return (
    <button
      type="button"
      onMouseDown={keepEditorFocus}
      onClick={props.onClick}
      title={props.shortcut ? `${label} (${props.shortcut})` : label}
      aria-label={label}
      aria-pressed={props.isActive}
      data-testid={props.dataTestId}
      className={
        props.isActive
          ? MENU_BUTTON_ACTIVE_CLASS
          : `${MENU_BUTTON_CLASS} ${getHandDrawnButtonStateClassName({
              isLocked: false,
              hoverClassName: MENU_BUTTON_HOVER_CLASS,
            })}`
      }
    >
      <Icon icon={props.icon} className="h-4 w-4" />
    </button>
  );
};

interface SelectionBox {
  left: number;
  top: number;
  width: number;
  height: number;
}

// Whether the reader's own selection is words inside the editor.
const isSelectingWords: (editor: Editor) => boolean = (
  editor: Editor,
): boolean => {
  const selection: TextSelection | unknown = editor.state.selection;

  if (!(selection instanceof TextSelection) || selection.empty) {
    return false;
  }

  if (typeof window === "undefined" || !window.getSelection) {
    return true;
  }

  const domSelection: Selection | null = window.getSelection();

  return Boolean(
    domSelection &&
      !domSelection.isCollapsed &&
      domSelection.anchorNode &&
      editor.view.dom.contains(domSelection.anchorNode),
  );
};

/*
 * Where words of the document are on the window, from where they start: as
 * wide as they are on one line, where they start on more.
 */
const getRangeBox: (
  editor: Editor,
  from: number,
  to: number,
) => SelectionBox | null = (
  editor: Editor,
  from: number,
  to: number,
): SelectionBox | null => {
  try {
    const start: { left: number; top: number; bottom: number } =
      editor.view.coordsAtPos(from, 1);
    const end: { left: number; right: number; top: number; bottom: number } =
      editor.view.coordsAtPos(to, -1);
    const isOneLine: boolean = Math.abs(end.top - start.top) < 4;

    return {
      left: start.left,
      top: start.top,
      width: isOneLine ? Math.max(1, end.right - start.left) : 1,
      height: Math.max(start.bottom - start.top, 16),
    };
  } catch {
    return null;
  }
};

// Where the selected words are on the window: the menu hangs from where they start.
const getSelectionBox: (editor: Editor) => SelectionBox | null = (
  editor: Editor,
): SelectionBox | null => {
  const { from, to } = editor.state.selection;

  return getRangeBox(editor, from, to);
};

// Whether where the selected words start can be seen: the menu is drawn from there.
const isSelectionInSight: (editor: Editor) => boolean = (
  editor: Editor,
): boolean => {
  const box: SelectionBox | null = getSelectionBox(editor);

  return Boolean(box && isInSight(box, editor.view.dom));
};

// Whether the "/" or "@" list is open at the caret, where it hangs as the card would.
const isListOpenAtCaret: (editor: Editor) => boolean = (
  editor: Editor,
): boolean => {
  return [SLASH_COMMANDS_PLUGIN_KEY, MENTION_PLUGIN_KEY].some(
    (key: PluginKey): boolean => {
      const list: { active?: boolean } | undefined = key.getState(
        editor.state,
      );

      return Boolean(list?.active);
    },
  );
};

/*
 * The link whose card is up: the one the caret is in, for someone who may
 * change the postmortem, with the focus in it, unless Escape put the card
 * away - and with words selected, the menu over them is up instead, as the
 * "/" or "@" list is while one is open.
 */
const getLinkOnCard: (
  editor: Editor,
  canFormat: boolean,
  isDismissed: boolean,
) => LinkAtCaret | null = (
  editor: Editor,
  canFormat: boolean,
  isDismissed: boolean,
): LinkAtCaret | null => {
  if (
    !canFormat ||
    isDismissed ||
    editor.isDestroyed ||
    !editor.view.hasFocus() ||
    isSelectingWords(editor) ||
    isListOpenAtCaret(editor)
  ) {
    return null;
  }

  return getLinkAtCaret(editor.state);
};

// Where the link on the card is on the window: the card hangs under it.
const getLinkBox: (editor: Editor, link: LinkAtCaret) => SelectionBox | null = (
  editor: Editor,
  link: LinkAtCaret,
): SelectionBox | null => {
  return getRangeBox(editor, link.from, link.to);
};

// Keys that type or move nothing, held for a press or a chord.
const MODIFIER_KEYS: ReadonlySet<string> = new Set<string>([
  "Alt",
  "AltGraph",
  "CapsLock",
  "Control",
  "Fn",
  "Meta",
  "Shift",
]);

const isTouchScreen: () => boolean = (): boolean => {
  return Boolean(
    typeof window !== "undefined" &&
      window.matchMedia &&
      window.matchMedia("(pointer: coarse)").matches,
  );
};

export interface ComponentProps {
  editor: Editor;
  // Whether the person may change the postmortem: the marks and the link.
  isEditable: boolean;
  // Comment on the selected words; left out for someone who may not.
  onComment?: (() => void) | undefined;
  // The link's address being edited (Mod-K opens it), and its owner's switch.
  isLinkOpen: boolean;
  onLinkOpenChange: (isOpen: boolean) => void;
}

const SelectionMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const editor: Editor = props.editor;
  const [, setRevision] = useState<number>(0);
  const [linkAddress, setLinkAddress] = useState<string>("");
  // Why the address typed is refused, under its field.
  const [linkError, setLinkError] = useState<string>("");
  const anchorRef: RefObject<HTMLSpanElement> = useRef<HTMLSpanElement>(null);
  /*
   * Escape put the card under a link away: it stays away until the person
   * presses or types in the postmortem again.
   */
  const isCardDismissedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const setCardDismissed: (isDismissed: boolean) => void = (
    isDismissed: boolean,
  ): void => {
    if (isCardDismissedRef.current === isDismissed) {
      return;
    }

    isCardDismissedRef.current = isDismissed;
    setRevision((revision: number): number => {
      return revision + 1;
    });
  };

  /*
   * What is on, and where the words are, follow the selection and the page;
   * and the focus, which moves as a dialog or a menu opens over the page
   * and as it closes.
   */
  useEffect(() => {
    const onChange: () => void = (): void => {
      setRevision((revision: number): number => {
        return revision + 1;
      });
    };

    editor.on("transaction", onChange);
    editor.on("selectionUpdate", onChange);
    editor.on("focus", onChange);
    editor.on("blur", onChange);
    document.addEventListener("selectionchange", onChange);
    document.addEventListener("focusin", onChange);
    window.addEventListener("scroll", onChange, true);
    window.addEventListener("resize", onChange);

    return (): void => {
      editor.off("transaction", onChange);
      editor.off("selectionUpdate", onChange);
      editor.off("focus", onChange);
      editor.off("blur", onChange);
      document.removeEventListener("selectionchange", onChange);
      document.removeEventListener("focusin", onChange);
      window.removeEventListener("scroll", onChange, true);
      window.removeEventListener("resize", onChange);
    };
  }, [editor]);

  // Opening the link's address starts from the link the words already have.
  useEffect(() => {
    if (props.isLinkOpen) {
      setLinkAddress(String(editor.getAttributes("link")["href"] || ""));
      setLinkError("");
    }
  }, [props.isLinkOpen]);

  // A press or a key in the postmortem brings back the card Escape put away.
  useEffect(() => {
    const element: HTMLElement = editor.view.dom;

    const onPress: () => void = (): void => {
      setCardDismissed(false);
    };

    const onKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (
        event.key !== "Escape" &&
        event.key !== "Esc" &&
        !MODIFIER_KEYS.has(event.key)
      ) {
        setCardDismissed(false);
      }
    };

    element.addEventListener("mousedown", onPress);
    element.addEventListener("touchstart", onPress);
    element.addEventListener("keydown", onKeyDown);

    return (): void => {
      element.removeEventListener("mousedown", onPress);
      element.removeEventListener("touchstart", onPress);
      element.removeEventListener("keydown", onKeyDown);
    };
  }, [editor]);

  // The latest props, read by the Escape listener below, which is added once.
  const propsRef: React.MutableRefObject<ComponentProps> =
    useRef<ComponentProps>(props);
  propsRef.current = props;

  /*
   * Escape puts the menu away, and is spent. Heard on the window as the key
   * goes down, as a menu's is (LayeredPopover): the focus is in the editor,
   * in the link's address - or, for someone who may only read the
   * postmortem, in neither. Whether the menu is up is read as the key goes
   * down, from the selection then. A dialog or a menu in front hears its
   * own Escape, and a tooltip's - which the window hears first - closes
   * before the menu does.
   */
  useEffect(() => {
    const onKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (
        (event.key !== "Escape" && event.key !== "Esc") ||
        event.isComposing ||
        event.defaultPrevented ||
        event.metaKey ||
        event.ctrlKey ||
        event.altKey ||
        event.shiftKey ||
        editor.isDestroyed
      ) {
        return;
      }

      const latest: ComponentProps = propsRef.current;
      const isLinkShown: boolean = latest.isLinkOpen && latest.isEditable;
      const cardLink: LinkAtCaret | null = isLinkShown
        ? null
        : getLinkOnCard(editor, latest.isEditable, isCardDismissedRef.current);
      const cardBox: SelectionBox | null = cardLink
        ? getLinkBox(editor, cardLink)
        : null;
      const isCardShown: boolean = Boolean(
        cardBox && isInSight(cardBox, editor.view.dom),
      );
      const isMenuShown: boolean =
        (latest.isEditable || Boolean(latest.onComment)) &&
        (isLinkShown ||
          isCardShown ||
          (isSelectingWords(editor) && isSelectionInSight(editor)));

      if (!isMenuShown || !isInFrontmostEscapeLayer(editor.view.dom)) {
        return;
      }

      event.preventDefault();
      event.stopImmediatePropagation();

      if (isLinkShown) {
        // As Cancel: back to the words, still selected, and the menu over them.
        latest.onLinkOpenChange(false);
        editor.commands.focus();
        return;
      }

      /*
       * The card goes, the caret left in the link; and the card of a link
       * the caret lands in as the selection goes stays away too: the next
       * Escape is the page's.
       */
      setCardDismissed(true);

      if (!isCardShown) {
        editor.commands.setTextSelection(editor.state.selection.head);
      }
    };

    window.addEventListener("keydown", onKeyDown, true);

    return (): void => {
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [editor]);

  /*
   * Where the link on the card goes: its address, which opens it in a new
   * tab, cut loose from the page; as words, an address never to be opened
   * (javascript:, data:); nothing, for a link with no address at all.
   */
  const renderLinkAddress: (link: LinkAtCaret) => ReactElement | null = (
    link: LinkAtCaret,
  ): ReactElement | null => {
    const address: string | null = getOpenableLinkAddress(link.href);

    if (address) {
      const openLabel: string =
        translator.translateText(OPEN_LINK) || OPEN_LINK;

      return (
        <a
          href={address}
          target="_blank"
          rel="noopener noreferrer"
          title={`${openLabel} (${KeyboardKeyUtil.getDisplayLabel([
            KeyboardKey.Alt,
            KeyboardKey.Enter,
          ])})`}
          dir="ltr"
          onMouseDown={keepEditorFocus}
          data-testid="collaborative-editor-link-card-open"
          className="inline-flex h-8 min-w-0 max-w-xs items-center gap-1.5 rounded-md px-2 text-sm font-medium text-indigo-700 transition-colors duration-150 hover:bg-indigo-50 hover:text-indigo-800 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:h-11"
        >
          <Icon icon={IconProp.ExternalLink} className="h-4 w-4 shrink-0" />
          <span className="truncate">{address}</span>
        </a>
      );
    }

    if (!link.href.trim()) {
      return null;
    }

    return (
      <span
        dir="ltr"
        className="max-w-xs truncate px-2 text-sm text-gray-600"
        data-testid="collaborative-editor-link-card-address"
      >
        {link.href}
      </span>
    );
  };

  /*
   * The card under the link the caret is in: drawn with nothing in front
   * of the postmortem, while the link can be seen.
   */
  const renderLinkCard: (link: LinkAtCaret) => ReactElement = (
    link: LinkAtCaret,
  ): ReactElement => {
    const linkBox: SelectionBox | null = isInFrontmostEscapeLayer(
      editor.view.dom,
    )
      ? getLinkBox(editor, link)
      : null;

    if (!linkBox || !isInSight(linkBox, editor.view.dom)) {
      return <></>;
    }

    const addressElement: ReactElement | null = renderLinkAddress(link);

    return (
      <>
        <span
          ref={anchorRef}
          aria-hidden="true"
          style={{
            position: "fixed",
            left: linkBox.left,
            top: linkBox.top,
            width: linkBox.width,
            height: linkBox.height,
            pointerEvents: "none",
          }}
        />
        <LayeredPopover
          anchorRef={anchorRef}
          isFieldPopup={true}
          side="bottom"
          align="start"
          gap={6}
        >
          <div
            role="toolbar"
            aria-label={translator.translateText(LINK_CARD)}
            className="flex max-w-[calc(100vw-1rem)] items-center gap-0.5 rounded-lg border border-gray-200 bg-white p-1 shadow-lg"
            data-testid="collaborative-editor-link-card"
          >
            {addressElement ? (
              <>
                {addressElement}
                <div
                  aria-hidden="true"
                  className="mx-1 h-5 w-px shrink-0 bg-gray-200"
                />
              </>
            ) : (
              <></>
            )}
            <MenuButton
              label={EDIT_LINK}
              icon={IconProp.Pencil}
              shortcut={KeyboardKeyUtil.getDisplayLabel([
                KeyboardKey.Mod,
                "K",
              ])}
              onClick={(): void => {
                props.onLinkOpenChange(true);
              }}
              dataTestId="collaborative-editor-link-card-edit"
            />
            <MenuButton
              label={REMOVE_LINK}
              icon={IconProp.LinkSlash}
              onClick={(): void => {
                // The whole link round the caret, which stays where it was.
                editor.chain().focus().unsetLink().run();
              }}
              dataTestId="collaborative-editor-link-card-remove"
            />
          </div>
        </LayeredPopover>
      </>
    );
  };

  const canFormat: boolean = props.isEditable;
  const canComment: boolean = Boolean(props.onComment);
  const cardLink: LinkAtCaret | null =
    props.isLinkOpen && canFormat
      ? null
      : getLinkOnCard(editor, canFormat, isCardDismissedRef.current);

  if (cardLink) {
    return renderLinkCard(cardLink);
  }

  const isShown: boolean =
    (canFormat || canComment) &&
    ((props.isLinkOpen && canFormat) || isSelectingWords(editor));
  // Drawn only with nothing - a dialog, a menu - in front of the postmortem.
  const isDrawn: boolean = isShown && isInFrontmostEscapeLayer(editor.view.dom);
  const box: SelectionBox | null = isDrawn ? getSelectionBox(editor) : null;

  if (!isDrawn || !box) {
    return <></>;
  }

  // Its words out of sight: not drawn - but the link's address, being typed in.
  if (!(props.isLinkOpen && canFormat) && !isInSight(box, editor.view.dom)) {
    return <></>;
  }

  const isLinkActive: boolean = editor.isActive("link");

  const applyLink: () => void = (): void => {
    const typed: string = linkAddress.trim();

    if (!typed) {
      editor.chain().focus().extendMarkRange("link").unsetLink().run();
      props.onLinkOpenChange(false);
      return;
    }

    /*
     * Read as the Markdown editor reads it: "example.com" is
     * https://example.com, and javascript:, vbscript: and data: are refused,
     * with why under the field, which stays open - as is an address the
     * editor would not make a link of (C:\share, slack://...), which Apply
     * dropped without a word.
     */
    const address: string | null = normalizeLinkUrl(typed);

    if (
      !address ||
      !editor
        .can()
        .chain()
        .extendMarkRange("link")
        .setLink({ href: address })
        .run()
    ) {
      setLinkError(INVALID_LINK_ADDRESS);
      return;
    }

    editor
      .chain()
      .focus()
      .extendMarkRange("link")
      .setLink({ href: address })
      .run();
    props.onLinkOpenChange(false);
  };

  return (
    <>
      <span
        ref={anchorRef}
        aria-hidden="true"
        style={{
          position: "fixed",
          left: box.left,
          top: box.top,
          width: box.width,
          height: box.height,
          pointerEvents: "none",
        }}
      />
      <LayeredPopover
        anchorRef={anchorRef}
        isFieldPopup={true}
        side={isTouchScreen() ? "bottom" : "top"}
        gap={8}
        dataTestId="collaborative-editor-selection-menu"
      >
        {props.isLinkOpen && canFormat ? (
          <div className="w-80 max-w-[calc(100vw-1rem)] space-y-3 rounded-lg border border-gray-200 bg-white p-3 shadow-lg">
            <Input
              ariaLabel={translator.translateText(LINK_ADDRESS)}
              placeholder="https://"
              value={linkAddress}
              autoFocus={true}
              onChange={(value: string): void => {
                setLinkAddress(value);
                setLinkError("");
              }}
              onEnterPress={applyLink}
              error={linkError || undefined}
              readsLeftToRight={true}
              dataTestId="collaborative-editor-link-address"
            />
            <div className="flex justify-end gap-2">
              {isLinkActive ? (
                <Button
                  title={REMOVE_LINK}
                  buttonStyle={ButtonStyleType.NORMAL}
                  onClick={(): void => {
                    editor
                      .chain()
                      .focus()
                      .extendMarkRange("link")
                      .unsetLink()
                      .run();
                    props.onLinkOpenChange(false);
                  }}
                  dataTestId="collaborative-editor-remove-link"
                />
              ) : (
                <></>
              )}
              <Button
                title="Cancel"
                buttonStyle={ButtonStyleType.NORMAL}
                onClick={(): void => {
                  props.onLinkOpenChange(false);
                  editor.commands.focus();
                }}
                dataTestId="collaborative-editor-cancel-link"
              />
              <Button
                title={APPLY_LINK}
                buttonStyle={ButtonStyleType.PRIMARY}
                onClick={applyLink}
                dataTestId="collaborative-editor-apply-link"
              />
            </div>
          </div>
        ) : (
          <div
            role="toolbar"
            aria-label={translator.translateText(FORMATTING)}
            className="flex items-center gap-0.5 rounded-lg border border-gray-200 bg-white p-1 shadow-lg"
            data-testid="collaborative-editor-toolbar"
          >
            {canFormat ? (
              <>
                {getSelectionActions().map(
                  (action: SelectionMenuAction): ReactElement => {
                    return (
                      <MenuButton
                        key={action.id}
                        label={action.label}
                        icon={action.icon}
                        shortcut={action.shortcut}
                        isActive={action.isActive(editor)}
                        onClick={(): void => {
                          action.run(editor);
                        }}
                        dataTestId={`collaborative-editor-${action.id}`}
                      />
                    );
                  },
                )}
                <MenuButton
                  label="Link"
                  icon={IconProp.Link}
                  shortcut={KeyboardKeyUtil.getDisplayLabel([
                    KeyboardKey.Mod,
                    "K",
                  ])}
                  isActive={isLinkActive}
                  onClick={(): void => {
                    props.onLinkOpenChange(true);
                  }}
                  dataTestId="collaborative-editor-link"
                />
              </>
            ) : (
              <></>
            )}
            {canComment ? (
              <>
                {canFormat ? (
                  <div
                    aria-hidden="true"
                    className="mx-1 h-5 w-px shrink-0 bg-gray-200"
                  />
                ) : (
                  <></>
                )}
                <button
                  type="button"
                  onMouseDown={keepEditorFocus}
                  onClick={(): void => {
                    props.onComment?.();
                  }}
                  title={`${translator.translateText(COMMENT_ON_SELECTION) || COMMENT_ON_SELECTION} (${KeyboardKeyUtil.getDisplayLabel(
                    [KeyboardKey.Mod, KeyboardKey.Alt, "M"],
                  )})`}
                  data-testid="collaborative-editor-comment"
                  className={`inline-flex h-8 items-center gap-1.5 rounded-md px-2 text-sm font-medium text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:h-11 ${getHandDrawnButtonStateClassName(
                    {
                      isLocked: false,
                      hoverClassName: MENU_BUTTON_HOVER_CLASS,
                    },
                  )}`}
                >
                  <Icon icon={IconProp.ChatBubbleLeft} className="h-4 w-4" />
                  {translator.translateText(COMMENT_ON_SELECTION)}
                </button>
              </>
            ) : (
              <></>
            )}
          </div>
        )}
      </LayeredPopover>
    </>
  );
};

export default SelectionMenu;
