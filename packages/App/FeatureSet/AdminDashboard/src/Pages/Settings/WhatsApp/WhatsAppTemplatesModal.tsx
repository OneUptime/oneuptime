import {
  WhatsAppTemplateCatalogEntry,
  WhatsAppTemplateGroup,
  getWhatsAppTemplateCatalog,
} from "Common/Types/WhatsApp/WhatsAppConfigValidation";
import IconProp from "Common/Types/Icon/IconProp";
import URL from "Common/Types/API/URL";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import Icon from "Common/UI/Components/Icon/Icon";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import Link from "Common/UI/Components/Link/Link";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";

export interface WhatsAppTemplateStatusEntry {
  templateId: string;
  language: string;
  status: string;
  category?: string | undefined;
  rejectedReason?: string | undefined;
}

export interface WhatsAppTemplatesStatusSummary {
  totalRequired: number;
  approvedCount: number;
  pendingCount: number;
  rejectedCount: number;
  missingCount: number;
  templates: Array<WhatsAppTemplateStatusEntry>;
}

const META_TEMPLATES_MANAGER_URL: URL = URL.fromString(
  "https://business.facebook.com/wa/manage/message-templates/",
);

export function renderTemplateApprovalPill(
  status: string | undefined,
  dataTestId?: string | undefined,
): ReactElement | null {
  if (!status) {
    return null;
  }

  const normalized: string = status.toUpperCase();

  if (normalized === "APPROVED") {
    return (
      <Pill
        text="Approved"
        tone={PillTone.Success}
        dataTestId={dataTestId}
      />
    );
  }

  if (normalized === "PENDING" || normalized === "IN_APPEAL") {
    return (
      <Pill
        text="Pending"
        tone={PillTone.Warning}
        dataTestId={dataTestId}
      />
    );
  }

  if (normalized === "MISSING") {
    return (
      <Pill
        text="Missing"
        tone={PillTone.Warning}
        dataTestId={dataTestId}
      />
    );
  }

  return (
    <Pill
      text="Rejected"
      tone={PillTone.Danger}
      dataTestId={dataTestId}
    />
  );
}

enum TemplateFilter {
  All = "All",
  Essential = "Essential",
  OnCall = "OnCall",
  Owner = "Owner",
  NeedsAttention = "NeedsAttention",
}

export interface WhatsAppTemplatesModalProps {
  onClose: () => void;
  templatesStatus: WhatsAppTemplatesStatusSummary | null;
}

const WhatsAppTemplatesModal: FunctionComponent<
  WhatsAppTemplatesModalProps
> = (props: WhatsAppTemplatesModalProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [activeFilter, setActiveFilter] = useState<TemplateFilter>(
    TemplateFilter.All,
  );

  const catalog: ReadonlyArray<WhatsAppTemplateCatalogEntry> =
    getWhatsAppTemplateCatalog();

  const statusByTemplateId: Map<string, WhatsAppTemplateStatusEntry> =
    useMemo(() => {
      const map: Map<string, WhatsAppTemplateStatusEntry> = new Map();

      if (props.templatesStatus) {
        for (const item of props.templatesStatus.templates) {
          map.set(item.templateId, item);
        }
      }

      return map;
    }, [props.templatesStatus]);

  const counts: {
    all: number;
    essential: number;
    onCall: number;
    owner: number;
    needsAttention: number;
  } = useMemo(() => {
    let essential: number = 0;
    let onCall: number = 0;
    let owner: number = 0;
    let needsAttention: number = 0;

    for (const entry of catalog) {
      if (entry.group === WhatsAppTemplateGroup.Essential) {
        essential++;
      } else if (entry.group === WhatsAppTemplateGroup.OnCall) {
        onCall++;
      } else {
        owner++;
      }

      const statusItem: WhatsAppTemplateStatusEntry | undefined =
        statusByTemplateId.get(entry.templateId);
      if (statusItem && statusItem.status.toUpperCase() !== "APPROVED") {
        needsAttention++;
      }
    }

    return {
      all: catalog.length,
      essential,
      onCall,
      owner,
      needsAttention,
    };
  }, [catalog, statusByTemplateId]);

  const filteredTemplates: Array<WhatsAppTemplateCatalogEntry> = useMemo(() => {
    const query: string = searchQuery.trim().toLowerCase();

    return catalog.filter((entry: WhatsAppTemplateCatalogEntry): boolean => {
      if (
        activeFilter === TemplateFilter.Essential &&
        entry.group !== WhatsAppTemplateGroup.Essential
      ) {
        return false;
      }

      if (
        activeFilter === TemplateFilter.OnCall &&
        entry.group !== WhatsAppTemplateGroup.OnCall
      ) {
        return false;
      }

      if (
        activeFilter === TemplateFilter.Owner &&
        entry.group !== WhatsAppTemplateGroup.Owner
      ) {
        return false;
      }

      if (activeFilter === TemplateFilter.NeedsAttention) {
        const statusItem: WhatsAppTemplateStatusEntry | undefined =
          statusByTemplateId.get(entry.templateId);
        if (!statusItem || statusItem.status.toUpperCase() === "APPROVED") {
          return false;
        }
      }

      if (!query) {
        return true;
      }

      return (
        entry.templateId.toLowerCase().includes(query) ||
        entry.friendlyName.toLowerCase().includes(query) ||
        entry.body.toLowerCase().includes(query) ||
        entry.variables.some((variable: string): boolean => {
          return variable.toLowerCase().includes(query);
        })
      );
    });
  }, [catalog, activeFilter, searchQuery, statusByTemplateId]);

  const metaManagerFooterLink: ReactElement = (
    <Link
      to={META_TEMPLATES_MANAGER_URL}
      openInNewTab={true}
      className="inline-flex items-center gap-1.5 rounded-md text-sm font-medium text-indigo-600 hover:text-indigo-700 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
    >
      <span>{translator.translateText("Open Meta WhatsApp Manager")}</span>
      <Icon icon={IconProp.ExternalLink} className="h-3.5 w-3.5 flex-none" />
    </Link>
  );

  return (
    <Modal
      title="WhatsApp Message Templates"
      description="Create these templates in Meta WhatsApp Manager with matching template names, language, and variables."
      onClose={props.onClose}
      modalWidth={ModalWidth.Large}
      closeButtonText="Close"
      leftFooterElement={metaManagerFooterLink}
      isInitialFocusOnDialog={true}
    >
      <div className="space-y-4" data-testid="whatsapp-templates-modal">
        <div className="space-y-3">
          <Input
            id="whatsapp-templates-search"
            type={InputType.TEXT}
            placeholder="Search templates by name or variable..."
            value={searchQuery}
            onChange={(value: string) => {
              setSearchQuery(value);
            }}
            dataTestId="whatsapp-templates-search-input"
          />

          <div className="flex flex-wrap items-center gap-2">
            <Button
              title={
                translator.translateTemplate("All ({{count}})", {
                  count: translator.formatNumber(counts.all),
                }) || ""
              }
              isTitleTranslated={true}
              buttonSize={ButtonSize.Small}
              buttonStyle={
                activeFilter === TemplateFilter.All
                  ? ButtonStyleType.NORMAL
                  : ButtonStyleType.OUTLINE
              }
              className={
                activeFilter === TemplateFilter.All
                  ? "border-indigo-300 bg-indigo-50 text-indigo-700"
                  : undefined
              }
              onClick={() => {
                setActiveFilter(TemplateFilter.All);
              }}
              dataTestId="whatsapp-filter-all"
            />
            <Button
              title={
                translator.translateTemplate("Essential ({{count}})", {
                  count: translator.formatNumber(counts.essential),
                }) || ""
              }
              isTitleTranslated={true}
              buttonSize={ButtonSize.Small}
              buttonStyle={
                activeFilter === TemplateFilter.Essential
                  ? ButtonStyleType.NORMAL
                  : ButtonStyleType.OUTLINE
              }
              className={
                activeFilter === TemplateFilter.Essential
                  ? "border-indigo-300 bg-indigo-50 text-indigo-700"
                  : undefined
              }
              onClick={() => {
                setActiveFilter(TemplateFilter.Essential);
              }}
              dataTestId="whatsapp-filter-essential"
            />
            <Button
              title={
                translator.translateTemplate("On-Call Pages ({{count}})", {
                  count: translator.formatNumber(counts.onCall),
                }) || ""
              }
              isTitleTranslated={true}
              buttonSize={ButtonSize.Small}
              buttonStyle={
                activeFilter === TemplateFilter.OnCall
                  ? ButtonStyleType.NORMAL
                  : ButtonStyleType.OUTLINE
              }
              className={
                activeFilter === TemplateFilter.OnCall
                  ? "border-indigo-300 bg-indigo-50 text-indigo-700"
                  : undefined
              }
              onClick={() => {
                setActiveFilter(TemplateFilter.OnCall);
              }}
              dataTestId="whatsapp-filter-oncall"
            />
            <Button
              title={
                translator.translateTemplate("Owner Updates ({{count}})", {
                  count: translator.formatNumber(counts.owner),
                }) || ""
              }
              isTitleTranslated={true}
              buttonSize={ButtonSize.Small}
              buttonStyle={
                activeFilter === TemplateFilter.Owner
                  ? ButtonStyleType.NORMAL
                  : ButtonStyleType.OUTLINE
              }
              className={
                activeFilter === TemplateFilter.Owner
                  ? "border-indigo-300 bg-indigo-50 text-indigo-700"
                  : undefined
              }
              onClick={() => {
                setActiveFilter(TemplateFilter.Owner);
              }}
              dataTestId="whatsapp-filter-owner"
            />
            {props.templatesStatus && counts.needsAttention > 0 ? (
              <Button
                title={
                  translator.translateTemplate("Needs Attention ({{count}})", {
                    count: translator.formatNumber(counts.needsAttention),
                  }) || ""
                }
                isTitleTranslated={true}
                buttonSize={ButtonSize.Small}
                buttonStyle={
                  activeFilter === TemplateFilter.NeedsAttention
                    ? ButtonStyleType.NORMAL
                    : ButtonStyleType.OUTLINE
                }
                className={
                  activeFilter === TemplateFilter.NeedsAttention
                    ? "border-indigo-300 bg-indigo-50 text-indigo-700"
                    : undefined
                }
                onClick={() => {
                  setActiveFilter(TemplateFilter.NeedsAttention);
                }}
                dataTestId="whatsapp-filter-attention"
              />
            ) : null}
          </div>
        </div>

        {filteredTemplates.length === 0 ? (
          <div className="rounded-lg border border-gray-200 bg-gray-50 p-6 text-center text-sm text-gray-600">
            {translator.translateText("No templates match your search.")}
          </div>
        ) : (
          <div className="max-h-[55vh] divide-y divide-gray-200 overflow-y-auto rounded-lg border border-gray-200">
            {filteredTemplates.map(
              (entry: WhatsAppTemplateCatalogEntry): ReactElement => {
                const statusItem: WhatsAppTemplateStatusEntry | undefined =
                  statusByTemplateId.get(entry.templateId);

                return (
                  <div
                    key={entry.templateId}
                    className="space-y-2.5 p-4"
                    data-testid={`whatsapp-template-row-${entry.templateId}`}
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex min-w-0 flex-wrap items-center gap-2">
                        <span
                          dir="ltr"
                          className="text-sm font-semibold text-gray-900"
                        >
                          {entry.friendlyName}
                        </span>
                        <Pill
                          text={entry.language}
                          isUserContent={true}
                          tone={PillTone.Neutral}
                          isDotHidden={true}
                        />
                        {entry.isAuthentication ? (
                          <Pill
                            text="Authentication"
                            tone={PillTone.Info}
                            isDotHidden={true}
                          />
                        ) : null}
                        {renderTemplateApprovalPill(statusItem?.status)}
                      </div>

                      <div className="flex items-center gap-1.5">
                        <code
                          dir="ltr"
                          className="rounded bg-gray-100 px-1.5 py-0.5 font-mono text-xs text-gray-800"
                        >
                          {entry.templateId}
                        </code>
                        <CopyTextButton
                          textToBeCopied={entry.templateId}
                          size="xs"
                          variant="ghost"
                          iconOnly={true}
                          title="Copy template name"
                        />
                      </div>
                    </div>

                    <div className="flex items-start gap-2 rounded-md border border-gray-200 bg-gray-50 p-2.5">
                      <p
                        dir="ltr"
                        className="min-w-0 flex-1 whitespace-pre-wrap break-words font-mono text-xs text-gray-800"
                      >
                        {entry.body}
                      </p>
                      <CopyTextButton
                        textToBeCopied={entry.body}
                        size="xs"
                        variant="soft"
                        title="Copy template body"
                      />
                    </div>

                    {entry.variables.length > 0 ? (
                      <div className="flex flex-wrap items-center gap-1.5 text-xs text-gray-600">
                        <span className="font-medium">
                          {translator.translateText("Variables:")}
                        </span>
                        {entry.variables.map((variable: string) => {
                          return (
                            <code
                              key={variable}
                              dir="ltr"
                              className="rounded bg-gray-100 px-1.5 py-0.5 font-mono text-xs text-gray-800"
                            >
                              {`{{${variable}}}`}
                            </code>
                          );
                        })}
                      </div>
                    ) : null}

                    {statusItem?.rejectedReason ? (
                      <p className="text-xs text-red-700">
                        {translator.translateTemplate(
                          "Meta rejection reason: {{reason}}",
                          { reason: statusItem.rejectedReason },
                        )}
                      </p>
                    ) : null}
                  </div>
                );
              },
            )}
          </div>
        )}
      </div>
    </Modal>
  );
};

export default WhatsAppTemplatesModal;
