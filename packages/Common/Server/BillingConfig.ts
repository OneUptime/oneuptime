import { parseBooleanEnvVar } from "./Utils/EnvParse";

/*
 * Exactly "true", as the frontends read BILLING_ENABLED: any other spelling
 * keeps billing off there and here, and is said (#12876).
 */
const IsBillingEnabled: boolean = parseBooleanEnvVar("BILLING_ENABLED", false, {
  isExact: true,
});
const BillingPublicKey: string = process.env["BILLING_PUBLIC_KEY"] || "";
const BillingPrivateKey: string = process.env["BILLING_PRIVATE_KEY"] || "";
const BillingWebhookSecret: string =
  process.env["BILLING_WEBHOOK_SECRET"] || "";

export default {
  IsBillingEnabled,
  BillingPublicKey,
  BillingPrivateKey,
  BillingWebhookSecret,
};
