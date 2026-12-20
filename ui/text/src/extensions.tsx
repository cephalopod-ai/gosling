import React, { useCallback, useEffect, useRef, useState } from "react";
import { Box, Text, useInput, useStdout } from "ink";
import { TextInput } from "@inkjs/ui";
import type {
  GoslingClient,
  GoslingExtension,
} from "@repo-makeover/gosling-sdk";
import {
  CRANBERRY,
  GOLD,
  RULE_COLOR,
  TEAL,
  TEXT_DIM,
  TEXT_PRIMARY,
} from "./colors.js";
import { Spinner, SPINNER_FRAMES } from "./components/Spinner.js";
import { ErrorScreen } from "./components/ErrorScreen.js";
import { centeredListStart, truncateTerminalText } from "./utils.js";

type ExtEntry = {
  enabled: boolean;
  name: string;
  extension: GoslingExtension;
};

function extensionName(extension: GoslingExtension): string {
  return extension.type === "mcp" ? extension.server.name : extension.name;
}

type AddType = "stdio" | "streamable_http";
type Phase =
  | "loading"
  | "list"
  | "add_type"
  | "add_value"
  | "add_name"
  | "add_desc"
  | "saving"
  | "error";

function deriveNameFromValue(addType: AddType, value: string): string {
  if (addType === "stdio") {
    const cmd = value.trim().split(/\s+/)[0] ?? "";
    return cmd.split("/").pop() ?? cmd;
  }
  try {
    return new URL(value.trim()).hostname;
  } catch {
    return value.trim();
  }
}

function buildConfig(
  addType: AddType,
  value: string,
  name: string,
  description: string,
): GoslingExtension {
  const [command, ...args] = value.trim().split(/\s+/);
  return {
    type: "mcp",
    description: description || undefined,
    server:
      addType === "stdio"
        ? { name, command, args, env: [] }
        : { type: "http", name, url: value.trim(), headers: [] },
  };
}

