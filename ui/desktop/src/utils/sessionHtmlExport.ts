import { getTextAndImageContent, type Message, type MessageContent } from '../types/message';
import type { Session } from '../types/session';

const viewerScript = `
  document.querySelector('nav').hidden = false;
  const search = document.getElementById('search');
  const sender = document.getElementById('sender');
  const count = document.getElementById('count');
  const messages = Array.from(document.querySelectorAll('details'));
  function filter() {
    const term = search.value.trim().toLowerCase();
    let matches = 0;
    for (const message of messages) {
      message.hidden = (sender.value && message.dataset.sender !== sender.value) ||
        (term && !message.textContent.toLowerCase().includes(term));
      if (!message.hidden) matches++;
    }
    count.textContent = matches + ' of ' + messages.length;
  }
  search.addEventListener('input', filter);
  sender.addEventListener('change', filter);
  for (const id of ['expand', 'collapse']) {
    document.getElementById(id).addEventListener('click', () => {
      for (const message of messages) {
        if (!message.hidden) message.open = id === 'expand';
      }
    });
  }
  filter();
`;

const viewerStyles = `
  :root {
    color-scheme: light dark;
    font: 16px/1.6 system-ui, sans-serif;
    --paper: #fafaf8; --ink: #202427; --line: #d6d9d8; --accent: #006952;
  }
  @media (prefers-color-scheme: dark) {
    :root { --paper: #151917; --ink: #ecf1ee; --line: #3e4844; --accent: #82dac2; }
  }
  body { background: var(--paper); color: var(--ink); margin: auto; max-width: 52rem; padding: 1.5rem; overflow-wrap: anywhere; }
  h1 { font-size: 1.75rem; line-height: 1.2; margin: .5rem 0; }
  header, time, small { font-size: .85rem; }
  nav:not([hidden]) { position: sticky; top: 0; z-index: 1; background: var(--paper); padding: 1rem 0; display: flex; flex-wrap: wrap; align-items: center; gap: .5rem; }
  button, input, select { font: inherit; color: inherit; background-color: var(--paper); border: 1px solid var(--line); border-radius: .4rem; padding: .4rem .7rem; }
  input { flex: 1; min-width: 8rem; }
  button, select, summary { cursor: pointer; }
  summary { font-weight: 650; }
  time, small { font-weight: 400; margin-inline-start: .6rem; }
  details { padding: 1rem 0; border-top: 1px solid var(--line); }
  details[data-sender="user"] summary { color: var(--accent); }
  p { margin: .5rem 0; white-space: pre-wrap; }
  @media print { nav:not([hidden]) { display: none; } }
`;

// Session values are only inserted in text nodes, never as markup, URLs or script data.
function escapeText(text: string): string {
  return text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

function visibleBlock(block: MessageContent): boolean {
  if (!('annotations' in block) || !block.annotations) return true;
  const audience = block.annotations.audience;
  return audience === undefined || (Array.isArray(audience) && audience.includes('user'));
}

function renderTime(seconds: number): string {
  const date = new Date(seconds * 1000);
  if (!Number.isFinite(date.getTime())) return '';
  const timestamp = date.toISOString();
  return `<time datetime="${timestamp}">${timestamp.slice(0, 16).replace('T', ' ')} UTC</time>`;
}

function renderMessage(message: Message): string {
  if (message.metadata?.userVisible !== true) return '';
  if (message.role !== 'user' && message.role !== 'assistant') return '';

  const blocks = message.content.filter(visibleBlock);
  const { textContent } = getTextAndImageContent({
    ...message,
    content: blocks.filter((block) => block.type === 'text'),
  });

  // Tools can return credentials, raw file contents and active MCP App markup.
  // Keep the chronology without embedding arguments, results or attachment data.
  const notes: string[] = [];
  let hasTool = false;
  for (const block of blocks) {
    if (block.type === 'image') notes.push('Image attachment');
    if (block.type === 'actionRequired' || block.type === 'toolConfirmationRequest') {
      notes.push('User input requested');
    }
    if (
      block.type === 'systemNotification' &&
      (block.notificationType === 'inlineMessage' || block.notificationType === 'creditsExhausted')
    ) {
      notes.push(block.msg);
    }
    if (
      block.type === 'toolRequest' ||
      block.type === 'frontendToolRequest' ||
      block.type === 'toolResponse'
    ) {
      hasTool = true;
      notes.push(block.type === 'toolResponse' ? 'Tool result' : 'Tool call');
    }
  }
  if (!textContent.trim() && !notes.length) return '';
  const sender = hasTool && !textContent.trim() ? 'tool' : message.role;
  const label = { assistant: 'Assistant', user: 'User', tool: 'Tool' }[sender];
  const imported = message.metadata.importedUntrusted ? '<small>Imported history</small>' : '';
  const incomplete = message.metadata.incomplete ? '<small>Incomplete</small>' : '';
  return `<details open data-sender="${sender}">
    <summary>${label}${renderTime(message.created)}${imported}${incomplete}</summary>
    ${textContent ? `<p dir="auto">${escapeText(textContent)}</p>` : ''}
    ${notes.length ? `<small>${escapeText(notes.join(' · '))}</small>` : ''}
  </details>`;
}

/** Project the full, server-redacted snapshot into a standalone, offline transcript. */
export function sessionHtmlExport(json: string, sessionId: string) {
  const snapshot: Session = JSON.parse(json);
  if (
    snapshot.id !== sessionId ||
    typeof snapshot.name !== 'string' ||
    !Array.isArray(snapshot.conversation) ||
    snapshot.message_count !== snapshot.conversation.length
  ) {
    throw new Error('The session export does not contain a complete conversation');
  }

  const name = snapshot.name.trim() || 'Gosling session';
  const title = escapeText(name);
  const entries = snapshot.conversation.map(renderMessage).join('');
  const nonce = crypto.randomUUID().replace(/-/g, '');
  const html = `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'nonce-${nonce}'; style-src 'nonce-${nonce}'; base-uri 'none'; form-action 'none'">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>${title}</title>
  <style nonce="${nonce}">${viewerStyles}</style>
</head>
<body>
  <header>Gosling · Session transcript
    <h1 dir="auto">${title}</h1>
    Includes visible conversation text. Attachments and tool activity are listed without their contents.
  </header>
  <nav aria-label="Transcript controls" hidden>
    <input id="search" type="search" placeholder="Search messages" aria-label="Search messages">
    <select id="sender" aria-label="Filter by sender">
      <option value="">All senders</option><option value="user">User</option>
      <option value="assistant">Assistant</option><option value="tool">Tool</option>
    </select>
    <button id="expand">Expand all</button>
    <button id="collapse">Collapse all</button>
    <output id="count" aria-live="polite"></output>
  </nav>
  <main>${entries || '<p>No visible messages.</p>'}</main>
  <script nonce="${nonce}">${viewerScript}</script>
</body>
</html>`;
  return { name, html };
}
