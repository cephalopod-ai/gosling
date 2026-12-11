// @vitest-environment node
import { describe, expect, it, vi } from 'vitest';
import { createUserMessage, type Message } from '../../types/message';
import { getAcpClient } from '../acpConnection';
import { acpPromptSession, messageToAcpPromptContent } from '../prompt';

vi.mock('../acpConnection', () => ({ getAcpClient: vi.fn() }));

it('sends the desktop message ID for an exact conversation edit boundary', async () => {
  const prompt = vi.fn().mockResolvedValue({ stopReason: 'end_turn' });
  vi.mocked(getAcpClient).mockResolvedValue({ prompt } as unknown as Awaited<
    ReturnType<typeof getAcpClient>
  >);
  const message = createUserMessage('Ask a question');
  await acpPromptSession('session-1', message);
  expect(prompt).toHaveBeenCalledWith({
    sessionId: 'session-1',
    prompt: [{ type: 'text', text: 'Ask a question' }],
    _meta: { 'gosling/clientMessageId': message.id },
  });
});

describe('messageToAcpPromptContent', () => {
  it('converts text and image content into ACP prompt blocks', () => {
    const message: Message = {
      id: 'message-1',
      role: 'user',
      created: 123,
      content: [
        { type: 'text', text: 'Describe this' },
        { type: 'image', data: 'abc123', mimeType: 'image/png' },
      ],
      metadata: { userVisible: true, agentVisible: true },
    };

    expect(messageToAcpPromptContent(message)).toEqual([
      { type: 'text', text: 'Describe this' },
      { type: 'image', data: 'abc123', mimeType: 'image/png' },
    ]);
  });

  it('omits empty text content and unsupported content blocks', () => {
    const message: Message = {
      id: 'message-1',
      role: 'user',
      created: 123,
      content: [
        { type: 'text', text: '   ' },
        {
          type: 'toolResponse',
          id: 'tool-1',
          toolResult: { status: 'success', value: [] },
        },
      ],
      metadata: { userVisible: true, agentVisible: true },
    } as Message;

    expect(messageToAcpPromptContent(message)).toEqual([]);
  });

  it('preserves audience annotations on text blocks', () => {
    const message: Message = {
      id: 'message-1',
      role: 'user',
      created: 123,
      content: [
        {
          type: 'text',
          text: 'hidden profile context',
          annotations: { audience: ['assistant'] },
        },
        { type: 'text', text: 'visible prompt' },
      ],
      metadata: { userVisible: true, agentVisible: true },
    };

    expect(messageToAcpPromptContent(message)).toEqual([
      {
        type: 'text',
        text: 'hidden profile context',
        annotations: { audience: ['assistant'] },
      },
      { type: 'text', text: 'visible prompt' },
    ]);
  });
});
