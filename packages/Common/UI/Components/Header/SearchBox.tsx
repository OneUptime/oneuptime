// Tailwind
import IconProp from "../../../Types/Icon/IconProp";
import Icon from "../Icon/Icon";
import Input from "../Input/Input";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useId } from "react";

export interface ComponentProps {
  onChange: (search: string) => void;
}

const SearchBox: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const inputId: string = useId();

  return (
    <div className="relative z-0 flex flex-1 items-center justify-center px-2 sm:absolute sm:inset-0">
      <div className="w-full sm:max-w-xs">
        <label htmlFor={inputId} className="sr-only">
          {translator.translateText("Search")}
        </label>
        <div className="group relative">
          <span
            aria-hidden="true"
            className="pointer-events-none absolute inset-y-0 start-0 z-10 flex items-center ps-3 text-gray-400 transition-colors duration-150 group-focus-within:text-indigo-500"
          >
            <Icon icon={IconProp.Search} className="h-4 w-4" />
          </span>
          <Input
            id={inputId}
            isSearchOrFilter={true}
            onChange={(value: string) => {
              props.onChange(value);
            }}
            outerDivClassName="relative w-full"
            className="block w-full rounded-lg border border-gray-300 bg-white py-2 ps-9 pe-3 text-sm text-gray-900 placeholder-gray-500 transition-colors focus:border-indigo-500 focus:text-gray-900 focus:placeholder-gray-400 focus:outline-none focus:ring-1 focus:ring-indigo-500 sm:text-sm"
            placeholder="Search"
          />
        </div>
      </div>
    </div>
  );
};

export default SearchBox;
