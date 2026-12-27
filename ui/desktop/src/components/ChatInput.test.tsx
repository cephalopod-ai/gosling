import { createRef } from 'react';
import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { acpListProviderDetails } from '../acp/providers';
import { IntlTestWrapper } from '../i18n/test-utils';
import { useFileDrop } from '../hooks/useFileDrop';
import { ChatState } from '../types/chatState';
import type { ProviderDetails } from '../types/providers';
import type { Alert } from './alerts';
import { TooltipProvider } from './ui/Tooltip';
import ChatInput from './ChatInput';

vi.mock('../utils/conversionUtils', () => ({
  compressImageDataUrl: vi.fn(async (data: string) => data),
}));

vi.mock('./bottom_menu/DirSwitcher', () => ({ DirSwitcher: () => null }));
vi.mock('./bottom_menu/GitBranchIndicator', () => ({ GitBranchIndicator: () => null }));
vi.mock('./bottom_menu/ModeSwitcher', () => ({ ModeSwitcher: () => null }));
vi.mock('./settings/models/bottom_bar/ModelsBottomBar', () => ({ default: () => null }));
vi.mock('./bottom_menu/BottomMenuExtensionSelection', () => ({
  BottomMenuExtensionSelection: () => null,
}));
vi.mock('./bottom_menu/CostTracker', () => ({ CostTracker: () => null }));
vi.mock('./bottom_menu/ContextWindowIndicator', () => ({
  ContextWindowIndicator: ({
    sessionId,
    alerts,
    totalTokens,
    narrow,
  }: {
    sessionId: string | null;
    alerts: Alert[];
    totalTokens: number;
    narrow: boolean;
  }) => (
    <div>
      <span data-testid="context-usage" data-session={sessionId} data-narrow={narrow}>
        {totalTokens}
      </span>
      {alerts.some((alert) => alert.showCompactButton) && <button>Compact now</button>}
    </div>
  ),
}));
vi.mock('./MentionPopover', () => ({ default: () => null }));
vi.mock('./ModelAndProviderContext', () => ({
  useModelAndProvider: () => ({
    currentModel: null,
    currentProvider: null,
    getCurrentModelAndProvider: vi.fn(async () => ({ model: '', provider: '' })),
    getCurrentModelDisplayName: vi.fn(async () => ''),
    getCurrentProviderDisplayName: vi.fn(async () => ''),
  }),
}));
vi.mock('../acp/providers', () => ({
  acpListProviderDetails: vi.fn(async () => []),
}));
const audio = vi.hoisted(() => ({
  isStarting: false,
  isRecording: false,
  isTranscribing: false,
  startRecording: vi.fn(),
  stopRecording: vi.fn(),
  onTranscription: undefined as ((text: string) => void) | undefined,
}));

vi.mock('../hooks/useAudioRecorder', () => ({
  useAudioRecorder: (options: { onTranscription: (text: string) => void }) => {
    audio.onTranscription = options.onTranscription;
    return {
      isEnabled: true,
      dictationProvider: 'openai',
      ...audio,
    };
  },
}));

