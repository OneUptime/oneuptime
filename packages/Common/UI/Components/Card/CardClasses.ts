/*
 * Shared card frame and padding class names.
 *
 * Lives in its own module so PageSkeleton (loaded by ErrorBoundary ->
 * ChunkLoadRecovery on every frontend) does not pull Card.tsx - and with it
 * MoreMenu, CardGridCell, CardMenuExtras and CardSurface - into the first load
 * of pages that never render a Card, such as /accounts/login, /accounts/register
 * and a public status page's overview
 * (packages/Common/Scripts/first-load-budgets.js). Card.tsx re-exports both
 * constants so existing imports stay unchanged.
 */

/*
 * A card's frame on a page: a white box with a border, rounded corners and a
 * shadow, and a gap under it for the next card.
 */
export const CARD_FRAME_CLASS_NAME: string =
  "bg-white border border-gray-200 rounded-xl shadow-sm overflow-visible";

export const CARD_PADDING_CLASS_NAME: string = "py-6 px-5 md:px-6";
