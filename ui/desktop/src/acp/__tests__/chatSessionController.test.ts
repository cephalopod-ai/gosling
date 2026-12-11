import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Message } from '../../types/message';
import { AppEvents } from '../../constants/events';
import { ChatState } from '../../types/chatState';
import type { Session } from '../../types/session';
import { acpChatSessionController } from '../chatSessionController';
import {
  acpChatSessionActions,
  acpChatSessionStore,
  type AcpChatSessionSnapshot,
} from '../chatSessionStore';
import { acpCancelPrompt, acpPromptSession } from '../prompt';
import { getAcpConnectionGeneration } from '../acpConnection';
import { refreshAcpSessionPlan } from '../plans';
import {
  acpHandoffSession,
  acpLoadSession,
  acpListSessionArtifacts,
  acpTruncateSessionConversation,
  isAcpSessionLoadInFlight,
  sessionInfoToSession,
} from '../sessions';

vi.mock('../../utils/extensionErrorUtils', () => ({
  showExtensionLoadResults: vi.fn(),
}));

vi.mock('../chatSessionStore', () => ({
  acpChatSessionStore: {
    getSnapshot: vi.fn(),
  },
  acpChatSessionActions: {
    startSessionLoad: vi.fn(),
    finishSessionLoad: vi.fn(),
    failSessionLoad: vi.fn(),
    startPromptAttempt: vi.fn(),
    finishPromptAttemptIfCurrent: vi.fn(),
    isCurrentPromptAttempt: vi.fn(),
    setMessages: vi.fn(),
    setArtifacts: vi.fn(),
    addPendingLocalSteerMessage: vi.fn(),
    clearActivePromptAttempt: vi.fn(),
    startPromptCancellation: vi.fn(),
    clearPromptCancellation: vi.fn(),
    restorePromptCancellation: vi.fn(),
    waitForPromptCancellation: vi.fn(),
    setChatState: vi.fn(),
    setSessionMetadata: vi.fn(),
    setSessionLoadError: vi.fn(),
    startPlanLoad: vi.fn(),
    setPlanResponse: vi.fn(),
    failPlanLoad: vi.fn(),
  },
}));

vi.mock('../sessions', () => ({
  acpLoadSession: vi.fn(),
  acpListSessionArtifacts: vi.fn(),
  isAcpSessionLoadInFlight: vi.fn(),
  sessionInfoToSession: vi.fn(),
  acpForkSession: vi.fn(),
  acpHandoffSession: vi.fn(),
  acpTruncateSessionConversation: vi.fn(),
}));

vi.mock('../prompt', () => ({
  acpCancelPrompt: vi.fn(),
  acpPromptSession: vi.fn(),
}));

vi.mock('../acpConnection', () => ({
  getAcpConnectionGeneration: vi.fn(),
}));

vi.mock('../plans', () => ({
  refreshAcpSessionPlan: vi.fn().mockResolvedValue(undefined),
}));

const SESSION_ID = 'session-1';

function userMessage(): Message & { id: string } {
  return {
    id: 'message-1',
    role: 'user',
    created: 123,
    content: [{ type: 'text', text: 'Hello' }],
    metadata: { userVisible: true, agentVisible: true },
  };
}

function loadedSession(): Session {
  return {
    id: SESSION_ID,
    name: 'Loaded session',
    created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-01T00:00:00Z',
    working_dir: '/tmp',
    message_count: 0,
    extension_data: {},
    source: 'test',
  } as Session;
}

function mockLoadResult() {
  return {
    sessionInfo: {
      sessionId: SESSION_ID,
      cwd: '/tmp',
      title: 'Loaded session',
      updatedAt: '2026-01-01T00:00:00Z',
    },
    response: {},
    meta: {},
    resumeIntegrity: 'clean',
  } as Awaited<ReturnType<typeof acpLoadSession>>;
}

