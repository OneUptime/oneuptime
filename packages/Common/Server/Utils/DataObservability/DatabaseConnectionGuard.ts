import dns from "dns/promises";
import { parse as parsePostgresConnectionString } from "pg-connection-string";
import DataSourceEgressGuard from "../DataSource/EgressGuard";
import {
  DatabaseConnection,
  parseSqlServerConnectionString,
} from "../DataSecurity/Content/DatabaseSampler";
import { readDataverseConnection } from "./DataverseApi";
import { readMongoUri } from "./MongoUri";
import { readOracleConnection } from "./OracleConnection";

/*
 * WHERE ONEUPTIME ITSELF MAY OPEN A DATABASE CONNECTION.
 *
 * A connection string is a tenant's input, and a database driver opens its
 * own socket to whatever it names: without this, on a multi-tenant install a
 * tenant could point OneUptime's workers at an internal address and learn
 * from the errors what lives there. So before a worker connects, every host
 * the string can reach is held to the same guard as every HTTP data source:
 * no loopback, link-local or metadata address anywhere, and no private
 * address on a multi-tenant install. The hosts are read the way each driver
 * reads them, query-string overrides and host lists included.
 *
 * A probe does not call this: it runs in the customer's own network, for the
 * databases only that network can reach. The HTTP engines need no call
 * either: DataSourceHttpFetch guards each of their requests. A driver gives
 * no way to pin the address it was checked against, so a name that changes
 * between the check and the connection is the guard's one remaining gap.
 */

const SOCKET_PATH_REFUSAL: string =
  "A database reached through a local socket cannot be connected from OneUptime's servers. Connect it through a probe.";

/*
 * WHAT A CONNECTION STRING MAY NOT ASK OF THE MACHINE THAT CONNECTS.
 *
 * Some drivers read files, or sign in as the machine they run on, when a
 * connection string asks them to. PostgreSQL's sslrootcert, sslcert and
 * sslkey are read from disk while the string is parsed, before any socket
 * opens. MongoDB reads its tls...File options, and its MONGODB-OIDC,
 * MONGODB-AWS and GSSAPI sign-ins send the machine's own identity to the
 * server. Oracle reads the wallet in a directory the string names. SQL
 * Server's Active Directory Integrated and managed identity sign in as the
 * machine's Azure identity. On a probe that machine is the customer's own;
 * on OneUptime's servers it is OneUptime's, so here each is refused before
 * the string is parsed. So are a proxy, MongoDB's proxyHost or Oracle's
 * https_proxy, and MongoDB's srvServiceName: each would have the driver
 * connect somewhere other than the hosts checked below.
 */

const POSTGRES_FILE_REFUSAL: string =
  "sslrootcert, sslcert and sslkey name files on the machine that connects, so OneUptime's servers cannot use them. Use sslmode=verify-full to check the server against public certificate authorities, or connect it through a probe.";

const MONGO_FILE_REFUSAL: string =
  "tlsCAFile, tlsCertificateKeyFile and tlsCRLFile name files on the machine that connects, so OneUptime's servers cannot use them. Connect it through a probe.";

const MONGO_SIGN_IN_REFUSAL: string =
  "OneUptime's servers sign in to MongoDB only with a user name and password: SCRAM-SHA-256, SCRAM-SHA-1 or PLAIN. Connect it through a probe to sign in another way.";

const MONGO_ROUTE_REFUSAL: string =
  "OneUptime's servers connect only to the hosts a MongoDB connection string names, so it cannot set proxyHost or srvServiceName. Connect it through a probe.";

const ORACLE_WALLET_OR_PROXY_REFUSAL: string =
  "An Oracle wallet_location or https_proxy cannot be used from OneUptime's servers: a wallet is a directory on the machine that connects, and a proxy would carry the connection somewhere else. Connect it through a probe.";

const SQL_SERVER_MACHINE_IDENTITY_REFUSAL: string =
  "Active Directory Integrated and managed identity sign in as the machine that connects, so OneUptime's servers cannot use them. Use a user and password, a service principal's secret or an access token, or connect it through a probe.";

// The query parameters pg-connection-string reads from disk as it parses a string.
const POSTGRES_FILE_PARAMETERS: ReadonlySet<string> = new Set([
  "sslrootcert",
  "sslcert",
  "sslkey",
]);

