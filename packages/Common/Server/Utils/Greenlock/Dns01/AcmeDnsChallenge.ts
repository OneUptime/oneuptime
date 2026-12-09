import BadDataException from "../../../../Types/Exception/BadDataException";
import { AcmeDnsProvider, DnsProviderHttpClient } from "./AcmeDnsProvider";

/*
 * HOST'S NAME PROVED WITH A DNS RECORD: DNS-01 (#12984).
 *
 * The ACME server checks that HOST is this installation's before it issues
 * HOST's certificate. Over HTTP-01, the default, it fetches a file from HOST
 * on port 80, which Let's Encrypt does from the internet; an install that
 * the internet does not reach on port 80 got no certificate. With
 * ACME_DNS_PROVIDER, it reads the TXT record _acme-challenge.<HOST> instead,
 * which OneUptime adds through the DNS provider's API before the check, and
 * removes after it (GreenlockUtil.orderAndStoreCertificate).
 *
 * HOST's certificate alone: a custom domain is its owner's name, in a zone
 * OneUptime cannot write to, and stays on HTTP-01.
 *
 * Each provider is loaded when it is named, so a server that names none
 * loads neither.
 */

export enum AcmeDnsProviderName {
  Cloudflare = "cloudflare",
  Route53 = "route53",
}

export const ACME_DNS_RECORD_PREFIX: string = "_acme-challenge.";

export default class AcmeDnsChallenge {
  // The TXT record the ACME server reads for a name: _acme-challenge.<name>.
  public static recordNameFor(domain: string): string {
    return `${ACME_DNS_RECORD_PREFIX}${domain.trim().toLowerCase().replace(/\.$/, "")}`;
  }

  // Whether HOST's name is proved over DNS: ACME_DNS_PROVIDER names a provider.
  public static isConfigured(env: NodeJS.ProcessEnv = process.env): boolean {
    return Boolean((env["ACME_DNS_PROVIDER"] || "").trim());
  }

  /*
   * The provider's name, as an order's error says it, without loading it:
   * "Cloudflare". Undefined when ACME_DNS_PROVIDER names none, or one
   * OneUptime does not know.
   */
  public static providerTitle(
    env: NodeJS.ProcessEnv = process.env,
  ): string | undefined {
    switch ((env["ACME_DNS_PROVIDER"] || "").trim().toLowerCase()) {
      case AcmeDnsProviderName.Cloudflare:
        return "Cloudflare";
      case AcmeDnsProviderName.Route53:
        return "Amazon Route 53";
      default:
        return undefined;
    }
  }

  /*
   * The provider ACME_DNS_PROVIDER names, with its settings; null when it
   * names none. Throws, saying what to change, for a provider OneUptime
   * cannot add records with, or one whose settings are missing.
   */
  public static async readProvider(
    env: NodeJS.ProcessEnv = process.env,
    httpClient?: DnsProviderHttpClient | undefined,
  ): Promise<AcmeDnsProvider | null> {
    const name: string = (env["ACME_DNS_PROVIDER"] || "").trim().toLowerCase();

    if (!name) {
      return null;
    }

    if (name === AcmeDnsProviderName.Cloudflare) {
      const apiToken: string = (
        env["ACME_DNS_CLOUDFLARE_API_TOKEN"] || ""
      ).trim();

      if (!apiToken) {
        throw new BadDataException(
          "ACME_DNS_PROVIDER is cloudflare, and ACME_DNS_CLOUDFLARE_API_TOKEN is empty: set it to a Cloudflare API token with Zone > Zone > Read and Zone > DNS > Edit for HOST's zone.",
        );
      }

      const { default: CloudflareDns } = await import("./CloudflareDns");

      return new CloudflareDns({ apiToken: apiToken, httpClient: httpClient });
    }

    if (name === AcmeDnsProviderName.Route53) {
      const accessKeyId: string = (
        env["ACME_DNS_ROUTE53_ACCESS_KEY_ID"] || ""
      ).trim();
      const secretAccessKey: string = (
        env["ACME_DNS_ROUTE53_SECRET_ACCESS_KEY"] || ""
      ).trim();

      if (Boolean(accessKeyId) !== Boolean(secretAccessKey)) {
        throw new BadDataException(
          accessKeyId
            ? "ACME_DNS_ROUTE53_ACCESS_KEY_ID is set, and ACME_DNS_ROUTE53_SECRET_ACCESS_KEY is empty: set both, or neither to use the server's own AWS credentials."
            : "ACME_DNS_ROUTE53_SECRET_ACCESS_KEY is set, and ACME_DNS_ROUTE53_ACCESS_KEY_ID is empty: set both, or neither to use the server's own AWS credentials.",
        );
      }

      const { default: Route53Dns } = await import("./Route53Dns");

      return new Route53Dns({
        credentials: accessKeyId
          ? { accessKeyId: accessKeyId, secretAccessKey: secretAccessKey }
          : null,
        hostedZoneId:
          (env["ACME_DNS_ROUTE53_HOSTED_ZONE_ID"] || "").trim() || null,
        httpClient: httpClient,
      });
    }

    throw new BadDataException(
      `ACME_DNS_PROVIDER is "${name}", which is not a DNS provider OneUptime can add records with: set cloudflare or route53, or leave it empty to prove HOST's name on port 80.`,
    );
  }
}
