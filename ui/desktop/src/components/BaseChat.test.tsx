import { act, fireEvent, render, screen } from '@testing-library/react';
import type { ReactNode } from 'react';
import { expect, it, vi } from 'vitest';
import { AppEvents } from '../constants/events';
import { IntlTestWrapper } from '../i18n/test-utils';
import { ChatState } from '../types/chatState';
import type { Message } from '../types/message';
import BaseChat from './BaseChat';

const navigate = vi.fn();
const loadOlderMessages = vi.fn();
const loadAllOlderMessages = vi.fn(async () => true);
let history: Message[] = [];
vi.mock('react-router-dom', async (importOriginal) => ({
  ...(await importOriginal<typeof import('react-router-dom')>()),
  useLocation: () => ({}),
  useNavigate: () => navigate,
}));
vi.mock('./ChatHeaderBar', () => ({ ChatHeaderBar: () => null }));
vi.mock('./ChatInput', () => ({ default: () => null }));
vi.mock('./UserMessage', () => ({
  default: ({ message }: { message: Message }) => <span>{message.id}</span>,
}));
vi.mock('./ui/scroll-area', () => ({
  ScrollArea: ({
    children,
    handleScroll,
  }: {
    children: ReactNode;
    handleScroll: (viewport: HTMLDivElement) => void;
  }) => (
    <div data-testid="viewport" onScroll={(event) => handleScroll(event.currentTarget)}>
      {children}
    </div>
  ),
}));
vi.mock('./conversation/ThreadNavigator', () => ({
  THREAD_TURN_ATTRIBUTE: 'data-thread-turn-index',
  default: ({
    onPrepareNavigation,
    onJumpToLatest,
    onJumpToStart,
  }: {
    onPrepareNavigation: (index: number) => void;
    onJumpToLatest: () => void;
    onJumpToStart: () => void;
  }) => (
    <>
      <button onClick={() => onPrepareNavigation(20)}>turn 20</button>
      <button onClick={onJumpToLatest}>latest</button>
      <button onClick={onJumpToStart}>start</button>
    </>
  ),
}));
vi.mock('../hooks/useChatSession', () => ({
  useChatSession: ({ sessionId }: { sessionId: string }) => ({
    session: { id: sessionId, name: 'Same title' },
    messages: sessionId === 'history' ? history : [],
    historyHasMore: sessionId === 'history',
    loadOlderMessages,
    loadAllOlderMessages,
    chatState: ChatState.Idle,
  }),
}));

it('pages the loaded transcript before fetching history and navigates without mounting every turn', async () => {
  const turn = (index: number): Message => ({
    id: `prompt-${index}`,
    role: 'user',
    content: [{ type: 'text', text: `turn ${index}` }],
    created: index,
    metadata: { userVisible: true, agentVisible: true },
  });
  history = Array.from({ length: 200 }, (_, index) => turn(index));
  const chat = () => (
    <BaseChat sessionId="history" setChat={vi.fn()} isActiveSession suppressEmptyState={false} />
  );
  const { rerender } = render(chat(), { wrapper: IntlTestWrapper });
  expect(screen.getByText('prompt-199')).toBeInTheDocument();
  expect(screen.queryByText('prompt-0')).toBeNull();
  fireEvent.scroll(screen.getByTestId('viewport'));
  expect(loadOlderMessages).not.toHaveBeenCalled();
  fireEvent.click(screen.getByText('Show older messages'));
  fireEvent.click(screen.getByText('Show older messages'));
  expect(screen.getByText('prompt-0')).toBeInTheDocument();
  fireEvent.click(screen.getByText('Older history available'));
  expect(loadOlderMessages).toHaveBeenCalledOnce();
  history = [turn(-1), ...history];
  rerender(chat());
  expect(screen.getByText('prompt--1')).toBeInTheDocument();
  fireEvent.click(screen.getByText('Show newer messages'));
  expect(screen.queryByText('prompt--1')).toBeNull();
  fireEvent.click(screen.getByText('turn 20'));
  expect(screen.getByText('prompt-19')).toBeInTheDocument();
  fireEvent.click(screen.getByText('latest'));
  expect(screen.getByText('prompt-199')).toBeInTheDocument();
  await act(async () => {
    fireEvent.click(screen.getByText('start'));
  });
  expect(loadAllOlderMessages).toHaveBeenCalledOnce();
  expect(screen.getByText('prompt--1')).toBeInTheDocument();
  expect(screen.queryByText('prompt-199')).toBeNull();
});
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
