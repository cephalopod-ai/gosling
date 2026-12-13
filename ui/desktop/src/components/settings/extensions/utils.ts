import type { FixedExtensionEntry } from '../../ConfigContext';
import type { ExtensionConfig } from '../../../types/extensions';
import { parse as parseShellQuote } from 'shell-quote';

// Default extension timeout in seconds
// TODO: keep in sync with rust better

export const DEFAULT_EXTENSION_TIMEOUT = 300;

/**
 * Converts an extension name to a key format
 * TODO: need to keep this in sync better with `name_to_key` on the rust side
 */
export function nameToKey(name: string): string {
  return name
    .split('')
    .filter((char) => !char.match(/\s/))
    .join('')
    .toLowerCase();
}

export interface ExtensionFormData {
  name: string;
  description: string;
  type: 'stdio' | 'sse' | 'streamable_http' | 'builtin';
  cmd?: string;
  endpoint?: string;
  enabled: boolean;
  timeout?: number;
  envVars: {
    key: string;
    value: string;
    isEdited?: boolean;
  }[];
  headers: {
    key: string;
    value: string;
    isEdited?: boolean;
  }[];
  installation_notes?: string;
  available_tools?: string[];
  socket?: string | null;
  client_id?: string | null;
  client_secret_key?: string | null;
  scopes?: string[] | null;
}

export function getDefaultFormData(): ExtensionFormData {
  return {
    name: '',
    description: '',
    type: 'stdio',
    cmd: '',
    endpoint: '',
    enabled: true,
    timeout: 300,
    envVars: [],
    headers: [],
  };
}

function savedHeaderKey(value: string) {
  return /^\$\{(GOSLING_HTTP_HEADER_[A-F0-9]{20})\}$/.exec(value)?.[1];
}

export function extensionToFormData(extension: FixedExtensionEntry): ExtensionFormData {
  // Type guard: Check if 'envs' property exists for this variant
  const hasEnvs = extension.type === 'streamable_http' || extension.type === 'stdio';

  // Handle both envs (legacy) and env_keys (new secrets)
  let envVars = [];

  // Add legacy envs with their values
  if (hasEnvs && extension.envs) {
    envVars.push(
      ...Object.entries(extension.envs).map(([key, value]) => ({
        key,
        value: value as string,
        isEdited: true, // We want to submit legacy values as secrets to migrate forward
      }))
    );
  }

  // Add env_keys with placeholder values
  if (hasEnvs && extension.env_keys) {
    const headerKeys = new Set(
      extension.type === 'streamable_http'
        ? Object.values(extension.headers ?? {}).map(savedHeaderKey)
        : []
    );
    envVars.push(
      ...extension.env_keys
        .filter(
          (key) =>
            !headerKeys.has(key) && !Object.prototype.hasOwnProperty.call(extension.envs ?? {}, key)
        )
        .map((key) => ({
          key,
          value: '••••••••', // Placeholder for secret values
          isEdited: false, // Mark as not edited initially
        }))
    );
  }

  // Handle headers for streamable_http
  let headers = [];
  if (extension.type === 'streamable_http' && 'headers' in extension && extension.headers) {
    headers.push(
      ...Object.entries(extension.headers).map(([key, value]) => ({
        key,
        value: value as string,
        isEdited: false, // Mark as not edited initially
      }))
    );
  }

  const availableTools =
    'available_tools' in extension
      ? availableToolsOrUndefined(extension.available_tools)
      : undefined;

  return {
    name: extension.name || '',
    description: extension.description || '',
    type:
      extension.type === 'frontend' ||
      extension.type === 'inline_python' ||
      extension.type === 'platform'
        ? 'stdio'
        : extension.type,
    cmd:
      extension.type === 'stdio'
        ? combineCmdAndArgs(extension.cmd, extension.args ?? [])
        : undefined,
    endpoint:
      extension.type === 'streamable_http' || extension.type === 'sse'
        ? (extension.uri ?? undefined)
        : undefined,
    enabled: extension.enabled,
    timeout: 'timeout' in extension ? (extension.timeout ?? undefined) : undefined,
    envVars,
    headers,
    installation_notes: (extension as Record<string, unknown>)['installation_notes'] as
      | string
      | undefined,
    ...(extension.type === 'streamable_http'
      ? {
          socket: extension.socket,
          client_id: extension.client_id,
          client_secret_key: extension.client_secret_key,
          scopes: extension.scopes,
        }
      : {}),
    ...(availableTools ? { available_tools: availableTools } : {}),
  };
}

