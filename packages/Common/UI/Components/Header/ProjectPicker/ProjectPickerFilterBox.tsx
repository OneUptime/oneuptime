import Icon from "../../Icon/Icon";
import Input from "../../Input/Input";
import IconProp from "../../../../Types/Icon/IconProp";
import { Translator } from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  onChange: (search: string) => void;
  value?: string | undefined;
  // The box's own id, which its label names (htmlFor).
  inputId: string;
  // The list of projects the box filters, and the row the arrow keys are on.
  listboxId: string;
  activeOptionId?: string | undefined;
  onKeyDown?:
    | ((event: React.KeyboardEvent<HTMLInputElement>) => void)
    | undefined;
  // The list was opened from the keyboard or on a desktop fine-pointer device.
  autoFocus?: boolean | undefined;
  onFocus?: (() => void) | undefined;
  onBlur?: (() => void) | undefined;
}

/*
 * The project list's search box (#7487). It is the list's combobox: focus
 * stays in it while the arrow keys move through the projects below
 * (aria-activedescendant names the row they are on) and Enter opens that
 * row. Its label is tied to it (htmlFor), so a screen reader names the box
 * "Search Projects" in the reader's language, not by its placeholder.
 */
const ProjectPickerFilterBox: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const hasValue: boolean = Boolean(props.value && props.value.length > 0);

  return (
    <div className="px-2 pb-2 mb-1 border-b border-gray-100">
      <label className="sr-only" htmlFor={props.inputId}>
        {translator.translateText("Search Projects")}
      </label>
      <div className="relative">
        <span
          aria-hidden="true"
          className="pointer-events-none absolute inset-y-0 start-3 z-10 flex items-center text-gray-400"
        >
          <Icon icon={IconProp.Search} className="h-4 w-4" />
        </span>
        <Input
          id={props.inputId}
          value={props.value}
          role="combobox"
          ariaExpanded={true}
          ariaControls={props.listboxId}
          ariaAutoComplete="list"
          ariaActiveDescendant={props.activeOptionId}
          autoFocus={props.autoFocus}
          autoComplete="off"
          isSearchOrFilter={true}
          onChange={(value: string) => {
            props.onChange(value);
          }}
          onKeyDown={props.onKeyDown}
          onFocus={props.onFocus}
          onBlur={props.onBlur}
          className="block w-full rounded-lg border border-gray-200 bg-gray-50 py-2 ps-9 pe-8 text-sm placeholder-gray-400 focus:border-indigo-500 focus:bg-white focus:text-gray-900 focus:placeholder-gray-400 focus:outline-none focus:ring-2 focus:ring-indigo-500 focus:ring-offset-1 transition-all duration-150 sm:text-sm"
          placeholder="Search projects…"
        />
        {hasValue && (
          <button
            type="button"
            tabIndex={-1}
            data-testid="project-picker-filter-clear"
            aria-label={translator.translateText("Clear")}
            onMouseDown={(event: React.MouseEvent<HTMLButtonElement>) => {
              event.preventDefault();
            }}
            onClick={() => {
              props.onChange("");
              const inputElement: HTMLElement | null = document.getElementById(
                props.inputId,
              );
              if (inputElement instanceof HTMLInputElement) {
                inputElement.focus();
              }
            }}
            className="absolute inset-y-0 end-1.5 my-auto flex h-6 w-6 items-center justify-center rounded-md text-gray-400 hover:bg-gray-100 hover:text-gray-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          >
            <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
          </button>
        )}
      </div>
    </div>
  );
};

export default ProjectPickerFilterBox;
