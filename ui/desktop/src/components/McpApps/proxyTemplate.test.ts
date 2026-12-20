// @vitest-environment node
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import { expect, it, vi } from 'vitest';

const template = readFileSync(
  new URL('../../../../../crates/gosling/src/acp/templates/mcp_app_proxy.html', import.meta.url),
  'utf8'
);
const script = template.match(/<script nonce="[^"]+">([\s\S]*?)<\/script>/)![1];
const nonce = '0e4b4316-931b-45e1-81de-cba59a182802';
const proxyOrigin = 'http://127.0.0.1:30101';
const guestOrigin = 'http://127.0.0.1:30102';
const devOrigin = 'http://localhost:5173';
const guestUrl = guestOrigin + '/mcp-app-guest?nonce=' + nonce;
const resource = { method: 'ui/notifications/sandbox-resource-ready', params: { html: 'App' } };
const message = { jsonrpc: '2.0', method: 'ui/initialize' };

function runProxy(hostOrigin: string, response = { nonce, guestUrl }) {
  const host = { postMessage: vi.fn() };
  const guest = { postMessage: vi.fn() };
  const iframe = {
    style: { setProperty: vi.fn() },
    setAttribute: vi.fn(),
    remove: vi.fn(),
    src: '',
    contentWindow: guest,
  };
  const body = { style: {}, appendChild: vi.fn() };
  const fetch = vi.fn(async () => ({ ok: true, json: async () => response }));
  let receive: ((event: object) => void) | undefined;
  runInNewContext(script.replace('{{GUEST_ORIGIN}}', guestOrigin), {
    console: { error: vi.fn() },
    fetch,
    URLSearchParams,
    document: {
      documentElement: { style: {} },
      body,
      createElement: (tag: string) =>
        tag === 'iframe' ? iframe : { setAttribute: vi.fn(), style: {} },
    },
    window: {
      parent: host,
      location: { origin: proxyOrigin, ancestorOrigins: [hostOrigin], hash: '#secret=test' },
      addEventListener: (_name: string, listener: typeof receive) => {
        receive = listener;
      },
    },
  });
  const send = (source: object, origin: string, data: object) =>
    receive?.({ source, origin, data });
  return { send, fetch, host, guest, iframe, body };
}

it.each([
  [devOrigin, devOrigin],
  ['file://', 'null'],
])('pins both message directions for the %s renderer', async (hostOrigin, hostEventOrigin) => {
  const { send, fetch, host, guest, iframe, body } = runProxy(hostOrigin);
  expect(host.postMessage).toHaveBeenCalledWith(
    expect.objectContaining({ method: 'ui/notifications/sandbox-proxy-ready' }),
    hostOrigin
  );
  send(host, 'https://untrusted.invalid', resource);
  send({}, hostEventOrigin, resource);
  expect(fetch).not.toHaveBeenCalled();

  send(host, hostEventOrigin, resource);
  send(host, hostEventOrigin, resource);
  await vi.waitFor(() => expect(body.appendChild).toHaveBeenCalledWith(iframe));
  expect(fetch).toHaveBeenCalledOnce();
  expect(fetch).toHaveBeenCalledWith(
    proxyOrigin + '/mcp-app-guest',
    expect.objectContaining({
      redirect: 'error',
      mode: 'same-origin',
    })
  );
  expect(iframe.src).toBe(guestUrl);

  send(host, hostEventOrigin, message);
  expect(guest.postMessage).toHaveBeenCalledWith(message, guestOrigin);
  host.postMessage.mockClear();
  send(guest, proxyOrigin, message);
  send({}, guestOrigin, message);
  expect(host.postMessage).not.toHaveBeenCalled();
  send(guest, guestOrigin, message);
  expect(host.postMessage).toHaveBeenCalledWith(message, hostOrigin);
});

it.each(['https://untrusted.invalid', 'http://localhost.invalid', 'null', ''])(
  'refuses an unexpected parent %s',
  (origin) => {
    const { send, host, fetch } = runProxy(origin);
    send(host, origin, resource);
    expect(host.postMessage).not.toHaveBeenCalled();
    expect(fetch).not.toHaveBeenCalled();
  }
);

it.each([
  { nonce, guestUrl: guestUrl.replace(guestOrigin, proxyOrigin) },
  { nonce, guestUrl: guestUrl.replace(guestOrigin, 'http://127.0.0.1:30000') },
  { nonce, guestUrl: guestUrl.replace(guestOrigin, 'https://untrusted.invalid') },
  { nonce, guestUrl: guestUrl + '#extra' },
  { nonce, guestUrl: guestUrl.replace('guest', 'other') },
  { nonce, guestUrl: 'javascript:void(0)' },
  { nonce: 'bad', guestUrl: guestUrl.replace(nonce, 'bad') },
  { nonce: nonce.replace('0e', '1e'), guestUrl },
])('rejects an unexpected guest destination %j', async (response) => {
  const { send, host, body, iframe } = runProxy(devOrigin, response);
  send(host, devOrigin, resource);
  await vi.waitFor(() => expect(body.appendChild).toHaveBeenCalledOnce());
  expect(body.appendChild).not.toHaveBeenCalledWith(iframe);
  expect(iframe.src).toBe('');
});
