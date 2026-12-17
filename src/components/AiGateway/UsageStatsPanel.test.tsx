import { useState } from "react";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { UsageStatsPanel } from "@/components/AiGateway/UsageStatsPanel";
import type { GatewayUpstreamProvider, UsageStats } from "@/lib/aiGateway";
import { renderWithProviders } from "@/test/mocks/render";
import { invokeMock, resetTauriMocks } from "@/test/mocks/tauri";

/**
 * Backend-owned additive cache-accounting fields. They are required at every
 * aggregation level (totals, buckets, models, providers); a level with no valid
 * positive denominator carries `cache_hit_rate_percent: null`.
 */
interface CacheAccounting {
  cache_hit_tokens: number;
  cache_eligible_tokens: number;
  cache_hit_rate_percent: number | null;
  cache_rate_eligible_count: number;
  successful_request_count: number;
}

const NO_CACHE_ACCOUNTING: CacheAccounting = {
  cache_hit_tokens: 0,
  cache_eligible_tokens: 0,
  cache_hit_rate_percent: null,
  cache_rate_eligible_count: 0,
  successful_request_count: 0,
};

function cacheAccounting(overrides: Partial<CacheAccounting> = {}): CacheAccounting {
  return { ...NO_CACHE_ACCOUNTING, ...overrides };
}

function metrics(overrides: Partial<UsageStats> = {}): UsageStats {
  return {
    request_count: 0,
    input_tokens: 0,
    cache_read_tokens: 0,
    cache_write_tokens: 0,
    output_tokens: 0,
    total_tokens: 0,
    amounts: { USD: 0, CNY: 0 },
    unpriced_count: 0,
    ...NO_CACHE_ACCOUNTING,
    granularity: "hour",
    buckets: [],
    models: [],
    ...overrides,
  };
}

function formatCount(value: number) {
  return new Intl.NumberFormat().format(value);
}

function deferred<T>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/**
 * A visited-then-inactive panel inside a parent that re-renders for a reason
 * unrelated to usage data. Only the panel itself may construct formatters here.
 */
function InactivePanelHost() {
  const [active, setActive] = useState(true);
  const [tick, setTick] = useState(0);
  return (
    <div>
      <button type="button" onClick={() => setActive((value) => !value)}>
        toggle-active
      </button>
      <button type="button" onClick={() => setTick((value) => value + 1)}>
        unrelated-rerender
      </button>
      <span data-testid="inactive-host-tick">{tick}</span>
      <UsageStatsPanel isActive={active} />
    </div>
  );
}

