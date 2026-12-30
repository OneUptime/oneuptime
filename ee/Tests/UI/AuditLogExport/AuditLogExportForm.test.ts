import { describe, expect, test } from "@jest/globals";
import {
  AuditLogExportCopy,
  AuditLogExportHealth,
} from "../../../Dashboard/AuditLogExport/AuditLogExportCopy";
import {
  AuditLogExportFormSubmission,
  auditLogExportTestBody,
  auditLogExportTestDisabledReason,
  auditLogExportUpdatePayload,
  describeAuditLogExportTarget,
  exportConfigFieldName,
  exportSecretFieldName,
  followAuditLogExportDefaults,
  formatAuditLogExportDuration,
  getAuditLogExportFollowingFields,
  getAuditLogExportHealth,
  getAuditLogExportInitialValues,
  getAuditLogExportSchemaVersionOptions,
  isAuditLogExportMoved,
  readAuditLogExportForm,
} from "../../../Dashboard/AuditLogExport/AuditLogExportForm";
import { AUDIT_LOG_EXPORT_SCHEMA_VERSIONS } from "Common/Types/AuditLog/Export/AuditLogExportRecord";
import fs from "fs";
import path from "path";
import AuditLogExport from "Common/Models/DatabaseModels/AuditLogExport";
import AuditLogExportDestinationType from "Common/Types/AuditLog/Export/AuditLogExportDestinationType";
import {
  AuditLogExportDestinationCatalog,
  AuditLogExportDestinationDefinition,
  getAuditLogExportDestinationDefinition,
} from "Common/Types/AuditLog/Export/AuditLogExportDestinationCatalog";
import HashedString from "Common/Types/HashedString";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { removeStoredFieldName } from "Common/Utils/SavedCredentials";

/*
 * The audit log export form and table without React: what the form's
 * values become when they are saved or tested, and what the table says about
 * an export. A credential is sent only when typed, never read back into the
 * form, and never shown in the table; a field another field turns off is
 * not sent; Export From restarts an export only when it moved; the form
 * never writes the on/off switch, which is the row's Turn on and Turn off.
 */

const S3: AuditLogExportDestinationType =
  AuditLogExportDestinationType.AmazonS3;
const AZURE: AuditLogExportDestinationType =
  AuditLogExportDestinationType.AzureBlobStorage;
const SYSLOG: AuditLogExportDestinationType =
  AuditLogExportDestinationType.Syslog;
const GCS: AuditLogExportDestinationType =
  AuditLogExportDestinationType.GoogleCloudStorage;
const WEBHOOK: AuditLogExportDestinationType =
  AuditLogExportDestinationType.Webhook;

const EXPORT_ID: string = "7a000000-0000-4000-8000-000000000001";

function s3Values(extra: JSONObject = {}): JSONObject {
  return {
    destinationType: S3,
    [exportConfigFieldName(S3, "bucket")]: "  acme-audit-logs  ",
    [exportConfigFieldName(S3, "region")]: "eu-west-1",
    [exportConfigFieldName(S3, "accessKeyId")]: "AKIAIOSFODNN7EXAMPLE",
    [exportSecretFieldName(S3, "secretAccessKey")]: new HashedString(
      "wJalrXUtnFEMI/K7MDENG",
    ) as unknown as JSONObject,
    ...extra,
  };
}

function savedExport(fields: Partial<Record<string, unknown>>): AuditLogExport {
  const item: AuditLogExport = new AuditLogExport();
  item.id = new ObjectID(EXPORT_ID);

  for (const key of Object.keys(fields)) {
    (item as unknown as Record<string, unknown>)[key] = fields[key];
  }

  return item;
}

describe("the form's field names", () => {
  test("each destination's fields are named apart, so S3's bucket is never Google Cloud Storage's", () => {
    expect(exportConfigFieldName(S3, "bucket")).not.toBe(
      exportConfigFieldName(GCS, "bucket"),
    );
    expect(exportConfigFieldName(S3, "bucket")).not.toBe(
      exportSecretFieldName(S3, "bucket"),
    );
  });
});

