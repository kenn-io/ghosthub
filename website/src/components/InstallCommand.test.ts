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

  it('renders Linux and Windows download panels alongside macOS', async () => {
    const html = await container.renderToString(InstallCommand);

    expect(html).toContain('data-install-tab="macos"');
    expect(html).toContain('data-install-tab="linux"');
    expect(html).toContain('data-install-tab="windows"');
    expect(html).toContain('data-download="linux-x64"');
    expect(html).toContain('data-download="linux-arm64"');
    expect(html).toContain('data-download="windows-msi-x64"');
    expect(html).toContain('data-download="windows-msi-arm64"');
    expect(html).toContain('href="/docs/getting-started/#linux"');
    expect(html).toContain('href="/docs/getting-started/#windows"');
  });
});
