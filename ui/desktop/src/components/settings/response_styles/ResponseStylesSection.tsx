import { useEffect, useState } from 'react';
import { AppEvents } from '../../../constants/events';
import { defineMessages, useIntl } from '../../../i18n';
import { Switch } from '../../ui/switch';
import { all_response_styles, ResponseStyleSelectionItem } from './ResponseStyleSelectionItem';

const i18n = defineMessages({
  expandThinking: {
    id: 'responseStyle.expandThinking',
    defaultMessage: 'Auto-expand thinking blocks',
  },
  expandThinkingDescription: {
    id: 'responseStyle.expandThinkingDescription',
    defaultMessage:
      'Open thinking blocks automatically until the answer starts. You can always open them manually.',
  },
  saveError: {
    id: 'responseStyle.saveThinkingError',
    defaultMessage: 'Could not save the thinking preference. Try again.',
  },
});

export const ResponseStylesSection = () => {
  const intl = useIntl();
  const [currentStyle, setCurrentStyle] = useState('concise');
  const [expandThinking, setExpandThinking] = useState(false);
  const [pending, setPending] = useState(true);
  const [saveError, setSaveError] = useState(false);

  useEffect(() => {
    async function loadResponseStyle() {
      try {
        const settings = await window.electron.getSettings(['responseStyle', 'expandThinking']);
        setCurrentStyle(settings.responseStyle);
        setExpandThinking(settings.expandThinking === true);
      } catch (error) {
        console.error('Error loading response style:', error);
      } finally {
        setPending(false);
      }
    }
    loadResponseStyle();
  }, []);

  const handleExpandThinking = async (checked: boolean) => {
    setPending(true);
    setSaveError(false);
    try {
      await window.electron.setSetting('expandThinking', checked);
      setExpandThinking(checked);
      window.dispatchEvent(new CustomEvent(AppEvents.EXPAND_THINKING_CHANGED, { detail: checked }));
    } catch {
      setSaveError(true);
    } finally {
      setPending(false);
    }
  };

  const handleStyleChange = async (newStyle: string) => {
    setCurrentStyle(newStyle);
    try {
      await window.electron.setSetting('responseStyle', newStyle);
    } catch (error) {
      console.error('Error saving response style:', error);
    }

    // Dispatch custom event to notify other components of the change
    window.dispatchEvent(new CustomEvent(AppEvents.RESPONSE_STYLE_CHANGED));
  };

  return (
    <div className="space-y-1">
      {all_response_styles.map((style) => (
        <ResponseStyleSelectionItem
          key={style.key}
          style={style}
          currentStyle={currentStyle}
          showDescription={true}
          handleStyleChange={handleStyleChange}
        />
      ))}
      <div className="flex items-center justify-between gap-4 p-2">
        <div>
          <h3 className="text-sm text-text-primary">{intl.formatMessage(i18n.expandThinking)}</h3>
          <p className="text-xs text-text-secondary">
            {intl.formatMessage(i18n.expandThinkingDescription)}
          </p>
          {saveError && (
            <p role="alert" className="text-sm text-red-500">
              {intl.formatMessage(i18n.saveError)}
            </p>
          )}
        </div>
        <Switch
          variant="mono"
          checked={expandThinking}
          disabled={pending}
          onCheckedChange={handleExpandThinking}
          aria-label={intl.formatMessage(i18n.expandThinking)}
        />
      </div>
    </div>
  );
};
