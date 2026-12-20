import React, { useMemo } from "react";
import { Box, Text, useInput } from "ink";
import type { ToolCallContent } from "@agentclientprotocol/sdk";
import { formatJson, type ToolCallInfo } from "../toolcall.js";
import { truncateTerminalText, wrapTerminalText } from "../utils.js";
import {
  CRANBERRY,
  TEAL,
  GOLD,
  TEXT_PRIMARY,
  TEXT_SECONDARY,
  TEXT_DIM,
} from "../colors.js";
import { SCROLL_STEP, SCROLL_FAST_MULTIPLIER } from "../constants.js";

interface Props {
  info: ToolCallInfo;
  width: number;
  height: number;
  scrollOffset: number;
  onScroll: (updater: (prev: number) => number) => void;
  onClose: () => void;
}

const STATUS_COLORS: Record<string, string> = {
  pending: TEXT_DIM,
  in_progress: GOLD,
  completed: TEAL,
  failed: CRANBERRY,
};

function extractContentText(content: ToolCallContent[] | undefined): string {
  if (!content || content.length === 0) return "";
  const parts: string[] = [];
  for (const item of content) {
    if (item.type === "content") {
      const block = item.content;
      if (block.type === "text" && block.text) {
        parts.push(block.text);
      } else if (block.type === "resource_link") {
        parts.push(`🔗 ${block.uri}`);
      } else if (block.type === "image") {
        parts.push(`🖼  image (${block.mimeType ?? "unknown"})`);
      } else if (block.type === "audio") {
        parts.push(`🎵 audio (${block.mimeType ?? "unknown"})`);
      } else if (block.type === "resource") {
        const res = block.resource as { uri?: string; text?: string };
        if (res.text) {
          parts.push(res.text);
        } else if (res.uri) {
          parts.push(`📎 ${res.uri}`);
        }
      }
    } else if (item.type === "diff") {
      const header = `📝 diff: ${item.path}`;
      const old = item.oldText ?? "";
      parts.push(
        [
          header,
          ...(old ? old.split("\n").map((l) => `- ${l}`) : []),
          ...item.newText.split("\n").map((l) => `+ ${l}`),
        ].join("\n"),
      );
    } else if (item.type === "terminal") {
      parts.push(`▶ terminal: ${item.terminalId}`);
    }
  }
  return parts.join("\n\n");
}

function buildBody(
  info: ToolCallInfo,
  contentWidth: number,
): React.ReactElement[] {
  const body: React.ReactElement[] = [];

  const pushLabel = (label: string, keyPrefix: string, withTopGap: boolean) => {
    if (withTopGap) {
      body.push(
        <Box key={`${keyPrefix}-gap`} height={1}>
          <Text> </Text>
        </Box>,
      );
    }
    body.push(
      <Box key={`${keyPrefix}-hdr`} height={1}>
        <Text color={TEXT_SECONDARY} bold wrap="truncate">
          {truncateTerminalText(label, contentWidth)}
        </Text>
      </Box>,
    );
  };

  const pushText = (text: string, keyPrefix: string, emptyHint: string) => {
    if (!text) {
      body.push(
        <Box key={`${keyPrefix}-empty`} height={1}>
          <Text color={TEXT_DIM} italic wrap="truncate">
            {truncateTerminalText(emptyHint, contentWidth)}
          </Text>
        </Box>,
      );
      return;
    }
    const lines = wrapTerminalText(text, contentWidth);
    lines.forEach((l, i) => {
      body.push(
        <Box key={`${keyPrefix}-${i}`} height={1}>
          <Text color={TEXT_PRIMARY} wrap="truncate">
            {l || " "}
          </Text>
        </Box>,
      );
    });
  };

  pushLabel(info.title, "tool", false);

  pushLabel("arguments", "in", true);
  const argsText = formatJson(info.rawInput);
  pushText(argsText, "in", "(no arguments)");

  pushLabel("result", "out", true);
  let resultText = formatJson(info.rawOutput);
  if (!resultText) {
    resultText = extractContentText(info.content);
  }
  const resultEmptyHint =
    info.status === "in_progress"
      ? "(running…)"
      : info.status === "pending"
        ? "(pending)"
        : info.status === "failed"
          ? "(failed — no output)"
          : "(no output)";
  pushText(resultText, "out", resultEmptyHint);

  return body;
}

