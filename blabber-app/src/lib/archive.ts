import type { ArchiveStatus, ArchiveView } from '@/stores/app';

export const LOCKED_TEXT = 'This private room is locked. Unlock it to read and write.';

export function archiveStatusText(status: ArchiveStatus): string {
  switch (status.state) {
    case 'setting_up':
      return 'Setting up, waiting for every member to come online';
    case 'failed':
      return 'Key setup failed, ask the admin to create a new room';
    case 'locked':
      return 'History locked';
    case 'unlocking':
      return `Unlocking ${status.approvals} of ${status.needed}`;
    case 'unlocked':
      return 'Unlocked';
  }
}

export function unreopenableText(archive: ArchiveView): string | null {
  return archive.reopenable
    ? null
    : `Only ${archive.available} of the ${archive.k} needed members are left, the history can't be reopened`;
}

export function hidesHistory(status: ArchiveStatus): boolean {
  return status.state === 'locked' || status.state === 'unlocking';
}

export function inputBlockedText(status: ArchiveStatus): string | null {
  if (status.state === 'locked') return LOCKED_TEXT;
  if (status.state === 'unlocked') return null;
  return archiveStatusText(status);
}
