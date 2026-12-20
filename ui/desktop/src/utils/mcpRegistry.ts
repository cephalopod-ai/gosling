export const REGISTRY_MAX_BYTES = 1024 * 1024;
export const REGISTRY_SEARCH_URL = 'https://registry.modelcontextprotocol.io/v0.1/servers';

export type RegistryCandidate = {
  name: string;
  version: string;
  description: string;
  fields: { name: string; required: boolean }[];
} & ({ type: 'stdio'; command: string } | { type: 'streamable_http'; endpoint: string });

type RecordValue = Record<string, unknown>;

function record(value: unknown): value is RecordValue {
  return !!value && typeof value === 'object' && !Array.isArray(value);
}

function fields(value: unknown, header: boolean): RegistryCandidate['fields'] | null {
  if (value === undefined) return [];
  if (!Array.isArray(value) || value.length > 32) return null;
  const names = new Set<string>();
  const result = [];
  for (const field of value) {
    if (!record(field) || typeof field.name !== 'string') return null;
    const name = field.name;
    const pattern = header ? /^[A-Za-z][A-Za-z0-9_-]{0,126}$/ : /^[A-Za-z_][A-Za-z0-9_]{0,126}$/;
    if (!pattern.test(name) || names.has(name.toLowerCase())) return null;
    if (
      header &&
      /^(host|content-length|transfer-encoding|connection|cookie|proxy-.*)$/i.test(name)
    )
      return null;
    if (!header && /^(PATH$|NODE_OPTIONS$|LD_|DYLD_|PYTHONPATH$|GOSLING_|NPM_CONFIG_)/i.test(name))
      return null;
    names.add(name.toLowerCase());
    // Publisher-supplied credential values and defaults never enter the form.
    result.push({ name, required: field.isRequired === true });
  }
  return result;
}