describe("readAuditLogExportForm", () => {
  test("reads the picked destination's config and the typed credentials, trimmed", () => {
    const submission: AuditLogExportFormSubmission =
      readAuditLogExportForm(s3Values());

    expect(submission).toEqual({
      destinationType: S3,
      name: "Amazon S3",
      config: {
        bucket: "acme-audit-logs",
        region: "eu-west-1",
        accessKeyId: "AKIAIOSFODNN7EXAMPLE",
      },
      secrets: { secretAccessKey: "wJalrXUtnFEMI/K7MDENG" },
      startsAt: null,
      // None picked: on create the newest, on edit the saved one.
      schemaVersion: null,
    });
  });

  test("keeps a typed name, and leaves out another destination's values", () => {
    const submission: AuditLogExportFormSubmission = readAuditLogExportForm(
      s3Values({
        name: "Compliance archive",
        [exportConfigFieldName(GCS, "bucket")]: "someone-else",
      }),
    );

    expect(submission.name).toBe("Compliance archive");
    expect(submission.config).not.toHaveProperty("someone-else");
    expect(Object.values(submission.config)).not.toContain("someone-else");
  });

  test("an edit keeps its destination whatever the values say", () => {
    expect(
      readAuditLogExportForm(
        { destinationType: GCS, [exportConfigFieldName(S3, "bucket")]: "b" },
        S3,
      ).destinationType,
    ).toBe(S3);
  });

  test("refuses to read a form with no destination", () => {
    expect(() => {
      return readAuditLogExportForm({});
    }).toThrow(AuditLogExportCopy.testChooseDestinationFirst);
  });

  test("a field another field turns off is not sent: Azure's access key with a SAS token, and the other way round", () => {
    const base: JSONObject = {
      destinationType: AZURE,
      [exportConfigFieldName(AZURE, "accountName")]: "acmeauditlogs",
      [exportConfigFieldName(AZURE, "container")]: "audit-logs",
      [exportSecretFieldName(AZURE, "sasToken")]: "sv=2022&sig=abc",
      [exportSecretFieldName(AZURE, "accountKey")]: "a-whole-account-key",
    };

    const withSas: AuditLogExportFormSubmission = readAuditLogExportForm({
      ...base,
      [exportConfigFieldName(AZURE, "authentication")]: "sas",
    });
    const withKey: AuditLogExportFormSubmission = readAuditLogExportForm({
      ...base,
      [exportConfigFieldName(AZURE, "authentication")]: {
        label: "Access key",
        value: "access-key",
      },
    });

    expect(withSas.secrets).toEqual({ sasToken: "sv=2022&sig=abc" });
    expect(withKey.config["authentication"]).toBe("access-key");
    expect(withKey.secrets).toEqual({ accountKey: "a-whole-account-key" });
  });

  test("a syslog CA certificate is sent only over TLS, kept byte for byte, and the port is a number", () => {
    const certificate: string =
      "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
    const values: JSONObject = {
      destinationType: SYSLOG,
      [exportConfigFieldName(SYSLOG, "host")]: "siem.acme.internal",
      [exportConfigFieldName(SYSLOG, "port")]: "6514",
      [exportConfigFieldName(SYSLOG, "caCertificate")]: certificate,
    };

    const overTls: AuditLogExportFormSubmission = readAuditLogExportForm({
      ...values,
      [exportConfigFieldName(SYSLOG, "protocol")]: "tls",
    });
    const overTcp: AuditLogExportFormSubmission = readAuditLogExportForm({
      ...values,
      [exportConfigFieldName(SYSLOG, "protocol")]: "tcp",
    });

    expect(overTls.config["caCertificate"]).toBe(certificate);
    expect(overTls.config["port"]).toBe(6514);
    expect(overTcp.config).not.toHaveProperty("caCertificate");
  });

  test("a pasted service account key is sent as pasted, newlines included", () => {
    const key: string = '{\n  "client_email": "x@y.iam.gserviceaccount.com"\n}';

    expect(
      readAuditLogExportForm({
        destinationType: GCS,
        [exportConfigFieldName(GCS, "bucket")]: "b",
        [exportSecretFieldName(GCS, "serviceAccountJson")]: key,
      }).secrets,
    ).toEqual({ serviceAccountJson: key });
  });

  test("Export From is read as a date, and only when one was picked", () => {
    expect(
      readAuditLogExportForm(s3Values({ startsAt: "2026-10-01T00:00:00.000Z" }))
        .startsAt,
    ).toEqual(new Date("2026-10-01T00:00:00.000Z"));
    expect(readAuditLogExportForm(s3Values({ startsAt: "" })).startsAt).toBe(
      null,
    );
    expect(
      readAuditLogExportForm(s3Values({ startsAt: "not a date" })).startsAt,
    ).toBe(null);
  });
});

