import BadDataException from "../../../Types/Exception/BadDataException";
import MonitorTemplateSyncFieldUtil, {
  MonitorTemplateSyncField,
  TARGET_FIELDS,
} from "../../../Types/Monitor/MonitorTemplateSyncField";
import MonitorType, {
  MonitorTypeHelper,
} from "../../../Types/Monitor/MonitorType";
import { readRustModuleSource } from "../../Helpers/RustSource";
import fs from "fs";
import path from "path";

const REPOSITORY: string = path.join(__dirname, "../../../../..");

// The types whose monitors have no setting that a sync could leave as it is.
const WITHOUT_SETTINGS: Array<MonitorType> = [
  // Nothing is checked.
  MonitorType.Manual,
  // They are judged by what is sent to them.
  MonitorType.IncomingRequest,
  MonitorType.IncomingEmail,
  MonitorType.Server,
  // A sync always leaves its device.
  MonitorType.NetworkDevice,
];

/*
 * The types whose steps have settings and none of them names a thing to
 * watch: a script reaches what it reaches in its code, and a query of
 * telemetry says which services it reads as part of what it asks.
 */
const WITHOUT_TARGETS: Array<MonitorType> = [
  MonitorType.CustomJavaScriptCode,
  MonitorType.SyntheticMonitor,
  MonitorType.Logs,
  MonitorType.Metrics,
  MonitorType.Traces,
  MonitorType.Exceptions,
  MonitorType.Profiles,
  MonitorType.SecurityEvents,
  MonitorType.Llm,
];

function pathsOf(monitorType: MonitorType): Array<string> {
  return MonitorTemplateSyncFieldUtil.getFields(monitorType).map(
    (field: MonitorTemplateSyncField): string => {
      return field.path;
    },
  );
}

function targetsOf(monitorType: MonitorType): Array<string> {
  return MonitorTemplateSyncFieldUtil.getTargetFields(monitorType).map(
    (field: MonitorTemplateSyncField): string => {
      return field.path;
    },
  );
}

