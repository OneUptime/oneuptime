import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
} from "react";
// https://github.com/remarkjs/react-markdown
import ReactMarkdown, { Components, Options } from "react-markdown";
// https://github.com/remarkjs/remark-gfm
import remarkGfm from "remark-gfm";
import { sanitizeDiagramSvg } from "./DiagramSanitizer";
import { setDiagramLabelDirections } from "./DiagramLabelDirection";
import { PrismLanguageDefinition, withFlagsOfSeveralWords } from "./BashFlags";
/*
 * @types/react-syntax-highlighter declares every deep subpath below as ambient
 * `declare module` blocks inside its single index.d.ts, and that file only enters the
 * program when something resolves the bare specifier. Nothing else does, so without
 * this line the deep imports fall back to untyped .js and every one of them errors
 * TS7016. `import type` is erased at emit, so the deep imports below still tree-shake;
 * importing the barrel as a value would drag in highlight.js and the full language set.
 */
import type {} from "react-syntax-highlighter";
import SyntaxHighlighter from "react-syntax-highlighter/dist/esm/prism-light";
import { vscDarkPlus } from "react-syntax-highlighter/dist/esm/styles/prism";
import javascript from "react-syntax-highlighter/dist/esm/languages/prism/javascript";
import typescript from "react-syntax-highlighter/dist/esm/languages/prism/typescript";
import jsx from "react-syntax-highlighter/dist/esm/languages/prism/jsx";
import tsx from "react-syntax-highlighter/dist/esm/languages/prism/tsx";
import python from "react-syntax-highlighter/dist/esm/languages/prism/python";
import bash from "react-syntax-highlighter/dist/esm/languages/prism/bash";
import json from "react-syntax-highlighter/dist/esm/languages/prism/json";
import yaml from "react-syntax-highlighter/dist/esm/languages/prism/yaml";
import sql from "react-syntax-highlighter/dist/esm/languages/prism/sql";
import go from "react-syntax-highlighter/dist/esm/languages/prism/go";
import java from "react-syntax-highlighter/dist/esm/languages/prism/java";
import css from "react-syntax-highlighter/dist/esm/languages/prism/css";
import markup from "react-syntax-highlighter/dist/esm/languages/prism/markup";
import markdown from "react-syntax-highlighter/dist/esm/languages/prism/markdown";
import docker from "react-syntax-highlighter/dist/esm/languages/prism/docker";
import rust from "react-syntax-highlighter/dist/esm/languages/prism/rust";
import c from "react-syntax-highlighter/dist/esm/languages/prism/c";
import cpp from "react-syntax-highlighter/dist/esm/languages/prism/cpp";
import csharp from "react-syntax-highlighter/dist/esm/languages/prism/csharp";
import ruby from "react-syntax-highlighter/dist/esm/languages/prism/ruby";
import php from "react-syntax-highlighter/dist/esm/languages/prism/php";
import graphql from "react-syntax-highlighter/dist/esm/languages/prism/graphql";
import http from "react-syntax-highlighter/dist/esm/languages/prism/http";
import hcl from "react-syntax-highlighter/dist/esm/languages/prism/hcl";

SyntaxHighlighter.registerLanguage("javascript", javascript);
SyntaxHighlighter.registerLanguage("js", javascript);
SyntaxHighlighter.registerLanguage("typescript", typescript);
SyntaxHighlighter.registerLanguage("ts", typescript);
SyntaxHighlighter.registerLanguage("jsx", jsx);
SyntaxHighlighter.registerLanguage("tsx", tsx);
SyntaxHighlighter.registerLanguage("python", python);
// Flags such as --incident-severity-id coloured as --json is (BashFlags).
const bashWithFlags: PrismLanguageDefinition = withFlagsOfSeveralWords(bash);

SyntaxHighlighter.registerLanguage("bash", bashWithFlags);
SyntaxHighlighter.registerLanguage("shell", bashWithFlags);
SyntaxHighlighter.registerLanguage("json", json);
SyntaxHighlighter.registerLanguage("yaml", yaml);
SyntaxHighlighter.registerLanguage("yml", yaml);
SyntaxHighlighter.registerLanguage("sql", sql);
SyntaxHighlighter.registerLanguage("go", go);
SyntaxHighlighter.registerLanguage("java", java);
SyntaxHighlighter.registerLanguage("css", css);
SyntaxHighlighter.registerLanguage("markup", markup);
SyntaxHighlighter.registerLanguage("html", markup);
SyntaxHighlighter.registerLanguage("xml", markup);
SyntaxHighlighter.registerLanguage("markdown", markdown);
SyntaxHighlighter.registerLanguage("md", markdown);
SyntaxHighlighter.registerLanguage("docker", docker);
SyntaxHighlighter.registerLanguage("dockerfile", docker);
SyntaxHighlighter.registerLanguage("rust", rust);
SyntaxHighlighter.registerLanguage("c", c);
SyntaxHighlighter.registerLanguage("cpp", cpp);
SyntaxHighlighter.registerLanguage("csharp", csharp);
SyntaxHighlighter.registerLanguage("ruby", ruby);
SyntaxHighlighter.registerLanguage("php", php);
SyntaxHighlighter.registerLanguage("graphql", graphql);
SyntaxHighlighter.registerLanguage("http", http);
// Terraform configuration (the Developer > Terraform pages).
SyntaxHighlighter.registerLanguage("hcl", hcl);
SyntaxHighlighter.registerLanguage("terraform", hcl);
SyntaxHighlighter.registerLanguage("tf", hcl);
import SessionAwareImage from "./SessionAwareImage";
import SessionAwareVideo from "./SessionAwareVideo";
import {
  MARKDOWN_IMAGE_WIDTH_ATTR,
  ParsedMarkdownImageSize,
  parseMarkdownImageSize,
} from "../../../Utils/Markdown/MarkdownImageSize";
import {
  ParsedMarkdownVideoUrl,
  parseMarkdownVideoUrl,
} from "../../../Utils/Markdown/MarkdownVideo";
import {
  HeldBackViewerText,
  MAX_DRAWN_DIAGRAM_LENGTH,
  MAX_HIGHLIGHTED_CODE_LENGTH,
  SHOWN_AS_IT_IS_ATTRIBUTE,
  holdBackForViewer,
  rehypeLimitHighlighting,
  rehypePutBackHeldText,
  remarkPutBackHeldUrls,
} from "./MarkdownViewerOverLongText";
import { markdownUrlTransform } from "./MarkdownUrlTransform";
import {
  getShownMarkdownReadingDirection,
  rehypeBlocksReadTheirOwnWay,
} from "./MarkdownReadingDirection";
import { ReadingDirection } from "../../../Types/ReadingDirection";
import MarkdownLink, { MARKDOWN_LINK_TEXT_CLASS_NAME } from "./MarkdownLink";
import MarkdownBlockquote, { useMarkdownTextClassName } from "./MarkdownQuote";
import { remarkMarkdownCallouts } from "./MarkdownCallouts";
import OneUptimeDate from "../../../Types/Date";
import BreakableName from "../BreakableName/BreakableName";
import { Theme, useTheme } from "../../Utils/Theme";
import {
  translateTemplate,
  translateText,
  Translator,
} from "../../Utils/TranslateTemplate";
import Clipboard from "../../Utils/Clipboard";
import useClipboardCopy, { ClipboardCopy } from "../../Utils/UseClipboardCopy";
import useTranslator from "../../Utils/UseTranslator";
import {
  InlineReferenceTransformOptions,
  MARKDOWN_INLINE_REFERENCE_COMPONENTS,
  MarkdownInlineReferenceContext,
  MarkdownInlineReferenceRenderers,
  remarkInlineReferences,
} from "./InlineReferences";

