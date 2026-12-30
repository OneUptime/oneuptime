import { formatReaderFigure } from "Common/Types/DateLanguage";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";

/*
 * A container's readings, written alike by Docker and Podman on the host's
 * Overview, on its Containers list and on a container's own page, in the
 * reader's digits, decimal sign and percent sign: "3.1%" and "24.0 MB" in
 * English, "3,1 %" and "24,0 MB" in German, "۳٫۱٪" and "۲۴٫۰ MB" in
 * Persian. Five files each wrote their own with toFixed, so every language
 * read an English decimal point (#22160).
 */

const BYTE_UNITS: ReadonlyArray<string> = ["B", "KB", "MB", "GB", "TB"];

export function formatContainerPercent(value: number | null): string {
  if (value === null || !Number.isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }

  return formatReaderFigure(value, { decimals: 1, isPercent: true });
}

// Whole bytes and three digits have no decimals: "512 B", "24.0 MB", "512 MB".
export function formatContainerBytes(bytes: number | null): string {
  if (bytes === null) {
    return EMPTY_VALUE_MARK;
  }

  let value: number = Number.isFinite(bytes) ? Math.max(0, bytes) : 0;
  let unit: number = 0;

  while (value >= 1024 && unit < BYTE_UNITS.length - 1) {
    value /= 1024;
    unit++;
  }

  return `${formatReaderFigure(value, {
    decimals: value >= 100 || unit === 0 ? 0 : 1,
  })}\u00A0${BYTE_UNITS[unit]}`;
}

// Processes or restarts: a whole number, with no thousands sign in English.
export function formatContainerCount(value: number | null): string {
  if (value === null || !Number.isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }

  return formatReaderFigure(Math.round(value), { decimals: 0 });
}