describe("what the form's test sends", () => {
  test("a new export sends its destination and the settings as typed", () => {
    expect(auditLogExportTestBody({ values: s3Values() })).toEqual({
      destinationType: S3,
      config: {
        bucket: "acme-audit-logs",
        region: "eu-west-1",
        accessKeyId: "AKIAIOSFODNN7EXAMPLE",
      },
      secrets: { secretAccessKey: "wJalrXUtnFEMI/K7MDENG" },
    });
  });

  test("an edit sends the saved export's id, its edits, and only the credentials typed", () => {
    const body: JSONObject = auditLogExportTestBody({
      values: s3Values({
        [exportSecretFieldName(S3, "secretAccessKey")]: "",
      }),
      auditLogExport: savedExport({ destinationType: S3 }),
    });

    expect(body).toEqual({
      exportId: EXPORT_ID,
      config: {
        bucket: "acme-audit-logs",
        region: "eu-west-1",
        accessKeyId: "AKIAIOSFODNN7EXAMPLE",
      },
      secrets: {},
    });
    expect(body).not.toHaveProperty("destinationType");
  });
});

describe("why the form's test cannot run yet", () => {
  test("no destination, then a missing setting, then a missing credential", () => {
    expect(auditLogExportTestDisabledReason({ values: {} })).toBe(
      AuditLogExportCopy.testChooseDestinationFirst,
    );
    expect(
      auditLogExportTestDisabledReason({ values: { destinationType: S3 } }),
    ).toBe(AuditLogExportCopy.testFillSettingsFirst);
    expect(
      auditLogExportTestDisabledReason({
        values: s3Values({
          [exportSecretFieldName(S3, "secretAccessKey")]: "",
        }),
      }),
    ).toBe(AuditLogExportCopy.testPasteCredentialsFirst);
    expect(
      auditLogExportTestDisabledReason({ values: s3Values() }),
    ).toBeUndefined();
  });

  test("a setting with a default is never missing: the region starts on us-east-1", () => {
    expect(
      auditLogExportTestDisabledReason({
        values: s3Values({ [exportConfigFieldName(S3, "region")]: "" }),
      }),
    ).toBeUndefined();
  });

  test("an edit tests with the stored credential, so none has to be pasted", () => {
    expect(
      auditLogExportTestDisabledReason({
        values: s3Values({
          [exportSecretFieldName(S3, "secretAccessKey")]: "",
        }),
        auditLogExport: savedExport({ destinationType: S3 }),
      }),
    ).toBeUndefined();
  });

  test("a credential another field turns off is never asked for", () => {
    expect(
      auditLogExportTestDisabledReason({
        values: {
          destinationType: AZURE,
          [exportConfigFieldName(AZURE, "accountName")]: "acmeauditlogs",
          [exportConfigFieldName(AZURE, "container")]: "audit-logs",
          [exportConfigFieldName(AZURE, "authentication")]: "access-key",
          [exportSecretFieldName(AZURE, "accountKey")]: "k",
        },
      }),
    ).toBeUndefined();
  });

  test("a webhook needs no credential, a syslog receiver none at all", () => {
    expect(
      auditLogExportTestDisabledReason({
        values: {
          destinationType: WEBHOOK,
          [exportConfigFieldName(WEBHOOK, "url")]: "https://logs.example.com",
        },
      }),
    ).toBeUndefined();
    expect(
      auditLogExportTestDisabledReason({
        values: {
          destinationType: SYSLOG,
          [exportConfigFieldName(SYSLOG, "host")]: "siem.acme.internal",
        },
      }),
    ).toBeUndefined();
  });
});

/*
 * A saved credential is sent only to the address it was entered for (#18850):
 * the server refuses a save and a test that would send it to another one.
 */
