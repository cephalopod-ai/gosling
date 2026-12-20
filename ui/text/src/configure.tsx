import React, { useState, useEffect, useCallback, useRef } from "react";
import { Box, Text, useInput, useStdout } from "ink";
import type {
  GoslingClient,
  ProviderInventoryEntryDto,
} from "@repo-makeover/gosling-sdk";
import {
  CRANBERRY,
  TEAL,
  GOLD,
  TEXT_PRIMARY,
  TEXT_DIM,
  RULE_COLOR,
} from "./colors.js";
import { Spinner, SPINNER_FRAMES } from "./components/Spinner.js";
import { ErrorScreen } from "./components/ErrorScreen.js";
import { ProviderSelector, ProviderConfigurator } from "./onboarding.js";
import {
  centeredListStart,
  selectorLayout,
  truncateTerminalText,
} from "./utils.js";

const LOAD_MODELS_TIMEOUT_MS = 30000;

type Phase =
  | "loading"
  | "select_provider"
  | "configure"
  | "loading_models"
  | "select_model"
  | "saving"
  | "error";

export type ConfigureIntent = "provider" | "model";

interface ConfigureProps {
  client: GoslingClient;
  sessionId: string;
  width: number;
  height: number;
  onComplete: () => void;
  onCancel: () => void;
  initialIntent?: ConfigureIntent;
}

interface ModelSelectorProps {
  provider: ProviderInventoryEntryDto;
  height: number;
  onSelect: (model: string) => void;
  onBack: () => void;
}

