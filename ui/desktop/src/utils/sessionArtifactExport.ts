import { acpExportSession, type SessionListItem } from '../acp/sessions';
import { sessionHtmlExport } from './sessionHtmlExport';
import type { RoutedArtifactSaveInput, RoutedArtifactSaveResult } from '../types/artifactRouter';

export async function saveSessionArtifactExport(
  session: Pick<SessionListItem, 'id' | 'name' | 'workspaceId'>,
  saveArtifact: (input: RoutedArtifactSaveInput) => Promise<RoutedArtifactSaveResult>,
  format: 'json' | 'html' = 'json'
): Promise<RoutedArtifactSaveResult> {
  const json = await acpExportSession(session.id);
  if (format === 'html') {
    const { name, html } = sessionHtmlExport(json, session.id);
    return saveArtifact({
      workspaceId: session.workspaceId,
      productType: 'export',
      suggestedName: name + '.html',
      title: 'Export session as HTML',
      filters: [{ name: 'HTML transcript', extensions: ['html'] }],
      source: { type: 'content', content: html, encoding: 'utf8' },
    });
  }
  return saveArtifact({
    workspaceId: session.workspaceId,
    productType: 'export',
    suggestedName: `${session.name}.json`,
    title: 'Export session',
    filters: [{ name: 'Gosling session', extensions: ['json'] }],
    source: { type: 'content', content: json, encoding: 'utf8' },
  });
}