describe("an edit that exports to another address", () => {
  const HOOK: string = "https://logs.example.com/audit";
  const savedHook: AuditLogExport = savedExport({
    destinationType: WEBHOOK,
    config: { url: HOOK },
  });
  const savedAccount: AuditLogExport = savedExport({
    destinationType: AZURE,
    config: {
      accountName: "acmeauditlogs",
      container: "audit-logs",
      authentication: "access-key",
    },
  });

  function hookValues(url: string, extra: JSONObject = {}): JSONObject {
    return { [exportConfigFieldName(WEBHOOK, "url")]: url, ...extra };
  }

  function accountValues(
    accountName: string,
    extra: JSONObject = {},
  ): JSONObject {
    return {
      [exportConfigFieldName(AZURE, "accountName")]: accountName,
      [exportConfigFieldName(AZURE, "container")]: "another-container",
      [exportConfigFieldName(AZURE, "authentication")]: "access-key",
      ...extra,
    };
  }

  test("is known by the address alone, however it is spelled", () => {
    const isHookMoved: (url: string) => boolean = (url: string): boolean => {
      return isAuditLogExportMoved({
        values: hookValues(url),
        auditLogExport: savedHook,
      });
    };

    expect(isHookMoved(HOOK)).toBe(false);
    expect(isHookMoved("https://LOGS.example.com/audit/")).toBe(false);
    expect(isHookMoved("https://logs-2.example.com/audit")).toBe(true);
    // A new export has no saved address.
    expect(
      isAuditLogExportMoved({
        values: { destinationType: WEBHOOK, ...hookValues(HOOK) },
      }),
    ).toBe(false);
  });

  test("is tested once its credential is entered again", () => {
    const key: JSONObject = {
      [exportSecretFieldName(AZURE, "accountKey")]: "k",
    };

    expect(
      auditLogExportTestDisabledReason({
        values: accountValues("acmeauditlogs"),
        auditLogExport: savedAccount,
      }),
    ).toBeUndefined();
    expect(
      auditLogExportTestDisabledReason({
        values: accountValues("acmeauditlogs2"),
        auditLogExport: savedAccount,
      }),
    ).toBe(AuditLogExportCopy.testPasteCredentialsFirst);
    expect(
      auditLogExportTestDisabledReason({
        values: accountValues("acmeauditlogs2", key),
        auditLogExport: savedAccount,
      }),
    ).toBeUndefined();
  });

  test("removes an optional credential when its switch is on, and only there", () => {
    const header: string = exportSecretFieldName(WEBHOOK, "headerValue");
    const isRemoved: JSONObject = { [removeStoredFieldName(header)]: true };
    const secretsOf: (values: JSONObject) => JSONObject = (
      values: JSONObject,
    ): JSONObject => {
      return readAuditLogExportForm(values, WEBHOOK, savedHook).secrets;
    };
    const elsewhere: string = "https://logs-2.example.com/audit";

    expect(secretsOf(hookValues(elsewhere))).toEqual({});
    expect(secretsOf(hookValues(elsewhere, isRemoved))).toEqual({
      headerValue: null,
    });
    // One that is typed in is sent, whatever the switch says.
    expect(
      secretsOf(hookValues(elsewhere, { ...isRemoved, [header]: "Bearer t" })),
    ).toEqual({ headerValue: "Bearer t" });
    // Back at the saved address there is no switch, and the stored one stays.
    expect(secretsOf(hookValues(HOOK, isRemoved))).toEqual({});
  });
});

describe("what an edit saves", () => {
  const stored: AuditLogExport = savedExport({
    destinationType: S3,
    startsAt: new Date("2026-10-01T12:00:00.250Z"),
  });

  test("a blank credential keeps the stored one: it is left out", () => {
    const payload: JSONObject = auditLogExportUpdatePayload({
      submission: readAuditLogExportForm(
        s3Values({ [exportSecretFieldName(S3, "secretAccessKey")]: "" }),
        S3,
      ),
      auditLogExport: stored,
    });

    expect(payload).not.toHaveProperty("secrets");
    expect(payload).toEqual({
      name: "Amazon S3",
      config: {
        bucket: "acme-audit-logs",
        region: "eu-west-1",
        accessKeyId: "AKIAIOSFODNN7EXAMPLE",
      },
    });
  });

  test("a typed credential replaces it", () => {
    expect(
      auditLogExportUpdatePayload({
        submission: readAuditLogExportForm(s3Values(), S3),
        auditLogExport: stored,
      })["secrets"],
    ).toBe(JSON.stringify({ secretAccessKey: "wJalrXUtnFEMI/K7MDENG" }));
  });

  test("Export From is sent only when it moved - sending it starts the export again", () => {
    const unchanged: JSONObject = auditLogExportUpdatePayload({
      submission: readAuditLogExportForm(
        // The field shows seconds: the stored milliseconds are not a move.
        s3Values({ startsAt: "2026-10-01T12:00:00.000Z" }),
        S3,
      ),
      auditLogExport: stored,
    });
    const moved: JSONObject = auditLogExportUpdatePayload({
      submission: readAuditLogExportForm(
        s3Values({ startsAt: "2026-09-01T00:00:00.000Z" }),
        S3,
      ),
      auditLogExport: stored,
    });

    expect(unchanged).not.toHaveProperty("startsAt");
    expect(moved["startsAt"]).toBe("2026-09-01T00:00:00.000Z");
  });

  test("never writes the on/off switch: a switch flipped in the row while the form was open stays flipped", () => {
    for (const isEnabled of [true, false]) {
      expect(
        auditLogExportUpdatePayload({
          submission: readAuditLogExportForm(s3Values({ isEnabled }), S3),
          auditLogExport: savedExport({
            destinationType: S3,
            isEnabled: !isEnabled,
          }),
        }),
      ).not.toHaveProperty("isEnabled");
    }
  });
});

