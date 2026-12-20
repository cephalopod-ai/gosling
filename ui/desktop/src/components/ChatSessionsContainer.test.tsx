import { render, screen } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { expect, it, vi } from 'vitest';
import ChatSessionsContainer from './ChatSessionsContainer';

vi.mock('./BaseChat', () => ({
  default: ({ isActiveSession }: { isActiveSession: boolean }) => (
    <span data-testid="session">{String(isActiveSession)}</span>
  ),
}));

it.each([
  ['/pair', true],
  ['/settings', false],
] as const)(
  'keeps the mounted session active only on the visible chat route (%s)',
  (route, active) => {
    render(
      <MemoryRouter initialEntries={[route + '?resumeSessionId=session']}>
        <ChatSessionsContainer
          setChat={vi.fn()}
          activeSessions={[{ sessionId: 'session', sessionExperience: 'chat' }]}
        />
      </MemoryRouter>
    );
    expect(screen.getByTestId('session')).toHaveTextContent(String(active));
  }
);
