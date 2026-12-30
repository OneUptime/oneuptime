import { withoutSessionRetry } from "../Markdown.tsx/MarkdownPaste";
import {
  getPrivateImageRefreshSession,
  isPrivateImageUrl,
  withCacheBuster,
} from "../Markdown.tsx/SessionAwareImage";
import UserUtil from "../../Utils/User";
import {
  MARKDOWN_IMAGE_WIDTH_ATTR,
  parseMarkdownImageSize,
  parseMarkdownImageWidth,
  ParsedMarkdownImageSize,
  withMarkdownImageSize,
} from "../../../Utils/Markdown/MarkdownImageSize";
import { AnyExtension, NodeViewRendererProps } from "@tiptap/core";
import Image from "@tiptap/extension-image";
import { Node as DocumentNode } from "@tiptap/pm/model";
import { NodeSelection, Selection } from "@tiptap/pm/state";
import { NodeView } from "@tiptap/pm/view";

/*
 * A PICTURE IN THE SHARED EDITOR, as OneUptime's Markdown keeps it: its
 * width in its address, and nothing beside it.
 *
 * A picture someone else just put in (#12108) opens for the others once the
 * text it is in is written back: three seconds after the writing pauses,
 * and twenty after it began at the latest. Until then the server says there
 * is none, as it does once the session has lapsed. So a private picture that
 * did not open is asked for again: at once with the session renewed, then a
 * few times over the next half minute.
 */

// How long after each time it did not open a private picture is asked for again.
export const ASK_AGAIN_AFTER_MS: ReadonlyArray<number> = [
  0, 3000, 5000, 8000, 13000,
];

// Whether the session was renewed is not asked: what counts is whether the picture opens.
const renewSession: () => Promise<void> = async (): Promise<void> => {
  if (UserUtil.isLoggedIn()) {
    await getPrivateImageRefreshSession()?.().catch((): void => {});
  }
};

interface OpenedPicture {
  // Shows the picture at this address: asked for only when it is another.
  open: (url: string) => void;
  close: () => void;
}

const openPictureIn: (image: HTMLImageElement) => OpenedPicture = (
  image: HTMLImageElement,
): OpenedPicture => {
  let shown: string | null = null;
  let timesAskedAgain: number = 0;
  let timer: ReturnType<typeof setTimeout> | undefined = undefined;

  const askAgain: (url: string) => Promise<void> = async (
    url: string,
  ): Promise<void> => {
    if (timesAskedAgain === 1) {
      await renewSession();
    }

    // Another picture meanwhile, or none.
    if (shown === url) {
      image.src = withCacheBuster(url, Date.now().toString());
    }
  };

  image.addEventListener("error", (): void => {
    const url: string | null = shown;
    const after: number | undefined = ASK_AGAIN_AFTER_MS[timesAskedAgain];

    if (url === null || after === undefined || !isPrivateImageUrl(url)) {
      return;
    }

    timesAskedAgain++;
    timer = setTimeout((): void => {
      void askAgain(url);
    }, after);
  });

  return {
    open: (url: string): void => {
      if (url === shown) {
        return;
      }

      clearTimeout(timer);
      shown = url;
      timesAskedAgain = 0;
      image.src = url;
    },
    close: (): void => {
      clearTimeout(timer);
      shown = null;
    },
  };
};

// Whether a picture is selected, and only that.
export const isImageSelected: (
  selection: Selection,
) => selection is NodeSelection = (
  selection: Selection,
): selection is NodeSelection => {
  return (
    selection instanceof NodeSelection &&
    selection.node.type.name === Image.name
  );
};

// What the <img> carries besides its address: its width twice, once for the size handles.
const getImageAttributes: (
  attributes: Record<string, unknown>,
) => Record<string, string> = (
  attributes: Record<string, unknown>,
): Record<string, string> => {
  const drawn: Record<string, string> = { loading: "lazy" };
  const { width }: ParsedMarkdownImageSize = parseMarkdownImageSize(
    String(attributes["src"] || ""),
  );

  for (const name of ["alt", "title"]) {
    if (attributes[name]) {
      drawn[name] = String(attributes[name]);
    }
  }

  if (width) {
    drawn["width"] = String(width);
    drawn[MARKDOWN_IMAGE_WIDTH_ATTR] = String(width);
  }

  return drawn;
};

export const SizedImage: AnyExtension = Image.extend({
  addAttributes() {
    return {
      src: {
        default: null,
        // A picture copied with its width keeps it, in its address.
        parseHTML: (element: HTMLElement): string => {
          const url: string = withoutSessionRetry(
            element.getAttribute("src") || "",
          );
          const width: number | null = parseMarkdownImageWidth(
            element.getAttribute(MARKDOWN_IMAGE_WIDTH_ATTR) ||
              element.getAttribute("width"),
          );

          return width ? withMarkdownImageSize(url, width) : url;
        },
      },
      alt: { default: null },
      title: { default: null },
    };
  },

  renderHTML({ HTMLAttributes }: { HTMLAttributes: Record<string, unknown> }) {
    return [
      "img",
      {
        src: parseMarkdownImageSize(String(HTMLAttributes["src"] || "")).url,
        ...getImageAttributes(HTMLAttributes),
      },
    ];
  },

  addNodeView() {
    return ({ node }: NodeViewRendererProps): NodeView => {
      const image: HTMLImageElement = document.createElement("img");
      const picture: OpenedPicture = openPictureIn(image);

      const draw: (drawn: DocumentNode) => void = (
        drawn: DocumentNode,
      ): void => {
        const attributes: Record<string, string> = getImageAttributes(
          drawn.attrs,
        );

        for (const name of [
          "alt",
          "title",
          "width",
          MARKDOWN_IMAGE_WIDTH_ATTR,
        ]) {
          if (!attributes[name]) {
            image.removeAttribute(name);
          }
        }

        for (const [name, value] of Object.entries(attributes)) {
          image.setAttribute(name, value);
        }

        picture.open(
          parseMarkdownImageSize(String(drawn.attrs["src"] || "")).url,
        );
      };

      draw(node);

      return {
        dom: image,
        update: (updated: DocumentNode): boolean => {
          if (updated.type !== node.type) {
            return false;
          }

          draw(updated);
          return true;
        },
        // The size handles draw a new width on it while they are dragged.
        ignoreMutation: (): boolean => {
          return true;
        },
        destroy: picture.close,
      };
    };
  },

  /*
   * An Escape with a picture selected lets it go, and does only that: it
   * does not leave full screen too (PageEscape).
   */
  addKeyboardShortcuts() {
    return {
      Escape: (): boolean => {
        const { selection } = this.editor.state;

        return (
          isImageSelected(selection) &&
          this.editor.commands.setTextSelection(selection.to)
        );
      },
    };
  },
}).configure({ inline: true, allowBase64: false });
