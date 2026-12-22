import { isSafePreviewHref } from "../Markdown.tsx/MarkdownEditorEnhancements";
import PlatformUtil from "../../Utils/Platform";
import { Extension, getMarkRange, Range } from "@tiptap/core";
import { Mark, MarkType, ResolvedPos } from "@tiptap/pm/model";
import {
  EditorState,
  Plugin,
  PluginKey,
  TextSelection,
} from "@tiptap/pm/state";
import { EditorView } from "@tiptap/pm/view";

/*
 * FOLLOWING A LINK IN THE POSTMORTEM (#13701).
 *
 * The runbook, the pull request, the dashboard and the logs a team pastes
 * into a postmortem are followed from the postmortem itself, each in a tab
 * of its own, so the page being written stays as it was. A press on a link
 * puts the caret in it, as in every editor, so that its words can be
 * changed - and nothing, not even Ctrl+click, opened it for anyone who may
 * write the postmortem. Following one is now:
 *
 *   - Ctrl+click (Cmd+click on a Mac), as in other editors, or a middle
 *     click, as on any link in a browser. The link opens, and nothing else
 *     is done with the press: the caret stays where it was, no block is
 *     selected (ProseMirror's job for a Ctrl+click), and on Linux nothing is
 *     pasted (a middle click's job in an editable page). On a Mac a
 *     Ctrl+click is a right click, and stays one.
 *   - Alt+Enter (Option+Enter on a Mac) with the caret in a link, for the
 *     keyboard, as in Google Docs.
 *   - The address on the card under the link the caret is in
 *     (SelectionMenu).
 *
 * Someone who may only read the postmortem follows a link with a plain
 * click: the editor is not editable for them, and the browser opens the
 * link as it opens any other, in a new tab (the link's target).
 *
 * Only an address a browser can safely be sent to is opened - a web
 * address, an email address, a phone number or a page of this site - never
 * javascript: or data:, which anyone writing the shared document could put
 * in a link (the editor draws such a link with no address, but its mark
 * still holds one). And it opens cut loose from this page (noopener,
 * noreferrer): the site cannot reach back into the postmortem, nor learn
 * which incident it was opened from.
 */

// The link's mark, as StarterKit names it.
const LINK_MARK_NAME: string = "link";

// A link's address that may be opened, as written; null for none, or for one never to open.
export const getOpenableLinkAddress: (href: unknown) => string | null = (
  href: unknown,
): string | null => {
  if (typeof href !== "string") {
    return null;
  }

  const address: string = href.trim();

  return address && isSafePreviewHref(address) ? address : null;
};

/*
 * Opens a link's address in a tab of its own, cut loose from this page:
 * false when it may not be opened.
 */
export const openLinkInNewTab: (href: unknown) => boolean = (
  href: unknown,
): boolean => {
  const address: string | null = getOpenableLinkAddress(href);

  if (!address || typeof window === "undefined") {
    return false;
  }

  window.open(address, "_blank", "noopener,noreferrer");
  return true;
};

export interface LinkAtCaret {
  // Its address, as the document holds it.
  href: string;
  // Where its words start and end in the document.
  from: number;
  to: number;
}

/*
 * The link the caret is in - in its words, or just after them, where what
 * is typed goes on in the link - or null: words selected are not a caret.
 */
export const getLinkAtCaret: (state: EditorState) => LinkAtCaret | null = (
  state: EditorState,
): LinkAtCaret | null => {
  const selection: EditorState["selection"] = state.selection;
  const linkType: MarkType | undefined = state.schema.marks[LINK_MARK_NAME];

  if (!(selection instanceof TextSelection) || !selection.empty || !linkType) {
    return null;
  }

  const caret: ResolvedPos = selection.$from;
  const link: Mark | undefined = linkType.isInSet(
    state.storedMarks || caret.marks(),
  );

  if (!link) {
    return null;
  }

  const range: Range | void = getMarkRange(caret, linkType, link.attrs);

  if (!range) {
    return null;
  }

  const href: unknown = link.attrs["href"];

  return {
    href: typeof href === "string" ? href : "",
    from: range.from,
    to: range.to,
  };
};

