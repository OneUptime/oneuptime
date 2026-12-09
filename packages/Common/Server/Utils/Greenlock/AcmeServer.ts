import BadDataException from "../../../Types/Exception/BadDataException";

/*
 * THE ACME SERVER ONEUPTIME ORDERS CERTIFICATES FROM (#12984).
 *
 * Let's Encrypt's, unless ACME_DIRECTORY_URL names the directory of another:
 * a certificate authority of your own (step-ca, HashiCorp Vault's PKI, Active
 * Directory Certificate Services), which an install without internet access
 * can reach, or a public one that asks for an external account binding
 * (ZeroSSL, Sectigo, Google Trust Services), whose key ID and HMAC key are
 * ACME_EAB_KID and ACME_EAB_HMAC_KEY. Every order goes there: HOST's and the
 * custom domains'. The server's HTTPS is checked against the public
 * certificate authorities and those of TRUSTED_CA_CERTIFICATES_FILE, which
 * NODE_EXTRA_CA_CERTS hands to every request of the server (#12974).
 *
 * CertificateOrderBudget holds the orders to Let's Encrypt's limits, which
 * are Let's Encrypt's alone: an order to another server takes nothing from
 * it (Greenlock's orderCertWithLockHeld).
 */

export const LETS_ENCRYPT_DIRECTORY_URL: string =
  "https://acme-v02.api.letsencrypt.org/directory";

// Let's Encrypt's directories, production and staging, are on its api hosts.
const LETS_ENCRYPT_API_DOMAIN: string = ".api.letsencrypt.org";

export interface AcmeExternalAccountBinding {
  kid: string;
  hmacKey: string;
}

export interface AcmeServerSettings {
  directoryUrl: string;
  // The directory's host, which the order's errors name.
  host: string;
  isLetsEncrypt: boolean;
  externalAccountBinding: AcmeExternalAccountBinding | null;
}

export default class AcmeServer {
  /*
   * The server, from the environment. Throws, saying what to change, when
   * ACME_DIRECTORY_URL is not an https:// URL, or when only one half of the
   * external account binding is set: an order would only fail, later and in
   * other words.
   */
  public static read(env: NodeJS.ProcessEnv = process.env): AcmeServerSettings {
    const configured: string = (env["ACME_DIRECTORY_URL"] || "").trim();
    const directoryUrl: string = configured || LETS_ENCRYPT_DIRECTORY_URL;

    let url: URL;

    try {
      url = new URL(directoryUrl);
    } catch {
      throw new BadDataException(
        `ACME_DIRECTORY_URL is "${configured}", which is not a URL. Set it to the directory URL of your ACME server, such as https://ca.example.internal/acme/acme/directory, or leave it empty to order from Let's Encrypt.`,
      );
    }

    if (url.protocol !== "https:") {
      throw new BadDataException(
        `ACME_DIRECTORY_URL is "${configured}": an ACME server is asked over HTTPS alone. Set it to its https:// directory URL.`,
      );
    }

    const host: string = url.hostname.toLowerCase();
    const isLetsEncrypt: boolean = host.endsWith(LETS_ENCRYPT_API_DOMAIN);

    const kid: string = (env["ACME_EAB_KID"] || "").trim();
    const hmacKey: string = (env["ACME_EAB_HMAC_KEY"] || "").trim();

    if (Boolean(kid) !== Boolean(hmacKey)) {
      throw new BadDataException(
        kid
          ? "ACME_EAB_KID is set, and ACME_EAB_HMAC_KEY is empty: set the external account binding's HMAC key too, as your ACME server gives it, or clear ACME_EAB_KID."
          : "ACME_EAB_HMAC_KEY is set, and ACME_EAB_KID is empty: set the external account binding's key ID too, as your ACME server gives it, or clear ACME_EAB_HMAC_KEY.",
      );
    }

    return {
      directoryUrl: directoryUrl,
      host: host,
      isLetsEncrypt: isLetsEncrypt,
      externalAccountBinding: kid ? { kid: kid, hmacKey: hmacKey } : null,
    };
  }

  /*
   * Whether orders go to Let's Encrypt, whose limits the order budget keeps
   * to. A setting that cannot be read counts as another server's: the order
   * itself then fails, saying why, and spends nothing.
   */
  public static isLetsEncrypt(env: NodeJS.ProcessEnv = process.env): boolean {
    try {
      return AcmeServer.read(env).isLetsEncrypt;
    } catch {
      return false;
    }
  }
}
