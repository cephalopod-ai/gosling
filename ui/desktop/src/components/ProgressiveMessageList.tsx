import { Fragment, useCallback, useEffect, useMemo, useState } from 'react';
import { defineMessages, useIntl } from '../i18n';
import GoslingMessage from './GoslingMessage';
import UserMessage from './UserMessage';
import {
  SystemNotificationInline,
  getInlineSystemNotification,
} from './context_management/SystemNotificationInline';
import {
  CreditsExhaustedNotification,
  getCreditsExhaustedNotification,
} from './context_management/CreditsExhaustedNotification';
import { TurnClosureNotice } from './context_management/TurnClosureNotice';
import { getToolResultError } from './ToolCallWithResponse';
import { getTurnClosureNotice, isToolNotRunError } from '../utils/turnClosure';
import {
  getAnyToolConfirmationData,
  getElicitationContent,
  getPendingToolConfirmationIds,
  getTextAndImageContent,
  getToolRequests,
  getToolResponses,
  type Message,
  type NotificationEvent,
  type SystemNotificationContent,
  type ToolConfirmationData,
  type ToolResponseMessageContent,
} from '../types/message';
import { isTranscriptMessage, messageWindow } from './conversation/messageWindow';
import { ChatType } from '../types/chat';
import {
  identifyCollapsibleToolActivityGroups,
  identifyConsecutiveToolCalls,
} from '../utils/toolCallChaining';
import { getModelDisplayName } from './settings/models/predefinedModelsUtils';
import ToolActivityGroup from './ToolActivityGroup';

const i18n = defineMessages({
  modelChanged: {
    id: 'progressiveMessageList.modelChanged',
    defaultMessage: 'Model changed: {previousModel} → {currentModel}',
  },
});

interface ProgressiveMessageListProps {
  messages: Message[];
  chat: Pick<ChatType, 'sessionId'>;
  toolCallNotifications?: Map<string, NotificationEvent[]>; // Make optional
  append?: (value: string) => void; // Make optional
  isUserMessage: (message: Message) => boolean;
  page?: Pick<ReturnType<typeof messageWindow>, 'start' | 'end'>;
  // Custom render function for messages
  renderMessage?: (message: Message, index: number) => React.ReactNode | null;
  isStreamingMessage?: boolean; // Whether messages are currently being streamed
  onMessageUpdate?: (messageId: string, newContent: string, editType?: 'fork' | 'edit') => void;
  onRenderingComplete?: () => void; // Callback when all messages are rendered
  submitElicitationResponse?: (
    elicitationId: string,
    userData: Record<string, unknown>
  ) => Promise<boolean>;
  workingDirectory?: string;
  workspaceId?: string;
  threadTurnAttribute?: string;
  forceRenderAll?: boolean;
  /** Ids of local steer echoes the agent hasn't applied yet — see `AcpChatSessionSnapshot.pendingSteerMessageIds`. */
  pendingSteerMessageIds?: ReadonlySet<string>;
}

interface MessageRenderIndex {
  collapsibleToolCallGroupIndexes: Set<number>;
  collapsibleToolCallGroupsByStart: Map<number, number[]>;
  confirmationByToolRequestId: Map<string, ToolConfirmationData>;
  hiddenTimestampIndexes: Set<number>;
  pendingConfirmationIds: Set<string>;
  previousResolvedModelByIndex: Array<string | null>;
  hasModelSwitchSincePreviousResolvedModelByIndex: boolean[];
  toolRequestIds: Set<string>;
  toolResponseByRequestId: Map<string, ToolResponseMessageContent>;
  toolCallChainIndexes: Set<number>;
}

function isModelSwitchNotification(message: Message): boolean {
  return message.content.some((content) => {
    if (content.type !== 'systemNotification' || content.notificationType !== 'inlineMessage') {
      return false;
    }
    return (
      (typeof content.data === 'object' &&
        content.data !== null &&
        'kind' in content.data &&
        content.data.kind === 'modelSwitch') ||
      content.msg.startsWith('Model changed:')
    );
  });
}

