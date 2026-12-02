import MimeType from "../../Types/File/MimeType";
import {
  ParsedMarkdownImageSize,
  parseMarkdownImageSize,
} from "./MarkdownImageSize";

/*
 * VIDEOS STORED IN STANDARD MARKDOWN.
 *
 * Videos in the Markdown editor and viewer use standard CommonMark media
 * syntax so no raw HTML needs to be enabled anywhere:
 *
 *   ![demo.mp4](https://.../file/image/access-token/abc123#video)
 *   ![demo.mp4](https://.../file/image/access-token/abc123#video&width=560)
 *   ![walkthrough.webm](https://cdn.example.com/walkthrough.webm)
 *
 * Why a `#video` URL fragment alongside standard file-extension detection:
 *
 *   - Uploaded files live at `/file/image/access-token/<token>` with no file
 *     extension. Reusing that address means every existing access-control and
 *     publication rule (FileViewerAccess, ShownImages, PublishedImages) covers
 *     uploaded videos automatically without schema changes, and browsers never
 *     send the fragment over HTTP.
 *   - Resizing composes with `#width=<px>` (MarkdownImageSize) in any order,
 *     and unrelated fragments such as W3C Media Fragments (`#t=10`) are kept.
 *   - External direct video URLs (`.mp4`, `.webm`, `.mov`, `.ogv`, `.m4v`) are
 *     recognised automatically without requiring authors to add `#video`.
 *   - Safe mode and email renderers inspect the parsed tree cleanly without
 *     ever enabling raw HTML tags.
 *
 * Pure, linear-time, with no DOM, React or Node dependencies so the editor,
 * viewer, server renderers and mobile app share one source of truth.
 */

export const MARKDOWN_VIDEO_FRAGMENT_PARAM: string = "video";

export const MARKDOWN_VIDEO_ATTR: string = "data-markdown-video";
export const MARKDOWN_VIDEO_SRC_ATTR: string = "data-markdown-src";
export const MARKDOWN_VIDEO_ALT_ATTR: string = "data-markdown-alt";
export const MARKDOWN_VIDEO_TITLE_ATTR: string = "data-markdown-title";
export const MARKDOWN_VIDEO_UPLOADING_ATTR: string = "data-markdown-uploading";

export const MARKDOWN_UPLOADING_URL_PREFIX: string = "oneuptime-uploading-";
export const MARKDOWN_UPLOADING_VIDEO_URL_PREFIX: string =
  "oneuptime-uploading-video-";

export const VIDEO_FILE_EXTENSIONS: ReadonlyArray<string> = [
  "mp4",
  "webm",
  "mov",
  "ogv",
  "m4v",
];

export const VIDEO_MIME_BY_EXTENSION: Readonly<Record<string, MimeType>> = {
  mp4: MimeType.mp4,
  m4v: MimeType.mp4,
  webm: MimeType.webm,
  mov: MimeType.mov,
  ogv: MimeType.ogv,
};

export const SUPPORTED_VIDEO_MIME_TYPES: ReadonlyArray<MimeType> = [
  MimeType.mp4,
  MimeType.webm,
  MimeType.mov,
  MimeType.ogv,
];

export const VIDEO_ACCEPT_ATTRIBUTE: string =
  "video/mp4,video/webm,video/quicktime,video/ogg,.mp4,.webm,.mov,.ogv,.m4v";

export interface ParsedMarkdownVideoUrl {
  // True when the URL represents a video (via `#video` fragment, upload placeholder, or video extension).
  isVideo: boolean;
  // Clean playback URL with `#video` and `#width=...` removed (other fragments such as `#t=10` kept).
  src: string;
  // Canonical Markdown URL keeping `#video` when originally present, with `#width=...` stripped.
  canonicalUrl: string;
  // Explicit pixel width from `#width=<px>`, or null.
  width: number | null;
  // Whether the original URL explicitly carried a `#video` fragment parameter.
  hasVideoFragment: boolean;
}

export interface VideoFileLike {
  type?: string | undefined;
  name?: string | undefined;
}

const isVideoFragmentToken: (part: string) => boolean = (
  part: string,
): boolean => {
  const lower: string = part.toLowerCase();

  return lower === "video" || lower === "video=1" || lower === "video=true";
};

export const isUploadingVideoPlaceholderUrl: (
  url: string | null | undefined,
) => boolean = (url: string | null | undefined): boolean => {
  return (
    typeof url === "string" &&
    url.startsWith(MARKDOWN_UPLOADING_VIDEO_URL_PREFIX)
  );
};

export const isUploadingMediaPlaceholderUrl: (
  url: string | null | undefined,
) => boolean = (url: string | null | undefined): boolean => {
  return (
    typeof url === "string" && url.startsWith(MARKDOWN_UPLOADING_URL_PREFIX)
  );
};

/*
 * Whether `rawUrl`'s pathname ends with a browser-playable video extension
 * (`.mp4`, `.webm`, `.mov`, `.ogv`, `.m4v`), ignoring query strings and
 * fragments. Linear-time without backtracking regexes.
 */
export const hasVideoFileExtension: (
  rawUrl: string | null | undefined,
) => boolean = (rawUrl: string | null | undefined): boolean => {
  if (typeof rawUrl !== "string" || !rawUrl) {
    return false;
  }

  let end: number = rawUrl.length;
  const hashIndex: number = rawUrl.indexOf("#");

  if (hashIndex !== -1 && hashIndex < end) {
    end = hashIndex;
  }

  const queryIndex: number = rawUrl.indexOf("?");

  if (queryIndex !== -1 && queryIndex < end) {
    end = queryIndex;
  }

  const pathPart: string = rawUrl.slice(0, end);
  const lastSlash: number = pathPart.lastIndexOf("/");
  const fileName: string =
    lastSlash === -1 ? pathPart : pathPart.slice(lastSlash + 1);
  const lastDot: number = fileName.lastIndexOf(".");

  if (lastDot <= 0 || lastDot === fileName.length - 1) {
    return false;
  }

  const ext: string = fileName.slice(lastDot + 1).toLowerCase();

  return VIDEO_FILE_EXTENSIONS.includes(ext);
};

