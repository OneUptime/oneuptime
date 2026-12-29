import "highlight.js/styles/a11y-dark.css";
import React, { FunctionComponent, ReactElement, useMemo, useRef } from "react";
import { LazyLibrary, useLazyLibrary } from "../../Utils/LazyLibrary";
import Icon from "../Icon/Icon";
import IconProp from "../../../Types/Icon/IconProp";
import Clipboard from "../../Utils/Clipboard";
import { Translator } from "../../Utils/TranslateTemplate";
import useClipboardCopy, { ClipboardCopy } from "../../Utils/UseClipboardCopy";
import useTranslator from "../../Utils/UseTranslator";
import {
  CODE_BLOCK_WRAPPED_LINE_INDENT,
  CodeBlockLine,
  getCodeBlockLines,
  splitTextAtSlashBreaks,
} from "./CodeBlockLines";

/*
 * What a code block asks of highlight.js: the trimmed instance in
 * LanguageRegistry, lib/core plus only the languages CodeBlock callers pass
 * (see the audit there), which replaced react-highlight and its 194
 * grammars (~1.5MB).
 */
export interface CodeBlockHighlighter {
  // The name to highlight a language with, or null for plain text.
  resolveRegisteredLanguage: (language: string) => string | null;
  // The code as hljs token markup, escaped before it is wrapped in spans.
  highlight: (code: string, language: string) => string;
}

/*
 * The highlighter loads the first time a code block shows code (#12635).
 * Detail draws its code fields with this component, and tables, lists and
 * a record's card draw their rows and fields through Detail (List, ListRow,
 * ModelDetail). So highlight.js's core and grammars, some 92 KB before
 * compression, came with every page that draws one, whether it showed code
 * or not. Until the highlighter arrives, a code block shows its code plain,
 * in the same box, with the same characters in the same places. It shows
 * in colour once the highlighter is there, and every code block drawn after
 * is in colour from its first frame. A load that fails leaves the code
 * plain, and the next code block drawn asks again (LazyLibrary).
 */
const codeBlockHighlighter: LazyLibrary<CodeBlockHighlighter> =
  new LazyLibrary<CodeBlockHighlighter>(
    async (): Promise<CodeBlockHighlighter> => {
      const registry: typeof import("./LanguageRegistry") = await import(
        "./LanguageRegistry"
      );

      return {
        resolveRegisteredLanguage: registry.resolveRegisteredLanguage,
        highlight: (code: string, language: string): string => {
          return registry.default.highlight(code, {
            language: language,
            ignoreIllegals: true,
          }).value;
        },
      };
    },
  );

// Loads the highlighter, once however many code blocks ask.
export const loadCodeBlockHighlighter: () => Promise<CodeBlockHighlighter> =
  (): Promise<CodeBlockHighlighter> => {
    return codeBlockHighlighter.load();
  };

export interface ComponentProps {
  code: string | ReactElement;
  language: string;
  maxHeight?: string | undefined;
  showCopyButton?: boolean | undefined;
  /*
   * Wrap a line too long for the box instead of scrolling it sideways, and
   * keep the text clear of the copy button: for a snippet of a line or two
   * that people read whole and copy - an address, an ID, an embed code -
   * not for a program, whose lines read best as written. The rest of a
   * wrapped line is indented under its start (CodeBlockLines), so it never
   * reads as a line of its own.
   */
  wrapLongLines?: boolean | undefined;
}

/*
 * The code's own font for every token in it. Every frontend's index.ejs
 * draws every element in Inter (`* { font-family: Inter, ... }`), and a
 * rule that matches an element beats the font it would inherit, so
 * highlight.js's token spans - a JSON key, an HTML attribute - were drawn
 * in Inter between the code font's braces and spaces.
 */
export const CODE_BLOCK_TOKEN_FONT_CLASS_NAME: string =
  "[&_*]:[font-family:inherit]";

/*
 * A long line wraps, anywhere it must, and stops short of the copy button.
 * The gutter is important: the highlight theme's own .hljs padding comes
 * after the utilities and would take it back.
 */
