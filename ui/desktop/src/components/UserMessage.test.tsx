import { fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { IntlTestWrapper } from '../i18n/test-utils';
import type { Message } from '../types/message';
import UserMessage from './UserMessage';
import ProgressiveMessageList from './ProgressiveMessageList';

function userMessage(text: string): Message {
  return {
    id: 'user-one',
    role: 'user',
    content: [{ type: 'text', text }],
    created: 1,
    metadata: { agentVisible: true, userVisible: true },
  };
}

describe('UserMessage retry', () => {
  it('resubmits the original content in place', async () => {
    const onMessageUpdate = vi.fn();
    render(
      <UserMessage
        message={userMessage('run the tests')}
        canRetry
        onMessageUpdate={onMessageUpdate}
      />,
      { wrapper: IntlTestWrapper }
    );

    await userEvent.click(screen.getByRole('button', { name: /Resend message/ }));

    expect(onMessageUpdate).toHaveBeenCalledWith('user-one', 'run the tests', 'edit');
  });

  it('keeps a draft edit mounted while paging until the editor is dismissed', async () => {
    const logInfo = window.electron.logInfo;
    window.electron.logInfo = vi.fn();
    try {
      const messages = [userMessage('first'), { ...userMessage('last'), id: 'user-two' }];
      const list = (start: number) => (
        <ProgressiveMessageList
          messages={messages}
          chat={{ sessionId: 'session-one' }}
          isUserMessage={(candidate) => candidate.role === 'user'}
          page={{ start, end: start + 1 }}
        />
      );
      const { rerender } = render(list(0), { wrapper: IntlTestWrapper });
      await userEvent.click(screen.getByRole('button', { name: /Edit message/ }));
      fireEvent.change(screen.getByRole('textbox'), { target: { value: 'unsaved edit' } });
      rerender(list(1));
      expect(screen.getByRole('textbox')).toHaveValue('unsaved edit');
      await userEvent.click(screen.getByRole('button', { name: 'Cancel editing' }));
      expect(screen.queryByText('first')).toBeNull();
      expect(screen.getByText('last')).toBeInTheDocument();
    } finally {
      window.electron.logInfo = logInfo;
    }
  });

  it('hides retry when the message is not the latest prompt', () => {
    render(
      <UserMessage
        message={userMessage('run the tests')}
        canRetry={false}
        onMessageUpdate={vi.fn()}
      />,
      { wrapper: IntlTestWrapper }
    );

    expect(screen.queryByRole('button', { name: /Resend message/ })).toBeNull();
    expect(screen.getByRole('button', { name: /Edit message/ })).toBeInTheDocument();
  });
});
