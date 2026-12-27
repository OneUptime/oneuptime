import { describe, expect, test } from "@jest/globals";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorType, {
  MonitorTypeHelper,
} from "../../../Types/Monitor/MonitorType";
import {
  getMonitorDestinationFieldCopy,
  getMonitorTargetAddress,
  isLdapAnswerOffered,
  MONITOR_PORT_FIELD_DESCRIPTION,
  MonitorDestinationFieldCopy,
  NTP_PORT_FIELD_DESCRIPTION,
  NTP_PORT_FIELD_ERROR,
  REQUIRE_LDAP_ANSWER_COPY,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/Form/Monitor/MonitorDestinationFieldCopy";
import Port from "../../../Types/Port";
import MonitorDestinationUtil, {
  ParsedMonitorDestination,
} from "../../../Utils/Monitor/MonitorDestinationUtil";

/*
 * The address field of a probe check: the first thing a new website, API,
 * ping, IP, port or certificate monitor's criteria step asks.
 *
 * Its help used to ask questions with a typo in them ("Whats the URL of the
 * website you want to monitor?"), a Port monitor's said it would ping the
 * host, and an SSL Certificate monitor's field was a bare "URL" with no help.
 * Each now says what to type, with an example - and the example is one the
 * field itself accepts.
 */

const DESTINATION_TYPES: Array<MonitorType> = [
  MonitorType.Website,
  MonitorType.API,
  MonitorType.SSLCertificate,
  MonitorType.Ping,
  MonitorType.IP,
  MonitorType.Port,
  MonitorType.NTP,
];

function copyFor(monitorType: MonitorType): MonitorDestinationFieldCopy {
  const copy: MonitorDestinationFieldCopy | null =
    getMonitorDestinationFieldCopy(monitorType);

  if (!copy) {
    throw new Error(`${monitorType} has no destination field copy`);
  }

  return copy;
}

describe("the address field of a probe check", () => {
  test.each(DESTINATION_TYPES)(
    "%s says what to type, with an example",
    (monitorType: MonitorType) => {
      const copy: MonitorDestinationFieldCopy = copyFor(monitorType);

      expect(copy.title.length).toBeGreaterThan(0);
      expect(copy.description).toMatch(/, like .+\.$/);
      expect(copy.placeholder.length).toBeGreaterThan(0);
    },
  );

  test.each(DESTINATION_TYPES)(
    "%s no longer asks a question with a typo in it",
    (monitorType: MonitorType) => {
      const copy: MonitorDestinationFieldCopy = copyFor(monitorType);

      expect(copy.description).not.toMatch(/whats/i);
      expect(copy.description).not.toMatch(/\?$/);
    },
  );

  /*
   * The example in the box is one the field accepts as it stands: typing it
   * in saves a monitor, it does not raise the error under the field.
   */
  test.each(DESTINATION_TYPES)(
    "%s shows an example the field accepts",
    (monitorType: MonitorType) => {
      const parsed: ParsedMonitorDestination = MonitorDestinationUtil.parse({
        value: copyFor(monitorType).placeholder,
        monitorType: monitorType,
      });

      expect(parsed.error).toBeFalsy();
      expect(parsed.destination).toBeTruthy();
    },
  );

  test("a Port monitor's host field no longer says it pings the host", () => {
    expect(copyFor(MonitorType.Port).description).not.toMatch(/ping/i);
    expect(copyFor(MonitorType.Port).title).toBe("Hostname or IP Address");
  });

  test("an SSL Certificate monitor's field has a name and help of its own", () => {
    expect(copyFor(MonitorType.SSLCertificate)).toEqual({
      title: "Website URL",
      description:
        "The site whose certificate to check, like https://example.com.",
      placeholder: "https://example.com",
    });
  });

  test("the fields are named as people say them", () => {
    expect(copyFor(MonitorType.Website).title).toBe("Website URL");
    expect(copyFor(MonitorType.API).title).toBe("API URL");
    expect(copyFor(MonitorType.Ping).title).toBe("Hostname or IP Address");
    expect(copyFor(MonitorType.IP).title).toBe("IP Address");
  });

  test("a Port monitor's port field says what to type, with an example", () => {
    expect(MONITOR_PORT_FIELD_DESCRIPTION).toBe(
      "The TCP or UDP port to check, like 443.",
    );
  });

  test("an NTP monitor asks for the time server by name or address", () => {
    expect(copyFor(MonitorType.NTP)).toEqual({
      title: "NTP Server",
      description:
        "The time server to check, like time.example.com or 192.168.1.10.",
      placeholder: "time.example.com",
    });
  });

  test("an NTP monitor's IP address example is accepted too", () => {
    const parsed: ParsedMonitorDestination = MonitorDestinationUtil.parse({
      value: "192.168.1.10",
      monitorType: MonitorType.NTP,
    });

    expect(parsed.error).toBeFalsy();
    expect(parsed.destination).toBeTruthy();
  });

  test("an NTP monitor's port field says the standard port is used when it is empty", () => {
    expect(NTP_PORT_FIELD_DESCRIPTION).toBe(
      "The UDP port the server answers NTP on. Leave it empty for the standard port, 123.",
    );
    expect(NTP_PORT_FIELD_ERROR).toBe(
      "Enter a port from 1 to 65535, or leave it empty for 123.",
    );
  });

  test("every type a probe checks at an address has copy, and no other type does", () => {
    for (const monitorType of Object.values(MonitorType)) {
      const copy: MonitorDestinationFieldCopy | null =
        getMonitorDestinationFieldCopy(monitorType);

      if (DESTINATION_TYPES.includes(monitorType)) {
        expect(copy).not.toBeNull();
      } else {
        expect({ monitorType, copy }).toEqual({ monitorType, copy: null });
      }
    }

    for (const monitorType of DESTINATION_TYPES) {
      expect(MonitorTypeHelper.isProbableMonitor(monitorType)).toBe(true);
    }
  });
});

/*
 * What Create Monitor's Criteria step says it checks, once the address was
 * asked with the type (#7463): "Checks {{address}}.".
 */
describe("the LDAP answer that a Port monitor can require (#14359)", () => {
  function stepOn(
    port: number | undefined,
    requireLdapAnswer?: boolean,
  ): MonitorStep {
    const step: MonitorStep = new MonitorStep();
    step.data!.monitorDestinationPort =
      port === undefined ? undefined : new Port(port);
    step.data!.requireLdapAnswer = requireLdapAnswer;

    return step;
  }

  test("is offered on the ports of a directory and of a global catalog alone", () => {
    const step: MonitorStep = stepOn(undefined);
    const offered: Array<number> = [];

    for (let port: number = 0; port <= 65535; port++) {
      if (isLdapAnswerOffered(step.setPort(new Port(port)))) {
        offered.push(port);
      }
    }

    expect(offered).toEqual([389, 636, 3268, 3269]);
    expect(isLdapAnswerOffered(stepOn(undefined))).toBe(false);
  });

  test("is offered on any port while it is on, and no longer once it is off", () => {
    for (const port of [undefined, 443, 10389]) {
      expect(isLdapAnswerOffered(stepOn(port, true))).toBe(true);
      expect(isLdapAnswerOffered(stepOn(port, false))).toBe(false);
    }

    expect(isLdapAnswerOffered(stepOn(389, false))).toBe(true);
  });

  test("a port saved as something else is no directory's", () => {
    const step: MonitorStep = stepOn(undefined);
    step.data!.monitorDestinationPort = Port.fromJSON({
      _type: "Port",
      value: "ldap",
    } as never);

    expect(isLdapAnswerOffered(step)).toBe(false);
  });

  test("says in one line what is checked, and what it needs", () => {
    expect(REQUIRE_LDAP_ANSWER_COPY.title).toBe("Require an LDAP answer");
    expect(REQUIRE_LDAP_ANSWER_COPY.description).toBe(
      "An open port is not enough: the check fails when the directory behind it does not answer. Works without a sign-in.",
    );
  });
});

describe("the address Monitor Target says it checks", () => {
  test("a bare host's URL as it was typed, without the slash its root adds", () => {
    expect(
      getMonitorTargetAddress({
        monitorType: MonitorType.Website,
        destination: "https://example.com/",
      }),
    ).toBe("https://example.com");
    expect(
      getMonitorTargetAddress({
        monitorType: MonitorType.SSLCertificate,
        destination: "https://example.com:8443/",
      }),
    ).toBe("https://example.com:8443");
  });

  test("a URL with a path, a query or a fragment as it is", () => {
    for (const destination of [
      "https://example.com/shop/",
      "https://api.example.com/health",
      "https://example.com/?cb={{timestamp}}",
      "https://example.com/#status",
    ]) {
      expect(
        getMonitorTargetAddress({
          monitorType: MonitorType.Website,
          destination,
        }),
      ).toBe(destination);
    }
  });

  test("a host or an IP address as it is, and a Port monitor's with its port", () => {
    expect(
      getMonitorTargetAddress({
        monitorType: MonitorType.Ping,
        destination: "router.example.com",
      }),
    ).toBe("router.example.com");
    expect(
      getMonitorTargetAddress({
        monitorType: MonitorType.Port,
        destination: "db.example.com",
        port: "5432",
      }),
    ).toBe("db.example.com:5432");
    // Another type's port is not its address's.
    expect(
      getMonitorTargetAddress({
        monitorType: MonitorType.NTP,
        destination: "time.example.com",
        port: "1123",
      }),
    ).toBe("time.example.com");
    expect(
      getMonitorTargetAddress({
        monitorType: MonitorType.Port,
        destination: "db.example.com",
      }),
    ).toBe("db.example.com");
  });
});
