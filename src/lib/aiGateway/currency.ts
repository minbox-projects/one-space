import type { Currency, CurrencyAmounts } from "./types";

export const DEFAULT_CURRENCY: Currency = "USD";
export const CURRENCIES: readonly Currency[] = ["USD", "CNY"];

export function normalizeCurrency(value: unknown): Currency {
  return value === "CNY" ? "CNY" : "USD";
}

export function currencySymbol(currency: Currency): string {
  return currency === "CNY" ? "¥" : "$";
}

export function currencyCode(currency: Currency): string {
  return currency;
}

export function currencyAmounts(
  partial?: Partial<CurrencyAmounts> | null,
): CurrencyAmounts {
  return { USD: partial?.USD ?? 0, CNY: partial?.CNY ?? 0 };
}
