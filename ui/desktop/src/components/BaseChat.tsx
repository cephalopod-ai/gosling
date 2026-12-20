import { AppEvents } from '../constants/events';
import { lastAssistantReplyId } from '../utils/sessionActivity';
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { defineMessages, useIntl } from '../i18n';
import { useLocation, useNavigate } from 'react-router-dom';
import { SearchView } from './conversation/SearchView';
import { messageWindow, type MessageAnchor } from './conversation/messageWindow';
import LoadingGosling from './LoadingGosling';
import ProgressiveMessageList from './ProgressiveMessageList';
import { MainPanelLayout } from './Layout/MainPanelLayout';
import ChatInput from './ChatInput';
import { ChatInputCard } from './ChatInputCard';
import { ScrollArea, ScrollAreaHandle } from './ui/scroll-area';
import { useFileDrop } from '../hooks/useFileDrop';
import { ChatState } from '../types/chatState';
import { ChatType } from '../types/chat';
import { useIsMobile } from '../hooks/use-mobile';
import { useNavigationContextSafe } from './Layout/NavigationContext';
import { cn } from '../utils';
import { getMotionAwareScrollBehavior } from '../utils/motion';
import { useChatSession } from '../hooks/useChatSession';
import { useRunStatus } from '../hooks/useRunStatus';
import { RunStatusControl } from './RunStatusControl';
import { acpSetSessionMode, acpUnarchiveSession, acpUpdateWorkingDir } from '../acp/sessions';
import { toast } from 'react-toastify';
import type { GoslingMode } from '../types/session';
import { useNavigation } from '../hooks/useNavigation';
import {
  getThinkingMessage,
  getTextAndImageContent,
  type Message,
  type UserInput,
} from '../types/message';
import { useAutoSubmit } from '../hooks/useAutoSubmit';
import { Gosling } from './icons';
import EnvironmentBadge from './GoslingSidebar/EnvironmentBadge';
import SessionActionsHeader from './SessionActionsHeader';
import { ChatHeaderBar } from './ChatHeaderBar';
import SessionInfoSummary from './SessionInfoSummary';
import WorkingDirectoriesMenu from './WorkingDirectoriesMenu';
import { CredentialProfileSelector } from './bottom_menu/CredentialProfileSelector';
import { useArtifactWorkbench } from '../contexts/ArtifactWorkbenchContext';
import {
  acpChatSessionActions,
  acpChatSessionStore,
  useAcpChatSessionSnapshot,
} from '../acp/chatSessionStore';
import { useArtifactRouter } from '../contexts/ArtifactRouterContext';
import ThreadNavigator, { THREAD_TURN_ATTRIBUTE } from './conversation/ThreadNavigator';
import type { SessionExperience } from '../types/sessionExperience';
import { SwitchModelModal } from './settings/models/subcomponents/SwitchModelModal';
import { PlanStatusControl } from './plans/PlanStatusControl';
import { PlanReviewDialog } from './plans/PlanReviewDialog';
import {
  acpAbandonSessionPlan,
  acpAddSessionPlanFeedback,
  acpApproveSessionPlan,
  acpExportSessionPlan,
  acpStartSessionPlan,
  approveAndImplementSessionPlan,
  invalidateAcpSessionPlan,
  refreshAcpSessionPlan,
} from '../acp/plans';
import { describeAcpError, parseAcpPlanError } from '../acp/errors';

const i18n = defineMessages({
  olderMessages: {
    id: 'baseChat.olderMessages',
    defaultMessage: 'Show older messages',
  },
  newerMessages: {
    id: 'baseChat.newerMessages',
    defaultMessage: 'Show newer messages',
  },
  olderHistory: {
    id: 'baseChat.olderHistory',
    defaultMessage: 'Older history available',
  },
  loadingHistory: {
    id: 'baseChat.loadingHistory',
    defaultMessage: 'Loading older history',
  },
  failedToLoadSession: {
    id: 'baseChat.failedToLoadSession',
    defaultMessage: 'Failed to Load Session',
  },
  goHome: {
    id: 'baseChat.goHome',
    defaultMessage: 'Go home',
  },
  retry: {
    id: 'baseChat.retry',
    defaultMessage: 'Retry',
  },
  connectionInterrupted: {
    id: 'baseChat.connectionInterrupted',
    defaultMessage: 'Connection interrupted',
  },
  connectionInterruptedBody: {
    id: 'baseChat.connectionInterruptedBody',
    defaultMessage:
      'The connection closed while the task was running. Work completed before the interruption was saved.',
  },
  reconnect: {
    id: 'baseChat.reconnect',
    defaultMessage: 'Reconnect',
  },
  awaitingReply: {
    id: 'baseChat.awaitingReply',
    defaultMessage: 'Waiting for your reply',
  },
  awaitingReplyBody: {
    id: 'baseChat.awaitingReplyBody',
    defaultMessage:
      'Deep Research asked a question above. Answer it and the research will continue and write the report.',
  },
  taskInterrupted: {
    id: 'baseChat.taskInterrupted',
    defaultMessage: 'Task interrupted',
  },
  taskInterruptedBody: {
    id: 'baseChat.taskInterruptedBody',
    defaultMessage: 'Review the saved messages before explicitly resuming the task.',
  },
  resumeTask: {
    id: 'baseChat.resumeTask',
    defaultMessage: 'Resume task',
  },
  taskFailed: {
    id: 'baseChat.taskFailed',
    defaultMessage: 'Task failed',
  },
  continueWithCheckpoint: {
    id: 'baseChat.continueWithCheckpoint',
    defaultMessage: 'Continue with another model using session checkpoint',
  },
  retryInputs: {
    id: 'baseChat.retryInputs',
    defaultMessage: 'Retry with current inputs',
  },
  sessionArchived: {
    id: 'baseChat.sessionArchived',
    defaultMessage: 'This chat is archived',
  },
  sessionArchivedBody: {
    id: 'baseChat.sessionArchivedBody',
    defaultMessage:
      'It was archived, possibly in another window, so your message was not sent. Restore the chat to send it.',
  },
  sessionBusy: {
    id: 'baseChat.sessionBusy',
    defaultMessage: 'This chat is busy in another window',
  },
  sessionBusyBody: {
    id: 'baseChat.sessionBusyBody',
    defaultMessage:
      'Another window is running a task in this chat, so your message was not sent. It was kept; send it again when that task finishes.',
  },
  restoreArchivedAndSend: {
    id: 'baseChat.restoreArchivedAndSend',
    defaultMessage: 'Restore and send',
  },
  restoreArchivedFailed: {
    id: 'baseChat.restoreArchivedFailed',
    defaultMessage: 'Could not restore this chat: {error}',
  },
  researchBadge: {
    id: 'baseChat.researchBadge',
    defaultMessage: 'Deep Research',
  },
});