export const CODE_BLOCK_WRAP_CLASS_NAME: string =
  "whitespace-pre-wrap break-words";
export const CODE_BLOCK_COPY_BUTTON_GUTTER_CLASS_NAME: string = "!pr-14";

/*
 * How far the copy button, 32px tall, stands from the top of its block. A
 * block of one line is 39px tall: at top-2 the button reached past its end.
 */
export function getCopyButtonTopClassName(code: string): string {
  return code.trimEnd().includes("\n") ? "top-2" : "top-1";
}

/*
 * Each line of wrapped code is a block of its own, with a hanging indent:
 * its first row starts where the line does, and the rows it wraps onto
 * start CODE_BLOCK_WRAPPED_LINE_INDENT characters past the spaces it
 * starts with. Every line but the last keeps its line break, so the text
 * of the code - what a selection copies - is the code as written.
 */
export const CODE_BLOCK_LINE_CLASS_NAME: string = "block";

export function getCodeBlockLineStyle(
  leadingSpaces: number,
): React.CSSProperties {
  const indent: number = leadingSpaces + CODE_BLOCK_WRAPPED_LINE_INDENT;

  return {
    paddingInlineStart: `${indent}ch`,
    textIndent: `-${indent}ch`,
  };
}

/*
 * The copy button says "Copied!" (a green tick) only once the code is on the
 * clipboard. It used to say so whatever happened, and on a page served over
 * plain http - where the browser has no clipboard API - the click threw
 * instead (issue #5132). When the browser refuses, it says "Copy failed" (a
 * red alert) and selects the code, to copy by hand.
 */
