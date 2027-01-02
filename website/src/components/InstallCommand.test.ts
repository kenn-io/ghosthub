import { experimental_AstroContainer as AstroContainer } from 'astro/container';
import { beforeAll, describe, expect, it } from 'vitest';
import Hero from './Hero.astro';
import InstallCommand from './InstallCommand.astro';

describe('InstallCommand', () => {
  let container: AstroContainer;

  beforeAll(async () => {
    container = await AstroContainer.create();
  });

  it('renders secondary actions together below the primary command', async () => {
    const html = await container.renderToString(InstallCommand, {
      slots: {
        secondary: '<a href="/overview/">Learn More</a>',
      },
    });

    expect(html).toContain('href="/overview/"');
    expect(html.indexOf('brew install kenn-io/tap/ghosthub')).toBeLessThan(
      html.indexOf('Download DMG'),
    );
    expect(html.indexOf('Download DMG')).toBeLessThan(
      html.indexOf('Learn More'),
    );
  });

  it('omits the secondary action when no slot is supplied', async () => {
    const html = await container.renderToString(InstallCommand);

    expect(html).not.toContain('href="/overview/"');
  });

  it('keeps Homebrew primary while exposing the Overview', async () => {
    const html = await container.renderToString(Hero);
    const commandIndex = html.indexOf('brew install kenn-io/tap/ghosthub');
    const overviewIndex = html.indexOf('href="/overview/"');

    expect(commandIndex).toBeGreaterThan(-1);
    expect(overviewIndex).toBeGreaterThan(commandIndex);
    expect(html.slice(overviewIndex)).toContain('Learn More');
  });

  it('puts each platform download in the panel its tab opens', async () => {
    const html = await container.renderToString(InstallCommand);
    const panel = (name: string) =>
      html.split(/(?=<div[^>]*role="tabpanel")/).find((part) => part.includes(`data-install-panel="${name}"`));

    expect(html).toMatch(/data-install-tab="linux"[^>]*>\s*Linux\s*</);
    expect(html).toMatch(/data-install-tab="windows"[^>]*>\s*Windows\s*</);
    for (const [name, ...links] of [
      ['linux', 'data-download="linux-x64"', 'data-download="linux-arm64"', 'href="/docs/getting-started/#linux"'],
      ['windows', 'data-download="windows-msi-x64"', 'data-download="windows-msi-arm64"', 'href="/docs/getting-started/#windows"'],
    ] as const) {
      for (const link of links) expect(panel(name)).toContain(link);
    }
  });
});