export default function ExtensionsManager({
  client,
  sessionId,
  height,
  onClose,
}: {
  client: GoslingClient;
  sessionId: string;
  height: number;
  onClose: () => void;
}) {
  const { stdout } = useStdout();
  const columns = stdout?.columns ?? 80;

  const [phase, setPhase] = useState<Phase>("loading");
  const saving = useRef(false);
  const [spinIdx, setSpinIdx] = useState(0);
  const [errorMsg, setErrorMsg] = useState("");
  const [entries, setEntries] = useState<ExtEntry[]>([]);
  const [warnings, setWarnings] = useState<string[]>([]);
  const [selectedIdx, setSelectedIdx] = useState(0);

  const [addType, setAddType] = useState<AddType>("stdio");
  const [addValue, setAddValue] = useState("");
  const [addName, setAddName] = useState("");
  const [addDesc, setAddDesc] = useState("");
  const [inputKey, setInputKey] = useState(0);

  useEffect(() => {
    if (phase !== "loading" && phase !== "saving") return;
    const t = setInterval(
      () => setSpinIdx((i) => (i + 1) % SPINNER_FRAMES.length),
      300,
    );
    return () => clearInterval(t);
  }, [phase]);

  const reload = useCallback(async () => {
    setPhase("loading");
    try {
      const [configResp, sessionResp] = await Promise.all([
        client.gosling.configExtensionsList_unstable({}),
        client.gosling.sessionExtensionsList_unstable({ sessionId }),
      ]);

      const activeNames = new Set(sessionResp.extensions.map(extensionName));
      const entries: ExtEntry[] = [];
      for (const { extension } of configResp.extensions) {
        if (
          extension.type === "mcp" &&
          "type" in extension.server &&
          extension.server.type === "sse"
        )
          continue;
        const name = extensionName(extension);
        entries.push({ name, extension, enabled: activeNames.has(name) });
      }
      setEntries(entries);
      setSelectedIdx((i) => Math.min(i, Math.max(0, entries.length - 1)));
      setWarnings(configResp.warnings ?? []);
      setPhase("list");
    } catch (e: unknown) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
      setPhase("error");
    }
  }, [client, sessionId]);

  useEffect(() => {
    reload();
    return () => {
      saving.current = false;
    };
  }, [reload]);

  const withSaving = useCallback(
    async (fn: () => Promise<void>) => {
      // Ink may deliver more keys before committing the saving screen.
      if (saving.current) return;
      saving.current = true;
      setPhase("saving");
      try {
        await fn();
        if (saving.current) await reload();
      } catch (e: unknown) {
        if (!saving.current) return;
        setErrorMsg(e instanceof Error ? e.message : String(e));
        setPhase("error");
      } finally {
        saving.current = false;
      }
    },
    [reload],
  );

  const toggleSelected = useCallback(() => {
    const sel = entries[selectedIdx];
    if (!sel) return;
    withSaving(async () => {
      if (sel.enabled) {
        await client.gosling.sessionExtensionsRemove_unstable({
          sessionId,
          name: sel.name,
        });
      } else {
        await client.gosling.sessionExtensionsAdd_unstable({
          sessionId,
          extension: sel.extension,
        });
      }
    });
  }, [entries, selectedIdx, client, sessionId, withSaving]);

  const saveNewExtension = useCallback(
    (description: string) => {
      const config = buildConfig(addType, addValue, addName, description);
      withSaving(async () => {
        await client.gosling.configExtensionsAdd_unstable({
          extension: config,
          enabled: true,
        });
        await client.gosling.sessionExtensionsAdd_unstable({
          sessionId,
          extension: config,
        });
      });
    },
    [addType, addValue, addName, client, sessionId, withSaving],
  );

  useInput((ch, key) => {
    if (phase === "list") {
      if (key.escape) {
        onClose();
        return;
      }
      if (key.upArrow) {
        setSelectedIdx((i) => Math.max(i - 1, 0));
        return;
      }
      if (key.downArrow) {
        setSelectedIdx((i) => Math.min(i + 1, Math.max(0, entries.length - 1)));
        return;
      }
      if (ch === " " || key.return) {
        toggleSelected();
        return;
      }
      if (ch === "a") {
        setAddType("stdio");
        setPhase("add_type");
        return;
      }
    }
    if (phase === "add_type") {
      if (key.escape) {
        setPhase("list");
        return;
      }
      if (key.upArrow || key.downArrow) {
        setAddType((t) => (t === "stdio" ? "streamable_http" : "stdio"));
        return;
      }
      if (key.return) {
        setAddValue("");
        setInputKey((k) => k + 1);
        setPhase("add_value");
        return;
      }
    }
    if (key.escape) {
      if (phase === "add_value") {
        setPhase("add_type");
        return;
      }
      if (phase === "add_name") {
        setInputKey((k) => k + 1);
        setPhase("add_value");
        return;
      }
      if (phase === "add_desc") {
        setInputKey((k) => k + 1);
        setPhase("add_name");
        return;
      }
    }
  });

  if (phase === "loading" || phase === "saving") {
    return (
      <Box flexDirection="column" height={height} width={columns} paddingX={2}>
        <Box marginTop={1} />
        <Box justifyContent="center" marginBottom={1}>
          <Text color={TEXT_PRIMARY} bold>
            ◆ Manage extensions ◆
          </Text>
        </Box>
        <Box justifyContent="center" marginBottom={2}>
          <Text color={TEXT_DIM}>
            {phase === "loading" ? "Loading extensions…" : "Saving…"}
          </Text>
        </Box>
        <Box justifyContent="center" flexGrow={1} alignItems="center">
          <Spinner idx={spinIdx} />
        </Box>
      </Box>
    );
  }

  if (phase === "error") {
    return (
      <Box flexDirection="column" height={height} width={columns} paddingX={2}>
        <Box marginTop={1} />
        <Box justifyContent="center" marginBottom={1}>
          <Text color={TEXT_PRIMARY} bold>
            ◆ Manage extensions ◆
          </Text>
        </Box>
        <ErrorScreen
          errorMsg={errorMsg}
          width={columns}
          onRetry={() => reload()}
        />
      </Box>
    );
  }

  const maxW = Math.min(columns - 4, 80);
  const inputW = Math.min(maxW - 10, 70);

  if (phase === "add_type") {
    const types: { value: AddType; label: string; hint: string }[] = [
      { value: "stdio", label: "Command (stdio)", hint: "run a local command" },
      {
        value: "streamable_http",
        label: "Endpoint (HTTP)",
        hint: "connect to a remote server",
      },
    ];
    return (
      <Box flexDirection="column" width={columns} height={height} paddingX={2}>
        <Box marginTop={1} />
        <Box justifyContent="center" marginBottom={1}>
          <Text color={TEXT_PRIMARY} bold>
            ◆ Add extension ◆
          </Text>
        </Box>
        <Box justifyContent="center" marginBottom={2}>
          <Text color={TEXT_DIM}>Choose a connection type</Text>
        </Box>
        <Box justifyContent="center">
          <Box flexDirection="column">
            {types.map((t) => {
              const active = addType === t.value;
              return (
                <Box key={t.value}>
                  <Text color={active ? GOLD : TEXT_DIM}>
                    {active ? "▸ " : "  "}
                  </Text>
                  <Text color={active ? TEXT_PRIMARY : TEXT_DIM} bold={active}>
                    {t.label}
                  </Text>
                  <Text color={TEXT_DIM}> {t.hint}</Text>
                </Box>
              );
            })}
          </Box>
        </Box>
        <Box justifyContent="center" marginTop={2}>
          <Text color={TEXT_DIM}>↑↓ select · enter confirm · esc cancel</Text>
        </Box>
      </Box>
    );
  }

  if (phase === "add_value") {
    const isStdio = addType === "stdio";
    const placeholder = isStdio
      ? "npx -y @modelcontextprotocol/server-filesystem /tmp"
      : "http://localhost:8080/mcp";
    return (
      <Box flexDirection="column" width={columns} height={height} paddingX={2}>
        <Box marginTop={1} />
        <Box justifyContent="center" marginBottom={1}>
          <Text color={TEXT_PRIMARY} bold>
            ◆ {isStdio ? "Enter command" : "Enter endpoint URL"} ◆
          </Text>
        </Box>
        <Box justifyContent="center" marginBottom={2}>
          <Text color={TEXT_DIM}>
            {isStdio
              ? "The command to launch the extension"
              : "URL of the remote MCP server"}
          </Text>
        </Box>
        <Box justifyContent="center">
          <Box
            borderStyle="round"
            borderColor={RULE_COLOR}
            paddingX={2}
            width={inputW}
          >
            <Text color={CRANBERRY} bold>
              {"❯ "}
            </Text>
            <TextInput
              key={`value-${inputKey}`}
              placeholder={placeholder}
              onChange={setAddValue}
              onSubmit={(v) => {
                if (!v.trim()) return;
                setAddValue(v);
                setAddName(deriveNameFromValue(addType, v));
                setInputKey((k) => k + 1);
                setPhase("add_name");
              }}
            />
          </Box>
        </Box>
        <Box justifyContent="center" marginTop={2}>
          <Text color={TEXT_DIM}>enter continue · esc back</Text>
        </Box>
      </Box>
    );
  }

  if (phase === "add_name") {
    return (
      <Box flexDirection="column" width={columns} height={height} paddingX={2}>
        <Box marginTop={1} />
        <Box justifyContent="center" marginBottom={1}>
          <Text color={TEXT_PRIMARY} bold>
            ◆ Name this extension ◆
          </Text>
        </Box>
        <Box justifyContent="center" marginBottom={2}>
          <Text color={TEXT_DIM}>A short name to identify this extension</Text>
        </Box>
        <Box justifyContent="center">
          <Box
            borderStyle="round"
            borderColor={RULE_COLOR}
            paddingX={2}
            width={inputW}
          >
            <Text color={CRANBERRY} bold>
              {"❯ "}
            </Text>
            <TextInput
              key={`name-${inputKey}`}
              defaultValue={addName}
              placeholder="extension name"
              onChange={setAddName}
              onSubmit={(v) => {
                if (!v.trim()) return;
                setAddName(v.trim());
                setAddDesc("");
                setInputKey((k) => k + 1);
                setPhase("add_desc");
              }}
            />
          </Box>
        </Box>
        <Box justifyContent="center" marginTop={2}>
          <Text color={TEXT_DIM}>enter continue · esc back</Text>
        </Box>
      </Box>
    );
  }

  if (phase === "add_desc") {
    return (
      <Box flexDirection="column" width={columns} height={height} paddingX={2}>
        <Box marginTop={1} />
        <Box justifyContent="center" marginBottom={1}>
          <Text color={TEXT_PRIMARY} bold>
            ◆ Description ◆
          </Text>
        </Box>
        <Box justifyContent="center" marginBottom={2}>
          <Text color={TEXT_DIM}>What does this extension do? (optional)</Text>
        </Box>
        <Box justifyContent="center">
          <Box
            borderStyle="round"
            borderColor={RULE_COLOR}
            paddingX={2}
            width={inputW}
          >
            <Text color={CRANBERRY} bold>
              {"❯ "}
            </Text>
            <TextInput
              key={`desc-${inputKey}`}
              placeholder="what does this extension do?"
              onChange={setAddDesc}
              onSubmit={(v) => saveNewExtension(v.trim())}
            />
          </Box>
        </Box>
        <Box justifyContent="center" marginTop={2}>
          <Text color={TEXT_DIM}>
            enter save (leave empty to skip) · esc back
          </Text>
        </Box>
      </Box>
    );
  }

  const layoutW = maxW;
  const GUTTER = 2;
  const STATUS_W = 8;
  const nameW = Math.floor(layoutW * 0.3);
  const descW = layoutW - 2 - STATUS_W - nameW - 2 * GUTTER;

  const gap = height >= 16 ? 1 : 0;
  const listSpace = height - 3 - 6 * gap; // title, subtitle, footer and margins
  const warningRows = Math.min(warnings.length, Math.floor(listSpace / 3));
  const warningHeight = warningRows ? warningRows + 1 + gap : 0;
  const available = listSpace - warningHeight;
  const rows = entries.length > available ? available - 2 : available;
  const start = centeredListStart(selectedIdx, entries.length, rows);
  const end = Math.min(entries.length, start + rows);
  const windowed = entries.slice(start, end);

  return (
    <Box flexDirection="column" width={columns} height={height} paddingX={2}>
      {/* Header */}
      <Box marginTop={gap} />
      <Box justifyContent="center" marginBottom={gap}>
        <Text color={TEXT_PRIMARY} bold>
          ◆ Manage extensions ◆
        </Text>
      </Box>
      <Box justifyContent="center" marginBottom={2 * gap}>
        <Text color={TEXT_DIM} wrap="truncate">
          {truncateTerminalText(
            "Toggle, add, or remove extensions for this session",
            columns - 4,
          )}
        </Text>
      </Box>

      {/* Extension List */}
      <Box flexDirection="column" flexGrow={1} justifyContent="flex-start">
        {entries.length === 0 ? (
          <Box justifyContent="center" alignItems="center" height={rows}>
            <Text color={TEXT_DIM} wrap="truncate">
              {truncateTerminalText(
                "No extensions configured — press a to add one",
                layoutW,
              )}
            </Text>
          </Box>
        ) : (
          <>
            {start > 0 && (
              <Box justifyContent="center">
                <Text color={TEXT_DIM}>▲ {start} more above</Text>
              </Box>
            )}
            <Box justifyContent="center">
              <Box flexDirection="column" width={layoutW}>
                {windowed.map((ext, i) => {
                  const globalIdx = start + i;
                  const active = globalIdx === selectedIdx;
                  return (
                    <Box
                      key={`${ext.extension.type}:${ext.name}`}
                      width={layoutW}
                    >
                      <Text color={active ? GOLD : TEXT_DIM}>
                        {active ? "▸ " : "  "}
                      </Text>
                      <Box width={nameW}>
                        <Text
                          color={active ? TEXT_PRIMARY : TEXT_DIM}
                          bold={active}
                          wrap="truncate"
                        >
                          {truncateTerminalText(ext.name, nameW)}
                        </Text>
                      </Box>
                      <Box width={GUTTER}>
                        <Text>{" ".repeat(GUTTER)}</Text>
                      </Box>
                      <Box width={descW}>
                        <Text color={TEXT_DIM} wrap="truncate">
                          {truncateTerminalText(
                            ext.extension.description ?? "",
                            descW,
                          )}
                        </Text>
                      </Box>
                      <Box width={GUTTER}>
                        <Text>{" ".repeat(GUTTER)}</Text>
                      </Box>
                      <Box width={STATUS_W}>
                        <Text
                          color={ext.enabled ? TEAL : TEXT_DIM}
                          wrap="truncate"
                        >
                          {ext.enabled ? "enabled" : "disabled"}
                        </Text>
                      </Box>
                    </Box>
                  );
                })}
              </Box>
            </Box>
            {end < entries.length && (
              <Box justifyContent="center">
                <Text color={TEXT_DIM}>
                  ▼ {entries.length - end} more below
                </Text>
              </Box>
            )}
          </>
        )}
      </Box>

      {warningRows > 0 && (
        <Box justifyContent="center" marginTop={gap}>
          <Box width={layoutW} flexDirection="column">
            <Text color={GOLD} wrap="truncate">
              Warnings
              {warningRows < warnings.length
                ? ` (${warningRows} of ${warnings.length})`
                : ""}
            </Text>
            {warnings.slice(0, warningRows).map((w, i) => (
              <Box key={i} width={layoutW}>
                <Text color={TEXT_DIM} wrap="truncate">
                  • {truncateTerminalText(w, layoutW - 2)}
                </Text>
              </Box>
            ))}
          </Box>
        </Box>
      )}

      {/* Footer */}
      <Box justifyContent="center" marginTop={2 * gap}>
        <Text color={TEXT_DIM} wrap="truncate">
          {columns < 44
            ? "space toggle · a add · esc back"
            : "space/enter toggle · a add · esc back"}
        </Text>
      </Box>
    </Box>
  );
}