describe("UsageStatsPanel", () => {
  beforeEach(async () => {
    resetTauriMocks();
    await i18n.changeLanguage("en");
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("默认今日并在切范围时按 range 重新取数，卡片展示 Tokens/请求数/花费", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation(async (command: string, args?: any) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      const range = args.range as string;
      return metrics({
        request_count: range === "today" ? 4 : 10,
        total_tokens: range === "today" ? 1000 : 2500,
        amounts: { USD: 0.1234, CNY: 0 },
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("ai_gateway_usage_stats", {
        range: "today",
      }),
    );
    const tokensCard = await screen.findByTestId("ai-gateway-usage-card-tokens");
    expect(tokensCard).toHaveTextContent(formatCount(1000));
    expect(screen.getByTestId("ai-gateway-usage-card-requests")).toHaveTextContent(
      formatCount(4),
    );
    expect(screen.getByTestId("ai-gateway-usage-card-cost")).toHaveTextContent(
      "0.1234",
    );

    const rangeTrigger = screen.getByTestId("ai-gateway-usage-range-trigger");
    expect(rangeTrigger).toHaveTextContent("Today");
    await user.click(rangeTrigger);
    await user.click(screen.getByRole("option", { name: "7d" }));
    expect(rangeTrigger).toHaveTextContent("7d");
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("ai_gateway_usage_stats", {
        range: "7d",
      }),
    );
    expect(
      await screen.findByTestId("ai-gateway-usage-card-requests"),
    ).toHaveTextContent(formatCount(10));
  });

  it("范围下拉提供昨天并按 range=yesterday 取数渲染返回指标", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation(async (command: string, args?: any) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      if (args.range === "yesterday") {
        return metrics({ request_count: 3, total_tokens: 777, amounts: { USD: 0.5, CNY: 0 } });
      }
      return metrics({ request_count: 1, total_tokens: 111 });
    });

    renderWithProviders(<UsageStatsPanel />);
    await screen.findByTestId("ai-gateway-usage-card-requests");

    const rangeTrigger = screen.getByTestId("ai-gateway-usage-range-trigger");
    await user.click(rangeTrigger);
    await user.click(screen.getByRole("option", { name: "Yesterday" }));
    expect(rangeTrigger).toHaveTextContent("Yesterday");

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("ai_gateway_usage_stats", {
        range: "yesterday",
      }),
    );
    expect(
      await screen.findByTestId("ai-gateway-usage-card-requests"),
    ).toHaveTextContent(formatCount(3));
    expect(screen.getByTestId("ai-gateway-usage-card-tokens")).toHaveTextContent(
      formatCount(777),
    );
    expect(screen.getByTestId("ai-gateway-usage-card-cost")).toHaveTextContent(
      "0.5",
    );
  });

  it("刷新按钮在请求期间展示刷新中状态并重新取数", async () => {
    const user = userEvent.setup();
    let deferredResolve: (value: UsageStats) => void = () => {};
    let calls = 0;
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      calls += 1;
      if (calls === 1) {
        return metrics({ request_count: 1 });
      }
      return new Promise<UsageStats>((resolve) => {
        deferredResolve = resolve;
      });
    });

    renderWithProviders(<UsageStatsPanel />);
    await screen.findByTestId("ai-gateway-usage-card-requests");

    await user.click(screen.getByRole("button", { name: "Refresh" }));
    expect(await screen.findByText("Refreshing...")).toBeInTheDocument();

    await act(async () => {
      deferredResolve(metrics({ request_count: 2 }));
    });
    await waitFor(() =>
      expect(
        screen.getByTestId("ai-gateway-usage-card-requests"),
      ).toHaveTextContent(formatCount(2)),
    );
    expect(screen.queryByText("Refreshing...")).not.toBeInTheDocument();
  });

  it("未定价模型行显示破折号且不计入合计，同时提示未定价请求数", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 3,
        unpriced_count: 3,
        amounts: { USD: 0, CNY: 0 },
        models: [
          {
            local_model: "local-x",
            request_count: 3,
            input_tokens: 10,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 20,
            total_tokens: 30,
            amounts: { USD: 0, CNY: 0 },
            unpriced_count: 3,
            ...cacheAccounting({ successful_request_count: 3 }),
            providers: [
              {
                provider_id: "p1",
                provider_name: "Provider A",
                request_count: 3,
                input_tokens: 10,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 20,
                total_tokens: 30,
                amounts: { USD: 0, CNY: 0 },
                unpriced_count: 3,
                ...cacheAccounting({ successful_request_count: 3 }),
              },
            ],
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const modelTable = await screen.findByTestId("ai-gateway-usage-models");
    expect(within(modelTable).getAllByText("—").length).toBeGreaterThanOrEqual(2);
    expect(screen.getByTestId("ai-gateway-usage-card-cost")).toHaveTextContent(
      "0.0000",
    );
    expect(
      screen.getByText(/3 requests have no configured price/),
    ).toBeInTheDocument();
    const hint = screen.getByTestId("ai-gateway-usage-unpriced-hint");
    expect(hint).toHaveTextContent("3");
    // Fallback extracts from models when unpriced_items is absent
    expect(hint).toHaveTextContent("Provider A");
    expect(hint).toHaveTextContent("local-x");
  });

  it("未配置价格提示中展示服务商名称、模型 ID 以及上游模型和请求数", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 5,
        unpriced_count: 5,
        unpriced_items: [
          {
            provider_id: "p-openai",
            provider_name: "OpenAI",
            local_model: "gpt-4o",
            upstream_model: "gpt-4o-2024-08-06",
            count: 3,
          },
          {
            provider_id: "p-deepseek",
            provider_name: "DeepSeek",
            local_model: "deepseek-chat",
            upstream_model: "deepseek-chat",
            count: 2,
          },
        ],
        models: [
          {
            local_model: "gpt-4o",
            request_count: 3,
            input_tokens: 100,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 100,
            total_tokens: 200,
            amounts: { USD: 0, CNY: 0 },
            unpriced_count: 3,
            ...cacheAccounting({ successful_request_count: 3 }),
            providers: [
              {
                provider_id: "p-openai",
                provider_name: "OpenAI",
                request_count: 3,
                input_tokens: 100,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 100,
                total_tokens: 200,
                amounts: { USD: 0, CNY: 0 },
                unpriced_count: 3,
                ...cacheAccounting({ successful_request_count: 3 }),
              },
            ],
          },
          {
            local_model: "deepseek-chat",
            request_count: 2,
            input_tokens: 50,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 50,
            total_tokens: 100,
            amounts: { USD: 0, CNY: 0 },
            unpriced_count: 2,
            ...cacheAccounting({ successful_request_count: 2 }),
            providers: [
              {
                provider_id: "p-deepseek",
                provider_name: "DeepSeek",
                request_count: 2,
                input_tokens: 50,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 50,
                total_tokens: 100,
                amounts: { USD: 0, CNY: 0 },
                unpriced_count: 2,
                ...cacheAccounting({ successful_request_count: 2 }),
              },
            ],
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const hint = await screen.findByTestId("ai-gateway-usage-unpriced-hint");
    expect(hint).toHaveTextContent("5 requests have no configured price");
    expect(hint).toHaveTextContent("Unconfigured models:");

    const items = within(hint).getAllByTestId("ai-gateway-usage-unpriced-item");
    expect(items).toHaveLength(2);

    // Item 1: OpenAI / gpt-4o (gpt-4o-2024-08-06) (3)
    expect(items[0]).toHaveTextContent("OpenAI");
    expect(items[0]).toHaveTextContent("gpt-4o");
    expect(items[0]).toHaveTextContent("gpt-4o-2024-08-06");
    expect(items[0]).toHaveTextContent("(3)");

    // Item 2: DeepSeek / deepseek-chat (2) (upstream matches local, no duplicate upstream displayed)
    expect(items[1]).toHaveTextContent("DeepSeek");
    expect(items[1]).toHaveTextContent("deepseek-chat");
    expect(items[1]).toHaveTextContent("(2)");
  });

  it("中文环境下展示未配置价格的模型提示与服务商", async () => {
    await i18n.changeLanguage("zh");
    invokeMock.mockImplementation(async () => {
      return metrics({
        request_count: 2,
        unpriced_count: 2,
        unpriced_items: [
          {
            provider_id: "p-deepseek",
            provider_name: "DeepSeek",
            local_model: "deepseek-chat",
            upstream_model: "deepseek-chat",
            count: 2,
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const hint = await screen.findByTestId("ai-gateway-usage-unpriced-hint");
    expect(hint).toHaveTextContent("2 条请求未配置价格，未计入合计。");
    expect(hint).toHaveTextContent("未配置价格模型：");
    expect(hint).toHaveTextContent("DeepSeek");
    expect(hint).toHaveTextContent("deepseek-chat");
    expect(hint).toHaveTextContent("(2)");
  });

  it("模型行只展示范围内实际调用过的服务商明细", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 2,
        total_tokens: 60,
        models: [
          {
            local_model: "shared-local",
            request_count: 2,
            input_tokens: 20,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 40,
            total_tokens: 60,
            amounts: { USD: 0.5, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 2 }),
            providers: [
              {
                provider_id: "called",
                provider_name: "Called Provider",
                request_count: 2,
                input_tokens: 20,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 40,
                total_tokens: 60,
                amounts: { USD: 0.5, CNY: 0 },
                unpriced_count: 0,
                ...cacheAccounting({ successful_request_count: 2 }),
              },
            ],
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const modelTable = await screen.findByTestId("ai-gateway-usage-models");
    expect(within(modelTable).getByText("Called Provider")).toBeInTheDocument();
    expect(within(modelTable).queryByText("Never Called Provider")).not.toBeInTheDocument();
  });

  it("单日按 UTC+8 小时展示有数据的小时且不超过 24 行", async () => {
    const buckets = Array.from({ length: 26 }, (_, index) => ({
      label: `${String(index).padStart(2, "0")}:00`,
      request_count: index % 13 === 0 ? 0 : 1,
      input_tokens: 1,
      cache_read_tokens: 0,
      cache_write_tokens: 0,
      output_tokens: 1,
      total_tokens: 2,
      amounts: { USD: 0.01, CNY: 0 },
      unpriced_count: 0,
      ...cacheAccounting({ successful_request_count: 1 }),
    }));
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({ request_count: 24, granularity: "hour", buckets });
    });

    renderWithProviders(<UsageStatsPanel />);

    const bucketTable = await screen.findByTestId("ai-gateway-usage-buckets");
    const rows = within(bucketTable).getAllByTestId("ai-gateway-usage-bucket-row");
    expect(rows).toHaveLength(24);
    expect(within(bucketTable).queryByText("00:00")).not.toBeInTheDocument();
  });

  it("多日或全部范围按自然日展示", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 2,
        granularity: "day",
        buckets: [
          {
            label: "2026-09-16",
            request_count: 1,
            input_tokens: 1,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 1,
            total_tokens: 2,
            amounts: { USD: 0.01, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 1 }),
          },
          {
            label: "2026-09-17",
            request_count: 1,
            input_tokens: 1,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 1,
            total_tokens: 2,
            amounts: { USD: 0.01, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 1 }),
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const bucketTable = await screen.findByTestId("ai-gateway-usage-buckets");
    expect(within(bucketTable).getByText("2026-09-16")).toBeInTheDocument();
    expect(within(bucketTable).getByText("2026-09-17")).toBeInTheDocument();
  });

  it("usage_stats_panel_has_no_model_prices_entry", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({ request_count: 1 });
    });

    renderWithProviders(<UsageStatsPanel />);
    await screen.findByTestId("ai-gateway-usage-card-requests");

    expect(
      screen.queryByRole("button", { name: "Model prices" }),
    ).toBeNull();
    expect(
      screen.queryByTestId("ai-gateway-model-price-dialog"),
    ).toBeNull();
    expect(invokeMock).not.toHaveBeenCalledWith("ai_gateway_model_prices_get");
  });

  it("范围内无记录时显示空状态且不报错", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics();
    });

    renderWithProviders(<UsageStatsPanel />);

    expect(
      await screen.findByText("No usage records in this range."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("隐藏时（isActive=false）不发起用量请求", async () => {
    invokeMock.mockImplementation(async () => metrics());

    renderWithProviders(<UsageStatsPanel isActive={false} />);

    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(invokeMock).not.toHaveBeenCalledWith(
      "ai_gateway_usage_stats",
      expect.anything(),
    );
  });

  it("每个模型的提供商明细紧跟其模型行之后渲染", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 4,
        total_tokens: 60,
        models: [
          {
            local_model: "alpha-model",
            request_count: 2,
            input_tokens: 10,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 20,
            total_tokens: 30,
            amounts: { USD: 0.1, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 2 }),
            providers: [
              {
                provider_id: "p-alpha",
                provider_name: "Alpha Provider",
                request_count: 2,
                input_tokens: 10,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 20,
                total_tokens: 30,
                amounts: { USD: 0.1, CNY: 0 },
                unpriced_count: 0,
                ...cacheAccounting({ successful_request_count: 2 }),
              },
            ],
          },
          {
            local_model: "beta-model",
            request_count: 2,
            input_tokens: 10,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 20,
            total_tokens: 30,
            amounts: { USD: 0.2, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 2 }),
            providers: [
              {
                provider_id: "p-beta",
                provider_name: "Beta Provider",
                request_count: 2,
                input_tokens: 10,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 20,
                total_tokens: 30,
                amounts: { USD: 0.2, CNY: 0 },
                unpriced_count: 0,
                ...cacheAccounting({ successful_request_count: 2 }),
              },
            ],
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const modelTable = await screen.findByTestId("ai-gateway-usage-models");
    const rows = within(modelTable).getAllByTestId(
      /ai-gateway-usage-(model|provider)-row/,
    );
    const labels = rows.map(
      (row) => within(row).getAllByRole("cell")[0].textContent,
    );
    expect(labels).toEqual([
      "alpha-model",
      "Alpha Provider",
      "beta-model",
      "Beta Provider",
    ]);
  });

  it("Tokens 卡片、时间分布与用量分析行正确应用单位转换格式并展示完整数值 title", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 50,
        total_tokens: 15_200_000,
        amounts: { USD: 1.25, CNY: 0 },
        buckets: [
          {
            label: "10:00",
            request_count: 10,
            input_tokens: 1_000_000,
            cache_read_tokens: 500_000,
            cache_write_tokens: 0,
            output_tokens: 1_000_000,
            total_tokens: 2_500_000,
            amounts: { USD: 0.25, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 10 }),
          },
        ],
        models: [
          {
            local_model: "gpt-4o",
            request_count: 50,
            input_tokens: 120_000,
            cache_read_tokens: 35_000,
            cache_write_tokens: 100_000_000,
            output_tokens: 800,
            total_tokens: 15_200_000,
            amounts: { USD: 1.25, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 50 }),
            providers: [],
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    // 顶部卡片
    const tokensCard = await screen.findByTestId("ai-gateway-usage-card-tokens");
    expect(tokensCard).toHaveTextContent("1.5千万");
    const tokensVal = tokensCard.querySelector(".text-lg");
    expect(tokensVal).toHaveAttribute("title", "15,200,000");

    // 时间分布表格
    const bucketTable = screen.getByTestId("ai-gateway-usage-buckets");
    const bucketRow = within(bucketTable).getAllByTestId(
      "ai-gateway-usage-bucket-row",
    )[0];
    const bucketCells = within(bucketRow).getAllByRole("cell");
    expect(bucketCells[2]).toHaveTextContent("2.5百万");
    expect(bucketCells[2]).toHaveAttribute("title", "2,500,000");

    // 模型分析表格
    const modelTable = screen.getByTestId("ai-gateway-usage-models");
    const modelHeaders = within(modelTable).getAllByRole("columnheader");
    expect(modelHeaders.map((h) => h.textContent?.trim())).toEqual([
      "Model",
      "Requests",
      "Tokens",
      "Input",
      "Cache read",
      "Output",
      "Token Cache Hit Rate",
      "Cost",
    ]);

    const modelRow = within(modelTable).getByTestId("ai-gateway-usage-model-row");
    const modelCells = within(modelRow).getAllByRole("cell");
    // [0]=Label, [1]=Requests, [2]=Tokens, [3]=Input, [4]=CacheRead, [5]=Output, [6]=CacheHit, [7]=Cost
    expect(modelCells[1]).toHaveTextContent("50"); // 请求数不带 token转换
    expect(modelCells[2]).toHaveTextContent("1.5千万"); // Tokens
    expect(modelCells[2]).toHaveAttribute("title", "15,200,000");
    expect(modelCells[3]).toHaveTextContent("12万");
    expect(modelCells[3]).toHaveAttribute("title", "120,000");
    expect(modelCells[4]).toHaveTextContent("3.5万");
    expect(modelCells[4]).toHaveAttribute("title", "35,000");
    expect(modelCells[5]).toHaveTextContent("800");
    expect(modelCells[5]).toHaveAttribute("title", "800");
  });

  it("展示细分指标卡片（Token 缓存命中率、Input、Output、Cache Read、Cache Write）", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 10,
        total_tokens: 1000,
        input_tokens: 300,
        cache_read_tokens: 100,
        cache_write_tokens: 50,
        output_tokens: 550,
        amounts: { USD: 0.05, CNY: 0 },
        // 后端权威命中率；旧前端公式会算出 100 / (300 + 100) = 25%。
        cache_hit_tokens: 100,
        cache_eligible_tokens: 400,
        cache_hit_rate_percent: 40,
        cache_rate_eligible_count: 10,
        successful_request_count: 10,
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const cacheHitCard = await screen.findByTestId("ai-gateway-usage-card-cache-hit");
    // 指标名称固定为 Token Cache Hit Rate，命中率直接使用后端字段
    expect(cacheHitCard).toHaveTextContent("Token Cache Hit Rate");
    expect(cacheHitCard).not.toHaveTextContent("Avg Cache Hit");
    expect(cacheHitCard).toHaveTextContent("40%");
    expect(cacheHitCard).not.toHaveTextContent("25%");
    // 覆盖显示为 有效请求数 / 成功请求数
    expect(cacheHitCard).toHaveTextContent(/10\s*\/\s*10/);

    const inputCard = screen.getByTestId("ai-gateway-usage-card-input");
    expect(inputCard).toHaveTextContent("300");

    const cacheReadCard = screen.getByTestId("ai-gateway-usage-card-cache-read");
    expect(cacheReadCard).toHaveTextContent("100");

    const cacheWriteCard = screen.getByTestId("ai-gateway-usage-card-cache-write");
    expect(cacheWriteCard).toHaveTextContent("50");

    const outputCard = screen.getByTestId("ai-gateway-usage-card-output");
    expect(outputCard).toHaveTextContent("550");
  });

  it("渲染时间趋势柱状图并在切换维度时更新柱条", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 5,
        total_tokens: 500,
        amounts: { USD: 0.15, CNY: 0 },
        granularity: "day",
        buckets: [
          {
            label: "2026-09-19",
            request_count: 2,
            input_tokens: 50,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 50,
            total_tokens: 100,
            amounts: { USD: 0.05, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 2 }),
          },
          {
            label: "2026-09-20",
            request_count: 3,
            input_tokens: 150,
            cache_read_tokens: 50,
            cache_write_tokens: 0,
            output_tokens: 200,
            total_tokens: 400,
            amounts: { USD: 0.1, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 3 }),
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const trendCard = await screen.findByTestId("ai-gateway-usage-trend-card");
    expect(trendCard).toBeInTheDocument();

    // 峰值徽标应该指示最高的一天 2026-09-20
    const peakBadge = screen.getByTestId("ai-gateway-usage-peak-badge");
    expect(peakBadge).toHaveTextContent("2026-09-20");

    const bars = screen.getAllByTestId("ai-gateway-usage-trend-bar");
    expect(bars).toHaveLength(2);

    // 切换到 Requests 维度
    const requestsBtn = screen.getByTestId("ai-gateway-trend-view-requests");
    await user.click(requestsBtn);

    // 切换到 Cost 维度：每个桶分别渲染 USD / CNY 柱条，不合并比较
    const costBtn = screen.getByTestId("ai-gateway-trend-view-cost");
    await user.click(costBtn);
    const costBars = screen.getAllByTestId("ai-gateway-usage-trend-bar");
    expect(costBars).toHaveLength(4);
    const usdCostBars = costBars.filter(
      (bar) => bar.getAttribute("data-currency") === "USD",
    );
    expect(usdCostBars).toHaveLength(2);
    expect(usdCostBars[1]).toHaveClass("bg-emerald-600/70");

    // 切回 Tokens 维度
    const tokensBtn = screen.getByTestId("ai-gateway-trend-view-tokens");
    await user.click(tokensBtn);
    const tokensBars = screen.getAllByTestId("ai-gateway-usage-trend-bar");
    expect(tokensBars).toHaveLength(2);
    expect(tokensBars[1]).toHaveClass("bg-primary/70");
  });

  it("支持展开和收起时间分布详细明细表格", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 2,
        granularity: "day",
        buckets: [
          {
            label: "2026-09-20",
            request_count: 2,
            input_tokens: 10,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 20,
            total_tokens: 30,
            amounts: { USD: 0.01, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 2 }),
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    // 初始状态下表格可见
    expect(await screen.findByTestId("ai-gateway-usage-buckets")).toBeInTheDocument();

    const toggleBtn = screen.getByTestId("ai-gateway-toggle-bucket-table");
    expect(toggleBtn).toHaveTextContent("Hide Details");

    // 点击收起
    await user.click(toggleBtn);
    expect(screen.queryByTestId("ai-gateway-usage-buckets")).not.toBeInTheDocument();
    expect(toggleBtn).toHaveTextContent("Show Details");

    // 点击再次展开
    await user.click(toggleBtn);
    expect(screen.getByTestId("ai-gateway-usage-buckets")).toBeInTheDocument();
  });

  it("模型与服务商分析行中展示占比进度条", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 10,
        total_tokens: 1000,
        models: [
          {
            local_model: "gpt-4o",
            request_count: 8,
            input_tokens: 200,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 600,
            total_tokens: 800,
            amounts: { USD: 0.4, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 8 }),
            providers: [
              {
                provider_id: "prov-1",
                provider_name: "Provider 1",
                request_count: 8,
                input_tokens: 200,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 600,
                total_tokens: 800,
                amounts: { USD: 0.4, CNY: 0 },
                unpriced_count: 0,
                ...cacheAccounting({ successful_request_count: 8 }),
              },
            ],
          },
          {
            local_model: "claude-3-5",
            request_count: 2,
            input_tokens: 50,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 150,
            total_tokens: 200,
            amounts: { USD: 0.1, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 2 }),
            providers: [],
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const shareBars = await screen.findAllByTestId("ai-gateway-usage-share-bar");
    // gpt-4o (80%), Provider 1 (100% of gpt-4o), claude-3-5 (20%)
    expect(shareBars).toHaveLength(3);
    expect(shareBars[0]).toHaveAttribute("aria-label", "80%");
    expect(shareBars[1]).toHaveAttribute("aria-label", "100%");
    expect(shareBars[2]).toHaveAttribute("aria-label", "20%");
  });

  it("用量分析列表使用后端缓存命中率与覆盖计数，不再前端换算", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 5,
        total_tokens: 500,
        models: [
          {
            local_model: "claude-3-7-sonnet",
            request_count: 5,
            input_tokens: 300,
            cache_read_tokens: 100,
            cache_write_tokens: 50,
            output_tokens: 50,
            total_tokens: 500,
            amounts: { USD: 0.25, CNY: 0 },
            unpriced_count: 0,
            // 旧前端公式会算出 100 / (300 + 100) = 25%，后端权威值为 80%。
            cache_hit_tokens: 400,
            cache_eligible_tokens: 500,
            cache_hit_rate_percent: 80,
            cache_rate_eligible_count: 5,
            successful_request_count: 5,
            providers: [
              {
                provider_id: "prov-anthropic",
                provider_name: "Anthropic Direct",
                request_count: 5,
                input_tokens: 300,
                cache_read_tokens: 100,
                cache_write_tokens: 50,
                output_tokens: 50,
                total_tokens: 500,
                amounts: { USD: 0.25, CNY: 0 },
                unpriced_count: 0,
                cache_hit_tokens: 400,
                cache_eligible_tokens: 500,
                cache_hit_rate_percent: 80,
                cache_rate_eligible_count: 5,
                successful_request_count: 5,
              },
            ],
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const modelTable = await screen.findByTestId("ai-gateway-usage-models");
    // 表头使用固定指标名称
    expect(
      within(modelTable).getByRole("columnheader", {
        name: "Token Cache Hit Rate",
      }),
    ).toBeInTheDocument();

    const modelRow = within(modelTable).getByTestId("ai-gateway-usage-model-row");
    const modelCacheHitCell = screen.getByTestId("ai-gateway-usage-model-cache-hit");
    expect(modelCacheHitCell).toHaveTextContent("80%");
    expect(modelCacheHitCell).not.toHaveTextContent("25%");
    // 模型行覆盖计数为 有效请求数 / 成功请求数
    expect(modelRow).toHaveTextContent(/5\s*\/\s*5/);

    const providerRow = within(modelTable).getByTestId("ai-gateway-usage-provider-row");
    const providerCacheHitCell = screen.getByTestId("ai-gateway-usage-provider-cache-hit");
    expect(providerCacheHitCell).toHaveTextContent("80%");
    expect(providerCacheHitCell).not.toHaveTextContent("25%");
    expect(providerRow).toHaveTextContent(/5\s*\/\s*5/);
  });

  it("无有效分母时命中率显示破折号且覆盖为 0 / 成功请求数，绝不显示 0%", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        // 总请求 5 条（含失败），其中成功 3 条，但没有任何有效缓存分母。
        request_count: 5,
        successful_request_count: 3,
        cache_hit_tokens: 0,
        cache_eligible_tokens: 0,
        cache_hit_rate_percent: null,
        cache_rate_eligible_count: 0,
        total_tokens: 30,
        models: [
          {
            local_model: "legacy-only",
            request_count: 5,
            input_tokens: 10,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 20,
            total_tokens: 30,
            amounts: { USD: 0, CNY: 0 },
            unpriced_count: 0,
            successful_request_count: 3,
            cache_hit_tokens: 0,
            cache_eligible_tokens: 0,
            cache_hit_rate_percent: null,
            cache_rate_eligible_count: 0,
            providers: [
              {
                provider_id: "p-legacy",
                provider_name: "Legacy Provider",
                request_count: 5,
                input_tokens: 10,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 20,
                total_tokens: 30,
                amounts: { USD: 0, CNY: 0 },
                unpriced_count: 0,
                successful_request_count: 3,
                cache_hit_tokens: 0,
                cache_eligible_tokens: 0,
                cache_hit_rate_percent: null,
                cache_rate_eligible_count: 0,
              },
            ],
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const cacheHitCard = await screen.findByTestId("ai-gateway-usage-card-cache-hit");
    expect(cacheHitCard).toHaveTextContent("—");
    expect(cacheHitCard).not.toHaveTextContent("0%");
    expect(cacheHitCard).toHaveTextContent(/0\s*\/\s*3/);
    expect(cacheHitCard).not.toHaveTextContent(/0\s*\/\s*5/);

    const modelTable = await screen.findByTestId("ai-gateway-usage-models");
    const modelRow = within(modelTable).getByTestId("ai-gateway-usage-model-row");
    const modelCacheHitCell = within(modelRow).getByTestId(
      "ai-gateway-usage-model-cache-hit",
    );
    expect(modelCacheHitCell).toHaveTextContent("—");
    expect(modelCacheHitCell).not.toHaveTextContent("0%");
    expect(modelRow).toHaveTextContent(/0\s*\/\s*3/);
    expect(modelRow).not.toHaveTextContent(/0\s*\/\s*5/);

    const providerRow = within(modelTable).getByTestId(
      "ai-gateway-usage-provider-row",
    );
    const providerCacheHitCell = within(providerRow).getByTestId(
      "ai-gateway-usage-provider-cache-hit",
    );
    expect(providerCacheHitCell).toHaveTextContent("—");
    expect(providerCacheHitCell).not.toHaveTextContent("0%");
    expect(providerRow).toHaveTextContent(/0\s*\/\s*3/);
    expect(providerRow).not.toHaveTextContent(/0\s*\/\s*5/);
  });

  it("后端合法的 0.0 显示为 0% 且与无数据的破折号可区分", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 2,
        successful_request_count: 2,
        total_tokens: 1000,
        input_tokens: 1000,
        cache_read_tokens: 0,
        cache_hit_tokens: 0,
        cache_eligible_tokens: 1000,
        cache_hit_rate_percent: 0,
        cache_rate_eligible_count: 2,
        models: [
          {
            local_model: "uncached-model",
            request_count: 2,
            input_tokens: 1000,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 0,
            total_tokens: 1000,
            amounts: { USD: 0, CNY: 0 },
            unpriced_count: 0,
            cache_hit_tokens: 0,
            cache_eligible_tokens: 1000,
            cache_hit_rate_percent: 0,
            cache_rate_eligible_count: 2,
            successful_request_count: 2,
            providers: [
              {
                provider_id: "p-uncached",
                provider_name: "Uncached Provider",
                request_count: 2,
                input_tokens: 1000,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 0,
                total_tokens: 1000,
                amounts: { USD: 0, CNY: 0 },
                unpriced_count: 0,
                cache_hit_tokens: 0,
                cache_eligible_tokens: 1000,
                cache_hit_rate_percent: 0,
                cache_rate_eligible_count: 2,
                successful_request_count: 2,
              },
            ],
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const cacheHitCard = await screen.findByTestId("ai-gateway-usage-card-cache-hit");
    expect(cacheHitCard).toHaveTextContent("0%");
    expect(cacheHitCard).not.toHaveTextContent("—");
    expect(cacheHitCard).toHaveTextContent(/2\s*\/\s*2/);

    const modelTable = await screen.findByTestId("ai-gateway-usage-models");
    const modelCacheHitCell = within(modelTable).getByTestId("ai-gateway-usage-model-cache-hit");
    expect(modelCacheHitCell).toHaveTextContent("0%");
    expect(modelCacheHitCell).not.toHaveTextContent("—");
  });

  it("同一本地模型的多服务商各自展示后端命中率且服务商行保持分离", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 4,
        total_tokens: 1200,
        cache_hit_tokens: 750,
        cache_eligible_tokens: 1000,
        cache_hit_rate_percent: 75,
        cache_rate_eligible_count: 2,
        successful_request_count: 2,
        models: [
          {
            local_model: "shared-local-model",
            request_count: 4,
            input_tokens: 600,
            cache_read_tokens: 300,
            cache_write_tokens: 0,
            output_tokens: 300,
            total_tokens: 1200,
            amounts: { USD: 0.6, CNY: 0 },
            unpriced_count: 0,
            // 模型汇总由后端 token 加权得出 75%；旧公式会得到 300 / (600 + 300) ≈ 33%。
            cache_hit_tokens: 750,
            cache_eligible_tokens: 1000,
            cache_hit_rate_percent: 75,
            cache_rate_eligible_count: 2,
            successful_request_count: 2,
            providers: [
              {
                provider_id: "p-openai",
                provider_name: "OpenAI Compatible",
                request_count: 2,
                input_tokens: 300,
                cache_read_tokens: 100,
                cache_write_tokens: 0,
                output_tokens: 150,
                total_tokens: 600,
                amounts: { USD: 0.3, CNY: 0 },
                unpriced_count: 0,
                // 旧公式会得到 100 / (300 + 100) = 25%；后端为 80%。
                cache_hit_tokens: 400,
                cache_eligible_tokens: 500,
                cache_hit_rate_percent: 80,
                cache_rate_eligible_count: 1,
                successful_request_count: 1,
              },
              {
                provider_id: "p-anthropic",
                provider_name: "Anthropic Compatible",
                request_count: 2,
                input_tokens: 300,
                cache_read_tokens: 200,
                cache_write_tokens: 0,
                output_tokens: 150,
                total_tokens: 600,
                amounts: { USD: 0.3, CNY: 0 },
                unpriced_count: 0,
                // 旧公式会得到 200 / (300 + 200) = 40%；后端为 70%。
                cache_hit_tokens: 350,
                cache_eligible_tokens: 500,
                cache_hit_rate_percent: 70,
                cache_rate_eligible_count: 1,
                successful_request_count: 1,
              },
            ],
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const modelTable = await screen.findByTestId("ai-gateway-usage-models");

    const modelRow = within(modelTable).getByTestId("ai-gateway-usage-model-row");
    expect(modelRow).toHaveTextContent("shared-local-model");
    const modelCacheHitCell = within(modelRow).getByTestId(
      "ai-gateway-usage-model-cache-hit",
    );
    expect(modelCacheHitCell).toHaveTextContent("75%");
    expect(modelCacheHitCell).not.toHaveTextContent("33%");
    expect(modelRow).toHaveTextContent(/2\s*\/\s*2/);

    const providerRows = within(modelTable).getAllByTestId(
      "ai-gateway-usage-provider-row",
    );
    expect(providerRows).toHaveLength(2);
    expect(providerRows[0]).toHaveTextContent("OpenAI Compatible");
    expect(providerRows[1]).toHaveTextContent("Anthropic Compatible");
    expect(providerRows[0].textContent).not.toEqual(providerRows[1].textContent);

    const providerCacheHitCells = within(modelTable).getAllByTestId(
      "ai-gateway-usage-provider-cache-hit",
    );
    expect(providerCacheHitCells).toHaveLength(2);
    expect(providerCacheHitCells[0]).toHaveTextContent("80%");
    expect(providerCacheHitCells[0]).not.toHaveTextContent("25%");
    expect(providerCacheHitCells[1]).toHaveTextContent("70%");
    expect(providerCacheHitCells[1]).not.toHaveTextContent("40%");
    expect(providerRows[0]).toHaveTextContent(/1\s*\/\s*1/);
    expect(providerRows[1]).toHaveTextContent(/1\s*\/\s*1/);
  });

  it("中文环境命中率指标名称为 Token 缓存命中率", async () => {
    await i18n.changeLanguage("zh");
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 2,
        cache_hit_tokens: 50,
        cache_eligible_tokens: 100,
        cache_hit_rate_percent: 50,
        cache_rate_eligible_count: 2,
        successful_request_count: 2,
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const cacheHitCard = await screen.findByTestId("ai-gateway-usage-card-cache-hit");
    expect(cacheHitCard).toHaveTextContent("Token 缓存命中率");
    expect(cacheHitCard).not.toHaveTextContent("平均缓存命中率");
    expect(cacheHitCard).toHaveTextContent("50%");
  });

  it("脏数据中空服务商行不渲染，含数据的真实服务商行仍保留", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 3,
        total_tokens: 32,
        models: [
          {
            // 旧库脏数据：真实服务商行与 provider_id=''/provider_name='' 的空白行并存。
            local_model: "local-good",
            request_count: 2,
            input_tokens: 10,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 20,
            total_tokens: 30,
            amounts: { USD: 0.1, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 2 }),
            providers: [
              {
                provider_id: "prov-a",
                provider_name: "Provider A",
                request_count: 2,
                input_tokens: 10,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 20,
                total_tokens: 30,
                amounts: { USD: 0.1, CNY: 0 },
                unpriced_count: 0,
                ...cacheAccounting({ successful_request_count: 2 }),
              },
              {
                provider_id: "",
                provider_name: "",
                request_count: 0,
                input_tokens: 0,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 0,
                total_tokens: 0,
                amounts: { USD: 0, CNY: 0 },
                unpriced_count: 0,
                ...cacheAccounting(),
              },
            ],
          },
          {
            // 仅有空白服务商行的模型：模型行本身有数据，不能被过滤掉。
            local_model: "local-dirty-only",
            request_count: 1,
            input_tokens: 1,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 1,
            total_tokens: 2,
            amounts: { USD: 0, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 1 }),
            providers: [
              {
                provider_id: "",
                provider_name: "",
                request_count: 1,
                input_tokens: 1,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 1,
                total_tokens: 2,
                amounts: { USD: 0, CNY: 0 },
                unpriced_count: 0,
                ...cacheAccounting({ successful_request_count: 1 }),
              },
            ],
          },
        ],
      });
    });

    renderWithProviders(<UsageStatsPanel />);

    const modelTable = await screen.findByTestId("ai-gateway-usage-models");
    // 含数据的模型行全部保留，空白服务商行不得把它一起隐藏。
    expect(
      within(modelTable).getAllByTestId("ai-gateway-usage-model-row"),
    ).toHaveLength(2);
    expect(within(modelTable).getByText("local-dirty-only")).toBeInTheDocument();

    // 只保留 prov-a 这一条真实服务商行，空 provider 行不渲染。
    const providerRows = within(modelTable).queryAllByTestId(
      "ai-gateway-usage-provider-row",
    );
    expect(providerRows).toHaveLength(1);
    expect(providerRows[0]).toHaveTextContent("Provider A");
  });

  it("被取代的范围响应最后返回时不能覆盖当前范围的数据", async () => {
    const first = deferred<UsageStats>();
    const second = deferred<UsageStats>();
    let calls = 0;
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      calls += 1;
      return calls === 1 ? first.promise : second.promise;
    });

    const user = userEvent.setup();
    renderWithProviders(<UsageStatsPanel />);
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("ai_gateway_usage_stats", {
        range: "today",
      }),
    );

    await user.click(screen.getByTestId("ai-gateway-usage-range-trigger"));
    await user.click(screen.getByRole("option", { name: "7d" }));
    await waitFor(() => expect(calls).toBe(2));

    await act(async () => {
      second.resolve(metrics({ request_count: 2 }));
    });
    const requestsCard = await screen.findByTestId(
      "ai-gateway-usage-card-requests",
    );
    await waitFor(() =>
      expect(within(requestsCard).getByText("2")).toBeInTheDocument(),
    );

    // The superseded today response resolves last and must be ignored.
    await act(async () => {
      first.resolve(metrics({ request_count: 1 }));
    });
    await waitFor(() =>
      expect(within(requestsCard).getByText("2")).toBeInTheDocument(),
    );
    expect(within(requestsCard).queryByText("1")).not.toBeInTheDocument();
  });

  it("已访问但未激活时，无关父级重渲染不重复构造数字格式化器", async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 1_234_567,
        total_tokens: 1_234_567,
        input_tokens: 2_345,
        output_tokens: 3_456,
        cache_read_tokens: 4_567,
        amounts: { USD: 12.3456, CNY: 0 },
      });
    });

    renderWithProviders(<InactivePanelHost />);
    await screen.findByTestId("ai-gateway-usage-card-requests");

    fireEvent.click(screen.getByRole("button", { name: "toggle-active" }));
    await act(async () => {
      await Promise.resolve();
    });

    const formatterSpy = vi.spyOn(Intl, "NumberFormat");
    fireEvent.click(screen.getByRole("button", { name: "unrelated-rerender" }));
    await act(async () => {
      await Promise.resolve();
    });

    expect(formatterSpy).not.toHaveBeenCalled();
  });

  it("支持在按模型与按服务商之间切换，按服务商默认仅展示上游服务商列表中的服务商", async () => {
    const user = userEvent.setup();
    const mockProviders: GatewayUpstreamProvider[] = [
      {
        id: "active-provider-1",
        name: "Active Provider One",
        base_url: "https://example.com",
        default_model: null,
        mappings: [],
        enabled: true,
      },
      {
        id: "active-provider-2",
        name: "Active Provider Two",
        base_url: "https://example.com",
        default_model: null,
        mappings: [],
        enabled: true,
      },
    ];

    invokeMock.mockImplementation(async (command: string) => {
      if (command === "ai_gateway_usage_stats") {
        return metrics({
          request_count: 30,
          total_tokens: 3000,
          models: [
            {
              local_model: "gpt-4o",
              request_count: 20,
              input_tokens: 1000,
              cache_read_tokens: 0,
              cache_write_tokens: 0,
              output_tokens: 1000,
              total_tokens: 2000,
              amounts: { USD: 0.05, CNY: 0 },
              unpriced_count: 0,
              ...cacheAccounting({ successful_request_count: 20 }),
              providers: [
                {
                  provider_id: "active-provider-1",
                  provider_name: "Active Provider One",
                  request_count: 20,
                  input_tokens: 1000,
                  cache_read_tokens: 0,
                  cache_write_tokens: 0,
                  output_tokens: 1000,
                  total_tokens: 2000,
                  amounts: { USD: 0.05, CNY: 0 },
                  unpriced_count: 0,
                  ...cacheAccounting({ successful_request_count: 20 }),
                },
              ],
            },
            {
              local_model: "claude-3-5-sonnet",
              request_count: 10,
              input_tokens: 500,
              cache_read_tokens: 0,
              cache_write_tokens: 0,
              output_tokens: 500,
              total_tokens: 1000,
              amounts: { USD: 0.03, CNY: 0 },
              unpriced_count: 0,
              ...cacheAccounting({ successful_request_count: 10 }),
              providers: [
                {
                  provider_id: "deleted-provider",
                  provider_name: "Deleted Provider History",
                  request_count: 10,
                  input_tokens: 500,
                  cache_read_tokens: 0,
                  cache_write_tokens: 0,
                  output_tokens: 500,
                  total_tokens: 1000,
                  amounts: { USD: 0.03, CNY: 0 },
                  unpriced_count: 0,
                  ...cacheAccounting({ successful_request_count: 10 }),
                },
              ],
            },
          ],
          providers: [
            {
              provider_id: "active-provider-1",
              provider_name: "Active Provider One",
              request_count: 20,
              input_tokens: 1000,
              cache_read_tokens: 0,
              cache_write_tokens: 0,
              output_tokens: 1000,
              total_tokens: 2000,
              amounts: { USD: 0.05, CNY: 0 },
              unpriced_count: 0,
              ...cacheAccounting({ successful_request_count: 20 }),
              models: [
                {
                  local_model: "gpt-4o",
                  request_count: 20,
                  input_tokens: 1000,
                  cache_read_tokens: 0,
                  cache_write_tokens: 0,
                  output_tokens: 1000,
                  total_tokens: 2000,
                  amounts: { USD: 0.05, CNY: 0 },
                  unpriced_count: 0,
                  ...cacheAccounting({ successful_request_count: 20 }),
                },
              ],
            },
            {
              provider_id: "deleted-provider",
              provider_name: "Deleted Provider History",
              request_count: 10,
              input_tokens: 500,
              cache_read_tokens: 0,
              cache_write_tokens: 0,
              output_tokens: 500,
              total_tokens: 1000,
              amounts: { USD: 0.03, CNY: 0 },
              unpriced_count: 0,
              ...cacheAccounting({ successful_request_count: 10 }),
              models: [
                {
                  local_model: "claude-3-5-sonnet",
                  request_count: 10,
                  input_tokens: 500,
                  cache_read_tokens: 0,
                  cache_write_tokens: 0,
                  output_tokens: 500,
                  total_tokens: 1000,
                  amounts: { USD: 0.03, CNY: 0 },
                  unpriced_count: 0,
                  ...cacheAccounting({ successful_request_count: 10 }),
                },
              ],
            },
          ],
        });
      }
      return null;
    });

    renderWithProviders(<UsageStatsPanel providers={mockProviders} />);

    // 默认展示模型表格，复选框不存在
    expect(await screen.findByTestId("ai-gateway-usage-models")).toBeInTheDocument();
    expect(
      screen.queryByTestId("ai-gateway-usage-toggle-deleted-providers"),
    ).not.toBeInTheDocument();

    // 切换到服务商维度
    const providerDimBtn = screen.getByTestId("ai-gateway-usage-dimension-provider");
    await user.click(providerDimBtn);

    // 服务商表格展示，模型表格隐藏
    expect(screen.queryByTestId("ai-gateway-usage-models")).not.toBeInTheDocument();
    const providerTable = await screen.findByTestId("ai-gateway-usage-providers-table");
    expect(providerTable).toBeInTheDocument();

    // 复选框出现且默认未勾选
    const toggleLabel = screen.getByTestId("ai-gateway-usage-toggle-deleted-providers");
    expect(toggleLabel).toBeInTheDocument();
    const checkbox = within(toggleLabel).getByRole("checkbox");
    expect(checkbox).not.toBeChecked();

    // 默认仅展示 active-provider-1，不展示已删除服务商 deleted-provider
    const initialRows = within(providerTable).getAllByTestId(
      "ai-gateway-usage-provider-dim-row",
    );
    expect(initialRows).toHaveLength(1);
    expect(initialRows[0]).toHaveTextContent("Active Provider One");
    expect(within(providerTable).queryByText("Deleted Provider History")).not.toBeInTheDocument();
    expect(
      within(providerTable).queryByTestId("ai-gateway-usage-provider-deleted-badge"),
    ).not.toBeInTheDocument();

    // 服务商下展开展示模型行
    const modelRow = within(providerTable).getByTestId(
      "ai-gateway-usage-provider-dim-model-row",
    );
    expect(modelRow).toHaveTextContent("gpt-4o");

    // 勾选复选框：新增显示已删除服务商
    await user.click(checkbox);
    expect(checkbox).toBeChecked();

    const afterCheckedRows = within(providerTable).getAllByTestId(
      "ai-gateway-usage-provider-dim-row",
    );
    expect(afterCheckedRows).toHaveLength(2);
    expect(within(providerTable).getByText("Deleted Provider History")).toBeInTheDocument();

    // 已删除服务商展示 Deleted 徽章
    const deletedBadge = within(providerTable).getByTestId(
      "ai-gateway-usage-provider-deleted-badge",
    );
    expect(deletedBadge).toHaveTextContent("Deleted");

    // 再次取消勾选：已删除服务商隐藏
    await user.click(checkbox);
    expect(checkbox).not.toBeChecked();
    expect(within(providerTable).queryByText("Deleted Provider History")).not.toBeInTheDocument();
  });

  it("中文环境下服务商维度文案与已删除标签正确展示", async () => {
    const user = userEvent.setup();
    await i18n.changeLanguage("zh");

    invokeMock.mockImplementation(async (command: string) => {
      if (command === "ai_gateway_usage_stats") {
        return metrics({
          request_count: 10,
          total_tokens: 1000,
          models: [
            {
              local_model: "gpt-4o",
              request_count: 10,
              input_tokens: 500,
              cache_read_tokens: 0,
              cache_write_tokens: 0,
              output_tokens: 500,
              total_tokens: 1000,
              amounts: { USD: 0.02, CNY: 0 },
              unpriced_count: 0,
              ...cacheAccounting({ successful_request_count: 10 }),
              providers: [
                {
                  provider_id: "del-p",
                  provider_name: "已删除的老服务商",
                  request_count: 10,
                  input_tokens: 500,
                  cache_read_tokens: 0,
                  cache_write_tokens: 0,
                  output_tokens: 500,
                  total_tokens: 1000,
                  amounts: { USD: 0.02, CNY: 0 },
                  unpriced_count: 0,
                  ...cacheAccounting({ successful_request_count: 10 }),
                },
              ],
            },
          ],
        });
      }
      return null;
    });

    renderWithProviders(<UsageStatsPanel providers={[]} />);

    // 切换到按服务商
    const providerDimBtn = await screen.findByTestId("ai-gateway-usage-dimension-provider");
    expect(providerDimBtn).toHaveTextContent("按服务商");
    expect(screen.getByTestId("ai-gateway-usage-dimension-model")).toHaveTextContent("按模型");
    await user.click(providerDimBtn);

    // 未勾选已删除时，由于 activeProviders 为空，展示空提示
    expect(
      screen.getByTestId("ai-gateway-usage-providers-empty"),
    ).toHaveTextContent("该范围内暂无服务商用量记录。");

    // 复选框中文展示
    const toggleLabel = screen.getByTestId("ai-gateway-usage-toggle-deleted-providers");
    expect(toggleLabel).toHaveTextContent("显示已删除服务商");

    // 勾选显示已删除服务商
    await user.click(within(toggleLabel).getByRole("checkbox"));

    const providerTable = await screen.findByTestId("ai-gateway-usage-providers-table");
    expect(providerTable).toBeInTheDocument();
    expect(within(providerTable).getByText("已删除的老服务商")).toBeInTheDocument();

    const providerHeaders = within(providerTable).getAllByRole("columnheader");
    expect(providerHeaders.map((h) => h.textContent?.trim())).toEqual([
      "服务商",
      "请求数",
      "Tokens",
      "输入",
      "缓存（读）",
      "输出",
      "Token 缓存命中率",
      "花费",
    ]);

    const providerRow = within(providerTable).getByTestId("ai-gateway-usage-provider-dim-row");
    const providerCells = within(providerRow).getAllByRole("cell");
    expect(providerCells[1]).toHaveTextContent("10"); // 请求数
    expect(providerCells[2]).toHaveTextContent("1,000"); // Tokens
    expect(providerCells[3]).toHaveTextContent("500"); // 输入
    expect(providerCells[4]).toHaveTextContent("0"); // 缓存(读)
    expect(providerCells[5]).toHaveTextContent("500"); // 输出

    const deletedBadge = within(providerTable).getByTestId(
      "ai-gateway-usage-provider-deleted-badge",
    );
    expect(deletedBadge).toHaveTextContent("已删除");
  });
});



