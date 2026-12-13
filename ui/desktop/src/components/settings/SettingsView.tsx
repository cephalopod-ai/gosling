import { CredentialProfileManagerDialog } from '../workspaces/CredentialProfileManagerDialog';
import { Button } from '../ui/button';
import { ScrollArea } from '../ui/scroll-area';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '../ui/tabs';
import { View, ViewOptions } from '../../utils/navigationUtils';
import ModelsSection from './models/ModelsSection';
import ExternalBackendSection from './app/ExternalBackendSection';
import AppSettingsSection from './app/AppSettingsSection';
import ConfigSettings from './config/ConfigSettings';
import PromptsSettingsSection from './PromptsSettingsSection';
import type { ExtensionConfig } from '../../types/extensions';
import { MainPanelLayout } from '../Layout/MainPanelLayout';
import {
  Bot,
  Share2,
  Monitor,
  MessageSquare,
  FileText,
  Keyboard,
  KeyRound,
  Puzzle,
  Zap,
} from 'lucide-react';
import { useState, useEffect, useRef } from 'react';
import ChatSettingsSection from './chat/ChatSettingsSection';
import KeyboardShortcutsSection from './keyboard/KeyboardShortcutsSection';
import AuthSettingsSection from './auth/AuthSettingsSection';
import EmailSettingsSection from './auth/EmailSettingsSection';
import WebsiteLoginsSection from './auth/WebsiteLoginsSection';
import SkillsView from '../skills/SkillsView';
import ExtensionsView from '../extensions/ExtensionsView';
import { CONFIGURATION_ENABLED } from '../../updates';
import { trackSettingsTabViewed } from '../../utils/analytics';
import { defineMessages, useIntl } from '../../i18n';

const i18n = defineMessages({
  title: {
    id: 'settingsView.title',
    defaultMessage: 'Settings',
  },
  tabModels: {
    id: 'settingsView.tabModels',
    defaultMessage: 'Models',
  },
  tabChat: {
    id: 'settingsView.tabChat',
    defaultMessage: 'Chat',
  },
  tabSession: {
    id: 'settingsView.tabSession',
    defaultMessage: 'Session',
  },
  tabPrompts: {
    id: 'settingsView.tabPrompts',
    defaultMessage: 'Prompts',
  },
  tabKeyboard: {
    id: 'settingsView.tabKeyboard',
    defaultMessage: 'Keyboard',
  },
  tabAuth: {
    id: 'settingsView.tabAuth',
    defaultMessage: 'Connections',
  },
  tabSkills: {
    id: 'settingsView.tabSkills',
    defaultMessage: 'Skills',
  },
  tabExtensions: {
    id: 'settingsView.tabExtensions',
    defaultMessage: 'Extensions',
  },
  tabApp: {
    id: 'settingsView.tabApp',
    defaultMessage: 'App',
  },
});

export type SettingsViewOptions = {
  deepLinkConfig?: ExtensionConfig;
  showEnvVars?: boolean;
  section?: string;
};

