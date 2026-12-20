import type { testExtensionConnection } from '../../../acp/extensions';
import { defineMessages, type useIntl } from '../../../i18n';

export const connectionTestMessages = defineMessages({
  test: {
    id: 'extensionConnection.test',
    defaultMessage: 'Test connection',
  },
  testing: {
    id: 'extensionConnection.testing',
    defaultMessage: 'Testing connection…',
  },
  commandNotice: {
    id: 'extensionConnection.commandNotice',
    defaultMessage: 'Testing runs the command above with the entered credentials.',
  },
  httpNotice: {
    id: 'extensionConnection.httpNotice',
    defaultMessage: 'Testing contacts this endpoint with the entered credentials.',
  },
  workspaceNotice: {
    id: 'extensionConnection.workspaceNotice',
    defaultMessage:
      'Testing starts this MCP server, including any configured local command, with the workspace credentials and edits above.',
  },
  unavailable: {
    id: 'extensionConnection.unavailable',
    defaultMessage: 'Could not test this connection. Check the destination and credentials.',
  },
  connected: {
    id: 'extensionConnection.connected',
    defaultMessage: 'Connected. No settings were saved.',
  },
  connectedVersion: {
    id: 'extensionConnection.connectedVersion',
    defaultMessage: 'Connected using MCP {version}. No settings were saved.',
  },
  signIn: {
    id: 'extensionConnection.signIn',
    defaultMessage:
      'Sign-in required. This test does not use existing OAuth grants or open a browser.',
  },
  timeout: {
    id: 'extensionConnection.timeout',
    defaultMessage: 'Connection timed out. Check the server and startup timeout.',
  },
  failed: {
    id: 'extensionConnection.failed',
    defaultMessage: 'Could not initialize MCP. Check the command or endpoint and credentials.',
  },
});

export function connectionTestMessage(
  intl: ReturnType<typeof useIntl>,
  result: Awaited<ReturnType<typeof testExtensionConnection>>
) {
  switch (result.status) {
    case 'connected':
      return result.protocolVersion
        ? intl.formatMessage(connectionTestMessages.connectedVersion, {
            version: result.protocolVersion,
          })
        : intl.formatMessage(connectionTestMessages.connected);
    case 'signInRequired':
      return intl.formatMessage(connectionTestMessages.signIn);
    case 'timedOut':
      return intl.formatMessage(connectionTestMessages.timeout);
    default:
      return intl.formatMessage(connectionTestMessages.failed);
  }
}
