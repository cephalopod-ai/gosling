import { describe, expect, it } from 'vitest';

import {
  defaultOutputFileExtensions,
  defaultSettings,
  isSettingKey,
  isSettingValue,
  normalizeOutputFileExtension,
  resolveStoredSettings,
  settingKeys,
} from './settings';

describe('resolveStoredSettings', () => {
  it('keeps thinking collapsed unless explicitly enabled', () => {
    expect(resolveStoredSettings({}).settings.expandThinking).toBe(false);
    expect(resolveStoredSettings({ expandThinking: 'true' }).settings.expandThinking).toBe(false);
    expect(resolveStoredSettings({ expandThinking: true }).settings.expandThinking).toBe(true);
  });

  it('uses the document-focused output extension defaults', () => {
    expect(defaultSettings.outputFileExtensions).toEqual(defaultOutputFileExtensions);
    expect(resolveStoredSettings({}).settings.outputFileExtensions).toEqual(
      defaultOutputFileExtensions
    );
    expect(resolveStoredSettings({}).settings.crashRecoveryPolicy).toBe('safe');
  });

  it('restores valid crash recovery settings and rejects malformed recovery markers', () => {
    const valid = resolveStoredSettings({
      crashRecoveryPolicy: 'always',
      pendingSessionRecoveries: [
        { sessionId: 'session-1', workingDir: '/workspace', startedAt: 123 },
      ],
    }).settings;

    expect(valid.crashRecoveryPolicy).toBe('always');
    expect(valid.pendingSessionRecoveries).toEqual([
      { sessionId: 'session-1', workingDir: '/workspace', startedAt: 123 },
    ]);

    const malformed = resolveStoredSettings({
      crashRecoveryPolicy: 'automatic',
      pendingSessionRecoveries: [{ sessionId: '', workingDir: '/workspace', startedAt: 123 }],
    }).settings;

    expect(malformed.crashRecoveryPolicy).toBe('safe');
    expect(malformed.pendingSessionRecoveries).toEqual([]);
  });

  it('includes every saved-revision document type by default', () => {
    for (const extension of [
      'md',
      'markdown',
      'txt',
      'csv',
      'tsv',
      'pdf',
      'doc',
      'docx',
      'rtf',
      'odt',
      'xlsx',
      'pptx',
      'html',
      'htm',
      'png',
      'jpg',
      'jpeg',
      'svg',
      'webp',
    ]) {
      expect(defaultOutputFileExtensions).toContain(extension);
    }
  });

  it('retains recovery ownership across restart and allows the same session ID on distinct backends', () => {
    const markers = [
      { backendId: 'backend-a', sessionId: 'same-id', workingDir: '/a', startedAt: 123 },
      { backendId: 'backend-b', sessionId: 'same-id', workingDir: '/b', startedAt: 124 },
    ];
    expect(
      resolveStoredSettings({ pendingSessionRecoveries: markers }).settings.pendingSessionRecoveries
    ).toEqual(markers);
    expect(
      resolveStoredSettings({ pendingSessionRecoveries: [markers[0], markers[0]] }).settings
        .pendingSessionRecoveries
    ).toEqual([]);
    expect(
      resolveStoredSettings({ pendingSessionRecoveries: [{ ...markers[0], backendId: 42 }] })
        .settings.pendingSessionRecoveries
    ).toEqual([]);
  });

  it('accepts bounded backend-scoped archive tracking keys', () => {
    const key = `${'s'.repeat(256)}:external-${'a'.repeat(64)}`;
    expect(isSettingValue('archivedSessionFiles', { [key]: '/archives/a.json' })).toBe(true);
    expect(isSettingValue('archivedSessionFiles', { [key + 'x']: '/archives/a.json' })).toBe(false);
  });

  it('migrates the legacy externalGoosed key without retaining its secret', () => {
    const result = resolveStoredSettings({
      externalGoosed: {
        enabled: true,
        url: 'https://example.test',
        secret: 'SENTINEL_EXTERNAL_SECRET',
        certFingerprint: 'fingerprint',
      },
    });

    expect(result.migratedLegacyExternalBackend).toBe(true);
    expect(result.removedPersistedExternalSecret).toBe(true);
    expect(result.legacyExternalBackendSecret).toBe('SENTINEL_EXTERNAL_SECRET');
    expect(result.settings.externalGoslingd).toEqual({
      enabled: true,
      url: 'https://example.test',
      secret: '',
      secretConfigured: true,
      certFingerprint: 'fingerprint',
    });
    expect(JSON.stringify(result.settings)).not.toContain('SENTINEL_EXTERNAL_SECRET');
  });

  it('prefers externalGoslingd when both external backend keys are present', () => {
    const result = resolveStoredSettings({
      externalGoosed: {
        enabled: true,
        url: 'https://legacy.example.test',
        secret: 'legacy-secret',
      },
      externalGoslingd: {
        enabled: true,
        url: 'https://current.example.test',
        secret: 'current-secret',
      },
    });

    expect(result.migratedLegacyExternalBackend).toBe(false);
    expect(result.legacyExternalBackendSecret).toBe('current-secret');
    expect(result.settings.externalGoslingd).toEqual({
      ...defaultSettings.externalGoslingd,
      enabled: true,
      url: 'https://current.example.test',
      secretConfigured: true,
    });
  });

  it('removes legacy plaintext secret profiles from the settings contract', () => {
    const result = resolveStoredSettings({
      managedSecretProfiles: [
        {
          id: 'profile-1',
          entries: [{ key: 'TOKEN', value: 'SENTINEL_PROFILE_SECRET' }],
        },
      ],
    });

    expect(result.removedLegacyManagedSecretProfiles).toBe(true);
    expect(JSON.stringify(result.settings)).not.toContain('SENTINEL_PROFILE_SECRET');
    expect(result.settings).not.toHaveProperty('managedSecretProfiles');
  });
});

