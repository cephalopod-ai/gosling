import { useCallback, useEffect, useState } from 'react';
import { KeyRound, Loader2, LogIn, Plus, RefreshCw, Trash2 } from 'lucide-react';
import { toast } from 'react-toastify';
import {
  acpAddCustomProviderSecret,
  acpAuthenticateProvider,
  acpDeleteProviderSecret,
  acpListProviderSecrets,
  type ProviderSecretDto,
} from '../../../acp/providers';
import { errorMessage } from '../../../utils/conversionUtils';
import { useModelAndProvider } from '../../ModelAndProviderContext';
import { Button } from '../../ui/button';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../../ui/card';
import { ConfirmationModal } from '../../ui/ConfirmationModal';
import { Input } from '../../ui/input';
import { defineMessages, useIntl } from '../../../i18n';

const CUSTOM_CREDENTIAL_NAME_PATTERN = /^[A-Za-z0-9_-]+$/;

const i18n = defineMessages({
  title: {
    id: 'authSettings.title',
    defaultMessage: 'Provider Credentials',
  },
  description: {
    id: 'authSettings.description',
    defaultMessage:
      'App defaults and named values. The environment can override a saved key. A chat profile can select a different account.',
  },
  loading: {
    id: 'authSettings.loading',
    defaultMessage: 'Loading credentials...',
  },
  empty: {
    id: 'authSettings.empty',
    defaultMessage: 'No locally stored provider credentials were found.',
  },
  failedToLoad: {
    id: 'authSettings.failedToLoad',
    defaultMessage: 'Failed to load provider credentials',
  },
  deleteTitle: {
    id: 'authSettings.deleteTitle',
    defaultMessage: 'Delete credential',
  },
  deleteMessage: {
    id: 'authSettings.deleteMessage',
    defaultMessage: 'Delete the {name} credential for {provider}?',
  },
  activeProviderWarning: {
    id: 'authSettings.activeProviderWarning',
    defaultMessage:
      'This is the active provider. New requests may fail until you configure another credential.',
  },
  delete: {
    id: 'authSettings.delete',
    defaultMessage: 'Delete',
  },
  cancel: {
    id: 'authSettings.cancel',
    defaultMessage: 'Cancel',
  },
  deleted: {
    id: 'authSettings.deleted',
    defaultMessage: 'Credential deleted',
  },
  failedToDelete: {
    id: 'authSettings.failedToDelete',
    defaultMessage: 'Failed to delete credential: {error}',
  },
  storageSecretStore: {
    id: 'authSettings.storageSecretStore',
    defaultMessage: 'Secret store',
  },
  storageProviderCache: {
    id: 'authSettings.storageProviderCache',
    defaultMessage: 'Provider cache',
  },
  expiresAt: {
    id: 'authSettings.expiresAt',
    defaultMessage: 'Expires {date}',
  },
  deleteCredential: {
    id: 'authSettings.deleteCredential',
    defaultMessage: 'Delete credential',
  },
  signIn: {
    id: 'authSettings.signIn',
    defaultMessage: 'Sign in',
  },
  reauthorize: {
    id: 'authSettings.reauthorize',
    defaultMessage: 'Reauthorize',
  },
  signedIn: {
    id: 'authSettings.signedIn',
    defaultMessage: 'Credential configured',
  },
  failedToConfigure: {
    id: 'authSettings.failedToConfigure',
    defaultMessage: 'Failed to configure credential: {error}',
  },
  addCredential: {
    id: 'authSettings.addCredential',
    defaultMessage: 'Add credential',
  },
  addCredentialDescription: {
    id: 'authSettings.addCredentialDescription',
    defaultMessage:
      'Save a named value for tools that request this key. This does not export it to your shell or insert it into prompts. For a private tool credential, use Connect tools.',
  },
  nameLabel: {
    id: 'authSettings.nameLabel',
    defaultMessage: 'Name',
  },
  namePlaceholder: {
    id: 'authSettings.namePlaceholder',
    defaultMessage: 'MY_API_KEY',
  },
  valueLabel: {
    id: 'authSettings.valueLabel',
    defaultMessage: 'Value',
  },
  valuePlaceholder: {
    id: 'authSettings.valuePlaceholder',
    defaultMessage: 'Secret value',
  },
  nameInvalid: {
    id: 'authSettings.nameInvalid',
    defaultMessage: 'Name must contain only letters, numbers, "_", or "-".',
  },
  save: {
    id: 'authSettings.save',
    defaultMessage: 'Save',
  },
  added: {
    id: 'authSettings.added',
    defaultMessage: 'Credential added',
  },
  failedToAdd: {
    id: 'authSettings.failedToAdd',
    defaultMessage: 'Failed to add credential: {error}',
  },
});

