import "./CollaborativeEditor.css";
import DocumentSyncSession from "./DocumentSyncSession";
import {
  buildCollaborativeEditorExtensions,
  COMMENT_THREAD_ATTRIBUTE,
  MentionCandidate,
  SlashCommandItem,
} from "./CollaborativeEditorExtensions";
import { addImages, ImageUploadsOptions } from "./ImageUploads";
import { getLinkOpenedBy } from "./OpenLinks";
import SelectedImageSize from "./SelectedImageSize";
import SelectionMenu from "./SelectionMenu";
import SuggestionMenu from "./SuggestionMenu";
import SuggestionMenuStore from "./SuggestionMenuStore";
import {
  addPendingComment,
  getCommentThreadPositions,
  isPendingCommentThreadId,
} from "./CommentMarks";
import Icon from "../Icon/Icon";
import {
  MarkdownImagesLeftOut,
  nothingLeftOut,
} from "../Markdown.tsx/MarkdownImageUploads";
import MarkdownImagesLeftOutLines from "../Markdown.tsx/MarkdownImagesLeftOutLines";
import PeopleAvatar from "../PeoplePicker/PeopleAvatar";
import { PeoplePickerKind } from "../PeoplePicker/PeoplePickerTypes";
import IconProp from "../../../Types/Icon/IconProp";
import ObjectID from "../../../Types/ObjectID";
import useTranslator from "../../Utils/UseTranslator";
import { translationKey, Translator } from "../../Utils/TranslateTemplate";
import { Editor } from "@tiptap/core";
import { EditorContent, useEditor } from "@tiptap/react";
import React, {
  ChangeEvent,
  FunctionComponent,
  useState,
  MutableRefObject,
  ReactElement,
  RefObject,
  useEffect,
  useMemo,
  useRef,
} from "react";

/*
 * THE COLLABORATIVE EDITOR (#12072): TipTap on a document kept in step by a
 * DocumentSyncSession, so everyone writing it sees each other's words and
 * cursors as they are typed.
 *
 *   - Editable while the person may change it and the document has loaded;
 *     read-only, looking the same, otherwise.
 *   - No toolbar: a menu over the selected words (SelectionMenu) for bold,
 *     italic, strikethrough, code, a link and Comment; Markdown shortcuts as
 *     typed ("## ", "- ", "[] ", "> ", three backticks), "@" to mention
 *     someone, "/" for every block, and for a picture from the computer.
 *   - Pictures pasted, dropped or picked go in where they were put, for
 *     everyone, once they are uploaded (ImageUploads); a picture selected has
 *     size handles (SelectedImageSize).
 *   - A link opens in a new tab with Ctrl+click (Cmd+click on a Mac), a
 *     middle click or Alt+Enter (OpenLinks), or from the card under it once
 *     the caret is in it (SelectionMenu); read-only, with a click.
 *   - Comment, on the selected words, hands them to the page, which starts
 *     the thread and marks the words with it; a press on words a thread is
 *     on opens that thread. Only open threads are highlighted.
 *
 * Loaded on its own (LazyCollaborativeEditor): TipTap and Yjs are a few
 * hundred kilobytes no other page needs.
 */

export const MENTION_MENU_LABEL: string = translationKey("People to mention");
export const NO_PEOPLE_MATCH: string = translationKey("Nobody matches that.");
export const BLOCK_MENU_LABEL: string = translationKey("Blocks");
export const NO_BLOCKS_MATCH: string = translationKey("No block matches that.");
export const UPLOAD_IMAGE: string = translationKey("Upload Image");
export const UPLOAD_IMAGE_HELP: string = translationKey(
  "Pictures from your device.",
);
export const IMAGES_INPUT_TEST_ID: string = "collaborative-editor-images";

export interface CommentRequest {
  // The words selected, as they read.
  text: string;
  /*
   * The pending thread now marking them in the shared document, which the
   * page makes the saved comment's (CommentMarks): null when the person may
   * comment but not change the postmortem, and the comment quotes them only.
   */
  pendingThreadId: string | null;
}

/*
 * The editor's handlers read the props of the latest render when they run
 * (propsRef), not those of the render that made the editor: the editor
 * outlives renders. The rule cannot see a prop read through a ref.
 */
