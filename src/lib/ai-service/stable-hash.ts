/**
 * Stable JSON-like serialization for cache / fingerprint keys.
 * Object keys are sorted so equivalent structures hash the same.
 */
export function stableStringify(value: unknown): string {
  if (value === null || typeof value !== 'object') {
    if (typeof value === 'bigint') {
      return `{"$bigint":${JSON.stringify(value.toString())}}`;
    }

    const serialized = JSON.stringify(value);
    if (serialized !== undefined) {
      return serialized;
    }

    return JSON.stringify(String(value));
  }

  if (Array.isArray(value)) {
    return `[${value.map((item) => stableStringify(item)).join(',')}]`;
  }

  const entries = Object.entries(value as Record<string, unknown>).sort(
    ([leftKey], [rightKey]) => leftKey.localeCompare(rightKey),
  );

  return `{${entries
    .map(
      ([key, nestedValue]) =>
        `${JSON.stringify(key)}:${stableStringify(nestedValue)}`,
    )
    .join(',')}}`;
}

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
