import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { IntlTestWrapper } from '../i18n/test-utils';
import type { Message, MessageContent } from '../types/message';
import ProgressiveMessageList from './ProgressiveMessageList';
import { messageWindow, MESSAGE_PAGE_SIZE } from './conversation/messageWindow';

vi.mock('./GoslingMessage', () => ({
  default: ({ message, isStreaming }: { message: Message; isStreaming: boolean }) => {
    const content = message.content.find(
      (candidate) => candidate.type === 'toolRequest' || candidate.type === 'text'
    );
    return (
      <div data-streaming={String(isStreaming)}>
        {content?.type === 'toolRequest'
          ? content.id
          : content?.type === 'text'
            ? content.text
            : null}
      </div>
    );
  },
}));

vi.mock('./UserMessage', () => ({
  default: ({ message, canRetry }: { message: Message; canRetry: boolean }) => (
    <div data-can-retry={String(canRetry)}>
      {message.content.find((content) => content.type === 'text')?.text}
    </div>
  ),
}));

function message(role: Message['role'], content: MessageContent[], id: string): Message {
  return {
    id,
    role,
    content,
    created: 1,
    metadata: { agentVisible: true, userVisible: true },
  };
}

function toolResponse(id: string): MessageContent {
  return { type: 'toolResponse', id, toolResult: { status: 'success', value: { content: [] } } };
}

function toolRequest(id: string): MessageContent {
  return {
    type: 'toolRequest',
    id,
    toolCall: { status: 'success', value: { name: 'developer__shell', arguments: {} } },
  };
}

function resolvedModelMessage(id: string, modelName: string): Message {
  const result = message('assistant', [{ type: 'text', text: id }], id);
  result.metadata.inference = {
    provider: 'test-provider',
    requestedModel: modelName,
    resolvedModel: modelName,
  };
  return result;
}

