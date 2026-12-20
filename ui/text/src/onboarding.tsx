import React, { useState, useEffect, useCallback } from "react";
import { Box, Text, useInput, useStdout } from "ink";
import { TextInput, PasswordInput } from "@inkjs/ui";
import type {
  GoslingClient,
  ProviderInventoryEntryDto,
} from "@repo-makeover/gosling-sdk";
import {
  CRANBERRY,
  TEAL,
  GOLD,
  TEXT_PRIMARY,
  TEXT_SECONDARY,
  TEXT_DIM,
  RULE_COLOR,
} from "./colors.js";
import { Spinner, SPINNER_FRAMES } from "./components/Spinner.js";
import { ErrorScreen } from "./components/ErrorScreen.js";
import {
  centeredListStart,
  selectorLayout,
  truncateTerminalText,
  wrapTerminalText,
} from "./utils.js";

type Phase =
  | "loading"
  | "select_provider"
  | "configure"
  | "saving"
  | "success"
  | "error";

interface OnboardingProps {
  client: GoslingClient;
  width: number;
  height: number;
  onComplete: () => void;
}

export interface ProviderSelectorProps {
  providers: ProviderInventoryEntryDto[];
  height: number;
  onSelect: (provider: ProviderInventoryEntryDto) => void;
  title?: string;
  subtitle?: string;
  onBack?: () => void;
}

