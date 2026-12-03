/*
 * Type-only on purpose: the one place the template-variable controls (and their
 * menu, icons and suggestion list) are loaded is the import() below, so they
 * stay out of the first load of every page whose forms have no template
 * variables - the sign-in and sign-up pages, status pages and public dashboards
 * (packages/Common/Scripts/first-load-budgets.js).
 */
import type { InsertTemplateVariableButtonProps } from "./InsertTemplateVariableButton";
import type { TemplateVariableTextControlProps } from "./TemplateVariableTextControl";
import type * as TemplateVariablesBundle from "./TemplateVariablesBundle";
import {
  LazyLibrary,
  LazyLibraryLoad,
  useLazyLibraryLoad,
} from "../../Utils/LazyLibrary";
import React, { FunctionComponent, ReactElement } from "react";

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
 * Draws the wrapped input immediately while the template-variable picker loads
 * in the background, then upgrades in place once the chunk arrives.
 */
export const LazyTemplateVariableTextControl: FunctionComponent<
  TemplateVariableTextControlProps
> = (props: TemplateVariableTextControlProps): ReactElement => {
  const load: LazyLibraryLoad<TemplateVariablesModule> = useLazyLibraryLoad(
    templateVariablesModule,
    true,
  );
  const loaded: TemplateVariablesModule | null =
    load.library || templateVariablesModule.getLoaded();

  if (loaded) {
    const Control: TemplateVariablesModule["TemplateVariableTextControl"] =
      loaded.TemplateVariableTextControl;

    return <Control {...props} />;
  }

  return <>{props.children}</>;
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
