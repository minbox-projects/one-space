import {
  Fragment,
  memo,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import {
  Activity,
  ArrowDownLeft,
  ArrowUpRight,
  BarChart3,
  ChevronDown,
  ChevronUp,
  Cpu,
  Database,
  DollarSign,
  Gauge,
  HardDriveUpload,
  RefreshCw,
  Sparkles,
} from "lucide-react";
import {
  aiGatewayGetConfig,
  aiGatewayUsageStats,
  formatCurrencyAmounts,
  formatGatewayTokens,
  formatUsageRowAmount,
  USAGE_RANGE_KEYS,
  type GatewayUpstreamProvider,
  type UnpricedUsageItem,
  type UsageBucket,
  type UsageMetrics,
  type UsageProviderModelBreakdown,
  type UsageRangeKey,
  type UsageStats,
} from "@/lib/aiGateway";
import { errorToMessage } from "@/lib/messages";
import { SelectDropdown } from "./SelectDropdown";
import { RANGE_LABEL_FALLBACKS, RANGE_LABEL_KEYS } from "./gatewayShared";
import { UsageAnalysisRow } from "./UsageAnalysisRow";
import {
  formatCacheCoverage,
  formatCacheHitRate,
  formatCount,
} from "./usageStatsFormat";

type TrendMetric = "tokens" | "requests" | "cost";

function selectBuckets(stats: UsageStats) {
  if (stats.granularity === "hour") {
    return stats.buckets.filter((bucket) => bucket.request_count > 0).slice(0, 24);
  }
  return stats.buckets;
}

function formatBucketLabel(label: string): string {
  if (label.includes("-")) {
    const parts = label.split("-");
    if (parts.length === 3) return `${parts[1]}-${parts[2]}`;
  }
  return label;
}

function formatBucketTooltip(
  bucket: UsageBucket,
  t: ReturnType<typeof useTranslation>["t"],
): string {
  return [
    bucket.label,
    `${t("aiGatewayUsageTokens", "Tokens")}: ${formatGatewayTokens(bucket.total_tokens)} (${formatCount(bucket.total_tokens)})`,
    `${t("aiGatewayUsageRequests", "Requests")}: ${formatCount(bucket.request_count)}`,
    `${t("aiGatewayUsageCost", "Cost")}: ${formatUsageRowAmount(bucket)}`,
    `${t("aiGatewayUsageInput", "Input")}: ${formatGatewayTokens(bucket.input_tokens)}`,
    `${t("aiGatewayUsageCacheRead", "Cache read")}: ${formatGatewayTokens(bucket.cache_read_tokens)}`,
    `${t("aiGatewayUsageCacheWrite", "Cache write")}: ${formatGatewayTokens(bucket.cache_write_tokens)}`,
    `${t("aiGatewayUsageOutput", "Output")}: ${formatGatewayTokens(bucket.output_tokens)}`,
  ].join("\n");
}

function UsageStatsPanelComponent({
  isActive = true,
  providers: initialProviders,
}: {
  isActive?: boolean;
  providers?: GatewayUpstreamProvider[];
}) {
  const { t } = useTranslation();
  const [range, setRange] = useState<UsageRangeKey>("today");
  const [trendMetric, setTrendMetric] = useState<TrendMetric>("tokens");
  const [analysisDimension, setAnalysisDimension] = useState<"model" | "provider">("model");
  const [showDeletedProviders, setShowDeletedProviders] = useState(false);
  const [activeProviders, setActiveProviders] = useState<GatewayUpstreamProvider[]>(
    initialProviders ?? [],
  );
  const [showBucketTable, setShowBucketTable] = useState(true);
  const [stats, setStats] = useState<UsageStats | null>(null);
  const [loading, setLoading] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState("");
  const requestSeqRef = useRef(0);

  useEffect(() => {
    if (initialProviders !== undefined) {
      setActiveProviders(initialProviders);
    } else {
      void aiGatewayGetConfig()
        .then((cfg) => {
          if (cfg?.providers) setActiveProviders(cfg.providers);
        })
        .catch(() => {});
    }
  }, [initialProviders]);

  const load = useCallback(
    async (options?: { refresh?: boolean }) => {
      const seq = requestSeqRef.current + 1;
      requestSeqRef.current = seq;
      setError("");
      if (options?.refresh) setRefreshing(true);
      else setLoading(true);
      try {
        const next = await aiGatewayUsageStats(range, {
          fresh: Boolean(options?.refresh),
        });
        if (requestSeqRef.current !== seq) return;
        setStats(next);
      } catch (err) {
        if (requestSeqRef.current !== seq) return;
        setError(errorToMessage(err));
      } finally {
        if (requestSeqRef.current === seq) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [range],
  );

  useEffect(() => {
    if (!isActive) return;
    void load();
    // Deactivation supersedes the in-flight range read so a hidden panel can
    // never commit its snapshot after the user moved on.
    return () => {
      requestSeqRef.current += 1;
    };
  }, [isActive, load]);

  const buckets = useMemo(() => (stats ? selectBuckets(stats) : []), [stats]);

  const peakBucket = useMemo(() => {
    if (buckets.length === 0 || trendMetric === "cost") return null;
    return buckets.reduce((prev, curr) => {
      if (trendMetric === "tokens") {
        return curr.total_tokens > prev.total_tokens ? curr : prev;
      }
      return curr.request_count > prev.request_count ? curr : prev;
    }, buckets[0]);
  }, [buckets, trendMetric]);

  const peakValue = useMemo(() => {
    if (!peakBucket) return 0;
    if (trendMetric === "requests") return peakBucket.request_count;
    return peakBucket.total_tokens;
  }, [peakBucket, trendMetric]);

  const maxMetricVal = useMemo(() => {
    if (buckets.length === 0) return 1;
    if (trendMetric === "tokens") {
      return Math.max(1, ...buckets.map((b) => b.total_tokens));
    }
    if (trendMetric === "requests") {
      return Math.max(1, ...buckets.map((b) => b.request_count));
    }
    return 1;
  }, [buckets, trendMetric]);

  // Cost peaks are tracked per currency so USD and CNY values are never
  // compared with or summed against each other.
  const costPeaks = useMemo(() => {
    if (trendMetric !== "cost" || buckets.length === 0) return [];
    const peaks: Array<{
      currency: "USD" | "CNY";
      bucket: UsageBucket;
      value: number;
    }> = [];
    for (const currency of ["USD", "CNY"] as const) {
      let best: UsageBucket | null = null;
      let bestValue = 0;
      for (const bucket of buckets) {
        const value = bucket.amounts[currency];
        if (value > bestValue) {
          best = bucket;
          bestValue = value;
        }
      }
      if (best && bestValue > 0) {
        peaks.push({ currency, bucket: best, value: bestValue });
      }
    }
    return peaks;
  }, [buckets, trendMetric]);

  const costMax = useMemo(
    () => ({
      USD: Math.max(0.0001, ...buckets.map((b) => b.amounts.USD)),
      CNY: Math.max(0.0001, ...buckets.map((b) => b.amounts.CNY)),
    }),
    [buckets],
  );

  const costPeakDetail = useMemo(
    () =>
      costPeaks
        .map(
          (peak) =>
            `${peak.currency} ${peak.bucket.label} ${formatCurrencyAmounts({
              USD: peak.currency === "USD" ? peak.value : 0,
              CNY: peak.currency === "CNY" ? peak.value : 0,
            })}`,
        )
        .join(" · "),
    [costPeaks],
  );

  const unpricedItems = useMemo(() => {
    if (!stats || stats.unpriced_count <= 0) return [];
    if (stats.unpriced_items && stats.unpriced_items.length > 0) {
      return stats.unpriced_items;
    }
    const items: UnpricedUsageItem[] = [];
    for (const model of stats.models) {
      let foundInProviders = false;
      for (const provider of model.providers) {
        if (provider.unpriced_count > 0) {
          foundInProviders = true;
          items.push({
            provider_id: provider.provider_id,
            provider_name: provider.provider_name || provider.provider_id,
            local_model: model.local_model,
            upstream_model: model.local_model,
            count: provider.unpriced_count,
          });
        }
      }
      if (!foundInProviders && model.unpriced_count > 0) {
        if (model.providers.length > 0) {
          for (const provider of model.providers) {
            items.push({
              provider_id: provider.provider_id,
              provider_name: provider.provider_name || provider.provider_id,
              local_model: model.local_model,
              upstream_model: model.local_model,
              count: model.unpriced_count,
            });
          }
        } else {
          items.push({
            provider_id: "",
            provider_name: "",
            local_model: model.local_model,
            upstream_model: model.local_model,
            count: model.unpriced_count,
          });
        }
      }
    }
    return items;
  }, [stats]);

  const configuredProviderIds = useMemo(() => {
    return new Set(
      activeProviders
        .map((p) => p.id)
        .filter((id) => Boolean(id && id.trim())),
    );
  }, [activeProviders]);

  const allProviders = useMemo(() => {
    if (!stats) return [];

    if (stats.providers && stats.providers.length > 0) {
      return stats.providers.map((p) => ({
        ...p,
        isDeleted: !configuredProviderIds.has(p.provider_id),
      }));
    }

    const providerMap = new Map<
      string,
      {
        provider_id: string;
        provider_name: string;
        metrics: UsageMetrics;
        models: UsageProviderModelBreakdown[];
      }
    >();

    for (const model of stats.models) {
      for (const p of model.providers) {
        if (!p.provider_id || !p.provider_id.trim()) continue;
        const existing = providerMap.get(p.provider_id);
        if (!existing) {
          providerMap.set(p.provider_id, {
            provider_id: p.provider_id,
            provider_name: p.provider_name || p.provider_id,
            metrics: { ...p, amounts: { USD: p.amounts.USD, CNY: p.amounts.CNY } },
            models: [{ local_model: model.local_model, ...p }],
          });
        } else {
          existing.metrics.request_count += p.request_count;
          existing.metrics.input_tokens += p.input_tokens;
          existing.metrics.cache_read_tokens += p.cache_read_tokens;
          existing.metrics.cache_write_tokens += p.cache_write_tokens;
          existing.metrics.output_tokens += p.output_tokens;
          existing.metrics.total_tokens += p.total_tokens;
          existing.metrics.amounts.USD += p.amounts.USD;
          existing.metrics.amounts.CNY += p.amounts.CNY;
          existing.metrics.unpriced_count += p.unpriced_count;
          existing.metrics.cache_hit_tokens += p.cache_hit_tokens;
          existing.metrics.cache_eligible_tokens += p.cache_eligible_tokens;
          existing.metrics.cache_rate_eligible_count += p.cache_rate_eligible_count;
          existing.metrics.successful_request_count += p.successful_request_count;
          if (existing.metrics.cache_eligible_tokens > 0) {
            existing.metrics.cache_hit_rate_percent =
              (existing.metrics.cache_hit_tokens * 100) /
              existing.metrics.cache_eligible_tokens;
          } else {
            existing.metrics.cache_hit_rate_percent = null;
          }
          existing.models.push({
            local_model: model.local_model,
            ...p,
          });
        }
      }
    }

    return Array.from(providerMap.values())
      .map((item) => ({
        ...item.metrics,
        provider_id: item.provider_id,
        provider_name: item.provider_name,
        models: item.models.sort(
          (a, b) => b.total_tokens - a.total_tokens,
        ),
        isDeleted: !configuredProviderIds.has(item.provider_id),
      }))
      .sort((a, b) => b.total_tokens - a.total_tokens);
  }, [stats, configuredProviderIds]);

  const filteredProviders = useMemo(() => {
    if (showDeletedProviders) {
      return allProviders;
    }
    return allProviders.filter((p) => !p.isDeleted);
  }, [allProviders, showDeletedProviders]);

  return (
    <div className="rounded-2xl border bg-card p-5" data-testid="ai-gateway-usage-stats">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        <div className="space-y-0.5">
          <h2 className="text-base font-semibold text-foreground">
            {t("aiGatewayUsageTab", "Usage")}
          </h2>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <SelectDropdown
            value={range}
            options={USAGE_RANGE_KEYS.map((key) => ({
              value: key,
              label: t(RANGE_LABEL_KEYS[key], RANGE_LABEL_FALLBACKS[key]),
            }))}
            onChange={(nextRange) => setRange(nextRange)}
            testId="ai-gateway-usage-range"
            ariaLabel={t("aiGatewayRangeToday", "Time range")}
          />
          <button
            type="button"
            onClick={() => void load({ refresh: true })}
            disabled={refreshing}
            aria-label={t("aiGatewayRefresh", "Refresh")}
            title={t("aiGatewayRefresh", "Refresh")}
            className="inline-flex h-8 w-8 items-center justify-center rounded-lg border bg-background transition hover:bg-muted disabled:opacity-50"
          >
            <RefreshCw className={`h-4 w-4 ${refreshing ? "animate-spin" : ""}`} />
          </button>
        </div>
      </div>

      {refreshing ? (
        <div role="status" className="mt-3 text-xs text-muted-foreground">
          {t("aiGatewayRefreshing", "Refreshing...")}
        </div>
      ) : null}

      {error ? (
        <div
          role="alert"
          className="mt-3 rounded-lg border border-destructive/20 bg-destructive/10 px-3 py-2 text-xs text-destructive"
        >
          {error}
        </div>
      ) : null}

      {!stats ? (
        loading ? (
          <p className="mt-4 rounded-xl border border-dashed bg-muted/20 px-4 py-5 text-sm text-muted-foreground">
            {t("loading", "Loading...")}
          </p>
        ) : null
      ) : stats.request_count === 0 ? (
        <p className="mt-4 rounded-xl border border-dashed bg-muted/20 px-4 py-5 text-sm text-muted-foreground">
          {t("aiGatewayUsageEmpty", "No usage records in this range.")}
        </p>
      ) : (
        <div className="mt-4 space-y-5">
          {/* 指标概览卡片区域（3个核心 + 4个细分 + 命中率） */}
          <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-4">
            <div
              className="group flex flex-col justify-between rounded-lg border border-border/60 bg-muted/20 p-3 transition-colors hover:border-border hover:bg-muted/30"
              data-testid="ai-gateway-usage-card-tokens"
            >
              <div className="flex items-center justify-between text-muted-foreground">
                <span className="text-[11px] font-medium uppercase tracking-wider">
                  {t("aiGatewayUsageTokens", "Tokens")}
                </span>
                <Cpu className="h-3.5 w-3.5 text-muted-foreground/60 transition-colors group-hover:text-foreground" />
              </div>
              <div
                className="mt-1.5 text-lg font-bold tracking-tight text-foreground"
                title={formatCount(stats.total_tokens)}
              >
                {formatGatewayTokens(stats.total_tokens)}
              </div>
            </div>
            <div
              className="group flex flex-col justify-between rounded-lg border border-border/60 bg-muted/20 p-3 transition-colors hover:border-border hover:bg-muted/30"
              data-testid="ai-gateway-usage-card-requests"
            >
              <div className="flex items-center justify-between text-muted-foreground">
                <span className="text-[11px] font-medium uppercase tracking-wider">
                  {t("aiGatewayUsageRequests", "Requests")}
                </span>
                <Activity className="h-3.5 w-3.5 text-muted-foreground/60 transition-colors group-hover:text-foreground" />
              </div>
              <div className="mt-1.5 text-lg font-bold tracking-tight text-foreground">
                {formatCount(stats.request_count)}
              </div>
            </div>
            <div
              className="group flex flex-col justify-between rounded-lg border border-border/60 bg-muted/20 p-3 transition-colors hover:border-border hover:bg-muted/30"
              data-testid="ai-gateway-usage-card-cost"
            >
              <div className="flex items-center justify-between text-muted-foreground">
                <span className="text-[11px] font-medium uppercase tracking-wider">
                  {t("aiGatewayUsageCost", "Cost")}
                </span>
                <DollarSign className="h-3.5 w-3.5 text-muted-foreground/60 transition-colors group-hover:text-foreground" />
              </div>
              <div className="mt-1.5 text-lg font-bold tracking-tight text-foreground">
                {formatCurrencyAmounts(stats.amounts)}
              </div>
            </div>
            <div
              className="group flex flex-col justify-between rounded-lg border border-border/60 bg-muted/20 p-3 transition-colors hover:border-border hover:bg-muted/30"
              data-testid="ai-gateway-usage-card-cache-hit"
            >
              <div className="flex items-center justify-between text-muted-foreground">
                <span className="text-[11px] font-medium uppercase tracking-wider">
                  {t("aiGatewayUsageCacheHit", "Token Cache Hit Rate")}
                </span>
                <Gauge className="h-3.5 w-3.5 text-muted-foreground/60 transition-colors group-hover:text-foreground" />
              </div>
              <div className="mt-1.5 flex items-baseline gap-1.5">
                <span
                  className="text-lg font-bold tracking-tight text-foreground"
                  data-testid="ai-gateway-usage-card-cache-hit-rate"
                >
                  {formatCacheHitRate(stats.cache_hit_rate_percent)}
                </span>
                <span className="text-[11px] font-medium text-muted-foreground">
                  {formatCacheCoverage(
                    stats.cache_rate_eligible_count,
                    stats.successful_request_count,
                  )}
                </span>
              </div>
            </div>
            <div
              className="group flex flex-col justify-between rounded-lg border border-border/60 bg-muted/20 p-3 transition-colors hover:border-border hover:bg-muted/30"
              data-testid="ai-gateway-usage-card-input"
            >
              <div className="flex items-center justify-between text-muted-foreground">
                <span className="text-[11px] font-medium uppercase tracking-wider">
                  {t("aiGatewayUsageInput", "Input")}
                </span>
                <ArrowDownLeft className="h-3.5 w-3.5 text-muted-foreground/60 transition-colors group-hover:text-foreground" />
              </div>
              <div
                className="mt-1.5 text-base font-bold tracking-tight text-foreground"
                title={formatCount(stats.input_tokens)}
              >
                {formatGatewayTokens(stats.input_tokens)}
              </div>
            </div>
            <div
              className="group flex flex-col justify-between rounded-lg border border-border/60 bg-muted/20 p-3 transition-colors hover:border-border hover:bg-muted/30"
              data-testid="ai-gateway-usage-card-cache-read"
            >
              <div className="flex items-center justify-between text-muted-foreground">
                <span className="text-[11px] font-medium uppercase tracking-wider">
                  {t("aiGatewayUsageCacheRead", "Cache read")}
                </span>
                <Database className="h-3.5 w-3.5 text-muted-foreground/60 transition-colors group-hover:text-foreground" />
              </div>
              <div
                className="mt-1.5 text-base font-bold tracking-tight text-foreground"
                title={formatCount(stats.cache_read_tokens)}
              >
                {formatGatewayTokens(stats.cache_read_tokens)}
              </div>
            </div>
            <div
              className="group flex flex-col justify-between rounded-lg border border-border/60 bg-muted/20 p-3 transition-colors hover:border-border hover:bg-muted/30"
              data-testid="ai-gateway-usage-card-cache-write"
            >
              <div className="flex items-center justify-between text-muted-foreground">
                <span className="text-[11px] font-medium uppercase tracking-wider">
                  {t("aiGatewayUsageCacheWrite", "Cache write")}
                </span>
                <HardDriveUpload className="h-3.5 w-3.5 text-muted-foreground/60 transition-colors group-hover:text-foreground" />
              </div>
              <div
                className="mt-1.5 text-base font-bold tracking-tight text-foreground"
                title={formatCount(stats.cache_write_tokens)}
              >
                {formatGatewayTokens(stats.cache_write_tokens)}
              </div>
            </div>
            <div
              className="group flex flex-col justify-between rounded-lg border border-border/60 bg-muted/20 p-3 transition-colors hover:border-border hover:bg-muted/30"
              data-testid="ai-gateway-usage-card-output"
            >
              <div className="flex items-center justify-between text-muted-foreground">
                <span className="text-[11px] font-medium uppercase tracking-wider">
                  {t("aiGatewayUsageOutput", "Output")}
                </span>
                <ArrowUpRight className="h-3.5 w-3.5 text-muted-foreground/60 transition-colors group-hover:text-foreground" />
              </div>
              <div
                className="mt-1.5 text-base font-bold tracking-tight text-foreground"
                title={formatCount(stats.output_tokens)}
              >
                {formatGatewayTokens(stats.output_tokens)}
              </div>
            </div>
          </div>

          {stats.unpriced_count > 0 ? (
            <div
              data-testid="ai-gateway-usage-unpriced-hint"
              className="rounded-lg border border-amber-500/20 bg-amber-500/10 px-3 py-2 text-xs text-amber-700 dark:text-amber-400 space-y-1.5"
            >
              <div>
                {t(
                  "aiGatewayUsageUnpricedHint",
                  "{{count}} requests have no configured price and are excluded from the total.",
                  { count: stats.unpriced_count },
                )}
              </div>
              {unpricedItems.length > 0 ? (
                <div
                  className="space-y-1.5 pt-0.5"
                  data-testid="ai-gateway-usage-unpriced-list"
                >
                  <div className="text-[11px] font-medium text-amber-800/90 dark:text-amber-300/90">
                    {t("aiGatewayUsageUnpricedModelsLabel", "Unconfigured models:")}
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    {unpricedItems.map((item, index) => {
                      const providerLabel = item.provider_name || item.provider_id;
                      const hasDifferentUpstream =
                        Boolean(item.upstream_model) &&
                        item.upstream_model !== item.local_model;
                      return (
                        <span
                          key={`${item.provider_id}-${item.local_model}-${item.upstream_model}-${index}`}
                          className="inline-flex items-center gap-1 rounded border border-amber-500/25 bg-amber-500/15 px-1.5 py-0.5 font-mono text-[11px] text-amber-900 dark:text-amber-200 shadow-2xs"
                          data-testid="ai-gateway-usage-unpriced-item"
                        >
                          {providerLabel ? (
                            <>
                              <span className="font-sans font-medium text-amber-950 dark:text-amber-100">
                                {providerLabel}
                              </span>
                              <span className="text-amber-600/60 dark:text-amber-400/60">/</span>
                            </>
                          ) : null}
                          <span>{item.local_model}</span>
                          {hasDifferentUpstream ? (
                            <span
                              className="text-[10px] text-amber-700/80 dark:text-amber-300/80"
                              title={item.upstream_model}
                            >
                              ({item.upstream_model})
                            </span>
                          ) : null}
                          <span className="font-sans text-[10px] text-amber-700/70 dark:text-amber-300/70">
                            ({item.count})
                          </span>
                        </span>
                      );
                    })}
                  </div>
                </div>
              ) : null}
            </div>
          ) : null}

          {/* 时间趋势柱状图卡片 */}
          {buckets.length > 0 ? (
            <div
              className="rounded-xl border bg-card p-4 space-y-3.5"
              data-testid="ai-gateway-usage-trend-card"
            >
              <div className="flex flex-col gap-2.5 sm:flex-row sm:items-center sm:justify-between">
                <div className="flex items-center gap-2 flex-wrap">
                  <div className="flex items-center gap-1.5 text-muted-foreground">
                    <BarChart3 className="h-3.5 w-3.5 text-muted-foreground/70" />
                    <span className="text-xs font-semibold uppercase tracking-wider">
                      {t("aiGatewayUsageTrend", "Usage Trend")}
                    </span>
                  </div>
                  {trendMetric === "cost" ? (
                    costPeaks.length > 0 ? (
                      <span
                        className="inline-flex items-center gap-1 rounded-md border bg-muted/40 px-2 py-0.5 text-[11px] text-muted-foreground"
                        data-testid="ai-gateway-usage-peak-badge"
                      >
                        <Sparkles className="h-3 w-3 shrink-0 text-muted-foreground/70" />
                        <span>
                          {t("aiGatewayUsageCostPeakDetail", {
                            detail: costPeakDetail,
                            defaultValue: `Peak: ${costPeakDetail}`,
                          })}
                        </span>
                      </span>
                    ) : null
                  ) : peakBucket && peakValue > 0 ? (
                    <span
                      className="inline-flex items-center gap-1 rounded-md border bg-muted/40 px-2 py-0.5 text-[11px] text-muted-foreground"
                      data-testid="ai-gateway-usage-peak-badge"
                    >
                      <Sparkles className="h-3 w-3 shrink-0 text-muted-foreground/70" />
                      <span>
                        {t("aiGatewayUsagePeakDetail", {
                          time: peakBucket.label,
                          tokens: formatGatewayTokens(peakBucket.total_tokens),
                          requests: formatCount(peakBucket.request_count),
                        })}
                      </span>
                    </span>
                  ) : null}
                </div>
                <div className="flex items-center gap-1 self-end sm:self-auto">
                  <div
                    className="inline-flex rounded-lg border bg-muted/50 p-0.5 text-xs"
                    role="group"
                    aria-label={t("aiGatewayUsageTrend", "Usage Trend")}
                  >
                    <button
                      type="button"
                      onClick={() => setTrendMetric("tokens")}
                      className={`rounded-md px-2.5 py-1 text-xs font-medium transition-all ${
                        trendMetric === "tokens"
                          ? "bg-background text-foreground shadow-xs font-semibold"
                          : "text-muted-foreground hover:text-foreground"
                      }`}
                      data-testid="ai-gateway-trend-view-tokens"
                    >
                      {t("aiGatewayUsageViewTokens", "Tokens")}
                    </button>
                    <button
                      type="button"
                      onClick={() => setTrendMetric("requests")}
                      className={`rounded-md px-2.5 py-1 text-xs font-medium transition-all ${
                        trendMetric === "requests"
                          ? "bg-background text-foreground shadow-xs font-semibold"
                          : "text-muted-foreground hover:text-foreground"
                      }`}
                      data-testid="ai-gateway-trend-view-requests"
                    >
                      {t("aiGatewayUsageViewRequests", "Requests")}
                    </button>
                    <button
                      type="button"
                      onClick={() => setTrendMetric("cost")}
                      className={`rounded-md px-2.5 py-1 text-xs font-medium transition-all ${
                        trendMetric === "cost"
                          ? "bg-background text-foreground shadow-xs font-semibold"
                          : "text-muted-foreground hover:text-foreground"
                      }`}
                      data-testid="ai-gateway-trend-view-cost"
                    >
                      {t("aiGatewayUsageViewCost", "Cost")}
                    </button>
                  </div>
                </div>
              </div>

              {trendMetric === "cost" ? (
                <div
                  className="flex items-center gap-3 px-1 text-[10px] text-muted-foreground"
                  data-testid="ai-gateway-usage-trend-legend"
                >
                  <span className="inline-flex items-center gap-1">
                    <span className="h-2 w-2 rounded-sm bg-emerald-600/70" />
                    USD
                  </span>
                  <span className="inline-flex items-center gap-1">
                    <span className="h-2 w-2 rounded-sm bg-sky-600/70" />
                    CNY
                  </span>
                </div>
              ) : null}

              {/* 柱状条展示 */}
              <div className="pt-2">
                <div
                  className="flex h-32 items-end gap-1.5 overflow-x-auto pb-1 px-1"
                  data-testid="ai-gateway-usage-bars-container"
                >
                  {buckets.map((bucket) => {
                    if (trendMetric === "cost") {
                      return (
                        <div
                          key={`chart-bar-${bucket.label}`}
                          className="group flex min-w-[1.25rem] flex-1 flex-col items-center gap-1.5"
                        >
                          <div className="flex h-24 w-full items-end justify-center gap-0.5">
                            {(["USD", "CNY"] as const).map((currency) => {
                              const value = bucket.amounts[currency];
                              const currencyMax = costMax[currency];
                              const height =
                                value > 0
                                  ? Math.max(
                                      4,
                                      Math.round((value / currencyMax) * 100),
                                    )
                                  : 4;
                              const amountText = formatCurrencyAmounts({
                                USD: currency === "USD" ? value : 0,
                                CNY: currency === "CNY" ? value : 0,
                              });
                              return (
                                <div
                                  key={currency}
                                  className={`w-full max-w-[1.25rem] rounded-t transition-all group-hover:opacity-100 ${
                                    value > 0
                                      ? currency === "USD"
                                        ? "bg-emerald-600/70 group-hover:bg-emerald-600"
                                        : "bg-sky-600/70 group-hover:bg-sky-600"
                                      : "bg-muted/40"
                                  }`}
                                  style={{ height: `${height}%` }}
                                  title={formatBucketTooltip(bucket, t)}
                                  aria-label={`${bucket.label} ${currency}: ${amountText}`}
                                  data-currency={currency}
                                  data-testid="ai-gateway-usage-trend-bar"
                                />
                              );
                            })}
                          </div>
                          <span className="truncate text-[10px] text-muted-foreground group-hover:text-foreground">
                            {formatBucketLabel(bucket.label)}
                          </span>
                        </div>
                      );
                    }
                    const val =
                      trendMetric === "tokens"
                        ? bucket.total_tokens
                        : bucket.request_count;
                    const height =
                      maxMetricVal > 0
                        ? Math.max(4, Math.round((val / maxMetricVal) * 100))
                        : 4;
                    return (
                      <div
                        key={`chart-bar-${bucket.label}`}
                        className="group flex min-w-[1.25rem] flex-1 flex-col items-center gap-1.5"
                      >
                        <div className="flex h-24 w-full items-end justify-center">
                          <div
                            className={`w-full max-w-[2.5rem] rounded-t transition-all group-hover:opacity-100 ${
                              val > 0
                                ? "bg-primary/70 group-hover:bg-primary"
                                : "bg-muted/40"
                            }`}
                            style={{ height: `${height}%` }}
                            title={formatBucketTooltip(bucket, t)}
                            data-testid="ai-gateway-usage-trend-bar"
                          />
                        </div>
                        <span className="truncate text-[10px] text-muted-foreground group-hover:text-foreground">
                          {formatBucketLabel(bucket.label)}
                        </span>
                      </div>
                    );
                  })}
                </div>
              </div>
            </div>
          ) : null}

          {/* 时间分布详细表格 */}
          {buckets.length > 0 ? (
            <div className="space-y-2">
              <div className="flex items-center justify-between">
                <h3 className="text-sm font-semibold">
                  {t("aiGatewayUsageTimeDistribution", "Time distribution")}
                </h3>
                <button
                  type="button"
                  onClick={() => setShowBucketTable((prev) => !prev)}
                  className="inline-flex items-center gap-1 text-xs text-muted-foreground hover:text-foreground transition-colors"
                  data-testid="ai-gateway-toggle-bucket-table"
                >
                  <span>
                    {showBucketTable
                      ? t("aiGatewayUsageHideTable", "Hide Details")
                      : t("aiGatewayUsageShowTable", "Show Details")}
                  </span>
                  {showBucketTable ? (
                    <ChevronUp className="h-3.5 w-3.5" />
                  ) : (
                    <ChevronDown className="h-3.5 w-3.5" />
                  )}
                </button>
              </div>
              {showBucketTable && (
                <div className="overflow-x-auto rounded-lg border">
                  <table
                    className="w-full text-left text-xs"
                    data-testid="ai-gateway-usage-buckets"
                  >
                    <thead className="bg-muted/50 text-muted-foreground">
                      <tr>
                        <th className="px-3 py-2 font-medium">
                          {stats.granularity === "hour"
                            ? t("aiGatewayLogsTimeColumn", "Time")
                            : t("date", "Date")}
                        </th>
                        <th className="px-3 py-2 text-right font-medium">
                          {t("aiGatewayUsageRequests", "Requests")}
                        </th>
                        <th className="px-3 py-2 text-right font-medium">
                          {t("aiGatewayUsageTokens", "Tokens")}
                        </th>
                        <th className="px-3 py-2 text-right font-medium">
                          {t("aiGatewayUsageCostColumn", "Cost")}
                        </th>
                      </tr>
                    </thead>
                    <tbody>
                      {buckets.map((bucket) => (
                        <tr
                          key={bucket.label}
                          className="border-t"
                          data-testid="ai-gateway-usage-bucket-row"
                        >
                          <td className="px-3 py-2 font-mono">{bucket.label}</td>
                          <td className="px-3 py-2 text-right">
                            {formatCount(bucket.request_count)}
                          </td>
                          <td
                            className="px-3 py-2 text-right"
                            title={formatCount(bucket.total_tokens)}
                          >
                            {formatGatewayTokens(bucket.total_tokens)}
                          </td>
                          <td className="px-3 py-2 text-right">
                            {formatUsageRowAmount(bucket)}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          ) : null}

          {/* 用量分析（支持按模型 / 按服务商维度切换） */}
          <div>
            <div className="mb-2 flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
              <h3 className="text-sm font-semibold">
                {t("aiGatewayUsageAnalysis", "Usage analysis")}
              </h3>
              <div className="flex flex-wrap items-center gap-3">
                <div
                  className="inline-flex rounded-lg border bg-muted/50 p-0.5 text-xs"
                  role="group"
                  aria-label={t("aiGatewayUsageAnalysis", "Usage analysis")}
                >
                  <button
                    type="button"
                    onClick={() => setAnalysisDimension("model")}
                    className={`rounded-md px-2.5 py-1 text-xs font-medium transition-all ${
                      analysisDimension === "model"
                        ? "bg-background text-foreground shadow-xs font-semibold"
                        : "text-muted-foreground hover:text-foreground"
                    }`}
                    data-testid="ai-gateway-usage-dimension-model"
                  >
                    {t("aiGatewayUsageDimensionModel", "Model")}
                  </button>
                  <button
                    type="button"
                    onClick={() => setAnalysisDimension("provider")}
                    className={`rounded-md px-2.5 py-1 text-xs font-medium transition-all ${
                      analysisDimension === "provider"
                        ? "bg-background text-foreground shadow-xs font-semibold"
                        : "text-muted-foreground hover:text-foreground"
                    }`}
                    data-testid="ai-gateway-usage-dimension-provider"
                  >
                    {t("aiGatewayUsageDimensionProvider", "Provider")}
                  </button>
                </div>

                {analysisDimension === "provider" && (
                  <label
                    className="inline-flex cursor-pointer items-center gap-1.5 text-xs text-muted-foreground select-none hover:text-foreground transition-colors"
                    data-testid="ai-gateway-usage-toggle-deleted-providers"
                  >
                    <input
                      type="checkbox"
                      checked={showDeletedProviders}
                      onChange={(e) => setShowDeletedProviders(e.target.checked)}
                      className="h-3.5 w-3.5 rounded border-muted-foreground/30 text-primary focus:ring-primary/20 accent-primary"
                    />
                    <span>
                      {t("aiGatewayUsageShowDeletedProviders", "Show deleted providers")}
                    </span>
                  </label>
                )}
              </div>
            </div>

            {analysisDimension === "model" ? (
              <div className="overflow-x-auto rounded-lg border">
                <table
                  className="w-full text-left text-xs"
                  data-testid="ai-gateway-usage-models"
                >
                  <thead className="bg-muted/50 text-muted-foreground">
                    <tr>
                      <th className="px-3 py-2 font-medium">
                        {t("aiGatewayUsageModelColumn", "Model")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageRequests", "Requests")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageTokens", "Tokens")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageInput", "Input")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageCacheRead", "Cache read")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageOutput", "Output")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageCacheHit", "Token Cache Hit Rate")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageCostColumn", "Cost")}
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    {stats.models.map((model) => {
                      const modelShare =
                        stats.total_tokens > 0
                          ? (model.total_tokens / stats.total_tokens) * 100
                          : 0;
                      return (
                        <Fragment key={model.local_model}>
                          <UsageAnalysisRow
                            label={model.local_model}
                            metrics={model}
                            sharePercent={modelShare}
                          />
                          {model.providers
                            .filter(
                              (provider) =>
                                provider.provider_id.trim() !== "" &&
                                provider.provider_name.trim() !== "",
                            )
                            .map((provider) => {
                              const providerShare =
                                model.total_tokens > 0
                                  ? (provider.total_tokens / model.total_tokens) * 100
                                  : 0;
                              return (
                                <UsageAnalysisRow
                                  key={`${model.local_model}-${provider.provider_id}`}
                                  label={provider.provider_name}
                                  metrics={provider}
                                  indent
                                  sharePercent={providerShare}
                                />
                              );
                            })}
                        </Fragment>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            ) : filteredProviders.length === 0 ? (
              <p
                className="rounded-xl border border-dashed bg-muted/20 px-4 py-5 text-sm text-muted-foreground"
                data-testid="ai-gateway-usage-providers-empty"
              >
                {t(
                  "aiGatewayUsageEmptyProviders",
                  "No provider usage records in this range.",
                )}
              </p>
            ) : (
              <div className="overflow-x-auto rounded-lg border">
                <table
                  className="w-full text-left text-xs"
                  data-testid="ai-gateway-usage-providers-table"
                >
                  <thead className="bg-muted/50 text-muted-foreground">
                    <tr>
                      <th className="px-3 py-2 font-medium">
                        {t("aiGatewayUsageProviderColumn", "Provider")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageRequests", "Requests")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageTokens", "Tokens")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageInput", "Input")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageCacheRead", "Cache read")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageOutput", "Output")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageCacheHit", "Token Cache Hit Rate")}
                      </th>
                      <th className="px-3 py-2 text-right font-medium">
                        {t("aiGatewayUsageCostColumn", "Cost")}
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredProviders.map((provider) => {
                      const providerShare =
                        stats.total_tokens > 0
                          ? (provider.total_tokens / stats.total_tokens) * 100
                          : 0;
                      return (
                        <Fragment key={provider.provider_id}>
                          <UsageAnalysisRow
                            label={provider.provider_name}
                            metrics={provider}
                            sharePercent={providerShare}
                            testId="ai-gateway-usage-provider-dim-row"
                            cacheHitTestId="ai-gateway-usage-provider-dim-cache-hit"
                            badge={
                              provider.isDeleted ? (
                                <span
                                  className="rounded-md border border-amber-500/30 bg-amber-500/10 px-1.5 py-0.5 text-[10px] font-medium text-amber-600 dark:text-amber-400 shrink-0"
                                  data-testid="ai-gateway-usage-provider-deleted-badge"
                                >
                                  {t(
                                    "aiGatewayProviderHistoryDeletedTag",
                                    "Deleted",
                                  )}
                                </span>
                              ) : null
                            }
                          />
                          {provider.models
                            .filter((m) => m.local_model.trim() !== "")
                            .map((model) => {
                              const modelShare =
                                provider.total_tokens > 0
                                  ? (model.total_tokens / provider.total_tokens) * 100
                                  : 0;
                              return (
                                <UsageAnalysisRow
                                  key={`${provider.provider_id}-${model.local_model}`}
                                  label={model.local_model}
                                  metrics={model}
                                  indent
                                  sharePercent={modelShare}
                                  testId="ai-gateway-usage-provider-dim-model-row"
                                  cacheHitTestId="ai-gateway-usage-provider-dim-model-cache-hit"
                                />
                              );
                            })}
                        </Fragment>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

export const UsageStatsPanel = memo(UsageStatsPanelComponent);

