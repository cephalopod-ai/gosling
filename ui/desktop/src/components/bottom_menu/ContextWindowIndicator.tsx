import { useEffect, useId, useState } from 'react';
import { getContextWindow } from '../../acp/contextWindow';
import { defineMessages, useIntl } from '../../i18n';
import BottomMenuAlertPopover from './BottomMenuAlertPopover';
import { ContextWindowDialog, type ContextWindowRead } from './ContextWindowDialog';
import { Alert } from '../alerts';

const i18n = defineMessages({
  view: {
    id: 'contextWindow.view',
    defaultMessage: 'View context window',
  },
});

interface ContextWindowIndicatorProps {
  sessionId: string | null;
  totalTokens: number;
  tokenLimit: number;
  alerts: Alert[];
  estimated?: boolean;
  lastRequestTokens?: number;
  // Persistent-session CLI/ACP providers (e.g. Claude Code) manage their own
  // context — Gosling can't compact it and this number isn't heading toward a
  // Gosling-triggered failure, so it shouldn't wear the same orange/red
  // "action needed" escalation as a context Gosling actually controls.
  managesOwnContext?: boolean;
}

const formatTokenCount = (count: number): string => {
  if (count >= 1_000_000) return `${Math.round(count / 1_000_000)}M`;
  if (count >= 1_000) return `${Math.round(count / 1_000)}k`;
  return count.toString();
};

const getProgressColor = (percentage: number, managesOwnContext: boolean): string => {
  if (managesOwnContext) return 'text-text-primary/70';
  if (percentage <= 75) return 'text-text-primary/70';
  if (percentage <= 90) return 'text-orange-500';
  return 'text-red-500';
};

export function ContextWindowIndicator({
  sessionId,
  totalTokens,
  tokenLimit,
  alerts,
  estimated = false,
  lastRequestTokens,
  managesOwnContext = false,
}: ContextWindowIndicatorProps) {
  const intl = useIntl();
  const descriptionId = useId();
  const [view, setView] = useState<
    (ContextWindowRead & { sessionId: string; restoreFocus: () => void }) | null
  >(null);

  useEffect(() => {
    setView(null);
  }, [sessionId]);

  // Closing, refreshing or switching sessions invalidates the exact read that was in flight.
  const load = async (restoreFocus: () => void) => {
    if (!sessionId) return;
    const pending = { sessionId, restoreFocus, status: 'loading' as const };
    setView(pending);
    try {
      const report = await getContextWindow(sessionId);
      setView((current) =>
        current === pending ? { ...pending, status: 'ready', report } : current
      );
    } catch {
      setView((current) => (current === pending ? { ...pending, status: 'failed' } : current));
    }
  };

  if (!tokenLimit) return null;

  const percentage = Math.round((totalTokens / tokenLimit) * 100);
  const colorClass = getProgressColor(percentage, managesOwnContext);
  const formattedUsage = `${formatTokenCount(totalTokens)} of ${formatTokenCount(tokenLimit)} effective context limit`;
  const usageLabel = managesOwnContext
    ? `Context managed by the connected CLI tool. Last request: ${formattedUsage}`
    : estimated
      ? `Active context estimate: ${formattedUsage}${lastRequestTokens === undefined ? '' : `. Last model request: ${formatTokenCount(lastRequestTokens)}`}`
      : `Last model request: ${formattedUsage}`;
  const visibleUsage = `${formatTokenCount(totalTokens)}${estimated && !managesOwnContext ? ' est' : ' req'} / ${formatTokenCount(tokenLimit)}`;

  return (
    <div className="flex items-center h-full">
      <BottomMenuAlertPopover
        key={sessionId}
        alerts={alerts}
        dialogAction={
          sessionId
            ? { label: intl.formatMessage(i18n.view), descriptionId, open: load }
            : undefined
        }
      >
        <span
          aria-label={usageLabel}
          title={usageLabel}
          className={`text-xs font-mono ${colorClass}`}
        >
          {visibleUsage}
        </span>
      </BottomMenuAlertPopover>
      {sessionId && (
        <span id={descriptionId} hidden>
          {usageLabel}
        </span>
      )}
      {view && view.sessionId === sessionId && (
        <ContextWindowDialog
          view={view}
          totalTokens={totalTokens}
          tokenLimit={tokenLimit}
          estimated={estimated}
          managesOwnContext={managesOwnContext}
          onRefresh={() => load(view.restoreFocus)}
          restoreFocus={view.restoreFocus}
          onClose={() => setView(null)}
        />
      )}
    </div>
  );
}
