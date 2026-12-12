import { CaretBelowPageHeader } from "./CaretBelowPageHeader";
import { isCaretInSight } from "./InSight";
import { KeepCaretInPlace } from "./KeepCaretInPlace";
import { OpenLinks } from "./OpenLinks";
import SuggestionMenuStore, {
  SuggestionCaretRect,
  SuggestionMenuState,
} from "./SuggestionMenuStore";
import { COLLABORATIVE_DOCUMENT_FIELD } from "../../../Utils/CollaborativeDocument/DocumentJson";
import { parseMarkdownImageSize } from "../../../Utils/Markdown/MarkdownImageSize";
import IconProp from "../../../Types/Icon/IconProp";
import {
  AnyExtension,
  Editor,
  Extension,
  Mark,
  mergeAttributes,
  Range,
} from "@tiptap/core";
import Collaboration from "@tiptap/extension-collaboration";
import CollaborationCaret from "@tiptap/extension-collaboration-caret";
import Image from "@tiptap/extension-image";
import { TaskItem, TaskList } from "@tiptap/extension-list";
import Mention from "@tiptap/extension-mention";
import { TableKit } from "@tiptap/extension-table";
import { Placeholder } from "@tiptap/extensions";
import { Plugin, PluginKey } from "@tiptap/pm/state";
import StarterKit from "@tiptap/starter-kit";
import Suggestion, {
  exitSuggestion,
  SuggestionKeyDownProps,
  SuggestionOptions,
  SuggestionProps,
} from "@tiptap/suggestion";
import { Awareness } from "y-protocols/awareness";
import * as Y from "yjs";

/*
 * The editor and its content, as pages that use the editor name them: from
 * here, so a page needs no editor package of its own.
 */
export type {
  Editor as CollaborativeEditorInstance,
  JSONContent as CollaborativeEditorContent,
} from "@tiptap/core";

/*
 * THE COLLABORATIVE EDITOR'S DOCUMENT, AS TIPTAP BUILDS IT (#12072).
 *
 * The nodes and marks here are the ones the server reads and writes in the
 * shared Yjs document (Utils/CollaborativeDocument: the same names, the same
 * attributes), so what one person writes, the server publishes as Markdown,
 * and every other editor shows, is one document:
 *
 *   - StarterKit's blocks and marks, with Collaboration's own undo (which
 *     undoes only this person's edits) in place of its history, and no
 *     trailing paragraph added by each editor on its own;
 *   - checklists, tables, inline images (a width kept in the address, as
 *     every OneUptime Markdown image keeps it);
 *   - links, followed from the postmortem in a tab of their own with
 *     Ctrl+click (Cmd+click on a Mac), a middle click or Alt+Enter
 *     (OpenLinks), or from the card under the link the caret is in;
 *   - a mention of a person ("@"), and the "/" menu of blocks;
 *   - a comment's highlight (CommentMark), which marks the words a thread
 *     was left on, moves with them, and is never published;
 *   - everyone else's cursor and selection, in their colour, with their name;
 *   - the writer's own line kept where it is on the screen while others
 *     write above it (KeepCaretInPlace), and brought into view below the
 *     page's sticky header, not under it (CaretBelowPageHeader).
 */

export interface MentionCandidate {
  // The person's user id.
  id: string;
  // Their name, as the mention reads.
  label: string;
  // What tells two people of one name apart: their email.
  detail?: string | undefined;
}

export interface SlashCommandItem {
  id: string;
  title: string;
  description: string;
  icon: IconProp;
  // Words that also find it, besides its title.
  keywords: Array<string>;
  run: (editor: Editor) => void;
}

export interface CollaborativeEditorUser {
  name: string;
  color: string;
}

// The comment highlight's attribute on the page: the thread it belongs to.
export const COMMENT_THREAD_ATTRIBUTE: string = "data-comment-thread";

// A mention as the page draws it.
export const MENTION_CLASS_NAME: string = "collaborative-editor-mention";

/*
 * Words a comment thread was left on. Several threads may hold the same
 * words (excludes nothing); text typed at either end is not in it
 * (inclusive false). The page highlights the threads still open.
 */
