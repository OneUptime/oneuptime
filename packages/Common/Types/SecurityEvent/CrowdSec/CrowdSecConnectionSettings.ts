/*
 * THE KEYS OF A CROWDSEC CONNECTION'S OWN SETTINGS, beside the catalog's
 * Local API URL, machine ID and password (#11158): what the catalog asks,
 * the connector reads and the Dashboard draws, under one name each.
 */

/*
 * Whether the connection's bouncers can show a captcha (#11516). With it
 * on, OneUptime challenges an address in CrowdSec with a captcha decision;
 * off (its default), a challenge is not applied there, and an automatic
 * response policy's challenge, which falls back to a block, is banned.
 * Only some bouncers show a captcha - the nginx, OpenResty, Traefik and
 * Cloudflare Worker bouncers; a firewall bouncer cannot, and lets the
 * address through - so it is the person's word that theirs can.
 */
export const CROWDSEC_CHALLENGE_WITH_CAPTCHA_KEY: string =
  "challengeWithCaptcha";

/*
 * The certificates the connection reaches the Local API with (#11517),
 * kept as its password is, encrypted and never sent back: the
 * organization's own CA that signed the Local API's certificate, and the
 * client certificate and key of a machine that signs in with TLS.
 */
export const CROWDSEC_CA_CERTIFICATE_KEY: string = "caCertificate";
export const CROWDSEC_CLIENT_CERTIFICATE_KEY: string = "clientCertificate";
export const CROWDSEC_CLIENT_KEY_KEY: string = "clientKey";

// Whether a CrowdSec connection's settings say its bouncers can show a captcha.
export function canCrowdSecChallenge(
  config: Record<string, unknown> | null | undefined,
): boolean {
  return (
    Boolean(config) && config![CROWDSEC_CHALLENGE_WITH_CAPTCHA_KEY] === true
  );
}