describe("the form's values for a saved export", () => {
  test("hold its config and name, never a credential", () => {
    const values: JSONObject = getAuditLogExportInitialValues(
      savedExport({
        name: "Compliance archive",
        destinationType: SYSLOG,
        config: { host: "siem.acme.internal", port: 6514, protocol: "tls" },
        secrets: JSON.stringify({ secret: "never" }),
        isEnabled: false,
        startsAt: new Date("2026-10-01T12:00:00.000Z"),
      }),
      SYSLOG,
    );

    expect(values).toEqual({
      name: "Compliance archive",
      destinationType: SYSLOG,
      startsAt: "2026-10-01T12:00:00.000Z",
      [exportConfigFieldName(SYSLOG, "host")]: "siem.acme.internal",
      [exportConfigFieldName(SYSLOG, "port")]: "6514",
      [exportConfigFieldName(SYSLOG, "protocol")]: "tls",
    });
    expect(JSON.stringify(values)).not.toContain("never");
  });

  test("a new export starts unnamed, with no destination picked", () => {
    expect(getAuditLogExportInitialValues(undefined, undefined)).toEqual({
      name: "",
    });
  });
});

/*
 * Issue #6392: syslog over UDP. Picking UDP moves a port nobody typed to
 * 514, and back to 6514 for TLS; framing and the CA certificate are TLS's
 * and TCP's, the maximum message size UDP's own.
 */
describe("syslog over UDP in the form", () => {
  const syslog: AuditLogExportDestinationDefinition =
    getAuditLogExportDestinationDefinition(SYSLOG)!;
  const PORT: string = exportConfigFieldName(SYSLOG, "port");
  const PROTOCOL: string = exportConfigFieldName(SYSLOG, "protocol");

  const follow: (
    choice: JSONValue | undefined,
    values: JSONObject,
    key?: string,
  ) => JSONObject | null = (
    choice: JSONValue | undefined,
    values: JSONObject,
    key: string = "protocol",
  ): JSONObject | null => {
    return followAuditLogExportDefaults({
      definition: syslog,
      key,
      choice,
      values,
    });
  };

  test("sends the host, the port as a number, UDP and the size; never a framing or a certificate", () => {
    expect(
      readAuditLogExportForm({
        destinationType: SYSLOG,
        [exportConfigFieldName(SYSLOG, "host")]: " siem.acme.internal ",
        [PORT]: "514",
        [PROTOCOL]: "udp",
        [exportConfigFieldName(SYSLOG, "framing")]: "octet-counting",
        [exportConfigFieldName(SYSLOG, "caCertificate")]:
          "-----BEGIN CERTIFICATE-----\nMIIB\n",
        [exportConfigFieldName(SYSLOG, "maxMessageSize")]: "2048",
      }).config,
    ).toEqual({
      host: "siem.acme.internal",
      port: 514,
      protocol: "udp",
      maxMessageSize: 2048,
    });
  });

  test("over TLS and TCP the size is not sent, and framing is", () => {
    for (const protocol of ["tls", "tcp"]) {
      expect(
        readAuditLogExportForm({
          destinationType: SYSLOG,
          [exportConfigFieldName(SYSLOG, "host")]: "siem.acme.internal",
          [PORT]: "6514",
          [PROTOCOL]: protocol,
          [exportConfigFieldName(SYSLOG, "framing")]: "newline",
          [exportConfigFieldName(SYSLOG, "maxMessageSize")]: "2048",
        }).config,
      ).toEqual({
        host: "siem.acme.internal",
        port: 6514,
        protocol,
        framing: "newline",
      });
    }
  });

  test("only the port follows the protocol", () => {
    expect(
      getAuditLogExportFollowingFields(syslog, "protocol").map(
        (field: { key: string }): string => {
          return field.key;
        },
      ),
    ).toEqual(["port"]);
    expect(getAuditLogExportFollowingFields(syslog, "host")).toEqual([]);
    expect(
      getAuditLogExportFollowingFields(
        getAuditLogExportDestinationDefinition(S3)!,
        "region",
      ),
    ).toEqual([]);
  });

  test("picking UDP moves the port nobody typed to 514, and TLS moves it back to 6514", () => {
    const values: JSONObject = {
      destinationType: SYSLOG,
      [exportConfigFieldName(SYSLOG, "host")]: "siem.acme.internal",
      [PORT]: "6514",
      [PROTOCOL]: "tls",
    };

    const overUdp: JSONObject | null = follow("udp", values);

    expect(overUdp).toEqual({ ...values, [PORT]: "514" });
    // The values the form had are left as they were.
    expect(values[PORT]).toBe("6514");

    expect(follow("tls", { ...values, [PORT]: "514" })).toEqual({
      ...values,
      [PORT]: "6514",
    });
  });

  test("TCP has no port of its own: a port that followed UDP goes back to 6514", () => {
    expect(follow("tcp", { [PORT]: "514" })).toEqual({ [PORT]: "6514" });
    // And a TLS port stays where it is.
    expect(follow("tcp", { [PORT]: "6514" })).toBeNull();
  });

  test("a port someone typed stays, whatever is picked", () => {
    for (const choice of ["udp", "tls", "tcp"]) {
      for (const typed of ["1514", "601", "10514"]) {
        expect([choice, typed, follow(choice, { [PORT]: typed })]).toEqual([
          choice,
          typed,
          null,
        ]);
      }
    }
  });

  test("an empty port, or one never touched, takes the choice's default", () => {
    expect(follow("udp", { [PORT]: "" })).toEqual({ [PORT]: "514" });
    expect(follow("udp", { [PORT]: "  " })).toEqual({ [PORT]: "514" });
    expect(follow("udp", {})).toEqual({ [PORT]: "514" });
    expect(follow("tls", {})).toEqual({ [PORT]: "6514" });
  });

  test("a pick handed over as the dropdown's option reads as its value", () => {
    expect(follow({ label: "UDP", value: "udp" }, { [PORT]: "6514" })).toEqual({
      [PORT]: "514",
    });
  });

  test("nothing moves when the pick is the one the port already follows, or a field nothing follows", () => {
    expect(follow("udp", { [PORT]: "514" })).toBeNull();
    expect(follow("tls", { [PORT]: "6514" })).toBeNull();
    expect(follow("newline", { [PORT]: "6514" }, "framing")).toBeNull();
    expect(follow(undefined, { [PORT]: "514" })).toEqual({ [PORT]: "6514" });
  });

  test("an export saved over UDP without a port opens on 514, the port it sends to", () => {
    expect(
      getAuditLogExportInitialValues(
        savedExport({
          destinationType: SYSLOG,
          config: { host: "10.20.0.15", protocol: "udp" },
        }),
        SYSLOG,
      ),
    ).toEqual(
      expect.objectContaining({
        [PORT]: "514",
        [PROTOCOL]: "udp",
      }),
    );

    expect(
      getAuditLogExportInitialValues(
        savedExport({
          destinationType: SYSLOG,
          config: { host: "10.20.0.15", protocol: "udp", port: 1514 },
        }),
        SYSLOG,
      )[PORT],
    ).toBe("1514");

    // Over TLS, as before: 6514.
    expect(
      getAuditLogExportInitialValues(
        savedExport({
          destinationType: SYSLOG,
          config: { host: "10.20.0.15" },
        }),
        SYSLOG,
      )[PORT],
    ).toBe("6514");
  });

  test("a host is all a UDP export needs before it can be tested", () => {
    expect(
      auditLogExportTestDisabledReason({
        values: {
          destinationType: SYSLOG,
          [exportConfigFieldName(SYSLOG, "host")]: "10.20.0.15",
          [PROTOCOL]: "udp",
        },
      }),
    ).toBeUndefined();
  });
});

