import Icon from "../Icon/Icon";
import Button, { ButtonStyleType } from "../Button/Button";
import Input from "../Input/Input";
import { getHandDrawnButtonStateClassName } from "../Button/ButtonStates";
import LayeredPopover from "../Tooltip/LayeredPopover";
import IconProp from "../../../Types/Icon/IconProp";
import useTranslator from "../../Utils/UseTranslator";
import { translationKey, Translator } from "../../Utils/TranslateTemplate";
import KeyboardKey, { KeyboardKeyUtil } from "../KeyboardShortcut/KeyboardKey";
import { Editor } from "@tiptap/core";
import React, {
  FunctionComponent,
  ReactElement,
  RefObject,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * THE COLLABORATIVE EDITOR'S TOOLBAR (#12072).
 *
 * The formatting the postmortem's Markdown can say, in the order and with
 * the words and icons of the Markdown editor's toolbar (MarkdownEditor), so
 * nothing is relearned: text, headings, lists, then link, code, table,
 * quote, divider and code block. Each is a 32px square that keeps the
 * editor's focus and selection while it is pressed, and says whether it is
 * on. Then Comment, which asks for words to be selected first, and this
 * person's own Undo and Redo. A row that has no room wraps.
 */

export const COMMENT_ON_SELECTION: string = translationKey("Comment");
export const SELECT_WORDS_TO_COMMENT: string = translationKey(
  "Select some words to comment on them.",
);
export const LINK_ADDRESS: string = translationKey("Link address");
export const APPLY_LINK: string = translationKey("Apply");
export const REMOVE_LINK: string = translationKey("Remove Link");

const TOOLBAR_BUTTON_CLASS: string =
  "inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-gray-600 transition-colors duration-200 focus:outline-none focus:ring-2 focus:ring-indigo-500 focus:ring-offset-2 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11";

// Its hover while it can be pressed; the shared locked look while it cannot.
const TOOLBAR_BUTTON_HOVER_CLASS: string =
  "hover:bg-gray-100 hover:text-gray-900";

const TOOLBAR_BUTTON_ACTIVE_CLASS: string =
  "inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md bg-indigo-100 text-indigo-700 transition-colors duration-200 focus:outline-none focus:ring-2 focus:ring-indigo-500 focus:ring-offset-2 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11";

export interface EditorToolbarAction {
  id: string;
  label: string;
  icon?: IconProp | undefined;
  glyph?: string | undefined;
  shortcut?: string | undefined;
  isActive: (editor: Editor) => boolean;
  isDisabled?: ((editor: Editor) => boolean) | undefined;
  run: (editor: Editor) => void;
  group: string;
}

// Keeps the editor's focus and selection while a button is pressed.
const keepEditorFocus: (event: React.MouseEvent<HTMLElement>) => void = (
  event: React.MouseEvent<HTMLElement>,
): void => {
  event.preventDefault();
};

const isMarkActive: (name: string) => (editor: Editor) => boolean = (
  name: string,
): ((editor: Editor) => boolean) => {
  return (editor: Editor): boolean => {
    return editor.isActive(name);
  };
};

const never: () => boolean = (): boolean => {
  return false;
};

export const getFormattingActions: () => Array<EditorToolbarAction> =
  (): Array<EditorToolbarAction> => {
    return [
      {
        id: "bold",
        label: "Bold",
        icon: IconProp.Bold,
        shortcut: KeyboardKeyUtil.getDisplayLabel([KeyboardKey.Mod, "B"]),
        group: "text",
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
        group: "text",
        isActive: isMarkActive("italic"),
        run: (editor: Editor): void => {
          editor.chain().focus().toggleItalic().run();
        },
      },
      {
        id: "underline",
        label: "Underline",
        icon: IconProp.Underline,
        group: "text",
        isActive: isMarkActive("underline"),
        run: (editor: Editor): void => {
          editor.chain().focus().toggleUnderline().run();
        },
      },
      {
        id: "strike",
        label: "Strikethrough",
        icon: IconProp.Strikethrough,
        group: "text",
        isActive: isMarkActive("strike"),
        run: (editor: Editor): void => {
          editor.chain().focus().toggleStrike().run();
        },
      },
      {
        id: "heading-1",
        label: "Heading 1",
        glyph: "H1",
        group: "headings",
        isActive: (editor: Editor): boolean => {
          return editor.isActive("heading", { level: 1 });
        },
        run: (editor: Editor): void => {
          editor.chain().focus().toggleHeading({ level: 1 }).run();
        },
      },
      {
        id: "heading-2",
        label: "Heading 2",
        glyph: "H2",
        group: "headings",
        isActive: (editor: Editor): boolean => {
          return editor.isActive("heading", { level: 2 });
        },
        run: (editor: Editor): void => {
          editor.chain().focus().toggleHeading({ level: 2 }).run();
        },
      },
      {
        id: "heading-3",
        label: "Heading 3",
        glyph: "H3",
        group: "headings",
        isActive: (editor: Editor): boolean => {
          return editor.isActive("heading", { level: 3 });
        },
        run: (editor: Editor): void => {
          editor.chain().focus().toggleHeading({ level: 3 }).run();
        },
      },
      {
        id: "bullet-list",
        label: "Bullet List",
        icon: IconProp.ListBullet,
        group: "lists",
        isActive: isMarkActive("bulletList"),
        run: (editor: Editor): void => {
          editor.chain().focus().toggleBulletList().run();
        },
      },
      {
        id: "numbered-list",
        label: "Numbered List",
        icon: IconProp.List,
        group: "lists",
        isActive: isMarkActive("orderedList"),
        run: (editor: Editor): void => {
          editor.chain().focus().toggleOrderedList().run();
        },
      },
      {
        id: "task-list",
        label: "Task List",
        icon: IconProp.Check,
        group: "lists",
        isActive: isMarkActive("taskList"),
        run: (editor: Editor): void => {
          editor.chain().focus().toggleTaskList().run();
        },
      },
      {
        id: "code",
        label: "Code",
        icon: IconProp.Code,
        group: "insert",
        isActive: isMarkActive("code"),
        run: (editor: Editor): void => {
          editor.chain().focus().toggleCode().run();
        },
      },
      {
        id: "table",
        label: "Table",
        icon: IconProp.TableCells,
        group: "insert",
        isActive: isMarkActive("table"),
        run: (editor: Editor): void => {
          editor
            .chain()
            .focus()
            .insertTable({ rows: 3, cols: 3, withHeaderRow: true })
            .run();
        },
      },
      {
        id: "quote",
        label: "Quote",
        glyph: '"',
        group: "insert",
        isActive: isMarkActive("blockquote"),
        run: (editor: Editor): void => {
          editor.chain().focus().toggleBlockquote().run();
        },
      },
      {
        id: "divider",
        label: "Horizontal Rule",
        icon: IconProp.Minus,
        group: "insert",
        isActive: never,
        run: (editor: Editor): void => {
          editor.chain().focus().setHorizontalRule().run();
        },
      },
      {
        id: "code-block",
        label: "Code Block",
        glyph: "{}",
        group: "insert",
        isActive: isMarkActive("codeBlock"),
        run: (editor: Editor): void => {
          editor.chain().focus().toggleCodeBlock().run();
        },
      },
    ];
  };

export interface ComponentProps {
  editor: Editor;
  // Shown while words are selected; it asks for some otherwise.
  onComment?: (() => void) | undefined;
}

const ToolbarButton: FunctionComponent<{
  label: string;
  shortcut?: string | undefined;
  icon?: IconProp | undefined;
  glyph?: string | undefined;
  isActive: boolean;
  isDisabled?: boolean | undefined;
  onClick: () => void;
  dataTestId: string;
  buttonRef?: RefObject<HTMLButtonElement> | undefined;
}> = (props: {
  label: string;
  shortcut?: string | undefined;
  icon?: IconProp | undefined;
  glyph?: string | undefined;
  isActive: boolean;
  isDisabled?: boolean | undefined;
  onClick: () => void;
  dataTestId: string;
  buttonRef?: RefObject<HTMLButtonElement> | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const label: string = translator.translateText(props.label) || props.label;

  return (
    <button
      ref={props.buttonRef}
      type="button"
      onMouseDown={keepEditorFocus}
      onClick={props.onClick}
      disabled={props.isDisabled}
      title={props.shortcut ? `${label} (${props.shortcut})` : label}
      aria-label={label}
      aria-pressed={props.isActive}
      data-testid={props.dataTestId}
      className={
        props.isActive
          ? TOOLBAR_BUTTON_ACTIVE_CLASS
          : `${TOOLBAR_BUTTON_CLASS} ${getHandDrawnButtonStateClassName({
              isLocked: Boolean(props.isDisabled),
              hoverClassName: TOOLBAR_BUTTON_HOVER_CLASS,
            })}`
      }
    >
      {props.icon ? (
        <Icon icon={props.icon} className="h-4 w-4" />
      ) : (
        <span className="text-sm font-bold" aria-hidden="true">
          {props.glyph}
        </span>
      )}
    </button>
  );
};

const ToolbarDivider: FunctionComponent = (): ReactElement => {
  return <div aria-hidden="true" className="h-6 w-px shrink-0 bg-gray-200" />;
};

const EditorToolbar: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const editor: Editor = props.editor;
  const [, setRevision] = useState<number>(0);
  const [isLinkOpen, setIsLinkOpen] = useState<boolean>(false);
  const [linkAddress, setLinkAddress] = useState<string>("");
  const linkButtonRef: RefObject<HTMLButtonElement> =
    useRef<HTMLButtonElement>(null);

  // What is on follows the caret and the selection.
  useEffect(() => {
    const onChange: () => void = (): void => {
      setRevision((revision: number): number => {
        return revision + 1;
      });
    };

    editor.on("transaction", onChange);
    editor.on("selectionUpdate", onChange);

    return (): void => {
      editor.off("transaction", onChange);
      editor.off("selectionUpdate", onChange);
    };
  }, [editor]);

  const actions: Array<EditorToolbarAction> = getFormattingActions();
  const hasSelection: boolean = !editor.state.selection.empty;
  const isLinkActive: boolean = editor.isActive("link");

  const openLink: () => void = (): void => {
    setLinkAddress(String(editor.getAttributes("link")["href"] || ""));
    setIsLinkOpen(true);
  };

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

    setIsLinkOpen(false);
  };

  let previousGroup: string | null = null;
  const items: Array<ReactElement> = [];

  for (const action of actions) {
    if (previousGroup !== null && previousGroup !== action.group) {
      items.push(<ToolbarDivider key={`divider-${action.id}`} />);
    }

    previousGroup = action.group;

    items.push(
      <ToolbarButton
        key={action.id}
        label={action.label}
        icon={action.icon}
        glyph={action.glyph}
        shortcut={action.shortcut}
        isActive={action.isActive(editor)}
        onClick={(): void => {
          action.run(editor);
        }}
        dataTestId={`collaborative-editor-${action.id}`}
      />,
    );

    // The link sits with the inserts, before code.
    if (action.id === "task-list") {
      items.push(<ToolbarDivider key="divider-link" />);
      items.push(
        <ToolbarButton
          key="link"
          label="Link"
          icon={IconProp.Link}
          isActive={isLinkActive}
          buttonRef={linkButtonRef}
          onClick={openLink}
          dataTestId="collaborative-editor-link"
        />,
      );
      previousGroup = "insert";
    }
  }

  items.push(<ToolbarDivider key="divider-history" />);
  items.push(
    <ToolbarButton
      key="undo"
      label="Undo"
      icon={IconProp.ArrowUturnLeft}
      shortcut={KeyboardKeyUtil.getDisplayLabel([KeyboardKey.Mod, "Z"])}
      isActive={false}
      onClick={(): void => {
        editor.chain().focus().undo().run();
      }}
      dataTestId="collaborative-editor-undo"
    />,
  );
  items.push(
    <ToolbarButton
      key="redo"
      label="Redo"
      icon={IconProp.ArrowUturnRight}
      shortcut={KeyboardKeyUtil.getDisplayLabel([
        KeyboardKey.Mod,
        KeyboardKey.Shift,
        "Z",
      ])}
      isActive={false}
      onClick={(): void => {
        editor.chain().focus().redo().run();
      }}
      dataTestId="collaborative-editor-redo"
    />,
  );

  return (
    <div
      role="toolbar"
      aria-label={translator.translateText("Formatting")}
      className="flex flex-wrap items-center gap-1"
      data-testid="collaborative-editor-toolbar"
    >
      {items}
      {props.onComment ? (
        <>
          <ToolbarDivider />
          <div className="ml-auto">
            <Button
              title={COMMENT_ON_SELECTION}
              icon={IconProp.ChatBubbleLeft}
              buttonStyle={ButtonStyleType.NORMAL}
              onMouseDown={keepEditorFocus}
              disabled={!hasSelection}
              tooltip={hasSelection ? undefined : SELECT_WORDS_TO_COMMENT}
              onClick={(): void => {
                props.onComment?.();
              }}
              dataTestId="collaborative-editor-comment"
            />
          </div>
        </>
      ) : (
        <></>
      )}
      {isLinkOpen ? (
        <LayeredPopover
          anchorRef={linkButtonRef}
          onClose={(): void => {
            setIsLinkOpen(false);
          }}
          dataTestId="collaborative-editor-link-popover"
        >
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
                  buttonStyle={ButtonStyleType.OUTLINE}
                  onClick={(): void => {
                    editor
                      .chain()
                      .focus()
                      .extendMarkRange("link")
                      .unsetLink()
                      .run();
                    setIsLinkOpen(false);
                  }}
                  dataTestId="collaborative-editor-link-remove"
                />
              ) : (
                <></>
              )}
              <Button
                title={APPLY_LINK}
                buttonStyle={ButtonStyleType.PRIMARY}
                onClick={applyLink}
                dataTestId="collaborative-editor-link-apply"
              />
            </div>
          </div>
        </LayeredPopover>
      ) : (
        <></>
      )}
    </div>
  );
};

export default EditorToolbar;