const ModelSelector = React.memo(function ModelSelector({
  provider,
  height,
  onSelect,
  onBack,
}: ModelSelectorProps) {
  const [loading, setLoading] = useState(true);
  const [models, setModels] = useState<string[]>([]);
  const [selectedIdx, setSelectedIdx] = useState(0);
  const [searchQuery, setSearchQuery] = useState("");
  const [manualEntry, setManualEntry] = useState(false);
  const { stdout } = useStdout();
  const columns = stdout?.columns ?? 80;

  useEffect(() => {
    const availableModels = provider.models.map((model) => model.id);
    setModels(availableModels);
    const defaultIdx = availableModels.findIndex(
      (model) => model === provider.defaultModel,
    );
    setSelectedIdx(defaultIdx >= 0 ? defaultIdx : 0);
    setLoading(false);
  }, [provider.models, provider.defaultModel]);

  const filtered = (() => {
    if (!searchQuery) return models;
    const q = searchQuery.toLowerCase();
    return models.filter((m) => m.toLowerCase().includes(q));
  })();

  const maxWidth = Math.min(columns - 4, 80);
  const { gap, contentRows: listHeight } = selectorLayout(height);
  const scrollOffset = centeredListStart(
    selectedIdx,
    filtered.length,
    listHeight,
  );

  useInput((ch, key) => {
    if (key.escape) {
      if (manualEntry) {
        setManualEntry(false);
        setSearchQuery("");
        return;
      }
      if (searchQuery) {
        setSearchQuery("");
        setSelectedIdx(0);
        return;
      }
      onBack();
      return;
    }
    if (manualEntry) {
      if (key.return) {
        if (searchQuery.trim()) {
          onSelect(searchQuery.trim());
        }
        return;
      }
      if (key.backspace || key.delete) {
        setSearchQuery((q) => q.slice(0, -1));
        return;
      }
      if (ch && ch.length === 1 && !key.ctrl && !key.meta) {
        setSearchQuery((q) => q + ch);
      }
      return;
    }
    if (key.upArrow) {
      setSelectedIdx((i) => Math.max(i - 1, 0));
      return;
    }
    if (key.downArrow) {
      setSelectedIdx((i) => Math.min(i + 1, Math.max(0, filtered.length - 1)));
      return;
    }
    if (key.return) {
      const m = filtered[selectedIdx];
      if (m) onSelect(m);
      return;
    }
    if (key.backspace || key.delete) {
      setSearchQuery((q) => q.slice(0, -1));
      setSelectedIdx(0);
      return;
    }
    if (ch === "m" && !searchQuery) {
      setManualEntry(true);
      return;
    }
    if (ch && ch.length === 1 && !key.ctrl && !key.meta) {
      setSearchQuery((q) => q + ch);
      setSelectedIdx(0);
    }
  });

  if (loading) {
    return (
      <Box flexDirection="column" height={height} width={columns} paddingX={2}>
        <Box marginTop={1} />
        <Box justifyContent="center" marginBottom={1}>
          <Text color={TEXT_PRIMARY} bold>
            ◆ Select model ◆
          </Text>
        </Box>
        <Box justifyContent="center" marginBottom={2}>
          <Text color={TEXT_DIM} wrap="truncate">
            {truncateTerminalText(
              `Loading models for ${provider.providerName}…`,
              maxWidth,
            )}
          </Text>
        </Box>
        <Box justifyContent="center" flexGrow={1} alignItems="center">
          <Spinner idx={0} />
        </Box>
      </Box>
    );
  }

  if (models.length === 0) {
    const message = truncateTerminalText(
      "This provider does not currently expose any models in inventory.",
      maxWidth,
    );
    return (
      <Box flexDirection="column" height={height} width={columns} paddingX={2}>
        <Box marginTop={1} />
        <Box justifyContent="center" marginBottom={1}>
          <Text color={TEXT_PRIMARY} bold>
            ◆ Select model ◆
          </Text>
        </Box>
        <Box justifyContent="center" marginBottom={2}>
          <Text color={GOLD}>⚠ No models available</Text>
        </Box>
        <Box justifyContent="center">
          <Box width={maxWidth}>
            <Text color={TEXT_DIM} wrap="truncate">
              {message}
            </Text>
          </Box>
        </Box>
        <Box justifyContent="center" marginTop={2}>
          <Text color={TEXT_DIM}>m manual entry · esc back</Text>
        </Box>
      </Box>
    );
  }

  if (manualEntry) {
    const inputWidth = Math.min(60, maxWidth - 4);
    const displayText = searchQuery || "type model name…";
    const truncatedText = truncateTerminalText(displayText, inputWidth - 8);

    return (
      <Box flexDirection="column" height={height} width={columns} paddingX={2}>
        <Box marginTop={gap} />
        <Box justifyContent="center" marginBottom={gap}>
          <Text color={TEXT_PRIMARY} bold>
            ◆ Enter model name ◆
          </Text>
        </Box>
        <Box justifyContent="center" marginBottom={2 * gap}>
          <Text color={TEXT_DIM} wrap="truncate">
            {truncateTerminalText(
              `Type a model identifier for ${provider.providerName}`,
              maxWidth,
            )}
          </Text>
        </Box>

        <Box justifyContent="center">
          <Box
            borderStyle="round"
            borderColor={GOLD}
            paddingX={2}
            width={inputWidth}
          >
            <Text color={GOLD} bold>
              {"❯ "}
            </Text>
            <Text color={searchQuery ? TEXT_PRIMARY : TEXT_DIM} wrap="truncate">
              {truncatedText}
            </Text>
          </Box>
        </Box>

        <Box justifyContent="center" marginTop={2 * gap}>
          <Text color={TEXT_DIM}>enter confirm · esc cancel</Text>
        </Box>
      </Box>
    );
  }

  const visible = filtered.slice(scrollOffset, scrollOffset + listHeight);
  const searchBoxWidth = Math.min(60, maxWidth - 4);

  return (
    <Box flexDirection="column" height={height} width={columns} paddingX={2}>
      {/* Header */}
      <Box marginTop={gap} />
      <Box justifyContent="center" marginBottom={gap}>
        <Text color={TEXT_PRIMARY} bold>
          ◆ Select model ◆
        </Text>
      </Box>
      <Box justifyContent="center" marginBottom={2 * gap}>
        <Text color={TEXT_DIM} wrap="truncate">
          {truncateTerminalText(
            `Choose a model for ${provider.providerName}`,
            maxWidth,
          )}
        </Text>
      </Box>

      {/* Search Bar */}
      <Box justifyContent="center" marginBottom={2 * gap}>
        <Box
          borderStyle="round"
          borderColor={RULE_COLOR}
          paddingX={2}
          width={searchBoxWidth}
        >
          <Text color={CRANBERRY} bold>
            {"❯ "}
          </Text>
          <Box width={searchBoxWidth - 8}>
            <Text color={searchQuery ? TEXT_PRIMARY : TEXT_DIM} wrap="truncate">
              {truncateTerminalText(
                searchQuery || "search models…",
                searchBoxWidth - 8,
              )}
            </Text>
          </Box>
        </Box>
      </Box>

      {/* Model List */}
      <Box flexDirection="column" flexGrow={1} justifyContent="flex-start">
        {filtered.length === 0 ? (
          <Box
            justifyContent="center"
            alignItems="center"
            height={Math.max(listHeight, 1)}
          >
            <Text color={TEXT_DIM}>No matching models</Text>
          </Box>
        ) : (
          <>
            {scrollOffset > 0 && (
              <Box justifyContent="center">
                <Text color={TEXT_DIM} wrap="truncate">
                  ▲ {scrollOffset} more above
                </Text>
              </Box>
            )}
            <Box justifyContent="center">
              <Box flexDirection="column" width={maxWidth}>
                {visible.map((model, vi) => {
                  const idx = vi + scrollOffset;
                  const active = idx === selectedIdx;
                  const isDefault = model === provider.defaultModel;
                  const modelWidth =
                    maxWidth - 2 - (isDefault ? " (default)".length : 0);

                  return (
                    <Box key={model}>
                      <Text color={active ? GOLD : TEXT_DIM}>
                        {active ? "▸ " : "  "}
                      </Text>
                      <Text
                        color={active ? TEXT_PRIMARY : TEXT_DIM}
                        bold={active}
                        wrap="truncate"
                      >
                        {truncateTerminalText(model, modelWidth)}
                      </Text>
                      {isDefault && <Text color={TEAL}> (default)</Text>}
                    </Box>
                  );
                })}
              </Box>
            </Box>
            {scrollOffset + listHeight < filtered.length && (
              <Box justifyContent="center">
                <Text color={TEXT_DIM} wrap="truncate">
                  ▼ {filtered.length - scrollOffset - listHeight} more below
                </Text>
              </Box>
            )}
          </>
        )}
      </Box>

      {/* Footer */}
      <Box justifyContent="center" marginTop={2 * gap}>
        <Text color={TEXT_DIM} wrap="truncate">
          {columns < 56
            ? "↑↓ · enter select · m · esc back"
            : "↑↓ navigate · enter select · m manual · esc back"}
        </Text>
      </Box>
    </Box>
  );
});