// MongoDB's options, which its driver reads in any case.
const MONGO_FILE_OPTIONS: ReadonlySet<string> = new Set([
  "tlscafile",
  "tlscertificatekeyfile",
  "tlscrlfile",
]);

const MONGO_ROUTE_OPTIONS: ReadonlySet<string> = new Set([
  "proxyhost",
  "proxyport",
  "proxyusername",
  "proxypassword",
  "srvservicename",
]);

/*
 * The sign-ins that use only the string's own credentials, written out in
 * full: the driver matches a shorter value as a pattern against every
 * mechanism, so only an exact name says which one it picks.
 */
const MONGO_SIGN_INS: ReadonlySet<string> = new Set([
  "DEFAULT",
  "SCRAM-SHA-1",
  "SCRAM-SHA-256",
  "PLAIN",
  "MONGODB-X509",
]);

// The driver's own split of a MongoDB string, whose password may hold / and ?.
const MONGO_URI_PARTS: RegExp =
  /^(?<protocol>[^/]+):\/\/(?:(?<username>[^:@]*)(?::(?<password>[^@]*))?@)?(?<hosts>(?!:)[^/?@]*)(?<rest>.*)/;

// Oracle's names for a wallet's directory and a proxy, in Easy Connect and in a descriptor.
const ORACLE_WALLET_OR_PROXY: RegExp =
  /https_proxy|wallet_location|my_wallet_directory/;

const SQL_SERVER_MACHINE_SIGN_INS: ReadonlySet<string> = new Set([
  "azure-active-directory-default",
  "azure-active-directory-msi-vm",
  "azure-active-directory-msi-app-service",
]);

// What has pg-connection-string encode a string before it reads it: a space, or a stray %.
const POSTGRES_TEXT_TO_ENCODE: RegExp = / |%[^a-f0-9]|%[a-f0-9][^a-f0-9]/i;

// The query parameters of a PostgreSQL string, found the way pg-connection-string finds them.
function readPostgresParameterNames(value: string): Array<string> {
  // A socket path: the parser reads no parameters from it.
  if (value.charAt(0) === "/") {
    return [];
  }

  let text: string = value;

  if (POSTGRES_TEXT_TO_ENCODE.test(text)) {
    text = encodeURI(text).replace(/%25(\d\d)/g, "%$1");
  }

  let url: URL;

  try {
    url = new URL(text, "postgres://base");
  } catch {
    try {
      url = new URL(text.replace("@/", "@___DUMMY___/"), "postgres://base");
    } catch {
      // The parser cannot read it either, and fails before reading anything.
      return [];
    }
  }

  return Array.from(url.searchParams.keys());
}

function refusePostgresFileParameters(connectionString: string): void {
  for (const value of [connectionString, connectionString.trim()]) {
    for (const name of readPostgresParameterNames(value)) {
      if (POSTGRES_FILE_PARAMETERS.has(name.toLowerCase())) {
        throw new Error(POSTGRES_FILE_REFUSAL);
      }
    }
  }
}

// A MongoDB string's options, as its driver reads them: names in lower case.
function readMongoOptions(value: string): Array<[string, string]> {
  const rest: string | undefined =
    value.match(MONGO_URI_PARTS)?.groups?.["rest"];

  if (rest === undefined) {
    return [];
  }

  let url: URL;

  try {
    url = new URL(`mongodb://host${rest}`);
  } catch {
    return [];
  }

  return Array.from(url.searchParams.entries()).map(
    ([name, option]: [string, string]): [string, string] => {
      return [name.toLowerCase(), option];
    },
  );
}

function refuseMongoMachineOptions(connectionString: string): void {
  for (const value of [connectionString, connectionString.trim()]) {
    for (const [name, option] of readMongoOptions(value)) {
      if (MONGO_FILE_OPTIONS.has(name)) {
        throw new Error(MONGO_FILE_REFUSAL);
      }

      if (MONGO_ROUTE_OPTIONS.has(name)) {
        throw new Error(MONGO_ROUTE_REFUSAL);
      }

      if (
        name === "authmechanismproperties" ||
        (name === "authmechanism" && !MONGO_SIGN_INS.has(option.toUpperCase()))
      ) {
        throw new Error(MONGO_SIGN_IN_REFUSAL);
      }
    }
  }
}

