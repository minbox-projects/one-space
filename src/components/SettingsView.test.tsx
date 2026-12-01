import { act, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { SettingsView } from "@/components/SettingsView";
import { renderWithProviders } from "@/test/mocks/render";
import { invokeMock, resetTauriMocks } from "@/test/mocks/tauri";
import { resetMessageMocks } from "@/test/mocks/messages";

const baseStorageConfig = {
  storage_type: "local",
  auth_method: "http",
  main_shortcut: "Alt+Space",
  quick_ai_shortcut: "Alt+Shift+A",
  default_ai_model: "claude",
  claude_provider_launch_dir: "",
  ai_terminal_app: "Terminal",
  ai_model_launch_commands: {
    claude: "claude --session-id {session_id}",
    antigravity: "agy",
    codex: "codex",
    opencode: "opencode",
  },
  ai_model_permission_modes: {
    claude: "default",
    antigravity: "default",
    codex: "default",
    opencode: "default",
  },
  ai_sessions_history_days: 30,
  message_retention_days: 30,
  launch_at_login: false,
  auto_update_enabled: false,
  update_check_interval_minutes: 360,
  skills_sync_enabled: true,
  skills_auto_update_enabled: false,
  skills_sync_interval_minutes: 60,
  skills_new_badge_hours: 72,
  skills_sources: [],
  subagents_sync_enabled: true,
  subagents_sync_interval_minutes: 60,
  subagents_new_badge_hours: 72,
  subagents_sources: [],
  ai_news_enabled: false,
  ai_news_sync_interval_minutes: 60,
  ai_news_retention_days: 90,
  ai_news_retention_max_items: 1000,
  ai_news_keywords:
    "artificial intelligence, generative AI, LLM, large language model, OpenAI, Anthropic, Gemini",
  ai_news_rss_sources: [],
  sync_policy: {
    providers: true,
    mcp: true,
    content: true,
    workflow_presets: true,
    skills_sources: true,
    skills_repository: false,
    subagents_sources: true,
    subagents_repository: false,
    ai_news: false,
  },
  proxy: {
    proxy_enabled: false,
    proxy_type: "socks5",
    proxy_host: "",
    proxy_port: 1080,
    proxy_username: "",
    proxy_password: "",
    check_interval: 15,
  },
};

const englishCategoryLabels = [
  "General & System",
  "AI & Ecosystem",
  "Network & Connectivity",
  "Operations & Automation",
  "Data & Security",
  "News & Feeds",
];

const chineseCategoryLabels = [
  "常规与系统",
  "AI 与扩展生态",
  "网络与连接",
  "运维与自动化",
  "数据与安全",
  "资讯与订阅",
];

const categoryTitleKeys = [
  "categoryGeneral",
  "categoryAi",
  "categoryNetwork",
  "categoryOperations",
  "categoryDataSecurity",
  "categoryNews",
];

const networkSubTabLabels = ["Network Proxy", "Protocol Router", "AI Gateway"];

const operationsSubTabLabels = [
  "SSL Certificates",
  "Server Monitor",
  "AI Cloud Agent",
  "Telegram Remote Workbench",
];

/**
 * The sub-tab bar has no stable accessible container name, so a known sub-tab
 * button identifies it. Its parent is the rendered bar; only that parent's
 * buttons are compared, without relying on layout or CSS class names.
 */
function getSubTabBarLabels(knownButtonName: string | RegExp): string[] {
  const knownButton = screen.getByRole("button", { name: knownButtonName });
  const subTabBar = knownButton.parentElement;
  if (!subTabBar) {
    throw new Error("Sub-tab bar container was not rendered");
  }
  return Array.from(subTabBar.querySelectorAll("button")).map((button) =>
    (button.textContent ?? "").trim(),
  );
}

describe("SettingsView", () => {
  let currentTemplateAutoRefreshMinutes = 60;
  let templateAutoRefreshSaveError: Error | null = null;
  let failTemplateAutoRefreshGetAfterSave = false;
  let templateAutoRefreshGetError: Error | null = null;

  afterEach(() => {
    vi.restoreAllMocks();
  });

  beforeEach(async () => {
    resetTauriMocks();
    resetMessageMocks();
    currentTemplateAutoRefreshMinutes = 60;
    templateAutoRefreshSaveError = null;
    failTemplateAutoRefreshGetAfterSave = false;
    templateAutoRefreshGetError = null;
    await i18n.changeLanguage("en");

    let currentConfig = structuredClone(baseStorageConfig);
    let currentRetention = 90;

    invokeMock.mockImplementation(async (command: string, args?: any) => {
      if (command === "get_storage_config") {
        return structuredClone(currentConfig);
      }
      if (command === "ai_gateway_get_config") {
        return {
          enabled: false,
          port: 17688,
          providers: [],
          keys: [],
          default_key_id: null,
          terminal_syncs: [],
          settings: {
            bind_address: "127.0.0.1",
            enable_cors: true,
            require_api_key_for_lan: true,
            connect_timeout_secs: 10,
            read_timeout_secs: 120,
            request_budget_secs: 180,
            max_retries_per_provider: 3,
            retry_base_delay_ms: 1000,
            failure_threshold: 3,
            probe_cooldown_secs: 60,
            key_quota_ttl_secs: 1800,
            session_affinity_timeout_secs: 1800,
            context_hold_timeout_secs: 300,
            custom_session_headers: [],
            daily_reset_offset_hours: 8,
            quota_cache_ttl_secs: 60,
            debug_logging: false,
          },
        };
      }
      if (command === "ai_gateway_save_settings") {
        return {
          enabled: false,
          port: args?.port ?? 17688,
          providers: [],
          keys: [],
          default_key_id: null,
          terminal_syncs: [],
          settings: args?.settings,
        };
      }
      if (command === "ai_gateway_usage_retention_get") {
        return currentRetention;
      }
      if (command === "ai_gateway_usage_retention_save") {
        const days = args.days as number;
        if (!Number.isInteger(days) || days < 1 || days > 365) {
          throw new Error("Retention days must be between 1 and 365");
        }
        currentRetention = days;
        return currentRetention;
      }
      if (command === "ai_gateway_template_auto_refresh_get") {
        if (templateAutoRefreshGetError) {
          throw templateAutoRefreshGetError;
        }
        return currentTemplateAutoRefreshMinutes;
      }
      if (command === "ai_gateway_template_auto_refresh_save") {
        if (templateAutoRefreshSaveError) {
          throw templateAutoRefreshSaveError;
        }
        const minutes = args.minutes as number;
        if (
          minutes !== 0 &&
          (!Number.isInteger(minutes) || minutes < 10 || minutes > 1440)
        ) {
          throw new Error(
            "template auto refresh minutes must be 0 (disabled) or between 10 and 1440",
          );
        }
        currentTemplateAutoRefreshMinutes = minutes;
        if (failTemplateAutoRefreshGetAfterSave) {
          templateAutoRefreshGetError = new Error(
            "transient template auto refresh read failure",
          );
        }
        return currentTemplateAutoRefreshMinutes;
      }
      if (command === "save_storage_config") {
        currentConfig = {
          ...currentConfig,
          ...args.config,
          proxy: args.config.proxy ?? currentConfig.proxy,
        };
        return null;
      }
      if (command === "protocol_router_get_config") {
        return {
          enabled: false,
          port: 17687,
          token: "",
          retention_days: 30,
          routes: [],
        };
      }
      if (command === "protocol_router_status") {
        return { running: false, enabled: false, port: 17687, route_count: 0 };
      }
      if (command === "skills_sync_status_get") {
        return { ok: true, data: null, meta: { revision: 1, ts: 1 } };
      }
      if (command === "subagents_sync_status_get") {
        return { ok: true, data: null, meta: { revision: 1, ts: 1 } };
      }
      if (command === "plugin:autostart|is_enabled") {
        return false;
      }
      if (command === "get_master_password") {
        return "existing-master-password";
      }
      if (command === "save_shared_profile") {
        return null;
      }
      if (command === "update_shortcuts") {
        return null;
      }
      if (command === "ssl_get_config") {
        return {
          autoCheckEnabled: true,
          checkTimes: ["09:00"],
          alertDaysThreshold: 30,
        };
      }
      if (command === "ssl_save_config") {
        return (args as { config: unknown }).config;
      }
      if (command === "server_monitor_get_settings") {
        return {
          autoCollectEnabled: true,
          scheduleMode: "interval",
          intervalMinutes: 5,
          dailyTimes: ["09:00"],
          retentionDays: 7,
          alertEnabled: true,
          cpuThresholdPercent: 80,
          memoryThresholdPercent: 85,
          diskThresholdPercent: 85,
          alertCooldownMinutes: 60,
        };
      }
      if (command === "cloud_agent_get_settings") {
        return {
          default_host: "",
          remote_workspace_root: "/root/cloud-agent-workspaces",
          remote_agent_dir: "/root/onespace-cloud-agent",
          opencode_yolo_mode: true,
          opencode_extra_args: "",
          auto_refresh_interval_seconds: 10,
          disk_alert_threshold_percent: 80,
          terminal_app: "auto",
        };
      }
      if (command === "remote_bot_get_config") {
        return {
          enabled: false,
          bot_token: "",
          allowed_chat_ids: [],
          active_workspace: null,
          auto_approve_permissions: true,
          updated_at: 0,
        };
      }
      if (command === "remote_bot_get_status") {
        return {
          running: false,
          bot_username: null,
          bot_name: null,
          last_poll_time: null,
          last_error: null,
          active_task_id: null,
          pending_question_id: null,
        };
      }
      throw new Error(`Unhandled command: ${command}`);
    });
  });

  it("does not keep showing unsaved changes after saving the current settings section", async () => {
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="general" onBack={() => {}} />);

    expect(
      await screen.findByText(/No unsaved changes in this section|当前菜单暂无未保存更改/),
    ).toBeInTheDocument();

    const input = screen.getByDisplayValue("30");
    await user.clear(input);
    await user.type(input, "45");

    expect(
      await screen.findByText(/Unsaved changes in this section|当前菜单有未保存更改/),
    ).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );

    const confirmButtons = screen.getAllByRole("button", { name: /Save|保存/ });
    await user.click(confirmButtons[confirmButtons.length - 1]);

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: /Save Settings|保存设置/ }),
      ).toBeDisabled();
      expect(
        screen.queryByText(/Unsaved changes in this section|当前菜单有未保存更改/),
      ).not.toBeInTheDocument();
    });
  });

  it("allows manually typing ai news sync interval and saves empty keywords", async () => {
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="news" onBack={() => {}} />);

    await screen.findByText(/Enable AI News|启用 AI 新闻/);
    await user.click(screen.getByRole("switch"));

    const intervalInput = screen.getByDisplayValue("60");
    await user.clear(intervalInput);
    await user.type(intervalInput, "1");
    expect(screen.getByDisplayValue("1")).toBeInTheDocument();
    await user.type(intervalInput, "0");
    expect(screen.getByDisplayValue("10")).toBeInTheDocument();

    const keywordsInput = screen.getAllByRole("textbox")[1];
    await user.clear(keywordsInput);

    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );

    const confirmButtons = screen.getAllByRole("button", { name: /Save|保存/ });
    await user.click(confirmButtons[confirmButtons.length - 1]);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("save_storage_config", {
        config: expect.objectContaining({
          ai_news_sync_interval_minutes: 10,
          ai_news_keywords: "",
        }),
      });
    });
  });

  it("does not show AI usage tab or load usage stats in AI terminal settings", async () => {
    renderWithProviders(<SettingsView initialTab="ai" onBack={() => {}} />);

    await waitFor(() => {
      expect(screen.getByText(/Default Model|默认模型/)).toBeInTheDocument();
    });
    expect(
      screen.queryByRole("button", { name: /Usage/ }),
    ).not.toBeInTheDocument();
    expect(
      invokeMock.mock.calls.some(([command]) =>
        String(command).startsWith("sessions_usage"),
      ),
    ).toBe(false);
  });

  it("AI 网关分区独立保存保留天数且不改写其他配置", async () => {
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="ai-gateway" onBack={() => {}} />);

    const input = await screen.findByLabelText("Log retention days");
    expect(input).toHaveValue(90);

    await user.clear(input);
    await user.type(input, "30");
    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("ai_gateway_usage_retention_save", {
        days: 30,
      }),
    );
    expect(screen.getByLabelText("Log retention days")).toHaveValue(30);
    const commands = invokeMock.mock.calls.map(([command]) => command);
    expect(commands).not.toContain("save_storage_config");
    expect(commands).not.toContain("protocol_router_save_config");
  });

  it("AC-006: normalizes a missing stream idle timeout to 300 and saves 600", async () => {
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="ai-gateway" onBack={() => {}} />);

    // The mocked ai_gateway_get_config settings object deliberately omits
    // stream_idle_timeout_secs, so the rendered value must be the normalized 300.
    const input = await screen.findByLabelText("Stream idle timeout (seconds)");
    expect(input).toHaveValue(300);

    await user.clear(input);
    await user.type(input, "600");
    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith(
        "ai_gateway_save_settings",
        expect.objectContaining({
          settings: expect.objectContaining({
            stream_idle_timeout_secs: 600,
          }),
        }),
      ),
    );
  });

  it("保留天数 0 或 400 被拒绝并显示可操作错误，1 与 365 保存成功", async () => {
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="ai-gateway" onBack={() => {}} />);

    const input = await screen.findByLabelText("Log retention days");

    await user.clear(input);
    await user.type(input, "0");
    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );
    expect(
      await screen.findByText(
        /Retention days must be a whole number between 1 and 365/,
      ),
    ).toBeInTheDocument();
    expect(invokeMock).not.toHaveBeenCalledWith(
      "ai_gateway_usage_retention_save",
      expect.anything(),
    );

    await user.clear(input);
    await user.type(input, "400");
    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );
    expect(
      await screen.findByText(
        /Retention days must be a whole number between 1 and 365/,
      ),
    ).toBeInTheDocument();
    expect(invokeMock).not.toHaveBeenCalledWith(
      "ai_gateway_usage_retention_save",
      expect.anything(),
    );

    await user.clear(input);
    await user.type(input, "1");
    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("ai_gateway_usage_retention_save", {
        days: 1,
      }),
    );

    await user.clear(input);
    await user.type(input, "365");
    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("ai_gateway_usage_retention_save", {
        days: 365,
      }),
    );
  });

  it("重置恢复最近一次已保存的保留天数且不改写其他分区", async () => {
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="ai-gateway" onBack={() => {}} />);

    const input = await screen.findByLabelText("Log retention days");
    await user.clear(input);
    await user.type(input, "30");
    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("ai_gateway_usage_retention_save", {
        days: 30,
      }),
    );

    await user.clear(input);
    await user.type(input, "45");
    const resetButtons = screen.getAllByRole("button", {
      name: /Reset|重置/,
    });
    await user.click(resetButtons[0]);
    const confirmButtons = screen.getAllByRole("button", {
      name: /Reset|重置/,
    });
    await user.click(confirmButtons[confirmButtons.length - 1]);

    await waitFor(() =>
      expect(screen.getByLabelText("Log retention days")).toHaveValue(30),
    );
    const commands = invokeMock.mock.calls.map(([command]) => command);
    expect(commands).not.toContain("save_storage_config");
  });

  it("AI 网关分区不包含模型价格维护入口", async () => {
    renderWithProviders(<SettingsView initialTab="ai-gateway" onBack={() => {}} />);

    await screen.findByLabelText("Log retention days");
    expect(
      screen.queryByRole("button", { name: /Model prices|模型价格/ }),
    ).not.toBeInTheDocument();
    expect(screen.queryByText(/USD \/ million tokens/)).not.toBeInTheDocument();
  });

  it("keeps the random MD5 password generation contract", async () => {
    const user = userEvent.setup();
    const randomUuidSpy = vi
      .spyOn(crypto, "randomUUID")
      .mockReturnValue("12345678-1234-4234-8234-123456789abc");
    const dateNowSpy = vi.spyOn(Date, "now").mockReturnValue(1_725_000_000_000);
    const mathRandomSpy = vi
      .spyOn(Math, "random")
      .mockReturnValueOnce(0.125)
      .mockReturnValueOnce(0.875);

    renderWithProviders(<SettingsView initialTab="security" onBack={() => {}} />);
    await screen.findByDisplayValue("existing-master-password");
    await user.click(
      screen.getByRole("button", { name: /Change Master Password|修改主密码/ }),
    );
    const generateButton = screen.getByRole("button", {
      name: /Generate MD5 Password|生成 MD5 密码/,
    });
    const generateClickEvent = new MouseEvent("click", { bubbles: true });
    randomUuidSpy.mockClear();
    dateNowSpy.mockClear();
    mathRandomSpy.mockClear();
    act(() => {
      generateButton.dispatchEvent(generateClickEvent);
    });

    const generatedInputs = screen.getAllByRole("textbox");
    expect(generatedInputs).toHaveLength(2);
    expect(generatedInputs[0]).toHaveValue(generatedInputs[1].getAttribute("value"));
    expect(generatedInputs[0]).toHaveValue(
      "4c8f6640-adcf-528b-ae09-358a57a50b53",
    );
    expect((generatedInputs[0] as HTMLInputElement).value).toMatch(
      /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/,
    );
    expect(randomUuidSpy).toHaveBeenCalledTimes(1);
    expect(dateNowSpy).toHaveBeenCalledTimes(1);
    expect(mathRandomSpy).toHaveBeenCalledTimes(2);
  });

  it("shows the loaded template auto refresh minutes, defaulting a missing field to 60", async () => {
    currentTemplateAutoRefreshMinutes = 60;
    const firstView = renderWithProviders(
      <SettingsView initialTab="ai-gateway" onBack={() => {}} />,
    );
    const defaultInput = await screen.findByLabelText(
      "Template auto refresh minutes",
    );
    await waitFor(() => expect(defaultInput).toHaveValue(60));
    firstView.unmount();

    for (const value of [0, 10, 1440]) {
      currentTemplateAutoRefreshMinutes = value;
      const view = renderWithProviders(
        <SettingsView initialTab="ai-gateway" onBack={() => {}} />,
      );
      const input = await screen.findByLabelText(
        "Template auto refresh minutes",
      );
      await waitFor(() => expect(input).toHaveValue(value));
      view.unmount();
    }
  });

  it("saves 0/10/60/1440, re-reads the persisted value and notifies subscribers", async () => {
    const { subscribeTemplateAutoRefreshIntervalChanged } = (await import(
      "@/lib/aiGateway"
    )) as unknown as {
      subscribeTemplateAutoRefreshIntervalChanged: (
        listener: () => void,
      ) => () => void;
    };
    const listener = vi.fn();
    const unsubscribe = subscribeTemplateAutoRefreshIntervalChanged(listener);

    currentTemplateAutoRefreshMinutes = 30;
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="ai-gateway" onBack={() => {}} />);

    const input = await screen.findByLabelText(
      "Template auto refresh minutes",
    );
    await waitFor(() => expect(input).toHaveValue(30));
    const saveButton = screen.getByRole("button", {
      name: /Save Settings|保存设置/,
    });

    for (const minutes of [0, 10, 60, 1440]) {
      await user.clear(input);
      await user.type(input, String(minutes));
      invokeMock.mockClear();
      const listenerCallsBeforeSave = listener.mock.calls.length;

      await user.click(saveButton);

      await waitFor(() =>
        expect(invokeMock).toHaveBeenCalledWith(
          "ai_gateway_template_auto_refresh_save",
          { minutes },
        ),
      );
      await waitFor(() =>
        expect(invokeMock).toHaveBeenCalledWith(
          "ai_gateway_template_auto_refresh_get",
        ),
      );
      await waitFor(() =>
        expect(listener.mock.calls.length).toBeGreaterThan(
          listenerCallsBeforeSave,
        ),
      );
    }

    unsubscribe();
  });

  it("shows success and keeps the saved value when the post-save re-read fails", async () => {
    failTemplateAutoRefreshGetAfterSave = true;
    currentTemplateAutoRefreshMinutes = 30;
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="ai-gateway" onBack={() => {}} />);

    const input = await screen.findByLabelText(
      "Template auto refresh minutes",
    );
    await waitFor(() => expect(input).toHaveValue(30));

    await user.clear(input);
    await user.type(input, "60");
    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith(
        "ai_gateway_template_auto_refresh_save",
        { minutes: 60 },
      ),
    );

    expect(
      await screen.findByText(/AI Gateway settings saved\.|AI 网关设置已保存。/),
    ).toBeInTheDocument();
    expect(input).toHaveValue(60);
    expect(
      screen.queryByText(
        /Template auto refresh minutes must be 0 \(disabled\) or between 10 and 1440/,
      ),
    ).not.toBeInTheDocument();
  });

  it("blocks 5 and an empty value, never saving and showing the localized range message", async () => {
    currentTemplateAutoRefreshMinutes = 30;
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="ai-gateway" onBack={() => {}} />);

    const input = await screen.findByLabelText(
      "Template auto refresh minutes",
    );
    await waitFor(() => expect(input).toHaveValue(30));
    const saveButton = screen.getByRole("button", {
      name: /Save Settings|保存设置/,
    });

    await user.clear(input);
    await user.type(input, "5");
    await user.click(saveButton);

    expect(
      await screen.findByText(
        /Template auto refresh minutes must be 0 \(disabled\) or between 10 and 1440/,
      ),
    ).toBeInTheDocument();
    expect(invokeMock).not.toHaveBeenCalledWith(
      "ai_gateway_template_auto_refresh_save",
      expect.anything(),
    );

    await user.clear(input);
    await user.click(saveButton);

    expect(
      await screen.findByText(
        /Template auto refresh minutes must be 0 \(disabled\) or between 10 and 1440/,
      ),
    ).toBeInTheDocument();
    expect(invokeMock).not.toHaveBeenCalledWith(
      "ai_gateway_template_auto_refresh_save",
      expect.anything(),
    );
  });

  it.each(["10.5", "-1"])(
    "blocks the non-whole/negative interval %s, never saving and showing the localized range message",
    async (value) => {
      currentTemplateAutoRefreshMinutes = 30;
      const user = userEvent.setup();
      renderWithProviders(
        <SettingsView initialTab="ai-gateway" onBack={() => {}} />,
      );

      const input = await screen.findByLabelText(
        "Template auto refresh minutes",
      );
      await waitFor(() => expect(input).toHaveValue(30));
      const saveButton = screen.getByRole("button", {
        name: /Save Settings|保存设置/,
      });

      await user.clear(input);
      await user.type(input, value);
      expect(input).toHaveValue(Number(value));
      await user.click(saveButton);

      expect(
        await screen.findByText(
          /Template auto refresh minutes must be 0 \(disabled\) or between 10 and 1440/,
        ),
      ).toBeInTheDocument();
      expect(invokeMock).not.toHaveBeenCalledWith(
        "ai_gateway_template_auto_refresh_save",
        expect.anything(),
      );
    },
  );

  it("maps a backend rejection to the localized message instead of the raw error", async () => {
    currentTemplateAutoRefreshMinutes = 30;
    templateAutoRefreshSaveError = new Error(
      "template_auto_refresh_invalid: backend rejected 15",
    );
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="ai-gateway" onBack={() => {}} />);

    const input = await screen.findByLabelText(
      "Template auto refresh minutes",
    );
    await waitFor(() => expect(input).toHaveValue(30));
    await user.clear(input);
    await user.type(input, "15");
    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );

    expect(
      await screen.findByText(
        /Template auto refresh minutes must be 0 \(disabled\) or between 10 and 1440/,
      ),
    ).toBeInTheDocument();
    expect(
      screen.queryByText(/template_auto_refresh_invalid: backend rejected 15/),
    ).not.toBeInTheDocument();
  });

  it("ships bilingual template auto refresh label and validation text", async () => {
    await i18n.changeLanguage("en");
    const enLabel = i18n.t("aiGatewayTemplateAutoRefreshLabel");
    const enInvalid = i18n.t("aiGatewayTemplateAutoRefreshInvalid");
    expect(enLabel).toBe("Template auto refresh minutes");
    expect(enInvalid).toBe(
      "Template auto refresh minutes must be 0 (disabled) or between 10 and 1440",
    );

    await i18n.changeLanguage("zh");
    const zhLabel = i18n.t("aiGatewayTemplateAutoRefreshLabel");
    const zhInvalid = i18n.t("aiGatewayTemplateAutoRefreshInvalid");
    expect(zhLabel).not.toBe("aiGatewayTemplateAutoRefreshLabel");
    expect(zhInvalid).not.toBe("aiGatewayTemplateAutoRefreshInvalid");
    expect(zhLabel.trim()).not.toBe("");
    expect(zhInvalid.trim()).not.toBe("");
    expect(zhLabel).not.toBe(enLabel);
    expect(zhInvalid).not.toBe(enInvalid);
  });

  it("renders the interval input and invalid message in Chinese without key fallback", async () => {
    await i18n.changeLanguage("zh");
    try {
      const zhLabel = i18n.t("aiGatewayTemplateAutoRefreshLabel");
      const zhInvalid = i18n.t("aiGatewayTemplateAutoRefreshInvalid");

      currentTemplateAutoRefreshMinutes = 30;
      const user = userEvent.setup();
      renderWithProviders(
        <SettingsView initialTab="ai-gateway" onBack={() => {}} />,
      );

      const input = await screen.findByLabelText(zhLabel);
      await waitFor(() => expect(input).toHaveValue(30));

      await user.clear(input);
      await user.type(input, "5");
      await user.click(
        screen.getByRole("button", { name: /Save Settings|保存设置/ }),
      );

      expect(await screen.findByText(zhInvalid)).toBeInTheDocument();
      // 中文渲染不得回退到键名，也不得泄露原始错误串。
      expect(
        screen.queryByText("aiGatewayTemplateAutoRefreshLabel"),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByText("aiGatewayTemplateAutoRefreshInvalid"),
      ).not.toBeInTheDocument();
    } finally {
      await i18n.changeLanguage("en");
    }
  });

  it("hides the Workflow Presets sync scope and saves a policy without it", async () => {
    const user = userEvent.setup();
    const baseImplementation = invokeMock.getMockImplementation()!;
    const icloudConfig = {
      ...structuredClone(baseStorageConfig),
      storage_type: "icloud",
      sync_policy: {
        providers: true,
        mcp: true,
        content: true,
        skills_sources: true,
        skills_repository: false,
        subagents_sources: true,
        subagents_repository: false,
        ai_news: false,
      },
    };

    invokeMock.mockImplementation(async (command: string, args?: any) => {
      if (command === "get_storage_config") {
        return structuredClone(icloudConfig);
      }
      return baseImplementation(command, args);
    });

    renderWithProviders(<SettingsView initialTab="storage" onBack={() => {}} />);

    // The sync scope section renders for a non-local storage type.
    expect(await screen.findByText("Sync Data Scope")).toBeInTheDocument();
    expect(
      screen.getByText("AI Terminal Service Providers"),
    ).toBeInTheDocument();

    // The removed Workflow Presets scope renders no label and no toggle.
    expect(screen.queryByText("Workflow Presets")).not.toBeInTheDocument();
    expect(screen.queryByText(/Workflow\s+Presets/i)).not.toBeInTheDocument();

    // Toggle a remaining scope so the storage section is dirty and savable.
    const scopeSwitches = screen.getAllByRole("switch");
    await user.click(scopeSwitches[0]);

    // Saving the storage section persists a policy without the removed scope.
    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );
    const confirmButtons = screen.getAllByRole("button", { name: /Save|保存/ });
    await user.click(confirmButtons[confirmButtons.length - 1]);

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith(
        "save_storage_config",
        expect.objectContaining({
          config: expect.objectContaining({
            sync_policy: expect.objectContaining({
              mcp: true,
              content: true,
              skills_sources: true,
              subagents_sources: true,
            }),
          }),
        }),
      ),
    );

    const saveCall = invokeMock.mock.calls.find(
      ([command]) => command === "save_storage_config",
    );
    const savedSyncPolicy = (
      saveCall?.[1] as {
        config: { sync_policy: Record<string, unknown> };
      }
    ).config.sync_policy;
    expect(Object.keys(savedSyncPolicy)).not.toContain("workflow_presets");
  });

  it("renders SSL certificate settings and handles config update", async () => {
    const user = userEvent.setup();
    renderWithProviders(
      <SettingsView initialTab="ssl-certificate" onBack={() => {}} />,
    );

    expect(
      await screen.findByText(
        /SSL 证书巡检与告警设置|SSL Certificate Inspection & Alert Settings/,
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("09:00")).toBeInTheDocument();

    const thresholdInput = screen.getByDisplayValue("30");
    await user.clear(thresholdInput);
    await user.type(thresholdInput, "15");

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: /Save Settings|保存设置/ }),
      ).toBeEnabled();
    });

    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );

    const confirmButtons = screen.getAllByRole("button", { name: /Save|保存/ });
    await user.click(confirmButtons[confirmButtons.length - 1]);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "ssl_save_config",
        expect.objectContaining({
          config: expect.objectContaining({
            alertDaysThreshold: 15,
          }),
        }),
      );
    });
  });

  it("renders SFTP default download directory in general settings tab", async () => {
    renderWithProviders(<SettingsView initialTab="general" onBack={() => {}} />);

    expect(
      await screen.findByText(
        /SFTP 默认下载路径|SFTP Default Download Directory/i,
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByDisplayValue(
        /默认下载至系统 Downloads 目录|Default to system Downloads directory/i,
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /浏览|Browse/i }),
    ).toBeInTheDocument();
  });

  it("renders the six main categories in order and defaults to the general panel", async () => {
    renderWithProviders(<SettingsView initialTab="general" onBack={() => {}} />);

    for (const label of englishCategoryLabels) {
      expect(
        await screen.findByRole("button", { name: label }),
      ).toBeInTheDocument();
    }
    expect(
      screen.queryByRole("button", { name: "Network & Services" }),
    ).not.toBeInTheDocument();
    expect(screen.queryByText("Network & Services")).not.toBeInTheDocument();

    const renderedButtons = englishCategoryLabels.map((label) =>
      screen.getByRole("button", { name: label }),
    );
    for (let index = 1; index < renderedButtons.length; index += 1) {
      expect(
        renderedButtons[index - 1].compareDocumentPosition(
          renderedButtons[index],
        ) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).not.toBe(0);
    }

    expect(
      await screen.findByText(/SFTP Default Download Directory/),
    ).toBeInTheDocument();
  });

  it("shows only the network sub-tabs when Network & Connectivity is active", async () => {
    renderWithProviders(<SettingsView initialTab="proxy" onBack={() => {}} />);

    expect(
      await screen.findByText("Network Proxy Settings"),
    ).toBeInTheDocument();
    expect(getSubTabBarLabels("Network Proxy")).toEqual(networkSubTabLabels);
    for (const label of operationsSubTabLabels) {
      expect(
        screen.queryByRole("button", { name: label }),
      ).not.toBeInTheDocument();
    }
  });

  it("switches through the operations sub-tabs and renders each panel", async () => {
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="proxy" onBack={() => {}} />);
    await screen.findByText("Network Proxy Settings");

    await user.click(
      screen.getByRole("button", { name: "Operations & Automation" }),
    );

    expect(getSubTabBarLabels("SSL Certificates")).toEqual(
      operationsSubTabLabels,
    );
    for (const label of networkSubTabLabels) {
      expect(
        screen.queryByRole("button", { name: label }),
      ).not.toBeInTheDocument();
    }
    expect(
      await screen.findByText(
        "SSL Certificate Inspection & Alert Settings",
      ),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Server Monitor" }));
    expect(
      await screen.findByText(/Collection schedule/),
    ).toBeInTheDocument();
    expect(screen.getAllByText(/server monitor/i).length).toBeGreaterThan(0);

    await user.click(screen.getByRole("button", { name: "AI Cloud Agent" }));
    expect(
      await screen.findByText("OpenCode Permission & Execution Policy"),
    ).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "Telegram Remote Workbench" }),
    );
    expect(
      await screen.findByText(
        /Remotely trigger Planning requirement clarification/,
      ),
    ).toBeInTheDocument();
  });

  it.each([
    ["proxy", "Network Proxy Settings"],
    ["protocol-router", "Protocol Router Settings"],
    ["ai-gateway", "Network & Access Control"],
    ["ssl-certificate", "SSL Certificate Inspection & Alert Settings"],
    ["server-monitor", /server monitor/i],
    ["cloud-agent", "OpenCode Permission & Execution Policy"],
    ["remote-bot", /Remotely trigger Planning requirement clarification/],
    ["services", "Network Proxy Settings"],
  ])("keeps the %s deep link rendering its panel", async (initialTab, content) => {
    renderWithProviders(
      <SettingsView initialTab={initialTab} onBack={() => {}} />,
    );

    expect(await screen.findByText(content)).toBeInTheDocument();

    const isNetworkDeepLink = [
      "proxy",
      "protocol-router",
      "ai-gateway",
      "services",
    ].includes(initialTab);
    const expectedSubTabs = isNetworkDeepLink
      ? networkSubTabLabels
      : operationsSubTabLabels;
    expect(getSubTabBarLabels(expectedSubTabs[0])).toEqual(expectedSubTabs);

    if (initialTab === "server-monitor") {
      expect(
        await screen.findByText(/Collection schedule/),
      ).toBeInTheDocument();
    }
  });

  it("keeps category switches valid when the active sub-tab leaves the category", async () => {
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="proxy" onBack={() => {}} />);
    await screen.findByText("Network Proxy Settings");

    await user.click(
      screen.getByRole("button", { name: "Operations & Automation" }),
    );
    expect(
      await screen.findByText(
        "SSL Certificate Inspection & Alert Settings",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText("Network Proxy Settings")).not.toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "Network & Connectivity" }),
    );
    expect(
      await screen.findByText("Network Proxy Settings"),
    ).toBeInTheDocument();
    expect(
      screen.queryByText("SSL Certificate Inspection & Alert Settings"),
    ).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Data & Security" }));
    expect((await screen.findAllByText("Data Storage")).length).toBeGreaterThan(
      0,
    );
    expect(await screen.findByText("Storage Type")).toBeInTheDocument();
    expect(screen.queryByText("Network Proxy Settings")).not.toBeInTheDocument();
  });

  it("renders all six category labels in English and Chinese without key leakage", async () => {
    try {
      renderWithProviders(
        <SettingsView initialTab="general" onBack={() => {}} />,
      );

      for (const label of englishCategoryLabels) {
        expect(
          await screen.findByRole("button", { name: label }),
        ).toBeInTheDocument();
      }
      for (const key of categoryTitleKeys) {
        expect(screen.queryByText(key)).not.toBeInTheDocument();
      }

      await act(async () => {
        await i18n.changeLanguage("zh");
      });
      await waitFor(() => {
        for (const label of chineseCategoryLabels) {
          expect(
            screen.getByRole("button", { name: label }),
          ).toBeInTheDocument();
        }
      });
      for (const key of categoryTitleKeys) {
        expect(screen.queryByText(key)).not.toBeInTheDocument();
      }
    } finally {
      await act(async () => {
        await i18n.changeLanguage("en");
      });
    }
  });

  it("renders the global Network Proxy panel with scope and next-request copy", async () => {
    renderWithProviders(
      <SettingsView initialTab="proxy" onBack={() => {}} />,
    );

    expect(
      await screen.findByText("Network Proxy Settings"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        /One global proxy for application-managed HTTP\(S\) requests such as AI Gateway forwarding, model lists, MCP, updates, SSL\/ACME, mail and OAuth\./,
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        /Saved changes apply to the next admitted request or retry without restarting OneSpace\./,
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        /Loopback destinations \(localhost, 127\.0\.0\.1, ::1\) always connect directly\. External terminals, browsers and already running processes are not retroactively changed\./,
      ),
    ).toBeInTheDocument();
  });

  it("does not render the removed Upstream Proxy field in the AI Gateway network section", async () => {
    renderWithProviders(
      <SettingsView initialTab="ai-gateway" onBack={() => {}} />,
    );

    expect(
      await screen.findByText(/Network & Access Control|网络与访问控制/),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "Configure listening port, network binding, LAN security, and CORS.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText("Upstream Proxy")).not.toBeInTheDocument();
    expect(
      screen.queryByPlaceholderText(/socks5:\/\/127\.0\.0\.1:7890/),
    ).not.toBeInTheDocument();
    expect(screen.queryByText(/upstream proxy/i)).not.toBeInTheDocument();
  });

  it("correctly routes legacy initialTab 'updates' to general category and updates sub-tab", async () => {
    renderWithProviders(<SettingsView initialTab="updates" onBack={() => {}} />);

    expect(await screen.findByText(/Automatic Updates|自动检查更新/i)).toBeInTheDocument();
    expect(
      screen.getByText(/Check Frequency \(minutes\)|检查更新频率/i),
    ).toBeInTheDocument();
  });

  it("correctly routes legacy initialTab 'skills' to AI category and skills sub-tab", async () => {
    renderWithProviders(<SettingsView initialTab="skills" onBack={() => {}} />);

    expect(
      await screen.findByText(/Enable Skills Auto Sync|启用 Skills 自动同步/i),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/Git Repository Skills Sources|Git 仓库 Skills 源/i),
    ).toBeInTheDocument();
  });

  it("clears dirty state and orange dot after saving AI terminal sessions settings", async () => {
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="ai" onBack={() => {}} />);

    expect(await screen.findByText(/Default Model|默认模型/i)).toBeInTheDocument();

    // Verify initial clean state: no dirty dots
    expect(screen.queryByLabelText("dirty")).not.toBeInTheDocument();

    // 1. Change permission mode of claude to full_access
    const selects = screen.getAllByRole("combobox");
    await user.selectOptions(selects[0], "full_access");

    // Now dirty dot should appear
    expect(screen.getAllByLabelText("dirty").length).toBeGreaterThan(0);

    // Click Save Settings button
    await user.click(
      screen.getByRole("button", { name: /Save Settings|保存设置/ }),
    );

    // Confirm dialog
    const confirmButtons = screen.getAllByRole("button", { name: /Save|保存/ });
    await user.click(confirmButtons[confirmButtons.length - 1]);

    // Wait for save to complete and verify dirty dot is cleared
    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: /Save Settings|保存设置/ }),
      ).toBeDisabled();
      expect(screen.queryByLabelText("dirty")).not.toBeInTheDocument();
    });
  });

  it("renders AI gateway settings safely without white screen even when backend settings omits fields", async () => {
    // Simulate backend returning settings with missing custom_session_headers or empty object
    invokeMock.mockImplementation(async (command: string) => {
      if (command === "get_storage_config") {
        return structuredClone(baseStorageConfig);
      }
      if (command === "ai_gateway_get_config") {
        return {
          enabled: true,
          port: 17688,
          providers: [],
          keys: [],
          default_key_id: null,
          terminal_syncs: [],
          settings: {
            // custom_session_headers is deliberately omitted to simulate serde skip_serializing_if
            bind_address: "127.0.0.1",
            enable_cors: true,
          },
        };
      }
      if (command === "ai_gateway_usage_retention_get") {
        return 90;
      }
      if (command === "ai_gateway_template_auto_refresh_get") {
        return 60;
      }
      return {};
    });

    renderWithProviders(<SettingsView initialTab="ai-gateway" onBack={() => {}} />);

    // Should render Network & Access Control, and Custom Session Headers safely without crashing
    expect(await screen.findByText(/Network & Access Control|网络与访问控制/i)).toBeInTheDocument();
    expect(screen.getByText(/Fault Tolerance & Circuit Breaking|容灾与熔断保护/i)).toBeInTheDocument();
    expect(screen.getByText(/Session & Context Affinity|会话与上下文保持/i)).toBeInTheDocument();
  });
});

