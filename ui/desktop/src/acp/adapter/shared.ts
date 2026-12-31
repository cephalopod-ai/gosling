import type { ToolCall, ToolCallUpdate } from '@agentclientprotocol/sdk';
import type { TokenState } from '../../types/chat';
import {
  type Message,
  type NotificationEvent,
  type ProgressiveResponse,
  comparisonCategories,
  progressiveStatuses,
  progressiveWorkers,
} from '../../types/message';
import type { PlanUpdate, SessionArtifactDto } from '@repo-makeover/gosling-sdk';

export type AcpChatStateChange =
  | { type: 'messages'; messages: Message[] }
  | { type: 'messageUpserted'; index: number; message: Message }
  | { type: 'tokenState'; tokenState: Partial<TokenState> }
  | {
      type: 'sessionInfo';
      name?: string;
      activeRunId?: string | null;
    }
  | { type: 'localSteerConfirmed'; messageId: string }
  | { type: 'artifactUpserted'; artifact: SessionArtifactDto }
  | { type: 'planInvalidated'; update: PlanUpdate }
  | { type: 'notification'; notification: NotificationEvent };

export interface AdapterState {
  messages: Message[];
  localSteerTextByMessageId: Map<string, string>;
}

export interface GoslingMessageMeta {
  progressive?: ProgressiveResponse;
  snapshot?: boolean;
  messageId?: string;
  created?: number;
  importedUntrusted?: boolean;
  incomplete?: boolean;
  steer?: boolean;
}

export interface ToolIdentity {
  toolName?: string;
  extensionName?: string;
}

export const DEFAULT_VISIBLE_MESSAGE_METADATA: Message['metadata'] = {
  userVisible: true,
  agentVisible: true,
};

export function messagesChange(state: AdapterState): AcpChatStateChange[] {
  return [{ type: 'messages', messages: state.messages.map(cloneMessage) }];
}

export function messageUpserted(
  state: AdapterState,
  message: Message,
  index = state.messages.indexOf(message)
): Extract<AcpChatStateChange, { type: 'messageUpserted' }> {
  return {
    type: 'messageUpserted',
    index,
    message: cloneMessage(message),
  };
}

export function cloneMessage(message: Message): Message {
  return {
    ...message,
    content: message.content.map((content) => ({ ...content })),
    metadata: { ...message.metadata },
  };
}

function isReconciliation(value: unknown): boolean {
  return (
    isRecord(value) &&
    comparisonCategories.some((c) => c === value.category) &&
    Array.isArray(value.differences) &&
    value.differences.every(
      (item: unknown) =>
        isRecord(item) &&
        comparisonCategories.some((c) => c === item.category) &&
        typeof item.original === 'string' &&
        typeof item.revised === 'string' &&
        typeof item.difference === 'string' &&
        typeof item.evidence === 'string'
    )
  );
}

function isProgressiveResponse(value: unknown): value is ProgressiveResponse {
  return (
    isRecord(value) &&
    typeof value.parentTurnId === 'string' &&
    Number.isSafeInteger(value.sequence) &&
    progressiveStatuses.some((status) => status === value.status) &&
    progressiveWorkers.some((worker) => worker === value.quick) &&
    progressiveWorkers.some((worker) => worker === value.deep) &&
    (value.role === 'coordinator' ||
      value.role === 'quick' ||
      value.role === 'deep' ||
      value.role === 'reviewer') &&
    (value.error === undefined || typeof value.error === 'string') &&
    (value.effortUnsupported === undefined || typeof value.effortUnsupported === 'boolean') &&
    (value.sectionStart === undefined || typeof value.sectionStart === 'boolean') &&
    (value.reconciliation === undefined || isReconciliation(value.reconciliation)) &&
    (value.segment === 'progress' ||
      value.segment === 'quick_answer' ||
      value.segment === 'detailed_answer' ||
      value.segment === 'reconciliation' ||
      value.segment === 'notice')
  );
}

export function getGoslingMessageMeta(update: { _meta?: unknown }): GoslingMessageMeta {
  if (!isRecord(update._meta)) {
    return {};
  }

  const gosling = update._meta.gosling;
  if (!isRecord(gosling)) {
    return {};
  }

  return {
    progressive: isProgressiveResponse(gosling.progressive) ? gosling.progressive : undefined,
    snapshot: gosling.snapshot === true,
    created: typeof gosling.created === 'number' ? gosling.created : undefined,
    messageId: typeof gosling.messageId === 'string' ? gosling.messageId : undefined,
    importedUntrusted: gosling.importedUntrusted === true ? true : undefined,
    incomplete: gosling.incomplete === true ? true : undefined,
    steer: gosling.steer === true ? true : undefined,
  };
}

export function getGoslingActiveRunId(update: { _meta?: unknown }): string | null | undefined {
  if (!isRecord(update._meta)) {
    return undefined;
  }

  const gosling = update._meta.gosling;
  if (!isRecord(gosling) || !('activeRunId' in gosling)) {
    return undefined;
  }

  return typeof gosling.activeRunId === 'string' || gosling.activeRunId === null
    ? gosling.activeRunId
    : undefined;
}

export function rawInputToArguments(rawInput: unknown): Record<string, unknown> {
  return isRecord(rawInput) ? rawInput : {};
}

export function toolIdentity(update: ToolCall | ToolCallUpdate): ToolIdentity {
  if (!isRecord(update._meta)) {
    return {};
  }

  const gosling = update._meta.gosling;
  if (!isRecord(gosling) || !isRecord(gosling.toolCall)) {
    return {};
  }

  return {
    toolName: typeof gosling.toolCall.toolName === 'string' ? gosling.toolCall.toolName : undefined,
    extensionName:
      typeof gosling.toolCall.extensionName === 'string'
        ? gosling.toolCall.extensionName
        : undefined,
  };
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null;
}
