/**
 * @vitest-environment jsdom
 */
import React from 'react';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { IntlTestWrapper } from '../../i18n/test-utils';
import SettingsView from './SettingsView';

vi.mock('../Layout/MainPanelLayout', () => ({
  MainPanelLayout: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
}));

vi.mock('../ui/scroll-area', () => ({
  ScrollArea: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
}));

vi.mock('./models/ModelsSection', () => ({ default: () => <div>Models settings</div> }));
vi.mock('./app/ExternalBackendSection', () => ({ default: () => <div>Session settings</div> }));
vi.mock('./app/AppSettingsSection', () => ({ default: () => <div>App settings</div> }));
vi.mock('./config/ConfigSettings', () => ({ default: () => <div>Configuration settings</div> }));
vi.mock('./PromptsSettingsSection', () => ({ default: () => <div>Prompt settings</div> }));
vi.mock('./chat/ChatSettingsSection', () => ({ default: () => <div>Chat settings</div> }));
vi.mock('./keyboard/KeyboardShortcutsSection', () => ({
  default: () => <div>Keyboard settings</div>,
}));
vi.mock('./auth/EmailSettingsSection', () => ({ default: () => <div>Email settings</div> }));
vi.mock('./auth/AuthSettingsSection', () => ({ default: () => <div>Auth settings</div> }));
vi.mock('./auth/WebsiteLoginsSection', () => ({ default: () => <div>Website logins</div> }));
vi.mock('../skills/SkillsView', () => ({
  default: ({ embedded }: { embedded?: boolean }) => (
    <div>Skills catalog {embedded ? 'embedded' : 'standalone'}</div>
  ),
}));
vi.mock('../extensions/ExtensionsView', () => ({
  default: ({ embedded }: { embedded?: boolean }) => (
    <div>Extensions catalog {embedded ? 'embedded' : 'standalone'}</div>
  ),
}));
vi.mock('../../utils/analytics', () => ({ trackSettingsTabViewed: vi.fn() }));

describe('SettingsView catalog tabs', () => {
  it.each(['auth', 'credentials', 'connections'])(
    'opens Connections from %s and routes tool setup',
    async (section) => {
      const user = userEvent.setup();
      render(<SettingsView onClose={vi.fn()} setView={vi.fn()} viewOptions={{ section }} />, {
        wrapper: IntlTestWrapper,
      });
      expect(await screen.findByRole('tab', { name: 'Connections' })).toHaveAttribute(
        'data-state',
        'active'
      );
      expect(screen.getByText('Website logins')).toBeVisible();
      expect(screen.getByText('Email settings')).toBeVisible();
      await user.click(screen.getByRole('button', { name: 'Connect tools' }));
      expect(await screen.findByText('Extensions catalog embedded')).toBeVisible();
    }
  );

  it('opens Skills from a settings section deep link', async () => {
    render(
      <SettingsView onClose={vi.fn()} setView={vi.fn()} viewOptions={{ section: 'skills' }} />,
      { wrapper: IntlTestWrapper }
    );

    await waitFor(() => expect(screen.getByText('Skills catalog embedded')).toBeVisible());
    expect(screen.getByTestId('settings-skills-tab')).toHaveAttribute('data-state', 'active');
  });

  it('opens Extensions as an embedded settings tab', async () => {
    const user = userEvent.setup();
    render(<SettingsView onClose={vi.fn()} setView={vi.fn()} viewOptions={{}} />, {
      wrapper: IntlTestWrapper,
    });

    await user.click(screen.getByTestId('settings-extensions-tab'));

    expect(screen.getByText('Extensions catalog embedded')).toBeVisible();
  });
});