/*
 * Issue #6247: which version of the record an export sends, under More
 * fields. A new export starts on the newest (the field's default); an
 * export saved before there was a choice opens on version 1, the one it
 * sends, and an edit writes the version only when someone changed it -
 * never the field's default over a version the form could not read.
 */
describe("the record version", () => {
  function update(values: JSONObject, saved: AuditLogExport): JSONObject {
    return auditLogExportUpdatePayload({
      submission: readAuditLogExportForm(values, S3),
      auditLogExport: saved,
    });
  }

  test("the form offers every version by its name, the newest first", () => {
    expect(getAuditLogExportSchemaVersionOptions()).toEqual([
      { label: AuditLogExportCopy.schemaVersionNewestOption, value: "3" },
      { label: AuditLogExportCopy.schemaVersionSecondOption, value: "2" },
      { label: AuditLogExportCopy.schemaVersionFirstOption, value: "1" },
    ]);
    expect(AuditLogExportCopy.schemaVersionNewestOption).toBe(
      "Version 3 (newest)",
    );
    expect(
      getAuditLogExportSchemaVersionOptions()
        .map((option: { value: string }): number => {
          return Number(option.value);
        })
        .sort(),
    ).toEqual([...AUDIT_LOG_EXPORT_SCHEMA_VERSIONS]);
  });

  test("reads the version picked, as text or as a dropdown's option; anything else is none", () => {
    expect(
      readAuditLogExportForm(s3Values({ schemaVersion: "1" }), S3)
        .schemaVersion,
    ).toBe(1);
    expect(
      readAuditLogExportForm(
        s3Values({
          schemaVersion: { label: "Version 2", value: "2" },
        }),
        S3,
      ).schemaVersion,
    ).toBe(2);
    expect(
      readAuditLogExportForm(
        s3Values({
          schemaVersion: { label: "Version 3 (newest)", value: "3" },
        }),
        S3,
      ).schemaVersion,
    ).toBe(3);

    for (const schemaVersion of [undefined, null, "", "4", "two", "0"]) {
      expect([
        schemaVersion,
        readAuditLogExportForm(
          s3Values(
            schemaVersion === undefined ? {} : { schemaVersion },
          ) as JSONObject,
          S3,
        ).schemaVersion,
      ]).toEqual([schemaVersion, null]);
    }
  });

  test("a test is sent in the version picked; with none, the server goes by the saved export", () => {
    expect(
      auditLogExportTestBody({ values: s3Values({ schemaVersion: "1" }) })[
        "schemaVersion"
      ],
    ).toBe(1);
    expect(
      auditLogExportTestBody({
        values: s3Values({ schemaVersion: "2" }),
        auditLogExport: savedExport({ destinationType: S3, schemaVersion: 1 }),
      })["schemaVersion"],
    ).toBe(2);
    expect(auditLogExportTestBody({ values: s3Values() })).not.toHaveProperty(
      "schemaVersion",
    );
  });

  test("an edit sends the version only when it changed", () => {
    const saved: AuditLogExport = savedExport({
      destinationType: S3,
      schemaVersion: 1,
    });

    expect(update(s3Values({ schemaVersion: "1" }), saved)).not.toHaveProperty(
      "schemaVersion",
    );
    expect(
      update(s3Values({ schemaVersion: "2" }), saved)["schemaVersion"],
    ).toBe(2);
    expect(update(s3Values(), saved)).not.toHaveProperty("schemaVersion");
  });

  test("an edit never writes the field's default over a version the form could not read", () => {
    // The row was read without its version: the form showed the default.
    expect(
      update(
        s3Values({ schemaVersion: "2" }),
        savedExport({ destinationType: S3 }),
      ),
    ).not.toHaveProperty("schemaVersion");
  });

  test("a saved export opens on the version it sends; a new one on the field's default", () => {
    for (const schemaVersion of AUDIT_LOG_EXPORT_SCHEMA_VERSIONS) {
      expect(
        getAuditLogExportInitialValues(
          savedExport({ destinationType: S3, schemaVersion }),
          S3,
        )["schemaVersion"],
      ).toBe(String(schemaVersion));
    }

    expect(
      getAuditLogExportInitialValues(savedExport({ destinationType: S3 }), S3),
    ).not.toHaveProperty("schemaVersion");
    expect(
      getAuditLogExportInitialValues(undefined, undefined),
    ).not.toHaveProperty("schemaVersion");
  });

  test("the table reads each export's version, so the edit form shows and keeps it", () => {
    const table: string = fs.readFileSync(
      path.join(
        __dirname,
        "..",
        "..",
        "..",
        "Dashboard",
        "AuditLogExport",
        "AuditLogExportTable.tsx",
      ),
      "utf8",
    );
    const select: string = table.slice(
      table.indexOf("selectMoreFields={{"),
      table.indexOf("}}", table.indexOf("selectMoreFields={{")),
    );

    expect(select).toContain("schemaVersion: true");
  });
});