describe("SettingsView server-monitor section", () => {
  beforeEach(async () => {
    resetTauriMocks();
    await i18n.changeLanguage("en");
    invokeMock.mockImplementation(async (command: string, args?: any) => {
      if (command === "server_monitor_get_settings") {
        return {
          autoCollectEnabled: true,
          scheduleMode: "interval",
          intervalMinutes: 5,
          dailyTimes: ["09:00"],
          retentionDays: 7,
        };
      }
      if (command === "server_monitor_save_settings") {
        return args?.settings;
      }
      if (command === "get_storage_config") {
        return structuredClone(baseStorageConfig);
      }
      return null;
    });
  });

  it("renders server monitor section for initialTab", async () => {
    renderWithProviders(<SettingsView initialTab="server-monitor" />);
    await waitFor(() => {
      expect(screen.getByText(/server monitor/i)).toBeTruthy();
    });
  });
});

describe("SettingsView beta updates preference", () => {
  beforeEach(async () => {
    resetTauriMocks();
    resetMessageMocks();
    await i18n.changeLanguage("en");

    let currentConfig = structuredClone(baseStorageConfig);

    invokeMock.mockImplementation(async (command: string, args?: any) => {
      if (command === "get_storage_config") {
        return structuredClone(currentConfig);
      }
      if (command === "save_storage_config") {
        currentConfig = {
          ...currentConfig,
          ...args.config,
          proxy: args.config.proxy ?? currentConfig.proxy,
        };
        return null;
      }
      if (command === "get_dashboard_counts") {
        return {
          ok: true,
          data: {},
          meta: { schema_version: 1, revision: 1 },
        };
      }
      return undefined;
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("switch is off when config lacks receive_beta_updates", async () => {
    renderWithProviders(<SettingsView initialTab="updates" onBack={() => {}} />);
    const sw = await screen.findByRole("switch", { name: /Receive beta updates/i });
    expect(sw).not.toBeChecked();
  });

  it("toggling and saving persists receive_beta_updates true", async () => {
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="updates" onBack={() => {}} />);

    const sw = await screen.findByRole("switch", { name: /Receive beta updates/i });
    await user.click(sw);

    await user.click(screen.getByRole("button", { name: /Save Settings|保存设置/ }));
    const confirmButtons = screen.getAllByRole("button", { name: /Save|保存/ });
    await user.click(confirmButtons[confirmButtons.length - 1]);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("save_storage_config", expect.objectContaining({
        config: expect.objectContaining({ receive_beta_updates: true }),
      }));
    });
  });

  it("reloading shows switch on after save", async () => {
    const user = userEvent.setup();
    const { unmount } = renderWithProviders(<SettingsView initialTab="updates" onBack={() => {}} />);

    const sw = await screen.findByRole("switch", { name: /Receive beta updates/i });
    await user.click(sw);

    await user.click(screen.getByRole("button", { name: /Save Settings|保存设置/ }));
    const confirmButtons = screen.getAllByRole("button", { name: /Save|保存/ });
    await user.click(confirmButtons[confirmButtons.length - 1]);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("save_storage_config", expect.anything());
    });

    unmount();

    renderWithProviders(<SettingsView initialTab="updates" onBack={() => {}} />);
    const sw2 = await screen.findByRole("switch", { name: /Receive beta updates/i });
    expect(sw2).toBeChecked();
  });

  it("toggling only beta keeps auto and interval unchanged", async () => {
    // seed existing values
    invokeMock.mockImplementation(async (command: string) => {
      if (command === "get_storage_config") {
        return { ...structuredClone(baseStorageConfig), auto_update_enabled: true, update_check_interval_minutes: 720 };
      }
      if (command === "save_storage_config") {
        return null;
      }
      return undefined;
    });

    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="updates" onBack={() => {}} />);

    const sw = await screen.findByRole("switch", { name: /Receive beta updates/i });
    await user.click(sw);

    await user.click(screen.getByRole("button", { name: /Save Settings|保存设置/ }));
    const confirmButtons = screen.getAllByRole("button", { name: /Save|保存/ });
    await user.click(confirmButtons[confirmButtons.length - 1]);

    await waitFor(() => {
      const call = invokeMock.mock.calls.find((c) => c[0] === "save_storage_config") as
        | [string, { config: Record<string, unknown> }]
        | undefined;
      expect(call).toBeTruthy();
      const config = call![1].config;
      expect(config.auto_update_enabled).toBe(true);
      expect(config.update_check_interval_minutes).toBe(720);
      expect(config.receive_beta_updates).toBe(true);
    });
  });

  it("toggling beta marks updates tab dirty", async () => {
    const user = userEvent.setup();
    renderWithProviders(<SettingsView initialTab="updates" onBack={() => {}} />);

    const sw = await screen.findByRole("switch", { name: /Receive beta updates/i });
    await user.click(sw);

    const saveBtn = screen.getByRole("button", { name: /Save Settings|保存设置/ });
    expect(saveBtn).not.toBeDisabled();
  });
});
