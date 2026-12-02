import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  title: string;
}

const Section: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <div className="section-label mb-3 mt-10 flex items-center gap-3">
      <div className="section-title min-w-0 text-[15px] font-semibold tracking-[-0.01em] text-gray-900">
        {props.title}
      </div>
    </div>
  );
};

export default Section;