export const ProviderSelector = React.memo(function ProviderSelector({
  providers,
  height,
  onSelect,
  title,
  subtitle,
  onBack,
}: ProviderSelectorProps) {
  const [selectedIdx, setSelectedIdx] = useState(0);
  const [searchQuery, setSearchQuery] = useState("");
  const { stdout } = useStdout();
  const columns = stdout?.columns ?? 80;

  const filtered = (() => {
    if (!searchQuery) return providers;
    const q = searchQuery.toLowerCase();
    return providers.filter(
      (p) =>
        p.providerName.toLowerCase().includes(q) ||
        p.providerId.toLowerCase().includes(q),
    );
  })();

  const { gap, contentRows } = selectorLayout(height);
  const availableWidth = columns - 4;
  const searchWidth = Math.min(60, availableWidth);
  const compact = contentRows < 8;
  const cardWidth = compact ? availableWidth : Math.min(36, availableWidth);
  const cardHeight = compact ? 1 : 8;
  const columnSpacing = 2;
  const rowSpacing = compact ? 0 : 1;
  const cardsPerRow = Math.max(
    1,
    Math.floor((availableWidth + columnSpacing) / (cardWidth + columnSpacing)),
  );
  const rowsVisible = Math.floor(
    (contentRows + rowSpacing) / (cardHeight + rowSpacing),
  );
  const totalRows = Math.ceil(filtered.length / cardsPerRow);
  const selectedRow = Math.floor(selectedIdx / cardsPerRow);
  const scrollRow = centeredListStart(selectedRow, totalRows, rowsVisible);

  useInput((ch, key) => {
    if (key.escape) {
      if (searchQuery) {
        setSearchQuery("");
        setSelectedIdx(0);
        return;
      }
      if (onBack) {
        onBack();
        return;
      }
    }
    if (filtered.length === 0) {
      // Only allow typing/backspace when no results match; skip navigation
      if (key.backspace || key.delete) {
        setSearchQuery((q) => q.slice(0, -1));
        setSelectedIdx(0);
        return;
      }
      if (ch && ch.length === 1 && !key.ctrl && !key.meta) {
        setSearchQuery((q) => q + ch);
        setSelectedIdx(0);
      }
      return;
    }
    if (key.upArrow) {
      const newIdx = Math.max(selectedIdx - cardsPerRow, 0);
      setSelectedIdx(newIdx);
      return;
    }
    if (key.downArrow) {
      const newIdx = Math.min(selectedIdx + cardsPerRow, filtered.length - 1);
      setSelectedIdx(newIdx);
      return;
    }
    if (key.leftArrow) {
      const newIdx = Math.max(selectedIdx - 1, 0);
      setSelectedIdx(newIdx);
      return;
    }
    if (key.rightArrow) {
      const newIdx = Math.min(selectedIdx + 1, filtered.length - 1);
      setSelectedIdx(newIdx);
      return;
    }
    if (key.return) {
      const p = filtered[selectedIdx];
      if (p) onSelect(p);
      return;
    }
    if (key.backspace || key.delete) {
      setSearchQuery((q) => q.slice(0, -1));
      setSelectedIdx(0);
      return;
    }
    if (ch && ch.length === 1 && !key.ctrl && !key.meta) {
      setSearchQuery((q) => q + ch);
      setSelectedIdx(0);
    }
  });

  // Create grid of provider cards
  const renderProviderCard = (
    provider: ProviderInventoryEntryDto,
    _index: number,
    isSelected: boolean,
  ) => {
    const cardBorder = isSelected ? "double" : "single";
    const cardBorderColor = isSelected ? GOLD : RULE_COLOR;
    const textColor = isSelected ? TEXT_PRIMARY : TEXT_SECONDARY;

    if (compact) {
      return (
        <Box key={provider.providerId} width={cardWidth} height={1}>
          <Text color={isSelected ? GOLD : textColor} wrap="truncate">
            {isSelected ? "▸ " : "  "}
            {truncateTerminalText(provider.providerName, cardWidth - 4)}
            {provider.configured ? " ✓" : ""}
          </Text>
        </Box>
      );
    }

    const contentWidth = cardWidth - 4;
    const titleWidth = contentWidth - 3;
    // Two borders, title, identifier and two vertical gaps leave two lines.
    const descriptionRows = cardHeight - 6;
    const description = wrapTerminalText(
      truncateTerminalText(
        provider.description,
        contentWidth * descriptionRows,
      ),
      contentWidth,
    ).slice(0, descriptionRows);

    return (
      <Box
        key={provider.providerId}
        width={cardWidth}
        height={cardHeight}
        borderStyle={cardBorder}
        borderColor={cardBorderColor}
        paddingX={1}
        paddingY={0}
        flexDirection="column"
      >
        <Box justifyContent="space-between" alignItems="center">
          <Box width={titleWidth} flexShrink={1}>
            <Text color={textColor} bold={isSelected} wrap="truncate">
              {truncateTerminalText(provider.providerName, titleWidth)}
            </Text>
          </Box>
          <Box flexShrink={0}>
            {provider.providerType === "Preferred" && (
              <Text color={TEAL}>★</Text>
            )}
            {provider.configured && <Text color={TEAL}>✓</Text>}
          </Box>
        </Box>

        <Box marginTop={1} flexDirection="column">
          <Box width={contentWidth}>
            <Text color={TEXT_DIM} wrap="truncate">
              {truncateTerminalText(provider.providerId, contentWidth)}
            </Text>
          </Box>
          {provider.description && (
            <Box marginTop={1} width={contentWidth} flexDirection="column">
              {description.map((line, i) => (
                <Text key={i} color={TEXT_DIM} wrap="truncate" dimColor>
                  {line}
                </Text>
              ))}
            </Box>
          )}
        </Box>
      </Box>
    );
  };

  const visibleRows = [];
  for (
    let row = scrollRow;
    row < Math.min(scrollRow + rowsVisible, totalRows);
    row++
  ) {
    const rowProviders = [];
    for (let col = 0; col < cardsPerRow; col++) {
      const index = row * cardsPerRow + col;
      if (index < filtered.length) {
        const isSelected = index === selectedIdx;
        rowProviders.push(
          renderProviderCard(filtered[index], index, isSelected),
        );
      }
    }

    if (rowProviders.length > 0) {
      const isLastVisibleRow =
        row === Math.min(scrollRow + rowsVisible, totalRows) - 1;
      visibleRows.push(
        <Box
          key={row}
          gap={columnSpacing}
          marginBottom={isLastVisibleRow ? 0 : rowSpacing}
        >
          {rowProviders}
        </Box>,
      );
    }
  }

  return (
    <Box flexDirection="column" height={height} width={columns} paddingX={2}>
      {/* Header */}
      <Box marginTop={gap} />
      <Box justifyContent="center" marginBottom={gap}>
        <Text color={TEXT_PRIMARY} bold wrap="truncate">
          {truncateTerminalText(
            title ?? "◆ Welcome to gosling ◆",
            availableWidth,
          )}
        </Text>
      </Box>
      <Box justifyContent="center" marginBottom={2 * gap}>
        <Text color={TEXT_DIM} wrap="truncate">
          {truncateTerminalText(
            subtitle ?? "Connect an AI model provider to get started",
            availableWidth,
          )}
        </Text>
      </Box>

      {/* Search Bar */}
      <Box justifyContent="center" marginBottom={2 * gap}>
        <Box
          borderStyle="round"
          borderColor={RULE_COLOR}
          paddingX={2}
          width={searchWidth}
        >
          <Text color={CRANBERRY} bold>
            {"❯ "}
          </Text>
          <Text color={searchQuery ? TEXT_PRIMARY : TEXT_DIM} wrap="truncate">
            {truncateTerminalText(
              searchQuery || "search providers…",
              searchWidth - 8,
            )}
          </Text>
        </Box>
      </Box>

      {/* Provider Grid */}
      <Box flexDirection="column" flexGrow={1} justifyContent="flex-start">
        {filtered.length === 0 ? (
          <Box justifyContent="center" alignItems="center" height={contentRows}>
            <Text color={TEXT_DIM}>No matching providers found</Text>
          </Box>
        ) : (
          <>
            {scrollRow > 0 && (
              <Box justifyContent="center">
                <Text color={TEXT_DIM}>
                  ▲ {scrollRow * cardsPerRow} more above
                </Text>
              </Box>
            )}

            <Box justifyContent="center">
              <Box flexDirection="column">{visibleRows}</Box>
            </Box>

            {scrollRow + rowsVisible < totalRows && (
              <Box justifyContent="center">
                <Text color={TEXT_DIM}>
                  ▼ {filtered.length - (scrollRow + rowsVisible) * cardsPerRow}{" "}
                  more below
                </Text>
              </Box>
            )}
          </>
        )}
      </Box>

      {/* Footer */}
      <Box justifyContent="center" marginTop={2 * gap}>
        <Text color={TEXT_DIM} wrap="truncate">
          {columns < 64
            ? "↑↓ · enter select"
            : "↑↓←→ navigate · enter select · type to search"}
          {onBack ? " · esc back" : " · esc clear"}
        </Text>
      </Box>
    </Box>
  );
});

