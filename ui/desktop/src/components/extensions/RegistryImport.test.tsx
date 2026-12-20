import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { testExtensionConnection } from '../../acp/extensions';
import { IntlTestWrapper } from '../../i18n/test-utils';
import { registryCandidates } from '../../utils/mcpRegistry';
import ExtensionsView from './ExtensionsView';

const { addExtension, search, extensionsList } = vi.hoisted(() => ({
  addExtension: vi.fn(async () => {}),
  search: vi.fn(),
  extensionsList: [] as { name: string }[],
}));
vi.mock('../ConfigContext', () => ({
  useConfig: () => ({ addExtension, getExtensions: async () => extensionsList }),
}));
vi.mock('../../acp/extensions', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../acp/extensions')>()),
  testExtensionConnection: vi.fn(),
}));
vi.mock('../settings/extensions/ExtensionsSection', () => ({ default: () => null }));
vi.mock('../conversation/SearchView', () => ({ SearchView: () => null }));
vi.mock('../Layout/MainPanelLayout', () => ({ MainPanelLayout: () => null }));
vi.mock('../../toasts', () => ({ toastService: { success: vi.fn(), error: vi.fn() } }));
vi.mock('../../utils/analytics', () => ({ trackExtensionAdded: vi.fn() }));

const server = {
  name: 'io.github.example/weather',
  description: 'Weather',
  version: '1.0.0',
  packages: [
    {
      registryType: 'npm',
      identifier: '@example/weather',
      version: '1.0.1',
      transport: { type: 'stdio' },
    },
  ],
};