interface BaseChatProps {
  setChat: (chat: ChatType) => void;
  onMessageSubmit?: (message: string) => void;
  renderHeader?: () => React.ReactNode;
  customChatInputProps?: Record<string, unknown>;
  customMainLayoutProps?: Record<string, unknown>;
  contentClassName?: string;
  disableSearch?: boolean;
  suppressEmptyState: boolean;
  sessionId: string;
  isActiveSession: boolean;
  initialMessage?: UserInput;
  noAutoSubmit?: boolean;
  crashRecovery?: boolean;
  sessionExperience?: SessionExperience;
}

export default function BaseChat({
  setChat,
  renderHeader,
  customChatInputProps = {},
  customMainLayoutProps = {},
  sessionId,
  initialMessage,
  noAutoSubmit,
  crashRecovery,
  isActiveSession,
  sessionExperience = 'chat',
}: BaseChatProps) {
  const intl = useIntl();
  const location = useLocation();
  const navigate = useNavigate();
  const scrollRef = useRef<ScrollAreaHandle>(null);
  const transcriptRef = useRef<HTMLDivElement>(null);
  const chatInputRef = useRef<HTMLTextAreaElement>(null);
  const disableAnimation = location.state?.disableAnimation || false;
  const isMobile = useIsMobile();
  const navContext = useNavigationContextSafe();
  const { isOpen: isArtifactWorkbenchOpen, setVisibleSession: setVisibleArtifactSession } =
    useArtifactWorkbench();
  const acpSessionSnapshot = useAcpChatSessionSnapshot(sessionId);
  const runStatus = useRunStatus(sessionId, acpSessionSnapshot);
  const { setVisibleSessionArtifacts, setVisibleSessionWorkspaceId } = useArtifactRouter();
  const setView = useNavigation();
  const isNavCollapsed = !navContext?.isNavExpanded;
  const contentClassName = cn(
    'pr-1 pb-10 pt-12',
    runStatus.visible && 'pt-20',
    (isMobile || isNavCollapsed) && (runStatus.visible ? 'pt-24' : 'pt-16')
  );
  const attachments = useFileDrop();
  const [isRecoveryModelPickerOpen, setIsRecoveryModelPickerOpen] = useState(false);
  const [isPlanReviewOpen, setIsPlanReviewOpen] = useState(false);
  const onStreamFinish = useCallback(() => {}, []);

  useEffect(() => setIsPlanReviewOpen(false), [sessionId]);

  const {
    session,
    messages,
    historyHasMore,
    historyLoading,
    chatState,
    updateSession,
    handleSubmit,
    submitPlanImplementationReference,
    loadOlderMessages,
    loadAllOlderMessages,
    onSteerQueuedMessage,
    submitElicitationResponse,
    stopStreaming,
    sessionLoadError,
    promptError,
    interruptedPrompt,
    retrySessionLoad,
    resumeInterruptedPrompt,
    tokenState,
    notifications: toolCallNotifications,
    pauseQueueOnStop,
    queueProcessingBlocked,
    onMessageUpdate,
  } = useChatSession({
    sessionId,
    onStreamFinish,
    crashRecovery,
  });

  const [pageAnchor, setPageAnchor] = useState<MessageAnchor>(null);
  const page = useMemo(() => messageWindow(messages, pageAnchor), [messages, pageAnchor]);
  const [hasSearchTerm, setHasSearchTerm] = useState(false);
  const searching = isActiveSession && hasSearchTerm;
  const handleSearch = useCallback((term: string) => setHasSearchTerm(Boolean(term)), []);
  useEffect(() => {
    setPageAnchor(null);
    setHasSearchTerm(false);
  }, [sessionId]);

  // The session's own folders are readable in the side pane without a picker trip.
  // Re-running on every change covers a directory added from the recent list, which
  // never passes through a native chooser, and re-grants after a restart.
  const sessionWorkingDirs = session?.working_dir;
  const sessionAdditionalDirs = session?.additional_working_dirs;
  useEffect(() => {
    if (!isActiveSession) return;
    const directories = [sessionWorkingDirs, ...(sessionAdditionalDirs ?? [])].filter(
      (dir): dir is string => Boolean(dir)
    );
    if (directories.length === 0) return;
    void window.electron.grantSessionDirectories(directories).catch(() => {});
  }, [isActiveSession, sessionWorkingDirs, sessionAdditionalDirs]);

  useEffect(() => {
    if (!isActiveSession) return;
    setVisibleSessionWorkspaceId(session?.workspace_id ?? null, sessionId);
    setVisibleArtifactSession(sessionId, acpSessionSnapshot?.artifacts ?? []);
    setVisibleSessionArtifacts(acpSessionSnapshot?.artifacts ?? []);
    return () => {
      setVisibleSessionArtifacts([]);
      setVisibleSessionWorkspaceId(undefined);
      setVisibleArtifactSession(null, []);
    };
  }, [
    acpSessionSnapshot?.artifacts,
    isActiveSession,
    session?.workspace_id,
    sessionId,
    setVisibleArtifactSession,
    setVisibleSessionArtifacts,
    setVisibleSessionWorkspaceId,
  ]);

  const handleWorkingDirChange = useCallback(
    async (newDir: string) => {
      if (!session) {
        throw new Error('Cannot update working directory before ACP session is loaded');
      }
      await acpUpdateWorkingDir(session.id, newDir);
      updateSession((currentSession) => ({ ...currentSession, working_dir: newDir }));
    },
    [session, updateSession]
  );

  const handleGoslingModeChange = useCallback(
    async (newMode: GoslingMode) => {
      if (!session) {
        throw new Error('Cannot update session mode before ACP session is loaded');
      }
      await acpSetSessionMode(session.id, newMode);
      updateSession((currentSession) => ({ ...currentSession, gosling_mode: newMode }));
    },
    [session, updateSession]
  );

  // noAutoSubmit only suppresses auto-submitting the initial prompt of a fresh session
  // (gosling://new-session?prompt=...). Once the conversation has messages, later flows
  // such as forks or resumes should auto-submit normally.
  const canAutoSubmit = !(noAutoSubmit && messages.length === 0);

  useAutoSubmit({
    sessionId,
    session,
    messages,
    chatState,
    initialMessage,
    canAutoSubmit,
    handleSubmit,
  });

  const lastReplyId = useMemo(() => lastAssistantReplyId(messages), [messages]);

  useEffect(() => {
    let streamState: 'idle' | 'loading' | 'streaming' | 'error' = 'idle';
    if (chatState === ChatState.LoadingConversation) {
      streamState = 'loading';
    } else if (
      chatState === ChatState.Streaming ||
      chatState === ChatState.Thinking ||
      chatState === ChatState.Compacting
    ) {
      streamState = 'streaming';
    } else if (sessionLoadError || promptError) {
      streamState = 'error';
    }

    window.dispatchEvent(
      new CustomEvent(AppEvents.SESSION_STATUS_UPDATE, {
        detail: {
          sessionId,
          workspaceId: session?.workspace_id ?? null,
          streamState,
          messageCount: messages.length,
          lastReplyId,
        },
      })
    );
  }, [
    sessionId,
    session?.workspace_id,
    chatState,
    messages.length,
    lastReplyId,
    promptError,
    sessionLoadError,
  ]);

  // Generate command history from user messages (most recent first)
  const commandHistory = useMemo(() => {
    return messages
      .reduce<string[]>((history, message) => {
        if (message.role === 'user') {
          const text = getTextAndImageContent(message).textContent.trim();
          if (text) {
            history.push(text);
          }
        }
        return history;
      }, [])
      .reverse();
  }, [messages]);

  const chatInputSubmit = useCallback(
    (input: UserInput) => {
      setPageAnchor(null);
      scrollRef.current?.scrollToBottom('auto');
      void handleSubmit(input);
      window.requestAnimationFrame(() => scrollRef.current?.scrollToBottom('auto'));
    },
    [handleSubmit]
  );

  const [restoringArchivedSession, setRestoringArchivedSession] = useState(false);
  const restoreArchivedSessionAndSend = useCallback(async () => {
    setRestoringArchivedSession(true);
    try {
      await acpUnarchiveSession(sessionId);
      window.dispatchEvent(
        new CustomEvent(AppEvents.SESSION_UNARCHIVED, { detail: { sessionId } })
      );
      await handleSubmit({ msg: '', images: [] });
    } catch (error) {
      toast.error(
        intl.formatMessage(i18n.restoreArchivedFailed, { error: describeAcpError(error) })
      );
    } finally {
      setRestoringArchivedSession(false);
    }
  }, [handleSubmit, intl, sessionId]);

  const sessionModel = session?.model_config?.model_name ?? null;
  const sessionProvider = session?.provider_name ?? null;
  const sessionLoaded = session !== undefined;
  const plan = acpSessionSnapshot?.plan;
  const planSnapshot = plan?.snapshot ?? null;
  const planStatus = planSnapshot?.plan.status;
  const sessionBusy = chatState !== ChatState.Idle || queueProcessingBlocked;

  useEffect(() => {
    if (planStatus === 'awaiting_review') setIsPlanReviewOpen(true);
  }, [planSnapshot?.activeRevision?.id, planStatus]);

  const reportPlanError = useCallback(
    (error: unknown) => {
      const parsed = parseAcpPlanError(error);
      const stale =
        parsed && ['plan_conflict', 'plan_invalid_transition', 'plan_busy'].includes(parsed.code);
      acpChatSessionActions.setPlanActionState(
        sessionId,
        null,
        stale ? 'A newer revision exists. Refreshing the plan.' : describeAcpError(error)
      );
      if (stale) invalidateAcpSessionPlan(sessionId);
    },
    [sessionId]
  );

  const startPlan = useCallback(async () => {
    if (!plan || sessionBusy || plan.actionPending) return;
    acpChatSessionActions.setPlanActionState(sessionId, 'start', 'Starting plan…');
    try {
      const response = await acpStartSessionPlan(sessionId, planSnapshot?.plan.generation);
      acpChatSessionActions.setPlanResponse(sessionId, response);
      acpChatSessionActions.setPlanActionState(sessionId, null, 'Plan mode started.');
    } catch (error) {
      reportPlanError(error);
    }
  }, [plan, planSnapshot?.plan.generation, reportPlanError, sessionBusy, sessionId]);

  const submitVisiblePlanPrompt = useCallback(
    async (text: string) => {
      await handleSubmit({ msg: text, images: [] });
      return !acpChatSessionStore.getSnapshot(sessionId)?.promptError;
    },
    [handleSubmit, sessionId]
  );

  const submitExactPlanReference = useCallback(
    async (text: string) => {
      await submitPlanImplementationReference(text);
      return !acpChatSessionStore.getSnapshot(sessionId)?.promptError;
    },
    [sessionId, submitPlanImplementationReference]
  );

  const requestPlanChanges = useCallback(async () => {
    if (!plan || !planSnapshot?.activeRevision || plan.actionPending || sessionBusy) return;
    const draft = plan.feedbackDraft;
    if (!draft.body.trim()) return;
    acpChatSessionActions.setPlanActionState(sessionId, 'feedback', 'Saving feedback…');
    try {
      const lines = planSnapshot.activeRevision.contentMarkdown.split('\n');
      const firstLine = draft.startLine ?? draft.endLine;
      const lastLine = draft.endLine ?? draft.startLine;
      const startLine = firstLine && lastLine ? Math.min(firstLine, lastLine) : null;
      const endLine = firstLine && lastLine ? Math.max(firstLine, lastLine) : null;
      const selectedText =
        startLine && endLine ? lines.slice(startLine - 1, endLine).join('\n') : undefined;
      const response = await acpAddSessionPlanFeedback(sessionId, planSnapshot, {
        body: draft.body.trim(),
        startLine,
        endLine,
        selectedText,
      });
      acpChatSessionActions.setPlanResponse(sessionId, response);
      acpChatSessionActions.setPlanFeedbackDraft(sessionId, {
        body: '',
        startLine: null,
        endLine: null,
        revisionId: null,
      });
      setIsPlanReviewOpen(false);
      const ids = (response.snapshot?.feedback ?? [])
        .filter((feedback) => !feedback.consumedByRevisionId)
        .map((feedback) => feedback.id)
        .join(', ');
      const started = await submitVisiblePlanPrompt(
        `Revise the current plan using the saved feedback${ids ? ` (${ids})` : ''}.`
      );
      acpChatSessionActions.setPlanActionState(
        sessionId,
        null,
        started
          ? 'Feedback saved; plan revision started.'
          : 'Feedback saved; plan revision did not start.'
      );
    } catch (error) {
      reportPlanError(error);
    }
  }, [plan, planSnapshot, reportPlanError, sessionBusy, sessionId, submitVisiblePlanPrompt]);

  const approvePlan = useCallback(async () => {
    if (!plan || !planSnapshot || plan.actionPending || sessionBusy) return;
    acpChatSessionActions.setPlanActionState(sessionId, 'approve', 'Approving plan…');
    try {
      const response = await acpApproveSessionPlan(sessionId, planSnapshot);
      acpChatSessionActions.setPlanResponse(sessionId, response);
      acpChatSessionActions.setPlanActionState(
        sessionId,
        null,
        'Plan approved. No implementation was started.'
      );
    } catch (error) {
      reportPlanError(error);
    }
  }, [plan, planSnapshot, reportPlanError, sessionBusy, sessionId]);

  const approveAndImplementPlan = useCallback(async () => {
    if (!plan || !planSnapshot?.activeRevision || plan.actionPending || sessionBusy) return;
    acpChatSessionActions.setPlanActionState(sessionId, 'approve_and_implement', 'Approving plan…');
    try {
      const result = await approveAndImplementSessionPlan({
        sessionId,
        snapshot: planSnapshot,
        onApproved: (response) => {
          acpChatSessionActions.setPlanResponse(sessionId, response);
          acpChatSessionActions.setPlanActionState(
            sessionId,
            'approve_and_implement',
            'Plan approved. Starting implementation…'
          );
        },
        submit: submitExactPlanReference,
      });
      const response = result.response;
      acpChatSessionActions.setPlanResponse(sessionId, response);
      acpChatSessionActions.setPlanActionState(
        sessionId,
        null,
        result.implementationStarted
          ? 'Plan approved; implementation started.'
          : result.implementationFailure === 'missing_reference'
            ? 'Plan approved; the server did not provide an implementation reference.'
            : 'Plan approved; implementation submission failed.'
      );
      if (result.implementationStarted) setIsPlanReviewOpen(false);
    } catch (error) {
      const current = acpChatSessionStore.getSnapshot(sessionId)?.plan.snapshot;
      if (current?.plan.status === 'approved') {
        acpChatSessionActions.setPlanActionState(
          sessionId,
          null,
          'Plan approved; implementation did not start.'
        );
      } else {
        reportPlanError(error);
      }
    }
  }, [plan, planSnapshot, reportPlanError, sessionBusy, sessionId, submitExactPlanReference]);

  const abandonPlan = useCallback(async () => {
    if (!plan || !planSnapshot || plan.actionPending || sessionBusy) return;
    acpChatSessionActions.setPlanActionState(sessionId, 'abandon', 'Abandoning plan…');
    try {
      const response = await acpAbandonSessionPlan(sessionId, planSnapshot);
      acpChatSessionActions.setPlanResponse(sessionId, response);
      acpChatSessionActions.setPlanActionState(sessionId, null, 'Plan abandoned.');
      setIsPlanReviewOpen(false);
    } catch (error) {
      reportPlanError(error);
    }
  }, [plan, planSnapshot, reportPlanError, sessionBusy, sessionId]);

  const exportPlan = useCallback(async () => {
    if (!plan || !planSnapshot || plan.actionPending) return;
    acpChatSessionActions.setPlanActionState(sessionId, 'export', 'Preparing Markdown export…');
    try {
      const markdown = await acpExportSessionPlan(sessionId, planSnapshot);
      const response = await window.electron.saveArtifact({
        source: { type: 'content', encoding: 'utf8', content: markdown },
        defaultPath: `plan-${planSnapshot.plan.generation}-revision-${planSnapshot.activeRevision?.revision ?? 1}.md`,
        filters: [{ name: 'Markdown', extensions: ['md'] }],
        title: 'Export plan',
      });
      acpChatSessionActions.setPlanActionState(
        sessionId,
        null,
        response.canceled ? 'Export canceled.' : 'Plan exported.'
      );
    } catch (error) {
      reportPlanError(error);
    }
  }, [plan, planSnapshot, reportPlanError, sessionId]);
  const latestInference = useMemo(() => {
    for (let i = messages.length - 1; i >= 0; i--) {
      const message = messages[i];
      if (
        message.role === 'assistant' &&
        message.metadata.userVisible &&
        message.metadata.inference
      ) {
        return message.metadata.inference;
      }
    }
    return null;
  }, [messages]);

  // Track if this is the initial render for session resuming
  const initialRenderRef = useRef(true);
  const initialSessionScrollRef = useRef<string | null>(null);

  const requestScrollToBottom = useCallback(
    (delayMs = 0, behavior: 'auto' | 'smooth' = 'smooth') => {
      window.setTimeout(() => {
        scrollRef.current?.scrollToBottom?.(behavior);
      }, delayMs);
    },
    []
  );

  useEffect(() => {
    initialRenderRef.current = true;
    initialSessionScrollRef.current = null;
  }, [sessionId]);

  useEffect(() => {
    if (
      !sessionId ||
      messages.length === 0 ||
      chatState === ChatState.LoadingConversation ||
      initialSessionScrollRef.current === sessionId
    ) {
      return;
    }

    initialSessionScrollRef.current = sessionId;
    requestScrollToBottom(0, 'auto');
    requestScrollToBottom(150, 'auto');
    requestScrollToBottom(500, 'auto');
  }, [sessionId, messages.length, chatState, requestScrollToBottom]);

  // Auto-scroll when messages are loaded (for session resuming)
  const handleRenderingComplete = React.useCallback(() => {
    // Only force scroll on the very first render
    if (initialRenderRef.current && messages.length > 0) {
      initialRenderRef.current = false;
      requestScrollToBottom(0, 'auto');
    } else if (scrollRef.current?.isFollowing) {
      requestScrollToBottom(0, 'auto');
    }
  }, [messages.length, requestScrollToBottom]);

  const loadHistoryPage = useCallback(() => {
    setPageAnchor('start');
    void loadOlderMessages();
  }, [loadOlderMessages]);

  const handleHistoryScroll = useCallback(
    (viewport: HTMLDivElement) => {
      if (searching) return;
      if (viewport.scrollTop < 240 && !page.older && historyHasMore && !historyLoading) {
        loadHistoryPage();
      } else if (!page.newer && !historyLoading) {
        // Pin the page while reading so streaming appends cannot evict its first message.
        const atBottom = viewport.scrollHeight - viewport.clientHeight - viewport.scrollTop <= 2;
        if (atBottom) setPageAnchor(null);
        else if (!pageAnchor) setPageAnchor(messages[page.start]);
      }
    },
    [page, pageAnchor, messages, historyHasMore, historyLoading, loadHistoryPage, searching]
  );

  // Listen for global scroll-to-bottom requests (e.g., from MCP App message actions)
  useEffect(() => {
    if (!isActiveSession) return;
    const handleGlobalScrollRequest = () => {
      setPageAnchor(null);
      requestScrollToBottom(200);
    };

    window.addEventListener(AppEvents.SCROLL_CHAT_TO_BOTTOM, handleGlobalScrollRequest);
    return () =>
      window.removeEventListener(AppEvents.SCROLL_CHAT_TO_BOTTOM, handleGlobalScrollRequest);
  }, [isActiveSession, requestScrollToBottom]);

  useEffect(() => {
    if (
      isActiveSession &&
      sessionId &&
      chatInputRef.current &&
      chatState !== ChatState.LoadingConversation
    ) {
      const timeoutId = setTimeout(() => {
        chatInputRef.current?.focus();
      }, 100);
      return () => clearTimeout(timeoutId);
    }
    return undefined;
  }, [isActiveSession, sessionId, chatState]);

  useEffect(() => {
    if (!isActiveSession) return;
    const handleSessionForked = (event: Event) => {
      const customEvent = event as CustomEvent<{
        newSessionId: string;
        shouldStartAgent?: boolean;
        editedMessage?: string;
      }>;
      window.dispatchEvent(new CustomEvent(AppEvents.SESSION_CREATED));
      const { newSessionId, shouldStartAgent, editedMessage } = customEvent.detail;

      const params = new URLSearchParams();
      params.set('resumeSessionId', newSessionId);
      if (shouldStartAgent) {
        params.set('shouldStartAgent', 'true');
      }

      navigate(`/pair?${params.toString()}`, {
        state: {
          disableAnimation: true,
          initialMessage: editedMessage ? { msg: editedMessage, images: [] } : undefined,
        },
      });
    };

    window.addEventListener(AppEvents.SESSION_FORKED, handleSessionForked);

    return () => {
      window.removeEventListener(AppEvents.SESSION_FORKED, handleSessionForked);
    };
  }, [isActiveSession, navigate]);

  useEffect(() => {
    if (!isActiveSession) return;
    const handleSessionHandedOff = (event: Event) => {
      const customEvent = event as CustomEvent<{
        newSessionId: string;
        shouldStartAgent?: boolean;
        initialMessage?: string;
      }>;
      window.dispatchEvent(new CustomEvent(AppEvents.SESSION_CREATED));
      const { newSessionId, shouldStartAgent, initialMessage } = customEvent.detail;

      const params = new URLSearchParams();
      params.set('resumeSessionId', newSessionId);
      if (shouldStartAgent) {
        params.set('shouldStartAgent', 'true');
      }

      navigate(`/pair?${params.toString()}`, {
        state: {
          disableAnimation: true,
          initialMessage: initialMessage ? { msg: initialMessage, images: [] } : undefined,
        },
      });
    };

    window.addEventListener(AppEvents.SESSION_HANDED_OFF, handleSessionHandedOff);

    return () => {
      window.removeEventListener(AppEvents.SESSION_HANDED_OFF, handleSessionHandedOff);
    };
  }, [isActiveSession, navigate]);

  const lastSetNameRef = useRef<string>('');

  useEffect(() => {
    if (!isActiveSession) {
      lastSetNameRef.current = '';
      return;
    }
    const currentSessionName = session?.name;
    if (currentSessionName && currentSessionName !== lastSetNameRef.current) {
      lastSetNameRef.current = currentSessionName;
      setChat({
        messages,
        sessionId,
        name: currentSessionName,
      });
    }
  }, [isActiveSession, messages, session?.name, sessionId, setChat]);

  const initialPrompt =
    noAutoSubmit && messages.length === 0 && initialMessage?.msg ? initialMessage.msg : '';

  const [threadViewport, setThreadViewport] = useState<HTMLDivElement | null>(null);
  useEffect(() => {
    setThreadViewport(scrollRef.current?.viewportRef.current ?? null);
  }, [sessionId, messages.length]);

  const handleJumpToThreadStart = useCallback(async () => {
    const reachedStart = await loadAllOlderMessages();
    if (!reachedStart) {
      return;
    }
    setPageAnchor('start');
    window.requestAnimationFrame(() => {
      scrollRef.current?.scrollToPosition({
        top: 0,
        behavior: getMotionAwareScrollBehavior(),
      });
    });
  }, [loadAllOlderMessages]);

  const handleJumpToThreadLatest = useCallback(() => {
    setPageAnchor(null);
    window.requestAnimationFrame(() => {
      scrollRef.current?.scrollToBottom(getMotionAwareScrollBehavior());
    });
  }, []);

  const showPage = (direction: 'older' | 'newer') => {
    const anchor = page[direction];
    if (!anchor) return;
    setPageAnchor(anchor);
    window.requestAnimationFrame(() => {
      const scroll = scrollRef.current;
      const viewport = scroll?.viewportRef.current;
      if (!viewport) return;
      scroll?.scrollToPosition({
        top: direction === 'newer' ? 0 : viewport.scrollHeight,
        behavior: 'auto',
      });
    });
  };

  const showThreadTurn = (messageIndex: number) => {
    setPageAnchor(messages[messageIndex]);
    window.requestAnimationFrame(() => {
      const viewport = scrollRef.current?.viewportRef.current;
      viewport
        ?.querySelector<HTMLElement>(`[${THREAD_TURN_ATTRIBUTE}="${messageIndex}"]`)
        ?.scrollIntoView({ behavior: getMotionAwareScrollBehavior(), block: 'center' });
    });
  };

  if (sessionLoadError) {
    return (
      <div className="h-full flex flex-col min-h-0">
        <MainPanelLayout
          backgroundColor={'bg-background-primary'}
          removeTopPadding={true}
          {...customMainLayoutProps}
        >
          {renderHeader && renderHeader()}
          <div className="flex flex-col flex-1 min-h-0 relative">
            <div className="flex-1 flex items-center justify-center">
              <div className="flex flex-col items-center justify-center p-8">
                <div className="text-red-700 dark:text-red-300 bg-red-400/50 p-4 rounded-lg mb-4 max-w-md">
                  <h3 className="font-semibold mb-2">
                    {intl.formatMessage(i18n.failedToLoadSession)}
                  </h3>
                  <p className="text-sm">{sessionLoadError}</p>
                </div>
                <div className="flex gap-2">
                  <button
                    type="button"
                    onClick={() => void retrySessionLoad()}
                    className="px-4 py-2 text-center cursor-pointer text-text-primary border border-border-primary hover:bg-background-secondary rounded-lg transition-all duration-150"
                  >
                    {intl.formatMessage(i18n.retry)}
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setView('chat');
                    }}
                    className="px-4 py-2 text-center cursor-pointer text-text-primary border border-border-primary hover:bg-background-secondary rounded-lg transition-all duration-150"
                  >
                    {intl.formatMessage(i18n.goHome)}
                  </button>
                </div>
              </div>
            </div>
          </div>
        </MainPanelLayout>
      </div>
    );
  }

  return (
    <div
      className="h-full flex flex-col min-h-0"
      data-session-experience={session?.research_library_path ? 'research' : sessionExperience}
    >
      <MainPanelLayout
        backgroundColor={'bg-background-primary'}
        removeTopPadding={true}
        {...customMainLayoutProps}
      >
        {/* Custom header */}
        {renderHeader && renderHeader()}

        <div className="flex flex-col flex-1 min-h-0 relative">
          <ChatHeaderBar
            reserveNavToggle={isNavCollapsed}
            title={<SessionActionsHeader session={session} onSessionChange={updateSession} />}
            actions={
              <>
                <div
                  className={cn(
                    'pointer-events-auto flex min-w-0 max-w-full flex-row items-center gap-2',
                    !isArtifactWorkbenchOpen && 'mr-10'
                  )}
                >
                  <a
                    href="https://github.com/cephalopod-ai/gosling"
                    target="_blank"
                    rel="noopener noreferrer"
                    className="no-drag flex shrink-0 flex-row items-center gap-1 hover:opacity-80 transition-opacity"
                  >
                    <Gosling className="size-5 gosling-icon-animation" />
                    <span className="text-sm leading-none text-text-secondary -translate-y-px max-sm:hidden">
                      gosling
                    </span>
                  </a>
                  <EnvironmentBadge className="translate-y-px shrink-0" />
                  {(sessionExperience === 'research' || session?.research_library_path) && (
                    <span
                      className="shrink-0 rounded-full border border-border-primary bg-background-secondary px-2 py-1 text-[10px] font-medium uppercase tracking-wide text-text-secondary"
                      data-session-tag="research"
                    >
                      {intl.formatMessage(i18n.researchBadge)}
                    </span>
                  )}
                  <WorkingDirectoriesMenu
                    session={session}
                    onSessionChange={updateSession}
                    compact
                  />
                  <CredentialProfileSelector
                    session={session}
                    onSessionChange={updateSession}
                    credentialProfileId={session?.credential_profile_id}
                    credentialProfileName={session?.credential_profile_name}
                    surface="header"
                  />
                </div>
                <RunStatusControl
                  status={runStatus}
                  onOpenTask={(taskId) => {
                    window.electron.createChatWindow({ resumeSessionId: taskId, viewType: 'pair' });
                  }}
                />
              </>
            }
          />

          <ScrollArea
            ref={scrollRef}
            className={`flex-1 min-h-0 relative ${contentClassName}`}
            autoScroll={!page.newer && !searching}
            onDrop={attachments.handleDrop}
            onDragOver={attachments.handleDragOver}
            handleScroll={handleHistoryScroll}
            data-drop-zone="true"
            paddingX={6}
            paddingY={0}
          >
            {messages.length > 0 ? (
              <>
                <SearchView active={isActiveSession} className="pr-9" onSearch={handleSearch}>
                  {page.older && !searching ? (
                    <div className="flex justify-center py-3">
                      <button
                        type="button"
                        className="rounded border border-border-primary px-3 py-1 text-xs text-text-secondary hover:bg-background-secondary"
                        onClick={() => showPage('older')}
                      >
                        {intl.formatMessage(i18n.olderMessages)}
                      </button>
                    </div>
                  ) : historyHasMore ? (
                    <div className="flex justify-center py-3">
                      <button
                        type="button"
                        className="rounded border border-border-primary px-3 py-1 text-xs text-text-secondary hover:bg-background-secondary disabled:opacity-60"
                        disabled={historyLoading}
                        onClick={loadHistoryPage}
                      >
                        {intl.formatMessage(
                          historyLoading ? i18n.loadingHistory : i18n.olderHistory
                        )}
                      </button>
                    </div>
                  ) : null}
                  <div ref={transcriptRef}>
                    <ProgressiveMessageList
                      key={sessionId}
                      messages={messages}
                      chat={{ sessionId }}
                      toolCallNotifications={toolCallNotifications}
                      append={(text: string) => handleSubmit({ msg: text, images: [] })}
                      isUserMessage={(m: Message) => m.role === 'user'}
                      isStreamingMessage={chatState !== ChatState.Idle}
                      onRenderingComplete={
                        pageAnchor === null ? handleRenderingComplete : undefined
                      }
                      onMessageUpdate={onMessageUpdate}
                      submitElicitationResponse={submitElicitationResponse}
                      workingDirectory={session?.working_dir}
                      workspaceId={session?.workspace_id ?? undefined}
                      threadTurnAttribute={THREAD_TURN_ATTRIBUTE}
                      page={page}
                      forceRenderAll={searching}
                      pendingSteerMessageIds={acpSessionSnapshot?.pendingLocalSteerMessageIds}
                    />
                  </div>
                  {page.newer && !searching && (
                    <div className="flex justify-center py-3">
                      <button
                        type="button"
                        className="rounded border border-border-primary px-3 py-1 text-xs text-text-secondary hover:bg-background-secondary"
                        onClick={() => showPage('newer')}
                      >
                        {intl.formatMessage(i18n.newerMessages)}
                      </button>
                    </div>
                  )}
                </SearchView>

                <div className="block h-8" />
              </>
            ) : null}
          </ScrollArea>

          <ThreadNavigator
            messages={messages}
            viewport={threadViewport}
            historyHasMore={historyHasMore}
            historyLoading={historyLoading}
            onPrepareNavigation={showThreadTurn}
            onJumpToStart={handleJumpToThreadStart}
            onJumpToLatest={handleJumpToThreadLatest}
          />

          {chatState !== ChatState.Idle && (
            <div className="absolute bottom-1 left-4 z-20 pointer-events-none">
              <LoadingGosling
                chatState={chatState}
                message={
                  messages.length > 0
                    ? getThinkingMessage(messages[messages.length - 1])
                    : undefined
                }
              />
            </div>
          )}
        </div>

        {(promptError || interruptedPrompt) && (
          <div
            role={promptError?.awaitingReply ? 'status' : 'alert'}
            data-prompt-state={promptError?.awaitingReply ? 'awaiting-reply' : undefined}
            className={`mx-4 mb-2 flex items-center justify-between gap-4 rounded-lg border px-4 py-3 text-text-primary ${
              promptError?.awaitingReply
                ? 'border-border-primary bg-background-secondary'
                : 'border-border-warning bg-background-warning/20'
            }`}
          >
            <div className="min-w-0">
              <p className="text-sm font-semibold">
                {intl.formatMessage(
                  promptError?.awaitingReply
                    ? i18n.awaitingReply
                    : promptError?.connectionLost
                      ? i18n.connectionInterrupted
                      : promptError?.recovery === 'restore'
                        ? i18n.sessionArchived
                        : promptError?.recovery === 'busy'
                          ? i18n.sessionBusy
                          : promptError
                            ? i18n.taskFailed
                            : i18n.taskInterrupted
                )}
              </p>
              <p className="mt-1 text-xs text-text-secondary">
                {promptError?.awaitingReply
                  ? intl.formatMessage(i18n.awaitingReplyBody)
                  : promptError?.connectionLost
                    ? intl.formatMessage(i18n.connectionInterruptedBody)
                    : promptError?.recovery === 'restore'
                      ? intl.formatMessage(i18n.sessionArchivedBody)
                      : promptError?.recovery === 'busy'
                        ? intl.formatMessage(i18n.sessionBusyBody)
                        : promptError?.message || intl.formatMessage(i18n.taskInterruptedBody)}
              </p>
            </div>
            {promptError?.connectionLost ? (
              <button
                type="button"
                onClick={() => void retrySessionLoad()}
                className="shrink-0 rounded-md border border-border-primary px-3 py-1.5 text-sm hover:bg-background-secondary"
              >
                {intl.formatMessage(i18n.reconnect)}
              </button>
            ) : promptError?.recovery === 'restore' ? (
              <button
                type="button"
                disabled={restoringArchivedSession || chatState !== ChatState.Idle}
                onClick={() => void restoreArchivedSessionAndSend()}
                className="max-w-64 shrink-0 rounded-md border border-border-primary px-3 py-1.5 text-sm hover:bg-background-secondary disabled:opacity-50"
              >
                {intl.formatMessage(i18n.restoreArchivedAndSend)}
              </button>
            ) : promptError?.recovery === 'inputs' ? (
              <button
                type="button"
                disabled={chatState !== ChatState.Idle}
                onClick={() => void handleSubmit({ msg: '', images: [] })}
                className="max-w-64 shrink-0 rounded-md border border-border-primary px-3 py-1.5 text-sm hover:bg-background-secondary disabled:opacity-50"
              >
                {intl.formatMessage(i18n.retryInputs)}
              </button>
            ) : promptError && !promptError.awaitingReply && promptError.recovery !== 'busy' ? (
              <button
                type="button"
                onClick={() => setIsRecoveryModelPickerOpen(true)}
                className="max-w-64 shrink-0 rounded-md border border-border-primary px-3 py-1.5 text-sm hover:bg-background-secondary"
              >
                {intl.formatMessage(i18n.continueWithCheckpoint)}
              </button>
            ) : interruptedPrompt && !promptError && chatState === ChatState.Idle ? (
              <button
                type="button"
                onClick={() => void resumeInterruptedPrompt()}
                className="shrink-0 rounded-md border border-border-primary px-3 py-1.5 text-sm hover:bg-background-secondary"
              >
                {intl.formatMessage(i18n.resumeTask)}
              </button>
            ) : null}
          </div>
        )}

        {planStatus === 'drafting' ? (
          <div
            className="mx-4 mb-2 rounded-md border border-border-primary bg-background-secondary px-3 py-2 text-xs text-text-secondary"
            role="status"
          >
            Planning — can inspect this workspace but cannot edit or run commands.
          </div>
        ) : null}

        <ChatInputCard
          className={cn(
            'relative z-10 mx-4 mb-4',
            !disableAnimation && 'animate-[fadein_400ms_ease-in_forwards]'
          )}
        >
          <ChatInput
            inputRef={chatInputRef}
            sessionId={sessionId}
            inactive={!isActiveSession}
            handleSubmit={chatInputSubmit}
            chatState={chatState}
            onStop={stopStreaming}
            onSteerQueuedMessage={onSteerQueuedMessage}
            pauseQueueOnStop={pauseQueueOnStop}
            queueProcessingBlocked={queueProcessingBlocked}
            commandHistory={commandHistory}
            initialValue={initialPrompt}
            restoredDraft={promptError?.draft}
            setView={setView}
            totalTokens={tokenState?.totalTokens ?? session?.usage?.total_tokens ?? undefined}
            contextLimit={tokenState?.contextLimit}
            contextUsageEstimated={tokenState?.contextUsageEstimated}
            lastRequestTokens={tokenState?.lastRequestTokens}
            accumulatedInputTokens={
              tokenState?.accumulatedInputTokens ??
              session?.accumulated_usage?.input_tokens ??
              undefined
            }
            accumulatedOutputTokens={
              tokenState?.accumulatedOutputTokens ??
              session?.accumulated_usage?.output_tokens ??
              undefined
            }
            accumulatedCost={tokenState?.accumulatedCost ?? session?.accumulated_cost ?? undefined}
            attachments={attachments}
            transcriptRef={transcriptRef}
            messages={messages}
            disableAnimation={disableAnimation}
            initialPrompt={initialPrompt}
            sessionModel={sessionModel}
            sessionProvider={sessionProvider}
            sessionLoaded={sessionLoaded}
            workingDir={session?.working_dir}
            onWorkingDirChange={handleWorkingDirChange}
            renderChatInfo={(close) => (
              <SessionInfoSummary
                session={session}
                onSessionChange={updateSession}
                liveTotalTokens={tokenState?.totalTokens}
                liveAccumulatedCost={tokenState?.accumulatedCost}
                onCollapse={close}
              />
            )}
            goslingMode={session?.gosling_mode}
            onGoslingModeChange={handleGoslingModeChange}
            latestInference={latestInference}
            {...customChatInputProps}
            planControl={
              plan ? (
                <PlanStatusControl
                  plan={plan}
                  disabled={sessionBusy}
                  onStart={() => void startPlan()}
                  onOpen={() => setIsPlanReviewOpen(true)}
                />
              ) : null
            }
            submitDisabled={
              planStatus === 'awaiting_review' ||
              Boolean(plan?.loadError) ||
              Boolean(plan?.invalidated && planSnapshot)
            }
            submitDisabledReason={
              planStatus === 'awaiting_review'
                ? 'Review, approve, request changes, or abandon the current plan before sending another message.'
                : plan?.loadError
                  ? 'Plan state is unavailable. Refresh the session before sending a message.'
                  : plan?.invalidated && planSnapshot
                    ? 'A newer plan state is loading.'
                    : undefined
            }
          />
        </ChatInputCard>

        {plan ? (
          <PlanReviewDialog
            open={isPlanReviewOpen}
            plan={plan}
            authorizationMode={session?.gosling_mode ?? 'current mode'}
            sessionBusy={sessionBusy}
            onOpenChange={setIsPlanReviewOpen}
            onDraftChange={(draft) => acpChatSessionActions.setPlanFeedbackDraft(sessionId, draft)}
            onRequestChanges={() => void requestPlanChanges()}
            onApprove={() => void approvePlan()}
            onApproveAndImplement={() => void approveAndImplementPlan()}
            onAbandon={() => void abandonPlan()}
            onExport={() => void exportPlan()}
            onRefresh={() => void refreshAcpSessionPlan(sessionId)}
            onStartAnother={() => void startPlan()}
          />
        ) : null}

        {isRecoveryModelPickerOpen && (
          <SwitchModelModal
            sessionId={sessionId}
            setView={setView}
            onClose={() => setIsRecoveryModelPickerOpen(false)}
            sessionModel={sessionModel}
            sessionProvider={sessionProvider}
            titleOverride={intl.formatMessage(i18n.continueWithCheckpoint)}
          />
        )}
      </MainPanelLayout>
    </div>
  );
}
