import { render } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
import { AppEvents } from '../constants/events';
import { IntlTestWrapper } from '../i18n/test-utils';
import { ChatState } from '../types/chatState';
import BaseChat from './BaseChat';

const navigate = vi.fn();
vi.mock('react-router-dom', async (importOriginal) => ({
  ...(await importOriginal<typeof import('react-router-dom')>()),
  useLocation: () => ({}),
  useNavigate: () => navigate,
}));
vi.mock('./Layout/MainPanelLayout', () => ({ MainPanelLayout: () => null }));
vi.mock('../hooks/useChatSession', () => ({
  useChatSession: ({ sessionId }: { sessionId: string }) => ({
    session: { id: sessionId, name: 'Same title' },
    messages: [],
    chatState: ChatState.Idle,
  }),
}));
vi.mock('../hooks/useAutoSubmit', () => ({ useAutoSubmit: vi.fn() }));
vi.mock('../hooks/useNavigation', () => ({ useNavigation: vi.fn() }));
vi.mock('../hooks/use-mobile', () => ({ useIsMobile: () => false }));
vi.mock('../hooks/useRunStatus', () => ({ useRunStatus: () => ({ visible: false }) }));
vi.mock('../contexts/ArtifactWorkbenchContext', () => ({
  useArtifactWorkbench: () => ({ setVisibleSession: vi.fn() }),
}));
vi.mock('../contexts/ArtifactRouterContext', () => ({
  useArtifactRouter: () => ({
    setVisibleSessionArtifacts: vi.fn(),
    setVisibleSessionWorkspaceId: vi.fn(),
  }),
}));

it('only publishes the active chat and handles each fork or handoff once across switches', () => {
  const setChat = vi.fn();
  const chats = (active: string) =>
    ['one', 'two'].map((sessionId) => (
      <BaseChat
        key={sessionId}
        sessionId={sessionId}
        setChat={setChat}
        isActiveSession={sessionId === active}
        suppressEmptyState={false}
      />
    ));
  const { rerender } = render(chats('one'), { wrapper: IntlTestWrapper });
  const fork = new CustomEvent(AppEvents.SESSION_FORKED, { detail: { newSessionId: 'fork' } });
  window.dispatchEvent(fork);
  rerender(chats('two'));
  window.dispatchEvent(
    new CustomEvent(AppEvents.SESSION_HANDED_OFF, {
      detail: { newSessionId: 'handoff' },
    })
  );
  rerender(chats('one'));
  rerender(chats(''));
  window.dispatchEvent(fork);
  expect(setChat.mock.calls.map(([chat]) => chat.sessionId)).toEqual(['one', 'two', 'one']);
  expect(navigate.mock.calls.map(([url]) => url)).toEqual([
    '/pair?resumeSessionId=fork',
    '/pair?resumeSessionId=handoff',
  ]);
});
