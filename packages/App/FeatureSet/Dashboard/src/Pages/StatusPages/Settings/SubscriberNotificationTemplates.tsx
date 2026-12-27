import ProjectUtil from "Common/UI/Utils/Project";
import PageComponentProps from "../../PageComponentProps";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import StatusPageSubscriberNotificationTemplate from "Common/Models/DatabaseModels/StatusPageSubscriberNotificationTemplate";
import StatusPageSubscriberNotificationEventType from "Common/Types/StatusPage/StatusPageSubscriberNotificationEventType";
import StatusPageSubscriberNotificationMethod from "Common/Types/StatusPage/StatusPageSubscriberNotificationMethod";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";
import useAsyncEffect from "use-async-effect";
import { RouteUtil } from "../../../Utils/RouteMap";
import {
  getSubscriberNotificationEventTypeOptions,
  getSubscriberNotificationEventTypeText,
} from "../../../Components/StatusPage/SubscriberNotificationEventTypeOptions";
import {
  getUnusedTemplateReason,
  WEBHOOK_TEMPLATES_NOT_USED,
} from "../../../Components/StatusPage/SubscriberTemplateConfiguration";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import CodeBlock from "Common/UI/Components/CodeBlock/CodeBlock";
import { TemplateVariableGroups } from "Common/Types/Template/TemplateVariable";
import { IncidentCustomFieldTemplateVariablesState } from "../../../Components/StatusPage/IncidentCustomFieldTemplateVariables";
import SubscriberTemplateVariablesFooter, {
  getSubscriberTemplateVariableGroups,
} from "../../../Components/StatusPage/SubscriberTemplateVariables";
import SubscriberTemplateVariablesCopy from "../../../Components/StatusPage/SubscriberTemplateVariablesCopy";
import SubscriberTemplateLivePreview from "../../../Components/StatusPage/SubscriberTemplateLivePreview";
import {
  DefaultSubscriberNotificationTemplate,
  getDefaultSubscriberNotificationTemplate,
  getDefaultTemplateLanguage,
} from "../../../Utils/SubscriberNotificationTemplateDefaults";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  translatableTerm,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

