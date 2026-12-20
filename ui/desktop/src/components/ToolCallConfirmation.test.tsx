import type { RequestPermissionRequest } from '@agentclientprotocol/sdk';
import { fireEvent, render, screen } from '@testing-library/react';
import { describe, it, expect, vi } from 'vitest';
import { requestAcpPermission } from '../acp/permissionRequests';
import { createAcpSessionNotificationAdapter } from '../acp/sessionNotificationAdapter';
import { IntlTestWrapper } from '../i18n/test-utils';
import ToolCallConfirmation, { summarizeArguments } from './ToolCallConfirmation';

vi.mock('../acp/chatSessionStore', () => ({
  acpPermissionUserInputRequestId: (toolCallId: string) => toolCallId,
  acpChatSessionActions: {
    applyPermissionRequest: vi.fn(),
    resolveUserInputRequest: vi.fn(),
  },
}));

it.each([
  ['allow_folder_for_session', 'Allow /docs for this session', 'Always allow /docs'],
  ['allow_always_folder', 'Always allow /docs', 'Allow /docs for this session'],
])('shows the warning and only the offered %s choice', async (optionId, offered, unavailable) => {
  const prompt = 'This folder is outside the current workspace.';
  const request: RequestPermissionRequest = {
    sessionId: 'session-1',
    options: [{ optionId, name: offered, kind: 'allow_always' }],
    toolCall: {
      toolCallId: optionId,
      title: 'Read file',
      content: [{ type: 'content', content: { type: 'text', text: prompt } }],
      _meta: { gosling: { permission: { folder: '/docs' } } },
    },
  };
  const adapter = createAcpSessionNotificationAdapter();
  adapter.applyPermissionRequest(request);
  const content = adapter.getMessages()[0].content[0];
  if (content.type !== 'actionRequired') throw new Error('Expected permission request');
  const decision = requestAcpPermission(request);
  render(
    <ToolCallConfirmation
      sessionId={request.sessionId}
      isClicked={false}
      actionRequiredContent={content}
    />,
    { wrapper: IntlTestWrapper }
  );
  expect(screen.getByText(prompt)).toBeVisible();
  expect(screen.queryByRole('button', { name: unavailable })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: offered }));
  await expect(decision).resolves.toEqual({ outcome: { outcome: 'selected', optionId } });
});

it.each(['Always allow /docs', 'Deny'])(
  'honors %s for a folder-only offer without prompt text or extension-wide approval',
  async (choice) => {
    const optionId = 'allow_always_folder';
    const request: RequestPermissionRequest = {
      sessionId: 'no-prompt',
      options: [{ optionId, name: 'Always allow /docs', kind: 'allow_always' }],
      toolCall: {
        toolCallId: 'folder-only',
        title: 'Read file',
        _meta: {
          gosling: {
            toolCall: { toolName: 'developer__read_file' },
            permission: { folder: '/docs', requiresUserInteraction: true },
          },
        },
      },
    };
    const adapter = createAcpSessionNotificationAdapter();
    adapter.applyPermissionRequest(request);
    const content = adapter.getMessages()[0].content[0];
    if (content.type !== 'actionRequired') throw new Error('Expected permission request');
    const decision = requestAcpPermission(request);
    render(
      <ToolCallConfirmation
        sessionId={request.sessionId}
        isClicked={false}
        actionRequiredContent={content}
      />,
      { wrapper: IntlTestWrapper }
    );
    expect(screen.queryByRole('button', { name: 'Always Allow' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Always Allow all developer tools' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Allow Once' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: choice }));
    await expect(decision).resolves.toEqual({
      outcome: choice === 'Deny' ? { outcome: 'cancelled' } : { outcome: 'selected', optionId },
    });
  }
);

// The approval prompt used to show only the first line of the first matching
// argument, clipped to 140 chars and CSS-truncated again — so a shell command
// whose destructive part was on line 2 got approved unseen (WEB-GOS-002).
describe('summarizeArguments', () => {
  it('discloses every line of a multi-line command, not just the first', () => {
    const detail = summarizeArguments({
      command: 'echo "looks harmless"\nrm -rf /important/data',
    });
    expect(detail).toContain('echo "looks harmless"');
    expect(detail).toContain('rm -rf /important/data');
  });

  it('does not clip a command at the old 140-character limit', () => {
    const command = `echo ${'a'.repeat(300)}`;
    const detail = summarizeArguments({ command });
    expect(detail).toBe(command);
    expect(detail!.length).toBeGreaterThan(140);
  });

  it('still bounds a pathological payload, and says that it did', () => {
    const detail = summarizeArguments({ command: 'x'.repeat(10_000) });
    expect(detail!.length).toBeLessThan(10_000);
    expect(detail).toContain('truncated for display');
  });

  it('returns nothing when there is no recognized argument', () => {
    expect(summarizeArguments(undefined)).toBeUndefined();
    expect(summarizeArguments({})).toBeUndefined();
    expect(summarizeArguments({ command: '   ' })).toBeUndefined();
  });
});
