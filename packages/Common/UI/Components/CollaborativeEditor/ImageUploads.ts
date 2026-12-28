import { clipboardToMarkdown } from "../Markdown.tsx/MarkdownPaste";
import {
  IMAGE_UPLOADING_SENTENCE,
  ImagesChoice,
  MarkdownImagesLeftOut,
  nothingLeftOut,
  sortImagesGiven,
} from "../Markdown.tsx/MarkdownImageUploads";
import {
  getMediaFileName,
  isImageFile,
  uploadMedia,
} from "../Markdown.tsx/MarkdownMediaUpload";
import { SizedImage } from "./SizedImage";
import API from "../../Utils/API/API";
import { Translator } from "../../Utils/TranslateTemplate";
import { Editor, Extension, MappablePosition } from "@tiptap/core";
import { isChangeOrigin } from "@tiptap/extension-collaboration";
import { NodeType, ResolvedPos } from "@tiptap/pm/model";
import { EditorState, Plugin, PluginKey, Transaction } from "@tiptap/pm/state";
import { Decoration, DecorationSet, EditorView } from "@tiptap/pm/view";

/*
 * PICTURES PUT INTO THE SHARED EDITOR (#12108): pasted, dropped or picked
 * from the computer, uploaded as the Markdown editor uploads them - the same
 * files, the same limit, the same words - and in the document once they are
 * kept, where they were put.
 *
 *   - While they upload, "Uploading shot.png…" stands in their place. Only
 *     the writer sees it: it is drawn over the document and never in it, so
 *     nothing of it is left when the page is closed meanwhile.
 *   - Their place moves with the words around it, whoever writes them: kept
 *     against the character before it, in the document everyone shares.
 *   - Several files put in at once go in together, in their order, as one
 *     change; those put in one after the other at one place stay in that
 *     order, whichever is uploaded first.
 *   - What is left out is said under the editor, with why, and never written
 *     into the text.
 */

// The words standing in for pictures on their way: a line of them each.
export const IMAGE_UPLOAD_CLASS_NAME: string = "collaborative-editor-upload";

export interface ImageUploadsOptions {
  getTranslator: () => Translator;
  // What the last pictures put in left out, and why: said under the editor.
  changeLeftOut: (
    change: (leftOut: MarkdownImagesLeftOut) => MarkdownImagesLeftOut,
  ) => void;
}

// The pictures put in at once, while they upload.
interface ImagesOnTheirWay {
  id: string;
  words: Array<string>;
  position: number;
}

interface UploadsChange {
  begun?: ImagesOnTheirWay;
  ended?: string;
}

const IMAGE_UPLOADS_PLUGIN_KEY: PluginKey<Array<ImagesOnTheirWay>> =
  new PluginKey<Array<ImagesOnTheirWay>>("imageUploads");

const mayStandAt: (place: ResolvedPos, type: NodeType) => boolean = (
  place: ResolvedPos,
  type: NodeType,
): boolean => {
  return place.parent.canReplaceWith(place.index(), place.index(), type);
};

/*
 * Pictures where they were put: in the line there or, where none goes in - in
 * a block of code, or between two blocks - as a paragraph of their own, after
 * the nearest block that one may follow.
 */
const putImagesAt: (
  transaction: Transaction,
  position: number,
  images: Array<Record<string, string>>,
) => void = (
  transaction: Transaction,
  position: number,
  images: Array<Record<string, string>>,
): void => {
  const { nodes } = transaction.doc.type.schema;
  const imageType: NodeType = nodes[SizedImage.name]!;
  const paragraphType: NodeType = nodes["paragraph"]!;
  const drawn: Array<ReturnType<NodeType["create"]>> = images.map(
    (image: Record<string, string>) => {
      return imageType.create(image);
    },
  );
  let place: ResolvedPos = transaction.doc.resolve(position);

  if (mayStandAt(place, imageType)) {
    transaction.insert(position, drawn);
    return;
  }

  while (place.depth > 0 && !mayStandAt(place, paragraphType)) {
    place = transaction.doc.resolve(place.after());
  }

  transaction.insert(place.pos, paragraphType.create(null, drawn));
};

