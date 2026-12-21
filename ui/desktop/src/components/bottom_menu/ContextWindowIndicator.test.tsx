import type { GetContextWindowResponse_unstable as ContextWindowReport } from '@repo-makeover/gosling-sdk';
import { act, render as renderView, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { getAcpClient } from '../../acp/acpConnection';
import { IntlTestWrapper } from '../../i18n/test-utils';
import { AlertType } from '../alerts';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ContextWindowIndicator } from './ContextWindowIndicator';

vi.mock('../../acp/acpConnection', () => ({ getAcpClient: vi.fn() }));
const config = { read: vi.fn(async () => 0.8), upsert: vi.fn() };
vi.mock('../ConfigContext', () => ({ useConfig: () => config }));

const render = (element: ReactElement) => renderView(element, { wrapper: IntlTestWrapper });

describe('ContextWindowIndicator', () => {
  it('labels provider-reported usage as the last request', () => {
    render(
      <ContextWindowIndicator
        sessionId={null}
        totalTokens={296_000}
        tokenLimit={258_400}
        alerts={[]}
      />
    );

    const usage = screen.getByLabelText('Last model request: 296k of 258k effective context limit');
    expect(usage).toHaveTextContent('296k req / 258k');
    expect(usage).toHaveClass('text-red-500');
  });

  it('shows the active estimate separately from the last model request', () => {
    render(
      <ContextWindowIndicator
        sessionId={null}
        totalTokens={758_000}
        tokenLimit={998_000}
        alerts={[]}
        estimated
        lastRequestTokens={29_000}
      />
    );

    const usage = screen.getByLabelText(
      'Active context estimate: 758k of 998k effective context limit. Last model request: 29k'
    );
    expect(usage).toHaveTextContent('758k est / 998k');
  });

  it('omits a last-request claim when no request measurement is known', () => {
    render(
      <ContextWindowIndicator
        sessionId={null}
        totalTokens={758_000}
        tokenLimit={997_500}
        alerts={[]}
        estimated
      />
    );

    const usage = screen.getByLabelText(
      'Active context estimate: 758k of 998k effective context limit'
    );
    expect(usage).toHaveTextContent('758k est / 998k');
    expect(usage).not.toHaveAccessibleName(/Last model request/);
  });

  it('does not escalate to orange/red for a provider that manages its own context', () => {
    render(
      <ContextWindowIndicator
        sessionId={null}
        totalTokens={1_000_000}
        tokenLimit={1_000_000}
        alerts={[]}
        managesOwnContext
      />
    );

    const usage = screen.getByLabelText(
      'Context managed by the connected CLI tool. Last request: 1M of 1M effective context limit'
    );
    expect(usage).toHaveTextContent('1M req / 1M');
    expect(usage).toHaveClass('text-text-primary/70');
    expect(usage).not.toHaveClass('text-red-500');
  });

  it('keeps different million-token counts distinct in the compact notation', () => {
    render(
      <ContextWindowIndicator
        sessionId="chat"
        totalTokens={1_500_000}
        tokenLimit={2_000_000}
        alerts={[]}
        estimated
      />
    );
    expect(trigger()).toHaveTextContent('1.5M est / 2M');
  });

  it.each([
    [7500, 'text-text-primary/70'],
    [7501, 'text-orange-500'],
    [9000, 'text-orange-500'],
    [9001, 'text-red-500'],
  ])('uses the unrounded fraction for the warning at %i tokens', (used, color) => {
    render(
      <ContextWindowIndicator sessionId="chat" totalTokens={used} tokenLimit={10000} alerts={[]} />
    );
    expect(screen.getByTitle(/Last model request/)).toHaveClass(color);
  });
});

