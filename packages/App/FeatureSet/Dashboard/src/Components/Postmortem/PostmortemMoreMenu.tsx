import IconProp from "Common/Types/Icon/IconProp";
import CardMoreMenu from "Common/UI/Components/Card/CardMoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import { PermissionGateResult } from "Common/UI/Utils/PermissionGate";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import React, { FunctionComponent, ReactElement } from "react";
import { GENERATE_WITH_AI } from "./PostmortemEmptyState";
import { VERSION_HISTORY } from "./Document/PostmortemHistoryModal";

export const APPLY_TEMPLATE: string = translationKey("Apply Template");
export const INSERT_INCIDENT_TIMELINE: string = translationKey(
  "Insert Incident Timeline",
);
export const COPY_AS_MARKDOWN: string = translationKey("Copy as Markdown");
export const DOWNLOAD_MARKDOWN: string = translationKey("Download Markdown");
export const PRINT_OR_SAVE_AS_PDF: string = translationKey(
  "Print or Save as PDF",
);
export const POSTMORTEM_MORE_OPTIONS: string = translationKey(
  "More postmortem options",
);
export const FULL_SCREEN: string = translationKey("Full Screen");
export const EXIT_FULL_SCREEN: string = translationKey("Exit Full Screen");

export interface ComponentProps {
  // The gate of writing the postmortem: what changing its words takes.
  writeGate: PermissionGateResult;
  hasTemplates: boolean;
  isAiOffered: boolean;
  onApplyTemplate: () => void;
  onGenerateWithAI: () => void;
  /*
   * The postmortem written together (#12072): the incident's timeline put
   * into it, while it may be written; and what it says, as Markdown, to
   * copy or download, for anyone who reads it.
   */
  onInsertTimeline?: (() => void) | undefined;
  // Every earlier version of the postmortem, for anyone who reads it.
  onOpenHistory?: (() => void) | undefined;
  onCopyMarkdown?: (() => void) | undefined;
  onDownloadMarkdown?: (() => void) | undefined;
  /*
   * The postmortem alone, printed, or saved as a PDF from the print dialog
   * (#13585), for anyone who reads it.
   */
  onPrint?: (() => void) | undefined;
  /*
   * An incident's postmortem written full screen (#12705): Full Screen, or
   * Exit Full Screen while it is, in words - beside the card's square Full
   * Screen, and the bar's Exit Full Screen that a phone draws as its icon.
   */
  isFullScreen?: boolean | undefined;
  onToggleFullScreen?: (() => void) | undefined;
}

/*
 * Whether the ⋯ has anything to hold: a template to apply, or AI to draft
 * with, for someone the permissions are known for.
 */
export const hasPostmortemMoreMenuItems: (data: {
  writeGate: PermissionGateResult;
  hasTemplates: boolean;
  isAiOffered: boolean;
  hasExport?: boolean | undefined;
}) => boolean = (data: {
  writeGate: PermissionGateResult;
  hasTemplates: boolean;
  isAiOffered: boolean;
  hasExport?: boolean | undefined;
}): boolean => {
  if (data.hasExport) {
    return true;
  }

  if (!data.writeGate.isAllowed && !data.writeGate.disabledReason) {
    return false;
  }

  return data.hasTemplates || data.isAiOffered;
};

/*
 * A postmortem's ⋯. On an incident's, written together on its page
 * (#12072): its Version History, Insert Incident Timeline, Apply Template once the project has
 * a template and Generate with AI while AI is on - the two replace what it
 * says, after asking, which a written postmortem rarely needs, so they are
 * folded away - Copy and Download as Markdown, and Print or Save as PDF
 * (#13585), for anyone who reads it - then Full Screen, or Exit Full Screen
 * (#12705). On an episode's, beside Edit Postmortem: Apply Template and
 * Generate with AI, which open its editor. Locked, with the reason, for
 * someone who may not write the postmortem.
 */
const PostmortemMoreMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const hasExport: boolean = Boolean(
    props.onCopyMarkdown ||
      props.onDownloadMarkdown ||
      props.onPrint ||
      props.onOpenHistory ||
      props.onToggleFullScreen,
  );

  if (!hasPostmortemMoreMenuItems({ ...props, hasExport: hasExport })) {
    return <></>;
  }

  const items: Array<ReactElement> = [];
  const isWritable: boolean =
    props.writeGate.isAllowed || Boolean(props.writeGate.disabledReason);

  if (props.onOpenHistory) {
    items.push(
      <MoreMenuItem
        key="version-history"
        text={VERSION_HISTORY}
        icon={IconProp.Clock}
        dataTestId="postmortem-version-history"
        onClick={props.onOpenHistory}
      />,
    );
  }

  if (props.onInsertTimeline && isWritable) {
    items.push(
      <MoreMenuItem
        key="insert-timeline"
        text={INSERT_INCIDENT_TIMELINE}
        icon={IconProp.Clock}
        isDisabled={!props.writeGate.isAllowed}
        tooltip={props.writeGate.disabledReason}
        dataTestId="postmortem-insert-timeline"
        onClick={props.onInsertTimeline}
      />,
    );
  }

  if (props.hasTemplates && isWritable) {
    items.push(
      <MoreMenuItem
        key="apply-template"
        text={APPLY_TEMPLATE}
        icon={IconProp.Template}
        isDisabled={!props.writeGate.isAllowed}
        tooltip={props.writeGate.disabledReason}
        dataTestId="postmortem-apply-template"
        onClick={props.onApplyTemplate}
      />,
    );
  }

  if (props.isAiOffered && isWritable) {
    items.push(
      <MoreMenuItem
        key="generate-with-ai"
        text={GENERATE_WITH_AI}
        icon={IconProp.Bolt}
        isDisabled={!props.writeGate.isAllowed}
        tooltip={props.writeGate.disabledReason}
        dataTestId="postmortem-generate-with-ai"
        onClick={props.onGenerateWithAI}
      />,
    );
  }

  if (props.onCopyMarkdown) {
    items.push(
      <MoreMenuItem
        key="copy-markdown"
        text={COPY_AS_MARKDOWN}
        icon={IconProp.ClipboardDocument}
        dataTestId="postmortem-copy-markdown"
        onClick={props.onCopyMarkdown}
      />,
    );
  }

  if (props.onDownloadMarkdown) {
    items.push(
      <MoreMenuItem
        key="download-markdown"
        text={DOWNLOAD_MARKDOWN}
        icon={IconProp.Download}
        dataTestId="postmortem-download-markdown"
        onClick={props.onDownloadMarkdown}
      />,
    );
  }

  if (props.onPrint) {
    items.push(
      <MoreMenuItem
        key="print"
        text={PRINT_OR_SAVE_AS_PDF}
        icon={IconProp.Printer}
        dataTestId="postmortem-print"
        onClick={props.onPrint}
      />,
    );
  }

  if (props.onToggleFullScreen) {
    items.push(
      <MoreMenuItem
        key="full-screen"
        text={props.isFullScreen ? EXIT_FULL_SCREEN : FULL_SCREEN}
        icon={props.isFullScreen ? IconProp.Collapse : IconProp.Expand}
        dataTestId={
          props.isFullScreen
            ? "postmortem-menu-exit-full-screen"
            : "postmortem-menu-full-screen"
        }
        onClick={props.onToggleFullScreen}
      />,
    );
  }

  return (
    <CardMoreMenu
      ariaLabel={POSTMORTEM_MORE_OPTIONS}
      dataTestId="postmortem-more-menu"
    >
      {items}
    </CardMoreMenu>
  );
};

export default PostmortemMoreMenu;
