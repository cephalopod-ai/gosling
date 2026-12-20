import { act, render, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { readMcpAppResource } from '../../acp/mcp-apps';
import { IntlTestWrapper } from '../../i18n/test-utils';
import McpAppRenderer from './McpAppRenderer';

class TestBridge {
  onopenlink!: (request: { url: string }) => Promise<{ status: string }>;
  connect = vi.fn();
  close = vi.fn();
  sendSandboxResourceReady = vi.fn();

  constructor() {
    bridges.push(this);
  }
}

const bridges: TestBridge[] = [];
vi.mock('@mcp-ui/client', () => ({
  get AppBridge() {
    return TestBridge;
  },
  PostMessageTransport: class {},
}));
vi.mock('../../acp/mcp-apps', () => ({ readMcpAppResource: vi.fn() }));
vi.mock('../../contexts/ThemeContext', () => ({ useTheme: () => ({ resolvedTheme: 'light' }) }));
vi.mock('../FlyingBird', () => ({ default: () => null }));
vi.mock('../settings/extensions/subcomponents/ExtensionList', () => ({
  formatExtensionName: (name: string) => name,
}));

const originalElectron = window.electron;
const getMcpAppProxyUrl = vi.fn();
const openExternal = vi.fn();
const showMessageBox = vi.fn(async () => ({ response: 1 }));
const source = { sessionId: 'one', extensionName: 'charts', resourceUri: 'ui://app' };
const csp = { connectDomains: ['https://data.example'] };

beforeEach(() => {
  bridges.length = 0;
  vi.clearAllMocks();
  vi.stubGlobal('matchMedia', () => ({ matches: false }));
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      disconnect() {}
    }
  );
  window.electron = {
    ...originalElectron,
    getMcpAppProxyUrl,
    openExternal,
    showMessageBox,
  } as typeof window.electron;
  getMcpAppProxyUrl.mockReset().mockResolvedValue('https://proxy.example/one');
  vi.mocked(readMcpAppResource)
    .mockReset()
    .mockResolvedValue({
      uri: source.resourceUri,
      mimeType: 'text/html',
      text: 'App',
      _meta: { ui: { csp } },
    });
});

afterEach(() => {
  window.electron = originalElectron;
  vi.unstubAllGlobals();
});

it.each([
  { ...source, sessionId: 'two' },
  { ...source, extensionName: 'other' },
  { ...source, resourceUri: 'ui://other' },
])('replaces the HTML, proxy policy and bridge when the resource changes to %j', async (next) => {
  const { container, rerender } = render(<McpAppRenderer {...source} />, {
    wrapper: IntlTestWrapper,
  });
  await waitFor(() => expect(bridges).toHaveLength(1));
  rerender(<McpAppRenderer {...source} />);
  expect(readMcpAppResource).toHaveBeenCalledOnce();
  const nextCsp = { connectDomains: ['https://other.example'] };
  vi.mocked(readMcpAppResource).mockResolvedValueOnce({
    uri: next.resourceUri,
    mimeType: 'text/html',
    text: 'Other app',
    _meta: { ui: { csp: nextCsp } },
  });
  getMcpAppProxyUrl.mockResolvedValueOnce('https://proxy.example/two');
  rerender(<McpAppRenderer {...next} />);
  expect(bridges[0].close).toHaveBeenCalledOnce();
  await waitFor(() => expect(bridges).toHaveLength(2));
  expect(readMcpAppResource).toHaveBeenLastCalledWith(
    next.sessionId,
    next.extensionName,
    next.resourceUri
  );
  expect(getMcpAppProxyUrl).toHaveBeenLastCalledWith(nextCsp);
  const iframe = container.querySelector('iframe')!;
  expect(iframe.src).toBe('https://proxy.example/two');
  await act(async () => {
    window.dispatchEvent(
      new MessageEvent('message', {
        source: iframe.contentWindow,
        data: { method: 'ui/notifications/sandbox-proxy-ready' },
      })
    );
  });
  expect(bridges[1].sendSandboxResourceReady).toHaveBeenCalledWith({
    html: 'Other app',
    csp: nextCsp,
  });
});

it('ignores a late proxy URL for cached HTML once the authoritative policy is loaded', async () => {
  let finish!: (url: string) => void;
  getMcpAppProxyUrl.mockReturnValueOnce(
    new Promise<string>((resolve) => {
      finish = resolve;
    })
  );
  const { container } = render(<McpAppRenderer {...source} cachedHtml="Cached" />, {
    wrapper: IntlTestWrapper,
  });
  await waitFor(() => expect(bridges).toHaveLength(1));
  expect(getMcpAppProxyUrl).toHaveBeenLastCalledWith(csp);
  await act(async () => {
    finish('https://proxy.example/obsolete');
  });
  expect(container.querySelector('iframe')?.src).toBe('https://proxy.example/one');
  expect(bridges).toHaveLength(1);
});