function snapshotWithActivePrompt(activePromptAttemptId: string | null): AcpChatSessionSnapshot {
  return {
    session: undefined,
    connectionGeneration: activePromptAttemptId ? 1 : null,
    messages: [],
    artifacts: [],
    historyCursor: null,
    historyHasMore: false,
    historyLoading: false,
    historyTotalCount: null,
    tokenState: {
      inputTokens: 0,
      outputTokens: 0,
      totalTokens: 0,
      accumulatedInputTokens: 0,
      accumulatedOutputTokens: 0,
      accumulatedTotalTokens: 0,
    },
    notifications: [],
    chatState: activePromptAttemptId ? ChatState.Streaming : ChatState.Idle,
    sessionLoadError: undefined,
    promptError: undefined,
    interruptedPrompt: false,
    resumeIntegrity: 'unknown',
    activePromptAttemptId,
    activeRunId: activePromptAttemptId ? 'run-1' : null,
    promptStartedAt: activePromptAttemptId ? Date.now() : null,
    lastActivityAt: null,
    backgroundTasks: [],
    pendingCancelPromptAttemptId: null,
    pendingLocalSteerMessageIds: new Set(),
    plan: {
      snapshot: null,
      providerSupportsHostEnforcedPlanning: false,
      permittedCapabilities: [],
      loading: false,
      invalidated: false,
      loadError: undefined,
      latestUpdate: null,
      feedbackDraft: { body: '', startLine: null, endLine: null, revisionId: null },
      actionPending: null,
      workflowMessage: undefined,
    },
  };
}

function pendingToolPermissionMessage(): Message & { id: string } {
  return {
    id: 'permission-message-1',
    role: 'assistant',
    created: 124,
    content: [
      {
        type: 'toolConfirmationRequest',
        id: 'tool-call-1',
        toolName: 'developer__shell',
        arguments: {},
        prompt: null,
      },
    ],
    metadata: { userVisible: true, agentVisible: true },
  };
}

describe('acpChatSessionController.loadSession', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue(undefined);
    vi.mocked(getAcpConnectionGeneration).mockReturnValue(1);
    vi.mocked(acpLoadSession).mockResolvedValue(mockLoadResult());
    vi.mocked(acpListSessionArtifacts).mockResolvedValue([]);
    vi.mocked(refreshAcpSessionPlan).mockResolvedValue(undefined);
    vi.mocked(sessionInfoToSession).mockReturnValue(loadedSession());
  });

  it('starts a fresh session load before ACP replays notifications', async () => {
    vi.mocked(isAcpSessionLoadInFlight).mockReturnValue(false);

    await acpChatSessionController.loadSession(SESSION_ID);

    expect(acpChatSessionActions.startSessionLoad).toHaveBeenCalledWith(SESSION_ID);
    expect(acpLoadSession).toHaveBeenCalledWith(SESSION_ID);
    expect(acpChatSessionActions.finishSessionLoad).toHaveBeenCalledWith(
      SESSION_ID,
      loadedSession(),
      1,
      { interruptedPrompt: false, resumeIntegrity: 'clean' }
    );
  });

  it('refreshes persisted plan state when a session is loaded', async () => {
    vi.mocked(isAcpSessionLoadInFlight).mockReturnValue(false);

    await acpChatSessionController.loadSession(SESSION_ID, { force: true });

    expect(refreshAcpSessionPlan).toHaveBeenCalledOnce();
    expect(refreshAcpSessionPlan).toHaveBeenCalledWith(SESSION_ID);
  });

  it('does not reset replay state when joining an in-flight session load', async () => {
    vi.mocked(isAcpSessionLoadInFlight).mockReturnValue(true);

    await acpChatSessionController.loadSession(SESSION_ID);

    expect(acpChatSessionActions.startSessionLoad).not.toHaveBeenCalled();
    expect(acpLoadSession).toHaveBeenCalledWith(SESSION_ID);
    expect(acpChatSessionActions.finishSessionLoad).toHaveBeenCalledWith(
      SESSION_ID,
      loadedSession(),
      1,
      { interruptedPrompt: false, resumeIntegrity: 'clean' }
    );
  });

  it('reuses cached session state on the current ACP connection', async () => {
    vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue({
      ...snapshotWithActivePrompt(null),
      session: loadedSession(),
      connectionGeneration: 1,
    });

    const loaded = await acpChatSessionController.loadSession(SESSION_ID);

    expect(loaded).toBe(true);
    expect(acpLoadSession).not.toHaveBeenCalled();
    expect(acpChatSessionActions.startSessionLoad).not.toHaveBeenCalled();
  });

  it('reloads cached session state after the ACP connection changes', async () => {
    vi.mocked(isAcpSessionLoadInFlight).mockReturnValue(false);
    vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue({
      ...snapshotWithActivePrompt(null),
      session: loadedSession(),
      connectionGeneration: 1,
    });
    vi.mocked(getAcpConnectionGeneration).mockReturnValue(2);

    await acpChatSessionController.loadSession(SESSION_ID);

    expect(acpLoadSession).toHaveBeenCalledWith(SESSION_ID);
    expect(acpChatSessionActions.finishSessionLoad).toHaveBeenCalledWith(
      SESSION_ID,
      loadedSession(),
      2,
      { interruptedPrompt: false, resumeIntegrity: 'clean' }
    );
  });

  it('marks an uncertain startup recovery as interrupted', async () => {
    vi.mocked(isAcpSessionLoadInFlight).mockReturnValue(false);
    vi.mocked(acpLoadSession).mockResolvedValue({
      ...mockLoadResult(),
      resumeIntegrity: 'uncertain',
    });

    await acpChatSessionController.loadSession(SESSION_ID, { crashRecovery: true });

    expect(acpChatSessionActions.finishSessionLoad).toHaveBeenCalledWith(
      SESSION_ID,
      loadedSession(),
      1,
      { interruptedPrompt: true, resumeIntegrity: 'uncertain' }
    );
  });
});

