import { useState } from 'react';
import { defineMessages, useIntl } from '../../i18n';
import {
  parseServerJson,
  REGISTRY_MAX_BYTES,
  type RegistryCandidate,
} from '../../utils/mcpRegistry';
import { getDefaultFormData, type ExtensionFormData } from '../settings/extensions/utils';
import { Button } from '../ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '../ui/dialog';
import { Input } from '../ui/input';

const i18n = defineMessages({
  title: { id: 'registryImport.title', defaultMessage: 'Import an MCP server' },
  help: {
    id: 'registryImport.help',
    defaultMessage:
      'Review the exact command or endpoint before adding an extension. Registry listings and local files may contain untrusted software.',
  },
  search: { id: 'registryImport.search', defaultMessage: 'Search MCP Registry' },
  query: { id: 'registryImport.query', defaultMessage: 'Server name' },
  local: { id: 'registryImport.local', defaultMessage: 'Choose server.json' },
  paste: { id: 'registryImport.paste', defaultMessage: 'Paste server.json' },
  inspect: { id: 'registryImport.inspect', defaultMessage: 'Inspect JSON' },
  review: { id: 'registryImport.review', defaultMessage: 'Review' },
  searchError: {
    id: 'registryImport.searchError',
    defaultMessage: 'Unable to reach the MCP Registry. Try again or import a local file.',
  },
  invalid: {
    id: 'registryImport.invalid',
    defaultMessage: 'Choose a valid server.json file up to 1 MiB.',
  },
  empty: {
    id: 'registryImport.empty',
    defaultMessage: 'No compatible servers found. Try another name or add a custom extension.',
  },
  formats: {
    id: 'registryImport.formats',
    defaultMessage:
      'Supports public HTTPS Streamable HTTP endpoints and pinned npm or PyPI stdio packages with literal arguments. Other configurations are omitted. Search checks the first 30 matches.',
  },
  notes: {
    id: 'registryImport.notes',
    defaultMessage:
      '{source} · {name} · {version}. Verify the destination before testing or saving. Enter your own credentials and remove unused optional fields.',
  },
  optional: { id: 'registryImport.optional', defaultMessage: 'Optional fields' },
});

interface RegistryImportProps {
  onClose: () => void;
  onReview: (draft: ExtensionFormData) => void;
}

export default function RegistryImport({ onClose, onReview }: RegistryImportProps) {
  const intl = useIntl();
  const [query, setQuery] = useState('');
  const [text, setText] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [results, setResults] = useState<{ source: string; options: RegistryCandidate[] }>();

  const load = async (source: 'search' | 'paste' | File) => {
    const search = source === 'search';
    const file = typeof source === 'string' ? undefined : source;
    setResults(undefined);
    setError('');
    setBusy(true);
    try {
      if (file && file.size > REGISTRY_MAX_BYTES) throw new Error();
      const options = search
        ? await window.electron.searchMcpRegistry(query.trim())
        : parseServerJson(file ? await file.text() : text);
      if (!options.length) setError(intl.formatMessage(i18n.empty));
      else
        setResults({
          source: search ? 'registry.modelcontextprotocol.io' : 'server.json',
          options,
        });
    } catch {
      setError(intl.formatMessage(search ? i18n.searchError : i18n.invalid));
    } finally {
      setBusy(false);
    }
  };

  const review = (option: RegistryCandidate, source: string) => {
    const entries = option.fields.map(({ name }) => ({ key: name, value: '' }));
    const optional = option.fields.filter((field) => !field.required).map((field) => field.name);
    const notes = intl.formatMessage(i18n.notes, {
      source,
      name: option.name,
      version: option.version,
    });
    onReview({
      ...getDefaultFormData(),
      name: option.name,
      description: option.description,
      type: option.type,
      installation_notes: optional.length
        ? notes + ' ' + intl.formatMessage(i18n.optional) + ' — ' + optional.join(', ')
        : notes,
      ...(option.type === 'stdio'
        ? {
            cmd: option.command,
            envVars: entries.map((field) => ({ ...field, inputType: 'password' as const })),
          }
        : { endpoint: option.endpoint, headers: entries }),
    });
  };

  return (
    <Dialog open onOpenChange={onClose}>
      <DialogContent className="sm:max-w-[650px] max-h-[90vh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{intl.formatMessage(i18n.title)}</DialogTitle>
          <DialogDescription>{intl.formatMessage(i18n.help)}</DialogDescription>
        </DialogHeader>
        <form
          className="flex gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            void load('search');
          }}
        >
          <Input
            aria-label={intl.formatMessage(i18n.query)}
            placeholder={intl.formatMessage(i18n.query)}
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setResults(undefined);
            }}
            disabled={busy}
            maxLength={100}
          />
          <Button type="submit" disabled={busy || !/^[\w./-]{3,100}$/.test(query.trim())}>
            {intl.formatMessage(i18n.search)}
          </Button>
        </form>
        <div className="space-y-2 border-t border-border-primary pt-4">
          <label className="flex flex-wrap items-center gap-2 text-sm">
            {intl.formatMessage(i18n.local)}
            <input
              type="file"
              disabled={busy}
              accept=".json,application/json"
              onChange={(event) => {
                const file = event.target.files?.[0];
                event.target.value = '';
                if (file) void load(file);
              }}
            />
          </label>
          <textarea
            className="w-full p-2 border border-border-primary rounded-md bg-background-primary font-mono text-sm"
            rows={3}
            aria-label={intl.formatMessage(i18n.paste)}
            placeholder={intl.formatMessage(i18n.paste)}
            value={text}
            spellCheck={false}
            disabled={busy}
            maxLength={REGISTRY_MAX_BYTES}
            onChange={(event) => {
              setText(event.target.value);
              setResults(undefined);
            }}
          />
          <Button
            variant="secondary"
            onClick={() => void load('paste')}
            disabled={busy || !text.trim()}
          >
            {intl.formatMessage(i18n.inspect)}
          </Button>
        </div>
        <p className="text-xs text-text-secondary">{intl.formatMessage(i18n.formats)}</p>
        {error && (
          <p role="alert" className="text-sm text-red-500">
            {error}
          </p>
        )}
        {results && (
          <ul className="space-y-3" aria-live="polite">
            {results.options.map((option, index) => (
              <li
                key={index}
                className="border-t border-border-primary pt-3 flex gap-3 items-start"
              >
                <div className="min-w-0 flex-1 text-sm break-words">
                  <p className="text-xs text-text-secondary">
                    {results.source} · {option.version}
                  </p>
                  <strong>{option.name}</strong>
                  <p>{option.description}</p>
                  <code className="break-all">
                    {option.type === 'stdio' ? option.command : option.endpoint}
                  </code>
                </div>
                <Button variant="secondary" onClick={() => review(option, results.source)}>
                  {intl.formatMessage(i18n.review)}
                </Button>
              </li>
            ))}
          </ul>
        )}
      </DialogContent>
    </Dialog>
  );
}