export interface ProviderConfiguratorProps {
  provider: ProviderInventoryEntryDto;
  height: number;
  onComplete: (values: Record<string, string>) => void;
  onBack: () => void;
}

export const ProviderConfigurator = React.memo(function ProviderConfigurator({
  provider,
  height,
  onComplete,
  onBack,
}: ProviderConfiguratorProps) {
  const [keyValues, setKeyValues] = useState<Record<string, string>>({});
  const [activeKeyIdx, setActiveKeyIdx] = useState(0);
  const [showMasked, setShowMasked] = useState<Record<string, boolean>>({});
  const [inputKey, setInputKey] = useState(0);
  const { stdout } = useStdout();
  const columns = stdout?.columns ?? 80;

  const keys = provider.configKeys.filter(
    (k) => k.required && !k.oauthFlow && !k.deviceCodeFlow,
  );
  const currentKey = keys[activeKeyIdx];

  useInput((_ch, key) => {
    if (!currentKey) return;

    if (key.escape) {
      onBack();
      return;
    }
    if (key.tab && currentKey.secret) {
      setShowMasked((prev) => ({
        ...prev,
        [currentKey.name]: !prev[currentKey.name],
      }));
      return;
    }
  });

  const handleSubmit = (value: string) => {
    if (!currentKey) return;
    const effective = value.trim() || currentVal.trim();
    if (!effective) return;
    const newValues = { ...keyValues, [currentKey.name]: effective };
    setKeyValues(newValues);
    if (activeKeyIdx < keys.length - 1) {
      setActiveKeyIdx(activeKeyIdx + 1);
      setShowMasked({});
      setInputKey((prev) => prev + 1); // Force new input component
    } else {
      onComplete(newValues);
    }
  };

  const handleChange = (value: string) => {
    if (!currentKey) return;
    setKeyValues((prev) => ({
      ...prev,
      [currentKey.name]: value,
    }));
  };

  const currentVal = keyValues[currentKey?.name ?? ""] ?? "";
  const masked = currentKey?.secret && !showMasked[currentKey?.name ?? ""];
  const maxWidth = Math.min(columns - 4, 80);
  const contentWidth = Math.max(1, maxWidth - 4);
  const description = provider.description
    ? truncateTerminalText(provider.description, contentWidth)
    : "";
  const helpText = currentKey
    ? `enter confirm · esc back${currentKey.secret ? ` · tab ${masked ? "reveal" : "hide"}` : ""}`
    : "";

  const headerHeight = 3 + (description ? 2 : 0);
  const keysHeight = keys.length * 2;
  const inputHeight = currentKey ? 4 : 0;
  const remainingSetupHeight = Math.max(
    0,
    height - headerHeight - keysHeight - inputHeight,
  );
  const setupStepLimit = Math.max(
    0,
    Math.floor((remainingSetupHeight - 3) / 2),
  );
  const setupSteps = provider.setupSteps ?? [];
  const visibleSetupSteps =
    setupSteps.length <= setupStepLimit
      ? setupSteps
      : setupStepLimit === 0
        ? []
        : setupStepLimit === 1
          ? [
              `${setupSteps.length} setup steps available in provider documentation`,
            ]
          : [
              ...setupSteps.slice(0, setupStepLimit - 1),
              `… ${setupSteps.length - setupStepLimit + 1} more setup steps`,
            ];
  const setupStepsHeight = visibleSetupSteps.length
    ? 3 + visibleSetupSteps.length * 2
    : 0;
  const contentHeight =
    headerHeight + keysHeight + inputHeight + setupStepsHeight;
  const topPad = Math.max(0, Math.floor((height - contentHeight) / 2));

  return (
    <Box
      flexDirection="column"
      height={height}
      alignItems="center"
      width={columns}
    >
      {topPad > 0 && <Box height={topPad} />}
      <Box flexDirection="column" width={maxWidth} paddingX={2}>
        {/* Header */}
        <Box justifyContent="center" marginBottom={1}>
          <Text color={TEXT_PRIMARY} bold>
            {truncateTerminalText(
              `◆ Configure ${provider.providerName} ◆`,
              contentWidth,
            )}
          </Text>
        </Box>
        {description && (
          <Box justifyContent="center" marginBottom={1}>
            <Box width={contentWidth}>
              <Text color={TEXT_DIM} wrap="truncate">
                {description}
              </Text>
            </Box>
          </Box>
        )}
        <Box marginTop={1} />

        {/* Configuration Keys */}
        {keys.map((k, i) => (
          <Box key={k.name} marginBottom={1} width={contentWidth}>
            <Text color={i === activeKeyIdx ? GOLD : TEXT_DIM}>
              {i < activeKeyIdx ? "✓ " : i === activeKeyIdx ? "▸ " : "  "}
            </Text>
            <Box
              width={Math.max(1, contentWidth - 2 - (i < activeKeyIdx ? 7 : 0))}
            >
              <Text
                color={i === activeKeyIdx ? TEXT_PRIMARY : TEXT_DIM}
                bold={i === activeKeyIdx}
                wrap="truncate"
              >
                {truncateTerminalText(
                  k.name,
                  Math.max(1, contentWidth - 2 - (i < activeKeyIdx ? 7 : 0)),
                )}
              </Text>
            </Box>
            {i < activeKeyIdx && <Text color={TEAL}> ••••••</Text>}
          </Box>
        ))}

        {/* Current Input Field */}
        {currentKey && (
          <Box marginTop={1} flexDirection="column">
            <Box>
              <Text color={CRANBERRY} bold>
                {"❯ "}
              </Text>
              {masked ? (
                <PasswordInput
                  key={`password-${currentKey.name}-${inputKey}`}
                  placeholder={currentKey.name}
                  onChange={handleChange}
                  onSubmit={handleSubmit}
                />
              ) : (
                <TextInput
                  key={`text-${currentKey.name}-${inputKey}`}
                  defaultValue={currentVal}
                  placeholder={currentKey.name}
                  onChange={handleChange}
                  onSubmit={handleSubmit}
                />
              )}
            </Box>
            <Box marginTop={1}>
              <Box width={contentWidth}>
                <Text color={TEXT_DIM} wrap="truncate">
                  {truncateTerminalText(helpText, contentWidth)}
                </Text>
              </Box>
            </Box>
          </Box>
        )}

        {/* Setup Steps */}
        {visibleSetupSteps.length > 0 && (
          <Box marginTop={2} flexDirection="column">
            <Text color={TEXT_DIM}>Setup steps:</Text>
            {visibleSetupSteps.map((step, i) => {
              const prefix = `${i + 1}. `;
              return (
                <Box key={i} width={contentWidth} marginTop={1}>
                  <Text color={TEXT_DIM} wrap="truncate">
                    {prefix}
                    {truncateTerminalText(step, contentWidth - prefix.length)}
                  </Text>
                </Box>
              );
            })}
          </Box>
        )}
      </Box>
    </Box>
  );
});

