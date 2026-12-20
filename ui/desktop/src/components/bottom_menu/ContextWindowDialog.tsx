import type { GetContextWindowResponse_unstable as ContextWindowReport } from '@repo-makeover/gosling-sdk';
import { RefreshCw } from 'lucide-react';
import { defineMessages, useIntl } from '../../i18n';
import { Button } from '../ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '../ui/dialog';

const i18n = defineMessages({
  title: { id: 'chatInput.contextWindow', defaultMessage: 'Context window' },
  estimate: { id: 'contextWindow.estimate', defaultMessage: 'Active context estimate' },
  lastRequest: { id: 'contextWindow.lastRequest', defaultMessage: 'Last model request' },
  meter: {
    id: 'contextWindow.meter',
    defaultMessage: '{used, number} of {limit, number} tokens ({percent} of the effective limit)',
  },
  limit: { id: 'contextWindow.limit', defaultMessage: 'Effective limit' },
  managed: {
    id: 'contextWindow.managed',
    defaultMessage:
      'The connected CLI manages its own context. The effective limit is a reference.',
  },
  loading: { id: 'contextWindow.loading', defaultMessage: 'Loading token counts…' },
  failed: {
    id: 'contextWindow.failed',
    defaultMessage: 'Could not load token counts for this chat.',
  },
  retry: { id: 'contextWindow.retry', defaultMessage: 'Try again' },
  refresh: { id: 'contextWindow.refresh', defaultMessage: 'Refresh' },
  local: { id: 'contextWindow.local', defaultMessage: 'Local message estimate' },
  count: {
    id: 'contextWindow.count',
    defaultMessage: '{count, plural, one {# token} other {# tokens}}',
  },
  coverage: {
    id: 'contextWindow.coverage',
    defaultMessage:
      '{visible, plural, one {# message counted for the model} other {# messages counted for the model}} · {saved, number} saved',
  },
  omitted: {
    id: 'contextWindow.omitted',
    defaultMessage:
      '{count, plural, one {# older saved message is omitted.} other {# older saved messages are omitted.}} The estimate may include a summary.',
  },
  exclusions: {
    id: 'contextWindow.exclusions',
    defaultMessage: 'Excludes system instructions, tool definitions and non-text content.',
  },
  empty: { id: 'contextWindow.empty', defaultMessage: 'No messages to count yet.' },
  user: { id: 'contextWindow.user', defaultMessage: 'Your messages' },
  assistant: { id: 'contextWindow.assistant', defaultMessage: 'Assistant replies' },
  background: { id: 'contextWindow.background', defaultMessage: 'Model-only text' },
  toolCalls: { id: 'contextWindow.toolCalls', defaultMessage: 'Tool calls' },
  toolResults: { id: 'contextWindow.toolResults', defaultMessage: 'Tool results' },
  framing: { id: 'contextWindow.framing', defaultMessage: 'Message formatting' },
  history: { id: 'contextWindow.history', defaultMessage: 'Provider-reported tokens' },
  input: { id: 'contextWindow.input', defaultMessage: 'Session input' },
  output: { id: 'contextWindow.output', defaultMessage: 'Session output' },
  details: { id: 'contextWindow.details', defaultMessage: 'Latest context checks' },
  budget: { id: 'contextWindow.budget', defaultMessage: 'Token budget before processing' },
  system: { id: 'contextWindow.system', defaultMessage: 'System instructions' },
  definitions: { id: 'contextWindow.definitions', defaultMessage: 'Tool definitions' },
  messages: { id: 'contextWindow.messages', defaultMessage: 'Messages' },
  preview: { id: 'contextWindow.preview', defaultMessage: 'Selection preview (not applied)' },
  applied: { id: 'contextWindow.applied', defaultMessage: 'Applied selection' },
  before: { id: 'contextWindow.before', defaultMessage: 'Tokens before' },
  after: { id: 'contextWindow.after', defaultMessage: 'Tokens after' },
  dropped: { id: 'contextWindow.dropped', defaultMessage: 'Blocks dropped' },
  summarized: { id: 'contextWindow.summarized', defaultMessage: 'Blocks summarized' },
});