describe('ChatInput attach button', () => {
  const electron = window.electron;
  let resizeBar: (width: number) => void;
  afterEach(() => {
    window.electron = electron;
    vi.unstubAllGlobals();
  });

  beforeEach(() => {
    vi.stubGlobal(
      'ResizeObserver',
      class {
        constructor(callback: (entries: { contentRect: { width: number } }[]) => void) {
          resizeBar = (width) => callback([{ contentRect: { width } }]);
        }
        observe() {}
        unobserve() {}
        disconnect() {}
      }
    );
  });

  it('has an accessible name', () => {
    render(
      <TooltipProvider>
        <ChatInput
          sessionId="session-1"
          handleSubmit={vi.fn()}
          chatState={ChatState.Idle}
          setView={vi.fn()}
        />
      </TooltipProvider>,
      { wrapper: IntlTestWrapper }
    );

    expect(screen.getByRole('button', { name: 'Attach file' })).toBeInTheDocument();
  });

  it('keeps the draft while picking mixed files and removes just one transcript drop', async () => {
    const handleSubmit = vi.fn();
    const getPathForFile = vi.fn((file: File) => `/fixture/${file.name}`);
    window.electron = { ...window.electron, getPathForFile };
    function Chat() {
      const attachments = useFileDrop();
      return (
        <TooltipProvider>
          <div data-testid="transcript" onDrop={attachments.handleDrop} />
          <ChatInput
            sessionId="session"
            handleSubmit={handleSubmit}
            chatState={ChatState.Idle}
            initialValue="draft"
            attachments={attachments}
            setView={vi.fn()}
          />
        </TooltipProvider>
      );
    }
    const { container } = render(<Chat />, { wrapper: IntlTestWrapper });
    const picker = container.querySelector('input[type=file]')!;
    expect(picker).toHaveAttribute('multiple');
    const files = [
      new File(['a'], 'short.txt'),
      new File(['image'], 'image.png', { type: 'image/png' }),
      new File(['b'], 'two words.md'),
    ];
    fireEvent.change(picker, { target: { files } });
    fireEvent.drop(screen.getByTestId('transcript'), {
      dataTransfer: { files: [new File(['c'], 'third.txt'), new File(['d'], 'fourth.txt')] },
    });
    fireEvent.click(screen.getAllByRole('button', { name: 'Remove file' })[2]);
    expect(screen.queryByText('third.txt')).toBeNull();
    expect(screen.getByText('fourth.txt')).toBeVisible();
    expect(await screen.findByAltText('image.png')).toBeVisible();
    expect(getPathForFile).toHaveBeenCalledTimes(4);
    const textbox = screen.getByRole('textbox');
    expect(textbox).toHaveValue('draft');
    fireEvent.submit(textbox.closest('form')!);
    await act(async () => {});
    expect(handleSubmit).toHaveBeenCalledWith({
      msg: 'draft /fixture/short.txt /fixture/two words.md /fixture/fourth.txt',
      images: [{ data: 'aW1hZ2U=', mimeType: 'image/png' }],
    });
    expect(screen.queryByText('fourth.txt')).toBeNull();
  });

  it('keeps invalid paths out of prompts and enforces the image cap across sources', () => {
    const handleSubmit = vi.fn();
    window.electron = { ...window.electron, getPathForFile: () => '' };
    const { container } = render(
      <TooltipProvider>
        <ChatInput
          sessionId="session"
          initialValue="draft"
          handleSubmit={handleSubmit}
          chatState={ChatState.Idle}
          setView={vi.fn()}
        />
      </TooltipProvider>,
      { wrapper: IntlTestWrapper }
    );
    const picker = container.querySelector('input[type=file]')!;
    fireEvent.change(picker, { target: { files: [new File(['a'], 'fake.txt')] } });
    expect(screen.getByRole('alert')).toHaveTextContent('fake.txt');
    const textbox = screen.getByRole('textbox');
    fireEvent.submit(textbox.closest('form')!);
    expect(handleSubmit).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Remove file' }));
    const image = new File(['a'], 'image.png', { type: 'image/png' });
    fireEvent.paste(textbox, { clipboardData: { files: [image] } });
    fireEvent.change(picker, { target: { files: Array(10).fill(image) } });
    expect(screen.getByRole('alert')).toHaveTextContent('10 images');
    expect(screen.getAllByRole('button', { name: 'Remove image' })).toHaveLength(1);
  });

  it('quotes only active transcript text, leaving multiline drafts and submission under user control', () => {
    const transcriptRef = createRef<HTMLDivElement>();
    const handleSubmit = vi.fn();
    const chat = (inactive: boolean) => (
      <TooltipProvider>
        <div ref={transcriptRef}>first line{'\n'}second line</div>
        <div>outside</div>
        <ChatInput
          sessionId="session"
          inactive={inactive}
          initialValue="draft"
          handleSubmit={handleSubmit}
          chatState={ChatState.Streaming}
          transcriptRef={transcriptRef}
          setView={vi.fn()}
        />
      </TooltipProvider>
    );
    const { rerender } = render(chat(true), { wrapper: IntlTestWrapper });
    const select = (element: HTMLElement) => {
      window.getSelection()!.selectAllChildren(element);
      fireEvent(document, new Event('selectionchange'));
    };
    select(transcriptRef.current!);
    expect(screen.queryByRole('button', { name: 'Quote selection' })).toBeNull();
    rerender(chat(false));
    select(screen.getByText('outside'));
    expect(screen.queryByRole('button', { name: 'Quote selection' })).toBeNull();
    select(transcriptRef.current!);
    fireEvent.click(screen.getByRole('button', { name: 'Quote selection' }));
    expect(screen.getByRole('textbox')).toHaveValue('draft\n\n> first line\n> second line\n\n');
    expect(screen.getByRole('textbox')).toHaveFocus();
    expect(handleSubmit).not.toHaveBeenCalled();
    expect(screen.queryByRole('button', { name: 'Quote selection' })).toBeNull();
  });

  it('keeps context usage visible and offers compaction only for a host-managed provider', async () => {
    const meta: ProviderDetails = {
      name: 'meta',
      provider_type: 'Builtin',
      is_configured: true,
      manages_own_context: false,
      metadata: {
        name: 'meta',
        display_name: 'Meta',
        default_model: 'spark',
        known_models: [{ name: 'spark', context_limit: 10000 }],
        config_keys: [],
        description: '',
        model_doc_link: '',
      },
    };
    vi.mocked(acpListProviderDetails).mockResolvedValueOnce([meta]);
    const inputFor = (provider: string) => (
      <TooltipProvider>
        <ChatInput
          sessionId="session-1"
          sessionModel="spark"
          sessionProvider={provider}
          totalTokens={9000}
          contextLimit={10000}
          handleSubmit={vi.fn()}
          chatState={ChatState.Idle}
          setView={vi.fn()}
        />
      </TooltipProvider>
    );
    const { rerender } = render(inputFor('meta'), { wrapper: IntlTestWrapper });
    expect(await screen.findByRole('button', { name: 'Compact now' })).toBeInTheDocument();
    vi.mocked(acpListProviderDetails).mockResolvedValueOnce([
      { ...meta, name: 'muse-code', executes_tools_outside_gosling: true },
    ]);
    await act(async () => rerender(inputFor('muse-code')));
    expect(screen.queryByRole('button', { name: 'Compact now' })).not.toBeInTheDocument();
    expect(screen.getByTestId('context-usage')).toHaveTextContent('9000');
  });

  it('keeps the saved-chat inspector mounted below the narrow toolbar breakpoint', async () => {
    render(
      <TooltipProvider>
        <ChatInput
          sessionId="saved"
          handleSubmit={vi.fn()}
          chatState={ChatState.Idle}
          setView={vi.fn()}
        />
      </TooltipProvider>,
      { wrapper: IntlTestWrapper }
    );
    const meter = screen.getByTestId('context-usage');
    await act(async () => resizeBar(479));
    expect(screen.getByTestId('context-usage')).toBe(meter);
    expect(meter).toHaveAttribute('data-narrow', 'true');
    expect(meter).toHaveAttribute('data-session', 'saved');
    expect(screen.queryByRole('button', { name: 'Attach file' })).toBeNull();
    await act(async () => resizeBar(480));
    expect(screen.getByRole('button', { name: 'Attach file' })).toBeVisible();
    expect(meter).toHaveAttribute('data-narrow', 'true');
    await act(async () => resizeBar(768));
    expect(meter).toHaveAttribute('data-narrow', 'false');
  });

  it('keeps mounted composers distinct and exposes the selector only for the active one', async () => {
    const inputs = (activeSession: string) => (
      <TooltipProvider>
        {['session-1', 'session-2'].map((sessionId) => (
          <ChatInput
            key={sessionId}
            sessionId={sessionId}
            inactive={sessionId !== activeSession}
            initialValue={sessionId}
            initialPrompt={sessionId}
            handleSubmit={vi.fn()}
            chatState={ChatState.Idle}
            setView={vi.fn()}
          />
        ))}
      </TooltipProvider>
    );
    const { rerender } = render(inputs('session-1'), { wrapper: IntlTestWrapper });
    const ids = screen.getAllByRole('textbox').map((input) => input.id);
    expect(new Set(ids).size).toBe(2);
    expect(ids.every(Boolean)).toBe(true);
    expect(screen.getByTestId('chat-input')).toHaveValue('session-1');
    const meterSessions = () =>
      screen.getAllByTestId('context-usage').map((meter) => meter.dataset.session);
    expect(meterSessions()).toEqual(['session-1', undefined]);
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
    expect(screen.getByTestId('chat-input')).toHaveFocus();
    fireEvent.change(screen.getAllByRole('textbox')[1], { target: { value: 'retained draft' } });

    rerender(inputs('session-2'));
    expect(meterSessions()).toEqual([undefined, 'session-2']);
    expect(screen.getByTestId('chat-input')).toHaveValue('retained draft');
    expect(screen.getByTestId('chat-input')).toHaveFocus();
    expect(screen.getAllByRole('textbox').map((input) => input.id)).toEqual(ids);
  });
});

