import crypto from "crypto";

/*
 * A RESOURCE'S EXAMPLE IDS, THE SAME ON EVERY VIEW (#12397).
 *
 * A resource's page shows the id of the record its examples get, update and
 * delete, and the ids of its list response's records. They were drawn at
 * random on every view, so no two views of a page were the same bytes: no
 * ETag could name the page, and it could not be kept
 * (Utils/ReferencePageCache.ts). Each is now made from what it is the id
 * of - the resource's address and its place in the list - so a page is the
 * same on every view, on every server and in every release, and each
 * resource still shows ids of its own.
 *
 * They are shaped as the ids the API hands out: random (version 4) UUIDs.
 */
export const getExampleObjectId: (seed: string, index?: number) => string = (
  seed: string,
  index: number = 0,
): string => {
  const hex: string = crypto
    .createHash("sha256")
    .update(`${seed}#${index}`)
    .digest("hex");

  // The variant's two high bits are 10: 8, 9, a or b.
  const variant: string = ((parseInt(hex.charAt(16), 16) & 0x3) | 0x8).toString(
    16,
  );

  return [
    hex.slice(0, 8),
    hex.slice(8, 12),
    `4${hex.slice(13, 16)}`,
    `${variant}${hex.slice(17, 20)}`,
    hex.slice(20, 32),
  ].join("-");
};
