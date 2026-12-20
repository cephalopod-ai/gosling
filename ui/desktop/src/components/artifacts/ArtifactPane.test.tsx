import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import type { SessionArtifactDto } from '@repo-makeover/gosling-sdk';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import {
  ArtifactWorkbenchProvider,
  useArtifactWorkbench,
} from '../../contexts/ArtifactWorkbenchContext';
import { useArtifactRouter } from '../../contexts/ArtifactRouterContext';
import { IntlTestWrapper } from '../../i18n/test-utils';
import {
  addSessionLibraryText,
  compileSessionLibraryInputs,
  linkSessionLibraryFile,
  listSessionLibraryInputs,
} from '../../acp/sessionLibraryInputs';
import { acpChatSessionController } from '../../acp/chatSessionController';
import { acpListSessionArtifacts } from '../../acp/sessions';
import {
  clearSelectedSessionInputs,
  getSelectedSessionInputs,
} from '../../acp/sessionInputSelection';
import { ArtifactPane, MARKDOWN_RENDER_CHAR_LIMIT } from './ArtifactPane';
import { ARTIFACT_TIMESTAMPS_REFRESH_EVENT } from '../../types/artifactFileTimestamps';

vi.mock('../../contexts/ArtifactRouterContext', () => ({ useArtifactRouter: vi.fn() }));
vi.mock('../../acp/sessionLibraryInputs', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../acp/sessionLibraryInputs')>()),
  listSessionLibraryInputs: vi.fn(),
  addSessionLibraryText: vi.fn(),
  linkSessionLibraryFile: vi.fn(),
  compileSessionLibraryInputs: vi.fn(),
}));
vi.mock('../../acp/sessions', () => ({ acpListSessionArtifacts: vi.fn() }));
vi.mock('../../acp/chatSessionController', () => ({
  acpChatSessionController: { loadSession: vi.fn() },
}));