export default function ConfigureScreen({
  client,
  sessionId,
  width,
  height,
  onComplete,
  onCancel,
  initialIntent,
}: ConfigureProps) {
  const [phase, setPhase] = useState<Phase>("loading");
  const [providers, setProviders] = useState<ProviderInventoryEntryDto[]>([]);
  const [selectedProvider, setSelectedProvider] =
    useState<ProviderInventoryEntryDto | null>(null);
  const [errorMsg, setErrorMsg] = useState("");
  const [spinIdx, setSpinIdx] = useState(0);
  const [fetchKey, setFetchKey] = useState(0);
  const saving = useRef(false);

  useEffect(() => {
    return () => {
      saving.current = false;
    };
  }, []);

  useEffect(() => {
    if (phase !== "loading" && phase !== "loading_models" && phase !== "saving")
      return;
    const t = setInterval(
      () => setSpinIdx((i) => (i + 1) % SPINNER_FRAMES.length),
      300,
    );
    return () => clearInterval(t);
  }, [phase]);

  useEffect(() => {
    let cancelled = false;

    (async () => {
      try {
        const resp = await client.gosling.providersList_unstable({
          providerIds: [],
        });
        if (cancelled) return;
        const sorted = [...resp.entries].sort((a, b) => {
          const aP = a.providerType === "Preferred" ? 0 : 1;
          const bP = b.providerType === "Preferred" ? 0 : 1;
          if (aP !== bP) return aP - bP;
          return a.providerName.localeCompare(b.providerName);
        });
        setProviders(sorted);

        if (initialIntent === "model") {
          try {
            const cfg = await client.gosling.defaultsRead_unstable({});
            if (cancelled) return;
            const current = sorted.find((p) => p.providerId === cfg.providerId);
            if (current) {
              setSelectedProvider(current);
              setPendingConfigValues({});
              setPhase("select_model");
              return;
            }
          } catch {
            // fall through to provider selector
          }
        }

        if (!cancelled) setPhase("select_provider");
      } catch (e: unknown) {
        if (!cancelled) {
          setErrorMsg(e instanceof Error ? e.message : String(e));
          setPhase("error");
        }
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [client, fetchKey, initialIntent]);

  const applyProviderModel = useCallback(
    async (
      provider: ProviderInventoryEntryDto,
      model: string,
      configValues: Record<string, string>,
    ) => {
      if (saving.current) return;
      saving.current = true;
      setPhase("saving");
      try {
        await client.gosling.providersConfigSave_unstable({
          providerId: provider.providerId,
          fields: Object.entries(configValues).map(([key, value]) => ({
            key,
            value,
          })),
        });
        await client.setSessionConfigOption({
          sessionId,
          configId: "provider",
          value: provider.providerId,
        });
        await client.setSessionConfigOption({
          sessionId,
          configId: "model",
          value: model,
        });
        // A dismissed picker may finish saving while a different overlay is open.
        if (saving.current) onComplete();
      } catch (e: unknown) {
        if (!saving.current) return;
        setErrorMsg(e instanceof Error ? e.message : String(e));
        setPhase("error");
      } finally {
        saving.current = false;
      }
    },
    [client, sessionId, onComplete],
  );

  const [pendingConfigValues, setPendingConfigValues] = useState<
    Record<string, string>
  >({});

  const handleProviderSelected = useCallback(
    (provider: ProviderInventoryEntryDto) => {
      const keys = provider.configKeys.filter(
        (k) => k.required && !k.oauthFlow && !k.deviceCodeFlow,
      );
      setSelectedProvider(provider);
      if (keys.length > 0 && !provider.configured) {
        setPhase("configure");
      } else {
        setPendingConfigValues({});
        setPhase("select_model");
      }
    },
    [],
  );

  const handleConfigComplete = useCallback(
    (values: Record<string, string>) => {
      if (!selectedProvider) return;
      setPendingConfigValues(values);
      setPhase("select_model");
    },
    [selectedProvider],
  );

  const handleModelSelected = useCallback(
    (model: string) => {
      if (!selectedProvider) return;
      applyProviderModel(selectedProvider, model, pendingConfigValues);
    },
    [selectedProvider, pendingConfigValues, applyProviderModel],
  );

  const handleRetry = useCallback(() => {
    setErrorMsg("");
    setFetchKey((k) => k + 1);
    setPhase("loading");
  }, []);

  if (phase === "loading" || phase === "loading_models" || phase === "saving") {
    const label =
      phase === "loading"
        ? "Loading providers…"
        : phase === "loading_models"
          ? "Loading models…"
          : "Applying changes…";
    return (
      <Box flexDirection="column" height={height} width={width} paddingX={2}>
        <Box marginTop={1} />
        <Box justifyContent="center" marginBottom={1}>
          <Text color={TEXT_PRIMARY} bold>
            ◆ Configure provider ◆
          </Text>
        </Box>
        <Box justifyContent="center" marginBottom={2}>
          <Text color={TEXT_DIM}>{label}</Text>
        </Box>
        <Box justifyContent="center" flexGrow={1} alignItems="center">
          <Spinner idx={spinIdx} />
        </Box>
      </Box>
    );
  }

  if (phase === "error") {
    return (
      <Box flexDirection="column" height={height} width={width} paddingX={2}>
        <Box marginTop={1} />
        <Box justifyContent="center" marginBottom={1}>
          <Text color={TEXT_PRIMARY} bold>
            ◆ Configure provider ◆
          </Text>
        </Box>
        <ErrorScreen errorMsg={errorMsg} width={width} onRetry={handleRetry} />
      </Box>
    );
  }

  if (phase === "configure" && selectedProvider) {
    return (
      <ProviderConfigurator
        provider={selectedProvider}
        height={height}
        onComplete={handleConfigComplete}
        onBack={() => {
          setSelectedProvider(null);
          setPhase("select_provider");
        }}
      />
    );
  }

  if (phase === "select_model" && selectedProvider) {
    return (
      <ModelSelector
        provider={selectedProvider}
        height={height}
        onSelect={handleModelSelected}
        onBack={() => {
          if (initialIntent === "model") {
            onCancel();
          } else {
            setPhase("select_provider");
          }
        }}
      />
    );
  }

  return (
    <ProviderSelector
      providers={providers}
      height={height}
      onSelect={handleProviderSelected}
      title="◆ Configure provider ◆"
      subtitle="Select a provider and model for this session"
      onBack={onCancel}
    />
  );
}
