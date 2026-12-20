import { useEffect, useRef, useState, type RefObject } from 'react';
import { Quote } from 'lucide-react';
import { defineMessages, useIntl } from '../../i18n';
import { Button } from '../ui/button';

const i18n = defineMessages({
  quoteSelection: {
    id: 'chatInput.quoteSelection',
    defaultMessage: 'Quote selection',
  },
});

interface QuoteSelectionButtonProps {
  transcriptRef: RefObject<HTMLDivElement | null>;
  onQuote: (text: string) => void;
}

export function QuoteSelectionButton({ transcriptRef, onQuote }: QuoteSelectionButtonProps) {
  const intl = useIntl();
  const [selection, setSelection] = useState('');
  const button = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    const updateSelection = () => {
      const selected = window.getSelection();
      const transcript = transcriptRef.current;
      if (document.activeElement === button.current) return;
      const inMessage = (node: Node | null) =>
        node &&
        transcript?.contains(node) &&
        !node.parentElement?.closest('input, textarea, button, [contenteditable="true"]');
      const text =
        selected &&
        !selected.isCollapsed &&
        inMessage(selected.anchorNode) &&
        inMessage(selected.focusNode)
          ? selected.toString()
          : '';
      setSelection(text.trim() ? text : '');
    };
    document.addEventListener('selectionchange', updateSelection);
    return () => document.removeEventListener('selectionchange', updateSelection);
  }, [transcriptRef]);

  if (!selection) return null;

  return (
    <Button
      ref={button}
      type="button"
      size="xs"
      variant="secondary"
      className="self-start mx-3 mt-2"
      onMouseDown={(event) => event.preventDefault()}
      onBlur={() => setSelection('')}
      onClick={() => {
        onQuote(
          selection
            .split(/\r?\n/)
            .map((line) => `> ${line}`)
            .join('\n')
        );
        window.getSelection()?.removeAllRanges();
        setSelection('');
      }}
    >
      <Quote aria-hidden="true" />
      {intl.formatMessage(i18n.quoteSelection)}
    </Button>
  );
}
