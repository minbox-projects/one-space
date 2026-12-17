import { useTranslation } from "react-i18next";
import { formatGatewayTokens, formatUsageRowAmount, type UsageMetrics } from "@/lib/aiGateway";
import {
  formatCacheCoverage,
  formatCacheHitRate,
  formatCount,
} from "./usageStatsFormat";

export function UsageAnalysisRow({
  label,
  metrics,
  indent = false,
  sharePercent,
  badge,
  testId,
  cacheHitTestId,
}: {
  label: string;
  metrics: UsageMetrics;
  indent?: boolean;
  sharePercent?: number;
  badge?: React.ReactNode;
  testId?: string;
  cacheHitTestId?: string;
}) {
  const { t } = useTranslation();
  const cacheHitText = formatCacheHitRate(metrics.cache_hit_rate_percent);
  const coverageText = formatCacheCoverage(
    metrics.cache_rate_eligible_count,
    metrics.successful_request_count,
  );

  return (
    <tr
      className="border-t"
      data-testid={testId ?? (indent ? "ai-gateway-usage-provider-row" : "ai-gateway-usage-model-row")}
    >
      <td className={`px-3 py-2 ${indent ? "pl-8 text-muted-foreground" : "font-medium"}`}>
        <div className="flex items-center justify-between gap-3">
          <div className="flex items-center gap-1.5 min-w-0">
            <span className="truncate">{label}</span>
            {badge}
          </div>
          {sharePercent !== undefined && (
            <div
              className="flex items-center shrink-0"
              title={`${t("aiGatewayUsageShare", "Share")}: ${Math.round(sharePercent)}%`}
              aria-label={`${Math.round(sharePercent)}%`}
              data-testid="ai-gateway-usage-share-bar"
            >
              <div className="h-1.5 w-14 rounded-full bg-muted/80 overflow-hidden">
                <div
                  className={`h-full rounded-full transition-all ${
                    indent ? "bg-primary/50" : "bg-primary"
                  }`}
                  style={{ width: `${Math.min(100, Math.max(0, sharePercent))}%` }}
                />
              </div>
            </div>
          )}
        </div>
      </td>
      <td className="px-3 py-2 text-right">{formatCount(metrics.request_count)}</td>
      <td className="px-3 py-2 text-right" title={formatCount(metrics.total_tokens)}>
        {formatGatewayTokens(metrics.total_tokens)}
      </td>
      <td className="px-3 py-2 text-right" title={formatCount(metrics.input_tokens)}>
        {formatGatewayTokens(metrics.input_tokens)}
      </td>
      <td className="px-3 py-2 text-right" title={formatCount(metrics.cache_read_tokens)}>
        {formatGatewayTokens(metrics.cache_read_tokens)}
      </td>
      <td className="px-3 py-2 text-right" title={formatCount(metrics.output_tokens)}>
        {formatGatewayTokens(metrics.output_tokens)}
      </td>
      <td
        className="px-3 py-2 text-right"
        title={
          metrics.cache_eligible_tokens > 0
            ? `${formatGatewayTokens(metrics.cache_hit_tokens)} / ${formatGatewayTokens(metrics.cache_eligible_tokens)}`
            : undefined
        }
        data-testid={
          cacheHitTestId ??
          (indent
            ? "ai-gateway-usage-provider-cache-hit"
            : "ai-gateway-usage-model-cache-hit")
        }
      >
        <span className="font-medium">{cacheHitText}</span>
        <span className="ml-1 text-[10px] text-muted-foreground">{coverageText}</span>
      </td>
      <td className="px-3 py-2 text-right">{formatUsageRowAmount(metrics)}</td>
    </tr>
  );
}
