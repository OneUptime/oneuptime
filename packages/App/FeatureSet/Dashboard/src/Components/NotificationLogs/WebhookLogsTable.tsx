import React, { FunctionComponent, ReactElement, useState } from "react";
import {
  translatableTerm,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import WebhookLog from "Common/Models/DatabaseModels/WebhookLog";
import FieldType from "Common/UI/Components/Types/FieldType";
import Columns from "Common/UI/Components/ModelTable/Columns";
import ProjectUtil from "Common/UI/Utils/Project";
import Filter from "Common/UI/Components/ModelFilter/Filter";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import IconProp from "Common/Types/Icon/IconProp";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Query from "Common/Types/BaseDatabase/Query";
import BaseModel from "Common/Types/Workflow/Components/BaseModel";
import UserElement from "../User/User";
import User from "Common/Models/DatabaseModels/User";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import NotificationLogStatusPill from "./NotificationLogStatusPill";
import LogStatusMessage from "./LogStatusMessage";
import { OnCallPageChannel } from "Common/Types/OnCallDutyPolicy/OnCallPageChannel";
import {
  getNotificationLogStatusFilterOptions,
  NotificationLogKind,
  NOTIFICATION_LOGS_DOCUMENTATION,
} from "./NotificationLogStatus";

export interface WebhookLogsTableProps {
  query?: Query<BaseModel>;
  singularName?: string;
}

const WebhookLogsTable: FunctionComponent<WebhookLogsTableProps> = (
  props: WebhookLogsTableProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [showModal, setShowModal] = useState<boolean>(false);
  const [modalText, setModalText] = useState<string | ReactElement>("");
  const [modalTitle, setModalTitle] = useState<string>("");

  const defaultColumns: Columns<WebhookLog> = [
    {
      field: { webhookUrl: true },
      title: "Webhook URL",
      /*
       * The log keeps an address masked (WebhookAddressMask, #9013): the
       * rest of it - a Slack, Teams or Discord webhook's path - is the
       * webhook's credential, read back by its owner alone.
       */
      headerTooltip: translationKey(
        "Only the scheme and host of each address are kept. The rest is the webhook's secret.",
      ),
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
      hideOnMobile: true,
      getElement: (item: WebhookLog): ReactElement => {
        if (!item["user"]) {
          return <TableEmptyValue />;
        }
        return <UserElement user={item["user"] as User} />;
      },
    },
    {
      field: { responseStatusCode: true },
      title: "HTTP Status",
      type: FieldType.Number,
    },
    {
      field: { attempts: true },
      title: "Attempts",
      type: FieldType.Number,
      isHiddenByDefault: true,
      // A send that never reached the provider is tried again (#12947).
      headerTooltip: translationKey(
        "How many times it was sent. It is sent again, at most twice, when the receiver was not reached or answered 429 or 5xx.",
      ),
    },
    { field: { createdAt: true }, title: "Sent at", type: FieldType.DateTime },
    {
      field: { status: true },
      title: "Status",
      type: FieldType.Text,
      // What the status means: the address took the request, or why not (#11138).
      getElement: (item: WebhookLog): ReactElement => {
        return (
          <NotificationLogStatusPill
            kind={NotificationLogKind.Webhook}
            status={item.status}
            statusMessage={item.statusMessage}
          />
        );
      },
    },
  ];

  const defaultFilters: Array<Filter<WebhookLog>> = [
    { field: { createdAt: true }, title: "Sent at", type: FieldType.Date },
    {
      field: { status: true },
      title: "Status",
      type: FieldType.Dropdown,
      filterDropdownOptions: getNotificationLogStatusFilterOptions(
        NotificationLogKind.Webhook,
      ),
    },
  ];

  return (
    <>
      <ModelTable<WebhookLog>
        modelType={WebhookLog}
        id={
          props.singularName
            ? `${props.singularName.replace(/\s+/g, "-").toLowerCase()}-webhook-logs-table`
            : "webhook-logs-table"
        }
        name="Webhook Logs"
        isDeleteable={false}
        isEditable={false}
        isCreateable={false}
        showViewIdButton={true}
        isViewable={false}
        userPreferencesKey={
          props.singularName
            ? `${props.singularName.replace(/\s+/g, "-").toLowerCase()}-webhook-logs-table`
            : "webhook-logs-table"
        }
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
          ...(props.query || {}),
        }}
        selectMoreFields={{
          requestBody: true,
          responseBody: true,
          statusMessage: true,
          user: {
            name: true,
            email: true,
            profilePictureId: true,
          },
        }}
        cardProps={{
          title: "Webhook Logs",
          description: props.singularName
            ? translator.translateTemplate(
                "Outbound webhook requests sent for this {{itemName}}.",
                {
                  itemName: translatableTerm(props.singularName, {
                    inSentence: true,
                  }),
                },
              )
            : "Outbound webhook requests sent for this project.",
        }}
        noItemsMessage={
          props.singularName
            ? translator.translateTemplate(
                "No webhook logs for this {{itemName}}.",
                {
                  itemName: translatableTerm(props.singularName, {
                    inSentence: true,
                  }),
                },
              )
            : "No webhook logs."
        }
        showRefreshButton={true}
        documentationLink={NOTIFICATION_LOGS_DOCUMENTATION}
        columns={defaultColumns}
        filters={defaultFilters}
        actionButtons={[
          {
            title: "View Request",
            buttonStyleType: ButtonStyleType.NORMAL,
            icon: IconProp.List,
            onClick: async (
              item: WebhookLog,
              onCompleteAction: VoidFunction,
            ) => {
              setModalText((item["requestBody"] as string) || "");
              setModalTitle("Request Body");
              setShowModal(true);
              onCompleteAction();
            },
          },
          {
            title: "View Response",
            buttonStyleType: ButtonStyleType.NORMAL,
            icon: IconProp.List,
            onClick: (item: WebhookLog, onCompleteAction: VoidFunction) => {
              setModalTitle("Response");
              const parts: Array<string> = [];
              const status: string | undefined = (
                item["responseStatusCode"] as number | undefined
              )?.toString();
              if (status) {
                parts.push(`HTTP ${status}`);
              }
              const body: string | undefined = item["responseBody"] as
                | string
                | undefined;
              if (body) {
                parts.push(body);
              }
              setModalText(parts.join("\n\n") || "");
              setShowModal(true);
              onCompleteAction();
            },
          },
          {
            title: "View Status Message",
            buttonStyleType: ButtonStyleType.NORMAL,
            icon: IconProp.Error,
            onClick: (item: WebhookLog, onCompleteAction: VoidFunction) => {
              setModalTitle("Status Message");
              setModalText(
                <LogStatusMessage
                  statusMessage={item["statusMessage"]}
                  channel={OnCallPageChannel.Webhook}
                />,
              );
              setShowModal(true);
              onCompleteAction();
            },
          },
        ]}
      />

      {showModal && (
        <ConfirmModal
          title={modalTitle}
          description={modalText || "No data"}
          onSubmit={() => {
            setShowModal(false);
          }}
          submitButtonText="Close"
          submitButtonType={ButtonStyleType.NORMAL}
        />
      )}
    </>
  );
};

export default WebhookLogsTable;
