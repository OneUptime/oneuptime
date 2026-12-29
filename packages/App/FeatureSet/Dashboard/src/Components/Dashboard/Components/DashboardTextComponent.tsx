import React, { FunctionComponent, ReactElement } from "react";
import DashboardTextComponent from "Common/Types/Dashboard/DashboardComponents/DashboardTextComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import LazyMarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import JSONFunctions from "Common/Types/JSONFunctions";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { useIsDashboardWidgetPreview } from "./DashboardWidgetPreview";
import DashboardWidgetLine from "./DashboardWidgetLine";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardTextComponent;
}

const DashboardTextComponentElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * In the widget's live preview its links are their words (issue #6859):
   * it sits over a board being edited, and a link to another page would
   * take the unsaved widgets with it.
   */
  const isPreview: boolean = useIsDashboardWidgetPreview();

  if (props.component.arguments.isMarkdown) {
    return (
      <div className="h-full overflow-auto p-2">
        <LazyMarkdownViewer
          text={props.component.arguments.text || ""}
          showLinksAsText={isPreview}
        />
      </div>
    );
  }

  const isSectionHeading: boolean = props.dashboardComponentHeightInPx <= 96;
  const textHeightInPx: number = props.isEditMode
    ? isSectionHeading
      ? 15
      : Math.min(Math.max(props.dashboardComponentHeightInPx * 0.22, 16), 28)
    : isSectionHeading
      ? 17
      : Math.min(Math.max(props.dashboardComponentHeightInPx * 0.24, 18), 34);

  const textClassName: string = `min-w-0 truncate text-gray-900 tracking-tight leading-snug ${
    props.component.arguments.isBold ? "font-semibold" : "font-medium"
  } ${props.component.arguments.isItalic ? "italic" : ""} ${
    props.component.arguments.isUnderline
      ? "underline decoration-gray-300 underline-offset-4"
      : ""
  }`;

  return (
    <div className="h-full px-1">
      <div
        className={`flex h-full w-full ${
          props.isEditMode
            ? "items-center justify-start"
            : "items-end justify-start pb-1.5 border-b border-gray-200"
        }`}
      >
        {/*
         * One line, whatever its size: cut at its own end, whole under the
         * pointer. A box of flexible items draws no ellipsis itself.
         */}
        {props.component.arguments.text ? (
          <DashboardWidgetLine
            as="span"
            text={props.component.arguments.text}
            className={textClassName}
            title={props.component.arguments.text}
            style={{
              fontSize: textHeightInPx > 0 ? `${textHeightInPx}px` : "",
            }}
          />
        ) : (
          <span className="text-gray-500 text-sm font-normal">
            {translator.translateText("No text configured")}
          </span>
        )}
      </div>
    </div>
  );
};

function arePropsEqual(prev: ComponentProps, next: ComponentProps): boolean {
  if (
    prev.componentId.toString() !== next.componentId.toString() ||
    prev.isEditMode !== next.isEditMode ||
    prev.isSelected !== next.isSelected ||
    prev.dashboardComponentWidthInPx !== next.dashboardComponentWidthInPx ||
    prev.dashboardComponentHeightInPx !== next.dashboardComponentHeightInPx
  ) {
    return false;
  }

  return JSONFunctions.deepEqual(
    prev.component.arguments,
    next.component.arguments,
  );
}

export default React.memo(DashboardTextComponentElement, arePropsEqual);
