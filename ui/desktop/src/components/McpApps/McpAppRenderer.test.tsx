import { act, fireEvent, render, waitFor } from '@testing-library/react';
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
let realBridge: typeof import('@mcp-ui/client').AppBridge | null = null;
vi.mock('@mcp-ui/client', () => ({
  get AppBridge() {
    return realBridge ?? TestBridge;
  },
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
  realBridge = null;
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
        origin: new URL(iframe.src).origin,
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
        origin: new URL(iframe.src).origin,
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
        origin: new URL(iframe.src).origin,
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

it('pins readiness, application traffic and display requests to the active proxy origin', async () => {
  const { container, queryByRole } = render(<McpAppRenderer {...source} />, {
    wrapper: IntlTestWrapper,
  });
  await waitFor(() => expect(bridges).toHaveLength(1));
  const iframe = container.querySelector('iframe')!;
  const proxy = iframe.contentWindow!;
  const origin = new URL(iframe.src).origin;
  const post = vi.spyOn(proxy, 'postMessage');
  const receive = (source: MessageEvent['source'], from: string, data: object) =>
    window.dispatchEvent(new MessageEvent('message', { source, origin: from, data }));
  const ready = { method: 'ui/notifications/sandbox-proxy-ready' };
  const wrong = 'https://elsewhere.example';
  receive(proxy, wrong, ready);
  receive(window, origin, ready);
  expect(bridges[0].connect).not.toHaveBeenCalled();
  await act(async () => {
    receive(proxy, origin, ready);
  });
  const transport = bridges[0].connect.mock.calls[0][0];
  transport.onmessage = vi.fn();
  transport.onerror = vi.fn();
  await transport.start();
  const request = {
    jsonrpc: '2.0',
    id: 7,
    method: 'ui/initialize',
    params: { appCapabilities: { availableDisplayModes: ['pip'] } },
  };
  receive(proxy, wrong, request);
  receive(window, origin, request);
  receive(proxy, origin, { jsonrpc: '2.0', id: 7 });
  expect(transport.onerror).toHaveBeenCalledOnce();
  expect(transport.onmessage).not.toHaveBeenCalled();
  expect(queryByRole('button', { name: 'Picture-in-Picture' })).toBeNull();

  await transport.send(request);
  expect(post).toHaveBeenCalledWith(request, origin);
  act(() => {
    receive(proxy, origin, request);
  });
  expect(transport.onmessage).toHaveBeenCalledWith(request);
  expect(queryByRole('button', { name: 'Picture-in-Picture' })).toBeInTheDocument();

  await transport.close();
  receive(proxy, origin, request);
  expect(transport.onmessage).toHaveBeenCalledOnce();
});

it('resizes and moves PiP with the keyboard, fits smaller viewports and retains its frame', async () => {
  vi.stubGlobal('innerWidth', 950);
  vi.stubGlobal('innerHeight', 640);
  const { container, getByRole, rerender } = render(
    <McpAppRenderer {...source} displayMode="pip" />,
    { wrapper: IntlTestWrapper }
  );
  await waitFor(() => expect(bridges).toHaveLength(1));
  const frame = container.querySelector('iframe');
  const pip = container.querySelector<HTMLElement>('.mcp-app-container')!;
  const resize = getByRole('button', { name: /Resize Picture-in-Picture/ });
  const move = getByRole('button', { name: /Move Picture-in-Picture/ });
  expect(pip.style.width).toBe('400px');
  fireEvent.keyDown(resize, { key: 'ArrowLeft', shiftKey: true });
  fireEvent.keyDown(resize, { key: 'ArrowUp' });
  expect(pip.style.width).toBe('432px');
  expect(pip.style.height).toBe('308px');
  fireEvent.keyDown(move, { key: 'ArrowRight' });
  expect(pip.style.right).toBe('8px');
  expect(pip.style.bottom).toBe('140px');

  vi.stubGlobal('innerWidth', 220);
  vi.stubGlobal('innerHeight', 120);
  fireEvent(window, new Event('resize'));
  expect(pip.style.width).toBe('220px');
  expect(pip.style.height).toBe('120px');
  expect(pip.style.right).toBe('0px');
  expect(pip.style.bottom).toBe('0px');
  rerender(<McpAppRenderer {...source} displayMode="inline" />);
  expect(pip.style.width).toBe('100%');
  expect(container.querySelector('iframe')).toBe(frame);
  expect(bridges[0].close).not.toHaveBeenCalled();
});

it('bounds a captured PiP resize and stops on pointer cancellation', async () => {
  vi.stubGlobal('innerWidth', 950);
  vi.stubGlobal('innerHeight', 640);
  const { container, getByRole } = render(<McpAppRenderer {...source} displayMode="pip" />, {
    wrapper: IntlTestWrapper,
  });
  await waitFor(() => expect(bridges).toHaveLength(1));
  const pip = container.querySelector<HTMLElement>('.mcp-app-container')!;
  const resize = getByRole('button', { name: /Resize Picture-in-Picture/ });
  resize.setPointerCapture = vi.fn();
  fireEvent.pointerDown(resize, { button: 0, pointerId: 3, clientX: 534, clientY: 200 });
  expect(resize.setPointerCapture).toHaveBeenCalledWith(3);
  fireEvent.pointerMove(resize, { pointerId: 3, clientX: -200, clientY: -100 });
  expect(pip.style.width).toBe('934px');
  expect(pip.style.height).toBe('500px');
  fireEvent.pointerMove(resize, { pointerId: 3, clientX: 890, clientY: 480 });
  expect(pip.style.width).toBe('240px');
  expect(pip.style.height).toBe('160px');
  fireEvent.pointerCancel(resize, { pointerId: 3 });
  fireEvent.pointerMove(resize, { pointerId: 3, clientX: 0, clientY: 0 });
  expect(pip.style.width).toBe('240px');
  expect(pip.style.height).toBe('160px');
});

it('reports the accepted PiP mode to the app through the SDK bridge', async () => {
  realBridge = (await vi.importActual<typeof import('@mcp-ui/client')>('@mcp-ui/client')).AppBridge;
  const { container, getByRole } = render(<McpAppRenderer {...source} />, {
    wrapper: IntlTestWrapper,
  });
  await waitFor(() => expect(container.querySelector('iframe')).not.toBeNull());
  const iframe = container.querySelector('iframe')!;
  const proxy = iframe.contentWindow!;
  const origin = new URL(iframe.src).origin;
  const post = vi.spyOn(proxy, 'postMessage').mockImplementation(() => {});
  const receive = async (data: object) => {
    await act(async () => {
      window.dispatchEvent(
        new MessageEvent('message', {
          source: proxy,
          origin,
          data: { jsonrpc: '2.0', ...data },
        })
      );
    });
  };
  await receive({ method: 'ui/notifications/sandbox-proxy-ready' });
  await waitFor(() =>
    expect(post).toHaveBeenCalledWith(
      expect.objectContaining({ method: 'ui/notifications/sandbox-resource-ready' }),
      origin
    )
  );
  await receive({
    id: 1,
    method: 'ui/initialize',
    params: {
      protocolVersion: '2025-11-21',
      appInfo: { name: 'Test chart', version: '1.0.0' },
      appCapabilities: { availableDisplayModes: ['inline', 'pip'] },
    },
  });
  await waitFor(() =>
    expect(post).toHaveBeenCalledWith(
      expect.objectContaining({ id: 1, result: expect.any(Object) }),
      origin
    )
  );
  await receive({ method: 'ui/notifications/initialized' });
  await receive({ id: 2, method: 'ui/request-display-mode', params: { mode: 'pip' } });
  expect(getByRole('button', { name: /Resize Picture-in-Picture/ })).toBeInTheDocument();
  expect(post).toHaveBeenCalledWith(
    expect.objectContaining({ id: 2, result: { mode: 'pip' } }),
    origin
  );
  await receive({ id: 3, method: 'ui/request-display-mode', params: { mode: 'fullscreen' } });
  expect(post).toHaveBeenCalledWith(
    expect.objectContaining({ id: 3, result: { mode: 'pip' } }),
    origin
  );
});
