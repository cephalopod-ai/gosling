import { v7 as uuidv7 } from 'uuid';
import type { TokenState } from './chat';
import type { ElicitationRequester } from './elicitation';

type JsonObject = Record<string, unknown>;
export type Role = 'user' | 'assistant';

export type Annotations = {
  audience?: Role[];
  lastModified?: string;
  priority?: number;
};

type ContentAnnotations =
  | {
      audience?: Role[];
      lastModified?: string;
      priority?: number;
      _meta?: JsonObject;
    }
  | JsonObject;

export type TextContent = {
  _meta?: JsonObject;
  annotations?: Annotations | JsonObject;
  text: string;
};

export type ImageContent = {
  _meta?: JsonObject;
  annotations?: Annotations | JsonObject;
  data: string;
  mimeType: string;
};

export type ContentBlock =
  | ({ type: 'text' } & RawTextContent)
  | ({ type: 'image' } & RawImageContent)
  | ({ type: 'resource' } & RawEmbeddedResource)
  | ({ type: 'audio' } & RawAudioContent)
  | ({ type: 'resource_link' } & RawResource);

type RawTextContent = {
  _meta?: JsonObject;
  annotations?: ContentAnnotations;
  text: string;
};

type RawImageContent = {
  _meta?: JsonObject;
  annotations?: ContentAnnotations;
  data: string;
  mimeType: string;
};

type RawAudioContent = {
  data: string;
  mimeType: string;
};

type RawEmbeddedResource = {
  _meta?: JsonObject;
  resource: ResourceContents;
};

type RawResource = {
  _meta?: JsonObject;
  description?: string;
  icons?: ContentIcon[];
  mimeType?: string;
  name: string;
  size?: number;
  title?: string;
  uri: string;
};

type ResourceContents =
  | {
      _meta?: JsonObject;
      mimeType?: string;
      text: string;
      uri: string;
    }
  | {
      _meta?: JsonObject;
      blob: string;
      mimeType?: string;
      uri: string;
    };

type ContentIcon = {
  mimeType?: string;
  sizes?: string[];
  src: string;
  theme?: 'light' | 'dark' | JsonObject;
};

export type SystemNotificationType = 'thinkingMessage' | 'inlineMessage' | 'creditsExhausted';

export type SystemNotificationContent = {
  data?: unknown;
  msg: string;
  notificationType: SystemNotificationType;
};

export type ActionRequired = {
  data: ActionRequiredData;
};

export type ActionRequiredData =
  | {
      actionType: 'toolConfirmation';
      arguments: JsonObject;
      id: string;
      prompt?: string | null;
      toolName: string;
      /** The single flagged egress domain, if any (see EgressInspector). */
      domain?: string | null;
      /** The folder a working-directory scope prompt offers to allow, if any. */
      folder?: string | null;
    }
  | {
      actionType: 'elicitation';
      id: string;
      message: string;
      requester?: ElicitationRequester;
      requested_schema: unknown;
      isSubmitted?: boolean;
      isCancelled?: boolean;
    }
  | {
      action?: string;
      actionType: 'elicitationResponse';
      id: string;
      user_data: unknown;
    };

export type FrontendToolRequest = {
  id: string;
  toolCall: JsonObject;
};

export type ThinkingContent = {
  signature: string;
  thinking: string;
};

export type RedactedThinkingContent = {
  data: string;
};

export type ToolConfirmationRequest = {
  arguments: JsonObject;
  id: string;
  prompt?: string | null;
  toolName: string;
};

export type ToolRequest = {
  _meta?: JsonObject;
  id: string;
  metadata?: JsonObject;
  toolCall: JsonObject;
};

export type ToolResponse = {
  id: string;
  metadata?: JsonObject;
  toolResult: JsonObject;
};

export type InferenceMetadata = {
  provider: string;
  requestedModel: string;
  resolvedModel?: string | null;
};

export const progressiveStatuses = [
  'started',
  'quick_running',
  'quick_complete',
  'quick_failed',
  'deep_running',
  'deep_streaming',
  'deep_complete',
  'deep_failed',
  'reconciling',
  'completed',
  'partial_failure',
  'cancelled',
] as const;

export const progressiveWorkers = [
  'pending',
  'running',
  'streaming',
  'complete',
  'failed',
  'cancelled',
  'suppressed',
] as const;

