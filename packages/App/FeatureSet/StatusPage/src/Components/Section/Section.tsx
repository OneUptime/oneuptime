import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  title: string;
}

const Section: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <div className="section-label mb-3 mt-6 flex items-center gap-3">
      <div className="section-title shrink-0 text-xs font-semibold uppercase tracking-wider text-gray-500">
        {props.title}
      </div>
      <div className="section-border flex-grow border-t border-gray-200"></div>
    </div>
  );
};

export default Section;
