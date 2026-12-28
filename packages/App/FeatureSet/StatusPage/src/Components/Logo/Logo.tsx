import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  onClick: () => void;
  /*
   * Where the logo is read from: its route on the status page API
   * (Utils/StatusPageImages), which the browser keeps.
   */
  imageUrl: string;
  alt?: string | undefined;
  style?: React.CSSProperties | undefined;
}

const Logo: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <div
      className="flex items-center rounded focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-gray-500"
      role="button"
      tabIndex={0}
      // The click is the control's, not the picture's, as its keys are.
      onClick={props.onClick}
      onKeyDown={(event: React.KeyboardEvent<HTMLDivElement>) => {
        // The logo navigates home; make it operable with the keyboard (WCAG 2.1.1).
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          props.onClick();
        }
      }}
    >
      <img
        src={props.imageUrl}
        className="max-h-9 w-auto max-w-[190px] object-contain sm:max-h-10 sm:max-w-[260px]"
        // Always an alt: the page's name, or empty for a decorative image (WCAG 1.1.1).
        alt={props.alt ?? ""}
        style={props.style}
        decoding="async"
      />
    </div>
  );
};

export default Logo;