const SubscriberNotificationTemplates: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * The project's incident custom fields, read by the body's variables list
   * once an incident event's body is shown, and offered as variables.
   */
  const [customFields, setCustomFields] =
    useState<IncidentCustomFieldTemplateVariablesState>({ status: "loading" });

  /*
   * Whether the project has Webhook templates, or null until it is known. No
   * webhook uses them, so none can be made here; the tab is there for the
   * ones that were, to be edited or deleted. A count that fails shows it too:
   * nothing that was saved is out of reach.
   */
  const [hasWebhookTemplates, setHasWebhookTemplates] = useState<
    boolean | null
  >(null);

  useAsyncEffect(async () => {
    try {
      const count: number =
        await ModelAPI.count<StatusPageSubscriberNotificationTemplate>({
          modelType: StatusPageSubscriberNotificationTemplate,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            notificationMethod: StatusPageSubscriberNotificationMethod.Webhook,
          },
        });
      setHasWebhookTemplates(count > 0);
    } catch {
      setHasWebhookTemplates(true);
    }
  }, []);

  // The variables a template for the event picked in the form can use.
  const templateVariablesFor: (
    values: FormValues<StatusPageSubscriberNotificationTemplate>,
  ) => TemplateVariableGroups = (
    values: FormValues<StatusPageSubscriberNotificationTemplate>,
  ): TemplateVariableGroups => {
    return getSubscriberTemplateVariableGroups(
      values.eventType as StatusPageSubscriberNotificationEventType | undefined,
      customFields,
    );
  };

  const getTemplateTable: (
    notificationMethod: StatusPageSubscriberNotificationMethod,
  ) => ReactElement = (
    notificationMethod: StatusPageSubscriberNotificationMethod,
  ): ReactElement => {
    const methodDescriptions: Record<
      StatusPageSubscriberNotificationMethod,
      string
    > = {
      [StatusPageSubscriberNotificationMethod.Email]: translationKey(
        "Create custom email notification templates for status page subscribers. Use HTML for formatting.",
      ),
      [StatusPageSubscriberNotificationMethod.SMS]: translationKey(
        "Create custom SMS notification templates for status page subscribers. Use plain text format.",
      ),
      [StatusPageSubscriberNotificationMethod.Slack]: translationKey(
        "Create custom Slack notification templates for status page subscribers. Use Markdown for formatting.",
      ),
      [StatusPageSubscriberNotificationMethod.MicrosoftTeams]: translationKey(
        "Create custom Microsoft Teams notification templates for status page subscribers. Use Markdown for formatting.",
      ),
      [StatusPageSubscriberNotificationMethod.Webhook]:
        WEBHOOK_TEMPLATES_NOT_USED,
    };

    const templateBodyFieldType: FormFieldSchemaType =
      notificationMethod === StatusPageSubscriberNotificationMethod.Email
        ? FormFieldSchemaType.HTML
        : FormFieldSchemaType.LongText;

    return (
      <ModelTable<StatusPageSubscriberNotificationTemplate>
        modelType={StatusPageSubscriberNotificationTemplate}
        id={`subscriber-notification-templates-table-${notificationMethod.toLowerCase().replace(/\s+/g, "-")}`}
        userPreferencesKey={`subscriber-notification-templates-table-${notificationMethod.toLowerCase().replace(/\s+/g, "-")}`}
        saveFilterProps={{
          tableId: `subscriber-notification-templates-table-${notificationMethod.toLowerCase().replace(/\s+/g, "-")}`,
        }}
        name={`Settings > Subscriber Notification Templates > ${notificationMethod}`}
        /*
         * Each tab's rows are its channel's templates, under a card that says
         * which ("Email Templates"): "Create Template", not "Create
         * Subscriber Notification Template".
         */
        singularName="Template"
        pluralName="Templates"
        isDeleteable={true}
        viewPageRoute={RouteUtil.populateRouteParams(props.pageRoute)}
        isEditable={false}
        isCreateable={
          notificationMethod !== StatusPageSubscriberNotificationMethod.Webhook
        }
        createEditModalWidth={ModalWidth.Large}
        isViewable={true}
        cardProps={{
          title: translator.translateTemplate("{{method}} Templates", {
            method: translatableTerm(notificationMethod),
          }),
          description: translator.translateText(
            methodDescriptions[notificationMethod],
          ),
        }}
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
          notificationMethod: notificationMethod,
        }}
        onBeforeCreate={(
          item: StatusPageSubscriberNotificationTemplate,
        ): Promise<StatusPageSubscriberNotificationTemplate> => {
          item.notificationMethod = notificationMethod;
          return Promise.resolve(item);
        }}
        showViewIdButton={true}
        formSteps={[
          {
            title: "Template Info",
            id: "template-info",
          },
          {
            title: "Template Settings",
            id: "template-settings",
          },
          {
            title: "Template Content",
            id: "template-content",
          },
        ]}
        formFields={[
          {
            field: {
              templateName: true,
            },
            title: "Template Name",
            stepId: "template-info",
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
            stepId: "template-info",
            description: "Optional description for this template",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "Description of what this template is used for",
          },
          {
            field: {
              eventType: true,
            },
            title: "Event Type",
            stepId: "template-settings",
            description:
              "Select the type of event this template will be used for. The default template for this event will be loaded as a starting point.",
            fieldType: FormFieldSchemaType.Dropdown,
            // Only the events whose template this channel uses.
            dropdownOptions: getSubscriberNotificationEventTypeOptions().filter(
              (option: DropdownOption): boolean => {
                return !getUnusedTemplateReason({
                  notificationMethod: notificationMethod,
                  eventType:
                    option.value as StatusPageSubscriberNotificationEventType,
                });
              },
            ),
            required: true,
            placeholder: "Select Event Type",
            onChange: (
              value: any,
              currentFormValues: FormValues<StatusPageSubscriberNotificationTemplate>,
              setNewFormValues: (
                values: FormValues<StatusPageSubscriberNotificationTemplate>,
              ) => void,
            ): void => {
              const selectedEventType:
                | StatusPageSubscriberNotificationEventType
                | undefined = value as
                | StatusPageSubscriberNotificationEventType
                | undefined;
              if (!selectedEventType) {
                return;
              }
              const defaults: DefaultSubscriberNotificationTemplate | null =
                getDefaultSubscriberNotificationTemplate(
                  selectedEventType,
                  notificationMethod,
                );
              if (!defaults) {
                return;
              }
              const currentBody: string =
                (currentFormValues.templateBody as string | undefined) || "";
              const currentSubject: string =
                (currentFormValues.emailSubject as string | undefined) || "";
              /*
               * Only seed empty fields so we never clobber edits the user has
               * already made.
               */
              const updated: FormValues<StatusPageSubscriberNotificationTemplate> =
                {
                  ...currentFormValues,
                  eventType: selectedEventType,
                };
              if (currentBody.trim() === "") {
                updated.templateBody = defaults.body;
              }
              if (
                notificationMethod ===
                  StatusPageSubscriberNotificationMethod.Email &&
                defaults.subject &&
                currentSubject.trim() === ""
              ) {
                updated.emailSubject = defaults.subject;
              }
              setNewFormValues(updated);
            },
          },
          ...(notificationMethod ===
          StatusPageSubscriberNotificationMethod.Email
            ? [
                {
                  field: {
                    emailSubject: true,
                  },
                  title: "Email Subject",
                  stepId: "template-content",
                  description:
                    SubscriberTemplateVariablesCopy.emailSubjectDescription,
                  fieldType: FormFieldSchemaType.Text,
                  // The event's variables, under the subject and one "{{" away.
                  templateVariables: templateVariablesFor,
                  templateVariablesDescription:
                    SubscriberTemplateVariablesCopy.variablesDescription,
                  required: false,
                  placeholder: "Update from {{statusPageName}}",
                },
              ]
            : []),
          {
            field: {
              templateBody: true,
            },
            title: "Template Body",
            stepId: "template-content",
            description:
              notificationMethod ===
              StatusPageSubscriberNotificationMethod.Email
                ? SubscriberTemplateVariablesCopy.emailBodyDescription
                : notificationMethod ===
                    StatusPageSubscriberNotificationMethod.SMS
                  ? SubscriberTemplateVariablesCopy.smsBodyDescription
                  : SubscriberTemplateVariablesCopy.markdownBodyDescription,
            fieldType: templateBodyFieldType,
            required: true,
            /*
             * The event's variables, collapsed under the body - with the
             * project's incident custom fields for an incident event - and
             * one click, or one "{{", away from going in.
             */
            templateVariables: templateVariablesFor,
            templateVariablesDescription:
              SubscriberTemplateVariablesCopy.variablesDescription,
            getTemplateVariablesFooter: (
              values: FormValues<StatusPageSubscriberNotificationTemplate>,
            ): ReactElement => {
              return (
                <SubscriberTemplateVariablesFooter
                  eventType={
                    values.eventType as
                      | StatusPageSubscriberNotificationEventType
                      | undefined
                  }
                  onCustomFieldsChange={setCustomFields}
                />
              );
            },
            getFooterElement: (
              values: FormValues<StatusPageSubscriberNotificationTemplate>,
            ): ReactElement => {
              const eventType:
                | StatusPageSubscriberNotificationEventType
                | undefined = values.eventType as
                | StatusPageSubscriberNotificationEventType
                | undefined;
              const defaults: DefaultSubscriberNotificationTemplate | null =
                getDefaultSubscriberNotificationTemplate(
                  eventType,
                  notificationMethod,
                );
              const language: string =
                getDefaultTemplateLanguage(notificationMethod);
              return (
                <div className="mt-4 space-y-4">
                  {/* The template as typed, filled in with sample values. */}
                  <SubscriberTemplateLivePreview
                    eventType={eventType}
                    notificationMethod={notificationMethod}
                    templateBody={values.templateBody as string | undefined}
                    emailSubject={values.emailSubject as string | undefined}
                  />
                  {defaults && (
                    <div className="p-4 bg-indigo-50 rounded-lg border border-indigo-200">
                      <div className="text-sm font-semibold text-indigo-900 mb-1">
                        {translator.translateText("Default Template")}
                      </div>
                      <p className="text-xs text-indigo-700 mb-3">
                        {translator.translateTemplate(
                          "This is the default {{method}} template that is sent when no custom template is configured. It has been pre-filled above so you can tweak the wording, translate it, or use it as a starting point. Hover over the snippet to copy it.",
                          { method: translatableTerm(notificationMethod) },
                        )}
                      </p>
                      {defaults.subject && (
                        <div className="mb-3">
                          <div className="text-xs font-medium text-indigo-900 mb-1">
                            {translator.translateText("Default Subject")}
                          </div>
                          <CodeBlock
                            code={defaults.subject}
                            language="text"
                            maxHeight="80px"
                          />
                        </div>
                      )}
                      <div>
                        <div className="text-xs font-medium text-indigo-900 mb-1">
                          {translator.translateText("Default Body")}
                        </div>
                        <CodeBlock
                          code={defaults.body}
                          language={language}
                          maxHeight="320px"
                        />
                      </div>
                    </div>
                  )}
                </div>
              );
            },
          },
        ]}
        showRefreshButton={true}
        filters={[
          {
            field: {
              templateName: true,
            },
            title: "Template Name",
            type: FieldType.Text,
          },
          {
            field: {
              eventType: true,
            },
            title: "Event Type",
            type: FieldType.Dropdown,
            // Each in the reader's words, as the Event Type column draws it.
            filterDropdownOptions: getSubscriberNotificationEventTypeOptions(),
          },
          {
            field: {
              createdAt: true,
            },
            title: "Created",
            type: FieldType.Date,
          },
        ]}
        columns={[
          {
            field: {
              templateName: true,
            },
            title: "Template Name",
            type: FieldType.Text,
          },
          {
            field: {
              eventType: true,
            },
            title: "Event Type",
            type: FieldType.Text,
            // In the words the Event Type filter offers it in.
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
              createdAt: true,
            },
            title: "Created",
            type: FieldType.DateTime,
          },
        ]}
      />
    );
  };

  if (hasWebhookTemplates === null) {
    return <PageSkeleton shape="table" />;
  }

  return (
    <Fragment>
      <Tabs
        label="Notification Templates"
        tabs={[
          {
            name: "Email",
            children: getTemplateTable(
              StatusPageSubscriberNotificationMethod.Email,
            ),
          },
          {
            name: "SMS",
            children: getTemplateTable(
              StatusPageSubscriberNotificationMethod.SMS,
            ),
          },
          {
            name: "Slack",
            children: getTemplateTable(
              StatusPageSubscriberNotificationMethod.Slack,
            ),
          },
          {
            name: "Microsoft Teams",
            children: getTemplateTable(
              StatusPageSubscriberNotificationMethod.MicrosoftTeams,
            ),
          },
          ...(hasWebhookTemplates
            ? [
                {
                  name: "Webhook",
                  children: getTemplateTable(
                    StatusPageSubscriberNotificationMethod.Webhook,
                  ),
                },
              ]
            : []),
        ]}
        onTabChange={() => {}}
      />
    </Fragment>
  );
};

export default SubscriberNotificationTemplates;
