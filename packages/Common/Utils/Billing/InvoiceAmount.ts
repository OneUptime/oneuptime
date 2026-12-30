import {
  getDateDisplayLanguage,
  getNumberLocale,
} from "../../Types/DateLanguage";

/*
 * An invoice's amount as Project Settings > Billing and Invoices > Invoices
 * lists it, and as the Admin Dashboard lists the same invoices for staff, so
 * both read one amount alike: the payment provider's minor units (cents) as the currency's own
 * amount, always with two decimals, then the currency - "22.00 USD", "1,250.50
 * USD", "0.00 USD". Money reads the way the dashboard's other amounts do
 * (Detail's USD cents: two decimals, grouped thousands), never "1250.5 USD",
 * and in the page's language: "1.250,50 USD" in German (#22160). An invoice
 * without a currency is in dollars, as its email assumes.
 *
 * The API answers the amount as a JSON number since #4719 (a decimal column
 * Postgres hands back as text). Text that spells a number still reads as
 * that number; anything else reads as nothing rather than "NaN USD".
 */
export function formatInvoiceAmount(data: {
  amount: number | string | null | undefined;
  currencyCode: string | null | undefined;
}): string {
  if (data.amount === null || data.amount === undefined) {
    return "";
  }

  if (typeof data.amount === "string" && data.amount.trim() === "") {
    return "";
  }

  const minorUnits: number = Number(data.amount);

  if (!Number.isFinite(minorUnits)) {
    return "";
  }

  const amount: string = (minorUnits / 100).toLocaleString(
    getNumberLocale(getDateDisplayLanguage()),
    { minimumFractionDigits: 2, maximumFractionDigits: 2 },
  );

  const currency: string =
    data.currencyCode?.toString().trim().toUpperCase() || "USD";

  return `${amount} ${currency}`;
}

/*
 * Totals a list of invoices' amounts, grouped by currency in the order each
 * currency appears: "32.00 USD" when every invoice shares a currency, or
 * "22.00 USD + 10.00 EUR" if a customer was ever invoiced in more than one.
 */
export function formatInvoiceAmountsTotal(
  invoices: ReadonlyArray<{
    amount: number | string | null | undefined;
    currencyCode: string | null | undefined;
  }>,
): string {
  const totalsByCurrency: Map<string, number> = new Map<string, number>();

  for (const invoice of invoices) {
    if (invoice.amount === null || invoice.amount === undefined) {
      continue;
    }

    if (typeof invoice.amount === "string" && invoice.amount.trim() === "") {
      continue;
    }

    const minorUnits: number = Number(invoice.amount);

    if (!Number.isFinite(minorUnits)) {
      continue;
    }

    const currency: string =
      invoice.currencyCode?.toString().trim().toUpperCase() || "USD";

    totalsByCurrency.set(
      currency,
      (totalsByCurrency.get(currency) || 0) + minorUnits,
    );
  }

  return Array.from(totalsByCurrency.entries())
    .map(([currencyCode, total]: [string, number]): string => {
      return formatInvoiceAmount({
        amount: total,
        currencyCode: currencyCode,
      });
    })
    .filter((formatted: string): boolean => {
      return Boolean(formatted);
    })
    .join(" + ");
}
