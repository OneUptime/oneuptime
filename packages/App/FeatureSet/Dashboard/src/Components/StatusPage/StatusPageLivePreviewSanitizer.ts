import { sanitizeInertPreviewHtml } from "Common/UI/Utils/HtmlSanitizer";

/*
 * Safe preview helpers for StatusPageLivePreview.
 *
 * Custom header/footer HTML and custom CSS are authored by status page owners
 * for their public custom domains. Rendering them inside the Dashboard live
 * preview must never execute scripts, load active embeds, navigate away when
 * clicked, or leak CSS rules outside the preview frame.
 */

const STYLE_TAG_REGEX: RegExp = /<\/?style\b[^>]*>/gi;
const KEYFRAME_STOP_REGEX: RegExp = /^(?:from|to|\d+(?:\.\d+)?%)$/i;
const THEME_DARK_ROOT_SELECTOR_REGEX: RegExp =
  /^(?:html|body|:root)(?:\[data-status-page-theme(?:=[^\]]*)?\])?(?:\[data-status-page-style=[^\]]*\])?\.dark\b/i;
const THEME_LIGHT_ROOT_SELECTOR_REGEX: RegExp =
  /^(?:html|body|:root)(?:\[data-status-page-theme(?:=[^\]]*)?\])(?:\[data-status-page-style=[^\]]*\])?:not\(\.dark\)/i;
