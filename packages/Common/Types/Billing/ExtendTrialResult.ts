import { JSONArray, JSONObject, JSONValue } from "../JSON";

/*
 * What the extend-trial route answers when OneUptime staff extend a project's
 * trial (#11861): if staff opted in to voiding open invoices alongside the
 * extension, which open invoices were voided and which (if any) could not be
 * voided so the page can report the exact outcome.
 */

export interface ExtendTrialFailedInvoice {
  invoiceId: string;
  invoiceNumber?: string | undefined;
  error: string;
}

export interface ExtendTrialResult {
  voidedInvoiceIds: Array<string>;
  failedToVoidInvoices: Array<ExtendTrialFailedInvoice>;
  voidOpenInvoicesError?: string | undefined;
}

export function emptyExtendTrialResult(): ExtendTrialResult {
  return {
    voidedInvoiceIds: [],
    failedToVoidInvoices: [],
  };
}

export function toExtendTrialResultJSON(result: ExtendTrialResult): JSONObject {
  const json: JSONObject = {
    voidedInvoiceIds: result.voidedInvoiceIds,
    failedToVoidInvoices: result.failedToVoidInvoices.map(
      (failure: ExtendTrialFailedInvoice): JSONObject => {
        const entry: JSONObject = {
          invoiceId: failure.invoiceId,
          error: failure.error,
        };

        if (failure.invoiceNumber) {
          entry["invoiceNumber"] = failure.invoiceNumber;
        }

        return entry;
      },
    ),
  };

  if (result.voidOpenInvoicesError) {
    json["voidOpenInvoicesError"] = result.voidOpenInvoicesError;
  }

  return json;
}

const readNonEmptyString: (
  value: JSONValue | undefined,
) => string | undefined = (
  value: JSONValue | undefined,
): string | undefined => {
  return typeof value === "string" && value.trim() ? value : undefined;
};

export function readExtendTrialResult(
  json: JSONValue | undefined,
): ExtendTrialResult {
  if (!json || typeof json !== "object" || Array.isArray(json)) {
    return emptyExtendTrialResult();
  }

  const record: JSONObject = json as JSONObject;
  const rawVoided: JSONValue | undefined = record["voidedInvoiceIds"];
  const rawFailed: JSONValue | undefined = record["failedToVoidInvoices"];

  const voidedInvoiceIds: Array<string> = Array.isArray(rawVoided)
    ? ((rawVoided as JSONArray)
        .map(readNonEmptyString)
        .filter((id: string | undefined): boolean => {
          return Boolean(id);
        }) as Array<string>)
    : [];

  const failedToVoidInvoices: Array<ExtendTrialFailedInvoice> = Array.isArray(
    rawFailed,
  )
    ? ((rawFailed as JSONArray)
        .map((entry: JSONValue): ExtendTrialFailedInvoice | null => {
          if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
            return null;
          }

          const obj: JSONObject = entry as JSONObject;
          const invoiceId: string | undefined = readNonEmptyString(
            obj["invoiceId"],
          );

          if (!invoiceId) {
            return null;
          }

          return {
            invoiceId: invoiceId,
            invoiceNumber: readNonEmptyString(obj["invoiceNumber"]),
            error: readNonEmptyString(obj["error"]) || "",
          };
        })
        .filter((item: ExtendTrialFailedInvoice | null): boolean => {
          return item !== null;
        }) as Array<ExtendTrialFailedInvoice>)
    : [];

  const voidOpenInvoicesError: string | undefined = readNonEmptyString(
    record["voidOpenInvoicesError"],
  );

  return {
    voidedInvoiceIds,
    failedToVoidInvoices,
    ...(voidOpenInvoicesError ? { voidOpenInvoicesError } : {}),
  };
}