export const CommentMark: Mark = Mark.create({
  name: "comment",
  excludes: "",
  inclusive: false,

  addAttributes() {
    return {
      threadId: {
        default: null,
        parseHTML: (element: HTMLElement): string | null => {
          return element.getAttribute(COMMENT_THREAD_ATTRIBUTE);
        },
        renderHTML: (attributes: Record<string, unknown>) => {
          return attributes["threadId"]
            ? { [COMMENT_THREAD_ATTRIBUTE]: String(attributes["threadId"]) }
            : {};
        },
      },
    };
  },

  parseHTML() {
    return [{ tag: `span[${COMMENT_THREAD_ATTRIBUTE}]` }];
  },

  renderHTML({ HTMLAttributes }: { HTMLAttributes: Record<string, unknown> }) {
    return [
      "span",
      mergeAttributes(HTMLAttributes, {
        class: "collaborative-editor-comment",
      }),
      0,
    ];
  },
});

// An image as OneUptime's Markdown keeps it: its width in its address.
export const SizedImage: AnyExtension = Image.extend({
  renderHTML({ HTMLAttributes }: { HTMLAttributes: Record<string, unknown> }) {
    const src: string = String(HTMLAttributes["src"] || "");
    const size: { url: string; width: number | null } =
      parseMarkdownImageSize(src);

    return [
      "img",
      mergeAttributes(HTMLAttributes, {
        src: size.url,
        ...(size.width ? { width: String(size.width) } : {}),
        loading: "lazy",
      }),
    ];
  },
}).configure({ inline: true, allowBase64: false });

// Where the caret is, for the menu that opens at it.
const caretOf: (props: SuggestionProps) => SuggestionCaretRect | null = (
  props: SuggestionProps,
): SuggestionCaretRect | null => {
  const rect: DOMRect | null | undefined = props.clientRect?.();

  if (!rect) {
    return null;
  }

  return { left: rect.left, top: rect.top, height: rect.height };
};

// The keys of the "/" and "@" menus, by which the page puts either away.
export const SLASH_COMMANDS_PLUGIN_KEY: PluginKey = new PluginKey(
  "slashCommands",
);
export const MENTION_PLUGIN_KEY: PluginKey = new PluginKey("mention");

/*
 * What TipTap's Suggestion tells as a menu opens, changes and closes, kept
 * in a store the React menu draws (SuggestionMenu): the items - and that
 * new ones are on their way, so the menu keeps those it shows (#13584) -
 * where the caret is now, read again as the page scrolls, the editor the
 * menu belongs to, and how to put the menu away as Escape does (#13598).
 *
 * A menu is drawn only while its "/" or "@" can be seen (#13602). An arrow
 * moving through one scrolled out of sight brings them back into view, as
 * typing does, so the pick it moves is seen as it moves.
 */
export const createSuggestionRenderer: <T>(
  store: SuggestionMenuStore<T>,
  pluginKey: PluginKey,
) => NonNullable<SuggestionOptions<T>["render"]> = <T>(
  store: SuggestionMenuStore<T>,
  pluginKey: PluginKey,
): NonNullable<SuggestionOptions<T>["render"]> => {
  return () => {
    const show: (props: SuggestionProps<T>) => void = (
      props: SuggestionProps<T>,
    ): void => {
      const editor: Editor = props.editor;

      store.show({
        items: props.items,
        query: props.query,
        isLoading: Boolean(props.loading),
        caret: caretOf(props as unknown as SuggestionProps),
        getCaret: (): SuggestionCaretRect | null => {
          return caretOf(props as unknown as SuggestionProps);
        },
        owner: editor.isDestroyed ? null : editor.view.dom,
        pick: (item: T): void => {
          props.command(item);
        },
        dismiss: (): void => {
          if (!editor.isDestroyed) {
            exitSuggestion(editor.view, pluginKey);
          }
        },
      });
    };

    return {
      onStart: show,
      onUpdate: show,
      onKeyDown: (props: SuggestionKeyDownProps): boolean => {
        const isAnswered: boolean = store.handleKey(props.event.key);
        const key: string = props.event.key;

        if (isAnswered && (key === "ArrowDown" || key === "ArrowUp")) {
          const shown: SuggestionMenuState<T> = store.getState();
          const caret: SuggestionCaretRect | null =
            shown.getCaret?.() || shown.caret;

          if (caret && shown.owner && !isCaretInSight(caret, shown.owner)) {
            props.view.dispatch(props.view.state.tr.scrollIntoView());
          }
        }

        return isAnswered;
      },
      onExit: (): void => {
        store.close();
      },
    };
  };
};

