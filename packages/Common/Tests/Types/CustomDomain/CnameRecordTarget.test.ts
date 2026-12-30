import {
  SHIPPED_CNAME_RECORD_PLACEHOLDER,
  cnameRecordTargetOf,
  cnameTargetOfHost,
} from "../../../Types/CustomDomain/CnameRecordTarget";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The address a custom domain points its CNAME record at (#12849).
 * config.example.env and the quickstart ship STATUS_PAGE_CNAME_RECORD and
 * DASHBOARD_CNAME_RECORD as oneuptime.yourcompany.com, a name no
 * installation answers at. npm start, the installer and the doctor's --fix
 * set them to HOST's name in config.env; a server started without them -
 * the quickstart, Compose run by hand - reads the placeholder as HOST's name
 * the same way, and never changes a value of the operator's own.
 */

// <repo>/packages/Common/Tests/Types/CustomDomain -> <repo>
const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");

// What npm start's step decides, for the same HOST (Scripts/Install).
const installStep: {
  SHIPPED_CNAME_PLACEHOLDER: string;
  cnameTargetOfHost: (host: string | undefined) => string | null;
  // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
} = require(
  path.join(REPO_ROOT, "Scripts", "Install", "PointCnameRecordsAtHost.js"),
);

const HOSTS: Array<[string | undefined, string]> = [
  ["oneuptime.example.com", "oneuptime.example.com"],
  ["oneuptime.example.com:8080", "oneuptime.example.com"],
  [" oneuptime.example.com ", "oneuptime.example.com"],
  ["OneUptime.Example.com", "OneUptime.Example.com"],
  // An address is no target for a CNAME record.
  ["localhost", ""],
  ["LOCALHOST:8080", ""],
  ["127.0.0.1", ""],
  ["203.0.113.5:8080", ""],
  ["[::1]", ""],
  ["[2001:db8::1]:8443", ""],
  ["", ""],
  [undefined, ""],
];

describe("cnameTargetOfHost", () => {
  test.each(HOSTS)("HOST=%p: %p", (host: string | undefined, name: string) => {
    expect(cnameTargetOfHost(host)).toBe(name);
  });

  test("reads HOST as npm start's step reads it, so the app and config.env agree", () => {
    expect(SHIPPED_CNAME_RECORD_PLACEHOLDER).toBe(
      installStep.SHIPPED_CNAME_PLACEHOLDER,
    );

    for (const [host] of HOSTS) {
      expect({ host, name: cnameTargetOfHost(host) }).toEqual({
        host,
        name: installStep.cnameTargetOfHost(host) || "",
      });
    }
  });

  test("the placeholder is the one config.example.env ships in both settings", () => {
    const template: string = fs.readFileSync(
      path.join(REPO_ROOT, "config.example.env"),
      "utf8",
    );

    for (const name of ["STATUS_PAGE_CNAME_RECORD", "DASHBOARD_CNAME_RECORD"]) {
      expect(template.split("\n")).toContain(
        `${name}=${SHIPPED_CNAME_RECORD_PLACEHOLDER}`,
      );
    }
  });
});

describe("cnameRecordTargetOf", () => {
  test("the placeholder is HOST's name when HOST is a domain name", () => {
    expect(
      cnameRecordTargetOf(
        SHIPPED_CNAME_RECORD_PLACEHOLDER,
        "oneuptime.example.com:8080",
      ),
    ).toBe("oneuptime.example.com");
    expect(
      cnameRecordTargetOf(
        " OneUptime.YourCompany.com ",
        "oneuptime.example.com",
      ),
    ).toBe("oneuptime.example.com");
  });

  test("on an address, the placeholder stays as it is: a custom domain may still reach the server by an A record", () => {
    for (const host of ["localhost", "203.0.113.5", "[2001:db8::1]", ""]) {
      expect(cnameRecordTargetOf(SHIPPED_CNAME_RECORD_PLACEHOLDER, host)).toBe(
        SHIPPED_CNAME_RECORD_PLACEHOLDER,
      );
    }
  });

  test("a value of the operator's own, or none (custom domains off), is used as it is", () => {
    expect(
      cnameRecordTargetOf(
        "custom-domains.example.net",
        "oneuptime.example.com",
      ),
    ).toBe("custom-domains.example.net");
    expect(cnameRecordTargetOf("", "oneuptime.example.com")).toBe("");
    expect(cnameRecordTargetOf(undefined, "oneuptime.example.com")).toBe("");
  });
});
