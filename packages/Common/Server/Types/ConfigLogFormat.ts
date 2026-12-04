/*
 * What a log line looks like on stdout (#12829), as LOG_FORMAT says. TEXT,
 * the default, is for a person reading `docker compose logs` or `kubectl
 * logs`: the time, the level and, inside a request, the request's
 * reference, then the message as it always read. JSON is for a log
 * collector: one object a line, with the record's attributes and an Error's
 * stack trace as fields, so a stack is never split into a record a frame.
 */
enum ConfigLogFormat {
  TEXT = "text",
  JSON = "json",
}

/*
 * Every format LOG_FORMAT may name, the default first: the order
 * config.example.env and the Helm chart's values.yaml list them in.
 */
export const CONFIG_LOG_FORMATS: ReadonlyArray<ConfigLogFormat> = [
  ConfigLogFormat.TEXT,
  ConfigLogFormat.JSON,
];

/*
 * A LOG_FORMAT as people write it: in any case, with any space around it.
 * Null for anything else, an empty value included; the caller logs as text
 * then.
 */
export const parseConfigLogFormat: (
  value: string | null | undefined,
) => ConfigLogFormat | null = (
  value: string | null | undefined,
): ConfigLogFormat | null => {
  if (typeof value !== "string") {
    return null;
  }

  const normalized: string = value.trim().toLowerCase();

  return (
    CONFIG_LOG_FORMATS.find((format: ConfigLogFormat): boolean => {
      return format === normalized;
    }) || null
  );
};

export default ConfigLogFormat;
