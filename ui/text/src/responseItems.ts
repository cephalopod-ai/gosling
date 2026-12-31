import type { ContentChunk } from "@agentclientprotocol/sdk";
import type { ResponseItem, Turn } from "./types.js";

function segment(chunk: ContentChunk): string | undefined {
  const meta = chunk._meta?.gosling;
  if (!meta || typeof meta !== "object" || !("progressive" in meta)) return;
  const event = meta.progressive;
  if (
    event &&
    typeof event === "object" &&
    "segment" in event &&
    typeof event.segment === "string"
  )
    return event.segment;
}

export function appendAgentChunk(turn: Turn, chunk: ContentChunk): Turn {
  if (chunk.content.type !== "text") return turn;
  const item: ResponseItem = { ...chunk, itemType: "content_chunk" };
  const items = [...turn.responseItems];
  const section = segment(chunk);
  if (section === "quick_answer") {
    // A tool may already be on screen when the preliminary answer arrives.
    const indexes = new Map(turn.toolCallsById);
    for (const [id, index] of indexes) indexes.set(id, index + 1);
    return { ...turn, responseItems: [item, ...items], toolCallsById: indexes };
  }
  const last = items.at(-1);
  if (
    last?.itemType === "content_chunk" &&
    last.content.type === "text" &&
    segment(last) === section
  ) {
    items[items.length - 1] = {
      ...last,
      content: {
        ...last.content,
        text: last.content.text + chunk.content.text,
      },
    };
  } else {
    items.push(item);
  }
  return { ...turn, responseItems: items };
}