const sample: ContextWindowReport = {
  savedMessages: 220,
  visibleMessages: 51,
  olderMessagesOmitted: 170,
  userTokens: 100,
  assistantTokens: 200,
  backgroundTokens: 50,
  toolCallTokens: 10,
  toolResultTokens: 30,
  framingTokens: 10,
  lastRequestTokens: 1300,
  sessionInputTokens: 8000,
  sessionOutputTokens: 0,
  lastBudget: {
    systemTokens: 33,
    toolDefinitionTokens: 62,
    messageTokens: 505,
    contextLimit: 16000,
  },
  lastSelection: {
    shadow: true,
    beforeTokens: 490,
    afterTokens: 300,
    droppedBlocks: 4,
    summarizedBlocks: 2,
  },
};

const empty: ContextWindowReport = {
  savedMessages: 0,
  visibleMessages: 0,
  olderMessagesOmitted: 0,
  userTokens: 0,
  assistantTokens: 0,
  backgroundTokens: 0,
  toolCallTokens: 0,
  toolResultTokens: 0,
  framingTokens: 0,
};

function meter(sessionId: string | null, managesOwnContext = false) {
  return (
    <ContextWindowIndicator
      sessionId={sessionId}
      totalTokens={2400}
      tokenLimit={32000}
      alerts={[]}
      estimated
      managesOwnContext={managesOwnContext}
    />
  );
}

const trigger = () => screen.getByRole('button', { name: 'View context window' });

