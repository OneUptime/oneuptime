import { isImageSelected } from "./SizedImage";
import MarkdownImageResizer from "../Markdown.tsx/MarkdownImageResizer";
import { withMarkdownImageSize } from "../../../Utils/Markdown/MarkdownImageSize";
import { Editor } from "@tiptap/core";
import { Selection } from "@tiptap/pm/state";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  RefObject,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

export interface ComponentProps {
  editor: Editor;
  // The box around the editor: the handles are drawn over the picture in it.
  areaRef: RefObject<HTMLDivElement>;
}

// The picture selected, as it is drawn, or null.
const getSelectedImage: (editor: Editor) => HTMLElement | null = (
  editor: Editor,
): HTMLElement | null => {
  const { selection } = editor.state;
  const drawn: Node | null = isImageSelected(selection)
    ? editor.view.nodeDOM(selection.from)
    : null;

  return drawn instanceof HTMLElement ? drawn : null;
};

/*
 * The size handles of the picture selected in the shared editor (#12108),
 * the ones the Markdown editor draws (MarkdownImageResizer). The width goes
 * into the picture's address in the shared document, so everyone writing it
 * sees it, and it is published with it.
 */
const SelectedImageSize: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { editor, areaRef } = props;
  const [image, setImage] = useState<HTMLElement | null>(null);
  const toolbarRef: MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  // The editor's own element: asked for once a picture in it is selected, as it is not there before it is drawn.
  const editableRef: RefObject<HTMLDivElement> = useMemo(() => {
    return { current: image ? (editor.view.dom as HTMLDivElement) : null };
  }, [editor, image]);

  useEffect(() => {
    const read: () => void = (): void => {
      setImage(getSelectedImage(editor));
    };

    read();
    editor.on("transaction", read);

    return (): void => {
      editor.off("transaction", read);
    };
  }, [editor]);

  // Lets the picture go: the caret goes after it. Not when it was drawn anew meanwhile.
  const deselect: () => void = (): void => {
    const { selection }: { selection: Selection } = editor.state;

    if (image && getSelectedImage(editor) === image) {
      editor.commands.setTextSelection(selection.to);
    }
  };

  // A press outside the editor and the handles lets it go too.
  useEffect(() => {
    if (!image) {
      return;
    }

    const onPress: (event: PointerEvent) => void = (
      event: PointerEvent,
    ): void => {
      const pressed: Node | null = event.target as Node | null;

      if (
        !areaRef.current?.contains(pressed) &&
        !toolbarRef.current?.contains(pressed)
      ) {
        deselect();
      }
    };

    document.addEventListener("pointerdown", onPress);

    return (): void => {
      document.removeEventListener("pointerdown", onPress);
    };
  }, [image]);

  if (!image) {
    return <></>;
  }

  return (
    <MarkdownImageResizer
      image={image}
      editableRef={editableRef}
      containerRef={areaRef}
      toolbarRef={toolbarRef}
      onCommitWidth={(
        _image: HTMLElement,
        _previousWidth: number | null,
        width: number | null,
      ): void => {
        const { selection, tr } = editor.state;

        if (isImageSelected(selection)) {
          editor.view.dispatch(
            tr.setNodeAttribute(
              selection.from,
              "src",
              withMarkdownImageSize(String(selection.node.attrs["src"]), width),
            ),
          );
        }
      }}
      onRemove={(): void => {
        editor.chain().focus().deleteSelection().run();
      }}
      onUndo={(): boolean => {
        return editor.commands.undo();
      }}
      onRedo={(): boolean => {
        return editor.commands.redo();
      }}
      onDeselect={deselect}
    />
  );
};

export default SelectedImageSize;
