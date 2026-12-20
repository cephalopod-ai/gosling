import type { Message } from '../../types/message';

export const MESSAGE_PAGE_SIZE = 80;

export type MessageAnchor = Message | 'start' | null;

export function isTranscriptMessage(message: Message) {
  return (
    message.metadata.userVisible && !message.content.every((item) => item.type === 'toolResponse')
  );
}

export function messageWindow(messages: Message[], anchor: MessageAnchor) {
  const indexes: number[] = [];
  for (const [index, message] of messages.entries()) {
    if (isTranscriptMessage(message)) indexes.push(index);
  }

  const latest = Math.max(0, indexes.length - MESSAGE_PAGE_SIZE);
  let offset = latest;
  if (anchor === 'start') {
    offset = 0;
  } else if (anchor) {
    const position = indexes.findIndex((index) => {
      const message = messages[index];
      return (
        message === anchor ||
        (anchor.id && message.id === anchor.id && message.role === anchor.role)
      );
    });
    if (position !== -1) offset = Math.min(position, latest);
  }

  const end = offset + MESSAGE_PAGE_SIZE;
  return {
    start: offset === 0 ? 0 : indexes[offset],
    end: indexes[end] ?? messages.length,
    older: offset > 0 ? messages[indexes[Math.max(0, offset - MESSAGE_PAGE_SIZE)]] : null,
    newer: offset < latest ? messages[indexes[Math.min(latest, end)]] : null,
  };
}
