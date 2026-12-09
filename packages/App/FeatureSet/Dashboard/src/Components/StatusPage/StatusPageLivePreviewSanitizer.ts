/*
 * Safe preview helpers for StatusPageLivePreview.
 *
 * Custom header/footer HTML and custom CSS are authored by status page owners
 * for their public custom domains. Rendering them inside the Dashboard live
 * preview must never execute scripts, load active embeds, navigate away when
 * clicked, or leak CSS rules outside the preview frame.
 */

const DANGEROUS_TAG_PAIRS: ReadonlyArray<string> = [
  "script",
  "style",
  "iframe",
  "object",
  "embed",
  "applet",
  "base",
  "meta",
  "link",
];

const KEYFRAME_STOP_REGEX: RegExp = /^(?:from|to|\d+(?:\.\d+)?%)$/i;
const THEME_DARK_ROOT_SELECTOR_REGEX: RegExp =
  /^(?:html|body|:root)(?:\[data-status-page-theme(?:=[^\]]*)?\])?(?:\[data-status-page-style=[^\]]*\])?\.dark\b/i;
const THEME_LIGHT_ROOT_SELECTOR_REGEX: RegExp =
  /^(?:html|body|:root)(?:\[data-status-page-theme(?:=[^\]]*)?\])(?:\[data-status-page-style=[^\]]*\])?:not\(\.dark\)/i;