/*
 * ISO 8601 timestamps produced by OneUptimeDate.toString() — the
 * backend-generated root cause markdown inline-codes every timestamp so
 * we can localize it here without needing a custom markdown plugin.
 * Matches e.g. "2026-04-20T11:21:00.000Z" (Z-terminated, with ms).
 */
const ISO_8601_REGEX: RegExp =
  /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,6})?Z$/;

/*
 * mermaid is by far the heaviest dependency of this component - about 700KB
 * of chunks before its first diagram, bundled from mermaid's ES module source
 * (Common/UI/esbuild-mermaid.js) - so it is loaded on demand the first time a
 * mermaid fence actually renders. Plain markdown (the overwhelmingly common
 * case) never pays for it: there is no static import and no module-scope
 * initialization. The promise is cached module-wide so multiple diagrams
 * share one load, and theme setup runs only after the load resolves.
 */
type MermaidApi = typeof import("mermaid").default;

let mermaidLoadPromise: Promise<MermaidApi> | null = null;

const loadMermaid: () => Promise<MermaidApi> = (): Promise<MermaidApi> => {
  if (!mermaidLoadPromise) {
    const loadPromise: Promise<MermaidApi> = import("mermaid").then(
      (mermaidModule: { default: MermaidApi }): MermaidApi => {
        return mermaidModule.default;
      },
    );

    mermaidLoadPromise = loadPromise;

    /*
     * A failed chunk load (flaky network, deploy rotating hashed chunk
     * names) must not be cached forever — clear the slot so the next
     * diagram retries the import. The reset rides a side branch of the
     * promise: the original is still returned below, so the caller that
     * triggered this load sees the rejection through its own error path.
     */
    loadPromise.catch((): void => {
      if (mermaidLoadPromise === loadPromise) {
        mermaidLoadPromise = null;
      }
    });
  }
  return mermaidLoadPromise;
};

const initializeMermaid: (mermaid: MermaidApi, theme: Theme) => void = (
  mermaid: MermaidApi,
  theme: Theme,
): void => {
  const isDark: boolean = theme === Theme.Dark;

  mermaid.initialize({
    startOnLoad: false,
    theme: isDark ? "dark" : "default",
    securityLevel: "strict",
    /*
     * A diagram that does not parse throws, and the viewer says so in its
     * place; mermaid draws no "Syntax error" graphic of its own.
     */
    suppressErrorRendering: true,
    fontFamily: "inherit",
    themeVariables: isDark
      ? {
          background: "#111827",
          primaryColor: "#1e3a5f",
          primaryTextColor: "#f8fafc",
          primaryBorderColor: "#38bdf8",
          lineColor: "#94a3b8",
          secondaryColor: "#1e293b",
          tertiaryColor: "#0f172a",
        }
      : {
          background: "#ffffff",
          primaryColor: "#e0f2fe",
          primaryTextColor: "#1e293b",
          primaryBorderColor: "#0ea5e9",
          lineColor: "#64748b",
          secondaryColor: "#f1f5f9",
          tertiaryColor: "#ffffff",
        },
  });
};

/*
 * mermaid draws in a working element of its own and measures every label
 * with the page's layout, so that element must be in the page while it
 * draws. Given no container it appends it to document.body, where - without
 * suppressErrorRendering - it left its "Syntax error in text" graphic for a
 * diagram that did not parse, one more on every redraw. suppressErrorRendering
 * makes mermaid remove that element when parsing or drawing fails; drawing in
 * a container of its own, laid out but never seen and removed when the
 * drawing is done, keeps anything it leaves on any other failure off the page
 * too.
 */
const renderInOwnContainer: (
  mermaid: MermaidApi,
  id: string,
  chart: string,
) => Promise<string> = async (
  mermaid: MermaidApi,
  id: string,
  chart: string,
): Promise<string> => {
  const container: HTMLDivElement = document.createElement("div");
  container.setAttribute("aria-hidden", "true");
  container.style.position = "absolute";
  container.style.top = "0";
  container.style.width = "100%";
  container.style.height = "0";
  container.style.overflow = "hidden";
  container.style.visibility = "hidden";
  container.style.pointerEvents = "none";
  document.body.appendChild(container);

  try {
    const { svg } = await mermaid.render(id, chart, container);
    return svg;
  } finally {
    container.remove();
  }
};