describe('Registry import in Extensions', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    extensionsList.length = 0;
    Object.assign(window.electron, { searchMcpRegistry: search });
  });

  async function openPicker() {
    const user = userEvent.setup();
    render(<ExtensionsView viewOptions={{}} setView={vi.fn()} onClose={vi.fn()} embedded />, {
      wrapper: IntlTestWrapper,
    });
    await user.click(screen.getByRole('button', { name: 'Import MCP server' }));
    return user;
  }

  it('previews pasted metadata without any request or configuration change until explicit submit', async () => {
    const user = await openPicker();
    fireEvent.change(screen.getByLabelText('Paste server.json'), {
      target: { value: JSON.stringify(server) },
    });
    await user.click(screen.getByRole('button', { name: 'Inspect JSON' }));
    expect(screen.getByText('npx -y @example/weather@1.0.1')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Review' }));
    expect(await screen.findByDisplayValue('npx -y @example/weather@1.0.1')).toBeInTheDocument();
    expect(screen.getByText(/server.json · io.github.example\/weather/)).toBeInTheDocument();
    expect(addExtension).not.toHaveBeenCalled();
    expect(search).not.toHaveBeenCalled();
    expect(testExtensionConnection).not.toHaveBeenCalled();
    await user.click(screen.getByTestId('extension-submit-btn'));
    await waitFor(() => expect(addExtension).toHaveBeenCalledOnce());
    expect(addExtension.mock.calls[0]).toMatchObject([
      server.name,
      expect.objectContaining({
        type: 'stdio',
        cmd: 'npx',
        args: ['-y', '@example/weather@1.0.1'],
      }),
      true,
      [],
    ]);
  });

  it('masks imported environment fields and submits only the values entered during review', async () => {
    const user = await openPicker();
    const pkg = {
      ...server.packages[0],
      environmentVariables: [{ name: 'WEATHER_TOKEN', isSecret: true, value: 'SENTINEL' }],
    };
    fireEvent.change(screen.getByLabelText('Paste server.json'), {
      target: { value: JSON.stringify({ ...server, packages: [pkg] }) },
    });
    await user.click(screen.getByRole('button', { name: 'Inspect JSON' }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    expect(await screen.findByDisplayValue('WEATHER_TOKEN')).toBeInTheDocument();
    expect(screen.queryByDisplayValue('SENTINEL')).not.toBeInTheDocument();
    const value = screen
      .getAllByPlaceholderText('Value')
      .find((field) => field.getAttribute('type') === 'password')!;
    expect(value).toHaveValue('');
    const submit = screen.getByTestId('extension-submit-btn');
    expect(submit).toBeDisabled();
    fireEvent.change(value, { target: { value: 'operator-input' } });
    await user.click(submit);
    await waitFor(() => expect(addExtension).toHaveBeenCalledOnce());
    expect(addExtension.mock.calls[0]).toMatchObject([
      server.name,
      expect.objectContaining({ env_keys: ['WEATHER_TOKEN'] }),
      true,
      [{ key: 'WEATHER_TOKEN', value: 'operator-input' }],
    ]);
    expect(testExtensionConnection).not.toHaveBeenCalled();
  });

  it('reads a local file without granting its folder and blocks overwriting a normalized name', async () => {
    extensionsList.push({ name: 'io_github_example_weather' });
    const user = await openPicker();
    const file = new File([JSON.stringify(server)], 'server.json', { type: 'application/json' });
    Object.assign(file, { text: async () => JSON.stringify(server) });
    await user.upload(screen.getByLabelText('Choose server.json'), file);
    await user.click(await screen.findByRole('button', { name: 'Review' }));
    await user.click(await screen.findByTestId('extension-submit-btn'));
    expect(await screen.findByRole('alert')).toBeInTheDocument();
    expect(search).not.toHaveBeenCalled();
    expect(addExtension).not.toHaveBeenCalled();
    expect(window.electron.directoryChooser).not.toHaveBeenCalled();
  });

  it('searches only on request and drops supplied header values', async () => {
    const options = registryCandidates({
      ...server,
      packages: [],
      remotes: [
        {
          type: 'streamable-http',
          url: 'https://example.org/weather',
          headers: [{ name: 'Authorization', value: 'SENTINEL', isRequired: true }],
        },
      ],
    });
    search.mockResolvedValueOnce(options);
    const user = await openPicker();
    await user.type(screen.getByLabelText('Server name'), 'weather');
    expect(search).not.toHaveBeenCalled();
    await user.click(screen.getByRole('button', { name: 'Search MCP Registry' }));
    expect(search).toHaveBeenCalledWith('weather');
    await user.click(await screen.findByRole('button', { name: 'Review' }));
    expect(await screen.findByDisplayValue('https://example.org/weather')).toBeInTheDocument();
    expect(screen.getByDisplayValue('Authorization')).toBeInTheDocument();
    expect(screen.queryByDisplayValue('SENTINEL')).not.toBeInTheDocument();
    await user.click(screen.getByTestId('extension-submit-btn'));
    expect(addExtension).not.toHaveBeenCalled();
    expect(testExtensionConnection).not.toHaveBeenCalled();
    vi.mocked(testExtensionConnection).mockResolvedValueOnce({ status: 'signInRequired' });
    const headerValue = screen
      .getAllByPlaceholderText('Value')
      .find((field) => field.getAttribute('type') === 'password')!;
    fireEvent.change(headerValue, {
      target: { value: 'Bearer user-input' },
    });
    const test = screen.getByRole('button', { name: 'Test connection' });
    expect(test).toBeEnabled();
    await user.click(test);
    expect(testExtensionConnection).toHaveBeenCalledWith(
      {
        type: 'config',
        extension: expect.objectContaining({
          server: expect.objectContaining({
            url: 'https://example.org/weather',
            headers: [{ name: 'Authorization', value: 'Bearer user-input' }],
          }),
        }),
      },
      []
    );
    expect(addExtension).not.toHaveBeenCalled();
  });

  it('can still inspect a local document after a failed search and never offers invalid entries', async () => {
    search.mockRejectedValueOnce(new Error('unavailable'));
    const user = await openPicker();
    await user.type(screen.getByLabelText('Server name'), 'weather');
    await user.click(screen.getByRole('button', { name: 'Search MCP Registry' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('Unable to reach');
    fireEvent.change(screen.getByLabelText('Paste server.json'), { target: { value: '{}' } });
    await user.click(screen.getByRole('button', { name: 'Inspect JSON' }));
    expect(screen.getByRole('alert')).toHaveTextContent('No compatible servers');
    expect(screen.queryByRole('button', { name: 'Review' })).not.toBeInTheDocument();
    expect(addExtension).not.toHaveBeenCalled();
  });
});