export default function SettingsView({
  onClose,
  setView,
  viewOptions,
}: {
  onClose: () => void;
  setView: (view: View, viewOptions?: ViewOptions) => void;
  viewOptions: SettingsViewOptions;
}) {
  const [profilesOpen, setProfilesOpen] = useState(false);
  const [activeTab, setActiveTab] = useState('models');
  const hasTrackedInitialTab = useRef(false);
  const intl = useIntl();

  const handleTabChange = (tab: string) => {
    setActiveTab(tab);
    trackSettingsTabViewed(tab);
  };

  // Determine initial tab based on section prop
  useEffect(() => {
    if (viewOptions.section) {
      // Map section names to tab values
      const sectionToTab: Record<string, string> = {
        update: 'app',
        models: 'models',
        modes: 'chat',
        sharing: 'sharing',
        styles: 'chat',
        tools: 'chat',
        app: 'app',
        chat: 'chat',
        prompts: 'prompts',
        keyboard: 'keyboard',
        auth: 'auth',
        connections: 'auth',
        credentials: 'auth',
        skills: 'skills',
        extensions: 'extensions',
      };

      const targetTab = sectionToTab[viewOptions.section];
      if (targetTab) {
        setActiveTab(targetTab);
      }
    }
  }, [viewOptions.section]);

  useEffect(() => {
    if (!hasTrackedInitialTab.current) {
      trackSettingsTabViewed(activeTab);
      hasTrackedInitialTab.current = true;
    }
  }, [activeTab]);

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !event.defaultPrevented) {
        onClose();
      }
    };

    document.addEventListener('keydown', handleKeyDown);

    return () => {
      document.removeEventListener('keydown', handleKeyDown);
    };
  }, [onClose]);

  return (
    <>
      <MainPanelLayout>
        <div className="flex-1 flex flex-col min-h-0">
          <div className="bg-background-primary px-8 pb-8 pt-16">
            <div className="flex flex-col page-transition">
              <div className="flex justify-between items-center mb-1">
                <h1 className="text-4xl font-light">{intl.formatMessage(i18n.title)}</h1>
              </div>
            </div>
          </div>

          <div className="flex-1 min-h-0 relative px-6">
            <Tabs
              value={activeTab}
              onValueChange={handleTabChange}
              className="h-full flex flex-col"
            >
              <div className="px-1">
                <TabsList className="w-full mb-2 justify-start overflow-x-auto flex-nowrap">
                  <TabsTrigger
                    value="models"
                    className="flex gap-2"
                    data-testid="settings-models-tab"
                  >
                    <Bot className="h-4 w-4" />
                    {intl.formatMessage(i18n.tabModels)}
                  </TabsTrigger>
                  <TabsTrigger value="chat" className="flex gap-2" data-testid="settings-chat-tab">
                    <MessageSquare className="h-4 w-4" />
                    {intl.formatMessage(i18n.tabChat)}
                  </TabsTrigger>
                  <TabsTrigger
                    value="sharing"
                    className="flex gap-2"
                    data-testid="settings-sharing-tab"
                  >
                    <Share2 className="h-4 w-4" />
                    {intl.formatMessage(i18n.tabSession)}
                  </TabsTrigger>
                  <TabsTrigger
                    value="prompts"
                    className="flex gap-2"
                    data-testid="settings-prompts-tab"
                  >
                    <FileText className="h-4 w-4" />
                    {intl.formatMessage(i18n.tabPrompts)}
                  </TabsTrigger>
                  <TabsTrigger
                    value="keyboard"
                    className="flex gap-2"
                    data-testid="settings-keyboard-tab"
                  >
                    <Keyboard className="h-4 w-4" />
                    {intl.formatMessage(i18n.tabKeyboard)}
                  </TabsTrigger>
                  <TabsTrigger value="auth" className="flex gap-2" data-testid="settings-auth-tab">
                    <KeyRound className="h-4 w-4" />
                    {intl.formatMessage(i18n.tabAuth)}
                  </TabsTrigger>
                  <TabsTrigger
                    value="skills"
                    className="flex gap-2"
                    data-testid="settings-skills-tab"
                  >
                    <Zap className="h-4 w-4" />
                    {intl.formatMessage(i18n.tabSkills)}
                  </TabsTrigger>
                  <TabsTrigger
                    value="extensions"
                    className="flex gap-2"
                    data-testid="settings-extensions-tab"
                  >
                    <Puzzle className="h-4 w-4" />
                    {intl.formatMessage(i18n.tabExtensions)}
                  </TabsTrigger>
                  <TabsTrigger value="app" className="flex gap-2" data-testid="settings-app-tab">
                    <Monitor className="h-4 w-4" />
                    {intl.formatMessage(i18n.tabApp)}
                  </TabsTrigger>
                </TabsList>
              </div>

              <ScrollArea className="flex-1 px-2">
                <TabsContent
                  value="models"
                  className="mt-0 focus-visible:outline-none focus-visible:ring-0"
                >
                  <ModelsSection setView={setView} />
                </TabsContent>

                <TabsContent
                  value="chat"
                  className="mt-0 focus-visible:outline-none focus-visible:ring-0"
                >
                  <ChatSettingsSection />
                </TabsContent>

                <TabsContent
                  value="sharing"
                  className="mt-0 focus-visible:outline-none focus-visible:ring-0"
                >
                  <div className="space-y-8 pb-8">
                    <ExternalBackendSection />
                  </div>
                </TabsContent>

                <TabsContent
                  value="prompts"
                  className="mt-0 focus-visible:outline-none focus-visible:ring-0"
                >
                  <PromptsSettingsSection />
                </TabsContent>

                <TabsContent
                  value="keyboard"
                  className="mt-0 focus-visible:outline-none focus-visible:ring-0"
                >
                  <KeyboardShortcutsSection />
                </TabsContent>

                <TabsContent
                  value="auth"
                  className="mt-0 focus-visible:outline-none focus-visible:ring-0"
                >
                  <div className="space-y-4">
                    <section className="space-y-3 rounded-xl border border-border-primary p-4">
                      <h2 className="text-lg font-medium">Accounts and access</h2>
                      <p className="text-sm text-text-secondary">
                        Set up app defaults here. Use the key beside the prompt to change one chat,
                        or choose Authentication on a workspace for future chats.
                      </p>
                      <div className="flex flex-wrap gap-2">
                        <Button size="sm" onClick={() => handleTabChange('models')}>
                          Configure providers
                        </Button>
                        <Button size="sm" variant="outline" onClick={() => setProfilesOpen(true)}>
                          Manage profiles
                        </Button>
                        <Button
                          size="sm"
                          variant="outline"
                          onClick={() => handleTabChange('extensions')}
                        >
                          Connect tools
                        </Button>
                      </div>
                      {profilesOpen && (
                        <CredentialProfileManagerDialog open onOpenChange={setProfilesOpen} />
                      )}
                    </section>
                    <AuthSettingsSection />
                    <WebsiteLoginsSection />
                    <EmailSettingsSection setView={setView} />
                  </div>
                </TabsContent>

                <TabsContent
                  value="skills"
                  className="mt-0 focus-visible:outline-none focus-visible:ring-0"
                >
                  <SkillsView embedded />
                </TabsContent>

                <TabsContent
                  value="extensions"
                  className="mt-0 focus-visible:outline-none focus-visible:ring-0"
                >
                  <ExtensionsView
                    embedded
                    onClose={onClose}
                    setView={setView}
                    viewOptions={viewOptions}
                  />
                </TabsContent>

                <TabsContent
                  value="app"
                  className="mt-0 focus-visible:outline-none focus-visible:ring-0"
                >
                  <div className="space-y-8">
                    {CONFIGURATION_ENABLED && <ConfigSettings />}
                    <AppSettingsSection scrollToSection={viewOptions.section} />
                  </div>
                </TabsContent>
              </ScrollArea>
            </Tabs>
          </div>
        </div>
      </MainPanelLayout>
    </>
  );
}
