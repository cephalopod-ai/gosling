// @vitest-environment node
import { EventEmitter } from 'node:events';
import { describe, expect, it, vi } from 'vitest';

const electron = vi.hoisted(() => ({
  exposeInMainWorld: vi.fn(),
  ipc: null as EventEmitter | null,
}));

vi.mock('electron', async () => {
  const { EventEmitter: Emitter } = await import('node:events');
  electron.ipc = new Emitter();
  return {
    default: {},
    contextBridge: { exposeInMainWorld: electron.exposeInMainWorld },
    ipcRenderer: electron.ipc,
    webUtils: {},
  };
});

type ExposedApi = {
  on: (channel: string, callback: (...args: unknown[]) => void) => unknown;
  onUpdaterEvent: (callback: (...args: unknown[]) => void) => () => void;
  off?: (channel: string, callback: (...args: unknown[]) => void) => void;
};

/** contextBridge passes the preload world a fresh proxy of a renderer function on every call. */
const acrossBridge =
  (callback: (...args: unknown[]) => void) =>
  (...args: unknown[]) =>
    callback(...args);

async function exposedElectronApi(): Promise<ExposedApi> {
  electron.exposeInMainWorld.mockClear();
  vi.resetModules();
  await import('./preload');
  const call = electron.exposeInMainWorld.mock.calls.find(([name]) => name === 'electron');
  return call![1] as ExposedApi;
}

describe('preload renderer-event listeners', () => {
  it('disposes one registration at a time without exposing the emitter or legacy mouse API', async () => {
    const api = await exposedElectronApi();
    const ipc = electron.ipc!;
    const listener = vi.fn();
    const first = api.on('mouse-back-button-clicked', listener) as () => void;
    const second = api.on('mouse-back-button-clicked', listener) as () => void;
    expect(api).not.toHaveProperty('offMouseBackButtonClicked');
    expect(api).not.toHaveProperty('onMouseBackButtonClicked');
    expect(first()).toBeUndefined();
    first();
    ipc.emit('mouse-back-button-clicked', {});
    expect(listener).toHaveBeenCalledOnce();
    second();
    expect(ipc.listenerCount('mouse-back-button-clicked')).toBe(0);
    expect(() => api.on('unlisted', listener)).toThrow('Unknown renderer event channel');
  });

  it('forwards only updater data and returns no Electron object on disposal', async () => {
    const api = await exposedElectronApi();
    const ipc = electron.ipc!;
    const listener = vi.fn();
    const dispose = api.onUpdaterEvent(acrossBridge(listener));
    const data = { event: 'checking-for-update' };
    ipc.emit('updater-event', {}, data);
    expect(listener).toHaveBeenCalledWith(data);
    expect(dispose()).toBeUndefined();
    expect(ipc.listenerCount('updater-event')).toBe(0);
  });

  it('removes the registered listener through the function on() returns, across the bridge', async () => {
    const api = await exposedElectronApi();
    const ipc = electron.ipc!;
    const handleSetView = vi.fn();

    for (let chat = 0; chat < 12; chat += 1) {
      const unsubscribe = api.on('set-view', acrossBridge(handleSetView));
      expect(ipc.listenerCount('set-view')).toBe(1);
      (unsubscribe as () => void)();
      api.off?.('set-view', acrossBridge(handleSetView));
    }

    expect(ipc.listenerCount('set-view')).toBe(0);

    const unsubscribe = api.on('set-view', acrossBridge(handleSetView)) as () => void;
    ipc.emit('set-view', {}, 'settings');
    expect(handleSetView).toHaveBeenCalledTimes(1);
    unsubscribe();
    ipc.emit('set-view', {}, 'settings');
    expect(handleSetView).toHaveBeenCalledTimes(1);
  });
});
