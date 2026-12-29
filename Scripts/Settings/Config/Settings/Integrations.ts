import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const IntegrationsSettings: SettingGroupDefinition = {
  id: "integrations",
  title: "Integrations",
  template: SettingTemplatePart.Advanced,
  settings: [
    {
      name: "SLACK_APP_CLIENT_ID",
      type: SettingType.String,
      helm: "slackApp.clientId",
      template: {
        value: "",
        comment: ["Connect OneUptime with Slack App"],
      },
    },
    {
      name: "SLACK_APP_CLIENT_SECRET",
      type: SettingType.Secret,
      helm: "slackApp.clientSecret",
      template: {
        value: "",
      },
    },
    {
      name: "SLACK_APP_SIGNING_SECRET",
      type: SettingType.Secret,
      helm: "slackApp.signingSecret",
      template: {
        value: "",
      },
    },
    {
      name: "MICROSOFT_TEAMS_APP_CLIENT_ID",
      type: SettingType.String,
      helm: "microsoftTeamsApp.clientId",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Microsoft Teams: a Microsoft Entra app registration for your organization",
          "only (Single tenant), and an Azure Bot of type Single Tenant for it.",
          "See: https://oneuptime.com/docs/self-hosted/microsoft-teams-integration",
          "MICROSOFT_TEAMS_APP_CLIENT_ID: the Application (client) ID, which is also",
          "  the bot id of the Teams app package.",
          "MICROSOFT_TEAMS_APP_CLIENT_SECRET: the client secret's VALUE, not its",
          "  Secret ID (the value is the longer string).",
          "MICROSOFT_TEAMS_APP_TENANT_ID: the Directory (tenant) ID. The bot",
          "  authenticates in this tenant, and people sign in to it to connect their",
          "  Microsoft Teams account.",
          "MICROSOFT_TEAMS_CLOUD: the Microsoft cloud your Microsoft 365 tenant is in.",
          "  Leave it empty for the commercial cloud. For a US Government cloud set",
          "  gcc, gcc-high or dod: the bot, the Microsoft Teams sign-ins and the Teams",
          "  meetings app below then use that cloud's hosts. For gcc-high and dod,",
          "  register the app and create the Azure Bot in Azure Government.",
        ],
      },
    },
    {
      name: "MICROSOFT_TEAMS_APP_CLIENT_SECRET",
      type: SettingType.Secret,
      helm: "microsoftTeamsApp.clientSecret",
      template: {
        value: "",
      },
    },
    {
      name: "MICROSOFT_TEAMS_APP_TENANT_ID",
      type: SettingType.String,
      helm: "microsoftTeamsApp.tenantId",
      template: {
        value: "",
      },
    },
    {
      name: "MICROSOFT_TEAMS_CLOUD",
      type: SettingType.String,
      helm: "microsoftTeamsApp.cloud",
      template: {
        value: "",
      },
    },
    {
      name: "ZOOM_APP_CLIENT_ID",
      type: SettingType.String,
      helm: "zoomApp.clientId",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Video calls: connect Zoom, Google Meet and Microsoft Teams in one click",
          "(Project Settings > Workspace > Video Calls). Someone signs in to the",
          "provider and allows this server's app to create meetings as that account.",
          "A provider whose client id and secret are both set is connected by signing",
          "in; without them, projects connect their own Zoom, Google or Microsoft app",
          "instead.",
          "",
          "Register these redirect URIs on the apps (replace <HOST> with HOST above):",
          "  https://<HOST>/api/video-call-oauth/zoom/callback",
          "  https://<HOST>/api/video-call-oauth/google-meet/callback",
          "  https://<HOST>/api/video-call-oauth/microsoft-teams/callback",
          "See: https://oneuptime.com/docs/workspace-connections/video-calls#one-click-connect-on-a-self-hosted-server",
          "",
          "Zoom: a General app (user-managed) with the meeting:write:meeting and",
          "user:read:user scopes, and, for call transcripts (Get from Zoom and Record",
          "and transcribe incident calls), cloud_recording:read:list_recording_files and",
          "cloud_recording:read:meeting_transcript. ZOOM_APP_WEBHOOK_SECRET_TOKEN is the",
          "app's Secret Token, which verifies the event Zoom sends to",
          "https://<HOST>/api/video-call-oauth/zoom/events when someone removes the app.",
        ],
      },
    },
    {
      name: "ZOOM_APP_CLIENT_SECRET",
      type: SettingType.Secret,
      helm: "zoomApp.clientSecret",
      template: {
        value: "",
      },
    },
    {
      name: "ZOOM_APP_WEBHOOK_SECRET_TOKEN",
      type: SettingType.Secret,
      helm: "zoomApp.webhookSecretToken",
      template: {
        value: "",
      },
    },
    {
      name: "GOOGLE_MEET_APP_CLIENT_ID",
      type: SettingType.String,
      helm: "googleMeetApp.clientId",
      template: {
        value: "",
        comment: [
          "Google: an OAuth client (web application) in a Google Cloud project with the",
          "Google Meet REST API enabled.",
        ],
      },
    },
    {
      name: "GOOGLE_MEET_APP_CLIENT_SECRET",
      type: SettingType.Secret,
      helm: "googleMeetApp.clientSecret",
      template: {
        value: "",
      },
    },
    {
      name: "MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID",
      type: SettingType.String,
      helm: "microsoftTeamsMeetingsApp.clientId",
      template: {
        value: "",
        comment: [
          "Microsoft: an Entra app registration with the delegated",
          "OnlineMeetings.ReadWrite permission (and Calendars.ReadWrite and",
          "OnlineMeetingTranscript.Read.All, which a project that records and",
          "transcribes its incident calls asks for) - not the Teams bot's registration",
          "above.",
          "A multi-tenant app needs no tenant ID. For an app registered for your own",
          "organization only (single tenant), set MICROSOFT_TEAMS_MEETINGS_APP_TENANT_ID",
          "to its Directory (tenant) ID: its sign-in then goes to that tenant.",
        ],
      },
    },
    {
      name: "MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET",
      type: SettingType.Secret,
      helm: "microsoftTeamsMeetingsApp.clientSecret",
      template: {
        value: "",
      },
    },
    {
      name: "MICROSOFT_TEAMS_MEETINGS_APP_TENANT_ID",
      type: SettingType.String,
      helm: "microsoftTeamsMeetingsApp.tenantId",
      template: {
        value: "",
      },
    },
    {
      name: "CLOUD_CONNECT_AWS_ACCESS_KEY_ID",
      type: SettingType.String,
      isSecret: true,
      helm: "cloudConnect.aws.accessKeyId",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Cloud > Connect: this server's own AWS identity, which signs in to the",
          "read-only IAM roles customers create for it. Optional: without a key here,",
          "OneUptime signs in as the server's own IAM role - its pods' role on Amazon",
          "EKS, its ECS task role or its EC2 instance profile - or the AWS profile",
          "AWS_PROFILE names, which must then be allowed sts:AssumeRole. Set an IAM",
          "user's access key here, allowed to call sts:AssumeRole and nothing else, to",
          "sign in as that user instead: when set, it wins. With an identity, an AWS",
          "account is connected with a role (nothing secret is stored); without one,",
          "with a read-only access key. Azure and Google Cloud need nothing here.",
        ],
      },
    },
    {
      name: "CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY",
      type: SettingType.Secret,
      helm: "cloudConnect.aws.secretAccessKey",
      template: {
        value: "",
      },
    },
    {
      name: "SECURITY_EVENT_CONNECTIONS_ALLOW_SERVER_AWS_IDENTITY",
      type: SettingType.Boolean,
      defaultValue: "false",
      helm: "securityEventConnections.allowServerAwsIdentity",
      template: {
        value: "false",
        isNewBlock: true,
        comment: [
          "Whether AWS Security Hub connections (Security Events > Connections) may sign",
          "in as this server's own AWS identity, so that no access key is stored. The",
          "identity is the server's IAM role on Amazon EKS, ECS or EC2, or the AWS",
          "profile AWS_PROFILE names. A connection can name a role that identity signs in",
          "to first, such as one in the account that holds your Security Hub findings.",
          "",
          "The identity is the whole server's. Set to true, everyone who can add a",
          "connection, in every project, can read the findings it may read. Leave it off",
          "when projects on this server belong to people who should not see that.",
          "It does nothing with BILLING_ENABLED=true.",
        ],
      },
    },
    {
      name: "GITHUB_APP_ID",
      type: SettingType.String,
      helm: "gitHubApp.id",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "GitHub App Configuration",
          "Create a GitHub App at https://github.com/settings/apps",
          "Required for connecting GitHub repositories to OneUptime",
          "",
          'The GitHub App must have "Request user authorization (OAuth) during',
          'installation" enabled. OneUptime exchanges the OAuth code GitHub returns to',
          "confirm the person installing the app actually controls the installation",
          "before connecting it to their project; without it, connecting is refused.",
          "CLIENT_ID and CLIENT_SECRET are required for that exchange.",
          "",
          "GITHUB_APP_WEBHOOK_SECRET is also required: webhooks whose signature cannot",
          "be verified are rejected rather than trusted.",
          "",
          "GITHUB_APP_NAME must match the app's real name on GitHub. The app's mention",
          "handle is derived from it (lowercased, spaces to hyphens), so an app named",
          '"Acme AI" is addressed as "@acme-ai" — get this wrong and mentions silently',
          'never match. Answering mentions also needs the app to hold the "Issues:',
          'Read & write" permission and to be subscribed to the Issue comment, Issues,',
          "Pull request, Pull request review and Pull request review comment events.",
          "See: https://oneuptime.com/docs/self-hosted/github-integration",
          "and: https://oneuptime.com/docs/ai/github-app",
        ],
      },
    },
    {
      name: "GITHUB_APP_NAME",
      type: SettingType.String,
      helm: "gitHubApp.name",
      template: {
        value: "",
      },
    },
    {
      name: "GITHUB_APP_CLIENT_ID",
      type: SettingType.String,
      helm: "gitHubApp.clientId",
      template: {
        value: "",
      },
    },
    {
      name: "GITHUB_APP_CLIENT_SECRET",
      type: SettingType.Secret,
      helm: "gitHubApp.clientSecret",
      template: {
        value: "",
      },
    },
    {
      name: "GITHUB_APP_PRIVATE_KEY",
      type: SettingType.Secret,
      helm: "gitHubApp.privateKey",
      template: {
        value: "",
      },
    },
    {
      name: "GITHUB_APP_WEBHOOK_SECRET",
      type: SettingType.Secret,
      helm: "gitHubApp.webhookSecret",
      template: {
        value: "",
      },
    },
    {
      name: "INBOUND_EMAIL_DOMAIN",
      type: SettingType.String,
      helm: "inboundEmail.domain",
      template: {
        value: "",
        comment: [
          "The domain configured for inbound email (e.g., inbound.yourdomain.com)",
        ],
      },
    },
    {
      name: "INBOUND_EMAIL_WEBHOOK_SECRET",
      type: SettingType.Secret,
      helm: "inboundEmail.webhookSecret",
      template: {
        value: "",
        comment: [
          "Required once INBOUND_EMAIL_DOMAIN is set: a long random value of your own",
          "(openssl rand -hex 32 makes one), which the Destination URL in SendGrid's",
          "Inbound Parse settings ends with:",
          "https://<your OneUptime host>/incoming-email/sendgrid/<this value>.",
          "While it is empty, OneUptime refuses every email SendGrid delivers.",
        ],
      },
    },
  ] as Array<SettingDefinition>,
};

export default IntegrationsSettings;
