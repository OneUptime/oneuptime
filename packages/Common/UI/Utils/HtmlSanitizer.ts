import DOMPurify from "dompurify";

const PREVIEW_FORBIDDEN_TAGS: Array<string> = [
  "script",
  "style",
  "iframe",
  "object",
  "embed",
  "applet",
  "base",
  "meta",
  "link",
  "form",
  "input",
  "button",
  "textarea",
  "select",
  "option",
  "optgroup",
  "fieldset",
  "svg",
  "math",
  "template",
  "noscript",
  "portal",
  "audio",
  "video",
  "source",
  "track",
];

const PREVIEW_FORBIDDEN_ATTRS: Array<string> = [
  "style",
  "target",
  "action",
  "formaction",
  "srcdoc",
  "xlink:href",
  "xmlns",
  "ping",
];

const SAFE_URL_SCHEME_REGEX: RegExp = /^(?:https?:|mailto:|tel:|#|\/(?!\/))/i;

function isSafePreviewUrl(rawValue: string): boolean {
  /*
   * Strip ASCII control characters and whitespace before scheme inspection so
   * obfuscated schemes like "java\tscript:" or "&#x09;javascript:" cannot pass.
   */
  let normalized: string = "";
  for (let i: number = 0; i < rawValue.length; i++) {
    const code: number = rawValue.charCodeAt(i);
    if (code > 0x20 && code !== 0x7f) {
      normalized += rawValue[i]!;
    }
  }

  if (!normalized) {
    return false;
  }

  /*
   * Relative paths without an explicit scheme (e.g. "logo.png", "assets/a.png")
   * are safe only when they contain no ":" before the first "/", "?", or "#".
   */
  const firstDelimiterIndex: number = normalized.search(/[/?#]/);
  const colonIndex: number = normalized.indexOf(":");

  if (
    colonIndex === -1 ||
    (firstDelimiterIndex !== -1 && colonIndex > firstDelimiterIndex)
  ) {
    return !normalized.startsWith("//");
  }

  return SAFE_URL_SCHEME_REGEX.test(normalized);
}

let previewPurifier: typeof DOMPurify | null = null;

function getPreviewPurifier(): typeof DOMPurify | null {
  if (typeof window === "undefined") {
    return null;
  }

  if (!previewPurifier) {
    const purifier: typeof DOMPurify = DOMPurify(window);

    /*
     * Normalize unsafe hrefs to "#" and strip unsafe src/poster values BEFORE
     * DOMPurify's own protocol checks run (never using forceKeepAttr), so
     * DOMPurify remains the final authoritative gate on every kept attribute.
     */
    purifier.addHook("beforeSanitizeAttributes", (node: Element): void => {
      if (typeof node.hasAttribute !== "function") {
        return;
      }

      if (node.hasAttribute("href")) {
        const href: string = node.getAttribute("href") || "";
        if (!isSafePreviewUrl(href)) {
          node.setAttribute("href", "#");
        }
      }

      if (node.hasAttribute("src")) {
        const src: string = node.getAttribute("src") || "";
        if (!isSafePreviewUrl(src)) {
          node.removeAttribute("src");
        }
      }

      if (node.hasAttribute("poster")) {
        const poster: string = node.getAttribute("poster") || "";
        if (!isSafePreviewUrl(poster)) {
          node.removeAttribute("poster");
        }
      }
    });

    previewPurifier = purifier;
  }

  return previewPurifier;
}

/**
 * Sanitizes tenant-authored HTML for inert preview rendering inside the
 * Dashboard. Uses DOMPurify with a strict HTML-only profile (no SVG/MathML,
 * no scripts/styles/embeds/forms/event handlers, and neutralized unsafe URLs).
 * Fails closed to an empty string when no DOM window is available.
 */
export function sanitizeInertPreviewHtml(
  rawHtml: string | null | undefined,
): string {
  if (!rawHtml || !rawHtml.trim()) {
    return "";
  }

  const purifier: typeof DOMPurify | null = getPreviewPurifier();

  if (!purifier) {
    return "";
  }

  return purifier
    .sanitize(rawHtml, {
      USE_PROFILES: { html: true },
      FORBID_TAGS: PREVIEW_FORBIDDEN_TAGS,
      FORBID_ATTR: PREVIEW_FORBIDDEN_ATTRS,
      ALLOW_DATA_ATTR: false,
      ALLOW_UNKNOWN_PROTOCOLS: false,
    })
    .trim();
}