const CodeBlock: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const clipboard: ClipboardCopy = useClipboardCopy();
  const copied: boolean = clipboard.isCopied;
  const failed: boolean = clipboard.isFailed;
  const codeRef: React.RefObject<HTMLElement> = useRef<HTMLElement>(null);

  const handleCopy: () => Promise<void> = async (): Promise<void> => {
    if (typeof props.code !== "string") {
      return;
    }

    const hasCopied: boolean = await clipboard.copy(props.code);

    if (!hasCopied) {
      Clipboard.selectForManualCopy(codeRef.current);
    }
  };

  let copyTitle: string =
    translator.translateText("Copy to clipboard") || "Copy to clipboard";

  if (copied) {
    copyTitle = translator.translateText("Copied!") || "Copied!";
  } else if (failed) {
    copyTitle = translator.translateText("Copy failed") || "Copy failed";
  }

  const maxHeight: string = props.maxHeight || "500px";
  const showCopyButton: boolean = props.showCopyButton !== false;

  // The highlighter, once it is there; a ReactElement child loads nothing.
  const highlighter: CodeBlockHighlighter | null = useLazyLibrary(
    codeBlockHighlighter,
    typeof props.code === "string",
  );

  /*
   * react-highlight rendered <pre><code className>…</code></pre> and then ran
   * hljs.highlightBlock over the DOM after mount (reading the language from
   * the `language-*` class and adding the theme's `hljs` class). We keep that
   * exact DOM shape but highlight as we render, once the highlighter is
   * there: registered language → hljs token markup (hljs.highlight escapes
   * the source before wrapping it in spans, so the HTML is safe to inject);
   * unregistered language, a ReactElement child, or a highlighter still on
   * its way → plain React-escaped rendering. hljs is never called with an
   * unknown language, so it never logs lookup warnings.
   */
  const registeredLanguage: string | null =
    typeof props.code === "string" && highlighter
      ? highlighter.resolveRegisteredLanguage(props.language)
      : null;

  const highlightedHtml: string | null = useMemo((): string | null => {
    if (typeof props.code !== "string" || !registeredLanguage || !highlighter) {
      return null;
    }

    return highlighter.highlight(props.code, registeredLanguage);
  }, [props.code, registeredLanguage, highlighter]);

  // Wrapped code, line by line: null draws it whole, as code that scrolls.
  const lines: Array<CodeBlockLine> | null =
    useMemo((): Array<CodeBlockLine> | null => {
      if (!props.wrapLongLines || typeof props.code !== "string") {
        return null;
      }

      return getCodeBlockLines(props.code, highlightedHtml);
    }, [props.code, props.wrapLongLines, highlightedHtml]);

  /*
   * `hljs` carries the a11y-dark theme background; react-highlight added it
   * post-mount, we add it up front so there is no unstyled first paint.
   */
  const codeClassName: string = [
    `hljs p-4 language-${props.language} text-sm leading-relaxed`,
    CODE_BLOCK_TOKEN_FONT_CLASS_NAME,
    ...(props.wrapLongLines ? [CODE_BLOCK_WRAP_CLASS_NAME] : []),
    ...(props.wrapLongLines && showCopyButton && typeof props.code === "string"
      ? [CODE_BLOCK_COPY_BUTTON_GUTTER_CLASS_NAME]
      : []),
  ].join(" ");

  /*
   * Code reads left to right on every page (Theme.css lays a <pre> out so
   * on a right-to-left one), and so does its block: on a Persian page the
   * copy button's right-2 would otherwise mean the start of the line and
   * cover the first characters of the code.
   */
  return (
    <div className="relative group" dir="ltr">
      {showCopyButton && typeof props.code === "string" && (
        <button
          onClick={() => {
            void handleCopy();
          }}
          className={`absolute ${getCopyButtonTopClassName(props.code)} right-2 p-2 rounded-md bg-gray-700 hover:bg-gray-600 transition-all hover:opacity-100 focus-visible:opacity-100 group-hover:opacity-100 z-10 ${
            failed
              ? "text-red-300 hover:text-red-200 opacity-100"
              : copied
                ? "text-green-400 opacity-100"
                : "text-gray-300 hover:text-white opacity-70"
          }`}
          title={copyTitle}
          aria-label={copyTitle}
          data-testid="code-block-copy-button"
          data-copy-state={clipboard.status}
          type="button"
        >
          <Icon
            icon={
              copied ? IconProp.Check : failed ? IconProp.Alert : IconProp.Copy
            }
            className="h-4 w-4"
          />
        </button>
      )}
      {showCopyButton && typeof props.code === "string" ? (
        // What the copy did, said to a screen reader.
        <span className="sr-only" role="status">
          {copied || failed ? copyTitle : ""}
        </span>
      ) : (
        <></>
      )}
      <div
        className="overflow-auto rounded-lg border border-gray-700"
        style={{ maxHeight: maxHeight }}
      >
        <pre>
          {lines !== null ? (
            <code ref={codeRef} className={codeClassName}>
              {lines.map((line: CodeBlockLine, index: number): ReactElement => {
                const lineBreak: string = index < lines.length - 1 ? "\n" : "";

                return line.html !== null ? (
                  <span
                    key={index}
                    className={CODE_BLOCK_LINE_CLASS_NAME}
                    style={getCodeBlockLineStyle(line.leadingSpaces)}
                    dangerouslySetInnerHTML={{ __html: line.html + lineBreak }}
                  />
                ) : (
                  <span
                    key={index}
                    className={CODE_BLOCK_LINE_CLASS_NAME}
                    style={getCodeBlockLineStyle(line.leadingSpaces)}
                  >
                    {splitTextAtSlashBreaks(line.text).map(
                      (piece: string, pieceIndex: number): ReactElement => {
                        return (
                          <React.Fragment key={pieceIndex}>
                            {pieceIndex > 0 ? <wbr /> : <></>}
                            {piece}
                          </React.Fragment>
                        );
                      },
                    )}
                    {lineBreak}
                  </span>
                );
              })}
            </code>
          ) : highlightedHtml !== null ? (
            <code
              ref={codeRef}
              className={codeClassName}
              dangerouslySetInnerHTML={{ __html: highlightedHtml }}
            />
          ) : (
            <code ref={codeRef} className={codeClassName}>
              {props.code}
            </code>
          )}
        </pre>
      </div>
    </div>
  );
};

export default CodeBlock;
