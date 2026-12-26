import { useCallback, useEffect, useMemo, useRef } from 'react';
import type { StopReason } from '@agentclientprotocol/sdk';
import { defineMessages, useIntl } from '../i18n';
import { AppEvents } from '../constants/events';
import { ChatState } from '../types/chatState';

import type { TokenState } from '../types/chat';
import type { Session } from '../types/session';

import { createUserMessage, type Message, type UserInput } from '../types/message';
import { errorMessage } from '../utils/conversionUtils';
import type { UseChatSessionParams, UseChatSessionResult } from './useChatSessionTypes';
import { resolveAcpElicitationRequest } from '../acp/elicitationRequests';
import { acpChatSessionController } from '../acp/chatSessionController';
import {
  acpChatSessionActions,
  acpChatSessionStore,
  useAcpChatSessionSnapshot,
} from '../acp/chatSessionStore';
import { acpSteerSession } from '../acp/prompt';
import { acpListSessionMessages } from '../acp/sessions';
import { resolveSessionLibraryInputs } from '../acp/sessionLibraryInputs';
import { clearSelectedSessionInputs, getSelectedSessionInputs } from '../acp/sessionInputSelection';
import {
  groupNotificationsByRequest,
  type NotificationsByRequest,
} from '../utils/groupNotifications';
import { canSafelyAutoResume } from '../utils/crashRecovery';
import { defaultSettings } from '../utils/settings';

const initialTokenState: TokenState = {
  inputTokens: 0,
  outputTokens: 0,
  totalTokens: 0,
  accumulatedInputTokens: 0,
  accumulatedOutputTokens: 0,
  accumulatedTotalTokens: 0,
};

const RECOVERY_CONTINUATION_MESSAGE =
  'Continue the interrupted task from the saved session state. Review the existing tool results first. Do not repeat an operation whose outcome is uncertain; verify external state or ask me before proceeding.';

function isClearCommand(message: string): boolean {
  return message.trim() === '/clear';
}

function isSlashCommand(message: string): boolean {
  return message.trim().startsWith('/');
}

const i18n = defineMessages({
  notificationTitle: {
    id: 'chat.notification.responseComplete.title',
    defaultMessage: 'Gosling finished responding.',
  },
  notificationBody: {
    id: 'chat.notification.taskComplete.body',
    defaultMessage: 'Click here to bring Gosling back into focus.',
  },
  planReadyTitle: {
    id: 'chat.notification.planReady.title',
    defaultMessage: 'Plan ready for review.',
  },
  planReadyBody: {
    id: 'chat.notification.planReady.body',
    defaultMessage: 'Open Gosling to review the exact plan revision.',
  },
});

