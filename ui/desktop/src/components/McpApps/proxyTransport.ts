import type { Transport } from '@modelcontextprotocol/sdk/shared/transport.js';
import { JSONRPCMessageSchema, type JSONRPCRequest } from '@modelcontextprotocol/sdk/types.js';

// The SDK's PostMessageTransport checks the WindowProxy, which survives navigation,
// and sends to "*". Pin both directions to the origin selected by the main process.
export function createProxyTransport(
  frame: NonNullable<HTMLIFrameElement['contentWindow']>,
  origin: string,
  onAppInitialize: (params: JSONRPCRequest['params']) => void
): Transport {
  function receive(event: MessageEvent) {
    if (event.source !== frame || event.origin !== origin) return;
    const parsed = JSONRPCMessageSchema.safeParse(event.data);
    if (!parsed.success) {
      if (event.data?.jsonrpc === '2.0') {
        transport.onerror?.(new Error('Invalid MCP App JSON-RPC message'));
      }
      return;
    }

    const message = parsed.data;
    // The bundled bridge's initialize schema discards availableDisplayModes.
    if ('method' in message && 'id' in message && message.method === 'ui/initialize') {
      onAppInitialize(message.params);
    }
    transport.onmessage?.(message);
  }

  const transport: Transport = {
    async start() {
      window.addEventListener('message', receive);
    },
    async send(message) {
      frame.postMessage(message, origin);
    },
    async close() {
      window.removeEventListener('message', receive);
      transport.onclose?.();
    },
  };
  return transport;
}
