import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageComponentProps from "../../PageComponentProps";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ModelDelete from "Common/UI/Components/ModelDelete/ModelDelete";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import StatusPageSubscriberNotificationTemplate from "Common/Models/DatabaseModels/StatusPageSubscriberNotificationTemplate";
import StatusPageSubscriberNotificationTemplateStatusPage from "Common/Models/DatabaseModels/StatusPageSubscriberNotificationTemplateStatusPage";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageSubscriberNotificationEventType from "Common/Types/StatusPage/StatusPageSubscriberNotificationEventType";
import StatusPageSubscriberNotificationMethod from "Common/Types/StatusPage/StatusPageSubscriberNotificationMethod";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
  useEffect,
} from "react";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Card from "Common/UI/Components/Card/Card";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { getSubscriberNotificationTemplateVariablesDocumentation } from "../../../Utils/SubscriberNotificationTemplateVariables";
import IncidentCustomFieldTemplateVariables, {
  IncidentCustomFieldTemplateVariablesState,
} from "../../../Components/StatusPage/IncidentCustomFieldTemplateVariables";
import SubscriberTemplateLivePreview from "../../../Components/StatusPage/SubscriberTemplateLivePreview";
import SubscriberTemplateVariablesFooter, {
  getSubscriberTemplateVariableGroups,
} from "../../../Components/StatusPage/SubscriberTemplateVariables";
import SubscriberTemplateVariablesCopy from "../../../Components/StatusPage/SubscriberTemplateVariablesCopy";
import { getSubscriberNotificationEventTypeText } from "../../../Components/StatusPage/SubscriberNotificationEventTypeOptions";
import { getUnusedTemplateReason } from "../../../Components/StatusPage/SubscriberTemplateConfiguration";
import { TemplateVariableGroups } from "Common/Types/Template/TemplateVariable";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

