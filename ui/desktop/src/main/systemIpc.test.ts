import { beforeEach, describe, expect, it, vi } from 'vitest';
import { registerSystemIpcHandlers, SYSTEM_IPC_CHANNELS } from './systemIpc';

const electronMocks = vi.hoisted(() => ({ fromWebContents: vi.fn() }));

vi.mock('electron', () => ({
  BrowserWindow: { fromWebContents: electronMocks.fromWebContents },
}));

describe('system IPC registration', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('registers every system channel once', () => {
    const handle = vi.fn();
    registerSystemIpcHandlers(
      { handle },
      {
        app: {} as never,
        getSettings: vi.fn(),
        updateSettings: vi.fn(),
        createTray: vi.fn(),
        destroyTray: vi.fn(),
        focusWindow: vi.fn(),
        activeWakelockSessionsByWindow: new Map(),
        syncWindowPowerSaveBlocker: vi.fn(),
        workingDirsByWindow: new Map(),
        rendererDirectoryGrants: { approvedDirectory: vi.fn() },
        setSessionRecoveryActive: vi.fn(),
      }
    );
    expect(handle.mock.calls.map(([channel]) => channel)).toEqual(SYSTEM_IPC_CHANNELS);
  });

  it('binds a valid recovery update to the sending window', () => {
    const handlers = new Map<string, (...args: unknown[]) => unknown>();
    const setSessionRecoveryActive = vi.fn(() => true);
    const approvedDirectory = vi.fn();
    registerSystemIpcHandlers(
      {
        handle: vi.fn((channel: string, handler: (...args: unknown[]) => unknown) => {
          handlers.set(channel, handler);
        }),
      },
      {
        app: {} as never,
        getSettings: vi.fn(),
        updateSettings: vi.fn(),
        createTray: vi.fn(),
        destroyTray: vi.fn(),
        focusWindow: vi.fn(),
        activeWakelockSessionsByWindow: new Map(),
        syncWindowPowerSaveBlocker: vi.fn(),
        workingDirsByWindow: new Map([[7, '/workspace']]),
        rendererDirectoryGrants: { approvedDirectory },
        setSessionRecoveryActive,
      }
    );
    const sender = { id: 19 };
    electronMocks.fromWebContents.mockReturnValue({ id: 7 });
    const handler = handlers.get('set-session-recovery-active');

    expect(handler?.({ sender }, 'session-1', '/workspace', true)).toBe(true);
    expect(setSessionRecoveryActive).toHaveBeenCalledWith(7, 'session-1', '/workspace', true);

    expect(handler?.({ sender }, 'session-1', '/workspace', 'yes')).toBe(false);
    expect(handler?.({ sender }, 'session-1', '/unapproved', true)).toBe(false);
    expect(approvedDirectory).toHaveBeenCalledWith(19, '/unapproved');
    expect(setSessionRecoveryActive).toHaveBeenCalledTimes(1);
    approvedDirectory.mockReturnValueOnce('/canonical');
    expect(handler?.({ sender }, 'session-2', '/picked', true)).toBe(true);
    expect(setSessionRecoveryActive).toHaveBeenCalledWith(7, 'session-2', '/canonical', true);
    expect(handler?.({ sender }, 'session-2', '/moved', false)).toBe(true);
  });
});