const DARK_ROOT_SELECTOR_REGEX: RegExp = /^(?:html|body|:root)?\.dark\b/i;
const ROOT_ELEMENT_SELECTOR_REGEX: RegExp =
  /^(?:html|body|:root)(?:\[data-status-page-theme(?:=[^\]]*)?\])?(?:\[data-status-page-style=[^\]]*\])?(?=[\s>+~.:[#]|$)/i;
const NESTED_AT_RULE_REGEX: RegExp = /^@(?:media|supports|container|layer)\b/i;

/**
 * Strips script execution, active embeds, inline event handlers, and
 * javascript:/vbscript:/data:text/html URLs from user-supplied HTML so it
 * can be previewed safely inside the Dashboard split-screen preview.
 */
export function sanitizePreviewHtml(
  rawHtml: string | null | undefined,
): string {
  if (!rawHtml || !rawHtml.trim()) {
    return "";
  }

  let html: string = rawHtml;

  // Strip paired dangerous elements and their contents.
  for (const tag of DANGEROUS_TAG_PAIRS) {
    const paired: RegExp = new RegExp(
      `<${tag}\\b[^>]*>[\\s\\S]*?<\\/${tag}\\s*>`,
      "gi",
    );
    const selfClosing: RegExp = new RegExp(`<${tag}\\b[^>]*\\/?>`, "gi");
    html = html.replace(paired, "").replace(selfClosing, "");
  }

  // Strip inline event handlers (onclick=..., onerror=..., onload=..., etc.).
  html = html.replace(/\s+on[a-z]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, "");

  // Neutralize dangerous URI schemes in href, src, action, formaction, xlink:href.
  html = html.replace(
    /\b(href|src|action|formaction|xlink:href)\s*=\s*(?:"\s*(?:javascript|vbscript|data\s*:\s*text\/html)[^"]*"|'\s*(?:javascript|vbscript|data\s*:\s*text\/html)[^']*'|(?:javascript|vbscript):[^\s>]*)/gi,
    '$1="#"',
  );

  // Remove target="_blank" / form actions so clicks remain inert inside preview.
  html = html.replace(/\s+target\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, "");

  return html.trim();
}

/**
 * Prefixes CSS selectors so custom CSS applies strictly inside the preview
 * container and never leaks into the rest of the Dashboard.
 *
 * Also maps `html.dark` / `:root.dark` / `.dark` prefixes onto
 * `.${scopeClass}.${darkClass}` so owners can preview dark-theme overrides
 * live using the preview frame's Light / Dark toggle.
 */
export function scopePreviewCss(data: {
  rawCss: string | null | undefined;
  scopeClass: string;
  darkClass: string;
}): string {
  const rawCss: string = (data.rawCss || "").trim();

  if (!rawCss) {
    return "";
  }

  // Strip style-tag breakouts and external @import rules.
  const cleaned: string = rawCss
    .replace(/<\/?style\b[^>]*>/gi, "")
    .replace(/@import\b[^;]*;?/gi, "");

  const scopeSelector: string = `.${data.scopeClass}`;
  const darkScopeSelector: string = `.${data.scopeClass}.${data.darkClass}`;

  const scopeSelectorList: (selectorList: string) => string = (
    selectorList: string,
  ): string => {
    return selectorList
      .split(",")
      .map((rawPart: string): string => {
        const part: string = rawPart.trim();

        if (!part) {
          return "";
        }

        // Preserve keyframe stop selectors (from, to, 50%).
        if (KEYFRAME_STOP_REGEX.test(part)) {
          return part;
        }

        // Map html[data-status-page-theme].dark / html.dark / :root.dark / .dark to the dark preview root.
        if (
          THEME_DARK_ROOT_SELECTOR_REGEX.test(part) ||
          DARK_ROOT_SELECTOR_REGEX.test(part)
        ) {
          const rest: string = part
            .replace(THEME_DARK_ROOT_SELECTOR_REGEX, "")
            .replace(DARK_ROOT_SELECTOR_REGEX, "")
            .trim();
          return rest ? `${darkScopeSelector} ${rest}` : darkScopeSelector;
        }

        // Map html[data-status-page-theme]:not(.dark) to the light preview root.
        if (THEME_LIGHT_ROOT_SELECTOR_REGEX.test(part)) {
          const rest: string = part
            .replace(THEME_LIGHT_ROOT_SELECTOR_REGEX, "")
            .trim();
          const lightRoot: string = `${scopeSelector}:not(.${data.darkClass})`;
          return rest ? `${lightRoot} ${rest}` : lightRoot;
        }

        // Map html / body / :root selectors (including [data-status-page-theme]) onto the preview root itself.
        if (ROOT_ELEMENT_SELECTOR_REGEX.test(part)) {
          const rest: string = part
            .replace(
              /^(?:html|body|:root)(?:\[data-status-page-theme(?:=[^\]]*)?\])?(?:\[data-status-page-style=[^\]]*\])?/i,
              "",
            )
            .trim();
          return rest ? `${scopeSelector} ${rest}` : scopeSelector;
        }

        return `${scopeSelector} ${part}`;
      })
      .filter((part: string): boolean => {
        return part.length > 0;
      })
      .join(", ");
  };

  /*
   * Walk CSS blocks cleanly so @media / @supports wrappers scope their inner
   * rules while @keyframes keeps its stop percentages untouched.
   */
  const scopeBlock: (css: string) => string = (css: string): string => {
    let result: string = "";
    let index: number = 0;

    while (index < css.length) {
      // Preserve whitespace and comments.
      if (css.startsWith("/*", index)) {
        const endComment: number = css.indexOf("*/", index + 2);
        if (endComment === -1) {
          break;
        }
        index = endComment + 2;
        continue;
      }

      const openBrace: number = css.indexOf("{", index);
      if (openBrace === -1) {
        break;
      }

      const prelude: string = css.slice(index, openBrace).trim();

      // Find matching closing brace.
      let depth: number = 1;
      let cursor: number = openBrace + 1;
      while (cursor < css.length && depth > 0) {
        if (css[cursor] === "{") {
          depth += 1;
        } else if (css[cursor] === "}") {
          depth -= 1;
        }
        cursor += 1;
      }

      const body: string = css.slice(openBrace + 1, cursor - 1).trim();
      index = cursor;

      if (!prelude) {
        continue;
      }

      if (prelude.startsWith("@")) {
        if (NESTED_AT_RULE_REGEX.test(prelude)) {
          result += `${prelude} { ${scopeBlock(body)} }\n`;
        } else {
          // @keyframes, @font-face, etc.
          result += `${prelude} { ${body} }\n`;
        }
      } else {
        const scopedPrelude: string = scopeSelectorList(prelude);
        if (scopedPrelude) {
          result += `${scopedPrelude} { ${body} }\n`;
        }
      }
    }

    return result.trim();
  };

  return scopeBlock(cleaned);
}
