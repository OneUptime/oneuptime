import React, { FunctionComponent, ReactElement, useState } from "react";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import PushNotificationLog from "Common/Models/DatabaseModels/PushNotificationLog";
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
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import NotificationLogStatusPill from "./NotificationLogStatusPill";
import LogStatusMessage from "./LogStatusMessage";
import { OnCallPageChannel } from "Common/Types/OnCallDutyPolicy/OnCallPageChannel";
import {
  getNotificationLogStatusFilterOptions,
  NotificationLogKind,
  NOTIFICATION_LOGS_DOCUMENTATION,
} from "./NotificationLogStatus";

export interface PushLogsTableProps {
  query?: Query<BaseModel>;
  singularName?: string;
}

const PushLogsTable: FunctionComponent<PushLogsTableProps> = (
  props: PushLogsTableProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [showModal, setShowModal] = useState<boolean>(false);
  const [modalText, setModalText] = useState<string | ReactElement>("");
  const [modalTitle, setModalTitle] = useState<string>("");
  const defaultColumns: Columns<PushNotificationLog> = [
    {
      field: { deviceName: true },
      title: "Device Name",
      type: FieldType.Text,
      hideOnMobile: true,
      noValueMessage: "Unknown Device",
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
      getElement: (item: PushNotificationLog): ReactElement => {
        if (!item["user"]) {
          return <TableEmptyValue />;
        }

        return <UserElement user={item["user"] as User} />;
      },
    },
    { field: { createdAt: true }, title: "Sent at", type: FieldType.DateTime },
    {
      field: { status: true },
      title: "Status",
      type: FieldType.Text,
      /*
       * What the status means: Success is the push service's, which turns
       * to Error should its receipt say the push was not delivered (#11138).
       */
      getElement: (item: PushNotificationLog): ReactElement => {
        return (
          <NotificationLogStatusPill
            kind={NotificationLogKind.Push}
            status={item.status}
            statusMessage={item.statusMessage}
          />
        );
      },
    },
  ];

  const defaultFilters: Array<Filter<PushNotificationLog>> = [
    { field: { createdAt: true }, title: "Sent at", type: FieldType.Date },
    {
      field: { deviceName: true },
      title: "Device Name",
      type: FieldType.Text,
    },
    {
      field: { status: true },
      title: "Status",
      type: FieldType.Dropdown,
      filterDropdownOptions: getNotificationLogStatusFilterOptions(
        NotificationLogKind.Push,
      ),
    },
  ];

  return (
    <>
      <ModelTable<PushNotificationLog>
        modelType={PushNotificationLog}
        id={
          props.singularName
            ? `${props.singularName.replace(/\s+/g, "-").toLowerCase()}-push-logs-table`
            : "push-logs-table"
        }
        name="Push Logs"
        isDeleteable={false}
        isEditable={false}
        isCreateable={false}
        showViewIdButton={true}
        isViewable={false}
        userPreferencesKey={
          props.singularName
            ? `${props.singularName.replace(/\s+/g, "-").toLowerCase()}-push-logs-table`
            : "push-logs-table"
        }
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
          ...(props.query || {}),
        }}
        selectMoreFields={{
          title: true,
          statusMessage: true,
          body: true,
          deviceName: true,
          user: {
            name: true,
            email: true,
            profilePictureId: true,
          },
        }}
        cardProps={{
          title: "Push Logs",
          description: props.singularName
            ? translator.translateTemplate(
                "Push notifications sent for this {{itemName}}.",
                {
                  itemName: translatableTerm(props.singularName, {
                    inSentence: true,
                  }),
                },
              )
            : "Push notifications sent for this project.",
        }}
        noItemsMessage={
          props.singularName
            ? translator.translateTemplate(
                "No Push logs for this {{itemName}}.",
                {
                  itemName: translatableTerm(props.singularName, {
                    inSentence: true,
                  }),
                },
              )
            : "No Push logs."
        }
        showRefreshButton={true}
        documentationLink={NOTIFICATION_LOGS_DOCUMENTATION}
        columns={defaultColumns}
        filters={defaultFilters}
        actionButtons={[
          {
            title: "View Message",
            buttonStyleType: ButtonStyleType.NORMAL,
            icon: IconProp.List,
            onClick: async (
              item: PushNotificationLog,
              onCompleteAction: VoidFunction,
            ) => {
              const title: string = item["title"] as string;
              const body: string = item["body"] as string;
              const combinedMessage: string = `${title ? `**${title}**\n\n` : ""}${body ? `${body}` : ""}`;
              setModalText(<MarkdownViewer text={combinedMessage} />);
              setModalTitle("Push Notification Message");
              setShowModal(true);
              onCompleteAction();
            },
          },
          {
            title: "View Status Message",
            buttonStyleType: ButtonStyleType.NORMAL,
            icon: IconProp.Error,
            onClick: async (
              item: PushNotificationLog,
              onCompleteAction: VoidFunction,
            ) => {
              setModalText(
                <LogStatusMessage
                  statusMessage={item["statusMessage"]}
                  channel={OnCallPageChannel.Push}
                />,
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
            setShowModal(false);
          }}
          submitButtonText="Close"
          submitButtonType={ButtonStyleType.NORMAL}
        />
      )}
    </>
  );
};

export default PushLogsTable;