const SubscriberNotificationTemplateView: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();
  const [eventType, setEventType] = useState<
    StatusPageSubscriberNotificationEventType | undefined
  >(undefined);
  const [notificationMethod, setNotificationMethod] = useState<
    StatusPageSubscriberNotificationMethod | undefined
  >(undefined);
  /*
   * The project's incident custom fields, read by the body's variables list
   * once the Edit dialog shows an incident event's body.
   */
  const [customFields, setCustomFields] =
    useState<IncidentCustomFieldTemplateVariablesState>({ status: "loading" });

  useEffect(() => {
    // Fetch the template to get its event type
    const fetchTemplate: () => Promise<void> = async (): Promise<void> => {
      try {
        const template: StatusPageSubscriberNotificationTemplate | null =
          await ModelAPI.getItem<StatusPageSubscriberNotificationTemplate>({
            modelType: StatusPageSubscriberNotificationTemplate,
            id: modelId,
            select: {
              eventType: true,
              notificationMethod: true,
            },
          });
        if (template) {
          setEventType(template.eventType);
          setNotificationMethod(template.notificationMethod);
        }
      } catch {
        // Handle error silently - the card will show generic variables
      }
    };
    fetchTemplate();
  }, [modelId.toString()]);

  // Why no subscriber ever gets this template, or null when it can be used.
  const unusedReason: string | null = getUnusedTemplateReason({
    notificationMethod,
    eventType,
  });

  // What the template's content can use: the variables of its event.
  const templateVariableGroups: TemplateVariableGroups =
    getSubscriberTemplateVariableGroups(eventType, customFields);

  const getTemplateBodyFieldType: () => FormFieldSchemaType =
    (): FormFieldSchemaType => {
      if (notificationMethod === StatusPageSubscriberNotificationMethod.Email) {
        return FormFieldSchemaType.HTML;
      }
      return FormFieldSchemaType.LongText;
    };

  return (
    <Fragment>
      {unusedReason && (
        <Alert
          type={AlertType.WARNING}
          strongTitle="This Template Is Not Used"
          dataTestId="template-not-used"
          className="mb-5"
          title={unusedReason}
        />
      )}

      {/* Subscriber Notification Template Overview */}
      <CardModelDetail<StatusPageSubscriberNotificationTemplate>
        name="Subscriber Notification Template Details"
        cardProps={{
          title: "Template Overview",
        }}
        createEditModalWidth={ModalWidth.Large}
        isEditable={true}
        formFields={[
          {
            field: {
              templateName: true,
            },
            title: "Template Name",
            description: "A friendly name for this notification template",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "My Custom Template",
          },
          {
            field: {
              templateDescription: true,
            },
            title: "Template Description",
            description: "Optional description for this template",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "Description of what this template is used for",
          },
        ]}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 2,
          modelType: StatusPageSubscriberNotificationTemplate,
          id: "model-detail-subscriber-notification-template",
          fields: [
            {
              field: {
                _id: true,
              },
              title: "Template ID",
              fieldType: FieldType.ObjectID,
            },
            {
              field: {
                templateName: true,
              },
              title: "Template Name",
              fieldType: FieldType.Text,
            },
            {
              field: {
                templateDescription: true,
              },
              title: "Template Description",
              fieldType: FieldType.Text,
            },
            {
              field: {
                eventType: true,
              },
              title: "Event Type",
              fieldType: FieldType.Element,
              // In the words the templates list and its filter draw it in.
              getElement: (
                item: StatusPageSubscriberNotificationTemplate,
              ): ReactElement => {
                return (
                  <span>
                    {getSubscriberNotificationEventTypeText(
                      translator,
                      item.eventType,
                    )}
                  </span>
                );
              },
            },
            {
              field: {
                notificationMethod: true,
              },
              title: "Notification Method",
              fieldType: FieldType.Text,
            },
            {
              field: {
                createdAt: true,
              },
              title: "Created",
              fieldType: FieldType.DateTime,
            },
            {
              field: {
                updatedAt: true,
              },
              title: "Updated",
              fieldType: FieldType.DateTime,
            },
          ],
          modelId: modelId,
        }}
      />

      {/* Template Content Card */}
      <CardModelDetail<StatusPageSubscriberNotificationTemplate>
        name="Template Content"
        cardProps={{
          title: "Template Content",
          description:
            notificationMethod === StatusPageSubscriberNotificationMethod.Email
              ? "The email subject and template body for this notification template."
              : "The template body for this notification template.",
        }}
        createEditModalWidth={ModalWidth.Large}
        isEditable={true}
        formFields={
          notificationMethod === StatusPageSubscriberNotificationMethod.Email
            ? [
                {
                  field: {
                    emailSubject: true,
                  },
                  title: "Email Subject",
                  description:
                    SubscriberTemplateVariablesCopy.emailSubjectDescription,
                  fieldType: FormFieldSchemaType.Text,
                  // The event's variables, under the subject and one "{{" away.
                  templateVariables: templateVariableGroups,
                  templateVariablesDescription:
                    SubscriberTemplateVariablesCopy.variablesDescription,
                  required: false,
                  placeholder: "{{statusPageName}}: {{incidentTitle}}",
                },
                {
                  field: {
                    templateBody: true,
                  },
                  title: "Template Body",
                  description:
                    "The template content using HTML. You can use template variables.",
                  fieldType: getTemplateBodyFieldType(),
                  required: true,
                  placeholder:
                    "<p>Hello,</p><p>{{incidentTitle}} has been created.</p>",
                  // The event's variables, collapsed under the body.
                  templateVariables: templateVariableGroups,
                  templateVariablesDescription:
                    SubscriberTemplateVariablesCopy.variablesDescription,
                  getTemplateVariablesFooter: (): ReactElement => {
                    return (
                      <SubscriberTemplateVariablesFooter
                        eventType={eventType}
                        onCustomFieldsChange={setCustomFields}
                      />
                    );
                  },
                  // The subject and body as typed, filled in with sample values.
                  getFooterElement: (
                    values: FormValues<StatusPageSubscriberNotificationTemplate>,
                  ): ReactElement => {
                    return (
                      <div className="mt-4">
                        <SubscriberTemplateLivePreview
                          eventType={eventType}
                          notificationMethod={notificationMethod}
                          templateBody={
                            values.templateBody as string | undefined
                          }
                          emailSubject={
                            values.emailSubject as string | undefined
                          }
                        />
                      </div>
                    );
                  },
                },
              ]
            : [
                {
                  field: {
                    templateBody: true,
                  },
                  title: "Template Body",
                  description:
                    notificationMethod ===
                    StatusPageSubscriberNotificationMethod.SMS
                      ? "The template content using plain text. Keep it concise for SMS. You can use template variables."
                      : "The template content. For Slack/Teams: Use Markdown. You can use template variables.",
                  fieldType: getTemplateBodyFieldType(),
                  required: true,
                  placeholder:
                    notificationMethod ===
                    StatusPageSubscriberNotificationMethod.SMS
                      ? "{{statusPageName}}: {{incidentTitle}} - {{incidentDescription}}"
                      : "**{{incidentTitle}}**\n{{incidentDescription}}",
                  // The event's variables, collapsed under the body.
                  templateVariables: templateVariableGroups,
                  templateVariablesDescription:
                    SubscriberTemplateVariablesCopy.variablesDescription,
                  getTemplateVariablesFooter: (): ReactElement => {
                    return (
                      <SubscriberTemplateVariablesFooter
                        eventType={eventType}
                        onCustomFieldsChange={setCustomFields}
                      />
                    );
                  },
                  // The body as typed, filled in with sample values.
                  getFooterElement: (
                    values: FormValues<StatusPageSubscriberNotificationTemplate>,
                  ): ReactElement => {
                    return (
                      <div className="mt-4">
                        <SubscriberTemplateLivePreview
                          eventType={eventType}
                          notificationMethod={notificationMethod}
                          templateBody={
                            values.templateBody as string | undefined
                          }
                        />
                      </div>
                    );
                  },
                },
              ]
        }
        modelDetailProps={{
          showDetailsInNumberOfColumns: 1,
          modelType: StatusPageSubscriberNotificationTemplate,
          id: "model-detail-template-content",
          /*
           * Which rows this card shows depends on notificationMethod, which
           * the page only learns after the card has already fetched. Select
           * the subject up front so the Email Subject row has a value the
           * moment it appears, without refetching.
           */
          selectMoreFields: {
            emailSubject: true,
          },
          fields:
            notificationMethod === StatusPageSubscriberNotificationMethod.Email
              ? [
                  {
                    field: {
                      emailSubject: true,
                    },
                    title: "Email Subject",
                    fieldType: FieldType.Text,
                  },
                  {
                    field: {
                      templateBody: true,
                    },
                    title: "Template Body",
                    fieldType: FieldType.HTML,
                  },
                ]
              : [
                  {
                    field: {
                      templateBody: true,
                    },
                    title: "Template Body",
                    fieldType:
                      notificationMethod ===
                      StatusPageSubscriberNotificationMethod.SMS
                        ? FieldType.Text
                        : FieldType.Markdown,
                  },
                ],
          modelId: modelId,
        }}
      />

      {/* Template Variables Reference */}
      <Card
        title="Template Variables Reference"
        description={
          notificationMethod === StatusPageSubscriberNotificationMethod.Email
            ? "Available variables you can use in your template body and email subject based on the selected event type."
            : "Available variables you can use in your template body based on the selected event type."
        }
      >
        <div className="space-y-4">
          <MarkdownViewer
            text={getSubscriberNotificationTemplateVariablesDocumentation(
              eventType,
              notificationMethod,
            )}
          />
          {/* An incident event: the project's custom fields and their keys. */}
          <IncidentCustomFieldTemplateVariables eventType={eventType} />
        </div>
      </Card>

      {/*
       * Connected Status Pages. A template that is never used is linked to no
       * more of them; the key draws the table anew once that is known, as it
       * keeps the buttons it was first drawn with.
       */}
      <ModelTable<StatusPageSubscriberNotificationTemplateStatusPage>
        key={unusedReason ? "not-used" : "used"}
        modelType={StatusPageSubscriberNotificationTemplateStatusPage}
        id="status-pages-for-template-table"
        userPreferencesKey="status-pages-for-template-table"
        saveFilterProps={{
          tableId: "status-pages-for-template-table",
        }}
        name="Subscriber Notification Template > Status Pages"
        isDeleteable={true}
        createVerb="Link"
        isCreateable={!unusedReason}
        isEditable={false}
        isViewable={false}
        query={{
          statusPageSubscriberNotificationTemplateId: modelId,
        }}
        onBeforeCreate={(
          item: StatusPageSubscriberNotificationTemplateStatusPage,
        ): Promise<StatusPageSubscriberNotificationTemplateStatusPage> => {
          item.statusPageSubscriberNotificationTemplateId = modelId;
          return Promise.resolve(item);
        }}
        cardProps={{
          title: "Connected Status Pages",
          description: unusedReason
            ? "Status pages this template is linked to."
            : "Status pages that use this notification template. Link this template to more status pages or remove existing connections.",
        }}
        noItemsMessage={"This template is not linked to any status pages yet."}
        showRefreshButton={true}
        formFields={[
          {
            field: {
              statusPage: true,
            },
            title: "Status Page",
            description: "Select a status page to link this template to.",
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownModal: {
              type: StatusPage,
              labelField: "name",
              valueField: "_id",
            },
            required: true,
            placeholder: "Select Status Page",
          },
        ]}
        filters={[
          {
            field: {
              statusPage: {
                name: true,
              },
            },
            title: "Status Page Name",
            type: FieldType.Text,
          },
        ]}
        columns={[
          {
            field: {
              statusPage: {
                name: true,
              },
            },
            title: "Status Page Name",
            type: FieldType.Element,
            getElement: (
              item: StatusPageSubscriberNotificationTemplateStatusPage,
            ): ReactElement => {
              return (
                <span>
                  {item.statusPage?.name || translator.translateText("Unknown")}
                </span>
              );
            },
          },
          {
            field: {
              createdAt: true,
            },
            title: "Linked At",
            type: FieldType.DateTime,
          },
        ]}
      />

      <ModelDelete
        modelType={StatusPageSubscriberNotificationTemplate}
        modelId={Navigation.getLastParamAsObjectID()}
        onDeleteSuccess={() => {
          Navigation.navigate(
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.STATUS_PAGES_SETTINGS_SUBSCRIBER_NOTIFICATION_TEMPLATES
              ] as Route,
              { modelId },
            ),
          );
        }}
      />
    </Fragment>
  );
};

export default SubscriberNotificationTemplateView;
