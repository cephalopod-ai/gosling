import { EventEmitter } from 'node:events';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen } from '@testing-library/react';
import { IntlTestWrapper } from '../../i18n/test-utils';
import { SearchView } from './SearchView';
import { SearchHighlighter } from '../../utils/searchHighlighter';

const FIND_CHANNELS = ['find-command', 'find-next', 'find-previous', 'use-selection-find'];

type Listener = (...args: unknown[]) => void;

/**
 * window.electron as the renderer sees it through contextBridge: every call hands the preload a
 * new proxy of the renderer's function, so only the disposer returned by `on` can remove it.
 */
function bridgedElectronEvents(ipc: EventEmitter) {
  const acrossBridge =
    (callback: Listener): Listener =>
    (...args) =>
      callback(...args);
  return {
    on: (channel: string, callback: Listener) => {
      const registered = acrossBridge(callback);
      ipc.on(channel, registered);
      return () => {
        ipc.removeListener(channel, registered);
      };
    },
    off: (channel: string, callback: Listener) => {
      ipc.removeListener(channel, acrossBridge(callback));
    },
  };
}

describe('SearchView menu listeners', () => {
  const ipc = new EventEmitter();
  let originalElectron: typeof window.electron;

  beforeEach(() => {
    originalElectron = window.electron;
    window.electron = {
      ...window.electron,
      ...bridgedElectronEvents(ipc),
    } as unknown as typeof window.electron;
  });

  afterEach(() => {
    window.electron = originalElectron;
    ipc.removeAllListeners();
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it('routes global search to the active chat when both chats stay mounted', () => {
    const chats = (firstActive: boolean) => (
      <>
        <SearchView active={firstActive} placeholder="First chat" />
        <SearchView active={!firstActive} placeholder="Second chat" />
      </>
    );
    const { rerender } = render(chats(true), { wrapper: IntlTestWrapper });
    fireEvent.keyDown(window, { key: 'f', ctrlKey: true, metaKey: true });
    expect(screen.getByPlaceholderText('First chat')).toBeVisible();
    expect(screen.queryByPlaceholderText('Second chat')).toBeNull();
    rerender(chats(false));
    for (const channel of FIND_CHANNELS) expect(ipc.listenerCount(channel)).toBe(1);
    act(() => {
      ipc.emit('find-command');
    });
    expect(screen.queryByPlaceholderText('First chat')).toBeNull();
    expect(screen.getByPlaceholderText('Second chat')).toBeVisible();
  });

  it('cancels delayed highlights and releases the expanded search when a chat becomes inactive', () => {
    vi.useFakeTimers();
    vi.stubGlobal(
      'ResizeObserver',
      class {
        observe() {}
        disconnect() {}
      }
    );
    const highlight = vi.spyOn(SearchHighlighter.prototype, 'highlight').mockReturnValue([]);
    const onSearch = vi.fn();
    const chat = (active: boolean) => (
      <SearchView active={active} placeholder="Find here" onSearch={onSearch} />
    );
    const { rerender } = render(chat(true), { wrapper: IntlTestWrapper });
    act(() => {
      ipc.emit('find-command');
    });
    fireEvent.change(screen.getByPlaceholderText('Find here'), { target: { value: 'older' } });
    act(() => vi.advanceTimersByTime(210));
    expect(onSearch).toHaveBeenCalledWith('older', false);
    rerender(chat(false));
    act(() => vi.advanceTimersByTime(500));
    expect(onSearch).toHaveBeenLastCalledWith('', false);
    expect(highlight).not.toHaveBeenCalled();
    for (const channel of FIND_CHANNELS) expect(ipc.listenerCount(channel)).toBe(0);
  });

  it('does not grow the IPC listener count as chats mount and unmount it', () => {
    for (let chat = 0; chat < 12; chat += 1) {
      const view = render(
        <SearchView>
          <div>chat {chat}</div>
        </SearchView>,
        { wrapper: IntlTestWrapper }
      );
      for (const channel of FIND_CHANNELS) {
        expect(ipc.listenerCount(channel)).toBe(1);
      }
      view.unmount();
    }

    for (const channel of FIND_CHANNELS) {
      expect(ipc.listenerCount(channel)).toBe(0);
    }
  });
});