describe('ProgressiveMessageList tool activity', () => {
  it('marks user messages as thread navigation landmarks', () => {
    const { container } = render(
      <ProgressiveMessageList
        messages={[
          message('user', [{ type: 'text', text: 'First prompt' }], 'user-one'),
          message('assistant', [{ type: 'text', text: 'Answer' }], 'assistant-one'),
        ]}
        chat={{ sessionId: 'session-one' }}
        isUserMessage={(candidate) => candidate.role === 'user'}
        threadTurnAttribute="data-thread-turn-index"
      />,
      { wrapper: IntlTestWrapper }
    );

    expect(container.querySelector('[data-thread-turn-index="0"]')).toHaveClass('user');
    expect(container.querySelector('[data-thread-turn-index="1"]')).toBeNull();
  });

  it('keeps the latest page live, jumps by original index and bounds the DOM after Find', () => {
    const messages = Array.from({ length: 301 }, (_, index) =>
      message('user', [{ type: 'text', text: `turn ${index}` }], `id-${index}`)
    );
    messages.push(message('assistant', [{ type: 'text', text: 'Streaming' }], 'live'));
    const list = (page: ReturnType<typeof messageWindow>, search = false) => (
      <ProgressiveMessageList
        messages={messages}
        chat={{ sessionId: 'session-one' }}
        isUserMessage={(candidate) => candidate.role === 'user'}
        threadTurnAttribute="data-thread-turn-index"
        page={page}
        forceRenderAll={search}
        isStreamingMessage
      />
    );
    const latest = messageWindow(messages, null);
    const { container, rerender } = render(list(latest), { wrapper: IntlTestWrapper });
    expect(screen.getAllByTestId('message-container')).toHaveLength(MESSAGE_PAGE_SIZE);
    expect(screen.getByText('Streaming')).toHaveAttribute('data-streaming', 'true');
    expect(screen.queryByText('turn 0')).toBeNull();
    expect(latest.newer).toBeNull();
    const earlier = messageWindow(messages, latest.older);
    rerender(list(earlier));
    expect(screen.queryByText('Streaming')).toBeNull();
    expect(earlier.newer).toEqual(messages[latest.start]);
    const middle = messageWindow(messages, messages[101]);
    rerender(list(middle));
    expect(container.querySelector('[data-thread-turn-index="101"]')).toHaveTextContent('turn 101');
    rerender(list(middle, true));
    expect(screen.getByText('turn 0')).toBeVisible();
    expect(screen.getByText('Streaming')).toBeVisible();
    rerender(list(middle));
    expect(screen.queryByText('turn 0')).toBeNull();
    expect(screen.getAllByTestId('message-container')).toHaveLength(MESSAGE_PAGE_SIZE);
    const first = messageWindow(messages, 'start');
    rerender(list(first));
    expect(first.older).toBeNull();
    expect(screen.getByText('turn 0')).toBeVisible();
    const prepended = [message('user', [{ type: 'text', text: 'Older' }], 'older'), ...messages];
    expect(messageWindow(prepended, messages[101]).start).toBe(102);
    expect(messageWindow(prepended, 'start').start).toBe(0);
  });

  it('keeps pending approvals reachable and groups tool runs that cross a page edge', () => {
    const messages = [
      message('assistant', [toolRequest('pending')], 'request'),
      message(
        'assistant',
        [
          {
            type: 'toolConfirmationRequest',
            id: 'pending',
            arguments: {},
            toolName: 'developer__shell',
          },
        ],
        'confirmation'
      ),
      ...Array.from({ length: MESSAGE_PAGE_SIZE + 5 }, (_, index) =>
        message('assistant', [toolRequest(`call-${index}`)], `call-${index}`)
      ),
      ...Array.from({ length: 150 }, (_, index) =>
        message('user', [toolResponse(`call-${index}`)], `answer-${index}`)
      ),
    ];
    const list = (items: Message[]) => (
      <ProgressiveMessageList
        messages={items}
        chat={{ sessionId: 'session-one' }}
        isUserMessage={(candidate) => candidate.role === 'user'}
      />
    );
    const { rerender } = render(list(messages), { wrapper: IntlTestWrapper });
    expect(screen.getByText('pending')).toBeVisible();
    expect(screen.getByRole('button', { name: `Activity (${MESSAGE_PAGE_SIZE})` })).toBeVisible();
    rerender(list([...messages, message('user', [toolResponse('pending')], 'answered')]));
    expect(screen.queryByText('pending')).toBeNull();
    expect(screen.queryAllByTestId('message-container')).toHaveLength(0);
  });

  it('collapses a run of tool activity without hiding adjacent prose', async () => {
    render(
      <ProgressiveMessageList
        messages={[
          message('assistant', [toolRequest('tool-one')], 'request-one'),
          message('assistant', [toolRequest('tool-two')], 'request-two'),
          message('assistant', [{ type: 'text', text: 'Finished.' }], 'final'),
        ]}
        chat={{ sessionId: 'session-one' }}
        isUserMessage={(candidate) => candidate.role === 'user'}
      />,
      { wrapper: IntlTestWrapper }
    );

    const trigger = screen.getByRole('button', { name: 'Activity (2)' });
    expect(trigger).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByText('tool-one')).not.toBeInTheDocument();
    expect(screen.queryByText('tool-two')).not.toBeInTheDocument();
    expect(screen.getByText('Finished.')).toBeInTheDocument();

    await userEvent.click(trigger);

    expect(screen.getByText('tool-one')).toBeInTheDocument();
    expect(screen.getByText('tool-two')).toBeInTheDocument();
  });

  it('opens a group containing a pending approval', () => {
    render(
      <ProgressiveMessageList
        messages={[
          message('assistant', [toolRequest('tool-one')], 'request-one'),
          message('assistant', [toolRequest('tool-two')], 'request-two'),
          message(
            'assistant',
            [
              {
                type: 'toolConfirmationRequest',
                id: 'tool-two',
                arguments: {},
                toolName: 'developer__shell',
              },
            ],
            'confirmation'
          ),
        ]}
        chat={{ sessionId: 'session-one' }}
        isUserMessage={(candidate) => candidate.role === 'user'}
      />,
      { wrapper: IntlTestWrapper }
    );

    expect(screen.getByRole('button', { name: 'Activity (2)' })).toHaveAttribute(
      'aria-expanded',
      'true'
    );
    expect(screen.getByText('tool-two')).toBeInTheDocument();
  });

  it('renders model disclosures without duplicating recorded switches', () => {
    render(
      <ProgressiveMessageList
        messages={[
          resolvedModelMessage('answer-a', 'model-a'),
          message('assistant', [{ type: 'text', text: 'No model metadata' }], 'interlude'),
          resolvedModelMessage('answer-b', 'model-b'),
          message(
            'assistant',
            [
              {
                type: 'systemNotification',
                msg: 'Model changed: model-b → model-c',
                notificationType: 'inlineMessage',
              },
            ],
            'model-switch'
          ),
          resolvedModelMessage('answer-c', 'model-c'),
          resolvedModelMessage('answer-d', 'model-d'),
        ]}
        chat={{ sessionId: 'session-one' }}
        isUserMessage={(candidate) => candidate.role === 'user'}
      />,
      { wrapper: IntlTestWrapper }
    );

    expect(screen.getByText('Model changed: model-a → model-b')).toBeInTheDocument();
    expect(screen.getAllByText('Model changed: model-b → model-c')).toHaveLength(1);
    expect(screen.getByText('Model changed: model-c → model-d')).toBeInTheDocument();
  });
});