// Mermaid diagram component (exported so tests can exercise the lazy load directly)
export const MermaidDiagram: FunctionComponent<{ chart: string }> = ({
  chart,
}: {
  chart: string;
}) => {
  const containerRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const theme: Theme = useTheme();

  useEffect(() => {
    let isCancelled: boolean = false;

    const renderDiagram: () => Promise<void> = async (): Promise<void> => {
      try {
        /*
         * Dynamic load first; a failed chunk load surfaces through the same
         * error path as a failed render. Theme setup MUST follow the load —
         * there is deliberately no module-scope initialization any more.
         */
        const mermaid: MermaidApi = await loadMermaid();
        if (!containerRef.current || isCancelled) {
          return;
        }
        containerRef.current.innerHTML = "";
        initializeMermaid(mermaid, theme);
        const id: string = `mermaid-${Math.random().toString(36).substr(2, 9)}`;
        const svg: string = await renderInOwnContainer(mermaid, id, chart);
        if (containerRef.current && !isCancelled) {
          // SVG, plus the MathML KaTeX writes for a $$...$$ label.
          containerRef.current.innerHTML = sanitizeDiagramSvg(svg);
          // Each label reads the way it is written (DiagramLabelDirection).
          setDiagramLabelDirections(containerRef.current);
        }
      } catch (error) {
        if (containerRef.current && !isCancelled) {
          const errorMessage: string = String(error);
          const errorEl: HTMLPreElement = document.createElement("pre");
          errorEl.className = "text-red-500";
          errorEl.textContent = translateTemplate(
            "Error rendering diagram: {{error}}",
            { error: errorMessage },
          );
          containerRef.current.innerHTML = "";
          containerRef.current.appendChild(errorEl);
        }
      }
    };
    void renderDiagram();

    return (): void => {
      isCancelled = true;
    };
  }, [chart, theme]);

  return (
    <div
      ref={containerRef}
      className="my-4 flex justify-center bg-white p-4 rounded-lg"
    />
  );
};

export interface ComponentProps {
  text: string;
  /*
   * Hardened rendering for untrusted / LLM-generated content. When true, links
   * render as non-clickable text and images are never fetched — both are
   * neutralized on react-markdown's PARSED tree, so (unlike pre-processing the
   * raw markdown with regexes) no CommonMark syntax trick can smuggle a
   * clickable exfil link or a zero-click tracking pixel through.
   */
  safeMode?: boolean;
  /*
   * Opt-in rendering for citation markers ("[C12]") and incident / alert
   * numbers ("#6954") inside the prose. The callbacks decide what each one
   * becomes (a chip, a link built from database-resolved ids) and return null
   * to leave it as plain text. Unset, the viewer renders exactly as before —
   * no extra remark plugin runs.
   */
  inlineReferences?: MarkdownInlineReferenceRenderers | undefined;
  /*
   * The way the text is read, when whoever wrote it knows: a guide
   * OneUptime words in the reader's language (SetupGuideContent.language)
   * is laid out that language's way, every block of it. Unset, the text
   * and each of its blocks read the way most of their letters do
   * (MarkdownReadingDirection), as a note someone typed: a Persian step
   * naming more English console labels than Persian words was laid out
   * left to right, its numbers on the wrong side.
   */
  readingDirection?: ReadingDirection | undefined;
  /*
   * Every link drawn as it looks, as its words alone: nothing to click and
   * nowhere to go. A dashboard widget's live preview asks for it (issue
   * #6859) - it sits over a board being edited, and a link that left the
   * page would take what is not saved yet with it. Unlike safeMode,
   * everything else - images above all - draws as it does anywhere.
   */
  showLinksAsText?: boolean | undefined;
}

/*
 * Both transforms always run when a caller opts in: an element whose callback
 * is missing renders its plain text, and the citation pass is also what stops
 * a "[C12]: url" definition from turning a citation into a link.
 */
const INLINE_REFERENCE_TRANSFORM_OPTIONS: InlineReferenceTransformOptions = {
  citations: true,
  eventReferences: true,
};

/*
 * The viewer's outer wrapper. Provides the inline reference callbacks to the
 * module-scope reference elements only when the caller opted in, so the
 * default render is unchanged.
 *
 * It lays the text out the way it is written (MarkdownReadingDirection): an
 * English note left to right on a Persian page, as most of its letters
 * read; each of its paragraphs, lists, quotes and tables then reads its own
 * way (rehypeBlocksReadTheirOwnWay).
 */
const MarkdownViewerFrame: FunctionComponent<{
  inlineReferences: MarkdownInlineReferenceRenderers | undefined;
  text: string;
  readingDirection: ReadingDirection | undefined;
  children: ReactNode;
}> = (props: {
  inlineReferences: MarkdownInlineReferenceRenderers | undefined;
  text: string;
  readingDirection: ReadingDirection | undefined;
  children: ReactNode;
}): ReactElement => {
  const frame: ReactElement = (
    <div
      className="max-w-none"
      dir={
        props.readingDirection || getShownMarkdownReadingDirection(props.text)
      }
    >
      {props.children}
    </div>
  );

  if (!props.inlineReferences) {
    return frame;
  }

  return (
    <MarkdownInlineReferenceContext.Provider value={props.inlineReferences}>
      {frame}
    </MarkdownInlineReferenceContext.Provider>
  );
};

// Language display names
const langDisplayNames: Record<string, string> = {
  js: "JavaScript",
  javascript: "JavaScript",
  ts: "TypeScript",
  typescript: "TypeScript",
  jsx: "JSX",
  tsx: "TSX",
  py: "Python",
  python: "Python",
  rb: "Ruby",
  ruby: "Ruby",
  go: "Go",
  java: "Java",
  css: "CSS",
  html: "HTML",
  xml: "XML",
  json: "JSON",
  yaml: "YAML",
  yml: "YAML",
  sql: "SQL",
  bash: "Bash",
  shell: "Shell",
  sh: "Shell",
  dockerfile: "Dockerfile",
  docker: "Dockerfile",
  rust: "Rust",
  cpp: "C++",
  c: "C",
  csharp: "C#",
  php: "PHP",
  graphql: "GraphQL",
  http: "HTTP",
  hcl: "HCL",
  terraform: "Terraform",
  tf: "Terraform",
  markdown: "Markdown",
  md: "Markdown",
};

/*
 * Makes every element inside a code block inherit the block's monospace
 * font, instead of matching index.ejs's `* { font-family: Inter }`.
 */
export const CODE_BLOCK_FONT_CLASS_NAME: string = "[&_*]:[font-family:inherit]";

/*
 * The highlighted code, made again only when the code or its language
 * changes: not each time the note or the list it is in is drawn.
 */
const HighlightedCode: React.MemoExoticComponent<typeof SyntaxHighlighter> =
  React.memo(SyntaxHighlighter);
const CODE_TAG_PROPS: { className: string } = { className: "font-mono" };

