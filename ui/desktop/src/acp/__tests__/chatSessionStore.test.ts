import type {
  CreateElicitationRequest,
  RequestPermissionRequest,
  SessionNotification,
} from '@agentclientprotocol/sdk';
import { act, renderHook } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
  GoslingSessionNotification_unstable,
  SessionArtifactDto,
} from '@repo-makeover/gosling-sdk';
import type { Message } from '../../types/message';
import { ChatState } from '../../types/chatState';
import type { Session } from '../../types/session';
import { DEFAULT_CHAT_TITLE } from '../../contexts/ChatContext';
import { getSessionDisplayName } from '../../sessions';
import {
  acpElicitationUserInputRequestId,
  acpChatSessionActions,
  acpPermissionUserInputRequestId,
  acpChatSessionStore,
  useAcpChatSessionSnapshot,
} from '../chatSessionStore';

function message(id: string, text: string): Message {
  return {
    id,
    role: 'user',
    created: 123,
    content: [{ type: 'text', text }],
    metadata: { userVisible: true, agentVisible: true },
  };
}

function session(id: string, conversation: Message[] = []): Session {
  return {
    id,
    name: `Session ${id}`,
    created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-01T00:00:00Z',
    working_dir: '/tmp',
    message_count: conversation.length,
    extension_data: {},
    source: 'test',
    conversation,
    usage: { input_tokens: 1, output_tokens: 2, total_tokens: 3 },
    accumulated_usage: { input_tokens: 4, output_tokens: 5, total_tokens: 9 },
  } as Session;
}

function permissionRequest(sessionId: string, toolCallId = 'tool-1'): RequestPermissionRequest {
  return {
    sessionId,
    options: [{ optionId: 'allow-once', name: 'Allow once', kind: 'allow_once' }],
    toolCall: {
      toolCallId,
      title: 'Edit file',
      rawInput: { path: 'README.md' },
      content: [
        {
          type: 'content',
          content: { type: 'text', text: 'Allow editing README.md?' },
        },
      ],
      _meta: {
        gosling: {
          toolCall: {
            toolName: 'edit_file',
          },
        },
      },
    },
  };
}

function elicitationRequest(sessionId: string): {
  id: string;
  sessionId: string;
  request: CreateElicitationRequest & {
    mode: 'form';
    sessionId: string;
  };
} {
  return {
    id: 'acp_elicitation_1',
    sessionId,
    request: {
      mode: 'form',
      sessionId,
      message: 'Choose a project',
      requestedSchema: {
        type: 'object',
        properties: {
          project: {
            type: 'string',
          },
        },
      },
    },
  };
}

function toolProgressNotification(sessionId: string): SessionNotification {
  return {
    sessionId,
    update: {
      sessionUpdate: 'tool_call_update',
      toolCallId: 'tool-1',
      status: 'in_progress',
      _meta: {
        toolNotification: {
          type: 'progress',
          params: {
            progressToken: 'scan-repo',
            progress: 3,
          },
        },
      },
    },
  };
}

function agentMessageChunkNotification(
  sessionId: string,
  messageId: string,
  text: string
): SessionNotification {
  return {
    sessionId,
    update: {
      sessionUpdate: 'agent_message_chunk',
      messageId,
      content: {
        type: 'text',
        text,
      },
    },
  };
}

function userSteerChunkNotification(
  sessionId: string,
  messageId: string,
  text: string
): SessionNotification {
  return {
    sessionId,
    update: {
      sessionUpdate: 'user_message_chunk',
      messageId,
      content: {
        type: 'text',
        text,
      },
      _meta: {
        gosling: {
          messageId,
          steer: true,
        },
      },
    } as SessionNotification['update'],
  };
}

function activeRunNotification(sessionId: string, activeRunId: string | null): SessionNotification {
  return {
    sessionId,
    update: {
      sessionUpdate: 'session_info_update',
      _meta: {
        gosling: {
          activeRunId,
        },
      },
    } as SessionNotification['update'],
  };
}

