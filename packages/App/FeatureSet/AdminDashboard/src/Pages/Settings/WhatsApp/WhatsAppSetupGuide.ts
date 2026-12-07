import { APP_API_URL } from "Common/UI/Config";
import {
  WhatsAppTemplateCatalogEntry,
  getWhatsAppTemplateCatalog,
} from "Common/Types/WhatsApp/WhatsAppConfigValidation";
import { translationKey } from "Common/Types/Translator";
import {
  getGlobalTranslator,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * The setup guide opened from Admin Dashboard > Settings > WhatsApp (via the
 * "Setup Guide" button in the Meta WhatsApp card header), in the reader's
 * language (#8677): each sentence is a key, its markdown kept. What Meta must
 * be given as written stays so - the templates' names, languages, variables
 * and bodies, the callback address, and Meta's own console labels.
 */

export const WHATSAPP_PROJECT_SWITCH_STEP: string = translationKey(
  "In each project that should use WhatsApp, a Project Owner, a **Billing Admin** or someone with **Manage Billing** turns **WhatsApp** on in **Project Settings → Notifications → Notification Channels**. It starts off in every project, and until it is on nobody in the project can add a WhatsApp number.",
);

export const buildWhatsAppSetupMarkdown: (translator?: Translator) => string = (
  translator: Translator = getGlobalTranslator(),
): string => {
  const t: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const catalog: ReadonlyArray<WhatsAppTemplateCatalogEntry> =
    getWhatsAppTemplateCatalog();

  const appApiBaseUrl: string = APP_API_URL.toString().replace(/\/$/, "");
  const primaryWebhookUrl: string = `${appApiBaseUrl}/notification/whatsapp/webhook`;

  const description: string = t(
    "Follow these steps to connect Meta WhatsApp with OneUptime so notifications can be delivered via WhatsApp.",
  );

  const prerequisitesList: Array<string> = [
    t("Meta Business Manager admin access for the WhatsApp Business Account."),
    t("A WhatsApp Business phone number approved for API messaging."),
    t(
      "Admin access to OneUptime with permission to edit global notification settings.",
    ),
  ];

  const setupStepsList: Array<string> = [
    t(
      "Sign in to the [Meta Business Manager](https://business.facebook.com/) with admin access to your WhatsApp Business Account.",
    ),
    t(
      "From **Business Settings → Accounts → WhatsApp Accounts**, create or select the account that owns your sender phone number.",
    ),
    t(
      "In Business Portfolio, create a system user and assign it to the WhatsApp Business Account with the role of **Admin**.",
    ),
    t(
      "Generate a token for this system user and this will be your long-lived access token. Make sure to select the **whatsapp_business_management** and **whatsapp_business_messaging** permissions when generating the token.",
    ),
    t(
      "Paste the **Access Token** and numeric **Phone Number ID** on this page and click **Connect WhatsApp**. OneUptime verifies the credentials with Meta before saving. For an offline server, use **Save credentials without verifying** instead.",
    ),
    t(
      "Create each template listed below in the Meta WhatsApp Manager (start with `oneuptime_test_notification` and `oneuptime_verification_code`). Make sure the template name, language, and variables match exactly, and wait for Meta to approve them.",
    ),
    t(
      "Optional: to check live template approval status from OneUptime, expand **More settings** on this page, add your **Business Account ID** from **Business Settings → Business Info** (or **Business Settings → WhatsApp Accounts → Settings**), and click **Check Approval Status**.",
    ),
    t(
      "Send a test notification under **Send Test Message** to confirm that WhatsApp delivery succeeds.",
    ),
    t(WHATSAPP_PROJECT_SWITCH_STEP),
  ];

  const prerequisitesMarkdown: string = prerequisitesList
    .map((item: string) => {
      return `- ${item}`;
    })
    .join("\n");

  const setupStepsMarkdown: string = setupStepsList
    .map((item: string, index: number) => {
      return `${index + 1}. ${item}`;
    })
    .join("\n");

  const tableRows: string = catalog
    .map((entry: WhatsAppTemplateCatalogEntry) => {
      const variableList: string =
        entry.variables.length > 0
          ? entry.variables
              .map((variable: string) => {
                return `\`${variable}\``;
              })
              .join(", ")
          : t("_None_");

      return `| ${entry.friendlyName} | \`${entry.templateId}\` | ${entry.language} | ${variableList} |`;
    })
    .join("\n");

  const templateBodies: string = catalog
    .map((entry: WhatsAppTemplateCatalogEntry) => {
      const variableMarkdown: string =
        entry.variables.length > 0
          ? entry.variables
              .map((variable: string) => {
                return `- \`${variable}\``;
              })
              .join("\n")
          : t("_None_");
      const variablesHeading: string = entry.variables.length
        ? translator.translateTemplate("**Variables ({{count}})**", {
            count: translator.formatNumber(entry.variables.length),
          })
        : t("**Variables**");

      return [
        `#### ${entry.friendlyName}`,
        "",
        translator.translateTemplate("**Template Name:** {{template}}", {
          template: `\`${entry.templateId}\``,
        }),
        translator.translateTemplate("**Language:** {{language}}", {
          language: entry.language,
        }),
        "",
        variablesHeading,
        variableMarkdown,
        "",
        t("**Body**"),
        "```plaintext",
        entry.body,
        "```",
        "",
        "---",
      ].join("\n");
    })
    .join("\n\n");

  const templateSummaryTable: string = [
    t("| Friendly Name | Template Name | Language | Variables |"),
    "| --- | --- | --- | --- |",
    tableRows,
  ]
    .filter(Boolean)
    .join("\n");

  const webhookSection: string = [
    t("### Configure Meta Webhook Subscription"),
    t(
      "Delivery status webhooks are optional: alerts and verification codes work without them, and webhooks add Delivered, Read, and Failed updates to your logs.",
    ),
    t(
      "1. Expand **More settings** on this page and click **Generate Verify Token** so OneUptime creates and saves a strong **Webhook Verify Token** for you (or set one under **More fields** in **Edit Credentials**).",
    ),
    t(
      "2. To locate your **App Secret**, open [Meta for Developers](https://developers.facebook.com/apps/), select your WhatsApp app, navigate to **Settings → Basic**, click **Show** next to **App Secret**, and save it in **Edit Webhook Settings** (or under **More fields** in **Edit Credentials**). Meta signs every webhook call with it, and OneUptime refuses calls whose signature it cannot check.",
    ),
    t(
      "3. In [Meta for Developers](https://developers.facebook.com/apps/), select your WhatsApp app and navigate to **WhatsApp → Configuration → Webhooks**.",
    ),
    [
      t(
        "4. Click **Configure**, then supply this callback URL when Meta asks for your endpoint:",
      ),
      `   - \`${primaryWebhookUrl}\``,
    ].join("\n"),
    t(
      "5. Paste the **Webhook Verify Token** from step 1 into Meta's **Verify Token** field and submit. Meta will call the callback URL and expect that value to match before it approves the subscription.",
    ),
    t(
      "6. After verification succeeds, subscribe to the **messages** field (and any other WhatsApp webhook categories you need) so delivery status updates are forwarded to OneUptime.",
    ),
  ]
    .filter(Boolean)
    .join("\n\n");

  return [
    description,
    t("### Prerequisites"),
    prerequisitesMarkdown,
    t("### Setup Steps"),
    setupStepsMarkdown,
    webhookSection,
    t("### Required WhatsApp Templates"),
    templateSummaryTable,
    t("### Template Bodies"),
    t(
      "> [!NOTE]\n> Copy the exact template body below-including punctuation and spacing-when creating each template inside Meta. The variables list shows every placeholder that must be configured in WhatsApp Manager.",
    ),
    templateBodies,
  ]
    .filter(Boolean)
    .join("\n\n");
};
