import React, { FunctionComponent, ReactElement } from "react";

// A picture, never a control: nothing handed it a click.
export interface ComponentProps {
  /*
   * Where the page's cover image is read from: its route on the status page
   * API (Utils/StatusPageImages), which the browser keeps. Nothing for a
   * page with none.
   */
  imageUrl?: string | undefined;
  alt?: string | undefined;
}

export const STATUS_PAGE_COVER_BANNER_TEST_ID: string =
  "status-page-cover-banner";

const Banner: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  if (!props.imageUrl) {
    return <></>;
  }

  /*
   * Fixed responsive height prevents layout shift while the image loads and
   * decodes, and keeps the overall status hero visible above the fold on
   * both phones and laptops when a customer uploads a cover banner alongside
   * their logo.
   */
  return (
    <div
      data-testid={STATUS_PAGE_COVER_BANNER_TEST_ID}
      className="status-page-cover-banner relative mt-5 aspect-[16/5] min-h-[104px] w-full overflow-hidden rounded-2xl border border-gray-200 bg-gray-100 shadow-sm sm:mt-6 sm:aspect-auto sm:h-44 md:h-52"
    >
      <img
        className="h-full w-full object-cover object-center"
        src={props.imageUrl}
        alt={props.alt || ""}
        decoding="async"
      />
      <div
        aria-hidden="true"
        className="status-page-cover-scrim pointer-events-none absolute inset-0"
      />
    </div>
  );
};

export default Banner;
