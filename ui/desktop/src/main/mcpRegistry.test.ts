// @vitest-environment node
import { afterEach, describe, expect, it, vi } from 'vitest';
import { searchMcpRegistry } from './mcpRegistry';
import { REGISTRY_MAX_BYTES, REGISTRY_SEARCH_URL } from '../utils/mcpRegistry';

describe('Registry search transport', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('queries a fixed endpoint with the latest versions, no credentials or redirects', async () => {
    const fetch = vi.fn().mockResolvedValue(
      Response.json({
        servers: [
          {
            server: {
              name: 'io.github.example/test',
              version: '1.0.0',
              description: 'Test server',
              remotes: [{ type: 'streamable-http', url: 'https://example.com/mcp' }],
            },
          },
        ],
      })
    );
    vi.stubGlobal('fetch', fetch);
    await expect(searchMcpRegistry('example/test')).resolves.toMatchObject([
      { name: 'io.github.example/test' },
    ]);
    const [url, options] = fetch.mock.calls[0];
    expect(url.href).toBe(REGISTRY_SEARCH_URL + '?version=latest&search=example%2Ftest&limit=30');
    expect(options).toMatchObject({
      redirect: 'error',
      credentials: 'omit',
      signal: expect.any(globalThis.AbortSignal),
    });
    expect(fetch).toHaveBeenCalledOnce();
  });

  it('rejects arbitrary network destinations and non-name queries', async () => {
    const fetch = vi.fn();
    vi.stubGlobal('fetch', fetch);
    for (const query of [null, {}, 'x', 'x'.repeat(101), 'https://example.com', 'abc&version=1']) {
      await expect(searchMcpRegistry(query)).rejects.toThrow('server name');
    }
    expect(fetch).not.toHaveBeenCalled();
  });

  it('rejects large responses without content-length and errors on malformed responses', async () => {
    const fetch = vi
      .fn()
      .mockResolvedValueOnce(new Response('x'.repeat(REGISTRY_MAX_BYTES + 1)))
      .mockResolvedValueOnce(Response.json({ unexpected: true }))
      .mockResolvedValueOnce(new Response(null, { status: 500 }));
    vi.stubGlobal('fetch', fetch);
    await expect(searchMcpRegistry('weather')).rejects.toThrow('1 MiB');
    await expect(searchMcpRegistry('weather')).rejects.toThrow('Invalid MCP Registry');
    await expect(searchMcpRegistry('weather')).rejects.toThrow('Could not load');
  });
});
