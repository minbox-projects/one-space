import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  AlertCircle,
  ChevronDown,
  ChevronUp,
  Layers,
  Plus,
  Search,
  Trash2,
  X,
} from "lucide-react";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Switch } from "@/components/ui/switch";
import {
  CONTEXT_WINDOW_PRESET_ITEMS,
  draftToPriceRow,
  formatContextWindow,
  formatContextWindowCompact,
  formatContextWindowDisplay,
  normalizeCurrency,
  normalizeReasoningEfforts,
  parseContextWindowInput,
  priceRowToDraft,
  type GatewayPriceDraft,
  type GatewayProviderTemplate,
  type GatewayProviderTemplateModel,
  type GatewayTemplateErrorStrategy,
  type GatewayTemplateQuotaStrategy,
  type GatewayTemplateSyncStrategy,
  type GatewayTemplateTransportStrategy,
  type GatewayUpstreamProtocol,
  type GatewayUpstreamProvider,
  type ModelPrice,
} from "@/lib/aiGateway";
import { MappingPriceEditor } from "./MappingPriceEditor";
import {
  ProviderTemplateAvatar,
  ProviderTemplateIconPicker,
} from "./ProviderTemplateIcon";

export type ProviderTemplateEditDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  template: GatewayProviderTemplate | null;
  providers: GatewayUpstreamProvider[];
  busy: boolean;
  onSave: (template: GatewayProviderTemplate) => Promise<boolean>;
  onDelete: (templateId: string) => Promise<boolean>;
};

const mappingInputClass =
  "h-[38px] rounded-lg border border-border bg-background px-3 text-sm text-foreground outline-none transition-all focus:border-primary focus:ring-2 focus:ring-primary/50 disabled:opacity-50 disabled:cursor-not-allowed";

/** A template model row keeps the raw context draft so invalid input survives. */
type TemplateModelDraft = GatewayProviderTemplateModel & {
  contextDraft?: string;
};