export default function ProgressiveMessageList({
  messages,
  chat,
  toolCallNotifications = new Map(),
  append = () => {},
  isUserMessage,
  page,
  renderMessage, // Custom render function
  isStreamingMessage = false, // Whether messages are currently being streamed
  onMessageUpdate,
  onRenderingComplete,
  submitElicitationResponse,
  workingDirectory,
  workspaceId,
  threadTurnAttribute,
  forceRenderAll = false,
  pendingSteerMessageIds,
}: ProgressiveMessageListProps) {
  const intl = useIntl();
  const [editingIds, setEditingIds] = useState<Set<string>>(new Set());
  const onEditingChange = useCallback((id: string, editing: boolean) => {
    setEditingIds((current) => {
      const next = new Set(current);
      if (editing) next.add(id);
      else next.delete(id);
      return next;
    });
  }, []);
  const { start, end } = forceRenderAll
    ? { start: 0, end: messages.length }
    : (page ?? messageWindow(messages, null));
  const getResolvedModel = useCallback((message: Message): string | null => {
    if (message.role !== 'assistant' || !message.metadata.userVisible) return null;
    return message.metadata.inference?.resolvedModel ?? null;
  }, []);

  const renderModelChangeDisclosure = useCallback(
    (previousModel: string, currentModel: string) => (
      <SystemNotificationInline
        notification={{
          msg: intl.formatMessage(i18n.modelChanged, {
            previousModel: getModelDisplayName(previousModel),
            currentModel: getModelDisplayName(currentModel),
          }),
          notificationType: 'inlineMessage',
        }}
      />
    ),
    [intl]
  );

  const getSystemNotification = (message: Message): SystemNotificationContent | undefined => {
    return getCreditsExhaustedNotification(message) ?? getInlineSystemNotification(message);
  };

  const renderSystemNotification = (notification: SystemNotificationContent) => {
    switch (notification.notificationType) {
      case 'creditsExhausted':
        return <CreditsExhaustedNotification notification={notification} />;
      case 'inlineMessage':
        return <SystemNotificationInline notification={notification} />;
      default:
        return null;
    }
  };

  useEffect(() => {
    if (!forceRenderAll && end === messages.length) onRenderingComplete?.();
  }, [end, forceRenderAll, messages.length, onRenderingComplete]);

  const lastUserPromptIndex = useMemo(() => {
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      const message = messages[index];
      if (isUserMessage(message) && isTranscriptMessage(message)) {
        return index;
      }
    }
    return -1;
  }, [messages, isUserMessage]);

  // A steer appends its local echo (a user message) to the end of the array
  // while the assistant message it interrupted is still receiving updates in
  // its own slot — so "last array index" no longer identifies the message
  // that is actually streaming. Track the last assistant message instead.
  const lastAssistantMessageIndex = useMemo(() => {
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      if (messages[index].role === 'assistant') {
        return index;
      }
    }
    return -1;
  }, [messages]);

  const messageRenderIndex = useMemo<MessageRenderIndex>(() => {
    const toolResponseByRequestId = new Map<string, ToolResponseMessageContent>();
    const confirmationByToolRequestId = new Map<string, ToolConfirmationData>();
    const toolRequestIds = new Set<string>();
    const previousResolvedModelByIndex = new Array<string | null>(messages.length).fill(null);
    const hasModelSwitchSincePreviousResolvedModelByIndex = new Array<boolean>(
      messages.length
    ).fill(false);
    let previousResolvedModel: string | null = null;
    let hasModelSwitchSincePreviousResolvedModel = false;

    for (const [index, message] of messages.entries()) {
      previousResolvedModelByIndex[index] = previousResolvedModel;
      hasModelSwitchSincePreviousResolvedModelByIndex[index] =
        hasModelSwitchSincePreviousResolvedModel;

      const resolvedModel = getResolvedModel(message);
      const isModelSwitch = isModelSwitchNotification(message);
      if (resolvedModel) {
        previousResolvedModel = resolvedModel;
      }
      if (isModelSwitch) {
        hasModelSwitchSincePreviousResolvedModel = true;
      } else if (resolvedModel) {
        hasModelSwitchSincePreviousResolvedModel = false;
      }

      for (const request of getToolRequests(message)) {
        toolRequestIds.add(request.id);
      }

      for (const response of getToolResponses(message)) {
        if (!toolResponseByRequestId.has(response.id)) {
          toolResponseByRequestId.set(response.id, response);
        }
      }

      const confirmationData = getAnyToolConfirmationData(message);
      if (confirmationData && !confirmationByToolRequestId.has(confirmationData.id)) {
        confirmationByToolRequestId.set(confirmationData.id, confirmationData);
      }
    }

    // Group within the page, but associate approvals and tool results across page boundaries.
    const pageMessages = messages.slice(start, end);
    const toolCallChains = identifyConsecutiveToolCalls(pageMessages);
    const toolCallChainIndexes = new Set<number>();
    const hiddenTimestampIndexes = new Set<number>();
    const collapsibleToolCallGroups = identifyCollapsibleToolActivityGroups(pageMessages);
    const collapsibleToolCallGroupIndexes = new Set<number>();
    const collapsibleToolCallGroupsByStart = new Map<number, number[]>();

    for (const chain of toolCallChains) {
      for (const index of chain) {
        toolCallChainIndexes.add(index + start);
      }

      for (const index of chain.slice(0, -1)) {
        hiddenTimestampIndexes.add(index + start);
      }
    }

    for (const group of collapsibleToolCallGroups) {
      const indexes = group.map((index) => index + start);
      collapsibleToolCallGroupsByStart.set(indexes[0], indexes);
      for (const index of indexes) {
        collapsibleToolCallGroupIndexes.add(index);
      }
    }

    return {
      collapsibleToolCallGroupIndexes,
      collapsibleToolCallGroupsByStart,
      confirmationByToolRequestId,
      hiddenTimestampIndexes,
      hasModelSwitchSincePreviousResolvedModelByIndex,
      pendingConfirmationIds: getPendingToolConfirmationIds(messages),
      previousResolvedModelByIndex,
      toolRequestIds,
      toolResponseByRequestId,
      toolCallChainIndexes,
    };
  }, [getResolvedModel, messages, start, end]);

  const renderedIndexes = useMemo(() => {
    const indexes: number[] = [];
    for (const [index, message] of messages.entries()) {
      if (!isTranscriptMessage(message)) continue;
      if (index < start || index >= end) {
        // An open editor or unanswered prompt must survive moving to a different page.
        const pending = messageRenderIndex.pendingConfirmationIds;
        const confirmation = getAnyToolConfirmationData(message);
        const elicitation = getElicitationContent(message)?.data;
        if (
          !editingIds.has(message.id ?? '') &&
          !(confirmation && pending.has(confirmation.id)) &&
          !getToolRequests(message).some((request) => pending.has(request.id)) &&
          !(
            elicitation?.actionType === 'elicitation' &&
            !elicitation.isSubmitted &&
            !elicitation.isCancelled
          )
        )
          continue;
      }
      indexes.push(index);
    }
    return indexes;
  }, [editingIds, end, messageRenderIndex.pendingConfirmationIds, messages, start]);

  const renderMessages = useCallback(() => {
    const renderModelDisclosure = (message: Message, index: number) => {
      const currentResolvedModel = getResolvedModel(message);
      const previousResolvedModel = currentResolvedModel
        ? messageRenderIndex.previousResolvedModelByIndex[index]
        : null;
      const showModelChangeDisclosure = Boolean(
        currentResolvedModel &&
        previousResolvedModel &&
        currentResolvedModel !== previousResolvedModel &&
        !messageRenderIndex.hasModelSwitchSincePreviousResolvedModelByIndex[index]
      );

      return showModelChangeDisclosure && currentResolvedModel && previousResolvedModel
        ? renderModelChangeDisclosure(previousResolvedModel, currentResolvedModel)
        : null;
    };

    const renderDefaultMessage = (
      message: Message,
      index: number,
      showDisclosure = true,
      suppressTopMargin = false
    ) => {
      const notification = getSystemNotification(message);
      const turnClosureNotice = getTurnClosureNotice(message);
      if (notification || turnClosureNotice) {
        return (
          <div
            key={`notification-${message.id ?? `msg-${index}-${message.created}`}`}
            className={`relative ${index === 0 ? 'mt-0' : 'mt-4'} assistant`}
            data-testid="message-container"
          >
            {notification
              ? renderSystemNotification(notification)
              : turnClosureNotice && <TurnClosureNotice text={turnClosureNotice} />}
          </div>
        );
      }

      const isUser = isUserMessage(message);
      const messageIsInChain = messageRenderIndex.toolCallChainIndexes.has(index);
      const messageKey = message.id ?? `msg-${index}-${message.created}`;

      return (
        <Fragment key={messageKey}>
          {showDisclosure && renderModelDisclosure(message, index)}
          <div
            className={`relative ${index === 0 || suppressTopMargin ? 'mt-0' : 'mt-4'} ${isUser ? 'user' : 'assistant'} ${messageIsInChain ? 'in-chain' : ''}`}
            data-testid="message-container"
            {...(isUser && threadTurnAttribute ? { [threadTurnAttribute]: String(index) } : {})}
          >
            {isUser ? (
              <UserMessage
                message={message}
                canRetry={!isStreamingMessage && index === lastUserPromptIndex}
                isQueuedSteer={Boolean(message.id && pendingSteerMessageIds?.has(message.id))}
                onMessageUpdate={onMessageUpdate}
                onEditingChange={onEditingChange}
              />
            ) : (
              <GoslingMessage
                sessionId={chat.sessionId}
                message={message}
                hideTimestamp={messageRenderIndex.hiddenTimestampIndexes.has(index)}
                toolResponsesById={messageRenderIndex.toolResponseByRequestId}
                confirmationByToolRequestId={messageRenderIndex.confirmationByToolRequestId}
                pendingConfirmationIds={messageRenderIndex.pendingConfirmationIds}
                toolRequestIds={messageRenderIndex.toolRequestIds}
                append={append}
                toolCallNotifications={toolCallNotifications}
                isStreaming={
                  isStreamingMessage &&
                  !isUser &&
                  index === lastAssistantMessageIndex &&
                  message.role === 'assistant'
                }
                submitElicitationResponse={submitElicitationResponse}
                workingDirectory={workingDirectory}
                workspaceId={workspaceId}
              />
            )}
          </div>
        </Fragment>
      );
    };

    return renderedIndexes
      .map((index) => {
        const message = messages[index];
        if (renderMessage) {
          return renderMessage(message, index);
        }

        // Default rendering logic (for BaseChat)
        if (!chat) {
          console.warn(
            'ProgressiveMessageList: chat prop is required when not using custom renderMessage'
          );
          return null;
        }

        const activityGroup = messageRenderIndex.collapsibleToolCallGroupsByStart.get(index);
        if (activityGroup) {
          const toolCount = activityGroup.reduce(
            (count, messageIndex) => count + getToolRequests(messages[messageIndex]).length,
            0
          );
          const hasPendingApproval = activityGroup.some((messageIndex) =>
            getToolRequests(messages[messageIndex]).some((request) =>
              messageRenderIndex.pendingConfirmationIds.has(request.id)
            )
          );
          const lastActivityIndex = activityGroup[activityGroup.length - 1];
          const isStreamingActivity =
            isStreamingMessage &&
            // A steer's local echo (a user message) can land right after this
            // group while the tools it's waiting on are still running — that
            // doesn't mean the assistant has moved past this activity, so it's
            // excluded rather than treated as evidence the group has closed.
            messages
              .slice(lastActivityIndex + 1)
              .filter((candidate) => !isUserMessage(candidate))
              .every((candidate) => {
                const { imagePaths, textContent } = getTextAndImageContent(candidate);
                return (
                  candidate.metadata.userVisible &&
                  getToolResponses(candidate).length > 0 &&
                  getToolRequests(candidate).length === 0 &&
                  !textContent.trim() &&
                  imagePaths.length === 0
                );
              });
          const activityRequests = activityGroup.flatMap((messageIndex) =>
            getToolRequests(messages[messageIndex])
          );
          const activityErrors = activityRequests.flatMap((request) => {
            const response = messageRenderIndex.toolResponseByRequestId.get(request.id);
            const error = getToolResultError(response?.toolResult);
            return error === undefined ? [] : [error];
          });
          const hasError = activityErrors.some((error) => !isToolNotRunError(error));
          const hasNotRun = activityErrors.length > 0 && !hasError;
          const hasMissingResponse = activityRequests.some(
            (request) => !messageRenderIndex.toolResponseByRequestId.has(request.id)
          );
          const activityStatus = hasError
            ? 'error'
            : hasNotRun
              ? 'not_run'
              : isStreamingActivity && hasMissingResponse
                ? 'loading'
                : hasMissingResponse
                  ? 'pending'
                  : 'success';

          return (
            <Fragment key={`activity-${message.id ?? index}`}>
              {activityGroup.map((messageIndex) => (
                <Fragment key={`disclosure-${messages[messageIndex].id ?? messageIndex}`}>
                  {renderModelDisclosure(messages[messageIndex], messageIndex)}
                </Fragment>
              ))}
              <ToolActivityGroup
                count={toolCount}
                hasPendingApproval={hasPendingApproval}
                status={activityStatus}
                className={index === 0 ? undefined : 'mt-4'}
              >
                {activityGroup.map((messageIndex, activityIndex) =>
                  renderDefaultMessage(
                    messages[messageIndex],
                    messageIndex,
                    false,
                    activityIndex === 0
                  )
                )}
              </ToolActivityGroup>
            </Fragment>
          );
        }

        if (messageRenderIndex.collapsibleToolCallGroupIndexes.has(index)) {
          return null;
        }

        return renderDefaultMessage(message, index);
      })
      .filter(Boolean);
  }, [
    messages,
    renderedIndexes,
    onEditingChange,
    renderMessage,
    isUserMessage,
    chat,
    append,
    toolCallNotifications,
    isStreamingMessage,
    onMessageUpdate,
    lastUserPromptIndex,
    lastAssistantMessageIndex,
    pendingSteerMessageIds,
    messageRenderIndex,
    submitElicitationResponse,
    workingDirectory,
    workspaceId,
    threadTurnAttribute,
    getResolvedModel,
    renderModelChangeDisclosure,
  ]);

  return <>{renderMessages()}</>;
}