const NOT_RUN_ERROR =
  '-32600: Tool execution was cancelled before it started because the prior turn ended. It will not be retried automatically.';

function failedToolResponse(id: string, error: string): MessageContent {
  return { type: 'toolResponse', id, toolResult: { status: 'error', error } };
}

describe('ProgressiveMessageList interrupted turns', () => {
  it('shows the notice closing a stopped turn as a status line, not as a reply', () => {
    render(
      <ProgressiveMessageList
        messages={[
          message('user', [{ type: 'text', text: 'Long task' }], 'prompt'),
          message('assistant', [{ type: 'text', text: 'lorem ip' }], 'partial'),
          message(
            'assistant',
            [{ type: 'text', text: 'Run interrupted before completion.' }],
            'notice'
          ),
        ]}
        chat={{ sessionId: 'session-one' }}
        isUserMessage={(candidate) => candidate.role === 'user'}
      />,
      { wrapper: IntlTestWrapper }
    );

    expect(screen.getByTestId('turn-closure-notice')).toHaveTextContent(
      'Run interrupted before completion.'
    );
    expect(screen.getByText('lorem ip')).toBeInTheDocument();
  });

  it('marks grouped tool calls that never ran as not run rather than failed', () => {
    render(
      <ProgressiveMessageList
        messages={[
          message('assistant', [toolRequest('tool-one')], 'request-one'),
          message('assistant', [toolRequest('tool-two')], 'request-two'),
          message(
            'user',
            [
              failedToolResponse('tool-one', NOT_RUN_ERROR),
              failedToolResponse('tool-two', NOT_RUN_ERROR),
            ],
            'responses'
          ),
        ]}
        chat={{ sessionId: 'session-one' }}
        isUserMessage={(candidate) => candidate.role === 'user'}
      />,
      { wrapper: IntlTestWrapper }
    );

    expect(screen.getByLabelText('Tool status: not run')).toBeInTheDocument();
  });

  it('still reports a group with a real failure as failed', () => {
    render(
      <ProgressiveMessageList
        messages={[
          message('assistant', [toolRequest('tool-one')], 'request-one'),
          message('assistant', [toolRequest('tool-two')], 'request-two'),
          message(
            'user',
            [
              failedToolResponse('tool-one', NOT_RUN_ERROR),
              failedToolResponse('tool-two', 'ENOENT: missing file'),
            ],
            'responses'
          ),
        ]}
        chat={{ sessionId: 'session-one' }}
        isUserMessage={(candidate) => candidate.role === 'user'}
      />,
      { wrapper: IntlTestWrapper }
    );

    expect(screen.getByLabelText('Tool status: error')).toBeInTheDocument();
  });
});

describe('ProgressiveMessageList retry affordance', () => {
  it('offers retry only on the latest user prompt', () => {
    const { container } = render(
      <ProgressiveMessageList
        messages={[
          message('user', [{ type: 'text', text: 'First prompt' }], 'user-one'),
          message('assistant', [{ type: 'text', text: 'First answer' }], 'assistant-one'),
          message('user', [{ type: 'text', text: 'Second prompt' }], 'user-two'),
          message('user', [toolResponse('tool-one')], 'user-three'),
        ]}
        chat={{ sessionId: 'session-one' }}
        isUserMessage={(candidate) => candidate.role === 'user'}
      />,
      { wrapper: IntlTestWrapper }
    );

    const prompts = container.querySelectorAll('[data-can-retry]');
    expect(Array.from(prompts).map((prompt) => prompt.getAttribute('data-can-retry'))).toEqual([
      'false',
      'true',
    ]);
  });

  it('hides retry while a response is streaming', () => {
    const { container } = render(
      <ProgressiveMessageList
        messages={[message('user', [{ type: 'text', text: 'First prompt' }], 'user-one')]}
        chat={{ sessionId: 'session-one' }}
        isUserMessage={(candidate) => candidate.role === 'user'}
        isStreamingMessage
      />,
      { wrapper: IntlTestWrapper }
    );

    expect(container.querySelector('[data-can-retry="true"]')).toBeNull();
  });
});
