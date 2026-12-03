import { listServerSourceFiles } from "../../../Helpers/ClickhouseAliasScan";
import {
  PersonalValueParameter,
  findPersonalValueParameters,
} from "../../../Helpers/PersonalValueParameterScan";
import { REPOSITORY_DIRECTORY } from "../../../Helpers/TagStripScan";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * GUARD: A READ NEVER SENDS CLICKHOUSE A PERSON'S VALUE AS A PLAIN
 * PARAMETER (issues #11622, #11623).
 *
 * ClickHouse writes every query down - system.query_log with its
 * parameters filled in, its Error line, its plan lines at Debug and Trace -
 * and each shard of a Distributed table writes down the query it is sent,
 * every folded constant spelled as its text. So a read that compares an
 * address, an email, a scrub rule's token, a case's observables, a threat
 * intel indicator, a watchlist's entries or a data type's own pattern must
 * send it kept out of the plan (Statement's keepOutOfPlan or readByIndex,
 * or a helper that does: keptOutList, textParam,
 * HashedAddressSearch.listParameter). sendAsHex alone is not enough.
 *
 * This reads every server source file's syntax tree
 * (Helpers/PersonalValueParameterScan) and fails on a statement parameter
 * whose value names a personal value - by the names this code base gives
 * them, or the functions that make one - and is not kept out, unless it is
 * listed below with why. The address search's own filters carry the token
 * a scrub rule left, and are kept out by what they hold (isKeptOutOfPlan),
 * which AddressSearchKeptOutOfClickhouseRecords holds them to; App's
 * PersonalValuesClickhouse proves every read on a real server.
 */

const SCANNED_ROOTS: ReadonlyArray<string> = [
  "packages/Common/Server",
  "packages/Common/Utils",
  "packages/Common/Types",
  "packages/App/FeatureSet",
  "ee/Server",
];

const FRONTEND_FOLDERS: ReadonlySet<string> = new Set<string>([
  "Dashboard",
  "AdminDashboard",
  "StatusPage",
  "Accounts",
  "PublicDashboard",
  "Docs",
  "Home",
  "Tests",
]);

interface AcceptedParameter {
  file: string;
  value: string;
  reason: string;
}

const KEYED_TOKEN_ALONE: string =
  "A scrub rule's keyed token alone, compared with a column that holds tokens: pseudonymous - an HMAC under the project's own key - and never beside the value it stands for.";

const IDENTIFIED_USER_KEY: string =
  "Real User Monitoring's key for a signed-in person: a one-way HMAC of the application's reference for them (SessionReplayIdentity), never the reference itself - pseudonymous, which #11623 leaves as it is.";

// Each read that sends a value of a personal kind as a plain parameter, and why that is right.
const ACCEPTED: ReadonlyArray<AcceptedParameter> = [
  {
    file: "packages/Common/Server/Services/SecurityAddressVaultService.ts",
    value: "new Includes(data.tokens)",
    reason: KEYED_TOKEN_ALONE,
  },
  {
    file: "packages/Common/Server/Services/SecurityUserVaultService.ts",
    value: "new Includes(data.tokens)",
    reason: KEYED_TOKEN_ALONE,
  },
  {
    file: "packages/Common/Server/Utils/SecurityEvent/UserVault/SecurityUserErasureEvents.ts",
    value: "new Includes(data.tokens)",
    reason: KEYED_TOKEN_ALONE,
  },
  {
    file: "packages/Common/Server/Utils/SecurityEvent/UserVault/SecurityUserErasureThreatStamps.ts",
    value: "new Includes(data.tokens)",
    reason: KEYED_TOKEN_ALONE,
  },
  {
    file: "packages/Common/Server/Utils/SecurityEvent/UserVault/SecurityUserErasureMutations.ts",
    value: "new Includes(data.tokens)",
    reason:
      "An erasure's own keyed tokens, looked for in the commands of the mutations it queued (system.mutations), which ClickHouse keeps with the same tokens filled in: pseudonymous, and nothing ClickHouse does not hold already.",
  },
  {
    file: "packages/Common/Server/Utils/AnalyticsDatabase/StatementGenerator.ts",
    value: "scope.observables",
    reason:
      "A OneUptime resource's own identities (Types/SecurityEvent/SecurityEventScope): its host names and addresses, as its Security Events page reads them - no person's.",
  },
  {
    file: "packages/Common/Server/Utils/DataSecurity/Telemetry/TelemetryDataScanner.ts",
    value: "metricName",
    reason:
      "buildMetricNameCondition sends a name as written only when it is a key (isMetricNameAKey: no detector finds anything in it); a name that holds a value goes kept out.",
  },
  {
    file: "packages/Common/Server/Utils/DataSecurity/Telemetry/TelemetryFindingOccurrences.ts",
    value: "record.metricName",
    reason:
      "A kept record's metric name is a key: a finding keeps one with its records only when no detector finds anything in it (getSampleRecordsByDataType).",
  },
  {
    file: "packages/Common/Server/Utils/DataSecurity/Telemetry/TelemetryLeakLocator.ts",
    value: "record.metricName",
    reason:
      "A kept record's metric name is a key: a finding keeps one with its records only when no detector finds anything in it (getSampleRecordsByDataType).",
  },
  {
    file: "packages/Common/Server/Utils/SecurityEvent/TelemetryScan/TelemetryScanStatements.ts",
    value: "new Includes(sources.addresses)",
    reason:
      "OneUptime's own probes' addresses (ProbeOwnTraffic), read apart from everyone's: no person's.",
  },
  {
    file: "packages/Common/Server/Utils/Telemetry/LlmMetricUsageReader.ts",
    value: "new Includes(spellings)",
    reason:
      "An LLM provider's names as its SDKs store them (getLlmProviderStoredValues): no person's.",
  },
  {
    file: "packages/Common/Server/Utils/RumProductAnalytics/RumProductAnalyticsErasure.ts",
    value: "`${PRODUCT_ANALYTICS_IDENTIFIED_PREFIX}${userKey}`",
    reason: IDENTIFIED_USER_KEY,
  },
  {
    file: "packages/Common/Server/Utils/RumProductAnalytics/RumProductAnalyticsErasure.ts",
    value: "userKey",
    reason: IDENTIFIED_USER_KEY,
  },
  {
    file: "packages/Common/Server/Utils/RumProductAnalytics/RumProductAnalyticsErasure.ts",
    value: "identifiedUserKey",
    reason: IDENTIFIED_USER_KEY,
  },
  {
    file: "packages/Common/Server/Utils/RumProductAnalytics/RumProductAnalyticsReadService.ts",
    value:
      "new Includes( identified.map((person: ProductAnalyticsPersonDto): string => { return person.identifiedUserKey; }), )",
    reason: IDENTIFIED_USER_KEY,
  },
  {
    file: "packages/Common/Server/Utils/SessionReplay/SessionReplayReadService.ts",
    value: "filters.identifiedUserKey",
    reason: IDENTIFIED_USER_KEY,
  },
  {
    file: "packages/Common/Server/Utils/SessionReplay/SessionReplayUserFlowReadService.ts",
    value: "request.scope.identifiedUserKey",
    reason: IDENTIFIED_USER_KEY,
  },
];

function isAccepted(parameter: PersonalValueParameter): boolean {
  return ACCEPTED.some((accepted: AcceptedParameter): boolean => {
    return (
      accepted.file === parameter.file && accepted.value === parameter.value
    );
  });
}

function plainOf(file: string, source: string): Array<string> {
  return findPersonalValueParameters(file, source)
    .filter((parameter: PersonalValueParameter): boolean => {
      return !parameter.keptOut;
    })
    .map((parameter: PersonalValueParameter): string => {
      return parameter.value;
    });
}

describe("the detector", () => {
  const FILE: string = "packages/Common/Server/Utils/Example.ts";

  test("finds the reads #11623 names, as they were sent: a case's values, an observable, a metric name, a pattern, a watchlist", () => {
    // As SecurityTelemetryStatements, ThreatIntelIndicatorService, TelemetryFindingOccurrences and SecurityWatchlistMatch sent them.
    const before: string = `
      SQL\`has(\${{ type: TableColumnType.ArrayText, value: value.spellings }}, v)\`;
      SQL\`match(body, \${{ type: TableColumnType.Text, value: value.messagePattern }})\`;
      SQL\`multiSearchAnyCaseInsensitive(body, \${{ type: TableColumnType.ArrayText, value: allNeedles(data.values) }})\`;
      SQL\`indicatorValue IN \${{ type: TableColumnType.Text, value: new Includes(observables) }}\`;
      SQL\`match(v, \${{ type: TableColumnType.Text, value: prefilter }})\`;
      SQL\`x IN \${{ type: TableColumnType.Text, value: new Includes(exactValues) }}\`;
      SQL\`principalIp IN \${{ type: TableColumnType.ArrayText, value: getAddressRequestSpellings(data.address) }}\`;
      const startsWithIt = { type: TableColumnType.Text, value: \`\${spelling} \` };
    `;

    expect(plainOf(FILE, before)).toEqual([
      "value.spellings",
      "value.messagePattern",
      "allNeedles(data.values)",
      "new Includes(observables)",
      "prefilter",
      "new Includes(exactValues)",
      "getAddressRequestSpellings(data.address)",
      "`${spelling} `",
    ]);
  });

  test("a metric's name is a person's value in Data Security's reads only", () => {
    const read: string = `SQL\`name = \${{ type: TableColumnType.Text, value: metric.metricName }}\`;`;

    expect(
      plainOf("packages/Common/Server/Utils/DataSecurity/Telemetry/X.ts", read),
    ).toEqual(["metric.metricName"]);
    expect(
      plainOf("packages/Common/Server/Services/MetricService.ts", read),
    ).toEqual([]);
  });

  test("leaves alone what is kept out, and what holds no person's value", () => {
    const now: string = `
      SQL\`has(\${{ type: TableColumnType.ArrayText, value: value.spellings, keepOutOfPlan: true }}, v)\`;
      SQL\`hasAny(a, \${{ type: TableColumnType.ArrayText, value: allSpellings(data.values), readByIndex: true }})\`;
      SQL\`principalIp IN \${keptOutList(spellings)}\`;
      SQL\`k = \${{ type: TableColumnType.Text, value: SECURITY_REQUEST_ATTRIBUTES.clientAddressHidden }}\`;
      SQL\`LIMIT \${{ type: TableColumnType.Number, value: data.spellings.length }}\`;
      SQL\`projectId = \${{ type: TableColumnType.ObjectID, value: data.projectId }}\`;
    `;

    expect(plainOf(FILE, now)).toEqual([]);
    expect(findPersonalValueParameters(FILE, now)).toHaveLength(2);
  });

  test("a read that chooses at run time is its own choice; one that says false is plain", () => {
    const read: string = `
      SQL\`x IN \${{ type: TableColumnType.Text, value: new Includes(tokens), keepOutOfPlan: anyKeptOutOfPlan(texts) }}\`;
      SQL\`y IN \${{ type: TableColumnType.Text, value: new Includes(addresses), keepOutOfPlan: false }}\`;
    `;

    expect(plainOf(FILE, read)).toEqual(["new Includes(addresses)"]);
  });
});

describe("the server code", () => {
  const files: Array<string> = listServerSourceFiles(
    SCANNED_ROOTS,
    FRONTEND_FOLDERS,
  );
  const found: Array<PersonalValueParameter> = files.flatMap(
    (file: string): Array<PersonalValueParameter> => {
      return findPersonalValueParameters(
        file,
        fs.readFileSync(path.join(REPOSITORY_DIRECTORY, file), "utf8"),
      );
    },
  );

  test("every parameter that carries a person's value keeps it out of ClickHouse's records, or is listed with why", () => {
    expect(
      found
        .filter((parameter: PersonalValueParameter): boolean => {
          return !parameter.keptOut && !isAccepted(parameter);
        })
        .map((parameter: PersonalValueParameter): string => {
          return `${parameter.file}:${parameter.line} ${parameter.value}`;
        }),
    ).toEqual([]);
  });

  test("every listed read is still there, and says why: the list only shrinks", () => {
    for (const accepted of ACCEPTED) {
      expect({
        accepted: `${accepted.file} ${accepted.value}`,
        present: found.some((parameter: PersonalValueParameter): boolean => {
          return (
            !parameter.keptOut &&
            parameter.file === accepted.file &&
            parameter.value === accepted.value
          );
        }),
        explained: accepted.reason.length > 40,
      }).toEqual({
        accepted: `${accepted.file} ${accepted.value}`,
        present: true,
        explained: true,
      });
    }
  });

  test("it read the server code: the reads #11623 names are among what it found, kept out", () => {
    expect(files.length).toBeGreaterThan(1000);

    const keptOut: Set<string> = new Set<string>(
      found
        .filter((parameter: PersonalValueParameter): boolean => {
          return parameter.keptOut;
        })
        .map((parameter: PersonalValueParameter): string => {
          return parameter.file;
        }),
    );

    for (const file of [
      "packages/Common/Server/Utils/SecurityEvent/Connections/SecurityTelemetryStatements.ts",
      "packages/Common/Server/Services/ThreatIntelIndicatorService.ts",
      "packages/Common/Server/Utils/DataSecurity/Telemetry/TelemetryFindingOccurrences.ts",
      "packages/Common/Server/Utils/SecurityEvent/Watchlists/SecurityWatchlistMatch.ts",
      "packages/Common/Server/Utils/SecurityAutomaticResponse/SecuritySignedInAddresses.ts",
      "packages/Common/Server/Utils/SecurityCase/Context/SecurityCaseImpact.ts",
    ]) {
      expect({ file, keptOut: keptOut.has(file) }).toEqual({
        file,
        keptOut: true,
      });
    }
  });
});
