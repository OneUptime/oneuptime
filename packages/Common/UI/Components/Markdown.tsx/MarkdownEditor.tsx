import Icon from "../Icon/Icon";
import FieldError, { getFieldErrorClassName } from "../Forms/Fields/FieldError";
import ErrorSentence from "../ErrorMessage/ErrorSentence";
import KeyboardKey, { KeyboardKeyUtil } from "../KeyboardShortcut/KeyboardKey";
import IconProp from "../../../Types/Icon/IconProp";
import TinyFormDocumentation from "../TinyFormDocumentation/TinyFormDocumentation";
import { FILE_URL } from "../../Config";
import API from "../../Utils/API/API";
import useTranslateValue from "../../Utils/Translation";
import useTranslator from "../../Utils/UseTranslator";
import joinAriaIds from "../../Utils/AriaIds";
import TranslatedSentence from "../TranslatedSentence/TranslatedSentence";
import { translationKey, Translator } from "../../Utils/TranslateTemplate";
import {
  FailedImageUpload,
  getImagesRefusedMessage,
  getOffsetAfterRemoval,
  getUploadPlaceholder,
  IMAGE_NOT_UPLOADED_SENTENCE,
  IMAGE_UPLOADING_SENTENCE,
  ImagesChoice,
  MARKDOWN_EDITOR_IMAGE_NOT_UPLOADED_TEST_ID,
  MARKDOWN_EDITOR_IMAGES_REFUSED_TEST_ID,
  MarkdownImagesLeftOut,
  nothingLeftOut,
  removeUploadPlaceholder,
  replaceUploadPlaceholder,
  sortImagesGiven,
  TextWithoutPlaceholder,
} from "./MarkdownImageUploads";
import { formatReaderFigure } from "../../../Types/DateLanguage";
import type { AxiosProgressEvent } from "axios";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import CommonURL from "../../../Types/API/URL";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import MimeType from "../../../Types/File/MimeType";
import FileModel from "../../../Models/DatabaseModels/File";
import DOMPurify from "dompurify";
import { htmlToMarkdown, markdownToHtml } from "./MarkdownConverters";
import {
  ActiveMarkdownFormats,
  EMPTY_ACTIVE_MARKDOWN_FORMATS,
  applyLiveMarkdownShortcut,
  enableTaskCheckboxesInHtml,
  getActiveMarkdownFormats,
  getAnchorAtSelection,
  getInlineCodeAtSelection,
  handleEditableBackspaceKey,
  handleEditableEnterKey,
  isSameActiveMarkdownFormats,
  removeImageInEditable,
  toggleOffActiveBlockInEditable,
  toggleTaskCheckboxElement,
  unwrapElementInEditable,
} from "./MarkdownEditorEnhancements";
import MarkdownImageResizer from "./MarkdownImageResizer";
import {
  getSingleSelectedMedia,
  isResizableVideoElement,
  isUploadingImagePlaceholder,
} from "./MarkdownImageResizeMath";
import {
  MarkdownActiveLinkBar,
  MarkdownLinkPopover,
} from "./MarkdownLinkPopover";
import { MARKDOWN_IMAGE_WIDTH_ATTR } from "../../../Utils/Markdown/MarkdownImageSize";
import {
  MARKDOWN_UPLOADING_URL_PREFIX,
  MARKDOWN_UPLOADING_VIDEO_URL_PREFIX,
  MARKDOWN_VIDEO_ATTR,
  MARKDOWN_VIDEO_SRC_ATTR,
  VIDEO_ACCEPT_ATTRIBUTE,
  isSupportedVideoFile,
  resolveVideoMimeType,
  withMarkdownVideoFragment,
} from "../../../Utils/Markdown/MarkdownVideo";
import { withoutTrailingRun } from "../../../Utils/TrailingRuns";
import {
  indentMarkdownLines,
  isInFencedCodeBlock,
  liftListItems,
  MarkdownListKind,
  MarkdownTextEdit,
  outdentMarkdownLines,
  sinkListItems,
  stripTextListMarkers,
  toggleMarkdownList,
} from "./MarkdownListEditing";
import MarkdownEditorHistory from "./MarkdownEditorHistory";
import {
  getMarkdownReadingDirection,
  MARKDOWN_EDITOR_BLOCKS_READ_THEIR_OWN_WAY_CSS,
} from "./MarkdownReadingDirection";
import { ReadingDirection } from "../../../Types/ReadingDirection";
import { TYPED_TEXT_READS_ITS_OWN_WAY_CLASS_NAME } from "../../Utils/TypedTextDirection";
import { clipboardToMarkdown } from "./MarkdownPaste";
import {
  deleteSelectionForInsert,
  insertBlocksAtCaret,
  isCaretOnEmptyLine,
  moveCaretIntoEmptyListAhead,
} from "./MarkdownVisualEditing";
import {
  MarkdownToolbarLayout,
  fitMarkdownToolbar,
  getFullToolbarLayout,
  isSameToolbarLayout,
} from "./MarkdownToolbarLayout";
import MoreMenu from "../MoreMenu/MoreMenu";
import MoreMenuItem from "../MoreMenu/MoreMenuItem";
import InsertTemplateVariableButton from "../TemplateVariables/InsertTemplateVariableButton";
import TemplateVariableMenu, {
  TemplateVariableMenuHandle,
} from "../TemplateVariables/TemplateVariableMenu";
import TemplateVariablePopup, {
  TemplateVariablePopupMode,
} from "../TemplateVariables/TemplateVariablePopup";
import TemplateVariablesCopy from "../TemplateVariables/TemplateVariablesCopy";
import TemplateVariablesList from "../TemplateVariables/TemplateVariablesList";
import useTemplateVariableTyping, {
  TemplateVariableTyping,
} from "../TemplateVariables/useTemplateVariableTyping";
import {
  TemplateVariable,
  TemplateVariableGroups,
  TemplateVariableTrigger,
  countTemplateVariables,
  filterTemplateVariableGroups,
  findTemplateVariableTrigger,
  formatTemplateVariable,
  hasTemplateVariables,
} from "../../../Types/Template/TemplateVariable";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useState,
  useRef,
  useEffect,
  useId,
  useLayoutEffect,
} from "react";

export interface ComponentProps {
  initialValue?: undefined | string;
  // In English: the editor looks it up in the reader's language.
  placeholder?: undefined | string;
  // In the reader's words already: drawn as given (Field's, #7682).
  isPlaceholderTranslated?: boolean | undefined;
  className?: undefined | string;
  onChange?: undefined | ((value: string) => void);
  onFocus?: (() => void) | undefined;
  onBlur?: (() => void) | undefined;
  tabIndex?: number | undefined;
  error?: string | undefined;
  // Default: false (spell check enabled). Set to true to disable spell check.
  disableSpellCheck?: boolean | undefined;
  dataTestId?: string | undefined;
  ariaLabelledby?: string | undefined;
  // What describes the editor besides its error, read first: its field's help.
  ariaDescribedby?: string | undefined;
  /*
   * Default: true. Inline images upload to the File API, which needs a
   * signed-in user, so a form open to anyone (no OneUptime account) sets
   * this to false: the Image button is hidden and pasted or dropped image
   * files are ignored rather than failing to upload.
   */
  allowImageUpload?: boolean | undefined;
  /*
   * Default: matches `allowImageUpload`. Enables the Upload Video toolbar
   * button and pasting/dropping browser-playable videos (MP4, WebM, MOV, OGV)
   * inline. Forms that disable image uploads also disable video uploads unless
   * explicitly opted in.
   */
  allowVideoUpload?: boolean | undefined;
  /*
   * The template variables this text can use - a note template's
   * {{incident.title}}, an SLA reminder's {{elapsedTime}}. With any, the
   * toolbar has an Insert variable button, typing "{{" opens them under the
   * cursor, and the Template variables list sits collapsed under the editor;
   * each puts the variable where the cursor is, in either view.
   */
  templateVariables?: TemplateVariableGroups | undefined;
  // What the variables are filled with: the first line of the open list.
  templateVariablesDescription?: string | ReactElement | undefined;
  // More for the open list, after the variables (a panel of the field's own).
  templateVariablesFooter?: ReactNode | undefined;
}

type EditorMode = "wysiwyg" | "markdown";

// The visual editor's "{{" being typed: in which text node, and where.
interface EditableVariableTrigger {
  node: Text;
  trigger: TemplateVariableTrigger;
  rect: DOMRect;
}

// Keys that move the cursor without changing the text.
const CARET_KEYS: Array<string> = [
  "ArrowLeft",
  "ArrowRight",
  "ArrowUp",
  "ArrowDown",
  "Home",
  "End",
  "PageUp",
  "PageDown",
];

// A rectangle with nothing in it: no layout, or a cursor on an empty line.
const isEmptyRect: (rect: DOMRect | null | undefined) => boolean = (
  rect: DOMRect | null | undefined,
): boolean => {
  return !rect || (rect.width === 0 && rect.height === 0);
};

const IMAGE_MIME_BY_EXTENSION: { [key: string]: MimeType } = {
  png: MimeType.png,
  jpg: MimeType.jpg,
  jpeg: MimeType.jpeg,
  svg: MimeType.svg,
  gif: MimeType.gif,
  webp: MimeType.webp,
};

const resolveImageMimeType: (file: File) => MimeType = (
  file: File,
): MimeType => {
  const direct: string | undefined = file.type || undefined;
  if (direct && Object.values(MimeType).includes(direct as MimeType)) {
    return direct as MimeType;
  }
  const ext: string | undefined = file.name.split(".").pop()?.toLowerCase();
  if (ext && IMAGE_MIME_BY_EXTENSION[ext]) {
    return IMAGE_MIME_BY_EXTENSION[ext] as MimeType;
  }
  return MimeType.png;
};

const isImageFile: (file: File) => boolean = (file: File): boolean => {
  if (file.type && file.type.startsWith("image/")) {
    return true;
  }
  const ext: string | undefined = file.name.split(".").pop()?.toLowerCase();
  return Boolean(ext && IMAGE_MIME_BY_EXTENSION[ext]);
};

interface ActiveMediaUpload {
  id: string;
  fileName: string;
  kind: "image" | "video";
  progress: number;
}

const sanitizeHtml: (html: string) => string = (html: string): string => {
  return DOMPurify.sanitize(html, {
    ADD_ATTR: ["target", "contenteditable", "playsinline"],
    ALLOWED_URI_REGEXP:
      /^(?:(?:https?|mailto|tel|ftp|data|placeholder|oneuptime-uploading):|[^a-z]|[a-z+.-]+(?:[^a-z+.\-:]|$))/i,
  });
};

const prepareEditableHtml: (md: string) => string = (md: string): string => {
  return enableTaskCheckboxesInHtml(sanitizeHtml(markdownToHtml(md)));
};

const escapeHtmlText: (value: string) => string = (value: string): string => {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
};

const RE_SINGLE_PARAGRAPH: RegExp = /^<p>([\s\S]*)<\/p>$/;
const RE_LINE_BREAKS: RegExp = /\r\n?/g;
const RE_SHOWN_CHARACTER: RegExp = /\S/;
const RE_BLANKS_AT_START: RegExp = /^[ \t]*/;

// A space or a tab: what /[ \t]*$/ took off the end of a line.
const isBlankCode: (code: number) => boolean = (code: number): boolean => {
  return code === 0x20 || code === 0x09;
};
// A list item's line, up to its marker: its indentation is group 1.
const RE_LIST_ITEM_LINE: RegExp = /^([ \t]*)(?:[-*+]|\d{1,9}[.)])(?=[ \t]|$)/;
// A list item's line holding nothing but its marker (and a task's box).
const RE_BARE_LIST_MARKER_LINE: RegExp =
  /^[ \t]*(?:[-*+]|\d{1,9}[.)])(?:[ \t]+\[[ xX]\])?[ \t]*$/;
const RE_STARTS_WITH_LIST_ITEM: RegExp = /^(?:[-*+]|\d{1,9}[.)])[ \t]/;

/*
 * The inside of `html` when it is exactly one paragraph -- which is what
 * markdownToHtml makes of a word, a sentence or an image -- and null for
 * anything else.
 */
const singleParagraphContents: (html: string) => string | null = (
  html: string,
): string | null => {
  const inner: string | undefined = html.match(RE_SINGLE_PARAGRAPH)?.[1];
  if (inner === undefined || inner.includes("</p>")) {
    return null;
  }
  return inner;
};

/*
 * Markdown made of blocks -- a fenced code block, a list, a heading, more
 * than one paragraph -- pasted into the middle of a line of the markdown
 * source goes on lines of its own, with a blank line between it and the
 * text either side of it on that line: the split the visual editor makes
 * for a block. Put in the middle of the line as it was, a code block's
 * closing fence had the rest of the line after it, which made it an opening
 * fence instead -- the block never closed, and everything after it in the
 * note rendered as code. The spaces at the split go, as in the visual
 * editor. Returns the text to insert, having widened the textarea's
 * selection over those spaces.
 */
const onLinesOfItsOwn: (
  textarea: HTMLTextAreaElement,
  markdown: string,
) => string = (textarea: HTMLTextAreaElement, markdown: string): string => {
  if (
    !RE_SHOWN_CHARACTER.test(markdown) ||
    singleParagraphContents(markdownToHtml(markdown)) !== null
  ) {
    return markdown;
  }
  const value: string = textarea.value;
  const start: number = textarea.selectionStart;
  const end: number = textarea.selectionEnd;
  const lineStart: number = value.lastIndexOf("\n", start - 1) + 1;
  const lineEndAt: number = value.indexOf("\n", end);
  const lineEnd: number = lineEndAt === -1 ? value.length : lineEndAt;
  const before: string = value.slice(lineStart, start);
  const after: string = value.slice(end, lineEnd);
  const textBefore: boolean = RE_SHOWN_CHARACTER.test(before);
  const textAfter: boolean = RE_SHOWN_CHARACTER.test(after);
  if (!textBefore && !textAfter) {
    return markdown;
  }
  /*
   * The spaces and tabs that end the text before the caret, counted back
   * from its end: as /[ \t]*$/ they were looked for from each character of
   * each run of them, in time that grew with the square of a long run.
   */
  const spacesBefore: number = textBefore
    ? before.length - withoutTrailingRun(before, isBlankCode).length
    : 0;
  const spacesAfter: number = textAfter
    ? (after.match(RE_BLANKS_AT_START)?.[0] || "").length
    : 0;
  const itemLine: RegExpMatchArray | null = before.match(RE_LIST_ITEM_LINE);
  if (itemLine && RE_STARTS_WITH_LIST_ITEM.test(markdown)) {
    /*
     * A list pasted on the line of a list item joins that item's list, as
     * in the visual editor: its items go on the lines after the item, at
     * its indentation -- or in its place when the caret sits after nothing
     * but its marker, a "- " typed to start the list. After a blank line
     * they were a list of their own; after the bare marker, a list nested
     * in an empty item: "- - a", two bullets.
     */
    const indent: string = itemLine[1] || "";
    const items: string = markdown
      .split("\n")
      .map((line: string): string => {
        return line ? `${indent}${line}` : line;
      })
      .join("\n");
    if (RE_BARE_LIST_MARKER_LINE.test(before)) {
      /*
       * Only the item's marker (and task box) is before the caret. An empty
       * item is replaced by the pasted items; an item with text keeps its
       * own marker and task box, and the pasted items go in before it, as in
       * the visual editor. Deciding on what is before the caret alone turned
       * "- [x] |rolled back deploy" into a paragraph: the marker and the tick
       * went, and the item's text was left on a line of its own.
       */
      textarea.setSelectionRange(lineStart, end + spacesAfter);
      return textAfter ? `${items}\n${before}` : items;
    }
    textarea.setSelectionRange(start - spacesBefore, end + spacesAfter);
    return `\n${items}${textAfter ? "\n\n" : ""}`;
  }
  textarea.setSelectionRange(start - spacesBefore, end + spacesAfter);
  return `${textBefore ? "\n\n" : ""}${markdown}${textAfter ? "\n\n" : ""}`;
};

const RE_MARKUP: RegExp = /<[a-z!/]/i;

// The text of `html` when it holds no markup at all, else null.
const textOfMarkupFreeHtml: (html: string) => string | null = (
  html: string,
): string | null => {
  if (RE_MARKUP.test(html)) {
    return null;
  }
  // Only entities to decode; a <template> parses them without running anything.
  const template: HTMLTemplateElement = document.createElement("template");
  template.innerHTML = html;
  return template.content.textContent || "";
};

/*
 * Tab and Shift+Tab without other modifiers indent and outdent list items.
 * A keypress that is still composing (an IME) is left alone.
 */
const isListIndentKey: (event: React.KeyboardEvent<HTMLElement>) => boolean = (
  event: React.KeyboardEvent<HTMLElement>,
): boolean => {
  return (
    event.key === "Tab" &&
    !event.ctrlKey &&
    !event.metaKey &&
    !event.altKey &&
    !event.nativeEvent.isComposing
  );
};

type HistoryStep = "undo" | "redo";