export const comparisonCategories = [
  'consistent',
  'expanded',
  'qualified',
  'corrected',
  'contradicted',
  'unresolved',
] as const;

type ComparisonCategory = (typeof comparisonCategories)[number];
type WorkerStatus = (typeof progressiveWorkers)[number];

export type ProgressiveResponse = {
  parentTurnId: string;
  sequence: number;
  segment: 'progress' | 'quick_answer' | 'detailed_answer' | 'reconciliation' | 'notice';
  status: (typeof progressiveStatuses)[number];
  role: 'coordinator' | 'quick' | 'deep' | 'reviewer';
  quick: WorkerStatus;
  deep: WorkerStatus;
  effortUnsupported?: boolean;
  sectionStart?: boolean;
  error?: string;
  reconciliation?: {
    category: ComparisonCategory;
    differences: {
      category: ComparisonCategory;
      original: string;
      revised: string;
      difference: string;
      evidence: string;
    }[];
  };
};

export type MessageMetadata = {
  progressive?: ProgressiveResponse;
  agentVisible: boolean;
  inference?: InferenceMetadata | null;
  importedUntrusted?: boolean;
  incomplete?: boolean;
  steer?: boolean;
  userVisible: boolean;
};

export type MessageContent =
  | (TextContent & { type: 'text' })
  | (ImageContent & { type: 'image' })
  | (ToolRequest & { type: 'toolRequest' })
  | (ToolResponse & { type: 'toolResponse' })
  | (ToolConfirmationRequest & { type: 'toolConfirmationRequest' })
  | (ActionRequired & { type: 'actionRequired' })
  | (FrontendToolRequest & { type: 'frontendToolRequest' })
  | (ThinkingContent & { type: 'thinking' })
  | (RedactedThinkingContent & { type: 'redactedThinking' })
  | (SystemNotificationContent & { type: 'systemNotification' });

export type Message = {
  content: MessageContent[];
  created: number;
  id?: string | null;
  metadata: MessageMetadata;
  role: Role;
};

export type Conversation = Message[];

export type MessageEvent =
  | {
      message: Message;
      token_state: TokenState;
      type: 'Message';
    }
  | {
      error: string;
      type: 'Error';
    }
  | {
      reason: string;
      token_state: TokenState;
      type: 'Finish';
    }
  | {
      message: JsonObject;
      request_id: string;
      type: 'Notification';
    }
  | {
      conversation: Conversation;
      type: 'UpdateConversation';
    }
  | {
      request_ids: string[];
      type: 'ActiveRequests';
    }
  | {
      type: 'Ping';
    };

export type ToolRequestMessageContent = ToolRequest & { type: 'toolRequest' };
export type ToolResponseMessageContent = ToolResponse & { type: 'toolResponse' };
export type ToolConfirmationRequestContent = ToolConfirmationRequest & {
  type: 'toolConfirmationRequest';
};
export type NotificationEvent = Extract<MessageEvent, { type: 'Notification' }>;

export interface ImageData {
  data: string; // base64 encoded image data
  mimeType: string;
}

export interface UserInput {
  msg: string;
  images: ImageData[];
  assistantContext?: string;
}

export function createUserMessage(
  text: string,
  images?: ImageData[],
  assistantContext?: string
): Message {
  const content: Message['content'] = [];

  if (assistantContext?.trim()) {
    content.push({
      type: 'text',
      text: assistantContext,
      annotations: {
        audience: ['assistant'],
      },
    });
  }

  if (text.trim()) {
    content.push({ type: 'text', text });
  }

  if (images && images.length > 0) {
    images.forEach((img) => {
      content.push({
        type: 'image',
        data: img.data,
        mimeType: img.mimeType,
      });
    });
  }

  return {
    id: `client_${uuidv7()}`,
    role: 'user',
    created: Math.floor(Date.now() / 1000),
    content,
    metadata: { userVisible: true, agentVisible: true },
  };
}

export function getTextAndImageContent(message: Message): {
  textContent: string;
  imagePaths: string[];
} {
  let textContent = '';
  const imagePaths: string[] = [];

  for (const content of message.content) {
    if (content.type === 'text') {
      const audience =
        content.annotations && 'audience' in content.annotations
          ? content.annotations.audience
          : undefined;
      if (Array.isArray(audience) && !audience.includes('user')) {
        continue;
      }
      textContent += content.text;
    } else if (content.type === 'image') {
      imagePaths.push(`data:${content.mimeType};base64,${content.data}`);
    }
  }

  // Strip assistant-only markup that shouldn't appear in rendered text
  if (message.role === 'assistant') {
    textContent = stripToolCallMarkers(textContent);
  }

  return { textContent, imagePaths };
}

