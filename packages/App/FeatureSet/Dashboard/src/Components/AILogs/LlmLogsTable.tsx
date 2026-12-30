import React, { FunctionComponent, ReactElement, useState } from "react";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import LlmLog from "Common/Models/DatabaseModels/LlmLog";
import FieldType from "Common/UI/Components/Types/FieldType";
import Columns from "Common/UI/Components/ModelTable/Columns";
import Pill from "Common/UI/Components/Pill/Pill";
import {
  getLlmLogStatusColor,
  getLlmLogStatusFilterOptions,
  getLlmLogStatusLabel,
  hasLlmLogStatusMessage,
} from "./LlmLogStatusWords";
import ProjectUtil from "Common/UI/Utils/Project";
import Filter from "Common/UI/Components/ModelFilter/Filter";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import IconProp from "Common/Types/Icon/IconProp";
import { formatReaderDollars } from "Common/Types/DateLanguage";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Query from "Common/Types/BaseDatabase/Query";
import UserElement from "../User/User";
import User from "Common/Models/DatabaseModels/User";
import { BILLING_ENABLED } from "Common/UI/Config";
import {
  translatableTerm,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import AiTokenCount, {
  AiTokenCountBreakdown,
} from "Common/Types/AI/AiTokenCount";
import { getLlmLogCacheFacts } from "./LlmLogTokens";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

export interface LlmLogsTableProps {
  query?: Query<LlmLog>;
  // The record the logs are about, as a sentence names it: "incident".
  singularName?: string;
  /*
   * The table's id, and the key the reader's columns and the project's
   * default columns for it are saved under. Built from singularName when
   * not given; a record whose name changed passes the key it had, so
   * nobody's saved columns are lost with the old name.
   */
  tableKey?: string | undefined;
}

const LlmLogsTable: FunctionComponent<LlmLogsTableProps> = (
  props: LlmLogsTableProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const tableKey: string =
    props.tableKey ||
    (props.singularName
      ? `${props.singularName.replace(/\s+/g, "-").toLowerCase()}-llm-logs-table`
      : "llm-logs-table");
  const [showModal, setShowModal] = useState<boolean>(false);
  const [modalText, setModalText] = useState<string>("");
  const [modalTitle, setModalTitle] = useState<string>("");

  const defaultColumns: Columns<LlmLog> = [
    {
      field: { llmProviderName: true },
      title: "Provider",
      type: FieldType.Text,
    },
    {
      field: { feature: true },
      title: "Feature",
      type: FieldType.Text,
    },
    {
      field: {
        user: {
          name: true,
          email: true,
          profilePictureId: true,
        },
      },
      title: "User",
      type: FieldType.Text,
      getElement: (item: LlmLog): ReactElement => {
        if (!item["user"]) {
          return <TableEmptyValue />;
        }

        return <UserElement user={item["user"] as User} />;
      },
    },
    {
      field: { totalTokens: true },
      title: "Tokens Used",
      type: FieldType.Number,
      /*
       * The tokens as OneUptime counts them (AiTokenCount): what the
       * project's daily AI limits add up and the AI credits charge. A call
       * that used the provider's prompt cache says, under its count, how
       * many tokens it sent in all and how many of them the cache served or
       * took, so the count can be checked against the provider's own. Its
       * cached tokens count at its model's prices (getCacheWeights), so the
       * row's model is read with it.
       */
      // The (i) beside the title translates its text as it shows it.
      headerTooltip: translationKey(
        "As counted toward the project's daily AI limits: a token the provider read from its prompt cache, or wrote to it, counts for what the model charges for it next to a fresh token. On most current models a read counts as a tenth of a token.",
      ),
      // The line under the count wraps rather than widen the table.
      wrapContent: true,
      wrapMaxWidthClassName: "max-w-xs",
      /*
       * The rows could only be sorted by the tokens as the provider counted
       * them (the column), which is not the count the cell shows: a call that
       * read most of its tokens from the cache would sort above one that
       * counts more.
       */
      disableSort: true,
      getElement: (item: LlmLog): ReactElement => {
        const tokens: AiTokenCountBreakdown = AiTokenCount.getBreakdown(item);
        const cacheFacts: Array<string> = getLlmLogCacheFacts(
          translator,
          tokens,
        );

        return (
          <div data-testid="llm-log-tokens">
            <p>{translator.formatNumber(tokens.countedTokens)}</p>
            {cacheFacts.length > 0 ? (
              /*
               * The facts with a dot between them, wrapping between facts
               * and never inside one. The line is pulled back by one gap in
               * a box that clips, so a fact that starts a line - the first,
               * or one a narrow column wrapped - has its dot clipped away
               * (as Code's meta lines do).
               */
              <div
                className="overflow-hidden"
                data-testid="llm-log-cache-tokens"
              >
                <p className="-ml-3 flex flex-wrap text-xs leading-5 text-gray-500">
                  {cacheFacts.map((fact: string, index: number) => {
                    return (
                      <span
                        key={index}
                        className="relative ml-3 whitespace-nowrap"
                      >
                        {index > 0 ? (
                          <span
                            aria-hidden="true"
                            className="absolute -left-2 text-gray-300"
                          >
                            <InlineSeparator markOnly />
                          </span>
                        ) : (
                          <></>
                        )}
                        {fact}
                      </span>
                    );
                  })}
                </p>
              </div>
            ) : (
              <></>
            )}
          </div>
        );
      },
    },
    // Only show cost column if billing is enabled
    ...(BILLING_ENABLED
      ? [
          {
            field: { costInUSDCents: true },
            title: "Cost (USD)",
            type: FieldType.Text,
            getElement: (item: LlmLog): ReactElement => {
              const cents: number = item["costInUSDCents"] as number;
              if (cents === undefined || cents === null) {
                return <TableEmptyValue />;
              }
              return <p>{formatReaderDollars(cents / 100, { decimals: 4 })}</p>;
            },
          },
        ]
      : []),
    {
      field: { createdAt: true },
      title: "Time",
      type: FieldType.DateTime,
    },
    {
      field: { status: true },
      title: "Status",
      type: FieldType.Text,
      getElement: (item: LlmLog): ReactElement => {
        if (item["status"]) {
          /*
           * In the product's words, not as stored: a call a daily AI limit
           * refused reads "Daily Limit Reached", never "Budget Exceeded"
           * (issue #6495). The Pill looks the key up.
           */
          return (
            <Pill
              isMinimal={false}
              color={getLlmLogStatusColor(item["status"] as string)}
              text={getLlmLogStatusLabel(item["status"] as string)}
            />
          );
        }
        return <></>;
      },
    },
  ];

  const defaultFilters: Array<Filter<LlmLog>> = [
    { field: { createdAt: true }, title: "Time", type: FieldType.Date },
    /*
     * The statuses in the words their pills draw, each finding the logs
     * that store it: a text filter matched the stored value, which no
     * longer reads as its pill (issue #6495).
     */
    {
      field: { status: true },
      title: "Status",
      type: FieldType.Dropdown,
      filterDropdownOptions: getLlmLogStatusFilterOptions(),
    },
    { field: { llmType: true }, title: "Provider Type", type: FieldType.Text },
    { field: { feature: true }, title: "Feature", type: FieldType.Text },
  ];

  return (
    <>
      <ModelTable<LlmLog>
        modelType={LlmLog}
        id={tableKey}
        userPreferencesKey={tableKey}
        name="AI Activity"
        isDeleteable={false}
        isEditable={false}
        isCreateable={false}
        showViewIdButton={true}
        isViewable={false}
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
          ...(props.query || {}),
        }}
        selectMoreFields={{
          statusMessage: true,
          cachedInputTokens: true,
          cacheCreationTokens: true,
          // Whose prices its cached tokens count at (AiTokenCount).
          modelName: true,
        }}
        cardProps={{
          title: "AI Activity",
          description: props.singularName
            ? translator.translateTemplate(
                "OneUptime AI activity for this {{itemName}}.",
                {
                  itemName: translatableTerm(props.singularName, {
                    inSentence: true,
                  }),
                },
              )
            : "OneUptime AI activity for this project.",
        }}
        noItemsMessage={
          props.singularName
            ? translator.translateTemplate(
                "No AI activity yet for this {{itemName}}.",
                {
                  itemName: translatableTerm(props.singularName, {
                    inSentence: true,
                  }),
                },
              )
            : "No AI activity yet."
        }
        showRefreshButton={true}
        columns={defaultColumns}
        filters={defaultFilters}
        actionButtons={[
          {
            title: "View Error",
            buttonStyleType: ButtonStyleType.NORMAL,
            icon: IconProp.Error,
            isVisible: (item: LlmLog): boolean => {
              return hasLlmLogStatusMessage(item["status"] as string);
            },
            onClick: async (item: LlmLog, onCompleteAction: VoidFunction) => {
              setModalText(
                (item["statusMessage"] as string) || "No error message",
              );
              setModalTitle("Status Message");
              setShowModal(true);
              onCompleteAction();
            },
          },
        ]}
      />

      {showModal && (
        <ConfirmModal
          title={modalTitle}
          description={modalText}
          onSubmit={() => {
            return setShowModal(false);
          }}
          submitButtonText="Close"
          submitButtonType={ButtonStyleType.NORMAL}
        />
      )}
    </>
  );
};

export default LlmLogsTable;