/*
 * Ctrl+Z (Cmd+Z on a Mac) is undo; Ctrl+Shift+Z, Cmd+Shift+Z and Ctrl+Y are
 * redo. A keypress that is still composing is left alone.
 */
const historyStepOfKey: (
  event: React.KeyboardEvent<HTMLElement>,
) => HistoryStep | null = (
  event: React.KeyboardEvent<HTMLElement>,
): HistoryStep | null => {
  if (
    !(event.ctrlKey || event.metaKey) ||
    event.altKey ||
    event.nativeEvent.isComposing
  ) {
    return null;
  }
  const key: string = event.key.toLowerCase();
  if (key === "z") {
    return event.shiftKey ? "redo" : "undo";
  }
  if (key === "y" && !event.shiftKey) {
    return "redo";
  }
  return null;
};

type MarkdownTextEditor = (
  text: string,
  selectionStart: number,
  selectionEnd: number,
) => MarkdownTextEdit | null;

/*
 * The toolbar's groups of formatting buttons, in order. A divider stands
 * between two groups on the toolbar, and between them in the More
 * formatting menu.
 */
type ToolbarGroup = "text" | "headings" | "lists" | "insert" | "blocks";

const TOOLBAR_GROUPS: ReadonlyArray<ToolbarGroup> = [
  "text",
  "headings",
  "lists",
  "insert",
  "blocks",
];

interface ToolbarAction {
  /*
   * What it does, in English: the button's title (after it, the key that
   * does the same) and the words of its item in the More formatting menu.
   * Looked up in the page's language before it is shown.
   */
  label: string;
  shortcut?: string | undefined;
  group: ToolbarGroup;
  icon?: IconProp | undefined;
  // Written in place of an icon: the H1 of Heading 1, a quote mark.
  glyph?: string | undefined;
  isGlyphMonospace?: boolean | undefined;
  isToggleable?: boolean | undefined;
  isActive?: boolean | undefined;
  onClick: () => void;
}

/*
 * Every formatting button is the same 32px square (TOOLBAR_BUTTON_PX in
 * MarkdownToolbarLayout), which is how the toolbar knows where its line
 * ends without measuring them. The More formatting button is one too.
 */
const TOOLBAR_BUTTON_CLASS: string =
  "inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-gray-600 transition-colors duration-200 hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus:ring-2 focus:ring-indigo-500 focus:ring-offset-2";

const TOOLBAR_BUTTON_ACTIVE_CLASS: string =
  "inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md bg-indigo-100 text-indigo-700 transition-colors duration-200 focus:outline-none focus:ring-2 focus:ring-indigo-500 focus:ring-offset-2";

/*
 * The switch's width while it is in the More formatting menu and has never
 * been measured on the line. Generous, so the guess never brings it back
 * onto a line it does not fit.
 */
const ESTIMATED_MODE_TOGGLE_PX: number = 96;

/*
 * Keeps the editor's focus and selection while a toolbar control is
 * pressed: a click on a button would otherwise move the focus to it and,
 * in the visual editor, lose the selection the button is for.
 */
const keepEditorFocus: (event: React.MouseEvent<HTMLElement>) => void = (
  event: React.MouseEvent<HTMLElement>,
): void => {
  event.preventDefault();
};

interface ToolbarButtonProps {
  action: ToolbarAction;
  title: string;
}

const ToolbarButton: FunctionComponent<ToolbarButtonProps> = ({
  action,
  title,
}: ToolbarButtonProps): ReactElement => {
  return (
    <button
      type="button"
      onMouseDown={keepEditorFocus}
      onClick={action.onClick}
      title={title}
      aria-pressed={action.isToggleable ? Boolean(action.isActive) : undefined}
      className={
        action.isActive ? TOOLBAR_BUTTON_ACTIVE_CLASS : TOOLBAR_BUTTON_CLASS
      }
    >
      {action.icon ? (
        <Icon icon={action.icon} className="h-4 w-4" />
      ) : (
        <span
          className={
            action.isGlyphMonospace
              ? "font-mono text-xs font-bold"
              : "text-sm font-bold"
          }
        >
          {action.glyph}
        </span>
      )}
    </button>
  );
};

const ToolbarDivider: FunctionComponent = (): ReactElement => {
  return <div aria-hidden="true" className="h-6 w-px shrink-0 bg-gray-300" />;
};