describe('Context window viewer', () => {
  const query = vi.fn<() => Promise<ContextWindowReport>>();
  beforeEach(() => {
    vi.clearAllMocks();
    query.mockReset();
    vi.mocked(getAcpClient).mockResolvedValue({
      gosling: { sessionContextWindow_unstable: query },
    } as never);
  });

  it('keeps hover and keyboard alerts without reading session data or compacting', async () => {
    const user = userEvent.setup();
    const compact = vi.fn();
    query.mockResolvedValue(sample);
    render(
      <ContextWindowIndicator
        sessionId="chat"
        totalTokens={2400}
        tokenLimit={32000}
        alerts={[
          {
            type: AlertType.Info,
            message: 'Meter details',
            progress: { current: 2400, total: 32000 },
            showCompactButton: true,
            onCompact: compact,
          },
        ]}
      />
    );
    const button = trigger();
    expect(button).toHaveAccessibleDescription(
      'Last model request: 2.4k of 32k effective context limit'
    );
    await user.hover(button);
    expect(await screen.findByRole('button', { name: /compact now/i })).toBeInTheDocument();
    await user.tab();
    expect(button).toHaveFocus();
    await user.tab();
    await user.keyboard('{Enter}');
    expect(await screen.findByRole('spinbutton')).toHaveFocus();
    await user.keyboard('{Escape}');
    expect(screen.getByRole('button', { name: 'Edit auto-compaction threshold' })).toHaveFocus();
    await user.keyboard('{Escape}');
    expect(button).toHaveFocus();
    expect(getAcpClient).not.toHaveBeenCalled();
    await user.keyboard('{Enter}');
    expect(await screen.findByRole('dialog', { name: 'Context window' })).toBeVisible();
    expect(query).toHaveBeenCalledExactlyOnceWith({ sessionId: 'chat' });
    await user.click(screen.getByRole('button', { name: 'Refresh' }));
    expect(query).toHaveBeenCalledTimes(2);
    expect(compact).not.toHaveBeenCalled();
    expect(config.upsert).not.toHaveBeenCalled();
    await user.keyboard('{Escape}');
    await waitFor(() => expect(button).toHaveFocus());
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(screen.queryByRole('button', { name: /compact now/i })).toBeNull();
  });

  it('shows the effective limit without implying a prior request on a new chat', async () => {
    const user = userEvent.setup();
    query.mockResolvedValue(empty);
    const { rerender } = render(
      <ContextWindowIndicator sessionId="new" totalTokens={0} tokenLimit={32000} alerts={[]} />
    );
    expect(trigger()).toHaveTextContent('— / 32k');
    rerender(
      <ContextWindowIndicator
        sessionId="new"
        totalTokens={0}
        tokenLimit={32000}
        alerts={[]}
        narrow
      />
    );
    expect(trigger()).toHaveTextContent(/^32k$/);
    expect(trigger()).toHaveAccessibleDescription(/Effective limit/);
    await user.click(trigger());
    const view = within(screen.getByRole('dialog'));
    expect(await view.findByText('No messages to count yet.')).toBeVisible();
    expect(view.getByText('Effective limit')).toBeVisible();
    expect(view.getByText('32,000 tokens')).toBeVisible();
    expect(view.queryByText('Last model request')).toBeNull();
  });

  it('keeps an explicit zero measurement distinct from missing usage', async () => {
    const user = userEvent.setup();
    query.mockResolvedValue({ ...empty, lastRequestTokens: 0 });
    render(
      <ContextWindowIndicator
        sessionId="chat"
        totalTokens={0}
        lastRequestTokens={0}
        tokenLimit={32000}
        alerts={[]}
      />
    );
    expect(trigger()).toHaveTextContent('0 req / 32k');
    await user.click(trigger());
    expect(await screen.findByText('0 of 32,000 tokens (0% of the effective limit)')).toBeVisible();
  });

  it('keeps the inspector open when the composer shrinks', async () => {
    const user = userEvent.setup();
    query.mockResolvedValue(sample);
    const { rerender } = render(meter('chat'));
    await user.click(trigger());
    expect(await screen.findByText('400 tokens')).toBeVisible();
    rerender(
      <ContextWindowIndicator
        sessionId="chat"
        totalTokens={2400}
        tokenLimit={32000}
        alerts={[]}
        estimated
        narrow
      />
    );
    expect(screen.getByText('400 tokens')).toBeVisible();
    await user.keyboard('{Escape}');
    await waitFor(() => expect(trigger()).toHaveFocus());
    expect(trigger()).toHaveTextContent('8%');
    expect(trigger()).toHaveAccessibleDescription(/Active context estimate/);
    expect(query).toHaveBeenCalledOnce();
  });

  it('separates meter, message mix, provider counts, budget and preview without summing snapshots', async () => {
    const user = userEvent.setup();
    query.mockResolvedValue({ ...sample, privateMessage: 'SENSITIVE' } as ContextWindowReport);
    render(meter('first'));
    await user.click(trigger());
    const dialog = screen.getByRole('dialog');
    const view = within(dialog);
    expect(await view.findByText('400 tokens')).toBeVisible();
    expect(view.getByText('Active context estimate')).toBeVisible();
    expect(view.getByText('2,400 of 32,000 tokens (8% of the effective limit)')).toBeVisible();
    expect(view.getByText('51 messages counted for the model · 220 saved')).toBeVisible();
    expect(view.getByText(/170 older saved messages are omitted/)).toBeVisible();
    expect(view.getByText('Model-only text').nextElementSibling).toHaveTextContent('50');
    expect(view.getByText('Session input').nextElementSibling).toHaveTextContent('8,000');
    expect(view.getByText('Session output').nextElementSibling).toHaveTextContent('0');
    expect(view.getByText('Last model request').nextElementSibling).toHaveTextContent('1,300');
    const segments = dialog.querySelectorAll<HTMLElement>('span[style*="width"]');
    expect(Array.from(segments, (segment) => segment.style.width)).toEqual([
      '25%',
      '50%',
      '12.5%',
      '2.5%',
      '7.5%',
      '2.5%',
    ]);
    expect(view.queryByText(/SENSITIVE/)).toBeNull();
    await user.click(view.getByText('Latest context checks'));
    expect(view.getByText('Selection preview (not applied)')).toBeVisible();
    expect(view.getByText('Effective limit').nextElementSibling).toHaveTextContent('16,000');
    expect(view.getByText('Tokens before').nextElementSibling).toHaveTextContent('490');
    expect(view.getByText('Blocks dropped').nextElementSibling).toHaveTextContent('4');
    expect(query).toHaveBeenCalledOnce();
  });

  it('dismisses hub alerts when focus moves to another control without reading a session', async () => {
    const user = userEvent.setup();
    render(
      <>
        <ContextWindowIndicator
          sessionId={null}
          totalTokens={0}
          tokenLimit={32000}
          alerts={[{ type: AlertType.Info, message: 'Hub alert' }]}
        />
        <button type="button">New chat</button>
      </>
    );
    await user.click(screen.getByRole('button', { name: /Effective limit/ }));
    expect(screen.getByText('Hub alert')).toBeVisible();
    await user.click(screen.getByRole('button', { name: 'New chat' }));
    expect(screen.queryByText('Hub alert')).toBeNull();
    expect(getAcpClient).not.toHaveBeenCalled();
  });

  it('offers no session query on the hub and handles empty provider-managed history and refresh', async () => {
    const user = userEvent.setup();
    query.mockResolvedValueOnce(empty).mockResolvedValueOnce({
      ...sample,
      lastSelection: { ...sample.lastSelection!, shadow: false },
    });
    const { rerender } = render(meter(null));
    expect(screen.queryByRole('button')).toBeNull();
    await user.click(screen.getByTitle(/Active context estimate/));
    expect(query).not.toHaveBeenCalled();
    rerender(meter('second', true));
    expect(trigger()).toHaveTextContent('2.4k est / 32k');
    expect(trigger()).toHaveAccessibleDescription(/Active context estimate/);
    expect(trigger()).not.toHaveAccessibleDescription(/Last request/);
    await user.click(trigger());
    expect(await screen.findByText('No messages to count yet.')).toBeVisible();
    expect(screen.getByText('Active context estimate')).toBeVisible();
    expect(screen.queryByText('Last model request')).toBeNull();
    expect(screen.getByText(/connected CLI manages its own context/)).toBeVisible();
    expect(screen.queryByText('Provider-reported tokens')).toBeNull();
    expect(screen.queryByText('Latest context checks')).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Refresh' }));
    await user.click(await screen.findByText('Latest context checks'));
    expect(screen.getByText('Applied selection')).toBeVisible();
    expect(query).toHaveBeenCalledTimes(2);
  });

  it('never displays raw errors and allows retrying after a failure', async () => {
    const user = userEvent.setup();
    query.mockRejectedValueOnce(new Error('SENSITIVE')).mockResolvedValueOnce(sample);
    render(meter('first'));
    await user.click(trigger());
    expect(await screen.findByRole('alert')).toHaveTextContent('Could not load token counts');
    expect(screen.queryByText(/SENSITIVE/)).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Try again' }));
    expect(await screen.findByText('400 tokens')).toBeVisible();
    expect(screen.queryByRole('alert')).toBeNull();
    expect(query).toHaveBeenCalledTimes(2);
  });

  it('discards in-flight results after switching sessions or closing and reopening', async () => {
    const user = userEvent.setup();
    let first!: (value: ContextWindowReport) => void;
    let second!: (value: ContextWindowReport) => void;
    query
      .mockReturnValueOnce(
        new Promise((resolve) => {
          first = resolve;
        })
      )
      .mockReturnValueOnce(
        new Promise((resolve) => {
          second = resolve;
        })
      )
      .mockResolvedValueOnce(empty);
    const { rerender } = render(meter('one'));
    await user.click(trigger());
    expect(screen.getByRole('status')).toHaveTextContent('Loading token counts');
    expect(screen.getByRole('button', { name: 'Refresh' })).toBeDisabled();
    rerender(meter('two'));
    expect(screen.queryByRole('dialog')).toBeNull();
    await user.click(trigger());
    await user.click(screen.getByRole('button', { name: 'Close' }));
    await user.click(trigger());
    expect(await screen.findByText('No messages to count yet.')).toBeVisible();
    await act(async () => {
      first(sample);
      second(sample);
    });
    expect(screen.getByText('No messages to count yet.')).toBeVisible();
    expect(screen.queryByText('400 tokens')).toBeNull();
    expect(query.mock.calls).toEqual([
      [{ sessionId: 'one' }],
      [{ sessionId: 'two' }],
      [{ sessionId: 'two' }],
    ]);
  });
});
