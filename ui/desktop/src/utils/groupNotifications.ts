import type { NotificationEvent } from '../types/message';

export type NotificationsByRequest = Map<string, NotificationEvent[]>;

/**
 * Groups notifications by request, reusing the previous array for every request
 * that gained nothing. Tool cards compare these arrays by identity, so one
 * tool's progress must not re-render the others. Relies on notifications being
 * append-only between resets.
 */
export function groupNotificationsByRequest(
  notifications: readonly NotificationEvent[],
  previous: NotificationsByRequest
): NotificationsByRequest {
  const grouped: NotificationsByRequest = new Map();
  for (const notification of notifications) {
    const group = grouped.get(notification.request_id);
    if (group) {
      group.push(notification);
    } else {
      grouped.set(notification.request_id, [notification]);
    }
  }

  for (const [requestId, group] of grouped) {
    const before = previous.get(requestId);
    if (before?.length === group.length && before[0] === group[0]) {
      grouped.set(requestId, before);
    }
  }
  return grouped;
}
