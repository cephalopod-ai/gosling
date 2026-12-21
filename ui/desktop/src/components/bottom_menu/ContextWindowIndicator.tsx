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
  limit: { id: 'contextWindow.limit', defaultMessage: 'Effective limit' },
});

interface ContextWindowIndicatorProps {
  sessionId: string | null;
  totalTokens: number;
  tokenLimit: number;
  alerts: Alert[];
  estimated?: boolean;
  lastRequestTokens?: number;
  narrow?: boolean;
  // Persistent-session CLI/ACP providers (e.g. Claude Code) manage their own
  // context — Gosling can't compact it and this number isn't heading toward a
  // Gosling-triggered failure, so it shouldn't wear the same orange/red
  // "action needed" escalation as a context Gosling actually controls.
  managesOwnContext?: boolean;
}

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
  narrow = false,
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

  const percentage = (totalTokens / tokenLimit) * 100;
  const colorClass = getProgressColor(percentage, managesOwnContext);
  const hasRequest = totalTokens > 0 || lastRequestTokens != null;
  const reading = estimated ? 'estimate' : hasRequest ? 'lastRequest' : 'limit';
  const formatTokenCount = (count: number) =>
    intl
      .formatNumber(count, { notation: 'compact', maximumSignificantDigits: 3 })
      .replace(/K$/, 'k');
  const used = formatTokenCount(totalTokens);
  const limit = formatTokenCount(tokenLimit);
  const formattedUsage = `${used} of ${limit} effective context limit`;
  let label: string;
  if (reading === 'estimate') {
    label = `Active context estimate: ${formattedUsage}`;
    if (lastRequestTokens != null)
      label += `. Last model request: ${formatTokenCount(lastRequestTokens)}`;
  } else if (reading === 'lastRequest') {
    label = `${managesOwnContext ? 'Last request' : 'Last model request'}: ${formattedUsage}`;
  } else {
    label = `${intl.formatMessage(i18n.limit)}: ${limit}`;
  }
  const usageLabel = managesOwnContext
    ? `Context managed by the connected CLI tool. ${label}`
    : label;
  const numerator = reading === 'limit' ? '—' : `${used} ${estimated ? 'est' : 'req'}`;
  const visibleUsage = narrow
    ? reading === 'limit'
      ? limit
      : intl.formatNumber(totalTokens / tokenLimit, { style: 'percent' })
    : `${numerator} / ${limit}`;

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
          className={`text-xs font-mono whitespace-nowrap ${colorClass}`}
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
          reading={reading}
          managesOwnContext={managesOwnContext}
          onRefresh={() => load(view.restoreFocus)}
          restoreFocus={view.restoreFocus}
          onClose={() => setView(null)}
        />
      )}
    </div>
  );
}