/*
 * Parses a Markdown media URL for video markers (`#video` fragment or video
 * file extension) and optional `#width=<px>` sizing.
 */
export const parseMarkdownVideoUrl: (
  rawUrl: string | null | undefined,
) => ParsedMarkdownVideoUrl = (
  rawUrl: string | null | undefined,
): ParsedMarkdownVideoUrl => {
  if (typeof rawUrl !== "string" || !rawUrl) {
    return {
      isVideo: false,
      src: "",
      canonicalUrl: "",
      width: null,
      hasVideoFragment: false,
    };
  }

  const parsedSize: ParsedMarkdownImageSize = parseMarkdownImageSize(rawUrl);
  const canonicalUrl: string = parsedSize.url;
  const width: number | null = parsedSize.width;

  const hashIndex: number = canonicalUrl.indexOf("#");
  let hasVideoFragment: boolean = false;
  let cleanSrc: string = canonicalUrl;

  if (hashIndex !== -1) {
    const base: string = canonicalUrl.slice(0, hashIndex);
    const fragment: string = canonicalUrl.slice(hashIndex + 1);

    if (fragment) {
      const parts: Array<string> = fragment.split("&");
      const kept: Array<string> = [];

      for (const part of parts) {
        if (isVideoFragmentToken(part)) {
          hasVideoFragment = true;
          continue;
        }

        kept.push(part);
      }

      if (hasVideoFragment) {
        cleanSrc = kept.length > 0 ? `${base}#${kept.join("&")}` : base;
      }
    }
  }

  const isVideo: boolean =
    hasVideoFragment ||
    isUploadingVideoPlaceholderUrl(canonicalUrl) ||
    hasVideoFileExtension(cleanSrc);

  return {
    isVideo: isVideo,
    src: cleanSrc,
    canonicalUrl: canonicalUrl,
    width: width,
    hasVideoFragment: hasVideoFragment,
  };
};

export const isMarkdownVideoUrl: (
  rawUrl: string | null | undefined,
) => boolean = (rawUrl: string | null | undefined): boolean => {
  return parseMarkdownVideoUrl(rawUrl).isVideo;
};

/*
 * Appends the `#video` fragment parameter to `rawUrl` if not already present,
 * preserving any existing fragment parameters.
 */
export const withMarkdownVideoFragment: (rawUrl: string) => string = (
  rawUrl: string,
): string => {
  if (!rawUrl) {
    return rawUrl;
  }

  const parsed: ParsedMarkdownVideoUrl = parseMarkdownVideoUrl(rawUrl);

  if (parsed.hasVideoFragment) {
    return rawUrl;
  }

  const hashIndex: number = rawUrl.indexOf("#");

  if (hashIndex === -1) {
    return `${rawUrl}#${MARKDOWN_VIDEO_FRAGMENT_PARAM}`;
  }

  const fragment: string = rawUrl.slice(hashIndex + 1);

  if (!fragment) {
    return `${rawUrl}${MARKDOWN_VIDEO_FRAGMENT_PARAM}`;
  }

  return `${rawUrl}&${MARKDOWN_VIDEO_FRAGMENT_PARAM}`;
};

const normalizeMimeBase: (rawType: string | undefined) => string = (
  rawType: string | undefined,
): string => {
  if (!rawType) {
    return "";
  }

  const semiIndex: number = rawType.indexOf(";");
  const base: string = semiIndex === -1 ? rawType : rawType.slice(0, semiIndex);

  return base.trim().toLowerCase();
};

const getLowerExtension: (name: string | undefined) => string = (
  name: string | undefined,
): string => {
  if (!name) {
    return "";
  }

  const lastDot: number = name.lastIndexOf(".");

  if (lastDot <= 0 || lastDot === name.length - 1) {
    return "";
  }

  return name.slice(lastDot + 1).toLowerCase();
};

/*
 * Resolves a browser File's MIME type to a supported video MimeType, or null
 * when the file is not a supported browser-playable video. Strips codec
 * parameters (e.g. `video/webm;codecs=vp9`) and maps `video/x-m4v` to MP4.
 */
export const resolveVideoMimeType: (file: VideoFileLike) => MimeType | null = (
  file: VideoFileLike,
): MimeType | null => {
  const normalizedType: string = normalizeMimeBase(file.type);

  if (normalizedType) {
    if (normalizedType === "video/x-m4v") {
      return MimeType.mp4;
    }

    if (SUPPORTED_VIDEO_MIME_TYPES.includes(normalizedType as MimeType)) {
      return normalizedType as MimeType;
    }

    /*
     * When the browser supplied a concrete non-generic type (such as
     * `application/pdf` or an unplayable `video/x-msvideo`), respect it rather
     * than guessing from the filename extension.
     */
    if (normalizedType !== "application/octet-stream") {
      return null;
    }
  }

  const ext: string = getLowerExtension(file.name);

  if (
    ext &&
    Object.prototype.hasOwnProperty.call(VIDEO_MIME_BY_EXTENSION, ext)
  ) {
    return VIDEO_MIME_BY_EXTENSION[ext] || null;
  }

  return null;
};

export const isSupportedVideoFile: (file: VideoFileLike) => boolean = (
  file: VideoFileLike,
): boolean => {
  return resolveVideoMimeType(file) !== null;
};