describe('setting IPC schemas', () => {
  it('keeps the runtime key list in sync with Settings', () => {
    expect(settingKeys.every(isSettingKey)).toBe(true);
    expect(isSettingKey('__proto__')).toBe(false);
  });

  it('rejects malformed values for every structured or bounded setting', () => {
    expect(isSettingValue('showDockIcon', 'yes')).toBe(false);
    expect(isSettingValue('theme', 'system')).toBe(false);
    expect(isSettingValue('crashRecoveryPolicy', 'safe')).toBe(true);
    expect(isSettingValue('crashRecoveryPolicy', 'automatic')).toBe(false);
    expect(isSettingValue('archiveFolder', 'x'.repeat(4097))).toBe(false);
    expect(isSettingValue('researchLibraryPath', '/Users/tester/Documents/Research')).toBe(true);
    expect(isSettingValue('researchLibraryPath', 'x'.repeat(4097))).toBe(false);
    expect(isSettingValue('seenAnnouncementIds', new Array(1001).fill('id'))).toBe(false);
    expect(isSettingValue('recentModels', [{ provider: 'openai' }])).toBe(false);
    expect(isSettingValue('outputFileExtensions', ['pdf', 'pdf'])).toBe(false);
    expect(isSettingValue('outputFileExtensions', ['.pdf'])).toBe(false);
    expect(isSettingValue('outputFileExtensions', ['pdf', 'tar.gz'])).toBe(true);
    expect(
      isSettingValue('recentModels', [
        { provider: 'openai', model: 'gpt-5' },
        { provider: 'anthropic', model: 'claude-sonnet' },
        { provider: 'google', model: 'gemini-3' },
        { provider: 'xai', model: 'grok-4' },
        { provider: 'mistral', model: 'mistral-large' },
        { provider: 'openrouter', model: 'qwen' },
      ])
    ).toBe(false);
    expect(isSettingValue('archivedSessionFiles', { session: 42 })).toBe(false);
    expect(
      isSettingValue('externalGoslingd', {
        enabled: true,
        url: 'https://example.test',
        secret: '',
        unexpected: true,
      })
    ).toBe(false);
    expect(isSettingValue('keyboardShortcuts', { focusWindow: null })).toBe(false);
  });

  it('normalizes extension input without accepting paths', () => {
    expect(normalizeOutputFileExtension(' .CSV ')).toBe('csv');
    expect(normalizeOutputFileExtension('.tar.gz')).toBe('tar.gz');
    expect(normalizeOutputFileExtension('../secret')).toBeNull();
  });
});
