import type { CreateElicitationRequest } from '@agentclientprotocol/sdk';

export interface ElicitationRequester {
  kind: 'extension' | 'provider';
  name: string;
}

// Only Gosling's live ACP envelope carries host attribution. The message,
// schema, tool name and their nested metadata all belong to the requester.
export function getElicitationRequester(
  request: CreateElicitationRequest
): ElicitationRequester | undefined {
  const host = request._meta?.gosling;
  if (!host || typeof host !== 'object' || !('elicitationRequester' in host)) return undefined;
  const source = host.elicitationRequester;
  if (!source || typeof source !== 'object' || !('kind' in source) || !('name' in source)) {
    return undefined;
  }
  const { kind, name } = source;
  if (
    (kind !== 'extension' && kind !== 'provider') ||
    typeof name !== 'string' ||
    !name.trim() ||
    name.length > 256 ||
    /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(name)
  ) {
    return undefined;
  }
  return { kind, name };
}