/* eslint-disable react/no-unused-prop-types */
export interface ComponentProps {
  session: DocumentSyncSession;
  isEditable: boolean;
  ariaLabel: string;
  placeholder: string;
  getMentionCandidates?:
    | ((query: string) => Promise<Array<MentionCandidate>>)
    | undefined;
  getSlashItems: () => Array<SlashCommandItem>;
  // The threads still open, highlighted on their words; the one open in the panel stands out.
  openThreadIds: Array<string>;
  activeThreadId: string | null;
  onComment?: ((request: CommentRequest) => void) | undefined;
  onThreadClicked?: ((threadId: string) => void) | undefined;
  // A press in the document away from every open thread's words: the page lets the open one go.
  onPressAwayFromThreads?: (() => void) | undefined;
  // The editor, for the page to insert into it and find its comments.
  onEditor?: ((editor: Editor | null) => void) | undefined;
  // Where each thread's words start, as the document changes.
  onCommentPositionsChange?:
    | ((positions: Map<string, number>) => void)
    | undefined;
  /*
   * An Escape pressed in the editor that nothing of the editor's own used -
   * no "/" or "@" list was open - for the page: true when the page used it
   * (PageEscape).
   */
  onEscape?: ((event: KeyboardEvent) => boolean) | undefined;
}
/* eslint-enable react/no-unused-prop-types */

// The rules that highlight the open threads' words.
export const getCommentHighlightCss: (data: {
  openThreadIds: Array<string>;
  activeThreadId: string | null;
}) => string = (data: {
  openThreadIds: Array<string>;
  activeThreadId: string | null;
}): string => {
  const ids: Array<string> = data.openThreadIds.filter(
    (id: string): boolean => {
      return ObjectID.isValidUUID(id) || isPendingCommentThreadId(id);
    },
  );

  if (ids.length === 0) {
    return "";
  }

  const selector: (id: string) => string = (id: string): string => {
    return `.collaborative-editor-content [${COMMENT_THREAD_ATTRIBUTE}="${id.toLowerCase()}"]`;
  };

  let css: string = `${ids.map(selector).join(",\n")} { background-color: rgba(250, 204, 21, 0.28); border-bottom: 2px solid rgba(234, 179, 8, 0.85); cursor: pointer; }`;

  if (data.activeThreadId && ids.includes(data.activeThreadId)) {
    css += `\n${selector(data.activeThreadId)} { background-color: rgba(250, 204, 21, 0.55); }`;
  }

  return css;
};

/*
 * The open thread whose words were pressed: the innermost one, where several
 * threads hold the same words - past a resolved one held inside an open one,
 * which is not highlighted and so cannot have been what was meant. Null when
 * no open thread holds them.
 */
export const getOpenThreadAt: (
  target: EventTarget | null,
  openThreadIds: Array<string>,
) => string | null = (
  target: EventTarget | null,
  openThreadIds: Array<string>,
): string | null => {
  let element: Element | null =
    target instanceof Element
      ? target.closest(`[${COMMENT_THREAD_ATTRIBUTE}]`)
      : null;

  while (element) {
    const threadId: string | null = element.getAttribute(
      COMMENT_THREAD_ATTRIBUTE,
    );

    if (threadId && openThreadIds.includes(threadId)) {
      return threadId;
    }

    element =
      element.parentElement?.closest(`[${COMMENT_THREAD_ATTRIBUTE}]`) || null;
  }

  return null;
};