describe("MonitorTemplateSyncFieldUtil", () => {
  test("a template of every type with settings of its own can leave them on its monitors", (): void => {
    const without: Array<MonitorType> = Object.values(MonitorType).filter(
      (monitorType: MonitorType): boolean => {
        return pathsOf(monitorType).length === 0;
      },
    );
    expect(without.sort()).toEqual([...WITHOUT_SETTINGS].sort());
  });

  test("the server takes the settings offered for each type, and no others", (): void => {
    const source: string = readRustModuleSource(
      path.join(
        REPOSITORY,
        "rust/crates/ou-domain-core/src/monitor_lifecycle/mod.rs",
      ),
    );
    const syncFieldsPattern: RegExp =
      /const SYNC_FIELDS: [^=]+= &\[([\s\S]*?)\n\];/;
    const table: string | undefined = syncFieldsPattern.exec(source)?.[1];
    const taken: Record<string, Array<string>> = {};
    for (const [, monitorType, paths] of (table || "").matchAll(
      /\(\s*"([^"]+)",\s*&\[([^\]]*)\]/g,
    )) {
      taken[monitorType!] = [...paths!.matchAll(/"([^"]+)"/g)].map(
        (match: RegExpMatchArray): string => {
          return match[1]!;
        },
      );
    }
    const offered: Record<string, Array<string>> = {};
    for (const monitorType of Object.values(MonitorType)) {
      if (!WITHOUT_SETTINGS.includes(monitorType)) {
        offered[monitorType] = pathsOf(monitorType);
      }
    }
    expect(taken).toEqual(offered);
  });

  /*
   * A sync asked for in the Dashboard leaves each monitor what it watches
   * (#16490). A new type that is on neither list is one whose monitors would
   * all be given the template's own address.
   */
  test("every type with settings says what its monitors watch, or is known to name nothing", (): void => {
    const without: Array<MonitorType> = Object.values(MonitorType).filter(
      (monitorType: MonitorType): boolean => {
        return targetsOf(monitorType).length === 0;
      },
    );

    expect(without.sort()).toEqual(
      [...WITHOUT_SETTINGS, ...WITHOUT_TARGETS].sort(),
    );
    expect(targetsOf(MonitorType.Ping)).toEqual(["monitorDestination"]);
    expect(targetsOf(MonitorType.Port)).toEqual([
      "monitorDestination",
      "monitorDestinationPort",
    ]);
    expect(targetsOf(MonitorType.API)).toEqual(["monitorDestination"]);
  });

  test("every target is a field of some type, listed once", (): void => {
    const offered: Array<string> = Object.values(MonitorType).flatMap(pathsOf);

    expect(new Set(TARGET_FIELDS).size).toBe(TARGET_FIELDS.length);
    expect(
      TARGET_FIELDS.filter((target: string): boolean => {
        return !offered.includes(target);
      }),
    ).toEqual([]);
  });

  test("the documentation names every type with settings to leave", (): void => {
    const page: string = fs.readFileSync(
      path.join(
        REPOSITORY,
        "packages/App/FeatureSet/Docs/Content/en/monitor/monitor-templates.md",
      ),
      "utf8",
    );
    expect(
      Object.values(MonitorType).filter((monitorType: MonitorType): boolean => {
        return (
          !WITHOUT_SETTINGS.includes(monitorType) &&
          !page.includes(MonitorTypeHelper.getTitle(monitorType))
        );
      }),
    ).toEqual([]);
  });

  test.each(Object.values(MonitorType))(
    "%s exposes distinct, validated field options",
    (monitorType: MonitorType): void => {
      const fields: Array<MonitorTemplateSyncField> =
        MonitorTemplateSyncFieldUtil.getFields(monitorType);
      const paths: Array<string> = fields.map(
        (field: MonitorTemplateSyncField): string => {
          return field.path;
        },
      );
      expect(new Set(paths).size).toBe(paths.length);
      expect(MonitorTemplateSyncFieldUtil.parse(paths, monitorType)).toEqual(
        paths,
      );
      for (const field of fields) {
        expect(field.label.length).toBeGreaterThan(0);
        for (const path of MonitorTemplateSyncFieldUtil.getPaths(field.path)) {
          expect(path).not.toMatch(
            /(^|\.)(id|monitorCriteria|doNotSyncFields)(\.|$)/,
          );
          expect(path.split(".").length).toBeLessThanOrEqual(2);
        }
      }
    },
  );

  test("omitted policy stays omitted and empty policy stays empty", (): void => {
    expect(MonitorTemplateSyncFieldUtil.parse(undefined)).toBeUndefined();
    expect(MonitorTemplateSyncFieldUtil.parse([])).toEqual([]);
  });

  test("deduplicates a policy without modifying the supplied array", (): void => {
    const input: Array<string> = [
      "requestHeaders",
      "monitorDestination",
      "requestHeaders",
    ];
    expect(MonitorTemplateSyncFieldUtil.parse(input, MonitorType.API)).toEqual([
      "requestHeaders",
      "monitorDestination",
    ]);
    expect(input).toEqual([
      "requestHeaders",
      "monitorDestination",
      "requestHeaders",
    ]);
  });

  test.each([
    null,
    "requestHeaders",
    0,
    false,
    {},
    ["requestHeaders", null],
    [1],
    [[]],
  ])("rejects malformed policy %j", (value: unknown): void => {
    expect((): void => {
      MonitorTemplateSyncFieldUtil.parse(value);
    }).toThrow(BadDataException);
  });

  test.each([
    "id",
    "monitorCriteria",
    "monitorCriteria.monitorCriteriaInstanceArray",
    "doNotSyncFields",
    "requestHeaders.Authorization",
    "unknownField",
    "networkDeviceMonitor.networkDeviceId",
  ])("rejects non-selectable field %s", (path: string): void => {
    expect((): void => {
      MonitorTemplateSyncFieldUtil.parse([path]);
    }).toThrow("Unsupported do not sync field");
    expect((): void => {
      MonitorTemplateSyncFieldUtil.getPaths(path);
    }).toThrow("Unsupported do not sync field");
  });

  test("rejects a field belonging to a different monitor type", (): void => {
    expect((): void => {
      MonitorTemplateSyncFieldUtil.parse(["requestHeaders"], MonitorType.DNS);
    }).toThrow("Unsupported do not sync field");
    expect((): void => {
      MonitorTemplateSyncFieldUtil.parse(
        ["dnsMonitor.queryName"],
        MonitorType.API,
      );
    }).toThrow("Unsupported do not sync field");
  });

  test("a Port monitor's port and its LDAP check are a single option", (): void => {
    const portOf: (
      monitorType: MonitorType,
    ) => Array<MonitorTemplateSyncField> = (
      monitorType: MonitorType,
    ): Array<MonitorTemplateSyncField> => {
      return MonitorTemplateSyncFieldUtil.getFields(monitorType).filter(
        (field: MonitorTemplateSyncField): boolean => {
          return field.path === "monitorDestinationPort";
        },
      );
    };

    // The form says that both go together, only where there is an LDAP check.
    expect(portOf(MonitorType.Port)).toEqual([
      {
        path: "monitorDestinationPort",
        label: "Port",
        description: "Keep the port and its LDAP check together.",
      },
    ]);
    expect(portOf(MonitorType.NTP)).toHaveLength(1);
    expect(portOf(MonitorType.NTP)[0]!.description || "").not.toContain("LDAP");
    expect(portOf(MonitorType.Ping)).toEqual([]);

    expect(
      MonitorTemplateSyncFieldUtil.getPaths("monitorDestinationPort"),
    ).toEqual(["monitorDestinationPort", "requireLdapAnswer"]);
    expect((): void => {
      MonitorTemplateSyncFieldUtil.parse(
        ["requireLdapAnswer"],
        MonitorType.Port,
      );
    }).toThrow("Unsupported do not sync field");
  });

  test("TLS credentials are a single option", (): void => {
    expect(
      MonitorTemplateSyncFieldUtil.getPaths("tlsClientAuthentication"),
    ).toEqual([
      "tlsClientCertificate",
      "tlsClientKey",
      "tlsClientKeyPassphrase",
    ]);
    expect((): void => {
      MonitorTemplateSyncFieldUtil.parse(["tlsClientKey"]);
    }).toThrow();
  });

  test("Website options include only settings used by website checks", (): void => {
    const websiteFields: Array<string> = MonitorTemplateSyncFieldUtil.getFields(
      MonitorType.Website,
    ).map((field: MonitorTemplateSyncField): string => {
      return field.path;
    });
    expect(websiteFields).toEqual([
      "monitorDestination",
      "requestTimeoutInMs",
      "retryCount",
      "doNotFollowRedirects",
      "allowSelfSignedCertificates",
      "tlsClientAuthentication",
    ]);
    for (const apiField of ["requestHeaders", "requestType", "requestBody"]) {
      expect((): void => {
        MonitorTemplateSyncFieldUtil.parse([apiField], MonitorType.Website);
      }).toThrow("Unsupported do not sync field");
      expect(
        MonitorTemplateSyncFieldUtil.parse([apiField], MonitorType.API),
      ).toEqual([apiField]);
    }
  });

  test.each(["sqlMonitor", "databaseMonitor"])(
    "%s connection includes all authentication and endpoint fields",
    (prefix: string): void => {
      expect(
        MonitorTemplateSyncFieldUtil.getPaths(`${prefix}.connection`),
      ).toEqual(
        [
          "databaseType",
          "host",
          "port",
          "databaseName",
          "username",
          "password",
          "useWindowsIntegratedAuthentication",
          "useSsl",
          "rejectUnauthorizedSsl",
        ].map((key: string): string => {
          return `${prefix}.${key}`;
        }),
      );
    },
  );

  test("Storage array options keep the array and its storage platform together", (): void => {
    const fields: Array<MonitorTemplateSyncField> =
      MonitorTemplateSyncFieldUtil.getFields(MonitorType.StorageArray);
    expect(
      fields.map((field: MonitorTemplateSyncField): string => {
        return field.path;
      }),
    ).toEqual([
      "storageArrayMonitor.arrayIdentifier",
      "storageArrayMonitor.resourceFilters",
      "storageArrayMonitor.metricViewConfig",
      "storageArrayMonitor.rollingTime",
    ]);
    expect(fields[0]).toEqual({
      path: "storageArrayMonitor.arrayIdentifier",
      label: "Storage array",
      description: "Keep the array and its storage platform together.",
    });
    expect(
      MonitorTemplateSyncFieldUtil.getPaths(
        "storageArrayMonitor.arrayIdentifier",
      ),
    ).toEqual([
      "storageArrayMonitor.arrayIdentifier",
      "storageArrayMonitor.storageSystem",
    ]);
    // The platform is only ever kept with its array, never on its own.
    expect((): void => {
      MonitorTemplateSyncFieldUtil.parse(["storageArrayMonitor.storageSystem"]);
    }).toThrow("Unsupported do not sync field");
    expect((): void => {
      MonitorTemplateSyncFieldUtil.parse(
        ["cephMonitor.clusterIdentifier"],
        MonitorType.StorageArray,
      );
    }).toThrow("Unsupported do not sync field");
    // Other infrastructure identities stay single-path options.
    expect(
      MonitorTemplateSyncFieldUtil.getPaths("cephMonitor.clusterIdentifier"),
    ).toEqual(["cephMonitor.clusterIdentifier"]);
    expect(
      MonitorTemplateSyncFieldUtil.getFields(MonitorType.Ceph)[0],
    ).not.toHaveProperty("description");
  });

  test("an XCP-ng monitor's options are its pool, its filters, its queries and its window", (): void => {
    const fields: Array<MonitorTemplateSyncField> =
      MonitorTemplateSyncFieldUtil.getFields(MonitorType.XcpNg);
    expect(
      fields.map((field: MonitorTemplateSyncField): string => {
        return field.path;
      }),
    ).toEqual([
      "xcpNgMonitor.poolIdentifier",
      "xcpNgMonitor.resourceFilters",
      "xcpNgMonitor.metricViewConfig",
      "xcpNgMonitor.rollingTime",
    ]);
    expect(fields[0]).toEqual({
      path: "xcpNgMonitor.poolIdentifier",
      label: "XCP-ng pool",
    });
    // The pool is one path: its UUID alone names it.
    expect(
      MonitorTemplateSyncFieldUtil.getPaths("xcpNgMonitor.poolIdentifier"),
    ).toEqual(["xcpNgMonitor.poolIdentifier"]);
    expect(
      MonitorTemplateSyncFieldUtil.parse(
        ["xcpNgMonitor.poolIdentifier", "xcpNgMonitor.resourceFilters"],
        MonitorType.XcpNg,
      ),
    ).toEqual(["xcpNgMonitor.poolIdentifier", "xcpNgMonitor.resourceFilters"]);
    // Another product's monitor has no pool to keep.
    expect((): void => {
      MonitorTemplateSyncFieldUtil.parse(
        ["xcpNgMonitor.poolIdentifier"],
        MonitorType.Proxmox,
      );
    }).toThrow("Unsupported do not sync field");
  });

  test.each(WITHOUT_SETTINGS)(
    "%s has no misleading exclusions for criteria or automatically preserved bindings",
    (monitorType: MonitorType): void => {
      expect(MonitorTemplateSyncFieldUtil.getFields(monitorType)).toEqual([]);
    },
  );
});