function refuseOracleWalletOrProxy(connectString: string): void {
  // Oracle skips white space and quotes inside a parameter's name.
  const text: string = connectString.replace(/[\s"'\\]/g, "").toLowerCase();

  if (ORACLE_WALLET_OR_PROXY.test(text)) {
    throw new Error(ORACLE_WALLET_OR_PROXY_REFUSAL);
  }
}

function refuseSqlServerMachineIdentity(
  config: ReturnType<typeof parseSqlServerConnectionString>,
): void {
  // mssql keeps the sign-in it read from the string beside its own settings.
  const settings: Record<string, unknown> = config as unknown as Record<
    string,
    unknown
  >;
  const signIn: unknown = settings["authentication_type"];

  if (
    (typeof signIn === "string" && SQL_SERVER_MACHINE_SIGN_INS.has(signIn)) ||
    settings["msiEndpoint"] !== undefined ||
    settings["msiSecret"] !== undefined
  ) {
    throw new Error(SQL_SERVER_MACHINE_IDENTITY_REFUSAL);
  }
}

// Oracle's full descriptor names its hosts as (HOST=...), and Easy Connect as host1,host2:port/service.
const ORACLE_DESCRIPTOR_HOST: RegExp = /\(\s*HOST\s*=\s*([^)\s]+)\s*\)/gi;
const LEADING_EASY_CONNECT_SCHEME: RegExp = /^[a-z]+:\/\//i;

function readOracleHosts(connectString: string): Array<string> {
  const text: string = connectString.trim();

  if (text.includes("(")) {
    return Array.from(text.matchAll(ORACLE_DESCRIPTOR_HOST)).map(
      (match: RegExpMatchArray): string => {
        return match[1] || "";
      },
    );
  }

  return text
    .replace(LEADING_EASY_CONNECT_SCHEME, "")
    .split("/")[0]!
    .split(",")
    .map((host: string): string => {
      return host.trim().split(":")[0] || "";
    });
}

// Every host a connection string can reach, as its driver reads it; [] when an HTTP engine guards itself.
export function getDatabaseConnectionHosts(
  connection: DatabaseConnection,
): Array<string> {
  const value: string = connection.connectionString.trim();

  switch (connection.engine) {
    case "postgresql":
    case "redshift": {
      // Before it is parsed: the parser reads those files as it goes.
      refusePostgresFileParameters(connection.connectionString);

      const host: string = parsePostgresConnectionString(value).host || "";

      if (host.startsWith("/")) {
        throw new Error(SOCKET_PATH_REFUSAL);
      }

      return host.split(",");
    }
    case "mysql": {
      const url: URL = new URL(value.replace(/^mariadb:/i, "mysql:"));

      // mysql2 reads every query parameter as a connection option.
      if (url.searchParams.has("socketPath")) {
        throw new Error(SOCKET_PATH_REFUSAL);
      }

      return [url.searchParams.get("host") || url.hostname];
    }
    case "sqlserver": {
      const config: ReturnType<typeof parseSqlServerConnectionString> =
        parseSqlServerConnectionString(value);

      refuseSqlServerMachineIdentity(config);

      return [String(config.server || "")];
    }
    case "oracle": {
      const connectString: string = readOracleConnection(value).connectString;

      refuseOracleWalletOrProxy(connectString);

      return readOracleHosts(connectString);
    }
    case "mongodb": {
      refuseMongoMachineOptions(connection.connectionString);

      return (readMongoUri(value)?.hosts || []).map(
        (host: { host: string }): string => {
          return host.host;
        },
      );
    }
    // Its Web API is guarded request by request; its SQL endpoint, for checks, is a driver's socket.
    case "dataverse":
      return [readDataverseConnection(value).host];
    default:
      return [];
  }
}

export async function assertDatabaseConnectionAllowed(
  connection: DatabaseConnection,
): Promise<void> {
  const hosts: Array<string> = getDatabaseConnectionHosts(connection);

  // An SRV name says where it points only when asked.
  if (
    connection.engine === "mongodb" &&
    readMongoUri(connection.connectionString)?.isSrv
  ) {
    for (const host of [...hosts]) {
      const records: Array<{ name: string }> = await dns.resolveSrv(
        `_mongodb._tcp.${host}`,
      );

      hosts.push(
        ...records.map((record: { name: string }): string => {
          return record.name;
        }),
      );
    }
  }

  for (const host of hosts) {
    await DataSourceEgressGuard.assertHostnameAllowed(host, {
      targetLabel: "Database",
    });
  }
}