// The "/" items whose title or words start with what was typed after it.
export const filterSlashCommands: (
  items: Array<SlashCommandItem>,
  query: string,
) => Array<SlashCommandItem> = (
  items: Array<SlashCommandItem>,
  query: string,
): Array<SlashCommandItem> => {
  const wanted: string = query.trim().toLowerCase();

  if (!wanted) {
    return items;
  }

  return items.filter((item: SlashCommandItem): boolean => {
    return [item.title, ...item.keywords].some((word: string): boolean => {
      return word
        .toLowerCase()
        .split(/\s+/)
        .some((part: string): boolean => {
          return part.startsWith(wanted);
        });
    });
  });
};

interface SlashCommandsOptions {
  store: SuggestionMenuStore<SlashCommandItem> | null;
  getItems: () => Array<SlashCommandItem>;
}

// The "/" menu: a block chosen replaces the "/" and what was typed after it.
export const SlashCommands: Extension<SlashCommandsOptions> =
  Extension.create<SlashCommandsOptions>({
    name: "slashCommands",

    addOptions() {
      return {
        store: null,
        getItems: (): Array<SlashCommandItem> => {
          return [];
        },
      };
    },

    addProseMirrorPlugins() {
      const options: SlashCommandsOptions = this.options;

      if (!options.store) {
        return [];
      }

      return [
        Suggestion<SlashCommandItem, SlashCommandItem>({
          editor: this.editor,
          char: "/",
          pluginKey: SLASH_COMMANDS_PLUGIN_KEY,
          allowSpaces: false,
          items: ({ query }: { query: string }): Array<SlashCommandItem> => {
            return filterSlashCommands(options.getItems(), query);
          },
          command: ({
            editor,
            range,
            props,
          }: {
            editor: Editor;
            range: Range;
            props: SlashCommandItem;
          }): void => {
            editor.chain().focus().deleteRange(range).run();
            props.run(editor);
          },
          render: createSuggestionRenderer<SlashCommandItem>(
            options.store,
            SLASH_COMMANDS_PLUGIN_KEY,
          ),
        }),
      ];
    },
  });

interface PageEscapeOptions {
  onEscape: (event: KeyboardEvent) => boolean;
}

/*
 * An Escape pressed in the editor with nothing of the editor's own open, for
 * the page around it (#12705): a postmortem written full screen leaves it.
 *
 * ProseMirror marks every Escape pressed in an editable editor as handled
 * (preventDefault), whether anything used it or not, so a page listening for
 * an Escape no one used cannot tell this one from the Escape that closed the
 * "/" or "@" list. So the editor hands it over itself: last of its keys, after
 * those lists, which take an Escape while they are open, and true only when
 * the page used it - one Escape never does two things. The menu over
 * selected words takes its Escape before the editor hears it (SelectionMenu).
 * A list or that menu whose words are out of sight takes none (#13602): a
 * hidden list is put away as the Escape passes on to here (SuggestionMenu).
 */
export const PageEscape: Extension<PageEscapeOptions> =
  Extension.create<PageEscapeOptions>({
    name: "pageEscape",

    // After every other extension's keys: theirs are heard first.
    priority: 1,

    addOptions() {
      return {
        onEscape: (): boolean => {
          return false;
        },
      };
    },

    addProseMirrorPlugins() {
      const options: PageEscapeOptions = this.options;

      return [
        new Plugin({
          key: new PluginKey("pageEscape"),
          props: {
            handleKeyDown: (_view: unknown, event: KeyboardEvent): boolean => {
              if (event.key !== "Escape" && event.key !== "Esc") {
                return false;
              }

              return options.onEscape(event);
            },
          },
        }),
      ];
    },
  });