const MarkdownEditor: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const allowImageUpload: boolean = props.allowImageUpload !== false;
  const allowVideoUpload: boolean = props.allowVideoUpload ?? allowImageUpload;
  const allowMediaUpload: boolean = allowImageUpload || allowVideoUpload;
  /*
   * The error message is tied to the field -- in either mode -- and
   * announced when it appears, as Input's and TextArea's are. It was a bare
   * paragraph: a required description left empty was neither announced nor
   * tied to the editor, so to a screen reader the form did nothing.
   */
  const errorId: string = `markdown-editor-error-${useId()}`;
  /*
   * The words the editor always shows of its own -- an empty field's
   * placeholder and the heading of its formatting help -- are looked up in
   * the page's locale, as FieldLabel's "(Optional)" is: on the public
   * incident form, translated all round, they were the only English left.
   * The English text is the key, and an app whose locale has no entry for
   * it shows the English.
   *
   * A placeholder it is given is English too, and looked up here, once, as
   * Input and TextArea look theirs up: a form hands its field's placeholder
   * over as written (#7663), and a monitor's "Describe the incident..."
   * stayed English on every page.
   */
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();
  /*
   * What the last paste, drop or pick of images left out of the text, and
   * why: said in a line under the editor, never written into the text
   * (MarkdownImageUploads, #10974).
   */
  const [imagesLeftOut, setImagesLeftOut] =
    useState<MarkdownImagesLeftOut>(nothingLeftOut);
  const givenPlaceholder: string | undefined = props.isPlaceholderTranslated
    ? props.placeholder
    : translateString(props.placeholder);
  const visualPlaceholder: string =
    givenPlaceholder ||
    (translateString("Type your content here...") ??
      "Type your content here...");
  const sourcePlaceholder: string =
    givenPlaceholder ||
    (translateString("Type your markdown here...") ??
      "Type your markdown here...");
  const helpTitle: string =
    translateString("Formatting help") ?? "Formatting help";
  const [text, setText] = useState<string>(props.initialValue || "");
  const [mode, setMode] = useState<EditorMode>("wysiwyg");
  const [isDraggingOver, setIsDraggingOver] = useState<boolean>(false);
  const textareaRef: React.RefObject<HTMLTextAreaElement> =
    useRef<HTMLTextAreaElement>(null);
  const editableRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const editorAreaRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const fileInputRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  const videoFileInputRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  const [activeUploads, setActiveUploads] = useState<Array<ActiveMediaUpload>>(
    [],
  );
  const [selectedImage, setSelectedImage] = useState<HTMLElement | null>(null);
  const imageResizerToolbarRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  const toolbarContainerRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const [activeFormats, setActiveFormats] = useState<ActiveMarkdownFormats>(
    EMPTY_ACTIVE_MARKDOWN_FORMATS,
  );
  const [activeLink, setActiveLink] = useState<HTMLAnchorElement | null>(null);
  const activeLinkBarRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  const [linkPopoverState, setLinkPopoverState] = useState<{
    initialUrl: string;
    initialText: string;
    existingLink: HTMLAnchorElement | null;
    savedRange: Range | null;
  } | null>(null);
  const linkPopoverAnchorRef: React.MutableRefObject<HTMLElement | null> =
    useRef<HTMLElement | null>(null);
  /*
   * Mirrors the latest markdown pulled out of the visual editor DOM so the
   * markdown -> contenteditable sync effect skips rewriting innerHTML (and
   * dropping the selected image or undo history) for changes that came from
   * the visual editor itself (including image resizing when focus sits on a
   * handle or size preset button).
   */
  const lastEditableMarkdownRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);
  /*
   * textRef mirrors `text` synchronously so async upload completion
   * handlers (paste / drop) can swap their placeholders against the
   * latest editor contents — even when several uploads finish in
   * quick succession or the user keeps typing while uploading.
   */
  const textRef: React.MutableRefObject<string> = useRef<string>(
    props.initialValue || "",
  );
  /*
   * The visual editor's own edits -- list moves, inserts made by hand --
   * which the browser's undo stack never hears of (see
   * MarkdownEditorHistory).
   */
  const [history] = useState<MarkdownEditorHistory>(
    (): MarkdownEditorHistory => {
      return new MarkdownEditorHistory();
    },
  );

  /*
   * Template variables. Something to pick is what puts the toolbar button
   * and the "{{" list in; the list under the editor also shows for a group
   * with none yet, which says why (a project with no custom fields).
   */
  const templateVariables: TemplateVariableGroups =
    props.templateVariables || [];
  const canPickVariables: boolean =
    countTemplateVariables(templateVariables) > 0;
  const showsVariablesList: boolean = hasTemplateVariables(templateVariables);
  const variableListboxId: string = `markdown-editor-variables-${useId()}`;
  const variableMenuRef: React.MutableRefObject<TemplateVariableMenuHandle | null> =
    useRef<TemplateVariableMenuHandle | null>(null);
  // The visual editor's "{{" being typed, while its list is open.
  const [editableTrigger, setEditableTrigger] =
    useState<EditableVariableTrigger | null>(null);
  const [editableActiveOptionId, setEditableActiveOptionId] = useState<
    string | undefined
  >(undefined);
  /*
   * Where the cursor last was in the visual editor. A pick made from outside
   * it - the toolbar button's search box takes the focus, the list under the
   * editor may be clicked long after - goes there.
   */
  const savedRangeRef: React.MutableRefObject<Range | null> =
    useRef<Range | null>(null);
  // The source view is a plain textarea: the shared typing support drives it.
  const sourceTyping: TemplateVariableTyping = useTemplateVariableTyping({
    groups: templateVariables,
    getControl: (): HTMLTextAreaElement | null => {
      return textareaRef.current;
    },
    isEnabled: canPickVariables && mode === "markdown",
  });

  const describeVariable: (variable: TemplateVariable) => string = (
    variable: TemplateVariable,
  ): string => {
    return variable.isDescriptionVerbatim
      ? variable.description
      : translateString(variable.description) || variable.description;
  };

  useEffect(() => {
    if (
      props.initialValue !== undefined &&
      props.initialValue !== textRef.current
    ) {
      lastEditableMarkdownRef.current = null;
      setSelectedImage(null);
      setActiveLink(null);
      setLinkPopoverState(null);
      setText(props.initialValue);
      textRef.current = props.initialValue;
    }
  }, [props.initialValue]);

  // A new editable in each mode: records about the old one's nodes are no use.
  useEffect(() => {
    history.clear();
    lastEditableMarkdownRef.current = null;
    setSelectedImage(null);
    setActiveLink(null);
    setLinkPopoverState(null);
    setActiveFormats(EMPTY_ACTIVE_MARKDOWN_FORMATS);
    // Nor is a list opened for the other view's cursor, or its cursor.
    setEditableTrigger(null);
    setEditableActiveOptionId(undefined);
    savedRangeRef.current = null;
    sourceTyping.close();
  }, [mode]);

  /*
   * Sync markdown -> contenteditable when entering WYSIWYG, when text
   * changes from outside, or after async image-upload swaps. Skip when
   * the editor is focused or when this value already came from the editable
   * DOM so we don't disrupt the user's cursor, selected image, or undo stack.
   */
  useEffect(() => {
    if (mode !== "wysiwyg") {
      return;
    }
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    if (lastEditableMarkdownRef.current === text) {
      return;
    }
    if (
      typeof document !== "undefined" &&
      document.activeElement === editable
    ) {
      return;
    }
    const html: string = prepareEditableHtml(text);
    if (editable.innerHTML !== html) {
      editable.innerHTML = html;
      history.clear();
      setSelectedImage(null);
      setActiveLink(null);
    }
    lastEditableMarkdownRef.current = text;
  }, [mode, text]);

  const handleChange: (value: string) => void = (value: string): void => {
    textRef.current = value;
    setText(value);
    if (props.onChange) {
      props.onChange(value);
    }
  };

  // Pull the latest markdown out of the contenteditable DOM and propagate.
  const syncFromEditable: () => void = (): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    const md: string = htmlToMarkdown(editable.innerHTML);
    lastEditableMarkdownRef.current = md;
    if (md !== textRef.current) {
      handleChange(md);
    }
  };

  /*
   * An edit the visual editor makes to its DOM itself, recorded so that
   * Ctrl+Z takes it back. Returns what `edit` returns: whether it changed
   * anything.
   */
  const editEditableByHand: (
    edit: (editable: HTMLDivElement) => boolean,
  ) => boolean = (edit: (editable: HTMLDivElement) => boolean): boolean => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return false;
    }
    return history.record(editable, (): boolean => {
      return edit(editable);
    });
  };

  // Refresh toolbar active states and active-link floating bar from the visual caret.
  const refreshSelectionState: () => void = (): void => {
    if (mode !== "wysiwyg") {
      return;
    }
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    const nextFormats: ActiveMarkdownFormats =
      getActiveMarkdownFormats(editable);
    setActiveFormats((current: ActiveMarkdownFormats) => {
      return isSameActiveMarkdownFormats(current, nextFormats)
        ? current
        : nextFormats;
    });
    const nextLink: HTMLAnchorElement | null = getAnchorAtSelection(editable);
    setActiveLink((current: HTMLAnchorElement | null) => {
      return current === nextLink ? current : nextLink;
    });
  };

  /*
   * Undo or redo of the editor's own edits; false (and nothing done) when
   * the last thing to undo is the browser's -- typing, say -- so the
   * browser does it.
   */
  const stepEditableHistory: (step: HistoryStep) => boolean = (
    step: HistoryStep,
  ): boolean => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return false;
    }
    const stepped: boolean =
      step === "undo" ? history.undo(editable) : history.redo(editable);
    if (stepped) {
      /*
       * Keep task checkbox DOM properties aligned with their restored `checked`
       * HTML attribute (a clicked input's dirty-checkedness flag would otherwise
       * ignore the attribute change).
       */
      editable
        .querySelectorAll<HTMLInputElement>("input[type='checkbox']")
        .forEach((checkbox: HTMLInputElement): void => {
          checkbox.checked = checkbox.hasAttribute("checked");
        });
      syncFromEditable();
      refreshSelectionState();
    }
    return stepped;
  };

  /*
   * Typing, a paste the browser makes, an execCommand: each is newer
   * history in the browser's own undo stack. The editor's own records wait
   * behind it -- each applies again once the browser's undo has put the
   * editor back as that edit left it -- but what they would redo is gone,
   * as the browser's own redo is. The browser's undo and redo themselves
   * leave both be.
   */
  const handleEditableInput: (
    event: React.FormEvent<HTMLDivElement>,
  ) => void = (event: React.FormEvent<HTMLDivElement>): void => {
    const inputType: string =
      (event.nativeEvent as InputEvent | undefined)?.inputType || "";
    if (inputType !== "historyUndo" && inputType !== "historyRedo") {
      history.clearRedo();
    }
    const editable: HTMLDivElement | null = editableRef.current;
    if (
      selectedImage &&
      (!editable ||
        !selectedImage.isConnected ||
        !editable.contains(selectedImage))
    ) {
      setSelectedImage(null);
    }
    syncFromEditable();
    updateEditableTrigger(true);
    rememberEditableSelection();
    refreshSelectionState();
  };

  /*
   * Applies a resized image or video width inside the contentEditable DOM as
   * one recorded history edit so Ctrl+Z undoes the whole drag or preset click
   * in a single step, then syncs the `#width=<px>` fragment back to Markdown.
   */
  const handleCommitImageWidth: (
    image: HTMLElement,
    previousWidth: number | null,
    nextWidth: number | null,
  ) => void = (
    image: HTMLElement,
    previousWidth: number | null,
    nextWidth: number | null,
  ): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable || !editable.contains(image) || previousWidth === nextWidth) {
      return;
    }
    const changed: boolean = editEditableByHand((): boolean => {
      if (nextWidth === null) {
        image.removeAttribute(MARKDOWN_IMAGE_WIDTH_ATTR);
        image.style.removeProperty("width");
        if (!image.getAttribute("style")?.trim()) {
          image.removeAttribute("style");
        }
      } else {
        image.setAttribute(MARKDOWN_IMAGE_WIDTH_ATTR, String(nextWidth));
        image.style.width = `${nextWidth}px`;
      }
      return true;
    });
    if (changed) {
      syncFromEditable();
    }
  };

  // Removes a selected image or video in one recorded history edit so Ctrl+Z restores it.
  const handleRemoveImage: (image: HTMLElement) => void = (
    image: HTMLElement,
  ): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable || !editable.contains(image)) {
      return;
    }
    setSelectedImage(null);
    const changed: boolean = editEditableByHand((): boolean => {
      return removeImageInEditable(editable, image);
    });
    if (changed) {
      syncFromEditable();
      editable.focus();
      refreshSelectionState();
    }
  };

  const selectMediaElement: (element: HTMLElement) => void = (
    element: HTMLElement,
  ): void => {
    setSelectedImage(element);
    setActiveLink(null);
    const selection: Selection | null = window.getSelection();
    if (selection) {
      try {
        const range: Range = document.createRange();
        range.selectNode(element);
        selection.removeAllRanges();
        selection.addRange(range);
      } catch {
        // Leave selection untouched if the node cannot be selected.
      }
    }
  };

  // Selects an image/video card or toggles a task list checkbox clicked in the visual editor.
  const handleEditableClick: (
    event: React.MouseEvent<HTMLDivElement>,
  ) => void = (event: React.MouseEvent<HTMLDivElement>): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    const target: EventTarget | null = event.target;
    if (
      editable &&
      target instanceof HTMLInputElement &&
      target.type === "checkbox" &&
      editable.contains(target)
    ) {
      const nextChecked: boolean = !target.hasAttribute("checked");
      const changed: boolean = editEditableByHand((): boolean => {
        return toggleTaskCheckboxElement(target, nextChecked);
      });
      if (changed) {
        syncFromEditable();
      }
      return;
    }
    if (
      editable &&
      target instanceof HTMLImageElement &&
      editable.contains(target) &&
      !isUploadingImagePlaceholder(target)
    ) {
      selectMediaElement(target);
      return;
    }
    /*
     * Clicking the video element itself lets the user play, pause, seek, or
     * open fullscreen natively. Clicking its caption bar or frame selects the
     * video card so the resizer and Remove button open cleanly.
     */
    if (
      editable &&
      target instanceof Element &&
      editable.contains(target) &&
      target.tagName.toLowerCase() !== "video"
    ) {
      const videoCard: HTMLElement | null = target.closest(
        `[${MARKDOWN_VIDEO_ATTR}="true"]`,
      );
      if (
        videoCard &&
        editable.contains(videoCard) &&
        isResizableVideoElement(videoCard)
      ) {
        selectMediaElement(videoCard);
        return;
      }
    }
    if (selectedImage !== null) {
      setSelectedImage(null);
    }
    refreshSelectionState();
  };

  /*
   * Undo and redo from the browser's Edit menu or context menu arrive with
   * no key press, as a native beforeinput event -- which React's
   * onBeforeInput is not -- so it is listened for on the element itself.
   * The ref keeps the listener on the latest render's handlers.
   */
  const beforeInputRef: React.MutableRefObject<(event: InputEvent) => void> =
    useRef<(event: InputEvent) => void>((): void => {});
  beforeInputRef.current = (event: InputEvent): void => {
    if (
      (event.inputType === "historyUndo" && stepEditableHistory("undo")) ||
      (event.inputType === "historyRedo" && stepEditableHistory("redo"))
    ) {
      event.preventDefault();
    }
  };
  useEffect(() => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (mode !== "wysiwyg" || !editable) {
      return undefined;
    }
    const listener: (event: Event) => void = (event: Event): void => {
      beforeInputRef.current(event as InputEvent);
    };
    editable.addEventListener("beforeinput", listener);
    return () => {
      editable.removeEventListener("beforeinput", listener);
    };
  }, [mode]);

  const insertTextAtCursor: (textToInsert: string) => void = (
    textToInsert: string,
  ): void => {
    const textarea: HTMLTextAreaElement | null = textareaRef.current;
    const currentText: string = textRef.current;
    if (!textarea) {
      handleChange(currentText + textToInsert);
      return;
    }
    const start: number = textarea.selectionStart;
    const end: number = textarea.selectionEnd;
    const newText: string =
      currentText.substring(0, start) +
      textToInsert +
      currentText.substring(end);
    handleChange(newText);
    setTimeout(() => {
      const cursor: number = start + textToInsert.length;
      textarea.setSelectionRange(cursor, cursor);
      textarea.focus();
    }, 0);
  };

  const insertHtmlAtCursorInEditable: (html: string) => void = (
    html: string,
  ): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    editable.focus();
    const selection: Selection | null = window.getSelection();
    if (!selection || selection.rangeCount === 0) {
      editable.innerHTML += html;
      syncFromEditable();
      return;
    }
    const range: Range = selection.getRangeAt(0);
    if (!editable.contains(range.commonAncestorContainer)) {
      // Selection is outside our editor; append.
      editable.innerHTML += html;
      syncFromEditable();
      return;
    }
    // Chromium's caret just before a list it has just made goes into its item.
    if (moveCaretIntoEmptyListAhead(editable, range)) {
      selection.removeAllRanges();
      selection.addRange(range);
    }
    /*
     * A single paragraph goes in as its contents, so text pasted into the
     * middle of a line joins that line. Inserted whole, the <p> landed
     * inside the paragraph the caret was in and the serializer wrote it out
     * as three: pasting "big " into "hello world" saved
     * "hello \n\nbig \n\nworld", and an uploading image's placeholder split
     * its line the same way. Straight into the editor itself -- empty, or
     * between two blocks -- the paragraph is kept.
     */
    const contents: string =
      range.startContainer === editable
        ? html
        : singleParagraphContents(html) ?? html;
    /*
     * execCommand puts the insert on the browser's undo stack. Plain words
     * go in with insertText, as if typed. Blocks go in with insertHTML only
     * onto an empty line: anywhere else in a line, Chromium and Safari fold
     * the first block into that line -- a <pre> became a monospace <span> of
     * the paragraph, and a code block pasted after "Run:" saved as
     * "Run:npm install" -- so there the line is split at the caret by hand
     * and the blocks go in between its halves. Words with formatting go in
     * by hand too: Chromium's and Firefox's insertHTML turn the spaces around
     * an inline insert into non-breaking ones, which then ended up in the
     * saved markdown. jsdom has no execCommand and a browser may refuse the
     * command, so the insert by hand is the fallback as well.
     */
    const inline: boolean = contents !== html;
    const plainText: string | null = inline
      ? textOfMarkupFreeHtml(contents)
      : null;
    let command: string | null = null;
    if (plainText !== null) {
      command = "insertText";
    } else if (!inline && isCaretOnEmptyLine(editable, range)) {
      command = "insertHTML";
    }
    if (command && typeof document.execCommand === "function") {
      try {
        if (document.execCommand(command, false, plainText ?? contents)) {
          syncFromEditable();
          return;
        }
      } catch {
        // Fall through to the insert by hand.
      }
    }
    editEditableByHand((): boolean => {
      deleteSelectionForInsert(editable, range);
      const fragment: DocumentFragment =
        range.createContextualFragment(contents);
      let caret: Range | null = null;
      if (inline) {
        const lastNode: ChildNode | null = fragment.lastChild;
        range.insertNode(fragment);
        if (lastNode) {
          caret = document.createRange();
          caret.setStartAfter(lastNode);
          caret.collapse(true);
        }
      } else {
        caret = insertBlocksAtCaret(editable, range, fragment);
      }
      if (caret) {
        selection.removeAllRanges();
        selection.addRange(caret);
      }
      return true;
    });
    syncFromEditable();
  };

  const insertMarkdownAtCursor: (md: string) => void = (md: string): void => {
    if (mode === "markdown") {
      insertTextAtCursor(md);
      return;
    }
    const html: string = prepareEditableHtml(md);
    insertHtmlAtCursorInEditable(html);
  };

  /*
   * The visual editor's image or video placeholder elements that stand in for
   * an upload, by the address no other media has: none while the markdown
   * source is open.
   */
  const getPlaceholderElements: (
    placeholderUrl: string,
  ) => Array<HTMLElement> = (placeholderUrl: string): Array<HTMLElement> => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return [];
    }
    return Array.from(
      editable.querySelectorAll<HTMLElement>(
        `img[src="${placeholderUrl}"], [${MARKDOWN_VIDEO_SRC_ATTR}="${placeholderUrl}"]`,
      ),
    );
  };

  /*
   * An uploaded image or video in its placeholder's place. Found by its
   * address in whichever view is open now - the person may have switched views
   * while it uploaded - and in the visual editor changed in place, so the
   * cursor stays where it is.
   */
  const replacePlaceholderInText: (
    placeholderUrl: string,
    replacement: string,
  ) => void = (placeholderUrl: string, replacement: string): void => {
    const current: string = textRef.current;
    const replaced: string = replaceUploadPlaceholder({
      text: current,
      placeholderUrl: placeholderUrl,
      replacement: replacement,
    });
    if (replaced !== current) {
      handleChange(replaced);
    }
    const placeholders: Array<HTMLElement> =
      getPlaceholderElements(placeholderUrl);
    if (placeholders.length === 0) {
      return;
    }

    const finalMatch: RegExpMatchArray | null = replacement.match(
      /^!\[([^\]]*)\]\(([^)]+)\)/,
    );
    let mutated: boolean = false;

    placeholders.forEach((placeholder: HTMLElement) => {
      if (placeholder instanceof HTMLImageElement && finalMatch) {
        placeholder.setAttribute("alt", finalMatch[1] || "");
        placeholder.setAttribute("src", finalMatch[2] || "");
        mutated = true;
        return;
      }

      if (placeholder.getAttribute(MARKDOWN_VIDEO_ATTR) === "true") {
        const template: HTMLTemplateElement =
          document.createElement("template");
        template.innerHTML = prepareEditableHtml(replacement);
        const videoCard: HTMLElement | null =
          template.content.querySelector<HTMLElement>(
            `[${MARKDOWN_VIDEO_ATTR}="true"]`,
          );
        if (videoCard) {
          placeholder.replaceWith(videoCard);
          mutated = true;
        }
      }
    });

    if (mutated) {
      syncFromEditable();
    }
  };

  /*
   * An upload that failed leaves nothing in the text (#10974): its
   * placeholder is taken out again - its own characters, nothing around
   * them - and the cursor stays against the words it was beside. It used to
   * be replaced by an English sentence, which was saved with the note.
   */
  const removePlaceholderFromText: (placeholderUrl: string) => void = (
    placeholderUrl: string,
  ): void => {
    const placeholders: Array<HTMLElement> =
      getPlaceholderElements(placeholderUrl);
    if (placeholders.length > 0) {
      const editable: HTMLDivElement | null = editableRef.current;
      placeholders.forEach((placeholder: HTMLElement) => {
        const holder: HTMLElement | null = placeholder.parentElement;
        placeholder.remove();
        /*
         * A placeholder pasted on a line of its own went in as a paragraph
         * of its own: an empty one left behind is taken out too, so the
         * editor is as it was. One the person had, holding its <br>, stays.
         */
        if (
          holder &&
          holder !== editable &&
          (holder.tagName === "P" || holder.tagName === "DIV") &&
          holder.childNodes.length === 0
        ) {
          holder.remove();
        }
      });
      syncFromEditable();
      return;
    }
    const textarea: HTMLTextAreaElement | null = textareaRef.current;
    const removal: TextWithoutPlaceholder = removeUploadPlaceholder(
      textRef.current,
      placeholderUrl,
    );
    if (removal.removedAt === -1) {
      return;
    }
    const hadFocus: boolean = Boolean(
      textarea && document.activeElement === textarea,
    );
    const selectionStart: number = textarea?.selectionStart ?? 0;
    const selectionEnd: number = textarea?.selectionEnd ?? 0;
    handleChange(removal.text);
    if (textarea && hadFocus) {
      const start: number = getOffsetAfterRemoval({
        offset: selectionStart,
        removedAt: removal.removedAt,
        length: removal.removedLength,
      });
      const end: number = getOffsetAfterRemoval({
        offset: selectionEnd,
        removedAt: removal.removedAt,
        length: removal.removedLength,
      });
      // Once React has written the shorter value, which moves the cursor.
      setTimeout(() => {
        textarea.setSelectionRange(start, end);
      }, 0);
    }
  };

  const uploadAndInsertMedia: (
    file: File,
    kind: "image" | "video",
  ) => Promise<void> = async (
    file: File,
    kind: "image" | "video",
  ): Promise<void> => {
    const isVideo: boolean = kind === "video";
    const filename: string =
      file.name ||
      (isVideo ? `video-${Date.now()}.mp4` : `image-${Date.now()}.png`);
    const token: string = `${Date.now().toString(16)}-${Math.random()
      .toString(16)
      .slice(2)}`;
    const placeholderUrl: string = isVideo
      ? `${MARKDOWN_UPLOADING_VIDEO_URL_PREFIX}${token}`
      : `${MARKDOWN_UPLOADING_URL_PREFIX}${token}`;
    // Its words in the reader's language, while it uploads.
    const placeholderMarkdown: string = getUploadPlaceholder({
      translator: translator,
      fileName: filename,
      placeholderUrl: placeholderUrl,
    });

    insertMarkdownAtCursor(placeholderMarkdown);
    setActiveUploads(
      (current: Array<ActiveMediaUpload>): Array<ActiveMediaUpload> => {
        return [
          ...current,
          { id: placeholderUrl, fileName: filename, kind: kind, progress: 0 },
        ];
      },
    );

    try {
      const fileModel: FileModel = new FileModel();
      fileModel.name = filename;
      const arrayBuffer: ArrayBuffer = await file.arrayBuffer();
      fileModel.file = Buffer.from(new Uint8Array(arrayBuffer));
      /*
       * Every upload starts private (the server decides it, FileService).
       * An inline image or video becomes public only when the record it is in
       * (a public note, an announcement, a published post-mortem) is shown to
       * everyone - see InlineImageAccessTokenSync.
       */
      fileModel.fileType = isVideo
        ? resolveVideoMimeType(file) || MimeType.mp4
        : resolveImageMimeType(file);

      const result: HTTPResponse<FileModel> = (await ModelAPI.create<FileModel>(
        {
          model: fileModel,
          modelType: FileModel,
          requestOptions: {
            overrideRequestUrl: CommonURL.fromURL(FILE_URL),
            apiRequestOptions: {
              onUploadProgress: (progressEvent: AxiosProgressEvent): void => {
                if (!progressEvent.total || progressEvent.total <= 0) {
                  return;
                }
                const percent: number = Math.min(
                  99,
                  Math.max(
                    0,
                    Math.round(
                      (progressEvent.loaded * 100) / progressEvent.total,
                    ),
                  ),
                );
                setActiveUploads(
                  (
                    current: Array<ActiveMediaUpload>,
                  ): Array<ActiveMediaUpload> => {
                    return current.map((item: ActiveMediaUpload) => {
                      return item.id === placeholderUrl
                        ? { ...item, progress: percent }
                        : item;
                    });
                  },
                );
              },
            },
          },
        },
      )) as HTTPResponse<FileModel>;

      const saved: FileModel | undefined = result.data as FileModel | undefined;
      const accessToken: string | undefined = saved?.imageAccessToken;
      if (!accessToken) {
        throw new Error(
          "Upload succeeded but no access token was returned for this file.",
        );
      }

      const fileUrl: string = CommonURL.fromURL(FILE_URL)
        .addRoute("/image/access-token/" + accessToken)
        .toString();
      const mediaUrl: string = isVideo
        ? withMarkdownVideoFragment(fileUrl)
        : fileUrl;
      replacePlaceholderInText(placeholderUrl, `![${filename}](${mediaUrl})`);
    } catch (err) {
      removePlaceholderFromText(placeholderUrl);
      // Said under the editor, with why, beside what else was left out.
      const failure: FailedImageUpload = {
        fileName: filename,
        error: API.getFriendlyMessage(err),
      };
      setImagesLeftOut(
        (leftOut: MarkdownImagesLeftOut): MarkdownImagesLeftOut => {
          return { ...leftOut, failed: [...leftOut.failed, failure] };
        },
      );
    } finally {
      setActiveUploads(
        (current: Array<ActiveMediaUpload>): Array<ActiveMediaUpload> => {
          return current.filter((item: ActiveMediaUpload): boolean => {
            return item.id !== placeholderUrl;
          });
        },
      );
    }
  };

  /*
   * A paste, a drop or a pick of files: accepted images and videos go in, each
   * where the cursor is, and what is left out is said under the editor - an
   * unsupported file or one over the limit - in place of what the last one
   * left out. Nothing of it is written into the text (#10974).
   */
  const handleMediaFiles: (
    files: Array<File>,
    options?: {
      allowImages?: boolean | undefined;
      allowVideos?: boolean | undefined;
    },
  ) => Promise<void> = async (
    files: Array<File>,
    options?: {
      allowImages?: boolean | undefined;
      allowVideos?: boolean | undefined;
    },
  ): Promise<void> => {
    const canTakeImages: boolean = options?.allowImages ?? allowImageUpload;
    const canTakeVideos: boolean = options?.allowVideos ?? allowVideoUpload;
    const choice: ImagesChoice<File> = sortImagesGiven({
      files: files,
      isImage: (file: File): boolean => {
        return (
          (canTakeImages && isImageFile(file)) ||
          (canTakeVideos && isSupportedVideoFile(file))
        );
      },
    });
    setImagesLeftOut({ ...nothingLeftOut(), refused: choice.refused });
    await Promise.all(
      choice.toUpload.map((file: File) => {
        const isVideo: boolean =
          canTakeVideos &&
          isSupportedVideoFile(file) &&
          !(canTakeImages && isImageFile(file));
        return uploadAndInsertMedia(file, isVideo ? "video" : "image");
      }),
    );
  };

  const extractMediaFromClipboard: (
    items: DataTransferItemList | null,
  ) => Array<File> = (items: DataTransferItemList | null): Array<File> => {
    if (!items) {
      return [];
    }
    const files: Array<File> = [];
    for (let i: number = 0; i < items.length; i++) {
      const item: DataTransferItem | null = items[i] || null;
      if (!item || item.kind !== "file") {
        continue;
      }
      const file: File | null = item.getAsFile();
      if (!file) {
        continue;
      }
      const matchesImage: boolean =
        allowImageUpload &&
        (item.type.startsWith("image/") || isImageFile(file));
      const matchesVideo: boolean =
        allowVideoUpload &&
        (item.type.startsWith("video/") || isSupportedVideoFile(file));
      if (matchesImage || matchesVideo) {
        files.push(file);
      }
    }
    return files;
  };

  /*
   * Text for the source textarea. execCommand("insertText") types it the
   * way a native paste would, so Ctrl+Z undoes it; where the browser has no
   * such command (jsdom) it is spliced into the value instead.
   */
  const insertTextInTextarea: (textToInsert: string) => void = (
    textToInsert: string,
  ): void => {
    const textarea: HTMLTextAreaElement | null = textareaRef.current;
    if (textarea && typeof document.execCommand === "function") {
      textarea.focus();
      try {
        if (document.execCommand("insertText", false, textToInsert)) {
          return;
        }
      } catch {
        // Fall back to splicing the value.
      }
    }
    insertTextAtCursor(textToInsert);
  };

  /*
   * Markdown mode. Rich clipboard content (a Word list, a copied note) is
   * converted to markdown source, and a file on the clipboard uploads as
   * before. When the conversion gives back exactly the plain text, the
   * browser's own paste inserts the same thing, so it is left to it.
   */
  const handleTextareaPaste: (
    e: React.ClipboardEvent<HTMLTextAreaElement>,
  ) => void = (e: React.ClipboardEvent<HTMLTextAreaElement>): void => {
    const clipboardData: DataTransfer | null = e.clipboardData;
    if (!clipboardData) {
      return;
    }
    /*
     * Inside a fenced code block the text goes in as it is, the browser's
     * own paste (which keeps it on the undo stack) -- as in the visual
     * editor's code blocks. Converted there, a command copied from a docs
     * page came in as its own ``` fence, which closed the block around it,
     * and CLI output had its "1)" and "•" lines rewritten as list items. A
     * clipboard with no text, only an image, still uploads below.
     */
    const textarea: HTMLTextAreaElement = e.currentTarget;
    if (
      clipboardData.getData("text/plain") &&
      isInFencedCodeBlock(textarea.value, textarea.selectionStart)
    ) {
      return;
    }
    const mediaFiles: Array<File> = allowMediaUpload
      ? extractMediaFromClipboard(clipboardData.items || null)
      : [];
    const markdown: string | null = clipboardToMarkdown(clipboardData, {
      hasImageFiles: mediaFiles.length > 0,
    });
    if (markdown === null) {
      if (mediaFiles.length > 0) {
        e.preventDefault();
        void handleMediaFiles(mediaFiles);
      }
      return;
    }
    const plain: string = (clipboardData.getData("text/plain") || "").replace(
      RE_LINE_BREAKS,
      "\n",
    );
    if (markdown === plain) {
      return;
    }
    e.preventDefault();
    insertTextInTextarea(onLinesOfItsOwn(textarea, markdown));
  };

  // The code block the caret is in, if it is in one.
  const codeBlockAtSelection: () => HTMLElement | null =
    (): HTMLElement | null => {
      const editable: HTMLDivElement | null = editableRef.current;
      const selection: Selection | null = window.getSelection();
      if (!editable || !selection || selection.rangeCount === 0) {
        return null;
      }
      let node: Node | null = selection.getRangeAt(0).startContainer;
      while (node && node !== editable) {
        if (node.nodeName.toLowerCase() === "pre") {
          return node as HTMLElement;
        }
        node = node.parentNode;
      }
      return null;
    };

  const insertPlainTextInEditable: (value: string) => void = (
    value: string,
  ): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    const selection: Selection | null = window.getSelection();
    if (!editable || !selection || selection.rangeCount === 0) {
      return;
    }
    const range: Range = selection.getRangeAt(0);
    editEditableByHand((): boolean => {
      deleteSelectionForInsert(editable, range);
      const textNode: Text = document.createTextNode(value);
      range.insertNode(textNode);
      const after: Range = document.createRange();
      after.setStartAfter(textNode);
      after.collapse(true);
      selection.removeAllRanges();
      selection.addRange(after);
      return true;
    });
    syncFromEditable();
  };

  // Remembers where the cursor is in the visual editor, when it is in it.
  const rememberEditableSelection: () => void = (): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    const selection: Selection | null =
      typeof window !== "undefined" ? window.getSelection() : null;
    if (!editable || !selection || selection.rangeCount === 0) {
      return;
    }
    const range: Range = selection.getRangeAt(0);
    if (
      editable.contains(range.startContainer) &&
      editable.contains(range.endContainer)
    ) {
      savedRangeRef.current = range.cloneRange();
    }
  };

  // The remembered cursor, while it is still somewhere in the editor.
  const savedEditableRange: () => Range | null = (): Range | null => {
    const editable: HTMLDivElement | null = editableRef.current;
    const saved: Range | null = savedRangeRef.current;
    if (
      !editable ||
      !saved ||
      !editable.contains(saved.startContainer) ||
      !editable.contains(saved.endContainer)
    ) {
      return null;
    }
    return saved;
  };

  const closeEditableTrigger: () => void = (): void => {
    setEditableTrigger(null);
    setEditableActiveOptionId(undefined);
  };

  // Where the "{{" at `start` is on screen, for the list to open under it.
  const rectOfBraces: (node: Text, start: number) => DOMRect | null = (
    node: Text,
    start: number,
  ): DOMRect | null => {
    const range: Range = document.createRange();
    range.setStart(node, start);
    range.setEnd(node, Math.min(start + 2, node.data.length));
    const rect: DOMRect | null =
      typeof range.getBoundingClientRect === "function"
        ? range.getBoundingClientRect()
        : null;
    if (!isEmptyRect(rect)) {
      return rect;
    }
    return editableRef.current?.getBoundingClientRect() || null;
  };

  /*
   * The visual editor's cursor after "{{" opens the list of variables under
   * the braces, filtered by what follows them; anywhere else it closes.
   * Typing opens it; moving the cursor only keeps a list that is open (for
   * the braces it was opened for), so clicking into an old "{{" does not.
   */
  const updateEditableTrigger: (isTyping: boolean) => void = (
    isTyping: boolean,
  ): void => {
    if (!canPickVariables) {
      return;
    }
    const editable: HTMLDivElement | null = editableRef.current;
    const selection: Selection | null = window.getSelection();
    const node: Node | null = selection?.anchorNode || null;
    if (
      !editable ||
      !selection ||
      selection.rangeCount === 0 ||
      !selection.isCollapsed ||
      !node ||
      node.nodeType !== Node.TEXT_NODE ||
      !editable.contains(node)
    ) {
      if (editableTrigger) {
        closeEditableTrigger();
      }
      return;
    }
    const textNode: Text = node as Text;
    const trigger: TemplateVariableTrigger | null = findTemplateVariableTrigger(
      textNode.data,
      selection.anchorOffset,
    );
    const sameBraces: boolean = Boolean(
      trigger &&
        editableTrigger &&
        editableTrigger.node === textNode &&
        editableTrigger.trigger.start === trigger.start,
    );
    if (
      !trigger ||
      (!isTyping && !sameBraces) ||
      filterTemplateVariableGroups(
        templateVariables,
        trigger.query,
        describeVariable,
      ).length === 0
    ) {
      if (editableTrigger) {
        closeEditableTrigger();
      }
      return;
    }
    // The list stays where it opened while the rest of the name is typed.
    const rect: DOMRect | null =
      sameBraces && editableTrigger
        ? editableTrigger.rect
        : rectOfBraces(textNode, trigger.start);
    if (!rect) {
      return;
    }
    setEditableTrigger({ node: textNode, trigger: trigger, rect: rect });
  };

  /*
   * Puts {{name}} into the visual editor: over `range` (the braces and what
   * was typed after them), else where the cursor is or last was, else at the
   * end. It goes in as a paste of the same text would, so Ctrl+Z takes it
   * back and the markdown is updated.
   */
  const insertVariableInEditable: (
    variable: TemplateVariable,
    range: Range | null,
  ) => void = (variable: TemplateVariable, range: Range | null): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    const selection: Selection | null = window.getSelection();
    const current: Range | null =
      selection && selection.rangeCount > 0 ? selection.getRangeAt(0) : null;
    const isCurrentInEditor: boolean = Boolean(
      current &&
        editable.contains(current.startContainer) &&
        editable.contains(current.endContainer),
    );
    let target: Range | null =
      range || (isCurrentInEditor ? current : null) || savedEditableRange();
    if (!target) {
      // Never in the editor: on a line of its own at the end.
      target = document.createRange();
      target.selectNodeContents(editable);
      target.collapse(false);
    }
    // Focusing an editable that lost its selection puts the cursor at its start.
    const kept: Range = target.cloneRange();
    editable.focus();
    if (selection) {
      selection.removeAllRanges();
      selection.addRange(kept);
    }
    insertHtmlAtCursorInEditable(
      sanitizeHtml(markdownToHtml(formatTemplateVariable(variable.name))),
    );
    rememberEditableSelection();
  };

  // A pick from the list the visual editor's "{{" opened.
  const pickEditableVariable: (variable: TemplateVariable) => void = (
    variable: TemplateVariable,
  ): void => {
    const current: EditableVariableTrigger | null = editableTrigger;
    closeEditableTrigger();
    const editable: HTMLDivElement | null = editableRef.current;
    if (!current || !editable || !editable.contains(current.node)) {
      return;
    }
    const data: string = current.node.data;
    // What is typed after the braces now, if the cursor is still after them.
    let end: number = current.trigger.end;
    const selection: Selection | null = window.getSelection();
    if (selection && selection.anchorNode === current.node) {
      const now: TemplateVariableTrigger | null = findTemplateVariableTrigger(
        data,
        selection.anchorOffset,
      );
      if (now && now.start === current.trigger.start) {
        end = now.end;
      }
    }
    const range: Range = document.createRange();
    range.setStart(current.node, Math.min(current.trigger.start, data.length));
    range.setEnd(current.node, Math.min(end, data.length));
    insertVariableInEditable(variable, range);
  };

  // A pick from the toolbar button or the list under the editor.
  const insertVariableAtCursor: (variable: TemplateVariable) => void = (
    variable: TemplateVariable,
  ): void => {
    if (mode === "markdown") {
      sourceTyping.insertAtCursor(variable);
      return;
    }
    closeEditableTrigger();
    insertVariableInEditable(variable, null);
  };

  // Back into the editor, where its cursor was: the toolbar list closed.
  const focusEditor: () => void = (): void => {
    if (mode === "markdown") {
      textareaRef.current?.focus();
      return;
    }
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    const saved: Range | null = savedEditableRange();
    editable.focus();
    const selection: Selection | null = window.getSelection();
    if (saved && selection) {
      selection.removeAllRanges();
      selection.addRange(saved.cloneRange());
    }
  };

  /*
   * Remember the visual editor's cursor wherever it moves, by keys or
   * clicks: a variable picked from a list, or a button picked from the More
   * formatting menu, goes where it was - both take the focus first.
   * Also mirrors single-image DOM selections (e.g. Shift+Arrow over an image)
   * onto the image resizer so keyboard users can select and resize images.
   */
  useEffect(() => {
    if (mode !== "wysiwyg") {
      return undefined;
    }
    const listener: () => void = (): void => {
      rememberEditableSelection();
      const editable: HTMLDivElement | null = editableRef.current;
      const selection: Selection | null =
        typeof window !== "undefined" ? window.getSelection() : null;
      if (!editable || !selection || selection.rangeCount === 0) {
        return;
      }
      const range: Range = selection.getRangeAt(0);
      if (
        !editable.contains(range.startContainer) ||
        !editable.contains(range.endContainer)
      ) {
        return;
      }
      const selectedMedia: HTMLElement | null = getSingleSelectedMedia(
        editable,
        selection,
      );
      if (selectedMedia) {
        setSelectedImage(selectedMedia);
        setActiveLink(null);
      } else {
        setSelectedImage((current: HTMLElement | null) => {
          return current !== null ? null : current;
        });
        const nextLink: HTMLAnchorElement | null =
          getAnchorAtSelection(editable);
        setActiveLink((current: HTMLAnchorElement | null) => {
          return current === nextLink ? current : nextLink;
        });
      }
      const nextFormats: ActiveMarkdownFormats =
        getActiveMarkdownFormats(editable);
      setActiveFormats((current: ActiveMarkdownFormats) => {
        return isSameActiveMarkdownFormats(current, nextFormats)
          ? current
          : nextFormats;
      });
    };
    document.addEventListener("selectionchange", listener);
    return () => {
      document.removeEventListener("selectionchange", listener);
    };
  }, [mode]);

  // Clear image selection and active link bar when pressing outside the editor and its popups.
  useEffect(() => {
    if (!selectedImage && !activeLink) {
      return undefined;
    }
    const handleOutsidePointerDown: (event: PointerEvent) => void = (
      event: PointerEvent,
    ): void => {
      const target: Node | null = event.target as Node | null;
      if (!target) {
        return;
      }
      if (
        editorAreaRef.current?.contains(target) ||
        imageResizerToolbarRef.current?.contains(target) ||
        activeLinkBarRef.current?.contains(target)
      ) {
        return;
      }
      setSelectedImage(null);
      setActiveLink(null);
    };
    document.addEventListener("pointerdown", handleOutsidePointerDown);
    return () => {
      document.removeEventListener("pointerdown", handleOutsidePointerDown);
    };
  }, [selectedImage, activeLink]);

  /*
   * Visual mode. The browser's own paste would bring the source's markup in
   * with it -- styles, classes, elements markdown cannot hold -- so the paste
   * is always handled here: converted to markdown (the clipboard's HTML
   * first, so a Word or Outlook list keeps its nesting, then its plain text)
   * and rendered back. Image files upload when there is no text to paste.
   * Inside a code block the plain text goes in as it is.
   */
  const handleEditablePaste: (
    e: React.ClipboardEvent<HTMLDivElement>,
  ) => void = (e: React.ClipboardEvent<HTMLDivElement>): void => {
    const clipboardData: DataTransfer | null = e.clipboardData;
    if (!clipboardData) {
      return;
    }
    e.preventDefault();
    if (codeBlockAtSelection()) {
      const plain: string = clipboardData.getData("text/plain") || "";
      if (plain) {
        insertPlainTextInEditable(plain.replace(RE_LINE_BREAKS, "\n"));
      }
      return;
    }
    const mediaFiles: Array<File> = allowMediaUpload
      ? extractMediaFromClipboard(clipboardData.items || null)
      : [];
    const markdown: string | null = clipboardToMarkdown(clipboardData, {
      hasImageFiles: mediaFiles.length > 0,
    });
    if (markdown !== null) {
      if (markdown) {
        insertMarkdownAtCursor(markdown);
      }
      return;
    }
    if (mediaFiles.length > 0) {
      void handleMediaFiles(mediaFiles);
    }
  };

  const dragHasFiles: (types: ReadonlyArray<string> | undefined) => boolean = (
    types: ReadonlyArray<string> | undefined,
  ): boolean => {
    if (!types) {
      return false;
    }
    for (let i: number = 0; i < types.length; i++) {
      if (types[i] === "Files") {
        return true;
      }
    }
    return false;
  };

  const handleDragOver: (e: React.DragEvent<HTMLElement>) => void = (
    e: React.DragEvent<HTMLElement>,
  ): void => {
    if (!dragHasFiles(e.dataTransfer?.types as ReadonlyArray<string>)) {
      return;
    }
    e.preventDefault();
    if (!allowMediaUpload) {
      /*
       * Refuse the drop outright. Left to itself the browser would drop the
       * file in anyway -- Firefox inlines an image as a data: URL -- or
       * navigate away to it.
       */
      if (e.dataTransfer) {
        e.dataTransfer.dropEffect = "none";
      }
      return;
    }
    if (!isDraggingOver) {
      setIsDraggingOver(true);
    }
  };

  const handleDragLeave: (e: React.DragEvent<HTMLElement>) => void = (
    _e: React.DragEvent<HTMLElement>,
  ): void => {
    setIsDraggingOver(false);
  };

  const handleDrop: (e: React.DragEvent<HTMLElement>) => void = (
    e: React.DragEvent<HTMLElement>,
  ): void => {
    if (!dragHasFiles(e.dataTransfer?.types as ReadonlyArray<string>)) {
      return;
    }
    e.preventDefault();
    setIsDraggingOver(false);
    if (!allowMediaUpload) {
      return;
    }
    const fileList: FileList | null = e.dataTransfer?.files || null;
    if (!fileList || fileList.length === 0) {
      return;
    }
    const files: Array<File> = Array.from(fileList);
    void handleMediaFiles(files);
  };

  const handleImageButtonClick: () => void = (): void => {
    if (!allowImageUpload) {
      return;
    }
    fileInputRef.current?.click();
  };

  const handleVideoButtonClick: () => void = (): void => {
    if (!allowVideoUpload) {
      return;
    }
    videoFileInputRef.current?.click();
  };

  const handleFileInputChange: (
    e: React.ChangeEvent<HTMLInputElement>,
  ) => void = (e: React.ChangeEvent<HTMLInputElement>): void => {
    const fileList: FileList | null = e.target.files;
    if (!fileList || fileList.length === 0) {
      return;
    }
    const files: Array<File> = Array.from(fileList);
    void handleMediaFiles(files, { allowImages: true, allowVideos: false });
    // Reset so selecting the same file again still triggers onChange
    e.target.value = "";
  };

  const handleVideoFileInputChange: (
    e: React.ChangeEvent<HTMLInputElement>,
  ) => void = (e: React.ChangeEvent<HTMLInputElement>): void => {
    const fileList: FileList | null = e.target.files;
    if (!fileList || fileList.length === 0) {
      return;
    }
    const files: Array<File> = Array.from(fileList);
    void handleMediaFiles(files, { allowImages: false, allowVideos: true });
    // Reset so selecting the same file again still triggers onChange
    e.target.value = "";
  };

  // Markdown-mode toolbar helpers (operate on the textarea string).
  const insertText: (
    before: string,
    after?: string,
    placeholder?: string,
  ) => void = (
    before: string,
    after: string = "",
    placeholder: string = "",
  ): void => {
    const textarea: HTMLTextAreaElement | null = textareaRef.current;
    if (!textarea) {
      return;
    }

    const start: number = textarea.selectionStart;
    const end: number = textarea.selectionEnd;
    const selectedText: string = text.substring(start, end);
    const textToInsert: string = selectedText || placeholder;

    const newText: string =
      text.substring(0, start) +
      before +
      textToInsert +
      after +
      text.substring(end);

    handleChange(newText);

    setTimeout(() => {
      if (selectedText) {
        textarea.setSelectionRange(
          start + before.length,
          start + before.length + textToInsert.length,
        );
      } else {
        textarea.setSelectionRange(
          start + before.length,
          start + before.length + placeholder.length,
        );
      }
      textarea.focus();
    }, 0);
  };

  const insertAtLineStart: (prefix: string) => void = (
    prefix: string,
  ): void => {
    const textarea: HTMLTextAreaElement | null = textareaRef.current;
    if (!textarea) {
      return;
    }

    const start: number = textarea.selectionStart;
    const lineStart: number = text.lastIndexOf("\n", start - 1) + 1;
    const lineEnd: number = text.indexOf("\n", start);
    const actualLineEnd: number = lineEnd === -1 ? text.length : lineEnd;

    const currentLine: string = text.substring(lineStart, actualLineEnd);

    if (prefix.startsWith("#")) {
      const cleanLine: string = currentLine.replace(/^#+\s*/, "");

      if (currentLine.startsWith(prefix)) {
        const newText: string =
          text.substring(0, lineStart) +
          cleanLine +
          text.substring(actualLineEnd);
        handleChange(newText);
        setTimeout(() => {
          textarea.setSelectionRange(
            start - prefix.length,
            start - prefix.length,
          );
          textarea.focus();
        }, 0);
      } else {
        const newText: string =
          text.substring(0, lineStart) +
          prefix +
          cleanLine +
          text.substring(actualLineEnd);
        handleChange(newText);
        setTimeout(() => {
          const adjustment: number =
            prefix.length - (currentLine.length - cleanLine.length);
          textarea.setSelectionRange(start + adjustment, start + adjustment);
          textarea.focus();
        }, 0);
      }
    } else if (currentLine.startsWith(prefix)) {
      const newText: string =
        text.substring(0, lineStart) +
        currentLine.substring(prefix.length) +
        text.substring(actualLineEnd);
      handleChange(newText);
      setTimeout(() => {
        textarea.setSelectionRange(
          start - prefix.length,
          start - prefix.length,
        );
        textarea.focus();
      }, 0);
    } else {
      const newText: string =
        text.substring(0, lineStart) +
        prefix +
        currentLine +
        text.substring(actualLineEnd);
      handleChange(newText);
      setTimeout(() => {
        textarea.setSelectionRange(
          start + prefix.length,
          start + prefix.length,
        );
        textarea.focus();
      }, 0);
    }
  };

  /*
   * Puts an edit into the source textarea, selection included. Only the
   * stretch that changed is replaced, with execCommand("insertText") where
   * the browser has it, so Ctrl+Z undoes an indent like any typing; without
   * it (jsdom) the value is set directly.
   */
  const applyTextareaEdit: (edit: MarkdownTextEdit) => void = (
    edit: MarkdownTextEdit,
  ): void => {
    const textarea: HTMLTextAreaElement | null = textareaRef.current;
    if (!textarea) {
      return;
    }
    const current: string = textarea.value;
    let start: number = 0;
    while (
      start < current.length &&
      start < edit.text.length &&
      current.charAt(start) === edit.text.charAt(start)
    ) {
      start++;
    }
    let oldEnd: number = current.length;
    let newEnd: number = edit.text.length;
    while (
      oldEnd > start &&
      newEnd > start &&
      current.charAt(oldEnd - 1) === edit.text.charAt(newEnd - 1)
    ) {
      oldEnd--;
      newEnd--;
    }
    textarea.focus();
    let applied: boolean = false;
    if (typeof document.execCommand === "function") {
      textarea.setSelectionRange(start, oldEnd);
      try {
        applied = document.execCommand(
          "insertText",
          false,
          edit.text.slice(start, newEnd),
        );
      } catch {
        applied = false;
      }
    }
    if (!applied || textarea.value !== edit.text) {
      textarea.value = edit.text;
    }
    if (textRef.current !== edit.text) {
      handleChange(edit.text);
    }
    textarea.setSelectionRange(edit.selectionStart, edit.selectionEnd);
  };

  // Runs a source edit on the textarea's text and selection; false if it changed nothing.
  const editTextarea: (editor: MarkdownTextEditor) => boolean = (
    editor: MarkdownTextEditor,
  ): boolean => {
    const textarea: HTMLTextAreaElement | null = textareaRef.current;
    if (!textarea) {
      return false;
    }
    const edit: MarkdownTextEdit | null = editor(
      textarea.value,
      textarea.selectionStart,
      textarea.selectionEnd,
    );
    if (!edit) {
      return false;
    }
    applyTextareaEdit(edit);
    return true;
  };

  const toggleListInTextarea: (kind: MarkdownListKind) => void = (
    kind: MarkdownListKind,
  ): void => {
    editTextarea(
      (source: string, selectionStart: number, selectionEnd: number) => {
        return toggleMarkdownList(source, selectionStart, selectionEnd, kind);
      },
    );
  };

  /*
   * Indent or outdent the list items at the selection in the visual editor;
   * false (and nothing changed) when the selection is not on an item that
   * can move. The items are moved by hand, so the move is recorded for
   * Ctrl+Z: it undid the typing before an indent and left the indent.
   */
  const shiftListItemsInEditable: (outdent: boolean) => boolean = (
    outdent: boolean,
  ): boolean => {
    const changed: boolean = editEditableByHand(
      (editable: HTMLDivElement): boolean => {
        return outdent ? liftListItems(editable) : sinkListItems(editable);
      },
    );
    if (changed) {
      syncFromEditable();
    }
    return changed;
  };

  // WYSIWYG-mode toolbar helpers (operate on the contenteditable DOM).
  const execEditable: (
    command: string,
    value?: string,
    afterCommand?: (editable: HTMLDivElement) => void,
  ) => void = (
    command: string,
    value?: string,
    afterCommand?: (editable: HTMLDivElement) => void,
  ): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    editable.focus();
    try {
      /*
       * execCommand is deprecated but still implemented in all major
       * browsers and remains the most reliable cross-browser way to
       * apply contenteditable formatting without pulling in a library.
       */
      document.execCommand(command, false, value);
    } catch {
      // Ignore — older command names occasionally throw in some browsers.
    }
    if (afterCommand) {
      afterCommand(editable);
    }
    syncFromEditable();
    refreshSelectionState();
  };

  /*
   * Applies a heading (h1/h2/h3) or blockquote in the visual editor, or
   * toggles it cleanly back to a normal paragraph when already inside one.
   */
  const toggleWysiwygBlock: (
    targetTag: "h1" | "h2" | "h3" | "blockquote",
  ) => void = (targetTag: "h1" | "h2" | "h3" | "blockquote"): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    editable.focus();
    const toggledOff: boolean = editEditableByHand((): boolean => {
      return toggleOffActiveBlockInEditable(editable, targetTag);
    });
    if (toggledOff) {
      syncFromEditable();
      refreshSelectionState();
      return;
    }
    execEditable("formatBlock", targetTag);
  };

  /*
   * The list buttons. execCommand turns the selected lines into items but
   * keeps whatever text they started with, so a line pasted from Word as
   * "•\tService down" showed the list's bullet and its own; the leftover
   * markers are stripped from the items it made.
   */
  const makeListInEditable: (command: string) => void = (
    command: string,
  ): void => {
    execEditable(command, undefined, (editable: HTMLDivElement): void => {
      stripTextListMarkers(editable);
    });
  };

  const wrapSelectionInEditable: (
    tagName: string,
    fallbackText: string,
  ) => void = (tagName: string, fallbackText: string): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    editable.focus();
    if (tagName === "code") {
      const existingCode: HTMLElement | null =
        getInlineCodeAtSelection(editable);
      if (existingCode) {
        const unwrapped: boolean = editEditableByHand((): boolean => {
          return unwrapElementInEditable(editable, existingCode);
        });
        if (unwrapped) {
          syncFromEditable();
          refreshSelectionState();
          return;
        }
      }
    }
    const selection: Selection | null = window.getSelection();
    if (!selection || selection.rangeCount === 0) {
      insertHtmlAtCursorInEditable(`<${tagName}>${fallbackText}</${tagName}>`);
      refreshSelectionState();
      return;
    }
    const range: Range = selection.getRangeAt(0);
    const selected: string = selection.toString() || fallbackText;
    const wrapper: HTMLElement = document.createElement(tagName);
    wrapper.textContent = selected;
    editEditableByHand((): boolean => {
      deleteSelectionForInsert(editable, range);
      range.insertNode(wrapper);
      const newRange: Range = document.createRange();
      newRange.selectNodeContents(wrapper);
      selection.removeAllRanges();
      selection.addRange(newRange);
      return true;
    });
    syncFromEditable();
    refreshSelectionState();
  };

  const insertWysiwygTaskList: () => void = (): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    editable.focus();
    const html: string =
      '<ul class="task-list"><li class="task-list-item"><input type="checkbox" aria-label="Task"> Task</li></ul>';
    insertHtmlAtCursorInEditable(html);
    refreshSelectionState();
  };

  // Opens the inline Link popover in visual mode (replacing browser window.prompt).
  const openWysiwygLinkPopover: (
    explicitLink?: HTMLAnchorElement | null,
  ) => void = (explicitLink?: HTMLAnchorElement | null): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    const existingLink: HTMLAnchorElement | null =
      explicitLink && editable.contains(explicitLink)
        ? explicitLink
        : getAnchorAtSelection(editable) ||
          (activeLink && editable.contains(activeLink) ? activeLink : null);

    let currentRange: Range | null = null;
    const selection: Selection | null =
      typeof window !== "undefined" ? window.getSelection() : null;
    if (selection && selection.rangeCount > 0) {
      const candidate: Range = selection.getRangeAt(0);
      if (
        editable.contains(candidate.startContainer) &&
        editable.contains(candidate.endContainer)
      ) {
        currentRange = candidate.cloneRange();
      }
    }
    if (!currentRange) {
      currentRange = savedEditableRange()?.cloneRange() || null;
    }

    const initialUrl: string = existingLink?.getAttribute("href") || "";
    const initialText: string =
      existingLink?.textContent || currentRange?.toString() || "";

    linkPopoverAnchorRef.current =
      existingLink || toolbarContainerRef.current || editorAreaRef.current;
    setSelectedImage(null);
    setLinkPopoverState({
      initialUrl: initialUrl,
      initialText: initialText,
      existingLink: existingLink,
      savedRange: currentRange,
    });
  };

  const handleCloseLinkPopover: () => void = (): void => {
    const restoredRange: Range | null = linkPopoverState?.savedRange || null;
    setLinkPopoverState(null);
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    editable.focus();
    const selection: Selection | null = window.getSelection();
    if (
      selection &&
      restoredRange &&
      editable.contains(restoredRange.startContainer) &&
      editable.contains(restoredRange.endContainer)
    ) {
      try {
        selection.removeAllRanges();
        selection.addRange(restoredRange);
      } catch {
        // Leave selection as-is if range restoration fails.
      }
    }
    refreshSelectionState();
  };

  const handleApplyLink: (url: string, labelText: string) => void = (
    url: string,
    labelText: string,
  ): void => {
    const state: {
      initialUrl: string;
      initialText: string;
      existingLink: HTMLAnchorElement | null;
      savedRange: Range | null;
    } | null = linkPopoverState;
    setLinkPopoverState(null);
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    editable.focus();

    const displayText: string = labelText || url;

    if (state?.existingLink && editable.contains(state.existingLink)) {
      const link: HTMLAnchorElement = state.existingLink;
      const changed: boolean = editEditableByHand((): boolean => {
        link.setAttribute("href", url);
        if (link.textContent !== displayText) {
          link.textContent = displayText;
        }
        return true;
      });
      if (changed) {
        syncFromEditable();
      }
      const selection: Selection | null = window.getSelection();
      if (selection) {
        try {
          const after: Range = document.createRange();
          after.setStartAfter(link);
          after.collapse(true);
          selection.removeAllRanges();
          selection.addRange(after);
        } catch {
          // Leave selection untouched if positioning after link fails.
        }
      }
      refreshSelectionState();
      return;
    }

    const selection: Selection | null = window.getSelection();
    if (
      selection &&
      state?.savedRange &&
      editable.contains(state.savedRange.startContainer) &&
      editable.contains(state.savedRange.endContainer)
    ) {
      selection.removeAllRanges();
      selection.addRange(state.savedRange);
    }

    const activeSelection: Selection | null = window.getSelection();
    const selectedText: string =
      activeSelection && !activeSelection.isCollapsed
        ? activeSelection.toString()
        : "";

    if (selectedText && displayText === selectedText) {
      execEditable("createLink", url);
    } else {
      /*
       * Wrapped in a paragraph, so a link put into a line goes in as that
       * line's own inline content (insertHtmlAtCursorInEditable unwraps a
       * single paragraph). A bare <a> was taken for a block: it split the
       * line, and "See " plus the link saved as two paragraphs. Into the
       * empty editor the paragraph goes in whole.
       */
      insertHtmlAtCursorInEditable(
        `<p><a href="${escapeHtmlText(url)}">${escapeHtmlText(displayText)}</a></p>`,
      );
      refreshSelectionState();
    }
  };

  const handleRemoveLink: (explicitLink?: HTMLAnchorElement | null) => void = (
    explicitLink?: HTMLAnchorElement | null,
  ): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    const target: HTMLAnchorElement | null =
      explicitLink || linkPopoverState?.existingLink || activeLink;
    setLinkPopoverState(null);
    setActiveLink(null);
    if (!editable || !target || !editable.contains(target)) {
      return;
    }
    editable.focus();
    const changed: boolean = editEditableByHand((): boolean => {
      return unwrapElementInEditable(editable, target);
    });
    if (changed) {
      syncFromEditable();
    }
    refreshSelectionState();
  };

  /*
   * The Code Block button. As in the markdown source, the new block's
   * placeholder is selected, so what is typed next replaces it inside the
   * block. Left to themselves, browsers put the caret at the end of the
   * placeholder (Chromium, Safari) or on the line below the block (Firefox).
   * The empty line after the block (a <br> keeps it a line a caret can sit
   * on) is where writing carries on below it.
   */
  const insertWysiwygCodeBlock: () => void = (): void => {
    const editable: HTMLDivElement | null = editableRef.current;
    if (!editable) {
      return;
    }
    const existing: Set<Element> = new Set<Element>(
      Array.from(editable.querySelectorAll("pre")),
    );
    insertHtmlAtCursorInEditable(
      "<pre><code>code block</code></pre><p><br></p>",
    );
    const added: Array<Element> = Array.from(
      editable.querySelectorAll("pre"),
    ).filter((pre: Element): boolean => {
      return !existing.has(pre);
    });
    const block: Element | undefined = added[added.length - 1];
    const selection: Selection | null = window.getSelection();
    if (!block || !selection) {
      return;
    }
    const placeholder: Range = document.createRange();
    placeholder.selectNodeContents(block.querySelector("code") || block);
    selection.removeAllRanges();
    selection.addRange(placeholder);
  };

  const insertWysiwygTable: () => void = (): void => {
    const html: string =
      "<table><thead><tr><th>Header 1</th><th>Header 2</th><th>Header 3</th></tr></thead>" +
      "<tbody>" +
      "<tr><td>Cell 1</td><td>Cell 2</td><td>Cell 3</td></tr>" +
      "<tr><td>Cell 4</td><td>Cell 5</td><td>Cell 6</td></tr>" +
      "</tbody></table><p><br></p>";
    insertHtmlAtCursorInEditable(html);
  };

  const formatActions: {
    bold: () => void;
    italic: () => void;
    underline: () => void;
    strikethrough: () => void;
    heading1: () => void;
    heading2: () => void;
    heading3: () => void;
    unorderedList: () => void;
    orderedList: () => void;
    taskList: () => void;
    indent: () => void;
    outdent: () => void;
    link: () => void;
    image: () => void;
    video: () => void;
    code: () => void;
    codeBlock: () => void;
    quote: () => void;
    horizontalRule: () => void;
    table: () => void;
  } = {
    bold: () => {
      if (mode === "wysiwyg") {
        return execEditable("bold");
      }
      return insertText("**", "**", "bold text");
    },
    italic: () => {
      if (mode === "wysiwyg") {
        return execEditable("italic");
      }
      return insertText("*", "*", "italic text");
    },
    underline: () => {
      if (mode === "wysiwyg") {
        return execEditable("underline");
      }
      return insertText("<u>", "</u>", "underlined text");
    },
    strikethrough: () => {
      if (mode === "wysiwyg") {
        return execEditable("strikeThrough");
      }
      return insertText("~~", "~~", "strikethrough text");
    },
    heading1: () => {
      if (mode === "wysiwyg") {
        return toggleWysiwygBlock("h1");
      }
      return insertAtLineStart("# ");
    },
    heading2: () => {
      if (mode === "wysiwyg") {
        return toggleWysiwygBlock("h2");
      }
      return insertAtLineStart("## ");
    },
    heading3: () => {
      if (mode === "wysiwyg") {
        return toggleWysiwygBlock("h3");
      }
      return insertAtLineStart("### ");
    },
    unorderedList: () => {
      if (mode === "wysiwyg") {
        return makeListInEditable("insertUnorderedList");
      }
      return toggleListInTextarea("bullet");
    },
    orderedList: () => {
      if (mode === "wysiwyg") {
        return makeListInEditable("insertOrderedList");
      }
      return toggleListInTextarea("ordered");
    },
    taskList: () => {
      if (mode === "wysiwyg") {
        return insertWysiwygTaskList();
      }
      return toggleListInTextarea("task");
    },
    indent: () => {
      if (mode === "wysiwyg") {
        editableRef.current?.focus();
        shiftListItemsInEditable(false);
        return;
      }
      editTextarea(indentMarkdownLines);
    },
    outdent: () => {
      if (mode === "wysiwyg") {
        editableRef.current?.focus();
        shiftListItemsInEditable(true);
        return;
      }
      editTextarea(outdentMarkdownLines);
    },
    link: () => {
      if (mode === "wysiwyg") {
        return openWysiwygLinkPopover();
      }
      return insertText("[", "](url)", "link text");
    },
    image: () => {
      return handleImageButtonClick();
    },
    video: () => {
      return handleVideoButtonClick();
    },
    code: () => {
      if (mode === "wysiwyg") {
        return wrapSelectionInEditable("code", "code");
      }
      return insertText("`", "`", "code");
    },
    codeBlock: () => {
      if (mode === "wysiwyg") {
        return insertWysiwygCodeBlock();
      }
      return insertText("```\n", "\n```", "code block");
    },
    quote: () => {
      if (mode === "wysiwyg") {
        return toggleWysiwygBlock("blockquote");
      }
      return insertAtLineStart("> ");
    },
    horizontalRule: () => {
      if (mode === "wysiwyg") {
        return execEditable("insertHorizontalRule");
      }
      return insertText("\n---\n", "", "");
    },
    table: () => {
      if (mode === "wysiwyg") {
        return insertWysiwygTable();
      }
      return insertText(
        "\n| Header 1 | Header 2 | Header 3 |\n|----------|----------|----------|\n| Cell 1   | Cell 2   | Cell 3   |\n| Cell 4   | Cell 5   | Cell 6   |\n",
        "",
        "",
      );
    },
  };

  /*
   * The formatting buttons, in toolbar order. Those that do not fit on the
   * toolbar's one line are items of its More formatting menu instead (see
   * MarkdownToolbarLayout): same order, same words.
   */
  const isVisualMode: boolean = mode === "wysiwyg";
  const toolbarActions: Array<ToolbarAction> = [
    {
      // Bold text, not the status page's Bold theme (MeaningKeys).
      label: "Bold (text formatting)",
      shortcut: KeyboardKeyUtil.getDisplayLabel([KeyboardKey.Mod, "B"]),
      group: "text",
      icon: IconProp.Bold,
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.bold,
      onClick: formatActions.bold,
    },
    {
      label: "Italic",
      shortcut: KeyboardKeyUtil.getDisplayLabel([KeyboardKey.Mod, "I"]),
      group: "text",
      icon: IconProp.Italic,
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.italic,
      onClick: formatActions.italic,
    },
    {
      label: "Underline",
      group: "text",
      icon: IconProp.Underline,
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.underline,
      onClick: formatActions.underline,
    },
    {
      label: "Strikethrough",
      group: "text",
      icon: IconProp.Strikethrough,
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.strikethrough,
      onClick: formatActions.strikethrough,
    },
    {
      label: "Heading 1",
      group: "headings",
      glyph: "H1",
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.heading1,
      onClick: formatActions.heading1,
    },
    {
      label: "Heading 2",
      group: "headings",
      glyph: "H2",
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.heading2,
      onClick: formatActions.heading2,
    },
    {
      label: "Heading 3",
      group: "headings",
      glyph: "H3",
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.heading3,
      onClick: formatActions.heading3,
    },
    {
      label: "Bullet List",
      group: "lists",
      icon: IconProp.ListBullet,
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.unorderedList,
      onClick: formatActions.unorderedList,
    },
    {
      label: "Numbered List",
      group: "lists",
      icon: IconProp.List,
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.orderedList,
      onClick: formatActions.orderedList,
    },
    {
      label: "Task List",
      group: "lists",
      icon: IconProp.Check,
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.taskList,
      onClick: formatActions.taskList,
    },
    {
      label: "Indent",
      shortcut: KeyboardKeyUtil.getDisplayLabel([KeyboardKey.Tab]),
      group: "lists",
      icon: IconProp.Indent,
      onClick: formatActions.indent,
    },
    {
      label: "Outdent",
      shortcut: KeyboardKeyUtil.getDisplayLabel([
        KeyboardKey.Shift,
        KeyboardKey.Tab,
      ]),
      group: "lists",
      icon: IconProp.Outdent,
      onClick: formatActions.outdent,
    },
    {
      label: "Link",
      group: "insert",
      icon: IconProp.Link,
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.link,
      onClick: formatActions.link,
    },
    ...(allowImageUpload
      ? [
          {
            label: "Upload Image",
            group: "insert" as ToolbarGroup,
            icon: IconProp.Image,
            onClick: formatActions.image,
          },
        ]
      : []),
    ...(allowVideoUpload
      ? [
          {
            label: "Upload Video",
            group: "insert" as ToolbarGroup,
            icon: IconProp.Film,
            onClick: formatActions.video,
          },
        ]
      : []),
    {
      label: "Code",
      group: "insert",
      icon: IconProp.Code,
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.code,
      onClick: formatActions.code,
    },
    {
      label: "Table",
      group: "blocks",
      icon: IconProp.TableCells,
      onClick: formatActions.table,
    },
    {
      label: "Horizontal Rule",
      group: "blocks",
      icon: IconProp.Minus,
      onClick: formatActions.horizontalRule,
    },
    {
      label: "Quote",
      group: "blocks",
      glyph: '"',
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.quote,
      onClick: formatActions.quote,
    },
    {
      label: "Code Block",
      group: "blocks",
      glyph: "{}",
      isGlyphMonospace: true,
      isToggleable: isVisualMode,
      isActive: isVisualMode && activeFormats.codeBlock,
      onClick: formatActions.codeBlock,
    },
  ];

  const toolbarGroupSizes: Array<number> = TOOLBAR_GROUPS.map(
    (group: ToolbarGroup): number => {
      return toolbarActions.filter((action: ToolbarAction): boolean => {
        return action.group === group;
      }).length;
    },
  );
  const toolbarGroupSizesKey: string = toolbarGroupSizes.join(",");

  const tx: (value: string) => string = (value: string): string => {
    return translateString(value) || value;
  };

  const getToolbarActionTitle: (action: ToolbarAction) => string = (
    action: ToolbarAction,
  ): string => {
    return action.shortcut
      ? `${tx(action.label)} (${action.shortcut})`
      : tx(action.label);
  };

  const moreFormattingLabel: string = tx("More formatting");
  // In English: MoreMenuItem looks its own words up.
  const modeToggleAction: string =
    mode === "wysiwyg"
      ? translationKey("Switch to markdown source")
      : translationKey("Switch to visual editor");
  const modeToggleTitle: string = tx(modeToggleAction);
  /*
   * The files the last paste, drop or pick refused, in the reader's words:
   * worded as the editor is drawn, so it follows a change of language.
   */
  const imagesRefusedMessage: string = getImagesRefusedMessage(
    translator,
    imagesLeftOut.refused,
  );

  /*
   * How much of the toolbar is on its line (MarkdownToolbarLayout). Starts
   * with everything, as it is wherever nothing can be measured, and is
   * fitted before the first paint and again whenever the line, the switch
   * or Insert variable changes size: the dialog or the window resized, a
   * font arrived, the switch now reads Visual.
   */
  const toolbarLineRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const modeToggleRef: React.RefObject<HTMLButtonElement> =
    useRef<HTMLButtonElement>(null);
  const variableButtonRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  /*
   * The switch as last measured on the line, as each of its two words, for
   * the fitting to use while it is in the menu.
   */
  const modeToggleWidthsRef: React.MutableRefObject<{
    [key in EditorMode]?: number | undefined;
  }> = useRef({});
  /*
   * Insert variable as last measured with its words, for the fitting to use
   * while it shows its { } alone: whether its words fit again is judged by
   * their width, not by the square's.
   */
  const variableButtonFullWidthRef: React.MutableRefObject<number> =
    useRef<number>(0);
  const [toolbarLayout, setToolbarLayout] = useState<MarkdownToolbarLayout>(
    (): MarkdownToolbarLayout => {
      return getFullToolbarLayout(toolbarGroupSizes);
    },
  );
  const toolbarLayoutRef: React.MutableRefObject<MarkdownToolbarLayout> =
    useRef<MarkdownToolbarLayout>(toolbarLayout);
  toolbarLayoutRef.current = toolbarLayout;

  const fitToolbar: () => void = (): void => {
    const line: HTMLDivElement | null = toolbarLineRef.current;

    if (!line) {
      return;
    }

    const modeToggleWidths: { [key in EditorMode]?: number | undefined } =
      modeToggleWidthsRef.current;
    const current: MarkdownToolbarLayout = toolbarLayoutRef.current;

    const modeToggleWidth: number = modeToggleRef.current?.offsetWidth || 0;

    if (modeToggleWidth > 0) {
      modeToggleWidths[mode] = modeToggleWidth;
    }

    // Always on the line: measured as it is, with its words or without.
    const variableButtonWidth: number =
      variableButtonRef.current?.offsetWidth || 0;

    if (!current.isVariableButtonCompact && variableButtonWidth > 0) {
      variableButtonFullWidthRef.current = variableButtonWidth;
    }

    const next: MarkdownToolbarLayout = fitMarkdownToolbar({
      availableWidth: line.clientWidth,
      groupSizes: toolbarGroupSizes,
      modeToggleWidth:
        modeToggleWidths[mode] ||
        modeToggleWidths[mode === "wysiwyg" ? "markdown" : "wysiwyg"] ||
        ESTIMATED_MODE_TOGGLE_PX,
      variableButtonWidth: current.isVariableButtonCompact
        ? variableButtonFullWidthRef.current || variableButtonWidth
        : variableButtonWidth,
    });

    if (!isSameToolbarLayout(current, next)) {
      toolbarLayoutRef.current = next;
      setToolbarLayout(next);
    }
  };

  const fitToolbarRef: React.MutableRefObject<() => void> =
    useRef<() => void>(fitToolbar);
  fitToolbarRef.current = fitToolbar;

  /*
   * Before paint, so the toolbar is never drawn with buttons that do not
   * fit; again after each change of layout, to measure what it put on the
   * line.
   */
  useLayoutEffect(() => {
    fitToolbarRef.current();
  }, [
    mode,
    canPickVariables,
    toolbarGroupSizesKey,
    modeToggleTitle,
    toolbarLayout,
  ]);

  useEffect(() => {
    const line: HTMLDivElement | null = toolbarLineRef.current;

    if (!line || typeof ResizeObserver === "undefined") {
      return undefined;
    }

    /*
     * A frame later, not inside the observer's callback: fitting changes
     * what is on the line, and a size change made inside the callback is
     * reported as a ResizeObserver loop error.
     */
    let frame: number | null = null;
    // Apart from the frame's id, which a frame run at once comes back after.
    let isFitScheduled: boolean = false;

    const observer: ResizeObserver = new ResizeObserver((): void => {
      if (isFitScheduled) {
        return;
      }

      isFitScheduled = true;
      frame = window.requestAnimationFrame((): void => {
        isFitScheduled = false;
        frame = null;
        fitToolbarRef.current();
      });
    });

    observer.observe(line);

    if (modeToggleRef.current) {
      observer.observe(modeToggleRef.current);
    }

    if (variableButtonRef.current) {
      observer.observe(variableButtonRef.current);
    }

    return () => {
      observer.disconnect();

      if (frame !== null) {
        window.cancelAnimationFrame(frame);
      }
    };
  }, [canPickVariables, toolbarLayout.isModeToggleInBar]);

  const visibleToolbarActions: Array<ToolbarAction> = toolbarActions.slice(
    0,
    toolbarLayout.visibleButtonCount,
  );
  const menuToolbarActions: Array<ToolbarAction> = toolbarActions.slice(
    toolbarLayout.visibleButtonCount,
  );

  /*
   * A pick from the More formatting menu: back into the editor first, to
   * where its cursor was - the menu took the focus - then the action, as a
   * click on its button would do it.
   */
  const runFromMoreMenu: (onClick: () => void) => void = (
    onClick: () => void,
  ): void => {
    focusEditor();
    onClick();
  };

  const toggleMode: () => void = (): void => {
    setMode((current: EditorMode): EditorMode => {
      return current === "wysiwyg" ? "markdown" : "wysiwyg";
    });
  };

  const moreMenuItems: Array<ReactElement> = [];

  menuToolbarActions.forEach((action: ToolbarAction, index: number) => {
    const previous: ToolbarAction | undefined = menuToolbarActions[index - 1];

    if (previous && previous.group !== action.group) {
      moreMenuItems.push(
        <div
          key={`separator-${action.label}`}
          role="separator"
          className="mx-3 my-1 border-t border-gray-100"
        />,
      );
    }

    moreMenuItems.push(
      <MoreMenuItem
        key={action.label}
        text={action.label}
        icon={action.icon}
        iconElement={
          action.icon ? undefined : (
            <span
              className={`${
                action.isGlyphMonospace ? "font-mono " : ""
              }text-xs font-bold leading-none`}
            >
              {action.glyph}
            </span>
          )
        }
        rightElement={
          action.shortcut ? (
            <span className="ml-3 text-xs font-normal text-gray-500">
              {action.shortcut}
            </span>
          ) : undefined
        }
        onClick={() => {
          runFromMoreMenu(action.onClick);
        }}
      />,
    );
  });

  if (!toolbarLayout.isModeToggleInBar) {
    if (moreMenuItems.length > 0) {
      moreMenuItems.push(
        <div
          key="separator-mode"
          role="separator"
          className="mx-3 my-1 border-t border-gray-100"
        />,
      );
    }

    moreMenuItems.push(
      <MoreMenuItem
        key="mode"
        text={modeToggleAction}
        icon={mode === "wysiwyg" ? IconProp.Code : IconProp.Eye}
        onClick={toggleMode}
      />,
    );
  }

  let className: string = "";
  /*
   * Room at the end for the error's icon: pr-10 in place of pr-3, which
   * Tailwind's stylesheet puts after pr-10 when both are written - a note
   * ran under the icon, at the left of a Persian page.
   */
  if (!props.className) {
    className = `block w-full rounded-md border border-gray-300 bg-white py-2 pl-3 font-mono ${
      props.error ? "pr-10" : "pr-3"
    } text-sm leading-relaxed placeholder-gray-500 focus:border-indigo-500 focus:text-gray-900 focus:placeholder-gray-400 focus:outline-none focus:ring-1 focus:ring-indigo-500 resize-y`;
  } else {
    className = props.error ? `${props.className} pr-10` : props.className;
  }

  if (props.error) {
    className +=
      " border-red-300 text-red-900 placeholder-red-300 focus:border-red-500 focus:outline-none focus:ring-red-500";
  }

  /*
   * What is written reads the way it is written: an English note left to
   * right on a Persian page. Empty, the editor follows the page, so the
   * placeholder starts where the page's words do.
   */
  const textDirection: ReadingDirection | undefined =
    getMarkdownReadingDirection(text);

  const wysiwygClassName: string = `oneuptime-wysiwyg block w-full min-h-32 rounded-md rounded-t-none border border-gray-300 bg-white py-2 pl-3 ${
    props.error ? "pr-10" : "pr-3"
  } text-sm leading-relaxed focus:border-indigo-500 focus:outline-none focus:ring-1 focus:ring-indigo-500 ${
    props.error
      ? "border-red-300 text-red-900 focus:border-red-500 focus:outline-none focus:ring-red-500"
      : ""
  } ${
    isDraggingOver
      ? "ring-2 ring-indigo-400 ring-offset-1 border-indigo-400"
      : ""
  }`;

  const handleEditableKeyDown: (
    e: React.KeyboardEvent<HTMLDivElement>,
  ) => void = (e: React.KeyboardEvent<HTMLDivElement>): void => {
    /*
     * While the list "{{" opened is showing, its keys are its own: the
     * arrows move through it, Enter and Tab pick, and Escape closes the list
     * - not the dialog the editor is in.
     */
    if (editableTrigger) {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        closeEditableTrigger();
        return;
      }
      if (variableMenuRef.current?.handleKeyDown(e)) {
        e.stopPropagation();
        return;
      }
    }
    if (linkPopoverState && e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      handleCloseLinkPopover();
      return;
    }
    if (activeLink && e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      setActiveLink(null);
      return;
    }
    /*
     * Escape while an image or video is selected clears the selection and leaves
     * the caret right after the media without closing a surrounding dialog.
     */
    if (selectedImage && e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      const media: HTMLElement = selectedImage;
      setSelectedImage(null);
      const selection: Selection | null = window.getSelection();
      if (selection && media.isConnected) {
        try {
          const after: Range = document.createRange();
          after.setStartAfter(media);
          after.collapse(true);
          selection.removeAllRanges();
          selection.addRange(after);
        } catch {
          // Keep current selection if positioning after the media fails.
        }
      }
      return;
    }
    if (
      selectedImage &&
      isResizableVideoElement(selectedImage) &&
      (e.key === "Delete" || e.key === "Backspace")
    ) {
      e.preventDefault();
      e.stopPropagation();
      handleRemoveImage(selectedImage);
      return;
    }
    /*
     * Ctrl+Z right after an edit the editor made itself -- a list move, an
     * insert made by hand -- takes that edit back, and Ctrl+Shift+Z makes
     * it again. Otherwise the key is the browser's, as always.
     */
    const historyStep: HistoryStep | null = historyStepOfKey(e);
    if (historyStep && stepEditableHistory(historyStep)) {
      e.preventDefault();
      return;
    }
    if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.nativeEvent.isComposing) {
      const modKey: string = e.key.toLowerCase();
      if (modKey === "b" && !e.shiftKey) {
        e.preventDefault();
        formatActions.bold();
        return;
      }
      if (modKey === "i" && !e.shiftKey) {
        e.preventDefault();
        formatActions.italic();
        return;
      }
      if (modKey === "u" && !e.shiftKey) {
        e.preventDefault();
        formatActions.underline();
        return;
      }
      if (modKey === "x" && e.shiftKey) {
        e.preventDefault();
        formatActions.strikethrough();
        return;
      }
      if (modKey === "e" && !e.shiftKey) {
        e.preventDefault();
        formatActions.code();
        return;
      }
      if (modKey === "k" && !e.shiftKey) {
        e.preventDefault();
        formatActions.link();
        return;
      }
    }
    /*
     * Tab indents a list item and Shift+Tab outdents it -- but the key is
     * only taken when that actually moved something. On a list's first
     * item, a top-level item, or outside a list, Tab keeps moving focus to
     * the next field (and Shift+Tab to the previous one), so the editor is
     * never a keyboard trap. The event is not stopped either: the note
     * composer handles its own keys where they bubble to.
     */
    if (isListIndentKey(e) && shiftListItemsInEditable(e.shiftKey)) {
      e.preventDefault();
      return;
    }
    /*
     * Live Markdown shortcuts and natural block exits (no modifiers, no IME
     * composition): Space after "#", "##", "-", "1.", "[]", ">", "---" or
     * "```" formats on the fly; Enter continues/exits task lists and exits
     * empty blockquotes; Backspace at offset 0 turns a heading or empty
     * quote/task back into a normal paragraph. All single-step undoable.
     */
    if (
      !e.ctrlKey &&
      !e.metaKey &&
      !e.altKey &&
      !e.shiftKey &&
      !e.nativeEvent.isComposing
    ) {
      if (e.key === " ") {
        const applied: boolean = editEditableByHand(
          (editable: HTMLDivElement): boolean => {
            return applyLiveMarkdownShortcut(editable, " ");
          },
        );
        if (applied) {
          e.preventDefault();
          syncFromEditable();
          refreshSelectionState();
          return;
        }
      } else if (e.key === "Enter") {
        const handled: boolean = editEditableByHand(
          (editable: HTMLDivElement): boolean => {
            return handleEditableEnterKey(editable);
          },
        );
        if (handled) {
          e.preventDefault();
          syncFromEditable();
          refreshSelectionState();
          return;
        }
      } else if (e.key === "Backspace") {
        const handled: boolean = editEditableByHand(
          (editable: HTMLDivElement): boolean => {
            return handleEditableBackspaceKey(editable);
          },
        );
        if (handled) {
          e.preventDefault();
          syncFromEditable();
          refreshSelectionState();
          return;
        }
      }
    }
  };

  const handleTextareaKeyDown: (
    e: React.KeyboardEvent<HTMLTextAreaElement>,
  ) => void = (e: React.KeyboardEvent<HTMLTextAreaElement>): void => {
    // The list "{{" opened takes its keys first, as in the visual editor.
    if (sourceTyping.handleKeyDown(e)) {
      e.stopPropagation();
      return;
    }
    if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.nativeEvent.isComposing) {
      const modKey: string = e.key.toLowerCase();
      if (modKey === "b" && !e.shiftKey) {
        e.preventDefault();
        formatActions.bold();
        return;
      }
      if (modKey === "i" && !e.shiftKey) {
        e.preventDefault();
        formatActions.italic();
        return;
      }
      if (modKey === "u" && !e.shiftKey) {
        e.preventDefault();
        formatActions.underline();
        return;
      }
      if (modKey === "x" && e.shiftKey) {
        e.preventDefault();
        formatActions.strikethrough();
        return;
      }
      if (modKey === "e" && !e.shiftKey) {
        e.preventDefault();
        formatActions.code();
        return;
      }
      if (modKey === "k" && !e.shiftKey) {
        e.preventDefault();
        formatActions.link();
        return;
      }
    }
    // The same Tab rule as the visual editor's, on the markdown lines.
    if (
      isListIndentKey(e) &&
      editTextarea(e.shiftKey ? outdentMarkdownLines : indentMarkdownLines)
    ) {
      e.preventDefault();
    }
  };

  return (
    <div className="relative" data-testid={props.dataTestId}>
      {/* Inline styles to keep WYSIWYG view visually formatted. */}
      <style>{`
        .oneuptime-wysiwyg { line-height: 1.65; }
        .oneuptime-wysiwyg > :first-child { margin-top: 0; }
        .oneuptime-wysiwyg > :last-child { margin-bottom: 0; }
        .oneuptime-wysiwyg h1 { font-size: 1.5rem; font-weight: 700; line-height: 1.3; letter-spacing: -0.015em; margin: 0.75rem 0 0.4rem; }
        .oneuptime-wysiwyg h2 { font-size: 1.25rem; font-weight: 700; line-height: 1.35; letter-spacing: -0.01em; margin: 0.75rem 0 0.35rem; }
        .oneuptime-wysiwyg h3 { font-size: 1.125rem; font-weight: 600; line-height: 1.4; margin: 0.6rem 0 0.3rem; }
        .oneuptime-wysiwyg p { margin: 0.5rem 0; }
        .oneuptime-wysiwyg ul, .oneuptime-wysiwyg ol { margin-block: 0.5rem; margin-inline: 1.5rem 0; }
        .oneuptime-wysiwyg li { margin: 0.2rem 0; }
        .oneuptime-wysiwyg ul { list-style-type: disc; }
        /* Nested bullets step through circle and square, as MarkdownViewer draws them. */
        .oneuptime-wysiwyg ul ul, .oneuptime-wysiwyg ol ul { list-style-type: circle; }
        .oneuptime-wysiwyg ul ul ul, .oneuptime-wysiwyg ul ol ul, .oneuptime-wysiwyg ol ul ul, .oneuptime-wysiwyg ol ol ul { list-style-type: square; }
        /* Persian counts in its own digits: Theme.css's html:lang(fa) rule (issue #7258). */
        .oneuptime-wysiwyg ol { list-style-type: decimal; }
        .oneuptime-wysiwyg ul.task-list, .oneuptime-wysiwyg ul.task-list li { list-style: none; margin-inline-start: 0; }
        .oneuptime-wysiwyg ul.task-list li { padding-inline-start: 0; }
        .oneuptime-wysiwyg ul.task-list input[type="checkbox"] { accent-color: var(--ou-link, #4f46e5); cursor: pointer; margin-inline-end: 0.35rem; vertical-align: middle; width: 0.95rem; height: 0.95rem; }
        .oneuptime-wysiwyg ul.task-list li.task-list-item:has(> input[type="checkbox"]:checked) { color: var(--ou-text-muted, #6b7280); text-decoration: line-through; }
        .oneuptime-wysiwyg blockquote { border-inline-start: 3px solid var(--ou-border-strong, #d1d5db); padding-inline-start: 0.875rem; color: var(--ou-text-secondary, #4b5563); margin: 0.625rem 0; }
        .oneuptime-wysiwyg pre { background: var(--ou-surface-tertiary, #f3f4f6); border: 1px solid var(--ou-border-default, #e5e7eb); border-radius: 0.5rem; padding: 0.75rem 1rem; overflow-x: auto; margin: 0.625rem 0; font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace; font-size: 0.85rem; line-height: 1.55; direction: ltr; text-align: left; }
        .oneuptime-wysiwyg code { background: var(--ou-surface-tertiary, #f3f4f6); border: 1px solid var(--ou-border-default, #e5e7eb); padding: 0.05rem 0.3rem; border-radius: 0.25rem; font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace; font-size: 0.85em; }
        .oneuptime-wysiwyg pre code { background: transparent; border: 0; padding: 0; }
        .oneuptime-wysiwyg a { color: var(--ou-link, #4f46e5); text-decoration: underline; text-underline-offset: 2px; }
        .oneuptime-wysiwyg hr { margin: 1.125rem 0; border: 0; border-top: 1px solid var(--ou-border-default, #e5e7eb); }
        .oneuptime-wysiwyg table { border-collapse: collapse; margin: 0.625rem 0; width: 100%; }
        .oneuptime-wysiwyg th, .oneuptime-wysiwyg td { border: 1px solid var(--ou-border-default, #e5e7eb); padding: 0.45rem 0.75rem; text-align: start; }
        .oneuptime-wysiwyg th { background: var(--ou-surface-secondary, #f9fafb); font-weight: 600; }
        .oneuptime-wysiwyg img { max-width: 100%; height: auto; border-radius: 0.5rem; }
        .oneuptime-wysiwyg img:not([src^="oneuptime-uploading-"]) { cursor: pointer; transition: outline-color 150ms ease; }
        .oneuptime-wysiwyg img:not([src^="oneuptime-uploading-"]):hover { outline: 2px solid rgba(99, 102, 241, 0.4); outline-offset: 2px; }
        .oneuptime-wysiwyg .oneuptime-wysiwyg-video { display: block; max-width: 100%; margin: 0.75rem 0; border-radius: 0.75rem; overflow: hidden; border: 1px solid var(--ou-border-default, #e5e7eb); background: var(--ou-surface-primary, #ffffff); box-shadow: 0 1px 2px rgba(15, 23, 42, 0.06); transition: outline-color 150ms ease, border-color 150ms ease; }
        .oneuptime-wysiwyg .oneuptime-wysiwyg-video:not([data-markdown-uploading="true"]):hover { outline: 2px solid rgba(99, 102, 241, 0.4); outline-offset: 2px; }
        .oneuptime-wysiwyg .oneuptime-wysiwyg-video video { display: block; width: 100%; max-height: 28rem; background: #000000; }
        .oneuptime-wysiwyg .oneuptime-wysiwyg-video-bar { display: flex; align-items: center; gap: 0.5rem; padding: 0.4rem 0.75rem; background: var(--ou-surface-secondary, #f9fafb); border-top: 1px solid var(--ou-border-default, #e5e7eb); color: var(--ou-text-secondary, #4b5563); font-size: 0.75rem; line-height: 1.25; cursor: pointer; user-select: none; }
        .oneuptime-wysiwyg .oneuptime-wysiwyg-video-bar:hover { background: var(--ou-surface-tertiary, #f3f4f6); color: var(--ou-text-primary, #111827); }
        .oneuptime-wysiwyg .oneuptime-wysiwyg-video-icon { display: inline-flex; align-items: center; justify-content: center; width: 1.25rem; height: 1.25rem; border-radius: 9999px; background: rgba(79, 70, 229, 0.12); color: var(--ou-link, #4f46e5); font-size: 0.625rem; flex-shrink: 0; }
        .oneuptime-wysiwyg .oneuptime-wysiwyg-video-label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 500; }
        .oneuptime-wysiwyg .oneuptime-wysiwyg-video-placeholder { display: flex; align-items: center; justify-content: center; gap: 0.625rem; padding: 2rem 1rem; background: var(--ou-surface-secondary, #f9fafb); color: var(--ou-text-secondary, #4b5563); font-size: 0.8125rem; font-weight: 500; }
        .oneuptime-wysiwyg .oneuptime-wysiwyg-video-spinner { width: 1rem; height: 1rem; border-radius: 9999px; border: 2px solid var(--ou-border-strong, #d1d5db); border-top-color: var(--ou-link, #4f46e5); animation: oneuptime-video-spin 0.8s linear infinite; flex-shrink: 0; }
        @keyframes oneuptime-video-spin { to { transform: rotate(360deg); } }
        @media (prefers-reduced-motion: reduce) { .oneuptime-wysiwyg .oneuptime-wysiwyg-video-spinner { animation: none; } }
        .oneuptime-wysiwyg:empty::before { content: attr(data-placeholder); color: var(--ou-text-subtle, #9ca3af); pointer-events: none; }
        ${MARKDOWN_EDITOR_BLOCKS_READ_THEIR_OWN_WAY_CSS}
      `}</style>

      {/*
       * Toolbar: one line at any width. The formatting buttons that do not
       * fit go, from the end, under More formatting (...); the switch and
       * Insert variable stay (see MarkdownToolbarLayout). Its own width never
       * pushes the form it is in wider - contain: inline-size - since how
       * much of it shows follows the width it is given.
       */}
      <div
        ref={toolbarContainerRef}
        data-testid="markdown-editor-toolbar"
        className="overflow-hidden p-2 bg-gray-50 border border-gray-300 rounded-t-md border-b-0"
        style={{ contain: "inline-size" }}
      >
        <div
          ref={toolbarLineRef}
          data-testid="markdown-editor-toolbar-line"
          className="flex items-center gap-1"
        >
          {visibleToolbarActions.map((action: ToolbarAction, index: number) => {
            const previous: ToolbarAction | undefined =
              visibleToolbarActions[index - 1];

            return (
              <React.Fragment key={action.label}>
                {previous && previous.group !== action.group ? (
                  <ToolbarDivider />
                ) : null}
                <ToolbarButton
                  action={action}
                  title={getToolbarActionTitle(action)}
                />
              </React.Fragment>
            );
          })}

          {toolbarLayout.hasMoreMenu ? (
            <MoreMenu
              isMenuPortaled={true}
              ariaLabel={moreFormattingLabel}
              isAriaLabelTranslated={true}
              elementToBeShownInsteadOfButton={
                <button
                  type="button"
                  title={moreFormattingLabel}
                  data-testid="markdown-editor-more-formatting"
                  className={TOOLBAR_BUTTON_CLASS}
                  onMouseDown={(event: React.MouseEvent<HTMLButtonElement>) => {
                    keepEditorFocus(event);
                    rememberEditableSelection();
                  }}
                  onClick={() => {
                    // A keyboard press has no mousedown: remember the cursor here too.
                    rememberEditableSelection();
                  }}
                >
                  <Icon
                    icon={IconProp.EllipsisHorizontal}
                    className="h-4 w-4"
                  />
                </button>
              }
            >
              {moreMenuItems}
            </MoreMenu>
          ) : null}

          {/* Mode Toggle: WYSIWYG <-> Markdown */}
          {toolbarLayout.isModeToggleInBar ? (
            <>
              <ToolbarDivider />
              <button
                ref={modeToggleRef}
                type="button"
                onMouseDown={keepEditorFocus}
                onClick={toggleMode}
                className={`shrink-0 whitespace-nowrap px-3 py-1 rounded-md text-sm font-medium transition-colors duration-200 ${
                  mode === "markdown"
                    ? "bg-indigo-100 text-indigo-700"
                    : "text-gray-600 hover:bg-gray-100 hover:text-gray-900"
                } focus:outline-none focus:ring-2 focus:ring-indigo-500 focus:ring-offset-2`}
                title={modeToggleTitle}
              >
                {tx(mode === "wysiwyg" ? "Markdown" : "Visual")}
              </button>
            </>
          ) : null}

          {/*
           * Template variables, at the far end of the toolbar: the list to
           * pick one from, which goes in where the cursor is.
           */}
          {canPickVariables ? (
            <div
              ref={variableButtonRef}
              className="ml-auto flex shrink-0 items-center"
            >
              <InsertTemplateVariableButton
                groups={templateVariables}
                dataTestId="markdown-editor-insert-variable"
                /*
                 * Its { } alone where even its words do not fit beside the
                 * menu's button (MarkdownToolbarLayout): a square like the
                 * formatting buttons, named by its words all the same.
                 */
                isCompact={toolbarLayout.isVariableButtonCompact}
                className="inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-md px-2.5 py-1 text-sm font-medium text-indigo-700 transition-colors duration-200 hover:bg-indigo-50 focus:outline-none focus:ring-2 focus:ring-indigo-500 focus:ring-offset-2"
                onPressStart={rememberEditableSelection}
                onPick={insertVariableAtCursor}
                onCloseFocus={focusEditor}
              />
            </div>
          ) : null}
        </div>
      </div>

      {/*
       * Editor Area. Its direction is the text's own, so the text, its
       * padding and the error icon at the end of its line all agree.
       */}
      <div ref={editorAreaRef} className="relative" dir={textDirection}>
        {allowImageUpload && (
          <input
            ref={fileInputRef}
            type="file"
            accept="image/*"
            multiple
            className="hidden"
            onChange={handleFileInputChange}
          />
        )}
        {allowVideoUpload && (
          <input
            ref={videoFileInputRef}
            type="file"
            accept={VIDEO_ACCEPT_ATTRIBUTE}
            multiple
            data-testid="markdown-editor-video-input"
            className="hidden"
            onChange={handleVideoFileInputChange}
          />
        )}
        {mode === "wysiwyg" ? (
          <>
            <div
              ref={editableRef}
              role="textbox"
              aria-multiline="true"
              aria-labelledby={props.ariaLabelledby}
              aria-invalid={props.error ? "true" : undefined}
              aria-describedby={joinAriaIds(
                props.ariaDescribedby,
                props.error ? errorId : undefined,
              )}
              aria-autocomplete={canPickVariables ? "list" : undefined}
              aria-controls={editableTrigger ? variableListboxId : undefined}
              aria-activedescendant={
                editableTrigger ? editableActiveOptionId : undefined
              }
              contentEditable
              suppressContentEditableWarning
              spellCheck={props.disableSpellCheck !== true}
              data-placeholder={visualPlaceholder}
              tabIndex={props.tabIndex}
              className={wysiwygClassName}
              onClick={handleEditableClick}
              onInput={handleEditableInput}
              onPaste={handleEditablePaste}
              onDragOver={handleDragOver}
              onDragEnter={handleDragOver}
              onDragLeave={handleDragLeave}
              onDrop={handleDrop}
              onKeyDown={handleEditableKeyDown}
              onKeyUp={(e: React.KeyboardEvent<HTMLDivElement>) => {
                if (canPickVariables && CARET_KEYS.includes(e.key)) {
                  updateEditableTrigger(false);
                  rememberEditableSelection();
                }
                refreshSelectionState();
              }}
              onMouseUp={() => {
                if (canPickVariables) {
                  updateEditableTrigger(false);
                  rememberEditableSelection();
                }
                refreshSelectionState();
              }}
              onFocus={() => {
                refreshSelectionState();
                if (props.onFocus) {
                  props.onFocus();
                }
              }}
              onBlur={() => {
                closeEditableTrigger();
                if (props.onBlur) {
                  props.onBlur();
                }
              }}
            />
            {selectedImage ? (
              <MarkdownImageResizer
                image={selectedImage}
                editableRef={editableRef}
                containerRef={editorAreaRef}
                toolbarRef={imageResizerToolbarRef}
                onCommitWidth={handleCommitImageWidth}
                onRemove={handleRemoveImage}
                onUndo={() => {
                  return stepEditableHistory("undo");
                }}
                onRedo={() => {
                  return stepEditableHistory("redo");
                }}
                onDeselect={() => {
                  setSelectedImage(null);
                }}
              />
            ) : null}
            {linkPopoverState ? (
              <MarkdownLinkPopover
                anchorRef={linkPopoverAnchorRef}
                ownerRef={editorAreaRef}
                initialUrl={linkPopoverState.initialUrl}
                initialText={linkPopoverState.initialText}
                isEditingExisting={Boolean(linkPopoverState.existingLink)}
                onApply={handleApplyLink}
                onRemove={
                  linkPopoverState.existingLink
                    ? () => {
                        handleRemoveLink(linkPopoverState.existingLink);
                      }
                    : undefined
                }
                onClose={handleCloseLinkPopover}
              />
            ) : null}
            {activeLink &&
            !linkPopoverState &&
            !selectedImage &&
            activeLink.isConnected ? (
              <MarkdownActiveLinkBar
                linkElement={activeLink}
                ownerRef={editorAreaRef}
                toolbarRef={activeLinkBarRef}
                onEdit={() => {
                  openWysiwygLinkPopover(activeLink);
                }}
                onRemove={() => {
                  handleRemoveLink(activeLink);
                }}
                onDismiss={() => {
                  setActiveLink(null);
                  editableRef.current?.focus();
                }}
              />
            ) : null}
            {isDraggingOver && (
              <div className="pointer-events-none absolute inset-0 flex items-center justify-center rounded-b-md border-2 border-dashed border-indigo-400 bg-indigo-50/70">
                <span className="inline-flex items-center gap-2 rounded-full bg-white px-3.5 py-1.5 text-sm font-medium text-indigo-700 shadow-sm">
                  <Icon icon={IconProp.CloudArrowUp} className="h-4 w-4" />
                  <span>
                    {allowImageUpload && allowVideoUpload
                      ? tx("Drop images or videos to upload")
                      : allowVideoUpload
                        ? tx("Drop video to upload")
                        : tx("Drop image to upload")}
                  </span>
                </span>
              </div>
            )}
            {props.error && (
              <div className="pointer-events-none absolute inset-y-0 right-0 flex items-center pr-3">
                <Icon
                  icon={IconProp.ErrorSolid}
                  className="h-5 w-5 text-red-500"
                />
              </div>
            )}
          </>
        ) : (
          <>
            <textarea
              ref={textareaRef}
              autoFocus={false}
              aria-labelledby={props.ariaLabelledby}
              aria-invalid={props.error ? "true" : undefined}
              aria-describedby={joinAriaIds(
                props.ariaDescribedby,
                props.error ? errorId : undefined,
              )}
              placeholder={sourcePlaceholder}
              className={`${className} rounded-t-none min-h-32 ${TYPED_TEXT_READS_ITS_OWN_WAY_CLASS_NAME} ${
                isDraggingOver
                  ? "ring-2 ring-indigo-400 ring-offset-1 border-indigo-400"
                  : ""
              }`}
              value={text}
              spellCheck={props.disableSpellCheck !== true}
              onChange={(e: React.ChangeEvent<HTMLTextAreaElement>) => {
                handleChange(e.target.value);
                sourceTyping.handleInput();
              }}
              onPaste={handleTextareaPaste}
              onDragOver={handleDragOver}
              onDragEnter={handleDragOver}
              onDragLeave={handleDragLeave}
              onDrop={handleDrop}
              onFocus={() => {
                sourceTyping.handleFocus();
                if (props.onFocus) {
                  props.onFocus();
                }
              }}
              onBlur={() => {
                sourceTyping.handleBlur();
                if (props.onBlur) {
                  props.onBlur();
                }
              }}
              onKeyUp={(e: React.KeyboardEvent<HTMLTextAreaElement>) => {
                if (CARET_KEYS.includes(e.key)) {
                  sourceTyping.handleCaretMove();
                }
              }}
              onMouseUp={() => {
                sourceTyping.handleCaretMove();
              }}
              onKeyDown={handleTextareaKeyDown}
              tabIndex={props.tabIndex}
              rows={10}
            />
            {isDraggingOver && (
              <div className="pointer-events-none absolute inset-0 flex items-center justify-center rounded-b-md border-2 border-dashed border-indigo-400 bg-indigo-50/70">
                <span className="inline-flex items-center gap-2 rounded-full bg-white px-3.5 py-1.5 text-sm font-medium text-indigo-700 shadow-sm">
                  <Icon icon={IconProp.CloudArrowUp} className="h-4 w-4" />
                  <span>
                    {allowImageUpload && allowVideoUpload
                      ? tx("Drop images or videos to upload")
                      : allowVideoUpload
                        ? tx("Drop video to upload")
                        : tx("Drop image to upload")}
                  </span>
                </span>
              </div>
            )}
            {props.error && (
              <div className="pointer-events-none absolute inset-y-0 right-0 flex items-center pr-3">
                <Icon
                  icon={IconProp.ErrorSolid}
                  className="h-5 w-5 text-red-500"
                />
              </div>
            )}
          </>
        )}
      </div>

      {/* Live upload progress for inline images and videos. */}
      {activeUploads.length > 0 ? (
        <div
          role="status"
          aria-live="polite"
          data-testid="markdown-editor-upload-progress"
          className="mt-2 space-y-2 rounded-lg border border-gray-200 bg-gray-50 px-3 py-2"
        >
          {activeUploads.map((upload: ActiveMediaUpload): ReactElement => {
            const label: string = translator.translateTemplate(
              IMAGE_UPLOADING_SENTENCE,
              { fileName: upload.fileName },
            );
            const percentLabel: string | null =
              upload.progress > 0
                ? formatReaderFigure(upload.progress, {
                    decimals: 0,
                    isPercent: true,
                    language: translator.language,
                  })
                : null;
            return (
              <div key={upload.id} className="space-y-1">
                <div className="flex items-center justify-between gap-2 text-xs">
                  <span className="flex min-w-0 items-center gap-1.5 font-medium text-gray-700">
                    <Icon
                      icon={
                        upload.kind === "video" ? IconProp.Film : IconProp.Image
                      }
                      className="h-3.5 w-3.5 shrink-0 text-indigo-600"
                    />
                    <span className="truncate">{label}</span>
                  </span>
                  {percentLabel ? (
                    <span className="shrink-0 font-medium tabular-nums text-gray-500">
                      {percentLabel}
                    </span>
                  ) : null}
                </div>
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-gray-200">
                  <div
                    className="h-full rounded-full bg-indigo-600 transition-all duration-150"
                    style={{ width: `${Math.max(8, upload.progress)}%` }}
                  />
                </div>
              </div>
            );
          })}
        </div>
      ) : null}

      {/*
       * What the last paste, drop or pick of images left out, and why, under
       * the editor as the file picker says it under its zone (#10974): the
       * files refused in the picker's own sentences, then each upload that
       * failed. Said at once to a screen reader, in the reader's language,
       * and never written into the text.
       */}
      {imagesRefusedMessage ? (
        <FieldError
          message={imagesRefusedMessage}
          dataTestId={MARKDOWN_EDITOR_IMAGES_REFUSED_TEST_ID}
        />
      ) : null}
      {imagesLeftOut.failed.map(
        (failure: FailedImageUpload, index: number): ReactElement => {
          return (
            <p
              key={`${index}-${failure.fileName}`}
              role="alert"
              data-testid={MARKDOWN_EDITOR_IMAGE_NOT_UPLOADED_TEST_ID}
              className={getFieldErrorClassName()}
            >
              <ErrorSentence
                template={IMAGE_NOT_UPLOADED_SENTENCE}
                values={{ fileName: failure.fileName }}
                error={failure.error}
              />
            </p>
          );
        },
      )}

      {/* Error Message */}
      {props.error && <FieldError id={errorId} message={props.error} />}

      {/*
       * The template variables, collapsed under the editor: each one, when
       * clicked, goes in where the cursor is.
       */}
      {showsVariablesList ? (
        <TemplateVariablesList
          groups={templateVariables}
          description={props.templateVariablesDescription}
          onInsert={canPickVariables ? insertVariableAtCursor : undefined}
          supportsTyping={canPickVariables}
          dataTestId="markdown-editor-template-variables"
        >
          {props.templateVariablesFooter}
        </TemplateVariablesList>
      ) : null}

      {/* The list "{{" opened, under the braces (portalled). */}
      {editableTrigger ? (
        <TemplateVariablePopup
          mode={TemplateVariablePopupMode.Inline}
          ariaLabel={
            translateString(TemplateVariablesCopy.listTitle) ||
            TemplateVariablesCopy.listTitle
          }
          dataTestId="template-variable-suggestions"
          positionKey={`${editableTrigger.trigger.start}-${editableTrigger.rect.left}-${editableTrigger.rect.top}`}
          getAnchorRect={(): DOMRect | null => {
            return editableTrigger.rect;
          }}
          isInsideAnchor={(target: Node): boolean => {
            return Boolean(editableRef.current?.contains(target));
          }}
          onClose={closeEditableTrigger}
        >
          <TemplateVariableMenu
            ref={variableMenuRef}
            groups={templateVariables}
            hasSearchBox={false}
            query={editableTrigger.trigger.query}
            listboxId={variableListboxId}
            onActiveOptionChange={setEditableActiveOptionId}
            onPick={pickEditableVariable}
          />
        </TemplateVariablePopup>
      ) : null}
      {sourceTyping.popup}

      {/* Help Text */}
      <TinyFormDocumentation title={helpTitle}>
        <>
          <div>
            {tx(
              "Type directly in the visual editor — use the toolbar to format.",
            )}
          </div>
          <div>
            <TranslatedSentence
              template="Switch to {{markdown}} to view or edit the raw source."
              slots={{ markdown: <strong>{tx("Markdown")}</strong> }}
            />
          </div>
          <div>
            <TranslatedSentence
              template="In a list, press {{indentKey}} to indent an item and {{outdentKey}} to outdent it, or use the Indent and Outdent buttons. Outside a list, {{tabKey}} moves to the next field."
              slots={{
                indentKey: (
                  <strong>
                    {KeyboardKeyUtil.getDisplayLabel([KeyboardKey.Tab])}
                  </strong>
                ),
                outdentKey: (
                  <strong>
                    {KeyboardKeyUtil.getDisplayLabel([
                      KeyboardKey.Shift,
                      KeyboardKey.Tab,
                    ])}
                  </strong>
                ),
              }}
              values={{
                tabKey: KeyboardKeyUtil.getDisplayLabel([KeyboardKey.Tab]),
              }}
            />
          </div>
          <div>
            <TranslatedSentence
              template="Pasting keeps lists, links and formatting from Word, Outlook, web pages and other notes. To paste plain text instead, press {{pasteKey}}."
              slots={{
                pasteKey: (
                  <strong>
                    {KeyboardKeyUtil.getDisplayLabel([
                      KeyboardKey.Mod,
                      KeyboardKey.Shift,
                      "V",
                    ])}
                  </strong>
                ),
              }}
            />
          </div>
          {allowMediaUpload && (
            <div>
              {allowImageUpload && allowVideoUpload
                ? tx(
                    "Tip: paste, drag & drop, or use the image and video buttons to upload media inline.",
                  )
                : allowVideoUpload
                  ? tx(
                      "Tip: paste, drag & drop, or click the video button to upload videos inline.",
                    )
                  : tx(
                      "Tip: paste, drag & drop, or click the image button to upload screenshots inline.",
                    )}
            </div>
          )}
          <div>
            {tx(
              "Start a line with #, -, 1., [], or > followed by Space to format as you type.",
            )}
          </div>
          <div>
            {allowVideoUpload
              ? tx(
                  "Click any image or video in the visual editor to resize it.",
                )
              : tx("Click any image in the visual editor to resize it.")}
          </div>
        </>
      </TinyFormDocumentation>
    </div>
  );
};

export default MarkdownEditor;
