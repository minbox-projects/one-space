import { act, fireEvent, screen, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { ConfirmDialogProvider } from "@/components/ConfirmDialogProvider";
import { ToastProvider } from "@/components/ToastProvider";
import type {
  GatewayModelPool,
  GatewayUpstreamProvider,
} from "@/lib/aiGateway";
import { AI_GATEWAY_DEFAULT_PORT } from "@/lib/aiGateway";
import { renderWithProviders } from "@/test/mocks/render";
import { resetTauriMocks } from "@/test/mocks/tauri";
import { ModelListPanel } from "./ModelListPanel";

function makeProvider(
  overrides: Partial<GatewayUpstreamProvider> = {},
): GatewayUpstreamProvider {
  return {
    id: "provider-1",
    name: "Provider 1",
    base_url: "https://api.example.com",
    keys: [
      {
        id: "k1",
        name: "Default",
        value: "********",
        enabled: true,
        auto_marked: false,
        failure_kind: null,
        marked_at: null,
        reason: null,
      },
    ],
    default_model: null,
    mappings: [],
    enabled: true,
    ...overrides,
  } as unknown as GatewayUpstreamProvider;
}

function renderPanel(
  providers: GatewayUpstreamProvider[],
  onNavigateProviders?: () => void,
  port?: number,
) {
  return renderWithProviders(
    <ModelListPanel
      providers={providers}
      port={port}
      onNavigateProviders={onNavigateProviders}
    />,
  );
}

function rerenderPanel(
  rerender: ReturnType<typeof renderPanel>["rerender"],
  providers: GatewayUpstreamProvider[],
) {
  rerender(
    <ToastProvider>
      <ConfirmDialogProvider>
        <ModelListPanel providers={providers} />
      </ConfirmDialogProvider>
    </ToastProvider>,
  );
}

function searchBox(): HTMLInputElement {
  return screen.getByTestId("ai-gateway-model-list-search") as HTMLInputElement;
}

function rowModels(): Array<string | null> {
  return screen
    .queryAllByTestId("ai-gateway-model-list-row")
    .map((row) => row.getAttribute("data-model"));
}

describe("ModelListPanel 本地模型列表", () => {
  beforeEach(async () => {
    resetTauriMocks();
    await i18n.changeLanguage("en");
  });

  it("渲染三列模型 ID、模型名称与上游来源，且不再显示默认模型", () => {
    renderPanel([
      makeProvider({
        id: "p1",
        name: "Provider 1",
        default_model: "fallback-default",
        mappings: [{ local_model: "gpt-4o", upstream_model: "gpt-4o-2024" }],
      }),
    ]);

    expect(screen.getByTestId("ai-gateway-model-list-table")).toBeInTheDocument();

    const rows = screen.getAllByTestId("ai-gateway-model-list-row");
    expect(rows).toHaveLength(1);
    const row = rows[0];
    expect(row).toHaveAttribute("data-model", "gpt-4o");
    expect(within(row).getByTestId("ai-gateway-model-list-id").textContent).toBe(
      "gpt-4o",
    );
    expect(within(row).getByTestId("ai-gateway-model-list-name").textContent).toBe(
      "gpt-4o-2024",
    );

    const upstreams = within(row).getAllByTestId(
      "ai-gateway-model-list-upstream",
    );
    expect(upstreams).toHaveLength(1);

    const mappingEntry = upstreams[0];
    expect(mappingEntry).toHaveAttribute("data-default", "false");
    expect(
      within(mappingEntry).getByTestId(
        "ai-gateway-model-list-upstream-provider",
      ).textContent,
    ).toBe("Provider 1");
    expect(
      within(mappingEntry).getByTestId("ai-gateway-model-list-upstream-model")
        .textContent,
    ).toBe("gpt-4o-2024");
    expect(
      within(mappingEntry).queryByTestId(
        "ai-gateway-model-list-upstream-default",
      ),
    ).not.toBeInTheDocument();
  });

  it("同一本地模型被两个服务商映射时只渲染一行并按聚合顺序列出全部上游来源", () => {
    renderPanel([
      makeProvider({
        id: "pa",
        name: "Provider A",
        mappings: [
          { local_model: "shared-model", upstream_model: "upstream-a" },
        ],
      }),
      makeProvider({
        id: "pb",
        name: "Provider B",
        mappings: [
          { local_model: "shared-model", upstream_model: "upstream-b" },
        ],
      }),
    ]);

    const rows = screen.getAllByTestId("ai-gateway-model-list-row");
    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveAttribute("data-model", "shared-model");

    const upstreams = within(rows[0]).getAllByTestId(
      "ai-gateway-model-list-upstream",
    );
    expect(upstreams).toHaveLength(2);
    expect(
      upstreams.map(
        (entry) =>
          within(entry).getByTestId(
            "ai-gateway-model-list-upstream-provider",
          ).textContent,
      ),
    ).toEqual(["Provider A", "Provider B"]);
    expect(
      upstreams.map(
        (entry) =>
          within(entry).getByTestId(
            "ai-gateway-model-list-upstream-model",
          ).textContent,
      ),
    ).toEqual(["upstream-a", "upstream-b"]);
  });

  it("模型名称优先取映射 display_name 并去除首尾空白，不包含未映射的默认模型", () => {
    renderPanel([
      makeProvider({
        default_model: "default-only",
        mappings: [
          {
            local_model: "mapped-model",
            upstream_model: "upstream-mapped",
            display_name: "  Friendly  ",
          },
        ],
      }),
    ]);

    const rows = screen.getAllByTestId("ai-gateway-model-list-row");
    expect(rows).toHaveLength(1);

    const mapped = rows[0];
    expect(mapped).toHaveAttribute("data-model", "mapped-model");
    expect(
      within(mapped).getByTestId("ai-gateway-model-list-name").textContent,
    ).toBe("Friendly");
    expect(rowModels()).not.toContain("default-only");
  });

  it("启用且未自动禁用的映射才产生行", () => {
    renderPanel([
      makeProvider({
        id: "p-disabled",
        name: "Disabled provider",
        enabled: false,
        default_model: "disabled-default",
        mappings: [
          { local_model: "disabled-mapping", upstream_model: "up-disabled" },
        ],
      }),
      makeProvider({
        id: "p-auto",
        name: "Enabled provider with mapping",
        default_model: "auto-default",
        mappings: [{ local_model: "auto-mapping", upstream_model: "up-auto" }],
      }),
      makeProvider({
        id: "p-keep",
        name: "Keeper",
        default_model: null,
        mappings: [
          { local_model: "keep", upstream_model: "up-keep" },
          { local_model: "auto-row", upstream_model: "up-auto-row", auto_disabled: true },
          {
            local_model: "disabled-only",
            upstream_model: "up-disabled-only",
            enabled: false,
          },
        ],
      }),
    ]);

    // p-disabled（服务商禁用）不产出行；p-auto（服务商启用且行健康）产出行；p-keep 的 auto 行被跳过
    expect(rowModels()).toEqual(["auto-mapping", "keep"]);
    expect(screen.queryByTestId("ai-gateway-model-list-empty")).not.toBeInTheDocument();
  });

  it("providers 变更后重新启用的服务商行立即出现", () => {
    const disabledProvider = makeProvider({
      id: "p-late",
      name: "Late provider",
      enabled: false,
      default_model: "late-fallback",
      mappings: [{ local_model: "late-model", upstream_model: "up-late" }],
    });

    const { rerender } = renderPanel([disabledProvider]);
    expect(
      screen.getByTestId("ai-gateway-model-list-empty"),
    ).toBeInTheDocument();
    expect(rowModels()).toEqual([]);

    rerenderPanel(rerender, [
      { ...disabledProvider, enabled: true },
    ]);

    const rows = screen.getAllByTestId("ai-gateway-model-list-row");
    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveAttribute("data-model", "late-model");
    expect(
      screen.queryByTestId("ai-gateway-model-list-empty"),
    ).not.toBeInTheDocument();
  });

  it("搜索仅按模型 ID 与名称做大小写不敏感的子串匹配，上游字段与清空查询行为正确", () => {
    renderPanel([
      makeProvider({
        name: "Provider 1",
        mappings: [
          {
            local_model: "gpt-4o",
            upstream_model: "gpt-4o-2024",
            display_name: "GPT-4o",
          },
        ],
      }),
    ]);

    const upstreamText =
      screen
        .getByTestId("ai-gateway-model-list-upstreams")
        .textContent ?? "";
    expect(upstreamText).toContain("Provider 1");
    expect(upstreamText).toContain("gpt-4o-2024");

    const input = searchBox();

    fireEvent.change(input, { target: { value: "gpt" } });
    expect(rowModels()).toEqual(["gpt-4o"]);

    fireEvent.change(input, { target: { value: "4O" } });
    expect(rowModels()).toEqual(["gpt-4o"]);

    fireEvent.change(input, { target: { value: "pt-4" } });
    expect(rowModels()).toEqual(["gpt-4o"]);

    fireEvent.change(input, { target: { value: "Provider 1" } });
    expect(rowModels()).toEqual([]);
    expect(
      screen.getByTestId("ai-gateway-model-list-no-match"),
    ).toBeInTheDocument();

    fireEvent.change(input, { target: { value: "gpt-4o-2024" } });
    expect(rowModels()).toEqual([]);
    expect(
      screen.getByTestId("ai-gateway-model-list-no-match"),
    ).toBeInTheDocument();

    fireEvent.change(input, { target: { value: "" } });
    expect(rowModels()).toEqual(["gpt-4o"]);
    expect(
      screen.queryByTestId("ai-gateway-model-list-no-match"),
    ).not.toBeInTheDocument();
  });

  it("聚合为空时展示空态且不渲染表格与数据行", () => {
    renderPanel([
      makeProvider({
        enabled: false,
        default_model: "disabled-default",
        mappings: [
          { local_model: "disabled-mapping", upstream_model: "up-disabled" },
        ],
      }),
    ]);

    expect(screen.getByTestId("ai-gateway-model-list-empty")).toBeInTheDocument();
    expect(rowModels()).toEqual([]);
    expect(
      screen.queryByTestId("ai-gateway-model-list-table"),
    ).not.toBeInTheDocument();
  });

  it("非空查询无匹配时展示无匹配态且不渲染数据行，全空白查询展示全部行", () => {
    renderPanel([
      makeProvider({
        mappings: [
          { local_model: "alpha", upstream_model: "up-alpha" },
          { local_model: "beta", upstream_model: "up-beta" },
        ],
      }),
    ]);

    expect(rowModels()).toHaveLength(2);

    fireEvent.change(searchBox(), { target: { value: "zzz" } });
    expect(
      screen.getByTestId("ai-gateway-model-list-no-match"),
    ).toBeInTheDocument();
    expect(rowModels()).toEqual([]);
    expect(
      screen.queryByTestId("ai-gateway-model-list-empty"),
    ).not.toBeInTheDocument();

    fireEvent.change(searchBox(), { target: { value: "   " } });
    expect(
      screen.queryByTestId("ai-gateway-model-list-no-match"),
    ).not.toBeInTheDocument();
    expect(rowModels()).toHaveLength(2);
  });

  it("搜索分别命中模型名称与模型 ID：名称独有与 ID 独有的子串都保留行，仅上游独有的子串不命中", () => {
    renderPanel([
      makeProvider({
        id: "p1",
        name: "Provider 1",
        mappings: [
          {
            local_model: "local-only-model",
            upstream_model: "remote-only-model",
            display_name: "Friendly Label",
          },
        ],
      }),
    ]);

    expect(rowModels()).toEqual(["local-only-model"]);
    expect(
      within(
        screen.getByTestId("ai-gateway-model-list-row"),
      ).getByTestId("ai-gateway-model-list-name").textContent,
    ).toBe("Friendly Label");

    fireEvent.change(searchBox(), { target: { value: "friendly" } });
    expect(rowModels()).toEqual(["local-only-model"]);
    expect(
      screen.queryByTestId("ai-gateway-model-list-no-match"),
    ).not.toBeInTheDocument();

    fireEvent.change(searchBox(), { target: { value: "label" } });
    expect(rowModels()).toEqual(["local-only-model"]);

    fireEvent.change(searchBox(), { target: { value: "local-only" } });
    expect(rowModels()).toEqual(["local-only-model"]);

    fireEvent.change(searchBox(), { target: { value: "remote-only-model" } });
    expect(rowModels()).toEqual([]);
    expect(
      screen.getByTestId("ai-gateway-model-list-no-match"),
    ).toBeInTheDocument();
  });

  it("providers 为空数组时展示空态，不渲染表格且没有任何数据行", () => {
    renderPanel([]);

    expect(
      screen.getByTestId("ai-gateway-model-list-empty"),
    ).toBeInTheDocument();
    expect(
      screen.queryAllByTestId("ai-gateway-model-list-row"),
    ).toHaveLength(0);
    expect(
      screen.queryByTestId("ai-gateway-model-list-table"),
    ).not.toBeInTheDocument();
  });

  it("展示模型列表 API 获取地址并在指定端口时正确计算 URL", () => {
    const { unmount } = renderPanel([]);
    const defaultApiUrl = screen.getByTestId("ai-gateway-model-list-api-url");
    expect(defaultApiUrl.textContent).toBe(
      `http://127.0.0.1:${AI_GATEWAY_DEFAULT_PORT}/v1/models`,
    );
    unmount();

    renderPanel([], undefined, 18888);
    const customApiUrl = screen.getByTestId("ai-gateway-model-list-api-url");
    expect(customApiUrl.textContent).toBe("http://127.0.0.1:18888/v1/models");
  });

  it("点击 API 地址复制按钮调用剪贴板并复制对应的模型列表地址", async () => {
    const writeTextSpy = vi.fn().mockResolvedValue(undefined);
    Object.assign(navigator, {
      clipboard: {
        writeText: writeTextSpy,
      },
    });

    renderPanel([], undefined, 18888);

    const copyBtn = screen.getByTestId("ai-gateway-model-list-copy-api-url-btn");
    expect(copyBtn).toHaveAttribute("aria-label", "Copy models API endpoint");
    await act(async () => {
      fireEvent.click(copyBtn);
    });

    expect(writeTextSpy).toHaveBeenCalledWith(
      "http://127.0.0.1:18888/v1/models",
    );
    expect(
      screen.getByText("Models API endpoint copied to clipboard"),
    ).toBeInTheDocument();
  });

  it("点击复制按钮调用剪贴板并复制对应的 Model ID", async () => {
    const writeTextSpy = vi.fn().mockResolvedValue(undefined);
    Object.assign(navigator, {
      clipboard: {
        writeText: writeTextSpy,
      },
    });

    renderPanel([
      makeProvider({
        mappings: [{ local_model: "test-copy-model", upstream_model: "upstream-1" }],
      }),
    ]);

    const copyBtn = screen.getByTestId("ai-gateway-model-list-copy-btn");
    expect(copyBtn).toBeInTheDocument();
    await act(async () => {
      fireEvent.click(copyBtn);
    });

    expect(writeTextSpy).toHaveBeenCalledWith("test-copy-model");
  });

  it("点击上游模型复制按钮调用剪贴板并复制对应的上游模型 ID", async () => {
    const writeTextSpy = vi.fn().mockResolvedValue(undefined);
    Object.assign(navigator, {
      clipboard: {
        writeText: writeTextSpy,
      },
    });

    renderPanel([
      makeProvider({
        mappings: [
          { local_model: "test-model", upstream_model: "upstream-gpt-4o" },
        ],
      }),
    ]);

    const upstreamCopyBtn = screen.getByTestId(
      "ai-gateway-model-list-upstream-copy-btn",
    );
    expect(upstreamCopyBtn).toBeInTheDocument();
    expect(upstreamCopyBtn).toHaveAttribute(
      "aria-label",
      "Copy upstream model ID",
    );

    await act(async () => {
      fireEvent.click(upstreamCopyBtn);
    });

    expect(writeTextSpy).toHaveBeenCalledWith("upstream-gpt-4o");
  });

  it("多个上游服务商时，每个上游条目的复制按钮分别复制各自的上游模型 ID", async () => {
    const writeTextSpy = vi.fn().mockResolvedValue(undefined);
    Object.assign(navigator, {
      clipboard: {
        writeText: writeTextSpy,
      },
    });

    renderPanel([
      makeProvider({
        id: "p1",
        name: "Provider 1",
        mappings: [
          { local_model: "shared-model", upstream_model: "upstream-first" },
        ],
      }),
      makeProvider({
        id: "p2",
        name: "Provider 2",
        mappings: [
          { local_model: "shared-model", upstream_model: "upstream-second" },
        ],
      }),
    ]);

    const upstreamCopyBtns = screen.getAllByTestId(
      "ai-gateway-model-list-upstream-copy-btn",
    );
    expect(upstreamCopyBtns).toHaveLength(2);

    await act(async () => {
      fireEvent.click(upstreamCopyBtns[0]);
    });
    expect(writeTextSpy).toHaveBeenLastCalledWith("upstream-first");

    await act(async () => {
      fireEvent.click(upstreamCopyBtns[1]);
    });
    expect(writeTextSpy).toHaveBeenLastCalledWith("upstream-second");
  });

  it("支持按服务商筛选模型", () => {
    renderPanel([
      makeProvider({
        id: "p-openai",
        name: "OpenAI",
        mappings: [{ local_model: "gpt-model", upstream_model: "gpt-4o" }],
      }),
      makeProvider({
        id: "p-anthropic",
        name: "Anthropic",
        mappings: [{ local_model: "claude-model", upstream_model: "claude-3" }],
      }),
    ]);

    expect(rowModels()).toEqual(["claude-model", "gpt-model"]);

    const filterTrigger = screen.getByTestId("ai-gateway-model-list-provider-filter-trigger");
    fireEvent.click(filterTrigger);

    const openaiOption = screen.getByRole("option", { name: "OpenAI" });
    fireEvent.click(openaiOption);

    expect(rowModels()).toEqual(["gpt-model"]);
  });

  it("支持按协议筛选模型", () => {
    renderPanel([
      makeProvider({
        id: "p1",
        name: "Provider 1",
        protocol: "chat_completions",
        mappings: [
          {
            local_model: "chat-model",
            upstream_model: "chat-up",
            protocol: "chat_completions",
          },
          {
            local_model: "resp-model",
            upstream_model: "resp-up",
            protocol: "responses",
          },
        ],
      }),
    ]);

    expect(rowModels()).toEqual(["chat-model", "resp-model"]);

    const protocolTrigger = screen.getByTestId("ai-gateway-model-list-protocol-filter-trigger");
    fireEvent.click(protocolTrigger);

    const responsesOption = screen.getByRole("option", { name: "Responses" });
    fireEvent.click(responsesOption);

    expect(rowModels()).toEqual(["resp-model"]);
  });

  it("输入搜索词后支持点击清除按钮清空搜索", () => {
    renderPanel([
      makeProvider({
        mappings: [
          { local_model: "model-a", upstream_model: "up-a" },
          { local_model: "model-b", upstream_model: "up-b" },
        ],
      }),
    ]);

    const input = searchBox();
    fireEvent.change(input, { target: { value: "model-a" } });
    expect(rowModels()).toEqual(["model-a"]);

    const clearBtn = screen.getByLabelText("Clear search");
    expect(clearBtn).toBeInTheDocument();
    fireEvent.click(clearBtn);

    expect(rowModels()).toEqual(["model-a", "model-b"]);
  });

  it("空态下提供前往配置上游服务商按钮并可点击触发回调", () => {
    const onNavigateProviders = vi.fn();
    renderPanel([], onNavigateProviders);

    const goToBtn = screen.getByRole("button", {
      name: /Configure upstream providers/i,
    });
    expect(goToBtn).toBeInTheDocument();
    fireEvent.click(goToBtn);
    expect(onNavigateProviders).toHaveBeenCalledTimes(1);
  });

  it("未配置推理强度时不渲染推理强度标签容器", () => {
    renderPanel([
      makeProvider({
        mappings: [{ local_model: "gpt-4o", upstream_model: "gpt-4o-2024" }],
      }),
    ]);

    expect(
      screen.queryByTestId("ai-gateway-model-list-reasoning-efforts"),
    ).not.toBeInTheDocument();
  });

  it("配置推理强度时在第二列模型名称下方展示推理强度标签及各个档位", () => {
    renderPanel([
      makeProvider({
        mappings: [
          {
            local_model: "o3-mini",
            upstream_model: "o3-mini-2025",
            reasoning_efforts: ["low", "medium", "high"],
          },
        ],
      }),
    ]);

    const container = screen.getByTestId(
      "ai-gateway-model-list-reasoning-efforts",
    );
    expect(container).toBeInTheDocument();
    expect(container).toHaveTextContent("Reasoning efforts:");

    expect(
      screen.getByTestId("ai-gateway-model-list-effort-low"),
    ).toHaveTextContent("low");
    expect(
      screen.getByTestId("ai-gateway-model-list-effort-medium"),
    ).toHaveTextContent("medium");
    expect(
      screen.getByTestId("ai-gateway-model-list-effort-high"),
    ).toHaveTextContent("high");
  });

  it("多服务商映射同一模型时在第二列合并去重展示所有推理强度档位", () => {
    renderPanel([
      makeProvider({
        id: "p1",
        name: "Provider 1",
        mappings: [
          {
            local_model: "deepseek-r1",
            upstream_model: "deepseek-r1-a",
            reasoning_efforts: ["medium", "high"],
          },
        ],
      }),
      makeProvider({
        id: "p2",
        name: "Provider 2",
        mappings: [
          {
            local_model: "deepseek-r1",
            upstream_model: "deepseek-r1-b",
            reasoning_efforts: ["low", "high", "max"],
          },
        ],
      }),
    ]);

    const rows = screen.getAllByTestId("ai-gateway-model-list-row");
    expect(rows).toHaveLength(1);

    const effortsContainer = within(rows[0]).getByTestId(
      "ai-gateway-model-list-reasoning-efforts",
    );
    expect(effortsContainer).toBeInTheDocument();

    const efforts = within(effortsContainer)
      .getAllByTestId(/^ai-gateway-model-list-effort-/)
      .map((el) => el.textContent);
    expect(efforts).toEqual(["medium", "high", "low", "max"]);
  });

  it("中文环境下第二列正确展示推理档位标签文案", async () => {
    await act(async () => {
      await i18n.changeLanguage("zh");
    });
    renderPanel([
      makeProvider({
        mappings: [
          {
            local_model: "deepseek-r1",
            upstream_model: "deepseek-r1",
            reasoning_efforts: ["high"],
          },
        ],
      }),
    ]);

    const container = screen.getByTestId(
      "ai-gateway-model-list-reasoning-efforts",
    );
    expect(container).toHaveTextContent("推理档位:");
    expect(
      screen.getByTestId("ai-gateway-model-list-effort-high"),
    ).toHaveTextContent("high");
    await act(async () => {
      await i18n.changeLanguage("en");
    });
  });
});

const MODEL_LIST_I18N_KEYS: ReadonlyArray<
  readonly [key: string, en: string, zh: string]
> = [
  ["aiGatewayModelListTab", "Model list", "模型列表"],
  [
    "aiGatewayModelListDesc",
    "View local models exposed by the gateway, calling protocols, and mapped upstream routing sources.",
    "查看本地中继暴露的可用模型、调用协议及映射的上游路由来源。",
  ],
  ["aiGatewayModelListSearch", "Search models", "搜索模型"],
  [
    "aiGatewayModelListSearchPlaceholder",
    "Search by model ID or name",
    "按模型 ID 或名称搜索",
  ],
  ["aiGatewayModelListIdColumn", "Model ID", "模型 ID"],
  ["aiGatewayModelListNameColumn", "Model name", "模型名称"],
  ["aiGatewayModelListUpstreamColumn", "Upstream models", "上游模型"],
  [
    "aiGatewayModelListEmpty",
    "No local models are served by enabled upstream providers yet.",
    "还没有已启用上游服务商提供的本地模型。",
  ],
  [
    "aiGatewayModelListNoMatch",
    "No models match the current search.",
    "没有匹配当前搜索的模型。",
  ],
  ["aiGatewayModelListAllProviders", "All providers", "全部服务商"],
  ["aiGatewayModelListAllProtocols", "All protocols", "全部协议"],
  ["aiGatewayModelListFilterProvider", "Filter by provider", "按服务商筛选"],
  ["aiGatewayModelListFilterProtocol", "Filter by protocol", "按协议筛选"],
  ["aiGatewayModelListClearSearch", "Clear search", "清空搜索"],
  ["aiGatewayModelListClearFilters", "Clear filters", "清空筛选条件"],
  [
    "aiGatewayModelListCopySuccess",
    "Model ID copied to clipboard",
    "模型 ID 已复制到剪贴板",
  ],
  ["aiGatewayModelListCopyAria", "Copy model ID", "复制模型 ID"],
  [
    "aiGatewayModelListCopyUpstreamAria",
    "Copy upstream model ID",
    "复制上游模型 ID",
  ],
  [
    "aiGatewayModelListGoToProviders",
    "Configure upstream providers",
    "前往配置上游服务商",
  ],
  ["aiGatewayModelListApiUrl", "Models API endpoint", "模型列表 API 地址"],
  [
    "aiGatewayModelListCopyApiUrlSuccess",
    "Models API endpoint copied to clipboard",
    "模型列表 API 地址已复制到剪贴板",
  ],
  [
    "aiGatewayModelListCopyApiUrlAria",
    "Copy models API endpoint",
    "复制模型列表 API 地址",
  ],
  ["aiGatewayModelListTypeAll", "All models", "全部模型"],
  ["aiGatewayModelListTypePools", "Model pools", "模型池"],
  ["aiGatewayModelListTypeProviders", "Provider models", "服务商模型"],
  ["aiGatewayModelListTypePoolBadge", "Model Pool", "模型池"],
  ["aiGatewayModelListTypeProviderBadge", "Provider", "服务商"],
  ["aiGatewayModelListCandidateCount", "{{count}} candidates", "{{count}} 候选"],
  ["aiGatewayModelListPoolSectionTitle", "Model Pools", "模型池"],
  [
    "aiGatewayModelListPoolSectionDesc",
    "Virtual models managed with multi-upstream routing, load balancing, and failover.",
    "由网关统一管理的多上游路由、负载均衡与故障转移模型池。",
  ],
  ["aiGatewayModelListProviderSectionTitle", "Provider Models", "服务商直连模型"],
  [
    "aiGatewayModelListProviderSectionDesc",
    "Direct models mapped from enabled upstream providers.",
    "由已启用上游服务商直接映射提供的可用模型。",
  ],
  ["aiGatewayModelListManagePools", "Manage pools", "管理模型池"],
];

describe("模型列表国际化键", () => {
  it("en 与 zh 都定义了全部键且文案与契约精确一致", async () => {
    for (const [key, en, zh] of MODEL_LIST_I18N_KEYS) {
      await i18n.changeLanguage("en");
      expect(i18n.t(key), `en:${key}`).toBe(en);

      await i18n.changeLanguage("zh");
      expect(i18n.t(key), `zh:${key}`).toBe(zh);
    }
    await i18n.changeLanguage("en");
  });
});

// ---------------------------------------------------------------------------
// Step 4: the third upstream protocol appears in the model-list badge and the
// protocol filter; an Anthropic mapping is shown as `/messages`.
// RED before implementation: endpointPath and protocolOptions only know
// chat_completions/responses.
// ---------------------------------------------------------------------------

describe("ModelListPanel anthropic_messages 徽标与筛选", () => {
  beforeEach(async () => {
    resetTauriMocks();
    await i18n.changeLanguage("en");
  });

  it("anthropic 上游在本行展示 /messages 徽标并可经协议筛选命中", () => {
    renderPanel([
      makeProvider({
        id: "p1",
        name: "Provider 1",
        protocol: "chat_completions",
        mappings: [
          {
            local_model: "chat-model",
            upstream_model: "chat-up",
            protocol: "chat_completions",
          },
          {
            local_model: "claude-model",
            upstream_model: "claude-up",
            protocol: "anthropic_messages",
          },
        ],
      }),
    ]);

    expect(rowModels()).toEqual(["chat-model", "claude-model"]);

    const anthRow = screen
      .getAllByTestId("ai-gateway-model-list-row")
      .find((row) => row.getAttribute("data-model") === "claude-model");
    expect(anthRow).toBeDefined();
    expect(anthRow).toHaveTextContent("/messages");

    fireEvent.click(
      screen.getByTestId("ai-gateway-model-list-protocol-filter-trigger"),
    );
    const anthOption = screen.getByRole("option", { name: /anthropic/i });
    fireEvent.click(anthOption);

    expect(rowModels()).toEqual(["claude-model"]);
  });
});

describe("ModelListPanel 模型池与服务商模型区分（形态 A 分组分节与分段选择）", () => {
  const sampleProviders: GatewayUpstreamProvider[] = [
    makeProvider({
      id: "p1",
      name: "Provider 1",
      mappings: [
        { local_model: "gpt-4o", upstream_model: "gpt-4o-2024" },
      ],
    }),
  ];

  const samplePool: any = {
    id: "pool-1",
    name: "Coding Pool",
    model: "claude-coding-pool",
    enabled: true,
    candidates: [
      {
        provider_id: "p1",
        upstream_model: "claude-3-7-sonnet",
        protocol: "anthropic_messages",
        weight: 1,
      },
      {
        provider_id: "p1",
        upstream_model: "claude-3-5-sonnet",
        protocol: "anthropic_messages",
        weight: 2,
      },
    ],
  };

  beforeEach(async () => {
    resetTauriMocks();
    await i18n.changeLanguage("en");
  });

  it("存在模型池时，在全部视图下渲染分段切换器、模型池与服务商分组小节及各自类型徽标", () => {
    const onNavigatePools = vi.fn();
    renderWithProviders(
      <ModelListPanel
        providers={sampleProviders}
        modelPools={[samplePool]}
        onNavigatePools={onNavigatePools}
      />,
    );

    // 分段选择器存在且展示数量
    expect(screen.getByTestId("ai-gateway-model-list-tab-all")).toBeInTheDocument();
    expect(screen.getByTestId("ai-gateway-model-list-tab-pools")).toHaveTextContent("1");
    expect(screen.getByTestId("ai-gateway-model-list-tab-providers")).toHaveTextContent("1");

    // 渲染两个分组小节表头
    expect(screen.getByTestId("ai-gateway-model-list-section-pool")).toBeInTheDocument();
    expect(screen.getByTestId("ai-gateway-model-list-section-provider")).toBeInTheDocument();

    // 两个模型行都存在
    const rows = screen.getAllByTestId("ai-gateway-model-list-row");
    expect(rows).toHaveLength(2);

    // 模型池行：无行级前置类型徽标，但有候选数微标
    const poolRow = rows.find((r) => r.getAttribute("data-model") === "claude-coding-pool");
    expect(poolRow).toBeDefined();
    expect(within(poolRow!).queryByTestId("ai-gateway-model-list-type-badge")).not.toBeInTheDocument();
    expect(within(poolRow!).getByTestId("ai-gateway-model-list-id")).toHaveTextContent("claude-coding-pool");
    expect(within(poolRow!).getByText("2 candidates")).toBeInTheDocument();

    // 服务商模型行：无行级前置类型徽标
    const providerRow = rows.find((r) => r.getAttribute("data-model") === "gpt-4o");
    expect(providerRow).toBeDefined();
    expect(within(providerRow!).queryByTestId("ai-gateway-model-list-type-badge")).not.toBeInTheDocument();
    expect(within(providerRow!).getByTestId("ai-gateway-model-list-id")).toHaveTextContent("gpt-4o");

    // 点击管理模型池按钮
    const managePoolsBtn = screen.getByTestId("ai-gateway-model-list-manage-pools-btn");
    fireEvent.click(managePoolsBtn);
    expect(onNavigatePools).toHaveBeenCalledTimes(1);
  });

  it("支持通过分段器切换视图：只看模型池或只看服务商模型", () => {
    renderWithProviders(
      <ModelListPanel
        providers={sampleProviders}
        modelPools={[samplePool]}
      />,
    );

    // 默认展示全部（2行）
    expect(screen.getAllByTestId("ai-gateway-model-list-row")).toHaveLength(2);

    // 切换到“模型池”
    fireEvent.click(screen.getByTestId("ai-gateway-model-list-tab-pools"));
    expect(screen.getAllByTestId("ai-gateway-model-list-row")).toHaveLength(1);
    expect(screen.getByTestId("ai-gateway-model-list-row")).toHaveAttribute(
      "data-model",
      "claude-coding-pool",
    );
    expect(screen.getByTestId("ai-gateway-model-list-section-pool")).toBeInTheDocument();
    expect(screen.queryByTestId("ai-gateway-model-list-section-provider")).not.toBeInTheDocument();

    // 切换到“服务商模型”
    fireEvent.click(screen.getByTestId("ai-gateway-model-list-tab-providers"));
    expect(screen.getAllByTestId("ai-gateway-model-list-row")).toHaveLength(1);
    expect(screen.getByTestId("ai-gateway-model-list-row")).toHaveAttribute(
      "data-model",
      "gpt-4o",
    );
    expect(screen.queryByTestId("ai-gateway-model-list-section-pool")).not.toBeInTheDocument();
    expect(screen.getByTestId("ai-gateway-model-list-section-provider")).toBeInTheDocument();

    // 切换回“全部”
    fireEvent.click(screen.getByTestId("ai-gateway-model-list-tab-all"));
    expect(screen.getAllByTestId("ai-gateway-model-list-row")).toHaveLength(2);
  });

  it("无模型池时，不渲染分段选择器与分组小节表头", () => {
    renderWithProviders(
      <ModelListPanel
        providers={sampleProviders}
        modelPools={[]}
      />,
    );

    // 分段选择器与分组表头不应出现
    expect(screen.queryByTestId("ai-gateway-model-list-tab-all")).not.toBeInTheDocument();
    expect(screen.queryByTestId("ai-gateway-model-list-section-pool")).not.toBeInTheDocument();
    expect(screen.queryByTestId("ai-gateway-model-list-section-provider")).not.toBeInTheDocument();

    // 数据行仍然正常展示，且无多余前置徽标
    const rows = screen.getAllByTestId("ai-gateway-model-list-row");
    expect(rows).toHaveLength(1);
    expect(within(rows[0]).queryByTestId("ai-gateway-model-list-type-badge")).not.toBeInTheDocument();
    expect(within(rows[0]).getByTestId("ai-gateway-model-list-id")).toHaveTextContent("gpt-4o");
  });

  it("中文环境下分段切换器与分组小节标题正确展示中文", async () => {
    await act(async () => {
      await i18n.changeLanguage("zh");
    });

    renderWithProviders(
      <ModelListPanel
        providers={sampleProviders}
        modelPools={[samplePool]}
      />,
    );

    expect(screen.getByTestId("ai-gateway-model-list-tab-all")).toHaveTextContent("全部模型");
    expect(screen.getByTestId("ai-gateway-model-list-tab-pools")).toHaveTextContent("模型池");
    expect(screen.getByTestId("ai-gateway-model-list-tab-providers")).toHaveTextContent("服务商模型");

    expect(screen.getByTestId("ai-gateway-model-list-section-pool")).toHaveTextContent("模型池");
    expect(screen.getByTestId("ai-gateway-model-list-section-provider")).toHaveTextContent("服务商直连模型");

    const poolRow = screen.getAllByTestId("ai-gateway-model-list-row").find((r) => r.getAttribute("data-model") === "claude-coding-pool");
    expect(within(poolRow!).queryByTestId("ai-gateway-model-list-type-badge")).not.toBeInTheDocument();
    expect(within(poolRow!).getByText("2 候选")).toBeInTheDocument();

    await act(async () => {
      await i18n.changeLanguage("en");
    });
  });
});

// ---------------------------------------------------------------------------
// Step 4 (20261015-pool-only-reasoning) REQ-005 / AC-009 (UI) / AC-012: the
// model list advertises a pool's configured canonical preferences only, while
// ordinary provider model rows keep their exact native effort identifiers.
// ---------------------------------------------------------------------------

describe("ModelListPanel 模型池推理变体与普通档位隔离（Step 4）", () => {
  beforeEach(async () => {
    resetTauriMocks();
    await i18n.changeLanguage("en");
  });

  const provider = makeProvider({
    id: "p1",
    name: "Provider 1",
    mappings: [{ local_model: "gpt-4o", upstream_model: "gpt-4o-2024" }],
  });

  const mappedPool: GatewayModelPool = {
    id: "pool-mapped",
    name: "Mapped Pool",
    model: "mapped-pool",
    enabled: true,
    candidates: [
      {
        provider_id: "p1",
        local_model: "gpt-4o",
        upstream_model: "gpt-4o-2024",
        protocol: "chat_completions",
        weight: 1,
        reasoning: {
          profile: "openai_effort",
          values: ["low", "medium", "high"],
          supports_disable: false,
          mappings: [
            { effort: "high", action: { kind: "enum", value: "high" } },
            { effort: "medium", action: { kind: "enum", value: "medium" } },
          ],
        },
      },
    ],
  };

  const legacyPool: GatewayModelPool = {
    id: "pool-legacy",
    name: "Legacy Pool",
    model: "legacy-pool",
    enabled: true,
    candidates: [
      {
        provider_id: "p1",
        local_model: "gpt-4o",
        upstream_model: "gpt-4o-2024",
        protocol: "chat_completions",
        weight: 1,
      },
    ],
  };

  function findPoolRow(model: string): HTMLElement {
    const row = screen
      .getAllByTestId("ai-gateway-model-list-row")
      .find((item) => item.getAttribute("data-model") === model);
    if (!row) throw new Error(`missing pool row ${model}`);
    return row;
  }

  it("池行仅展示配置的规范偏好，遗留池没有任何推理变体", () => {
    renderWithProviders(
      <ModelListPanel
        providers={[provider]}
        modelPools={[mappedPool, legacyPool]}
      />,
    );

    const mapped = findPoolRow("mapped-pool");
    expect(
      within(mapped).getByTestId("ai-gateway-model-list-effort-medium"),
    ).toHaveTextContent("medium");
    expect(
      within(mapped).getByTestId("ai-gateway-model-list-effort-high"),
    ).toHaveTextContent("high");

    const legacy = findPoolRow("legacy-pool");
    expect(
      within(legacy).queryByTestId("ai-gateway-model-list-reasoning-efforts"),
    ).not.toBeInTheDocument();
  });

  it("普通服务商行保留原生档位标识，绝不规范化或新增拒绝", () => {
    renderWithProviders(
      <ModelListPanel
        providers={[
          makeProvider({
            id: "p-native",
            name: "Native Provider",
            mappings: [
              {
                local_model: "native-model",
                upstream_model: "native-remote",
                reasoning_efforts: ["max", "minimal", "AUTO"],
              },
            ],
          }),
        ]}
      />,
    );

    const row = screen
      .getAllByTestId("ai-gateway-model-list-row")
      .find((item) => item.getAttribute("data-model") === "native-model");
    expect(row).toBeDefined();
    expect(
      within(row!).getByTestId("ai-gateway-model-list-effort-max"),
    ).toHaveTextContent("max");
    expect(
      within(row!).getByTestId("ai-gateway-model-list-effort-minimal"),
    ).toHaveTextContent("minimal");
    expect(
      within(row!).getByTestId("ai-gateway-model-list-effort-AUTO"),
    ).toHaveTextContent("AUTO");
  });
});

// ---------------------------------------------------------------------------
// Step 4 repair (20261015-pool-only-reasoning) REQ-005 / AC-009: a pool row in
// the model list must expose the same static catalog the backend derives from
// the stored configuration (`pool_reasoning_catalog`): the canonical support
// set of candidates whose exact source reference still resolves and whose
// declaration its own profile/protocol makes valid, plus the pool default and
// the static coverage. Keys, health, cooldown and enable state never move that
// count; a dangling or protocol-changed reference stops being advertised.
//
// New public interfaces pinned for Frontend:
//   - default value:   data-testid="ai-gateway-model-list-reasoning-default"
//   - coverage value:  data-testid="ai-gateway-model-list-reasoning-coverage"
//     (inside a pool row; label text keeps aiGatewayModelPoolReasoningCoverageLabel)
// ---------------------------------------------------------------------------

describe("ModelListPanel 模型池静态目录与候选项隔离（Step 4 repair）", () => {
  beforeEach(async () => {
    resetTauriMocks();
    await i18n.changeLanguage("en");
  });

  const staticProvider = makeProvider({
    id: "p-static",
    name: "Static Provider",
    mappings: [
      { local_model: "gpt-4o", upstream_model: "gpt-4o-2024" },
      { local_model: "gpt-4o-mini", upstream_model: "gpt-4o-mini-2024" },
    ],
  });

  function openaiPin(effort: string, value: string) {
    return {
      profile: "openai_effort" as const,
      values: [value],
      supports_disable: false,
      mappings: [{ effort, action: { kind: "enum", value } }],
    };
  }

  // Two candidates resolve and map `high`; the third declaration is valid but
  // its source no longer resolves, so it must not widen the advertised set.
  const twoOfThreePool: GatewayModelPool = {
    id: "pool-two-of-three",
    name: "Two of Three",
    model: "two-of-three",
    enabled: true,
    default_reasoning_effort: "auto",
    candidates: [
      {
        provider_id: "p-static",
        local_model: "gpt-4o",
        upstream_model: "gpt-4o-2024",
        protocol: "chat_completions",
        weight: 1,
        reasoning: openaiPin("high", "high"),
      },
      {
        provider_id: "p-static",
        local_model: "gpt-4o-mini",
        upstream_model: "gpt-4o-mini-2024",
        protocol: "chat_completions",
        weight: 1,
        reasoning: openaiPin("high", "high"),
      },
      {
        provider_id: "p-gone",
        local_model: "gone",
        upstream_model: "gone-remote",
        protocol: "chat_completions",
        weight: 1,
        reasoning: openaiPin("medium", "medium"),
      },
    ],
  };

  function findPoolRow(model: string): HTMLElement {
    const row = screen
      .queryAllByTestId("ai-gateway-model-list-row")
      .find((item) => item.getAttribute("data-model") === model);
    if (!row) throw new Error(`missing pool row ${model}`);
    return row;
  }

  function coverageValue(mapped: number, total: number): string {
    return i18n.t("aiGatewayModelPoolReasoningCoverageValue", { mapped, total });
  }

  it("只广告当前可解析的有效映射，并展示默认与静态覆盖", () => {
    renderWithProviders(
      <ModelListPanel
        providers={[staticProvider]}
        modelPools={[twoOfThreePool]}
      />,
    );

    const row = findPoolRow("two-of-three");
    expect(
      within(row).getByTestId("ai-gateway-model-list-effort-high"),
    ).toHaveTextContent("high");
    // The dangling candidate's `medium` declaration is not advertised.
    expect(
      within(row).queryByTestId("ai-gateway-model-list-effort-medium"),
    ).not.toBeInTheDocument();

    expect(
      within(row).getByTestId("ai-gateway-model-list-reasoning-default"),
    ).toHaveTextContent(i18n.t("aiGatewayModelPoolReasoningDefaultAuto"));
    expect(
      within(row).getByTestId("ai-gateway-model-list-reasoning-coverage"),
    ).toHaveTextContent(coverageValue(2, 3));
  });

  it("密钥、健康与启用状态都不改变静态广告集合与计数", () => {
    const degradedProvider = {
      ...staticProvider,
      enabled: false,
      keys: [
        {
          id: "k1",
          name: "Default",
          value: "********",
          enabled: false,
          auto_marked: true,
          failure_kind: "quota",
          marked_at: 1,
          reason: "quota",
        },
      ],
    } as unknown as GatewayUpstreamProvider;

    renderWithProviders(
      <ModelListPanel
        providers={[degradedProvider]}
        modelPools={[twoOfThreePool]}
      />,
    );

    const row = findPoolRow("two-of-three");
    expect(
      within(row).getByTestId("ai-gateway-model-list-effort-high"),
    ).toHaveTextContent("high");
    expect(
      within(row).getByTestId("ai-gateway-model-list-reasoning-coverage"),
    ).toHaveTextContent(coverageValue(2, 3));
  });

  it("配置与协议不匹配时不广告该档位", () => {
    const mismatchPool: GatewayModelPool = {
      id: "pool-protocol-mismatch",
      name: "Protocol Mismatch",
      model: "protocol-mismatch",
      enabled: true,
      default_reasoning_effort: "high",
      candidates: [
        {
          provider_id: "p-anthropic",
          local_model: "claude",
          upstream_model: "claude-remote",
          protocol: "anthropic_messages",
          weight: 1,
          reasoning: openaiPin("high", "high"),
        },
      ],
    };
    const anthropicProvider = makeProvider({
      id: "p-anthropic",
      name: "Anthropic Provider",
      protocol: "anthropic_messages",
      mappings: [{ local_model: "claude", upstream_model: "claude-remote" }],
    });

    renderWithProviders(
      <ModelListPanel
        providers={[anthropicProvider]}
        modelPools={[mismatchPool]}
      />,
    );

    const row = findPoolRow("protocol-mismatch");
    expect(
      within(row).queryByTestId("ai-gateway-model-list-reasoning-efforts"),
    ).not.toBeInTheDocument();
  });

  it("最后一个可解析来源消失后停止广告该档位但保留计数分母", () => {
    renderWithProviders(
      <ModelListPanel providers={[]} modelPools={[twoOfThreePool]} />,
    );

    const row = findPoolRow("two-of-three");
    expect(
      within(row).queryByTestId("ai-gateway-model-list-reasoning-efforts"),
    ).not.toBeInTheDocument();
    expect(
      within(row).getByTestId("ai-gateway-model-list-reasoning-coverage"),
    ).toHaveTextContent(coverageValue(0, 3));
  });
});

// ---------------------------------------------------------------------------
// Direct change (model-pool-reasoning-bindings): after the operator binds the
// canonical preferences to native values, the pool row advertises the bound
// canonical tokens only, while the ordinary source row keeps the exact native
// identifiers from the referenced mapping metadata.
// ---------------------------------------------------------------------------

describe("ModelListPanel 绑定后池行与来源行的档位隔离（binding）", () => {
  beforeEach(async () => {
    resetTauriMocks();
    await i18n.changeLanguage("en");
  });

  it("池行只展示绑定的规范档位，普通来源行仍展示原生档位", () => {
    const provider = makeProvider({
      id: "p-bind",
      name: "Bind Provider",
      mappings: [
        {
          local_model: "local-a1",
          upstream_model: "remote-a1",
          reasoning_efforts: ["minimal", "max"],
        },
      ],
    });
    const boundPool: GatewayModelPool = {
      id: "pool-bind",
      name: "Bound Pool",
      model: "bound-pool",
      enabled: true,
      default_reasoning_effort: "medium",
      candidates: [
        {
          provider_id: "p-bind",
          local_model: "local-a1",
          upstream_model: "remote-a1",
          protocol: "chat_completions",
          weight: 1,
          reasoning: {
            profile: "openai_effort",
            values: ["minimal", "max"],
            supports_disable: false,
            mappings: [
              { effort: "high", action: { kind: "enum", value: "max" } },
              { effort: "medium", action: { kind: "enum", value: "minimal" } },
            ],
          },
        },
      ],
    };

    renderWithProviders(
      <ModelListPanel providers={[provider]} modelPools={[boundPool]} />,
    );

    function findRow(model: string): HTMLElement {
      const row = screen
        .queryAllByTestId("ai-gateway-model-list-row")
        .find((item) => item.getAttribute("data-model") === model);
      if (!row) throw new Error(`missing row ${model}`);
      return row;
    }

    const poolRow = findRow("bound-pool");
    // The pool row advertises the bound canonical tokens only.
    expect(
      within(poolRow).getByTestId("ai-gateway-model-list-effort-medium"),
    ).toHaveTextContent("medium");
    expect(
      within(poolRow).getByTestId("ai-gateway-model-list-effort-high"),
    ).toHaveTextContent("high");
    expect(
      within(poolRow).queryByTestId("ai-gateway-model-list-effort-minimal"),
    ).toBeNull();
    expect(
      within(poolRow).queryByTestId("ai-gateway-model-list-effort-max"),
    ).toBeNull();

    const providerRow = findRow("local-a1");
    // The ordinary source row still shows the exact native identifiers.
    expect(
      within(providerRow).getByTestId("ai-gateway-model-list-effort-minimal"),
    ).toHaveTextContent("minimal");
    expect(
      within(providerRow).getByTestId("ai-gateway-model-list-effort-max"),
    ).toHaveTextContent("max");
    expect(
      within(providerRow).queryByTestId("ai-gateway-model-list-effort-medium"),
    ).toBeNull();
  });

  it("当同一个模型不同服务商部分未配置上下文时，模型名称列不渲染保守上下文，各上游来源仍保留上下文 tag", async () => {
    await i18n.changeLanguage("zh");
    const p1 = makeProvider({
      id: "p1",
      name: "Provider 1",
      mappings: [
        {
          local_model: "mixed-model",
          upstream_model: "mixed-model-a",
          enabled: true,
          context_window: 128000,
        },
      ],
    });
    const p2 = makeProvider({
      id: "p2",
      name: "Provider 2",
      mappings: [
        {
          local_model: "mixed-model",
          upstream_model: "mixed-model-b",
          enabled: true,
          context_window: 256000,
        },
      ],
    });
    const p3 = makeProvider({
      id: "p3",
      name: "Provider 3",
      mappings: [
        {
          local_model: "mixed-model",
          upstream_model: "mixed-model-c",
          enabled: true,
          // 未配置上下文
        },
      ],
    });

    renderWithProviders(<ModelListPanel providers={[p1, p2, p3]} />);

    const row = screen
      .getAllByTestId("ai-gateway-model-list-row")
      .find((item) => item.getAttribute("data-model") === "mixed-model");
    expect(row).toBeDefined();

    // 模型名称列不再渲染全局保守有效上下文
    expect(within(row!).queryByTestId("ai-gateway-model-list-context")).toBeNull();

    // 第三列上游上下文徽章保留各个上游来源的上下文
    const upstreams = within(row!).getAllByTestId("ai-gateway-model-list-upstream");
    expect(within(upstreams[0]).getByTestId("ai-gateway-model-list-upstream-context")).toHaveTextContent("128K");
    expect(within(upstreams[1]).getByTestId("ai-gateway-model-list-upstream-context")).toHaveTextContent("256K");
    expect(within(upstreams[2]).getByTestId("ai-gateway-model-list-upstream-context")).toHaveTextContent("未指定");
  });

  describe("ModelListPanel 模型计价与阶梯展示", () => {
    it("未配置计价时渲染未配置计价标签", async () => {
      await i18n.changeLanguage("zh");
      const p1 = makeProvider({
        id: "p1",
        name: "Provider 1",
        mappings: [{ local_model: "free-model", upstream_model: "upstream-free" }],
      });

      renderWithProviders(<ModelListPanel providers={[p1]} prices={[]} />);

      const upstream = screen.getByTestId("ai-gateway-model-list-upstream");
      const priceContainer = within(upstream).getByTestId("ai-gateway-model-list-upstream-price");
      expect(priceContainer).toHaveTextContent("未配置计价");
    });

    it("正确渲染标准基础计价与缓存读价格", async () => {
      await i18n.changeLanguage("en");
      const p1 = makeProvider({
        id: "p1",
        name: "Provider 1",
        mappings: [{ local_model: "standard-model", upstream_model: "upstream-std" }],
      });
      const prices = [
        {
          provider_id: "p1",
          upstream_model: "upstream-std",
          input: 0.15,
          output: 0.6,
          cache_read: 0.075,
          cache_write: 0,
        },
      ];

      renderWithProviders(<ModelListPanel providers={[p1]} prices={prices} />);

      const upstream = screen.getByTestId("ai-gateway-model-list-upstream");
      const basePrice = within(upstream).getByTestId("ai-gateway-model-list-base-price");
      expect(basePrice).toHaveTextContent("Pricing: In $0.15 / Out $0.6 · Cache read $0.075");
    });

    it("存在上下文阶梯或峰谷优惠时隐藏基础费率标签，并正确渲染阶梯与峰谷标签", async () => {
      await i18n.changeLanguage("zh");
      const p1 = makeProvider({
        id: "p1",
        name: "CommandCode",
        mappings: [{ local_model: "haiku", upstream_model: "claude-haiku-5-5" }],
      });
      const prices = [
        {
          provider_id: "p1",
          upstream_model: "claude-haiku-5-5",
          input: 0.1,
          output: 0.5,
          cache_read: 0.01,
          cache_write: 0.125,
          context_tiers: [
            { max_context: 100000, input: 0.1, output: 0.5, cache_read: 0.01, cache_write: 0.125 },
            { max_context: null, input: 0.5, output: 2.5, cache_read: 0.05, cache_write: 0.625 },
          ],
          off_peaks: [
            {
              start_time: "00:30",
              end_time: "08:30",
              input: 0.05,
              output: 0.25,
              cache_read: 0.005,
              cache_write: 0.0625,
            },
          ],
        },
      ];

      renderWithProviders(<ModelListPanel providers={[p1]} prices={prices} />);

      const upstream = screen.getByTestId("ai-gateway-model-list-upstream");

      // 存在上下文阶梯和峰谷优惠时，不展示基础价格标签
      expect(within(upstream).queryByTestId("ai-gateway-model-list-base-price")).toBeNull();

      // 上下文阶梯 0: ≤100K
      const tier0 = within(upstream).getByTestId("ai-gateway-model-list-context-tier-0");
      expect(tier0).toHaveTextContent("≤100K: 入 $0.1 / 出 $0.5 · 读缓 $0.01");

      // 上下文阶梯 1: >100K
      const tier1 = within(upstream).getByTestId("ai-gateway-model-list-context-tier-1");
      expect(tier1).toHaveTextContent(">100K: 入 $0.5 / 出 $2.5 · 读缓 $0.05");

      // 峰谷时段
      const offPeak = within(upstream).getByTestId("ai-gateway-model-list-off-peak-0");
      expect(offPeak).toHaveTextContent("00:30-08:30: 入 $0.05 / 出 $0.25");
    });

    it("CNY 价格行以 ¥ 展示且明细单位为 ¥/1M tokens，USD 价格行仍为 $", async () => {
      await i18n.changeLanguage("en");
      const p1 = makeProvider({
        id: "p1",
        name: "Provider CNY",
        mappings: [{ local_model: "cny-model", upstream_model: "upstream-cny" }],
      });
      const p2 = makeProvider({
        id: "p2",
        name: "Provider USD",
        mappings: [{ local_model: "usd-model", upstream_model: "upstream-usd" }],
      });
      const prices = [
        {
          provider_id: "p1",
          upstream_model: "upstream-cny",
          currency: "CNY" as const,
          input: 2,
          output: 8,
          cache_read: 0.5,
          cache_write: 0,
        },
        {
          provider_id: "p2",
          upstream_model: "upstream-usd",
          input: 1,
          output: 4,
          cache_read: 0,
          cache_write: 0,
        },
      ];

      renderWithProviders(
        <ModelListPanel providers={[p1, p2]} prices={prices} />,
      );

      const rows = screen.getAllByTestId("ai-gateway-model-list-upstream");
      const cny = rows.find(
        (row) =>
          within(row).getByTestId("ai-gateway-model-list-upstream-provider")
            .textContent === "Provider CNY",
      )!;
      const usd = rows.find(
        (row) =>
          within(row).getByTestId("ai-gateway-model-list-upstream-provider")
            .textContent === "Provider USD",
      )!;

      expect(
        within(cny).getByTestId("ai-gateway-model-list-base-price"),
      ).toHaveTextContent("Pricing: In ¥2 / Out ¥8 · Cache read ¥0.5");
      expect(
        within(usd).getByTestId("ai-gateway-model-list-base-price"),
      ).toHaveTextContent("Pricing: In $1 / Out $4");
    });

    it("模型池候选模型正确显示各自来源的计价", async () => {
      await i18n.changeLanguage("en");
      const p1 = makeProvider({
        id: "p1",
        name: "Provider 1",
        mappings: [{ local_model: "m1", upstream_model: "upstream-1" }],
      });
      const p2 = makeProvider({
        id: "p2",
        name: "Provider 2",
        mappings: [{ local_model: "m2", upstream_model: "upstream-2" }],
      });

      const pool: GatewayModelPool = {
        id: "pool-1",
        name: "Smart Pool",
        model: "smart-pool",
        enabled: true,
        candidates: [
          { provider_id: "p1", upstream_model: "upstream-1", local_model: "m1", protocol: "chat_completions", weight: 1 },
          { provider_id: "p2", upstream_model: "upstream-2", local_model: "m2", protocol: "chat_completions", weight: 1 },
        ],
      };

      const prices = [
        {
          provider_id: "p1",
          upstream_model: "upstream-1",
          input: 1.0,
          output: 2.0,
          cache_read: 0,
          cache_write: 0,
        },
        // p2 未定价
      ];

      renderWithProviders(
        <ModelListPanel
          providers={[p1, p2]}
          modelPools={[pool]}
          prices={prices}
        />,
      );

      // 切换到只看模型池或者找到 pool 行
      const poolRow = screen
        .getAllByTestId("ai-gateway-model-list-row")
        .find((r) => r.getAttribute("data-model") === "smart-pool");
      expect(poolRow).toBeDefined();

      const upstreams = within(poolRow!).getAllByTestId("ai-gateway-model-list-upstream");
      expect(upstreams).toHaveLength(2);

      // 第一个候选来自 p1，有价格
      expect(within(upstreams[0]).getByTestId("ai-gateway-model-list-base-price")).toHaveTextContent("Pricing: In $1 / Out $2");

      // 第二个候选来自 p2，未定价
      expect(within(upstreams[1]).getByTestId("ai-gateway-model-list-upstream-price")).toHaveTextContent("Unpriced");
    });
  });
});

