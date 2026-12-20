import {
  registryCandidates,
  REGISTRY_MAX_BYTES,
  REGISTRY_SEARCH_URL,
  type RegistryCandidate,
} from '../utils/mcpRegistry';

export async function searchMcpRegistry(query: unknown): Promise<RegistryCandidate[]> {
  if (typeof query !== 'string' || !/^[\w./-]{3,100}$/.test(query)) {
    throw new Error('Enter 3–100 characters of a server name.');
  }
  const url = new URL(REGISTRY_SEARCH_URL);
  url.search = new URLSearchParams({ version: 'latest', search: query, limit: '30' }).toString();
  const response = await fetch(url, {
    headers: { Accept: 'application/json' },
    credentials: 'omit',
    redirect: 'error',
    signal: globalThis.AbortSignal.timeout(10_000),
  });
  if (
    !response.ok ||
    !response.body ||
    Number(response.headers.get('content-length')) > REGISTRY_MAX_BYTES
  ) {
    await response.body?.cancel();
    throw new Error('Could not load MCP Registry results.');
  }

  const reader = response.body.getReader();
  const chunks: Uint8Array[] = [];
  let size = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > REGISTRY_MAX_BYTES) throw new Error('MCP Registry response exceeded 1 MiB.');
      chunks.push(value);
    }
  } finally {
    await reader.cancel().catch(() => {});
  }
  const document = JSON.parse(Buffer.concat(chunks).toString('utf8'));
  if (!Array.isArray(document?.servers)) throw new Error('Invalid MCP Registry response.');
  return registryCandidates(document);
}