export type ContextWindowRead =
  | { status: 'loading' }
  | { status: 'failed' }
  | { status: 'ready'; report: ContextWindowReport };

interface ContextWindowDialogProps {
  view: ContextWindowRead;
  totalTokens: number;
  tokenLimit: number;
  estimated: boolean;
  managesOwnContext: boolean;
  onRefresh: () => void;
  restoreFocus: () => void;
  onClose: () => void;
}

interface Count {
  label: keyof typeof i18n;
  value: number;
  color?: string;
}

function Counts({ items }: { items: Count[] }) {
  const intl = useIntl();
  return (
    <dl className="grid gap-x-6 gap-y-2 text-xs sm:grid-cols-2">
      {items.map(({ label, value, color }) => (
        <div key={label} className="flex items-baseline justify-between gap-2">
          <dt className="flex items-center gap-2 text-text-secondary">
            {color && <span aria-hidden="true" className={`size-2 shrink-0 rounded-sm ${color}`} />}
            {intl.formatMessage(i18n[label])}
          </dt>
          <dd className="tabular-nums font-medium">{intl.formatNumber(value)}</dd>
        </div>
      ))}
    </dl>
  );
}

function Report({ report }: { report: ContextWindowReport }) {
  const intl = useIntl();
  const { lastBudget, lastSelection } = report;
  const categories: Count[] = [
    { label: 'user', value: report.userTokens, color: 'bg-blue-500' },
    { label: 'assistant', value: report.assistantTokens, color: 'bg-violet-500' },
    { label: 'background', value: report.backgroundTokens, color: 'bg-teal-500' },
    { label: 'toolCalls', value: report.toolCallTokens, color: 'bg-amber-500' },
    { label: 'toolResults', value: report.toolResultTokens, color: 'bg-rose-500' },
    { label: 'framing', value: report.framingTokens, color: 'bg-slate-400' },
  ];
  // The local message snapshot, provider accounting and prior budget have different scopes.
  const total = categories.reduce((sum, { value }) => sum + value, 0);
  const provider: Count[] = [];
  if (report.lastRequestTokens != null)
    provider.push({ label: 'lastRequest', value: report.lastRequestTokens });
  if (report.sessionInputTokens != null)
    provider.push({ label: 'input', value: report.sessionInputTokens });
  if (report.sessionOutputTokens != null)
    provider.push({ label: 'output', value: report.sessionOutputTokens });

  return (
    <>
      <section className="space-y-3 rounded-lg border border-border-primary p-4">
        <div>
          <div className="flex flex-wrap items-baseline justify-between gap-x-3 font-medium">
            <h3>{intl.formatMessage(i18n.local)}</h3>
            <span className="tabular-nums">{intl.formatMessage(i18n.count, { count: total })}</span>
          </div>
          <p className="mt-1 text-xs text-text-secondary">
            {intl.formatMessage(i18n.coverage, {
              visible: report.visibleMessages,
              saved: report.savedMessages,
            })}
          </p>
        </div>
        {total > 0 ? (
          <>
            <div className="flex h-2.5 overflow-hidden rounded-full" aria-hidden="true">
              {categories.map(({ label, value, color }) => (
                <span
                  key={label}
                  className={color}
                  style={{ width: `${(100 * value) / total}%` }}
                />
              ))}
            </div>
            <Counts items={categories} />
          </>
        ) : (
          <p className="text-sm text-text-secondary">{intl.formatMessage(i18n.empty)}</p>
        )}
        {report.olderMessagesOmitted > 0 && (
          <p className="text-xs text-text-primary">
            {intl.formatMessage(i18n.omitted, { count: report.olderMessagesOmitted })}
          </p>
        )}
        <p className="text-xs text-text-secondary">{intl.formatMessage(i18n.exclusions)}</p>
      </section>

      {provider.length > 0 && (
        <section className="space-y-2">
          <h3 className="font-medium">{intl.formatMessage(i18n.history)}</h3>
          <Counts items={provider} />
        </section>
      )}

      {(lastBudget || lastSelection) && (
        <details className="space-y-3 border-t border-border-primary pt-3">
          <summary className="cursor-pointer text-sm font-medium">
            {intl.formatMessage(i18n.details)}
          </summary>
          {lastBudget && (
            <section className="space-y-2">
              <h4 className="font-medium">{intl.formatMessage(i18n.budget)}</h4>
              <Counts
                items={[
                  { label: 'system', value: lastBudget.systemTokens },
                  { label: 'definitions', value: lastBudget.toolDefinitionTokens },
                  { label: 'messages', value: lastBudget.messageTokens },
                  { label: 'limit', value: lastBudget.contextLimit },
                ]}
              />
            </section>
          )}
          {lastSelection && (
            <section className="space-y-2">
              <h4 className="font-medium">
                {intl.formatMessage(lastSelection.shadow ? i18n.preview : i18n.applied)}
              </h4>
              <Counts
                items={[
                  { label: 'before', value: lastSelection.beforeTokens },
                  { label: 'after', value: lastSelection.afterTokens },
                  { label: 'dropped', value: lastSelection.droppedBlocks },
                  { label: 'summarized', value: lastSelection.summarizedBlocks },
                ]}
              />
            </section>
          )}
        </details>
      )}
    </>
  );
}

