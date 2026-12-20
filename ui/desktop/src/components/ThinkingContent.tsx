import { useState, useEffect } from 'react';
import { AppEvents } from '../constants/events';
import { defineMessages, useIntl } from '../i18n';
import MarkdownContent from './MarkdownContent';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from './ui/collapsible';
import Expand from './ui/Expand';

const i18n = defineMessages({
  thinking: {
    id: 'thinkingContent.thinking',
    defaultMessage: 'Thinking',
  },
});

interface ThinkingContentProps {
  content: string;
  isThinking: boolean;
}

export default function ThinkingContent({ content, isThinking }: ThinkingContentProps) {
  const intl = useIntl();
  const [manualToggle, setManualToggle] = useState<boolean | null>(null);
  const [expandThinking, setExpandThinking] = useState(false);

  useEffect(() => {
    if (!isThinking) return;
    let current = true;
    const handleChange = (event: Event) => {
      current = false;
      setExpandThinking((event as CustomEvent<boolean>).detail);
    };
    window.addEventListener(AppEvents.EXPAND_THINKING_CHANGED, handleChange);
    window.electron
      .getSetting('expandThinking')
      .then((enabled) => {
        if (current) setExpandThinking(enabled === true);
      })
      .catch(() => {
        if (current) setExpandThinking(false);
      });
    return () => {
      current = false;
      window.removeEventListener(AppEvents.EXPAND_THINKING_CHANGED, handleChange);
    };
  }, [isThinking]);

  const expanded = manualToggle ?? (isThinking && expandThinking);

  return (
    <Collapsible open={expanded} onOpenChange={(open) => setManualToggle(open)} className="mb-2">
      <CollapsibleTrigger className="flex items-center gap-1.5 text-xs text-text-secondary hover:text-text-primary transition-colors cursor-pointer">
        <Expand size={3} isExpanded={expanded} />
        <span className="italic">{intl.formatMessage(i18n.thinking)}</span>
      </CollapsibleTrigger>
      <CollapsibleContent>
        <div className="mt-1 ml-[18px] text-xs text-text-secondary italic">
          <MarkdownContent content={content} />
        </div>
      </CollapsibleContent>
    </Collapsible>
  );
}