const CollaborativeEditor: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const mentionStore: SuggestionMenuStore<MentionCandidate> = useMemo(() => {
    return new SuggestionMenuStore<MentionCandidate>();
  }, []);
  const slashStore: SuggestionMenuStore<SlashCommandItem> = useMemo(() => {
    return new SuggestionMenuStore<SlashCommandItem>();
  }, []);

  // The extensions read the page's latest callbacks, not the first ones.
  const propsRef: MutableRefObject<ComponentProps> =
    useRef<ComponentProps>(props);
  propsRef.current = props;
  const translatorRef: MutableRefObject<Translator> =
    useRef<Translator>(translator);
  translatorRef.current = translator;

  const areaRef: RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);
  const imagesInputRef: RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  const [imagesLeftOut, setImagesLeftOut] =
    useState<MarkdownImagesLeftOut>(nothingLeftOut);
  const imageUploads: ImageUploadsOptions = useMemo(() => {
    return {
      getTranslator: (): Translator => {
        return translatorRef.current;
      },
      changeLeftOut: setImagesLeftOut,
    };
  }, []);

  const editor: Editor | null = useEditor(
    {
      extensions: buildCollaborativeEditorExtensions({
        document: props.session.document,
        awareness: props.session.awareness,
        /*
         * The session's own person, whole. The editor writes its user over
         * theirs in the awareness as it is made, while the page is drawn:
         * anything else there loses who the reader is, and changes the page
         * in the middle of its drawing (#22165).
         */
        user: props.session.person,
        placeholder:
          translator.translateText(props.placeholder) || props.placeholder,
        mentionStore: mentionStore,
        getMentionCandidates: (
          query: string,
        ): Promise<Array<MentionCandidate>> => {
          const candidates:
            | ((query: string) => Promise<Array<MentionCandidate>>)
            | undefined = propsRef.current.getMentionCandidates;

          return candidates ? candidates(query) : Promise.resolve([]);
        },
        slashStore: slashStore,
        getSlashItems: (): Array<SlashCommandItem> => {
          const items: Array<SlashCommandItem> = [
            ...propsRef.current.getSlashItems(),
            {
              id: "image",
              title: UPLOAD_IMAGE,
              description: UPLOAD_IMAGE_HELP,
              icon: IconProp.Image,
              keywords: ["picture", "photo", "screenshot"],
              run: (): void => {
                imagesInputRef.current?.click();
              },
            },
          ];

          // Each is found by the title the menu shows, in any language.
          return items.map((item: SlashCommandItem): SlashCommandItem => {
            const shown: string | undefined =
              translatorRef.current.translateText(item.title);

            return {
              ...item,
              keywords: shown ? [...item.keywords, shown] : item.keywords,
            };
          });
        },
        imageUploads: imageUploads,
        onEscape: (event: KeyboardEvent): boolean => {
          const onEscape: ((event: KeyboardEvent) => boolean) | undefined =
            propsRef.current.onEscape;

          return onEscape ? onEscape(event) : false;
        },
      }),
      editable: props.isEditable,
      editorProps: {
        attributes: {
          class: "collaborative-editor-content",
          role: "textbox",
          "aria-multiline": "true",
          "aria-label":
            translator.translateText(props.ariaLabel) || props.ariaLabel,
          "data-testid": "collaborative-editor-content",
        },
      },
    },
    [props.session],
  );

  useEffect(() => {
    if (editor && editor.isEditable !== props.isEditable) {
      editor.setEditable(props.isEditable);
    }
  }, [editor, props.isEditable]);

  useEffect(() => {
    propsRef.current.onEditor?.(editor);

    return (): void => {
      propsRef.current.onEditor?.(null);
    };
  }, [editor]);

  const requestComment: () => void = (): void => {
    if (!editor || editor.state.selection.empty) {
      return;
    }

    const { from, to } = editor.state.selection;
    const text: string = editor.state.doc.textBetween(from, to, " ").trim();

    if (!text) {
      return;
    }

    propsRef.current.onComment?.({
      text: text,
      pendingThreadId: editor.isEditable
        ? addPendingComment(editor, { from: from, to: to })
        : null,
    });
  };

  // Where each thread's words are, read again as the document changes.
  useEffect(() => {
    if (!editor) {
      return;
    }

    const report: () => void = (): void => {
      propsRef.current.onCommentPositionsChange?.(
        getCommentThreadPositions(editor.state.doc),
      );
    };

    report();
    editor.on("update", report);

    return (): void => {
      editor.off("update", report);
    };
  }, [editor]);

  /*
   * A press on words a thread is on opens it, a press anywhere else in the
   * document lets the open one go, and Mod-Alt-M comments on the selected
   * words, as in other editors. Heard on the document itself, which handles
   * its own keys and presses. A press that opens a link does only that.
   */
  useEffect(() => {
    const element: HTMLElement | null = editor ? editor.view.dom : null;

    if (!element) {
      return;
    }

    const onClick: (event: MouseEvent) => void = (event: MouseEvent): void => {
      if (editor && getLinkOpenedBy(editor.view, event)) {
        return;
      }

      const threadId: string | null = getOpenThreadAt(
        event.target,
        propsRef.current.openThreadIds,
      );

      if (threadId) {
        propsRef.current.onThreadClicked?.(threadId);
      } else {
        propsRef.current.onPressAwayFromThreads?.();
      }
    };

    const onKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (
        propsRef.current.onComment &&
        (event.metaKey || event.ctrlKey) &&
        event.altKey &&
        event.key.toLowerCase() === "m"
      ) {
        event.preventDefault();
        requestComment();
      }
    };

    element.addEventListener("click", onClick);
    element.addEventListener("keydown", onKeyDown);

    return (): void => {
      element.removeEventListener("click", onClick);
      element.removeEventListener("keydown", onKeyDown);
    };
  }, [editor]);

  // The link's address being edited, in the menu over the selected words.
  const [isLinkOpen, setIsLinkOpen] = useState<boolean>(false);

  // Mod-K edits the link of the words selected, as in other editors.
  useEffect(() => {
    const element: HTMLElement | null = editor ? editor.view.dom : null;

    if (!element || !editor) {
      return;
    }

    const onKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (
        editor.isEditable &&
        (event.metaKey || event.ctrlKey) &&
        !event.altKey &&
        !event.shiftKey &&
        event.key.toLowerCase() === "k" &&
        (!editor.state.selection.empty || editor.isActive("link"))
      ) {
        event.preventDefault();
        setIsLinkOpen(true);
      }
    };

    element.addEventListener("keydown", onKeyDown);

    return (): void => {
      element.removeEventListener("keydown", onKeyDown);
    };
  }, [editor]);

  const highlightCss: string = getCommentHighlightCss({
    openThreadIds: props.openThreadIds,
    activeThreadId: props.activeThreadId,
  });

  return (
    <div className="collaborative-editor" data-testid="collaborative-editor">
      {highlightCss ? <style>{highlightCss}</style> : <></>}
      <div ref={areaRef} className="relative">
        <EditorContent editor={editor} />
        {editor && props.isEditable ? (
          <SelectedImageSize editor={editor} areaRef={areaRef} />
        ) : (
          <></>
        )}
      </div>
      <input
        ref={imagesInputRef}
        type="file"
        accept="image/*"
        multiple={true}
        className="hidden"
        tabIndex={-1}
        aria-hidden="true"
        data-testid={IMAGES_INPUT_TEST_ID}
        onChange={(event: ChangeEvent<HTMLInputElement>): void => {
          const files: Array<File> = Array.from(event.target.files || []);
          // The same file picked again is a pick too.
          event.target.value = "";

          if (editor && files.length > 0) {
            void addImages(editor, files, imageUploads);
          }
        }}
      />
      <MarkdownImagesLeftOutLines leftOut={imagesLeftOut} />
      {editor ? (
        <SelectionMenu
          editor={editor}
          isEditable={props.isEditable}
          onComment={props.onComment ? requestComment : undefined}
          isLinkOpen={isLinkOpen}
          onLinkOpenChange={setIsLinkOpen}
        />
      ) : (
        <></>
      )}
      <SuggestionMenu<MentionCandidate>
        store={mentionStore}
        label={MENTION_MENU_LABEL}
        emptyMessage={NO_PEOPLE_MATCH}
        getKey={(item: MentionCandidate): string => {
          return item.id;
        }}
        renderItem={(item: MentionCandidate): ReactElement => {
          return (
            <>
              <PeopleAvatar
                item={{
                  kind: PeoplePickerKind.User,
                  name: item.label,
                  userId: item.id,
                }}
                size="xs"
              />
              <span className="min-w-0">
                <span className="block truncate font-medium text-gray-900">
                  {item.label}
                </span>
                {item.detail ? (
                  <span className="block truncate text-xs text-gray-500">
                    {item.detail}
                  </span>
                ) : (
                  <></>
                )}
              </span>
            </>
          );
        }}
        dataTestId="collaborative-editor-mention-menu"
      />
      <SuggestionMenu<SlashCommandItem>
        store={slashStore}
        label={BLOCK_MENU_LABEL}
        emptyMessage={NO_BLOCKS_MATCH}
        getKey={(item: SlashCommandItem): string => {
          return item.id;
        }}
        renderItem={(item: SlashCommandItem): ReactElement => {
          return (
            <>
              <span
                aria-hidden="true"
                className="flex h-8 w-8 shrink-0 items-center justify-center rounded-md border border-gray-200 bg-white text-gray-600"
              >
                <Icon icon={item.icon} className="h-4 w-4" />
              </span>
              <span className="min-w-0">
                <span className="block truncate font-medium text-gray-900">
                  {translator.translateText(item.title)}
                </span>
                <span className="block truncate text-xs text-gray-500">
                  {translator.translateText(item.description)}
                </span>
              </span>
            </>
          );
        }}
        dataTestId="collaborative-editor-block-menu"
      />
    </div>
  );
};

export default CollaborativeEditor;