// Code block with copy button and language label
const CodeBlock: FunctionComponent<{
  language: string;
  content: string;
  rest: any;
}> = ({
  language,
  content,
  rest,
}: {
  language: string;
  content: string;
  rest: any;
}): ReactElement => {
  const translator: Translator = useTranslator();

  /*
   * "Copied!" only once the code is on the clipboard. On a page served over
   * plain http - a status page or a form on a self-hosted install - the
   * browser has no clipboard API and the click used to throw (issue #5132);
   * the copy goes through the browser's older command there, and when that
   * is refused too the button says "Copy failed" and the code is selected,
   * to copy by hand.
   */
  const clipboard: ClipboardCopy = useClipboardCopy();
  const copied: boolean = clipboard.isCopied;
  const failed: boolean = clipboard.isFailed;
  const copyToClipboard: (text: string) => Promise<boolean> = clipboard.copy;
  const blockRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  const handleCopy: () => void = useCallback((): void => {
    void copyToClipboard(content).then((hasCopied: boolean): void => {
      if (!hasCopied) {
        Clipboard.selectForManualCopy(
          blockRef.current?.querySelector<HTMLElement>("pre") || null,
        );
      }
    });
  }, [content, copyToClipboard]);

  let copyText: string = translator.translateText("Copy") || "Copy";

  if (copied) {
    copyText = translator.translateText("Copied!") || "Copied!";
  } else if (failed) {
    copyText = translator.translateText("Copy failed") || "Copy failed";
  }

  const displayLang: string =
    langDisplayNames[language] ||
    (language ? language.charAt(0).toUpperCase() + language.slice(1) : "");

  /*
   * The highlighter's classes carry no language, so a copy of the rendered
   * note would paste back as spans of plain text. The data attributes tell
   * the editor's paste handler (MarkdownPaste) that this is a code block and
   * in which language, and that the header -- the language label and the
   * Copy button -- is not part of the document.
   *
   * They are on the <pre> the code is in as well as on the block: a copy of
   * part of the block -- a drag over its lines, a triple click -- carries
   * the <pre> around the selected text in every browser, but no <div> above
   * it, so hints on the block alone were lost and the code pasted back as
   * markdown ("# deploy config" a heading). The header cannot be selected at
   * all, so its "Copy" label never lands in a copy's plain text.
   */
  return (
    <div
      ref={blockRef}
      className="relative rounded-lg mt-3 mb-3 overflow-hidden border border-gray-200 shadow-sm"
      data-markdown-code-block="true"
      data-language={language}
    >
      {/* Header bar */}
      <div
        className="flex items-center justify-between px-3 py-1.5 bg-gray-800 border-b border-gray-700 select-none"
        data-markdown-ignore="true"
      >
        <span className="text-[11px] font-medium uppercase tracking-wider text-gray-400 select-none">
          {displayLang}
        </span>
        <button
          onClick={handleCopy}
          className={`inline-flex items-center gap-1.5 px-2 py-0.5 rounded text-xs font-medium transition-all duration-150 border-none cursor-pointer ${
            copied
              ? "text-green-400"
              : failed
                ? "text-red-300 hover:bg-white/10"
                : "text-gray-400 hover:text-gray-200 hover:bg-white/10"
          }`}
          aria-label={translator.translateText("Copy code")}
          data-copy-state={clipboard.status}
          type="button"
        >
          {failed ? (
            <svg
              aria-hidden="true"
              className="w-3.5 h-3.5"
              fill="none"
              stroke="currentColor"
              strokeWidth={2}
              viewBox="0 0 24 24"
            >
              <path
                strokeLinecap="round"
                strokeLinejoin="round"
                d="M12 10.5v3.75m-9.303 3.376C1.83 19.126 2.914 21 4.645 21h14.71c1.73 0 2.813-1.874 1.948-3.374L13.949 4.88c-.866-1.501-3.032-1.501-3.898 0L2.697 17.626zM12 17.25h.007v.008H12v-.008z"
              />
            </svg>
          ) : copied ? (
            <svg
              className="w-3.5 h-3.5"
              fill="none"
              stroke="currentColor"
              strokeWidth={2}
              viewBox="0 0 24 24"
            >
              <path
                strokeLinecap="round"
                strokeLinejoin="round"
                d="M5 13l4 4L19 7"
              />
            </svg>
          ) : (
            <svg
              className="w-3.5 h-3.5"
              fill="none"
              stroke="currentColor"
              strokeWidth={2}
              viewBox="0 0 24 24"
            >
              <rect x="9" y="9" width="13" height="13" rx="2" />
              <path d="M5 15H4a2 2 0 01-2-2V4a2 2 0 012-2h9a2 2 0 012 2v1" />
            </svg>
          )}
          <span aria-live="polite">{copyText}</span>
        </button>
      </div>
      {/*
       * Code content. Every frontend's index.ejs sets `* { font-family:
       * Inter }`, and a rule that matches an element beats what it inherits,
       * so each highlighted token (a <span>) was drawn in Inter: the code was
       * proportional and lined-up code (Terraform's `=`, YAML's indentation,
       * table-like output) came out ragged. Every element inside takes its
       * font from the <code> instead (CODE_BLOCK_FONT_CLASS_NAME); a class
       * selector outranks `*`.
       */}
      <HighlightedCode
        {...rest}
        PreTag="pre"
        data-markdown-code-block="true"
        data-language={language}
        // eslint-disable-next-line react/no-children-prop
        children={content}
        // Code too long to highlight in good time is shown as it is.
        language={
          content.length > MAX_HIGHLIGHTED_CODE_LENGTH ||
          rest[SHOWN_AS_IT_IS_ATTRIBUTE]
            ? "text"
            : language
        }
        style={vscDarkPlus}
        className={`!rounded-none !mt-0 !mb-0 !bg-gray-900 !pt-3 !pb-3 !px-4 text-sm !border-0 ${CODE_BLOCK_FONT_CLASS_NAME}`}
        codeTagProps={CODE_TAG_PROPS}
      />
    </div>
  );
};

/**
 * Render an ISO 8601 timestamp in the viewer's local timezone, with the
 * canonical UTC instant preserved in the `title` for hover/accessibility.
 * Falls back to the raw string if the date fails to parse so we never
 * render "Invalid Date" in a markdown cell.
 */
