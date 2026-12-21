import React, { useState, useEffect, useRef } from 'react';
import { IoIosCloseCircle, IoIosWarning, IoIosInformationCircle } from 'react-icons/io';
import { FaPencilAlt, FaSave } from 'react-icons/fa';
import { cn } from '../../utils';
import { errorMessage } from '../../utils/conversionUtils';
import { Alert, AlertType } from './types';
import { useConfig } from '../ConfigContext';
import { defineMessages, useIntl } from '../../i18n';

const alertIcons: Record<AlertType, React.ReactNode> = {
  [AlertType.Error]: <IoIosCloseCircle className="h-5 w-5" />,
  [AlertType.Warning]: <IoIosWarning className="h-5 w-5" />,
  [AlertType.Info]: <IoIosInformationCircle className="h-5 w-5" />,
};

interface AlertBoxProps {
  alert: Alert;
  className?: string;
  compactButtonEnabled?: boolean;
}

const i18n = defineMessages({
  autoCompactAt: {
    id: 'alertBox.autoCompactAt',
    defaultMessage: 'Auto compact at',
  },
  autoCompactReduceBy: {
    id: 'alertBox.autoCompactReduceBy',
    defaultMessage: 'Reduce by (% of threshold)',
  },
  autoCompactTarget: {
    id: 'alertBox.autoCompactTarget',
    defaultMessage: 'Target: {threshold}% → {target}%',
  },
  autoCompactFullTarget: {
    id: 'alertBox.autoCompactFullTarget',
    defaultMessage: 'Target: full eligible-history compaction',
  },
  disabled: {
    id: 'alertBox.disabled',
    defaultMessage: 'Auto-compaction disabled',
  },
  fullCompaction: {
    id: 'alertBox.fullCompaction',
    defaultMessage: 'Full compaction',
  },
  compactNow: {
    id: 'alertBox.compactNow',
    defaultMessage: 'Compact now',
  },
  editThreshold: {
    id: 'alertBox.editThreshold',
    defaultMessage: 'Edit auto-compaction threshold',
  },
  saveThreshold: {
    id: 'alertBox.saveThreshold',
    defaultMessage: 'Save auto-compaction threshold',
  },
  editReduction: {
    id: 'alertBox.editReduction',
    defaultMessage: 'Edit auto-compaction reduction',
  },
  saveReduction: {
    id: 'alertBox.saveReduction',
    defaultMessage: 'Save auto-compaction reduction',
  },
  failedToSaveThreshold: {
    id: 'alertBox.failedToSaveThreshold',
    defaultMessage: 'Failed to save threshold: {error}',
  },
  failedToSaveReduction: {
    id: 'alertBox.failedToSaveReduction',
    defaultMessage: 'Failed to save reduction: {error}',
  },
});

const alertStyles: Record<AlertType, string> = {
  [AlertType.Error]: 'bg-[#d7040e] text-white',
  [AlertType.Warning]: 'bg-[#cc4b03] text-white',
  [AlertType.Info]: 'dark:bg-white dark:text-black bg-black text-white',
};

interface EditablePercentPreferenceProps {
  configKey: string;
  defaultValue: number;
  minPercent: number;
  label: string;
  zeroLabel: string;
  editLabel: string;
  saveLabel: string;
  failedMessage: (error: string) => string;
  onLoaded?: (value: number) => void;
  onSaved?: (value: number) => void;
}

// Shared by the auto-compact threshold and reduction controls below: both are a
// config value stored as a 0-1 fraction, edited in the UI as a whole percentage,
// with the same load / inline-edit / save interaction.
const EditablePercentPreference = ({
  configKey,
  defaultValue,
  minPercent,
  label,
  zeroLabel,
  editLabel,
  saveLabel,
  failedMessage,
  onLoaded,
  onSaved,
}: EditablePercentPreferenceProps) => {
  const { read, upsert } = useConfig();
  const actionRef = useRef<HTMLButtonElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const hasSaved = useRef(false);
  const [isEditing, setIsEditing] = useState(false);
  const [loadedValue, setLoadedValue] = useState<number>(defaultValue);
  const [draftPercent, setDraftPercent] = useState<number | null>(null);
  const [isSaving, setIsSaving] = useState(false);

  useEffect(() => {
    const loadValue = async () => {
      try {
        const value = await read(configKey, false);
        if (!hasSaved.current && typeof value === 'number') {
          setLoadedValue(value);
          onLoaded?.(value);
        }
      } catch (err) {
        console.error(`Error fetching ${configKey}:`, err);
      }
    };

    loadValue();
  }, [configKey, onLoaded, read]);

  const finishEditing = () => {
    // Moving focus before removing the field keeps the surrounding popover open.
    if (document.activeElement === inputRef.current) actionRef.current?.focus();
    setIsEditing(false);
  };

  const handleSave = async () => {
    if (isSaving) return;
    if (draftPercent === null) return finishEditing();

    setIsSaving(true);
    try {
      const newValue = draftPercent / 100;

      await upsert(configKey, newValue, false);

      hasSaved.current = true;
      finishEditing();
      setLoadedValue(newValue);
      onSaved?.(newValue);
    } catch (error) {
      console.error(`Error saving ${configKey}:`, error);
      window.alert(failedMessage(errorMessage(error, 'Unknown error')));
    } finally {
      setIsSaving(false);
    }
  };

  return (
    <div
      className="flex items-center justify-center gap-1 min-h-[20px]"
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || !isEditing) return;
        event.stopPropagation();
        if (!isSaving) finishEditing();
      }}
    >
      {isEditing ? (
        <>
          <span className="text-[10px] opacity-70">{label}</span>
          <input
            ref={inputRef}
            aria-label={label}
            type="number"
            min={minPercent}
            max="99"
            step="1"
            value={draftPercent ?? Math.round(loadedValue * 100)}
            onChange={(e) => {
              const val = parseInt(e.target.value, 10);
              if (e.target.value === '') {
                setDraftPercent(minPercent);
              } else if (!isNaN(val)) {
                setDraftPercent(Math.max(minPercent, Math.min(99, val)));
              }
            }}
            onKeyDown={(e) => {
              if (isSaving) return;
              if (e.key === 'Enter') {
                e.preventDefault();
                handleSave();
              }
            }}
            onFocus={(e) => {
              e.target.select();
            }}
            onClick={(e) => {
              e.stopPropagation();
            }}
            className="w-12 px-1 text-[10px] bg-white/10 border border-current/30 rounded text-center focus:bg-white/20 focus:border-current/50 transition-colors"
            readOnly={isSaving}
            autoFocus
          />
          <span className="text-[10px] opacity-70">%</span>
        </>
      ) : (
        <span className="text-[10px] opacity-70">
          {loadedValue === 0 ? zeroLabel : `${label} ${Math.round(loadedValue * 100)}%`}
        </span>
      )}
      <button
        ref={actionRef}
        type="button"
        aria-label={isEditing ? saveLabel : editLabel}
        aria-disabled={isSaving}
        onClick={() => {
          if (isEditing) {
            void handleSave();
          } else {
            setDraftPercent(null);
            setIsEditing(true);
          }
        }}
        className="flex size-6 shrink-0 items-center justify-center rounded hover:opacity-80 aria-disabled:opacity-50 cursor-pointer"
      >
        {isEditing ? (
          <FaSave aria-hidden="true" className="size-3" />
        ) : (
          <FaPencilAlt aria-hidden="true" className="size-3" />
        )}
      </button>
    </div>
  );
};

