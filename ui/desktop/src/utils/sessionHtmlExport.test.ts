import { runInNewContext } from 'node:vm';
import { expect, it } from 'vitest';
import { sessionHtmlExport } from './sessionHtmlExport';

function message(text: string, role = 'user') {
  return {
    role,
    created: 1_712_000_000,
    metadata: { userVisible: true, agentVisible: false },
    content: [{ type: 'text', text }],
  };
}

function renderSnapshot(name: string, conversation: object[]) {
  const json = JSON.stringify({
    id: 'session-1',
    name,
    message_count: conversation.length,
    conversation,
    extension_data: { secret: 'HIDDEN extension state' },
    working_dir: '/HIDDEN/private',
    credential_profile_name: 'HIDDEN credential',
  });
  const { html } = sessionHtmlExport(json, 'session-1');
  return { html, doc: new DOMParser().parseFromString(html, 'text/html') };
}

it('keeps session data inert and omits hidden context, tool payloads and attachment bytes', () => {
  const title = '</title><script>alert(1)</script> & Example';
  const hostile =
    '</p></details><img src="https://untrusted.invalid" onerror="alert(2)"><script>alert(3)</script>';
  const { html, doc } = renderSnapshot(title, [
    { ...message('HIDDEN private turn'), metadata: { userVisible: false } },
    {
      ...message(''),
      content: [
        {
          type: 'text',
          text: 'HIDDEN assistant context',
          annotations: { audience: ['assistant'] },
        },
        { type: 'text', text: 'HIDDEN bad audience', annotations: { audience: 'user' } },
        { type: 'text', text: hostile, annotations: { audience: ['user'] } },
        { type: 'image', data: 'HIDDEN attachment', mimeType: 'image/svg+xml' },
      ],
    },
    {
      ...message('', 'assistant'),
      content: [
        { type: 'thinking', thinking: 'HIDDEN thinking' },
        { type: 'toolRequest', toolCall: { value: { arguments: 'HIDDEN arguments' } } },
        { type: 'text', text: 'Visible answer<|tool_call_begin|>HIDDEN marker<|tool_call_end|>' },
      ],
    },
    { ...message(''), content: [{ type: 'toolResponse', toolResult: { value: 'HIDDEN result' } }] },
  ]);
  expect(html).not.toContain('HIDDEN');
  expect(doc.title).toBe(title);
  expect(doc.querySelector('main p')?.textContent).toBe(hostile);
  expect(doc.querySelector('main')?.textContent).toContain('Visible answer');
  expect(doc.querySelector('main')?.textContent).toContain('Image attachment');
  expect(doc.querySelector('main')?.textContent).toContain('Tool call');
  expect(doc.querySelector('[data-sender="tool"]')?.textContent).toContain('Tool result');
  expect(doc.querySelector('img,iframe,link,a,[src],[onerror]')).toBeNull();
  expect(doc.scripts).toHaveLength(1);
  const policy = doc.querySelector('meta[http-equiv]')?.getAttribute('content') || '';
  expect(policy).toContain("default-src 'none'");
  expect(policy).toContain("script-src 'nonce-" + doc.scripts[0].nonce + "'");
  expect(policy).not.toContain('unsafe-inline');
  expect(doc.scripts[0].textContent).not.toContain('alert');
});

it('keeps visible notifications from imported history without exporting private state', () => {
  const { html, doc } = renderSnapshot('Import', [
    {
      ...message('', 'assistant'),
      created: Number.MAX_SAFE_INTEGER,
      metadata: { userVisible: true, importedUntrusted: true },
      content: [
        {
          type: 'systemNotification',
          notificationType: 'inlineMessage',
          msg: 'Notice <img src=x>',
        },
        {
          type: 'systemNotification',
          notificationType: 'creditsExhausted',
          msg: 'No credits',
          data: { url: 'HIDDEN' },
        },
        { type: 'systemNotification', notificationType: 'thinkingMessage', msg: 'HIDDEN' },
        { type: 'actionRequired', data: { user_data: 'HIDDEN' } },
      ],
    },
  ]);
  expect(html).not.toContain('HIDDEN');
  expect(doc.querySelector('img, time')).toBeNull();
  const text = doc.querySelector('details')?.textContent;
  expect(text).toContain('Imported history');
  expect(text).toContain('User input requested');
  expect(text).toContain('Notice <img src=x>');
  expect(text).toContain('No credits');
});

it('keeps full chronology searchable and collapsible without any external runtime', () => {
  const { doc } = renderSnapshot('Research', [
    message('Earliest MATCH'),
    ...Array.from({ length: 400 }, (_, i) => message('Turn ' + i)),
    message('Latest match', 'assistant'),
  ]);
  runInNewContext(doc.scripts[0].textContent!, { document: doc });
  const search = doc.querySelector('input')!;
  const sender = doc.querySelector('select')!;
  const count = () => doc.querySelector('output')?.textContent;
  expect(count()).toBe('402 of 402');
  expect(doc.querySelector('main details:first-child')?.textContent).toContain('Earliest MATCH');
  expect(doc.querySelector('main details:last-child')?.textContent).toContain('Latest match');
  search.value = 'match';
  search.dispatchEvent(new Event('input'));
  expect(count()).toBe('2 of 402');
  sender.value = 'assistant';
  sender.dispatchEvent(new Event('change'));
  expect(count()).toBe('1 of 402');
  const result = doc.querySelector('details:not([hidden])')!;
  expect(result.textContent).toContain('Latest match');
  doc.getElementById('collapse')!.click();
  expect(result.hasAttribute('open')).toBe(false);
  doc.getElementById('expand')!.click();
  expect(result.hasAttribute('open')).toBe(true);
});