it('ignores a late frame error after replacing a cached app with fresh policy', async () => {
  let load!: () => void;
  vi.mocked(readMcpAppResource).mockReturnValueOnce(
    new Promise((resolve) => {
      load = () =>
        resolve({
          uri: source.resourceUri,
          mimeType: 'text/html',
          text: 'Fresh',
          _meta: { ui: { csp } },
        });
    })
  );
  const { container } = render(<McpAppRenderer {...source} cachedHtml="Cached" />, {
    wrapper: IntlTestWrapper,
  });
  await waitFor(() => expect(bridges).toHaveLength(1));
  const iframe = container.querySelector('iframe')!;
  let fail!: () => void;
  bridges[0].sendSandboxResourceReady.mockReturnValueOnce(
    new Promise((_resolve, reject) => {
      fail = () => reject(new Error('Closed frame'));
    })
  );
  await act(async () => {
    window.dispatchEvent(
      new MessageEvent('message', {
        source: iframe.contentWindow,
        data: { method: 'ui/notifications/sandbox-proxy-ready' },
      })
    );
  });
  expect(bridges[0].sendSandboxResourceReady).toHaveBeenCalledOnce();
  await act(async () => {
    load();
  });
  await waitFor(() => expect(bridges).toHaveLength(2));
  expect(bridges[0].close).toHaveBeenCalledOnce();
  const replacement = container.querySelector('iframe')!;
  expect(replacement).not.toBe(iframe);
  await act(async () => {
    fail();
  });
  expect(container.querySelector('iframe')).toBe(replacement);
  expect(bridges[1].close).not.toHaveBeenCalled();
});

it('ignores a cached sandbox failure batched with a fresh policy', async () => {
  getMcpAppProxyUrl.mockResolvedValueOnce(null);
  const { container } = render(<McpAppRenderer {...source} cachedHtml="Cached" />, {
    wrapper: IntlTestWrapper,
  });
  await waitFor(() => expect(getMcpAppProxyUrl).toHaveBeenLastCalledWith(csp));
  await waitFor(() =>
    expect(container.querySelector('iframe')?.src).toBe('https://proxy.example/one')
  );
});

it('does not leave the frame loading when a replacement resource has empty HTML', async () => {
  const { container, rerender } = render(<McpAppRenderer {...source} />, {
    wrapper: IntlTestWrapper,
  });
  await waitFor(() => expect(bridges).toHaveLength(1));
  vi.mocked(readMcpAppResource).mockResolvedValueOnce({
    uri: 'ui://empty',
    mimeType: 'text/html',
    text: '',
  });
  rerender(<McpAppRenderer {...source} resourceUri="ui://empty" />);
  await waitFor(() => expect(container.textContent).toContain('Failed to load MCP app'));
  expect(container.querySelector('iframe')).toBeNull();
});

it('applies the current CSP to cached HTML when the resource contains only metadata', async () => {
  vi.mocked(readMcpAppResource).mockResolvedValueOnce({
    uri: source.resourceUri,
    mimeType: 'text/html',
    text: '',
    _meta: { ui: { csp } },
  });
  const { container } = render(<McpAppRenderer {...source} cachedHtml="Cached" />, {
    wrapper: IntlTestWrapper,
  });
  await waitFor(() => expect(getMcpAppProxyUrl).toHaveBeenLastCalledWith(csp));
  await waitFor(() => expect(container.querySelector('iframe')).not.toBeNull());
  const iframe = container.querySelector('iframe')!;
  await act(async () => {
    window.dispatchEvent(
      new MessageEvent('message', {
        source: iframe.contentWindow,
        data: { method: 'ui/notifications/sandbox-proxy-ready' },
      })
    );
  });
  expect(bridges[bridges.length - 1].sendSandboxResourceReady).toHaveBeenCalledWith({
    html: 'Cached',
    csp,
  });
});

it('rejects blocked protocols without offering an override and permits a web link', async () => {
  render(<McpAppRenderer {...source} />, { wrapper: IntlTestWrapper });
  await waitFor(() => expect(bridges).toHaveLength(1));
  for (const url of ['file:///tmp/report', 'JavaScript:void(0)', 'data:,test']) {
    expect(await bridges[0].onopenlink({ url })).toMatchObject({ status: 'error' });
  }
  expect(openExternal).not.toHaveBeenCalled();
  expect(showMessageBox).not.toHaveBeenCalled();
  expect(await bridges[0].onopenlink({ url: 'https://example.org' })).toEqual({
    status: 'success',
  });
  expect(openExternal).toHaveBeenCalledWith('https://example.org');
});