export const AlertBox = ({ alert, className }: AlertBoxProps) => {
  const intl = useIntl();
  const [autoCompactThreshold, setAutoCompactThreshold] = useState(0.8);
  const [autoCompactReduction, setAutoCompactReduction] = useState(0.15);
  const targetPercent = Math.round(autoCompactThreshold * (1 - autoCompactReduction) * 100);

  return (
    <div className={cn('flex flex-col gap-2 px-3 py-3', alertStyles[alert.type], className)}>
      {alert.progress ? (
        <div className="flex flex-col gap-2">
          <EditablePercentPreference
            configKey="GOSLING_AUTO_COMPACT_THRESHOLD"
            defaultValue={0.8}
            minPercent={0}
            label={intl.formatMessage(i18n.autoCompactAt)}
            zeroLabel={intl.formatMessage(i18n.disabled)}
            editLabel={intl.formatMessage(i18n.editThreshold)}
            saveLabel={intl.formatMessage(i18n.saveThreshold)}
            failedMessage={(error) => intl.formatMessage(i18n.failedToSaveThreshold, { error })}
            onLoaded={setAutoCompactThreshold}
            onSaved={(value) => {
              setAutoCompactThreshold(value);
              alert.onThresholdChange?.(value);
            }}
          />
          <EditablePercentPreference
            configKey="GOSLING_AUTO_COMPACT_REDUCTION"
            defaultValue={0.15}
            minPercent={0}
            label={intl.formatMessage(i18n.autoCompactReduceBy)}
            zeroLabel={intl.formatMessage(i18n.fullCompaction)}
            editLabel={intl.formatMessage(i18n.editReduction)}
            saveLabel={intl.formatMessage(i18n.saveReduction)}
            failedMessage={(error) => intl.formatMessage(i18n.failedToSaveReduction, { error })}
            onLoaded={setAutoCompactReduction}
            onSaved={setAutoCompactReduction}
          />
          {autoCompactThreshold > 0 && (
            <span className="text-[10px] text-center opacity-70">
              {autoCompactReduction === 0
                ? intl.formatMessage(i18n.autoCompactFullTarget)
                : intl.formatMessage(i18n.autoCompactTarget, {
                    threshold: Math.round(autoCompactThreshold * 100),
                    target: targetPercent,
                  })}
            </span>
          )}
          {alert.showCompactButton && alert.onCompact && (
            <button
              onClick={(e) => {
                e.preventDefault();
                e.stopPropagation();
                alert.onCompact!();
              }}
              disabled={alert.compactButtonDisabled}
              className={cn(
                'flex min-h-6 items-center justify-center gap-1.5 text-[11px]',
                alert.compactButtonDisabled
                  ? 'opacity-50 cursor-not-allowed'
                  : 'hover:opacity-80 cursor-pointer'
              )}
            >
              {alert.compactIcon}
              <span>{intl.formatMessage(i18n.compactNow)}</span>
            </button>
          )}
        </div>
      ) : (
        <>
          <div className="flex items-center gap-2">
            <div className="flex-shrink-0">{alertIcons[alert.type]}</div>
            <div className="flex flex-col gap-2 flex-1">
              <span className="text-[11px] break-words whitespace-pre-line">{alert.message}</span>
              {alert.action && (
                <a
                  role="button"
                  onClick={(e) => {
                    e.preventDefault();
                    e.stopPropagation();
                    alert.action?.onClick();
                  }}
                  className="text-[11px] text-left underline hover:opacity-80 cursor-pointer outline-none"
                >
                  {alert.action.text}
                </a>
              )}
            </div>
          </div>
        </>
      )}
    </div>
  );
};
