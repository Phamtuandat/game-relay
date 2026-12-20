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

for (const kind of ['available', 'managed']) {
  test(`app update controls respect the ${kind} channel response`, async t => {
    const { page, accept } = await launch(t, () => {
      window.isTauri = true;
      window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
      window.__TAURI_INTERNALS__ = {
        transformCallback: () => 1,
        invoke: async (command, args) => {
          switch (command) {
            case 'library_snapshot': return {
              steamFound: false, steamRunning: false, currentAccountId: null,
              accounts: [], clients: [], games: [], notice: null,
            };
            case 'check_app_update':
              window.updateChecked = true;
              return window.packageManaged ? { kind: 'managed' } : { kind: 'available', version: '1.2.3' };
            case 'install_app_update': window.installRequested = args.version; return;
            case 'plugin:event|listen': return 1;
            case 'plugin:event|unlisten': return;
            default: throw new Error(`Unexpected command ${command}`);
          }
        },
      };
    });
    await page.evaluate(managed => { window.packageManaged = managed; }, kind === 'managed');
    await accept();
    await page.waitForFunction(() => window.updateChecked);
    const notice = page.getByRole('button', { name: 'App update available' });
    assert.equal(await page.evaluate(() => window.installRequested), undefined);
    if (kind === 'managed') {
      assert.equal(await notice.count(), 0);
      assert.equal(await page.getByRole('button', { name: 'Check for app updates' }).count(), 0);
      return;
    }
    await notice.click();
    const dialog = page.getByRole('dialog', { name: 'Game Relay update' });
    await dialog.getByRole('heading', { name: 'Game Relay 1.2.3 is available' }).waitFor();
    await dialog.getByRole('button', { name: 'Later' }).click();
    assert.equal(await page.evaluate(() => window.installRequested), undefined);
    await notice.click();
    await dialog.getByRole('button', { name: 'Install update' }).click();
    await page.waitForFunction(() => window.installRequested === '1.2.3');
  });
}
