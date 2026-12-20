import { renderHook, waitFor } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
import { acpReadAllConfig } from '../acp/config';
import { getConfiguredExtensions } from '../acp/extensions';
import { acpListProviderDetails } from '../acp/providers';
import { ConfigProvider, useConfig } from './ConfigContext';

vi.mock('../acp/config', () => ({ acpReadAllConfig: vi.fn() }));
vi.mock('../acp/extensions', () => ({ getConfiguredExtensions: vi.fn() }));
vi.mock('../acp/providers', () => ({ acpListProviderDetails: vi.fn(async () => []) }));
vi.mock('./settings/extensions', () => ({
  pruneDeprecatedBundledExtensions: async (extensions: unknown[]) => extensions,
  syncBundledExtensions: vi.fn(),
}));

it('loads providers and post-sync extension warnings after a failed config read', async () => {
  const failure = new Error('Config unavailable');
  const report = vi.spyOn(console, 'error').mockImplementation(() => {});
  try {
    vi.mocked(acpReadAllConfig).mockRejectedValueOnce(failure);
    vi.mocked(getConfiguredExtensions)
      .mockResolvedValueOnce({ extensions: [], warnings: ['before sync'] })
      .mockResolvedValueOnce({ extensions: [], warnings: ['after sync'] });
    const { result } = renderHook(useConfig, { wrapper: ConfigProvider });
    await waitFor(() => expect(result.current.extensionWarnings).toEqual(['after sync']));
    expect(acpListProviderDetails).toHaveBeenCalledOnce();
    expect(report).toHaveBeenCalledWith(expect.any(String), failure);
  } finally {
    report.mockRestore();
  }
});
