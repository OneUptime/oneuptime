/*
 * ONE LIST OF EVERY SETTING ONEUPTIME READS (#12879): WHAT EACH ONE IS.
 *
 * The list itself is Server/Config/Settings.ts. From it come the ADVANCED
 * part of config.example.env, config.cloud.example.env, the settings
 * reference in the docs and Scripts/Install/SettingRegistry.json, which
 * `npm run config -- check`, npm start and npm run doctor read; the support
 * bundle and Admin Dashboard > Settings > Configuration read it too. These
 * are the words it is written in: pure, with no Node or browser APIs, so the
 * Admin Dashboard can read them as well.
 */

// What a setting's value is, and how it is read.
export enum SettingType {
  // Any text.
  String = "string",
  // A whole number, written as one: 30, never 30s or 1e3.
  Integer = "integer",
  // A number: 1.5, 0.25, 1e3.
  Number = "number",
  // A length of time, a whole number in the unit its name ends with (_MS, _SECONDS, _MINUTES, _HOURS, _DAYS).
  Duration = "duration",
  // true or false.
  Boolean = "boolean",
  // One of a few words (values).
  Enum = "enum",
  // A web address.
  Url = "url",
  // A host name or address, without http://.
  Host = "host",
  // A password, key or token: shown only as set, placeholder or unset.
  Secret = "secret",
}

/*
 * What a change to it needs before it applies. A setting is read from the
 * environment a process starts with, so most take a restart of what reads
 * them: npm start on Docker Compose (which makes each container whose
 * settings changed again), helm upgrade on Kubernetes (which rolls each pod
 * whose settings changed).
 */
export enum SettingRestart {
  /*
   * Applies while OneUptime runs: a starting value (startingValueOf), which
   * is changed on its page of the Admin Dashboard.
   */
  Live = "live",
  // Applies when the processes that read it start again with it: npm start, or helm upgrade.
  Process = "process",
  /*
   * Applies only when what it sets up is made again, which a restart alone
   * does not do: a datastore's password or memory, a key the data was
   * written with. Its guide says how.
   */
  Recreate = "recreate",
}

// What reads a setting.
export enum SettingReader {
  // OneUptime's app image, in every role it runs as: app, worker, telemetry writer, ingest.
  App = "app",
  // The probes.
  Probe = "probe",
  // The Runner, which runs code fixes and scripts.
  Runner = "runner",
  // The ingress: nginx, and the Node.js beside it.
  Ingress = "ingress",
  // PostgreSQL, ClickHouse or Valkey as OneUptime runs them.
  Datastore = "datastore",
  // npm start, npm run update and the backup scripts, on the server Docker Compose runs on.
  Scripts = "scripts",
  // Docker Compose itself, in its compose files.
  Compose = "compose",
}

// Whose setting it is.
export enum SettingOwner {
  // OneUptime's: set in config.env, the Helm chart's values or its extraEnv.
  OneUptime = "oneuptime",
  /*
   * The system's: the operating system, Node.js, the container image, a
   * cloud provider or Kubernetes. Read, never set for OneUptime's sake
   * alone: PATH, NODE_OPTIONS, HTTPS_PROXY.
   */
  Platform = "platform",
  /*
   * Set for each container by OneUptime's compose files and Helm chart
   * themselves: APP_ROLE, NODE_ENV. Not for config.env.
   */
  Internal = "internal",
}

// Where a group's settings are written for people to fill in.
export enum SettingTemplatePart {
  // The opening part of config.example.env, above ADVANCED, written by hand.
  Start = "start",
  // The ADVANCED part of config.example.env, made from this list.
  Advanced = "advanced",
  // config.cloud.example.env: OneUptime Cloud's settings and the tests', made from this list (#12851).
  Cloud = "cloud",
}

// A setting's line in config.example.env or config.cloud.example.env.
export interface SettingTemplateLine {
  // What the file ships, as written there: "Probe-1" in quotes stays in quotes.
  value: string;
  // The comment above it, a line each, without "# ": "" for a line that is "#" alone.
  comment?: ReadonlyArray<string> | undefined;
  // A blank line between it and the setting above it.
  isNewBlock?: boolean | undefined;
  // Written as a comment ("# NAME=value"): explained, and not set.
  isCommentedOut?: boolean | undefined;
}