export function ToolCallExpanded({
  info,
  width,
  height,
  scrollOffset,
  onScroll,
  onClose,
}: Props) {
  const showFooter = height >= 5;
  const showHeader = height >= 4;
  const contentWidth = width - 4;
  const bodyHeight = height - 2 - Number(showHeader) - Number(showFooter);

  const allLines = useMemo(
    () => buildBody(info, contentWidth),
    [info, contentWidth],
  );

  const total = allLines.length;
  const indicators = total > bodyHeight && bodyHeight >= 3;
  const contentHeight = bodyHeight - (indicators ? 2 : 0);
  const maxOffset = Math.max(0, total - contentHeight);
  const clamp = (offset: number) => Math.min(maxOffset, Math.max(0, offset));

  useInput((ch, key) => {
    if (key.escape || ch === " ") {
      onClose();
      return;
    }
    if (key.upArrow || key.downArrow) {
      const step = key.meta
        ? SCROLL_STEP * SCROLL_FAST_MULTIPLIER
        : Math.min(SCROLL_STEP, contentHeight);
      onScroll((prev) => clamp(clamp(prev) + (key.upArrow ? step : -step)));
    }
  });

  const endIdx = total - clamp(scrollOffset);
  const startIdx = Math.max(0, endIdx - contentHeight);
  const visible = allLines.slice(startIdx, endIdx);
  const padCount = contentHeight - visible.length;

  const elements: React.ReactElement[] = [];
  if (indicators) {
    const above = startIdx;
    elements.push(
      <Box key="exp-up" width={contentWidth} height={1} justifyContent="center">
        {above > 0 ? (
          <Text color={TEXT_DIM} wrap="truncate">
            {truncateTerminalText(`▲ ${above} more (↑)`, contentWidth)}
          </Text>
        ) : (
          <Text> </Text>
        )}
      </Box>,
    );
  }
  for (let i = 0; i < padCount; i++) {
    elements.push(
      <Box key={`exp-pad-${i}`} width={contentWidth} height={1}>
        <Text> </Text>
      </Box>,
    );
  }
  elements.push(...visible);
  if (indicators) {
    const below = total - endIdx;
    elements.push(
      <Box key="exp-dn" width={contentWidth} height={1} justifyContent="center">
        {below > 0 ? (
          <Text color={TEXT_DIM} wrap="truncate">
            {truncateTerminalText(`▼ ${below} more (↓)`, contentWidth)}
          </Text>
        ) : (
          <Text> </Text>
        )}
      </Box>,
    );
  }

  const statusColor = STATUS_COLORS[info.status] ?? TEXT_DIM;

  return (
    <Box
      flexDirection="column"
      width={width}
      height={height}
      borderStyle="round"
      borderColor={GOLD}
      paddingX={1}
    >
      {showHeader && (
        <Box width={contentWidth} height={1} justifyContent="space-between">
          <Text color={statusColor} wrap="truncate">
            ● {info.status}
          </Text>
          <Text color={TEXT_DIM} italic wrap="truncate">
            {contentWidth >= 32 ? "space/esc to close" : "esc"}
          </Text>
        </Box>
      )}
      <Box flexDirection="column" width={contentWidth} height={bodyHeight}>
        {elements}
      </Box>
      {showFooter && (
        <Box width={contentWidth} height={1}>
          <Text color={TEXT_DIM} wrap="truncate">
            {truncateTerminalText("↑↓ scroll · ⌥↑↓ fast", contentWidth)}
          </Text>
        </Box>
      )}
    </Box>
  );
}
