// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { parseServerJson, registryCandidates, REGISTRY_MAX_BYTES } from './mcpRegistry';
import { splitCmdAndArgs } from '../components/settings/extensions/utils';

const pkg = {
  identifier: '@example/weather',
  version: '1.0.2',
  registryType: 'npm',
  runtimeHint: 'npx',
  transport: { type: 'stdio' },
};
const server = {
  $schema: 'https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json',
  name: 'io.github.example/weather',
  description: 'Weather forecasts',
  version: '1.0.0',
};

describe('MCP Registry server metadata', () => {
  it('accepts direct, wrapped and paginated records without trusting publisher flags or credentials', () => {
    const entry = {
      ...server,
      command: 'ignored',
      is_builtin: true,
      endorsed: true,
      sourceCatalog: 'gosling',
      remotes: [
        {
          type: 'streamable-http',
          url: 'https://example.org/weather',
          headers: [{ name: 'Authorization', isRequired: true, value: 'Bearer secret' }],
        },
      ],
      packages: [
        {
          ...pkg,
          registryBaseUrl: 'https://registry.npmjs.org',
          environmentVariables: [{ name: 'TOKEN', default: 'stored', isSecret: true }],
          runtimeArguments: [{ type: 'positional', value: '-y' }],
          packageArguments: [{ type: 'named', name: '--mode', value: 'daily' }],
        },
      ],
    };
    const expected = registryCandidates(entry);
    expect(expected).toHaveLength(2);
    expect(expected[0]).toMatchObject({
      type: 'streamable_http',
      endpoint: 'https://example.org/weather',
      fields: [{ name: 'Authorization', required: true }],
    });
    expect(expected[1]).toMatchObject({
      type: 'stdio',
      command: 'npx -y @example/weather@1.0.2 --mode daily',
      fields: [{ name: 'TOKEN', required: false }],
    });
    expect(JSON.stringify(expected)).not.toMatch(
      /secret|stored|ignored|endorsed|is_builtin|gosling/
    );
    expect(registryCandidates({ server: entry })).toEqual(expected);
    expect(
      parseServerJson(
        JSON.stringify({ servers: [{ server: entry }, { server: entry }], metadata: { count: 2 } })
      )
    ).toEqual(expected);
  });

  it('generates a pinned PyPI command that survives the editor parser unchanged', () => {
    const [option] = registryCandidates({
      ...server,
      packages: [
        {
          registryType: 'pypi',
          identifier: 'mcp-weather',
          version: '1.2.3',
          transport: { type: 'stdio' },
        },
      ],
    });
    if (option.type !== 'stdio') throw new Error('Expected stdio');
    expect(splitCmdAndArgs(option.command)).toEqual({ cmd: 'uvx', args: ['mcp-weather@1.2.3'] });
  });

  it.each([
    { identifier: '--package=malicious' },
    { identifier: 'owner/repo' },
    { identifier: 'pkg;echo' },
    { runtimeHint: 'bash' },
    { version: 'latest' },
    { version: '1.2.3 && whoami' },
    { runtimeArguments: [{ type: 'positional', value: '--registry=other' }] },
    { runtimeArguments: [{ type: 'named', name: '--yes', value: '--registry=other' }] },
    { runtimeArguments: [{ type: 'named', name: '--package', value: 'other' }] },
    { registryBaseUrl: 'https://other.example' },
    { registryBaseUrl: ['https://registry.npmjs.org'] },
    { registryType: 'oci' },
    { transport: { type: 'streamable-http' } },
    { packageArguments: [{ type: 'positional', value: '$(secret)' }] },
    { packageArguments: [{ type: 'named', name: '--token', value: 'literal', isSecret: true }] },
    { packageArguments: [{ type: 'positional', value: '"unterminated' }] },
    { packageArguments: [{ type: 'positional', value: 'arg --second-argument' }] },
    { packageArguments: [{ type: 'positional', value: 'arg;other' }] },
    { packageArguments: [{ type: 'positional', valueHint: 'directory', isRequired: true }] },
    { environmentVariables: [{ name: 'NODE_OPTIONS' }] },
    { environmentVariables: [{ name: 'TOKEN' }, { name: 'token' }] },
  ])('rejects unsupported package metadata %j', (change) => {
    expect(registryCandidates({ ...server, packages: [{ ...pkg, ...change }] })).toEqual([]);
  });

  it('does not promote raw commands or unsupported transports into local programs', () => {
    expect(
      registryCandidates({
        ...server,
        command: 'ignored',
        type: 'stdio',
        args: ['--run'],
        remotes: [
          { type: 'stdio', command: 'ignored' },
          { type: 'sse', url: 'https://example.org/mcp' },
        ],
      })
    ).toEqual([]);
  });

  it.each([
    'file:///tmp/test',
    'http://example.org',
    'https://127.0.0.1/mcp',
    'https://[::1]/mcp',
    'https://user:pass@example.org',
    'https://{tenant}.example.org',
    'https://example.org/?token=secret',
    'https://localhost/mcp',
    'https://x.localhost/mcp',
    'https://example.org/#fragment',
  ])('refuses unsafe or unresolved remote URLs %s', (url) => {
    expect(registryCandidates({ ...server, remotes: [{ type: 'streamable-http', url }] })).toEqual(
      []
    );
  });

  it('skips inactive and malformed records and bounds local input', () => {
    const entry = { ...server, packages: [pkg] };
    const inactive = {
      server: entry,
      _meta: { 'io.modelcontextprotocol.registry/official': { status: 'deleted' } },
    };
    expect(
      registryCandidates({
        servers: [null, inactive, { ...entry, name: 'x' }, { ...entry, description: 'bad\u202e' }],
      })
    ).toEqual([]);
    expect(() => parseServerJson('x'.repeat(REGISTRY_MAX_BYTES + 1))).toThrow('1 MiB');
    expect(() => parseServerJson('not JSON')).toThrow();
  });
});
