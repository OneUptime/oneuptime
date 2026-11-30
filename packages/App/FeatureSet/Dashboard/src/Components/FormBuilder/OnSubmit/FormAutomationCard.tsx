import { getFormTargetSetUpGate } from "./FormTargetChoices";
import Form from "Common/Models/DatabaseModels/Form";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import {
  FormTargetSettings,
  readFormTargetSettings,
} from "Common/Types/Form/FormTargetSettings";
import FormTargetType from "Common/Types/Form/FormTargetType";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import { DropdownValue } from "Common/UI/Components/Dropdown/Dropdown";
import EntityDropdown from "Common/UI/Components/EntityDropdown/EntityDropdown";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useState,
} from "react";

export interface ComponentProps {
  formId: ObjectID;
  targetType: FormTargetType;
  targetSettings: unknown;
  onSaved: () => void;
}

const CARD_TITLE: string = translationKey("On Submit Automation");
const CARD_DESCRIPTION: string = translationKey(
  "Optionally send each submission to an external webhook URL or trigger a project workflow after the record is created.",
);
const WEBHOOK_URL_LABEL: string = translationKey("Webhook URL");
const WEBHOOK_URL_HELP: string = translationKey(
  "Send a POST request with the submission answers and created record reference as JSON.",
);
const TRIGGER_WORKFLOW_LABEL: string = translationKey("Trigger Workflow");
const TRIGGER_WORKFLOW_HELP: string = translationKey(
  "Start an enabled workflow with a Manual trigger when this form is submitted.",
);
const WORKFLOW_PLACEHOLDER: string = translationKey(
  "Select a workflow (optional)",
);
const SAVE_BUTTON_LABEL: string = translationKey("Save Automation Settings");
const SAVED_LABEL: string = translationKey("Saved");
const WEBHOOK_URL_PLACEHOLDER: string =
  "https://example.com/webhooks/oneuptime-form";

const FormAutomationCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const fieldIdPrefix: string = useId();
  const stored: FormTargetSettings = readFormTargetSettings({
    targetType: props.targetType,
    value: props.targetSettings,
  });

  const [webhookUrl, setWebhookUrl] = useState<string>(stored.webhookUrl || "");
  const [triggerWorkflowId, setTriggerWorkflowId] = useState<string>(
    stored.triggerWorkflowId || "",
  );
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const [justSaved, setJustSaved] = useState<boolean>(false);

  const settingsKey: string = JSON.stringify(props.targetSettings ?? null);

  useEffect(() => {
    const refreshed: FormTargetSettings = readFormTargetSettings({
      targetType: props.targetType,
      value: props.targetSettings,
    });
    setWebhookUrl(refreshed.webhookUrl || "");
    setTriggerWorkflowId(refreshed.triggerWorkflowId || "");
  }, [props.targetType, settingsKey]);

  /*
   * Edit Form, then what setting a form up for its target takes: saving
   * targetSettings takes permission to create that kind of record, as the
   * server asks (FormService.assertMaySetUpTarget).
   */
  const formUpdateGate: PermissionGateResult = PermissionGate.check(
    new Form(),
    ModelAction.Update,
  );

  const updateGate: PermissionGateResult = formUpdateGate.isAllowed
    ? getFormTargetSetUpGate(props.targetType)
    : formUpdateGate;

  const isDirty: boolean =
    webhookUrl.trim() !== (stored.webhookUrl || "") ||
    triggerWorkflowId.trim() !== (stored.triggerWorkflowId || "");

  const handleSave: () => Promise<void> = async (): Promise<void> => {
    if (isSaving || !updateGate.isAllowed) {
      return;
    }

    setIsSaving(true);
    setError("");
    setJustSaved(false);

    try {
      const nextSettings: JSONObject = {
        ...readFormTargetSettings({
          targetType: props.targetType,
          value: props.targetSettings,
        }),
      } as JSONObject;

      const cleanUrl: string = webhookUrl.trim();
      const cleanWorkflowId: string = triggerWorkflowId.trim();

      if (cleanUrl) {
        nextSettings["webhookUrl"] = cleanUrl;
      } else {
        delete nextSettings["webhookUrl"];
      }

      if (cleanWorkflowId) {
        nextSettings["triggerWorkflowId"] = cleanWorkflowId;
      } else {
        delete nextSettings["triggerWorkflowId"];
      }

      await ModelAPI.updateById<Form>({
        modelType: Form,
        id: props.formId,
        data: {
          targetSettings: nextSettings,
        },
      });

      setJustSaved(true);
      props.onSaved();
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsSaving(false);
  };

  return (
    <Card
      title={translator.translateText(CARD_TITLE)}
      description={translator.translateText(CARD_DESCRIPTION)}
    >
      <div className="space-y-4" data-testid="form-on-submit-automation">
        <div>
          <label
            className="block text-sm font-medium text-gray-700"
            htmlFor={`${fieldIdPrefix}-webhook-url`}
          >
            {translator.translateText(WEBHOOK_URL_LABEL)}
          </label>
          <p className="mt-0.5 text-xs text-gray-500">
            {translator.translateText(WEBHOOK_URL_HELP)}
          </p>
          <div className="mt-1.5">
            <Input
              id={`${fieldIdPrefix}-webhook-url`}
              type={InputType.URL}
              value={webhookUrl}
              placeholder={WEBHOOK_URL_PLACEHOLDER}
              isPlaceholderTranslated={true}
              disabled={isSaving || !updateGate.isAllowed}
              dataTestId="form-automation-webhook-url"
              onChange={(value: string) => {
                setWebhookUrl(value);
                setJustSaved(false);
              }}
            />
          </div>
        </div>

        <div>
          <label
            className="block text-sm font-medium text-gray-700"
            id={`${fieldIdPrefix}-trigger-workflow`}
          >
            {translator.translateText(TRIGGER_WORKFLOW_LABEL)}
          </label>
          <p className="mt-0.5 text-xs text-gray-500">
            {translator.translateText(TRIGGER_WORKFLOW_HELP)}
          </p>
          <div className="mt-1.5">
            <EntityDropdown
              modelType={Workflow}
              labelField="name"
              valueField="_id"
              query={{ isEnabled: true, isArchived: false }}
              ariaLabelledby={`${fieldIdPrefix}-trigger-workflow`}
              placeholder={translator.translateText(WORKFLOW_PLACEHOLDER)}
              isPlaceholderTranslated={true}
              disabled={isSaving || !updateGate.isAllowed}
              value={triggerWorkflowId || undefined}
              dataTestId="form-automation-trigger-workflow"
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ): void => {
                const picked: string = Array.isArray(value)
                  ? value[0]?.toString() || ""
                  : value
                    ? value.toString()
                    : "";
                setTriggerWorkflowId(picked);
                setJustSaved(false);
              }}
            />
          </div>
        </div>

        {error ? (
          <Alert
            type={AlertType.DANGER}
            title={
              <span>
                <ErrorInSentence message={error} showWhereToLook={true} />
              </span>
            }
            dataTestId="form-automation-error"
          />
        ) : (
          <></>
        )}

        <div className="flex items-center justify-end gap-3 pt-1">
          {justSaved && !isDirty && (
            <span className="text-xs font-medium text-emerald-700">
              {translator.translateText(SAVED_LABEL)}
            </span>
          )}
          <Button
            title={translator.translateText(SAVE_BUTTON_LABEL)}
            icon={IconProp.Check}
            buttonStyle={ButtonStyleType.PRIMARY}
            buttonSize={ButtonSize.Small}
            isLoading={isSaving}
            disabled={!isDirty || isSaving || !updateGate.isAllowed}
            tooltip={updateGate.disabledReason}
            dataTestId="form-automation-save"
            onClick={() => {
              void handleSave();
            }}
          />
        </div>
      </div>
    </Card>
  );
};

export default FormAutomationCard;
