import InvestigationCitationChip from "../AI/InvestigationReport/InvestigationCitationChip";
import InvestigationEvidenceList, {
  EvidenceFocusRequest,
} from "../AI/InvestigationReport/InvestigationEvidenceList";
import InvestigationReportView, {
  REPORT_SECTION_BODY_CLASS_NAME,
  REPORT_SECTION_HEADING_CLASS_NAME,
} from "../AI/InvestigationReport/InvestigationReportView";
import { InvestigationUsageLine } from "../AI/InvestigationReport/InvestigationRunDetails";
import {
  InsightTriageReportParts,
  readInsightTriageReport,
} from "./InsightTriageReportParts";
import IconProp from "Common/Types/Icon/IconProp";
import { InvestigationEvidenceCheckedEntry } from "Common/Utils/AI/InvestigationReport";
import Icon from "Common/UI/Components/Icon/Icon";
import type { MarkdownInlineReferenceRenderers } from "Common/UI/Components/Markdown.tsx/InlineReferences";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useId,
  useMemo,
  useState,
} from "react";

export interface ComponentProps {
  // The report, as the triage kept it on the insight.
  reportMarkdown: string;
  insightId: string;
}

/*
 * What an insight's triage found, the answer first (issue #14343): the
 * likely cause, the impact when it was measured and the first thing to do.
 * What backs that up - the report's other sections, the queries it ran, the
 * model, that it is a first pass - waits under Details, where a citation
 * leads to the query it names. Nothing the report says is left out.
 *
 * safeMode is mandatory for every piece of it: the report is LLM output
 * produced from a prompt that embeds the insight's detail markdown and the
 * telemetry behind it, so it is prompt-injectable - the model can be talked
 * into emitting an image or link the attacker chose. The same defense as
 * the AI chat's (Components/AIChat/SafeChatMarkdown).
 */
const InsightTriageReport: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const idPrefix: string = useId();
  const detailsId: string = `${idPrefix}-details`;
  const evidenceHeadingId: string = `${idPrefix}-evidence`;
  const [isDetailsOpen, setIsDetailsOpen] = useState<boolean>(false);
  const [focusRequest, setFocusRequest] = useState<EvidenceFocusRequest | null>(
    null,
  );

  const parts: InsightTriageReportParts =
    useMemo((): InsightTriageReportParts => {
      return readInsightTriageReport(props.reportMarkdown);
    }, [props.reportMarkdown]);
  const queries: Array<InvestigationEvidenceCheckedEntry> =
    parts.rest.evidenceChecked;

  const showQuery: (citationId: string) => void = useCallback(
    (citationId: string): void => {
      setIsDetailsOpen(true);
      setFocusRequest(
        (previous: EvidenceFocusRequest | null): EvidenceFocusRequest => {
          return { citationId, requestId: (previous?.requestId || 0) + 1 };
        },
      );
    },
    [],
  );

  const inlineReferences: MarkdownInlineReferenceRenderers =
    useMemo((): MarkdownInlineReferenceRenderers => {
      return {
        renderCitation: (citationId: string): ReactElement | null => {
          const query: InvestigationEvidenceCheckedEntry | undefined =
            queries.find((entry: InvestigationEvidenceCheckedEntry) => {
              return entry.citationId === citationId;
            });

          return query ? (
            <InvestigationCitationChip
              citationId={citationId}
              label={query.label}
              onActivate={showQuery}
            />
          ) : null;
        },
      };
    }, [queries, showQuery]);

  const renderPart: (
    title: string | null,
    markdown: string,
    testId: string,
  ) => ReactElement = (
    title: string | null,
    markdown: string,
    testId: string,
  ): ReactElement => {
    if (!markdown) {
      return <></>;
    }

    return (
      <section data-testid={testId}>
        {title ? (
          <h3 dir="auto" className={REPORT_SECTION_HEADING_CLASS_NAME}>
            {title}
          </h3>
        ) : (
          <></>
        )}
        <div className={REPORT_SECTION_BODY_CLASS_NAME}>
          <MarkdownViewer
            text={markdown}
            safeMode={true}
            inlineReferences={inlineReferences}
          />
        </div>
      </section>
    );
  };

  return (
    <div className="space-y-5">
      {renderPart(parts.causeTitle, parts.cause, "ai-triage-cause")}
      {renderPart(
        translator.translateText("Impact") as string,
        parts.impact,
        "ai-triage-impact",
      )}
      {renderPart(
        translator.translateText("Next step") as string,
        parts.nextStep,
        "ai-triage-next-step",
      )}

      <div>
        <button
          type="button"
          data-testid="ai-triage-details-toggle"
          aria-expanded={isDetailsOpen}
          aria-controls={detailsId}
          className="inline-flex items-center gap-1 rounded-md text-sm leading-6 text-gray-500 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          onClick={() => {
            setIsDetailsOpen(!isDetailsOpen);
          }}
        >
          <Icon
            icon={isDetailsOpen ? IconProp.ChevronDown : IconProp.ChevronRight}
            className="h-3.5 w-3.5 flex-shrink-0"
          />
          {translator.translateText("Details")}
        </button>
        <div
          id={detailsId}
          hidden={!isDetailsOpen}
          data-testid="ai-triage-details"
          className="mt-4 space-y-6"
        >
          <InvestigationReportView
            analysisMarkdown={props.reportMarkdown}
            report={parts.rest}
            analysisTldr={null}
            evidence={[]}
            references={[]}
            subjectType="incident"
            onCitationActivate={showQuery}
          />
          {queries.length > 0 ? (
            <section aria-labelledby={evidenceHeadingId}>
              <h3
                id={evidenceHeadingId}
                className={REPORT_SECTION_HEADING_CLASS_NAME}
              >
                {translator.translateText("Evidence checked")}
              </h3>
              <InvestigationEvidenceList
                items={[]}
                legacyEntries={queries}
                subjectType="incident"
                subjectId={props.insightId}
                runId={null}
                focusRequest={focusRequest}
              />
            </section>
          ) : (
            <></>
          )}
          <InvestigationUsageLine
            usage={null}
            queryCount={parts.rest.footer?.queryCount}
            modelName={parts.rest.footer?.modelName}
          />
        </div>
      </div>
    </div>
  );
};

export default InsightTriageReport;
