import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const DevelopmentSettings: SettingGroupDefinition = {
  id: "development",
  title: "Development and tests only",
  // In config.cloud.example.env: a self-hosted server needs none of them (#12851).
  template: SettingTemplatePart.Cloud,
  settings: [
    {
      name: "DATABASE_MIGRATIONS_HOST",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
      defaultValue: "localhost",
      template: {
        value: "localhost",
        comment: [
          "Where npm run generate-postgres-migration and npm run",
          "check-postgres-schema-drift reach PostgreSQL from this machine. An empty",
          "DATABASE_MIGRATIONS_PORT is DATABASE_PUBLISHED_PORT, where the stack",
          "publishes it.",
        ],
      },
    },
    {
      name: "DATABASE_MIGRATIONS_PORT",
      type: SettingType.Integer,
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "E2E_TEST_IS_USER_REGISTERED",
      type: SettingType.Boolean,
      isExact: true,
      helm: "cronJobs.e2e.isUserRegistered",
      template: {
        value: "false",
        isNewBlock: true,
        comment: ["Thse env vars are for E2E tests"],
      },
    },
    {
      name: "E2E_TEST_REGISTERED_USER_EMAIL",
      type: SettingType.String,
      isSecret: true,
      helm: "cronJobs.e2e.registeredUserEmail",
      template: {
        value: "",
      },
    },
    {
      name: "E2E_TEST_REGISTERED_USER_PASSWORD",
      type: SettingType.Secret,
      helm: "cronJobs.e2e.registeredUserPassword",
      template: {
        value: "",
      },
    },
    {
      name: "E2E_TEST_STATUS_PAGE_URL",
      type: SettingType.String,
      helm: "cronJobs.e2e.statusPageUrl",
      template: {
        value: "",
        comment: [
          "If you want to run the E2E tests on a status page, then you need to fill in the URL. ",
        ],
      },
    },
    {
      name: "E2E_TESTS_FAILED_WEBHOOK_URL",
      type: SettingType.String,
      isSecret: true,
      helm: "cronJobs.e2e.failedWebhookUrl",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "This URL will be called when the E2E tests fail. This should be a GET endpoint.",
        ],
      },
    },
    {
      name: "EXPOSE_VERIFICATION_CODE_IN_API_RESPONSE_FOR_E2E",
      type: SettingType.Boolean,
      defaultValue: "false",
      isExact: true,
    },
  ] as Array<SettingDefinition>,
};

export default DevelopmentSettings;
