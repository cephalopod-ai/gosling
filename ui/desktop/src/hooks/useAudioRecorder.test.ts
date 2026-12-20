import { act, renderHook, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useAudioRecorder } from './useAudioRecorder';

vi.mock('../components/ConfigContext', () => {
  const config = {};
  const read = async (key: string) => (key === 'voice_dictation_provider' ? 'openai' : null);
  return { useConfig: () => ({ config, read }) };
});
vi.mock('../acp/dictation', () => ({
  getDictationConfig: async () => ({ openai: { configured: true } }),
}));

const getUserMedia = vi.fn();
const addModule = vi.fn();
const close = vi.fn();
const createMediaStreamSource = vi.fn(() => ({ connect: vi.fn() }));

beforeEach(() => {
  vi.clearAllMocks();
  vi.stubGlobal('navigator', { mediaDevices: { getUserMedia } });
  vi.stubGlobal(
    'AudioContext',
    class {
      audioWorklet = { addModule };
      close = close;
      createMediaStreamSource = createMediaStreamSource;
      createGain = () => ({ gain: { value: 1 }, connect: vi.fn() });
    }
  );
  vi.stubGlobal(
    'AudioWorkletNode',
    class {
      port = {};
      connect = vi.fn();
    }
  );
});
afterEach(() => vi.unstubAllGlobals());

async function recorder() {
  const onError = vi.fn();
  const hook = renderHook(() => useAudioRecorder({ onError, onTranscription: vi.fn() }));
  await waitFor(() => expect(hook.result.current.isEnabled).toBe(true));
  return { ...hook, onError };
}

it.each(['stop', 'unmount'])('releases a microphone granted after %s', async (action) => {
  const stop = vi.fn();
  let grant!: () => void;
  getUserMedia.mockReturnValueOnce(
    new Promise((resolve) => {
      grant = () => resolve({ getTracks: () => [{ stop }] });
    })
  );
  const { result, unmount, onError } = await recorder();
  let started!: Promise<void>;
  act(() => {
    started = result.current.startRecording();
  });
  await waitFor(() => expect(getUserMedia).toHaveBeenCalledOnce());
  expect(result.current.isStarting).toBe(true);
  if (action === 'stop') act(() => result.current.stopRecording());
  else unmount();
  await act(async () => {
    grant();
    await started;
  });
  expect(stop).toHaveBeenCalledOnce();
  if (action === 'stop') expect(result.current.isStarting).toBe(false);
  expect(addModule).not.toHaveBeenCalled();
  expect(onError).not.toHaveBeenCalled();
});

it.each(['resolve', 'reject'])(
  'does not reactivate a stopped worklet or cancel a new one on late %s',
  async (outcome) => {
    const oldStop = vi.fn();
    const newStop = vi.fn();
    getUserMedia
      .mockResolvedValueOnce({ getTracks: () => [{ stop: oldStop }] })
      .mockResolvedValueOnce({ getTracks: () => [{ stop: newStop }] });
    let finish!: () => void;
    addModule.mockReturnValueOnce(
      new Promise<void>((resolve, reject) => {
        finish = () => (outcome === 'resolve' ? resolve() : reject(new Error('Closed context')));
      })
    );
    const { result, unmount, onError } = await recorder();
    let started!: Promise<void>;
    act(() => {
      started = result.current.startRecording();
    });
    await waitFor(() => expect(addModule).toHaveBeenCalledOnce());
    act(() => result.current.stopRecording());
    expect(oldStop).toHaveBeenCalledOnce();
    expect(close).toHaveBeenCalledOnce();
    await act(async () => {
      await result.current.startRecording();
    });
    await act(async () => {
      finish();
      await started;
    });
    expect(onError).not.toHaveBeenCalled();
    expect(result.current.isRecording).toBe(true);
    expect(result.current.isStarting).toBe(false);
    expect(createMediaStreamSource).toHaveBeenCalledOnce();
    expect(newStop).not.toHaveBeenCalled();
    unmount();
    expect(newStop).toHaveBeenCalledOnce();
    expect(close).toHaveBeenCalledTimes(2);
  }
);