export interface SettingDefinition {
  // The environment variable: DATABASE_MAX_OPEN_CONNECTIONS.
  name: string;
  type: SettingType;
  // What it is for, in one line.
  description?: string | undefined;
  /*
   * What applies while it is unset or empty, written as config.env would
   * hold it: "true", "100", "INFO". Unset: nothing at all, or a value
   * worked out from other settings (description says which).
   */
  defaultValue?: string | undefined;
  // Integer, Number and Duration: the smallest and largest value read.
  min?: number | undefined;
  max?: number | undefined;
  // The smallest value is itself refused: more than 0, rather than from 0.
  isMinExcluded?: boolean | undefined;
  /*
   * Integer and Duration: a whole number written any way a number is
   * written (1e3, 10.0), as parseNumberEnvVar({ isInteger: true }) reads
   * it. Otherwise digits alone, as parseIntEnvVar reads it.
   */
  isAnyNumberForm?: boolean | undefined;
  // Enum: the values it takes, spelled as OneUptime spells them.
  values?: ReadonlyArray<string> | undefined;
  /*
   * Enum: other spellings read as one of values: WARNING is WARN. Boolean:
   * as true or false - 0 is false where the server reads it so.
   */
  aliases?: Readonly<Record<string, string>> | undefined;
  /*
   * Boolean and Enum: read only exactly as written (in lower case, nothing
   * around it), as something else reads it too: the ingress reads
   * PROVISION_SSL, the frontends HTTP_PROTOCOL.
   */
  isExact?: boolean | undefined;
  /*
   * A password, key, token or address that holds one: never shown or sent
   * anywhere, only whether it is set. A name SECRET_LOOKING_NAME matches is
   * one unless this says false.
   */
  isSecret?: boolean | undefined;
  // What a change needs: Process when not given, and Live of a starting value.
  restart?: Exclude<SettingRestart, SettingRestart.Live> | undefined;
  // What reads it: the app image when not given.
  readBy?: ReadonlyArray<SettingReader> | undefined;
  /*
   * A switch for one run of a command on the Docker Compose server, read
   * from the shell that command runs in and never from config.env, as in
   * ONEUPTIME_UPDATE_TO=18.3.0 npm run update: the command ("npm run
   * update"). In config.env it does nothing, and npm run config -- check,
   * npm start and npm run doctor say so (Scripts/Install/ConfigSettings.js,
   * #13036).
   */
  forOneRunOf?: string | undefined;
  /*
   * The Helm chart's value that sets it ("logLevel"), or each of them
   * ("app.telemetryConcurrency"...). null: the chart has no value of its own
   * for it, so extraEnv sets it. Unset: not a setting of the chart's pods.
   */
  helm?: string | ReadonlyArray<string> | null | undefined;
  // Whose setting it is: OneUptime's when not given.
  owner?: SettingOwner | undefined;
  // The release that added it, for a setting added after this list began.
  since?: string | undefined;
  // The setting that took its place: read only while that one is unset.
  replacedBy?: string | undefined;
  /*
   * Only a starting value: once the page of the Admin Dashboard at this
   * path is saved, the page holds it (SERVER_PRODUCTS, HELP_AND_SUPPORT_*).
   */
  startingValueOf?: string | undefined;
  /*
   * A starting value only a new server reads, once: the page holds it from
   * then on, saved or not (DISABLE_SIGNUP, SMTP_*, TWILIO_*).
   */
  isReadOnce?: boolean | undefined;
  /*
   * While it is set, it decides over what the page of the Admin Dashboard
   * at this path saves. The page says so and offers no change of it, and a
   * save of it is refused (GLOBAL_EMAIL_*, GLOBAL_LLM_PROVIDER_*).
   */
  overridesPage?: string | undefined;
  // A guide that says how to change it, where a change takes more than setting it.
  guide?: string | undefined;
  // Its line in config.example.env or config.cloud.example.env, where it has one.
  template?: SettingTemplateLine | undefined;
}

