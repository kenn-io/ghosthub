import { expect, test, type Page } from '@playwright/test';

const asset = (name: string) => ({ name, browser_download_url: `https://example.com/${name}` });

async function openWithRelease(page: Page, names: string[]): Promise<void> {
  await page.route('https://api.github.com/**', (route) =>
    route.fulfill({ json: { tag_name: 'v1.2.3', stargazers_count: 1, forks_count: 1, assets: names.map(asset) } }),
  );
  await page.goto('/');
  await page.getByRole('tab', { name: 'Linux' }).click();
}

test('says when the latest release has no Linux package', async ({ page }) => {
  await openWithRelease(page, []);

  await expect(page.getByText('The latest release has no Linux packages yet.')).toBeVisible();
});

test('links the Linux package once a release has one', async ({ page }) => {
  await openWithRelease(page, ['ghosthub_1.2.3_linux_amd64.tar.gz']);

  await expect(page.getByRole('link', { name: 'Linux x86_64' })).toHaveAttribute(
    'href',
    'https://example.com/ghosthub_1.2.3_linux_amd64.tar.gz',
  );
  await expect(page.getByText('The latest release has no Linux packages yet.')).toBeHidden();
});

test('the overview download opens the platform chooser', async ({ page }) => {
  await page.goto('/overview/');
  await page.getByRole('link', { name: 'Download Ghosthub' }).click();

  await expect(page).toHaveURL(/\/#install$/);
  await expect(page.getByRole('tab', { name: 'Windows' })).toBeVisible();
});