describe("UsageStatsPanel 多币种", () => {
  beforeEach(async () => {
    resetTauriMocks();
    await i18n.changeLanguage("en");
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("总额、分桶、模型与服务商行并排展示 USD/CNY，花费趋势与峰值分币种处理", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation(async (command: string) => {
      if (command !== "ai_gateway_usage_stats") {
        throw new Error(`Unhandled command: ${command}`);
      }
      return metrics({
        request_count: 4,
        total_tokens: 200,
        amounts: { USD: 1.2345, CNY: 5.6789 },
        granularity: "day",
        buckets: [
          {
            label: "2026-09-19",
            request_count: 2,
            input_tokens: 50,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 50,
            total_tokens: 100,
            amounts: { USD: 2, CNY: 1 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 2 }),
          },
          {
            label: "2026-09-20",
            request_count: 2,
            input_tokens: 50,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 50,
            total_tokens: 100,
            amounts: { USD: 0.5, CNY: 10 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 2 }),
          },
        ],
        models: [
          {
            local_model: "model-a",
            request_count: 2,
            input_tokens: 50,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 50,
            total_tokens: 100,
            amounts: { USD: 1.2, CNY: 0 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 2 }),
            providers: [
              {
                provider_id: "p1",
                provider_name: "Provider One",
                request_count: 2,
                input_tokens: 50,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 50,
                total_tokens: 100,
                amounts: { USD: 1.2, CNY: 0 },
                unpriced_count: 0,
                ...cacheAccounting({ successful_request_count: 2 }),
              },
            ],
          },
          {
            local_model: "model-b",
            request_count: 2,
            input_tokens: 50,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 50,
            total_tokens: 100,
            amounts: { USD: 0, CNY: 5.6 },
            unpriced_count: 0,
            ...cacheAccounting({ successful_request_count: 2 }),
            providers: [
              {
                provider_id: "p1",
                provider_name: "Provider One",
                request_count: 2,
                input_tokens: 50,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 50,
                total_tokens: 100,
                amounts: { USD: 0, CNY: 5.6 },
                unpriced_count: 0,
                ...cacheAccounting({ successful_request_count: 2 }),
              },
            ],
          },
        ],
      });
    });

    renderWithProviders(
      <UsageStatsPanel
        providers={[
          {
            id: "p1",
            name: "Provider One",
            base_url: "https://example.com",
            default_model: null,
            mappings: [],
            enabled: true,
          },
        ]}
      />,
    );

    expect(await screen.findByTestId("ai-gateway-usage-card-cost")).toHaveTextContent(
      "$1.2345 · ¥5.6789",
    );

    const bucketTable = screen.getByTestId("ai-gateway-usage-buckets");
    const bucketRow = within(bucketTable).getAllByTestId(
      "ai-gateway-usage-bucket-row",
    )[0];
    const bucketCells = within(bucketRow).getAllByRole("cell");
    expect(bucketCells[bucketCells.length - 1]).toHaveTextContent(
      "$2.0000 · ¥1.0000",
    );

    const modelTable = screen.getByTestId("ai-gateway-usage-models");
    const modelRows = within(modelTable).getAllByTestId(
      "ai-gateway-usage-model-row",
    );
    const lastCell = (row: HTMLElement) =>
      within(row).getAllByRole("cell").slice(-1)[0];
    expect(lastCell(modelRows[0])).toHaveTextContent("$1.2000");
    expect(lastCell(modelRows[1])).toHaveTextContent("¥5.6000");

    await user.click(screen.getByTestId("ai-gateway-trend-view-cost"));
    const bars = screen.getAllByTestId("ai-gateway-usage-trend-bar");
    expect(bars).toHaveLength(4);
    const firstDayUsd = bars.find(
      (bar) =>
        bar.getAttribute("data-currency") === "USD" &&
        bar.getAttribute("aria-label")?.startsWith("2026-09-19"),
    );
    expect(firstDayUsd).toBeTruthy();
    expect(firstDayUsd!.getAttribute("aria-label")).toContain("$2.0000");
    expect(firstDayUsd!.getAttribute("title")).toContain("$2.0000 · ¥1.0000");
    const secondDayCny = bars.find(
      (bar) =>
        bar.getAttribute("data-currency") === "CNY" &&
        bar.getAttribute("aria-label")?.startsWith("2026-09-20"),
    );
    expect(secondDayCny).toBeTruthy();
    expect(secondDayCny!.getAttribute("aria-label")).toContain("¥10.0000");

    const peakBadge = screen.getByTestId("ai-gateway-usage-peak-badge");
    expect(peakBadge).toHaveTextContent("USD 2026-09-19 $2.0000");
    expect(peakBadge).toHaveTextContent("CNY 2026-09-20 ¥10.0000");

    await user.click(screen.getByTestId("ai-gateway-usage-dimension-provider"));
    const providerTable = await screen.findByTestId(
      "ai-gateway-usage-providers-table",
    );
    const providerRow = within(providerTable).getByTestId(
      "ai-gateway-usage-provider-dim-row",
    );
    const providerCells = within(providerRow).getAllByRole("cell");
    expect(providerCells[providerCells.length - 1]).toHaveTextContent(
      "$1.2000 · ¥5.6000",
    );
  });
});
