import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorType from "Common/Types/Monitor/MonitorType";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * What the address field of a probe check is called, the line under it, and
 * the example inside it - the first thing a new monitor's criteria step asks.
 *
 * The help used to ask questions with a typo in them ("Whats the URL of the
 * website you want to monitor?"), a Port monitor's said it would ping the
 * host, and an SSL Certificate monitor's field was a bare "URL" with no help
 * at all. Each now says what to type, with an example, in the same words.
 * The examples are placeholders, so they read the same in every language.
 */
/*
 * The types whose check is of one address - a URL, a host, an IP address -
 * which Create Monitor asks with the type (#7463), and which the step's
 * Monitor Target holds.
 */
export const MONITOR_TYPES_WITH_ADDRESS: ReadonlyArray<MonitorType> = [
  MonitorType.Website,
  MonitorType.API,
  MonitorType.SSLCertificate,
  MonitorType.Ping,
  MonitorType.IP,
  MonitorType.Port,
  MonitorType.NTP,
];

export function hasMonitorAddress(
  monitorType: MonitorType | undefined | null,
): boolean {
  return Boolean(
    monitorType && MONITOR_TYPES_WITH_ADDRESS.includes(monitorType),
  );
}

// A URL whose path is its root alone: the slash a URL's root path adds.
const URL_WITH_ROOT_PATH_ONLY: RegExp = /^([a-z][a-z0-9+.-]*:\/\/[^/?#]+)\/$/i;

/*
 * The address a monitor checks, as its Criteria step's Monitor Target says
 * it ("Checks {{address}}.", #7463): a bare host's URL without the slash
 * its root path adds - "https://example.com", as it was typed, not
 * "https://example.com/." - and a Port monitor's host with its port.
 */
export function getMonitorTargetAddress(data: {
  monitorType: MonitorType;
  destination: string;
  port?: string | undefined;
}): string {
  const address: string = data.destination.replace(
    URL_WITH_ROOT_PATH_ONLY,
    "$1",
  );

  return data.monitorType === MonitorType.Port && data.port
    ? `${address}:${data.port}`
    : address;
}

export interface MonitorDestinationFieldCopy {
  title: string;
  description: string;
  placeholder: string;
}

export const getMonitorDestinationFieldCopy: (
  monitorType: MonitorType,
) => MonitorDestinationFieldCopy | null = (
  monitorType: MonitorType,
): MonitorDestinationFieldCopy | null => {
  switch (monitorType) {
    case MonitorType.Website:
      return {
        title: translationKey("Website URL"),
        description: translationKey(
          "The page to check, like https://example.com.",
        ),
        placeholder: "https://example.com",
      };
    case MonitorType.API:
      return {
        title: translationKey("API URL"),
        description: translationKey(
          "The endpoint to call, like https://api.example.com/health.",
        ),
        placeholder: "https://api.example.com/health",
      };
    case MonitorType.SSLCertificate:
      return {
        title: translationKey("Website URL"),
        description: translationKey(
          "The site whose certificate to check, like https://example.com.",
        ),
        placeholder: "https://example.com",
      };
    case MonitorType.Ping:
      return {
        title: translationKey("Hostname or IP Address"),
        description: translationKey(
          "The host to ping, like example.com or 192.168.1.1.",
        ),
        placeholder: "example.com",
      };
    case MonitorType.IP:
      return {
        title: translationKey("IP Address"),
        description: translationKey(
          "The IPv4 or IPv6 address to check, like 192.168.1.1.",
        ),
        placeholder: "192.168.1.1",
      };
    case MonitorType.Port:
      return {
        title: translationKey("Hostname or IP Address"),
        description: translationKey(
          "The host the port is on, like example.com.",
        ),
        placeholder: "example.com",
      };
    case MonitorType.NTP:
      return {
        title: translationKey("NTP Server"),
        description: translationKey(
          "The time server to check, like time.example.com or 192.168.1.10.",
        ),
        placeholder: "time.example.com",
      };
    default:
      return null;
  }
};

// The Port monitor's second field.
export const MONITOR_PORT_FIELD_DESCRIPTION: string = translationKey(
  "The TCP or UDP port to check, like 443.",
);

/*
 * The Port monitor's switch that asks the directory behind the port (#14359),
 * in the form and on the monitor's page.
 */
export const REQUIRE_LDAP_ANSWER_COPY: Readonly<{
  title: string;
  description: string;
}> = {
  title: translationKey("Require an LDAP answer"),
  description: translationKey(
    "An open port is not enough: the check fails when the directory behind it does not answer. Works without a sign-in.",
  ),
};

// LDAP and LDAPS, and the same of an Active Directory's global catalog.
const DIRECTORY_PORTS: ReadonlyArray<number> = [389, 636, 3268, 3269];

// The switch shows on a directory's ports, and wherever it is on, to turn it off again.
export function isLdapAnswerOffered(monitorStep: MonitorStep): boolean {
  const port: number | undefined =
    monitorStep.data?.monitorDestinationPort?.toNumber();

  return (
    monitorStep.data?.requireLdapAnswer === true ||
    (port !== undefined && DIRECTORY_PORTS.includes(port))
  );
}

// The NTP monitor's port, under More fields.
export const NTP_PORT_FIELD_DESCRIPTION: string = translationKey(
  "The UDP port the server answers NTP on. Leave it empty for the standard port, 123.",
);

// What the NTP port field says when what was typed is not a port.
export const NTP_PORT_FIELD_ERROR: string = translationKey(
  "Enter a port from 1 to 65535, or leave it empty for 123.",
);
