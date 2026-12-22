/*
 * IMAGE WIDTH STORED IN STANDARD MARKDOWN (#11802).
 *
 * Resized images in the rich text editor persist their width as a URL
 * fragment parameter on standard CommonMark image syntax:
 *
 *   ![diagram.png](https://.../file/image/access-token/abc123#width=420)
 *
 * Why a URL fragment rather than raw HTML (`<img width="420">`), custom
 * syntax (`=420x` / `{width=420}`), alt text (`alt|420`) or title:
 *
 *   - Standard CommonMark and valid RFC 3986 URL: every renderer (the
 *     Dashboard viewer, Status Pages, emails, MobileApp, Slack, GitHub, API
 *     exports) loads the image normally because HTTP requests never send
 *     the fragment, so file access tokens and signed URLs keep working.
 *   - No raw HTML is enabled anywhere, preserving XSS safety in both
 *     react-markdown and the server email renderer.
 *   - Alt text stays pure for screen readers and plain-text notifications,
 *     and image titles stay pure for hover captions.
 *   - Existing fragments (e.g. `#icon` or `#view=1`) are preserved alongside
 *     the `width` parameter and restored cleanly when rendered or reset.
 *
 * Pure, linear-time, with no DOM, React or Node dependencies so the editor,
 * viewer and server renderers share one source of truth.
 */

export const MIN_MARKDOWN_IMAGE_WIDTH_PX: number = 24;
export const MIN_INTERACTIVE_IMAGE_WIDTH_PX: number = 48;
export const MAX_MARKDOWN_IMAGE_WIDTH_PX: number = 4096;

export const MARKDOWN_IMAGE_WIDTH_ATTR: string = "data-markdown-width";
export const MARKDOWN_IMAGE_WIDTH_PARAM: string = "width";

const WIDTH_DIGITS_PATTERN: RegExp = /^\d{1,5}$/;
const WIDTH_FRAGMENT_PARAM_PATTERN: RegExp = /^width=(\d{1,5})$/;

export interface ParsedMarkdownImageSize {
  // The image URL with the `#width=...` fragment parameter removed.
  url: string;
  // Width in integer pixels, or null when the URL specifies no valid width.
  width: number | null;
}

export interface ClampImageWidthOptions {
  min?: number | undefined;
  max?: number | undefined;
}

/**
 * Parses an integer image width in pixels within allowed bounds, or null when
 * missing, non-numeric, or out of range.
 */
export const parseMarkdownImageWidth: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (typeof value === "number") {
    if (
      !Number.isFinite(value) ||
      !Number.isInteger(value) ||
      value < MIN_MARKDOWN_IMAGE_WIDTH_PX ||
      value > MAX_MARKDOWN_IMAGE_WIDTH_PX
    ) {
      return null;
    }

    return value;
  }

  if (typeof value !== "string") {
    return null;
  }

  const trimmed: string = value.trim();

  if (!WIDTH_DIGITS_PATTERN.test(trimmed)) {
    return null;
  }

  const parsed: number = parseInt(trimmed, 10);

  if (
    parsed < MIN_MARKDOWN_IMAGE_WIDTH_PX ||
    parsed > MAX_MARKDOWN_IMAGE_WIDTH_PX
  ) {
    return null;
  }

  return parsed;
};

/**
 * Rounds and clamps a width in pixels to a safe integer range.
 */
export const clampMarkdownImageWidth: (
  width: number,
  options?: ClampImageWidthOptions | undefined,
) => number = (
  width: number,
  options?: ClampImageWidthOptions | undefined,
): number => {
  const min: number = Math.max(
    MIN_MARKDOWN_IMAGE_WIDTH_PX,
    Math.round(options?.min ?? MIN_MARKDOWN_IMAGE_WIDTH_PX),
  );
  const max: number = Math.min(
    MAX_MARKDOWN_IMAGE_WIDTH_PX,
    Math.max(min, Math.round(options?.max ?? MAX_MARKDOWN_IMAGE_WIDTH_PX)),
  );

  if (!Number.isFinite(width)) {
    return min;
  }

  return Math.min(max, Math.max(min, Math.round(width)));
};

/**
 * Extracts a `#width=<px>` fragment parameter from a Markdown image URL and
 * returns the clean URL (preserving any other fragment parts) plus the width.
 */
export const parseMarkdownImageSize: (
  rawUrl: string | null | undefined,
) => ParsedMarkdownImageSize = (
  rawUrl: string | null | undefined,
): ParsedMarkdownImageSize => {
  if (typeof rawUrl !== "string" || !rawUrl) {
    return { url: "", width: null };
  }

  const hashIndex: number = rawUrl.indexOf("#");

  if (hashIndex === -1) {
    return { url: rawUrl, width: null };
  }

  const base: string = rawUrl.slice(0, hashIndex);
  const fragment: string = rawUrl.slice(hashIndex + 1);

  if (!fragment) {
    return { url: rawUrl, width: null };
  }

  const parts: Array<string> = fragment.split("&");
  const kept: Array<string> = [];
  let width: number | null = null;

  for (const part of parts) {
    const match: RegExpMatchArray | null = part.match(
      WIDTH_FRAGMENT_PARAM_PATTERN,
    );

    if (match) {
      const candidate: number | null = parseMarkdownImageWidth(match[1]);

      if (candidate !== null) {
        width = candidate;
        continue;
      }
    }

    kept.push(part);
  }

  if (width === null) {
    return { url: rawUrl, width: null };
  }

  const cleanUrl: string = kept.length > 0 ? `${base}#${kept.join("&")}` : base;

  return { url: cleanUrl, width: width };
};

/**
 * Returns `rawUrl` with its `#width=<px>` fragment parameter set to `width`,
 * or removed when `width` is `null`. Any unrelated fragment parts are kept.
 */
export const withMarkdownImageSize: (
  rawUrl: string,
  width: number | null,
) => string = (rawUrl: string, width: number | null): string => {
  if (!rawUrl) {
    return rawUrl;
  }

  const { url: cleanUrl } = parseMarkdownImageSize(rawUrl);

  if (width === null) {
    return cleanUrl;
  }

  const clamped: number = clampMarkdownImageWidth(width);
  const hashIndex: number = cleanUrl.indexOf("#");

  if (hashIndex === -1) {
    return `${cleanUrl}#${MARKDOWN_IMAGE_WIDTH_PARAM}=${clamped}`;
  }

  const fragment: string = cleanUrl.slice(hashIndex + 1);

  if (!fragment) {
    return `${cleanUrl}${MARKDOWN_IMAGE_WIDTH_PARAM}=${clamped}`;
  }

  return `${cleanUrl}&${MARKDOWN_IMAGE_WIDTH_PARAM}=${clamped}`;
};