function availableToolsOrUndefined(availableTools?: string[] | null): string[] | undefined {
  return availableTools && availableTools.length > 0 ? availableTools : undefined;
}

function availableToolsConfig(availableTools?: string[] | null) {
  const normalized = availableToolsOrUndefined(availableTools);
  return normalized ? { available_tools: normalized } : undefined;
}

export function editedCredentials(form: ExtensionFormData) {
  return form.envVars
    .filter(({ isEdited, key }) => isEdited && key)
    .map(({ key, value }) => ({ key, value }));
}

export function createExtensionConfig(formData: ExtensionFormData): ExtensionConfig {
  // Extract just the keys from env vars
  const env_keys = formData.envVars.map(({ key }) => key).filter((key) => key.length > 0);

  if (formData.type === 'stdio') {
    // we put the cmd + args all in the form cmd field but need to split out into cmd + args
    const { cmd, args } = splitCmdAndArgs(formData.cmd || '');

    return {
      type: 'stdio',
      name: formData.name,
      description: formData.description,
      cmd: cmd,
      args: args,
      timeout: formData.timeout,
      ...(env_keys.length > 0 ? { env_keys } : {}),
      ...availableToolsConfig(formData.available_tools),
    };
  } else if (formData.type === 'streamable_http') {
    for (const header of formData.headers) {
      const key = savedHeaderKey(header.value);
      if (key && !env_keys.includes(key)) env_keys.push(key);
    }
    const headers = formData.headers
      .filter(({ key, value }) => key.length > 0 && value.length > 0)
      .reduce(
        (acc, header) => {
          acc[header.key] = header.value;
          return acc;
        },
        {} as Record<string, string>
      );

    return {
      type: 'streamable_http',
      name: formData.name,
      description: formData.description,
      timeout: formData.timeout,
      uri: formData.endpoint || '',
      ...(env_keys.length > 0 ? { env_keys } : {}),
      headers,
      ...(formData.socket ? { socket: formData.socket } : {}),
      ...(formData.client_id ? { client_id: formData.client_id } : {}),
      ...(formData.client_secret_key ? { client_secret_key: formData.client_secret_key } : {}),
      ...(formData.scopes && formData.scopes.length > 0 ? { scopes: formData.scopes } : {}),
      ...availableToolsConfig(formData.available_tools),
    };
  } else if (formData.type === 'builtin') {
    return {
      type: formData.type,
      name: formData.name,
      description: formData.description,
      timeout: formData.timeout,
      ...availableToolsConfig(formData.available_tools),
    };
  } else {
    return {
      type: formData.type,
      name: formData.name,
      description: formData.description,
      uri: formData.endpoint || '',
    };
  }
}

function isWindowsPlatform(): boolean {
  return typeof window !== 'undefined' && window.electron?.platform === 'win32';
}

export function splitCmdAndArgs(str: string): { cmd: string; args: string[] } {
  const trimmed = str.trim();
  if (!trimmed) {
    return { cmd: '', args: [] };
  }

  // shell-quote treats `\` as a POSIX escape character, so a Windows path like
  // `C:\Users\name\ext.js` would lose its backslashes and become `C:Usersnameext.js`.
  // Doubling backslashes on Windows lets them survive parsing (shell-quote unescapes
  // `\\` back to `\`), while still honoring quotes for paths containing spaces.
  const toParse = isWindowsPlatform() ? trimmed.replace(/\\/g, '\\\\') : trimmed;

  const parsed = parseShellQuote(toParse);
  const words = parsed.filter((item): item is string => typeof item === 'string').map(String);

  const cmd = words[0] || '';
  const args = words.slice(1);

  return {
    cmd,
    args,
  };
}

export function combineCmdAndArgs(cmd: string, args: string[]): string {
  return [cmd, ...args]
    .map((a) => {
      if (!a.includes(' ')) return a;
      if (a.includes('"')) return `'${a}'`;
      return `"${a}"`;
    })
    .join(' ');
}

export function extractCommand(link: string): string {
  const url = new URL(link);
  const cmd = url.searchParams.get('cmd') || 'Unknown Command';
  const args = url.searchParams.getAll('arg').map(decodeURIComponent);

  // Combine the command and its arguments into a reviewable format
  return `${cmd} ${args.join(' ')}`.trim();
}

export function extractExtensionName(link: string): string {
  const url = new URL(link);
  const name = url.searchParams.get('name');
  return name ? decodeURIComponent(name) : 'Unknown Extension';
}