const DARK_ROOT_SELECTOR_REGEX: RegExp = /^(?:html|body|:root)?\.dark\b/i;
const ROOT_ELEMENT_SELECTOR_REGEX: RegExp =
  /^(?:html|body|:root)(?:\[data-status-page-theme(?:=[^\]]*)?\])?(?:\[data-status-page-style=[^\]]*\])?(?=[\s>+~.:[#]|$)/i;
const ROOT_ELEMENT_PREFIX_REGEX: RegExp =
  /^(?:html|body|:root)(?:\[data-status-page-theme(?:=[^\]]*)?\])?(?:\[data-status-page-style=[^\]]*\])?/i;
const CSS_ESCAPE_REGEX: RegExp =
  /\\([0-9a-fA-F]{1,6})[ \t\r\n\f]?|\\([^\r\n\f])/g;
const AT_RULE_NAME_REGEX: RegExp = /^@([^\s({;]+)([\s\S]*)$/;
const NESTED_SCOPING_AT_RULES: ReadonlySet<string> = new Set([
  "media",
  "supports",
  "container",
  "layer",
  "starting-style",
]);
const KEYFRAMES_AT_RULES: ReadonlySet<string> = new Set([
  "keyframes",
  "-webkit-keyframes",
]);
const DANGEROUS_VALUE_TOKEN_REGEX: RegExp =
  /(?:expression\s*\(|-moz-binding|behavior\s*:|javascript\s*:|vbscript\s*:|@import\b)/i;
const URL_FUNCTION_REGEX: RegExp =
  /(?:^|[^a-z0-9_-])(?:url|src|image-set|-webkit-image-set)\s*\(/i;
const SAFE_DATA_IMAGE_URL_REGEX: RegExp =
  /^url\(\s*(?:"data:image\/(?:png|jpeg|jpg|gif|webp|avif);base64,[A-Za-z0-9+/=\s]+"|'data:image\/(?:png|jpeg|jpg|gif|webp|avif);base64,[A-Za-z0-9+/=\s]+'|data:image\/(?:png|jpeg|jpg|gif|webp|avif);base64,[A-Za-z0-9+/=]+)\s*\)$/i;
const SINGLE_URL_CALL_REGEX: RegExp =
  /url\(\s*(?:"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|[^)]*)\s*\)/gi;
const FORBIDDEN_PROPERTY_NAMES: ReadonlySet<string> = new Set([
  "behavior",
  "-moz-binding",
]);
const SAFE_CSS_PROPERTY_REGEX: RegExp =
  /^(?:--[A-Za-z0-9_-]+|[a-zA-Z-][a-zA-Z0-9-]*)$/;
const FORBIDDEN_SELECTOR_CHARS_REGEX: RegExp = /[{};@]/;
const FORBIDDEN_COMMENT_OR_ESCAPE_REGEX: RegExp = /\/\*|\*\/|\\/;

function isCssNewline(ch: string): boolean {
  return ch === "\n" || ch === "\r" || ch === "\f";
}

/**
 * Decodes CSS backslash escape sequences (CSS Syntax Level 3 §4.3.7) so
 * obfuscated keywords such as `@\69mport`, `\75rl(...)`, `\68tml`, or
 * `:\72oot` cannot bypass identifier or function checks.
 */
function decodeCssEscapes(input: string): string {
  return input.replace(
    CSS_ESCAPE_REGEX,
    (_match: string, hex?: string, literal?: string): string => {
      if (hex) {
        const codePoint: number = parseInt(hex, 16);
        if (
          !Number.isFinite(codePoint) ||
          codePoint === 0 ||
          codePoint > 0x10ffff ||
          (codePoint >= 0xd800 && codePoint <= 0xdfff)
        ) {
          return "\ufffd";
        }
        return String.fromCodePoint(codePoint);
      }
      return literal || "";
    },
  );
}

/**
 * Strips CSS comments outside of quoted string literals, replacing each
 * comment with a single space so comments cannot smuggle delimiters or split
 * tokens across parser stages.
 */
function stripCssComments(css: string): string {
  let out: string = "";
  let i: number = 0;
  let quote: string = "";

  while (i < css.length) {
    const ch: string = css[i]!;

    if (quote) {
      out += ch;
      if (ch === "\\" && i + 1 < css.length) {
        out += css[i + 1]!;
        i += 2;
        continue;
      }
      if (ch === quote || isCssNewline(ch)) {
        quote = "";
      }
      i += 1;
      continue;
    }

    if (ch === '"' || ch === "'") {
      quote = ch;
      out += ch;
      i += 1;
      continue;
    }

    if (ch === "/" && css[i + 1] === "*") {
      const end: number = css.indexOf("*/", i + 2);
      if (end === -1) {
        break;
      }
      out += " ";
      i = end + 2;
      continue;
    }

    out += ch;
    i += 1;
  }

  return out;
}

/**
 * Finds the matching `}` for a `{` at `openIndex` while ignoring braces inside
 * quoted strings and backslash escapes. Returns `-1` when unbalanced.
 */
function findMatchingBrace(css: string, openIndex: number): number {
  let depth: number = 1;
  let i: number = openIndex + 1;
  let quote: string = "";

  while (i < css.length && depth > 0) {
    const ch: string = css[i]!;

    if (quote) {
      if (ch === "\\" && i + 1 < css.length) {
        i += 2;
        continue;
      }
      if (ch === quote || isCssNewline(ch)) {
        quote = "";
      }
      i += 1;
      continue;
    }

    if (ch === "\\" && i + 1 < css.length) {
      i += 2;
      continue;
    }

    if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === "{") {
      depth += 1;
    } else if (ch === "}") {
      depth -= 1;
      if (depth === 0) {
        return i;
      }
    }

    i += 1;
  }

  return -1;
}

/**
 * Splits `input` by a single-character delimiter at top level (outside quoted
 * strings, parentheses, brackets, and braces).
 */
function splitTopLevel(input: string, delimiter: string): Array<string> {
  const parts: Array<string> = [];
  let start: number = 0;
  let parenDepth: number = 0;
  let bracketDepth: number = 0;
  let braceDepth: number = 0;
  let quote: string = "";

  for (let i: number = 0; i < input.length; i += 1) {
    const ch: string = input[i]!;

    if (quote) {
      if (ch === "\\" && i + 1 < input.length) {
        i += 1;
        continue;
      }
      if (ch === quote || isCssNewline(ch)) {
        quote = "";
      }
      continue;
    }

    if (ch === "\\" && i + 1 < input.length) {
      i += 1;
      continue;
    }

    if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === "(") {
      parenDepth += 1;
    } else if (ch === ")") {
      parenDepth = Math.max(0, parenDepth - 1);
    } else if (ch === "[") {
      bracketDepth += 1;
    } else if (ch === "]") {
      bracketDepth = Math.max(0, bracketDepth - 1);
    } else if (ch === "{") {
      braceDepth += 1;
    } else if (ch === "}") {
      braceDepth = Math.max(0, braceDepth - 1);
    } else if (
      ch === delimiter &&
      parenDepth === 0 &&
      bracketDepth === 0 &&
      braceDepth === 0
    ) {
      parts.push(input.slice(start, i));
      start = i + 1;
    }
  }

  parts.push(input.slice(start));
  return parts;
}

/**
 * Returns true if `text` contains an unquoted `{` or `}` (e.g. a nested rule
 * attempting CSS Nesting scope escape) or an unclosed string literal.
 */
function hasUnquotedBracesOrUnclosedString(text: string): boolean {
  let quote: string = "";

  for (let i: number = 0; i < text.length; i += 1) {
    const ch: string = text[i]!;

    if (quote) {
      if (ch === "\\" && i + 1 < text.length) {
        i += 1;
        continue;
      }
      if (isCssNewline(ch)) {
        return true;
      }
      if (ch === quote) {
        quote = "";
      }
      continue;
    }

    if (ch === "\\" && i + 1 < text.length) {
      i += 1;
      continue;
    }

    if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === "{" || ch === "}") {
      return true;
    }
  }

  return quote !== "";
}

/**
 * Checks whether a CSS value (after escape decoding) references external URLs
 * or unsafe legacy functions. Inline raster `data:image/*;base64,...` URLs
 * remain allowed; all external `url(...)`, `image-set(...)`, and `src(...)`
 * references are rejected to prevent CSS beacon exfiltration and external
 * resource loads inside the authenticated Dashboard.
 */
function isSafeCssValue(rawValue: string): boolean {
  const decoded: string = decodeCssEscapes(rawValue);

  if (
    FORBIDDEN_COMMENT_OR_ESCAPE_REGEX.test(decoded) ||
    DANGEROUS_VALUE_TOKEN_REGEX.test(decoded)
  ) {
    return false;
  }

  if (!URL_FUNCTION_REGEX.test(decoded)) {
    return true;
  }

  /*
   * Strip safe inline raster data-URI `url(...)` calls; if any URL/image-set/src
   * reference remains, block the declaration.
   */
  const withoutSafeUrls: string = decoded.replace(
    SINGLE_URL_CALL_REGEX,
    (match: string): string => {
      if (SAFE_DATA_IMAGE_URL_REGEX.test(match)) {
        return "";
      }
      return match;
    },
  );

  return !URL_FUNCTION_REGEX.test(withoutSafeUrls);
}

/**
 * Sanitizes a CSS declaration block, rejecting nested rules, unbalanced
 * strings, and declarations that perform external requests or legacy script
 * evaluation.
 */
function sanitizeDeclarationBlock(body: string): string {
  const declarations: Array<string> = splitTopLevel(body, ";");
  const safeDeclarations: Array<string> = [];

  for (const rawDecl of declarations) {
    const decl: string = rawDecl.trim();
    if (!decl || hasUnquotedBracesOrUnclosedString(decl)) {
      continue;
    }

    // Find first top-level colon separating property from value.
    let colonIndex: number = -1;
    let quote: string = "";
    for (let i: number = 0; i < decl.length; i += 1) {
      const ch: string = decl[i]!;
      if (quote) {
        if (ch === "\\" && i + 1 < decl.length) {
          i += 1;
          continue;
        }
        if (ch === quote || isCssNewline(ch)) {
          quote = "";
        }
        continue;
      }
      if (ch === '"' || ch === "'") {
        quote = ch;
      } else if (ch === ":") {
        colonIndex = i;
        break;
      }
    }

    if (colonIndex <= 0) {
      continue;
    }

    const rawProperty: string = decl.slice(0, colonIndex).trim();
    const rawValue: string = decl.slice(colonIndex + 1).trim();

    if (!rawProperty || !rawValue) {
      continue;
    }

    const decodedProperty: string = decodeCssEscapes(rawProperty)
      .trim()
      .toLowerCase();
    if (
      !decodedProperty ||
      !SAFE_CSS_PROPERTY_REGEX.test(rawProperty) ||
      !SAFE_CSS_PROPERTY_REGEX.test(decodedProperty) ||
      decodedProperty.startsWith("@") ||
      FORBIDDEN_PROPERTY_NAMES.has(decodedProperty)
    ) {
      continue;
    }

    if (!isSafeCssValue(rawValue)) {
      continue;
    }

    safeDeclarations.push(`${rawProperty}: ${rawValue};`);
  }

  return safeDeclarations.join(" ");
}

/**
 * Sanitizes the body of a `@keyframes` at-rule, allowing only valid keyframe
 * stop selectors (`from`, `to`, percentages) with sanitized declarations.
 */
const WHITESPACE_CHAR_REGEX: RegExp = /\s/;
const BLOCK_SKIP_CHAR_REGEX: RegExp = /[\s;}]/;

function sanitizeKeyframesBody(body: string): string {
  let result: string = "";
  let index: number = 0;

  while (index < body.length) {
    while (index < body.length && WHITESPACE_CHAR_REGEX.test(body[index]!)) {
      index += 1;
    }
    if (index >= body.length) {
      break;
    }

    let openIndex: number = -1;
    let quote: string = "";
    for (let i: number = index; i < body.length; i += 1) {
      const ch: string = body[i]!;
      if (quote) {
        if (ch === "\\" && i + 1 < body.length) {
          i += 1;
          continue;
        }
        if (ch === quote || isCssNewline(ch)) {
          quote = "";
        }
        continue;
      }
      if (ch === '"' || ch === "'") {
        quote = ch;
      } else if (ch === "{") {
        openIndex = i;
        break;
      }
    }

    if (openIndex === -1) {
      break;
    }

    const closeIndex: number = findMatchingBrace(body, openIndex);
    if (closeIndex === -1) {
      break;
    }

    const rawStops: string = body.slice(index, openIndex).trim();
    const stopBody: string = body.slice(openIndex + 1, closeIndex).trim();
    index = closeIndex + 1;

    const validStops: Array<string> = splitTopLevel(rawStops, ",")
      .map((s: string): string => {
        return decodeCssEscapes(s).trim();
      })
      .filter((s: string): boolean => {
        return KEYFRAME_STOP_REGEX.test(s);
      });

    if (validStops.length === 0) {
      continue;
    }

    const safeBody: string = sanitizeDeclarationBlock(stopBody);
    if (safeBody) {
      result += `${validStops.join(", ")} { ${safeBody} } `;
    }
  }

  return result.trim();
}

/**
 * Strips script execution, active embeds, inline event handlers, and
 * unsafe URL schemes from user-supplied HTML via DOMPurify so it can be
 * previewed safely inside the Dashboard split-screen preview.
 */
export function sanitizePreviewHtml(
  rawHtml: string | null | undefined,
): string {
  return sanitizeInertPreviewHtml(rawHtml);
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

  // Strip style-tag breakouts and CSS comments before lexing blocks.
  const cleaned: string = stripCssComments(rawCss.replace(STYLE_TAG_REGEX, ""));

  const scopeSelector: string = `.${data.scopeClass}`;
  const darkScopeSelector: string = `.${data.scopeClass}.${data.darkClass}`;

  const scopeSelectorList: (selectorList: string) => string = (
    selectorList: string,
  ): string => {
    return splitTopLevel(selectorList, ",")
      .map((rawPart: string): string => {
        const part: string = decodeCssEscapes(rawPart).trim();

        if (
          !part ||
          FORBIDDEN_SELECTOR_CHARS_REGEX.test(part) ||
          FORBIDDEN_COMMENT_OR_ESCAPE_REGEX.test(part) ||
          hasUnquotedBracesOrUnclosedString(part)
        ) {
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
            .replace(ROOT_ELEMENT_PREFIX_REGEX, "")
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
   * Walk CSS statements with string- and escape-aware lexing so:
   * - `{`/`}` inside quoted strings (e.g. `content: "{"`) never desync depth;
   * - statement at-rules (`@import`, `@\69mport`, `@charset`, `@namespace`)
   *   are always dropped;
   * - only allowlisted grouping at-rules (`@media`, `@supports`, `@container`,
   *   `@layer`, `@starting-style`) recurse and scope inner rules, while
   *   `@keyframes` keeps sanitized stops and unsafe at-rules (`@scope`,
   *   `@font-face`, `@property`, etc.) are dropped.
   */
  const scopeBlock: (css: string) => string = (css: string): string => {
    let result: string = "";
    let index: number = 0;

    while (index < css.length) {
      while (index < css.length && BLOCK_SKIP_CHAR_REGEX.test(css[index]!)) {
        index += 1;
      }
      if (index >= css.length) {
        break;
      }

      // Scan prelude up to a top-level `{` or `;` (ignoring quoted strings and parens).
      let termIndex: number = -1;
      let termChar: string = "";
      let quote: string = "";
      let parenDepth: number = 0;
      let bracketDepth: number = 0;

      for (let i: number = index; i < css.length; i += 1) {
        const ch: string = css[i]!;
        if (quote) {
          if (ch === "\\" && i + 1 < css.length) {
            i += 1;
            continue;
          }
          if (ch === quote || isCssNewline(ch)) {
            quote = "";
          }
          continue;
        }
        if (ch === "\\" && i + 1 < css.length) {
          i += 1;
          continue;
        }
        if (ch === '"' || ch === "'") {
          quote = ch;
        } else if (ch === "(") {
          parenDepth += 1;
        } else if (ch === ")") {
          parenDepth = Math.max(0, parenDepth - 1);
        } else if (ch === "[") {
          bracketDepth += 1;
        } else if (ch === "]") {
          bracketDepth = Math.max(0, bracketDepth - 1);
        } else if (
          parenDepth === 0 &&
          bracketDepth === 0 &&
          (ch === "{" || ch === ";")
        ) {
          termIndex = i;
          termChar = ch;
          break;
        }
      }

      if (termIndex === -1) {
        break;
      }

      // Statement without a block (e.g. `@import`, `@\69mport`, `@charset`, `@namespace`): drop it.
      if (termChar === ";") {
        index = termIndex + 1;
        continue;
      }

      const prelude: string = css.slice(index, termIndex).trim();
      const closeIndex: number = findMatchingBrace(css, termIndex);
      if (closeIndex === -1) {
        break;
      }

      const body: string = css.slice(termIndex + 1, closeIndex).trim();
      index = closeIndex + 1;

      if (!prelude) {
        continue;
      }

      if (prelude.startsWith("@")) {
        const match: RegExpExecArray | null = AT_RULE_NAME_REGEX.exec(prelude);
        if (!match) {
          continue;
        }
        const atName: string = decodeCssEscapes(match[1]!).trim().toLowerCase();
        const atRest: string = match[2] || "";
        const decodedAtRest: string = decodeCssEscapes(atRest);

        if (
          !isSafeCssValue(atRest) ||
          FORBIDDEN_COMMENT_OR_ESCAPE_REGEX.test(decodedAtRest) ||
          hasUnquotedBracesOrUnclosedString(atRest) ||
          hasUnquotedBracesOrUnclosedString(decodedAtRest)
        ) {
          continue;
        }

        if (NESTED_SCOPING_AT_RULES.has(atName)) {
          const scopedInner: string = scopeBlock(body);
          if (scopedInner) {
            result += `@${atName}${atRest} { ${scopedInner} }\n`;
          }
        } else if (KEYFRAMES_AT_RULES.has(atName)) {
          const safeKeyframes: string = sanitizeKeyframesBody(body);
          if (safeKeyframes) {
            result += `@${atName}${atRest} { ${safeKeyframes} }\n`;
          }
        }
        // Drop @scope, @font-face, @property, @page, @import, @charset, @namespace, and unknown at-rules.
      } else {
        const sanitizedBody: string = sanitizeDeclarationBlock(body);
        if (!sanitizedBody) {
          continue;
        }
        const scopedPrelude: string = scopeSelectorList(prelude);
        if (scopedPrelude) {
          result += `${scopedPrelude} { ${sanitizedBody} }\n`;
        }
      }
    }

    return result.trim();
  };

  return scopeBlock(cleaned);
}
