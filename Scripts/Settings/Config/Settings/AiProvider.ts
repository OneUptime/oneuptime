import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const AiProviderSettings: SettingGroupDefinition = {
  id: "ai-provider",
  title: "LLM provider",
  template: SettingTemplatePart.Start,
  settings: [
    {
      name: "GLOBAL_LLM_PROVIDER_TYPE",
      type: SettingType.String,
      description:
        "The kind of LLM provider every project can use, set up as the server starts.",
      overridesPage: "/admin/settings/llm-providers",
      helm: null,
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_LLM_PROVIDER_NAME",
      type: SettingType.String,
      description: "That provider's name, as projects see it.",
      defaultValue: "Global LLM Provider",
      overridesPage: "/admin/settings/llm-providers",
      helm: null,
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_LLM_PROVIDER_DESCRIPTION",
      type: SettingType.String,
      description: "That provider's description, as projects see it.",
      overridesPage: "/admin/settings/llm-providers",
      helm: null,
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_LLM_PROVIDER_BASE_URL",
      type: SettingType.String,
      description: "The address OneUptime reaches that provider at.",
      overridesPage: "/admin/settings/llm-providers",
      helm: null,
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_LLM_PROVIDER_MODEL_NAME",
      type: SettingType.String,
      description: "The model OneUptime asks.",
      overridesPage: "/admin/settings/llm-providers",
      helm: null,
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME",
      type: SettingType.String,
      description: "A faster model for quick answers.",
      overridesPage: "/admin/settings/llm-providers",
      helm: null,
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_LLM_PROVIDER_API_KEY",
      type: SettingType.Secret,
      description: "That provider's API key.",
      overridesPage: "/admin/settings/llm-providers",
      helm: null,
      template: {
        value: "",
      },
    },
  ] as Array<SettingDefinition>,
};

export default AiProviderSettings;