export function ContextWindowDialog({
  view,
  totalTokens,
  tokenLimit,
  estimated,
  managesOwnContext,
  onRefresh,
  restoreFocus,
  onClose,
}: ContextWindowDialogProps) {
  const intl = useIntl();
  const hasReading = estimated || totalTokens > 0;
  const meterLabel = estimated && !managesOwnContext ? i18n.estimate : i18n.lastRequest;
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      <DialogContent
        className="max-h-[90dvh] overflow-y-auto text-sm text-text-primary sm:max-w-[34rem]"
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          if (document.activeElement === document.body) restoreFocus();
        }}
      >
        <DialogHeader className="mb-0 text-left">
          <div className="flex flex-wrap items-center justify-between gap-2 pr-7">
            <DialogTitle>{intl.formatMessage(i18n.title)}</DialogTitle>
            <Button
              type="button"
              variant="ghost"
              size="xs"
              disabled={view.status === 'loading'}
              onClick={onRefresh}
            >
              <RefreshCw aria-hidden="true" />
              {intl.formatMessage(view.status === 'failed' ? i18n.retry : i18n.refresh)}
            </Button>
          </div>
          <DialogDescription>
            <span className="block text-xs">
              {intl.formatMessage(hasReading ? meterLabel : i18n.limit)}
            </span>
            <span className="text-base font-medium tabular-nums text-text-primary">
              {hasReading
                ? intl.formatMessage(i18n.meter, {
                    used: totalTokens,
                    limit: tokenLimit,
                    percent: intl.formatNumber(totalTokens / tokenLimit, { style: 'percent' }),
                  })
                : intl.formatMessage(i18n.count, { count: tokenLimit })}
            </span>
            {managesOwnContext && (
              <span className="block mt-1 text-xs">{intl.formatMessage(i18n.managed)}</span>
            )}
          </DialogDescription>
        </DialogHeader>
        {view.status === 'loading' && <p role="status">{intl.formatMessage(i18n.loading)}</p>}
        {view.status === 'failed' && <p role="alert">{intl.formatMessage(i18n.failed)}</p>}
        {view.status === 'ready' && <Report report={view.report} />}
      </DialogContent>
    </Dialog>
  );
}
