/*
 * Type-only on purpose: the one place the template-variable controls (and their
 * menu, icons and suggestion list) are loaded is the import() below, so they
 * stay out of the first load of every page whose forms have no template
 * variables - the sign-in and sign-up pages, status pages and public dashboards
 * (packages/Common/Scripts/first-load-budgets.js).
 */
import type { InsertTemplateVariableButtonProps } from "./InsertTemplateVariableButton";
import type {
  TemplateVariableTextControlHandlers,
  TemplateVariableTextControlProps,
} from "./TemplateVariableTextControl";
import type * as TemplateVariablesBundle from "./TemplateVariablesBundle";
import {
  LazyLibrary,
  LazyLibraryLoad,
  useLazyLibraryLoad,
} from "../../Utils/LazyLibrary";
import React, { FunctionComponent, ReactElement, useRef } from "react";

type TemplateVariablesModule = typeof TemplateVariablesBundle;

const templateVariablesModule: LazyLibrary<TemplateVariablesModule> =
  new LazyLibrary<TemplateVariablesModule>(
    async (): Promise<TemplateVariablesModule> => {
      return await import("./TemplateVariablesBundle");
    },
  );

// Loads both controls together, once however many ask; a failed load is retried.
export const loadTemplateVariables: () => Promise<TemplateVariablesModule> =
  (): Promise<TemplateVariablesModule> => {
    return templateVariablesModule.load();
  };

/*
 * Draws the wrapped input immediately inside a stable <div> while the
 * template-variable picker loads in the background, then attaches the typing
 * handlers and list beside it once the chunk arrives without unmounting
 * props.children (preserving focus, caret position, and any lazy editor load).
 */
export const LazyTemplateVariableTextControl: FunctionComponent<
  TemplateVariableTextControlProps
> = (props: TemplateVariableTextControlProps): ReactElement => {
  const wrapperRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  const handlersRef: React.MutableRefObject<TemplateVariableTextControlHandlers | null> =
    useRef<TemplateVariableTextControlHandlers | null>(null);
  const load: LazyLibraryLoad<TemplateVariablesModule> = useLazyLibraryLoad(
    templateVariablesModule,
    true,
  );
  const loaded: TemplateVariablesModule | null =
    load.library || templateVariablesModule.getLoaded();
  const Attachment:
    | TemplateVariablesModule["TemplateVariableTextControlAttachment"]
    | null = loaded ? loaded.TemplateVariableTextControlAttachment : null;

  return (
    <>
      <div
        ref={wrapperRef}
        data-testid={props.dataTestId}
        onInput={(event: React.FormEvent<HTMLDivElement>) => {
          handlersRef.current?.onInput(event);
        }}
        onKeyDownCapture={(event: React.KeyboardEvent<HTMLDivElement>) => {
          handlersRef.current?.onKeyDownCapture(event);
        }}
        onKeyUp={(event: React.KeyboardEvent<HTMLDivElement>) => {
          handlersRef.current?.onKeyUp(event);
        }}
        onMouseUp={(event: React.MouseEvent<HTMLDivElement>) => {
          handlersRef.current?.onMouseUp(event);
        }}
        onFocus={(event: React.FocusEvent<HTMLDivElement>) => {
          handlersRef.current?.onFocus(event);
        }}
        onBlur={(event: React.FocusEvent<HTMLDivElement>) => {
          handlersRef.current?.onBlur(event);
        }}
      >
        {props.children}
      </div>

      {Attachment ? (
        <Attachment
          groups={props.groups}
          description={props.description}
          listChildren={props.listChildren}
          wrapperRef={wrapperRef}
          handlersRef={handlersRef}
        />
      ) : (
        /*
         * Keep the collapsed Template variables fold's height while the chunk
         * loads so buttons and fields below do not jump when it arrives.
         */
        <div
          aria-hidden="true"
          data-testid="template-variables-placeholder"
          className="mt-3 rounded-lg border border-gray-200 bg-white px-3 py-2"
        >
          <div className="flex h-6 items-center gap-2">
            <span className="h-6 w-7 rounded-md bg-gray-100 animate-pulse" />
            <span className="h-3.5 w-32 rounded bg-gray-100 animate-pulse" />
          </div>
        </div>
      )}
    </>
  );
};

export const LazyInsertTemplateVariableButton: FunctionComponent<
  InsertTemplateVariableButtonProps
> = (props: InsertTemplateVariableButtonProps): ReactElement | null => {
  const load: LazyLibraryLoad<TemplateVariablesModule> = useLazyLibraryLoad(
    templateVariablesModule,
    true,
  );
  const loaded: TemplateVariablesModule | null =
    load.library || templateVariablesModule.getLoaded();

  if (loaded) {
    const Button: TemplateVariablesModule["InsertTemplateVariableButton"] =
      loaded.InsertTemplateVariableButton;

    return <Button {...props} />;
  }

  return null;
};