/*
 * Whether a press is one that opens the link it lands on: the main button
 * with Ctrl (Cmd on a Mac), or the middle button.
 */
export const isOpenLinkPress: (
  event: MouseEvent,
  isApplePlatform?: boolean,
) => boolean = (
  event: MouseEvent,
  isApplePlatform: boolean = PlatformUtil.isApplePlatform(),
): boolean => {
  if (event.button === 1) {
    return true;
  }

  return (
    event.button === 0 &&
    (isApplePlatform ? event.metaKey : event.ctrlKey) &&
    !event.altKey
  );
};

// The link a press landed on, inside the editor; null for a press anywhere else.
export const getLinkElementAt: (
  target: EventTarget | null,
  root: Element,
) => HTMLAnchorElement | null = (
  target: EventTarget | null,
  root: Element,
): HTMLAnchorElement | null => {
  const element: Element | null =
    target instanceof Element
      ? target
      : target instanceof Node
        ? target.parentElement
        : null;
  const link: HTMLAnchorElement | null = element ? element.closest("a") : null;

  return link && root.contains(link) ? link : null;
};

/*
 * The link a press opens: a press that opens links (isOpenLinkPress), on a
 * link, in an editor the person may change. Null for every other press,
 * which is the editor's - and, in a postmortem the person may only read,
 * the browser's, which opens a link on a plain click.
 */
export const getLinkOpenedBy: (
  view: EditorView,
  event: MouseEvent,
) => HTMLAnchorElement | null = (
  view: EditorView,
  event: MouseEvent,
): HTMLAnchorElement | null => {
  if (!view.editable || !isOpenLinkPress(event)) {
    return null;
  }

  return getLinkElementAt(event.target, view.dom);
};

// Whether a key is Alt+Enter (Option+Enter on a Mac), and nothing else held.
const isOpenLinkKey: (event: KeyboardEvent) => boolean = (
  event: KeyboardEvent,
): boolean => {
  return (
    event.key === "Enter" &&
    event.altKey &&
    !event.ctrlKey &&
    !event.metaKey &&
    !event.shiftKey &&
    !event.isComposing
  );
};

export const OPEN_LINKS_PLUGIN_KEY: PluginKey = new PluginKey("openLinks");

export const OpenLinks: Extension = Extension.create({
  name: "openLinks",

  addProseMirrorPlugins() {
    // A press that opens a link is none of the editor's: nothing moved, selected or pasted.
    const keepPressFromEditor: (
      view: EditorView,
      event: MouseEvent,
    ) => boolean = (view: EditorView, event: MouseEvent): boolean => {
      if (!getLinkOpenedBy(view, event)) {
        return false;
      }

      event.preventDefault();
      return true;
    };

    const openPressedLink: (view: EditorView, event: MouseEvent) => boolean = (
      view: EditorView,
      event: MouseEvent,
    ): boolean => {
      const link: HTMLAnchorElement | null = getLinkOpenedBy(view, event);

      if (!link) {
        return false;
      }

      event.preventDefault();
      // The address as drawn: the editor draws none for a link never to open.
      openLinkInNewTab(link.getAttribute("href"));
      return true;
    };

    return [
      new Plugin({
        key: OPEN_LINKS_PLUGIN_KEY,
        props: {
          handleDOMEvents: {
            mousedown: keepPressFromEditor,
            // Linux pastes the selection as the middle button comes up.
            mouseup: keepPressFromEditor,
            click: (view: EditorView, event: MouseEvent): boolean => {
              return event.button === 0 && openPressedLink(view, event);
            },
            // The middle button's click.
            auxclick: (view: EditorView, event: MouseEvent): boolean => {
              return event.button === 1 && openPressedLink(view, event);
            },
          },
          handleKeyDown: (view: EditorView, event: KeyboardEvent): boolean => {
            if (!view.editable || !isOpenLinkKey(event)) {
              return false;
            }

            const link: LinkAtCaret | null = getLinkAtCaret(view.state);

            if (!link) {
              return false;
            }

            // In a link, Alt+Enter is its own: a link never to open opens nothing.
            openLinkInNewTab(link.href);
            return true;
          },
        },
      }),
    ];
  },
});