describe('acpChatSessionController.stop', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(acpCancelPrompt).mockResolvedValue(undefined);
  });

  it('marks cancellation pending while clearing visible prompt activity', () => {
    vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue(
      snapshotWithActivePrompt('attempt-1')
    );
    vi.mocked(acpChatSessionActions.startPromptCancellation).mockReturnValue({
      ...snapshotWithActivePrompt(null),
      pendingCancelPromptAttemptId: 'attempt-1',
    });

    acpChatSessionController.stop(SESSION_ID);

    expect(acpChatSessionActions.startPromptCancellation).toHaveBeenCalledWith(
      SESSION_ID,
      'attempt-1'
    );
    expect(acpCancelPrompt).toHaveBeenCalledWith(SESSION_ID);
  });
});

describe('acpChatSessionController.submitMessage', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue(snapshotWithActivePrompt(null));
    vi.mocked(acpPromptSession).mockResolvedValue({ stopReason: 'cancelled' } as never);
    vi.mocked(acpChatSessionActions.clearPromptCancellation).mockReturnValue(undefined);
    vi.mocked(acpChatSessionActions.finishPromptAttemptIfCurrent).mockReturnValue(true);
  });

  it.each(['end_turn', 'cancelled', 'refusal', 'max_tokens', 'max_turn_requests'] as const)(
    'reports %s to the completion observer without changing prompt cleanup',
    async (stopReason) => {
      vi.mocked(acpPromptSession).mockResolvedValue({ stopReason });
      const onFinish = vi.fn();

      await acpChatSessionController.submitMessage(SESSION_ID, userMessage(), {
        getCurrentSnapshot: () => snapshotWithActivePrompt(null),
        onFinish,
      });

      expect(onFinish).toHaveBeenCalledExactlyOnceWith(undefined, stopReason);
      expect(acpChatSessionActions.finishPromptAttemptIfCurrent).toHaveBeenCalledOnce();
      expect(window.electron.setWakelockActive).toHaveBeenLastCalledWith(SESSION_ID, false);
    }
  );

  it('reports exhausted credits as a failure while retaining the existing explanation', async () => {
    vi.mocked(acpChatSessionActions.isCurrentPromptAttempt).mockReturnValue(true);
    vi.mocked(acpPromptSession).mockRejectedValue({
      message: 'No credits remain',
      data: { reason: 'credits_exhausted' },
    });
    const onFinish = vi.fn();

    await acpChatSessionController.submitMessage(SESSION_ID, userMessage(), {
      getCurrentSnapshot: () => snapshotWithActivePrompt(null),
      onFinish,
    });

    expect(onFinish).toHaveBeenCalledExactlyOnceWith('No credits remain');
    expect(acpChatSessionActions.setMessages).toHaveBeenCalledWith(
      SESSION_ID,
      expect.arrayContaining([expect.objectContaining({ role: 'assistant' })])
    );
  });

  it('clears a pending cancellation barrier when the original prompt settles', async () => {
    vi.mocked(acpChatSessionActions.clearPromptCancellation).mockReturnValueOnce(
      snapshotWithActivePrompt(null)
    );
    const onFinish = vi.fn();

    await acpChatSessionController.submitMessage(SESSION_ID, userMessage(), {
      getCurrentSnapshot: () => snapshotWithActivePrompt(null),
      onFinish,
    });

    expect(acpChatSessionActions.clearPromptCancellation).toHaveBeenCalledWith(
      SESSION_ID,
      expect.any(String)
    );
    expect(acpChatSessionActions.finishPromptAttemptIfCurrent).not.toHaveBeenCalled();
    expect(onFinish).not.toHaveBeenCalled();
  });

  it('marks a closed ACP connection as an interrupted prompt', async () => {
    vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue({
      ...snapshotWithActivePrompt(null),
      session: loadedSession(),
    });
    vi.mocked(acpPromptSession).mockRejectedValue(new Error('ACP connection closed'));
    const onFinish = vi.fn();

    await acpChatSessionController.submitMessage(SESSION_ID, userMessage(), {
      getCurrentSnapshot: () => snapshotWithActivePrompt(null),
      onFinish,
    });

    expect(acpChatSessionActions.finishPromptAttemptIfCurrent).toHaveBeenCalledWith(
      SESSION_ID,
      expect.any(String),
      {
        message: 'Submit error: ACP connection closed',
        connectionLost: true,
      }
    );
    expect(window.electron.setWakelockActive).toHaveBeenNthCalledWith(1, SESSION_ID, true);
    expect(window.electron.setWakelockActive).toHaveBeenNthCalledWith(2, SESSION_ID, false);
    expect(window.electron.setSessionRecoveryActive).toHaveBeenCalledTimes(1);
    expect(window.electron.setSessionRecoveryActive).toHaveBeenCalledWith(SESSION_ID, '/tmp', true);
    expect(onFinish).toHaveBeenCalledWith('Submit error: ACP connection closed');
  });

  it('offers restore when the backend refuses a prompt to an archived session', async () => {
    vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue({
      ...snapshotWithActivePrompt(null),
      session: loadedSession(),
    });
    vi.mocked(acpPromptSession).mockRejectedValue({
      code: -32600,
      message: `session ${SESSION_ID} is archived; restore it to continue`,
      data: {
        reason: 'session_archived',
        message: `session ${SESSION_ID} is archived; restore it to continue`,
        sessionId: SESSION_ID,
      },
    });
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => {});
    const onFinish = vi.fn();

    await acpChatSessionController.submitMessage(SESSION_ID, userMessage(), {
      getCurrentSnapshot: () => snapshotWithActivePrompt(null),
      onFinish,
    });

    expect(acpChatSessionActions.finishPromptAttemptIfCurrent).toHaveBeenCalledWith(
      SESSION_ID,
      expect.any(String),
      {
        message: 'This chat is archived. Restore it to continue.',
        connectionLost: false,
        recovery: 'restore',
      }
    );
    expect(onFinish).toHaveBeenCalledWith('This chat is archived. Restore it to continue.');
    expect(consoleError).not.toHaveBeenCalled();
    consoleError.mockRestore();
  });

  it.each([
    {
      name: 'another connection to this server',
      error: {
        code: -32600,
        message: 'Invalid request',
        data: `session ${SESSION_ID} already has a prompt running on another connection to this server`,
      },
    },
    {
      name: 'the turn lease of another process',
      error: {
        code: -32603,
        message: 'Internal error',
        data: `Error getting agent reply: session ${SESSION_ID} already has an active turn in another Gosling process or window`,
      },
    },
  ])(
    'returns the rejected text to the composer when $name is running a turn',
    async ({ error }) => {
      const earlier: Message = {
        id: 'earlier',
        role: 'assistant',
        created: 1,
        content: [{ type: 'text', text: 'Earlier reply' }],
        metadata: { userVisible: true, agentVisible: true },
      };
      vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue({
        ...snapshotWithActivePrompt(null),
        session: loadedSession(),
        messages: [earlier, userMessage()],
      });
      vi.mocked(acpPromptSession).mockRejectedValue(error);
      const consoleError = vi.spyOn(console, 'error').mockImplementation(() => {});
      const onFinish = vi.fn();

      await acpChatSessionController.submitMessage(SESSION_ID, userMessage(), {
        getCurrentSnapshot: () => snapshotWithActivePrompt(null),
        onFinish,
      });

      expect(acpChatSessionActions.setMessages).toHaveBeenCalledWith(SESSION_ID, [earlier]);
      expect(acpChatSessionActions.finishPromptAttemptIfCurrent).toHaveBeenCalledWith(
        SESSION_ID,
        expect.any(String),
        {
          message: 'This chat is busy in another window. Your message was kept.',
          connectionLost: false,
          recovery: 'busy',
          draft: 'Hello',
        }
      );
      expect(consoleError).not.toHaveBeenCalled();
      consoleError.mockRestore();
    }
  );

  it('keeps a rejected message with images in the thread instead of dropping them', async () => {
    const withImage: Message & { id: string } = {
      ...userMessage(),
      content: [
        { type: 'text', text: 'Hello' },
        { type: 'image', data: 'AAAA', mimeType: 'image/png' },
      ],
    };
    vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue({
      ...snapshotWithActivePrompt(null),
      session: loadedSession(),
      messages: [withImage],
    });
    vi.mocked(acpPromptSession).mockRejectedValue({
      code: -32600,
      message: 'Invalid request',
      data: `session ${SESSION_ID} already has a prompt running on another connection to this server`,
    });

    await acpChatSessionController.submitMessage(SESSION_ID, withImage, {
      getCurrentSnapshot: () => snapshotWithActivePrompt(null),
      onFinish: vi.fn(),
    });

    expect(acpChatSessionActions.setMessages).not.toHaveBeenCalled();
    expect(acpChatSessionActions.finishPromptAttemptIfCurrent).toHaveBeenCalledWith(
      SESSION_ID,
      expect.any(String),
      {
        message: 'This chat is busy in another window. Your message was kept.',
        connectionLost: false,
        recovery: 'busy',
      }
    );
  });

  it('clears the recovery marker after a terminal prompt result', async () => {
    vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue({
      ...snapshotWithActivePrompt(null),
      session: loadedSession(),
    });

    await acpChatSessionController.submitMessage(SESSION_ID, userMessage(), {
      getCurrentSnapshot: () => snapshotWithActivePrompt(null),
      onFinish: vi.fn(),
    });

    expect(window.electron.setSessionRecoveryActive).toHaveBeenNthCalledWith(
      1,
      SESSION_ID,
      '/tmp',
      true
    );
    expect(window.electron.setSessionRecoveryActive).toHaveBeenNthCalledWith(
      2,
      SESSION_ID,
      '/tmp',
      false
    );
  });

  it('rejects while a cancellation barrier is pending', async () => {
    vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue({
      ...snapshotWithActivePrompt(null),
      pendingCancelPromptAttemptId: 'attempt-1',
    });

    await expect(
      acpChatSessionController.submitMessage(SESSION_ID, userMessage(), {
        getCurrentSnapshot: () => snapshotWithActivePrompt(null),
        onFinish: vi.fn(),
      })
    ).rejects.toThrow('Cannot submit while prompt cancellation is pending');

    expect(acpChatSessionActions.startPromptAttempt).not.toHaveBeenCalled();
    expect(acpPromptSession).not.toHaveBeenCalled();
  });
});