function stripToolCallMarkers(text: string): string {
  // Remove all tool call XML markers and their content
  return text
    .replace(/<\|tool_calls_section_begin\|>[\s\S]*?<\|tool_calls_section_end\|>/g, '')
    .replace(/<\|tool_call_begin\|>[\s\S]*?<\|tool_call_end\|>/g, '')
    .replace(/<\|tool_call_argument_begin\|>[\s\S]*?<\|tool_call_argument_end\|>/g, '')
    .trim();
}

export function getThinkingContent(message: Message): string | null {
  const parts: string[] = [];

  // Structured thinking content blocks
  for (const content of message.content) {
    if (content.type === 'thinking' && 'thinking' in content && content.thinking) {
      parts.push(content.thinking);
    }
  }

  return parts.length > 0 ? parts.join('\n\n') : null;
}

export function getToolRequests(message: Message): (ToolRequest & { type: 'toolRequest' })[] {
  return message.content.filter(
    (content): content is ToolRequest & { type: 'toolRequest' } => content.type === 'toolRequest'
  );
}

export function getToolResponses(message: Message): (ToolResponse & { type: 'toolResponse' })[] {
  return message.content.filter(
    (content): content is ToolResponse & { type: 'toolResponse' } => content.type === 'toolResponse'
  );
}

export function getToolConfirmationContent(
  message: Message
): (ActionRequired & { type: 'actionRequired' }) | undefined {
  return message.content.find(
    (content): content is ActionRequired & { type: 'actionRequired' } =>
      content.type === 'actionRequired' && content.data.actionType === 'toolConfirmation'
  );
}

function getToolConfirmationRequestContent(
  message: Message
): ToolConfirmationRequestContent | undefined {
  return message.content.find(
    (content): content is ToolConfirmationRequestContent =>
      content.type === 'toolConfirmationRequest'
  );
}

export interface ToolConfirmationData {
  id: string;
  toolName: string;
  arguments: Record<string, unknown>;
  prompt?: string | null;
  domain?: string | null;
  folder?: string | null;
}

export function getAnyToolConfirmationData(message: Message): ToolConfirmationData | undefined {
  const confirmationRequest = getToolConfirmationRequestContent(message);
  if (confirmationRequest) {
    return {
      id: confirmationRequest.id,
      toolName: confirmationRequest.toolName,
      arguments: confirmationRequest.arguments,
      prompt: confirmationRequest.prompt,
    };
  }

  const actionRequired = getToolConfirmationContent(message);
  if (actionRequired && actionRequired.data.actionType === 'toolConfirmation') {
    return {
      id: actionRequired.data.id,
      toolName: actionRequired.data.toolName,
      arguments: actionRequired.data.arguments,
      prompt: actionRequired.data.prompt,
      domain: actionRequired.data.domain,
      folder: actionRequired.data.folder,
    };
  }

  return undefined;
}

export function getPendingToolConfirmationIds(messages: Message[]): Set<string> {
  const pendingIds = new Set<string>();
  const respondedIds = new Set<string>();

  for (const message of messages) {
    const responses = getToolResponses(message);
    for (const response of responses) {
      respondedIds.add(response.id);
    }
  }

  for (const message of messages) {
    const confirmationData = getAnyToolConfirmationData(message);
    if (confirmationData && !respondedIds.has(confirmationData.id)) {
      pendingIds.add(confirmationData.id);
    }
  }

  return pendingIds;
}

export function getElicitationContent(
  message: Message
): (ActionRequired & { type: 'actionRequired' }) | undefined {
  return message.content.find(
    (content): content is ActionRequired & { type: 'actionRequired' } =>
      content.type === 'actionRequired' && content.data.actionType === 'elicitation'
  );
}

export function getThinkingMessage(message: Message | undefined): string | undefined {
  if (!message || message.role !== 'assistant') {
    return undefined;
  }

  for (const content of message.content) {
    if (content.type === 'systemNotification' && content.notificationType === 'thinkingMessage') {
      return content.msg;
    }
  }

  return undefined;
}