describe('ArtifactPane', () => {
  beforeEach(() => {
    vi.stubGlobal(
      'ResizeObserver',
      class {
        observe() {}
        disconnect() {}
      }
    );
  });

  const saveArtifact = vi.fn();
  const readArtifactFile = vi.fn();
  const readArtifactTitles = vi.fn();
  const copyArtifactContents = vi.fn();
  const trashArtifactFiles = vi.fn();
  const classifyArtifactRepositories = vi.fn();

  function Harness() {
    const { openContent, openFile, setVisibleSession } = useArtifactWorkbench();
    return (
      <>
        <button
          type="button"
          onClick={() =>
            openContent({
              title: 'hero.png',
              content: 'AAEC',
              encoding: 'base64',
              mimeType: 'image/png',
              workspaceId: 'workspace-1',
            })
          }
        >
          Open image
        </button>
        <button
          type="button"
          onClick={() =>
            openContent({
              title: 'diagram.svg',
              content: '<svg xmlns="http://www.w3.org/2000/svg"><text>Résumé</text></svg>',
              encoding: 'utf8',
              mimeType: 'image/svg+xml',
            })
          }
        >
          Open SVG
        </button>
        <button
          type="button"
          onClick={() =>
            openContent({
              title: 'Note',
              content: '# Note\n\nRésumé — 😀',
              encoding: 'utf8',
              mimeType: 'text/markdown',
            })
          }
        >
          Open text
        </button>
        <button
          type="button"
          onClick={() => openFile('/outputs/report.md', '/outputs', 'workspace-1')}
        >
          Open file
        </button>
        <button
          type="button"
          onClick={() => {
            const artifacts: SessionArtifactDto[] = [
              'report.md',
              'brief.docx',
              'analysis.py',
              'engine.rs',
              'build.sh',
            ].map((displayPath, index) => ({
              sessionId: 'session-four-files',
              displayPath,
              resolvedPath: `/outputs/${displayPath}`,
              baseWorkingDir: '/outputs',
              relation: 'created' as const,
              provenance: 'built_in_tool' as const,
              sourceId: `tool-${index}`,
              firstSeenAt: `2026-01-01T00:00:0${index}Z`,
              lastSeenAt: `2026-01-01T00:00:0${index}Z`,
            }));
            setVisibleSession(
              'session-four-files',
              artifacts.concat({
                sessionId: 'session-four-files',
                displayPath: 'David.Casbeer@us.af.mil',
                resolvedPath: '/outputs/David.Casbeer@us.af.mil',
                baseWorkingDir: '/outputs',
                relation: 'referenced',
                provenance: 'compatibility_inference',
                sourceId: 'assistant-message',
                firstSeenAt: '2026-01-01T00:00:04Z',
                lastSeenAt: '2026-01-01T00:00:04Z',
              })
            );
          }}
        >
          Load mixed outputs
        </button>
        <button
          type="button"
          onClick={() =>
            setVisibleSession('session-pdf', [
              {
                sessionId: 'session-pdf',
                displayPath: 'report.pdf',
                resolvedPath: '/outputs/report.pdf',
                baseWorkingDir: '/outputs',
                mimeType: 'application/pdf; version=1.7',
                relation: 'created',
                provenance: 'built_in_tool',
                firstSeenAt: '2026-01-01T00:00:00Z',
                lastSeenAt: '2026-01-01T00:00:00Z',
              },
            ])
          }
        >
          Load MIME PDF
        </button>
        <button type="button" onClick={() => setVisibleSession('session-inputs', [])}>
          Load inputs
        </button>
        <ArtifactPane />
      </>
    );
  }

  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(window.electron.getArtifactFileTimestamps).mockReset().mockResolvedValue({});
    vi.mocked(acpChatSessionController.loadSession).mockReset().mockResolvedValue(true);
    clearSelectedSessionInputs('session-inputs', getSelectedSessionInputs('session-inputs'));
    localStorage.clear();
    saveArtifact.mockResolvedValue({ canceled: false, filePath: '/outputs/images/hero.png' });
    readArtifactFile.mockReset();
    readArtifactFile.mockResolvedValue({
      content: '',
      encoding: 'utf8',
      error: 'Renderer file access denied for path outside approved roots',
      filePath: '/outputs/report.md',
      found: false,
      sizeBytes: 0,
      truncated: false,
    });
    readArtifactTitles.mockReset();
    copyArtifactContents.mockReset().mockResolvedValue(undefined);
    readArtifactTitles.mockResolvedValue({});
    classifyArtifactRepositories.mockReset().mockResolvedValue({
      repositoryPaths: [],
      unavailablePaths: [],
    });
    trashArtifactFiles
      .mockReset()
      .mockImplementation(async (paths: string[]) =>
        paths.map((path) => ({ path, status: 'trashed' }))
      );
    Object.assign(window.electron, {
      readArtifactFile,
      readArtifactTitles,
      copyArtifactContents,
      trashArtifactFiles,
      classifyArtifactRepositories,
    });
    vi.mocked(window.electron.getResearchLibraryPath).mockResolvedValue(
      '/Users/tester/Documents/Gosling Research Library'
    );
    vi.mocked(window.electron.listResearchLibraryFiles).mockResolvedValue({
      files: [],
      truncated: false,
    });
    vi.mocked(listSessionLibraryInputs).mockResolvedValue([]);
    vi.mocked(acpListSessionArtifacts).mockResolvedValue([]);
    vi.mocked(useArtifactRouter).mockReturnValue({
      saveArtifact,
      setVisibleSessionArtifacts: vi.fn(),
      setVisibleSessionWorkspaceId: vi.fn(),
    });
  });

  it('resizes the inventory vertically and restores its saved height', () => {
    const tree = (
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    const { unmount } = render(tree);
    const divider = screen.getByRole('separator', { name: 'Resize outputs inventory' });
    fireEvent.pointerDown(divider, { button: 0, pointerId: 1, clientY: 240 });
    fireEvent.pointerMove(window, { pointerId: 1, clientY: 300 });
    fireEvent.pointerUp(window, { pointerId: 1 });
    expect(divider).toHaveAttribute('aria-valuenow', '300');
    expect(localStorage.getItem('artifact_inventory_height')).toBe('300');
    unmount();
    render(tree);
    expect(screen.getByRole('separator', { name: 'Resize outputs inventory' })).toHaveAttribute(
      'aria-valuenow',
      '300'
    );
  });

  it('copies file contents separately from its path even when the preview is truncated', async () => {
    const success = vi.spyOn(toast, 'success');
    readArtifactFile.mockResolvedValue({
      content: '# Preview prefix',
      encoding: 'utf8',
      error: null,
      found: true,
      filePath: '/outputs/report.md',
      truncated: true,
    });
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getAllByRole('button', { name: 'Open file' })[0]);
    const button = await screen.findByRole('button', { name: 'Copy contents' });
    await waitFor(() => expect(button).toBeEnabled());
    fireEvent.click(button);
    await waitFor(() =>
      expect(copyArtifactContents).toHaveBeenCalledWith('/outputs/report.md', '/outputs')
    );
    await waitFor(() => expect(success).toHaveBeenCalledWith('Contents copied'));
    expect(window.electron.writeClipboardText).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Copy path' }));
    expect(window.electron.writeClipboardText).toHaveBeenCalledWith('/outputs/report.md');
  });

  it('formats only a bounded prefix of a large Markdown file and offers the full text as plain text', async () => {
    const content = `# Big report\n${`${'x'.repeat(69)}\n`.repeat(6000)}LAST-LINE-MARKER\n`;
    readArtifactFile.mockResolvedValue({
      content,
      encoding: 'utf8',
      error: null,
      found: true,
      filePath: '/outputs/report.md',
      truncated: false,
    });
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getAllByRole('button', { name: 'Open file' })[0]);

    await screen.findByRole('heading', { name: 'Big report' });
    const formatted = document.querySelector('.prose');
    expect(formatted?.textContent?.length).toBeLessThanOrEqual(MARKDOWN_RENDER_CHAR_LIMIT);
    expect(formatted?.textContent).not.toContain('LAST-LINE-MARKER');
    expect(
      screen.getByText('This preview is truncated. Open the file for the complete output.')
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Show as plain text' }));
    const plainText = await screen.findByText(/LAST-LINE-MARKER/);
    expect(plainText.tagName).toBe('PRE');
    expect(plainText.textContent).toBe(content);
    expect(document.querySelector('.prose')).toBeNull();
    expect(
      screen.queryByText('This preview is truncated. Open the file for the complete output.')
    ).toBeNull();
  });

  it('formats a small Markdown file in full without a truncation notice', async () => {
    readArtifactFile.mockResolvedValue({
      content: '# Small report\n\nFirst paragraph.\n\nFINAL-PARAGRAPH-MARKER\n',
      encoding: 'utf8',
      error: null,
      found: true,
      filePath: '/outputs/report.md',
      truncated: false,
    });
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getAllByRole('button', { name: 'Open file' })[0]);

    expect(await screen.findByText('FINAL-PARAGRAPH-MARKER')).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'Small report' })).toBeInTheDocument();
    expect(
      screen.queryByText('This preview is truncated. Open the file for the complete output.')
    ).toBeNull();
    expect(screen.queryByRole('button', { name: 'Show as plain text' })).toBeNull();
  });

  it('hides the output-history markers in the rendered Markdown preview', async () => {
    const content =
      '# Report\n\nBody text.\n\n<!-- gosling:output-history:start -->\n## Output contribution history\n\n| Revision | Agent |\n| --- | --- |\n| v1 | gosling |\n<!-- gosling:output-history:end -->\n';
    readArtifactFile.mockResolvedValue({
      content,
      encoding: 'utf8',
      error: null,
      found: true,
      filePath: '/outputs/report.md',
      truncated: false,
    });
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getAllByRole('button', { name: 'Open file' })[0]);

    await screen.findByRole('heading', { name: 'Output contribution history' });
    const formatted = document.querySelector('.prose');
    expect(formatted?.textContent).not.toContain('gosling:output-history');
    expect(formatted?.querySelector('pre, code')).toBeNull();
    expect(screen.getByRole('cell', { name: 'v1' })).toBeInTheDocument();
  });

  it('keeps output-history marker text that appears inside a fenced code block', async () => {
    readArtifactFile.mockResolvedValue({
      content:
        '# Format notes\n\n```text\n<!-- gosling:output-history:start -->\n```\n\nFINAL-PARAGRAPH-MARKER\n',
      encoding: 'utf8',
      error: null,
      found: true,
      filePath: '/outputs/report.md',
      truncated: false,
    });
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getAllByRole('button', { name: 'Open file' })[0]);

    await screen.findByText('FINAL-PARAGRAPH-MARKER');
    expect(document.querySelector('.prose')?.textContent).toContain(
      '<!-- gosling:output-history:start -->'
    );
  });

  it('copies transient text with its original Markdown and Unicode', async () => {
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getByRole('button', { name: 'Open text' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Copy contents' }));
    await waitFor(() =>
      expect(window.electron.writeClipboardText).toHaveBeenCalledWith('# Note\n\nRésumé — 😀')
    );
    expect(copyArtifactContents).not.toHaveBeenCalled();
  });

  it('reports copy contents failures without claiming success', async () => {
    const success = vi.spyOn(toast, 'success');
    const error = vi.spyOn(toast, 'error');
    readArtifactFile.mockResolvedValue({
      content: '# Report',
      encoding: 'utf8',
      error: null,
      found: true,
      filePath: '/outputs/report.md',
      truncated: false,
    });
    copyArtifactContents.mockRejectedValue(new Error('Access revoked'));
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getAllByRole('button', { name: 'Open file' })[0]);
    const button = await screen.findByRole('button', { name: 'Copy contents' });
    await waitFor(() => expect(button).toBeEnabled());
    fireEvent.click(button);
    await waitFor(() =>
      expect(error).toHaveBeenCalledWith('Unable to copy contents: Access revoked')
    );
    expect(success).not.toHaveBeenCalled();
    expect(button).toBeEnabled();
  });

  it('shows a rejected preview read and can still switch to another tab', async () => {
    readArtifactFile.mockRejectedValueOnce(new Error('Preview IPC failed'));
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getAllByRole('button', { name: 'Open file' })[0]);
    expect(await screen.findByText('Preview IPC failed')).toBeVisible();
    expect(screen.queryByText('Loading…')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Open text' }));
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Copy contents' })).toBeEnabled()
    );
    expect(screen.queryByText('Preview IPC failed')).toBeNull();
  });

  it('copies the newly selected text while an older file preview is still pending', async () => {
    readArtifactFile.mockReturnValue(new Promise(() => {}));
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getAllByRole('button', { name: 'Open file' })[0]);
    expect(await screen.findByRole('button', { name: 'Copy contents' })).toBeDisabled();
    fireEvent.click(screen.getByRole('button', { name: 'Open text' }));
    const button = screen.getByRole('button', { name: 'Copy contents' });
    await waitFor(() => expect(button).toBeEnabled());
    fireEvent.click(button);
    await waitFor(() =>
      expect(window.electron.writeClipboardText).toHaveBeenCalledWith('# Note\n\nRésumé — 😀')
    );
    expect(copyArtifactContents).not.toHaveBeenCalled();
  });

  it('disables copying contents while loading and for image previews', async () => {
    let finish: (value: unknown) => void = () => {};
    readArtifactFile.mockImplementation(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        })
    );
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getAllByRole('button', { name: 'Open file' })[0]);
    expect(await screen.findByRole('button', { name: 'Copy contents' })).toBeDisabled();
    await act(async () =>
      finish({ content: '', encoding: 'utf8', error: 'Missing', found: false, truncated: false })
    );
    expect(screen.getByRole('button', { name: 'Copy contents' })).toBeDisabled();
    fireEvent.click(screen.getByRole('button', { name: 'Open image' }));
    expect(screen.getByRole('button', { name: 'Copy contents' })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Copy contents' })).toHaveAttribute(
      'title',
      'Copy contents is available for text documents'
    );
  });

  function renderFilePreview(filePath: string) {
    function OpenPath() {
      const { openFile } = useArtifactWorkbench();
      return (
        <>
          <button type="button" onClick={() => openFile(filePath, '/outputs', 'workspace-1')}>
            Open path
          </button>
          <ArtifactPane />
        </>
      );
    }
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <OpenPath />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getByRole('button', { name: 'Open path' }));
  }

  it('says a previewable file is empty instead of showing a blank preview', async () => {
    readArtifactFile.mockResolvedValue({
      content: '',
      encoding: 'utf8',
      error: null,
      filePath: '/outputs/empty.md',
      found: true,
      missing: false,
      sizeBytes: 0,
      truncated: false,
    });
    renderFilePreview('/outputs/empty.md');

    expect(await screen.findByText('File is empty')).toBeInTheDocument();
  });

  it('says a missing file no longer exists instead of showing the raw errno text', async () => {
    readArtifactFile.mockResolvedValue({
      content: '',
      encoding: 'utf8',
      error: "ENOENT: no such file or directory, stat '/outputs/gone.md'",
      filePath: '/outputs/gone.md',
      found: false,
      missing: true,
      sizeBytes: 0,
      truncated: false,
    });
    renderFilePreview('/outputs/gone.md');

    expect(await screen.findByText('File no longer exists')).toBeInTheDocument();
    expect(screen.getByText('/outputs/gone.md', { selector: 'p' })).toBeInTheDocument();
    expect(screen.queryByText(/ENOENT/)).toBeNull();
  });

  it('reports an image that cannot be decoded instead of a broken-image glyph', async () => {
    readArtifactFile.mockResolvedValue({
      content: window.btoa('this is not a png'),
      encoding: 'base64',
      error: null,
      filePath: '/outputs/bad.png',
      found: true,
      missing: false,
      sizeBytes: 17,
      truncated: false,
    });
    renderFilePreview('/outputs/bad.png');

    fireEvent.error(await screen.findByRole('img', { name: 'bad.png' }));
    expect(await screen.findByText('Could not parse this file as an image.')).toBeInTheDocument();
    expect(screen.queryByRole('img', { name: 'bad.png' })).toBeNull();
  });

  it('never assigns the previous text preview to an image URL when switching tabs', async () => {
    const imageSource = vi.spyOn(window.HTMLImageElement.prototype, 'src', 'set');
    try {
      render(
        <IntlTestWrapper>
          <ArtifactWorkbenchProvider>
            <Harness />
          </ArtifactWorkbenchProvider>
        </IntlTestWrapper>
      );
      fireEvent.click(screen.getByRole('button', { name: 'Open text' }));
      await screen.findByText('Résumé — 😀');
      fireEvent.click(screen.getByRole('button', { name: 'Open image' }));
      await screen.findByRole('img', { name: 'hero.png' });
      expect(imageSource.mock.calls.map(([src]) => src)).toEqual(['data:image/png;base64,AAEC']);

      fireEvent.click(screen.getByRole('button', { name: 'Open SVG' }));
      expect(await screen.findByRole('img', { name: 'diagram.svg' })).toHaveAttribute(
        'src',
        `data:image/svg+xml;charset=utf-8,${encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg"><text>Résumé</text></svg>')}`
      );
      expect(imageSource.mock.calls).toHaveLength(2);
    } finally {
      imageSource.mockRestore();
    }
  });

  it('reports malformed JSON while keeping the original text visible', async () => {
    readArtifactFile.mockResolvedValue({
      content: '{"broken": ',
      encoding: 'utf8',
      error: null,
      filePath: '/outputs/broken.json',
      found: true,
      missing: false,
      sizeBytes: 11,
      truncated: false,
    });
    renderFilePreview('/outputs/broken.json');

    expect(
      await screen.findByText('Could not parse this file as JSON. Showing the original text.')
    ).toBeInTheDocument();
    expect(screen.getByText('{"broken":')).toBeInTheDocument();
  });

  it('names the malformed line of a JSON Lines file', async () => {
    readArtifactFile.mockResolvedValue({
      content: '{"a":1}\nnot json\n',
      encoding: 'utf8',
      error: null,
      filePath: '/outputs/events.jsonl',
      found: true,
      missing: false,
      sizeBytes: 17,
      truncated: false,
    });
    renderFilePreview('/outputs/events.jsonl');

    expect(
      await screen.findByText('Could not parse line 2 as JSON. Showing the original text.')
    ).toBeInTheDocument();
  });

  it('previews HTML without scripts and says that scripts are disabled', async () => {
    readArtifactFile.mockResolvedValue({
      content:
        '<!doctype html><html><head><title>Page</title><script>document.title = "ran"</script></head><body onload="run()"><h1>DT06-HTML-OK</h1><p id="r">pending</p><script src="app.js"></script></body></html>',
      encoding: 'utf8',
      error: null,
      filePath: '/outputs/page.html',
      found: true,
      missing: false,
      sizeBytes: 200,
      truncated: false,
    });
    renderFilePreview('/outputs/page.html');

    const frame = await waitFor(() => {
      const element = document.querySelector('iframe[title="page.html"]');
      expect(element).not.toBeNull();
      return element!;
    });
    expect(frame.getAttribute('sandbox')).toBe('');
    const srcDoc = frame.getAttribute('srcdoc') ?? '';
    expect(srcDoc).toContain('DT06-HTML-OK');
    expect(srcDoc).toContain("script-src 'none'");
    expect(srcDoc).not.toMatch(/<script|onload=/i);
    expect(srcDoc.indexOf('Content-Security-Policy')).toBeLessThan(srcDoc.indexOf('<title>'));
    expect(
      screen.getByText(
        'Scripts are disabled in this preview. Open the file externally to run them.'
      )
    ).toBeInTheDocument();
  });

  it('does not mention scripts for static HTML', async () => {
    readArtifactFile.mockResolvedValue({
      content: '<h1>Static</h1>',
      encoding: 'utf8',
      error: null,
      filePath: '/outputs/static.html',
      found: true,
      missing: false,
      sizeBytes: 15,
      truncated: false,
    });
    renderFilePreview('/outputs/static.html');

    const frame = await waitFor(() => {
      const element = document.querySelector('iframe[title="static.html"]');
      expect(element).not.toBeNull();
      return element!;
    });
    expect(frame.getAttribute('srcdoc')).toContain('<h1>Static</h1>');
    expect(screen.queryByText(/Scripts are disabled/)).toBeNull();
  });

  it('saves a full transient artifact through its originating workspace', async () => {
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    fireEvent.click(screen.getByRole('button', { name: 'Open image' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Save a copy' }));

    await waitFor(() =>
      expect(saveArtifact).toHaveBeenCalledWith({
        workspaceId: 'workspace-1',
        mimeType: 'image/png',
        suggestedName: 'hero.png',
        title: 'Save a copy',
        source: { type: 'content', content: 'AAEC', encoding: 'base64' },
      })
    );
  });

  it('keeps pane controls outside the native titlebar drag region', () => {
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    expect(screen.getByTitle('Open file')).toHaveClass('no-drag');
    expect(screen.getByTitle('Close inputs and outputs pane')).toHaveClass('no-drag');
  });

  it('retries a transient route authorization failure before showing an error', async () => {
    readArtifactFile
      .mockResolvedValueOnce({
        content: '',
        encoding: 'utf8',
        error: 'Renderer file access denied for path outside approved roots',
        filePath: '/outputs/report.md',
        found: false,
        sizeBytes: 0,
        truncated: false,
      })
      .mockResolvedValueOnce({
        content: '# Report',
        encoding: 'utf8',
        error: null,
        filePath: '/outputs/report.md',
        found: true,
        sizeBytes: 9,
        truncated: false,
      });

    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    fireEvent.click(screen.getAllByRole('button', { name: 'Open file' })[0]);

    await waitFor(() => expect(readArtifactFile).toHaveBeenCalledTimes(2), { timeout: 1000 });
    expect(await screen.findByRole('heading', { name: 'Report' })).toBeInTheDocument();
  });

  it('offers to grant access when a preview stays blocked after retrying', async () => {
    const selectArtifactFile = vi.fn().mockResolvedValue('/outputs/report.md');
    Object.assign(window.electron, { selectArtifactFile });

    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    fireEvent.click(screen.getByRole('button', { name: 'Load mixed outputs' }));
    fireEvent.click(screen.getByTitle('/outputs/report.md'));

    const grantButton = await screen.findByRole(
      'button',
      {
        name: 'Select this file to grant access and preview it',
      },
      { timeout: 2_000 }
    );
    fireEvent.click(grantButton);

    await waitFor(() => expect(selectArtifactFile).toHaveBeenCalledWith('report.md'));
  });

  it('shows only the default configured output extensions', () => {
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    fireEvent.click(screen.getByRole('button', { name: 'Load mixed outputs' }));

    const outputsTab = screen.getByRole('tab', { name: 'Outputs 2' });
    expect(outputsTab).toBeInTheDocument();
    expect(outputsTab).toHaveTextContent('2');
    expect(screen.getByTestId('outputs-count')).toHaveClass('rounded-md', 'border');
    expect(screen.getByText('report.md')).toBeInTheDocument();
    expect(screen.getByText('brief.docx')).toBeInTheDocument();
    expect(screen.queryByText('analysis.py')).not.toBeInTheDocument();
    expect(screen.queryByText('engine.rs')).not.toBeInTheDocument();
    expect(screen.queryByText('build.sh')).not.toBeInTheDocument();
    expect(screen.queryByText('David.Casbeer@us.af.mil')).not.toBeInTheDocument();
    expect(
      screen.queryByText('This file type does not have an in-app preview yet.')
    ).not.toBeInTheDocument();
    expect(readArtifactFile).not.toHaveBeenCalled();
  });

  it('hides confirmed repository files and keeps source-like outputs and previews', async () => {
    readArtifactFile.mockResolvedValue({
      content: 'print("hello")',
      encoding: 'utf8',
      error: null,
      filePath: '/outputs/analysis.py',
      found: true,
      sizeBytes: 14,
      truncated: false,
    });
    classifyArtifactRepositories.mockResolvedValue({
      repositoryPaths: ['/outputs/brief.docx'],
      unavailablePaths: [],
    });
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getByRole('button', { name: 'Load mixed outputs' }));
    act(() =>
      window.dispatchEvent(
        new CustomEvent('outputFileExtensionsChanged', {
          detail: ['md', 'docx', 'py'],
        })
      )
    );
    fireEvent.click(screen.getByTitle('/outputs/analysis.py'));
    expect(screen.getByRole('tab', { name: 'Outputs 3' })).toBeInTheDocument();
    expect(classifyArtifactRepositories).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('switch', { name: 'Hide repository files' }));
    await waitFor(() => expect(screen.getByRole('tab', { name: 'Outputs 2' })).toBeInTheDocument());
    expect(screen.getByText('1 hidden')).toBeInTheDocument();
    expect(screen.getByTitle('/outputs/report.md')).toBeInTheDocument();
    expect(screen.queryByTitle('/outputs/brief.docx')).not.toBeInTheDocument();
    expect(screen.getByRole('checkbox', { name: 'Select analysis.py' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'analysis.py' })).toBeInTheDocument();
    expect(classifyArtifactRepositories).toHaveBeenCalledWith([
      '/outputs/report.md',
      '/outputs/brief.docx',
      '/outputs/analysis.py',
    ]);

    fireEvent.click(screen.getByRole('switch', { name: 'Hide repository files' }));
    expect(screen.getByRole('tab', { name: 'Outputs 3' })).toBeInTheDocument();
    expect(screen.getByTitle('/outputs/brief.docx')).toBeInTheDocument();
    expect(screen.getByRole('checkbox', { name: 'Select analysis.py' })).toBeInTheDocument();
    expect(screen.queryByText('engine.rs')).not.toBeInTheDocument();
    expect(trashArtifactFiles).not.toHaveBeenCalled();
  });

  it('leads output rows with the file name and keeps the full path in the tooltip', async () => {
    let setVisibleSession!: ReturnType<typeof useArtifactWorkbench>['setVisibleSession'];
    function AbsoluteOutputs() {
      setVisibleSession = useArtifactWorkbench().setVisibleSession;
      return <ArtifactPane />;
    }
    const directory =
      '/private/tmp/claude-501/-Users-eric-Work-vscode-forked-gosling/dirs/alpha-out';
    readArtifactTitles.mockResolvedValue({ [`${directory}/dt06-report.md`]: 'Quarterly report' });
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <AbsoluteOutputs />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    await act(async () =>
      setVisibleSession(
        'absolute-outputs',
        ['dt06-data.json', 'dt06-report.md'].map((name) => ({
          sessionId: 'absolute-outputs',
          displayPath: `${directory}/${name}`,
          resolvedPath: `${directory}/${name}`,
          baseWorkingDir: '/workspace',
          relation: 'created' as const,
          provenance: 'built_in_tool' as const,
          firstSeenAt: '2026-01-01T00:00:00Z',
          lastSeenAt: '2026-01-01T00:00:00Z',
        }))
      )
    );

    const dataRow = screen.getByTitle(`${directory}/dt06-data.json`);
    const [dataName, dataDetail] = dataRow.querySelectorAll('span > span');
    expect(dataName.textContent).toBe('dt06-data.json');
    expect(dataDetail.textContent).toBe(`created · built in tool · ${directory}`);
    expect(screen.getByRole('checkbox', { name: 'Select dt06-data.json' })).toBeInTheDocument();

    const reportRow = screen.getByTitle(`${directory}/dt06-report.md`);
    await waitFor(() =>
      expect(reportRow.querySelector('span > span')?.textContent).toBe('Quarterly report')
    );
    expect(reportRow.querySelectorAll('span > span')[1].textContent).toBe(
      `dt06-report.md · created · ${directory}`
    );
  });

  it('checks every output in inventories larger than the IPC batch limit', async () => {
    let setVisibleSession!: ReturnType<typeof useArtifactWorkbench>['setVisibleSession'];
    function LargeInventory() {
      setVisibleSession = useArtifactWorkbench().setVisibleSession;
      return <ArtifactPane />;
    }
    classifyArtifactRepositories.mockImplementation(async (paths: string[]) => ({
      repositoryPaths: paths,
      unavailablePaths: [],
    }));
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <LargeInventory />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    await act(async () =>
      setVisibleSession(
        'many-outputs',
        Array.from({ length: 205 }, (_, index) => ({
          sessionId: 'many-outputs',
          displayPath: `document-${index}.md`,
          resolvedPath: `/repo/docs/document-${index}.md`,
          baseWorkingDir: '/repo',
          relation: 'created' as const,
          provenance: 'built_in_tool' as const,
          firstSeenAt: '2026-01-01T00:00:00Z',
          lastSeenAt: '2026-01-01T00:00:00Z',
        }))
      )
    );
    fireEvent.click(screen.getByRole('switch', { name: 'Hide repository files' }));
    expect(await screen.findByText('205 hidden')).toBeInTheDocument();
    expect(classifyArtifactRepositories.mock.calls.map(([paths]) => paths.length)).toEqual([
      200, 5,
    ]);
    expect(screen.getByRole('tab', { name: 'Outputs 0' })).toBeInTheDocument();
  });

  it('explains when every matching output is hidden', async () => {
    classifyArtifactRepositories.mockResolvedValue({
      repositoryPaths: ['/outputs/report.md', '/outputs/brief.docx'],
      unavailablePaths: [],
    });
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getByRole('button', { name: 'Load mixed outputs' }));
    fireEvent.click(screen.getByRole('switch', { name: 'Hide repository files' }));
    expect(
      await screen.findByText('All matching outputs are hidden by this filter.')
    ).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: 'Outputs 0' })).toBeInTheDocument();
  });

  it('keeps unclassified files visible and reports an unavailable repository check', async () => {
    classifyArtifactRepositories.mockRejectedValue(new Error('IPC unavailable'));
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getByRole('button', { name: 'Load mixed outputs' }));
    fireEvent.click(screen.getByRole('switch', { name: 'Hide repository files' }));
    expect(
      await screen.findByText('Some files could not be checked and remain visible.')
    ).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: 'Outputs 2' })).toBeInTheDocument();
  });

  it('re-checks repository membership once artifact capabilities reach Electron', async () => {
    let capabilitiesApplied = false;
    classifyArtifactRepositories.mockImplementation(async (paths: string[]) =>
      capabilitiesApplied
        ? { repositoryPaths: paths, unavailablePaths: [] }
        : { repositoryPaths: [], unavailablePaths: paths }
    );
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getByRole('button', { name: 'Load mixed outputs' }));
    fireEvent.click(screen.getByRole('switch', { name: 'Hide repository files' }));
    expect(
      await screen.findByText('Some files could not be checked and remain visible.')
    ).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: 'Outputs 2' })).toBeInTheDocument();

    capabilitiesApplied = true;
    act(() => window.dispatchEvent(new Event(ARTIFACT_TIMESTAMPS_REFRESH_EVENT)));

    expect(await screen.findByText('2 hidden')).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: 'Outputs 0' })).toBeInTheDocument();
    expect(
      screen.queryByText('Some files could not be checked and remain visible.')
    ).not.toBeInTheDocument();
  });

  it('discards a repository check that completes after changing sessions', async () => {
    let resolveCheck!: (result: { repositoryPaths: string[]; unavailablePaths: string[] }) => void;
    classifyArtifactRepositories.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveCheck = resolve;
        })
    );
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getByRole('button', { name: 'Load mixed outputs' }));
    fireEvent.click(screen.getByRole('switch', { name: 'Hide repository files' }));
    fireEvent.click(screen.getByRole('button', { name: 'Load MIME PDF' }));
    await waitFor(() =>
      expect(screen.queryByText('Checking repository folders…')).not.toBeInTheDocument()
    );
    await act(async () =>
      resolveCheck({ repositoryPaths: ['/outputs/report.pdf'], unavailablePaths: [] })
    );
    expect(screen.getByRole('tab', { name: 'Outputs 1' })).toBeInTheDocument();
    expect(screen.getByTitle('/outputs/report.pdf')).toBeInTheDocument();
  });

  it('launches a document with no in-app preview in the system viewer', async () => {
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    fireEvent.click(screen.getByRole('button', { name: 'Load mixed outputs' }));
    fireEvent.click(screen.getByTitle('/outputs/brief.docx'));

    await waitFor(() =>
      expect(window.electron.openArtifactFile).toHaveBeenCalledWith('brief.docx', '/outputs')
    );
    // No dead tab offering a preview the app cannot render.
    expect(
      screen.queryByText('This file type does not have an in-app preview yet.')
    ).not.toBeInTheDocument();
    expect(readArtifactFile).not.toHaveBeenCalled();
  });

  it('updates the displayed inventory when an extension is added in settings', async () => {
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    fireEvent.click(screen.getByRole('button', { name: 'Load mixed outputs' }));
    window.dispatchEvent(
      new CustomEvent('outputFileExtensionsChanged', {
        detail: ['pdf', 'md', 'txt', 'doc', 'docx', 'jpg', 'png', 'yaml', 'json', 'py'],
      })
    );

    await waitFor(() => expect(screen.getByRole('tab', { name: 'Outputs 3' })).toBeInTheDocument());
    expect(screen.getByText('analysis.py')).toBeInTheDocument();
  });

  it('keeps a supported PDF visible when its metadata includes a parameterized MIME type', () => {
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    fireEvent.click(screen.getByRole('button', { name: 'Load MIME PDF' }));

    expect(screen.getByRole('tab', { name: 'Outputs 1' })).toBeInTheDocument();
    expect(screen.getByText('report.pdf')).toBeInTheDocument();
    expect(readArtifactFile).not.toHaveBeenCalled();
  });

  it('shows uploaded files and stored pasted text in the Inputs tab', async () => {
    vi.mocked(listSessionLibraryInputs).mockResolvedValue([
      {
        id: 'pasted-text',
        name: 'Initial research notes',
        kind: 'text',
        scope: 'session',
        status: 'available',
        mimeType: 'text/plain',
        sizeBytes: 182,
      },
      {
        id: 'uploaded-report',
        name: 'market-report.pdf',
        kind: 'file',
        scope: 'session',
        status: 'available',
        mimeType: 'application/pdf',
        sizeBytes: 2_400,
      },
    ]);

    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    fireEvent.click(screen.getByRole('button', { name: 'Load inputs' }));
    const inputsTab = await screen.findByRole('tab', { name: 'Inputs 2' });
    fireEvent.click(inputsTab);

    expect(inputsTab).toHaveAttribute('aria-selected', 'true');
    expect(screen.getByTestId('inputs-count')).toHaveClass('rounded-md', 'border');
    expect(await screen.findByText('Initial research notes')).toBeInTheDocument();
    expect(screen.getByText('market-report.pdf')).toBeInTheDocument();
    expect(screen.getByText(/text\/plain · Session · 182 B/)).toBeInTheDocument();
    expect(screen.getByText(/application\/pdf · Session · 3 KB/)).toBeInTheDocument();
    expect(listSessionLibraryInputs).toHaveBeenCalledWith('session-inputs');
  });

  function renderInputs() {
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getByRole('button', { name: 'Load inputs' }));
    fireEvent.click(screen.getByRole('tab', { name: /^Inputs/ }));
  }

  const addedInput = {
    id: 'new-input',
    name: 'Notes',
    kind: 'text' as const,
    scope: 'session' as const,
    status: 'available' as const,
    mimeType: 'text/plain',
    sizeBytes: 12,
  };

  it('selects all 19 inputs, shows the byte budget, and compiles unchecked sources too', async () => {
    const items = Array.from({ length: 19 }, (_, index) => ({
      ...addedInput,
      id: `input-${index}`,
      name: `Source ${index}`,
      sizeBytes: 50_000,
    }));
    vi.mocked(listSessionLibraryInputs).mockResolvedValue(items);
    vi.mocked(compileSessionLibraryInputs).mockResolvedValue({
      filePath: '/chat/compiled.md',
      sourceCount: 19,
      sizeBytes: 950_000,
      promptText: 'Read compiled.md',
    });
    renderInputs();
    fireEvent.click(await screen.findByRole('button', { name: 'Select all' }));
    expect(getSelectedSessionInputs('session-inputs')).toHaveLength(19);
    expect(screen.getByText(/19 selected · 928 \/ 512 KiB text/)).toBeInTheDocument();
    expect(screen.getByText(/This selection exceeds the inline limit/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Clear selection' }));
    expect(getSelectedSessionInputs('session-inputs')).toEqual([]);
    fireEvent.click(screen.getByRole('button', { name: 'Compile all inputs' }));
    expect(await screen.findByText('Compiled 19 inputs into one source file.')).toBeInTheDocument();
    expect(compileSessionLibraryInputs).toHaveBeenCalledWith(
      'session-inputs',
      items.map((item) => item.id)
    );
    expect(screen.getByRole('button', { name: 'Open compilation' })).toBeEnabled();
  });

  it('reports a failed compilation without claiming any sources were compiled', async () => {
    vi.mocked(listSessionLibraryInputs).mockResolvedValue([addedInput]);
    vi.mocked(compileSessionLibraryInputs).mockRejectedValue({
      message: 'Invalid params',
      data: {
        code: 'SHELL_LIBRARY_COMPILATION_FAILED',
        message: 'No extractable text in scanned.pdf',
      },
    });
    renderInputs();
    fireEvent.click(await screen.findByRole('button', { name: 'Compile all inputs' }));
    expect(
      await screen.findByText('Unable to compile inputs: No extractable text in scanned.pdf')
    ).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Open compilation' })).not.toBeInTheDocument();
  });

  it('waits for the session to load before listing inputs and offers retry on failure', async () => {
    let finishLoad!: (loaded: boolean) => void;
    vi.mocked(acpChatSessionController.loadSession).mockReturnValue(
      new Promise((resolve) => {
        finishLoad = resolve;
      })
    );
    renderInputs();
    expect(listSessionLibraryInputs).not.toHaveBeenCalled();
    await act(async () => finishLoad(false));
    expect(await screen.findByText('Unable to load session inputs.')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Add file' })).toBeEnabled();
    vi.mocked(acpChatSessionController.loadSession).mockResolvedValue(true);
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByText('No inputs for this session')).toBeInTheDocument();
    expect(listSessionLibraryInputs).toHaveBeenCalledWith('session-inputs');
  });

  it('stores named pasted text without losing whitespace and selects it for the next message', async () => {
    vi.mocked(addSessionLibraryText).mockImplementation(async () => {
      vi.mocked(listSessionLibraryInputs).mockResolvedValue([addedInput]);
      return addedInput;
    });
    renderInputs();
    fireEvent.click(screen.getByRole('button', { name: 'Paste text' }));
    fireEvent.change(screen.getByLabelText('Name (optional)'), { target: { value: 'Notes' } });
    fireEvent.change(screen.getByLabelText('Text content'), { target: { value: '  source\n\n' } });
    fireEvent.click(screen.getByRole('button', { name: 'Add text' }));
    const selected = await screen.findByRole('checkbox', {
      name: 'Include Notes with the next message',
    });
    expect(addSessionLibraryText).toHaveBeenCalledWith('session-inputs', 'Notes', '  source\n\n');
    expect(selected).toBeChecked();
    expect(screen.getByRole('tab', { name: 'Inputs 1' })).toBeInTheDocument();
    fireEvent.click(selected);
    expect(getSelectedSessionInputs('session-inputs')).toEqual([]);
  });

  it('retains pasted text after a failed save and rejects blank or oversized content', async () => {
    vi.mocked(addSessionLibraryText).mockRejectedValue(new Error('Storage unavailable'));
    renderInputs();
    fireEvent.click(screen.getByRole('button', { name: 'Paste text' }));
    const content = screen.getByLabelText('Text content');
    fireEvent.change(content, { target: { value: '  ' } });
    expect(screen.getByRole('button', { name: 'Add text' })).toBeDisabled();
    fireEvent.change(content, { target: { value: '😀'.repeat(70_000) } });
    expect(screen.getByRole('button', { name: 'Add text' })).toBeDisabled();
    fireEvent.change(content, { target: { value: 'Keep these notes' } });
    fireEvent.click(screen.getByRole('button', { name: 'Add text' }));
    expect(await screen.findByText('Unable to add input: Storage unavailable')).toBeInTheDocument();
    expect(content).toHaveValue('Keep these notes');
    expect(getSelectedSessionInputs('session-inputs')).toEqual([]);
  });

  it('adds an individual file and clears the chooser so it can be used again', async () => {
    const fileItem = {
      ...addedInput,
      name: 'report.pdf',
      kind: 'file' as const,
      mimeType: 'application/pdf',
    };
    vi.mocked(linkSessionLibraryFile).mockImplementation(async () => {
      vi.mocked(listSessionLibraryInputs).mockResolvedValue([fileItem]);
      return fileItem;
    });
    renderInputs();
    const file = new File(['pdf'], 'report.pdf', { type: 'application/pdf' });
    const chooser = screen.getByLabelText('Add file');
    fireEvent.change(chooser, { target: { files: [file] } });
    expect(await screen.findByText('report.pdf')).toBeInTheDocument();
    expect(linkSessionLibraryFile).toHaveBeenCalledWith('session-inputs', file);
    expect(chooser).toHaveValue('');
    expect(getSelectedSessionInputs('session-inputs')).toEqual(['new-input']);
  });

  it('keeps a delayed file addition scoped to its original chat after switching sessions', async () => {
    let finishAdd!: (item: typeof addedInput) => void;
    vi.mocked(linkSessionLibraryFile).mockReturnValue(
      new Promise((resolve) => {
        finishAdd = resolve;
      })
    );
    renderInputs();
    fireEvent.change(screen.getByLabelText('Add file'), {
      target: { files: [new File(['text'], 'notes.txt')] },
    });
    await waitFor(() => expect(linkSessionLibraryFile).toHaveBeenCalled());
    fireEvent.click(screen.getByRole('button', { name: 'Load MIME PDF' }));
    await act(async () => finishAdd(addedInput));
    expect(screen.queryByText('Notes')).not.toBeInTheDocument();
    expect(getSelectedSessionInputs('session-inputs')).toEqual(['new-input']);
    expect(getSelectedSessionInputs('session-pdf')).toEqual([]);
  });

  it('browses durable research documents with filesystem timestamps in the Library tab', async () => {
    const libraryFile =
      '/Users/tester/Documents/Gosling Research Library/bnn/bayesian-neural-networks.md';
    vi.mocked(window.electron.getArtifactFileTimestamps).mockResolvedValue({
      [libraryFile]: { createdAt: '2026-08-01T12:00:00Z', modifiedAt: '2026-09-08T12:34:56Z' },
    });
    vi.mocked(window.electron.listResearchLibraryFiles).mockResolvedValue({
      files: [
        {
          name: 'bayesian-neural-networks.md',
          path: '/Users/tester/Documents/Gosling Research Library/bnn/bayesian-neural-networks.md',
          relativePath: 'bnn/bayesian-neural-networks.md',
          sizeBytes: 4_096,
          modifiedAt: '2026-08-26T12:00:00.000Z',
        },
      ],
      truncated: false,
    });

    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    const libraryTab = await screen.findByRole('tab', { name: 'Library 1' });
    fireEvent.click(libraryTab);

    expect(await screen.findByText(/^Modified:/)).toHaveAttribute(
      'dateTime',
      '2026-09-08T12:34:56Z'
    );
    expect(screen.getByText(/^Created:/)).toHaveAttribute('dateTime', '2026-08-01T12:00:00Z');
    expect(screen.getByTestId('library-count')).toHaveClass('rounded-md', 'border');
    expect(await screen.findByText('bayesian-neural-networks.md')).toBeInTheDocument();
    expect(screen.getByText(/bnn\/bayesian-neural-networks.md · 4 KB/)).toBeInTheDocument();

    fireEvent.click(screen.getByText('bayesian-neural-networks.md'));
    expect(screen.getByRole('tab', { name: 'Outputs 0' })).toHaveAttribute('aria-selected', 'true');
  });

  it('uses filesystem timestamps instead of conversation discovery dates for Outputs', async () => {
    vi.mocked(window.electron.getArtifactFileTimestamps).mockResolvedValue({
      '/outputs/report.md': {
        createdAt: '2026-08-01T12:00:00Z',
        modifiedAt: '2026-09-08T12:34:56Z',
      },
    });
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getByRole('button', { name: 'Load mixed outputs' }));
    expect(await screen.findByText(/^Modified:/)).toHaveAttribute(
      'dateTime',
      '2026-09-08T12:34:56Z'
    );
    expect(screen.getByText(/^Created:/)).toHaveAttribute('dateTime', '2026-08-01T12:00:00Z');
  });

  function TitleHarness() {
    const { setVisibleSession, openFile } = useArtifactWorkbench();
    return (
      <>
        {[
          ['alpha', '1'],
          ['beta', '1'],
          ['beta', '2'],
        ].map(([workspace, version]) => (
          <button
            key={`${workspace}-${version}`}
            onClick={() =>
              setVisibleSession(workspace, [
                {
                  sessionId: workspace,
                  displayPath: 'report.md',
                  resolvedPath: `/${workspace}/report.md`,
                  baseWorkingDir: `/${workspace}`,
                  relation: 'created',
                  provenance: 'built_in_tool',
                  firstSeenAt: '2026-09-08T10:00:00Z',
                  lastSeenAt: `2026-09-08T10:00:0${version}Z`,
                },
              ])
            }
          >
            Load {workspace} {version}
          </button>
        ))}
        <button onClick={() => openFile('report.md', '/beta')}>Open relative report</button>
        <ArtifactPane />
      </>
    );
  }

  it('keeps titles separate for identical display paths and reloads changed versions', async () => {
    let betaTitle = 'Beta first';
    readArtifactTitles.mockImplementation(
      async (requests: Array<{ filePath: string; baseDirectory?: string }>) =>
        Object.fromEntries(
          requests.map(({ filePath, baseDirectory }) => [
            filePath,
            (baseDirectory ?? filePath).includes('alpha') ? 'Alpha report' : betaTitle,
          ])
        )
    );
    render(<TitleHarness />, {
      wrapper: ({ children }) => (
        <IntlTestWrapper>
          <ArtifactWorkbenchProvider>{children}</ArtifactWorkbenchProvider>
        </IntlTestWrapper>
      ),
    });
    fireEvent.click(screen.getByRole('button', { name: 'Load alpha 1' }));
    expect(await screen.findByText('Alpha report')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Load beta 1' }));
    expect(await screen.findByText('Beta first')).toBeInTheDocument();
    expect(screen.queryByText('Alpha report')).not.toBeInTheDocument();
    betaTitle = 'Beta rewritten';
    fireEvent.click(screen.getByRole('button', { name: 'Load beta 2' }));
    expect(await screen.findByText('Beta rewritten')).toBeInTheDocument();
    expect(screen.queryByText('Beta first')).not.toBeInTheDocument();
  });

  it('refreshes a cached title after restore metadata refresh and window focus', async () => {
    readArtifactTitles.mockResolvedValue({
      '/beta/report.md': 'Initial title',
      'report.md': 'Initial title',
    });
    render(<TitleHarness />, {
      wrapper: ({ children }) => (
        <IntlTestWrapper>
          <ArtifactWorkbenchProvider>{children}</ArtifactWorkbenchProvider>
        </IntlTestWrapper>
      ),
    });
    fireEvent.click(screen.getByRole('button', { name: 'Load beta 1' }));
    expect(await screen.findByText('Initial title')).toBeInTheDocument();
    readArtifactTitles.mockResolvedValue({
      '/beta/report.md': 'Restored title',
      'report.md': 'Restored title',
    });
    fireEvent(window, new Event(ARTIFACT_TIMESTAMPS_REFRESH_EVENT));
    expect(await screen.findByText('Restored title')).toBeInTheDocument();
    readArtifactTitles.mockResolvedValue({
      '/beta/report.md': 'External title',
      'report.md': 'External title',
    });
    fireEvent.focus(window);
    expect(await screen.findByText('External title')).toBeInTheDocument();
  });

  it('ignores late title reads for a superseded inventory version', async () => {
    let finishOld!: (titles: Record<string, string>) => void;
    readArtifactTitles.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          finishOld = resolve;
        })
    );
    readArtifactTitles.mockResolvedValue({ '/beta/report.md': 'Current title' });
    render(<TitleHarness />, {
      wrapper: ({ children }) => (
        <IntlTestWrapper>
          <ArtifactWorkbenchProvider>{children}</ArtifactWorkbenchProvider>
        </IntlTestWrapper>
      ),
    });
    fireEvent.click(screen.getByRole('button', { name: 'Load beta 1' }));
    await waitFor(() => expect(readArtifactTitles).toHaveBeenCalled());
    fireEvent.click(screen.getByRole('button', { name: 'Load beta 2' }));
    expect(await screen.findByText('Current title')).toBeInTheDocument();
    await act(async () => finishOld({ '/beta/report.md': 'Obsolete title' }));
    expect(screen.queryByText('Obsolete title')).not.toBeInTheDocument();
    expect(screen.getByText('Current title')).toBeInTheDocument();
  });

  it('uses the canonical cached title for a relative preview after title refresh', async () => {
    readArtifactFile.mockResolvedValue({
      content: '# Original preview title',
      encoding: 'utf8',
      error: null,
      found: true,
      filePath: '/beta/report.md',
      truncated: false,
    });
    readArtifactTitles.mockResolvedValue({ '/beta/report.md': 'Original cached title' });
    render(<TitleHarness />, {
      wrapper: ({ children }) => (
        <IntlTestWrapper>
          <ArtifactWorkbenchProvider>{children}</ArtifactWorkbenchProvider>
        </IntlTestWrapper>
      ),
    });
    fireEvent.click(screen.getByRole('button', { name: 'Load beta 1' }));
    await screen.findByText('Original cached title');
    fireEvent.click(screen.getByRole('button', { name: 'Open relative report' }));
    expect(await screen.findByTitle('Original cached title')).toBeInTheDocument();
    readArtifactTitles.mockResolvedValue({ '/beta/report.md': 'Restored cached title' });
    fireEvent(window, new Event(ARTIFACT_TIMESTAMPS_REFRESH_EVENT));
    expect(await screen.findByTitle('Restored cached title')).toBeInTheDocument();
    expect(screen.queryByTitle('Original cached title')).not.toBeInTheDocument();
  });

  it('shows a document title above its file name in the Library list', async () => {
    vi.mocked(window.electron.listResearchLibraryFiles).mockResolvedValue({
      files: [
        {
          name: 'NUMERICAL_VALIDATION.md',
          path: '/library/bounded/NUMERICAL_VALIDATION.md',
          relativePath: 'bounded/NUMERICAL_VALIDATION.md',
          sizeBytes: 4_096,
          modifiedAt: '2026-09-06T12:00:00.000Z',
        },
      ],
      truncated: false,
    });
    readArtifactTitles.mockResolvedValue({
      '/library/bounded/NUMERICAL_VALIDATION.md': 'Numerical source-consistency sweep',
    });

    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    fireEvent.click(await screen.findByRole('tab', { name: 'Library 1' }));

    expect(await screen.findByText('Numerical source-consistency sweep')).toBeInTheDocument();
    expect(screen.getByText(/bounded\/NUMERICAL_VALIDATION.md · 4 KB/)).toBeInTheDocument();
    expect(screen.queryByText('NUMERICAL_VALIDATION.md')).not.toBeInTheDocument();
  });

  it('keeps the file name when a document carries no title', async () => {
    vi.mocked(window.electron.listResearchLibraryFiles).mockResolvedValue({
      files: [
        {
          name: 'untitled.md',
          path: '/library/untitled.md',
          relativePath: 'untitled.md',
          sizeBytes: 12,
          modifiedAt: '2026-09-06T12:00:00.000Z',
        },
      ],
      truncated: false,
    });
    readArtifactTitles.mockResolvedValue({});

    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    fireEvent.click(await screen.findByRole('tab', { name: 'Library 1' }));
    expect(await screen.findByText('untitled.md')).toBeInTheDocument();
  });

  it('imports chosen files into the Research Library and refreshes the listing', async () => {
    const imported = {
      name: 'grok-deep-research.md',
      path: '/library/grok-deep-research.md',
      relativePath: 'grok-deep-research.md',
      sizeBytes: 2_048,
      modifiedAt: '2026-09-18T12:00:00.000Z',
    };
    vi.mocked(window.electron.listResearchLibraryFiles).mockResolvedValue({
      files: [],
      truncated: false,
    });
    vi.mocked(window.electron.importResearchLibraryFiles).mockImplementation(async () => {
      vi.mocked(window.electron.listResearchLibraryFiles).mockResolvedValue({
        files: [imported],
        truncated: false,
      });
      return { canceled: false, imported: [imported.path], failed: [] };
    });

    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    fireEvent.click(await screen.findByRole('tab', { name: 'Library 0' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Add files' }));

    expect(window.electron.importResearchLibraryFiles).toHaveBeenCalledTimes(1);
    expect(await screen.findByText('grok-deep-research.md')).toBeInTheDocument();
  });

  it('leaves the Research Library untouched when the import picker is canceled', async () => {
    vi.mocked(window.electron.importResearchLibraryFiles).mockResolvedValue({
      canceled: true,
      imported: [],
      failed: [],
    });

    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    fireEvent.click(await screen.findByRole('tab', { name: 'Library 0' }));
    vi.mocked(window.electron.listResearchLibraryFiles).mockClear();
    fireEvent.click(await screen.findByRole('button', { name: 'Add files' }));

    await vi.waitFor(() =>
      expect(window.electron.importResearchLibraryFiles).toHaveBeenCalledTimes(1)
    );
    expect(window.electron.listResearchLibraryFiles).not.toHaveBeenCalled();
  });

  it('surfaces a truncated Research Library listing', async () => {
    vi.mocked(window.electron.listResearchLibraryFiles).mockResolvedValue({
      files: [
        {
          name: 'first.md',
          path: '/library/first.md',
          relativePath: 'first.md',
          sizeBytes: 1,
          modifiedAt: '2026-08-26T12:00:00.000Z',
        },
      ],
      truncated: true,
    });

    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );

    fireEvent.click(await screen.findByRole('tab', { name: 'Library 1+' }));
    expect(await screen.findByRole('status')).toHaveTextContent(
      'Showing the first 500 files. Open the Research Library folder'
    );
  });

  it.each(['trashed', 'missing'] as const)(
    'dismisses an output and closes its preview after %s acknowledgement',
    async (status) => {
      trashArtifactFiles.mockImplementation(async (paths: string[]) =>
        paths.map((path) => ({ path, status }))
      );
      render(
        <IntlTestWrapper>
          <ArtifactWorkbenchProvider>
            <Harness />
          </ArtifactWorkbenchProvider>
        </IntlTestWrapper>
      );
      fireEvent.click(screen.getByRole('button', { name: 'Load mixed outputs' }));
      fireEvent.click(screen.getByTitle('/outputs/report.md'));
      fireEvent.click(screen.getByRole('button', { name: 'Move report.md to Trash' }));
      expect(screen.getByTitle('/outputs/report.md')).toBeInTheDocument();
      fireEvent.click(screen.getByRole('button', { name: 'Move to Trash' }));
      await waitFor(() =>
        expect(screen.getByRole('tab', { name: 'Outputs 1' })).toBeInTheDocument()
      );
      expect(trashArtifactFiles).toHaveBeenCalledWith(['/outputs/report.md']);
      expect(screen.queryByTitle('/outputs/report.md')).not.toBeInTheDocument();
      expect(screen.queryByTitle('Close report.md')).not.toBeInTheDocument();
      expect(screen.getByText('Saved history for removed outputs (1)')).toBeInTheDocument();
      expect(screen.getByTitle('/outputs/brief.docx')).toBeInTheDocument();
    }
  );

  it('keeps failed Library batch selections and errors through the post-delete refresh', async () => {
    const files = ['one.md', 'two.md'].map((name) => ({
      name,
      path: `/library/${name}`,
      relativePath: name,
      sizeBytes: 12,
      modifiedAt: '2026-09-08T12:00:00Z',
    }));
    vi.mocked(window.electron.listResearchLibraryFiles).mockResolvedValue({
      files,
      truncated: false,
    });
    trashArtifactFiles.mockResolvedValue([
      { path: '/library/one.md', status: 'trashed' },
      { path: '/library/two.md', status: 'failed', error: 'File is locked' },
    ]);
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(await screen.findByRole('tab', { name: 'Library 2' }));
    await screen.findByTitle('/library/one.md');
    fireEvent.click(screen.getByRole('checkbox', { name: 'Select all' }));
    fireEvent.click(screen.getByRole('button', { name: 'Move selected to Trash' }));
    vi.mocked(window.electron.listResearchLibraryFiles).mockResolvedValue({
      files: [files[1]],
      truncated: false,
    });
    fireEvent.click(screen.getByRole('button', { name: 'Move to Trash' }));
    await waitFor(() => expect(screen.getByRole('tab', { name: 'Library 1' })).toBeInTheDocument());
    expect(screen.queryByTitle('/library/one.md')).not.toBeInTheDocument();
    expect(screen.getByRole('checkbox', { name: 'Select two.md' })).toBeChecked();
    expect(screen.getByRole('alert')).toHaveTextContent('File is locked');
    expect(trashArtifactFiles).toHaveBeenCalledWith(['/library/one.md', '/library/two.md']);
  });

  it('clears output selection when the visible session changes', () => {
    render(
      <IntlTestWrapper>
        <ArtifactWorkbenchProvider>
          <Harness />
        </ArtifactWorkbenchProvider>
      </IntlTestWrapper>
    );
    fireEvent.click(screen.getByRole('button', { name: 'Load mixed outputs' }));
    fireEvent.click(screen.getByRole('checkbox', { name: 'Select all' }));
    expect(screen.getByText('2 selected')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Load MIME PDF' }));
    expect(screen.queryByText('2 selected')).not.toBeInTheDocument();
    expect(screen.getByRole('checkbox', { name: 'Select report.pdf' })).not.toBeChecked();
    expect(screen.getByRole('button', { name: 'Move selected to Trash' })).toBeDisabled();
  });
});
