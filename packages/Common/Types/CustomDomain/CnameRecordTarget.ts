/*
 * THE ADDRESS A CUSTOM DOMAIN POINTS ITS CNAME RECORD AT.
 *
 * STATUS_PAGE_CNAME_RECORD (statusPage.cnameRecord in Helm) and
 * DASHBOARD_CNAME_RECORD (dashboard.cnameRecord) name it. config.example.env
 * and the quickstart ship both as oneuptime.yourcompany.com, a name no
 * installation answers at: until someone changed them, every project that
 * added a custom domain was told to point it there, and the readiness check
 * failed on it (#12849). npm start, the installer and
 * `npm run doctor -- --fix` now set them to HOST's name in config.env
 * (Scripts/Install/PointCnameRecordsAtHost.js). A server started without
 * them - the quickstart, Compose run by hand - still has the placeholder, so
 * the server and the Dashboard read it as HOST's name too, the same way.
 *
 * HOST's name is its host name without the port, and only when it is a
 * domain name: an IP address or localhost is no target for a CNAME record,
 * and the placeholder then stays as it is. Any other value, an empty one
 * (custom domains off) among them, is used as it is.
 *
 * Small and free of React and of the server: the server's EnvironmentConfig
 * and the Dashboard's Config read it alike.
 */

// What config.example.env and the quickstart ship in both settings.
export const SHIPPED_CNAME_RECORD_PLACEHOLDER: string =
  "oneuptime.yourcompany.com";

const PORT_NUMBER: RegExp = /^\d{1,5}$/;
const IPV4_ADDRESS: RegExp = /^\d{1,3}(\.\d{1,3}){3}$/;

/*
 * HOST's name without its port when it is a domain name a CNAME record can
 * point at; "" for an IP address (an IPv6 one in brackets, as HOST writes
 * it), localhost or nothing. HOST is read as the install scripts read it
 * (Preflight.js splitHost): a port after the last ":", for a name, an IPv4
 * address or a bracketed IPv6 address.
 */
export const cnameTargetOfHost: (host: string | undefined) => string = (
  host: string | undefined,
): string => {
  const text: string = (host || "").trim();
  const bracketed: boolean = text.startsWith("[");
  const colon: number = text.lastIndexOf(":");
  const hostname: string =
    colon > 0 &&
    (!bracketed || text.charAt(colon - 1) === "]") &&
    PORT_NUMBER.test(text.slice(colon + 1)) &&
    (bracketed || text.indexOf(":") === colon)
      ? text.slice(0, colon)
      : text;

  if (
    !hostname ||
    hostname.toLowerCase() === "localhost" ||
    IPV4_ADDRESS.test(hostname) ||
    hostname.includes(":")
  ) {
    return "";
  }

  return hostname;
};

/*
 * The address a custom domain points its CNAME record at, from the
 * setting's value and HOST: HOST's name (cnameTargetOfHost) in place of the
 * shipped placeholder, and every other value as it is.
 */
export const cnameRecordTargetOf: (
  value: string | undefined,
  host: string | undefined,
) => string = (value: string | undefined, host: string | undefined): string => {
  if ((value || "").trim().toLowerCase() !== SHIPPED_CNAME_RECORD_PLACEHOLDER) {
    return value || "";
  }

  return cnameTargetOfHost(host) || value || "";
};
