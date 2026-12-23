import { extractFilenameFromPath } from './resource-attachment-utils';
import { getMimeTypeFromFilename } from '@/lib/mime-utils';

const AGENT_ATTACHMENT_PICKER_EXTENSION_ACCEPT = [
  '.txt',
  '.md',
  '.json',
  '.js',
  '.ts',
  '.tsx',
  '.jsx',
  '.py',
  '.java',
  '.cpp',
  '.c',
  '.h',
  '.css',
  '.html',
  '.xml',
  '.yaml',
  '.yml',
  '.csv',
  '.pdf',
  '.docx',
  '.xlsx',
  '.mp4',
  '.mov',
  '.m4v',
  '.mkv',
];

export const AGENT_ATTACHMENT_PICKER_ACCEPT = [
  ...AGENT_ATTACHMENT_PICKER_EXTENSION_ACCEPT,
  'image/*',
  'audio/*',
  'video/*',
].join(',');

/** #3564: single source of truth for what the attachment surface accepts —
 * the picker's `accept` list (the extension whitelist plus the image/*,
 * audio/*, and video/* MIME wildcards). Drop validation runs every path
 * through this so the red "Unsupported file type!" drop state matches what
 * the picker would let through. Backend path policy (hidden files, symlinks)
 * stays in DroppedFileService: it rejects at registration time, not by file
 * type. */
export function isAttachmentAcceptablePath(path: string): boolean {
  const filename = extractFilenameFromPath(path).toLowerCase();
  const dot = filename.lastIndexOf('.');
  const extension = dot === -1 ? '' : filename.slice(dot);
  if (AGENT_ATTACHMENT_PICKER_EXTENSION_ACCEPT.includes(extension)) {
    return true;
  }
  const mimeType = getMimeTypeFromFilename(filename);
  return (
    mimeType.startsWith('image/') ||
    mimeType.startsWith('audio/') ||
    mimeType.startsWith('video/')
  );
}
