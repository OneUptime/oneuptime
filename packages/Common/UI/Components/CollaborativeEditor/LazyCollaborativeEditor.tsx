/*
 * Type-only on purpose: the one place the editor is loaded is the import()
 * below, so TipTap and its ProseMirror stay out of every other page.
 */
import type CollaborativeEditor from "./CollaborativeEditor";
import type { ComponentProps } from "./CollaborativeEditor";
import ErrorMessage from "../ErrorMessage/ErrorMessage";
import SkeletonStatus, {
  SKELETON_BAR_CLASS_NAME,
} from "../Skeleton/SkeletonStatus";
import {
  LazyLibrary,
  LazyLibraryLoad,
  useLazyLibraryLoad,
} from "../../Utils/LazyLibrary";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * The collaborative editor (#12072), loaded the first time a page draws
 * one: until it arrives, a document's shape - a heading, lines of text -
 * where it will be, so nothing jumps when it does.
 */
const collaborativeEditor: LazyLibrary<typeof CollaborativeEditor> =
  new LazyLibrary<typeof CollaborativeEditor>(
    async (): Promise<typeof CollaborativeEditor> => {
      return (await import("./CollaborativeEditor")).default;
    },
  );

export const loadCollaborativeEditor: () => Promise<
  typeof CollaborativeEditor
> = (): Promise<typeof CollaborativeEditor> => {
  return collaborativeEditor.load();
};

const LINE_WIDTHS: ReadonlyArray<string> = ["w-11/12", "w-10/12", "w-2/3"];

export const CollaborativeEditorSkeleton: FunctionComponent =
  (): ReactElement => {
    return (
      <SkeletonStatus dataTestId="collaborative-editor-skeleton">
        <div className="space-y-6 py-2">
          {[0, 1].map((section: number): ReactElement => {
            return (
              <div key={section} className="space-y-3">
                <div className={`h-5 w-1/3 ${SKELETON_BAR_CLASS_NAME}`} />
                {LINE_WIDTHS.map((width: string): ReactElement => {
                  return (
                    <div
                      key={width}
                      className={`h-3.5 ${width} ${SKELETON_BAR_CLASS_NAME}`}
                    />
                  );
                })}
              </div>
            );
          })}
        </div>
      </SkeletonStatus>
    );
  };

const LazyCollaborativeEditor: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const load: LazyLibraryLoad<typeof CollaborativeEditor> = useLazyLibraryLoad(
    collaborativeEditor,
    true,
  );

  if (load.library) {
    const Editor: typeof CollaborativeEditor = load.library;

    return <Editor {...props} />;
  }

  if (load.error) {
    return <ErrorMessage message={load.error.message} />;
  }

  return <CollaborativeEditorSkeleton />;
};

export default LazyCollaborativeEditor;