function remoteEndpoint(value: unknown): string | null {
  if (
    typeof value !== 'string' ||
    value.length > 2048 ||
    !/^https:\/\//i.test(value) ||
    /[\s\\{}?#\p{C}]/u.test(value)
  )
    return null;
  try {
    const url = new URL(value);
    if (url.protocol !== 'https:' || url.username || url.password) return null;
    if (
      !/^[a-z0-9.-]+\.[a-z]{2,}$/i.test(url.hostname) ||
      /\.(localhost|local|internal)$/i.test(url.hostname)
    )
      return null;
    return url.href;
  } catch {
    return null;
  }
}

function packageCommand(pkg: RecordValue): string | null {
  const { registryType, identifier, version, registryBaseUrl, runtimeHint, transport } = pkg;
  if (!record(transport) || transport.type !== 'stdio') return null;
  if (
    typeof identifier !== 'string' ||
    identifier.length > 214 ||
    typeof version !== 'string' ||
    version.length > 100
  )
    return null;
  if (registryBaseUrl !== undefined && typeof registryBaseUrl !== 'string') return null;
  const runtime = pkg.runtimeArguments ?? [];
  if (!Array.isArray(runtime) || runtime.length > 1) return null;
  let command: string;
  if (registryType === 'npm') {
    if (
      registryBaseUrl !== undefined &&
      !/^https:\/\/registry\.npmjs\.org\/?$/.test(registryBaseUrl)
    )
      return null;
    if (runtimeHint !== undefined && runtimeHint !== 'npx') return null;
    if (!/^(?:@[a-z0-9][a-z0-9._-]*\/)?[a-z0-9][a-z0-9._-]*$/.test(identifier)) return null;
    if (!/^\d+\.\d+\.\d+(?:-[\w.-]+)?(?:\+[\w.-]+)?$/.test(version)) return null;
    if (runtime.length) {
      const arg = runtime[0];
      if (!record(arg)) return null;
      const flag =
        arg.type === 'positional'
          ? arg.value
          : arg.type === 'named' && arg.value === undefined
            ? arg.name
            : null;
      if (flag !== '-y' && flag !== '--yes') return null;
    }
    command = 'npx -y ' + identifier + '@' + version;
  } else if (registryType === 'pypi') {
    if (
      registryBaseUrl !== undefined &&
      !/^https:\/\/pypi\.org(?:\/simple)?\/?$/.test(registryBaseUrl)
    )
      return null;
    if (runtime.length || (runtimeHint !== undefined && runtimeHint !== 'uvx')) return null;
    if (!/^[A-Za-z0-9](?:[\w.-]*[A-Za-z0-9])?$/.test(identifier)) return null;
    if (!/^\d+(?:\.\d+)*(?:(?:a|b|rc|\.post|\.dev)\d+)?$/.test(version)) return null;
    command = 'uvx ' + identifier + '@' + version;
  } else {
    return null;
  }

  // The editor re-parses a command line. Accept only literal arguments that
  // survive that round trip unchanged and never pass flags to the runtime.
  const args = pkg.packageArguments ?? [];
  if (!Array.isArray(args) || args.length > 32) return null;
  for (const arg of args) {
    if (!record(arg) || arg.isSecret || arg.variables || arg.isRepeated) return null;
    if (arg.type === 'named') {
      if (typeof arg.name !== 'string' || !/^--?[A-Za-z][\w-]{0,63}$/.test(arg.name)) return null;
      command += ' ' + arg.name;
      if (arg.value === undefined && arg.default === undefined && !arg.isRequired) continue;
    } else if (arg.type !== 'positional') {
      return null;
    }
    if (typeof arg.value !== 'string' || !/^[\w./:@+=,-]{1,256}$/.test(arg.value)) return null;
    command += ' ' + arg.value;
  }
  return command;
}

function candidates(entry: unknown): RegistryCandidate[] {
  if (!record(entry)) return [];
  const server = entry.server ?? entry;
  if (!record(server)) return [];
  const meta = record(entry._meta) && entry._meta['io.modelcontextprotocol.registry/official'];
  if (
    record(meta) &&
    ((meta.status !== undefined && meta.status !== 'active') || meta.isLatest === false)
  )
    return [];
  const { name, description, version } = server;
  if (
    typeof name !== 'string' ||
    name.length > 200 ||
    !/^[a-zA-Z0-9][a-zA-Z0-9.-]*\/[a-zA-Z0-9][\w.-]*$/.test(name)
  )
    return [];
  if (
    typeof description !== 'string' ||
    !description.trim() ||
    description.length > 500 ||
    /\p{C}/u.test(description)
  )
    return [];
  if (typeof version !== 'string' || !/^[a-zA-Z0-9][\w.+-]{0,254}$/.test(version)) return [];
  const common = { name, version, description };
  const options: RegistryCandidate[] = [];
  if (Array.isArray(server.remotes)) {
    for (const remote of server.remotes.slice(0, 16)) {
      if (!record(remote) || remote.type !== 'streamable-http') continue;
      const endpoint = remoteEndpoint(remote.url);
      const headers = fields(remote.headers, true);
      if (endpoint && headers)
        options.push({ ...common, type: 'streamable_http', endpoint, fields: headers });
    }
  }
  if (Array.isArray(server.packages)) {
    for (const pkg of server.packages.slice(0, 16)) {
      if (!record(pkg)) continue;
      const command = packageCommand(pkg);
      const environment = fields(pkg.environmentVariables, false);
      if (command && environment)
        options.push({ ...common, type: 'stdio', command, fields: environment });
    }
  }
  return options;
}

export function registryCandidates(document: unknown): RegistryCandidate[] {
  const entries =
    record(document) && Array.isArray(document.servers) ? document.servers : [document];
  const result = new Map<string, RegistryCandidate>();
  for (const entry of entries.slice(0, 100)) {
    for (const option of candidates(entry)) {
      const key = JSON.stringify(option);
      if (!result.has(key)) result.set(key, option);
      if (result.size === 100) return [...result.values()];
    }
  }
  return [...result.values()];
}

export function parseServerJson(text: string): RegistryCandidate[] {
  if (
    text.length > REGISTRY_MAX_BYTES ||
    new TextEncoder().encode(text).length > REGISTRY_MAX_BYTES
  )
    throw new Error('Choose a server.json file under 1 MiB.');
  return registryCandidates(JSON.parse(text));
}
