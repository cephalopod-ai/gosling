import { describe, expect, it } from 'vitest';
import type { NotificationEvent } from '../types/message';
import { groupNotificationsByRequest } from './groupNotifications';

const notification = (requestId: string, text: string): NotificationEvent => ({
  type: 'Notification',
  request_id: requestId,
  message: { text },
});

describe('groupNotificationsByRequest', () => {
  it('keeps the array of a request that gained nothing', () => {
    const events = [notification('a', '1'), notification('b', '1')];
    const first = groupNotificationsByRequest(events, new Map());
    const second = groupNotificationsByRequest([...events, notification('b', '2')], first);

    expect(second.get('a')).toBe(first.get('a'));
    expect(second.get('b')).not.toBe(first.get('b'));
    expect(second.get('b')).toHaveLength(2);
  });

  it('does not reuse arrays from before a reset', () => {
    const first = groupNotificationsByRequest([notification('a', 'old')], new Map());
    const current = notification('a', 'new');

    expect(groupNotificationsByRequest([current], first).get('a')).toEqual([current]);
    expect(groupNotificationsByRequest([], first).size).toBe(0);
  });
});
