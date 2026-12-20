import { useLocation, useSearchParams } from 'react-router-dom';
import BaseChat from './BaseChat';
import { ChatType } from '../types/chat';
import { sessionExperienceFrom, type ActiveSessionView } from '../types/sessionExperience';

interface ChatSessionsContainerProps {
  setChat: (chat: ChatType) => void;
  activeSessions: ActiveSessionView[];
}

/**
 * Container that mounts ALL active chat sessions to keep them alive.
 * Uses CSS to show/hide sessions based on the current URL parameter.
 * This allows multiple sessions to stream simultaneously in the background.
 */
export default function ChatSessionsContainer({
  setChat,
  activeSessions,
}: ChatSessionsContainerProps) {
  const [searchParams] = useSearchParams();
  const onChatRoute = useLocation().pathname === '/pair';
  const currentSessionId = searchParams.get('resumeSessionId') ?? undefined;
  const currentSessionExperience = sessionExperienceFrom(searchParams.get('sessionExperience'));
  const currentSessionCrashRecovery = searchParams.get('crashRecovery') === 'true';

  // Always render active sessions to keep SSE connections alive, even when not on /pair route
  if (!currentSessionId && activeSessions.length === 0) {
    return null;
  }

  // Build the list of sessions to render
  let sessionsToRender = activeSessions;

  // If we have a currentSessionId that's not in activeSessions, add it (handles page refresh)
  if (currentSessionId && !activeSessions.some((s) => s.sessionId === currentSessionId)) {
    sessionsToRender = [
      ...activeSessions,
      {
        sessionId: currentSessionId,
        crashRecovery: currentSessionCrashRecovery,
        sessionExperience: currentSessionExperience,
      },
    ];
  }

  return (
    <div className="relative w-full h-full">
      {sessionsToRender.map((session) => {
        const isVisible = onChatRoute && session.sessionId === currentSessionId;

        return (
          <div
            key={session.sessionId}
            className={`absolute inset-0 ${isVisible ? 'block' : 'hidden'}`}
            data-session-id={session.sessionId}
            data-session-experience={session.sessionExperience}
          >
            <BaseChat
              setChat={setChat}
              sessionId={session.sessionId}
              initialMessage={session.initialMessage}
              noAutoSubmit={session.noAutoSubmit}
              crashRecovery={session.crashRecovery}
              sessionExperience={session.sessionExperience}
              suppressEmptyState={false}
              isActiveSession={isVisible}
            />
          </div>
        );
      })}
    </div>
  );
}
