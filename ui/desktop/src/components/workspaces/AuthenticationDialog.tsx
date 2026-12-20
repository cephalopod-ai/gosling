import { useEffect, useRef, useState } from 'react';
import type {
  AuthenticationResponse_unstable as AuthenticationResponse,
  AuthenticationTarget,
} from '@repo-makeover/gosling-sdk';
import {
  acpReadAuthentication,
  acpShareWebsiteLogin,
  acpSetExtensionAuthentication,
  acpSetProviderAuthentication,
} from '../../acp/authentication';
import { listWebsiteLogins, type WebsiteLoginDto } from '../../acp/websiteLogins';
import { testExtensionConnection } from '../../acp/extensions';
import { useIntl } from '../../i18n';
import {
  connectionTestMessage,
  connectionTestMessages,
} from '../settings/extensions/connectionTest';
import { useWorkspace } from '../../contexts/WorkspaceContext';
import { workspaceErrorMessage } from '../../utils/workspaceError';
import { Button } from '../ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '../ui/dialog';
import { Input } from '../ui/input';
import { CredentialProfileManagerDialog } from './CredentialProfileManagerDialog';

interface AuthenticationDialogProps {
  open: boolean;
  onOpenChange(open: boolean): void;
  target: AuthenticationTarget;
  onChanged?(authentication: AuthenticationResponse): void;
}