describe("where an export sends, under its name", () => {
  test.each<[AuditLogExportDestinationType, JSONObject, string]>([
    [S3, { bucket: "acme", region: "eu-west-1" }, "acme/oneuptime/audit-logs/"],
    // S3-compatible storage names its endpoint's host, as a path-style address does.
    [
      AuditLogExportDestinationType.S3Compatible,
      {
        endpoint: "https://minio.acme.internal:9000",
        bucket: "acme",
        folder: "/audit/",
      },
      "minio.acme.internal:9000/acme/audit/",
    ],
    [
      AuditLogExportDestinationType.S3Compatible,
      {
        endpoint: "https://0123abcd.r2.cloudflarestorage.com/",
        bucket: "acme",
      },
      "0123abcd.r2.cloudflarestorage.com/acme/oneuptime/audit-logs/",
    ],
    // An endpoint that is not a URL reads as typed; none, as the bucket alone.
    [
      AuditLogExportDestinationType.S3Compatible,
      { endpoint: "minio", bucket: "acme", folder: "a/" },
      "minio/acme/a/",
    ],
    [
      AuditLogExportDestinationType.S3Compatible,
      { bucket: "acme", folder: "/audit/" },
      "acme/audit/",
    ],
    [GCS, { bucket: "acme-lake", folder: "a/b/" }, "acme-lake/a/b/"],
    [
      AZURE,
      { accountName: "acct", container: "logs", folder: "x/" },
      "acct/logs/x/",
    ],
    [
      WEBHOOK,
      { url: "https://http-inputs-acme.splunkcloud.com/services/collector" },
      "http-inputs-acme.splunkcloud.com",
    ],
    [WEBHOOK, { url: "not a url" }, "not a url"],
    [SYSLOG, { host: "10.20.0.15", port: 6514 }, "10.20.0.15:6514"],
    [SYSLOG, { host: "siem" }, "siem"],
  ])(
    "%s %j -> %s",
    (
      type: AuditLogExportDestinationType,
      config: JSONObject,
      expected: string,
    ) => {
      expect(
        describeAuditLogExportTarget({
          destinationType: type,
          config,
        } as AuditLogExport),
      ).toBe(expected);
    },
  );

  test("never a credential, for any destination", () => {
    for (const definition of AuditLogExportDestinationCatalog as Array<AuditLogExportDestinationDefinition>) {
      const config: JSONObject = {};

      for (const field of definition.configFields) {
        config[field.key] = "visible";
      }

      for (const field of definition.secretFields) {
        config[field.key] = "SECRET-VALUE";
      }

      expect(
        describeAuditLogExportTarget({
          destinationType: definition.type,
          config,
        } as AuditLogExport),
      ).not.toContain("SECRET-VALUE");
    }
  });
});