let uploadCount: number = 0;

/*
 * Uploads the files and puts the pictures at `position` or, without one, in
 * the place of what is selected, as anything pasted.
 */
export const addImages: (
  editor: Editor,
  files: ReadonlyArray<File>,
  options: ImageUploadsOptions,
  position?: number | undefined,
) => Promise<void> = async (
  editor: Editor,
  files: ReadonlyArray<File>,
  options: ImageUploadsOptions,
  position?: number | undefined,
): Promise<void> => {
  const choice: ImagesChoice<File> = sortImagesGiven({
    files: files,
    isImage: isImageFile,
  });
  options.changeLeftOut((): MarkdownImagesLeftOut => {
    return { ...nothingLeftOut(), refused: choice.refused };
  });

  if (choice.toUpload.length === 0) {
    return;
  }

  const id: string = `images-${++uploadCount}`;
  const names: Array<string> = choice.toUpload.map((file: File): string => {
    return getMediaFileName(file, "image");
  });
  const begun: Transaction = editor.state.tr;

  // Code that is selected stays: a picture cannot take its place.
  if (
    position === undefined &&
    mayStandAt(begun.selection.$from, editor.schema.nodes[SizedImage.name]!)
  ) {
    begun.deleteSelection();
  }

  editor.view.dispatch(
    begun.setMeta(IMAGE_UPLOADS_PLUGIN_KEY, {
      begun: {
        id: id,
        words: names.map((name: string): string => {
          return options
            .getTranslator()
            .translateTemplate(IMAGE_UPLOADING_SENTENCE, { fileName: name });
        }),
        position: position ?? begun.selection.from,
      },
    } satisfies UploadsChange),
  );

  const uploaded: Array<Record<string, string> | null> = await Promise.all(
    choice.toUpload.map(
      async (
        file: File,
        index: number,
      ): Promise<Record<string, string> | null> => {
        const name: string = names[index]!;

        try {
          const url: string = await uploadMedia({
            file: file,
            fileName: name,
            kind: "image",
          });

          return { src: url, alt: name };
        } catch (err) {
          options.changeLeftOut(
            (leftOut: MarkdownImagesLeftOut): MarkdownImagesLeftOut => {
              return {
                ...leftOut,
                failed: [
                  ...leftOut.failed,
                  { fileName: name, error: API.getFriendlyMessage(err) },
                ],
              };
            },
          );
          return null;
        }
      },
    ),
  );

  // The page was left meanwhile.
  if (editor.isDestroyed) {
    return;
  }

  const ended: Transaction = editor.state.tr.setMeta(IMAGE_UPLOADS_PLUGIN_KEY, {
    ended: id,
  } satisfies UploadsChange);
  const images: Array<Record<string, string>> = uploaded.filter(
    (image: Record<string, string> | null): image is Record<string, string> => {
      return image !== null;
    },
  );
  const placed: ImagesOnTheirWay | undefined =
    IMAGE_UPLOADS_PLUGIN_KEY.getState(editor.state)?.find(
      (upload: ImagesOnTheirWay): boolean => {
        return upload.id === id;
      },
    );

  if (placed && images.length > 0) {
    putImagesAt(ended, placed.position, images);
  }

  editor.view.dispatch(ended);
};

const drawImagesOnTheirWay: (upload: ImagesOnTheirWay) => Decoration = (
  upload: ImagesOnTheirWay,
): Decoration => {
  return Decoration.widget(
    upload.position,
    (): HTMLElement => {
      const drawn: HTMLElement = document.createElement("span");

      for (const words of upload.words) {
        const line: HTMLElement = document.createElement("span");
        line.className = IMAGE_UPLOAD_CLASS_NAME;
        line.textContent = words;
        drawn.appendChild(line);
      }

      return drawn;
    },
    // Before the caret: what is typed meanwhile goes after the pictures.
    { key: upload.id, side: -1 },
  );
};

