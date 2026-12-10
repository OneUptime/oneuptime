import { isInSight } from "./InSight";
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
import { Editor } from "@tiptap/core";
import { TextSelection } from "@tiptap/pm/state";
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
 */

export const COMMENT_ON_SELECTION: string = translationKey("Comment");
export const LINK_ADDRESS: string = translationKey("Link address");
export const APPLY_LINK: string = translationKey("Apply");
export const REMOVE_LINK: string = translationKey("Remove Link");
export const FORMATTING: string = translationKey("Formatting");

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

const MenuButton: FunctionComponent<{
  label: string;
  icon: IconProp;
  shortcut?: string | undefined;
  isActive: boolean;
  onClick: () => void;
  dataTestId: string;
}> = (props: {
  label: string;
  icon: IconProp;
  shortcut?: string | undefined;
  isActive: boolean;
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

// Where the selected words are on the window: the menu hangs from where they start.
const getSelectionBox: (editor: Editor) => SelectionBox | null = (
  editor: Editor,
): SelectionBox | null => {
  try {
    const { from, to } = editor.state.selection;
    const start: { left: number; top: number; bottom: number } =
      editor.view.coordsAtPos(from);
    const end: { left: number; right: number; top: number; bottom: number } =
      editor.view.coordsAtPos(to);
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

// Whether where the selected words start can be seen: the menu is drawn from there.
const isSelectionInSight: (editor: Editor) => boolean = (
  editor: Editor,
): boolean => {
  const box: SelectionBox | null = getSelectionBox(editor);

  return Boolean(box && isInSight(box, editor.view.dom));
};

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
  const anchorRef: RefObject<HTMLSpanElement> = useRef<HTMLSpanElement>(null);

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
    }
  }, [props.isLinkOpen]);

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
      const isMenuShown: boolean =
        (latest.isEditable || Boolean(latest.onComment)) &&
        (isLinkShown ||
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

      editor.commands.setTextSelection(editor.state.selection.head);
    };

    window.addEventListener("keydown", onKeyDown, true);

    return (): void => {
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [editor]);

  const canFormat: boolean = props.isEditable;
  const canComment: boolean = Boolean(props.onComment);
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
    const address: string = linkAddress.trim();

    if (!address) {
      editor.chain().focus().extendMarkRange("link").unsetLink().run();
    } else {
      editor
        .chain()
        .focus()
        .extendMarkRange("link")
        .setLink({ href: address })
        .run();
    }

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
              }}
              onEnterPress={applyLink}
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