interface SuccessScreenProps {
  provider: ProviderInventoryEntryDto | null;
  height: number;
}

const SuccessScreen = React.memo(function SuccessScreen({
  provider,
  height,
}: SuccessScreenProps) {
  const { stdout } = useStdout();
  const columns = stdout?.columns ?? 80;

  // Calculate content height for proper centering
  const contentHeight = 1 + (provider ? 2 : 0);
  const topPad = Math.max(0, Math.floor((height - contentHeight) / 2));

  return (
    <Box
      flexDirection="column"
      alignItems="center"
      width={columns}
      height={height}
      overflow="hidden"
    >
      {topPad > 0 && <Box height={topPad} />}
      <Box flexDirection="column" alignItems="center">
        <Text color={TEAL} bold>
          ✓ Provider configured
        </Text>
        {provider && (
          <Box marginTop={1}>
            <Text color={TEXT_SECONDARY} wrap="truncate">
              {truncateTerminalText(
                `Connected to ${provider.providerName}`,
                columns,
              )}
            </Text>
          </Box>
        )}
      </Box>
    </Box>
  );
});

export default function Onboarding({
  client,
  width,
  height,
  onComplete,
}: OnboardingProps) {
  const [phase, setPhase] = useState<Phase>("loading");
  const [providers, setProviders] = useState<ProviderInventoryEntryDto[]>([]);
  const [selectedProvider, setSelectedProvider] =
    useState<ProviderInventoryEntryDto | null>(null);
  const [errorMsg, setErrorMsg] = useState("");
  const [spinIdx, setSpinIdx] = useState(0);
  const [fetchKey, setFetchKey] = useState(0);

  useEffect(() => {
    if (phase !== "loading" && phase !== "saving") return;
    const t = setInterval(
      () => setSpinIdx((i) => (i + 1) % SPINNER_FRAMES.length),
      300,
    );
    return () => clearInterval(t);
  }, [phase]);

  useEffect(() => {
    (async () => {
      try {
        const resp = await client.gosling.providersList_unstable({
          providerIds: [],
        });
        const sorted = [...resp.entries].sort((a, b) => {
          const aP = a.providerType === "Preferred" ? 0 : 1;
          const bP = b.providerType === "Preferred" ? 0 : 1;
          if (aP !== bP) return aP - bP;
          return a.providerName.localeCompare(b.providerName);
        });
        setProviders(sorted);
        setPhase("select_provider");
      } catch (e: unknown) {
        setErrorMsg(e instanceof Error ? e.message : JSON.stringify(e));
        setPhase("error");
      }
    })();
  }, [client, fetchKey]);

  const saveProvider = useCallback(
    async (
      provider: ProviderInventoryEntryDto,
      values: Record<string, string>,
    ) => {
      setPhase("saving");
      try {
        await client.gosling.providersConfigSave_unstable({
          providerId: provider.providerId,
          fields: Object.entries(values).map(([key, value]) => ({
            key,
            value,
          })),
        });
        setPhase("success");
        setTimeout(onComplete, 1000);
      } catch (e: unknown) {
        setErrorMsg(e instanceof Error ? e.message : JSON.stringify(e));
        setPhase("error");
      }
    },
    [client, onComplete],
  );

  const confirmProvider = useCallback(
    (provider: ProviderInventoryEntryDto) => {
      const keys = provider.configKeys.filter(
        (k) => k.required && !k.oauthFlow && !k.deviceCodeFlow,
      );
      if (keys.length === 0) {
        saveProvider(provider, {});
        return;
      }
      setSelectedProvider(provider);
      setPhase("configure");
    },
    [saveProvider],
  );

  const handleRetry = useCallback(() => {
    setErrorMsg("");
    setFetchKey((k) => k + 1);
    setPhase("loading");
  }, []);

  if (phase === "loading") {
    const contentHeight = 3; // spinner + text + spacing
    const topPad = Math.max(0, Math.floor((height - contentHeight) / 2));

    return (
      <Box
        flexDirection="column"
        alignItems="center"
        width={width}
        height={height}
        overflow="hidden"
      >
        {topPad > 0 && <Box height={topPad} />}
        <Box flexDirection="column" alignItems="center">
          <Spinner idx={spinIdx} />
          <Box marginTop={1}>
            <Text color={TEXT_DIM}>loading providers…</Text>
          </Box>
        </Box>
      </Box>
    );
  }

  if (phase === "error") {
    return (
      <Box
        flexDirection="column"
        height={height}
        alignItems="center"
        width={width}
      >
        <ErrorScreen errorMsg={errorMsg} width={width} onRetry={handleRetry} />
      </Box>
    );
  }

  if (phase === "saving") {
    const contentHeight = 3; // spinner + text + spacing
    const topPad = Math.max(0, Math.floor((height - contentHeight) / 2));

    return (
      <Box
        flexDirection="column"
        alignItems="center"
        width={width}
        height={height}
        overflow="hidden"
      >
        {topPad > 0 && <Box height={topPad} />}
        <Box flexDirection="column" alignItems="center">
          <Spinner idx={spinIdx} />
          <Box marginTop={1}>
            <Text color={TEXT_DIM}>saving configuration…</Text>
          </Box>
        </Box>
      </Box>
    );
  }

  if (phase === "success") {
    return <SuccessScreen provider={selectedProvider} height={height} />;
  }

  if (phase === "configure" && selectedProvider) {
    return (
      <ProviderConfigurator
        provider={selectedProvider}
        height={height}
        onComplete={(values) => saveProvider(selectedProvider, values)}
        onBack={() => {
          setSelectedProvider(null);
          setPhase("select_provider");
        }}
      />
    );
  }

  return (
    <ProviderSelector
      providers={providers}
      height={height}
      onSelect={confirmProvider}
    />
  );
}