export interface CollaborativeEditorExtensionOptions {
  document: Y.Doc;
  awareness?: Awareness | undefined;
  user?: CollaborativeEditorUser | undefined;
  placeholder?: string | undefined;
  mentionStore?: SuggestionMenuStore<MentionCandidate> | undefined;
  getMentionCandidates?:
    | ((query: string) => Promise<Array<MentionCandidate>>)
    | undefined;
  slashStore?: SuggestionMenuStore<SlashCommandItem> | undefined;
  getSlashItems?: (() => Array<SlashCommandItem>) | undefined;
  // An Escape no part of the editor used, for the page: true when the page used it.
  onEscape?: ((event: KeyboardEvent) => boolean) | undefined;
}

export const buildCollaborativeEditorExtensions: (
  options: CollaborativeEditorExtensionOptions,
) => Array<AnyExtension> = (
  options: CollaborativeEditorExtensionOptions,
): Array<AnyExtension> => {
  const extensions: Array<AnyExtension> = [
    StarterKit.configure({
      // Collaboration undoes only this person's own edits.
      undoRedo: false,
      // Each editor adding a paragraph of its own would add one per person.
      trailingNode: false,
      link: {
        openOnClick: false,
        autolink: true,
        HTMLAttributes: {
          rel: "noopener noreferrer nofollow",
          target: "_blank",
        },
      },
    }),
    TaskList,
    TaskItem.configure({ nested: true }),
    TableKit.configure({ table: { resizable: false } }),
    SizedImage,
    CommentMark,
    Collaboration.configure({
      document: options.document,
      field: COLLABORATIVE_DOCUMENT_FIELD,
    }),
    Mention.configure({
      HTMLAttributes: { class: MENTION_CLASS_NAME },
      renderText: ({
        node,
      }: {
        node: { attrs: Record<string, unknown> };
      }): string => {
        return `@${String(node.attrs["label"] || node.attrs["id"] || "")}`;
      },
      suggestion: {
        char: "@",
        pluginKey: MENTION_PLUGIN_KEY,
        items: async ({
          query,
        }: {
          query: string;
        }): Promise<Array<MentionCandidate>> => {
          return options.getMentionCandidates
            ? await options.getMentionCandidates(query)
            : [];
        },
        command: ({
          editor,
          range,
          props,
        }: {
          editor: Editor;
          range: Range;
          // The candidate picked in the menu, as the menu handed it over.
          props: { id: string | null; label?: string | null | undefined };
        }): void => {
          if (!props.id) {
            return;
          }

          editor
            .chain()
            .focus()
            .insertContentAt(range, [
              {
                type: "mention",
                attrs: { id: props.id, label: props.label },
              },
              { type: "text", text: " " },
            ])
            .run();
        },
        ...(options.mentionStore
          ? {
              render: createSuggestionRenderer<MentionCandidate>(
                options.mentionStore,
                MENTION_PLUGIN_KEY,
              ),
            }
          : {}),
      },
    }),
    SlashCommands.configure({
      store: options.slashStore || null,
      getItems:
        options.getSlashItems ||
        ((): Array<SlashCommandItem> => {
          return [];
        }),
    }),
  ];

  if (options.placeholder) {
    extensions.push(
      Placeholder.configure({
        placeholder: options.placeholder,
        showOnlyWhenEditable: true,
      }),
    );
  }

  if (options.awareness && options.user) {
    extensions.push(
      CollaborationCaret.configure({
        provider: { awareness: options.awareness },
        user: options.user,
      }),
    );
  }

  if (options.onEscape) {
    extensions.push(PageEscape.configure({ onEscape: options.onEscape }));
  }

  extensions.push(OpenLinks);
  extensions.push(KeepCaretInPlace);
  extensions.push(CaretBelowPageHeader);

  return extensions;
};