export function AuthenticationDialog({
  open,
  onOpenChange,
  target,
  onChanged,
}: AuthenticationDialogProps) {
  const { credentialProfiles, refreshWorkspaces } = useWorkspace();
  const intl = useIntl();
  const [authentication, setAuthentication] = useState<AuthenticationResponse | null>(null);
  const [profileId, setProfileId] = useState('');
  const [values, setValues] = useState<Record<string, Record<string, string>>>({});
  const [busy, setBusy] = useState(false);
  const [connectionTest, setConnectionTest] = useState<{ name: string; message: string } | null>(
    null
  );
  const [error, setError] = useState<string | null>(null);
  const [logins, setLogins] = useState<WebsiteLoginDto[] | null>(null);
  const [retryLogins, setRetryLogins] = useState(0);
  const [retryAuthentication, setRetryAuthentication] = useState(0);
  const [loginError, setLoginError] = useState(false);
  const [managerOpen, setManagerOpen] = useState(false);
  const { id, type } = target;
  const generation = useRef(0);

  useEffect(() => {
    setLogins(null);
    setLoginError(false);
    if (!open) return;
    let cancelled = false;
    if (type === 'session') {
      void listWebsiteLogins()
        .then((items) => {
          if (!cancelled) setLogins(items);
        })
        .catch(() => {
          if (!cancelled) setLoginError(true);
        });
    }
    return () => {
      cancelled = true;
    };
  }, [open, id, type, retryLogins]);

  useEffect(() => {
    generation.current += 1;
    setBusy(false);
    setConnectionTest(null);
    setAuthentication(null);
    setValues({});
    if (!open) return;
    let cancelled = false;
    setError(null);
    void acpReadAuthentication({ id, type })
      .then((result) => {
        if (cancelled) return;
        setAuthentication(result);
        setProfileId(result.credentialProfileId ?? '');
      })
      .catch((cause) => {
        if (!cancelled) setError(workspaceErrorMessage(cause, 'Unable to load authentication'));
      });
    return () => {
      cancelled = true;
    };
  }, [open, id, type, retryAuthentication]);

  const clearDraft = (name: string) =>
    setValues((drafts) => {
      const next = { ...drafts };
      delete next[name];
      return next;
    });

  const testWorkspaceConnection = async (
    name: string,
    fields: { key: string; value: string }[]
  ) => {
    if (busy || type !== 'workspace') return;
    const startedGeneration = generation.current;
    setBusy(true);
    setError(null);
    setConnectionTest({ name, message: intl.formatMessage(connectionTestMessages.testing) });
    try {
      const result = await testExtensionConnection({ type: 'workspace', id, name }, fields);
      if (startedGeneration === generation.current) {
        setConnectionTest({ name, message: connectionTestMessage(intl, result) });
      }
    } catch {
      if (startedGeneration === generation.current) {
        setConnectionTest({
          name,
          message: intl.formatMessage(connectionTestMessages.unavailable),
        });
      }
    } finally {
      if (startedGeneration === generation.current) setBusy(false);
    }
  };

  const apply = async (action: () => Promise<AuthenticationResponse>, savedExtension?: string) => {
    if (busy) return;
    const startedGeneration = generation.current;
    setBusy(true);
    setConnectionTest(null);
    setError(null);
    try {
      const result = await action();
      if (startedGeneration !== generation.current) return;
      setAuthentication(result);
      setProfileId(result.credentialProfileId ?? '');
      if (savedExtension) clearDraft(savedExtension);
      onChanged?.(result);
      if (type === 'workspace') {
        await refreshWorkspaces();
        window.electron.broadcastWorkspaceChange();
      }
    } catch (cause) {
      if (startedGeneration !== generation.current) return;
      setError(workspaceErrorMessage(cause, 'Unable to update authentication'));
      try {
        const saved = await acpReadAuthentication(target);
        if (startedGeneration !== generation.current) return;
        setAuthentication(saved);
        if (savedExtension) {
          const key = saved.extensions.find((item) => item.name === savedExtension)?.key;
          const revision = key && saved.settings.extensions?.[key]?.credentialNamespace;
          if (
            key &&
            revision &&
            revision !== authentication?.settings.extensions?.[key]?.credentialNamespace
          ) {
            clearDraft(savedExtension);
          }
        }
        onChanged?.(saved);
        if (type === 'workspace') {
          await refreshWorkspaces();
          window.electron.broadcastWorkspaceChange();
        }
      } catch {
        /* Keep the mutation error visible when the connection is unavailable. */
      }
    } finally {
      if (startedGeneration === generation.current) setBusy(false);
    }
  };

  const profiles = credentialProfiles.filter(
    (profile) =>
      profile.status === 'configured' &&
      (!authentication?.providerId || profile.providerOrServiceId === authentication.providerId)
  );

  return (
    <>
      <Dialog
        open={open}
        onOpenChange={(next) => {
          if (!busy) onOpenChange(next);
        }}
      >
        <DialogContent className="max-w-xl" aria-busy={busy}>
          <DialogHeader>
            <DialogTitle>
              {type === 'workspace' ? 'Workspace authentication' : 'Chat authentication'}
            </DialogTitle>
            <DialogDescription>
              {type === 'workspace'
                ? 'Changes apply to new chats in this workspace. Existing chats keep their authentication.'
                : 'Changes apply only to this chat.'}{' '}
              Disconnecting keeps saved accounts available for reconnection.
            </DialogDescription>
          </DialogHeader>
          <div className="max-h-[65vh] space-y-5 overflow-y-auto">
            {error && (
              <p role="alert" className="text-sm text-red-600">
                {error}
              </p>
            )}
            {!authentication && error && (
              <Button size="sm" onClick={() => setRetryAuthentication((n) => n + 1)}>
                Retry
              </Button>
            )}
            {!authentication && !error && <p role="status">Loading authentication…</p>}
            {authentication && (
              <>
                <section className="space-y-2" aria-label="Provider authentication">
                  <h3 className="text-sm font-semibold">Provider account</h3>
                  <p className="text-xs text-text-secondary">
                    {authentication.settings.providerDisconnected
                      ? 'Disconnected'
                      : (authentication.credentialProfileName ?? 'App default credentials')}
                    {authentication.providerId && ` · ${authentication.providerId}`}
                  </p>
                  {Object.entries(authentication.providerFields ?? {}).map(([key, source]) => (
                    <p key={key} className="break-all text-xs text-text-secondary">
                      {key} · {source}
                    </p>
                  ))}
                  <p className="text-xs text-text-secondary">
                    These are local settings. Remote access hasn’t been verified.
                    {type === 'session' &&
                      !authentication.settings.providerDisconnected &&
                      ' To change providers, choose the model and account together in Switch models.'}
                  </p>
                  <label className="block space-y-1 text-sm">
                    <span>Credential profile</span>
                    <select
                      className="w-full rounded-md border border-border-primary bg-background-primary px-3 py-2"
                      value={profileId}
                      onChange={(event) => setProfileId(event.target.value)}
                      disabled={busy}
                    >
                      <option value="">Choose a profile</option>
                      {profiles.map((profile) => (
                        <option key={profile.id} value={profile.id}>
                          {profile.name}
                        </option>
                      ))}
                    </select>
                  </label>
                  <div className="flex flex-wrap gap-2">
                    <Button
                      size="sm"
                      disabled={busy || !profiles.some((profile) => profile.id === profileId)}
                      onClick={() =>
                        void apply(() => acpSetProviderAuthentication(target, profileId))
                      }
                    >
                      Connect profile
                    </Button>
                    <Button
                      variant="outline"
                      size="sm"
                      disabled={busy || authentication.settings.providerDisconnected}
                      onClick={() => void apply(() => acpSetProviderAuthentication(target, null))}
                    >
                      Disconnect provider
                    </Button>
                    {(authentication.credentialProfileId ||
                      authentication.settings.providerDisconnected) && (
                      <Button
                        size="sm"
                        variant="outline"
                        disabled={busy}
                        onClick={() =>
                          void apply(() => acpSetProviderAuthentication(target, null, true))
                        }
                      >
                        Use app default
                      </Button>
                    )}
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={busy}
                      onClick={() => setManagerOpen(true)}
                    >
                      Manage profiles
                    </Button>
                  </div>
                </section>
                {type === 'session' && (
                  <section aria-label="Website access" className="space-y-2">
                    <h3 className="text-sm font-semibold">Website logins</h3>
                    <p className="text-xs text-text-secondary">
                      Share the login name and site with this chat. Each password use requires your
                      approval and a tool that declares the matching URL. If the tool only fills the
                      current page, sign in manually.
                    </p>
                    {loginError ? (
                      <div className="flex items-center gap-2">
                        <p role="alert">Unable to read website logins.</p>
                        <Button size="sm" onClick={() => setRetryLogins((n) => n + 1)}>
                          Retry logins
                        </Button>
                      </div>
                    ) : !logins ? (
                      <p role="status">Loading website logins…</p>
                    ) : logins.length === 0 ? (
                      <p className="text-xs">Add a login in Settings → Connections.</p>
                    ) : (
                      logins.map((login) => {
                        const shared =
                          authentication.settings.websiteLoginIds?.includes(login.id) ?? false;
                        let origin: string;
                        try {
                          origin = new URL(login.url).origin;
                        } catch {
                          origin = 'Invalid URL';
                        }
                        return (
                          <label key={login.id} className="flex gap-2 text-sm items-center">
                            <input
                              type="checkbox"
                              checked={shared}
                              disabled={busy || (!login.hasPassword && !shared)}
                              onChange={() =>
                                void apply(() => acpShareWebsiteLogin(id, login.id, !shared))
                              }
                            />
                            <span className="break-all">
                              {login.name} · {origin}
                              {!login.hasPassword && ' · Missing password'}
                            </span>
                          </label>
                        );
                      })
                    )}
                  </section>
                )}
                <section className="space-y-3" aria-label="Extension authentication">
                  <h3 className="text-sm font-semibold">MCP extensions</h3>
                  {authentication.externallyManagedTools && (
                    <p className="text-xs text-text-secondary">
                      This provider runs its own tools. Manage their accounts in the provider app.
                      Workspace disconnect settings apply to new chats.
                    </p>
                  )}
                  {authentication.extensions.length === 0 && (
                    <p className="text-xs text-text-secondary">No MCP extensions configured.</p>
                  )}
                  {authentication.extensions.map((extension) => {
                    const binding = authentication.settings.extensions?.[extension.key];
                    const fields = Object.entries(values[extension.name] ?? {})
                      .filter(([, value]) => value.length > 0)
                      .map(([key, value]) => ({ key, value }));
                    const managed = authentication.externallyManagedTools;
                    const update = (
                      connected: boolean,
                      signIn = false,
                      supplyFields = false,
                      useAppDefault = false
                    ) =>
                      void apply(
                        () =>
                          acpSetExtensionAuthentication({
                            target,
                            name: extension.name,
                            connected,
                            signIn,
                            secretFields: supplyFields ? fields : [],
                            ...(useAppDefault ? { useAppDefault: true } : {}),
                          }),
                        supplyFields ? extension.name : undefined
                      );
                    return (
                      <div
                        key={extension.name}
                        className="space-y-2 rounded-lg border border-border-primary p-3"
                      >
                        <div className="flex items-center justify-between gap-2 text-sm">
                          <span className="font-medium">{extension.name}</span>
                          <span className="text-xs text-text-secondary">
                            {binding?.disconnected
                              ? 'Disconnected'
                              : binding?.credentialNamespace
                                ? 'Scoped account'
                                : 'App default credentials'}
                          </span>
                        </div>
                        {!binding?.disconnected && extension.running != null && (
                          <p className="text-xs text-text-secondary">
                            {extension.running
                              ? 'Running · Access not verified'
                              : 'Not running · Reconnect to start'}
                          </p>
                        )}
                        {!managed &&
                          extension.secretFields.map((field) => (
                            <label key={field} className="block space-y-1 text-xs">
                              <span>{extension.fieldLabels?.[field] ?? field}</span>
                              {extension.fieldSources?.[field] && (
                                <span className="ml-2 text-text-secondary">
                                  {extension.fieldSources[field]}
                                </span>
                              )}
                              <Input
                                type="password"
                                autoComplete="off"
                                disabled={busy}
                                value={values[extension.name]?.[field] ?? ''}
                                placeholder={
                                  binding?.secretFields?.includes(field)
                                    ? 'Saved — enter a replacement'
                                    : 'Enter credential'
                                }
                                onChange={(event) => {
                                  setConnectionTest(null);
                                  const value = event.target.value;
                                  setValues((current) => ({
                                    ...current,
                                    [extension.name]: {
                                      ...current[extension.name],
                                      [field]: value,
                                    },
                                  }));
                                }}
                              />
                            </label>
                          ))}
                        {fields.length > 0 && (
                          <p className="text-xs text-text-secondary">
                            Save or clear the edited fields before reconnecting or disconnecting.
                          </p>
                        )}
                        {!managed && type === 'workspace' && (
                          <div className="space-y-1 text-xs text-text-secondary">
                            {intl.formatMessage(connectionTestMessages.workspaceNotice)}
                            {connectionTest?.name === extension.name && (
                              <p role="status">{connectionTest.message}</p>
                            )}
                          </div>
                        )}
                        <div className="flex flex-wrap gap-2">
                          {!managed && type === 'workspace' && (
                            <Button
                              size="sm"
                              variant="outline"
                              disabled={busy}
                              onClick={() => void testWorkspaceConnection(extension.name, fields)}
                            >
                              {intl.formatMessage(connectionTestMessages.test)}
                            </Button>
                          )}
                          {!managed && fields.length > 0 && (
                            <Button
                              size="sm"
                              disabled={busy}
                              onClick={() => update(true, false, true)}
                            >
                              Save credentials
                            </Button>
                          )}
                          {!managed && extension.supportsOauth && (
                            <Button
                              size="sm"
                              variant="outline"
                              disabled={busy}
                              onClick={() => update(true, true, true)}
                            >
                              Sign in to {extension.name}
                            </Button>
                          )}
                          <Button
                            size="sm"
                            variant="outline"
                            disabled={busy || fields.length > 0 || (managed && type === 'session')}
                            onClick={() => update(true)}
                          >
                            Reconnect {extension.name}
                          </Button>
                          <Button
                            size="sm"
                            variant="ghost"
                            disabled={
                              busy ||
                              fields.length > 0 ||
                              binding?.disconnected ||
                              (managed && type === 'session')
                            }
                            onClick={() => update(false)}
                          >
                            Disconnect {extension.name}
                          </Button>
                          {binding?.credentialNamespace && !managed && (
                            <Button
                              size="sm"
                              variant="outline"
                              disabled={busy || fields.length > 0}
                              onClick={() => update(true, false, false, true)}
                            >
                              Use extension defaults
                            </Button>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </section>
              </>
            )}
          </div>
          <DialogFooter>
            <Button variant="outline" disabled={busy} onClick={() => onOpenChange(false)}>
              Close
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
      <CredentialProfileManagerDialog open={managerOpen} onOpenChange={setManagerOpen} />
    </>
  );
}
