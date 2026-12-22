/*
 * A service name the setup guide's snippets can carry: letters, marks and
 * digits of any script, spaces, and . _ : / @ + , ( ) & -, as names like
 * "User Authentication API" or "team/orders.v2" have. Every quote in the
 * snippets takes such a name as it is. Anything else - a quote, a backslash,
 * a $ - keeps the examples, for the reader to replace.
 */
const SERVICE_NAME_IN_SNIPPETS: RegExp = /^[\p{L}\p{M}\p{N} ._:/@+,()&-]+$/u;

/*
 * Where a shell reads the name bare (-Dotel.service.name=my-service,
 * export PYROSCOPE_APPLICATION_NAME=my-service), one with anything else in
 * it - a space, a bracket, a non-ASCII letter - goes in double quotes.
 */
const BARE_SHELL_WORD: RegExp = /^[A-Za-z0-9._:/@+,-]+$/;

export const DEFAULT_EXAMPLE_SERVICE_NAME: string = "my-service";

// The names the snippets give the service until it is known.
const EXAMPLE_SERVICE_NAMES: Array<string> = [
  DEFAULT_EXAMPLE_SERVICE_NAME,
  "my-react-app",
  "my-angular-app",
];

const EXAMPLE_SERVICE_NAME: RegExp = new RegExp(
  EXAMPLE_SERVICE_NAMES.join("|"),
  "g",
);

// Whether withServiceName writes this name into the snippets.
export function canCarryServiceName(serviceName: string | undefined): boolean {
  return SERVICE_NAME_IN_SNIPPETS.test((serviceName || "").trim());
}

/**
 * A snippet with the service's own name in place of the examples', when
 * the guide knows it and the snippets can carry it: as it is inside the
 * snippets' quotes, and in quotes where a shell reads it bare. In one pass,
 * so a name with an example in it ("my-react-app-web") is not replaced again.
 */
export function withServiceName(
  code: string,
  serviceName: string | undefined,
): string {
  const name: string = (serviceName || "").trim();

  if (!canCarryServiceName(name)) {
    return code;
  }

  return code.replace(
    EXAMPLE_SERVICE_NAME,
    (_example: string, offset: number): string => {
      const before: string = code.charAt(offset - 1);
      const isQuoted: boolean = before === '"' || before === "'";

      return isQuoted || BARE_SHELL_WORD.test(name) ? name : `"${name}"`;
    },
  );
}