describe('ChatInput restored draft', () => {
  afterEach(() => vi.unstubAllGlobals());

  beforeEach(() => {
    vi.stubGlobal(
      'ResizeObserver',
      class {
        observe() {}
        unobserve() {}
        disconnect() {}
      }
    );
  });

  function renderInput(restoredDraft?: string) {
    return (
      <TooltipProvider>
        <ChatInput
          sessionId="session-1"
          handleSubmit={vi.fn()}
          chatState={ChatState.Idle}
          setView={vi.fn()}
          restoredDraft={restoredDraft}
        />
      </TooltipProvider>
    );
  }

  it('puts a message the backend refused back into the composer and keeps it afterwards', () => {
    const { rerender } = render(renderInput(), { wrapper: IntlTestWrapper });
    const textbox = screen.getByRole('textbox') as HTMLTextAreaElement;
    expect(textbox.value).toBe('');

    rerender(renderInput('TAB-B'));
    expect(textbox.value).toBe('TAB-B');

    rerender(renderInput(undefined));
    expect(textbox.value).toBe('TAB-B');
  });
});

describe('ChatInput submit guards', () => {
  beforeEach(() => {
    audio.startRecording.mockClear();
    audio.stopRecording.mockClear();
    audio.isStarting = false;
    audio.isRecording = false;
    audio.isTranscribing = false;
    vi.stubGlobal(
      'ResizeObserver',
      class {
        observe() {}
        unobserve() {}
        disconnect() {}
      }
    );
  });
  afterEach(() => {
    audio.isStarting = false;
    audio.isRecording = false;
    audio.isTranscribing = false;
    vi.unstubAllGlobals();
  });

  it.each(['starting', 'transcribing'])('keeps the microphone stoppable while %s', (phase) => {
    audio.isStarting = phase === 'starting';
    audio.isRecording = phase === 'transcribing';
    audio.isTranscribing = phase === 'transcribing';
    render(
      <TooltipProvider>
        <ChatInput
          sessionId="voice"
          handleSubmit={vi.fn()}
          chatState={ChatState.Idle}
          setView={vi.fn()}
        />
      </TooltipProvider>,
      { wrapper: IntlTestWrapper }
    );
    fireEvent.click(screen.getByRole('button', { name: 'Voice dictation', pressed: true }));
    expect(audio.stopRecording).toHaveBeenCalledOnce();
    expect(audio.startRecording).not.toHaveBeenCalled();
  });

  it('stops a hidden chat microphone and keeps late transcription as a draft', async () => {
    const handleSubmit = vi.fn();
    audio.isRecording = true;
    const input = (inactive: boolean) => (
      <TooltipProvider>
        <ChatInput
          sessionId="voice"
          inactive={inactive}
          handleSubmit={handleSubmit}
          chatState={ChatState.Idle}
          setView={vi.fn()}
        />
      </TooltipProvider>
    );
    const { rerender } = render(input(false), { wrapper: IntlTestWrapper });
    rerender(input(true));
    expect(audio.stopRecording).toHaveBeenCalledOnce();
    audio.isRecording = false;
    rerender(input(true));
    act(() => audio.onTranscription!('private draft submit'));
    await act(async () => new Promise((resolve) => setTimeout(resolve, 150)));
    expect(handleSubmit).not.toHaveBeenCalled();
    expect(screen.getByRole('textbox')).toHaveValue('private draft');
  });

  it.each(['before', 'after'])(
    'does not auto-submit speech transcribed %s switching away and back',
    async (when) => {
      const handleSubmit = vi.fn();
      const input = (inactive: boolean) => (
        <TooltipProvider>
          <ChatInput
            sessionId="voice"
            inactive={inactive}
            handleSubmit={handleSubmit}
            chatState={ChatState.Idle}
            setView={vi.fn()}
          />
        </TooltipProvider>
      );
      audio.isTranscribing = when === 'after';
      const { rerender } = render(input(false), { wrapper: IntlTestWrapper });
      if (when === 'before') act(() => audio.onTranscription!('private draft submit'));
      rerender(input(true));
      rerender(input(false));
      if (when === 'after') {
        act(() => audio.onTranscription!('private draft submit'));
        audio.isTranscribing = false;
        rerender(input(false));
      }
      await act(async () => new Promise((resolve) => setTimeout(resolve, 150)));
      expect(handleSubmit).not.toHaveBeenCalled();
      expect(screen.getByRole('textbox')).toHaveValue('private draft');
    }
  );

  it('accepts a newly started dictation after reactivating the chat', async () => {
    const handleSubmit = vi.fn();
    const input = (inactive: boolean) => (
      <TooltipProvider>
        <ChatInput
          sessionId="voice"
          inactive={inactive}
          handleSubmit={handleSubmit}
          chatState={ChatState.Idle}
          setView={vi.fn()}
        />
      </TooltipProvider>
    );
    const { rerender } = render(input(true), { wrapper: IntlTestWrapper });
    rerender(input(false));
    fireEvent.click(screen.getByRole('button', { name: 'Voice dictation' }));
    expect(audio.startRecording).toHaveBeenCalledOnce();
    act(() => audio.onTranscription!('new recording submit'));
    await act(async () => new Promise((resolve) => setTimeout(resolve, 150)));
    expect(handleSubmit).toHaveBeenCalledWith({ msg: 'new recording', images: [] });
  });

  it('submits completed dictation from an empty composer after transcription ends', async () => {
    const handleSubmit = vi.fn();
    const input = () => (
      <TooltipProvider>
        <ChatInput
          sessionId="voice"
          handleSubmit={handleSubmit}
          chatState={ChatState.Idle}
          setView={vi.fn()}
        />
      </TooltipProvider>
    );
    audio.isTranscribing = true;
    const { rerender } = render(input(), { wrapper: IntlTestWrapper });
    act(() => audio.onTranscription!('voice draft submit'));
    audio.isTranscribing = false;
    rerender(input());
    await act(async () => new Promise((resolve) => setTimeout(resolve, 150)));
    expect(handleSubmit).toHaveBeenCalledWith({ msg: 'voice draft', images: [] });
  });

  it('still queues complete input while streaming and sends it after the turn', async () => {
    const handleSubmit = vi.fn();
    const input = (state: ChatState) => (
      <TooltipProvider>
        <ChatInput
          sessionId="queue"
          handleSubmit={handleSubmit}
          chatState={state}
          setView={vi.fn()}
          initialPrompt="queue this"
        />
      </TooltipProvider>
    );
    const { rerender } = render(input(ChatState.Streaming), { wrapper: IntlTestWrapper });
    const textbox = screen.getByRole('textbox');
    fireEvent.submit(textbox.closest('form')!);
    expect(handleSubmit).not.toHaveBeenCalled();
    expect(textbox).toHaveValue('');
    rerender(input(ChatState.Idle));
    await act(async () => {});
    expect(handleSubmit).toHaveBeenCalledWith({ msg: 'queue this', images: [] });
  });

  it.each(['starting', 'recording', 'transcribing', 'restarting', 'image', 'file'])(
    'preserves the draft across keyboard and form submission while %s is pending',
    async (pending) => {
      audio.isStarting = pending === 'starting';
      audio.isRecording = pending === 'recording';
      audio.isTranscribing = pending === 'transcribing';
      const handleSubmit = vi.fn();
      const imageReader = {
        onload: undefined as ((event: { target: { result: string } }) => Promise<void>) | undefined,
        readAsDataURL: vi.fn(),
        abort: vi.fn(),
      };
      if (pending === 'image' || pending === 'file') {
        vi.stubGlobal(
          'FileReader',
          class {
            constructor() {
              return imageReader;
            }
          }
        );
      }
      const { container } = render(
        <TooltipProvider>
          <ChatInput
            sessionId="guard"
            handleSubmit={handleSubmit}
            chatState={pending === 'restarting' ? ChatState.RestartingAgent : ChatState.Idle}
            setView={vi.fn()}
            initialPrompt="keep this draft"
          />
        </TooltipProvider>,
        { wrapper: IntlTestWrapper }
      );
      const textbox = screen.getByRole('textbox');
      if (pending === 'file') {
        fireEvent.change(container.querySelector('input[type=file]')!, {
          target: { files: [new File(['image'], 'image.png', { type: 'image/png' })] },
        });
      }
      if (pending === 'image') {
        fireEvent.paste(textbox, {
          clipboardData: {
            files: [new File(['image'], 'image.png', { type: 'image/png' })],
            getData: () => '',
          },
        });
      }
      for (let count = 0; count < 3; count++) fireEvent.keyDown(textbox, { key: 'Enter' });
      fireEvent.keyDown(textbox, { key: 'Enter', ctrlKey: true, metaKey: true });
      fireEvent.submit(textbox.closest('form')!);
      await act(async () => {});
      expect(handleSubmit).not.toHaveBeenCalled();
      expect(textbox).toHaveValue('keep this draft');
      if (pending === 'image') {
        await act(async () => {
          await imageReader!.onload!({ target: { result: 'data:image/png;base64,aW1hZ2U=' } });
        });
        expect(screen.getByRole('button', { name: 'Remove image' })).toBeInTheDocument();
        fireEvent.submit(textbox.closest('form')!);
        await act(async () => {});
        expect(handleSubmit).toHaveBeenCalledWith({
          msg: 'keep this draft',
          images: [{ data: 'aW1hZ2U=', mimeType: 'image/png' }],
        });
      }
    }
  );
});

