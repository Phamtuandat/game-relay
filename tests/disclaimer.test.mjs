import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { after, before, test } from 'node:test';
import { chromium } from 'playwright-core';
import { createServer } from 'vite';

let server, browser;
before(async () => {
  server = await createServer({ server: { port: 0, host: '127.0.0.1' } });
  await server.listen();
  browser = await chromium.launch({ channel: process.env.BROWSER_CHANNEL || 'chrome' });
});
after(async () => {
  await browser?.close();
  await server?.close();
});

async function launch(t, init) {
  const page = await browser.newPage();
  t.after(() => page.close());
  page.setDefaultTimeout(8000);
  if (init) await page.addInitScript(init);
  await page.goto(server.resolvedUrls.local[0]);
  const dialog = page.getByRole('dialog', { name: 'Legal Disclaimer' });
  await dialog.waitFor();
  return {
    page, dialog, app: page.locator('.app-shell'),
    accept: () => dialog.getByRole('button', { name: 'I accept the disclaimer' }).click(),
  };
}

test('first launch requires explicit acceptance and About shows the same terms', async t => {
  const { page, dialog, app, accept } = await launch(t);
  const terms = (await readFile('DISCLAIMER.md', 'utf8')).trim().split(/\r?\n\r?\n/).slice(1);
  await page.keyboard.press('Escape');
  assert.equal(await app.count(), 0);
  assert.deepEqual(await dialog.locator('p').allTextContents(), terms);
  await accept();
  await app.waitFor();
  await page.locator('.settings-link').click();
  await page.getByText('About', { exact: true }).click();
  await page.getByRole('button', { name: 'Legal Disclaimer' }).click();
  await dialog.waitFor();
  assert.deepEqual(await dialog.locator('p').allTextContents(), terms);
  await dialog.getByRole('button', { name: 'Close' }).click();
  await page.getByRole('dialog', { name: 'Library settings' }).waitFor();
});

test('acceptance persists across reloads until the revision changes', async t => {
  const { page, dialog, app, accept } = await launch(t);
  await accept();
  await app.waitFor();
  await page.reload();
  await app.waitFor();
  assert.equal(await dialog.count(), 0);
  await page.evaluate(() => localStorage.setItem('game-relay.acceptedDisclaimer', 'previous revision'));
  await page.reload();
  await dialog.waitFor();
  assert.equal(await app.count(), 0);
  await accept();
  await app.waitFor();
});

test('unavailable storage keeps features locked and reports the error', async t => {
  const { dialog, app, accept } = await launch(t, () => {
    Object.defineProperty(window, 'localStorage', { get() { throw new Error('blocked'); } });
  });
  await accept();
  await dialog.getByRole('alert').waitFor();
  assert.equal(await app.count(), 0);
});