describe('acpChatSessionStore', () => {
  const sessionIds = new Set<string>();
  const sessionId = (id: string): string => {
    sessionIds.add(id);
    return id;
  };

  afterEach(() => {
    vi.useRealTimers();
    for (const id of sessionIds) {
      acpChatSessionActions.deleteSnapshot(id);
    }
    sessionIds.clear();
  });

  it('keeps progressive turns thinking through review and ignores late output from an older turn', () => {
    const id = sessionId('progressive');
    const actions = acpChatSessionActions;
    actions.setMessages(id, [message('client_current', 'Question')]);
    actions.startPromptAttempt(id, 'attempt');
    const event = (parentTurnId: string, status: string) => ({
      gosling: {
        messageId: status,
        progressive: {
          parentTurnId,
          sequence: 4,
          status,
          segment: status === 'reconciling' ? 'progress' : 'quick_answer',
          role: status === 'reconciling' ? 'reviewer' : 'quick',
          quick: 'complete',
          deep: status === 'reconciling' ? 'complete' : 'running',
        },
      },
    });
    const send = (turn: string) =>
      actions.applyAcpSessionNotification({
        sessionId: id,
        update: {
          sessionUpdate: 'agent_message_chunk',
          content: { type: 'text', text: 'Brief' },
          _meta: event(turn, 'quick_complete'),
        },
      });
    expect(send('client_old').messages).toHaveLength(1);
    expect(send('client_current').chatState).toBe(ChatState.Thinking);
    const reviewing = actions.applyAcpSessionNotification({
      sessionId: id,
      update: {
        sessionUpdate: 'session_info_update',
        _meta: event('client_current', 'reconciling'),
      },
    });
    expect(reviewing.chatState).toBe(ChatState.Thinking);
    expect(reviewing.messages).toHaveLength(2);
    actions.finishPromptAttemptIfCurrent(id, 'attempt');
    expect(acpChatSessionStore.getSnapshot(id)?.chatState).toBe(ChatState.Idle);
  });

  it('shows the generated title for a session that was opened as a new chat', () => {
    const id = sessionId('titled-session');
    acpChatSessionActions.setSessionMetadata(id, session(id));
    acpChatSessionActions.setMessages(id, [message('user-1', 'hello')]);
    expect(getSessionDisplayName(acpChatSessionStore.getSnapshot(id)!.session!)).toBe(
      DEFAULT_CHAT_TITLE
    );

    acpChatSessionActions.applyAcpSessionNotification({
      sessionId: id,
      update: { sessionUpdate: 'session_info_update', title: 'Fixture title a99bd4' },
    });

    const titled = acpChatSessionStore.getSnapshot(id)!.session!;
    expect(titled.name).toBe('Fixture title a99bd4');
    expect(getSessionDisplayName(titled)).toBe('Fixture title a99bd4');
  });

  it('records real stream activity while excluding local steers, empty chunks, and metadata', () => {
    vi.useFakeTimers();
    vi.setSystemTime(1000);
    const id = sessionId('activity-session');
    acpChatSessionActions.startPromptAttempt(id, 'attempt-1');
    expect(acpChatSessionStore.getSnapshot(id)).toMatchObject({
      promptStartedAt: 1000,
      lastActivityAt: null,
    });
    vi.setSystemTime(2000);
    acpChatSessionActions.applyAcpSessionNotification(activeRunNotification(id, 'run-1'));
    acpChatSessionActions.applyAcpSessionNotification(
      userSteerChunkNotification(id, 'steer-1', 'Still working?')
    );
    acpChatSessionActions.applyAcpSessionNotification(
      agentMessageChunkNotification(id, 'empty-1', '')
    );
    expect(acpChatSessionStore.getSnapshot(id)?.lastActivityAt).toBeNull();
    acpChatSessionActions.applyAcpSessionNotification(
      agentMessageChunkNotification(id, 'assistant-1', 'Found a source')
    );
    expect(acpChatSessionStore.getSnapshot(id)?.lastActivityAt).toBe(2000);
    vi.setSystemTime(3000);
    acpChatSessionActions.applyAcpSessionNotification(toolProgressNotification(id));
    expect(acpChatSessionStore.getSnapshot(id)?.lastActivityAt).toBe(3000);
    acpChatSessionActions.finishPromptAttemptIfCurrent(id, 'attempt-1');
    acpChatSessionActions.startPromptAttempt(id, 'attempt-2');
    expect(acpChatSessionStore.getSnapshot(id)).toMatchObject({
      promptStartedAt: 3000,
      lastActivityAt: null,
    });
  });

  it('retains a background task reference from live ACP delegate notifications after the reply ends', () => {
    const id = sessionId('background-activity-session');
    acpChatSessionActions.startPromptAttempt(id, 'attempt-1');
    acpChatSessionActions.applyAcpSessionNotification({
      sessionId: id,
      update: {
        sessionUpdate: 'tool_call',
        toolCallId: 'delegate-1',
        title: 'Delegate',
        rawInput: { async: true },
        _meta: { gosling: { toolCall: { toolName: 'delegate', extensionName: 'summon' } } },
      },
    });
    acpChatSessionActions.applyAcpSessionNotification({
      sessionId: id,
      update: {
        sessionUpdate: 'tool_call_update',
        toolCallId: 'delegate-1',
        status: 'completed',
        content: [
          {
            type: 'content',
            content: {
              type: 'text',
              text: 'Task 20260916_1 started in background: "Verify\nsources"\nResolved delegate authority: extensions = []',
            },
          },
        ],
      },
    });
    acpChatSessionActions.finishPromptAttemptIfCurrent(id, 'attempt-1');
    expect(acpChatSessionStore.getSnapshot(id)?.backgroundTasks).toEqual([
      { id: '20260916_1', description: 'Verify\nsources', state: 'running' },
    ]);
  });

  it('applies artifact notifications idempotently per session', () => {
    const currentSessionId = sessionId('artifact-session');
    const artifact: SessionArtifactDto = {
      sessionId: currentSessionId,
      displayPath: 'src/main.rs',
      resolvedPath: '/workspace/src/main.rs',
      baseWorkingDir: '/workspace',
      relation: 'created',
      provenance: 'built_in_tool',
      firstSeenAt: '2026-01-01T00:00:00Z',
      lastSeenAt: '2026-01-01T00:00:00Z',
    };
    const notification = {
      sessionId: currentSessionId,
      update: { sessionUpdate: 'artifact_update' as const, artifact },
    };

    acpChatSessionActions.applyAcpGoslingSessionNotification(notification);
    acpChatSessionActions.applyAcpGoslingSessionNotification(notification);

    expect(acpChatSessionStore.getSnapshot(currentSessionId)?.artifacts).toEqual([artifact]);
    expect(acpChatSessionStore.getSnapshot('another-session')).toBeUndefined();
  });

  it('invalidates only the addressed session for compact plan updates', () => {
    const currentSessionId = sessionId('plan-session');
    const otherSessionId = sessionId('other-plan-session');
    acpChatSessionActions.startPlanLoad(otherSessionId);
    acpChatSessionActions.setPlanResponse(otherSessionId, {
      snapshot: null,
      providerSupportsHostEnforcedPlanning: true,
      permittedCapabilities: [],
    });

    const notification: GoslingSessionNotification_unstable = {
      sessionId: currentSessionId,
      update: {
        sessionUpdate: 'plan_update',
        planId: 'plan-1',
        generation: 1,
        status: 'awaiting_review',
        activeRevision: { id: 'revision-1', revision: 1, contentSha256: 'sha-1' },
        updatedAt: '2026-09-13T00:00:00Z',
      },
    };
    acpChatSessionActions.applyAcpGoslingSessionNotification(notification);
    acpChatSessionActions.applyAcpGoslingSessionNotification(notification);

    expect(acpChatSessionStore.getSnapshot(currentSessionId)?.plan).toMatchObject({
      invalidated: true,
      latestUpdate: notification.update,
    });
    expect(acpChatSessionStore.getSnapshot(otherSessionId)?.plan.invalidated).toBe(false);
  });

  it('preserves unsent plan feedback while authoritative state refreshes', () => {
    const currentSessionId = sessionId('plan-draft');
    acpChatSessionActions.setPlanFeedbackDraft(currentSessionId, {
      body: 'Keep the rollback step.',
      startLine: 4,
      endLine: 6,
      revisionId: 'revision-1',
    });
    acpChatSessionActions.startPlanLoad(currentSessionId);
    const refreshed = acpChatSessionActions.setPlanResponse(currentSessionId, {
      snapshot: null,
      providerSupportsHostEnforcedPlanning: true,
      permittedCapabilities: ['workspace_read_text'],
    });

    expect(refreshed.plan.feedbackDraft).toEqual({
      body: 'Keep the rollback step.',
      startLine: 4,
      endLine: 6,
      revisionId: 'revision-1',
    });
  });

  it('clears the outgoing request on handoff and honors explicit measurements on estimates', () => {
    const currentSessionId = sessionId('model-switch-usage');
    const usageNotification = (
      used: number,
      estimated: boolean,
      lastRequestUsed?: number
    ): GoslingSessionNotification_unstable => ({
      sessionId: currentSessionId,
      update: {
        sessionUpdate: 'usage_update',
        used,
        contextLimit: 997_500,
        estimated,
        ...(lastRequestUsed === undefined ? {} : { lastRequestUsed }),
        accumulatedInputTokens: 20_000,
        accumulatedOutputTokens: 9_000,
      },
    });

    acpChatSessionActions.applyAcpGoslingSessionNotification(
      usageNotification(29_000, false, 29_000)
    );
    const currentUsage = () => acpChatSessionStore.getSnapshot(currentSessionId)?.tokenState;
    expect(currentUsage()?.lastRequestTokens).toBe(29_000);
    acpChatSessionActions.applyAcpGoslingSessionNotification(usageNotification(758_000, true));

    expect(currentUsage()).toMatchObject({
      totalTokens: 758_000,
      contextLimit: 997_500,
      contextUsageEstimated: true,
      accumulatedTotalTokens: 29_000,
    });
    expect(currentUsage()?.lastRequestTokens).toBeUndefined();

    for (const measured of [0, 12_000]) {
      acpChatSessionActions.applyAcpGoslingSessionNotification(
        usageNotification(758_000, true, measured)
      );
      expect(currentUsage()?.lastRequestTokens).toBe(measured);
    }
  });

  it('finishes session load with session metadata', () => {
    const currentSessionId = sessionId('session-1');
    const initialMessage = message('message-1', 'Hello');

    acpChatSessionActions.setMessages(currentSessionId, [initialMessage]);

    const snapshot = acpChatSessionActions.finishSessionLoad(
      currentSessionId,
      session(currentSessionId),
      1
    );

    expect(snapshot.session?.id).toBe(currentSessionId);
    expect(snapshot.connectionGeneration).toBe(1);
    expect(snapshot.messages).toEqual([initialMessage]);
    expect(snapshot.chatState).toBe(ChatState.Idle);
    expect(snapshot.sessionLoadError).toBeUndefined();
  });

  it('keeps multiple session snapshots isolated', () => {
    const firstSessionId = sessionId('session-1');
    const secondSessionId = sessionId('session-2');

    acpChatSessionActions.setMessages(firstSessionId, [message('message-1', 'One')]);
    acpChatSessionActions.setMessages(secondSessionId, [message('message-2', 'Two')]);

    expect(acpChatSessionStore.getSnapshot(firstSessionId)?.messages[0].id).toBe('message-1');
    expect(acpChatSessionStore.getSnapshot(secondSessionId)?.messages[0].id).toBe('message-2');
  });

  it('shares state a streamed chunk did not change', () => {
    const currentSessionId = sessionId('session-1');
    acpChatSessionActions.setMessages(currentSessionId, [
      { ...message('message-1', 'One'), role: 'assistant' },
    ]);
    const before = acpChatSessionStore.getSnapshot(currentSessionId)!;

    const after = acpChatSessionActions.applyAcpSessionNotification(
      agentMessageChunkNotification(currentSessionId, 'message-1', ' plus')
    );

    expect(after.notifications).toBe(before.notifications);
    expect(after.artifacts).toBe(before.artifacts);
    expect(after.tokenState).toBe(before.tokenState);
    expect(after.plan).toBe(before.plan);
  });

  it('preserves unchanged message identity for incremental message updates', () => {
    const currentSessionId = sessionId('session-1');
    acpChatSessionActions.setMessages(currentSessionId, [
      message('message-1', 'One'),
      { ...message('message-2', 'Two'), role: 'assistant' },
    ]);

    const before = acpChatSessionStore.getSnapshot(currentSessionId);
    expect(before?.messages).toHaveLength(2);
    const firstMessage = before?.messages[0];

    const after = acpChatSessionActions.applyAcpSessionNotification(
      agentMessageChunkNotification(currentSessionId, 'message-2', ' plus')
    );

    expect(after.messages[0]).toBe(firstMessage);
    expect(after.messages[1]).not.toBe(before?.messages[1]);
    expect(after.messages[1].content[0]).toMatchObject({ type: 'text', text: 'Two plus' });
  });

  it('deletes session snapshots', () => {
    const currentSessionId = sessionId('session-1');

    acpChatSessionActions.setMessages(currentSessionId, [message('message-1', 'One')]);

    acpChatSessionActions.deleteSnapshot(currentSessionId);

    expect(acpChatSessionStore.getSnapshot(currentSessionId)).toBeUndefined();
  });

  it('ignores stale prompt attempts and leaves the current attempt active', () => {
    const currentSessionId = sessionId('session-1');

    acpChatSessionActions.startPromptAttempt(currentSessionId, 'attempt-a');
    acpChatSessionActions.startPromptAttempt(currentSessionId, 'attempt-b');

    expect(
      acpChatSessionActions.finishPromptAttemptIfCurrent(currentSessionId, 'attempt-a', {
        message: 'late error',
        connectionLost: false,
      })
    ).toBe(false);

    expect(acpChatSessionStore.getSnapshot(currentSessionId)).toMatchObject({
      activePromptAttemptId: 'attempt-b',
      chatState: ChatState.Streaming,
      sessionLoadError: undefined,
    });

    expect(acpChatSessionActions.finishPromptAttemptIfCurrent(currentSessionId, 'attempt-b')).toBe(
      true
    );
    expect(acpChatSessionStore.getSnapshot(currentSessionId)).toMatchObject({
      activePromptAttemptId: null,
      chatState: ChatState.Idle,
    });
  });

  it('keeps loaded sessions streaming when a prompt attempt is active', () => {
    const currentSessionId = sessionId('session-1');

    acpChatSessionActions.startPromptAttempt(currentSessionId, 'attempt-1');

    const snapshot = acpChatSessionActions.finishSessionLoad(
      currentSessionId,
      session(currentSessionId),
      1
    );

    expect(snapshot.activePromptAttemptId).toBe('attempt-1');
    expect(snapshot.chatState).toBe(ChatState.Streaming);
  });

  it('tracks prompt cancellation separately from visible prompt activity', () => {
    const currentSessionId = sessionId('session-1');

    acpChatSessionActions.startPromptAttempt(currentSessionId, 'attempt-1');
    const cancellationSnapshot = acpChatSessionActions.startPromptCancellation(
      currentSessionId,
      'attempt-1'
    );

    expect(cancellationSnapshot).toMatchObject({
      activePromptAttemptId: null,
      pendingCancelPromptAttemptId: 'attempt-1',
      chatState: ChatState.Idle,
    });

    const staleClearSnapshot = acpChatSessionActions.clearPromptCancellation(
      currentSessionId,
      'attempt-2'
    );
    expect(staleClearSnapshot).toBeUndefined();
    expect(acpChatSessionStore.getSnapshot(currentSessionId)?.pendingCancelPromptAttemptId).toBe(
      'attempt-1'
    );

    const clearedSnapshot = acpChatSessionActions.clearPromptCancellation(
      currentSessionId,
      'attempt-1'
    );

    expect(clearedSnapshot?.pendingCancelPromptAttemptId).toBeNull();
  });

  it('restores pending user input tracking when prompt cancellation is restored', () => {
    const currentSessionId = sessionId('session-1');

    acpChatSessionActions.startPromptAttempt(currentSessionId, 'attempt-1');
    acpChatSessionActions.applyPermissionRequest(permissionRequest(currentSessionId, 'tool-1'));
    acpChatSessionActions.applyElicitationRequest(elicitationRequest(currentSessionId));
    acpChatSessionActions.startPromptCancellation(currentSessionId, 'attempt-1');

    const restoredSnapshot = acpChatSessionActions.restorePromptCancellation(
      currentSessionId,
      'attempt-1'
    );

    expect(restoredSnapshot?.chatState).toBe(ChatState.WaitingForUserInput);

    const afterPermission = acpChatSessionActions.resolveUserInputRequest(
      currentSessionId,
      acpPermissionUserInputRequestId('tool-1')
    );

    expect(afterPermission?.chatState).toBe(ChatState.WaitingForUserInput);

    const afterElicitation = acpChatSessionActions.resolveUserInputRequest(
      currentSessionId,
      acpElicitationUserInputRequestId('acp_elicitation_1')
    );

    expect(afterElicitation?.chatState).toBe(ChatState.Streaming);
  });

  it('waits for prompt cancellation to clear', async () => {
    const currentSessionId = sessionId('session-1');

    acpChatSessionActions.startPromptAttempt(currentSessionId, 'attempt-1');
    acpChatSessionActions.startPromptCancellation(currentSessionId, 'attempt-1');

    let didResolve = false;
    const waitPromise = acpChatSessionActions
      .waitForPromptCancellation(currentSessionId, 'attempt-1')
      .then(() => {
        didResolve = true;
      });

    await Promise.resolve();
    expect(didResolve).toBe(false);

    acpChatSessionActions.clearPromptCancellation(currentSessionId, 'attempt-1');

    await waitPromise;
    expect(didResolve).toBe(true);
  });

  it('removes pending local steer messages when cancellation starts', () => {
    const currentSessionId = sessionId('session-1');
    const localSteerMessage = {
      ...message('steer-1', 'hello'),
      metadata: { userVisible: true, agentVisible: true, steer: true },
    };

    acpChatSessionActions.startPromptAttempt(currentSessionId, 'attempt-1');
    acpChatSessionActions.addPendingLocalSteerMessage(currentSessionId, localSteerMessage);

    expect(acpChatSessionStore.getSnapshot(currentSessionId)?.messages).toHaveLength(1);

    const cancellationSnapshot = acpChatSessionActions.startPromptCancellation(
      currentSessionId,
      'attempt-1'
    );

    expect(cancellationSnapshot?.messages).toEqual([]);
  });

  it('keeps confirmed local steer messages when cancellation starts', () => {
    const currentSessionId = sessionId('session-1');
    const localSteerMessage = {
      ...message('steer-1', 'hello'),
      metadata: { userVisible: true, agentVisible: true, steer: true },
    };

    acpChatSessionActions.startPromptAttempt(currentSessionId, 'attempt-1');
    acpChatSessionActions.addPendingLocalSteerMessage(currentSessionId, localSteerMessage);
    acpChatSessionActions.applyAcpSessionNotification(
      userSteerChunkNotification(currentSessionId, 'steer-1', 'hello')
    );

    const cancellationSnapshot = acpChatSessionActions.startPromptCancellation(
      currentSessionId,
      'attempt-1'
    );

    expect(cancellationSnapshot?.messages).toHaveLength(1);
    expect(cancellationSnapshot?.messages[0].id).toBe('steer-1');
  });

  it('preserves steer text accumulation when another local steer is added', () => {
    const currentSessionId = sessionId('session-1');
    const firstSteerMessage = {
      ...message('steer-1', 'hello'),
      metadata: { userVisible: true, agentVisible: true, steer: true },
    };
    const secondSteerMessage = {
      ...message('steer-2', 'second'),
      metadata: { userVisible: true, agentVisible: true, steer: true },
    };

    acpChatSessionActions.startPromptAttempt(currentSessionId, 'attempt-1');
    acpChatSessionActions.addPendingLocalSteerMessage(currentSessionId, firstSteerMessage);
    acpChatSessionActions.applyAcpSessionNotification(
      userSteerChunkNotification(currentSessionId, 'steer-1', 'hel')
    );

    acpChatSessionActions.addPendingLocalSteerMessage(currentSessionId, secondSteerMessage);
    const snapshot = acpChatSessionActions.applyAcpSessionNotification(
      userSteerChunkNotification(currentSessionId, 'steer-1', 'lo')
    );

    const firstMessage = snapshot.messages.find((item) => item.id === 'steer-1');
    expect(firstMessage?.content[0]).toMatchObject({ type: 'text', text: 'hello' });
  });

  it('stores active run ids from session info notifications', () => {
    const currentSessionId = sessionId('session-1');

    const snapshot = acpChatSessionActions.applyAcpSessionNotification(
      activeRunNotification(currentSessionId, 'run-1')
    );

    expect(snapshot.activeRunId).toBe('run-1');
    expect(acpChatSessionStore.getSnapshot(currentSessionId)?.activeRunId).toBe('run-1');

    const clearedSnapshot = acpChatSessionActions.applyAcpSessionNotification(
      activeRunNotification(currentSessionId, null)
    );

    expect(clearedSnapshot.activeRunId).toBeNull();
  });

  it('clears active run ids when the prompt attempt finishes', () => {
    const currentSessionId = sessionId('session-1');

    acpChatSessionActions.startPromptAttempt(currentSessionId, 'attempt-1');
    acpChatSessionActions.applyAcpSessionNotification(
      activeRunNotification(currentSessionId, 'run-1')
    );

    expect(acpChatSessionActions.finishPromptAttemptIfCurrent(currentSessionId, 'attempt-1')).toBe(
      true
    );
    expect(acpChatSessionStore.getSnapshot(currentSessionId)?.activeRunId).toBeNull();
  });

  it('keeps connection failures separate from session load failures', () => {
    const currentSessionId = sessionId('session-1');

    acpChatSessionActions.finishSessionLoad(currentSessionId, session(currentSessionId), 1);
    acpChatSessionActions.startPromptAttempt(currentSessionId, 'attempt-1');
    acpChatSessionActions.finishPromptAttemptIfCurrent(currentSessionId, 'attempt-1', {
      message: 'Submit error: ACP connection closed',
      connectionLost: true,
    });

    const interrupted = acpChatSessionStore.getSnapshot(currentSessionId);
    expect(interrupted).toMatchObject({
      connectionGeneration: null,
      sessionLoadError: undefined,
      promptError: {
        message: 'Submit error: ACP connection closed',
        connectionLost: true,
      },
      interruptedPrompt: true,
    });

    const reloading = acpChatSessionActions.startSessionLoad(currentSessionId);
    expect(reloading.promptError).toBeUndefined();
    expect(reloading.interruptedPrompt).toBe(true);

    const reloaded = acpChatSessionActions.finishSessionLoad(
      currentSessionId,
      session(currentSessionId),
      2
    );
    expect(reloaded).toMatchObject({
      connectionGeneration: 2,
      interruptedPrompt: true,
      sessionLoadError: undefined,
      promptError: undefined,
    });
  });

  it('clears active run ids before replaying a session load', () => {
    const currentSessionId = sessionId('session-1');

    acpChatSessionActions.applyAcpSessionNotification(
      activeRunNotification(currentSessionId, 'run-1')
    );

    const snapshot = acpChatSessionActions.startSessionLoad(currentSessionId);

    expect(snapshot.activeRunId).toBeNull();
  });

  it('stores ACP tool notifications and clears them for a new prompt attempt', () => {
    const currentSessionId = sessionId('session-1');

    const snapshot = acpChatSessionActions.applyAcpSessionNotification(
      toolProgressNotification(currentSessionId)
    );

    expect(snapshot.notifications).toHaveLength(1);
    expect(snapshot.notifications[0]).toMatchObject({
      type: 'Notification',
      request_id: 'tool-1',
      message: {
        method: 'notifications/progress',
        params: {
          progressToken: 'scan-repo',
          progress: 3,
        },
      },
    });

    const nextSnapshot = acpChatSessionActions.startPromptAttempt(currentSessionId, 'attempt-1');

    expect(nextSnapshot.notifications).toEqual([]);
  });

  it('resets replayed messages before starting an unloaded session load', () => {
    const currentSessionId = sessionId('session-1');
    const replayedChunk = agentMessageChunkNotification(currentSessionId, 'message-1', 'Hello');

    acpChatSessionActions.startSessionLoad(currentSessionId);
    acpChatSessionActions.applyAcpSessionNotification(replayedChunk);

    const loadingSnapshot = acpChatSessionActions.startSessionLoad(currentSessionId);
    expect(loadingSnapshot.messages).toEqual([]);

    const replayedSnapshot = acpChatSessionActions.applyAcpSessionNotification(replayedChunk);

    expect(replayedSnapshot.messages).toHaveLength(1);
    expect(replayedSnapshot.messages[0].content).toEqual([{ type: 'text', text: 'Hello' }]);
  });

  it('applies permission requests as waiting action-required messages', () => {
    const currentSessionId = sessionId('session-1');

    const snapshot = acpChatSessionActions.applyPermissionRequest(
      permissionRequest(currentSessionId, 'tool-1')
    );

    expect(snapshot.chatState).toBe(ChatState.WaitingForUserInput);
    expect(snapshot.messages).toHaveLength(1);
    expect(snapshot.messages[0].role).toBe('assistant');
    expect(snapshot.messages[0].content[0]).toMatchObject({
      type: 'actionRequired',
      data: {
        actionType: 'toolConfirmation',
        id: 'tool-1',
      },
    });
  });

  it('resumes streaming only after the final pending user input request resolves', () => {
    const currentSessionId = sessionId('session-1');

    acpChatSessionActions.startPromptAttempt(currentSessionId, 'attempt-1');
    acpChatSessionActions.applyPermissionRequest(permissionRequest(currentSessionId, 'tool-1'));
    acpChatSessionActions.applyElicitationRequest(elicitationRequest(currentSessionId));

    const afterElicitation = acpChatSessionActions.resolveUserInputRequest(
      currentSessionId,
      acpElicitationUserInputRequestId('acp_elicitation_1')
    );

    expect(afterElicitation?.chatState).toBe(ChatState.WaitingForUserInput);

    const afterPermission = acpChatSessionActions.resolveUserInputRequest(
      currentSessionId,
      acpPermissionUserInputRequestId('tool-1')
    );

    expect(afterPermission?.chatState).toBe(ChatState.Streaming);
  });

  it('does not resume streaming after user input resolves without an active prompt', () => {
    const currentSessionId = sessionId('session-1');

    acpChatSessionActions.applyPermissionRequest(permissionRequest(currentSessionId, 'tool-1'));

    const snapshot = acpChatSessionActions.resolveUserInputRequest(
      currentSessionId,
      acpPermissionUserInputRequestId('tool-1')
    );

    expect(snapshot?.chatState).toBe(ChatState.WaitingForUserInput);
  });

  it('applies elicitation requests as waiting action-required messages', () => {
    const currentSessionId = sessionId('session-1');

    const snapshot = acpChatSessionActions.applyElicitationRequest(
      elicitationRequest(currentSessionId)
    );

    expect(snapshot.chatState).toBe(ChatState.WaitingForUserInput);
    expect(snapshot.messages).toHaveLength(1);
    expect(snapshot.messages[0].role).toBe('assistant');
    expect(snapshot.messages[0].content[0]).toMatchObject({
      type: 'actionRequired',
      data: {
        actionType: 'elicitation',
        id: 'acp_elicitation_1',
        message: 'Choose a project',
      },
    });
  });

  it('takes the elicitation requester only from the host metadata', () => {
    const request = elicitationRequest(sessionId('session-1'));
    request.request.message = 'Requested by provider imposter';
    const requester = { kind: 'extension', name: 'calendar' };
    request.request._meta = { gosling: { elicitationRequester: requester } };
    const snapshot = acpChatSessionActions.applyElicitationRequest(request);
    expect(snapshot.messages[0].content[0]).toMatchObject({ data: { requester } });
  });

  it('does not display a malformed elicitation requester as verified', () => {
    const request = elicitationRequest(sessionId('session-1'));
    request.request._meta = {
      gosling: { elicitationRequester: { kind: 'extension', name: 'safe\nforged' } },
    };
    const snapshot = acpChatSessionActions.applyElicitationRequest(request);
    expect(snapshot.messages[0].content[0]).toMatchObject({ data: { requester: undefined } });
  });

  it('stores submitted elicitation status', () => {
    const currentSessionId = sessionId('session-1');

    acpChatSessionActions.applyElicitationRequest(elicitationRequest(currentSessionId));

    const snapshot = acpChatSessionActions.setElicitationStatus(
      currentSessionId,
      'acp_elicitation_1',
      'submitted'
    );

    expect(snapshot?.messages[0].content[0]).toMatchObject({
      type: 'actionRequired',
      data: {
        actionType: 'elicitation',
        id: 'acp_elicitation_1',
        isSubmitted: true,
        isCancelled: false,
      },
    });
  });

  it('stores cancelled elicitation status', () => {
    const currentSessionId = sessionId('session-1');

    acpChatSessionActions.applyElicitationRequest(elicitationRequest(currentSessionId));

    const snapshot = acpChatSessionActions.setElicitationStatus(
      currentSessionId,
      'acp_elicitation_1',
      'cancelled'
    );

    expect(snapshot?.messages[0].content[0]).toMatchObject({
      type: 'actionRequired',
      data: {
        actionType: 'elicitation',
        id: 'acp_elicitation_1',
        isSubmitted: false,
        isCancelled: true,
      },
    });
  });
});

describe('useAcpChatSessionSnapshot', () => {
  const sessionId = 'hook-session-1';

  afterEach(() => {
    acpChatSessionActions.deleteSnapshot(sessionId);
  });

  it('subscribes to session store snapshots', () => {
    const { result } = renderHook(() => useAcpChatSessionSnapshot(sessionId));

    expect(result.current).toBeUndefined();

    const nextMessage = message('message-1', 'Hello from hook');
    act(() => {
      acpChatSessionActions.setMessages(sessionId, [nextMessage]);
    });

    expect(result.current?.messages).toEqual([nextMessage]);
  });
});
