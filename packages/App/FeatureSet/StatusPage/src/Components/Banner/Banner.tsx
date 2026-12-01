import Image from "Common/UI/Components/Image/Image";
import File from "Common/Models/DatabaseModels/File";
import React, { FunctionComponent, ReactElement } from "react";

// A picture, never a control: nothing handed it a click.
export interface ComponentProps {
  file?: File | undefined;
  alt?: string | undefined;
}

const Banner: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  if (!props.file) {
    return <></>;
  }

  /*
   * Fixed responsive height prevents layout shift while decoding, and keeps
   * the overall status hero visible above the fold on both phones and laptops
   * when a customer uploads a cover banner alongside their logo.
   */
  return (
    <div
      data-testid="status-page-cover-banner"
      className="status-page-cover-banner relative mt-5 aspect-[16/5] min-h-[104px] w-full overflow-hidden rounded-2xl border border-gray-200 bg-gray-100 shadow-sm sm:mt-6 sm:aspect-auto sm:h-44 md:h-52"
    >
      <Image
        className="h-full w-full object-cover object-center"
        file={props.file}
        alt={props.alt || ""}
      />
      <div
        aria-hidden="true"
        className="status-page-cover-scrim pointer-events-none absolute inset-0"
      />
    </div>
  );
};

export default Banner;