export function ProviderTemplateEditDialog({
  open,
  onOpenChange,
  template,
  providers,
  busy,
  onSave,
  onDelete,
}: ProviderTemplateEditDialogProps) {
  const { t } = useTranslation();
  const isEditing = Boolean(template?.id);

  const [id, setId] = useState("");
  const [name, setName] = useState("");
  const [icon, setIcon] = useState("");
  const [baseUrl, setBaseUrl] = useState("");
  const [protocol, setProtocol] =
    useState<GatewayUpstreamProtocol>("chat_completions");
  const [modelsUrl, setModelsUrl] = useState("");
  const [description, setDescription] = useState("");
  const [syncStrategy, setSyncStrategy] =
    useState<GatewayTemplateSyncStrategy>("generic");
  const [quotaStrategy, setQuotaStrategy] =
    useState<GatewayTemplateQuotaStrategy>("none");
  const [errorStrategy, setErrorStrategy] =
    useState<GatewayTemplateErrorStrategy>("generic");
  // The bound template owns the transport; it has no visible control here.
  const [transportStrategy, setTransportStrategy] =
    useState<GatewayTemplateTransportStrategy>("direct");
  const [models, setModels] = useState<TemplateModelDraft[]>([]);
  const [priceDrafts, setPriceDrafts] = useState<GatewayPriceDraft[]>([]);
  const [expandedModels, setExpandedModels] = useState<Record<number, boolean>>(
    {},
  );
  const [effortInputs, setEffortInputs] = useState<Record<number, string>>({});
  const [source, setSource] = useState("");
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [validationError, setValidationError] = useState<string | null>(null);

  // 搜索与模型列表查看
  const [searchTerm, setSearchTerm] = useState("");

  useEffect(() => {
    if (!open) {
      setConfirmDelete(false);
      setValidationError(null);
      setSearchTerm("");
      setExpandedModels({});
      setEffortInputs({});
      return;
    }
    if (template) {
      setId(template.id);
      setName(template.name);
      setIcon(template.icon || "");
      setBaseUrl(template.base_url);
      setProtocol(template.protocol);
      setModelsUrl(template.models_url || "");
      setDescription(template.description);
      setSyncStrategy(template.sync_strategy ?? "generic");
      setQuotaStrategy(template.quota_strategy ?? "none");
      setErrorStrategy(template.error_strategy ?? "generic");
      setTransportStrategy(template.transport_strategy ?? "direct");
      const nextModels = template.models
        ? template.models.map((model) => ({
            ...model,
            local_model: model.local_model ?? model.upstream_model,
            enabled: model.enabled !== false,
            contextDraft:
              model.context_window != null ? String(model.context_window) : "",
          }))
        : [];
      setModels(nextModels);
      const seeded: GatewayPriceDraft[] = [];
      const seenModels = new Set<string>();
      for (const m of nextModels) {
        const upstream = m.upstream_model.trim();
        if (upstream === "" || seenModels.has(upstream)) continue;
        seenModels.add(upstream);
        const priceRow: ModelPrice = {
          upstream_model: upstream,
          currency: normalizeCurrency(m.currency),
          input: m.input ?? 0,
          cache_read: m.cache_read ?? 0,
          cache_write: m.cache_write ?? 0,
          output: m.output ?? 0,
          off_peaks: m.off_peaks ?? [],
          context_tiers: m.context_tiers ?? [],
        };
        seeded.push(priceRowToDraft(priceRow, upstream, `price-${upstream}`));
      }
      setPriceDrafts(seeded);
      setSource(template.source || "");
    } else {
      setId("");
      setName("");
      setIcon("");
      setBaseUrl("");
      setProtocol("chat_completions");
      setModelsUrl("");
      setDescription("");
      setSyncStrategy("generic");
      setQuotaStrategy("none");
      setErrorStrategy("generic");
      setTransportStrategy("direct");
      setModels([]);
      setPriceDrafts([]);
      setSource("");
    }
    setConfirmDelete(false);
    setValidationError(null);
    setSubmitting(false);
    setSearchTerm("");
    setExpandedModels({});
    setEffortInputs({});
  }, [open, template]);

  const usingProviders = useMemo(() => {
    if (!template?.id) return [];
    return providers.filter((p) => p.template_id === template.id);
  }, [template?.id, providers]);

  const isUsed = usingProviders.length > 0;
  const disabled = busy || submitting;

  const draftForModel = (model: string): GatewayPriceDraft =>
    priceDrafts.find((draft) => draft.upstream_model === model) ??
    priceRowToDraft(undefined, model, `price-${model}`);

  const updateDraftForModel = (
    model: string,
    patch: Partial<GatewayPriceDraft>,
  ) => {
    setPriceDrafts((prev) => {
      if (!prev.some((draft) => draft.upstream_model === model)) {
        return [
          ...prev,
          { ...priceRowToDraft(undefined, model, `price-${model}`), ...patch },
        ];
      }
      return prev.map((draft) =>
        draft.upstream_model === model ? { ...draft, ...patch } : draft,
      );
    });
  };

  const filteredModels = useMemo(() => {
    const query = searchTerm.trim().toLowerCase();
    if (!query) {
      return models.map((m, index) => ({ model: m, originalIndex: index }));
    }
    return models
      .map((m, index) => ({ model: m, originalIndex: index }))
      .filter(
        ({ model }) =>
          model.upstream_model.toLowerCase().includes(query) ||
          (model.local_model && model.local_model.toLowerCase().includes(query)) ||
          (model.display_name && model.display_name.toLowerCase().includes(query)),
      );
  }, [models, searchTerm]);

  const handleAddModel = () => {
    setModels((prev) => [
      ...prev,
      {
        upstream_model: "",
        local_model: "",
        display_name: "",
        protocol: null,
        enabled: true,
        contextDraft: "",
      },
    ]);
  };

  const handleUpdateModel = (
    index: number,
    field: keyof TemplateModelDraft,
    value: any,
  ) => {
    setModels((prev) => {
      const next = [...prev];
      next[index] = { ...next[index], [field]: value };
      return next;
    });
  };

  const handleRemoveModel = (index: number) => {
    setModels((prev) => prev.filter((_, i) => i !== index));
  };

  const addEffort = (index: number) => {
    const raw = effortInputs[index] ?? "";
    setModels((prev) =>
      prev.map((entry, entryIndex) =>
        entryIndex === index
          ? {
              ...entry,
              reasoning_efforts: normalizeReasoningEfforts([
                ...(entry.reasoning_efforts ?? []),
                raw,
              ]),
            }
          : entry,
      ),
    );
    setEffortInputs((prev) => ({ ...prev, [index]: "" }));
  };

  const removeEffort = (index: number, effort: string) => {
    setModels((prev) =>
      prev.map((entry, entryIndex) =>
        entryIndex === index
          ? {
              ...entry,
              reasoning_efforts: normalizeReasoningEfforts(
                (entry.reasoning_efforts ?? []).filter((item) => item !== effort),
              ),
            }
          : entry,
      ),
    );
  };

  const handleSubmit = async () => {
    if (disabled) return;
    const trimmedName = name.trim();
    if (!trimmedName) {
      setValidationError(t("aiGatewayTemplateNameLabel", "Name is required"));
      return;
    }
    const trimmedUrl = baseUrl.trim();
    if (!trimmedUrl) {
      setValidationError(
        t("aiGatewayTemplateBaseUrlLabel", "API base URL is required"),
      );
      return;
    }

    let invalidContextModel: string | null = null;
    const savedModels: GatewayProviderTemplateModel[] = models
      .filter((m) => m.upstream_model.trim().length > 0)
      .map((m) => {
        const upstream = m.upstream_model.trim();
        const draft = priceDrafts.find((d) => d.upstream_model === upstream);
        const priceRow = draft ? draftToPriceRow(draft) : null;
        const reasoningEfforts = normalizeReasoningEfforts(m.reasoning_efforts);
        const contextDraft =
          m.contextDraft ??
          (m.context_window != null ? String(m.context_window) : "");
        const context = parseContextWindowInput(contextDraft);
        if (context.invalid) {
          invalidContextModel = upstream;
        }
        return {
          upstream_model: upstream,
          local_model: m.local_model?.trim()
            ? m.local_model.trim()
            : upstream,
          display_name: m.display_name?.trim() ? m.display_name.trim() : undefined,
          protocol: m.protocol ? m.protocol : undefined,
          enabled: m.enabled !== false,
          currency: priceRow?.currency ?? normalizeCurrency(m.currency),
          input: priceRow?.input ?? m.input ?? 0,
          cache_read: priceRow?.cache_read ?? m.cache_read ?? 0,
          cache_write: priceRow?.cache_write ?? m.cache_write ?? 0,
          output: priceRow?.output ?? m.output ?? 0,
          off_peaks: priceRow?.off_peaks ?? m.off_peaks ?? [],
          context_tiers: priceRow?.context_tiers ?? m.context_tiers ?? [],
          reasoning_efforts: reasoningEfforts.length > 0 ? reasoningEfforts : undefined,
          context_window: context.value,
        };
      });

    if (invalidContextModel) {
      setValidationError(
        t("aiGatewayContextWindowInvalid", {
          model: invalidContextModel,
          defaultValue:
            "Context window must be a whole number between 1 and 4294967295.",
        }),
      );
      return;
    }

    const payload: GatewayProviderTemplate = {
      id: id.trim() || `tpl-${Date.now()}`,
      name: trimmedName,
      description: description.trim(),
      base_url: trimmedUrl,
      protocol,
      sync_strategy: syncStrategy,
      quota_strategy: quotaStrategy,
      error_strategy: errorStrategy,
      transport_strategy: transportStrategy,
      source: source.trim(),
      models_url: modelsUrl.trim() ? modelsUrl.trim() : null,
      models: savedModels,
      icon: icon.trim() ? icon.trim() : null,
    };

    setSubmitting(true);
    try {
      const ok = await onSave(payload);
      if (ok) {
        onOpenChange(false);
      }
    } finally {
      setSubmitting(false);
    }
  };

  const handleDelete = async () => {
    if (!isEditing || isUsed || disabled || !template) return;
    if (!confirmDelete) {
      setConfirmDelete(true);
      return;
    }
    setSubmitting(true);
    try {
      const ok = await onDelete(template.id);
      if (ok) {
        onOpenChange(false);
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        className="w-full sm:max-w-6xl max-h-[90vh] overflow-hidden flex flex-col sm:rounded-2xl p-0 gap-0"
        data-testid="ai-gateway-template-edit-dialog"
      >
        <DialogHeader className="pl-6 pr-14 py-4 border-b bg-card/80 backdrop-blur-sm shrink-0">
          <div className="flex items-center gap-3 min-w-0">
            <ProviderTemplateAvatar
              icon={icon}
              templateId={id}
              templateName={name}
              size={40}
            />
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <DialogTitle className="truncate text-base font-semibold leading-5 text-foreground">
                  {isEditing
                    ? t("aiGatewayEditTemplate", "Edit template")
                    : t("aiGatewayNewTemplate", "New template")}
                </DialogTitle>
                {models.length > 0 ? (
                  <span className="rounded-full bg-primary/10 px-2 py-0.5 text-[11px] font-medium text-primary">
                    {t("aiGatewayTemplateModelsCount", {
                      count: models.length,
                      defaultValue: `${models.length} 个模型`,
                    })}
                  </span>
                ) : null}
              </div>
              <DialogDescription className="text-xs text-muted-foreground mt-0.5 line-clamp-1">
                {t(
                  "aiGatewayEditTemplateDesc",
                  "Configure the template name, API base URL, protocol, description, and models.",
                )}
              </DialogDescription>
            </div>
          </div>
        </DialogHeader>

        <div className="flex-1 overflow-y-auto space-y-4.5 p-6">
          {validationError && (
            <div className="flex items-center gap-2 rounded-xl border border-destructive/30 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive">
              <AlertCircle className="h-4 w-4 shrink-0" />
              <span>{validationError}</span>
            </div>
          )}

          {/* 基础配置两列网格（使用与上游服务商完全一致的标准 field-grid 和 field） */}
          <div className="field-grid col-2 mb-0">
            {/* 第 1 行：名称与图标并排 */}
            <div className="field">
              <label className="required">
                {t("aiGatewayTemplateNameLabel", "Name")}
              </label>
              <input
                type="text"
                data-testid="template-edit-name"
                value={name}
                onChange={(e) => setName(e.target.value)}
                disabled={disabled}
                placeholder="e.g. OpenCode Zen / DeepSeek"
                aria-label={t("aiGatewayTemplateNameLabel", "Name")}
              />
            </div>

            <div className="field">
              <label>{t("aiGatewayTemplateIconLabel", "Icon")}</label>
              <ProviderTemplateIconPicker
                value={icon}
                onChange={setIcon}
                templateId={id}
                templateName={name}
                disabled={disabled}
              />
            </div>

            {/* 第 2 行：接口协议与获取模型列表 URL 并排 */}
            <div className="field">
              <label className="required">
                {t("aiGatewayTemplateProtocolLabel", "Protocol")}
              </label>
              <select
                data-testid="template-edit-protocol"
                value={protocol}
                onChange={(e) =>
                  setProtocol(e.target.value as GatewayUpstreamProtocol)
                }
                disabled={disabled}
                aria-label={t("aiGatewayTemplateProtocolLabel", "Protocol")}
              >
                <option value="chat_completions">
                  {t(
                    "aiGatewayProtocolChat",
                    "Chat Completions (/chat/completions)",
                  )}
                </option>
                <option value="responses">
                  {t("aiGatewayProtocolResponses", "Responses (/responses)")}
                </option>
                <option value="anthropic_messages">
                  {t(
                    "aiGatewayProtocolAnthropicMessages",
                    "Anthropic Messages (native)",
                  )}
                </option>
              </select>
            </div>

            <div className="field">
              <label>{t("aiGatewayTemplateModelsUrl", "Models URL")}</label>
              <input
                type="text"
                data-testid="template-edit-models-url"
                value={modelsUrl}
                onChange={(e) => setModelsUrl(e.target.value)}
                disabled={disabled}
                placeholder={t(
                  "aiGatewayTemplateModelsUrlPlaceholder",
                  "e.g. https://api.openai.com/v1/models (optional)",
                )}
                className="font-mono"
                aria-label={t("aiGatewayTemplateModelsUrl", "Models URL")}
              />
            </div>

            {/* 第 3 行：API Base URL 独占一行 */}
            <div className="field full-span">
              <label className="required">
                {t("aiGatewayTemplateBaseUrlLabel", "API base URL")}
              </label>
              <input
                type="text"
                data-testid="template-edit-base-url"
                value={baseUrl}
                onChange={(e) => setBaseUrl(e.target.value)}
                disabled={disabled}
                placeholder="https://api.example.com/v1"
                className="font-mono"
                aria-label={t("aiGatewayTemplateBaseUrlLabel", "API base URL")}
              />
            </div>

            {/* 第 4 行：描述独占一行 */}
            <div className="field full-span">
              <label>{t("description", "Description")}</label>
              <textarea
                data-testid="template-edit-description"
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                disabled={disabled}
                rows={2}
                placeholder={t("description", "Description")}
                aria-label={t("description", "Description")}
              />
            </div>

            {/* 第 5 行：闭合策略选择器（同步 / 额度 / 错误） */}
            <div className="field">
              <label>{t("aiGatewayTemplateSyncStrategy", "Model sync strategy")}</label>
              <select
                data-testid="template-edit-sync-strategy"
                value={syncStrategy}
                onChange={(e) =>
                  setSyncStrategy(e.target.value as GatewayTemplateSyncStrategy)
                }
                disabled={disabled}
                aria-label={t("aiGatewayTemplateSyncStrategy", "Model sync strategy")}
              >
                <option value="generic">
                  {t("aiGatewayTemplateSyncStrategyGeneric", "Generic")}
                </option>
                <option value="opencode_go">
                  {t("aiGatewayTemplateSyncStrategyOpencodeGo", "OpenCode Go")}
                </option>
                <option value="qianfan_token_plan">
                  {t(
                    "aiGatewayTemplateSyncStrategyQianfanTokenPlan",
                    "Qianfan Token Plan",
                  )}
                </option>
              </select>
            </div>

            <div className="field">
              <label>{t("aiGatewayTemplateQuotaStrategy", "Quota strategy")}</label>
              <select
                data-testid="template-edit-quota-strategy"
                value={quotaStrategy}
                onChange={(e) =>
                  setQuotaStrategy(e.target.value as GatewayTemplateQuotaStrategy)
                }
                disabled={disabled}
                aria-label={t("aiGatewayTemplateQuotaStrategy", "Quota strategy")}
              >
                <option value="none">
                  {t("aiGatewayTemplateQuotaStrategyNone", "None")}
                </option>
                <option value="commandcode">
                  {t("aiGatewayTemplateQuotaStrategyCommandcode", "CommandCode")}
                </option>
                <option value="opencode_go">
                  {t("aiGatewayTemplateQuotaStrategyOpencodeGo", "OpenCode Go")}
                </option>
              </select>
            </div>

            <div className="field">
              <label>{t("aiGatewayTemplateErrorStrategy", "Error strategy")}</label>
              <select
                data-testid="template-edit-error-strategy"
                value={errorStrategy}
                onChange={(e) =>
                  setErrorStrategy(e.target.value as GatewayTemplateErrorStrategy)
                }
                disabled={disabled}
                aria-label={t("aiGatewayTemplateErrorStrategy", "Error strategy")}
              >
                <option value="generic">
                  {t("aiGatewayTemplateErrorStrategyGeneric", "Generic")}
                </option>
                <option value="qianfan_token_plan">
                  {t(
                    "aiGatewayTemplateErrorStrategyQianfanTokenPlan",
                    "Qianfan Token Plan",
                  )}
                </option>
              </select>
            </div>
          </div>

          {/* 模型映射维护与查看区域 */}
          <div className="space-y-3 rounded-xl border bg-muted/20 p-3.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <div className="flex items-center gap-2">
                  <span className="text-xs font-semibold text-foreground">
                    {t("aiGatewayModelMappings", "Model mappings")}
                  </span>
                  <span
                    data-testid="template-edit-models-count"
                    className="rounded-full bg-primary/10 px-2 py-0.5 text-[11px] font-medium text-primary"
                  >
                    {models.length}
                  </span>
                </div>
                <p className="text-[11px] text-muted-foreground mt-0.5">
                  {t(
                    "aiGatewayModelMappingsDesc",
                    "Map local request model names to upstream models. Optionally set a display name shown in the gateway for each model.",
                  )}
                </p>
                <ul
                  data-testid="template-edit-context-help"
                  className="mt-1 space-y-0.5 text-[11px] text-muted-foreground"
                >
                  <li>
                    {t(
                      "aiGatewayContextWindowSourceOverwrite",
                      "A valid model-list source value replaces the stored limit.",
                    )}
                  </li>
                  <li>
                    {t(
                      "aiGatewayContextWindowSourceMissing",
                      "A missing source field preserves the existing value.",
                    )}
                  </li>
                  <li>
                    {t(
                      "aiGatewayContextWindowExplicitNull",
                      "An explicit null clears the value.",
                    )}
                  </li>
                </ul>
              </div>

              <div className="flex items-center gap-2">
                <button
                  type="button"
                  data-testid="template-edit-add-model"
                  onClick={handleAddModel}
                  disabled={disabled}
                  className="inline-flex h-7 items-center gap-1.5 rounded-md border bg-background px-2 text-xs font-medium shadow-2xs transition hover:bg-muted"
                >
                  <Plus className="h-3 w-3" />
                  {t("aiGatewayAddMapping", "Add mapping")}
                </button>
              </div>
            </div>

            {/* 搜索与过滤栏 */}
            {models.length > 0 && (
              <div className="relative">
                <Search className="absolute left-3 top-1/2 -translate-y-1/2 h-4 w-4 text-muted-foreground" />
                <input
                  type="text"
                  data-testid="template-edit-models-search"
                  value={searchTerm}
                  onChange={(e) => setSearchTerm(e.target.value)}
                  placeholder={t(
                    "aiGatewayTemplateSearchModels",
                    "Search models...",
                  )}
                  className={`${mappingInputClass} w-full pl-9 pr-8`}
                />
                {searchTerm && (
                  <button
                    type="button"
                    onClick={() => setSearchTerm("")}
                    className="absolute right-3 top-1/2 -translate-y-1/2 text-muted-foreground hover:text-foreground p-0.5 rounded transition"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                )}
              </div>
            )}

            {/* 模型列表 */}
            {models.length === 0 ? (
              <p className="rounded-lg border border-dashed bg-background/50 px-3 py-4 text-center text-xs text-muted-foreground">
                {t("aiGatewayNoMappings", "No model mappings configured.")}
              </p>
            ) : filteredModels.length === 0 ? (
              <p className="rounded-lg border border-dashed bg-background/50 px-3 py-3 text-center text-xs text-muted-foreground">
                {t("noMatchesFound", "No models matching search")}
              </p>
            ) : (
              <div
                data-testid="template-edit-models-list"
                className="overflow-x-auto"
              >
                <ul className="space-y-2">
                  {filteredModels.map(({ model: m, originalIndex: idx }) => {
                    const isExpanded = expandedModels[idx] === true;
                    const efforts = m.reasoning_efforts ?? [];
                    const upstreamModel = m.upstream_model.trim();
                    return (
                      <li
                        key={idx}
                        data-testid={`template-edit-model-row-${idx}`}
                        data-disabled={m.enabled === false ? "true" : undefined}
                        className={`space-y-2 ${m.enabled === false ? "opacity-60" : ""}`}
                      >
                        <div className="flex items-center gap-2">
                          <button
                            type="button"
                            data-testid={`template-edit-model-expand-${idx}`}
                            aria-expanded={isExpanded}
                            aria-label={t("aiGatewayMappingDetails", "Mapping details")}
                            onClick={() =>
                              setExpandedModels((prev) => ({
                                ...prev,
                                [idx]: !prev[idx],
                              }))
                            }
                            disabled={disabled}
                            className="inline-flex h-[38px] w-[30px] shrink-0 items-center justify-center rounded-lg text-muted-foreground transition hover:bg-muted hover:text-foreground"
                          >
                            {isExpanded ? (
                              <ChevronUp className="h-4 w-4" />
                            ) : (
                              <ChevronDown className="h-4 w-4" />
                            )}
                          </button>
                          <Switch
                            data-testid={`template-edit-model-enabled-${idx}`}
                            aria-label={t("aiGatewayToggleMappingAria", {
                              index: idx + 1,
                              defaultValue: `Enable mapping ${idx + 1}`,
                            })}
                            checked={m.enabled !== false}
                            disabled={disabled}
                            onCheckedChange={(checked) =>
                              handleUpdateModel(idx, "enabled", checked)
                            }
                          />
                          <input
                            type="text"
                            data-testid={`template-edit-model-local-${idx}`}
                            value={m.local_model ?? ""}
                            onChange={(event) =>
                              handleUpdateModel(idx, "local_model", event.target.value)
                            }
                            placeholder={t("aiGatewayLocalModelPlaceholder", "local model")}
                            aria-label={t("aiGatewayLocalModelAria", {
                              index: idx + 1,
                              defaultValue: `Local model ${idx + 1}`,
                            })}
                            disabled={disabled}
                            className={`${mappingInputClass} min-w-[120px] flex-1 font-mono`}
                          />
                          <span aria-hidden="true" className="shrink-0 text-muted-foreground font-semibold text-sm">
                            →
                          </span>
                          <input
                            type="text"
                            data-testid={`template-edit-model-upstream-${idx}`}
                            value={m.upstream_model}
                            onChange={(event) =>
                              handleUpdateModel(idx, "upstream_model", event.target.value)
                            }
                            placeholder={t("aiGatewayUpstreamModelPlaceholder", "upstream model")}
                            aria-label={t("aiGatewayUpstreamModelAria", {
                              index: idx + 1,
                              defaultValue: `Upstream model ${idx + 1}`,
                            })}
                            disabled={disabled}
                            className={`${mappingInputClass} min-w-[120px] flex-1 font-mono`}
                          />
                          <input
                            type="text"
                            data-testid={`template-edit-model-display-${idx}`}
                            value={m.display_name ?? ""}
                            onChange={(event) =>
                              handleUpdateModel(idx, "display_name", event.target.value)
                            }
                            placeholder={t("aiGatewayLocalModelNamePlaceholder", "display name")}
                            aria-label={t("aiGatewayLocalModelNameAria", {
                              index: idx + 1,
                              defaultValue: `Local model name ${idx + 1}`,
                            })}
                            disabled={disabled}
                            className={`${mappingInputClass} min-w-[120px] flex-1`}
                          />
                          <select
                            data-testid={`template-edit-model-protocol-${idx}`}
                            value={m.protocol ?? ""}
                            onChange={(event) =>
                              handleUpdateModel(
                                idx,
                                "protocol",
                                event.target.value === ""
                                  ? null
                                  : (event.target.value as GatewayUpstreamProtocol),
                              )
                            }
                            disabled={disabled}
                            aria-label={t("aiGatewayMappingProtocolAria", {
                              index: idx + 1,
                              defaultValue: `Mapping protocol ${idx + 1}`,
                            })}
                            className={`${mappingInputClass} min-w-[180px] shrink-0`}
                          >
                            <option value="">
                              {t("aiGatewayProtocolInherit", "Inherit from provider")}
                            </option>
                            <option value="chat_completions">
                              {t("aiGatewayProtocolChat", "Chat Completions (/chat/completions)")}
                            </option>
                            <option value="responses">
                              {t("aiGatewayProtocolResponses", "Responses (/responses)")}
                            </option>
                            <option value="anthropic_messages">
                              {t(
                                "aiGatewayProtocolAnthropicMessages",
                                "Anthropic Messages (native)",
                              )}
                            </option>
                          </select>
                          {(() => {
                            const parsedVal = parseContextWindowInput(
                              m.contextDraft ??
                                (m.context_window != null
                                  ? String(m.context_window)
                                  : ""),
                            ).value;
                            if (parsedVal) {
                              return (
                                <span
                                  data-testid={`template-edit-model-context-badge-${idx}`}
                                  className="inline-flex items-center gap-1 rounded-md border border-cyan-500/25 bg-cyan-500/10 px-2 py-1 font-mono text-[11px] font-medium text-cyan-700 dark:text-cyan-300 shadow-2xs shrink-0"
                                  title={t(
                                    "aiGatewayModelListEffectiveContext",
                                    "Conservative effective context",
                                  )}
                                >
                                  <Layers className="h-3 w-3 text-cyan-600/80 dark:text-cyan-400/80 shrink-0" />
                                  <span>{formatContextWindowDisplay(parsedVal)}</span>
                                </span>
                              );
                            }
                            return null;
                          })()}
                          <button
                            type="button"
                            data-testid={`template-edit-remove-model-${idx}`}
                            onClick={() => handleRemoveModel(idx)}
                            disabled={disabled}
                            aria-label={t("aiGatewayRemoveMappingAria", {
                              index: idx + 1,
                              defaultValue: `Remove mapping ${idx + 1}`,
                            })}
                            className="inline-flex h-[38px] w-[38px] shrink-0 items-center justify-center rounded-lg text-muted-foreground transition hover:bg-destructive/10 hover:text-destructive"
                          >
                            <Trash2 className="h-4 w-4" />
                          </button>
                        </div>

                        {isExpanded ? (
                          <>
                            {upstreamModel !== "" ? (
                              <MappingPriceEditor
                                index={idx}
                                draft={draftForModel(upstreamModel)}
                                onChange={(patch) =>
                                  updateDraftForModel(upstreamModel, patch)
                                }
                              />
                            ) : null}

                            {/* 模型上下文长度限制配置 */}
                            <div
                              data-testid={`template-edit-model-context-${idx}`}
                              className="space-y-2 rounded-lg border-t border-border/60 bg-muted/10 px-3 py-2.5"
                            >
                              <div className="flex items-center justify-between">
                                <label
                                  htmlFor={`template-context-input-${idx}`}
                                  className="text-[11px] font-semibold text-foreground"
                                >
                                  {t("aiGatewayContextWindowSectionTitle", "模型上下文长度限制")}
                                </label>
                              </div>
                              <p className="text-[11px] text-muted-foreground">
                                {t(
                                  "aiGatewayContextWindowSectionDesc",
                                  "Limit the maximum context window (tokens) for this model. Supports raw tokens only; leave blank for unlimited.",
                                )}
                              </p>

                              <div className="flex flex-wrap items-center gap-2">
                                <input
                                  id={`template-context-input-${idx}`}
                                  type="text"
                                  inputMode="numeric"
                                  data-testid={`template-edit-model-context-input-${idx}`}
                                  value={
                                    m.contextDraft ??
                                    (m.context_window != null
                                      ? String(m.context_window)
                                      : "")
                                  }
                                  onChange={(event) =>
                                    handleUpdateModel(
                                      idx,
                                      "contextDraft",
                                      event.target.value,
                                    )
                                  }
                                  placeholder={t(
                                    "aiGatewayContextWindowPlaceholder",
                                    "例如：128000, 1048576（留空不限制）",
                                  )}
                                  aria-label={t("aiGatewayContextWindowLabel", {
                                    index: idx + 1,
                                    defaultValue: `Context window (tokens) ${idx + 1}`,
                                  })}
                                  disabled={disabled}
                                  className={`${mappingInputClass} w-48 font-mono`}
                                />

                                {(() => {
                                  const currentVal = parseContextWindowInput(
                                    m.contextDraft ??
                                      (m.context_window != null
                                        ? String(m.context_window)
                                        : ""),
                                  ).value;
                                  if (currentVal != null) {
                                    return (
                                      <span className="text-xs text-muted-foreground font-mono flex items-center gap-1">
                                        <span>≈</span>
                                        <span className="font-semibold text-foreground/80">
                                          {formatContextWindowCompact(currentVal)}
                                        </span>
                                        <span>({formatContextWindow(currentVal)} tokens)</span>
                                      </span>
                                    );
                                  }
                                  return null;
                                })()}
                              </div>

                              <div className="flex flex-wrap items-center gap-1.5 pt-1">
                                <span className="text-[11px] text-muted-foreground mr-1">
                                  {t("aiGatewayContextWindowQuickPreset", "常用预设")}:
                                </span>
                                {CONTEXT_WINDOW_PRESET_ITEMS.map((preset) => {
                                  const currentDraft = (
                                    m.contextDraft ??
                                    (m.context_window != null
                                      ? String(m.context_window)
                                      : "")
                                  ).trim();
                                  const isSelected =
                                    currentDraft === String(preset.tokens);
                                  return (
                                    <button
                                      key={preset.label}
                                      type="button"
                                      disabled={disabled}
                                      onClick={() =>
                                        handleUpdateModel(
                                          idx,
                                          "contextDraft",
                                          String(preset.tokens),
                                        )
                                      }
                                      className={`inline-flex items-center rounded-md px-2 py-0.5 text-xs font-mono transition shadow-xs ${
                                        isSelected
                                          ? "bg-primary text-primary-foreground font-semibold"
                                          : "border border-border bg-background hover:bg-muted text-muted-foreground hover:text-foreground"
                                      }`}
                                    >
                                      {preset.label}
                                    </button>
                                  );
                                })}
                                {m.contextDraft || m.context_window != null ? (
                                  <button
                                    type="button"
                                    disabled={disabled}
                                    onClick={() => {
                                      handleUpdateModel(idx, "contextDraft", "");
                                      handleUpdateModel(idx, "context_window", null);
                                    }}
                                    className="inline-flex items-center rounded-md px-1.5 py-0.5 text-[11px] text-muted-foreground hover:text-destructive transition"
                                  >
                                    {t("clear", "清除")}
                                  </button>
                                ) : null}
                              </div>
                            </div>
                            <div
                              data-testid={`ai-gateway-mapping-efforts-${idx}`}
                              className="space-y-2 rounded-lg border-t border-border/60 bg-muted/10 px-3 py-2.5"
                            >
                              <div className="text-[11px] font-semibold text-foreground">
                                {t("aiGatewayReasoningEfforts", "Reasoning efforts")}
                              </div>
                              <p className="text-[11px] text-muted-foreground">
                                {t(
                                  "aiGatewayReasoningEffortsDesc",
                                  "Add or remove the reasoning-effort identifiers this model advertises.",
                                )}
                              </p>
                              {efforts.length > 0 ? (
                                <div className="flex flex-wrap items-center gap-1.5">
                                  {efforts.map((effort) => (
                                    <span
                                      key={effort}
                                      data-testid={`ai-gateway-mapping-effort-${idx}-${effort}`}
                                      className="inline-flex items-center gap-1 rounded-full border border-border bg-secondary px-2 py-0.5 text-[11px] font-medium text-secondary-foreground"
                                    >
                                      <span>{effort}</span>
                                      <button
                                        type="button"
                                        onClick={() => removeEffort(idx, effort)}
                                        aria-label={t("aiGatewayRemoveEffortAria", {
                                          effort,
                                          defaultValue: `Remove reasoning effort ${effort}`,
                                        })}
                                        className="rounded-full p-0.5 hover:bg-muted"
                                      >
                                        <X className="h-3 w-3" />
                                      </button>
                                    </span>
                                  ))}
                                </div>
                              ) : null}
                              <div className="flex items-center gap-2">
                                <input
                                  type="text"
                                  data-testid={`ai-gateway-mapping-effort-input-${idx}`}
                                  value={effortInputs[idx] ?? ""}
                                  onChange={(event) =>
                                    setEffortInputs((prev) => ({
                                      ...prev,
                                      [idx]: event.target.value,
                                    }))
                                  }
                                  onKeyDown={(event) => {
                                    if (event.key === "Enter") {
                                      event.preventDefault();
                                      addEffort(idx);
                                    }
                                  }}
                                  placeholder={t(
                                    "aiGatewayReasoningEffortPlaceholder",
                                    "e.g. high",
                                  )}
                                  aria-label={t("aiGatewayReasoningEfforts", "Reasoning efforts")}
                                  className={`${mappingInputClass} h-8 min-w-[140px] flex-1 font-mono`}
                                />
                                <button
                                  type="button"
                                  data-testid={`ai-gateway-mapping-effort-add-${idx}`}
                                  onClick={() => addEffort(idx)}
                                  aria-label={t("aiGatewayAddReasoningEffort", "Add")}
                                  className="inline-flex h-8 items-center gap-1 rounded-lg border border-border bg-background px-2.5 text-xs font-medium text-foreground transition hover:bg-muted"
                                >
                                  <Plus className="h-3 w-3" />
                                  {t("aiGatewayAddReasoningEffort", "Add")}
                                </button>
                              </div>
                            </div>
                          </>
                        ) : null}
                      </li>
                    );
                  })}
                </ul>
              </div>
            )}
          </div>
        </div>

        <DialogFooter className="border-t px-6 py-4 bg-card/80 backdrop-blur-sm shrink-0 flex items-center justify-between gap-3 sm:justify-between">
          <div>
            {isEditing && (
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  data-testid="template-edit-delete-btn"
                  onClick={() => void handleDelete()}
                  disabled={disabled || isUsed}
                  className={`inline-flex h-8 items-center gap-1.5 rounded-lg border px-3 text-xs font-medium transition ${
                    isUsed
                      ? "border-border/60 text-muted-foreground/50 opacity-60 cursor-not-allowed"
                      : confirmDelete
                        ? "border-destructive bg-destructive text-destructive-foreground hover:bg-destructive/90"
                        : "border-destructive/40 text-destructive hover:bg-destructive/10"
                  }`}
                  title={
                    isUsed
                      ? t("aiGatewayTemplateInUseBy", {
                          name: usingProviders.map((p) => p.name).join(", "),
                          defaultValue: `Used by upstream provider "${usingProviders[0]?.name}", cannot be deleted.`,
                        })
                      : undefined
                  }
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  {confirmDelete
                    ? t("confirm", "Confirm delete")
                    : t("aiGatewayDeleteTemplate", "Delete template")}
                </button>
                {isUsed && (
                  <span
                    data-testid="template-edit-in-use-warning"
                    className="text-xs text-amber-600 dark:text-amber-400 flex items-center gap-1 max-w-[240px] truncate"
                    title={t("aiGatewayTemplateInUseBy", {
                      name: usingProviders.map((p) => p.name).join(", "),
                    })}
                  >
                    <AlertCircle className="h-3.5 w-3.5 shrink-0" />
                    {t("aiGatewayTemplateInUseBy", {
                      name: usingProviders[0]?.name,
                    })}
                  </span>
                )}
              </div>
            )}
          </div>

          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => onOpenChange(false)}
              disabled={disabled}
              className="inline-flex h-8 items-center rounded-lg border border-border/70 px-3 text-xs font-medium hover:bg-muted active:scale-98 transition"
            >
              {t("cancel", "Cancel")}
            </button>
            <button
              type="button"
              data-testid="template-edit-save-btn"
              onClick={() => void handleSubmit()}
              disabled={disabled}
              className="inline-flex h-8 items-center rounded-lg bg-primary px-3.5 text-xs font-medium text-primary-foreground hover:bg-primary/90 active:scale-98 disabled:opacity-50 shadow-xs transition"
            >
              {t("save", "Save")}
            </button>
          </div>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