describe('ChatInput queue editing', () => {
  beforeEach(() => {
    vi.stubGlobal(
      'ResizeObserver',
      class {
        observe() {}
        unobserve() {}
        disconnect() {}
      }
    );
  });
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  const queueTwoWhileStreaming = ({ pauseQueueOnStop = false } = {}) => {
    const handleSubmit = vi.fn();
    const input = (state: ChatState) => (
      <TooltipProvider>
        <ChatInput
          sessionId="queue-edit"
          handleSubmit={handleSubmit}
          chatState={state}
          setView={vi.fn()}
          onStop={vi.fn()}
          pauseQueueOnStop={pauseQueueOnStop}
        />
      </TooltipProvider>
    );
    const { rerender } = render(input(ChatState.Streaming), { wrapper: IntlTestWrapper });
    const textbox = screen.getByRole('textbox');
    for (const text of ['alpha draft', 'beta']) {
      fireEvent.change(textbox, { target: { value: text } });
      fireEvent.submit(textbox.closest('form')!);
    }
    return { handleSubmit, finishTurn: () => rerender(input(ChatState.Idle)) };
  };
  const editQueued = (from: string, to: string) => {
    fireEvent.click(screen.getByTitle(`${from} (Click to edit)`));
    fireEvent.change(screen.getByDisplayValue(from), { target: { value: to } });
  };
  const waitPastResumeDelay = () =>
    act(async () => new Promise((resolve) => setTimeout(resolve, 150)));

  it('holds the queue during an edit and sends the saved text once', async () => {
    const { handleSubmit, finishTurn } = queueTwoWhileStreaming();
    editQueued('alpha draft', 'alpha final');

    finishTurn();
    await act(async () => {});
    expect(handleSubmit).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: 'Save' }));
    await waitPastResumeDelay();
    expect(handleSubmit).toHaveBeenCalledOnce();
    expect(handleSubmit).toHaveBeenCalledWith({ msg: 'alpha final', images: [] });
    expect(screen.getByTitle('beta (Click to edit)')).toBeInTheDocument();
  });

  it('leaves a paused queue paused when an edit is saved or cancelled', async () => {
    const { handleSubmit, finishTurn } = queueTwoWhileStreaming({ pauseQueueOnStop: true });
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    finishTurn();
    await act(async () => {});

    editQueued('alpha draft', 'alpha final');
    fireEvent.click(screen.getByRole('button', { name: 'Save' }));
    await waitPastResumeDelay();
    editQueued('beta', 'beta changed');
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    await waitPastResumeDelay();

    expect(handleSubmit).not.toHaveBeenCalled();
    expect(screen.getByTitle('alpha final (Click to edit)')).toBeInTheDocument();
    expect(screen.getByTitle('beta (Click to edit)')).toBeInTheDocument();
  });

  it('releases the hold when the message being edited is removed', async () => {
    const { handleSubmit, finishTurn } = queueTwoWhileStreaming();
    editQueued('alpha draft', 'alpha final');
    finishTurn();
    await act(async () => {});
    expect(handleSubmit).not.toHaveBeenCalled();

    fireEvent.click(screen.getAllByTitle('Remove this message from queue')[0]);
    await act(async () => {});
    expect(handleSubmit).toHaveBeenCalledOnce();
    expect(handleSubmit).toHaveBeenCalledWith({ msg: 'beta', images: [] });
  });

  it('does not let an edit empty a queued message', async () => {
    const { handleSubmit, finishTurn } = queueTwoWhileStreaming();
    editQueued('alpha draft', '  ');
    finishTurn();
    fireEvent.click(screen.getByRole('button', { name: 'Save' }));
    await waitPastResumeDelay();

    expect(handleSubmit).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    await waitPastResumeDelay();
    expect(handleSubmit).toHaveBeenCalledWith({ msg: 'alpha draft', images: [] });
  });
});