export interface SettingGroupDefinition {
  // Its anchor on the Configuration page and in the docs: "datastores".
  id: string;
  // Its heading: "Datastores", as config.example.env writes "# --- Datastores ---".
  title: string;
  // Where its settings are written for people to fill in; null for nowhere.
  template: SettingTemplatePart | null;
  settings: ReadonlyArray<SettingDefinition>;
}

/*
 * A setting OneUptime read once and nothing reads now (#14400): the Node.js
 * server read it, and the Rust server that took its place has nothing it
 * would set. It is in no template, compose file or chart value; the server
 * names it at start when it is set, and so do npm start, npm run doctor,
 * oneuptime doctor and the Helm chart, with why.
 */
export interface SettingNoLongerReadDefinition {
  // The environment variable: TELEMETRY_FANIN_MAX_PENDING_ROWS.
  name: string;
  /*
   * Why it does nothing now, said to whoever set it: one sentence, which
   * may say what to set instead.
   */
  why: string;
  /*
   * The last release that shipped it, in config.example.env or the chart:
   * 18.7.0, the Node.js server's last, for a setting only Node.js read.
   */
  lastShippedIn: string;
  /*
   * The Helm chart's values that set it, which the chart no longer has: an
   * install whose values still set one is told.
   */
  helm?: ReadonlyArray<string> | undefined;
  /*
   * Every value a release shipped for it, in config.example.env or the
   * chart: a line of config.env still at one was set by nobody, so npm
   * start and the doctors say nothing of it (npm run update names it once),
   * and name a line set to anything else.
   */
  shipped?: ReadonlyArray<string> | undefined;
}

/*
 * A family of names read by their beginning, whose members are not listed
 * one by one: OpenTelemetry's OTEL_..., the AWS SDK's AWS_....
 */
export interface SettingPrefixDefinition {
  prefix: string;
  owner: SettingOwner;
  readBy: ReadonlyArray<SettingReader>;
  description: string;
}

/*
 * A name that may hold a secret: a password, a key, a token, TLS material,
 * an OTLP auth header or a webhook's address. Such a setting is shown and
 * sent only when the list says, by isSecret: false, that its value is no
 * secret: ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW counts
 * requests per feed token, and PROVISION_SSL is true or false. The support
 * bundle reads it the same way (getRedactedConfig), so a setting added to
 * the list without a word about it is kept out.
 */
export const SECRET_LOOKING_NAME: RegExp =
  /PASSWORD|SECRET|TOKEN|PRIVATE|CREDENTIAL|APIKEY|_KEY|HEADERS|CERT|_CA$|_SSL|AUTH|WEBHOOK|_DSN/i;

export const isSecretSetting: (definition: SettingDefinition) => boolean = (
  definition: SettingDefinition,
): boolean => {
  return (
    definition.type === SettingType.Secret ||
    definition.isSecret === true ||
    (SECRET_LOOKING_NAME.test(definition.name) && definition.isSecret !== false)
  );
};

export const getSettingRestart: (
  definition: SettingDefinition,
) => SettingRestart = (definition: SettingDefinition): SettingRestart => {
  return definition.startingValueOf
    ? SettingRestart.Live
    : definition.restart || SettingRestart.Process;
};

export const getSettingOwner: (
  definition: SettingDefinition,
) => SettingOwner = (definition: SettingDefinition): SettingOwner => {
  return definition.owner || SettingOwner.OneUptime;
};

export const getSettingReaders: (
  definition: SettingDefinition,
) => ReadonlyArray<SettingReader> = (
  definition: SettingDefinition,
): ReadonlyArray<SettingReader> => {
  return definition.readBy && definition.readBy.length > 0
    ? definition.readBy
    : [SettingReader.App];
};

// The Helm values that set it, [] for none of its own.
export const getSettingHelmValues: (
  definition: SettingDefinition,
) => ReadonlyArray<string> = (
  definition: SettingDefinition,
): ReadonlyArray<string> => {
  if (typeof definition.helm === "string") {
    return [definition.helm];
  }

  return Array.isArray(definition.helm) ? definition.helm : [];
};