export function useChatSession({
  sessionId,
  onStreamFinish,
  onSessionLoaded,
  crashRecovery = false,
}: UseChatSessionParams): UseChatSessionResult {
  const intl = useIntl();
  const acpSnapshot = useAcpChatSessionSnapshot(sessionId);
  const messages = acpSnapshot?.messages ?? [];
  const historyHasMore = acpSnapshot?.historyHasMore ?? false;
  const historyLoading = acpSnapshot?.historyLoading ?? false;
  const session = acpSnapshot?.session;
  const chatState = acpSnapshot?.chatState ?? ChatState.LoadingConversation;
  const sessionLoadError = acpSnapshot?.sessionLoadError;
  const promptError = acpSnapshot?.promptError;
  const interruptedPrompt = acpSnapshot?.interruptedPrompt ?? false;
  const tokenState = acpSnapshot?.tokenState ?? initialTokenState;
  const queueProcessingBlocked = acpSnapshot?.pendingCancelPromptAttemptId != null;

  const snapshotRef = useRef(acpSnapshot);
  const lastPlanReviewNotificationRef = useRef<string | null>(null);
  snapshotRef.current = acpSnapshot;

  const getCurrentSnapshot = useCallback(
    () => snapshotRef.current ?? acpChatSessionStore.getSnapshot(sessionId),
    [sessionId]
  );

  useEffect(() => {
    const handleSessionRenamed = (event: Event) => {
      const {
        sessionId: renamedSessionId,
        newName,
        userInitiated,
      } = (event as CustomEvent<{ sessionId: string; newName: string; userInitiated?: boolean }>)
        .detail;

      if (renamedSessionId !== sessionId) {
        return;
      }

      const currentSession = getCurrentSnapshot()?.session;
      if (!currentSession || (currentSession.name === newName && !userInitiated)) {
        return;
      }

      const updatedSession = {
        ...currentSession,
        name: newName,
        ...(userInitiated && { user_set_name: true }),
      };
      acpChatSessionActions.setSessionMetadata(sessionId, updatedSession);
    };

    window.addEventListener(AppEvents.SESSION_RENAMED, handleSessionRenamed);
    return () => window.removeEventListener(AppEvents.SESSION_RENAMED, handleSessionRenamed);
  }, [getCurrentSnapshot, sessionId]);

  const onFinish = useCallback(
    async (error?: string, stopReason?: StopReason): Promise<void> => {
      const planStatus = getCurrentSnapshot()?.plan.snapshot?.plan.status;
      if (
        !error &&
        stopReason === 'end_turn' &&
        planStatus !== 'drafting' &&
        planStatus !== 'awaiting_review'
      ) {
        try {
          const [notificationsEnabled, anyWindowFocused] = await Promise.all([
            window.electron.getSetting('enableNotifications'),
            window.electron.isAnyWindowFocused(),
          ]);
          if (notificationsEnabled === true && !anyWindowFocused) {
            window.electron.showNotification({
              title: intl.formatMessage(i18n.notificationTitle),
              body: intl.formatMessage(i18n.notificationBody),
            });
          }
        } catch (notifyError) {
          console.warn('Failed to show task completion notification:', notifyError);
        }
      }

      onStreamFinish();
    },
    [getCurrentSnapshot, intl, onStreamFinish]
  );

  useEffect(() => {
    const planSnapshot = acpSnapshot?.plan.snapshot;
    const revision = planSnapshot?.activeRevision;
    if (planSnapshot?.plan.status !== 'awaiting_review' || !revision) return;
    const identity = `${sessionId}:${planSnapshot.plan.generation}:${revision.id}:${revision.contentSha256}`;
    if (lastPlanReviewNotificationRef.current === identity) return;
    lastPlanReviewNotificationRef.current = identity;
    void Promise.all([
      window.electron.getSetting('enableNotifications'),
      window.electron.isAnyWindowFocused(),
    ])
      .then(([enabled, focused]) => {
        if (enabled === true && !focused) {
          window.electron.showNotification({
            title: intl.formatMessage(i18n.planReadyTitle),
            body: intl.formatMessage(i18n.planReadyBody),
          });
        }
      })
      .catch((error) => console.warn('Failed to show plan review notification:', error));
  }, [acpSnapshot?.plan.snapshot, intl, sessionId]);

  const submitToAcpSession = useCallback(
    async (targetSessionId: string, userMessage: Message, includeSelectedSessionInputs = true) => {
      await acpChatSessionController.submitMessage(targetSessionId, userMessage, {
        getCurrentSnapshot: () =>
          targetSessionId === sessionId
            ? getCurrentSnapshot()
            : acpChatSessionStore.getSnapshot(targetSessionId),
        onFinish,
        includeSelectedSessionInputs,
      });
    },
    [getCurrentSnapshot, onFinish, sessionId]
  );

  // Load session on mount or sessionId change
  useEffect(() => {
    if (!sessionId) return;

    void acpChatSessionController.loadSession(sessionId, { onSessionLoaded, crashRecovery });
  }, [crashRecovery, sessionId, onSessionLoaded]);

  const submitUserInput = useCallback(
    async (input: UserInput, includeSelectedSessionInputs: boolean) => {
      const { msg: userMessage, images } = input;
      const sessionReady = await acpChatSessionController.loadSession(sessionId);
      if (!sessionReady) {
        return;
      }

      const currentSnapshot = getCurrentSnapshot();

      if (
        !currentSnapshot?.session ||
        currentSnapshot.chatState === ChatState.LoadingConversation ||
        currentSnapshot.chatState === ChatState.Streaming ||
        currentSnapshot.chatState === ChatState.Thinking ||
        currentSnapshot.chatState === ChatState.Compacting ||
        currentSnapshot.pendingCancelPromptAttemptId !== null
      ) {
        return;
      }

      const currentMessages = currentSnapshot.messages;
      const hasExistingMessages = currentMessages.length > 0;
      const hasNewMessage = userMessage.trim().length > 0 || images.length > 0;
      const clearsConversation = hasNewMessage && isClearCommand(userMessage);

      if (!hasNewMessage && !hasExistingMessages) {
        return;
      }

      // Emit session-created event for first message in a new session
      if (!hasExistingMessages && hasNewMessage) {
        window.dispatchEvent(new CustomEvent(AppEvents.SESSION_CREATED));
      }

      const newMessage = hasNewMessage
        ? createUserMessage(userMessage, images, input.assistantContext)
        : currentMessages[currentMessages.length - 1];
      const messagesForStore = clearsConversation
        ? []
        : hasNewMessage
          ? [...currentMessages, newMessage]
          : [...currentMessages];

      if (clearsConversation || hasNewMessage) {
        acpChatSessionActions.setMessages(sessionId, messagesForStore);
      }

      await submitToAcpSession(sessionId, newMessage, includeSelectedSessionInputs);
    },
    [getCurrentSnapshot, sessionId, submitToAcpSession]
  );

  const handleSubmit = useCallback(
    (input: UserInput) => submitUserInput(input, true),
    [submitUserInput]
  );

  const submitPlanImplementationReference = useCallback(
    (reference: string) => submitUserInput({ msg: reference, images: [] }, false),
    [submitUserInput]
  );

  const retrySessionLoad = useCallback(
    () =>
      acpChatSessionController.loadSession(sessionId, {
        force: true,
        onSessionLoaded,
        crashRecovery,
      }),
    [crashRecovery, onSessionLoaded, sessionId]
  );

  const resumeInterruptedPrompt = useCallback(
    () => handleSubmit({ msg: RECOVERY_CONTINUATION_MESSAGE, images: [] }),
    [handleSubmit]
  );

  const crashRecoveryHandledRef = useRef<string | null>(null);
  useEffect(() => {
    if (
      !crashRecovery ||
      !session ||
      chatState !== ChatState.Idle ||
      crashRecoveryHandledRef.current === sessionId
    ) {
      return;
    }

    crashRecoveryHandledRef.current = sessionId;
    void (async () => {
      const policy = await window.electron.getSetting('crashRecoveryPolicy').catch((error) => {
        console.warn('Failed to load crash recovery policy; using Safe:', error);
        return defaultSettings.crashRecoveryPolicy;
      });
      const latestSnapshot = acpChatSessionStore.getSnapshot(sessionId);
      const shouldAutoResume =
        latestSnapshot?.interruptedPrompt === true &&
        (policy === 'always' ||
          (policy === 'safe' &&
            canSafelyAutoResume(latestSnapshot.resumeIntegrity, latestSnapshot.messages)));

      if (shouldAutoResume) {
        await resumeInterruptedPrompt();
        return;
      }

      await window.electron
        .setSessionRecoveryActive(sessionId, session.working_dir, false)
        .catch((error) => console.warn('Failed to clear session recovery state:', error));
    })();
  }, [chatState, crashRecovery, resumeInterruptedPrompt, session, sessionId]);

  const loadOlderMessagePage = useCallback(async (): Promise<boolean> => {
    const currentSnapshot = acpChatSessionStore.getSnapshot(sessionId);
    if (
      !currentSnapshot?.historyHasMore ||
      currentSnapshot.historyLoading ||
      !currentSnapshot.historyCursor
    ) {
      return false;
    }

    acpChatSessionActions.setHistoryPageState(sessionId, { loading: true });
    try {
      const page = await acpListSessionMessages(sessionId, currentSnapshot.historyCursor);
      acpChatSessionActions.prependMessages(
        sessionId,
        page.messages,
        page.nextBeforeCursor,
        page.totalCount
      );
      return (
        page.nextBeforeCursor !== null && page.nextBeforeCursor !== currentSnapshot.historyCursor
      );
    } catch (error) {
      console.warn('Failed to load older session messages:', error);
      acpChatSessionActions.setHistoryPageState(sessionId, { loading: false });
      const { toastError } = await import('../toasts');
      toastError({
        title: 'Failed to load older messages',
        msg: errorMessage(error),
      });
      return false;
    }
  }, [sessionId]);

  const loadOlderMessages = useCallback(async () => {
    await loadOlderMessagePage();
  }, [loadOlderMessagePage]);

  const loadAllOlderMessages = useCallback(async (): Promise<boolean> => {
    while (true) {
      const beforeLoad = acpChatSessionStore.getSnapshot(sessionId);
      if (!beforeLoad) {
        return false;
      }
      if (!beforeLoad.historyHasMore) {
        return true;
      }

      const loadedOlderPage = await loadOlderMessagePage();
      const afterLoad = acpChatSessionStore.getSnapshot(sessionId);
      if (!loadedOlderPage) {
        return afterLoad?.historyHasMore === false;
      }
    }
  }, [loadOlderMessagePage, sessionId]);

  const onSteerQueuedMessage = useCallback(
    async (input: UserInput): Promise<boolean> => {
      const { msg: userMessage, images } = input;
      const hasTextContent = userMessage.trim().length > 0;
      const hasNewMessage = hasTextContent || images.length > 0;
      if (!hasNewMessage) {
        return false;
      }

      // ACP confirms picked-up steers with user text chunks; image-only steers cannot confirm pickup.
      if (!hasTextContent) {
        return false;
      }

      if (isSlashCommand(userMessage)) {
        return false;
      }

      const activeRunId =
        acpChatSessionStore.getSnapshot(sessionId)?.activeRunId ??
        getCurrentSnapshot()?.activeRunId;
      if (!activeRunId) {
        return false;
      }

      const selectedInputIds = getSelectedSessionInputs(sessionId);
      try {
        const libraryInputs = await resolveSessionLibraryInputs(sessionId, selectedInputIds);
        if (acpChatSessionStore.getSnapshot(sessionId)?.activeRunId !== activeRunId) {
          return false;
        }
        const assistantContext = [input.assistantContext, libraryInputs.assistantContext]
          .filter(Boolean)
          .join('\n\n');
        const steeredMessage = createUserMessage(
          userMessage,
          [...images, ...libraryInputs.images],
          assistantContext
        );
        const response = await acpSteerSession(sessionId, steeredMessage, activeRunId);
        const localSteerMessage: Message = {
          ...steeredMessage,
          id: response.messageId,
          metadata: { ...steeredMessage.metadata, steer: true },
        };
        const latestSnapshot = acpChatSessionStore.getSnapshot(sessionId) ?? getCurrentSnapshot();
        if (latestSnapshot?.activeRunId !== activeRunId) {
          if (
            latestSnapshot?.messages.some((message) => message.id === response.messageId) &&
            !latestSnapshot.pendingLocalSteerMessageIds.has(response.messageId)
          ) {
            clearSelectedSessionInputs(sessionId, selectedInputIds);
            return true;
          }
          return false;
        }

        const currentMessages = latestSnapshot.messages;

        if (!currentMessages.some((message) => message.id === response.messageId)) {
          acpChatSessionActions.addPendingLocalSteerMessage(sessionId, localSteerMessage);
        }

        clearSelectedSessionInputs(sessionId, selectedInputIds);
        return true;
      } catch (error) {
        console.warn('Failed to steer ACP session:', error);
        return false;
      }
    },
    [getCurrentSnapshot, sessionId]
  );

  const submitElicitationResponse = useCallback(
    async (elicitationId: string, userData: Record<string, unknown>) => {
      const currentSnapshot = getCurrentSnapshot();

      if (
        !currentSnapshot?.session ||
        currentSnapshot.chatState === ChatState.LoadingConversation
      ) {
        return false;
      }

      if (!resolveAcpElicitationRequest(sessionId, elicitationId, userData)) {
        console.error('No pending ACP elicitation request found', { sessionId, elicitationId });
        return false;
      }

      return true;
    },
    [getCurrentSnapshot, sessionId]
  );

  const stopStreaming = useCallback(() => {
    acpChatSessionController.stop(sessionId);
  }, [sessionId]);

  const onMessageUpdate = useCallback(
    async (messageId: string, newContent: string, editType: 'fork' | 'edit' = 'fork') => {
      try {
        if (!(await acpChatSessionController.loadSession(sessionId))) {
          return;
        }
        await acpChatSessionController.updateMessage(sessionId, messageId, newContent, editType, {
          getCurrentSnapshot,
          onFinish,
        });
      } catch (error) {
        const errorMsg = errorMessage(error);
        console.error('Failed to edit message:', error);
        const { toastError } = await import('../toasts');
        toastError({
          title: 'Failed to edit message',
          msg: errorMsg,
        });
      }
    },
    [getCurrentSnapshot, onFinish, sessionId]
  );

  const updateSession = useCallback(
    (updater: (session: Session) => Session) => {
      const currentSession = getCurrentSnapshot()?.session;
      if (!currentSession) return;

      const nextSession = updater(currentSession);
      acpChatSessionActions.setSessionMetadata(sessionId, nextSession);
    },
    [getCurrentSnapshot, sessionId]
  );
  const notificationsMapRef = useRef<NotificationsByRequest>(new Map());
  const notificationsMap = useMemo(() => {
    notificationsMapRef.current = groupNotificationsByRequest(
      acpSnapshot?.notifications ?? [],
      notificationsMapRef.current
    );
    return notificationsMapRef.current;
  }, [acpSnapshot?.notifications]);

  return {
    sessionLoadError,
    promptError,
    interruptedPrompt,
    retrySessionLoad,
    resumeInterruptedPrompt,
    messages,
    historyHasMore,
    historyLoading,
    session,
    chatState,
    updateSession,
    handleSubmit,
    submitPlanImplementationReference,
    loadOlderMessages,
    loadAllOlderMessages,
    onSteerQueuedMessage,
    submitElicitationResponse,
    stopStreaming,
    tokenState,
    notifications: notificationsMap,
    pauseQueueOnStop: false,
    queueProcessingBlocked,
    onMessageUpdate,
  };
}
