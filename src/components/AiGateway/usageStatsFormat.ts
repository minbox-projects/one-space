import i18n from "@/i18n";

const countFormatters = new Map<string, Intl.NumberFormat>();

export function formatCount(value: number): string {
  const locale = i18n.resolvedLanguage ?? i18n.language ?? "en";
  let formatter = countFormatters.get(locale);
  if (!formatter) {
    formatter = new Intl.NumberFormat(locale);
    countFormatters.set(locale, formatter);
  }
  return formatter.format(value);
}

/** Render the backend-owned rate as-is; a missing (null) rate shows an em dash. */
export function formatCacheHitRate(rate: number | null): string {
  if (rate === null) return "—";
  return `${Math.round(rate)}%`;
}

/** Coverage is eligible requests / successful requests. */
export function formatCacheCoverage(eligible: number, successful: number): string {
  return `${formatCount(eligible)} / ${formatCount(successful)}`;
}
