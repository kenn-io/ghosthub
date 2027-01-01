export interface ReleaseAsset {
  name: string;
  browser_download_url: string;
}

export interface Release {
  tag_name: string;
  assets: ReleaseAsset[];
}

export interface Download {
  url: string;
  version: string;
}

export type PlatformDownloadKey =
  | 'macos'
  | 'linux-x64'
  | 'linux-arm64'
  | 'windows-msi-x64'
  | 'windows-msi-arm64'
  | 'windows-zip-x64'
  | 'windows-zip-arm64';

export type PlatformDownloads = Partial<Record<PlatformDownloadKey, string>> & {
  version: string;
};

const ASSET_PATTERNS: Record<PlatformDownloadKey, RegExp> = {
  macos: /^Ghosthub_.+_macos_(arm64|aarch64)\.dmg$/i,
  'linux-x64': /^ghosthub[-_].+[-_]linux[-_](amd64|x86_64)\.tar\.gz$/i,
  'linux-arm64': /^ghosthub[-_].+[-_]linux[-_](arm64|aarch64)\.tar\.gz$/i,
  'windows-msi-x64': /^ghosthub[-_].+[-_]windows[-_](amd64|x64|x86_64)\.msi$/i,
  'windows-msi-arm64': /^ghosthub[-_].+[-_]windows[-_](arm64|aarch64)\.msi$/i,
  'windows-zip-x64': /^ghosthub[-_].+[-_]windows[-_](amd64|x64|x86_64)\.zip$/i,
  'windows-zip-arm64': /^ghosthub[-_].+[-_]windows[-_](arm64|aarch64)\.zip$/i,
};

export function pickPlatformDownloads(release: Release): PlatformDownloads {
  const result: PlatformDownloads = { version: release.tag_name };
  for (const [key, pattern] of Object.entries(ASSET_PATTERNS) as [PlatformDownloadKey, RegExp][]) {
    const asset = release.assets.find((a) => pattern.test(a.name));
    if (asset !== undefined) {
      result[key] = asset.browser_download_url;
    }
  }
  return result;
}

export function pickDownload(release: Release): Download | null {
  const url = pickPlatformDownloads(release).macos;
  if (url === undefined) return null;
  return { url, version: release.tag_name };
}

export function formatCount(count: number): string {
  if (count < 1000) return String(count);
  const thousands = count / 1000;
  const rounded = thousands >= 10 ? Math.round(thousands) : Math.round(thousands * 10) / 10;
  return `${rounded}k`;
}

interface CacheEntry<T> {
  at: number;
  value: T;
}

export function readCache<T>(
  storage: Pick<Storage, 'getItem'>,
  key: string,
  maxAgeMs: number,
  now: number,
): T | null {
  const raw = storage.getItem(key);
  if (raw === null) return null;
  try {
    const entry = JSON.parse(raw) as CacheEntry<T>;
    if (now - entry.at > maxAgeMs) return null;
    return entry.value;
  } catch {
    return null;
  }
}

export function writeCache<T>(
  storage: Pick<Storage, 'setItem'>,
  key: string,
  value: T,
  now: number,
): void {
  storage.setItem(key, JSON.stringify({ at: now, value } satisfies CacheEntry<T>));
}
