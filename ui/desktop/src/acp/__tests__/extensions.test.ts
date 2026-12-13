// @vitest-environment node
import { expect, it, vi } from 'vitest';
import { getAcpClient } from '../acpConnection';
import { addConfigExtension, getConfiguredExtensions } from '../extensions';
import {
  createExtensionConfig,
  extensionToFormData,
} from '../../components/settings/extensions/utils';

vi.mock('../acpConnection', () => ({ getAcpClient: vi.fn() }));

it('preserves the registered OAuth client through a Desktop credential edit', async () => {
  const registration = {
    client_id: 'registered-client',
    client_secret_key: 'CLIENT_SECRET',
    scopes: ['tools.read'],
  };
  const extension = {
    type: 'mcp',
    server: { type: 'http', name: 'work', url: 'https://example.test/mcp', headers: [] },
    envKeys: ['TOKEN'],
    ...registration,
  };
  const save = vi.fn();
  vi.mocked(getAcpClient).mockResolvedValue({
    gosling: {
      configExtensionsList_unstable: async () => ({ extensions: [{ extension, enabled: true }] }),
      configExtensionsAdd_unstable: save,
    },
  } as unknown as Awaited<ReturnType<typeof getAcpClient>>);
  const { extensions } = await getConfiguredExtensions();
  const form = extensionToFormData(extensions[0]);
  expect(form).toMatchObject(registration);
  const updates = [{ key: 'TOKEN', value: 'fixture' }];
  await addConfigExtension(createExtensionConfig(form), true, updates);
  expect(save).toHaveBeenCalledWith({
    extension: expect.objectContaining(extension),
    enabled: true,
    secretUpdates: updates,
  });
});