const LocalTime: FunctionComponent<{ isoValue: string }> = ({
  isoValue,
}: {
  isoValue: string;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const parsed: Date = new Date(isoValue);
  if (isNaN(parsed.getTime())) {
    return (
      <code className="text-xs px-1.5 py-0.5 bg-gray-100 border border-gray-200 rounded text-gray-800 font-mono">
        {isoValue}
      </code>
    );
  }

  // On the clock the reader chose, else 12-hour, as it always read.
  const localFormatted: string = OneUptimeDate.getDateAsLocalFormattedString(
    parsed,
    false,
    OneUptimeDate.getChosen12HourFormatOr(true),
    true,
  );

  return (
    <time
      dateTime={isoValue}
      title={translator.translateTemplate("{{time}} (UTC)", {
        time: isoValue,
      })}
      className="text-xs px-1.5 py-0.5 bg-gray-100 border border-gray-200 rounded text-gray-800 font-mono whitespace-nowrap"
    >
      {localFormatted}
    </time>
  );
};

/*
 * A fenced block's class is "language-" followed by the first word of its
 * info string -- the one class remark gives it. Read from the start of the
 * class, as it is written: searched for anywhere in it, an info string of
 * "-language-mermaid" (class "language--language-mermaid") gave the language
 * "mermaid" too.
 */
const RE_CODE_LANGUAGE: RegExp = /^language-(\w+)/;

/*
 * Whether a code element's class makes it a mermaid diagram: only a fence
 * whose language is exactly "mermaid" is one. The class was searched for
 * "language-mermaid" anywhere, so "```-language-mermaid" drew a diagram --
 * and a diagram's image nodes are fetched as it is drawn, which the server
 * keeps out of a reporter's text by renaming the fences whose language is
 * mermaid, and only those.
 */
const isMermaidCodeClass: (className: unknown) => boolean = (
  className: unknown,
): boolean => {
  return className === "language-mermaid";
};

/*
 * What react-markdown hands a renderer, without the tree node it adds
 * (`node`): spread onto an element, React wrote it out as
 * node="[object Object]".
 */
const withoutTreeNode: (
  props: Record<string, unknown>,
) => Record<string, unknown> = (
  props: Record<string, unknown>,
): Record<string, unknown> => {
  const attributes: Record<string, unknown> = { ...props };
  delete attributes["node"];
  return attributes;
};

/*
 * How many lists deep a list sits. Every level used to draw the same filled
 * disc, so a nested list stood apart from its parent only by its indent. A
 * bulleted list now steps through disc, circle and square -- the browser's
 * own defaults, and how Word and Outlook draw the same list -- and, as in
 * the browser's defaults, a numbered list counts as a level too.
 */
const ListDepthContext: React.Context<number> = React.createContext<number>(0);

const BULLET_STYLES: Array<string> = [
  "list-disc",
  "list-[circle]",
  "list-[square]",
];

const getBulletStyleForDepth: (depth: number) => string = (
  depth: number,
): string => {
  return (
    BULLET_STYLES[Math.min(Math.max(depth, 0), BULLET_STYLES.length - 1)] ||
    "list-disc"
  );
};

const MarkdownBulletList: FunctionComponent<any> = (
  props: any,
): ReactElement => {
  const depth: number = useContext(ListDepthContext);
  return (
    <ListDepthContext.Provider value={depth + 1}>
      <ul
        className={`${getBulletStyleForDepth(depth)} pl-6 mt-0 mb-1`}
        {...withoutTreeNode(props)}
      />
    </ListDepthContext.Provider>
  );
};

const MarkdownNumberedList: FunctionComponent<any> = (
  props: any,
): ReactElement => {
  const depth: number = useContext(ListDepthContext);
  return (
    <ListDepthContext.Provider value={depth + 1}>
      <ol className="list-decimal pl-6 mt-0 mb-1" {...withoutTreeNode(props)} />
    </ListDepthContext.Provider>
  );
};

/*
 * A paragraph. Inside a quote it takes the quote's lighter shade
 * (MarkdownQuote), so a quote reads as somebody's words, in both themes.
 */
const MarkdownParagraph: FunctionComponent<any> = (
  props: any,
): ReactElement => {
  const textClassName: string = useMarkdownTextClassName();

  return (
    <p
      className={`text-sm mt-2 mb-1 ${textClassName} leading-relaxed`}
      {...withoutTreeNode(props)}
    />
  );
};

/*
 * Recursively pull the plain text out of a React children tree. Used to derive
 * an accessible name for task-list checkboxes (WCAG 4.1.2), whose visible label
 * is a sibling text node not otherwise associated with the <input>.
 */
const extractTextFromChildren: (children: unknown) => string = (
  children: unknown,
): string => {
  if (children === null || children === undefined || children === false) {
    return "";
  }
  if (typeof children === "string" || typeof children === "number") {
    return String(children);
  }
  if (Array.isArray(children)) {
    return children
      .map((child: unknown) => {
        return extractTextFromChildren(child);
      })
      .join("");
  }
  if (React.isValidElement(children)) {
    return extractTextFromChildren(
      (children.props as { children?: unknown }).children,
    );
  }
  return "";
};

/*
 * A list item: a task's checkbox named after its text, and inside a quote
 * the quote's lighter shade, as a paragraph takes it.
 */
const MarkdownListItem: FunctionComponent<any> = ({
  children,
  ...props
}: any): ReactElement => {
  const textClassName: string = useMarkdownTextClassName();

  const isTaskItem: boolean =
    typeof props.className === "string" &&
    props.className.includes("task-list-item");

  // Give the task-list checkbox an accessible name from its label text.
  const renderedChildren: any = isTaskItem
    ? React.Children.map(children, (child: any) => {
        if (
          React.isValidElement(child) &&
          (child.type === "input" ||
            (child.props as { type?: string } | null)?.type === "checkbox")
        ) {
          const existingLabel: string | undefined = (
            child.props as { ["aria-label"]?: string }
          )["aria-label"];
          return React.cloneElement(
            child as ReactElement,
            {
              "aria-label":
                existingLabel ||
                extractTextFromChildren(children).trim() ||
                translateText("Task item"),
            } as any,
          );
        }
        return child;
      })
    : children;

  return (
    <li
      className={`text-sm mt-1 mb-1 ${textClassName} leading-relaxed`}
      {...withoutTreeNode(props)}
    >
      {renderedChildren}
    </li>
  );
};

/*
 * Pulls clean tab-separated text out of a rendered markdown <table> so pasting
 * into a spreadsheet, doc, or editor preserves every row and column.
 */
export function extractMarkdownTableTsv(table: HTMLTableElement): string {
  const lines: Array<string> = [];
  const rows: Array<HTMLTableRowElement> = Array.from(
    table.querySelectorAll("tr"),
  );
  for (const row of rows) {
    const cells: Array<HTMLTableCellElement> = Array.from(row.cells);
    if (cells.length === 0) {
      continue;
    }
    lines.push(
      cells
        .map((cell: HTMLTableCellElement): string => {
          return (cell.textContent || "").replace(/\s+/g, " ").trim();
        })
        .join("\t"),
    );
  }
  return lines.join("\n");
}

/*
 * Rendered GFM markdown table: scrolls horizontally inside narrow panels
 * (such as the docked Ask AI pane) instead of hard-clipping columns, and
 * offers a hover/focus "Copy table" control backed by the shared clipboard
 * helper.
 */
const MarkdownTable: FunctionComponent<Record<string, unknown>> = (
  props: Record<string, unknown>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const clipboard: ClipboardCopy = useClipboardCopy();
  const tableRef: React.RefObject<HTMLTableElement> =
    useRef<HTMLTableElement>(null);

  const handleCopyTable: () => void = useCallback((): void => {
    if (!tableRef.current) {
      return;
    }
    const tsv: string = extractMarkdownTableTsv(tableRef.current);
    void clipboard.copy(tsv).then((hasCopied: boolean): void => {
      if (!hasCopied && tableRef.current) {
        Clipboard.selectForManualCopy(tableRef.current);
      }
    });
  }, [clipboard]);

  let copyText: string = translator.translateText("Copy table") || "Copy table";
  if (clipboard.isCopied) {
    copyText = translator.translateText("Copied!") || "Copied!";
  } else if (clipboard.isFailed) {
    copyText = translator.translateText("Copy failed") || "Copy failed";
  }

  const showAlways: boolean = clipboard.isCopied || clipboard.isFailed;

  return (
    <div className="group/table relative mt-4 mb-4 rounded-lg border border-gray-200 shadow-sm">
      <div
        className={`pointer-events-none absolute right-2 top-1.5 z-10 flex justify-end select-none transition-opacity duration-150 ${
          showAlways
            ? "opacity-100"
            : "opacity-100 sm:opacity-0 sm:group-hover/table:opacity-100 sm:group-focus-within/table:opacity-100"
        }`}
        data-markdown-ignore="true"
      >
        <button
          type="button"
          onClick={handleCopyTable}
          data-testid="markdown-table-copy"
          data-copy-state={clipboard.status}
          aria-label={translator.translateText("Copy table")}
          className={`pointer-events-auto inline-flex items-center gap-1 rounded border px-2 py-0.5 text-xs font-medium shadow-sm transition-colors cursor-pointer ${
            clipboard.isCopied
              ? "border-emerald-200 bg-emerald-50 text-emerald-700"
              : clipboard.isFailed
                ? "border-red-200 bg-red-50 text-red-700"
                : "border-gray-200 bg-white/95 text-gray-600 hover:bg-gray-50 hover:text-gray-900"
          }`}
        >
          {clipboard.isFailed ? (
            <svg
              aria-hidden="true"
              className="h-3.5 w-3.5"
              fill="none"
              stroke="currentColor"
              strokeWidth={2}
              viewBox="0 0 24 24"
            >
              <path
                strokeLinecap="round"
                strokeLinejoin="round"
                d="M12 10.5v3.75m-9.303 3.376C1.83 19.126 2.914 21 4.645 21h14.71c1.73 0 2.813-1.874 1.948-3.374L13.949 4.88c-.866-1.501-3.032-1.501-3.898 0L2.697 17.626zM12 17.25h.007v.008H12v-.008z"
              />
            </svg>
          ) : clipboard.isCopied ? (
            <svg
              aria-hidden="true"
              className="h-3.5 w-3.5"
              fill="none"
              stroke="currentColor"
              strokeWidth={2}
              viewBox="0 0 24 24"
            >
              <path
                strokeLinecap="round"
                strokeLinejoin="round"
                d="M5 13l4 4L19 7"
              />
            </svg>
          ) : (
            <svg
              aria-hidden="true"
              className="h-3.5 w-3.5"
              fill="none"
              stroke="currentColor"
              strokeWidth={2}
              viewBox="0 0 24 24"
            >
              <rect x="9" y="9" width="13" height="13" rx="2" />
              <path d="M5 15H4a2 2 0 01-2-2V4a2 2 0 012-2h9a2 2 0 012 2v1" />
            </svg>
          )}
          <span aria-live="polite">{copyText}</span>
        </button>
      </div>
      <div
        className="overflow-x-auto overscroll-x-contain rounded-lg"
        data-testid="markdown-table-scroll"
      >
        <table
          ref={tableRef}
          className="min-w-full table-auto border-collapse text-sm"
          {...withoutTreeNode(props)}
        />
      </div>
    </div>
  );
};

const MarkdownViewer: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  // Captured here because the component overrides below shadow `props`.
  const safeMode: boolean = props.safeMode === true;
  const showLinksAsText: boolean = props.showLinksAsText === true;
  const inlineReferences: MarkdownInlineReferenceRenderers | undefined =
    props.inlineReferences;

  /*
   * Memoised so the renderer identities only change with the options they
   * close over. An inline object gave every overridden tag (p, li, strong...)
   * a new component type on each re-render, which remounted its whole subtree:
   * a focused inline reference chip lost focus and CodeBlock's copied state
   * reset whenever the parent re-rendered.
   */
  const hasInlineReferences: boolean = Boolean(inlineReferences);

  /*
   * Text too long for the parser - a response body or a log of megabytes -
   * is held back before it reads the text, and put back, as text, in what
   * it renders (MarkdownViewerOverLongText).
   */
  const heldBack: HeldBackViewerText = useMemo((): HeldBackViewerText => {
    return holdBackForViewer(props.text);
  }, [props.text]);

  const components: Components = useMemo((): Components => {
    return {
      /*
       * Custom reference tags first, so nothing in that map could ever
       * shadow the safe a/img/code renderers below (it only holds the
       * oneuptime-* tag names: the two references and their group).
       */
      ...(hasInlineReferences
        ? (MARKDOWN_INLINE_REFERENCE_COMPONENTS as Components)
        : {}),
      // because tailwind does not supply <h1 ... /> styles https://tailwindcss.com/docs/preflight#headings-are-unstyled
      h1: ({ ...props }: any) => {
        return (
          <h1
            className="text-lg mt-6 mb-3 text-gray-900 font-bold"
            {...withoutTreeNode(props)}
          />
        );
      },
      h2: ({ ...props }: any) => {
        return (
          <h2
            className="text-base mt-6 mb-2 text-gray-900 font-semibold"
            {...withoutTreeNode(props)}
          />
        );
      },
      h3: ({ ...props }: any) => {
        return (
          <h3
            className="text-base mt-4 mb-2 text-gray-900 font-semibold"
            {...withoutTreeNode(props)}
          />
        );
      },
      h4: ({ ...props }: any) => {
        return (
          <h4
            className="text-sm mt-3 mb-2 text-gray-900 font-semibold"
            {...withoutTreeNode(props)}
          />
        );
      },
      h5: ({ ...props }: any) => {
        return (
          <h5
            className="text-sm mt-3 mb-1 text-gray-900 font-medium"
            {...withoutTreeNode(props)}
          />
        );
      },
      h6: ({ ...props }: any) => {
        return (
          <h6
            className="text-sm mt-2 mb-1 text-gray-700 font-medium"
            {...withoutTreeNode(props)}
          />
        );
      },
      p: ({ ...props }: any) => {
        return <MarkdownParagraph {...props} />;
      },
      a: ({ children, ...props }: any) => {
        if (safeMode) {
          // Keep the link text, drop the href: no navigation, no exfil.
          return (
            <span className="underline decoration-dotted text-gray-700 font-medium">
              {children}
            </span>
          );
        }
        if (showLinksAsText) {
          // As the link looks, with nothing to click (showLinksAsText).
          return (
            <span
              className={MARKDOWN_LINK_TEXT_CLASS_NAME}
              data-testid="markdown-link-text"
            >
              {children}
            </span>
          );
        }
        /*
         * A link that leaves the app - another site, an attachment - opens
         * in a tab of its own; one to another page of the app stays in
         * this one (MarkdownLink).
         */
        return <MarkdownLink {...props}>{children}</MarkdownLink>;
      },
      img: ({ alt, src, style, ...props }: any) => {
        const parsedVideo: ParsedMarkdownVideoUrl = parseMarkdownVideoUrl(
          typeof src === "string" ? src : undefined,
        );

        if (safeMode) {
          /*
           * Never emit an <img> or <video> for untrusted content — the browser
           * would fetch its src on render (a zero-click exfil channel). Show
           * the alt text (already plain, React-escaped) instead.
           */
          if (parsedVideo.isVideo) {
            return (
              <span className="text-gray-500 italic">
                {alt
                  ? translateTemplate("[video: {{alt}}]", {
                      alt: String(alt),
                    })
                  : translateText("[video]")}
              </span>
            );
          }

          return alt ? (
            <span className="text-gray-500 italic">
              {translateTemplate("[image: {{alt}}]", { alt: String(alt) })}
            </span>
          ) : null;
        }

        if (parsedVideo.isVideo) {
          const restProps: Record<string, unknown> = withoutTreeNode(props);
          const titleValue: string | undefined =
            typeof restProps["title"] === "string"
              ? restProps["title"]
              : undefined;

          return (
            <SessionAwareVideo
              src={parsedVideo.src}
              canonicalUrl={parsedVideo.canonicalUrl}
              alt={typeof alt === "string" ? alt : undefined}
              title={titleValue}
              width={parsedVideo.width}
              showLinksAsText={showLinksAsText}
              style={style}
            />
          );
        }

        const parsedSize: ParsedMarkdownImageSize | null =
          typeof src === "string" ? parseMarkdownImageSize(src) : null;
        const resolvedSrc: unknown = parsedSize ? parsedSize.url : src;
        const resolvedWidth: number | null = parsedSize
          ? parsedSize.width
          : null;
        const imageStyle: React.CSSProperties | undefined =
          resolvedWidth !== null
            ? { ...(style || {}), width: `${resolvedWidth}px` }
            : style;
        const widthAttr: Record<string, string> =
          resolvedWidth !== null
            ? { [MARKDOWN_IMAGE_WIDTH_ATTR]: String(resolvedWidth) }
            : {};
        return (
          <SessionAwareImage
            className="max-w-full h-auto rounded-md border border-gray-200 my-3"
            loading="lazy"
            alt={alt}
            src={resolvedSrc as string | undefined}
            style={imageStyle}
            {...widthAttr}
            {...withoutTreeNode(props)}
          />
        );
      },

      pre: ({ children, ...rest }: any) => {
        // Check if this is a mermaid diagram - don't render pre wrapper for mermaid
        const isMermaid: boolean =
          React.isValidElement(children) &&
          isMermaidCodeClass((children as any).props?.className);

        if (isMermaid) {
          // For mermaid, just return the children (MermaidDiagram component)
          return <>{children}</>;
        }

        /*
         * If the child is a custom component (CodeBlock, MermaidDiagram, etc.)
         * rather than a plain HTML element like <code>, skip pre styling.
         * Checking typeof type !== "string" is minification-safe unlike checking type.name.
         */
        const isCustomComponent: boolean =
          React.isValidElement(children) &&
          typeof (children as any).type !== "string";

        if (isCustomComponent) {
          return <>{children}</>;
        }

        return (
          <pre
            className="bg-gray-900 text-gray-100 mt-3 mb-3 p-3 rounded-md text-sm overflow-x-auto border border-gray-700"
            {...withoutTreeNode(rest)}
          >
            {children}
          </pre>
        );
      },
      strong: ({ ...props }: any) => {
        return (
          <strong
            className="text-sm font-semibold text-gray-900"
            {...withoutTreeNode(props)}
          />
        );
      },
      li: ({ ...props }: any) => {
        return <MarkdownListItem {...props} />;
      },
      ul: ({ ...props }: any) => {
        return <MarkdownBulletList {...props} />;
      },
      ol: ({ ...props }: any) => {
        return <MarkdownNumberedList {...props} />;
      },
      /*
       * A quote is drawn as a quote; only a blockquote that asked to be a
       * callout ("> [!WARNING]", "> **Note:**") is a tinted panel with its
       * kind's icon (MarkdownQuote, MarkdownCallouts).
       */
      blockquote: ({ ...props }: any) => {
        return <MarkdownBlockquote {...props} />;
      },
      table: ({ ...props }: any) => {
        return <MarkdownTable {...props} />;
      },
      thead: ({ ...props }: any) => {
        return <thead className="bg-gray-50" {...withoutTreeNode(props)} />;
      },
      tbody: ({ ...props }: any) => {
        return (
          <tbody
            className="divide-y divide-gray-100"
            {...withoutTreeNode(props)}
          />
        );
      },
      tr: ({ ...props }: any) => {
        return (
          <tr
            className="hover:bg-gray-50 transition-colors"
            {...withoutTreeNode(props)}
          />
        );
      },
      th: ({ ...props }: any) => {
        return (
          <th
            className="px-4 py-2.5 text-left text-xs font-semibold uppercase tracking-wider text-gray-500 border-b border-gray-200"
            {...withoutTreeNode(props)}
          />
        );
      },
      td: ({ ...props }: any) => {
        return (
          <td
            className="px-4 py-2.5 text-sm text-gray-700"
            {...withoutTreeNode(props)}
          />
        );
      },
      hr: ({ ...props }: any) => {
        return (
          <hr className="border-gray-300 my-6" {...withoutTreeNode(props)} />
        );
      },
      code: (props: any) => {
        const { children, className, ...attributes } = props;
        const rest: Record<string, unknown> = withoutTreeNode(attributes);

        const match: RegExpExecArray | null = RE_CODE_LANGUAGE.exec(
          className || "",
        );

        const content: string = String(children as string).replace(/\n$/, "");

        // Handle mermaid diagrams
        if (isMermaidCodeClass(className)) {
          /*
           * Never render mermaid for untrusted content: a diagram can
           * carry an image node whose src the renderer fetches on paint
           * (a zero-click exfil channel). Show the source as a plain,
           * non-executing code block instead.
           */
          if (safeMode || content.length > MAX_DRAWN_DIAGRAM_LENGTH) {
            return (
              <CodeBlock language="mermaid" content={content} rest={rest} />
            );
          }
          return <MermaidDiagram chart={content} />;
        }

        const isMultiline: boolean = content.includes("\n");
        const hasLanguage: boolean = Boolean(
          match &&
            match?.filter((item: string) => {
              return item.includes("language-");
            }).length > 0,
        );

        // Multiline code blocks (with or without language) get the full CodeBlock treatment
        if (hasLanguage || isMultiline) {
          return (
            <CodeBlock
              language={match ? match[1]! : "text"}
              content={content}
              rest={rest}
            />
          );
        }

        /*
         * Inline ISO 8601 timestamp → render in the viewer's local
         * timezone. The backend emits every root-cause timestamp in
         * this format precisely so it can be re-localized here.
         */
        if (ISO_8601_REGEX.test(content)) {
          return <LocalTime isoValue={content} />;
        }

        /*
         * Inline code. A name in code is often one long word
         * ("com.example.checkout.http.server.request.count"), and on a
         * phone it ran out past the text's edge, cut off. It breaks after
         * its own dots and slashes first (BreakableName, over
         * Utils/NameBreaks: a <wbr>, no character added, so a copy reads as
         * written), and anywhere ([overflow-wrap:anywhere]) only when a part
         * is still too long for its line, as a long link does
         * (MarkdownLink).
         */
        return (
          <code
            className="text-xs px-1.5 py-0.5 bg-gray-100 border border-gray-200 rounded text-gray-800 font-mono [overflow-wrap:anywhere]"
            {...rest}
          >
            {typeof children === "string" ? (
              <BreakableName text={children} />
            ) : (
              children
            )}
          </code>
        );
      },
    };
  }, [safeMode, showLinksAsText, hasInlineReferences]);

  /*
   * Each block of a note reads the way most of its letters do
   * (rehypeBlocksReadTheirOwnWay), unless whoever wrote the text gave its
   * direction: then it reads that way whole.
   */
  const blockDirections: Array<typeof rehypeBlocksReadTheirOwnWay> =
    props.readingDirection ? [] : [rehypeBlocksReadTheirOwnWay];

  /*
   * The address of every image and link with what was held back put back
   * - a screenshot's data above all - before remark-rehype writes it out
   * (remarkPutBackHeldUrls). Last, so every address in the tree is whole,
   * whichever plugin made it.
   */
  const heldUrls: NonNullable<Options["remarkPlugins"]> =
    heldBack.held.length > 0
      ? [[remarkPutBackHeldUrls, { held: heldBack.held }]]
      : [];

  /*
   * More Markdown than react-markdown reads in good time is left even after
   * holding back - a log of megabytes whose lines each hold a "|" or a "<",
   * a table of thousands of rows: the text is shown as it was written, its
   * line breaks kept (MarkdownViewerOverLongText).
   */
  if (heldBack.showAsText) {
    return (
      <MarkdownViewerFrame
        inlineReferences={inlineReferences}
        text={props.text}
        readingDirection={props.readingDirection}
      >
        {/*
         * Each of its lines reads the way its first letter does
         * (unicode-bidi: plaintext), and starts on that side.
         */}
        <p
          className="text-sm mt-2 mb-1 text-gray-700 leading-relaxed whitespace-pre-wrap break-words [unicode-bidi:plaintext] text-start"
          data-testid="markdown-viewer-text"
        >
          {props.text}
        </p>
      </MarkdownViewerFrame>
    );
  }

  return (
    <MarkdownViewerFrame
      inlineReferences={inlineReferences}
      text={props.text}
      readingDirection={props.readingDirection}
    >
      <ReactMarkdown
        components={components}
        urlTransform={markdownUrlTransform}
        remarkPlugins={
          hasInlineReferences
            ? [
                remarkGfm,
                [remarkInlineReferences, INLINE_REFERENCE_TRANSFORM_OPTIONS],
                remarkMarkdownCallouts,
                ...heldUrls,
              ]
            : [remarkGfm, remarkMarkdownCallouts, ...heldUrls]
        }
        rehypePlugins={
          /*
           * The held-back text first, so each block's direction is read
           * from its whole text. A text whose direction its writer gave
           * reads that way whole: no block is turned by its letters.
           */
          heldBack.held.length > 0
            ? [
                [
                  rehypePutBackHeldText,
                  { held: heldBack.held, heldLines: heldBack.heldLines },
                ],
                rehypeLimitHighlighting,
                ...blockDirections,
              ]
            : [rehypeLimitHighlighting, ...blockDirections]
        }
      >
        {heldBack.markdown}
      </ReactMarkdown>
    </MarkdownViewerFrame>
  );
};

export default MarkdownViewer;