describe("how long an export has been failing, in the reader's language", () => {
  const NOW: Date = new Date("2026-10-24T12:00:00.000Z");
  // French puts a no-break space between a number and its unit.
  const ANY_SPACE: RegExp = /\s/gu;
  const before: (seconds: number) => Date = (seconds: number): Date => {
    return new Date(NOW.getTime() - seconds * 1000);
  };

  test.each<[string, number, string]>([
    // A span, never "ago": it fills "Failing for {{duration}}".
    ["en", 2 * 60 * 60, "2 hours"],
    ["en", 60 * 60, "1 hour"],
    ["en", 3 * 24 * 60 * 60, "3 days"],
    // Rounded as the table's "3 minutes ago" is, and never under a minute.
    ["en", 20, "1 minute"],
    ["en", 7 * 60 + 20, "7 minutes"],
    // Each language words its own unit: "seit 2 Stunden", never "seit vor 2 Stunden".
    ["de", 2 * 60 * 60, "2 Stunden"],
    ["fr", 2 * 60 * 60, "2 heures"],
    ["ru", 5 * 60 * 60, "5 часов"],
    ["ja", 2 * 60 * 60, "2 時間"],
  ])(
    "%s, %i seconds -> %s",
    (language: string, seconds: number, expected: string) => {
      expect(
        formatAuditLogExportDuration({
          since: before(seconds),
          now: NOW,
          language,
        }).replace(ANY_SPACE, " "),
      ).toBe(expected);
    },
  );

  test("digits are the reader's own, as every other date and count on the page", () => {
    // Persian writes its own digits (Common/Types/DateLanguage's getDateLocale).
    const persian: string = formatAuditLogExportDuration({
      since: before(2 * 60 * 60),
      now: NOW,
      language: "fa",
    });

    expect(persian).toContain("۲");
    expect(persian).not.toMatch(/[0-9]/);

    // Every other language writes Latin ones.
    expect(
      formatAuditLogExportDuration({
        since: before(2 * 60 * 60),
        now: NOW,
        language: "de",
      }),
    ).toContain("2");
  });

  test("a clock a little ahead of the server's still reads one minute", () => {
    expect(
      formatAuditLogExportDuration({
        since: new Date(NOW.getTime() + 30 * 1000),
        now: NOW,
        language: "en",
      }),
    ).toBe("1\u00A0minute");
  });

  test("a date that is not one says nothing", () => {
    expect(
      formatAuditLogExportDuration({
        since: new Date("not a date"),
        now: NOW,
        language: "en",
      }),
    ).toBe("");
  });
});

describe("how an export is doing", () => {
  test.each<[string, Record<string, unknown>, AuditLogExportHealth]>([
    ["off", { isEnabled: false, lastError: "x" }, AuditLogExportHealth.Paused],
    [
      "failing",
      { isEnabled: true, lastError: "403", lastExportedAt: new Date() },
      AuditLogExportHealth.Failing,
    ],
    [
      "delivered",
      { isEnabled: true, lastExportedAt: new Date() },
      AuditLogExportHealth.Exporting,
    ],
    [
      "tried, nothing to send",
      { isEnabled: true, lastAttemptAt: new Date() },
      AuditLogExportHealth.Waiting,
    ],
    ["never tried", { isEnabled: true }, AuditLogExportHealth.Starting],
  ])(
    "%s",
    (
      _name: string,
      fields: Record<string, unknown>,
      health: AuditLogExportHealth,
    ) => {
      expect(getAuditLogExportHealth(fields as unknown as AuditLogExport)).toBe(
        health,
      );
    },
  );
});
