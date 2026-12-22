export interface UserProfileCsvRow {
  rowNumber: number;
  email: string;
  name?: string | undefined;
  phone?: string | undefined;
  timezone?: string | undefined;
  language?: string | undefined;
}

export interface UserProfileCsvRowError {
  rowNumber: number;
  email: string;
  message: string;
}

export interface UserProfileCsvParseResult {
  fatalError?: string | undefined;
  rows: Array<UserProfileCsvRow>;
  errors: Array<UserProfileCsvRowError>;
}

const MAX_BULK_USER_PROFILE_ROWS: number = 500;

/*
 * Parses RFC-4180-style CSV text into fields per line, handling quoted values
 * and escaped double-quotes (""). Used by both the Admin Dashboard CSV import
 * preview and the server bulk import endpoint so client validation matches
 * what the server receives.
 */
function parseCsvLines(csvText: string): Array<Array<string>> {
  const rows: Array<Array<string>> = [];
  let currentRow: Array<string> = [];
  let currentField: string = "";
  let inQuotes: boolean = false;

  const text: string = csvText.replace(/^\uFEFF/, "");

  for (let i: number = 0; i < text.length; i++) {
    const ch: string = text[i]!;

    if (inQuotes) {
      if (ch === '"') {
        if (text[i + 1] === '"') {
          currentField += '"';
          i++;
        } else {
          inQuotes = false;
        }
      } else {
        currentField += ch;
      }
      continue;
    }

    if (ch === '"') {
      inQuotes = true;
    } else if (ch === ",") {
      currentRow.push(currentField.trim());
      currentField = "";
    } else if (ch === "\r" || ch === "\n") {
      if (ch === "\r" && text[i + 1] === "\n") {
        i++;
      }
      currentRow.push(currentField.trim());
      currentField = "";

      if (
        currentRow.some((cell: string): boolean => {
          return cell.length > 0;
        })
      ) {
        rows.push(currentRow);
      }

      currentRow = [];
    } else {
      currentField += ch;
    }
  }

  currentRow.push(currentField.trim());

  if (
    currentRow.some((cell: string): boolean => {
      return cell.length > 0;
    })
  ) {
    rows.push(currentRow);
  }

  return rows;
}

function normalizeHeader(header: string): string {
  return header
    .trim()
    .toLowerCase()
    .replace(/[\s_-]+/g, "");
}

export function parseUserProfileImportCsv(
  csvText: string,
): UserProfileCsvParseResult {
  const rawRows: Array<Array<string>> = parseCsvLines(csvText);

  if (rawRows.length === 0) {
    return {
      fatalError:
        "CSV is empty. Add a header row with at least an email column.",
      rows: [],
      errors: [],
    };
  }

  const headerRow: Array<string> = rawRows[0]!.map(normalizeHeader);

  const emailIdx: number = headerRow.findIndex((h: string): boolean => {
    return h === "email" || h === "emailaddress";
  });

  if (emailIdx === -1) {
    return {
      fatalError:
        'Missing required "email" column in header row. Expected columns: email, name, phone, timezone, language.',
      rows: [],
      errors: [],
    };
  }

  const nameIdx: number = headerRow.findIndex((h: string): boolean => {
    return h === "name" || h === "fullname";
  });
  const firstNameIdx: number = headerRow.findIndex((h: string): boolean => {
    return h === "firstname" || h === "givenname";
  });
  const lastNameIdx: number = headerRow.findIndex((h: string): boolean => {
    return h === "lastname" || h === "familyname" || h === "surname";
  });
  const phoneIdx: number = headerRow.findIndex((h: string): boolean => {
    return (
      h === "phone" ||
      h === "phonenumber" ||
      h === "companyphonenumber" ||
      h === "workphone" ||
      h === "mobile" ||
      h === "mobilephone"
    );
  });
  const timezoneIdx: number = headerRow.findIndex((h: string): boolean => {
    return h === "timezone" || h === "tz";
  });
  const languageIdx: number = headerRow.findIndex((h: string): boolean => {
    return h === "language" || h === "locale";
  });

  if (rawRows.length - 1 > MAX_BULK_USER_PROFILE_ROWS) {
    return {
      fatalError: `CSV has ${rawRows.length - 1} rows. Upload at most ${MAX_BULK_USER_PROFILE_ROWS} rows at a time.`,
      rows: [],
      errors: [],
    };
  }

  const rows: Array<UserProfileCsvRow> = [];
  const errors: Array<UserProfileCsvRowError> = [];

  for (let i: number = 1; i < rawRows.length; i++) {
    const cells: Array<string> = rawRows[i]!;
    const rowNumber: number = i + 1;
    const email: string = (cells[emailIdx] || "").trim();

    if (!email) {
      errors.push({
        rowNumber: rowNumber,
        email: "",
        message: "Missing email address.",
      });
      continue;
    }

    let name: string | undefined =
      nameIdx >= 0 ? (cells[nameIdx] || "").trim() || undefined : undefined;

    if (!name && (firstNameIdx >= 0 || lastNameIdx >= 0)) {
      const first: string =
        firstNameIdx >= 0 ? (cells[firstNameIdx] || "").trim() : "";
      const last: string =
        lastNameIdx >= 0 ? (cells[lastNameIdx] || "").trim() : "";
      const combined: string = [first, last].filter(Boolean).join(" ").trim();
      if (combined) {
        name = combined;
      }
    }

    const phone: string | undefined =
      phoneIdx >= 0 ? (cells[phoneIdx] || "").trim() || undefined : undefined;
    const timezone: string | undefined =
      timezoneIdx >= 0
        ? (cells[timezoneIdx] || "").trim() || undefined
        : undefined;
    const language: string | undefined =
      languageIdx >= 0
        ? (cells[languageIdx] || "").trim() || undefined
        : undefined;

    rows.push({
      rowNumber: rowNumber,
      email: email,
      name: name,
      phone: phone,
      timezone: timezone,
      language: language,
    });
  }

  return { rows: rows, errors: errors };
}
