import CallMessagePreview from "./CallMessagePreview";
import {
  CALL_MESSAGE_COLUMN,
  CALL_MESSAGE_COPY,
  CALL_MESSAGE_PLACE,
  CALL_MESSAGE_TEST_ID,
  CALL_MESSAGE_TITLE,
} from "./CallMessageWords";
import {
  ProjectColumnsEditGate,
  getProjectColumnsEditGate,
} from "../../Pages/Settings/ProjectColumnEditGate";
import Project from "Common/Models/DatabaseModels/Project";
import ObjectID from "Common/Types/ObjectID";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  CALL_MESSAGE_TEMPLATE_VARIABLE_GROUPS,
  CallMessageTemplateProblem,
  describeCallMessageTemplateProblem,
  getCallMessageTemplateProblem,
  toStoredCallMessageTemplate,
} from "Common/Utils/Call/OnCallPageCallMessage";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * The project's own call message (#12547, CallMessageWords), in Project
 * Settings > Notification Channels' More settings: what every on-call call
 * says about its incident, alert or episode after the keys, in place of
 * its title.
 *
 * Written in one box, with the values a call can say a click away under it
 * (the form's Template variables, and "{{" as it is typed), and under that
 * the call it makes for an example incident, which follows the typing
 * (CallMessagePreview). A variable no call can say is refused there, as
 * the server refuses it. Read back, the card shows the message as written
 * and the same call.
 *
 * A card of its own module, with a default export, as every card folded
 * under a page's More settings is (#9464).
 */

export interface CallMessageCardProps {
  projectId: ObjectID;
  // Told the message, once read and after each save, for the folded header.
  onChange?: ((message: string | null) => void) | undefined;
}

const CallMessageCard: FunctionComponent<CallMessageCardProps> = (
  props: CallMessageCardProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * Project Owner or Project Admin, the column's own update list: the
   * table's is wider, and would hand others a save the server refuses.
   */
  const editGate: ProjectColumnsEditGate = getProjectColumnsEditGate({
    fields: [CALL_MESSAGE_COLUMN],
    buttonTitle: CALL_MESSAGE_COPY.button,
  });

  const projectName: string | undefined =
    ProjectUtil.getCurrentProject()?.name || undefined;

  return (
    <div data-testid={CALL_MESSAGE_TEST_ID}>
      <CardModelDetail<Project>
        name="Project Call Message"
        cardProps={{
          title: CALL_MESSAGE_TITLE,
          description: CALL_MESSAGE_COPY.cardDescription,
          id: CALL_MESSAGE_PLACE,
          buttons: editGate.lockedButtons,
        }}
        isEditable={editGate.isEditable}
        editButtonText={CALL_MESSAGE_COPY.button}
        // Titled like the button that opens it.
        editModalTitle={CALL_MESSAGE_COPY.button}
        formFields={[
          {
            field: {
              callMessageTemplate: true,
            },
            title: CALL_MESSAGE_COPY.fieldTitle,
            fieldType: FormFieldSchemaType.LongText,
            /*
             * Optional: emptied, calls say the title - an answer of its own,
             * which the call under the box shows, so no "(Optional)".
             */
            required: false,
            hideOptionalLabel: true,
            placeholder: CALL_MESSAGE_COPY.placeholder,
            autoGrow: true,
            // The card says what it is for, and the call under it what it does.
            hideColumnDescription: true,
            templateVariables: CALL_MESSAGE_TEMPLATE_VARIABLE_GROUPS,
            templateVariablesDescription:
              CALL_MESSAGE_COPY.variablesDescription,
            customValidation: (values: FormValues<Project>): string | null => {
              const problem: CallMessageTemplateProblem | null =
                getCallMessageTemplateProblem(values.callMessageTemplate);

              return problem
                ? describeCallMessageTemplateProblem(problem, translator)
                : null;
            },
            getFooterElement: (values: FormValues<Project>): ReactElement => {
              return (
                <CallMessagePreview
                  template={values.callMessageTemplate}
                  projectName={projectName}
                />
              );
            },
          },
        ]}
        modelDetailProps={{
          modelType: Project,
          id: "model-detail-project-call-message",
          fields: [
            {
              field: {
                callMessageTemplate: true,
              },
              title: CALL_MESSAGE_COPY.fieldTitle,
              fieldType: FieldType.Element,
              getElement: (item: Project): ReactElement => {
                const message: string | null = toStoredCallMessageTemplate(
                  item.callMessageTemplate,
                );

                return (
                  <div data-testid={`${CALL_MESSAGE_TEST_ID}-summary`}>
                    {message ? (
                      <p
                        data-testid={`${CALL_MESSAGE_TEST_ID}-written`}
                        dir="auto"
                        className="whitespace-pre-wrap break-words text-gray-900"
                      >
                        {message}
                      </p>
                    ) : (
                      <p
                        data-testid={`${CALL_MESSAGE_TEST_ID}-none`}
                        className="text-gray-600"
                      >
                        {translator.translateText(CALL_MESSAGE_COPY.noMessage)}
                      </p>
                    )}
                    <CallMessagePreview
                      template={message}
                      projectName={projectName}
                    />
                  </div>
                );
              },
            },
          ],
          modelId: props.projectId,
          onItemLoaded: (item: Project): void => {
            props.onChange?.(
              toStoredCallMessageTemplate(item.callMessageTemplate),
            );
          },
        }}
      />
    </div>
  );
};

export default CallMessageCard;
