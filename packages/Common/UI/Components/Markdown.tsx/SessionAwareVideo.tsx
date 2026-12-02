import IconProp from "../../../Types/Icon/IconProp";
import { MARKDOWN_IMAGE_WIDTH_ATTR } from "../../../Utils/Markdown/MarkdownImageSize";
import {
  MARKDOWN_VIDEO_ALT_ATTR,
  MARKDOWN_VIDEO_ATTR,
  MARKDOWN_VIDEO_SRC_ATTR,
  MARKDOWN_VIDEO_TITLE_ATTR,
} from "../../../Utils/Markdown/MarkdownVideo";
import Icon from "../Icon/Icon";
import { Translator } from "../../Utils/TranslateTemplate";
import UserUtil from "../../Utils/User";
import useTranslator from "../../Utils/UseTranslator";
import {
  RefreshSessionFunction,
  getPrivateImageRefreshSession,
  isPrivateImageUrl,
  withCacheBuster,
} from "./SessionAwareImage";
import React, {
  FunctionComponent,
  ReactElement,
  SyntheticEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";

export interface ComponentProps {
  src?: string | undefined;
  canonicalUrl?: string | undefined;
  alt?: string | undefined;
  title?: string | undefined;
  width?: number | null | undefined;
  showLinksAsText?: boolean | undefined;
  style?: React.CSSProperties | undefined;
  refreshSession?: RefreshSessionFunction | undefined;
  isSignedIn?: (() => boolean) | undefined;
  onError?: ((event: SyntheticEvent<HTMLVideoElement>) => void) | undefined;
}

const isSafeVideoHref: (url: string | undefined) => url is string = (
  url: string | undefined,
): url is string => {
  if (!url) {
    return false;
  }

  const trimmed: string = url.trim();

  return (
    trimmed.startsWith("https://") ||
    trimmed.startsWith("http://") ||
    (trimmed.startsWith("/") && !trimmed.startsWith("//"))
  );
};

/*
 * Inline Markdown video player with the same single-shot session refresh as
 * SessionAwareImage: when a private `/file/image/access-token/...` video fails
 * because the session cookie lapsed, refresh once and retry with a cache-buster
 * before falling back to an error card with a direct open link.
 *
 * Uses HTML5 phrasing elements (`<span>`, `<video>`, `<a>`) styled as block
 * boxes so videos inside Markdown `<p>`, `<li>`, or `<blockquote>` nodes stay
 * valid DOM without nesting warnings.
 */
const SessionAwareVideo: FunctionComponent<ComponentProps> = ({
  src,
  canonicalUrl,
  alt,
  title,
  width = null,
  showLinksAsText = false,
  style,
  refreshSession,
  isSignedIn,
  onError,
}: ComponentProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [currentSrc, setCurrentSrc] = useState<string | undefined>(src);
  const [hasFailed, setHasFailed] = useState<boolean>(false);
  const hasRetriedRef: React.MutableRefObject<boolean> = useRef(false);

  // A new video URL gets its own fresh load state and one session retry.
  useEffect(() => {
    setCurrentSrc(src);
    setHasFailed(false);
    hasRetriedRef.current = false;
  }, [src]);

  const handleError: (event: SyntheticEvent<HTMLVideoElement>) => void =
    useCallback(
      (event: SyntheticEvent<HTMLVideoElement>): void => {
        const signedIn: boolean = isSignedIn
          ? isSignedIn()
          : UserUtil.isLoggedIn();

        const refresh: RefreshSessionFunction | null =
          refreshSession || getPrivateImageRefreshSession();

        if (
          !refresh ||
          hasRetriedRef.current ||
          !isPrivateImageUrl(src) ||
          !signedIn
        ) {
          setHasFailed(true);
          onError?.(event);
          return;
        }

        hasRetriedRef.current = true;

        void refresh()
          .then((refreshed: boolean) => {
            if (refreshed && typeof src === "string") {
              setCurrentSrc(withCacheBuster(src, Date.now().toString()));
              return;
            }

            setHasFailed(true);
            onError?.(event);
          })
          .catch(() => {
            setHasFailed(true);
            onError?.(event);
          });
      },
      [src, onError, refreshSession, isSignedIn],
    );

  const labelText: string =
    (alt && alt.trim()) ||
    (title && title.trim()) ||
    translator.translateText("Video") ||
    "Video";
  const openHref: string | null = isSafeVideoHref(currentSrc)
    ? currentSrc
    : isSafeVideoHref(src)
      ? src
      : null;

  const wrapperStyle: React.CSSProperties | undefined =
    width !== null
      ? { ...(style || {}), width: `${width}px`, maxWidth: "100%" }
      : style;

  const dataAttributes: Record<string, string> = {
    [MARKDOWN_VIDEO_ATTR]: "true",
    [MARKDOWN_VIDEO_SRC_ATTR]: canonicalUrl || src || "",
    [MARKDOWN_VIDEO_ALT_ATTR]: alt || "",
  };

  if (title) {
    dataAttributes[MARKDOWN_VIDEO_TITLE_ATTR] = title;
  }

  if (width !== null) {
    dataAttributes[MARKDOWN_IMAGE_WIDTH_ATTR] = String(width);
  }

  return (
    <span
      role="figure"
      aria-label={labelText}
      style={wrapperStyle}
      className="my-3 block w-full max-w-full overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm"
      {...dataAttributes}
    >
      {hasFailed || !currentSrc ? (
        <span
          role="status"
          className="flex flex-col items-center justify-center gap-2 bg-gray-50 px-4 py-8 text-center"
        >
          <span className="flex h-10 w-10 items-center justify-center rounded-full border border-gray-200 bg-white text-gray-500">
            <Icon icon={IconProp.Film} className="h-5 w-5" />
          </span>
          <span className="text-sm font-medium text-gray-700">
            {translator.translateText("Unable to play video.")}
          </span>
          {alt || title ? (
            <span className="max-w-full truncate text-xs text-gray-500">
              {alt || title}
            </span>
          ) : null}
        </span>
      ) : (
        <span className="block bg-black">
          <video
            src={currentSrc}
            controls={true}
            playsInline={true}
            preload="metadata"
            aria-label={labelText}
            title={title}
            onError={handleError}
            className="block max-h-[32rem] w-full bg-black"
          />
        </span>
      )}

      <span
        data-markdown-ignore="true"
        className="flex select-none items-center justify-between gap-3 border-t border-gray-200 bg-gray-50 px-3 py-1.5 text-xs"
      >
        <span className="flex min-w-0 items-center gap-1.5 text-gray-600">
          <Icon
            icon={IconProp.Film}
            className="h-3.5 w-3.5 shrink-0 text-gray-500"
          />
          <span className="truncate font-medium text-gray-700">
            {labelText}
          </span>
        </span>
        {!showLinksAsText && openHref ? (
          <a
            href={openHref}
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex shrink-0 items-center gap-1 rounded font-medium text-indigo-600 hover:text-indigo-700 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          >
            <span>{translator.translateText("Open video")}</span>
            <Icon icon={IconProp.ExternalLink} className="h-3.5 w-3.5" />
          </a>
        ) : null}
      </span>
    </span>
  );
};

export default SessionAwareVideo;