describe('acpChatSessionController.updateMessage', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(acpTruncateSessionConversation).mockResolvedValue(undefined as never);
    vi.mocked(acpPromptSession).mockResolvedValue({ stopReason: 'end_turn' } as never);
    vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue(snapshotWithActivePrompt(null));
    vi.mocked(acpChatSessionActions.waitForPromptCancellation).mockResolvedValue(undefined);
  });

  it('preserves messages before the selected ID when timestamps coincide', async () => {
    const edited = userMessage();
    const earlier = { ...edited, id: 'earlier' };
    const later = { ...edited, id: 'later' };
    const current = { ...snapshotWithActivePrompt(null), messages: [earlier, edited, later] };
    await acpChatSessionController.updateMessage(SESSION_ID, edited.id, 'Updated', 'edit', {
      getCurrentSnapshot: () => current,
      onFinish: vi.fn(),
    });
    expect(acpTruncateSessionConversation).toHaveBeenCalledWith(SESSION_ID, edited.id);
    expect(acpChatSessionActions.setMessages).toHaveBeenCalledWith(SESSION_ID, [
      earlier,
      expect.objectContaining({ content: [{ type: 'text', text: 'Updated' }] }),
    ]);
  });

  it('reconciles backend history after a lost truncate response without resubmitting', async () => {
    vi.mocked(acpTruncateSessionConversation).mockRejectedValueOnce(new Error('response lost'));
    vi.mocked(getAcpConnectionGeneration).mockReturnValue(1);
    vi.mocked(acpLoadSession).mockResolvedValue(mockLoadResult());
    vi.mocked(acpListSessionArtifacts).mockResolvedValue([]);
    vi.mocked(sessionInfoToSession).mockReturnValue(loadedSession());
    vi.mocked(refreshAcpSessionPlan).mockResolvedValue(undefined);
    const existing = userMessage();
    const current = { ...snapshotWithActivePrompt(null), messages: [existing] };
    await expect(
      acpChatSessionController.updateMessage(SESSION_ID, existing.id, 'Updated', 'edit', {
        getCurrentSnapshot: () => current,
        onFinish: vi.fn(),
      })
    ).rejects.toThrow('response lost');
    expect(acpLoadSession).toHaveBeenCalledWith(SESSION_ID);
    expect(acpChatSessionActions.finishSessionLoad).toHaveBeenCalled();
    expect(acpTruncateSessionConversation).toHaveBeenCalledTimes(1);
    expect(acpPromptSession).not.toHaveBeenCalled();
  });

  it('rejects edits before truncating while cancellation is pending', async () => {
    vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue({
      ...snapshotWithActivePrompt(null),
      pendingCancelPromptAttemptId: 'attempt-1',
    });
    const existingMessage = userMessage();
    const currentSnapshot: AcpChatSessionSnapshot = {
      ...snapshotWithActivePrompt(null),
      messages: [existingMessage],
    };

    await expect(
      acpChatSessionController.updateMessage(SESSION_ID, existingMessage.id, 'Updated', 'edit', {
        getCurrentSnapshot: () => currentSnapshot,
        onFinish: vi.fn(),
      })
    ).rejects.toThrow('Cannot submit while prompt cancellation is pending');

    expect(acpChatSessionActions.setChatState).not.toHaveBeenCalledWith(
      SESSION_ID,
      ChatState.Thinking
    );
    expect(acpTruncateSessionConversation).not.toHaveBeenCalled();
    expect(acpChatSessionActions.setMessages).not.toHaveBeenCalled();
    expect(acpPromptSession).not.toHaveBeenCalled();
  });

  it('ignores edits before truncating while a prompt is active', async () => {
    vi.mocked(acpChatSessionStore.getSnapshot).mockReturnValue(
      snapshotWithActivePrompt('attempt-1')
    );
    const existingMessage = userMessage();
    const currentSnapshot: AcpChatSessionSnapshot = {
      ...snapshotWithActivePrompt('attempt-1'),
      messages: [existingMessage],
    };

    await expect(
      acpChatSessionController.updateMessage(SESSION_ID, existingMessage.id, 'Updated', 'edit', {
        getCurrentSnapshot: () => currentSnapshot,
        onFinish: vi.fn(),
      })
    ).resolves.toBeUndefined();

    expect(acpChatSessionActions.setChatState).not.toHaveBeenCalledWith(
      SESSION_ID,
      ChatState.Thinking
    );
    expect(acpTruncateSessionConversation).not.toHaveBeenCalled();
    expect(acpChatSessionActions.setMessages).not.toHaveBeenCalled();
    expect(acpPromptSession).not.toHaveBeenCalled();
  });

  it('waits for pending tool permission cancellation before truncating and rerunning', async () => {
    const existingMessage = userMessage();
    const permissionMessage = pendingToolPermissionMessage();
    const activeSnapshot: AcpChatSessionSnapshot = {
      ...snapshotWithActivePrompt('attempt-1'),
      chatState: ChatState.WaitingForUserInput,
      messages: [existingMessage, permissionMessage],
    };
    let storedSnapshot = activeSnapshot;
    vi.mocked(acpChatSessionStore.getSnapshot).mockImplementation(() => storedSnapshot);
    vi.mocked(acpChatSessionActions.startPromptCancellation).mockReturnValue({
      ...activeSnapshot,
      activePromptAttemptId: null,
      pendingCancelPromptAttemptId: 'attempt-1',
    });
    vi.mocked(acpCancelPrompt).mockResolvedValue(undefined);

    let resolvePromptCancellation: () => void;
    const promptCancellationSettled = new Promise<void>((resolve) => {
      resolvePromptCancellation = resolve;
    });
    vi.mocked(acpChatSessionActions.waitForPromptCancellation).mockReturnValue(
      promptCancellationSettled
    );

    const updatePromise = acpChatSessionController.updateMessage(
      SESSION_ID,
      existingMessage.id,
      'Updated',
      'edit',
      {
        getCurrentSnapshot: () => activeSnapshot,
        onFinish: vi.fn(),
      }
    );

    await Promise.resolve();
    await Promise.resolve();

    expect(acpCancelPrompt).toHaveBeenCalledWith(SESSION_ID);
    expect(acpChatSessionActions.waitForPromptCancellation).toHaveBeenCalledWith(
      SESSION_ID,
      'attempt-1'
    );
    expect(acpTruncateSessionConversation).not.toHaveBeenCalled();
    expect(acpPromptSession).not.toHaveBeenCalled();

    storedSnapshot = {
      ...snapshotWithActivePrompt(null),
      messages: [existingMessage, permissionMessage],
    };
    resolvePromptCancellation!();
    await updatePromise;

    expect(acpTruncateSessionConversation).toHaveBeenCalledWith(SESSION_ID, existingMessage.id);
    expect(acpPromptSession).toHaveBeenCalled();
    expect(acpChatSessionActions.clearPromptCancellation).not.toHaveBeenCalledWith(
      SESSION_ID,
      'attempt-1'
    );
  });
});

describe('handoffSession', () => {
  function listenOnce(): Promise<CustomEvent> {
    return new Promise((resolve) => {
      window.addEventListener(
        AppEvents.SESSION_HANDED_OFF,
        (event) => resolve(event as CustomEvent),
        { once: true }
      );
    });
  }

  it('starts the new session with a continuation prompt, not a duplicate checkpoint', async () => {
    vi.mocked(acpHandoffSession).mockResolvedValue({
      sessionId: 'new-session',
      continuationPrompt: 'Continue from the saved session checkpoint.',
    });

    const eventPromise = listenOnce();
    const result = await acpChatSessionController.handoffSession(SESSION_ID);
    const event = await eventPromise;

    expect(result).toBeUndefined();
    expect(event.detail).toEqual({
      newSessionId: 'new-session',
      shouldStartAgent: true,
      initialMessage: 'Continue from the saved session checkpoint.',
    });
  });
});
