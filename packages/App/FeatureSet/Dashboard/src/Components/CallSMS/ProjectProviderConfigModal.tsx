import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import CallAndSmsProviderTypes, {
  CallAndSmsProviderCapabilities,
  CallAndSmsProviderType,
} from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import { validateProviderConfiguration } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import TwilioConfigUses, {
  TwilioConfigUse,
} from "Common/Types/CallAndSMS/TwilioConfigUse";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import Modal from "Common/UI/Components/Modal/Modal";
import CallAndSmsProviderConfigEditor from "Common/UI/Components/CallAndSMS/CallAndSmsProviderConfigEditor";
import {
  getChangedProviderSecrets,
  getDeliveryReportSecretFieldKey,
  extractInitialProviderFormValues,
  splitProviderFormValues,
} from "Common/UI/Components/CallAndSMS/CallAndSmsProviderFormFields";
import { NOTIFICATION_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import TwilioConfigUseCopy from "./TwilioConfigUseCopy";
import TwilioConfigDefaultCopy from "./TwilioConfigDefaultCopy";

export interface ProjectProviderConfigModalProps {
  existingConfig?: ProjectCallSMSConfig | null | undefined;
  isDefaultOnCreate?: boolean | undefined;
  onClose: () => void;
  onSaved: () => void;
}

const DEFAULT_NON_TWILIO_PROVIDER: CallAndSmsProviderType =
  CallAndSmsProviderType.AwsEndUserMessaging;

function defaultUseForProvider(
  providerType: CallAndSmsProviderType,
): TwilioConfigUse {
  const cap: CallAndSmsProviderCapabilities =
    CallAndSmsProviderTypes.getCapabilities(providerType);

  if (cap.supportsSms && cap.supportsCall) {
    return TwilioConfigUse.CallsAndSms;
  }

  if (cap.supportsSms) {
    return TwilioConfigUse.SmsOnly;
  }

  return TwilioConfigUse.CallsOnly;
}

// The used-for picker's box, which its label names.
const USED_FOR_INPUT_ID: string = "project-provider-used-for-input";

const ProjectProviderConfigModal: FunctionComponent<
  ProjectProviderConfigModalProps
> = (props: ProjectProviderConfigModalProps): ReactElement => {
  const translator: Translator = useTranslator();
  const isEditing: boolean = Boolean(props.existingConfig?.id);

  const savedConfig: JSONObject | undefined = isEditing
    ? (props.existingConfig?.providerConfig as JSONObject | undefined) || {}
    : undefined;

  const initialProvider: CallAndSmsProviderType = props.existingConfig
    ?.providerType
    ? CallAndSmsProviderTypes.toProviderType(props.existingConfig.providerType)
    : DEFAULT_NON_TWILIO_PROVIDER;

  const [name, setName] = useState<string>(props.existingConfig?.name || "");
  const [description, setDescription] = useState<string>(
    props.existingConfig?.description || "",
  );
  const [providerType, setProviderType] =
    useState<CallAndSmsProviderType>(initialProvider);
  const [usedFor, setUsedFor] = useState<TwilioConfigUse>(
    props.existingConfig?.usedFor
      ? TwilioConfigUses.getUse(props.existingConfig.usedFor)
      : defaultUseForProvider(initialProvider),
  );
  const [isProjectDefault, setIsProjectDefault] = useState<boolean>(
    Boolean(props.isDefaultOnCreate),
  );
  const [formValues, setFormValues] = useState<
    Record<string, string | number | boolean | undefined>
  >(
    extractInitialProviderFormValues(
      initialProvider,
      (props.existingConfig?.providerConfig as JSONObject | undefined) ||
        undefined,
    ),
  );
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const [savedDeliveryReportSecret, setSavedDeliveryReportSecret] =
    useState<string>("");

  useEffect(() => {
    const configId: string | undefined = props.existingConfig?.id?.toString();

    if (
      !isEditing ||
      !configId ||
      !getDeliveryReportSecretFieldKey(providerType)
    ) {
      setSavedDeliveryReportSecret("");
      return;
    }

    let isCancelled: boolean = false;

    const loadCallbackSecret: () => Promise<void> = async (): Promise<void> => {
      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(NOTIFICATION_URL.toString()).addRoute(
              "/call-sms-config/delivery-callback-url",
            ),
            data: {
              callSMSConfigId: configId,
            },
            headers: ModelAPI.getCommonHeaders(),
          });

        if (isCancelled || response instanceof HTTPErrorResponse) {
          return;
        }

        const secret: unknown = response.data?.["secret"];
        setSavedDeliveryReportSecret(
          typeof secret === "string" ? secret.trim() : "",
        );
      } catch {
        if (!isCancelled) {
          setSavedDeliveryReportSecret("");
        }
      }
    };

    void loadCallbackSecret();

    return () => {
      isCancelled = true;
    };
  }, [isEditing, props.existingConfig?.id, providerType]);

  useEffect(() => {
    const cap: CallAndSmsProviderCapabilities =
      CallAndSmsProviderTypes.getCapabilities(providerType);

    if (usedFor === TwilioConfigUse.CallsAndSms) {
      if (!cap.supportsSms) {
        setUsedFor(TwilioConfigUse.CallsOnly);
      } else if (!cap.supportsCall) {
        setUsedFor(TwilioConfigUse.SmsOnly);
      }
    } else if (usedFor === TwilioConfigUse.SmsOnly && !cap.supportsSms) {
      setUsedFor(TwilioConfigUse.CallsOnly);
    } else if (usedFor === TwilioConfigUse.CallsOnly && !cap.supportsCall) {
      setUsedFor(TwilioConfigUse.SmsOnly);
    }
  }, [providerType, usedFor]);

  const cap: CallAndSmsProviderCapabilities =
    CallAndSmsProviderTypes.getCapabilities(providerType);

  // What the provider can be used for: its labels are English keys the picker looks up.
  const usedForOptions: Array<DropdownOption> = [
    ...(cap.supportsSms && cap.supportsCall
      ? [
          {
            value: TwilioConfigUse.CallsAndSms,
            label: TwilioConfigUseCopy.callsAndSmsTitle,
          },
        ]
      : []),
    ...(cap.supportsSms
      ? [
          {
            value: TwilioConfigUse.SmsOnly,
            label: TwilioConfigUseCopy.smsOnlyTitle,
          },
        ]
      : []),
    ...(cap.supportsCall
      ? [
          {
            value: TwilioConfigUse.CallsOnly,
            label: TwilioConfigUseCopy.callsOnlyTitle,
          },
        ]
      : []),
  ];

  const editorChannel: TwilioMessageKind | undefined =
    usedFor === TwilioConfigUse.SmsOnly
      ? TwilioMessageKind.SMS
      : usedFor === TwilioConfigUse.CallsOnly
        ? TwilioMessageKind.Call
        : undefined;

  const handleSubmit: () => Promise<void> = async (): Promise<void> => {
    setError("");

    const trimmedName: string = name.trim();

    if (trimmedName.length < 2) {
      setError(
        translator.translateText("Please enter a name for this provider.") ||
          "Please enter a name for this provider.",
      );
      return;
    }

    const split: { providerConfig: JSONObject; providerSecrets: JSONObject } =
      splitProviderFormValues(providerType, formValues);

    const validationError: string | null = validateProviderConfiguration({
      providerType,
      config: split.providerConfig,
      secrets: split.providerSecrets,
      scope: "project",
      kind: editorChannel,
      requireCredentials: !isEditing,
    });

    if (validationError) {
      setError(validationError);
      return;
    }

    setIsSaving(true);

    try {
      if (isEditing && props.existingConfig?.id) {
        const updateData: JSONObject = {
          name: trimmedName,
          description: description.trim(),
          usedFor,
          providerConfig: split.providerConfig,
        };

        const secrets: JSONObject = getChangedProviderSecrets({
          providerType,
          savedConfig,
          values: formValues,
          kind: editorChannel,
        });

        if (Object.keys(secrets).length > 0) {
          updateData["providerSecrets"] = JSON.stringify(secrets);
        }

        await ModelAPI.updateById<ProjectCallSMSConfig>({
          modelType: ProjectCallSMSConfig,
          id: new ObjectID(props.existingConfig.id.toString()),
          data: updateData,
        });
      } else {
        const item: ProjectCallSMSConfig = new ProjectCallSMSConfig();
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

        if (projectId) {
          item.projectId = projectId;
        }

        item.name = trimmedName;
        if (description.trim()) {
          item.description = description.trim();
        }
        item.providerType = providerType;
        item.usedFor = usedFor;
        item.isProjectDefault = isProjectDefault;
        item.providerConfig = split.providerConfig;

        if (Object.keys(split.providerSecrets).length > 0) {
          item.providerSecrets = JSON.stringify(split.providerSecrets);
        }

        await ModelAPI.create<ProjectCallSMSConfig>({
          model: item,
          modelType: ProjectCallSMSConfig,
        });
      }

      props.onSaved();
    } catch (err: unknown) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsSaving(false);
    }
  };

  return (
    <Modal
      // In English: Modal looks its title up itself.
      title={isEditing ? "Configure Provider" : "Add Provider"}
      isLoading={isSaving}
      error={error}
      submitButtonText={translator.translateText("Save") || "Save"}
      onClose={props.onClose}
      onSubmit={() => {
        void handleSubmit();
      }}
    >
      <div className="space-y-4">
        <div>
          <label className="block text-sm font-medium text-gray-700">
            {translator.translateText("Name")}
          </label>
          <input
            type="text"
            value={name}
            data-testid="project-provider-name"
            onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
              setName(e.target.value);
            }}
            className="mt-1 block w-full rounded-md border border-gray-300 px-3 py-2 text-sm text-gray-900 shadow-sm focus:border-indigo-500 focus:outline-none"
          />
        </div>

        <div>
          <label className="block text-sm font-medium text-gray-700">
            {translator.translateText("Description")}
          </label>
          <input
            type="text"
            value={description}
            data-testid="project-provider-description"
            onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
              setDescription(e.target.value);
            }}
            className="mt-1 block w-full rounded-md border border-gray-300 px-3 py-2 text-sm text-gray-900 shadow-sm focus:border-indigo-500 focus:outline-none"
          />
        </div>

        <CallAndSmsProviderConfigEditor
          excludeTwilio={true}
          disableProviderSelection={isEditing}
          isEditing={isEditing}
          savedConfig={savedConfig}
          savedDeliveryReportSecret={savedDeliveryReportSecret}
          channel={editorChannel}
          providerType={providerType}
          values={formValues}
          onProviderTypeChange={(nextType: CallAndSmsProviderType) => {
            setProviderType(nextType);
            setFormValues({});
            setError("");
          }}
          onChange={(
            nextValues: Record<string, string | number | boolean | undefined>,
          ) => {
            setFormValues(nextValues);
          }}
        />

        <div>
          <label
            htmlFor={USED_FOR_INPUT_ID}
            className="block text-sm font-medium text-gray-700"
          >
            {translator.translateText(TwilioConfigUseCopy.fieldTitle) ||
              TwilioConfigUseCopy.fieldTitle}
          </label>
          <Dropdown
            inputId={USED_FOR_INPUT_ID}
            className="mt-1"
            options={usedForOptions}
            value={usedForOptions.find((option: DropdownOption): boolean => {
              return option.value === usedFor;
            })}
            dataTestId="project-provider-used-for"
            isClearable={false}
            onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
              if (TwilioConfigUses.isUse(value)) {
                setUsedFor(value);
              }
            }}
          />
        </div>

        {!isEditing ? (
          <label className="flex items-center justify-between rounded-md border border-gray-200 px-3 py-2">
            <span className="text-sm font-medium text-gray-700">
              {translator.translateText(
                TwilioConfigDefaultCopy.setDefaultTitle,
              ) || TwilioConfigDefaultCopy.setDefaultTitle}
            </span>
            <input
              type="checkbox"
              checked={isProjectDefault}
              data-testid="project-provider-default"
              onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                setIsProjectDefault(e.target.checked);
              }}
              className="h-4 w-4 rounded border-gray-300 text-indigo-600"
            />
          </label>
        ) : (
          <></>
        )}
      </div>
    </Modal>
  );
};

export default ProjectProviderConfigModal;