function storageLabel(secret: ProviderSecretDto, intl: ReturnType<typeof useIntl>) {
  if (secret.storage === 'provider_cache') {
    return intl.formatMessage(i18n.storageProviderCache);
  }
  if (secret.environmentOverride)
    return secret.hasSecret
      ? 'Environment overrides ' + (secret.storageDetail || 'saved value')
      : 'Environment only';
  return secret.storageDetail || intl.formatMessage(i18n.storageSecretStore);
}

function expiryLabel(secret: ProviderSecretDto, intl: ReturnType<typeof useIntl>) {
  if (!secret.expiresAt) {
    return null;
  }
  return intl.formatMessage(i18n.expiresAt, {
    date: intl.formatDate(new Date(secret.expiresAt), {
      dateStyle: 'medium',
      timeStyle: 'short',
    }),
  });
}

function expiryClass(secret: ProviderSecretDto) {
  if (secret.status === 'expired') {
    return 'border-red-500/30 bg-red-500/10 text-red-700 dark:text-red-300';
  }
  return 'border-green-500/30 bg-green-500/10 text-green-700 dark:text-green-300';
}

export default function AuthSettingsSection() {
  const intl = useIntl();
  const { currentProvider } = useModelAndProvider();
  const [secrets, setSecrets] = useState<ProviderSecretDto[]>([]);
  const [readFailed, setReadFailed] = useState(false);
  const [loading, setLoading] = useState(true);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [configuringId, setConfiguringId] = useState<string | null>(null);
  const [secretToDelete, setSecretToDelete] = useState<ProviderSecretDto | null>(null);
  const [isAddingCredential, setIsAddingCredential] = useState(false);
  const [newCredentialName, setNewCredentialName] = useState('');
  const [newCredentialValue, setNewCredentialValue] = useState('');
  const [addCredentialError, setAddCredentialError] = useState<string | null>(null);
  const [isSubmittingCredential, setIsSubmittingCredential] = useState(false);

  const loadSecrets = useCallback(async () => {
    setReadFailed(false);
    setLoading(true);
    try {
      const secrets = await acpListProviderSecrets();
      setSecrets(secrets);
    } catch {
      toast.error(intl.formatMessage(i18n.failedToLoad));
      setReadFailed(true);
    } finally {
      setLoading(false);
    }
  }, [intl]);

  useEffect(() => {
    loadSecrets();
  }, [loadSecrets]);

  const confirmDelete = async () => {
    if (!secretToDelete) {
      return;
    }

    setDeletingId(secretToDelete.id);
    try {
      await acpDeleteProviderSecret(secretToDelete.id);
      toast.success(intl.formatMessage(i18n.deleted));
      setSecretToDelete(null);
      await loadSecrets();
    } catch (error) {
      toast.error(
        intl.formatMessage(i18n.failedToDelete, {
          error: errorMessage(error, 'Unknown error'),
        })
      );
    } finally {
      setDeletingId(null);
    }
  };

  const configureSecret = async (secret: ProviderSecretDto) => {
    if (!secret.configureProvider) {
      return;
    }

    setConfiguringId(secret.id);
    try {
      await acpAuthenticateProvider(secret.configureProvider);
      toast.success(intl.formatMessage(i18n.signedIn));
      await loadSecrets();
    } catch (error) {
      toast.error(
        intl.formatMessage(i18n.failedToConfigure, {
          error: errorMessage(error, 'Unknown error'),
        })
      );
    } finally {
      setConfiguringId(null);
    }
  };

  const isActiveProvider = secretToDelete?.provider === currentProvider;

  const resetAddCredentialForm = () => {
    setIsAddingCredential(false);
    setNewCredentialName('');
    setNewCredentialValue('');
    setAddCredentialError(null);
  };

  const submitNewCredential = async (e: React.FormEvent) => {
    e.preventDefault();

    const name = newCredentialName.trim();
    if (!CUSTOM_CREDENTIAL_NAME_PATTERN.test(name)) {
      setAddCredentialError(intl.formatMessage(i18n.nameInvalid));
      return;
    }

    if (secrets.some((secret) => secret.name === name)) {
      const response = await window.electron.showMessageBox({
        type: 'warning',
        title: 'Replace named credential',
        buttons: ['Cancel', 'Replace'],
        defaultId: 0,
        message:
          'This can affect every tool using this shared name. Environment overrides will remain in effect.',
      });
      if (response.response !== 1) return;
    }
    setAddCredentialError(null);
    setIsSubmittingCredential(true);
    try {
      await acpAddCustomProviderSecret(name, newCredentialValue);
      toast.success(intl.formatMessage(i18n.added));
      resetAddCredentialForm();
      await loadSecrets();
    } catch (error) {
      toast.error(
        intl.formatMessage(i18n.failedToAdd, {
          error: errorMessage(error, 'Unknown error'),
        })
      );
    } finally {
      setIsSubmittingCredential(false);
    }
  };

  return (
    <section id="auth" className="space-y-4 pr-4 mt-1">
      <Card className="pb-2">
        <CardHeader className="pb-0">
          <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
            <div className="space-y-1.5">
              <CardTitle className="flex items-center gap-2">
                <KeyRound className="h-4 w-4" />
                {intl.formatMessage(i18n.title)}
              </CardTitle>
              <CardDescription>{intl.formatMessage(i18n.description)}</CardDescription>
            </div>
            <Button
              size="sm"
              className="gap-2 self-start"
              onClick={() => setIsAddingCredential(true)}
              disabled={isAddingCredential || loading || readFailed}
            >
              <Plus className="h-4 w-4" />
              {intl.formatMessage(i18n.addCredential)}
            </Button>
          </div>
        </CardHeader>
        {isAddingCredential && (
          <CardContent className="px-4 pb-2 pt-2">
            <form
              onSubmit={submitNewCredential}
              className="space-y-3 rounded-lg bg-background-secondary p-3"
            >
              <p className="text-xs text-text-secondary">
                {intl.formatMessage(i18n.addCredentialDescription)}
              </p>
              <div className="grid gap-3 sm:grid-cols-2">
                <div className="space-y-1">
                  <label
                    htmlFor="new-credential-name"
                    className="text-xs font-medium text-text-primary"
                  >
                    {intl.formatMessage(i18n.nameLabel)}
                  </label>
                  <Input
                    id="new-credential-name"
                    value={newCredentialName}
                    onChange={(e) => setNewCredentialName(e.target.value)}
                    placeholder={intl.formatMessage(i18n.namePlaceholder)}
                    autoFocus
                  />
                </div>
                <div className="space-y-1">
                  <label
                    htmlFor="new-credential-value"
                    className="text-xs font-medium text-text-primary"
                  >
                    {intl.formatMessage(i18n.valueLabel)}
                  </label>
                  <Input
                    id="new-credential-value"
                    type="password"
                    value={newCredentialValue}
                    onChange={(e) => setNewCredentialValue(e.target.value)}
                    placeholder={intl.formatMessage(i18n.valuePlaceholder)}
                  />
                </div>
              </div>
              {addCredentialError && (
                <p className="text-xs text-red-600 dark:text-red-400">{addCredentialError}</p>
              )}
              <div className="flex gap-2">
                <Button
                  type="submit"
                  size="sm"
                  disabled={
                    isSubmittingCredential || !newCredentialName.trim() || !newCredentialValue
                  }
                >
                  {isSubmittingCredential ? (
                    <Loader2 className="h-4 w-4 animate-spin" />
                  ) : (
                    intl.formatMessage(i18n.save)
                  )}
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={resetAddCredentialForm}
                  disabled={isSubmittingCredential}
                >
                  {intl.formatMessage(i18n.cancel)}
                </Button>
              </div>
            </form>
          </CardContent>
        )}
        <CardContent className="px-4 py-2">
          {loading ? (
            <div className="flex items-center gap-2 py-6 text-sm text-text-secondary">
              <Loader2 className="h-4 w-4 animate-spin" />
              {intl.formatMessage(i18n.loading)}
            </div>
          ) : readFailed ? (
            <div role="alert" className="flex items-center justify-between gap-3 py-4 text-sm">
              {intl.formatMessage(i18n.failedToLoad)}
              <Button variant="outline" size="sm" onClick={() => void loadSecrets()}>
                Retry
              </Button>
            </div>
          ) : secrets.length === 0 ? (
            <div className="py-6 text-sm text-text-secondary">{intl.formatMessage(i18n.empty)}</div>
          ) : (
            <div className="divide-y divide-border-primary">
              {secrets.map((secret) => (
                <div
                  key={secret.id}
                  className="flex flex-col gap-3 py-3 sm:flex-row sm:items-center sm:justify-between"
                  data-testid="auth-secret-row"
                >
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-2">
                      <h3 className="text-sm font-medium text-text-primary">
                        {secret.providerDisplayName}
                      </h3>
                      {secret.provider === currentProvider && (
                        <span className="text-xs text-text-secondary">Default provider</span>
                      )}
                      <span className="rounded border border-border-primary bg-background-secondary px-2 py-0.5 text-xs text-text-secondary">
                        {storageLabel(secret, intl)}
                      </span>
                      {expiryLabel(secret, intl) && (
                        <span
                          className={`rounded border px-2 py-0.5 text-xs ${expiryClass(secret)}`}
                        >
                          {expiryLabel(secret, intl)}
                        </span>
                      )}
                    </div>
                    <p className="mt-1 break-all font-mono text-xs text-text-secondary">
                      {secret.name}
                    </p>
                    {secret.environmentOverride && (
                      <p className="mt-1 text-xs text-text-secondary">
                        Change the variable in the backend environment and restart that process to
                        use a different value.
                      </p>
                    )}
                  </div>
                  <div className="flex items-center gap-2 self-start sm:self-auto">
                    {secret.canConfigure && secret.configureProvider && (
                      <Button
                        variant="outline"
                        size="sm"
                        className="gap-2"
                        disabled={configuringId === secret.id}
                        onClick={() => configureSecret(secret)}
                      >
                        {configuringId === secret.id ? (
                          <Loader2 className="h-4 w-4 animate-spin" />
                        ) : secret.hasSecret || secret.configured ? (
                          <RefreshCw className="h-4 w-4" />
                        ) : (
                          <LogIn className="h-4 w-4" />
                        )}
                        {secret.hasSecret || secret.configured
                          ? intl.formatMessage(i18n.reauthorize)
                          : intl.formatMessage(i18n.signIn)}
                      </Button>
                    )}
                    {secret.canDelete && (
                      <Button
                        variant="ghost"
                        size="sm"
                        shape="round"
                        className="text-text-secondary hover:text-text-primary"
                        disabled={deletingId === secret.id}
                        onClick={() => setSecretToDelete(secret)}
                        aria-label={intl.formatMessage(i18n.deleteCredential)}
                        title={intl.formatMessage(i18n.deleteCredential)}
                      >
                        {deletingId === secret.id ? (
                          <Loader2 className="h-4 w-4 animate-spin" />
                        ) : (
                          <Trash2 className="h-4 w-4" />
                        )}
                      </Button>
                    )}
                  </div>
                </div>
              ))}
            </div>
          )}
        </CardContent>
      </Card>

      <ConfirmationModal
        isOpen={!!secretToDelete}
        title={intl.formatMessage(i18n.deleteTitle)}
        message={
          secretToDelete
            ? intl.formatMessage(i18n.deleteMessage, {
                name: secretToDelete.name,
                provider: secretToDelete.providerDisplayName,
              })
            : ''
        }
        detail={
          secretToDelete?.environmentOverride
            ? 'Removing the saved copy leaves the environment value in effect.'
            : isActiveProvider
              ? intl.formatMessage(i18n.activeProviderWarning)
              : undefined
        }
        onConfirm={confirmDelete}
        onCancel={() => setSecretToDelete(null)}
        confirmLabel={intl.formatMessage(i18n.delete)}
        cancelLabel={intl.formatMessage(i18n.cancel)}
        confirmVariant="destructive"
        isSubmitting={!!deletingId}
      />
    </section>
  );
}
