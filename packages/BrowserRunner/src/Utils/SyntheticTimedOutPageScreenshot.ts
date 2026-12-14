// The first page the script had open when it ran out of time.
export const TIMED_OUT_PAGE_SCREENSHOT_NAME: string = "timed-out-page";

// The other pages are numbered from 2, after the first page's name.
const NUMBERED_NAME_PREFIX: string = `${TIMED_OUT_PAGE_SCREENSHOT_NAME}-`;

/*
 * The name the probe stores the screenshot of the `pageNumber`th page the
 * script had open under, counted from 1 in the order the pages were opened.
 */
export const getTimedOutPageScreenshotName: (pageNumber: number) => string = (
  pageNumber: number,
): string => {
  if (!Number.isSafeInteger(pageNumber) || pageNumber < 1) {
    throw new Error(
      `A timed-out page's number must be a whole number from 1, not ${pageNumber}.`,
    );
  }

  return pageNumber === 1
    ? TIMED_OUT_PAGE_SCREENSHOT_NAME
    : `${NUMBERED_NAME_PREFIX}${pageNumber}`;
};
