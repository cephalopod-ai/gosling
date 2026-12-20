import type { GetContextWindowResponse_unstable } from '@repo-makeover/gosling-sdk';
import { getAcpClient } from './acpConnection';

export async function getContextWindow(
  sessionId: string
): Promise<GetContextWindowResponse_unstable> {
  const client = await getAcpClient();
  return client.gosling.sessionContextWindow_unstable({ sessionId });
}
