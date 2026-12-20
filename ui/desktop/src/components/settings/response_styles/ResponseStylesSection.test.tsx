import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import ThinkingContent from '../../ThinkingContent';
import { IntlTestWrapper } from '../../../i18n/test-utils';
import { ResponseStylesSection } from './ResponseStylesSection';

vi.mock('../../MarkdownContent', () => ({
  default: ({ content }: { content: string }) => <div>{content}</div>,
}));

describe('ResponseStylesSection', () => {
  it('defaults to collapsed, applies a saved change to live thinking and still allows manual expansion', async () => {
    const user = userEvent.setup();
    const view = (active: boolean) => (
      <>
        <ResponseStylesSection />
        <ThinkingContent content="Step by step" isThinking={active} />
      </>
    );
    const { rerender } = render(view(true), { wrapper: IntlTestWrapper });
    const toggle = screen.getByRole('switch', { name: 'Auto-expand thinking blocks' });
    await waitFor(() => expect(toggle).toBeEnabled());
    expect(toggle).not.toBeChecked();
    expect(screen.queryByText('Step by step')).toBeNull();
    await user.click(toggle);
    expect(window.electron.setSetting).toHaveBeenCalledWith('expandThinking', true);
    expect(await screen.findByText('Step by step')).toBeVisible();
    rerender(view(false));
    expect(screen.queryByText('Step by step')).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Thinking' }));
    expect(screen.getByText('Step by step')).toBeVisible();
    await user.click(toggle);
  });

  it('names each response style radio and selects it by name', async () => {
    const user = userEvent.setup();
    render(<ResponseStylesSection />, { wrapper: IntlTestWrapper });

    await waitFor(() => expect(screen.getByRole('radio', { name: 'Concise' })).toBeChecked());
    await user.click(screen.getByRole('radio', { name: 'Detailed' }));

    expect(screen.getByRole('radio', { name: 'Detailed' })).toBeChecked();
    expect(window.electron.setSetting).toHaveBeenCalledWith('responseStyle', 'detailed');
  });
});