export const ImageUploads: Extension<ImageUploadsOptions> =
  Extension.create<ImageUploadsOptions>({
    name: "imageUploads",

    addProseMirrorPlugins() {
      const editor: Editor = this.editor;
      const options: ImageUploadsOptions = this.options;
      // Where each is in the shared document, for the changes others make to it.
      let shared: Map<string, MappablePosition> = new Map<
        string,
        MappablePosition
      >();

      const getPositionAfter: (
        upload: ImagesOnTheirWay,
        transaction: Transaction,
        side: number,
      ) => number = (
        upload: ImagesOnTheirWay,
        transaction: Transaction,
        side: number,
      ): number => {
        const known: MappablePosition | undefined = shared.get(upload.id);
        const found: number =
          known && isChangeOrigin(transaction)
            ? editor.utils.getUpdatedPosition(known, transaction).position
                .position
            : 0;

        // Zero: not found, as someone else took the words around it out.
        return Math.min(
          found || transaction.mapping.map(upload.position, side),
          transaction.doc.content.size,
        );
      };

      return [
        new Plugin<Array<ImagesOnTheirWay>>({
          key: IMAGE_UPLOADS_PLUGIN_KEY,
          state: {
            init: (): Array<ImagesOnTheirWay> => {
              return [];
            },
            apply: (
              transaction: Transaction,
              uploads: Array<ImagesOnTheirWay>,
            ): Array<ImagesOnTheirWay> => {
              const change: UploadsChange =
                transaction.getMeta(IMAGE_UPLOADS_PLUGIN_KEY) || {};
              const ended: number = uploads.findIndex(
                (upload: ImagesOnTheirWay): boolean => {
                  return upload.id === change.ended;
                },
              );
              const onTheirWay: Array<ImagesOnTheirWay> = uploads
                .map(
                  (
                    upload: ImagesOnTheirWay,
                    index: number,
                  ): ImagesOnTheirWay => {
                    // Those put in later at the same place go after what just went in.
                    const side: number = ended >= 0 && index > ended ? 1 : -1;

                    return {
                      ...upload,
                      position: getPositionAfter(upload, transaction, side),
                    };
                  },
                )
                .filter((upload: ImagesOnTheirWay): boolean => {
                  return upload.id !== change.ended;
                });

              return change.begun ? [...onTheirWay, change.begun] : onTheirWay;
            },
          },
          view: () => {
            return {
              // The shared document is in step with the editor's here.
              update: (view: EditorView): void => {
                shared = new Map<string, MappablePosition>(
                  (IMAGE_UPLOADS_PLUGIN_KEY.getState(view.state) || []).map(
                    (upload: ImagesOnTheirWay): [string, MappablePosition] => {
                      return [
                        upload.id,
                        editor.utils.createMappablePosition(upload.position),
                      ];
                    },
                  ),
                );
              },
            };
          },
          props: {
            decorations: (state: EditorState): DecorationSet => {
              return DecorationSet.create(
                state.doc,
                (IMAGE_UPLOADS_PLUGIN_KEY.getState(state) || []).map(
                  drawImagesOnTheirWay,
                ),
              );
            },
            handlePaste: (
              _view: EditorView,
              event: ClipboardEvent,
            ): boolean => {
              const clipboard: DataTransfer | null = event.clipboardData;
              const images: Array<File> = Array.from(
                clipboard?.files || [],
              ).filter(isImageFile);

              // Word and Excel put a picture of the copied words beside them: the words are what is pasted.
              if (
                !clipboard ||
                images.length === 0 ||
                clipboardToMarkdown(clipboard, { hasImageFiles: true }) !== null
              ) {
                return false;
              }

              void addImages(editor, images, options);
              return true;
            },
            handleDOMEvents: {
              drop: (view: EditorView, event: DragEvent): boolean => {
                const files: Array<File> = Array.from(
                  event.dataTransfer?.files || [],
                );

                // Something of the document's own that is moved is the editor's to move.
                if (!view.editable || view.dragging || files.length === 0) {
                  return false;
                }

                event.preventDefault();
                void addImages(
                  editor,
                  files,
                  options,
                  view.posAtCoords({ left: event.clientX, top: event.clientY })
                    ?.pos ?? view.state.doc.content.size,
                );
                return true;
              },
            },
          },
        }),
      ];
    },
  });
