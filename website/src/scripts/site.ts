import { GITHUB_REPO } from '../config';
import {
  formatCount,
  pickPlatformDownloads,
  readCache,
  writeCache,
  type PlatformDownloadKey,
  type Release,
} from '../lib/github';
import { copyInstallCommand } from '../lib/install';

const API = `https://api.github.com/repos/${GITHUB_REPO}`;
const HOUR_MS = 60 * 60 * 1000;

async function cachedJson<T>(key: string, url: string): Promise<T | null> {
  const now = Date.now();
  const cached = readCache<T>(localStorage, key, HOUR_MS, now);
  if (cached !== null) return cached;
  const res = await fetch(url, {
    headers: { Accept: 'application/vnd.github+json' },
  });
  if (!res.ok) return null;
  const value = (await res.json()) as T;
  writeCache(localStorage, key, value, now);
  return value;
}

function setFact(name: string, text: string): void {
  const fact = document.querySelector(`[data-fact="${name}"]`);
  if (!(fact instanceof HTMLElement)) return;
  const label = fact.querySelector('[data-fact-text]');
  if (label === null) return;
  label.textContent = text;
  fact.hidden = false;
  const row = document.querySelector('[data-facts]');
  if (row instanceof HTMLElement) row.hidden = false;
}

async function renderRepoFacts(): Promise<void> {
  const repo = await cachedJson<{
    stargazers_count: number;
    forks_count: number;
  }>('ghosthub:repo:v2', API);
  if (repo === null) return;
  setFact('stars', formatCount(repo.stargazers_count));
  setFact('forks', formatCount(repo.forks_count));
}

async function renderDownload(): Promise<void> {
  const release = await cachedJson<Release>(
    'ghosthub:release',
    `${API}/releases/latest`,
  );
  if (release === null) return;
  setFact('version', release.tag_name);
  const downloads = pickPlatformDownloads(release);
  for (const anchor of document.querySelectorAll('[data-download]')) {
    if (!(anchor instanceof HTMLAnchorElement)) continue;
    const url = downloads[anchor.dataset['download'] as PlatformDownloadKey];
    if (url !== undefined) anchor.href = url;
  }
  for (const note of document.querySelectorAll('[data-install-pending]')) {
    const anchors = note.parentElement?.querySelectorAll('[data-download]') ?? [];
    const packaged = [...anchors].some(
      (anchor) =>
        anchor instanceof HTMLElement
        && downloads[anchor.dataset['download'] as PlatformDownloadKey] !== undefined,
    );
    if (note instanceof HTMLElement) note.hidden = packaged;
  }
  const version = document.querySelector('[data-version]');
  if (version !== null) version.textContent = `${downloads.version} · `;
}

function ignoreNetworkFailure(err: unknown): void {
  console.warn('github api unavailable, using static fallbacks', err);
}

function largestImageSource(image: HTMLImageElement): string {
  const candidates = image.srcset
    .split(',')
    .map((candidate) => candidate.trim().split(/\s+/)[0])
    .filter((candidate): candidate is string => candidate !== undefined);
  return candidates.at(-1) ?? image.currentSrc ?? image.src;
}

function setupImageLightbox(): void {
  const dialog = document.querySelector('[data-image-lightbox]');
  const frame = document.querySelector('[data-image-lightbox-frame]');
  const lightboxImage = document.querySelector('[data-image-lightbox-image]');
  const close = document.querySelector('[data-image-lightbox-close]');
  if (
    !(dialog instanceof HTMLDialogElement)
    || !(frame instanceof HTMLDivElement)
    || !(lightboxImage instanceof HTMLImageElement)
    || !(close instanceof HTMLButtonElement)
  ) {
    return;
  }

  let opener: HTMLButtonElement | null = null;
  for (const trigger of document.querySelectorAll('[data-lightbox-trigger]')) {
    if (!(trigger instanceof HTMLButtonElement)) continue;
    const image = trigger.querySelector('img');
    if (!(image instanceof HTMLImageElement)) continue;
    trigger.addEventListener('click', () => {
      opener = trigger;
      lightboxImage.src = largestImageSource(image);
      lightboxImage.alt = image.alt;
      document.body.classList.add('lightbox-open');
      dialog.showModal();
    });
  }

  close.addEventListener('click', () => dialog.close());
  dialog.addEventListener('click', (event) => {
    if (event.target === dialog || event.target === frame) dialog.close();
  });
  dialog.addEventListener('close', () => {
    document.body.classList.remove('lightbox-open');
    lightboxImage.removeAttribute('src');
    lightboxImage.alt = '';
    opener?.focus();
    opener = null;
  });
}

function setupInstallCommands(): void {
  for (const root of document.querySelectorAll('[data-install-command]')) {
    if (!(root instanceof HTMLElement)) continue;
    const button = root.querySelector('[data-install-copy]');
    const status = root.querySelector('[data-install-status]');
    const command = root.dataset['command'];
    if (
      !(button instanceof HTMLButtonElement)
      || !(status instanceof HTMLElement)
      || !command
    ) {
      continue;
    }

    let resetTimer: number | undefined;
    button.addEventListener('click', async () => {
      const writeText = navigator.clipboard?.writeText.bind(
        navigator.clipboard,
      );
      const result = writeText
        ? await copyInstallCommand(writeText, command)
        : 'failed';
      status.textContent = result === 'copied'
        ? 'Copied'
        : 'Copy failed. Select the command to copy it.';
      window.clearTimeout(resetTimer);
      if (result === 'copied') {
        resetTimer = window.setTimeout(() => {
          status.textContent = '';
        }, 2_000);
      }
    });
  }
}

function setupInstallTabs(): void {
  for (const root of document.querySelectorAll('[data-install-command]')) {
    if (!(root instanceof HTMLElement)) continue;
    const tabs = [...root.querySelectorAll('[data-install-tab]')].filter(
      (el): el is HTMLButtonElement => el instanceof HTMLButtonElement,
    );
    const panels = [...root.querySelectorAll('[data-install-panel]')].filter(
      (el): el is HTMLElement => el instanceof HTMLElement,
    );
    if (tabs.length === 0 || panels.length === 0) continue;

    const activate = (platform: string, focusTab = false): void => {
      for (const tab of tabs) {
        const selected = tab.dataset['installTab'] === platform;
        tab.setAttribute('aria-selected', selected ? 'true' : 'false');
        tab.tabIndex = selected ? 0 : -1;
        if (selected && focusTab) tab.focus();
      }
      for (const panel of panels) {
        panel.hidden = panel.dataset['installPanel'] !== platform;
      }
    };

    for (const [index, tab] of tabs.entries()) {
      tab.addEventListener('click', () => {
        const platform = tab.dataset['installTab'];
        if (platform) activate(platform);
      });
      tab.addEventListener('keydown', (event) => {
        if (event.key !== 'ArrowRight' && event.key !== 'ArrowLeft') return;
        event.preventDefault();
        const delta = event.key === 'ArrowRight' ? 1 : -1;
        const next = tabs[(index + delta + tabs.length) % tabs.length];
        const platform = next?.dataset['installTab'];
        if (platform) activate(platform, true);
      });
    }
  }
}

setupImageLightbox();
setupInstallCommands();
setupInstallTabs();
renderRepoFacts().catch(ignoreNetworkFailure);
renderDownload().catch(ignoreNetworkFailure);
