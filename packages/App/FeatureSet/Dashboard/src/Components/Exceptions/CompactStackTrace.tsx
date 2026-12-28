import IconProp from "Common/Types/Icon/IconProp";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import Icon from "Common/UI/Components/Icon/Icon";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useMemo } from "react";
import {
  parseRawStackTraceLines,
  RawStackTraceLine,
} from "../../Utils/StackTracePresentation";

export interface ComponentProps {
  stackTrace: string;
  // Muted trigger tone for context exceptions outside the active span.
  isMuted?: boolean | undefined;
  dataTestId?: string | undefined;
}

/*
 * Collapsible, syntax-highlighted stack trace with one-click copy for compact
 * exception previews inside trace span panels and pod exception lists.
 */
const CompactStackTrace: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const normalizedStackTrace: string = useMemo((): string => {
    return props.stackTrace.replace(/\\n/g, "\n");
  }, [props.stackTrace]);

  const lines: Array<RawStackTraceLine> =
    useMemo((): Array<RawStackTraceLine> => {
      return parseRawStackTraceLines(normalizedStackTrace);
    }, [normalizedStackTrace]);

  const nonEmptyLineCount: number = useMemo((): number => {
    return lines.filter((line: RawStackTraceLine): boolean => {
      return line.text.trim().length > 0;
    }).length;
  }, [lines]);

  return (
    <details className="group/stack mt-2" data-testid={props.dataTestId}>
      <summary
        className={`inline-flex cursor-pointer list-none items-center gap-1.5 rounded text-xs font-medium select-none focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [&::-webkit-details-marker]:hidden ${
          props.isMuted
            ? "text-gray-600 hover:text-gray-900"
            : "text-red-700 hover:text-red-900"
        }`}
      >
        <Icon
          icon={IconProp.ChevronRight}
          className="h-3.5 w-3.5 flex-shrink-0 transition-transform group-open/stack:rotate-90"
        />
        <Icon icon={IconProp.Code} className="h-3.5 w-3.5 flex-shrink-0" />
        <span>{translator.translateText("Stack trace")}</span>
        <span className="text-gray-400" aria-hidden="true">
          <InlineSeparator markOnly />
        </span>
        <span className="font-normal text-gray-500">
          {translator.translatePlural(
            { one: "{{count}} line", other: "{{count}} lines" },
            nonEmptyLineCount,
          )}
        </span>
      </summary>

      <div className="mt-2 overflow-hidden rounded-lg bg-gray-900 ring-1 ring-gray-800">
        <div className="flex items-center justify-between gap-2 border-b border-gray-800 px-3 py-1.5">
          <span className="inline-flex items-center gap-1.5 text-xs font-medium text-gray-300">
            <Icon icon={IconProp.Code} className="h-3.5 w-3.5 text-gray-400" />
            <span>
              {translator.translatePlural(
                { one: "{{count}} line", other: "{{count}} lines" },
                nonEmptyLineCount,
              )}
            </span>
          </span>
          <CopyTextButton
            textToBeCopied={normalizedStackTrace}
            size="sm"
            variant="ghost"
            label="Copy"
            title="Copy stack trace"
            className="border-gray-700 text-gray-300 hover:bg-gray-800 hover:text-white"
          />
        </div>
        <pre
          dir="ltr"
          className="max-h-60 overflow-auto whitespace-pre px-3 py-2.5 font-mono text-xs leading-5 text-gray-200"
        >
          {lines.map((line: RawStackTraceLine, index: number): ReactElement => {
            const suffixNewline: string = index < lines.length - 1 ? "\n" : "";

            if (line.kind === "message") {
              return (
                <React.Fragment key={line.lineNumber}>
                  <span className="font-medium text-red-300">{line.text}</span>
                  {suffixNewline}
                </React.Fragment>
              );
            }

            if (line.kind === "frame") {
              return (
                <React.Fragment key={line.lineNumber}>
                  <span className="text-gray-500">{line.prefix}</span>
                  <span className="text-gray-100">{line.functionName}</span>
                  <span className="text-gray-400">{line.separator}</span>
                  <span className="text-sky-300">{line.location}</span>
                  <span className="text-gray-400">{line.suffix}</span>
                  {suffixNewline}
                </React.Fragment>
              );
            }

            return (
              <React.Fragment key={line.lineNumber}>
                <span className="text-gray-300">{line.text}</span>
                {suffixNewline}
              </React.Fragment>
            );
          })}
        </pre>
      </div>
    </details>
  );
};

export default CompactStackTrace;
