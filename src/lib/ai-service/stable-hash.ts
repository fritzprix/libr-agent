/**
 * FNV-1a style hash of a string, returned as hex.
 * Used for SWR credential fingerprints without storing raw secrets.
 */
export function stableHashKeyPart(value: string): string {
  let hash = 2166136261;

  for (let i = 0; i < value.length; i += 1) {
    hash ^= value.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }

  return (hash >>> 0).toString(16);
}
